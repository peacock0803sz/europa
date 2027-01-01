//! A kernel on real sockets for the tests of this crate, without Python.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use zeromq::{Endpoint, PubSocket, RepSocket, RouterSocket, Socket, SocketRecv, SocketSend};

use crate::connection::Ports;
use crate::handshake::into_zmq;
use crate::wire::{decode, encode, header, WireMessage};

/// Key of the fake kernel and of the client.
pub(crate) const KEY: &[u8] = b"test-key";

/// What the fake kernel saw and did on shell, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seen {
    Request,
    Reply,
}

/// The shell traffic of a fake kernel.
pub(crate) type Log = Arc<Mutex<Vec<Seen>>>;

/// How a fake kernel behaves.
pub(crate) struct FakeOptions {
    /// Pause before each reply on shell.
    pub(crate) delay: Duration,
    /// How many of the first replies come with nothing published on iopub.
    pub(crate) silent: usize,
    /// Whether heartbeat pings are echoed. A ping that arrives while it is
    /// false is echoed once it turns true.
    pub(crate) beats: watch::Receiver<bool>,
}

impl FakeOptions {
    /// A kernel that answers at once and echoes its heartbeat.
    pub(crate) fn new() -> Self {
        Self {
            delay: Duration::ZERO,
            silent: 0,
            // Reads true for good, although nothing can change it.
            beats: watch::channel(true).1,
        }
    }
}

/// A running fake kernel. The control and stdin sockets only have to exist.
pub(crate) struct FakeKernel {
    pub(crate) ports: Ports,
    pub(crate) log: Log,
    /// Pings that arrived on the heartbeat.
    pings: Arc<AtomicUsize>,
    heartbeat: AbortHandle,
    _control: RouterSocket,
    _stdin: RouterSocket,
}

impl FakeKernel {
    /// How many heartbeat pings arrived.
    pub(crate) fn pings(&self) -> usize {
        self.pings.load(Ordering::SeqCst)
    }

    /// Close the heartbeat socket.
    pub(crate) fn drop_heartbeat(&self) {
        self.heartbeat.abort();
    }
}

pub(crate) async fn bind<S: Socket>(socket: &mut S) -> u16 {
    match socket.bind("tcp://127.0.0.1:0").await.expect("binds") {
        Endpoint::Tcp(_, port) => port,
        other => panic!("unexpected endpoint {other:?}"),
    }
}

pub(crate) fn frames_of(message: zeromq::ZmqMessage) -> Vec<Vec<u8>> {
    message
        .into_vec()
        .into_iter()
        .map(|frame| frame.to_vec())
        .collect()
}

pub(crate) fn reply_to(
    request: WireMessage,
    msg_type: &str,
    content: serde_json::Value,
) -> WireMessage {
    WireMessage {
        identities: request.identities,
        header: header(msg_type, "fake-kernel"),
        parent_header: Some(request.header),
        metadata: json!({}),
        content,
        buffers: Vec::new(),
    }
}

/// Bind the five sockets and serve them until the runtime of the test ends.
pub(crate) async fn fake_kernel(options: FakeOptions) -> FakeKernel {
    let (mut shell, mut iopub, mut hb) = (RouterSocket::new(), PubSocket::new(), RepSocket::new());
    let (mut control, mut stdin) = (RouterSocket::new(), RouterSocket::new());
    let ports = Ports {
        shell: bind(&mut shell).await,
        iopub: bind(&mut iopub).await,
        stdin: bind(&mut stdin).await,
        control: bind(&mut control).await,
        hb: bind(&mut hb).await,
    };
    let log = Log::default();

    let (mut shell_send, mut shell_recv) = shell.split();
    let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
    let received_log = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok(message) = shell_recv.recv().await {
            let request = decode(&frames_of(message), KEY).expect("signed request");
            received_log.lock().expect("locks").push(Seen::Request);
            if requests_tx.send(request).is_err() {
                break;
            }
        }
    });

    let reply_log = Arc::clone(&log);
    let (delay, silent) = (options.delay, options.silent);
    tokio::spawn(async move {
        let mut answered = 0;
        while let Some(request) = requests_rx.recv().await {
            tokio::time::sleep(delay).await;
            // Published before the reply, as ipykernel does with `busy`,
            // and long after the subscription of the client has reached
            // this socket. A handshake that ends on it leaves its request
            // unanswered.
            if answered >= silent {
                let status = WireMessage {
                    identities: Vec::new(),
                    header: header("status", "fake-kernel"),
                    parent_header: Some(request.header.clone()),
                    metadata: json!({}),
                    content: json!({"execution_state": "busy"}),
                    buffers: Vec::new(),
                };
                iopub
                    .send(into_zmq(encode(&status, KEY)))
                    .await
                    .expect("publishes");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            reply_log.lock().expect("locks").push(Seen::Reply);
            let info = json!({
                "status": "ok",
                "protocol_version": "5.3",
                "implementation": "ipython",
                "implementation_version": "9.0.0",
                "language_info": {"name": "python", "version": "3.14.0"},
                "banner": ""
            });
            let reply = reply_to(request, "kernel_info_reply", info);
            shell_send
                .send(into_zmq(encode(&reply, KEY)))
                .await
                .expect("replies");
            answered += 1;
        }
    });

    let pings = Arc::new(AtomicUsize::new(0));
    let heard = Arc::clone(&pings);
    let mut beats = options.beats;
    let heartbeat = tokio::spawn(async move {
        let mut waiting = None;
        loop {
            // Every ping is counted as it arrives, echoed or not.
            tokio::select! {
                message = hb.recv() => {
                    let Ok(message) = message else { break };
                    heard.fetch_add(1, Ordering::SeqCst);
                    waiting = Some(message);
                }
                Ok(()) = beats.changed() => {}
            }
            if *beats.borrow() {
                if let Some(message) = waiting.take() {
                    if hb.send(message).await.is_err() {
                        break;
                    }
                }
            }
        }
    })
    .abort_handle();

    FakeKernel {
        ports,
        log,
        pings,
        heartbeat,
        _control: control,
        _stdin: stdin,
    }
}

//! A kernel on real sockets for the tests of this crate, without Python.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::sync::{mpsc, watch};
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
    /// Whether interrupt requests are answered. One that arrives while it is
    /// false is answered once it turns true.
    pub(crate) answers_interrupt: watch::Receiver<bool>,
    /// Whether `execute_request` gets an `execute_reply` at once.
    pub(crate) answers_execute: bool,
}

impl FakeOptions {
    /// A kernel that answers kernel info and interrupts at once, echoes its
    /// heartbeat, and leaves runs unanswered.
    pub(crate) fn new() -> Self {
        Self {
            delay: Duration::ZERO,
            silent: 0,
            beats: always(),
            answers_interrupt: always(),
            answers_execute: false,
        }
    }
}

/// A flag that reads true for good, although nothing can change it.
fn always() -> watch::Receiver<bool> {
    watch::channel(true).1
}

/// What a test has the fake kernel send about the latest run.
enum Cue {
    /// `execute_reply` with status `ok`.
    Reply,
    /// `status: idle`.
    Idle,
}

/// A running fake kernel. The stdin socket only has to exist.
pub(crate) struct FakeKernel {
    pub(crate) ports: Ports,
    pub(crate) log: Log,
    /// Types of the requests on shell and control, in the order they arrived.
    received: Arc<Mutex<Vec<String>>>,
    /// Pings that arrived on the heartbeat.
    pings: Arc<AtomicUsize>,
    cues: mpsc::UnboundedSender<Cue>,
    heartbeat: AbortHandle,
    _stdin: RouterSocket,
}

impl FakeKernel {
    /// Types of the requests received so far, oldest first.
    pub(crate) fn received(&self) -> Vec<String> {
        self.received.lock().expect("locks").clone()
    }

    /// How many heartbeat pings arrived.
    pub(crate) fn pings(&self) -> usize {
        self.pings.load(Ordering::SeqCst)
    }

    /// Reply to the latest run.
    pub(crate) fn reply_to_run(&self) {
        self.cues.send(Cue::Reply).expect("the fake kernel runs");
    }

    /// Publish that the latest run left the kernel idle.
    pub(crate) fn publish_idle(&self) {
        self.cues.send(Cue::Idle).expect("the fake kernel runs");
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

/// A `status` message of `state` about the request `parent`.
fn status(parent: &WireMessage, state: &str) -> WireMessage {
    WireMessage {
        identities: Vec::new(),
        header: header("status", "fake-kernel"),
        parent_header: Some(parent.header.clone()),
        metadata: json!({}),
        content: json!({"execution_state": state}),
        buffers: Vec::new(),
    }
}

/// The successful `execute_reply` of `run`.
fn ran(run: WireMessage) -> WireMessage {
    let content = json!({"status": "ok", "execution_count": 1});
    reply_to(run, "execute_reply", content)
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
    let received = Arc::new(Mutex::new(Vec::new()));

    let (mut shell_send, mut shell_recv) = shell.split();
    let (requests_tx, mut requests) = mpsc::unbounded_channel();
    let (shell_log, shell_received) = (Arc::clone(&log), Arc::clone(&received));
    tokio::spawn(async move {
        while let Ok(message) = shell_recv.recv().await {
            let request = decode(&frames_of(message), KEY).expect("signed request");
            shell_log.lock().expect("locks").push(Seen::Request);
            let msg_type = request.header.msg_type.clone();
            shell_received.lock().expect("locks").push(msg_type);
            if requests_tx.send(request).is_err() {
                break;
            }
        }
    });

    let (mut control_send, mut control_recv) = control.split();
    let (controls_tx, mut controls) = mpsc::unbounded_channel();
    let control_received = Arc::clone(&received);
    tokio::spawn(async move {
        while let Ok(message) = control_recv.recv().await {
            let request = decode(&frames_of(message), KEY).expect("signed request");
            let msg_type = request.header.msg_type.clone();
            control_received.lock().expect("locks").push(msg_type);
            if controls_tx.send(request).is_err() {
                break;
            }
        }
    });

    let (cues, mut cued) = mpsc::unbounded_channel();
    let reply_log = Arc::clone(&log);
    let (delay, silent) = (options.delay, options.silent);
    let mut answers_interrupt = options.answers_interrupt;
    let answers_execute = options.answers_execute;
    tokio::spawn(async move {
        let mut answered = 0;
        let mut run: Option<WireMessage> = None;
        let mut interrupts = Vec::new();
        loop {
            tokio::select! {
                Some(request) = requests.recv() => {
                    let is_run = request.header.msg_type == "execute_request";
                    if is_run {
                        run = Some(request.clone());
                    }
                    if is_run && !answers_execute {
                        continue;
                    }
                    tokio::time::sleep(delay).await;
                    // Published before the reply, as ipykernel does with
                    // `busy`. After a `delay`, the subscription of the client
                    // has long reached this socket, so a handshake that ends on
                    // this leaves its request unanswered. Without one, this can
                    // be lost, and the handshake asks again.
                    if answered >= silent {
                        iopub
                            .send(into_zmq(encode(&status(&request, "busy"), KEY)))
                            .await
                            .expect("publishes");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    reply_log.lock().expect("locks").push(Seen::Reply);
                    let reply = if is_run {
                        ran(request)
                    } else {
                        let info = json!({
                            "status": "ok",
                            "protocol_version": "5.3",
                            "implementation": "ipython",
                            "implementation_version": "9.0.0",
                            "language_info": {"name": "python", "version": "3.14.0"},
                            "banner": ""
                        });
                        reply_to(request, "kernel_info_reply", info)
                    };
                    shell_send
                        .send(into_zmq(encode(&reply, KEY)))
                        .await
                        .expect("replies");
                    answered += 1;
                }
                Some(request) = controls.recv() => {
                    if request.header.msg_type == "interrupt_request" {
                        interrupts.push(request);
                    }
                }
                Ok(()) = answers_interrupt.changed() => {}
                Some(cue) = cued.recv() => {
                    let run = run.clone().expect("a run to report on");
                    match cue {
                        Cue::Reply => shell_send
                            .send(into_zmq(encode(&ran(run), KEY)))
                            .await
                            .expect("replies"),
                        Cue::Idle => iopub
                            .send(into_zmq(encode(&status(&run, "idle"), KEY)))
                            .await
                            .expect("publishes"),
                    }
                }
                else => break,
            }
            if *answers_interrupt.borrow() {
                for request in interrupts.drain(..) {
                    let content = json!({"status": "ok"});
                    let reply = reply_to(request, "interrupt_reply", content);
                    control_send
                        .send(into_zmq(encode(&reply, KEY)))
                        .await
                        .expect("replies");
                }
            }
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
        received,
        pings,
        cues,
        heartbeat,
        _stdin: stdin,
    }
}

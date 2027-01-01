//! Socket connection and the three-step handshake.
//!
//! After spawning, five sockets connect to the kernel and three signals are
//! awaited: a `kernel_info_reply` on shell, any message on iopub, and a
//! heartbeat echo. iopub delivery proves the subscription is live, so the
//! first execution cannot lose its `busy` or outputs. Only one
//! `kernel_info_request` is outstanding at a time, so that none is left for the
//! kernel to answer while the first execution arrives.

use std::time::Duration;

use europa_core::{KernelInfo, ProcessExit, SpawnErrorKind};
use zeromq::{Socket, SocketRecv, SocketSend};

use crate::connection::Ports;
use crate::convert::{convert, Channel, Converted};
use crate::process::Watched;
use crate::wire::{decode, encode, header, WireMessage};

/// How long to wait for iopub after a `kernel_info_reply` before asking again.
const IOPUB_WAIT: Duration = Duration::from_millis(200);

/// Connected sockets for one kernel.
///
/// Send halves stay with the owner task; receive halves move into dedicated
/// tasks, so a slow channel never blocks the others behind one lock.
pub(crate) struct Sockets {
    /// Shell channel sender for requests.
    pub(crate) shell_send: zeromq::DealerSendHalf,
    /// Shell channel receiver, moved into its task.
    pub(crate) shell_recv: zeromq::DealerRecvHalf,
    /// Control channel sender for interrupt and shutdown.
    pub(crate) control_send: zeromq::DealerSendHalf,
    /// Control channel receiver, moved into its task.
    pub(crate) control_recv: zeromq::DealerRecvHalf,
    /// Stdin channel, connected but never read.
    pub(crate) stdin: zeromq::DealerSocket,
    /// Iopub channel for status and outputs, moved into its task.
    pub(crate) iopub: zeromq::SubSocket,
    /// Heartbeat channel, pinged by the handshake and then by the heartbeat
    /// watch.
    pub(crate) hb: zeromq::ReqSocket,
}

impl Sockets {
    /// Connect all five sockets to the kernel ports.
    ///
    /// The peer may not have bound yet; `zeromq` retries refused
    /// connections internally, so one call per socket is enough.
    async fn connect(ports: &Ports) -> Result<Self, String> {
        let mut shell = zeromq::DealerSocket::new();
        shell
            .connect(&format!("tcp://127.0.0.1:{}", ports.shell))
            .await
            .map_err(|error| error.to_string())?;
        let mut control = zeromq::DealerSocket::new();
        control
            .connect(&format!("tcp://127.0.0.1:{}", ports.control))
            .await
            .map_err(|error| error.to_string())?;
        let mut stdin = zeromq::DealerSocket::new();
        stdin
            .connect(&format!("tcp://127.0.0.1:{}", ports.stdin))
            .await
            .map_err(|error| error.to_string())?;
        let mut iopub = zeromq::SubSocket::new();
        iopub
            .connect(&format!("tcp://127.0.0.1:{}", ports.iopub))
            .await
            .map_err(|error| error.to_string())?;
        iopub
            .subscribe("")
            .await
            .map_err(|error| error.to_string())?;
        let mut hb = zeromq::ReqSocket::new();
        hb.connect(&format!("tcp://127.0.0.1:{}", ports.hb))
            .await
            .map_err(|error| error.to_string())?;
        let (shell_send, shell_recv) = shell.split();
        let (control_send, control_recv) = control.split();
        Ok(Self {
            shell_send,
            shell_recv,
            control_send,
            control_recv,
            stdin,
            iopub,
            hb,
        })
    }
}

/// Run the handshake: connect, then wait for all three signals.
///
/// Connecting and probing share one deadline, and an early child exit
/// beats the deadline with [`SpawnErrorKind::EarlyExit`].
pub(crate) async fn handshake(
    ports: &Ports,
    key: &[u8],
    session: &str,
    watched: &mut Watched,
    timeout: Duration,
) -> Result<(Sockets, KernelInfo), SpawnErrorKind> {
    let exited = watched.exited.clone();
    tokio::select! {
        result = run_handshake(ports, key, session, timeout) => result,
        exit = wait_child(exited) => Err(SpawnErrorKind::EarlyExit { exit }),
    }
}

/// Wait until the child ends and report how.
async fn wait_child(mut exited: tokio::sync::watch::Receiver<Option<ProcessExit>>) -> ProcessExit {
    let _ = exited.wait_for(|exit| exit.is_some()).await;
    exited.borrow().unwrap_or(ProcessExit::Unknown)
}

/// Connect and probe within one deadline.
async fn run_handshake(
    ports: &Ports,
    key: &[u8],
    session: &str,
    timeout: Duration,
) -> Result<(Sockets, KernelInfo), SpawnErrorKind> {
    match tokio::time::timeout(timeout, probe(ports, key, session)).await {
        Ok(result) => result,
        Err(_) => Err(SpawnErrorKind::HandshakeTimeout { after: timeout }),
    }
}

/// Ask for the kernel description, one request at a time, until shell, iopub,
/// and heartbeat have all answered and no request is waiting for a reply.
///
/// The heartbeat round trip runs as one pinned future: cancelling a `REQ`
/// receive drops its in-flight request, so it is never re-polled.
async fn probe(
    ports: &Ports,
    key: &[u8],
    session: &str,
) -> Result<(Sockets, KernelInfo), SpawnErrorKind> {
    let mut sockets = Sockets::connect(ports)
        .await
        .map_err(|message| SpawnErrorKind::ConnectFailed { message })?;
    send_kernel_info(&mut sockets.shell_send, key, session).await?;
    let idle_hb = zeromq::ReqSocket::new();
    let mut hb = std::mem::replace(&mut sockets.hb, idle_hb);
    let mut hb_roundtrip = Box::pin(async move {
        hb.send(ping())
            .await
            .map_err(|error| SpawnErrorKind::ConnectFailed {
                message: error.to_string(),
            })?;
        let echo = hb
            .recv()
            .await
            .map_err(|error| SpawnErrorKind::ConnectFailed {
                message: error.to_string(),
            })?;
        let frames: Vec<Vec<u8>> = echo
            .into_vec()
            .into_iter()
            .map(|frame| frame.to_vec())
            .collect();
        Ok::<_, SpawnErrorKind>((hb, frames == vec![b"ping".to_vec()]))
    });
    let mut info = None;
    let mut iopub_seen = false;
    let mut hb_seen = false;
    // A second request must not be sent before the first is answered:
    // ipykernel 7.0 to 7.3 stop reading the shell channel for good when a
    // request arrives while they send a reply (ipython/ipykernel#1529, fixed
    // in 7.4.0), and the first execution would never finish.
    let mut awaiting_reply = true;
    let mut ask_again_at = tokio::time::Instant::now();
    loop {
        if info.is_some() && iopub_seen && hb_seen && !awaiting_reply {
            break;
        }
        tokio::select! {
            incoming = sockets.shell_recv.recv() => {
                let frames = into_frames(incoming)?;
                let Ok(message) = decode(&frames, key) else {
                    continue;
                };
                match convert(Channel::Shell, &message) {
                    Converted::KernelInfoReply { result: Ok(found), .. } => {
                        info = Some(found);
                        awaiting_reply = false;
                        ask_again_at = tokio::time::Instant::now() + IOPUB_WAIT;
                    }
                    Converted::KernelInfoReply { result: Err(detail), .. } => {
                        return Err(SpawnErrorKind::ConnectFailed { message: detail });
                    }
                    _ => {}
                }
            }
            incoming = sockets.iopub.recv() => {
                let frames = into_frames(incoming)?;
                if decode(&frames, key).is_ok() {
                    iopub_seen = true;
                }
            }
            result = &mut hb_roundtrip, if !hb_seen => {
                let (back, ok) = result?;
                sockets.hb = back;
                hb_seen = ok;
            }
            // Nothing from iopub means its subscription may not be live yet;
            // another request makes the kernel publish again.
            () = tokio::time::sleep_until(ask_again_at), if !awaiting_reply && !iopub_seen => {
                send_kernel_info(&mut sockets.shell_send, key, session).await?;
                awaiting_reply = true;
            }
        }
    }
    Ok((sockets, info.expect("checked above")))
}

/// Send one `kernel_info_request` on a shell sender.
async fn send_kernel_info(
    shell: &mut zeromq::DealerSendHalf,
    key: &[u8],
    session: &str,
) -> Result<(), SpawnErrorKind> {
    let message = WireMessage {
        identities: Vec::new(),
        header: header("kernel_info_request", session),
        parent_header: None,
        metadata: serde_json::Value::Object(Default::default()),
        content: serde_json::Value::Object(Default::default()),
        buffers: Vec::new(),
    };
    let frames = encode(&message, key);
    shell
        .send(into_zmq(frames))
        .await
        .map_err(|error| SpawnErrorKind::ConnectFailed {
            message: error.to_string(),
        })
}

/// Heartbeat ping content.
pub(crate) fn ping() -> zeromq::ZmqMessage {
    into_zmq(vec![b"ping".to_vec()])
}

/// Pack frames into a socket message.
pub(crate) fn into_zmq(frames: Vec<Vec<u8>>) -> zeromq::ZmqMessage {
    use bytes::Bytes;
    let parts: Vec<Bytes> = frames.into_iter().map(Bytes::from).collect();
    zeromq::ZmqMessage::try_from(parts).expect("handshake sends frames")
}

/// Unpack a socket message into frames.
fn into_frames(
    incoming: Result<zeromq::ZmqMessage, zeromq::ZmqError>,
) -> Result<Vec<Vec<u8>>, SpawnErrorKind> {
    incoming
        .map(|message| {
            message
                .into_vec()
                .into_iter()
                .map(|frame| frame.to_vec())
                .collect()
        })
        .map_err(|error| SpawnErrorKind::ConnectFailed {
            message: error.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{fake_kernel, FakeKernel, FakeOptions, Seen, KEY};

    /// A kernel that answers each request after `delay`, with nothing on iopub
    /// for the first `silent` replies.
    async fn slow_kernel(delay: Duration, silent: usize) -> FakeKernel {
        fake_kernel(FakeOptions {
            delay,
            silent,
            ..FakeOptions::new()
        })
        .await
    }

    /// Shake hands with `kernel` and return what it saw meanwhile.
    async fn shake(kernel: &FakeKernel) -> Vec<Seen> {
        let result = run_handshake(&kernel.ports, KEY, "client", Duration::from_secs(20)).await;
        if let Err(kind) = result {
            panic!("handshake failed: {kind:?}");
        }
        kernel.log.lock().expect("locks").clone()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waits_for_each_reply_before_asking_again() {
        let kernel = slow_kernel(Duration::from_millis(1500), 0).await;
        assert_eq!(shake(&kernel).await, [Seen::Request, Seen::Reply]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn asks_again_while_iopub_is_silent_and_waits_for_that_reply() {
        let kernel = slow_kernel(Duration::from_millis(300), 1).await;
        assert_eq!(
            shake(&kernel).await,
            [Seen::Request, Seen::Reply, Seen::Request, Seen::Reply]
        );
    }
}

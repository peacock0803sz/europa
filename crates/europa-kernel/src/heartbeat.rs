//! Asking a running kernel whether it still answers.
//!
//! ipykernel echoes the heartbeat from a thread of its own, which holds no GIL
//! while it does, so a cell that computes for long keeps the echo coming. It
//! stops when the whole process stops.

use std::time::Duration;

use zeromq::{SocketRecv, SocketSend};

use crate::handshake::ping;

/// Ping the kernel on `socket` until the socket fails, telling `report` when
/// it stops answering (`false`) and when it answers again (`true`).
///
/// The calls alternate, starting with `false`. A ping goes out `interval` after
/// the echo of the one before, and counts as unanswered after `timeout`. When
/// the socket fails, `false` is reported after `timeout` unless it was already,
/// and this returns.
pub(crate) async fn watch(
    mut socket: zeromq::ReqSocket,
    interval: Duration,
    timeout: Duration,
    report: impl Fn(bool),
) {
    let mut silent = false;
    while socket.send(ping()).await.is_ok() {
        // One receive for one ping, kept until it ends: `ReqSocket::recv`
        // forgets whom it asked before it waits, so a dropped receive would
        // let the next ping go out and take the echo of this one for its own.
        let mut echo = std::pin::pin!(socket.recv());
        let echoed = match tokio::time::timeout(timeout, &mut echo).await {
            Ok(echoed) => echoed,
            Err(_) => {
                silent = true;
                report(false);
                echo.await
            }
        };
        if echoed.is_err() {
            break;
        }
        if silent {
            silent = false;
            report(true);
        }
        tokio::time::sleep(interval).await;
    }
    // The socket failed, and a `REQ` socket does not connect again. A kernel
    // that ends can fail its sockets before its exit is seen, so it is reported
    // only after a while, in which whoever learns of the exit stops this watch.
    // Reporting at once would flash a silent kernel right before the death.
    tokio::time::sleep(timeout).await;
    if !silent {
        report(false);
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::{self, UnboundedReceiver};
    use tokio::sync::watch as flag;
    use tokio::task::JoinHandle;
    use tokio::time::Instant;
    use zeromq::Socket;

    use super::*;
    use crate::testing::{fake_kernel, FakeKernel, FakeOptions};

    const INTERVAL: Duration = Duration::from_millis(20);
    /// Longer than a loaded machine stalls, which would read as a silence.
    const TIMEOUT: Duration = Duration::from_millis(500);

    /// Watch the heartbeat of `kernel`, returning what is reported and the task
    /// that watches.
    async fn watching(kernel: &FakeKernel) -> (UnboundedReceiver<bool>, JoinHandle<()>) {
        let mut socket = zeromq::ReqSocket::new();
        let address = format!("tcp://127.0.0.1:{}", kernel.ports.hb);
        socket.connect(&address).await.expect("connects");
        let (report, reports) = mpsc::unbounded_channel();
        let task = tokio::spawn(watch(socket, INTERVAL, TIMEOUT, move |answering| {
            let _ = report.send(answering);
        }));
        (reports, task)
    }

    async fn next(reports: &mut UnboundedReceiver<bool>) -> bool {
        tokio::time::timeout(Duration::from_secs(5), reports.recv())
            .await
            .expect("reported in time")
            .expect("watching")
    }

    /// Wait until `count` pings arrived.
    async fn pinged(kernel: &FakeKernel, count: usize) {
        let start = Instant::now();
        while kernel.pings() < count {
            assert!(start.elapsed() < Duration::from_secs(5), "no ping {count}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_kernel_that_answers_is_not_reported() {
        let kernel = fake_kernel(FakeOptions::new()).await;
        let (mut reports, _task) = watching(&kernel).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            reports.try_recv().is_err(),
            "reported a kernel that answers"
        );
        assert!(kernel.pings() > 10, "{} pings", kernel.pings());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_kernel_is_reported_once_and_so_is_its_return() {
        let (beats, beating) = flag::channel(true);
        let kernel = fake_kernel(FakeOptions {
            beats: beating,
            ..FakeOptions::new()
        })
        .await;
        let (mut reports, _task) = watching(&kernel).await;
        for round in 0..2 {
            beats.send(false).expect("the kernel runs");
            assert!(!next(&mut reports).await, "round {round}");
            tokio::time::sleep(TIMEOUT * 2).await;
            assert!(reports.try_recv().is_err(), "round {round}: told twice");
            beats.send(true).expect("the kernel runs");
            assert!(next(&mut reports).await, "round {round}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_ping_waits_for_the_answer_of_the_one_before() {
        let (_beats, beating) = flag::channel(false);
        let kernel = fake_kernel(FakeOptions {
            beats: beating,
            ..FakeOptions::new()
        })
        .await;
        let (mut reports, task) = watching(&kernel).await;
        assert!(!next(&mut reports).await);
        tokio::time::sleep(TIMEOUT * 3).await;
        assert_eq!(kernel.pings(), 1);
        assert!(!task.is_finished(), "gave up on the kernel");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_lost_socket_is_reported_after_the_timeout() {
        let kernel = fake_kernel(FakeOptions::new()).await;
        let (mut reports, task) = watching(&kernel).await;
        pinged(&kernel, 3).await;
        let dropped = Instant::now();
        kernel.drop_heartbeat();
        assert!(!next(&mut reports).await);
        assert!(dropped.elapsed() >= TIMEOUT, "{:?}", dropped.elapsed());
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("returns")
            .expect("no panic");
        assert_eq!(reports.recv().await, None, "told more than once");
    }
}

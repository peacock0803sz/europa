//! Integration tests driving a real ipykernel.
//!
//! These tests need a Python with `ipykernel` and never run inside plain
//! `cargo test`: they are all `#[ignore]`d and take their interpreter from
//! `EUROPA_KERNEL_PYTHON`. Without that variable they fail loudly instead
//! of passing silently. The exceptions are the tests named `*_child`, the
//! child side of tests that need a process of their own, which return at once
//! unless their parent started them. Run them with `--test-threads=1`: several
//! tests compare the count of connection files in the shared temporary
//! directory.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use europa_core::{
    IopubMsg, KernelError, KernelEvent, KernelLaunch, KernelOp, KernelStatus, MsgId, ProcessExit,
    ReplyStatus, SpawnError, SpawnErrorKind,
};
use europa_kernel::{kill_all_kernels, KernelClient, LocalKernel};

/// Interpreter under test, or a loud failure.
fn python() -> PathBuf {
    std::env::var_os("EUROPA_KERNEL_PYTHON").map_or_else(
        || panic!("EUROPA_KERNEL_PYTHON is not set; point it at a Python with ipykernel installed"),
        PathBuf::from,
    )
}

/// A virtual environment without `ipykernel`.
fn bare_python(dir: &Path) -> PathBuf {
    let venv = dir.join("bare");
    let status = std::process::Command::new(python())
        .args(["-m", "venv"])
        .arg(&venv)
        .status()
        .expect("venv spawns");
    assert!(status.success());
    venv.join("bin").join("python")
}

/// Write an executable `/bin/sh` script into `dir`.
///
/// Scripts that `exec` the interpreter stand in for it. A symbolic link
/// would not do: CPython looks for `pyvenv.cfg` next to the link, so the
/// Python of a virtual environment would stop acting as one.
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("writes script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// A script that runs the interpreter under test after a pause.
///
/// The pause keeps a restarted child in its handshake long enough to act on
/// it there.
fn slow_python(dir: &Path) -> PathBuf {
    script(
        dir,
        "slow-python",
        &format!("sleep 1\nexec '{}' \"$@\"", python().display()),
    )
}

/// Whether `pid` is gone right now.
fn is_gone(pid: u32) -> bool {
    // SAFETY: `kill` with signal 0 sends nothing and only probes.
    let probed = unsafe { libc::kill(pid as i32, 0) };
    probed != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Assert that `pid` is already gone, after calls that wait for the exit.
fn assert_gone_now(pid: u32) {
    assert!(is_gone(pid), "process {pid} still alive");
}

/// Wait until `pid` is gone, after calls that kill without waiting.
fn assert_gone(pid: u32) {
    let start = Instant::now();
    while !is_gone(pid) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "process {pid} still alive"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Count our connection files in the temporary directory.
fn connection_files() -> usize {
    std::fs::read_dir(std::env::temp_dir())
        .expect("temp dir lists")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("europa-kernel-") && name.ends_with(".json"))
        })
        .count()
}

/// Default launch arguments for the tests.
fn launch() -> KernelLaunch {
    KernelLaunch::new(python(), "python3")
}

/// Spawn a kernel or fail the test.
async fn spawn(launch: KernelLaunch) -> LocalKernel {
    LocalKernel::spawn(launch)
        .await
        .unwrap_or_else(|error| panic!("spawns: {error}"))
        .0
}

/// Send `sig` to one process.
fn signal(pid: u32, sig: i32) {
    // SAFETY: `kill` only sends the signal to that one process.
    unsafe { libc::kill(pid as i32, sig) };
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn spawn_and_info() {
    let (kernel, info) = LocalKernel::spawn(launch())
        .await
        .unwrap_or_else(|error| panic!("spawns: {error}"));
    assert_eq!(info.language.name, "python");
    let mut again = kernel.kernel_info().await.expect("info");
    assert_eq!(again.language.name, "python");
    // The banner rotates tips on every call, so compare the rest.
    let mut expected = info.clone();
    expected.banner.clear();
    again.banner.clear();
    assert_eq!(again, expected);
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());
    kernel.shutdown().await.expect("second shutdown");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn spawn_failures() {
    let before = connection_files();
    let missing = KernelLaunch::new("/nonexistent-europa-python", "python3");
    let Err(error) = LocalKernel::spawn(missing).await else {
        panic!("missing fails")
    };
    assert_eq!(error.kind, SpawnErrorKind::InterpreterNotFound);
    let dir = tempfile::tempdir().expect("temp dir");
    let bare = KernelLaunch::new(bare_python(dir.path()), "python3");
    let Err(error) = LocalKernel::spawn(bare).await else {
        panic!("bare fails")
    };
    assert_eq!(error.kind, SpawnErrorKind::IpykernelMissing);
    assert!(error.stderr_tail.contains("ipykernel"));
    assert_eq!(connection_files(), before);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn handshake_timeout() {
    let before = connection_files();
    let mut args = launch();
    args.handshake_timeout = Duration::from_millis(1);
    args.port_retries = 0;
    let Err(error) = LocalKernel::spawn(args).await else {
        panic!("times out")
    };
    assert!(matches!(
        error.kind,
        SpawnErrorKind::HandshakeTimeout { .. }
    ));
    assert_eq!(connection_files(), before);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn repeat_spawn() {
    for round in 0..10 {
        let start = Instant::now();
        let (kernel, _) = LocalKernel::spawn(launch())
            .await
            .unwrap_or_else(|error| panic!("round {round} spawns: {error}"));
        kernel
            .kernel_info()
            .await
            .unwrap_or_else(|error| panic!("round {round} info: {error:?}"));
        assert!(start.elapsed() < Duration::from_secs(10));
        let pid = kernel.process_id().expect("running");
        let file = kernel.connection_file().expect("file");
        kernel.shutdown().await.expect("shutdown");
        assert_gone_now(pid);
        assert!(!file.exists());
    }
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn drop_kills() {
    let kernel = spawn(launch()).await;
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    drop(kernel);
    assert!(!file.exists());
    assert_gone(pid);
}

/// A runtime that runs tasks only inside `block_on`.
///
/// Between those calls no task runs, so whatever happens there is the work
/// of synchronous code alone.
fn idle_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

#[ignore]
#[test]
fn drop_kills_without_runtime() {
    let runtime = idle_runtime();
    let kernel = runtime.block_on(spawn(launch()));
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    // Nothing drives the owner task now, so only `Drop` itself can act.
    drop(kernel);
    assert!(!file.exists());
    assert_gone(pid);
    drop(runtime);
}

/// Gather events until the reply and idle for `parent` both arrive.
fn collect_until(
    events: &Receiver<KernelEvent>,
    parent: &MsgId,
    timeout: Duration,
) -> Vec<KernelEvent> {
    let mut out = Vec::new();
    let mut reply_seen = false;
    let mut idle_seen = false;
    let start = Instant::now();
    while !(reply_seen && idle_seen) {
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for {parent:?}"
        );
        match events.recv_timeout(Duration::from_secs(1)) {
            Ok(event) => {
                match &event {
                    KernelEvent::ExecuteReply { parent: p, .. } if p == parent => {
                        reply_seen = true;
                    }
                    KernelEvent::Status {
                        parent: Some(p),
                        state: KernelStatus::Idle,
                    } if p == parent => {
                        idle_seen = true;
                    }
                    _ => {}
                }
                out.push(event);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("channel failed: {error}"),
        }
    }
    out
}

/// One round of executions against a live kernel.
async fn run_execute_sequence(kernel: &LocalKernel, events: &Receiver<KernelEvent>) {
    let hello = kernel.execute("print(\"hi\")").await.expect("sends");
    let got = collect_until(events, &hello, Duration::from_secs(10));
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::Status { parent: Some(p), state: KernelStatus::Busy } if p == &hello
    )));
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::Iopub(IopubMsg::Stream { parent: p, name, text })
            if p == &hello && name == "stdout" && text == "hi\n"
    )));
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::ExecuteReply { parent: p, .. } if p == &hello
    )));
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::Status { parent: Some(p), state: KernelStatus::Idle } if p == &hello
    )));

    let error = kernel.execute("1/0").await.expect("sends");
    let got = collect_until(events, &error, Duration::from_secs(10));
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::Iopub(IopubMsg::Error { parent: p, ename, traceback, .. })
            if p == &error && ename == "ZeroDivisionError" && !traceback.is_empty()
    )));

    let stuck = kernel.execute("input()").await.expect("sends");
    let got = collect_until(events, &stuck, Duration::from_secs(10));
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::Iopub(IopubMsg::Error { parent: p, .. }) if p == &stuck
    )));

    let first = kernel.execute("a = 1").await.expect("sends");
    let second = kernel.execute("a + 1").await.expect("sends");
    collect_until(events, &first, Duration::from_secs(10));
    let got = collect_until(events, &second, Duration::from_secs(10));
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::Iopub(IopubMsg::ExecuteResult { parent: p, .. }) if p == &second
    )));
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn execute_events() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    run_execute_sequence(&kernel, &events).await;
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn execute_events_repeat() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    for _ in 0..10 {
        run_execute_sequence(&kernel, &events).await;
    }
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn dropped_receiver() {
    let mut kernel = spawn(launch()).await;
    drop(kernel.messages());
    for _ in 0..3 {
        kernel.execute("1").await.expect("sends");
    }
    kernel.kernel_info().await.expect("info works");
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());
}

/// Read events until `f` matches one or `timeout` passes.
fn recv_match(
    events: &Receiver<KernelEvent>,
    timeout: Duration,
    mut f: impl FnMut(&KernelEvent) -> bool,
) -> KernelEvent {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < timeout, "timed out waiting for an event");
        match events.recv_timeout(Duration::from_secs(1)) {
            Ok(event) => {
                if f(&event) {
                    return event;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("channel failed: {error}"),
        }
    }
}

/// Drain events until quiet for `settle`.
fn drain(events: &Receiver<KernelEvent>, settle: Duration) -> Vec<KernelEvent> {
    let mut out = Vec::new();
    loop {
        match events.recv_timeout(settle) {
            Ok(event) => out.push(event),
            Err(_) => return out,
        }
    }
}

/// Count the `Died` and `Restarted` events among `events`.
fn lifecycle_counts(events: &[KernelEvent]) -> (usize, usize) {
    let died = events
        .iter()
        .filter(|event| matches!(event, KernelEvent::Died { .. }))
        .count();
    let restarted = events
        .iter()
        .filter(|event| matches!(event, KernelEvent::Restarted { .. }))
        .count();
    (died, restarted)
}

/// Wait until a restart has started a child other than `old_pid`.
async fn wait_for_new_child(kernel: &LocalKernel, old_pid: u32) -> (u32, PathBuf) {
    let start = Instant::now();
    loop {
        if let (Some(pid), Some(file)) = (kernel.process_id(), kernel.connection_file()) {
            if pid != old_pid {
                return (pid, file);
            }
        }
        assert!(start.elapsed() < Duration::from_secs(30), "no new child");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn interrupt_running() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    let running = kernel
        .execute("import time\nprint('started', flush=True)\ntime.sleep(60)")
        .await
        .expect("sends");
    // Interrupt only once the cell itself runs: a SIGINT that lands while the
    // kernel prepares the cell is logged instead of raised in it.
    recv_match(&events, Duration::from_secs(10), |event| {
        matches!(
            event,
            KernelEvent::Iopub(IopubMsg::Stream { parent: p, text, .. })
                if p == &running && text.contains("started")
        )
    });
    kernel.interrupt().await.expect("interrupt");
    let got = recv_match(&events, Duration::from_secs(10), |event| {
        matches!(
            event,
            KernelEvent::Iopub(IopubMsg::Error { parent: p, ename, .. })
                if p == &running && ename == "KeyboardInterrupt"
        )
    });
    assert!(matches!(got, KernelEvent::Iopub(IopubMsg::Error { .. })));
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn restart_flow() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    let old_pid = kernel.process_id().expect("running");
    let old_file = kernel.connection_file().expect("file");
    let kernel = Arc::new(kernel);
    let restarting = Arc::clone(&kernel);
    let restarted = tokio::spawn(async move { restarting.restart().await });
    let mut execute_rejected = false;
    let mut info_rejected = false;
    let mut interrupt_rejected = false;
    let outcome = tokio::time::timeout(Duration::from_secs(30), async {
        while !restarted.is_finished() {
            match kernel.execute("1").await {
                Err(KernelError::Restarting) => {
                    execute_rejected = true;
                    // The restart still runs, so these are turned away too
                    // unless it ends right now.
                    match kernel.kernel_info().await {
                        Err(KernelError::Restarting) => info_rejected = true,
                        Ok(_) => {}
                        Err(error) => panic!("unexpected info failure: {error:?}"),
                    }
                    match kernel.interrupt().await {
                        Err(KernelError::Restarting) => interrupt_rejected = true,
                        Ok(()) => {}
                        Err(error) => panic!("unexpected interrupt failure: {error:?}"),
                    }
                }
                Err(error) => panic!("unexpected execute failure: {error:?}"),
                Ok(_) => {}
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(outcome.is_ok(), "restart takes too long");
    let info = restarted
        .await
        .expect("joins")
        .unwrap_or_else(|error| panic!("restarts: {error}"));
    assert!(
        execute_rejected,
        "expected Restarting while restart runs; restart may have finished before any execute was rejected"
    );
    assert!(
        info_rejected,
        "expected kernel_info to fail with Restarting"
    );
    assert!(
        interrupt_rejected,
        "expected interrupt to fail with Restarting"
    );
    assert_eq!(info.language.name, "python");
    let new_pid = kernel.process_id().expect("running");
    assert_ne!(new_pid, old_pid);
    assert_gone_now(old_pid);
    let new_file = kernel.connection_file().expect("file");
    assert_ne!(new_file, old_file);
    assert!(!old_file.exists());
    let drained = drain(&events, Duration::from_millis(500));
    assert_eq!(
        lifecycle_counts(&drained),
        (0, 1),
        "one Restarted and no Died"
    );
    let again = kernel.execute("print(1)").await.expect("sends");
    collect_until(&events, &again, Duration::from_secs(10));
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    let kernel = Arc::try_unwrap(kernel).unwrap_or_else(|_| panic!("sole owner"));
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn restart_during_restart() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut kernel = spawn(KernelLaunch::new(slow_python(dir.path()), "python3")).await;
    let events = kernel.messages().expect("channel");
    let kernel = Arc::new(kernel);
    let restarting = Arc::clone(&kernel);
    let restarted = tokio::spawn(async move { restarting.restart().await });
    // The new child sleeps a second before it starts, so the restart still
    // runs here.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = kernel.restart().await;
    assert!(
        matches!(second, Err(KernelError::Restarting)),
        "a second restart is turned away, got {second:?}"
    );
    restarted
        .await
        .expect("joins")
        .unwrap_or_else(|error| panic!("restarts: {error}"));
    assert_eq!(
        lifecycle_counts(&drain(&events, Duration::from_millis(500))),
        (0, 1),
        "only the first restart runs"
    );
    let pid = kernel.process_id().expect("running");
    let kernel = Arc::try_unwrap(kernel).unwrap_or_else(|_| panic!("sole owner"));
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
}

/// Whether `event` is output, a reply, or a status of the run `parent`.
fn reports_on(event: &KernelEvent, parent: &MsgId) -> bool {
    match event {
        KernelEvent::Iopub(IopubMsg::Stream { parent: p, .. })
        | KernelEvent::ExecuteReply { parent: p, .. }
        | KernelEvent::Status {
            parent: Some(p), ..
        } => p == parent,
        _ => false,
    }
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn restart_drops_old_runs() {
    let mut args = launch();
    args.shutdown_grace = Duration::from_secs(1);
    let mut kernel = spawn(args).await;
    let events = kernel.messages().expect("channel");
    let running = kernel
        // One write, so the marker never arrives split from its newline. The
        // run keeps printing, so the old kernel still sends output while the
        // restart stops it.
        .execute(
            "import sys, time\nsys.stdout.write('started\\n')\nsys.stdout.flush()\nwhile True:\n    print('tick', flush=True)\n    time.sleep(0.05)",
        )
        .await
        .expect("sends");
    recv_match(&events, Duration::from_secs(10), |event| {
        matches!(
            event,
            KernelEvent::Iopub(IopubMsg::Stream { parent: p, text, .. })
                if p == &running && text.contains("started")
        )
    });
    kernel
        .restart()
        .await
        .unwrap_or_else(|error| panic!("restarts: {error}"));
    // Ticks routed before the restart began may come first; skip them.
    recv_match(&events, Duration::from_secs(5), |event| {
        matches!(event, KernelEvent::Restarted { .. })
    });
    // Anything of the old generation that still passed would show up here.
    let later = drain(&events, Duration::from_millis(2500));
    assert!(
        !later.iter().any(|event| reports_on(event, &running)),
        "the old run reports after the restart: {later:?}"
    );
    let pid = kernel.process_id().expect("running");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn restart_stuck_kernel() {
    let mut args = launch();
    args.request_timeout = Duration::from_secs(30);
    args.shutdown_grace = Duration::from_secs(1);
    let mut kernel = spawn(args).await;
    let events = kernel.messages().expect("channel");
    let old_pid = kernel.process_id().expect("running");
    let old_file = kernel.connection_file().expect("file");
    // A stopped kernel answers neither the request nor the shutdown request.
    signal(old_pid, libc::SIGSTOP);
    let waiting = kernel.kernel_info();
    // Let the owner send the request before the restart begins.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let start = Instant::now();
    let info = kernel
        .restart()
        .await
        .unwrap_or_else(|error| panic!("restarts: {error}"));
    let waited = waiting.await;
    assert!(
        matches!(waited, Err(KernelError::Restarting)),
        "the waiting request fails with Restarting, got {waited:?}"
    );
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(900) && took < Duration::from_secs(20),
        "restart took {took:?} with a one second grace"
    );
    assert_eq!(info.language.name, "python");
    assert_ne!(kernel.process_id(), Some(old_pid));
    assert_gone_now(old_pid);
    assert!(!old_file.exists());
    let drained = drain(&events, Duration::from_millis(500));
    assert_eq!(
        lifecycle_counts(&drained),
        (0, 1),
        "one Restarted and no Died"
    );
    kernel.kernel_info().await.expect("the new kernel answers");
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_during_restart() {
    let before = connection_files();
    let dir = tempfile::tempdir().expect("temp dir");
    let kernel = spawn(KernelLaunch::new(slow_python(dir.path()), "python3")).await;
    let old_pid = kernel.process_id().expect("running");
    let old_file = kernel.connection_file().expect("file");
    let kernel = Arc::new(kernel);
    let restarting = Arc::clone(&kernel);
    let restarted = tokio::spawn(async move { restarting.restart().await });
    let (new_pid, new_file) = wait_for_new_child(&kernel, old_pid).await;
    kernel.shutdown().await.expect("shutdown");
    let restart_result = restarted.await.expect("joins");
    assert!(
        matches!(restart_result, Err(KernelError::Closed)),
        "restart is aborted, got {restart_result:?}"
    );
    assert_gone_now(old_pid);
    assert_gone_now(new_pid);
    assert!(!old_file.exists());
    assert!(!new_file.exists());
    assert!(kernel.process_id().is_none());
    assert!(kernel.connection_file().is_none());
    assert_eq!(connection_files(), before);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_while_stopping() {
    let before = connection_files();
    let mut args = launch();
    args.shutdown_grace = Duration::from_secs(30);
    let kernel = spawn(args).await;
    let old_pid = kernel.process_id().expect("running");
    let old_file = kernel.connection_file().expect("file");
    // A stopped kernel ignores the shutdown request, so the restart stays in
    // its stop phase for the whole grace period.
    signal(old_pid, libc::SIGSTOP);
    let kernel = Arc::new(kernel);
    let restarting = Arc::clone(&kernel);
    let restarted = tokio::spawn(async move { restarting.restart().await });
    let start = Instant::now();
    while !matches!(kernel.execute("1").await, Err(KernelError::Restarting)) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "restart never began"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let start = Instant::now();
    kernel.shutdown().await.expect("shutdown");
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "shutdown waited out the grace period"
    );
    let restart_result = restarted.await.expect("joins");
    assert!(
        matches!(restart_result, Err(KernelError::Closed)),
        "restart is aborted, got {restart_result:?}"
    );
    assert_gone_now(old_pid);
    assert!(!old_file.exists());
    assert!(kernel.process_id().is_none());
    assert_eq!(connection_files(), before);
}

#[ignore]
#[test]
fn drop_during_restart() {
    let before = connection_files();
    let dir = tempfile::tempdir().expect("temp dir");
    let runtime = idle_runtime();
    let kernel = runtime.block_on(spawn(KernelLaunch::new(slow_python(dir.path()), "python3")));
    let old_pid = kernel.process_id().expect("running");
    // The restart is queued at the call, so its future is not needed.
    drop(kernel.restart());
    let (new_pid, new_file) = runtime.block_on(async {
        let child = wait_for_new_child(&kernel, old_pid).await;
        assert!(matches!(
            kernel.execute("1").await,
            Err(KernelError::Restarting)
        ));
        child
    });
    // The restart task now sits in its handshake, and nothing drives it, so
    // only `Drop` itself can stop the new child.
    drop(kernel);
    assert!(!new_file.exists());
    assert_gone(new_pid);
    assert_gone(old_pid);
    drop(runtime);
    assert_eq!(connection_files(), before);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn spawn_dropped_during_handshake() {
    let before = connection_files();
    let dir = tempfile::tempdir().expect("temp dir");
    let pid_file = dir.path().join("pid");
    let slow = script(
        dir.path(),
        "pid-python",
        &format!(
            "echo $$ > '{}'\nsleep 1\nexec '{}' \"$@\"",
            pid_file.display(),
            python().display()
        ),
    );
    let wrote_pid = async {
        loop {
            let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if let Some(pid) = text.strip_suffix('\n').and_then(|pid| pid.parse().ok()) {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    // The script sleeps after writing its pid, so the spawn is still in its
    // handshake when the pid wins and the spawn future is dropped.
    let pid: u32 = tokio::select! {
        spawned = LocalKernel::spawn(KernelLaunch::new(&slow, "python3")) => {
            panic!("the spawn finished first: {:?}", spawned.map(|_| ()))
        }
        pid = tokio::time::timeout(Duration::from_secs(10), wrote_pid) => {
            pid.expect("the script writes its pid")
        }
    };
    assert_gone(pid);
    assert_eq!(connection_files(), before);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn death_and_recover() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    // A stopped kernel cannot answer, so the request still waits when the
    // kernel dies.
    signal(pid, libc::SIGSTOP);
    let waiting = kernel.kernel_info();
    tokio::time::sleep(Duration::from_millis(200)).await;
    signal(pid, libc::SIGKILL);
    let start = Instant::now();
    let waited = waiting.await;
    assert!(
        matches!(waited, Err(KernelError::Dead { .. })),
        "the waiting request fails with Dead, got {waited:?}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "the waiting request outlived the death"
    );
    let got = recv_match(&events, Duration::from_secs(10), |event| {
        matches!(event, KernelEvent::Died { .. })
    });
    assert!(
        matches!(
            got,
            KernelEvent::Died {
                exit: ProcessExit::Signal(9),
                ..
            }
        ),
        "got {got:?}"
    );
    assert_gone_now(pid);
    assert!(!file.exists());
    assert_eq!(
        lifecycle_counts(&drain(&events, Duration::from_millis(500))),
        (0, 0),
        "exactly one Died"
    );
    assert!(matches!(
        kernel.execute("1").await,
        Err(KernelError::Dead { .. })
    ));
    assert!(matches!(
        kernel.kernel_info().await,
        Err(KernelError::Dead { .. })
    ));
    assert!(matches!(
        kernel.interrupt().await,
        Err(KernelError::Dead { .. })
    ));
    assert!(kernel.connection_file().is_none());
    let info = kernel
        .restart()
        .await
        .unwrap_or_else(|error| panic!("recovers: {error}"));
    assert_eq!(info.language.name, "python");
    recv_match(&events, Duration::from_secs(10), |event| {
        matches!(event, KernelEvent::Restarted { .. })
    });
    kernel.execute("1").await.expect("runs again");
    kernel.kernel_info().await.expect("info again");
    let pid = kernel.process_id().expect("running");
    signal(pid, libc::SIGKILL);
    recv_match(&events, Duration::from_secs(10), |event| {
        matches!(event, KernelEvent::Died { .. })
    });
    kernel.shutdown().await.expect("shutdown after death");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn restart_failure() {
    let before = connection_files();
    let dir = tempfile::tempdir().expect("temp dir");
    let flag = dir.path().join("fail");
    let wrapper = script(
        dir.path(),
        "python-wrapper",
        &format!(
            "if [ -e '{}' ]; then exit 3; fi\nexec '{}' \"$@\"",
            flag.display(),
            python().display()
        ),
    );
    let mut kernel = spawn(KernelLaunch::new(&wrapper, "python3")).await;
    let events = kernel.messages().expect("channel");
    let old_pid = kernel.process_id().expect("running");
    let old_file = kernel.connection_file().expect("file");

    // The new child starts and exits before its handshake.
    std::fs::write(&flag, "").expect("writes flag");
    let error = kernel.restart().await.expect_err("restart fails");
    assert!(
        matches!(
            error,
            KernelError::Spawn(SpawnError {
                kind: SpawnErrorKind::EarlyExit {
                    exit: ProcessExit::Code(3)
                },
                ..
            })
        ),
        "got {error:?}"
    );
    assert_gone_now(old_pid);
    assert!(!old_file.exists());
    assert!(
        kernel.process_id().is_none(),
        "no child after failed restart"
    );
    assert!(matches!(
        kernel.execute("1").await,
        Err(KernelError::Dead { .. })
    ));

    // The interpreter is gone, so restarting from dead fails before a child
    // starts.
    std::fs::remove_file(&wrapper).expect("removes wrapper");
    let error = kernel.restart().await.expect_err("restart fails again");
    assert!(
        matches!(
            error,
            KernelError::Spawn(SpawnError {
                kind: SpawnErrorKind::InterpreterNotFound,
                ..
            })
        ),
        "got {error:?}"
    );
    assert!(matches!(
        kernel.execute("1").await,
        Err(KernelError::Dead { .. })
    ));
    assert_eq!(
        lifecycle_counts(&drain(&events, Duration::from_millis(500))),
        (0, 0),
        "failed restarts emit neither Died nor Restarted"
    );
    kernel.shutdown().await.expect("shutdown");
    assert_eq!(connection_files(), before);
}

/// Set for the child of [`kill_all`].
const KILL_ALL_CHILD: &str = "EUROPA_KERNEL_KILL_ALL_CHILD";

/// Run the ignored test `name` of this binary in a process of its own with
/// `env` set, and assert that it ran and passed.
fn run_child(name: &str, env: &[(&str, &std::ffi::OsStr)]) {
    let output = std::process::Command::new(std::env::current_exe().expect("exe"))
        .args(["--exact", name, "--ignored", "--nocapture"])
        .envs(env.iter().copied())
        .env("EUROPA_KERNEL_PYTHON", python())
        .output()
        .expect("runs the child");
    let printed = String::from_utf8_lossy(&output.stdout);
    // A child may end the process itself, before the summary of the tests.
    assert!(
        output.status.success() && printed.contains("running 1 test"),
        "{name} failed:\n{printed}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `kill_all_kernels` stops the process from starting kernels, so the check
/// runs in a child of this test binary.
#[ignore]
#[test]
fn kill_all() {
    run_child("kill_all_child", &[(KILL_ALL_CHILD, "1".as_ref())]);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn kill_all_child() {
    if std::env::var_os(KILL_ALL_CHILD).is_none() {
        return;
    }
    let mut first = spawn(launch()).await;
    let mut second = spawn(launch()).await;
    let _ = first.messages();
    let _ = second.messages();
    let replaced = first.process_id().expect("running");
    // A restarted generation must be registered as well.
    first
        .restart()
        .await
        .unwrap_or_else(|error| panic!("restarts: {error}"));
    let first_pid = first.process_id().expect("running");
    assert_ne!(first_pid, replaced);
    let second_pid = second.process_id().expect("running");
    let first_file = first.connection_file().expect("file");
    let second_file = second.connection_file().expect("file");
    kill_all_kernels();
    // Checked at once, before the owners notice the deaths and clean up.
    assert!(!first_file.exists());
    assert!(!second_file.exists());
    assert_gone(first_pid);
    assert_gone(second_pid);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn unbounded_request_timeout() {
    let mut args = launch();
    args.request_timeout = Duration::MAX;
    let kernel = spawn(args).await;
    // `kernel_info` has no deadline here, so bound it in the test to fail
    // rather than hang if a reply is lost. An interrupt has one of its own.
    let bounded = Duration::from_secs(30);
    tokio::time::timeout(bounded, kernel.kernel_info())
        .await
        .expect("info answers")
        .expect("info");
    tokio::time::timeout(bounded, kernel.interrupt())
        .await
        .expect("interrupt answers")
        .expect("interrupt");
    tokio::time::timeout(bounded, kernel.kernel_info())
        .await
        .expect("info answers after interrupt")
        .expect("info after interrupt");
    let pid = kernel.process_id().expect("running");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn request_timeout() {
    let mut args = launch();
    args.request_timeout = Duration::from_secs(1);
    args.shutdown_grace = Duration::from_secs(1);

    let mut kernel = spawn(args.clone()).await;
    let events = kernel.messages().expect("channel");
    let pid = kernel.process_id().expect("running");
    signal(pid, libc::SIGSTOP);
    let start = Instant::now();
    assert!(matches!(
        kernel.kernel_info().await,
        Err(KernelError::Timeout {
            op: KernelOp::KernelInfo
        })
    ));
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_secs(5),
        "info waited {waited:?}"
    );
    signal(pid, libc::SIGCONT);
    // The resumed kernel first answers the request that already timed out,
    // which can take longer than the one-second timeout on a slow runner.
    let resumed = Instant::now();
    loop {
        match kernel.kernel_info().await {
            Ok(_) => break,
            Err(KernelError::Timeout { .. }) if resumed.elapsed() < Duration::from_secs(10) => {}
            Err(error) => panic!("info after resume: {error:?}"),
        }
    }
    assert_eq!(
        lifecycle_counts(&drain(&events, Duration::from_millis(500))),
        (0, 0),
        "a timeout is no death"
    );
    let file = kernel.connection_file().expect("file");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert!(!file.exists());

    // This kernel never resumes, so the interrupt it receives is never
    // handled, and shutdown has to kill it after the grace period.
    let stuck = spawn(args).await;
    let stuck_pid = stuck.process_id().expect("running");
    let stuck_file = stuck.connection_file().expect("file");
    signal(stuck_pid, libc::SIGSTOP);
    let start = Instant::now();
    assert!(matches!(
        stuck.interrupt().await,
        Err(KernelError::Timeout {
            op: KernelOp::Interrupt
        })
    ));
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_secs(5),
        "interrupt waited {waited:?}"
    );
    // A request still waiting when the kernel closes ends either way, by its
    // own deadline or by the close.
    let pending = stuck.kernel_info();
    let start = Instant::now();
    stuck.shutdown().await.expect("forced shutdown");
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_secs(10),
        "shutdown took {waited:?}"
    );
    let pending = pending.await;
    assert!(
        matches!(
            pending,
            Err(KernelError::Closed
                | KernelError::Timeout {
                    op: KernelOp::KernelInfo
                })
        ),
        "a request waiting at close fails with Closed or Timeout, got {pending:?}"
    );
    assert_gone_now(stuck_pid);
    assert!(!stuck_file.exists());
}

/// Cleans up after a kernel whose parent was killed, even when the test
/// fails.
struct OrphanCleanup {
    /// Kernel group to kill, until the test has seen the kernel end.
    pid: Option<u32>,
    /// Connection file that nobody else is left to remove.
    file: PathBuf,
}

impl Drop for OrphanCleanup {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            // SAFETY: `killpg` only sends the signal to that group.
            unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
        }
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Kills and reaps a child process when dropped.
struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Kill a child copy of this test binary and wait for its kernel to go.
async fn run_sigkill_probe(extra_env: Option<(&str, &str)>) {
    let exe = std::env::current_exe().expect("exe");
    let mut command = std::process::Command::new(exe);
    command
        .args([
            "--exact",
            "survives_parent_sigkill_child",
            "--ignored",
            "--nocapture",
        ])
        .env("EUROPA_KERNEL_SIGKILL_CHILD", "1")
        .env("EUROPA_KERNEL_PYTHON", python())
        .stdout(std::process::Stdio::piped());
    if let Some((key, value)) = extra_env {
        command.env(key, value);
    }
    let mut child = KillOnDrop(command.spawn().expect("spawns child"));
    let stdout = child.0.stdout.take().expect("piped");
    let mut kernel_file = None;
    let mut kernel_pid = None;
    for line in BufReader::new(stdout).lines() {
        let line = line.expect("reads");
        // libtest may print the test name in front of our text on one line.
        if let Some((_, file)) = line.split_once("kernel-file=") {
            kernel_file = Some(PathBuf::from(file.trim()));
        }
        if let Some((_, pid)) = line.split_once("kernel-pid=") {
            kernel_pid = Some(pid.trim().parse::<u32>().expect("number"));
            break;
        }
    }
    let kernel_pid = kernel_pid.expect("pid line");
    let mut orphan = OrphanCleanup {
        pid: Some(kernel_pid),
        file: kernel_file.expect("file line"),
    };
    signal(child.0.id(), libc::SIGKILL);
    let _ = child.0.wait();
    let start = Instant::now();
    while !is_gone(kernel_pid) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "kernel {kernel_pid} survives parent SIGKILL"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    orphan.pid = None;
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn survives_parent_sigkill() {
    run_sigkill_probe(None).await;
}

#[cfg(target_os = "linux")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn survives_parent_sigkill_pdeathsig() {
    run_sigkill_probe(Some(("EUROPA_KERNEL_TEST_NO_JPY_PARENT_PID", "1"))).await;
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn survives_parent_sigkill_child() {
    if std::env::var_os("EUROPA_KERNEL_SIGKILL_CHILD").is_none() {
        return;
    }
    let kernel = spawn(launch()).await;
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    println!("kernel-file={}", file.display());
    println!("kernel-pid={pid}");
    std::io::stdout().flush().expect("flush");
    tokio::time::sleep(Duration::from_secs(60)).await;
    drop(kernel);
}

/// Run `code` and return what it printed to standard output.
async fn printed(kernel: &LocalKernel, events: &Receiver<KernelEvent>, code: &str) -> String {
    let id = kernel.execute(code).await.expect("sends");
    let got = collect_until(events, &id, Duration::from_secs(10));
    assert!(
        !got.iter()
            .any(|event| matches!(event, KernelEvent::Iopub(IopubMsg::Error { .. }))),
        "{code}: {got:?}"
    );
    got.into_iter()
        .filter_map(|event| match event {
            KernelEvent::Iopub(IopubMsg::Stream { parent, name, text })
                if parent == id && name == "stdout" =>
            {
                Some(text)
            }
            _ => None,
        })
        .collect()
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn runs_in_the_given_directory() {
    // A space and Japanese, and files that would shadow the launcher.
    let dir = tempfile::Builder::new()
        .prefix("europa 作業 ")
        .tempdir()
        .expect("temp dir");
    std::fs::write(dir.path().join("data.csv"), "a,b\n").expect("writes");
    std::fs::write(dir.path().join("helper.py"), "VALUE = 42\n").expect("writes");
    for name in ["ipykernel_launcher.py", "runpy.py"] {
        std::fs::write(dir.path().join(name), "raise RuntimeError('shadowed')\n").expect("writes");
    }
    let here = std::fs::canonicalize(dir.path()).expect("resolves");

    let mut args = launch();
    args.cwd = Some(dir.path().to_path_buf());
    let mut kernel = spawn(args).await;
    let events = kernel.messages().expect("events");
    let cwd = "import os\nprint(os.getcwd())";
    let line = format!("{}\n", here.display());
    assert_eq!(printed(&kernel, &events, cwd).await, line);
    // `!` runs through a pseudo terminal, which ends lines with `\r\n`.
    assert_eq!(
        printed(&kernel, &events, "!pwd")
            .await
            .replace("\r\n", "\n"),
        line
    );
    assert_eq!(
        printed(&kernel, &events, "print(open('data.csv').read(), end='')").await,
        "a,b\n"
    );
    assert_eq!(
        printed(&kernel, &events, "import helper\nprint(helper.VALUE)").await,
        "42\n"
    );
    kernel.restart().await.expect("restarts");
    assert_eq!(printed(&kernel, &events, cwd).await, line);
    kernel.shutdown().await.expect("shutdown");

    // Without a directory, the kernel runs where the caller does.
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("events");
    let current =
        std::fs::canonicalize(std::env::current_dir().expect("current dir")).expect("resolves");
    assert_eq!(
        printed(&kernel, &events, cwd).await,
        format!("{}\n", current.display())
    );
    kernel.shutdown().await.expect("shutdown");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn relative_python_path_counts_from_the_given_directory() {
    let dir = tempfile::tempdir().expect("temp dir");
    for (name, value) in [("first/a.py", 1), ("lib/a.py", 2), ("lib/b.py", 3)] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("creates");
        std::fs::write(path, format!("VALUE = {value}\n")).expect("writes");
    }
    let mut args = launch();
    args.cwd = Some(dir.path().to_path_buf());
    let entries = [dir.path().join("first"), PathBuf::from("lib")];
    let entries = std::env::join_paths(entries).expect("joins");
    // Kernels inherit the environment of the test, and these tests run one at a
    // time.
    let before = std::env::var_os("PYTHONPATH");
    std::env::set_var("PYTHONPATH", &entries);
    let spawned = LocalKernel::spawn(args).await;
    match before {
        Some(before) => std::env::set_var("PYTHONPATH", before),
        None => std::env::remove_var("PYTHONPATH"),
    }
    let (mut kernel, _) = spawned.unwrap_or_else(|error| panic!("spawns: {error}"));
    let events = kernel.messages().expect("events");
    assert_eq!(
        printed(&kernel, &events, "import a, b\nprint(a.VALUE, b.VALUE)").await,
        "1 3\n"
    );
    // The variable itself stays as the user wrote it.
    let variable = "import os\nprint(os.environ['PYTHONPATH'])";
    assert_eq!(
        printed(&kernel, &events, variable).await,
        format!("{}\n", entries.display())
    );
    kernel.shutdown().await.expect("shutdown");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn shim_keeps_the_version_of_the_root() {
    let dir = tempfile::tempdir().expect("temp dir");
    let shim = script(
        dir.path(),
        "shim",
        &format!(
            "if [ \"$PWD\" = / ]; then export EUROPA_SHIM=root; else export EUROPA_SHIM=other; fi\n\
             exec '{}' \"$@\"",
            python().display()
        ),
    );
    let mut args = KernelLaunch::new(shim, "python3");
    args.cwd = Some(dir.path().to_path_buf());
    let mut kernel = spawn(args).await;
    let events = kernel.messages().expect("events");
    assert_eq!(
        printed(
            &kernel,
            &events,
            "import os\nprint(os.environ['EUROPA_SHIM'])"
        )
        .await,
        "root\n"
    );
    kernel.shutdown().await.expect("shutdown");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn first_request_is_answered() {
    for round in 0..30 {
        let mut kernel = spawn(launch()).await;
        let events = kernel.messages().expect("events");
        let id = kernel
            .execute("1")
            .await
            .unwrap_or_else(|error| panic!("round {round} sends: {error}"));
        collect_until(&events, &id, Duration::from_secs(10));
        kernel.shutdown().await.expect("shutdown");
    }
}

/// Wait until the file at `path` exists.
async fn wait_for_file(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{} never appeared",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Ask a busy kernel to stop the way a viewer quits, and return how long it
/// took: interrupt without waiting for the reply, then shut down.
async fn interrupt_and_shutdown(kernel: &LocalKernel) -> Duration {
    let pid = kernel.process_id().expect("running");
    let file = kernel.connection_file().expect("file");
    let start = Instant::now();
    drop(kernel.interrupt());
    kernel.shutdown().await.expect("shutdown");
    let took = start.elapsed();
    assert_gone_now(pid);
    assert!(!file.exists());
    took
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn interrupt_then_shutdown() {
    let dir = tempfile::tempdir().expect("temp dir");

    // The interrupt reaches the running cell, whose cleanup then runs.
    let mark = dir.path().join("mark");
    let kernel = spawn(launch()).await;
    kernel
        .execute(&format!(
            "import pathlib, time\nmark = pathlib.Path(r'{}')\nmark.write_text('x')\n\
             try:\n    time.sleep(60)\nfinally:\n    mark.unlink()",
            mark.display()
        ))
        .await
        .expect("sends");
    wait_for_file(&mark).await;
    let took = interrupt_and_shutdown(&kernel).await;
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(!mark.exists(), "the finally clause did not run");

    // A cell that ignores the interrupt is killed after the grace period.
    let ready = dir.path().join("ready");
    let kernel = spawn(launch()).await;
    kernel
        .execute(&format!(
            "import pathlib, signal, time\nsignal.signal(signal.SIGINT, signal.SIG_IGN)\n\
             pathlib.Path(r'{}').write_text('x')\ntime.sleep(60)",
            ready.display()
        ))
        .await
        .expect("sends");
    wait_for_file(&ready).await;
    let took = interrupt_and_shutdown(&kernel).await;
    assert!(took < Duration::from_secs(6), "{took:?}");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn a_frozen_kernel_is_reported_and_so_is_its_return() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    let pid = kernel.process_id().expect("running");
    let id = kernel
        .execute("import time\nfor i in range(30):\n    print(i, flush=True)\n    time.sleep(0.2)")
        .await
        .expect("sends");
    let mut seen = Vec::new();
    recv_match(&events, Duration::from_secs(10), |event| {
        seen.push(event.clone());
        matches!(event, KernelEvent::Iopub(IopubMsg::Stream { parent, .. }) if *parent == id)
    });
    // A stopped process echoes nothing, unlike one that computes.
    signal(pid, libc::SIGSTOP);
    let stopped = Instant::now();
    recv_match(&events, Duration::from_secs(10), |event| {
        seen.push(event.clone());
        *event == KernelEvent::Unresponsive
    });
    println!("unresponsive after {:?}", stopped.elapsed());
    signal(pid, libc::SIGCONT);
    let resumed = Instant::now();
    recv_match(&events, Duration::from_secs(5), |event| {
        seen.push(event.clone());
        *event == KernelEvent::Responsive
    });
    println!("responsive after {:?}", resumed.elapsed());
    seen.extend(collect_until(&events, &id, Duration::from_secs(20)));
    seen.extend(drain(&events, Duration::from_millis(1500)));

    let printed: String = seen
        .iter()
        .filter_map(|event| match event {
            KernelEvent::Iopub(IopubMsg::Stream { parent, text, .. }) if *parent == id => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect();
    let expected: String = (0..30).map(|i| format!("{i}\n")).collect();
    assert_eq!(printed, expected, "the cell did not go on");
    assert_eq!(lifecycle_counts(&seen), (0, 0), "no death and no restart");
    let silences = seen
        .iter()
        .filter(|event| **event == KernelEvent::Unresponsive)
        .count();
    assert_eq!(silences, 1, "{seen:?}");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_kernel_is_not_reported() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    // `PyDLL` keeps the GIL for the whole call, unlike `CDLL`, so the first 20
    // seconds run no Python thread at all; the sums after it hold it in turns.
    let id = kernel
        .execute(
            "import ctypes, time\n\
             ctypes.PyDLL(None).sleep(20)\n\
             end = time.monotonic() + 40\n\
             while time.monotonic() < end:\n    sum(range(10**7))",
        )
        .await
        .expect("sends");
    let got = collect_until(&events, &id, Duration::from_secs(120));
    assert!(
        !got.contains(&KernelEvent::Unresponsive),
        "a busy kernel reads as silent: {got:?}"
    );
    assert!(got.iter().any(|event| matches!(
        event,
        KernelEvent::ExecuteReply {
            status: ReplyStatus::Ok,
            ..
        }
    )));
    kernel.shutdown().await.expect("shutdown");
}

/// Wait for the run `id` to print `marker` on standard output, returning the
/// text it printed up to then.
fn printed_until(events: &Receiver<KernelEvent>, id: &MsgId, marker: &str) -> String {
    let mut printed = String::new();
    recv_match(events, Duration::from_secs(10), |event| {
        if let KernelEvent::Iopub(IopubMsg::Stream { parent, text, .. }) = event {
            if parent == id {
                printed.push_str(text);
            }
        }
        printed.contains(marker)
    });
    printed
}

/// Whether `got` holds the `KeyboardInterrupt` and the failed reply of `id`.
fn interrupted(got: &[KernelEvent], id: &MsgId) -> bool {
    let error = got.iter().any(|event| {
        matches!(
            event,
            KernelEvent::Iopub(IopubMsg::Error { parent, ename, .. })
                if parent == id && ename == "KeyboardInterrupt"
        )
    });
    let reply = got.iter().any(|event| {
        matches!(
            event,
            KernelEvent::ExecuteReply { parent, status: ReplyStatus::Error, .. } if parent == id
        )
    });
    error && reply
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn interrupts_a_sleep_loop_every_time() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    printed(&kernel, &events, "import time\nx = 42").await;
    for round in 0..20 {
        let id = kernel
            .execute("print('started', flush=True)\nwhile True:\n    time.sleep(0.1)")
            .await
            .expect("sends");
        printed_until(&events, &id, "started");
        let start = Instant::now();
        kernel
            .interrupt()
            .await
            .unwrap_or_else(|error| panic!("round {round} interrupts: {error:?}"));
        let got = collect_until(&events, &id, Duration::from_secs(10));
        let took = start.elapsed();
        assert!(interrupted(&got, &id), "round {round}: {got:?}");
        assert!(took < Duration::from_secs(2), "round {round} took {took:?}");
    }
    assert_eq!(printed(&kernel, &events, "print(x)").await, "42\n");
    kernel.shutdown().await.expect("shutdown");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn interrupts_the_processes_of_a_cell() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    let id = kernel
        .execute(
            "import subprocess\n\
             child = subprocess.Popen(['sleep', '60'])\n\
             print(child.pid, flush=True)\n\
             child.wait()",
        )
        .await
        .expect("sends");
    let printed = printed_until(&events, &id, "\n");
    let pid: u32 = printed.trim().parse().expect("the pid of sleep");
    let start = Instant::now();
    kernel.interrupt().await.expect("interrupt");
    let got = collect_until(&events, &id, Duration::from_secs(10));
    assert!(interrupted(&got, &id), "{got:?}");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert_gone(pid);
    kernel.shutdown().await.expect("shutdown");
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn interrupts_without_the_control_channel() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    // Without its handler, the control thread never answers the request, as
    // when an extension holds the GIL.
    let id = kernel
        .execute(
            "get_ipython().kernel.control_handlers.pop('interrupt_request')\n\
             import subprocess\n\
             child = subprocess.Popen(['sleep', '60'])\n\
             print(child.pid, flush=True)\n\
             child.wait()",
        )
        .await
        .expect("sends");
    let printed = printed_until(&events, &id, "\n");
    let pid: u32 = printed.trim().parse().expect("the pid of sleep");
    let interrupt = kernel.interrupt();
    recv_match(&events, Duration::from_secs(4), |event| {
        matches!(
            event,
            KernelEvent::Iopub(IopubMsg::Error { parent, ename, .. })
                if *parent == id && ename == "KeyboardInterrupt"
        )
    });
    interrupt.await.expect("interrupt");
    // The signal reaches the processes of the cell as the request does.
    assert_gone(pid);
    kernel.shutdown().await.expect("shutdown");
}

/// How one run ended after it was interrupted.
#[derive(Default)]
struct Ending {
    reply: bool,
    idle: bool,
    died: bool,
}

impl Ending {
    fn any(&self) -> bool {
        self.reply || self.idle || self.died
    }

    /// Read events for up to `wait`, and for up to a second more once a reply
    /// or an idle status of `id` arrived without the other.
    fn read(&mut self, events: &Receiver<KernelEvent>, id: &MsgId, wait: Duration) {
        let mut deadline = Instant::now() + wait;
        while !(self.reply && self.idle) && !self.died {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(event) = events.recv_timeout(left) else {
                return;
            };
            match event {
                KernelEvent::ExecuteReply { parent, .. } if parent == *id => self.reply = true,
                KernelEvent::Status {
                    parent: Some(parent),
                    state: KernelStatus::Idle,
                } if parent == *id => self.idle = true,
                KernelEvent::Died { .. } => self.died = true,
                _ => continue,
            }
            deadline = Instant::now() + Duration::from_secs(1);
        }
    }
}

/// Start a new kernel in place of one that an interrupt ended.
async fn revive(kernel: &LocalKernel, events: &Receiver<KernelEvent>) {
    kernel.restart().await.expect("restarts");
    recv_match(events, Duration::from_secs(30), |event| {
        matches!(event, KernelEvent::Restarted { .. })
    });
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn every_interrupted_run_ends() {
    let mut kernel = spawn(launch()).await;
    let events = kernel.messages().expect("channel");
    let (mut only_idle, mut discarded, mut deaths) = (0, 0, 0);
    for round in 0..200_u64 {
        // The first half is interrupted while the kernel prepares the cell, the
        // second half around the cleanup after it.
        let (code, delay) = if round < 100 {
            ("while True: pass", None)
        } else {
            ("pass", Some(Duration::from_millis(round % 21)))
        };
        let id = kernel.execute(code).await.expect("sends");
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        let mut ending = Ending::default();
        for _ in 0..5 {
            // A kernel that the SIGINT ended fails the request, and its death
            // is read below.
            match kernel.interrupt().await {
                Ok(()) | Err(KernelError::Dead { .. }) => {}
                Err(error) => panic!("round {round} interrupts: {error:?}"),
            }
            ending.read(&events, &id, Duration::from_secs(1));
            if ending.any() {
                break;
            }
            discarded += 1;
        }
        assert!(ending.any(), "round {round}: no end after five interrupts");
        if ending.died {
            deaths += 1;
            revive(&kernel, &events).await;
        } else if !ending.reply {
            only_idle += 1;
        }
    }
    println!(
        "runs that went idle without a reply: {only_idle}, \
         interrupts that did nothing: {discarded}, deaths: {deaths}"
    );
    assert!(deaths <= 2, "{deaths} of 200 runs killed the kernel");
    kernel.shutdown().await.expect("shutdown");
}

/// A cell that starts a `sleep` process, prints its pid, and then sleeps for
/// good, ignoring interrupts when `ignores_int` is set.
fn sleeping_cell(ignores_int: bool) -> String {
    let ignore = if ignores_int {
        "signal.signal(signal.SIGINT, signal.SIG_IGN)\n"
    } else {
        ""
    };
    format!(
        "import signal, subprocess, time\n{ignore}\
         child = subprocess.Popen(['sleep', '60'])\n\
         print(child.pid, flush=True)\n\
         while True:\n    time.sleep(0.1)"
    )
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn restarts_a_running_kernel_in_time() {
    for (name, ignores_int, stopped, limit) in [
        ("sleeping", false, false, Duration::from_secs(12)),
        ("ignoring", true, false, Duration::from_secs(16)),
        ("stopped", false, true, Duration::from_secs(16)),
    ] {
        let mut kernel = spawn(launch()).await;
        let events = kernel.messages().expect("channel");
        let old_pid = kernel.process_id().expect("running");
        let old_file = kernel.connection_file().expect("file");
        let id = kernel
            .execute(&sleeping_cell(ignores_int))
            .await
            .expect("sends");
        let sleep_pid: u32 = printed_until(&events, &id, "\n")
            .trim()
            .parse()
            .expect("the pid of sleep");
        if stopped {
            signal(old_pid, libc::SIGSTOP);
        }
        let start = Instant::now();
        // As a viewer restarts a busy kernel: without waiting for the reply.
        drop(kernel.interrupt());
        kernel
            .restart()
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        recv_match(&events, limit, |event| {
            matches!(event, KernelEvent::Restarted { .. })
        });
        let took = start.elapsed();
        println!("{name}: restarted after {took:?}");
        assert!(took < limit, "{name}: {took:?}");
        assert_gone_now(old_pid);
        assert_gone(sleep_pid);
        assert!(!old_file.exists(), "{name}");
        assert_eq!(printed(&kernel, &events, "print(1)").await, "1\n");
        kernel.shutdown().await.expect("shutdown");
    }
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn ten_restarts_leave_one_kernel() {
    let before = connection_files();
    let kernel = spawn(launch()).await;
    let mut old = Vec::new();
    for round in 0..10 {
        old.push(kernel.process_id().expect("running"));
        kernel
            .restart()
            .await
            .unwrap_or_else(|error| panic!("round {round}: {error}"));
    }
    for pid in old {
        assert_gone_now(pid);
    }
    assert_eq!(connection_files(), before + 1);
    let pid = kernel.process_id().expect("running");
    kernel.shutdown().await.expect("shutdown");
    assert_gone_now(pid);
    assert_eq!(connection_files(), before);
}

/// Wait for the pid that a script writes to `path`.
async fn written_pid(path: &Path) -> u32 {
    let start = Instant::now();
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if let Some(pid) = text.strip_suffix('\n').and_then(|pid| pid.parse().ok()) {
            return pid;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no pid written");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Wait at most two seconds until the processes `pids` are gone and there are
/// as many connection files as `before`.
fn assert_dropped(pids: &[u32], before: usize) {
    let start = Instant::now();
    while !pids.iter().all(|&pid| is_gone(pid)) || connection_files() != before {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "left: {:?} alive, {} files",
            pids.iter()
                .filter(|&&pid| !is_gone(pid))
                .collect::<Vec<_>>(),
            connection_files() - before
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_hangs_can_be_dropped() {
    let before = connection_files();
    let dir = tempfile::tempdir().expect("temp dir");
    let pid_file = dir.path().join("pid");
    let hang = format!("echo $$ > '{}'\nexec sleep 600", pid_file.display());

    // A start that hangs in its handshake.
    let stuck = script(dir.path(), "stuck-python", &hang);
    let pid = tokio::select! {
        spawned = LocalKernel::spawn(KernelLaunch::new(&stuck, "python3")) => {
            panic!("the spawn finished: {:?}", spawned.map(|_| ()))
        }
        pid = written_pid(&pid_file) => pid,
    };
    assert_dropped(&[pid], before);

    // A restart that hangs in the handshake of the new kernel.
    std::fs::remove_file(&pid_file).expect("removes");
    let mark = dir.path().join("hang");
    let later = script(
        dir.path(),
        "later-python",
        &format!(
            "if [ -e '{}' ]; then {hang}; fi\nexec '{}' \"$@\"",
            mark.display(),
            python().display()
        ),
    );
    let kernel = spawn(KernelLaunch::new(&later, "python3")).await;
    let old_pid = kernel.process_id().expect("running");
    std::fs::write(&mark, "").expect("writes");
    drop(kernel.restart());
    let new_pid = written_pid(&pid_file).await;
    drop(kernel);
    assert_dropped(&[old_pid, new_pid], before);

    // A restart that still waits for the old kernel to end.
    let ready = dir.path().join("ready");
    let kernel = spawn(launch()).await;
    let pid = kernel.process_id().expect("running");
    kernel
        .execute(&format!(
            "import pathlib, signal, time\n\
             signal.signal(signal.SIGINT, signal.SIG_IGN)\n\
             pathlib.Path(r'{}').write_text('x')\n\
             time.sleep(60)",
            ready.display()
        ))
        .await
        .expect("sends");
    wait_for_file(&ready).await;
    drop(kernel.restart());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!is_gone(pid), "the old kernel did not wait out its grace");
    drop(kernel);
    assert_dropped(&[pid], before);
}

/// Set for the child of [`nothing_is_left_behind`], to the state of the kernel
/// and the way to end it, such as `stopping drop`.
const LEFT_BEHIND: &str = "EUROPA_KERNEL_LEFT_BEHIND";

/// A kernel in every state that is hard to stop, ended in every way, leaves
/// neither a process nor a connection file.
#[ignore]
#[test]
fn nothing_is_left_behind() {
    for state in ["stopping", "starting", "frozen"] {
        for ending in ["shutdown", "drop", "kill_all"] {
            let case = format!("{state} {ending}");
            let dir = tempfile::tempdir().expect("temp dir");
            run_child(
                "nothing_is_left_behind_child",
                &[
                    (LEFT_BEHIND, case.as_ref()),
                    ("TMPDIR", dir.path().as_os_str()),
                ],
            );
            let pids = std::fs::read_to_string(dir.path().join("pids")).expect("reads");
            let pids: Vec<u32> = pids
                .lines()
                .map(|pid| pid.parse().expect("a pid"))
                .collect();
            assert!(!pids.is_empty(), "{case}: no kernel started");
            let connection_files = || {
                std::fs::read_dir(dir.path())
                    .expect("lists")
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.starts_with("europa-kernel-"))
                    .collect::<Vec<_>>()
            };
            let start = Instant::now();
            while !pids.iter().all(|&pid| is_gone(pid)) || !connection_files().is_empty() {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "{case}: {:?} alive, {:?} left",
                    pids.iter()
                        .filter(|&&pid| !is_gone(pid))
                        .collect::<Vec<_>>(),
                    connection_files()
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_left_behind_child() {
    let Some(case) = std::env::var_os(LEFT_BEHIND) else {
        return;
    };
    let case = case.into_string().expect("a case");
    let (state, ending) = case.split_once(' ').expect("a state and an ending");
    let dir = std::env::temp_dir();
    let (pids, slow) = (dir.join("pids"), dir.join("slow"));
    // Every interpreter notes its pid, and one started once `slow` exists hangs.
    let wrapper = script(
        &dir,
        "noting-python",
        &format!(
            "echo $$ >> '{}'\nif [ -e '{}' ]; then exec sleep 600; fi\nexec '{}' \"$@\"",
            pids.display(),
            slow.display(),
            python().display()
        ),
    );
    let mut launch = KernelLaunch::new(&wrapper, "python3");
    launch.shutdown_grace = Duration::from_secs(5);
    let kernel = spawn(launch).await;
    let pid = kernel.process_id().expect("running");
    match state {
        "stopping" => {
            let ready = dir.join("ready");
            kernel
                .execute(&format!(
                    "import pathlib, signal, time\n\
                     signal.signal(signal.SIGINT, signal.SIG_IGN)\n\
                     pathlib.Path(r'{}').write_text('x')\n\
                     time.sleep(60)",
                    ready.display()
                ))
                .await
                .expect("sends");
            wait_for_file(&ready).await;
            drop(kernel.restart());
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        "starting" => {
            std::fs::write(&slow, "").expect("writes");
            drop(kernel.restart());
            let start = Instant::now();
            while std::fs::read_to_string(&pids)
                .expect("reads")
                .lines()
                .count()
                < 2
            {
                assert!(start.elapsed() < Duration::from_secs(10), "no new kernel");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        "frozen" => signal(pid, libc::SIGSTOP),
        other => panic!("no state {other}"),
    }
    match ending {
        "shutdown" => kernel.shutdown().await.expect("shutdown"),
        "drop" => drop(kernel),
        "kill_all" => {
            kill_all_kernels();
            // As the signal thread of a viewer, which ends the program at once.
            std::process::exit(0);
        }
        other => panic!("no ending {other}"),
    }
}

//! Performing effects, without Python.

use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use europa_core::{
    Discovery, DiscoveryError, IopubMsg, KernelError, KernelEvent, KernelLaunch, MsgId,
    PythonSource, SpawnError, SpawnErrorKind,
};
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::Semaphore;

use crate::driver::Event;
use crate::notebook_file::{Baseline, NotebookFile, SaveError};
use crate::runner::{Backend, LocalBackend, Runner};
use crate::session::{Effect, FindError, Msg, Timer};
use crate::tests::common;
use crate::tests::scripted::{
    case_dir, entries, gate, reached, Log, ScriptedBackend, ScriptedKernel,
};

#[tokio::test]
async fn every_search_reads_the_configuration_again() {
    let dir = case_dir("find");
    let config = dir.join("config.toml");
    std::fs::write(&config, "[kernel").expect("write");
    let backend = LocalBackend {
        file: NotebookFile::new(dir.join("nb.ipynb")),
        config: Some(config.clone()),
    };
    let Err(FindError::Config(error)) = backend.find().await else {
        panic!("the broken file is not reported");
    };
    assert_eq!(error.path, config);

    let text = "[kernel]\npython = \"py/bin/python\"\n";
    std::fs::write(&config, text).expect("write");
    let relative = DiscoveryError::ConfigNotAbsolute {
        path: "py/bin/python".into(),
    };
    let expected = Err(FindError::Discovery {
        error: relative,
        config: Some(config),
    });
    assert_eq!(backend.find().await, expected);
}

#[tokio::test]
async fn a_search_starts_at_the_notebook() {
    // The search resolves links, and the temporary directory can be behind one.
    let dir = std::fs::canonicalize(case_dir("find-venv")).expect("resolves");
    let bin = dir.join(".venv/bin");
    std::fs::create_dir_all(&bin).expect("create");
    let python = bin.join("python");
    std::fs::write(&python, "#!/bin/sh\n").expect("write");
    let executable = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(&python, executable).expect("chmod");
    let backend = LocalBackend {
        file: NotebookFile::new(dir.join("nb.ipynb")),
        config: None,
    };
    let mut found = backend.find().await;
    // A `fork` of another test can still hold the script open for writing.
    if !matches!(&found, Ok(found) if found.source == PythonSource::DotVenv) {
        found = backend.find().await;
    }
    let found = found.expect("finds the environment");
    assert_eq!(
        (found.source, found.python),
        (PythonSource::DotVenv, python)
    );
}

fn discovery() -> Discovery {
    Discovery {
        python: "/proj/.venv/bin/python".into(),
        source: PythonSource::DotVenv,
        skipped: Vec::new(),
    }
}

fn launch() -> KernelLaunch {
    KernelLaunch::new("/proj/.venv/bin/python", "python3")
}

fn stream(parent: &str, text: &str) -> KernelEvent {
    KernelEvent::Iopub(IopubMsg::Stream {
        parent: MsgId::new(parent),
        name: "stdout".to_owned(),
        text: text.to_owned(),
    })
}

/// A runner over `backend`, with the receiving ends of its channels.
fn runner(
    backend: ScriptedBackend,
) -> (
    Runner<ScriptedBackend>,
    UnboundedReceiver<Event>,
    UnboundedReceiver<(u64, Msg)>,
) {
    let (events, events_in) = mpsc::unbounded_channel();
    let (kernel_events, kernel_events_in) = mpsc::unbounded_channel();
    let runner = Runner::new(Arc::new(backend), events, kernel_events);
    (runner, events_in, kernel_events_in)
}

/// The next value of `channel`, which has to arrive in time.
async fn next<T>(channel: &mut UnboundedReceiver<T>) -> T {
    let value = tokio::time::timeout(Duration::from_secs(5), channel.recv()).await;
    value.expect("in time").expect("open channel")
}

async fn done(events: &mut UnboundedReceiver<Event>) -> Msg {
    match next(events).await {
        Event::Done { msg, .. } => msg,
        event => panic!("{event:?}"),
    }
}

#[tokio::test]
async fn each_effect_reports_back_once() {
    let log = Log::default();
    let (kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
    let mut backend = ScriptedBackend::new(&log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel));
    let (find_gate, start_gate) = (gate(), gate());
    backend.find_gate = Some(Arc::clone(&find_gate));
    backend.start_gate = Some(Arc::clone(&start_gate));
    let (mut runner, mut events, _kernel_events) = runner(backend);

    // Running an effect returns while its gate is still shut.
    runner.run(Effect::Find);
    find_gate.add_permits(1);
    assert!(matches!(done(&mut events).await, Msg::Found(Ok(_))));
    runner.run(Effect::Start(launch()));
    start_gate.add_permits(1);
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    runner.run(Effect::Execute {
        code: "a".to_owned(),
    });
    let Msg::Sent(Ok(id)) = done(&mut events).await else {
        panic!("no send result");
    };
    assert_eq!(id, MsgId::new("m1"));
    assert!(events.try_recv().is_err(), "each effect reports once");
    assert_eq!(entries(&log), ["find", "start", "execute a"]);
}

#[tokio::test]
async fn the_events_of_the_kernel_arrive_in_order() {
    let log = Log::default();
    let scripted = vec![stream("m1", "one"), stream("m1", "two")];
    let (kernel, sender) = ScriptedKernel::new(&log, vec![("m1", scripted)]);
    let backend = ScriptedBackend::new(&log).starts(Ok(kernel));
    let (mut runner, mut events, mut kernel_events) = runner(backend);

    runner.run(Effect::Start(launch()));
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    runner.run(Effect::Execute {
        code: "a".to_owned(),
    });
    assert!(matches!(done(&mut events).await, Msg::Sent(Ok(_))));
    sender
        .send(stream("m1", "three"))
        .expect("the runner reads");
    for text in ["one", "two", "three"] {
        let (_, msg) = next(&mut kernel_events).await;
        let Msg::Kernel(event) = msg else {
            panic!("{msg:?}");
        };
        assert_eq!(event, stream("m1", text));
    }
}

/// Handing over the events is part of putting the kernel in place, so a start
/// reported too early leads to a send that finds no kernel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_is_reported_once_the_kernel_is_in_place() {
    let log = Log::default();
    let (mut kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
    kernel.messages_take = Duration::from_millis(50);
    let backend = ScriptedBackend::new(&log).starts(Ok(kernel));
    let (mut runner, mut events, _kernel_events) = runner(backend);
    runner.run(Effect::Start(launch()));
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    runner.run(Effect::Execute {
        code: "a".to_owned(),
    });
    let sent = done(&mut events).await;
    assert!(matches!(sent, Msg::Sent(Ok(_))), "{sent:?}");
}

#[tokio::test]
async fn a_send_without_a_kernel_is_still_answered() {
    let log = Log::default();
    let (mut runner, mut events, _kernel_events) = runner(ScriptedBackend::new(&log));
    runner.run(Effect::Execute {
        code: "a".to_owned(),
    });
    let sent = done(&mut events).await;
    assert!(
        matches!(sent, Msg::Sent(Err(KernelError::Closed))),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_new_kernel_replaces_the_old_one() {
    let log = Log::default();
    let (first, _) = ScriptedKernel::new(&log, vec![]);
    let (second, _) = ScriptedKernel::new(&log, vec![]);
    let backend = ScriptedBackend::new(&log)
        .starts(Ok(first))
        .starts(Ok(second));
    let (mut runner, mut events, _kernel_events) = runner(backend);
    for _ in 0..2 {
        runner.run(Effect::Start(launch()));
        assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    }
    // The old kernel can be dropped before the second start begins.
    let mut done = entries(&log);
    done.sort();
    assert_eq!(done, ["kernel dropped", "start", "start"]);
}

/// Stop the runner, which must not take long.
async fn stop(runner: &mut Runner<ScriptedBackend>, interrupt: bool) {
    let stopped = tokio::time::timeout(Duration::from_secs(5), runner.stop(interrupt));
    stopped.await.expect("stops");
}

#[tokio::test]
async fn stopping_drops_a_search_or_a_start_in_progress() {
    for (effect, entry) in [(Effect::Find, "find"), (Effect::Start(launch()), "start")] {
        let log = Log::default();
        let mut backend = ScriptedBackend::new(&log);
        backend.find_gate = Some(gate());
        backend.start_gate = Some(gate());
        let (mut runner, _events, _kernel_events) = runner(backend);
        runner.run(effect);
        reached(&log, entry).await;
        stop(&mut runner, false).await;
        assert_eq!(
            entries(&log),
            [entry.to_owned(), format!("{entry} dropped")]
        );
    }
}

#[tokio::test]
async fn stopping_interrupts_without_waiting_and_shuts_the_kernel_down() {
    let cases: [(bool, &[&str]); 2] = [
        (true, &["start", "interrupt", "shutdown", "kernel dropped"]),
        (false, &["start", "shutdown", "kernel dropped"]),
    ];
    for (interrupt, expected) in cases {
        let log = Log::default();
        let (kernel, _) = ScriptedKernel::new(&log, vec![]);
        let backend = ScriptedBackend::new(&log).starts(Ok(kernel));
        let (mut runner, events, _kernel_events) = runner(backend);
        runner.run(Effect::Start(launch()));
        // The session has not applied the start yet.
        while events.is_empty() {
            tokio::task::yield_now().await;
        }
        stop(&mut runner, interrupt).await;
        assert_eq!(entries(&log), expected);
    }
}

#[tokio::test]
async fn a_timer_comes_back_once() {
    let (mut runner, _events, mut kernel_events) = runner(ScriptedBackend::new(&Log::default()));
    let after = Duration::from_millis(50);
    let ask = |timer, after| Effect::Timer { timer, after };
    let start = tokio::time::Instant::now();
    runner.run(ask(Timer::StillRunning, after));
    runner.run(ask(Timer::NoReply, after));
    let mut came = Vec::new();
    for _ in 0..2 {
        match next(&mut kernel_events).await.1 {
            Msg::Timer(timer) => came.push(timer),
            msg => panic!("{msg:?}"),
        }
        assert!(start.elapsed() >= after, "too early");
    }
    assert!(came.contains(&Timer::StillRunning) && came.contains(&Timer::NoReply));

    // Asking for the same kind again replaces the request before.
    let start = tokio::time::Instant::now();
    runner.run(ask(Timer::StillRunning, after));
    runner.run(ask(Timer::StillRunning, after * 2));
    let (_, msg) = next(&mut kernel_events).await;
    assert!(matches!(msg, Msg::Timer(Timer::StillRunning)), "{msg:?}");
    assert!(start.elapsed() >= after * 2, "the first one came back");
    let more = tokio::time::timeout(after * 3, kernel_events.recv()).await;
    assert!(more.is_err(), "{more:?}");
}

/// A runner with `kernel` in place.
async fn placed(
    log: &Log,
    kernel: ScriptedKernel,
) -> (Runner<ScriptedBackend>, UnboundedReceiver<Event>) {
    let backend = ScriptedBackend::new(log).starts(Ok(kernel));
    let (mut runner, mut events, _kernel_events) = runner(backend);
    runner.run(Effect::Start(launch()));
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    (runner, events)
}

/// A runner whose kernel with `runs` is in place.
async fn started(
    log: &Log,
    runs: Vec<(&str, Vec<KernelEvent>)>,
    interrupt_gates: impl IntoIterator<Item = Arc<Semaphore>>,
) -> (Runner<ScriptedBackend>, UnboundedReceiver<Event>) {
    let (mut kernel, _) = ScriptedKernel::new(log, runs);
    kernel
        .interrupt_gates
        .get_mut()
        .expect("gates")
        .extend(interrupt_gates);
    placed(log, kernel).await
}

/// A kernel with `runs` whose restarts have these results.
fn restarting(
    log: &Log,
    runs: Vec<(&str, Vec<KernelEvent>)>,
    restarts: impl IntoIterator<Item = Result<(), SpawnError>>,
) -> ScriptedKernel {
    let (mut kernel, _) = ScriptedKernel::new(log, runs);
    kernel
        .restarts
        .get_mut()
        .expect("restarts")
        .extend(restarts);
    kernel
}

fn restart(interrupt: bool) -> Effect {
    Effect::Restart { interrupt }
}

fn spawn_error() -> SpawnError {
    SpawnError {
        kind: SpawnErrorKind::IpykernelMissing,
        python: "/proj/.venv/bin/python".into(),
        stderr_tail: String::new(),
    }
}

#[tokio::test]
async fn a_restart_interrupts_first_and_tells_only_a_failure() {
    for (interrupt, result) in [(true, Ok(())), (false, Err(spawn_error()))] {
        let log = Log::default();
        let failed = result.is_err();
        let (mut runner, mut events) = placed(&log, restarting(&log, vec![], [result])).await;
        runner.run(restart(interrupt));
        reached(&log, "restart").await;
        // The answer of the interrupt, which never comes, is not waited for.
        let expected: &[&str] = if interrupt {
            &["start", "interrupt", "restart"]
        } else {
            &["start", "restart"]
        };
        assert_eq!(entries(&log), expected);
        if failed {
            let told = done(&mut events).await;
            assert!(
                matches!(told, Msg::RestartFailed(KernelError::Spawn(_))),
                "{told:?}"
            );
        }
        assert!(waits(&mut events).await, "failed: {failed}");
    }
}

#[tokio::test]
async fn what_comes_after_a_restart_still_counts() {
    let log = Log::default();
    let kernel = restarting(&log, vec![], [Ok(())]);
    let (mut runner, mut events, mut kernel_events) =
        runner(ScriptedBackend::new(&log).starts(Ok(kernel)));
    runner.run(Effect::Start(launch()));
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    runner.run(restart(false));
    let (heard, msg) = next(&mut kernel_events).await;
    let restarted = matches!(msg, Msg::Kernel(KernelEvent::Restarted { .. }));
    assert!(restarted, "{msg:?}");
    assert_eq!(runner.hears(), Some(heard));
    runner.run(Effect::Timer {
        timer: Timer::NoReply,
        after: Duration::ZERO,
    });
    let (heard, msg) = next(&mut kernel_events).await;
    assert!(matches!(msg, Msg::Timer(Timer::NoReply)), "{msg:?}");
    assert_eq!(runner.hears(), Some(heard));
}

#[tokio::test]
async fn a_restart_waits_for_a_send_that_went_out() {
    let log = Log::default();
    let mut kernel = restarting(&log, vec![("m1", vec![])], [Ok(())]);
    let execute_gate = gate();
    kernel.execute_gate = Some(Arc::clone(&execute_gate));
    let (mut runner, _events) = placed(&log, kernel).await;
    runner.run(execute("a"));
    runner.run(restart(true));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(entries(&log), ["start"]);
    execute_gate.add_permits(1);
    reached(&log, "restart").await;
    assert_eq!(
        entries(&log),
        ["start", "execute a", "interrupt", "restart"]
    );
}

#[tokio::test]
async fn a_restart_gives_up_a_send_that_waits_for_an_interrupt() {
    let log = Log::default();
    let kernel = restarting(&log, vec![("m1", vec![])], [Ok(())]);
    let (mut runner, mut events) = placed(&log, kernel).await;
    runner.run(Effect::Interrupt);
    runner.run(execute("a"));
    assert!(waits(&mut events).await);
    runner.run(restart(true));
    reached(&log, "restart").await;
    assert_eq!(
        entries(&log),
        ["start", "interrupt", "interrupt", "restart"]
    );
    assert!(waits(&mut events).await, "the send was not given up");
}

#[tokio::test]
async fn cancelling_drops_the_work_and_the_kernel_without_a_shutdown() {
    for (effect, entry) in [(Effect::Find, "find"), (Effect::Start(launch()), "start")] {
        let log = Log::default();
        let mut backend = ScriptedBackend::new(&log);
        backend.find_gate = Some(gate());
        backend.start_gate = Some(gate());
        let (mut runner, _events, _kernel_events) = runner(backend);
        runner.run(effect);
        reached(&log, entry).await;
        runner.run(Effect::Cancel);
        reached(&log, &format!("{entry} dropped")).await;
    }

    let log = Log::default();
    let mut kernel = restarting(&log, vec![], [Ok(())]);
    kernel.restart_gate = Some(gate());
    let (mut runner, _events) = placed(&log, kernel).await;
    runner.run(restart(false));
    reached(&log, "restart").await;
    runner.run(Effect::Cancel);
    reached(&log, "kernel dropped").await;
    assert_eq!(entries(&log), ["start", "restart", "kernel dropped"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_while_a_kernel_is_put_in_place_drops_it() {
    let log = Log::default();
    let (mut kernel, _) = ScriptedKernel::new(&log, vec![]);
    kernel.messages_take = Duration::from_millis(100);
    let backend = ScriptedBackend::new(&log).starts(Ok(kernel));
    let (mut runner, _events, _kernel_events) = runner(backend);
    runner.run(Effect::Start(launch()));
    reached(&log, "start").await;
    runner.run(Effect::Cancel);
    reached(&log, "kernel dropped").await;
}

#[tokio::test]
async fn cancelling_stops_every_task_that_waits_for_another() {
    // An unanswered interrupt, a send waiting for it, and a restart.
    let log = Log::default();
    let kernel = restarting(&log, vec![("m1", vec![])], [Ok(())]);
    let (mut runner, _events) = placed(&log, kernel).await;
    for effect in [
        Effect::Interrupt,
        execute("a"),
        restart(true),
        Effect::Cancel,
    ] {
        runner.run(effect);
    }
    reached(&log, "kernel dropped").await;
    assert!(!entries(&log).iter().any(|entry| entry == "execute a"));

    // A restart waiting for a send that went out.
    let log = Log::default();
    let mut kernel = restarting(&log, vec![("m1", vec![])], [Ok(())]);
    kernel.execute_gate = Some(gate());
    let (mut runner, _events) = placed(&log, kernel).await;
    runner.run(execute("a"));
    runner.run(restart(true));
    tokio::task::yield_now().await;
    runner.run(Effect::Cancel);
    reached(&log, "kernel dropped").await;
    assert_eq!(entries(&log), ["start", "kernel dropped"]);
}

#[tokio::test]
async fn stopping_waits_for_a_cancellation_to_drop_its_kernel() {
    let log = Log::default();
    let (kernel, _) = ScriptedKernel::new(&log, vec![]);
    let (mut runner, _events) = placed(&log, kernel).await;
    runner.run(Effect::Cancel);
    stop(&mut runner, false).await;
    assert_eq!(entries(&log), ["start", "kernel dropped"]);
}

#[tokio::test]
async fn stopping_during_a_restart_shuts_the_kernel_down() {
    let log = Log::default();
    let mut kernel = restarting(&log, vec![], [Ok(())]);
    kernel.restart_gate = Some(gate());
    let (mut runner, _events) = placed(&log, kernel).await;
    runner.run(restart(false));
    reached(&log, "restart").await;
    stop(&mut runner, false).await;
    assert_eq!(
        entries(&log),
        ["start", "restart", "shutdown", "kernel dropped"]
    );
}

#[tokio::test]
async fn stopping_before_a_restart_went_out_interrupts_the_running_cell() {
    let log = Log::default();
    let mut kernel = restarting(&log, vec![("m1", vec![])], [Ok(())]);
    let execute_gate = gate();
    kernel.execute_gate = Some(Arc::clone(&execute_gate));
    let (mut runner, _events) = placed(&log, kernel).await;
    runner.run(execute("a"));
    runner.run(restart(true));
    let stopping = runner.stop(false);
    tokio::pin!(stopping);
    let early = tokio::time::timeout(Duration::from_millis(50), &mut stopping).await;
    assert!(early.is_err(), "stopped before the send");
    execute_gate.add_permits(1);
    let stopped = tokio::time::timeout(Duration::from_secs(5), stopping).await;
    stopped.expect("stops");
    assert_eq!(
        entries(&log),
        [
            "start",
            "execute a",
            "interrupt",
            "shutdown",
            "kernel dropped"
        ]
    );
}

#[tokio::test]
async fn stopping_after_a_restart_does_not_interrupt() {
    let log = Log::default();
    let (mut runner, _events) = placed(&log, restarting(&log, vec![], [Ok(())])).await;
    runner.run(restart(true));
    reached(&log, "restart").await;
    // The restart task ends once the kernel answered.
    tokio::time::sleep(Duration::from_millis(50)).await;
    stop(&mut runner, false).await;
    assert_eq!(
        entries(&log),
        [
            "start",
            "interrupt",
            "restart",
            "shutdown",
            "kernel dropped"
        ]
    );
}

fn execute(code: &str) -> Effect {
    Effect::Execute {
        code: code.to_owned(),
    }
}

/// Whether no result arrives for a while.
async fn waits(events: &mut UnboundedReceiver<Event>) -> bool {
    let short = Duration::from_millis(50);
    tokio::time::timeout(short, events.recv()).await.is_err()
}

#[tokio::test]
async fn a_send_waits_for_the_answer_of_an_interrupt() {
    let log = Log::default();
    let gates = [gate(), gate(), gate()];
    let runs = vec![("m1", vec![]), ("m2", vec![])];
    let (mut runner, mut events) = started(&log, runs, gates.clone()).await;
    runner.run(Effect::Interrupt);
    runner.run(execute("a"));
    assert!(waits(&mut events).await);
    assert_eq!(entries(&log), ["start", "interrupt"]);
    gates[0].add_permits(1);
    assert!(matches!(done(&mut events).await, Msg::Sent(Ok(_))));

    // Two interrupts in a row are both waited for, even when the later one is
    // answered first.
    runner.run(Effect::Interrupt);
    runner.run(Effect::Interrupt);
    runner.run(execute("b"));
    gates[2].add_permits(1);
    assert!(waits(&mut events).await, "one answer was enough");
    gates[1].add_permits(1);
    assert!(matches!(done(&mut events).await, Msg::Sent(Ok(_))));
}

#[tokio::test]
async fn stopping_gives_up_a_send_that_waits_for_an_interrupt() {
    let log = Log::default();
    let (mut runner, mut events) = started(&log, vec![("m1", vec![])], None).await;
    runner.run(Effect::Interrupt);
    runner.run(execute("a"));
    assert!(waits(&mut events).await);
    stop(&mut runner, true).await;
    assert_eq!(
        entries(&log),
        [
            "start",
            "interrupt",
            "interrupt",
            "shutdown",
            "kernel dropped"
        ]
    );
}

#[tokio::test]
async fn stopping_lets_a_send_go_out_before_the_interrupt() {
    let log = Log::default();
    let (mut kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
    let execute_gate = gate();
    kernel.execute_gate = Some(Arc::clone(&execute_gate));
    let backend = ScriptedBackend::new(&log).starts(Ok(kernel));
    let (mut runner, mut events, _kernel_events) = runner(backend);
    runner.run(Effect::Start(launch()));
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    runner.run(Effect::Execute {
        code: "a".to_owned(),
    });
    let stopping = runner.stop(true);
    tokio::pin!(stopping);
    let early = tokio::time::timeout(Duration::from_millis(50), &mut stopping).await;
    assert!(
        early.is_err(),
        "stopped before the send: {:?}",
        entries(&log)
    );
    execute_gate.add_permits(1);
    let stopped = tokio::time::timeout(Duration::from_secs(5), stopping).await;
    stopped.expect("stops");
    assert_eq!(
        entries(&log),
        [
            "start",
            "execute a",
            "interrupt",
            "shutdown",
            "kernel dropped"
        ]
    );
}

/// The notebook file as a save leaves it.
fn written() -> Baseline {
    Baseline::of(b"written", SystemTime::UNIX_EPOCH)
}

fn save() -> Effect {
    Effect::Save {
        notebook: common::notebook(&[]),
        base: common::base(),
        overwrite: false,
    }
}

/// The next result about the notebook file, with its number.
async fn filed(events: &mut UnboundedReceiver<Event>) -> (u64, Result<Baseline, SaveError>) {
    match next(events).await {
        Event::File {
            number,
            msg: Msg::Saved(result),
        } => (number, result),
        event => panic!("{event:?}"),
    }
}

#[tokio::test]
async fn work_on_the_file_reports_back_whatever_becomes_of_the_kernel() {
    let log = Log::default();
    let (kernel, _) = ScriptedKernel::new(&log, vec![]);
    kernel.restarts.lock().expect("restarts").push_back(Ok(()));
    let (open, held) = std::sync::mpsc::channel();
    let mut backend = ScriptedBackend::new(&log)
        .starts(Ok(kernel))
        .saves(Ok(written()))
        .saves(Err(SaveError::Gone));
    backend.save_gate = Some(Mutex::new(held));
    let (mut runner, mut events, _kernel_events) = runner(backend);

    runner.run(save());
    runner.run(Effect::Start(launch()));
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    runner.run(Effect::Restart { interrupt: false });
    runner.run(Effect::Cancel);
    open.send(()).expect("held");
    assert_eq!(filed(&mut events).await, (1, Ok(written())));
    assert_eq!(runner.file(), 1);

    runner.run(Effect::Check {
        base: common::base(),
    });
    open.send(()).expect("held");
    assert_eq!(filed(&mut events).await, (2, Err(SaveError::Gone)));
    assert_eq!(runner.file(), 2);
    assert!(events.try_recv().is_err(), "each reports once");
}

#[tokio::test]
async fn stopping_does_not_wait_for_a_save() {
    let log = Log::default();
    let (_open, held) = std::sync::mpsc::channel();
    let mut backend = ScriptedBackend::new(&log);
    backend.save_gate = Some(Mutex::new(held));
    let (mut runner, _events, _kernel_events) = runner(backend);
    runner.run(save());
    reached(&log, "save").await;
    stop(&mut runner, false).await;
}

#[tokio::test]
async fn reading_the_file_again_reports_back_once() {
    let log = Log::default();
    let read = (common::notebook(&[]), written());
    let (mut runner, mut events, _kernel_events) =
        runner(ScriptedBackend::new(&log).reads(Ok(read.clone())));
    runner.run(Effect::Reload);
    let Event::File {
        number: 1,
        msg: Msg::Reloaded(result),
    } = next(&mut events).await
    else {
        panic!("no result of the read");
    };
    assert_eq!(result, Ok(read));
    assert!(events.try_recv().is_err(), "reports once");
}

/// A blocking task of the runtime would hold it, and Europa with it, until the
/// disk answers.
#[test]
fn a_save_that_hangs_does_not_hold_the_runtime() {
    let (_open, held) = std::sync::mpsc::channel();
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        runtime.block_on(async {
            let log = Log::default();
            let mut backend = ScriptedBackend::new(&log).saves(Ok(written()));
            backend.save_gate = Some(Mutex::new(held));
            let (mut runner, _events, _kernel_events) = runner(backend);
            runner.run(save());
            reached(&log, "save").await;
        });
        drop(runtime);
        let _ = done.send(());
    });
    let ended = ended.recv_timeout(Duration::from_secs(5));
    assert!(ended.is_ok(), "the runtime waits for the save");
}

/// Set for the child of the test below.
const PROBE: &str = "EUROPA_TUI_RUNNER_PROBE";

/// The child: save where no more threads can be made. It does nothing without
/// its variable.
#[tokio::test]
async fn saving_child() {
    if std::env::var_os(PROBE).is_none() {
        return;
    }
    // The limit stops nothing for root, and on macOS only processes.
    if std::thread::Builder::new().spawn(|| {}).is_ok() {
        return;
    }
    let backend = ScriptedBackend::new(&Log::default()).saves(Ok(written()));
    let (mut runner, mut events, _kernel_events) = runner(backend);
    runner.run(save());
    assert_eq!(filed(&mut events).await, (1, Ok(written())));
}

/// The cells share the limit of processes with Europa, and can use it up.
#[test]
fn a_save_does_without_another_thread() {
    // The option for it is not the same in every `sh`.
    let limited = r#"ulimit -u 1 2>/dev/null || ulimit -p 1; exec "$0" "$@""#;
    let child = Command::new("sh")
        .args(["-c", limited])
        .arg(std::env::current_exe().expect("the test binary"))
        .args(["--exact", "tests::runner::saving_child"])
        .arg("--test-threads=1")
        .env(PROBE, "")
        .output()
        .expect("runs the probe");
    let told = String::from_utf8_lossy(&child.stdout);
    // Without a test of that name it would succeed too.
    assert!(told.contains("1 passed"), "{told}");
}

/// The application puts this between the session and the file, where the other
/// tests have a script.
#[test]
fn the_local_backend_overwrites_only_when_asked_to() {
    let path = case_dir("local-backend").join("nb.ipynb");
    let holding = |source: &str| {
        let cells = [common::code_cell(source, None, &[])];
        europa_core::serialize(&common::notebook(&cells))
    };
    let held = || std::fs::read_to_string(&path).expect("reads");
    std::fs::write(&path, holding("a")).expect("writes");
    let backend = LocalBackend {
        file: NotebookFile::new(path.clone()),
        config: None,
    };
    let (notebook, base) = backend.read().expect("reads");
    assert_eq!(backend.check(&base), Ok(base.clone()));

    std::fs::write(&path, holding("edited")).expect("writes");
    assert_eq!(backend.check(&base), Err(SaveError::Changed));
    let refused = backend.save(&notebook, &base, false);
    assert_eq!(refused, Err(SaveError::Changed));
    assert_eq!(held(), holding("edited"));
    backend.save(&notebook, &base, true).expect("overwrites");
    assert_eq!(held(), holding("a"));
}

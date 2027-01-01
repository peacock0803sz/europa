//! Performing effects, without Python.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use europa_core::{
    Discovery, DiscoveryError, IopubMsg, KernelError, KernelEvent, KernelLaunch, MsgId,
    PythonSource,
};
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::Semaphore;

use crate::driver::Event;
use crate::runner::{Backend, LocalBackend, Runner};
use crate::session::{Effect, FindError, Msg, Timer};
use crate::tests::scripted::{
    case_dir, entries, gate, reached, Log, ScriptedBackend, ScriptedKernel,
};

#[tokio::test]
async fn every_search_reads_the_configuration_again() {
    let dir = case_dir("find");
    let config = dir.join("config.toml");
    std::fs::write(&config, "[kernel").expect("write");
    let backend = LocalBackend {
        notebook: dir.join("nb.ipynb"),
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
        notebook: dir.join("nb.ipynb"),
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

/// A runner whose kernel with `runs` is in place.
async fn started(
    log: &Log,
    runs: Vec<(&str, Vec<KernelEvent>)>,
    interrupt_gate: Option<Arc<Semaphore>>,
) -> (Runner<ScriptedBackend>, UnboundedReceiver<Event>) {
    let (mut kernel, _) = ScriptedKernel::new(log, runs);
    kernel.interrupt_gate = interrupt_gate;
    let backend = ScriptedBackend::new(log).starts(Ok(kernel));
    let (mut runner, mut events, _kernel_events) = runner(backend);
    runner.run(Effect::Start(launch()));
    assert!(matches!(done(&mut events).await, Msg::Started(Ok(()))));
    (runner, events)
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
    let interrupt_gate = gate();
    let (mut runner, mut events) = started(
        &log,
        vec![("m1", vec![]), ("m2", vec![])],
        Some(Arc::clone(&interrupt_gate)),
    )
    .await;
    runner.run(Effect::Interrupt);
    runner.run(execute("a"));
    assert!(waits(&mut events).await);
    assert_eq!(entries(&log), ["start", "interrupt"]);
    interrupt_gate.add_permits(1);
    assert!(matches!(done(&mut events).await, Msg::Sent(Ok(_))));

    // Two interrupts in a row are both waited for.
    runner.run(Effect::Interrupt);
    runner.run(Effect::Interrupt);
    runner.run(execute("b"));
    interrupt_gate.add_permits(1);
    assert!(waits(&mut events).await, "one answer was enough");
    interrupt_gate.add_permits(1);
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

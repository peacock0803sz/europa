//! Performing effects, without Python.

use std::sync::Arc;
use std::time::Duration;

use europa_core::{
    Discovery, DiscoveryError, IopubMsg, KernelError, KernelEvent, KernelLaunch, MsgId,
    PythonSource,
};
use tokio::sync::mpsc::{self, UnboundedReceiver};

use crate::driver::Event;
use crate::runner::{Backend, LocalBackend, Runner};
use crate::session::{Effect, FindError, Msg};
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
    UnboundedReceiver<KernelEvent>,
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
        Event::Done(msg) => msg,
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
    assert_eq!(entries(&log), ["find", "start", "execute"]);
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
        assert_eq!(next(&mut kernel_events).await, stream("m1", text));
    }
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
    assert_eq!(entries(&log), ["start", "start", "kernel dropped"]);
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
            "execute",
            "interrupt",
            "shutdown",
            "kernel dropped"
        ]
    );
}

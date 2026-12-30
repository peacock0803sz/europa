//! Turns of the event loop, without Python or a terminal.

use std::sync::Arc;
use std::time::Duration;

use europa_core::{Discovery, IopubMsg, KernelEvent, MsgId, Notebook, PythonSource, ReplyStatus};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Semaphore;

use crate::driver::{Driver, Event};
use crate::session::Msg;
use crate::tests::common;
use crate::tests::scripted::{
    border, driver, entries, frames_until, gate, press, reached, shows, status, Log,
    ScriptedBackend, ScriptedKernel,
};

fn discovery() -> Discovery {
    Discovery {
        python: "/proj/.venv/bin/python".into(),
        source: PythonSource::DotVenv,
        skipped: Vec::new(),
    }
}

fn stream(parent: &str, text: &str) -> KernelEvent {
    KernelEvent::Iopub(IopubMsg::Stream {
        parent: MsgId::new(parent),
        name: "stdout".to_owned(),
        text: text.to_owned(),
    })
}

fn reply(parent: &str) -> KernelEvent {
    KernelEvent::ExecuteReply {
        parent: MsgId::new(parent),
        status: ReplyStatus::Ok,
        execution_count: None,
    }
}

/// Two cells that write their output a line at a time.
fn printing() -> Notebook {
    common::notebook(&[
        common::code_cell("print('one')\nprint('two')", None, &[]),
        common::code_cell("print('three')", None, &[]),
    ])
}

#[tokio::test]
async fn a_run_reaches_the_frame_as_it_happens() {
    let log = Log::default();
    let runs = vec![("m1", vec![stream("m1", "one\n")]), ("m2", vec![])];
    let (kernel, events) = ScriptedKernel::new(&log, runs);
    let mut backend = ScriptedBackend::new(&log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel));
    let (find_gate, start_gate) = (gate(), gate());
    backend.find_gate = Some(Arc::clone(&find_gate));
    backend.start_gate = Some(Arc::clone(&start_gate));
    let (mut driver, input) = driver(printing(), Arc::new(backend));

    frames_until(&mut driver, |_| true).await;
    assert!(entries(&log).is_empty(), "opening asks for nothing");
    for c in ['r', ']', 'r'] {
        press(&input, c);
    }
    frames_until(&mut driver, |rows| status(rows).contains("finding python")).await;
    find_gate.add_permits(1);
    frames_until(&mut driver, |rows| {
        status(rows).contains("starting (.venv)")
    })
    .await;
    start_gate.add_permits(1);
    frames_until(&mut driver, |rows| {
        shows(rows, "one")
            && !shows(rows, "two")
            && border(rows, 1).contains(" running ")
            && border(rows, 2).contains(" queued ")
    })
    .await;

    for event in [stream("m1", "two\n"), reply("m1")] {
        events.send(event).expect("the runner reads");
    }
    frames_until(&mut driver, |rows| {
        shows(rows, "two")
            && border(rows, 1).contains(" done ")
            && border(rows, 2).contains(" running ")
    })
    .await;
    for event in [stream("m2", "three\n"), reply("m2")] {
        events.send(event).expect("the runner reads");
    }
    frames_until(&mut driver, |rows| {
        shows(rows, "three")
            && border(rows, 1).contains(" done ")
            && border(rows, 2).contains(" done ")
            && status(rows).contains("idle (.venv)")
    })
    .await;
}

/// A driver with a running cell on a kernel that answers no interrupt.
async fn busy(
    log: &Log,
    shutdown_gate: Option<Arc<Semaphore>>,
) -> (Driver<ScriptedBackend>, UnboundedSender<Event>) {
    let (mut kernel, _) = ScriptedKernel::new(log, vec![("m1", vec![])]);
    kernel.shutdown_gate = shutdown_gate;
    let backend = ScriptedBackend::new(log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel));
    let (mut driver, input) = driver(printing(), Arc::new(backend));
    press(&input, 'r');
    frames_until(&mut driver, |rows| status(rows).contains("busy")).await;
    reached(log, "execute").await;
    (driver, input)
}

#[tokio::test]
async fn a_signal_ends_the_wait_for_the_kernel() {
    let log = Log::default();
    let (mut driver, input) = busy(&log, Some(gate())).await;
    let stopping = driver.stop(true);
    tokio::pin!(stopping);
    press(&input, 'j');
    let done = Event::Done(Msg::Started(Ok(())));
    input.send(done).expect("the driver reads");
    let early = tokio::time::timeout(Duration::from_millis(50), &mut stopping).await;
    assert!(early.is_err(), "ended by {early:?}");
    input.send(Event::Signal(2)).expect("the driver reads");
    let ended = tokio::time::timeout(Duration::from_secs(5), stopping).await;
    assert_eq!(ended, Ok(Some(2)));
}

#[tokio::test]
async fn stopping_ends_once_the_kernel_is_gone() {
    let log = Log::default();
    let (mut driver, _input) = busy(&log, None).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), driver.stop(true)).await;
    assert_eq!(ended, Ok(None));
    assert!(entries(&log).contains(&"shutdown".to_owned()));
}

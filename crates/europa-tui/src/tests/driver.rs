//! Turns of the event loop, without Python or a terminal.

use std::sync::Arc;

use europa_core::{Discovery, IopubMsg, KernelEvent, MsgId, Notebook, PythonSource, ReplyStatus};
use ratatui::crossterm::event::{Event as TerminalEvent, KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc::UnboundedSender;

use crate::driver::Event;
use crate::tests::common;
use crate::tests::scripted::{
    driver, entries, frames_until, gate, Log, ScriptedBackend, ScriptedKernel,
};

fn press(input: &UnboundedSender<Event>, c: char) {
    let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    let event = Event::Terminal(TerminalEvent::Key(key));
    input.send(event).expect("the driver reads");
}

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

fn status(rows: &[String]) -> &str {
    rows.last().expect("a status line")
}

/// The border line of the cell `number`, or nothing while it does not show.
fn border(rows: &[String], number: usize) -> &str {
    let mark = format!(" {number} ");
    let found = rows.iter().find(|row| {
        (row.starts_with("==") || row.starts_with(">>")) && row[2..].starts_with(&mark)
    });
    found.map_or("", String::as_str)
}

fn shows(rows: &[String], line: &str) -> bool {
    rows.iter().any(|row| row.trim_end() == line)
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

//! What losing the kernel does to the cells of its runs.

use europa_core::notebook::CodeCell;
use europa_core::{
    abandon_run, apply_iopub, begin_run, Cell, CellExecState, ExecEvent, ExecState, IopubMsg,
    JsonMap, MsgId, Notebook, ReplyStatus,
};

/// Three cells with results of earlier runs.
fn notebook() -> Notebook {
    let bytes = br#"{"nbformat":4,"nbformat_minor":5,"metadata":{"kernelspec":{"name":"python3"}},"cells":[{"cell_type":"code","id":"c1","metadata":{"tags":["keep"]},"source":"print(1)","execution_count":3,"outputs":[{"output_type":"stream","name":"stdout","text":"old\n"}]},{"cell_type":"code","id":"c2","metadata":{},"source":"print(2)","execution_count":2,"outputs":[{"output_type":"stream","name":"stdout","text":"two\n"}]},{"cell_type":"code","id":"c3","metadata":{},"source":"print(3)","execution_count":null,"outputs":[]}]}"#;
    europa_core::parse(bytes).expect("loads")
}

fn code(notebook: &Notebook, at: usize) -> &CodeCell {
    match &notebook.cells[at] {
        Cell::Code(code) => code,
        other => panic!("cell {at} is {other:?}"),
    }
}

fn enqueue(exec: &mut ExecState, cell: &str) {
    let _ = exec.apply(ExecEvent::Enqueue {
        cell_id: cell.to_owned(),
    });
}

/// Run `cell` as `msg` up to its send.
fn start(exec: &mut ExecState, notebook: &mut Notebook, cell: &str, msg: &str) {
    enqueue(exec, cell);
    let _ = begin_run(exec, notebook, cell, MsgId::new(msg));
}

fn stream(parent: &str, text: &str) -> IopubMsg {
    IopubMsg::Stream {
        parent: MsgId::new(parent),
        name: "stdout".to_owned(),
        text: text.to_owned(),
    }
}

fn input(parent: &str, count: i64) -> IopubMsg {
    IopubMsg::ExecuteInput {
        parent: MsgId::new(parent),
        execution_count: count,
    }
}

fn bundle(text: &str) -> JsonMap {
    JsonMap::from([("text/plain".to_owned(), text.into())])
}

fn deliver(exec: &mut ExecState, notebook: &mut Notebook, msgs: &[IopubMsg]) {
    for msg in msgs {
        let _ = apply_iopub(exec, notebook, msg);
    }
}

#[test]
fn the_running_cell_loses_its_count_and_keeps_its_output() {
    let mut exec = ExecState::default();
    let mut notebook = notebook();
    // `c3` runs to its end, then `c1` runs while `c2` waits.
    start(&mut exec, &mut notebook, "c3", "m0");
    deliver(
        &mut exec,
        &mut notebook,
        &[input("m0", 4), stream("m0", "three\n")],
    );
    let _ = exec.apply(ExecEvent::Reply {
        parent: MsgId::new("m0"),
        status: ReplyStatus::Ok,
    });
    start(&mut exec, &mut notebook, "c1", "m1");
    deliver(
        &mut exec,
        &mut notebook,
        &[input("m1", 5), stream("m1", "live\n")],
    );
    enqueue(&mut exec, "c2");
    let _ = exec.apply(ExecEvent::Saved);

    let mut expected = notebook.clone();
    let Cell::Code(running) = &mut expected.cells[0] else {
        panic!("c1 is a code cell");
    };
    running.execution_count = None;

    assert_eq!(abandon_run(&mut exec, &mut notebook), Some("c1".to_owned()));
    // Only the count of `c1` differs: outputs, sources and metadata stay.
    assert_eq!(notebook, expected);
    assert!(exec.is_dirty());
    assert_eq!(exec.running(), None);
    assert_eq!(exec.queue().count(), 0);
    assert_eq!(exec.state("c1"), CellExecState::Idle);
    assert_eq!(exec.state("c2"), CellExecState::Idle);
    assert_eq!(exec.state("c3"), CellExecState::Done);
    assert_eq!(code(&notebook, 1).execution_count, Some(2));
}

#[test]
fn a_run_without_a_count_of_its_own_keeps_the_cell_as_it_is() {
    // The count of the run has not arrived, so `begin_run` left none.
    let mut sent = ExecState::default();
    let mut started = notebook();
    start(&mut sent, &mut started, "c1", "m1");
    // The cell was not sent yet, and still shows the count of its last run.
    let mut promoted = ExecState::default();
    enqueue(&mut promoted, "c1");
    // Nothing runs.
    let idle = ExecState::default();

    for (mut exec, mut book) in [(sent, started), (promoted, notebook()), (idle, notebook())] {
        let _ = exec.apply(ExecEvent::Saved);
        let before = book.clone();
        assert_eq!(abandon_run(&mut exec, &mut book), None);
        assert_eq!(book, before);
        assert!(!exec.is_dirty());
        assert_eq!(exec.running(), None);
    }
}

#[test]
fn nothing_of_the_abandoned_run_counts_afterwards() {
    let mut exec = ExecState::default();
    let mut notebook = notebook();
    start(&mut exec, &mut notebook, "c1", "m1");
    let shown = IopubMsg::DisplayData {
        parent: MsgId::new("m1"),
        data: bundle("before"),
        metadata: JsonMap::new(),
        display_id: Some("p".to_owned()),
    };
    deliver(&mut exec, &mut notebook, &[shown]);
    let _ = abandon_run(&mut exec, &mut notebook);
    let before = notebook.clone();

    let update = |parent: &str| IopubMsg::UpdateDisplayData {
        parent: MsgId::new(parent),
        data: bundle("after"),
        metadata: JsonMap::new(),
        display_id: "p".to_owned(),
    };
    for msg in [stream("m1", "late\n"), update("m1")] {
        assert_eq!(apply_iopub(&mut exec, &mut notebook, &msg), None);
    }
    let reply = exec.apply(ExecEvent::Reply {
        parent: MsgId::new("m1"),
        status: ReplyStatus::Ok,
    });
    assert_eq!(reply.cell, None);
    // A run of the new kernel does not replace the displays of the lost one.
    start(&mut exec, &mut notebook, "c3", "m2");
    deliver(&mut exec, &mut notebook, &[update("m2")]);
    assert_eq!(notebook, before);
}

#[test]
fn a_count_dropped_after_the_copy_of_a_save_stays_unsaved() {
    let mut exec = ExecState::default();
    let mut notebook = notebook();
    start(&mut exec, &mut notebook, "c1", "m1");
    deliver(&mut exec, &mut notebook, &[input("m1", 5)]);
    let _ = exec.apply(ExecEvent::SaveStarted);
    assert_eq!(abandon_run(&mut exec, &mut notebook), Some("c1".to_owned()));
    let _ = exec.apply(ExecEvent::Saved);
    assert!(exec.is_dirty());
}

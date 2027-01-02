//! What the start of a run does to a cell's previous result.

use europa_core::notebook::CodeCell;
use europa_core::{
    apply_iopub, begin_run, Cell, ExecEvent, ExecState, IopubMsg, JsonMap, MsgId, Notebook, Output,
    ReplyStatus,
};

/// `c1` has a result of an earlier run, and `c2` has none.
fn notebook() -> Notebook {
    let bytes = br#"{"nbformat":4,"nbformat_minor":5,"metadata":{"kernelspec":{"name":"python3"}},"cells":[{"cell_type":"code","id":"c1","metadata":{"tags":["keep"]},"source":"print(1)","execution_count":3,"outputs":[{"output_type":"stream","name":"stdout","text":"old\n"}]},{"cell_type":"code","id":"c2","metadata":{},"source":"print(2)","execution_count":null,"outputs":[]}]}"#;
    europa_core::parse(bytes).expect("loads")
}

fn code(notebook: &Notebook, at: usize) -> &CodeCell {
    match &notebook.cells[at] {
        Cell::Code(code) => code,
        other => panic!("cell {at} is {other:?}"),
    }
}

fn enqueued(cell: &str) -> ExecState {
    let mut exec = ExecState::default();
    let _ = exec.apply(ExecEvent::Enqueue {
        cell_id: cell.to_owned(),
    });
    exec
}

fn stream(parent: &str, text: &str) -> IopubMsg {
    IopubMsg::Stream {
        parent: MsgId::new(parent),
        name: "stdout".to_owned(),
        text: text.to_owned(),
    }
}

fn bundle(text: &str) -> JsonMap {
    JsonMap::from([("text/plain".to_owned(), text.into())])
}

#[test]
fn drops_the_previous_result_of_the_cell() {
    let mut notebook = notebook();
    let mut exec = enqueued("c1");
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    assert!(code(&notebook, 0).outputs.is_empty());
    assert_eq!(code(&notebook, 0).execution_count, None);
    assert_eq!(exec.cell_for(&MsgId::new("m1")), Some("c1"));
    assert!(exec.is_dirty());
}

#[test]
fn drops_an_execution_count_without_outputs() {
    let mut notebook = notebook();
    let Cell::Code(cell) = &mut notebook.cells[0] else {
        panic!("c1 is a code cell");
    };
    cell.outputs.clear();
    let mut exec = enqueued("c1");
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    assert_eq!(code(&notebook, 0).execution_count, None);
    assert!(exec.is_dirty());
}

#[test]
fn a_cell_without_a_result_only_records_the_id() {
    let mut notebook = notebook();
    let before = notebook.clone();
    let mut exec = enqueued("c2");
    assert!(!begin_run(&mut exec, &mut notebook, "c2", MsgId::new("m1")));
    assert_eq!(notebook, before);
    assert_eq!(exec.cell_for(&MsgId::new("m1")), Some("c2"));
    assert!(!exec.is_dirty());
}

#[test]
fn a_send_that_would_be_ignored_changes_nothing() {
    let original = notebook();

    // Another cell is running.
    let mut exec = enqueued("c2");
    let mut notebook = original.clone();
    let before = exec.clone();
    assert!(!begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    assert_eq!(exec, before);
    assert_eq!(notebook, original);

    // The running cell already has an id, whether the same or another is sent.
    let mut exec = enqueued("c1");
    let mut notebook = original.clone();
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    let _ = apply_iopub(&mut exec, &mut notebook, &stream("m1", "new\n"));
    for id in ["m1", "m9"] {
        let (exec_before, notebook_before) = (exec.clone(), notebook.clone());
        assert!(
            !begin_run(&mut exec, &mut notebook, "c1", MsgId::new(id)),
            "{id}"
        );
        assert_eq!(exec, exec_before, "{id}");
        assert_eq!(notebook, notebook_before, "{id}");
    }

    // Nothing is running.
    let mut exec = ExecState::default();
    let mut notebook = original.clone();
    assert!(!begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    assert_eq!(exec, ExecState::default());
    assert_eq!(notebook, original);
}

#[test]
fn output_of_the_new_run_starts_an_empty_list() {
    let mut notebook = notebook();
    let mut exec = enqueued("c1");
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    let _ = apply_iopub(&mut exec, &mut notebook, &stream("m1", "new\n"));
    assert_eq!(
        code(&notebook, 0).outputs,
        [Output::new_stream("stdout", "new\n")]
    );
}

#[test]
fn output_that_the_previous_run_still_sends_is_dropped() {
    let mut notebook = notebook();
    let mut exec = enqueued("c1");
    let _ = exec.apply(ExecEvent::Sent {
        cell_id: "c1".to_owned(),
        msg_id: MsgId::new("m1"),
    });
    let wait = IopubMsg::ClearOutput {
        parent: MsgId::new("m1"),
        wait: true,
    };
    let _ = apply_iopub(&mut exec, &mut notebook, &wait);
    // Asked for again while it runs, the cell runs again as soon as the reply
    // arrives, which can be before the last output does.
    let _ = exec.apply(ExecEvent::Enqueue {
        cell_id: "c1".to_owned(),
    });
    let _ = exec.apply(ExecEvent::Reply {
        parent: MsgId::new("m1"),
        status: ReplyStatus::Ok,
    });
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m2")));
    assert!(!exec.is_clear_pending(&MsgId::new("m1")));
    let late = stream("m1", "previous\n");
    assert!(apply_iopub(&mut exec, &mut notebook, &late).is_none());
    let _ = apply_iopub(&mut exec, &mut notebook, &stream("m2", "new\n"));
    assert_eq!(
        code(&notebook, 0).outputs,
        [Output::new_stream("stdout", "new\n")]
    );
}

#[test]
fn a_display_id_of_the_previous_run_no_longer_updates() {
    let mut notebook = notebook();
    let mut exec = enqueued("c1");
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    let shown = IopubMsg::DisplayData {
        parent: MsgId::new("m1"),
        data: bundle("old"),
        metadata: JsonMap::new(),
        display_id: Some("p".to_owned()),
    };
    let _ = apply_iopub(&mut exec, &mut notebook, &shown);
    let _ = exec.apply(ExecEvent::Reply {
        parent: MsgId::new("m1"),
        status: ReplyStatus::Ok,
    });
    let _ = exec.apply(ExecEvent::Idle {
        parent: MsgId::new("m1"),
    });
    let _ = exec.apply(ExecEvent::Enqueue {
        cell_id: "c1".to_owned(),
    });
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m2")));
    let update = IopubMsg::UpdateDisplayData {
        parent: MsgId::new("m2"),
        data: bundle("new"),
        metadata: JsonMap::new(),
        display_id: "p".to_owned(),
    };
    let applied = apply_iopub(&mut exec, &mut notebook, &update).expect("known run");
    assert!(applied.changed.is_empty());
    assert!(code(&notebook, 0).outputs.is_empty());
}

#[test]
fn nothing_but_the_result_of_the_cell_changes() {
    let before = notebook();
    let mut notebook = before.clone();
    let mut exec = enqueued("c1");
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    assert_eq!(code(&notebook, 0).source, code(&before, 0).source);
    assert_eq!(code(&notebook, 0).metadata, code(&before, 0).metadata);
    assert_eq!(notebook.cells[1], before.cells[1]);
    assert_eq!(notebook.metadata, before.metadata);
}

#[test]
fn a_result_dropped_after_the_copy_of_a_save_stays_unsaved() {
    let mut notebook = notebook();
    let mut exec = enqueued("c1");
    let _ = exec.apply(ExecEvent::SaveStarted);
    assert!(begin_run(&mut exec, &mut notebook, "c1", MsgId::new("m1")));
    let _ = exec.apply(ExecEvent::Saved);
    assert!(exec.is_dirty());
}

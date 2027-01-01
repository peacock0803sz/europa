use europa_core::{Applied, ExecEffect, ExecEvent, ExecState, MsgId};

fn enqueue(cell: &str) -> ExecEvent {
    ExecEvent::Enqueue {
        cell_id: cell.to_owned(),
    }
}

fn sent(cell: &str, msg: &str) -> ExecEvent {
    ExecEvent::Sent {
        cell_id: cell.to_owned(),
        msg_id: MsgId::new(msg),
    }
}

fn reply(msg: &str, status: europa_core::ReplyStatus) -> ExecEvent {
    ExecEvent::Reply {
        parent: MsgId::new(msg),
        status,
    }
}

fn remove(cell: &str) -> ExecEvent {
    ExecEvent::RemoveCell {
        cell_id: cell.to_owned(),
    }
}

fn check_schedule(state: &ExecState) {
    if state.queue().count() > 0 {
        assert!(state.running().is_some());
    }
}

fn apply(state: &mut ExecState, event: ExecEvent) -> Applied {
    let applied = state.apply(event);
    check_schedule(state);
    applied
}

#[test]
fn first_request_starts_running() {
    let mut state = ExecState::default();
    let applied = apply(&mut state, enqueue("c1"));
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c1".to_owned()
        })
    );
    assert_eq!(state.state("c1"), europa_core::CellExecState::Running);
    assert_eq!(state.running(), Some("c1"));
}

#[test]
fn second_request_waits_while_first_runs() {
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let applied = apply(&mut state, enqueue("c2"));
    assert_eq!(applied, Applied::default());
    assert_eq!(state.state("c2"), europa_core::CellExecState::Queued);
    assert_eq!(state.running(), Some("c1"));
}

#[test]
fn reply_completes_and_promotes_next() {
    use europa_core::ReplyStatus;
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let applied = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(state.state("c1"), europa_core::CellExecState::Done);
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c2".to_owned()
        })
    );
    assert_eq!(applied.cell, Some("c1".to_owned()));
    assert_eq!(state.state("c2"), europa_core::CellExecState::Running);
}

#[test]
fn failed_replies_cancel_the_queue() {
    use europa_core::{CellExecState, ReplyStatus};
    for status in [ReplyStatus::Error, ReplyStatus::Aborted] {
        let mut state = ExecState::default();
        let _ = apply(&mut state, enqueue("c1"));
        let _ = apply(&mut state, enqueue("c2"));
        let _ = apply(&mut state, enqueue("c3"));
        let _ = apply(&mut state, sent("c1", "m1"));
        let dirty = state.is_dirty();
        let applied = apply(&mut state, reply("m1", status));
        assert_eq!(applied.effect, None);
        assert_eq!(applied.cell, Some("c1".to_owned()));
        assert_eq!(applied.cancelled, ["c2", "c3"]);
        assert_eq!(state.state("c1"), CellExecState::Error);
        assert_eq!(state.state("c2"), CellExecState::Idle);
        assert_eq!(state.state("c3"), CellExecState::Idle);
        assert_eq!(state.running(), None);
        assert_eq!(state.queue().count(), 0);
        assert_eq!(state.is_dirty(), dirty);
    }
}

#[test]
fn a_failed_cell_that_was_queued_again_keeps_its_failure() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, enqueue("c1"));
    let applied = apply(&mut state, reply("m1", ReplyStatus::Error));
    assert_eq!(applied.cancelled, ["c2", "c1"]);
    assert_eq!(state.state("c1"), CellExecState::Error);
    assert_eq!(state.state("c2"), CellExecState::Idle);
}

#[test]
fn a_cancelled_cell_loses_the_result_of_an_earlier_run() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(state.running(), Some("c2"));
    let _ = apply(&mut state, sent("c2", "m2"));
    let applied = apply(&mut state, reply("m2", ReplyStatus::Error));
    assert_eq!(applied.cancelled, ["c1"]);
    assert_eq!(state.state("c1"), CellExecState::Idle);
    assert_eq!(state.state("c2"), CellExecState::Error);
}

#[test]
fn a_cancelled_cell_runs_when_asked_again() {
    use europa_core::ReplyStatus;
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, reply("m1", ReplyStatus::Error));
    let applied = apply(&mut state, enqueue("c2"));
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c2".to_owned()
        })
    );
}

#[test]
fn a_failure_with_an_empty_queue_cancels_nothing() {
    use europa_core::ReplyStatus;
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let applied = apply(&mut state, reply("m1", ReplyStatus::Error));
    assert!(applied.cancelled.is_empty());
}

#[test]
fn empty_cancelled_ids_are_left_out_of_the_serialized_form() {
    let text = serde_json::to_string(&Applied::default()).expect("serializes");
    assert!(!text.contains("cancelled"), "{text}");
    let read: Applied = serde_json::from_str(r#"{"effect":null,"cell":null}"#).expect("reads");
    assert!(read.cancelled.is_empty());

    let applied = Applied {
        effect: None,
        cell: Some("c1".to_owned()),
        cancelled: vec!["c2".to_owned()],
    };
    let text = serde_json::to_string(&applied).expect("serializes");
    assert_eq!(
        serde_json::from_str::<Applied>(&text).expect("reads"),
        applied
    );
}

#[test]
fn reply_without_runners_returns_nothing() {
    use europa_core::ReplyStatus;
    let mut state = ExecState::default();
    let applied = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(applied, Applied::default());
    assert_eq!(state.running(), None);
}

#[test]
fn waiters_keep_request_order() {
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, enqueue("c3"));
    assert_eq!(
        state.queue().collect::<Vec<_>>(),
        vec!["c2".to_owned(), "c3".to_owned()]
    );
}

#[test]
fn repeated_request_moves_waiter_to_tail() {
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, enqueue("c3"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let applied = apply(&mut state, enqueue("c2"));
    assert_eq!(applied, Applied::default());
    assert_eq!(
        state.queue().collect::<Vec<_>>(),
        vec!["c3".to_owned(), "c2".to_owned()]
    );
}

#[test]
fn running_cell_can_queue_again_and_stays_queued_after_done() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, enqueue("c1"));
    assert_eq!(state.state("c1"), CellExecState::Running);
    assert!(state.queue().any(|cell| cell == "c1"));
    let applied = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c2".to_owned()
        })
    );
    assert_eq!(state.state("c2"), CellExecState::Running);
    assert_eq!(state.state("c1"), CellExecState::Queued);
}

#[test]
fn finished_cell_runs_again_with_a_fresh_id() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(state.state("c1"), CellExecState::Done);
    let applied = apply(&mut state, enqueue("c1"));
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c1".to_owned()
        })
    );
    assert_eq!(state.state("c1"), CellExecState::Running);
    let _ = apply(&mut state, sent("c1", "m2"));
    assert_eq!(state.cell_for(&MsgId::new("m2")), Some("c1"));
}

#[test]
fn stray_send_requests_change_nothing() {
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let before = state.clone();
    // Cell never ran, so its send is stray.
    assert_eq!(apply(&mut state, sent("c2", "m2")), Applied::default());
    assert_eq!(state, before);
    // Running cell already holds an id, so a second send is stray.
    assert_eq!(apply(&mut state, sent("c1", "m9")), Applied::default());
    assert_eq!(state, before);
}

#[test]
fn deleting_cells_clears_queue_results_and_links() {
    use europa_core::{CellExecState, ReplyStatus};
    // Waiting cell disappears from the queue.
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    assert_eq!(apply(&mut state, remove("c2")), Applied::default());
    assert!(!state.queue().any(|cell| cell == "c2"));
    assert_eq!(state.state("c2"), CellExecState::Idle);

    // Deleting the running cell promotes the head waiter.
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let applied = apply(&mut state, remove("c1"));
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c2".to_owned()
        })
    );
    assert_eq!(state.cell_for(&MsgId::new("m1")), None);
    assert_eq!(state.state("c2"), CellExecState::Running);

    // Deleting a finished cell clears its result.
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(state.state("c1"), CellExecState::Done);
    assert_eq!(apply(&mut state, remove("c1")), Applied::default());
    assert_eq!(state.state("c1"), CellExecState::Idle);

    // Deleting a finished cell also drops the link of its run.
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(state.cell_for(&MsgId::new("m1")), Some("c1"));
    let _ = apply(&mut state, remove("c1"));
    assert_eq!(state.cell_for(&MsgId::new("m1")), None);
}

#[test]
fn running_cell_queued_twice_stays_single() {
    use europa_core::CellExecState;
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    assert_eq!(apply(&mut state, enqueue("c1")), Applied::default());
    assert_eq!(apply(&mut state, enqueue("c1")), Applied::default());
    assert_eq!(state.queue().collect::<Vec<_>>(), vec!["c1"]);
    assert_eq!(state.state("c1"), CellExecState::Running);
    let text = serde_json::to_string(&state).expect("serializes");
    assert_eq!(
        serde_json::from_str::<ExecState>(&text).expect("validates"),
        state
    );
}

#[test]
fn late_reply_after_reset_is_ignored() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, ExecEvent::Reset);
    let before = state.clone();
    assert_eq!(
        apply(&mut state, reply("m1", ReplyStatus::Ok)),
        Applied::default()
    );
    assert_eq!(state, before);
    assert_eq!(state.running(), None);

    // The old reply must not complete a fresh run of the same cell.
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m2"));
    let before = state.clone();
    assert_eq!(
        apply(&mut state, reply("m1", ReplyStatus::Ok)),
        Applied::default()
    );
    assert_eq!(state, before);
    assert_eq!(state.state("c1"), CellExecState::Running);
    assert_eq!(state.cell_for(&MsgId::new("m2")), Some("c1"));
}

#[test]
fn removed_running_cell_leaves_no_trace() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let applied = apply(&mut state, remove("c1"));
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c2".to_owned()
        })
    );
    // The removed run's reply arrives before the promoted cell's send.
    let before = state.clone();
    assert_eq!(
        apply(&mut state, reply("m1", ReplyStatus::Ok)),
        Applied::default()
    );
    assert_eq!(state, before);
    assert_eq!(state.state("c2"), CellExecState::Running);
    // A late send for the removed cell is ignored too.
    assert_eq!(apply(&mut state, sent("c1", "m1")), Applied::default());
    assert_eq!(state, before);
    assert_eq!(state.cell_for(&MsgId::new("m1")), None);

    // A running cell that is also queued for a rerun leaves both slots.
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, enqueue("c1"));
    assert_eq!(state.queue().collect::<Vec<_>>(), vec!["c2", "c1"]);
    let applied = apply(&mut state, remove("c1"));
    assert_eq!(
        applied.effect,
        Some(ExecEffect::Execute {
            cell_id: "c2".to_owned()
        })
    );
    assert_eq!(state.queue().count(), 0);
    assert_eq!(state.running(), Some("c2"));
    assert_eq!(state.state("c1"), CellExecState::Idle);
}

#[test]
fn cancelling_the_queue_leaves_the_running_cell() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, enqueue("c2"));
    let _ = apply(&mut state, enqueue("c3"));
    let dirty = state.is_dirty();

    let applied = apply(&mut state, ExecEvent::CancelQueue);
    assert_eq!(applied.effect, None);
    assert_eq!(applied.cell, None);
    assert_eq!(applied.cancelled, ["c2", "c3"]);
    assert_eq!(state.state("c1"), CellExecState::Running);
    assert_eq!(state.state("c2"), CellExecState::Idle);
    assert_eq!(state.state("c3"), CellExecState::Idle);
    assert_eq!(state.is_dirty(), dirty);
    assert_eq!(state.cell_for(&MsgId::new("m1")), Some("c1"));

    // The running cell ends as it would have without the cancellation.
    let parent = MsgId::new("m1");
    let applied = apply(&mut state, ExecEvent::Output { parent });
    assert_eq!(applied.cell, Some("c1".to_owned()));
    let applied = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(applied.effect, None);
    assert_eq!(state.state("c1"), CellExecState::Done);
}

#[test]
fn a_cell_cancelled_from_the_queue_reads_as_idle() {
    use europa_core::{CellExecState, ReplyStatus};
    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, enqueue("c2"));
    // Queued while it runs, so its rerun still waits once it has a result.
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, reply("m1", ReplyStatus::Ok));
    let applied = apply(&mut state, ExecEvent::CancelQueue);
    assert_eq!(applied.cancelled, ["c1"]);
    assert_eq!(state.state("c1"), CellExecState::Idle, "not done any more");

    // The running cell waiting for a rerun only loses the rerun.
    let _ = apply(&mut state, enqueue("c2"));
    let applied = apply(&mut state, ExecEvent::CancelQueue);
    assert_eq!(applied.cancelled, ["c2"]);
    assert_eq!(state.state("c2"), CellExecState::Running);
}

#[test]
fn cancelling_keeps_a_pending_clear_and_ignores_an_empty_queue() {
    let pending = r#"{"queue":["c2"],"running":{"cell_id":"c1","msg_id":"m1","idle_seen":false},"results":{},"correlation":{"m1":"c1"},"dirty":false,"pending_clear":["m1"]}"#;
    let mut state: ExecState = serde_json::from_str(pending).expect("a valid state");
    let _ = apply(&mut state, ExecEvent::CancelQueue);
    assert!(state.is_clear_pending(&MsgId::new("m1")));

    let before = state.clone();
    let applied = apply(&mut state, ExecEvent::CancelQueue);
    assert_eq!(applied, Applied::default());
    assert_eq!(state, before);
}

#[test]
fn only_an_idle_run_without_a_reply_is_unanswered() {
    use europa_core::ReplyStatus;
    let m1 = MsgId::new("m1");
    let idle = ExecEvent::Idle { parent: m1.clone() };

    let mut state = ExecState::default();
    assert_eq!(state.unanswered(), None, "nothing ran");
    let _ = apply(&mut state, enqueue("c1"));
    assert_eq!(state.unanswered(), None, "promoted only");
    let _ = apply(&mut state, sent("c1", "m1"));
    assert_eq!(state.unanswered(), None, "sent");
    let _ = apply(&mut state, idle.clone());
    assert_eq!(state.unanswered(), Some(&m1), "idle");
    let _ = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(state.unanswered(), None, "idle and replied");

    let mut state = ExecState::default();
    let _ = apply(&mut state, enqueue("c1"));
    let _ = apply(&mut state, sent("c1", "m1"));
    let _ = apply(&mut state, reply("m1", ReplyStatus::Ok));
    assert_eq!(state.unanswered(), None, "replied");
}

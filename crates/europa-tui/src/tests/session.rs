//! Running cells, from messages to effects and state.

use europa_core::{
    Cell, CellExecState, CellPixels, IopubMsg, KernelError, KernelEvent, KernelLaunch, MsgId,
    Notebook, ProcessExit, PythonSource, ReplyStatus,
};
use ratatui::crossterm::event::KeyCode;

use crate::session::{update, Effect, Msg, Session};
use crate::tests::common::{self, TestPainter};
use crate::viewer::Key;

/// A notebook of code cells with these sources.
fn code(sources: &[&str]) -> Notebook {
    let cells: Vec<String> = sources
        .iter()
        .map(|source| common::code_cell(source, None, &[]))
        .collect();
    common::notebook(&cells)
}

/// A notebook of `cells` with the metadata `metadata`, a JSON object.
fn with_metadata(metadata: &str, cells: &[String]) -> Notebook {
    let text = format!(
        r#"{{"nbformat":4,"nbformat_minor":5,"metadata":{metadata},"cells":[{}]}}"#,
        cells.join(",")
    );
    europa_core::parse(text.as_bytes()).expect("notebook loads")
}

fn execute(code: &str) -> Effect {
    Effect::Execute {
        code: code.to_owned(),
    }
}

fn run(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    common::press(session, painter, KeyCode::Char('r'))
}

fn next(session: &mut Session, painter: &mut TestPainter) {
    assert_eq!(common::press(session, painter, KeyCode::Char(']')), []);
}

fn state(session: &Session, index: usize) -> CellExecState {
    session.exec.state(session.notebook.cells[index].id())
}

#[test]
fn opening_and_moving_start_nothing() {
    let (mut session, mut painter) = common::session(common::large_notebook(10), 80, 40);
    assert_eq!(painter.take_calls(), [0, 1]);
    for key in [']', '[', 'g', 'g', 'G', 'j', 'k'] {
        let effects = common::press(&mut session, &mut painter, KeyCode::Char(key));
        assert_eq!(effects, [], "{key}");
    }
    let resize = Msg::Resize {
        columns: 60,
        rows: 30,
        cell_pixels: CellPixels::DEFAULT,
    };
    assert_eq!(update(&mut session, resize, &mut painter), []);
    let screen = session.screen();
    assert_eq!(screen.kernel, "no kernel");
    assert_eq!(screen.source, None);
}

#[test]
fn a_first_run_finds_a_python_starts_a_kernel_and_sends_the_cell() {
    let (mut session, mut painter) = common::session(code(&["a = 1"]), 80, 40);
    assert_eq!(run(&mut session, &mut painter), [Effect::Find]);
    assert_eq!(session.screen().kernel, "finding python");

    let launch = KernelLaunch {
        cwd: Some("/proj/nb".into()),
        ..KernelLaunch::new("/proj/.venv/bin/python", "python3")
    };
    let effects = update(&mut session, common::found(), &mut painter);
    assert_eq!(effects, [Effect::Start(launch)]);
    assert_eq!(session.screen().kernel, "starting");
    assert_eq!(session.screen().source, Some(&PythonSource::DotVenv));

    let effects = update(&mut session, common::started(), &mut painter);
    assert_eq!(effects, [execute("a = 1")]);
    assert_eq!(session.screen().kernel, "busy");
    assert_eq!(update(&mut session, common::sent("m1"), &mut painter), []);
    let done = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), []);
    assert_eq!(session.screen().kernel, "idle");
    assert_eq!(state(&session, 0), CellExecState::Done);
    assert_eq!(session.screen().source, Some(&PythonSource::DotVenv));

    // A kernel that runs only needs the code.
    assert_eq!(run(&mut session, &mut painter), [execute("a = 1")]);
}

#[test]
fn the_kernel_is_named_after_the_kernelspec() {
    let metadata = r#"{"kernelspec":{"name":"py312","display_name":"Python"}}"#;
    let notebook = with_metadata(metadata, &[common::code_cell("a", None, &[])]);
    let (mut session, mut painter) = common::session(notebook, 80, 40);
    let _ = run(&mut session, &mut painter);
    let effects = update(&mut session, common::found(), &mut painter);
    let [Effect::Start(launch)] = &effects[..] else {
        panic!("{effects:?}");
    };
    assert_eq!(launch.kernel_name, "py312");
}

#[test]
fn requests_made_before_the_kernel_runs_are_sent_in_order() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    assert_eq!(run(&mut session, &mut painter), [Effect::Find]);
    next(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), []);
    assert_eq!(state(&session, 1), CellExecState::Queued);
    let _ = update(&mut session, common::found(), &mut painter);
    next(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), []);
    assert_eq!(state(&session, 2), CellExecState::Queued);

    let effects = update(&mut session, common::started(), &mut painter);
    assert_eq!(effects, [execute("a")]);
    for (id, next) in [("m1", "b"), ("m2", "c")] {
        assert_eq!(update(&mut session, common::sent(id), &mut painter), []);
        let done = common::reply(id, ReplyStatus::Ok);
        assert_eq!(update(&mut session, done, &mut painter), [execute(next)]);
    }
}

#[test]
fn a_cell_is_sent_only_after_the_reply_of_the_one_before() {
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    assert_eq!(
        common::until_execute(&mut session, &mut painter),
        [execute("a")]
    );
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    next(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), []);
    assert_eq!(update(&mut session, common::idle("m1"), &mut painter), []);
    let done = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), [execute("b")]);
}

#[test]
fn running_the_running_cell_again_runs_it_once_more() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    assert_eq!(run(&mut session, &mut painter), []);
    let done = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), [execute("a")]);
}

#[test]
fn running_a_queued_cell_again_moves_it_to_the_back() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    for _ in 0..2 {
        next(&mut session, &mut painter);
        assert_eq!(run(&mut session, &mut painter), []);
    }
    assert_eq!(
        common::press(&mut session, &mut painter, KeyCode::Char('[')),
        []
    );
    assert_eq!(run(&mut session, &mut painter), []);

    let done = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), [execute("c")]);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    let done = common::reply("m2", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), [execute("b")]);
}

#[test]
fn a_terminal_of_one_row_still_runs_cells() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 1);
    assert_eq!(run(&mut session, &mut painter), [Effect::Find]);
}

#[test]
fn a_cell_without_code_only_gets_a_notice() {
    let notebook = common::notebook(&[
        common::markdown_cell("# T"),
        common::raw_cell("r"),
        common::unknown_cell("widget"),
        common::code_cell("", None, &[]),
        common::code_cell("  \n\t", None, &[]),
    ]);
    let (mut session, mut painter) = common::session(notebook, 80, 40);
    for index in 0..5 {
        assert_eq!(run(&mut session, &mut painter), [], "cell {index}");
        let notice = Some("This cell has no code to run.");
        assert_eq!(session.screen().notice, notice, "cell {index}");
        assert_eq!(state(&session, index), CellExecState::Idle);
        next(&mut session, &mut painter);
    }
}

#[test]
fn a_notebook_that_cannot_run_says_why() {
    let julia = with_metadata(
        r#"{"language_info":{"name":"julia"}}"#,
        &[common::code_cell("a", None, &[])],
    );
    for (notebook, notice) in [
        (julia, "Europa runs Python notebooks only."),
        (
            common::notebook(&[]),
            "No cell in this notebook has code to run.",
        ),
    ] {
        let (mut session, mut painter) = common::session(notebook, 80, 40);
        assert_eq!(run(&mut session, &mut painter), []);
        assert_eq!(session.screen().notice, Some(notice));
    }
}

#[test]
fn a_run_request_keeps_the_view_and_ends_a_pending_g() {
    let (mut session, mut painter) = common::session(common::large_notebook(10), 80, 40);
    next(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let view = (session.viewer.selected, session.viewer.position);
    let _ = common::press(&mut session, &mut painter, KeyCode::Char('g'));
    assert_eq!(run(&mut session, &mut painter), [Effect::Find]);
    let _ = common::press(&mut session, &mut painter, KeyCode::Char('g'));
    assert_eq!((session.viewer.selected, session.viewer.position), view);
}

/// How many outputs the code cell `index` has, and its execution count.
fn result(session: &Session, index: usize) -> (usize, Option<i64>) {
    let Cell::Code(code) = &session.notebook.cells[index] else {
        panic!("no code cell");
    };
    (code.outputs.len(), code.execution_count)
}

/// Two code cells, the first of which ran before.
fn one_ran_before() -> Notebook {
    common::notebook(&[
        common::code_cell("a", Some(3), &[common::stream("stdout", "old\n")]),
        common::code_cell("b", None, &[]),
    ])
}

#[test]
fn a_sent_cell_drops_the_result_of_its_last_run() {
    let (mut session, mut painter) = common::session(one_ran_before(), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    assert_eq!(result(&session, 0), (1, Some(3)));
    assert!(!session.exec.is_dirty());
    assert_eq!(update(&mut session, common::sent("m1"), &mut painter), []);
    assert_eq!(result(&session, 0), (0, None));
    assert!(session.exec.is_dirty());
}

#[test]
fn a_failed_send_keeps_the_last_result_and_says_why() {
    let broken = KernelError::Io {
        message: "broken".to_owned(),
    };
    let dead = KernelError::Dead {
        exit: ProcessExit::Signal(9),
    };
    let why = "Could not run the cell: Kernel I/O failed: broken.";
    for (error, notice) in [(broken, Some(why)), (dead, None)] {
        let (mut session, mut painter) = common::session(one_ran_before(), 80, 40);
        let _ = common::until_execute(&mut session, &mut painter);
        next(&mut session, &mut painter);
        let _ = run(&mut session, &mut painter);

        let failed = Msg::Sent(Err(error));
        assert_eq!(update(&mut session, failed, &mut painter), []);
        assert_eq!(state(&session, 0), CellExecState::Idle);
        assert_eq!(state(&session, 1), CellExecState::Idle);
        assert_eq!(result(&session, 0), (1, Some(3)));
        assert_eq!(session.screen().notice, notice);
        assert_eq!(run(&mut session, &mut painter), [execute("b")]);
    }
}

#[test]
fn events_that_arrive_before_the_send_result_are_applied_after_it() {
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    for msg in [
        common::kernel_stream("m1", "one\n"),
        common::reply("m1", ReplyStatus::Ok),
        common::idle("m1"),
    ] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    assert_eq!(result(&session, 0), (0, None));
    assert_eq!(state(&session, 0), CellExecState::Running);

    // The reply sends the next cell, and the rest waits for that send.
    let effects = update(&mut session, common::sent("m1"), &mut painter);
    assert_eq!(effects, [execute("b")]);
    assert_eq!(result(&session, 0), (1, None));
    assert_eq!(state(&session, 0), CellExecState::Done);
    assert_eq!(session.held.len(), 1);
    assert_eq!(update(&mut session, common::sent("m2"), &mut painter), []);
    assert!(session.held.is_empty());
}

#[test]
fn live_output_snapshot() {
    let notebook = code(&["for i in range(5):\n    print(i)", "x"]);
    let (mut session, mut painter) = common::session(notebook, 80, 12);
    let _ = common::until_execute(&mut session, &mut painter);
    let input = IopubMsg::ExecuteInput {
        parent: MsgId::new("m1"),
        execution_count: 1,
    };
    for msg in [
        common::sent("m1"),
        Msg::Kernel(KernelEvent::Iopub(input)),
        common::kernel_stream("m1", "0\n"),
        common::kernel_stream("m1", "1\n"),
    ] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    session.settle(&mut painter);
    let rows = common::rows_of(&session.screen());
    assert!(rows[0].starts_with(">> 1 code [1] running ="), "{rows:?}");
    assert_eq!((rows[4].trim_end(), rows[5].trim_end()), ("0", "1"));
    assert!(rows[11].contains("busy (.venv)"), "{rows:?}");
    insta::assert_snapshot!("live_output", common::session_frame(&session));
}

#[test]
fn quitting_interrupts_only_a_running_cell() {
    fn quit(session: &mut Session, painter: &mut TestPainter, interrupt: bool) {
        for key in [Key::Quit, Key::Exit] {
            let effects = update(session, Msg::Key(key), painter);
            assert_eq!(effects, [Effect::Quit { interrupt }], "{key:?}");
        }
    }
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    quit(&mut session, &mut painter, false);
    let _ = run(&mut session, &mut painter);
    quit(&mut session, &mut painter, false);
    let _ = update(&mut session, common::found(), &mut painter);
    quit(&mut session, &mut painter, false);
    // The code is on its way before the result of the send is known.
    let _ = update(&mut session, common::started(), &mut painter);
    quit(&mut session, &mut painter, true);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    quit(&mut session, &mut painter, true);
    for (reply, sends) in [("m1", "m2"), ("m2", "")] {
        let done = common::reply(reply, ReplyStatus::Ok);
        let _ = update(&mut session, done, &mut painter);
        if !sends.is_empty() {
            let _ = update(&mut session, common::sent(sends), &mut painter);
        }
    }
    quit(&mut session, &mut painter, false);
}

#[test]
fn quitting_works_after_a_first_g() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::press(&mut session, &mut painter, KeyCode::Char('g'));
    let effects = common::press(&mut session, &mut painter, KeyCode::Char('q'));
    assert_eq!(effects, [Effect::Quit { interrupt: false }]);
}

fn run_all(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    common::press(session, painter, KeyCode::Char('R'))
}

/// The kernel answers the send of `id` and then runs the cell to `status`,
/// returning what the reply leads to.
fn finish(
    session: &mut Session,
    painter: &mut TestPainter,
    id: &str,
    status: ReplyStatus,
) -> Vec<Effect> {
    assert_eq!(update(session, common::sent(id), painter), []);
    update(session, common::reply(id, status), painter)
}

#[test]
fn running_all_sends_the_cells_with_code_from_the_top() {
    let notebook = common::notebook(&[
        common::code_cell("a", None, &[]),
        common::markdown_cell("# T"),
        common::code_cell(" \n", None, &[]),
        common::code_cell("b", None, &[]),
    ]);
    let (mut session, mut painter) = common::session(notebook, 80, 40);
    assert_eq!(run_all(&mut session, &mut painter), [Effect::Find]);
    let states: Vec<_> = (0..4).map(|index| state(&session, index)).collect();
    assert_eq!(
        states,
        [
            CellExecState::Running,
            CellExecState::Idle,
            CellExecState::Idle,
            CellExecState::Queued
        ]
    );
    let _ = update(&mut session, common::found(), &mut painter);
    let effects = update(&mut session, common::started(), &mut painter);
    assert_eq!(effects, [execute("a")]);
    let effects = finish(&mut session, &mut painter, "m1", ReplyStatus::Ok);
    assert_eq!(effects, [execute("b")]);
}

#[test]
fn running_all_without_code_only_says_why() {
    let julia = with_metadata(
        r#"{"language_info":{"name":"julia"}}"#,
        &[common::code_cell("a", None, &[])],
    );
    for (notebook, notice) in [
        (
            common::notebook(&[common::markdown_cell("# T")]),
            "No cell in this notebook has code to run.",
        ),
        (julia, "Europa runs Python notebooks only."),
    ] {
        let (mut session, mut painter) = common::session(notebook, 80, 40);
        assert_eq!(run_all(&mut session, &mut painter), []);
        assert_eq!(session.screen().notice, Some(notice));
    }
}

#[test]
fn moving_during_a_run_leaves_the_queue_alone() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    let _ = run_all(&mut session, &mut painter);
    let states = |session: &Session| -> Vec<_> { (0..3).map(|n| state(session, n)).collect() };
    let before = states(&session);
    for key in ['j', 'k', ']', '[', 'g', 'g', 'G'] {
        let effects = common::press(&mut session, &mut painter, KeyCode::Char(key));
        assert_eq!(effects, [], "{key}");
    }
    assert_eq!(states(&session), before);
}

#[test]
fn running_all_during_a_run_queues_every_cell_in_order() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    next(&mut session, &mut painter);
    next(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), []);
    assert_eq!(run_all(&mut session, &mut painter), []);
    for (id, next) in [("m1", "a"), ("m2", "b"), ("m3", "c")] {
        let effects = finish(&mut session, &mut painter, id, ReplyStatus::Ok);
        assert_eq!(effects, [execute(next)]);
    }
}

#[test]
fn a_terminal_of_one_row_runs_all_cells_too() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 1);
    assert_eq!(run_all(&mut session, &mut painter), [Effect::Find]);
}

#[test]
fn a_failure_stops_the_queue_and_says_how_much_was_not_run() {
    for status in [ReplyStatus::Error, ReplyStatus::Aborted] {
        let notebook = common::notebook(&[
            common::code_cell("a", None, &[]),
            common::code_cell("b", None, &[]),
            common::code_cell("c", Some(4), &[common::stream("stdout", "old\n")]),
        ]);
        let (mut session, mut painter) = common::session(notebook, 80, 40);
        let _ = run_all(&mut session, &mut painter);
        let _ = update(&mut session, common::found(), &mut painter);
        let _ = update(&mut session, common::started(), &mut painter);
        let effects = finish(&mut session, &mut painter, "m1", ReplyStatus::Ok);
        assert_eq!(effects, [execute("b")]);

        let effects = finish(&mut session, &mut painter, "m2", status);
        assert_eq!(effects, [], "{status:?}");
        assert_eq!(state(&session, 1), CellExecState::Error);
        assert_eq!(state(&session, 2), CellExecState::Idle);
        assert_eq!(result(&session, 2), (1, Some(4)));
        assert_eq!(
            session.screen().notice,
            Some("Stopped after the failure: 1 queued cell(s) not run.")
        );
        assert_eq!(run(&mut session, &mut painter), [execute("a")]);
    }
}

#[test]
fn a_failure_with_nothing_queued_says_nothing() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let effects = finish(&mut session, &mut painter, "m1", ReplyStatus::Error);
    assert_eq!(effects, []);
    assert_eq!(session.screen().notice, None);
}

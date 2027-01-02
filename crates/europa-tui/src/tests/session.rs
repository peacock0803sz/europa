//! Running cells, from messages to effects and state.

use std::time::{Duration, SystemTime};

use europa_core::{
    kernel_died_message, CandidateReport, Cell, CellExecState, CellPixels, Discovery,
    DiscoveryError, IopubMsg, JsonMap, KernelError, KernelEvent, KernelInfo, KernelLaunch,
    LanguageInfo, MsgId, Notebook, Output, ProcessExit, PythonSource, Rejection, ReplyStatus,
    SpawnError, SpawnErrorKind, WarningReason,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::ConfigError;
use crate::message::Message;
use crate::notebook_file::{Baseline, ReadCause, ReadError, SaveError};
use crate::notice::Notice;
use crate::session::{Effect, FindError, Msg, Phase, Session, Timer};
use crate::tests::common::{self, update, TestPainter};
use crate::tests::scripted;
use crate::viewer::{Key, Position};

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
    let selected = session.viewer.selected;
    let resize = Msg::Resize {
        columns: 60,
        rows: 30,
        cell_pixels: CellPixels::DEFAULT,
    };
    assert_eq!(update(&mut session, resize, &mut painter), []);
    assert_eq!((session.viewer.selected, selected), (9, 9));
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
    let output = common::kernel_stream("m1", "1\n");
    assert_eq!(update(&mut session, output, &mut painter), []);
    let done = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), []);
    assert_eq!(session.screen().kernel, "idle");
    assert_eq!(state(&session, 0), CellExecState::Done);
    assert_eq!(result(&session, 0), (1, None));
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
fn output_that_the_reply_overtook_stays_out_of_a_rerun() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    let _ = run(&mut session, &mut painter);
    let done = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), [execute("a")]);
    for msg in [
        common::kernel_stream("m1", "previous\n"),
        common::idle("m1"),
        common::sent("m2"),
    ] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    assert_eq!(result(&session, 0), (0, None));
    let output = common::kernel_stream("m2", "new\n");
    let _ = update(&mut session, output, &mut painter);
    assert_eq!(result(&session, 0), (1, None));
}

#[test]
fn output_that_arrives_after_a_cell_ended_is_drawn() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    for msg in [
        common::sent("m1"),
        common::reply("m1", ReplyStatus::Ok),
        common::idle("m1"),
    ] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    let _ = settled(&mut session, &mut painter);
    let late = common::kernel_stream("m1", "late\n");
    assert_eq!(update(&mut session, late, &mut painter), []);
    assert_eq!(result(&session, 0), (1, None));
    assert_eq!(state(&session, 0), CellExecState::Done);
    assert_eq!(settled(&mut session, &mut painter), [0]);
}

#[test]
fn the_screen_says_when_results_are_not_saved() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    assert!(!session.screen().unsaved);
    let output = common::kernel_stream("m1", "1\n");
    let _ = update(&mut session, output, &mut painter);
    assert!(session.screen().unsaved);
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
        let effects = update(session, Msg::Key(Key::Quit), painter);
        assert_eq!(effects, [Effect::Quit { interrupt }]);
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

fn press(session: &mut Session, painter: &mut TestPainter, code: KeyCode) {
    assert_eq!(common::press(session, painter, code), [], "{code:?}");
}

fn close(session: &mut Session, painter: &mut TestPainter) {
    press(session, painter, KeyCode::Char('q'));
    assert!(session.message.is_none());
}

fn text(session: &Session) -> &str {
    &session.message.as_ref().expect("a message").text
}

fn saved(session: &Session) -> String {
    europa_core::serialize(&session.notebook)
}

fn config_error() -> ConfigError {
    ConfigError {
        path: "/home/me/.config/europa/config.toml".into(),
        reason: "invalid table header".to_owned(),
    }
}

/// A MIME bundle of plain text.
fn bundle(text: &str) -> JsonMap {
    JsonMap::from([("text/plain".to_owned(), text.into())])
}

#[test]
fn a_failed_search_says_why_and_searches_again_next_time() {
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = run_all(&mut session, &mut painter);
    let found = Msg::Found(Err(FindError::Config(config_error())));
    assert_eq!(update(&mut session, found, &mut painter), []);
    assert_eq!(session.phase, Phase::Off);
    assert_eq!(state(&session, 0), CellExecState::Idle);
    assert_eq!(state(&session, 1), CellExecState::Idle);
    assert_eq!(
        text(&session),
        FindError::Config(config_error()).to_string()
    );
    close(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), [Effect::Find]);
}

#[test]
fn find_error_config_snapshot() {
    let error = FindError::Config(config_error());
    insta::assert_snapshot!("find_error_config", error.to_string());
}

#[test]
fn find_error_discovery_snapshot() {
    let error = FindError::Discovery {
        error: DiscoveryError::ConfigNotAbsolute {
            path: "py/bin/python".into(),
        },
        config: Some(config_error().path),
    };
    insta::assert_snapshot!("find_error_discovery", error.to_string());
}

#[test]
fn a_search_without_a_config_file_names_none() {
    let error = FindError::Discovery {
        error: DiscoveryError::ConfigNotAbsolute { path: "py".into() },
        config: None,
    };
    assert!(!error.to_string().contains("Europa config"), "{error}");
}

#[test]
fn a_failed_start_says_why_and_starts_the_same_python_next_time() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = run(&mut session, &mut painter);
    let start = update(&mut session, common::found(), &mut painter);
    let error = SpawnError {
        kind: SpawnErrorKind::IpykernelMissing,
        python: "/proj/.venv/bin/python".into(),
        stderr_tail: String::new(),
    };
    let failed = Msg::Started(Err(error.clone()));
    assert_eq!(update(&mut session, failed, &mut painter), []);
    assert_eq!(session.phase, Phase::Off);
    assert_eq!(state(&session, 0), CellExecState::Idle);
    assert_eq!(text(&session), error.to_string());
    assert_eq!(session.screen().source, Some(&PythonSource::DotVenv));
    close(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), start);
}

#[test]
fn a_death_returns_queued_cells_to_idle_and_keeps_the_rest() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    let _ = run_all(&mut session, &mut painter);
    let start = update(&mut session, common::found(), &mut painter);
    let _ = update(&mut session, common::started(), &mut painter);
    let _ = finish(&mut session, &mut painter, "m1", ReplyStatus::Ok);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    let input = IopubMsg::ExecuteInput {
        parent: MsgId::new("m2"),
        execution_count: 7,
    };
    let input = Msg::Kernel(KernelEvent::Iopub(input));
    let _ = update(&mut session, input, &mut painter);
    let partial = common::kernel_stream("m2", "partial\n");
    let _ = update(&mut session, partial, &mut painter);
    assert_eq!(result(&session, 1), (1, Some(7)));
    let _ = settled(&mut session, &mut painter);

    assert_eq!(update(&mut session, common::died(), &mut painter), []);
    assert_eq!(session.phase, Phase::Dead);
    assert_eq!(session.screen().kernel, "dead");
    assert_eq!(state(&session, 0), CellExecState::Done);
    assert_eq!(state(&session, 1), CellExecState::Idle);
    assert_eq!(state(&session, 2), CellExecState::Idle);
    // The run that the death cut off keeps its output, without a count.
    assert_eq!(result(&session, 1), (1, None));
    assert_eq!(settled(&mut session, &mut painter), [1, 2]);
    let died = kernel_died_message(ProcessExit::Signal(9), "Killed\n");
    assert_eq!(text(&session), died);

    close(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), start);
}

#[test]
fn a_death_during_a_send_keeps_the_last_result() {
    let (mut session, mut painter) = common::session(one_ran_before(), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    assert_eq!(update(&mut session, common::died(), &mut painter), []);
    let dead = KernelError::Dead {
        exit: ProcessExit::Signal(9),
    };
    assert_eq!(update(&mut session, Msg::Sent(Err(dead)), &mut painter), []);
    assert_eq!(session.phase, Phase::Dead);
    assert_eq!(result(&session, 0), (1, Some(3)));
}

#[test]
fn a_death_while_idle_quits_without_interrupting() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = finish(&mut session, &mut painter, "m1", ReplyStatus::Error);
    let _ = update(&mut session, common::died(), &mut painter);
    assert_eq!(session.phase, Phase::Dead);
    assert_eq!(state(&session, 0), CellExecState::Error);
    // The first `q` closes the message of the death.
    close(&mut session, &mut painter);
    let effects = update(&mut session, Msg::Key(Key::Quit), &mut painter);
    assert_eq!(effects, [Effect::Quit { interrupt: false }]);
}

#[test]
fn a_new_kernel_does_not_replace_the_displays_of_a_dead_one() {
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let shown = IopubMsg::DisplayData {
        parent: MsgId::new("m1"),
        data: bundle("before"),
        metadata: JsonMap::new(),
        display_id: Some("p".to_owned()),
    };
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    let shown = Msg::Kernel(KernelEvent::Iopub(shown));
    let _ = update(&mut session, shown, &mut painter);
    let _ = update(&mut session, common::died(), &mut painter);
    close(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let effects = update(&mut session, common::started(), &mut painter);
    assert_eq!(effects, [execute("b")]);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    let replaced = IopubMsg::UpdateDisplayData {
        parent: MsgId::new("m2"),
        data: bundle("after"),
        metadata: JsonMap::new(),
        display_id: "p".to_owned(),
    };
    let replaced = Msg::Kernel(KernelEvent::Iopub(replaced));
    assert_eq!(update(&mut session, replaced, &mut painter), []);
    assert!(saved(&session).contains("before"));
    assert!(!saved(&session).contains("after"));
}

#[test]
fn a_death_right_after_the_start_is_told_after_the_send() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = run(&mut session, &mut painter);
    let start = update(&mut session, common::found(), &mut painter);
    assert_eq!(update(&mut session, common::died(), &mut painter), []);
    assert_eq!(session.phase, Phase::Starting);
    assert!(session.message.is_none());

    let effects = update(&mut session, common::started(), &mut painter);
    assert_eq!(effects, [execute("a")]);
    let dead = KernelError::Dead {
        exit: ProcessExit::Signal(9),
    };
    assert_eq!(update(&mut session, Msg::Sent(Err(dead)), &mut painter), []);
    assert_eq!(session.phase, Phase::Dead);
    assert!(text(&session).starts_with("The kernel died"));
    close(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), start);
}

#[test]
fn warnings_become_notices_without_touching_the_run() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    let warnings = [
        (
            WarningReason::BadSignature,
            "Ignored a kernel message whose signature does not match.",
        ),
        (
            WarningReason::Malformed,
            "Ignored a kernel message that could not be read: bad json",
        ),
    ];
    let warning = |reason| {
        Msg::Kernel(KernelEvent::Warning {
            reason,
            msg_type: None,
            detail: "bad json".to_owned(),
        })
    };
    for (reason, notice) in warnings {
        assert_eq!(update(&mut session, warning(reason), &mut painter), []);
        assert_eq!(session.screen().notice, Some(notice));
    }
    session.notice = None;
    let info = KernelInfo {
        protocol_version: "5.4".to_owned(),
        implementation: "ipython".to_owned(),
        implementation_version: "9.0".to_owned(),
        language: LanguageInfo {
            name: "python".to_owned(),
            version: "3.14".to_owned(),
            file_extension: None,
        },
        banner: String::new(),
    };
    for msg in [
        warning(WarningReason::UnknownType),
        Msg::Kernel(KernelEvent::Restarted { info }),
    ] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
        assert_eq!(session.screen().notice, None);
    }
    assert_eq!(state(&session, 0), CellExecState::Running);
    assert_eq!(result(&session, 0), (0, None));
}

/// 31 lines, which do not fit on a screen of 24 rows.
fn long_text() -> String {
    (1..=31).map(|n| format!("line {n}\n")).collect()
}

#[test]
fn keys_scroll_and_close_a_message() {
    let (mut session, mut painter) = common::session(common::large_notebook(10), 80, 24);
    next(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let view = (session.viewer.selected, session.viewer.position);
    let open = |session: &mut Session| {
        session.message = Some(Message::new(long_text(), 80, 24));
    };
    open(&mut session);
    for (code, top) in [
        (KeyCode::Char('j'), 1),
        (KeyCode::Down, 2),
        (KeyCode::Char('k'), 1),
        (KeyCode::Up, 0),
    ] {
        press(&mut session, &mut painter, code);
        assert_eq!(session.message.as_ref().expect("shown").top, top);
    }
    for code in ['r', 'R', ']', '[', 'g', 'g', 'G'] {
        press(&mut session, &mut painter, KeyCode::Char(code));
        assert_eq!(text(&session), long_text(), "{code}");
        assert_eq!(session.phase, Phase::Off, "{code}");
    }
    assert_eq!((session.viewer.selected, session.viewer.position), view);
    for code in [KeyCode::Esc, KeyCode::Char('q')] {
        open(&mut session);
        press(&mut session, &mut painter, code);
        assert!(session.message.is_none(), "{code:?}");
        assert_eq!((session.viewer.selected, session.viewer.position), view);
    }
    open(&mut session);
    close(&mut session, &mut painter);
    let effects = update(&mut session, Msg::Key(Key::Quit), &mut painter);
    assert_eq!(effects, [Effect::Quit { interrupt: false }]);
}

#[test]
fn a_message_takes_resizes_events_and_newer_messages() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 24);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    session.message = Some(Message::new("x".repeat(100), 80, 24));
    let resize = Msg::Resize {
        columns: 40,
        rows: 24,
        cell_pixels: CellPixels::DEFAULT,
    };
    assert_eq!(update(&mut session, resize, &mut painter), []);
    assert_eq!(session.message.as_ref().expect("shown").lines.len(), 3);
    let output = common::kernel_stream("m1", "out\n");
    assert_eq!(update(&mut session, output, &mut painter), []);
    close(&mut session, &mut painter);
    session.settle(&mut painter);
    let rows = common::rows_of(&session.screen());
    assert!(rows.iter().any(|row| row.trim_end() == "out"), "{rows:?}");

    session.message = Some(Message::new("old".to_owned(), 40, 24));
    let _ = update(&mut session, common::died(), &mut painter);
    assert!(text(&session).starts_with("The kernel died"));
}

/// A search that chose `/usr/bin/python3` after passing over the environments
/// next to the notebook for these reasons.
fn found_after(dot_venv: Rejection, venv: Rejection) -> Msg {
    let report = |source, rejection| CandidateReport {
        source,
        python: None,
        rejection,
        install: None,
    };
    Msg::Found(Ok(Discovery {
        python: "/usr/bin/python3".into(),
        source: PythonSource::PathPython3,
        skipped: vec![
            report(PythonSource::Config, Rejection::NotSet),
            report(PythonSource::DotVenv, dot_venv),
            report(PythonSource::Venv, venv),
        ],
    }))
}

#[test]
fn an_environment_that_cannot_import_ipykernel_is_named() {
    let cannot = || Rejection::CannotImport {
        exit: ProcessExit::Code(1),
        stderr_tail: String::new(),
    };
    let dot_venv = ".venv cannot import ipykernel; using /usr/bin/python3";
    let venv = "venv cannot import ipykernel; using /usr/bin/python3";
    for (first, second, notice) in [
        (cannot(), cannot(), Some(dot_venv)),
        (Rejection::NotFound, cannot(), Some(venv)),
        (Rejection::NotFound, Rejection::NotFound, None),
    ] {
        let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
        let _ = run(&mut session, &mut painter);
        let _ = update(&mut session, found_after(first, second), &mut painter);
        assert_eq!(session.screen().notice, notice);
        press(&mut session, &mut painter, KeyCode::Char('j'));
        assert_eq!(session.screen().notice, None);
        assert_eq!(session.screen().source, Some(&PythonSource::PathPython3));
    }
}

#[test]
fn a_notice_lasts_until_the_next_key_outside_a_message() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let note = |session: &mut Session| session.notice = Some(Notice::plain("note"));
    note(&mut session);
    let resize = Msg::Resize {
        columns: 70,
        rows: 30,
        cell_pixels: CellPixels::DEFAULT,
    };
    assert_eq!(update(&mut session, resize, &mut painter), []);
    let output = common::kernel_stream("m9", "x");
    assert_eq!(update(&mut session, output, &mut painter), []);
    assert_eq!(session.screen().notice, Some("note"));
    for code in [
        KeyCode::Char('j'),
        KeyCode::Char('g'),
        KeyCode::Char(']'),
        KeyCode::Esc,
        KeyCode::Char('x'),
    ] {
        note(&mut session);
        press(&mut session, &mut painter, code);
        assert_eq!(session.screen().notice, None, "{code:?}");
    }
    note(&mut session);
    session.message = Some(Message::new("m".to_owned(), 70, 30));
    press(&mut session, &mut painter, KeyCode::Char('j'));
    close(&mut session, &mut painter);
    assert_eq!(session.screen().notice, Some("note"));
    press(&mut session, &mut painter, KeyCode::Char('j'));
    assert_eq!(session.screen().notice, None);
}

/// A session running its first cell, whose send gave `m1`, settled.
fn running(notebook: Notebook, rows: u16) -> (Session, TestPainter) {
    let (mut session, mut painter) = common::session(notebook, 80, rows);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    session.settle(&mut painter);
    let _ = painter.take_calls();
    (session, painter)
}

/// The cells that settling draws.
fn settled(session: &mut Session, painter: &mut TestPainter) -> Vec<usize> {
    session.settle(painter);
    painter.take_calls()
}

#[test]
fn settling_draws_a_cell_once_however_many_outputs_arrived() {
    let (mut session, mut painter) = running(code(&["a", "b"]), 40);
    for n in 0..1000 {
        let output = common::kernel_stream("m1", &format!("{n}\n"));
        let _ = update(&mut session, output, &mut painter);
    }
    assert!(painter.take_calls().is_empty(), "updating draws nothing");
    assert_eq!(settled(&mut session, &mut painter), [0]);
    assert!(settled(&mut session, &mut painter).is_empty());

    let Cell::Code(cell) = &session.notebook.cells[0] else {
        panic!("no code cell");
    };
    let [Output::Stream(stream)] = &cell.outputs[..] else {
        panic!("{:?}", cell.outputs);
    };
    let expected: String = (0..1000).map(|n| format!("{n}\n")).collect();
    assert_eq!(stream.text.text(), expected);
}

#[test]
fn settling_leaves_a_cell_out_of_view_to_the_move_that_shows_it() {
    let tall = "x = 1\n".repeat(30);
    let (mut session, mut painter) = common::session(code(&[&tall, "b"]), 80, 10);
    press(&mut session, &mut painter, KeyCode::Char('G'));
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    session.settle(&mut painter);
    press(&mut session, &mut painter, KeyCode::Char('g'));
    press(&mut session, &mut painter, KeyCode::Char('g'));
    let _ = painter.take_calls();

    let output = common::kernel_stream("m1", "out\n");
    let _ = update(&mut session, output.clone(), &mut painter);
    assert!(settled(&mut session, &mut painter).is_empty());
    // A move that brings the changed cell into view draws it, and then
    // settling has nothing left to draw.
    let _ = update(&mut session, output, &mut painter);
    press(&mut session, &mut painter, KeyCode::Char('G'));
    assert_eq!(painter.take_calls(), [1]);
    assert!(settled(&mut session, &mut painter).is_empty());
}

#[test]
fn settling_draws_the_cells_whose_state_changed() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    let _ = painter.take_calls();
    let _ = run(&mut session, &mut painter);
    assert_eq!(settled(&mut session, &mut painter), [0]);
    for queued in [1, 2] {
        next(&mut session, &mut painter);
        let _ = run(&mut session, &mut painter);
        assert_eq!(settled(&mut session, &mut painter), [queued]);
    }
    let _ = update(&mut session, common::found(), &mut painter);
    let _ = update(&mut session, common::started(), &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    assert!(settled(&mut session, &mut painter).is_empty());

    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    assert_eq!(settled(&mut session, &mut painter), [0, 1]);
    let _ = finish(&mut session, &mut painter, "m2", ReplyStatus::Error);
    assert_eq!(settled(&mut session, &mut painter), [1, 2]);

    let _ = run(&mut session, &mut painter);
    assert_eq!(settled(&mut session, &mut painter), [2]);
    let closed = Msg::Sent(Err(KernelError::Closed));
    let _ = update(&mut session, closed, &mut painter);
    assert_eq!(settled(&mut session, &mut painter), [2]);
}

#[test]
fn settling_draws_the_cell_whose_display_a_later_cell_updated() {
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = run_all(&mut session, &mut painter);
    let _ = update(&mut session, common::found(), &mut painter);
    let _ = update(&mut session, common::started(), &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    let shown = IopubMsg::DisplayData {
        parent: MsgId::new("m1"),
        data: bundle("half"),
        metadata: JsonMap::new(),
        display_id: Some("p".to_owned()),
    };
    let shown = Msg::Kernel(KernelEvent::Iopub(shown));
    let _ = update(&mut session, shown, &mut painter);
    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    session.settle(&mut painter);
    let _ = painter.take_calls();

    let updated = IopubMsg::UpdateDisplayData {
        parent: MsgId::new("m2"),
        data: bundle("full"),
        metadata: JsonMap::new(),
        display_id: "p".to_owned(),
    };
    let updated = Msg::Kernel(KernelEvent::Iopub(updated));
    let _ = update(&mut session, updated, &mut painter);
    assert_eq!(settled(&mut session, &mut painter), [0]);
}

#[test]
fn output_of_the_top_cell_keeps_the_view_in_place() {
    let (mut session, mut painter) = running(code(&["a", "b", "c", "d", "e", "f"]), 10);
    let lines = |session: &mut Session, painter: &mut TestPainter, id: &str| {
        for n in 0..20 {
            let output = common::kernel_stream(id, &format!("{n}\n"));
            let _ = update(session, output, painter);
        }
        session.settle(painter);
    };
    lines(&mut session, &mut painter, "m1");
    for _ in 0..10 {
        press(&mut session, &mut painter, KeyCode::Char('j'));
    }
    let view = (session.viewer.selected, session.viewer.position);
    assert_eq!(view, (0, Position { cell: 0, row: 10 }));
    lines(&mut session, &mut painter, "m1");
    assert_eq!((session.viewer.selected, session.viewer.position), view);

    // Running it again drops its output, and with it the line at the top.
    let _ = finish(&mut session, &mut painter, "m1", ReplyStatus::Ok);
    assert_eq!(run(&mut session, &mut painter), [execute("a")]);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    session.settle(&mut painter);
    assert_eq!(session.viewer.position, Position { cell: 0, row: 1 });
}

/// What an interrupt of a running cell asks for.
fn interrupts() -> [Effect; 2] {
    [
        Effect::Interrupt,
        Effect::Timer {
            timer: Timer::StillRunning,
            after: Duration::from_secs(5),
        },
    ]
}

/// The `KeyboardInterrupt` that the run `parent` reports.
fn keyboard_interrupt(parent: &str) -> Msg {
    Msg::Kernel(KernelEvent::Iopub(IopubMsg::Error {
        parent: MsgId::new(parent),
        ename: "KeyboardInterrupt".to_owned(),
        evalue: String::new(),
        traceback: Vec::new(),
    }))
}

fn notice(session: &Session) -> Option<&str> {
    session.screen().notice
}

/// A running cell with two waiting behind it, the first of which ran before.
fn two_waiting() -> (Session, TestPainter) {
    let notebook = common::notebook(&[
        common::code_cell("a", None, &[]),
        common::code_cell("b", Some(2), &[common::stream("stdout", "old\n")]),
        common::code_cell("c", None, &[]),
    ]);
    let (mut session, mut painter) = common::session(notebook, 80, 40);
    let _ = run_all(&mut session, &mut painter);
    let _ = update(&mut session, common::found(), &mut painter);
    let _ = update(&mut session, common::started(), &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    (session, painter)
}

#[test]
fn interrupting_asks_the_kernel_and_waits_for_the_reply() {
    for (status, end) in [
        (ReplyStatus::Error, CellExecState::Error),
        (ReplyStatus::Ok, CellExecState::Done),
    ] {
        let (mut session, mut painter) = running(code(&["a"]), 40);
        let before = common::kernel_stream("m1", "before\n");
        let _ = update(&mut session, before, &mut painter);
        assert_eq!(common::ctrl_c(&mut session, &mut painter), interrupts());
        assert_eq!(notice(&session), Some("Interrupt sent."));
        assert_eq!(state(&session, 0), CellExecState::Running);
        if status == ReplyStatus::Error {
            let _ = update(&mut session, keyboard_interrupt("m1"), &mut painter);
            assert_eq!(result(&session, 0), (2, None));
        }
        let done = common::reply("m1", status);
        assert_eq!(update(&mut session, done, &mut painter), []);
        assert_eq!(state(&session, 0), end);
        assert_eq!(notice(&session), None);
        assert_eq!(session.screen().kernel, "idle");
        assert_eq!(run(&mut session, &mut painter), [execute("a")]);
    }
}

#[test]
fn ii_interrupts_like_ctrl_c() {
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let effects = common::press_twice(&mut session, &mut painter, 'i');
    assert_eq!(effects, interrupts());
    assert_eq!(notice(&session), Some("Interrupt sent."));
    // The next `i` is the first of a new pair.
    press(&mut session, &mut painter, KeyCode::Char('i'));
}

#[test]
fn keys_between_two_presses_part_them() {
    let (mut session, mut painter) = running(common::large_notebook(10), 40);
    next(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let view = (session.viewer.selected, session.viewer.position);

    // `i`, `k`, `i` interrupts nothing, and `g`, `i`, `g` goes nowhere.
    press(&mut session, &mut painter, KeyCode::Char('i'));
    press(&mut session, &mut painter, KeyCode::Char('j'));
    press(&mut session, &mut painter, KeyCode::Char('k'));
    press(&mut session, &mut painter, KeyCode::Char('i'));
    press(&mut session, &mut painter, KeyCode::Char('g'));
    press(&mut session, &mut painter, KeyCode::Char('i'));
    press(&mut session, &mut painter, KeyCode::Char('g'));
    assert_eq!((session.viewer.selected, session.viewer.position), view);
    assert!(!session.interrupted);

    // A message between them parts them too, and takes `ii` itself.
    press(&mut session, &mut painter, KeyCode::Char('i'));
    session.message = Some(Message::new("m".to_owned(), 80, 40));
    press(&mut session, &mut painter, KeyCode::Char('i'));
    press(&mut session, &mut painter, KeyCode::Char('i'));
    close(&mut session, &mut painter);
    press(&mut session, &mut painter, KeyCode::Char('i'));
    assert!(!session.interrupted);
    assert_eq!((session.viewer.selected, session.viewer.position), view);
}

#[test]
fn each_interrupt_asks_again() {
    let (mut session, mut painter) = running(code(&["a"]), 40);
    for _ in 0..2 {
        assert_eq!(common::ctrl_c(&mut session, &mut painter), interrupts());
        assert_eq!(notice(&session), Some("Interrupt sent."));
    }
}

#[test]
fn interrupting_cancels_the_queue() {
    for status in [ReplyStatus::Error, ReplyStatus::Ok] {
        let (mut session, mut painter) = two_waiting();
        assert_eq!(common::ctrl_c(&mut session, &mut painter), interrupts());
        let sent = "Interrupt sent. 2 queued cell(s) not run.";
        assert_eq!(notice(&session), Some(sent));
        assert_eq!(state(&session, 1), CellExecState::Idle);
        assert_eq!(state(&session, 2), CellExecState::Idle);
        assert_eq!(result(&session, 1), (1, Some(2)));
        let done = common::reply("m1", status);
        assert_eq!(update(&mut session, done, &mut painter), [], "{status:?}");
        assert_eq!(notice(&session), Some("2 queued cell(s) not run."));
        press(&mut session, &mut painter, KeyCode::Char('j'));
        assert_eq!(notice(&session), None);
    }
}

#[test]
fn a_run_asked_for_after_an_interrupt_is_cancelled_by_its_failure() {
    let (mut session, mut painter) = running(code(&["a", "b"]), 40);
    let _ = common::ctrl_c(&mut session, &mut painter);
    next(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), []);
    assert_eq!(state(&session, 1), CellExecState::Queued);
    let done = common::reply("m1", ReplyStatus::Error);
    assert_eq!(update(&mut session, done, &mut painter), []);
    assert_eq!(state(&session, 1), CellExecState::Idle);
    let stopped = "Stopped after the failure: 1 queued cell(s) not run.";
    assert_eq!(notice(&session), Some(stopped));
}

#[test]
fn an_interrupt_during_a_send_follows_it() {
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), []);
    let sent = "Interrupt sent. 1 queued cell(s) not run.";
    assert_eq!(notice(&session), Some(sent));
    assert_eq!(state(&session, 1), CellExecState::Idle);
    let effects = update(&mut session, common::sent("m1"), &mut painter);
    assert_eq!(effects, interrupts());
    assert_eq!(notice(&session), Some(sent));
}

#[test]
fn an_interrupt_during_a_send_that_ends_the_run_is_not_sent() {
    // The send fails, so nothing runs.
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let failed = Msg::Sent(Err(KernelError::Closed));
    assert_eq!(update(&mut session, failed, &mut painter), []);
    assert!(!session.interrupt_due);

    // The reply arrived before the result of the send.
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let done = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, done, &mut painter), []);
    assert_eq!(update(&mut session, common::sent("m1"), &mut painter), []);
    assert_eq!(state(&session, 0), CellExecState::Done);
    assert_eq!(notice(&session), None);

    // Nor is the cell interrupted that was asked for after it.
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = common::ctrl_c(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    let effects = update(&mut session, common::sent("m1"), &mut painter);
    assert_eq!(effects, [execute("b")]);
    assert_eq!(update(&mut session, common::sent("m2"), &mut painter), []);
}

#[test]
fn the_cancelled_count_outlives_other_notices() {
    let (mut session, mut painter) = two_waiting();
    let _ = common::ctrl_c(&mut session, &mut painter);
    let warning = Msg::Kernel(KernelEvent::Warning {
        reason: WarningReason::BadSignature,
        msg_type: None,
        detail: String::new(),
    });
    let _ = update(&mut session, warning, &mut painter);
    let told = "2 queued cell(s) not run. \
                Ignored a kernel message whose signature does not match.";
    assert_eq!(notice(&session), Some(told));

    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    let _ = run_all(&mut session, &mut painter);
    let _ = update(&mut session, common::found(), &mut painter);
    let _ = update(&mut session, common::started(), &mut painter);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let failed = Msg::Sent(Err(KernelError::Io {
        message: "broken".to_owned(),
    }));
    let _ = update(&mut session, failed, &mut painter);
    let told = "2 queued cell(s) not run. Could not run the cell: Kernel I/O failed: broken.";
    assert_eq!(notice(&session), Some(told));
}

const NOTHING_RUNS: Option<&str> = Some("No cell is running. Press q to quit.");

#[test]
fn an_interrupt_without_a_running_cell_says_so() {
    let julia = with_metadata(
        r#"{"language_info":{"name":"julia"}}"#,
        &[common::code_cell("a", None, &[])],
    );
    for notebook in [code(&["a"]), julia] {
        let (mut session, mut painter) = common::session(notebook, 80, 40);
        assert_eq!(common::ctrl_c(&mut session, &mut painter), []);
        assert_eq!(notice(&session), NOTHING_RUNS);
    }

    // Idle, and then dead.
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), []);
    assert_eq!(notice(&session), NOTHING_RUNS);
    let _ = update(&mut session, common::died(), &mut painter);
    close(&mut session, &mut painter);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), []);
    assert_eq!(notice(&session), NOTHING_RUNS);
}

#[test]
fn ctrl_c_interrupts_behind_a_message_and_never_quits() {
    let (mut session, mut painter) = running(code(&["a"]), 40);
    session.message = Some(Message::new("m".to_owned(), 80, 40));
    assert_eq!(common::ctrl_c(&mut session, &mut painter), interrupts());
    assert!(session.message.is_some());
    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    // Nothing runs: no effect, and nothing to tell behind the message.
    assert_eq!(common::ctrl_c(&mut session, &mut painter), []);
    assert_eq!(notice(&session), None);
    assert!(session.message.is_some());
    close(&mut session, &mut painter);
    let effects = common::press(&mut session, &mut painter, KeyCode::Char('q'));
    assert_eq!(effects, [Effect::Quit { interrupt: false }]);
}

const STOPPED: &str = "Stopped starting the kernel.";

/// A session of two cells whose kernel is in `phase` while one starts, with
/// `cells` of them asked for.
fn starting(phase: Phase, cells: usize) -> (Session, TestPainter) {
    let (mut session, mut painter) = if phase == Phase::Restarting {
        let (mut session, mut painter) = running(code(&["a", "b"]), 40);
        let done = common::reply("m1", ReplyStatus::Ok);
        let _ = update(&mut session, done, &mut painter);
        let _ = restart_keys(&mut session, &mut painter);
        (session, painter)
    } else {
        let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
        let _ = restart_keys(&mut session, &mut painter);
        if phase == Phase::Starting {
            let _ = update(&mut session, common::found(), &mut painter);
        }
        (session, painter)
    };
    for _ in 0..cells {
        let _ = run(&mut session, &mut painter);
        next(&mut session, &mut painter);
    }
    assert_eq!(session.phase, phase);
    (session, painter)
}

#[test]
fn an_interrupt_stops_a_kernel_that_is_starting() {
    type Interrupt = fn(&mut Session, &mut TestPainter) -> Vec<Effect>;
    let interrupts: [Interrupt; 2] = [common::ctrl_c, |session, painter| {
        common::press_twice(session, painter, 'i')
    }];
    for interrupt in interrupts {
        for phase in [Phase::Finding, Phase::Starting, Phase::Restarting] {
            for cells in [0, 2] {
                let case = format!("{phase:?} with {cells}");
                let (mut session, mut painter) = starting(phase, cells);
                let effects = interrupt(&mut session, &mut painter);
                assert_eq!(effects, [Effect::Cancel], "{case}");
                assert_eq!(session.screen().kernel, "no kernel");
                let told = match cells {
                    0 => STOPPED.to_owned(),
                    n => format!("{STOPPED} {n} queued cell(s) not run."),
                };
                assert_eq!(notice(&session), Some(told.as_str()), "{case}");
                // A restart keeps the result of the cell that ran before it.
                let first = match (phase, cells) {
                    (Phase::Restarting, 0) => CellExecState::Done,
                    _ => CellExecState::Idle,
                };
                assert_eq!(state(&session, 0), first, "{case}");
                assert_eq!(state(&session, 1), CellExecState::Idle, "{case}");
                // The next start goes on from where the search got.
                let again = run(&mut session, &mut painter);
                if phase == Phase::Finding {
                    assert_eq!(again, [Effect::Find], "{case}");
                } else {
                    assert!(matches!(again[..], [Effect::Start(_)]), "{case}");
                }
            }
        }
    }
}

#[test]
fn a_cancelled_start_counts_a_cell_asked_for_twice_once() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    for _ in 0..2 {
        let _ = run_all(&mut session, &mut painter);
    }
    let _ = common::ctrl_c(&mut session, &mut painter);
    let told = format!("{STOPPED} 3 queued cell(s) not run.");
    assert_eq!(notice(&session), Some(told.as_str()));
}

#[test]
fn a_cancelled_start_forgets_what_its_kernel_said() {
    let (mut session, mut painter) = starting(Phase::Starting, 1);
    assert_eq!(update(&mut session, common::died(), &mut painter), []);
    let _ = common::ctrl_c(&mut session, &mut painter);
    assert!(session.held.is_empty());
    let effects = restart_keys(&mut session, &mut painter);
    assert!(matches!(effects[..], [Effect::Start(_)]), "{effects:?}");
    assert_eq!(update(&mut session, common::started(), &mut painter), []);
    assert_eq!(session.screen().kernel, "idle");
}

#[test]
fn ctrl_c_stops_a_start_behind_a_message() {
    let (mut session, mut painter) = starting(Phase::Restarting, 0);
    session.message = Some(Message::new("m".to_owned(), 80, 40));
    assert_eq!(common::ctrl_c(&mut session, &mut painter), [Effect::Cancel]);
    assert!(session.message.is_some());
}

#[test]
fn an_interrupted_cell_that_goes_on_is_told_after_a_while() {
    let still = Msg::Timer(Timer::StillRunning);
    let (mut session, mut painter) = two_waiting();
    let _ = common::ctrl_c(&mut session, &mut painter);
    assert_eq!(update(&mut session, still.clone(), &mut painter), []);
    let going = "Still running. Ctrl-C interrupts again, 00 restarts the kernel.";
    assert_eq!(notice(&session), Some(going));
    let done = common::reply("m1", ReplyStatus::Error);
    let _ = update(&mut session, done, &mut painter);
    assert_eq!(notice(&session), Some("2 queued cell(s) not run."));

    let (mut session, mut painter) = running(code(&["a"]), 40);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let _ = update(&mut session, still, &mut painter);
    assert_eq!(notice(&session), Some(going));
    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    assert_eq!(notice(&session), None);
}

#[test]
fn an_interrupt_notice_does_not_outlive_the_kernel() {
    for (waiting, left) in [(false, None), (true, Some("2 queued cell(s) not run."))] {
        let (mut session, mut painter) = if waiting {
            two_waiting()
        } else {
            running(code(&["a"]), 40)
        };
        let _ = common::ctrl_c(&mut session, &mut painter);
        let _ = update(&mut session, common::died(), &mut painter);
        close(&mut session, &mut painter);
        assert_eq!(notice(&session), left, "waiting: {waiting}");
    }
}

#[test]
fn a_time_that_passes_for_nothing_changes_nothing() {
    let still = Msg::Timer(Timer::StillRunning);
    // After the reply, and while a later cell runs.
    let (mut session, mut painter) = running(code(&["a", "b"]), 40);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    assert_eq!(update(&mut session, still.clone(), &mut painter), []);
    assert_eq!(notice(&session), None);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    assert_eq!(update(&mut session, still.clone(), &mut painter), []);
    assert_eq!(notice(&session), None);

    // After a death.
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let _ = update(&mut session, common::died(), &mut painter);
    close(&mut session, &mut painter);
    assert_eq!(update(&mut session, still.clone(), &mut painter), []);
    assert_eq!(notice(&session), None);
    assert_eq!(session.phase, Phase::Dead);

    // After a restart, while the new kernel runs the cell again.
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let _ = restart_keys(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = update(&mut session, restarted(), &mut painter);
    let told = notice(&session).map(str::to_owned);
    assert_eq!(update(&mut session, still, &mut painter), []);
    assert_eq!(notice(&session), told.as_deref());
}

/// The wait for a reply that trails the idle status of an interrupted run.
const AWAIT_REPLY: Effect = Effect::Timer {
    timer: Timer::NoReply,
    after: Duration::from_secs(1),
};

const NO_RESULT: &str = "The kernel ended the cell without a result.";

#[test]
fn a_run_that_ends_without_a_reply_fails_after_a_grace_period() {
    let no_reply = Msg::Timer(Timer::NoReply);
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let input = IopubMsg::ExecuteInput {
        parent: MsgId::new("m1"),
        execution_count: 3,
    };
    for msg in [
        Msg::Kernel(KernelEvent::Iopub(input)),
        common::kernel_stream("m1", "partial\n"),
    ] {
        let _ = update(&mut session, msg, &mut painter);
    }
    let _ = common::ctrl_c(&mut session, &mut painter);
    let effects = update(&mut session, common::idle("m1"), &mut painter);
    assert_eq!(effects, [AWAIT_REPLY]);
    assert_eq!(state(&session, 0), CellExecState::Running);

    assert_eq!(update(&mut session, no_reply.clone(), &mut painter), []);
    assert_eq!(state(&session, 0), CellExecState::Error);
    assert_eq!(session.screen().kernel, "idle");
    assert_eq!(notice(&session), Some(NO_RESULT));
    assert_eq!(result(&session, 0), (1, Some(3)));
    // A reply that comes after all changes nothing.
    let late = common::reply("m1", ReplyStatus::Ok);
    assert_eq!(update(&mut session, late, &mut painter), []);
    assert_eq!(state(&session, 0), CellExecState::Error);
    assert_eq!(run(&mut session, &mut painter), [execute("a")]);
}

#[test]
fn a_run_without_a_reply_says_how_many_cells_were_not_run() {
    let no_reply = Msg::Timer(Timer::NoReply);
    let (mut session, mut painter) = two_waiting();
    let _ = common::ctrl_c(&mut session, &mut painter);
    let _ = update(&mut session, common::idle("m1"), &mut painter);
    let _ = update(&mut session, no_reply.clone(), &mut painter);
    let told = format!("{NO_RESULT} 2 queued cell(s) not run.");
    assert_eq!(notice(&session), Some(told.as_str()));

    // A cell asked for after the interrupt is cancelled with the run.
    let (mut session, mut painter) = running(code(&["a", "b"]), 40);
    let _ = common::ctrl_c(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = update(&mut session, common::idle("m1"), &mut painter);
    let _ = update(&mut session, no_reply, &mut painter);
    assert_eq!(state(&session, 1), CellExecState::Idle);
    let told = format!("{NO_RESULT} 1 queued cell(s) not run.");
    assert_eq!(notice(&session), Some(told.as_str()));
}

#[test]
fn a_reply_that_arrives_in_time_decides_the_result() {
    let no_reply = Msg::Timer(Timer::NoReply);
    for reply_first in [true, false] {
        let (mut session, mut painter) = running(code(&["a"]), 40);
        let _ = common::ctrl_c(&mut session, &mut painter);
        let reply = common::reply("m1", ReplyStatus::Ok);
        let (first, second) = if reply_first {
            (reply, common::idle("m1"))
        } else {
            (common::idle("m1"), reply)
        };
        let _ = update(&mut session, first, &mut painter);
        let _ = update(&mut session, second, &mut painter);
        assert_eq!(update(&mut session, no_reply.clone(), &mut painter), []);
        assert_eq!(state(&session, 0), CellExecState::Done);
        assert_eq!(notice(&session), None);
    }
}

#[test]
fn interrupting_an_idle_run_only_waits_for_its_reply() {
    let (mut session, mut painter) = running(code(&["a"]), 40);
    assert_eq!(update(&mut session, common::idle("m1"), &mut painter), []);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), [AWAIT_REPLY]);
    let waiting = "Waiting for the result of the cell.";
    assert_eq!(notice(&session), Some(waiting));

    // The same when the idle status came before the result of the send.
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let _ = update(&mut session, common::idle("m1"), &mut painter);
    let effects = update(&mut session, common::sent("m1"), &mut painter);
    assert_eq!(effects, [AWAIT_REPLY]);
    let told = format!("{waiting} 1 queued cell(s) not run.");
    assert_eq!(notice(&session), Some(told.as_str()));
}

#[test]
fn an_idle_run_that_was_not_interrupted_waits_on() {
    let (mut session, mut painter) = running(code(&["a"]), 40);
    assert_eq!(update(&mut session, common::idle("m1"), &mut painter), []);
    let no_reply = Msg::Timer(Timer::NoReply);
    assert_eq!(update(&mut session, no_reply, &mut painter), []);
    assert_eq!(state(&session, 0), CellExecState::Running);
}

/// Press `00`.
fn restart_keys(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    common::press_twice(session, painter, '0')
}

fn restarted() -> Msg {
    Msg::Kernel(KernelEvent::Restarted {
        info: scripted::info(),
    })
}

fn spawn_error() -> SpawnError {
    SpawnError {
        kind: SpawnErrorKind::IpykernelMissing,
        python: "/proj/.venv/bin/python".into(),
        stderr_tail: String::new(),
    }
}

fn restart_failed() -> Msg {
    Msg::RestartFailed(KernelError::Spawn(spawn_error()))
}

const RESTARTED: &str = "The kernel restarted, and its variables are gone.";
const STILL_STARTING: Option<&str> = Some("The kernel is still starting. Ctrl-C stops it.");

#[test]
fn a_restart_without_a_kernel_starts_one_and_runs_nothing() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    assert_eq!(restart_keys(&mut session, &mut painter), [Effect::Find]);
    assert_eq!(session.screen().kernel, "finding python");
    let start = update(&mut session, common::found(), &mut painter);
    assert!(matches!(start[..], [Effect::Start(_)]), "{start:?}");
    assert_eq!(update(&mut session, common::started(), &mut painter), []);
    assert_eq!(session.screen().kernel, "idle");
    assert_eq!(notice(&session), None);
    assert_eq!(state(&session, 0), CellExecState::Idle);

    // Once a Python was found, it is started without a search.
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = run(&mut session, &mut painter);
    let start = update(&mut session, common::found(), &mut painter);
    let failed = Msg::Started(Err(spawn_error()));
    let _ = update(&mut session, failed.clone(), &mut painter);
    close(&mut session, &mut painter);
    assert_eq!(restart_keys(&mut session, &mut painter), start);
    assert_eq!(update(&mut session, failed, &mut painter), []);
    assert_eq!(session.phase, Phase::Off);
    assert_eq!(text(&session), spawn_error().to_string());

    // A death during the start is told after it.
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = restart_keys(&mut session, &mut painter);
    let _ = update(&mut session, common::found(), &mut painter);
    assert_eq!(update(&mut session, common::died(), &mut painter), []);
    assert_eq!(update(&mut session, common::started(), &mut painter), []);
    assert_eq!(session.phase, Phase::Dead);
    assert!(text(&session).starts_with("The kernel died"));
}

#[test]
fn a_restart_asks_the_kernel_to_interrupt_a_running_cell() {
    // Idle.
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let done = common::reply("m1", ReplyStatus::Ok);
    let _ = update(&mut session, done, &mut painter);
    let effects = restart_keys(&mut session, &mut painter);
    assert_eq!(effects, [Effect::Restart { interrupt: false }]);
    assert_eq!(session.screen().kernel, "restarting");
    assert_eq!(notice(&session), None);
    assert_eq!(update(&mut session, restarted(), &mut painter), []);
    assert_eq!(session.screen().kernel, "idle");
    assert_eq!(notice(&session), Some(RESTARTED));

    // Busy, and busy before the result of the send.
    for send_ended in [true, false] {
        let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
        let _ = common::until_execute(&mut session, &mut painter);
        if send_ended {
            let _ = update(&mut session, common::sent("m1"), &mut painter);
        }
        let effects = restart_keys(&mut session, &mut painter);
        let interrupted = Effect::Restart { interrupt: true };
        assert_eq!(effects, [interrupted], "sent: {send_ended}");
        assert_eq!(session.screen().kernel, "restarting");
    }

    // Dead.
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let _ = update(&mut session, common::died(), &mut painter);
    close(&mut session, &mut painter);
    let effects = restart_keys(&mut session, &mut painter);
    assert_eq!(effects, [Effect::Restart { interrupt: false }]);
}

#[test]
fn a_restart_while_a_kernel_starts_only_says_so() {
    // Finding, starting and restarting.
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = run(&mut session, &mut painter);
    assert_eq!(restart_keys(&mut session, &mut painter), []);
    assert_eq!(notice(&session), STILL_STARTING);
    let _ = update(&mut session, common::found(), &mut painter);
    assert_eq!(restart_keys(&mut session, &mut painter), []);
    assert_eq!(notice(&session), STILL_STARTING);
    assert_eq!(state(&session, 0), CellExecState::Running);

    let (mut session, mut painter) = running(code(&["a"]), 40);
    let _ = restart_keys(&mut session, &mut painter);
    assert_eq!(restart_keys(&mut session, &mut painter), []);
    assert_eq!(notice(&session), STILL_STARTING);
    assert_eq!(session.screen().kernel, "restarting");

    let julia = with_metadata(
        r#"{"language_info":{"name":"julia"}}"#,
        &[common::code_cell("a", None, &[])],
    );
    let (mut session, mut painter) = common::session(julia, 80, 40);
    assert_eq!(restart_keys(&mut session, &mut painter), []);
    assert_eq!(notice(&session), Some("Europa runs Python notebooks only."));
}

#[test]
fn what_is_told_of_a_start_ends_with_it() {
    // `Ctrl-C` would stop the cell, and no longer the start.
    for (phase, end, kernel) in [
        (
            Phase::Finding,
            Msg::Found(Err(FindError::Config(config_error()))),
            "no kernel",
        ),
        (Phase::Starting, common::started(), "busy"),
        (
            Phase::Starting,
            Msg::Started(Err(spawn_error())),
            "no kernel",
        ),
        (Phase::Restarting, restart_failed(), "dead"),
    ] {
        let (mut session, mut painter) = starting(phase, 1);
        assert_eq!(restart_keys(&mut session, &mut painter), []);
        assert_eq!(notice(&session), STILL_STARTING);
        let _ = update(&mut session, end, &mut painter);
        if session.message.is_some() {
            close(&mut session, &mut painter);
        }
        assert_eq!(session.screen().kernel, kernel, "{phase:?}");
        assert_eq!(notice(&session), None, "{phase:?}, {kernel}");
    }

    // That the kernel restarted is no news of one that died since.
    let (mut session, mut painter) = starting(Phase::Restarting, 1);
    let _ = update(&mut session, restarted(), &mut painter);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    assert_eq!(notice(&session), Some(RESTARTED));
    let _ = update(&mut session, common::died(), &mut painter);
    close(&mut session, &mut painter);
    assert_eq!(notice(&session), None);
}

#[test]
fn zeros_pair_only_with_each_other() {
    let (mut session, mut painter) = running(common::large_notebook(10), 40);
    next(&mut session, &mut painter);
    next(&mut session, &mut painter);
    let view = (session.viewer.selected, session.viewer.position);
    // `0`, `i`, `0` and `00` behind a message do nothing.
    press(&mut session, &mut painter, KeyCode::Char('0'));
    press(&mut session, &mut painter, KeyCode::Char('i'));
    press(&mut session, &mut painter, KeyCode::Char('0'));
    session.message = Some(Message::new("m".to_owned(), 80, 40));
    press(&mut session, &mut painter, KeyCode::Char('0'));
    press(&mut session, &mut painter, KeyCode::Char('0'));
    assert_eq!(session.phase, Phase::Ready);
    close(&mut session, &mut painter);
    // `i`, `0`, `0` restarts.
    press(&mut session, &mut painter, KeyCode::Char('i'));
    let effects = restart_keys(&mut session, &mut painter);
    assert_eq!(effects, [Effect::Restart { interrupt: true }]);
    assert_eq!((session.viewer.selected, session.viewer.position), view);
}

#[test]
fn a_restart_keeps_results_and_empties_the_number_of_the_running_cell() {
    let notebook = common::notebook(&[
        common::code_cell("a", None, &[]),
        common::code_cell("b", None, &[]),
        common::code_cell("c", None, &[]),
        common::code_cell("d", Some(9), &[common::stream("stdout", "old\n")]),
    ]);
    let (mut session, mut painter) = common::session(notebook, 80, 40);
    let input = |parent: &str, count| {
        Msg::Kernel(KernelEvent::Iopub(IopubMsg::ExecuteInput {
            parent: MsgId::new(parent),
            execution_count: count,
        }))
    };
    let _ = common::until_execute(&mut session, &mut painter);
    for msg in [
        common::sent("m1"),
        input("m1", 1),
        common::kernel_stream("m1", "one\n"),
        common::reply("m1", ReplyStatus::Ok),
    ] {
        let _ = update(&mut session, msg, &mut painter);
    }
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    for msg in [
        common::sent("m2"),
        input("m2", 2),
        common::reply("m2", ReplyStatus::Error),
    ] {
        let _ = update(&mut session, msg, &mut painter);
    }
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    for msg in [
        common::sent("m3"),
        input("m3", 3),
        common::kernel_stream("m3", "partial\n"),
    ] {
        let _ = update(&mut session, msg, &mut painter);
    }
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = settled(&mut session, &mut painter);

    let effects = restart_keys(&mut session, &mut painter);
    assert_eq!(effects, [Effect::Restart { interrupt: true }]);
    let states: Vec<_> = (0..4).map(|index| state(&session, index)).collect();
    assert_eq!(
        states,
        [
            CellExecState::Done,
            CellExecState::Error,
            CellExecState::Idle,
            CellExecState::Idle
        ]
    );
    assert_eq!(result(&session, 0), (1, Some(1)));
    assert_eq!(result(&session, 1), (0, Some(2)));
    assert_eq!(result(&session, 2), (1, None));
    assert_eq!(result(&session, 3), (1, Some(9)));
    assert_eq!(settled(&mut session, &mut painter), [2, 3]);

    // A cell whose send is awaited keeps the result of its last run.
    let (mut session, mut painter) = common::session(one_ran_before(), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = restart_keys(&mut session, &mut painter);
    assert_eq!(state(&session, 0), CellExecState::Idle);
    assert_eq!(result(&session, 0), (1, Some(3)));
}

#[test]
fn runs_asked_for_during_a_restart_follow_it() {
    let (mut session, mut painter) = running(code(&["a", "b", "c", "d"]), 40);
    next(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = restart_keys(&mut session, &mut painter);
    for _ in 0..2 {
        next(&mut session, &mut painter);
        assert_eq!(run(&mut session, &mut painter), []);
    }
    let states: Vec<_> = (0..4).map(|index| state(&session, index)).collect();
    assert_eq!(
        states,
        [
            CellExecState::Idle,
            CellExecState::Idle,
            CellExecState::Running,
            CellExecState::Queued
        ]
    );
    assert_eq!(
        update(&mut session, restarted(), &mut painter),
        [execute("c")]
    );
    let effects = finish(&mut session, &mut painter, "m2", ReplyStatus::Ok);
    assert_eq!(effects, [execute("d")]);
}

#[test]
fn a_restart_that_fails_leaves_the_kernel_dead() {
    for restart_next in [false, true] {
        let (mut session, mut painter) = running(code(&["a", "b"]), 40);
        let _ = restart_keys(&mut session, &mut painter);
        next(&mut session, &mut painter);
        let _ = run(&mut session, &mut painter);
        assert_eq!(update(&mut session, restart_failed(), &mut painter), []);
        assert_eq!(session.phase, Phase::Dead);
        assert_eq!(text(&session), spawn_error().to_string());
        assert_eq!(state(&session, 1), CellExecState::Idle);
        close(&mut session, &mut painter);
        if restart_next {
            let effects = restart_keys(&mut session, &mut painter);
            assert_eq!(effects, [Effect::Restart { interrupt: false }]);
        } else {
            let effects = run(&mut session, &mut painter);
            assert!(matches!(effects[..], [Effect::Start(_)]), "{effects:?}");
        }
    }
}

#[test]
fn what_the_old_kernel_still_says_is_dropped() {
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let shown = IopubMsg::DisplayData {
        parent: MsgId::new("m1"),
        data: bundle("before"),
        metadata: JsonMap::new(),
        display_id: Some("p".to_owned()),
    };
    let _ = update(
        &mut session,
        Msg::Kernel(KernelEvent::Iopub(shown)),
        &mut painter,
    );
    let _ = restart_keys(&mut session, &mut painter);
    let stale = [
        common::kernel_stream("m1", "late\n"),
        common::reply("m1", ReplyStatus::Ok),
        common::died(),
        Msg::Kernel(KernelEvent::Unresponsive),
        Msg::Kernel(KernelEvent::Warning {
            reason: WarningReason::BadSignature,
            msg_type: None,
            detail: String::new(),
        }),
    ];
    let unchanged = |session: &Session| {
        assert_eq!(state(session, 0), CellExecState::Idle);
        assert_eq!(result(session, 0), (1, None));
        assert_eq!(notice(session), None);
    };
    for msg in stale.clone() {
        assert_eq!(update(&mut session, msg, &mut painter), []);
        assert_eq!(session.phase, Phase::Restarting);
        assert!(session.message.is_none());
        unchanged(&session);
    }
    let _ = update(&mut session, restart_failed(), &mut painter);
    close(&mut session, &mut painter);
    for msg in stale {
        assert_eq!(update(&mut session, msg, &mut painter), []);
        assert_eq!(session.phase, Phase::Dead);
        assert!(session.message.is_none());
        unchanged(&session);
    }

    // A display of the old kernel is not replaced by the new one.
    let _ = restart_keys(&mut session, &mut painter);
    let _ = update(&mut session, restarted(), &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    let replaced = IopubMsg::UpdateDisplayData {
        parent: MsgId::new("m2"),
        data: bundle("after"),
        metadata: JsonMap::new(),
        display_id: "p".to_owned(),
    };
    let replaced = Msg::Kernel(KernelEvent::Iopub(replaced));
    assert_eq!(update(&mut session, replaced, &mut painter), []);
    assert!(!saved(&session).contains("after"));

    // What overtook the result of a send is not taken for the new kernel's.
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::died(), &mut painter);
    let _ = restart_keys(&mut session, &mut painter);
    let _ = update(&mut session, restarted(), &mut painter);
    let _ = run(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    assert_eq!(session.screen().kernel, "busy");
}

const NOT_RESPONDING: &str = "The kernel is not responding. 00 restarts it.";

fn unresponsive() -> Msg {
    Msg::Kernel(KernelEvent::Unresponsive)
}

fn responsive() -> Msg {
    Msg::Kernel(KernelEvent::Responsive)
}

/// The first of two cells runs, or ran when not `busy`.
fn idle_or_busy(busy: bool) -> (Session, TestPainter) {
    let (mut session, mut painter) = running(code(&["a", "b"]), 40);
    if !busy {
        let done = common::reply("m1", ReplyStatus::Ok);
        let _ = update(&mut session, done, &mut painter);
    }
    (session, painter)
}

#[test]
fn a_silent_kernel_is_shown_and_changes_nothing_else() {
    for (busy, usual) in [(false, "idle"), (true, "busy")] {
        let (mut session, mut painter) = idle_or_busy(busy);
        let before = (state(&session, 0), saved(&session));
        assert_eq!(update(&mut session, unresponsive(), &mut painter), []);
        assert_eq!(session.screen().kernel, "not responding");
        assert_eq!(notice(&session), Some(NOT_RESPONDING));
        assert_eq!((state(&session, 0), saved(&session)), before);
        assert_eq!(update(&mut session, responsive(), &mut painter), []);
        assert_eq!(session.screen().kernel, usual);
        assert_eq!(notice(&session), None);
    }
}

#[test]
fn a_kernel_that_answers_again_takes_only_its_own_notice_along() {
    // Another notice came in between.
    let (mut session, mut painter) = idle_or_busy(true);
    let _ = update(&mut session, unresponsive(), &mut painter);
    let warning = Msg::Kernel(KernelEvent::Warning {
        reason: WarningReason::BadSignature,
        msg_type: None,
        detail: String::new(),
    });
    let _ = update(&mut session, warning, &mut painter);
    let warned = notice(&session).map(str::to_owned);
    let _ = update(&mut session, responsive(), &mut painter);
    assert_eq!(notice(&session), warned.as_deref());

    // The count of the cancelled cells stays.
    let (mut session, mut painter) = two_waiting();
    let _ = common::ctrl_c(&mut session, &mut painter);
    let _ = update(&mut session, unresponsive(), &mut painter);
    let told = format!("{NOT_RESPONDING} 2 queued cell(s) not run.");
    assert_eq!(notice(&session), Some(told.as_str()));
    let _ = update(&mut session, responsive(), &mut painter);
    assert_eq!(notice(&session), Some("2 queued cell(s) not run."));
}

#[test]
fn silence_ends_with_the_kernel() {
    let (mut session, mut painter) = idle_or_busy(true);
    let _ = update(&mut session, unresponsive(), &mut painter);
    let _ = update(&mut session, common::died(), &mut painter);
    assert_eq!(session.screen().kernel, "dead");
    assert!(text(&session).starts_with("The kernel died"));
    assert_eq!(update(&mut session, responsive(), &mut painter), []);
    assert_eq!(session.phase, Phase::Dead);
    close(&mut session, &mut painter);
    assert_eq!(notice(&session), None);
    let _ = run(&mut session, &mut painter);
    let _ = update(&mut session, common::started(), &mut painter);
    assert_eq!(session.screen().kernel, "busy");

    let (mut session, mut painter) = idle_or_busy(false);
    let _ = update(&mut session, unresponsive(), &mut painter);
    let _ = restart_keys(&mut session, &mut painter);
    assert_eq!(session.screen().kernel, "restarting");
    let _ = update(&mut session, restarted(), &mut painter);
    assert_eq!(session.screen().kernel, "idle");
}

#[test]
fn a_failed_send_leaves_the_kernel_silent() {
    let (mut session, mut painter) = idle_or_busy(false);
    let _ = update(&mut session, unresponsive(), &mut painter);
    let effects = run(&mut session, &mut painter);
    assert!(matches!(effects[..], [Effect::Execute { .. }]));
    let failed = Msg::Sent(Err(KernelError::Io {
        message: "broken".to_owned(),
    }));
    let _ = update(&mut session, failed, &mut painter);
    assert_eq!(session.screen().kernel, "not responding");
    let _ = update(&mut session, responsive(), &mut painter);
    assert_eq!(session.screen().kernel, "idle");
}

#[test]
fn a_silent_kernel_takes_the_keys_as_before() {
    type Press = fn(&mut Session, &mut TestPainter) -> Vec<Effect>;
    let keys: [(&str, Press); 4] = [
        ("r", run),
        ("00", restart_keys),
        ("Ctrl-C", common::ctrl_c),
        ("q", |session, painter| {
            common::press(session, painter, KeyCode::Char('q'))
        }),
    ];
    for (name, press) in keys {
        for busy in [false, true] {
            let (mut session, mut painter) = idle_or_busy(busy);
            let usual = press(&mut session, &mut painter);
            let (mut session, mut painter) = idle_or_busy(busy);
            let _ = update(&mut session, unresponsive(), &mut painter);
            let effects = press(&mut session, &mut painter);
            assert_eq!(effects, usual, "{name}, busy: {busy}");
        }
    }
}

#[test]
fn only_a_key_starts_a_kernel_anew() {
    let (mut session, mut painter) = two_waiting();
    for msg in [unresponsive(), responsive(), common::died()] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    let (mut session, mut painter) = idle_or_busy(true);
    let _ = restart_keys(&mut session, &mut painter);
    let _ = run(&mut session, &mut painter);
    assert_eq!(update(&mut session, restart_failed(), &mut painter), []);
}

/// A run through every branch of the session, from moves to quitting.
fn scenario() -> Vec<Msg> {
    let key = |code: KeyCode| {
        let event = KeyEvent::new(code, KeyModifiers::NONE);
        Msg::Key(crate::keymap::key_from(event).expect("mapped"))
    };
    let type_key = |c: char| key(KeyCode::Char(c));
    let resize = Msg::Resize {
        columns: 60,
        rows: 10,
        cell_pixels: CellPixels::DEFAULT,
    };
    vec![
        type_key(']'),
        type_key('r'),
        Msg::Found(Err(FindError::Config(config_error()))),
        type_key('j'),
        type_key('q'),
        type_key('r'),
        common::found(),
        common::started(),
        type_key('R'),
        common::kernel_stream("m1", "early\n"),
        common::reply("m1", ReplyStatus::Ok),
        common::sent("m1"),
        common::sent("m2"),
        common::reply("m2", ReplyStatus::Error),
        type_key('r'),
        common::sent("m3"),
        common::kernel_stream("m3", "x\n"),
        common::died(),
        resize,
        type_key('j'),
        key(KeyCode::Esc),
        type_key('R'),
        common::started(),
        common::sent("m4"),
        unresponsive(),
        responsive(),
        type_key('i'),
        type_key('i'),
        Msg::Timer(Timer::StillRunning),
        common::idle("m4"),
        Msg::Timer(Timer::NoReply),
        type_key('0'),
        type_key('0'),
        type_key('r'),
        restarted(),
        common::sent("m5"),
        type_key('0'),
        type_key('0'),
        restart_failed(),
        key(KeyCode::Esc),
        type_key('r'),
        Msg::Key(Key::Interrupt),
        type_key('r'),
        common::started(),
        common::sent("m6"),
        type_key('G'),
        type_key('q'),
        type_key('d'),
    ]
}

#[test]
fn the_same_messages_give_the_same_state_and_effects() {
    let run_through = || {
        let notebook = common::notebook(&[
            common::code_cell("a", None, &[]),
            common::code_cell("b", None, &[]),
            common::markdown_cell("# T"),
            common::code_cell("c", None, &[]),
        ]);
        let (mut session, mut painter) = common::session(notebook, 80, 12);
        let effects: Vec<Effect> = scenario()
            .into_iter()
            .flat_map(|msg| update(&mut session, msg, &mut painter))
            .collect();
        session.settle(&mut painter);
        (effects, session)
    };
    let (first_effects, first) = run_through();
    let (second_effects, second) = run_through();

    let sources: Vec<&str> = first_effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Execute { code } => Some(code.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(sources, ["b", "a", "b", "a", "b", "b"]);
    // Every kind of effect came up, so the run took the paths it means to.
    for effect in [
        Effect::Interrupt,
        AWAIT_REPLY,
        Effect::Restart { interrupt: false },
        Effect::Restart { interrupt: true },
        Effect::Cancel,
    ] {
        assert!(first_effects.contains(&effect), "{effect:?}");
    }
    let quit = Effect::Quit { interrupt: true };
    assert_eq!(first_effects.last(), Some(&quit));

    assert_eq!(first_effects, second_effects);
    assert_eq!(first.exec, second.exec);
    assert_eq!(saved(&first), saved(&second));
    assert_eq!(first.phase, second.phase);
    assert_eq!(first.viewer.selected, second.viewer.selected);
    assert_eq!(first.viewer.position, second.viewer.position);
    let shown = |session: &Session| -> Vec<(usize, CellExecState)> {
        let visible = session.viewer.visible.iter();
        visible
            .map(|(&index, shown)| (index, shown.state))
            .collect()
    };
    assert_eq!(shown(&first), shown(&second));
    assert_eq!(first.notice, second.notice);
    let message = |session: &Session| {
        let message = session.message.as_ref();
        message.map(|message| (message.text.clone(), message.top))
    };
    assert_eq!(message(&first), message(&second));
    assert_eq!(
        common::session_frame(&first),
        common::session_frame(&second)
    );
}

/// Two cells, the first of which ran as `m1` and left output that is not saved.
fn unsaved() -> (Session, TestPainter) {
    let (mut session, mut painter) = common::session(code(&["a", "b"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    for msg in [
        common::sent("m1"),
        common::kernel_stream("m1", "1\n"),
        common::reply("m1", ReplyStatus::Ok),
    ] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    assert!(session.exec.is_dirty());
    (session, painter)
}

fn press_save(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    common::press(session, painter, KeyCode::Char('s'))
}

/// The notebook file as a save leaves it.
fn written() -> Baseline {
    Baseline::of(b"written", SystemTime::UNIX_EPOCH)
}

/// The effect that writes the notebook as it is now.
fn write(session: &Session, base: Baseline, overwrite: bool) -> Effect {
    Effect::Save {
        notebook: session.notebook.clone(),
        base,
        overwrite,
    }
}

/// More output of the first cell, which ran as `m1`.
fn late_output(session: &mut Session, painter: &mut TestPainter) {
    let output = common::kernel_stream("m1", "more\n");
    assert_eq!(update(session, output, painter), []);
}

#[test]
fn saving_hands_over_a_copy_and_what_the_file_was() {
    for modifiers in [KeyModifiers::NONE, KeyModifiers::CONTROL] {
        let (mut session, mut painter) = unsaved();
        next(&mut session, &mut painter);
        let view = (session.viewer.selected, session.viewer.position);
        let exec = [state(&session, 0), state(&session, 1)];

        let event = KeyEvent::new(KeyCode::Char('s'), modifiers);
        let key = crate::keymap::key_from(event).expect("mapped");
        let effects = update(&mut session, Msg::Key(key), &mut painter);
        assert_eq!(effects, [write(&session, common::base(), false)]);
        assert!(session.screen().unsaved, "nothing is written yet");
        let saved = Msg::Saved(Ok(written()));
        assert_eq!(update(&mut session, saved, &mut painter), []);
        assert!(!session.screen().unsaved);
        assert_eq!(notice(&session), Some("Saved."));
        assert_eq!((session.viewer.selected, session.viewer.position), view);
        assert_eq!([state(&session, 0), state(&session, 1)], exec);

        // The next save compares with what this one left.
        late_output(&mut session, &mut painter);
        let effects = press_save(&mut session, &mut painter);
        assert_eq!(effects, [write(&session, written(), false)]);
    }
}

#[test]
fn saving_without_results_only_looks_at_the_file() {
    let check = Effect::Check {
        base: common::base(),
    };
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let effects = press_save(&mut session, &mut painter);
    assert_eq!(effects, std::slice::from_ref(&check));
    let same = Msg::Saved(Ok(written()));
    assert_eq!(update(&mut session, same, &mut painter), []);
    assert_eq!(notice(&session), Some("No changes to save."));
    assert_eq!(
        press_save(&mut session, &mut painter),
        [Effect::Check { base: written() }]
    );

    // What arrives while the file is looked at is not written.
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    assert_eq!(press_save(&mut session, &mut painter), [check]);
    late_output(&mut session, &mut painter);
    let same = Msg::Saved(Ok(common::base()));
    assert_eq!(update(&mut session, same, &mut painter), []);
    assert!(session.screen().unsaved);
}

#[test]
fn a_save_during_a_run_leaves_later_output_unsaved() {
    let notebook = common::notebook(&[
        common::code_cell("a", None, &[]),
        common::code_cell("b", Some(3), &[common::stream("stdout", "old\n")]),
    ]);
    let (mut session, mut painter) = common::session(notebook, 80, 40);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    late_output(&mut session, &mut painter);
    next(&mut session, &mut painter);
    assert_eq!(run(&mut session, &mut painter), []);

    let effects = press_save(&mut session, &mut painter);
    let [Effect::Save { notebook, .. }] = &effects[..] else {
        panic!("{effects:?}");
    };
    // The count of the running cell has not arrived, and the waiting one still
    // has the result of its last run.
    assert_eq!(*notebook, session.notebook);
    assert_eq!(result(&session, 0), (1, None));
    assert_eq!(result(&session, 1), (1, Some(3)));
    assert_eq!(state(&session, 0), CellExecState::Running);
    assert_eq!(state(&session, 1), CellExecState::Queued);

    late_output(&mut session, &mut painter);
    assert_ne!(*notebook, session.notebook);
    let saved = Msg::Saved(Ok(written()));
    assert_eq!(update(&mut session, saved, &mut painter), []);
    assert_eq!(notice(&session), Some("Saved."));
    assert!(session.screen().unsaved);
    let _ = press_save(&mut session, &mut painter);
    let saved = Msg::Saved(Ok(written()));
    assert_eq!(update(&mut session, saved, &mut painter), []);
    assert!(!session.screen().unsaved);
}

#[test]
fn a_second_save_waits_for_the_first() {
    for (result, told) in [
        (Ok(written()), Some("Saved.")),
        (Err(SaveError::Changed), None),
    ] {
        let (mut session, mut painter) = unsaved();
        let _ = press_save(&mut session, &mut painter);
        assert_eq!(press_save(&mut session, &mut painter), []);
        assert_eq!(notice(&session), Some("Still saving."));
        let _ = update(&mut session, Msg::Saved(result), &mut painter);
        assert_eq!(notice(&session), told);
    }
}

#[test]
fn the_end_of_a_save_goes_on_telling_the_cancelled_cells() {
    let (mut session, mut painter) = two_waiting();
    late_output(&mut session, &mut painter);
    let _ = press_save(&mut session, &mut painter);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let saved = Msg::Saved(Ok(written()));
    assert_eq!(update(&mut session, saved, &mut painter), []);
    let told = "Saved. 2 queued cell(s) not run.";
    assert_eq!(notice(&session), Some(told));
}

#[test]
fn the_result_of_no_save_changes_nothing() {
    let (mut session, mut painter) = unsaved();
    let stray = Msg::Saved(Ok(written()));
    assert_eq!(update(&mut session, stray, &mut painter), []);
    assert!(session.screen().unsaved);
    let effects = press_save(&mut session, &mut painter);
    assert_eq!(effects, [write(&session, common::base(), false)]);
}

#[test]
fn only_the_keys_that_save_touch_the_file() {
    let notebook = common::notebook(&[
        common::code_cell("a", None, &[]),
        common::code_cell("b", None, &[]),
    ]);
    let (mut session, mut painter) = common::session(notebook, 80, 12);
    for msg in scenario() {
        for effect in update(&mut session, msg, &mut painter) {
            let file = matches!(effect, Effect::Check { .. } | Effect::Save { .. });
            assert!(!file, "{effect:?}");
        }
    }
}

fn question(session: &Session) -> Option<&str> {
    session.screen().question
}

/// Ask to save, and learn that the file is not what it was.
fn conflict(session: &mut Session, painter: &mut TestPainter, error: SaveError) {
    assert_eq!(press_save(session, painter).len(), 1);
    assert_eq!(update(session, Msg::Saved(Err(error)), painter), []);
    assert!(question(session).is_some());
}

/// Every key, which the compiler keeps complete.
fn every_key() -> impl Iterator<Item = Key> {
    std::iter::successors(Some(Key::Down), |key| {
        Some(match key {
            Key::Down => Key::Up,
            Key::Up => Key::NextCell,
            Key::NextCell => Key::PrevCell,
            Key::PrevCell => Key::GPrefix,
            Key::GPrefix => Key::Bottom,
            Key::Bottom => Key::RunCell,
            Key::RunCell => Key::RunAll,
            Key::RunAll => Key::Close,
            Key::Close => Key::Quit,
            Key::Quit => Key::Interrupt,
            Key::Interrupt => Key::InterruptPrefix,
            Key::InterruptPrefix => Key::RestartPrefix,
            Key::RestartPrefix => Key::Save,
            Key::Save => Key::SaveChord,
            Key::SaveChord => Key::Overwrite,
            Key::Overwrite => Key::Discard,
            Key::Discard => Key::Reload,
            Key::Reload => Key::Other,
            Key::Other => return None,
        })
    })
}

const CHANGED: &str = "Changed on disk: o overwrite, l reload, Esc cancel";
const CHANGED_UNSAVED: &str =
    "Changed on disk: o overwrite, l reload (drops unsaved results), Esc cancel";
const GONE: &str = "The file is gone: o write it again, Esc cancel";

#[test]
fn a_change_on_disk_asks_before_overwriting() {
    for (error, words) in [(SaveError::Changed, CHANGED), (SaveError::Gone, GONE)] {
        for dirty in [true, false] {
            let (mut session, mut painter) = if dirty {
                unsaved()
            } else {
                common::session(code(&["a"]), 80, 40)
            };
            conflict(&mut session, &mut painter, error.clone());
            let words = match words {
                CHANGED if dirty => CHANGED_UNSAVED,
                words => words,
            };
            assert_eq!(question(&session), Some(words));
            assert_eq!(notice(&session), None);
            assert_eq!(session.screen().unsaved, dirty);
        }
    }
}

#[test]
fn a_question_takes_only_the_keys_it_names() {
    // What a save runs into, or none for the question before quitting.
    let cases: [(Option<SaveError>, &[Key]); 3] = [
        (
            Some(SaveError::Changed),
            &[Key::Overwrite, Key::Reload, Key::Close],
        ),
        (Some(SaveError::Gone), &[Key::Overwrite, Key::Close]),
        (None, &[Key::Save, Key::Discard, Key::Close]),
    ];
    for (error, named) in cases {
        let (mut session, mut painter) = unsaved();
        next(&mut session, &mut painter);
        match error {
            Some(error) => conflict(&mut session, &mut painter, error),
            None => assert_eq!(press_quit(&mut session, &mut painter), []),
        }
        let asked = question(&session).map(str::to_owned);
        assert!(asked.is_some());
        let view = (session.viewer.selected, session.viewer.position);
        // An interrupt goes on working behind each of them.
        let silent = |key: &Key| *key != Key::Interrupt && !named.contains(key);
        // Twice each, as some keys count only in pairs.
        for key in every_key().filter(silent) {
            for _ in 0..2 {
                let effects = update(&mut session, Msg::Key(key), &mut painter);
                assert_eq!(effects, [], "{key:?}");
            }
            assert_eq!(question(&session), asked.as_deref(), "{key:?}");
            let now = (session.viewer.selected, session.viewer.position);
            assert_eq!(now, view, "{key:?}");
        }
    }
}

fn overwrite(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    common::press(session, painter, KeyCode::Char('o'))
}

#[test]
fn overwriting_writes_what_is_there_by_then() {
    for error in [SaveError::Changed, SaveError::Gone] {
        let (mut session, mut painter) = unsaved();
        conflict(&mut session, &mut painter, error);
        late_output(&mut session, &mut painter);
        let effects = overwrite(&mut session, &mut painter);
        assert_eq!(effects, [write(&session, common::base(), true)]);
        assert_eq!(question(&session), None);
        let saved = Msg::Saved(Ok(written()));
        assert_eq!(update(&mut session, saved, &mut painter), []);
        assert!(!session.screen().unsaved);
        assert_eq!(notice(&session), Some("Saved."));

        late_output(&mut session, &mut painter);
        let effects = press_save(&mut session, &mut painter);
        assert_eq!(effects, [write(&session, written(), false)]);
    }
}

#[test]
fn cancelling_a_save_leaves_everything_as_it_was() {
    let (mut session, mut painter) = unsaved();
    conflict(&mut session, &mut painter, SaveError::Changed);
    press(&mut session, &mut painter, KeyCode::Esc);
    assert_eq!(question(&session), None);
    assert!(session.screen().unsaved);
    let effects = press_save(&mut session, &mut painter);
    assert_eq!(effects, [write(&session, common::base(), false)]);
}

#[test]
fn an_interrupt_reaches_behind_a_question() {
    let (mut session, mut painter) = running(code(&["a"]), 40);
    conflict(&mut session, &mut painter, SaveError::Changed);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), interrupts());
    assert_eq!(question(&session), Some(CHANGED));
    press(&mut session, &mut painter, KeyCode::Esc);
    assert_eq!(notice(&session), Some("Interrupt sent."));

    // Nothing runs: no effect, and nothing to tell behind the question.
    let (mut session, mut painter) = unsaved();
    conflict(&mut session, &mut painter, SaveError::Changed);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), []);
    press(&mut session, &mut painter, KeyCode::Esc);
    assert_eq!(notice(&session), None);

    let (mut session, mut painter) = starting(Phase::Starting, 1);
    conflict(&mut session, &mut painter, SaveError::Changed);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), [Effect::Cancel]);
    assert_eq!(question(&session), Some(CHANGED));

    let (mut session, mut painter) = running(code(&["a"]), 40);
    late_output(&mut session, &mut painter);
    assert_eq!(press_quit(&mut session, &mut painter), []);
    assert_eq!(common::ctrl_c(&mut session, &mut painter), interrupts());
    assert_eq!(question(&session), Some(UNSAVED));
}

#[test]
fn a_message_comes_before_a_question() {
    let (mut session, mut painter) = unsaved();
    conflict(&mut session, &mut painter, SaveError::Changed);
    assert_eq!(update(&mut session, unresponsive(), &mut painter), []);
    assert_eq!(question(&session), Some(CHANGED_UNSAVED));
    assert_eq!(update(&mut session, common::died(), &mut painter), []);
    assert!(session.message.is_some());
    // The message takes the keys, even one that the question names.
    assert_eq!(overwrite(&mut session, &mut painter), []);
    close(&mut session, &mut painter);
    assert_eq!(question(&session), Some(CHANGED_UNSAVED));
}

#[test]
fn output_and_resizes_go_on_behind_a_question() {
    let (mut session, mut painter) = unsaved();
    let _ = settled(&mut session, &mut painter);
    conflict(&mut session, &mut painter, SaveError::Changed);
    late_output(&mut session, &mut painter);
    assert_eq!(settled(&mut session, &mut painter), [0]);
    let resize = Msg::Resize {
        columns: 60,
        rows: 30,
        cell_pixels: CellPixels::DEFAULT,
    };
    assert_eq!(update(&mut session, resize, &mut painter), []);
    assert_eq!(session.viewer.columns, 60);
    assert_eq!(question(&session), Some(CHANGED_UNSAVED));
}

#[test]
fn a_question_parts_two_presses() {
    for c in ['g', 'i', '0'] {
        let (mut session, mut painter) = common::session(common::large_notebook(10), 80, 40);
        press(&mut session, &mut painter, KeyCode::Char('G'));
        let _ = common::until_execute(&mut session, &mut painter);
        let _ = update(&mut session, common::sent("m1"), &mut painter);
        let selected = session.viewer.selected;
        let _ = press_save(&mut session, &mut painter);
        press(&mut session, &mut painter, KeyCode::Char(c));
        let changed = Msg::Saved(Err(SaveError::Changed));
        let _ = update(&mut session, changed, &mut painter);
        press(&mut session, &mut painter, KeyCode::Esc);
        press(&mut session, &mut painter, KeyCode::Char(c));
        assert_eq!(session.viewer.selected, selected, "{c}");
    }
}

fn save_failure() -> SaveError {
    SaveError::Failed {
        path: "/proj/nb/test.ipynb".into(),
        reason: "Permission denied (os error 13)".to_owned(),
    }
}

#[test]
fn a_failed_save_says_why_and_keeps_the_results() {
    for overwrites in [false, true] {
        let (mut session, mut painter) = unsaved();
        if overwrites {
            conflict(&mut session, &mut painter, SaveError::Changed);
            let _ = overwrite(&mut session, &mut painter);
        } else {
            let _ = press_save(&mut session, &mut painter);
        }
        let failed = Msg::Saved(Err(save_failure()));
        assert_eq!(update(&mut session, failed, &mut painter), []);
        assert_eq!(text(&session), save_failure().to_string());
        assert!(session.screen().unsaved);
        assert_eq!(question(&session), None);

        // The message takes the keys, and nothing is tried again by itself.
        assert_eq!(press_save(&mut session, &mut painter), []);
        close(&mut session, &mut painter);
        let effects = press_save(&mut session, &mut painter);
        assert_eq!(effects, [write(&session, common::base(), false)]);
    }
}

#[test]
fn looking_at_the_file_can_fail_too() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = press_save(&mut session, &mut painter);
    let failed = Msg::Saved(Err(save_failure()));
    assert_eq!(update(&mut session, failed, &mut painter), []);
    assert_eq!(text(&session), save_failure().to_string());
    assert_eq!(question(&session), None);
}

#[test]
fn save_error_snapshot() {
    insta::assert_snapshot!("save_error", save_failure().to_string());
}

const UNSAVED: &str = "Unsaved results: s save and quit, d discard and quit, Esc go back";
const QUITTING: &str = "Quitting once the save ends. Press q to choose again.";
const QUIT: Effect = Effect::Quit { interrupt: false };

fn press_quit(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    common::press(session, painter, KeyCode::Char('q'))
}

/// Tell `session` how the save that is under way ended.
fn save_ends(
    session: &mut Session,
    painter: &mut TestPainter,
    result: Result<Baseline, SaveError>,
) -> Vec<Effect> {
    assert!(session.work.is_some(), "no save is under way");
    update(session, Msg::Saved(result), painter)
}

#[test]
fn quitting_with_unsaved_results_asks() {
    let (mut session, mut painter) = unsaved();
    next(&mut session, &mut painter);
    let view = (session.viewer.selected, session.viewer.position);
    let before = saved(&session);
    for _ in 0..20 {
        assert_eq!(press_quit(&mut session, &mut painter), []);
        assert_eq!(question(&session), Some(UNSAVED));
    }
    let chord = Msg::Key(Key::SaveChord);
    assert_eq!(update(&mut session, chord, &mut painter), []);
    press(&mut session, &mut painter, KeyCode::Esc);
    assert_eq!(question(&session), None);
    assert_eq!((session.viewer.selected, session.viewer.position), view);
    assert_eq!(saved(&session), before);
    assert!(session.screen().unsaved);

    assert_eq!(press_quit(&mut session, &mut painter), []);
    let effects = common::press(&mut session, &mut painter, KeyCode::Char('d'));
    assert_eq!(effects, [QUIT]);
}

#[test]
fn quitting_without_unsaved_results_does_not_ask() {
    // Not even while a cell runs, which has sent nothing yet.
    let (mut session, mut painter) = running(code(&["a"]), 40);
    let quit = Effect::Quit { interrupt: true };
    let effects = press_quit(&mut session, &mut painter);
    assert_eq!(effects, std::slice::from_ref(&quit));
    late_output(&mut session, &mut painter);
    assert_eq!(press_quit(&mut session, &mut painter), []);
    let effects = common::press(&mut session, &mut painter, KeyCode::Char('d'));
    assert_eq!(effects, [quit]);
}

#[test]
fn saving_and_quitting_ends_after_the_save() {
    for late in [false, true] {
        let (mut session, mut painter) = unsaved();
        assert_eq!(press_quit(&mut session, &mut painter), []);
        let effects = press_save(&mut session, &mut painter);
        assert_eq!(effects, [write(&session, common::base(), false)]);
        assert_eq!(question(&session), None);
        assert_eq!(notice(&session), Some(QUITTING));
        if late {
            // Waiting for that too would never end while a cell prints.
            late_output(&mut session, &mut painter);
        }
        let effects = save_ends(&mut session, &mut painter, Ok(written()));
        assert_eq!(effects, [QUIT]);
    }
}

#[test]
fn a_change_on_disk_is_asked_about_before_quitting() {
    let asked = || {
        let (mut session, mut painter) = unsaved();
        let _ = press_quit(&mut session, &mut painter);
        let _ = press_save(&mut session, &mut painter);
        let changed = Err(SaveError::Changed);
        assert_eq!(save_ends(&mut session, &mut painter, changed), []);
        assert_eq!(question(&session), Some(CHANGED_UNSAVED));
        (session, painter)
    };
    let (mut session, mut painter) = asked();
    let effects = overwrite(&mut session, &mut painter);
    assert_eq!(effects, [write(&session, common::base(), true)]);
    assert_eq!(notice(&session), Some(QUITTING));
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, [QUIT]);

    // Going back gives up quitting too.
    let (mut session, mut painter) = asked();
    press(&mut session, &mut painter, KeyCode::Esc);
    assert_eq!(question(&session), None);
    let _ = press_save(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, []);
}

#[test]
fn a_save_that_fails_does_not_quit() {
    let (mut session, mut painter) = unsaved();
    let _ = press_quit(&mut session, &mut painter);
    let _ = press_save(&mut session, &mut painter);
    let failed = Err(save_failure());
    assert_eq!(save_ends(&mut session, &mut painter, failed), []);
    close(&mut session, &mut painter);
    assert_eq!(question(&session), None);
    assert!(session.screen().unsaved);
}

#[test]
fn quitting_waits_for_a_save() {
    let waiting = |mut session: Session, mut painter: TestPainter| {
        assert_eq!(press_save(&mut session, &mut painter).len(), 1);
        assert_eq!(press_quit(&mut session, &mut painter), []);
        assert_eq!(question(&session), None);
        assert_eq!(notice(&session), Some(QUITTING));
        (session, painter)
    };
    let clean = || common::session(code(&["a"]), 80, 40);
    for (session, painter) in [unsaved(), clean()] {
        let (mut session, mut painter) = waiting(session, painter);
        let effects = save_ends(&mut session, &mut painter, Ok(written()));
        assert_eq!(effects, [QUIT]);
    }

    let (session, painter) = unsaved();
    let (mut session, mut painter) = waiting(session, painter);
    late_output(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, []);
    assert_eq!(question(&session), Some(UNSAVED));

    for (session, painter) in [unsaved(), clean()] {
        let (mut session, mut painter) = waiting(session, painter);
        let changed = Err(SaveError::Changed);
        assert_eq!(save_ends(&mut session, &mut painter, changed), []);
        let asked = question(&session).expect("a question");
        assert!(asked.starts_with("Changed on disk"), "{asked}");
        let _ = overwrite(&mut session, &mut painter);
        let effects = save_ends(&mut session, &mut painter, Ok(written()));
        assert_eq!(effects, [QUIT]);
    }

    for (session, painter) in [unsaved(), clean()] {
        let (mut session, mut painter) = waiting(session, painter);
        let failed = Err(save_failure());
        assert_eq!(save_ends(&mut session, &mut painter, failed), []);
        close(&mut session, &mut painter);
        assert_eq!(question(&session), None);
    }
}

/// A save under way, and `q` pressed twice.
fn asked_during_a_save() -> (Session, TestPainter) {
    let (mut session, mut painter) = unsaved();
    let _ = press_save(&mut session, &mut painter);
    for _ in 0..2 {
        assert_eq!(press_quit(&mut session, &mut painter), []);
    }
    assert_eq!(question(&session), Some(UNSAVED));
    (session, painter)
}

#[test]
fn asking_to_quit_twice_does_not_wait_for_the_save() {
    // Without an answer.
    let (mut session, mut painter) = asked_during_a_save();
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, [QUIT]);
    let (mut session, mut painter) = asked_during_a_save();
    late_output(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, []);
    assert_eq!(question(&session), Some(UNSAVED));
    let (mut session, mut painter) = asked_during_a_save();
    let gone = Err(SaveError::Gone);
    assert_eq!(save_ends(&mut session, &mut painter, gone), []);
    assert_eq!(question(&session), Some(GONE));
    let _ = overwrite(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, [QUIT]);
    let (mut session, mut painter) = asked_during_a_save();
    let failed = Err(save_failure());
    assert_eq!(save_ends(&mut session, &mut painter, failed), []);
    close(&mut session, &mut painter);
    assert_eq!(question(&session), Some(UNSAVED));

    // Discarding does not wait either.
    let (mut session, mut painter) = asked_during_a_save();
    let effects = common::press(&mut session, &mut painter, KeyCode::Char('d'));
    assert_eq!(effects, [QUIT]);

    // Going back leaves the save to its end.
    for (result, left) in [
        (Ok(written()), None),
        (Err(SaveError::Changed), Some(CHANGED_UNSAVED)),
    ] {
        let (mut session, mut painter) = asked_during_a_save();
        press(&mut session, &mut painter, KeyCode::Esc);
        assert_eq!(save_ends(&mut session, &mut painter, result), []);
        assert_eq!(question(&session), left);
        if left.is_none() {
            assert_eq!(notice(&session), Some("Saved."));
        }
    }
}

#[test]
fn saving_and_quitting_during_a_save_saves_the_rest_too() {
    let answered = || {
        let (mut session, mut painter) = asked_during_a_save();
        assert_eq!(press_save(&mut session, &mut painter), []);
        assert_eq!(question(&session), None);
        assert_eq!(notice(&session), Some(QUITTING));
        (session, painter)
    };
    let (mut session, mut painter) = answered();
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, [QUIT]);

    let (mut session, mut painter) = answered();
    late_output(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, [write(&session, written(), false)]);
    assert_eq!(notice(&session), Some(QUITTING));
    late_output(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, [QUIT]);

    let (mut session, mut painter) = answered();
    let changed = Err(SaveError::Changed);
    assert_eq!(save_ends(&mut session, &mut painter, changed), []);
    let _ = overwrite(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, [QUIT]);

    let (mut session, mut painter) = answered();
    let failed = Err(save_failure());
    assert_eq!(save_ends(&mut session, &mut painter, failed), []);
    close(&mut session, &mut painter);
    assert_eq!(question(&session), None);
}

#[test]
fn quitting_while_only_the_file_is_looked_at_has_nothing_to_lose() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    let _ = press_save(&mut session, &mut painter);
    assert_eq!(press_quit(&mut session, &mut painter), []);
    assert_eq!(press_quit(&mut session, &mut painter), [QUIT]);

    let (mut session, mut painter) = running(code(&["a"]), 40);
    let _ = press_save(&mut session, &mut painter);
    assert_eq!(press_quit(&mut session, &mut painter), []);
    late_output(&mut session, &mut painter);
    assert_eq!(press_quit(&mut session, &mut painter), []);
    assert_eq!(question(&session), Some(UNSAVED));
}

/// Without unsaved results, overwriting is still something that was asked for.
#[test]
fn quitting_does_not_cut_off_an_overwrite() {
    // Asked about twice from a plain save, and at once from one that was to
    // end the program.
    let overwriting = |quits: bool| {
        let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
        let _ = press_save(&mut session, &mut painter);
        if quits {
            assert_eq!(press_quit(&mut session, &mut painter), []);
        }
        let changed = Err(SaveError::Changed);
        assert_eq!(save_ends(&mut session, &mut painter, changed), []);
        assert_eq!(overwrite(&mut session, &mut painter).len(), 1);
        if !quits {
            assert_eq!(press_quit(&mut session, &mut painter), []);
            assert_eq!(question(&session), None);
        }
        assert_eq!(press_quit(&mut session, &mut painter), []);
        assert_eq!(question(&session), Some(UNSAVED));
        (session, painter)
    };
    for quits in [false, true] {
        let (mut session, mut painter) = overwriting(quits);
        let effects = save_ends(&mut session, &mut painter, Ok(written()));
        assert_eq!(effects, [QUIT], "{quits}");

        let (mut session, mut painter) = overwriting(quits);
        let failed = Err(save_failure());
        assert_eq!(save_ends(&mut session, &mut painter, failed), []);
        close(&mut session, &mut painter);
        assert_eq!(question(&session), None, "{quits}");

        let (mut session, mut painter) = overwriting(quits);
        press(&mut session, &mut painter, KeyCode::Esc);
        let effects = save_ends(&mut session, &mut painter, Ok(written()));
        assert_eq!(effects, [], "{quits}");
    }
}

#[test]
fn holding_a_key_never_loses_results() {
    let ends = [
        Ok(written()),
        Err(SaveError::Changed),
        Err(SaveError::Gone),
        Err(save_failure()),
    ];
    for key in every_key() {
        for end in &ends {
            let (mut session, mut painter) = unsaved();
            for _ in 0..20 {
                let mut effects = update(&mut session, Msg::Key(key), &mut painter);
                if session.work.is_some() {
                    effects.extend(save_ends(&mut session, &mut painter, end.clone()));
                }
                for effect in effects {
                    let loses = match &effect {
                        Effect::Quit { .. } => session.screen().unsaved,
                        Effect::Save { overwrite, .. } => *overwrite,
                        Effect::Reload => true,
                        _ => false,
                    };
                    assert!(!loses, "{key:?} with {end:?}: {effect:?}");
                }
            }
        }
    }
}

const REFUSED: &str = "No reload while cells run: wait or press Ctrl-C. o overwrite, Esc cancel";

fn press_reload(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    common::press(session, painter, KeyCode::Char('l'))
}

/// A notebook of code cells with these ids in its file and these sources.
fn with_ids(cells: &[(&str, &str)]) -> Notebook {
    let cells: Vec<String> = cells
        .iter()
        .map(|(id, source)| {
            let cell = common::code_cell(source, None, &[]);
            cell.replacen('{', &format!(r#"{{"id":"{id}","#), 1)
        })
        .collect();
    common::notebook(&cells)
}

/// The file holds `notebook` when it is read again.
fn read_again(notebook: Notebook) -> Msg {
    let base = Baseline::of(b"read again", SystemTime::UNIX_EPOCH);
    Msg::Reloaded(Ok((notebook, base)))
}

fn read_failure() -> ReadError {
    let broken = europa_core::parse(b"broken").expect_err("not a notebook");
    ReadError {
        path: "/proj/nb/test.ipynb".into(),
        cause: ReadCause::Parse(broken),
    }
}

/// Have `session` read the changed file, which holds `notebook` by now.
fn reload(session: &mut Session, painter: &mut TestPainter, notebook: Notebook) {
    conflict(session, painter, SaveError::Changed);
    assert_eq!(press_reload(session, painter), [Effect::Reload]);
    assert_eq!(update(session, read_again(notebook), painter), []);
    assert_eq!(question(session), None);
}

#[test]
fn reloading_shows_the_file_and_keeps_the_kernel() {
    let (mut session, mut painter) = unsaved();
    conflict(&mut session, &mut painter, SaveError::Changed);
    assert_eq!(press_reload(&mut session, &mut painter), [Effect::Reload]);
    let reading = Some("Reading the file. Esc cancel");
    for c in ['o', 'l', 'q', 's'] {
        press(&mut session, &mut painter, KeyCode::Char(c));
        assert_eq!(question(&session), reading, "{c}");
    }
    let edited = code(&["a = 2", "b", "c"]);
    let effects = update(&mut session, read_again(edited.clone()), &mut painter);
    assert_eq!(effects, []);
    assert_eq!(question(&session), None);
    assert_eq!(notice(&session), Some("Reloaded the file."));
    assert_eq!(session.notebook, edited);
    assert!(!session.screen().unsaved);
    for index in 0..3 {
        assert_eq!(state(&session, index), CellExecState::Idle);
    }

    // The same as opening the file, but for the two lines that tell more.
    session.settle(&mut painter);
    let (fresh, _) = common::session(edited, 80, 40);
    let cells = |session: &Session| {
        let mut rows = common::rows_of(&session.screen());
        rows.truncate(38);
        rows
    };
    assert_eq!(cells(&session), cells(&fresh));

    // The kernel is the one that ran before.
    assert_eq!(session.screen().kernel, "idle");
    assert_eq!(session.screen().source, Some(&PythonSource::DotVenv));
    assert_eq!(run(&mut session, &mut painter), [execute("a = 2")]);
    let _ = update(&mut session, common::sent("m2"), &mut painter);
    let output = common::kernel_stream("m2", "2\n");
    let _ = update(&mut session, output, &mut painter);
    let base = Baseline::of(b"read again", SystemTime::UNIX_EPOCH);
    let effects = press_save(&mut session, &mut painter);
    assert_eq!(effects, [write(&session, base, false)]);
}

#[test]
fn a_reload_without_unsaved_results_only_shows_the_file() {
    let (mut session, mut painter) = common::session(code(&["a"]), 80, 40);
    conflict(&mut session, &mut painter, SaveError::Changed);
    assert_eq!(question(&session), Some(CHANGED));
    assert_eq!(press_reload(&mut session, &mut painter), [Effect::Reload]);
    let _ = update(&mut session, read_again(code(&["b"])), &mut painter);
    assert_eq!(session.notebook, code(&["b"]));
    assert_eq!(session.screen().kernel, "no kernel");
}

#[test]
fn a_reload_that_fails_changes_nothing() {
    let (mut session, mut painter) = unsaved();
    conflict(&mut session, &mut painter, SaveError::Changed);
    let before = session.notebook.clone();
    for _ in 0..2 {
        assert_eq!(press_reload(&mut session, &mut painter), [Effect::Reload]);
        let failed = Msg::Reloaded(Err(read_failure()));
        assert_eq!(update(&mut session, failed, &mut painter), []);
        assert_eq!(text(&session), read_failure().to_string());
        assert_eq!(session.notebook, before);
        assert_eq!(state(&session, 0), CellExecState::Done);
        assert!(session.screen().unsaved);
        close(&mut session, &mut painter);
        assert_eq!(question(&session), Some(CHANGED_UNSAVED));
    }
    press(&mut session, &mut painter, KeyCode::Esc);
    let effects = press_save(&mut session, &mut painter);
    assert_eq!(effects, [write(&session, common::base(), false)]);
}

#[test]
fn read_error_snapshot() {
    insta::assert_snapshot!("read_error", read_failure().to_string());
}

#[test]
fn a_cancelled_reload_changes_nothing() {
    for result in [
        read_again(code(&["other"])),
        Msg::Reloaded(Err(read_failure())),
    ] {
        let (mut session, mut painter) = unsaved();
        let before = session.notebook.clone();
        conflict(&mut session, &mut painter, SaveError::Changed);
        let _ = press_reload(&mut session, &mut painter);
        press(&mut session, &mut painter, KeyCode::Esc);
        assert_eq!(question(&session), None);
        assert_eq!(update(&mut session, result, &mut painter), []);
        assert_eq!(session.notebook, before);
        assert!(session.message.is_none());
        assert!(session.screen().unsaved);
        let effects = press_save(&mut session, &mut painter);
        assert_eq!(effects, [write(&session, common::base(), false)]);
    }
}

#[test]
fn reloading_gives_up_quitting() {
    let (mut session, mut painter) = unsaved();
    let _ = press_quit(&mut session, &mut painter);
    let _ = press_save(&mut session, &mut painter);
    let changed = Err(SaveError::Changed);
    let _ = save_ends(&mut session, &mut painter, changed);
    assert_eq!(press_reload(&mut session, &mut painter), [Effect::Reload]);
    let again = read_again(code(&["a", "b"]));
    assert_eq!(update(&mut session, again, &mut painter), []);
    let _ = press_save(&mut session, &mut painter);
    let effects = save_ends(&mut session, &mut painter, Ok(written()));
    assert_eq!(effects, []);
}

#[test]
fn the_selection_follows_its_cell() {
    let tall = "x\n".repeat(10);
    let cells = |ids: &[&str]| {
        let cells: Vec<(&str, &str)> = ids.iter().map(|&id| (id, tall.as_str())).collect();
        with_ids(&cells)
    };
    // The selected cell and the one at the top, and where they are afterwards.
    let cases: [(&[&str], usize, usize, bool); 5] = [
        // One more above.
        (&["new", "a", "b", "c", "d", "e", "f"], 3, 2, true),
        // Gone, so that the cells in their places take over.
        (&["a", "x", "y", "d", "e", "f"], 2, 1, false),
        // Gone, with none in their places.
        (&["x"], 0, 0, false),
        (&[], 0, 0, false),
        // Another order.
        (&["f", "e", "d", "c", "b", "a"], 3, 4, true),
    ];
    for (ids, selected, top, same) in cases {
        let opened = cells(&["a", "b", "c", "d", "e", "f"]);
        let (mut session, mut painter) = common::session(opened, 80, 12);
        next(&mut session, &mut painter);
        for _ in 0..3 {
            press(&mut session, &mut painter, KeyCode::Char('j'));
        }
        session.viewer.selected = 2;
        assert_eq!(session.viewer.position, Position { cell: 1, row: 3 });
        reload(&mut session, &mut painter, cells(ids));
        assert_eq!(session.viewer.selected, selected, "{ids:?}");
        if ids.len() > 1 {
            let row = if same { 3 } else { 0 };
            let position = Position { cell: top, row };
            assert_eq!(session.viewer.position, position, "{ids:?}");
        }
    }

    // A notebook that was empty gets cells.
    let (mut session, mut painter) = common::session(cells(&[]), 80, 12);
    reload(&mut session, &mut painter, cells(&["a", "b"]));
    assert_eq!(session.viewer.selected, 0);
    assert_eq!(run(&mut session, &mut painter), [Effect::Find]);
}

/// Europa numbers the cells of such a file itself, so that the same id is the
/// same place.
#[test]
fn cells_without_ids_are_followed_by_their_place() {
    let (mut session, mut painter) = common::session(code(&["a", "b", "c"]), 80, 40);
    next(&mut session, &mut painter);
    reload(&mut session, &mut painter, code(&["new", "a", "b", "c"]));
    assert_eq!(session.viewer.selected, 1);
}

#[test]
fn what_ran_before_a_reload_is_dropped() {
    let shown = |parent: &str, text: &str| {
        Msg::Kernel(KernelEvent::Iopub(IopubMsg::DisplayData {
            parent: MsgId::new(parent),
            data: bundle(text),
            metadata: JsonMap::new(),
            display_id: Some("p".to_owned()),
        }))
    };
    let updated = |parent: &str| {
        Msg::Kernel(KernelEvent::Iopub(IopubMsg::UpdateDisplayData {
            parent: MsgId::new(parent),
            data: bundle("late"),
            metadata: JsonMap::new(),
            display_id: "p".to_owned(),
        }))
    };
    let (mut session, mut painter) = running(code(&["a"]), 40);
    for msg in [shown("m1", "first"), common::reply("m1", ReplyStatus::Ok)] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    let edited = code(&["a = 2"]);
    reload(&mut session, &mut painter, edited.clone());
    for msg in [
        common::kernel_stream("m1", "late\n"),
        shown("m1", "late"),
        updated("m1"),
        common::reply("m1", ReplyStatus::Ok),
        common::idle("m1"),
    ] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    assert_eq!(session.notebook, edited);
    assert!(!session.screen().unsaved);
    assert_eq!(state(&session, 0), CellExecState::Idle);
}

#[test]
fn a_notebook_can_be_reloaded_in_another_language() {
    let (mut session, mut painter) = unsaved();
    let julia = with_metadata(
        r#"{"language_info":{"name":"julia"}}"#,
        &[common::code_cell("a", None, &[])],
    );
    let language = julia.source_language();
    assert_ne!(painter.language, Some(language));
    reload(&mut session, &mut painter, julia);
    assert_eq!(painter.language, Some(language));
    assert_eq!(run(&mut session, &mut painter), []);
    let why = "Europa runs Python notebooks only.";
    assert_eq!(notice(&session), Some(why));
    assert_eq!(session.screen().kernel, "idle");
}

#[test]
fn a_reload_waits_for_the_cells() {
    // How the running cell ends, by itself or by an interrupt.
    for interrupted in [false, true] {
        let (mut session, mut painter) = two_waiting();
        late_output(&mut session, &mut painter);
        let before = session.notebook.clone();
        conflict(&mut session, &mut painter, SaveError::Changed);
        for _ in 0..2 {
            assert_eq!(press_reload(&mut session, &mut painter), []);
            assert_eq!(question(&session), Some(REFUSED));
        }
        assert_eq!(session.notebook, before);
        assert_eq!(state(&session, 0), CellExecState::Running);
        assert_eq!(state(&session, 1), CellExecState::Queued);
        if interrupted {
            let effects = common::ctrl_c(&mut session, &mut painter);
            assert_eq!(effects, interrupts());
            assert_eq!(question(&session), Some(REFUSED));
            let done = common::reply("m1", ReplyStatus::Error);
            assert_eq!(update(&mut session, done, &mut painter), []);
        } else {
            for (id, runs_on) in [("m1", true), ("m2", true), ("m3", false)] {
                if id != "m1" {
                    let _ = update(&mut session, common::sent(id), &mut painter);
                }
                assert_eq!(question(&session), Some(REFUSED), "{id}");
                let done = common::reply(id, ReplyStatus::Ok);
                let effects = update(&mut session, done, &mut painter);
                assert_eq!(!effects.is_empty(), runs_on, "{id}");
            }
        }
        // Nothing is read until it is asked for again.
        assert_eq!(question(&session), Some(CHANGED_UNSAVED));
        assert_eq!(press_reload(&mut session, &mut painter), [Effect::Reload]);
    }
}

/// Reading the file takes the failed cell off the screen too, so that nothing
/// else would tell that the others never ran.
#[test]
fn what_a_failure_stopped_is_told_after_a_reload_or_a_save() {
    let failed = || common::reply("m1", ReplyStatus::Error);
    let (mut session, mut painter) = two_waiting();
    late_output(&mut session, &mut painter);
    conflict(&mut session, &mut painter, SaveError::Changed);
    assert_eq!(press_reload(&mut session, &mut painter), []);
    assert_eq!(update(&mut session, failed(), &mut painter), []);
    assert_eq!(press_reload(&mut session, &mut painter), [Effect::Reload]);
    let again = read_again(code(&["a", "b", "c"]));
    assert_eq!(update(&mut session, again, &mut painter), []);
    let told = "Reloaded the file. 2 queued cell(s) not run.";
    assert_eq!(notice(&session), Some(told));

    let (mut session, mut painter) = two_waiting();
    late_output(&mut session, &mut painter);
    let _ = press_save(&mut session, &mut painter);
    assert_eq!(update(&mut session, failed(), &mut painter), []);
    let stopped = "Stopped after the failure: 2 queued cell(s) not run.";
    assert_eq!(notice(&session), Some(stopped));
    let _ = save_ends(&mut session, &mut painter, Ok(written()));
    let told = "Saved. 2 queued cell(s) not run.";
    assert_eq!(notice(&session), Some(told));
}

#[test]
fn overwriting_after_a_refused_reload_does_what_the_save_was_for() {
    for quits in [false, true] {
        let (mut session, mut painter) = two_waiting();
        late_output(&mut session, &mut painter);
        if quits {
            assert_eq!(press_quit(&mut session, &mut painter), []);
        }
        conflict(&mut session, &mut painter, SaveError::Changed);
        assert_eq!(press_reload(&mut session, &mut painter), []);
        assert_eq!(question(&session), Some(REFUSED));
        let effects = overwrite(&mut session, &mut painter);
        assert_eq!(effects, [write(&session, common::base(), true)]);
        let effects = save_ends(&mut session, &mut painter, Ok(written()));
        let quit = quits.then_some(Effect::Quit { interrupt: true });
        assert_eq!(effects, Vec::from_iter(quit));
    }
}

#[test]
fn a_reload_waits_for_cells_that_wait_for_a_kernel() {
    for phase in [Phase::Finding, Phase::Starting, Phase::Restarting] {
        let (mut session, mut painter) = starting(phase, 1);
        conflict(&mut session, &mut painter, SaveError::Changed);
        assert_eq!(press_reload(&mut session, &mut painter), [], "{phase:?}");
        assert_eq!(question(&session), Some(REFUSED), "{phase:?}");
    }
}

/// A kernel that `00` started has no cell that a reload could take away.
#[test]
fn a_reload_does_not_wait_for_a_kernel_alone() {
    let begin = || {
        let (mut session, mut painter) = starting(Phase::Starting, 0);
        conflict(&mut session, &mut painter, SaveError::Changed);
        let effects = press_reload(&mut session, &mut painter);
        assert_eq!(effects, [Effect::Reload]);
        (session, painter)
    };
    // The kernel can be there before or after the file.
    for first in [true, false] {
        let (mut session, mut painter) = begin();
        let again = read_again(code(&["new"]));
        let mut msgs = [common::started(), again];
        if !first {
            msgs.reverse();
        }
        for msg in msgs {
            assert_eq!(update(&mut session, msg, &mut painter), []);
        }
        assert_eq!(session.screen().kernel, "idle");
        assert_eq!(run(&mut session, &mut painter), [execute("new")]);
    }
    let (mut session, mut painter) = begin();
    for msg in [common::died(), common::started()] {
        assert_eq!(update(&mut session, msg, &mut painter), []);
    }
    assert!(session.message.is_some());
    let again = read_again(code(&["new"]));
    assert_eq!(update(&mut session, again, &mut painter), []);
    assert_eq!(session.screen().kernel, "dead");
}

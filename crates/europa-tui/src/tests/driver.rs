//! Turns of the event loop, without Python or a terminal.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use europa_core::{
    Cell, CellExecState, Discovery, IopubMsg, KernelEvent, KernelStatus, MsgId, Notebook, Output,
    ProcessExit, PythonSource, ReplyStatus,
};
use ratatui::crossterm::event::{Event as TerminalEvent, KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::driver::{Driver, Event, Pace, Turn};
use crate::notebook_file::{Baseline, NotebookFile, SaveError};
use crate::session::{Msg, Phase};
use crate::tests::common;
use crate::tests::scripted::{
    border, case_dir, driver, driver_from, entries, frames_until, gate, press, reached, shows,
    status, Log, ScriptedBackend, ScriptedKernel,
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
    assert_eq!(
        entries(&log),
        [
            "find",
            "start",
            "execute print('one')\nprint('two')",
            "execute print('three')",
        ]
    );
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
    reached(log, "execute print('one')\nprint('two')").await;
    (driver, input)
}

#[tokio::test]
async fn a_signal_ends_the_wait_for_the_kernel() {
    let log = Log::default();
    let (mut driver, input) = busy(&log, Some(gate())).await;
    let stopping = driver.stop(true);
    tokio::pin!(stopping);
    press(&input, 'j');
    let msg = Msg::Started(Ok(()));
    input
        .send(Event::Done { work: 0, msg })
        .expect("the driver reads");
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

/// A driver whose first cell runs, with the result of its send applied.
async fn sent(log: &Log) -> (Driver<ScriptedBackend>, UnboundedSender<Event>) {
    let (mut driver, input) = busy(log, None).await;
    while driver.session().sending {
        turn(&mut driver).await;
    }
    (driver, input)
}

/// One turn, drawing the frame it asks for.
async fn turn(driver: &mut Driver<ScriptedBackend>) -> Turn {
    let turn = tokio::time::timeout(Duration::from_secs(5), driver.turn());
    let turn = turn.await.expect("a turn in time");
    common::assert_invariants(driver.session());
    if turn == Turn::Draw {
        driver.drew(Instant::now());
    }
    turn
}

/// The text on the stdout of the first cell.
fn output(driver: &Driver<ScriptedBackend>) -> &str {
    let Cell::Code(cell) = &driver.session().notebook.cells[0] else {
        panic!("no code cell");
    };
    match &cell.outputs[..] {
        [] => "",
        [Output::Stream(stream)] => stream.text.text(),
        outputs => panic!("{outputs:?}"),
    }
}

/// The kernel is idle again after the request `parent`.
fn idle(parent: &str) -> KernelEvent {
    KernelEvent::Status {
        parent: Some(MsgId::new(parent)),
        state: KernelStatus::Idle,
    }
}

#[tokio::test]
async fn a_timer_does_not_overtake_a_reply() {
    let log = Log::default();
    let (mut driver, input) = sent(&log).await;
    press(&input, 'i');
    press(&input, 'i');
    let kernel = driver.kernel_sender();
    kernel.send(Msg::Kernel(idle("m1"))).expect("read");
    // Until the session asks for the time that the reply may take.
    while driver.session().exec.unanswered().is_none() || !driver.session().interrupted {
        turn(&mut driver).await;
    }
    kernel.send(Msg::Kernel(reply("m1"))).expect("read");
    // The time passes before the next turn, as when a frame blocks.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    turn(&mut driver).await;
    let session = driver.session();
    let first = session.notebook.cells[0].id();
    assert_eq!(session.exec.state(first), CellExecState::Done);
    assert_eq!(session.notice, None);
}

/// A driver of a notebook taller than the screen, so that `j` moves it, whose
/// first cell runs on `kernel`, with the result of its send applied.
async fn tall(
    log: &Log,
    kernel: ScriptedKernel,
) -> (Driver<ScriptedBackend>, UnboundedSender<Event>) {
    let backend = ScriptedBackend::new(log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel));
    let (mut driver, input) = driver(common::large_notebook(10), Arc::new(backend));
    press(&input, 'r');
    while driver.session().phase != Phase::Ready || driver.session().sending {
        turn(&mut driver).await;
    }
    (driver, input)
}

#[tokio::test]
async fn keys_are_answered_while_an_interrupt_is_not() {
    let log = Log::default();
    let (kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
    let (mut driver, input) = tall(&log, kernel).await;
    press(&input, 'i');
    press(&input, 'i');
    turn(&mut driver).await;
    reached(&log, "interrupt").await;
    let before = driver.session().viewer.position;
    press(&input, 'j');
    assert_eq!(turn(&mut driver).await, Turn::Draw);
    assert_ne!(driver.session().viewer.position, before);
}

#[tokio::test]
async fn keys_are_answered_while_a_restart_is_not() {
    let log = Log::default();
    let (mut kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
    kernel.restart_gate = Some(gate());
    let (mut driver, input) = tall(&log, kernel).await;
    press(&input, '0');
    press(&input, '0');
    turn(&mut driver).await;
    reached(&log, "restart").await;
    let before = driver.session().viewer.position;
    press(&input, 'j');
    assert_eq!(turn(&mut driver).await, Turn::Draw);
    assert_ne!(driver.session().viewer.position, before);
    assert_eq!(driver.session().phase, Phase::Restarting);
}

#[tokio::test]
async fn a_restart_ends_in_a_kernel_that_runs_cells() {
    let log = Log::default();
    let new = vec![stream("m2", "new\n"), reply("m2")];
    let (kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![]), ("m2", new)]);
    kernel.restarts.lock().expect("restarts").push_back(Ok(()));
    let backend = ScriptedBackend::new(&log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel));
    let (mut driver, input) = driver(printing(), Arc::new(backend));
    press(&input, 'r');
    while driver.session().phase != Phase::Ready || driver.session().sending {
        turn(&mut driver).await;
    }
    // The cell goes on after the interrupt, which is never answered.
    for c in ['i', 'i', '0', '0', 'r'] {
        press(&input, c);
    }
    frames_until(&mut driver, |rows| {
        shows(rows, "new")
            && border(rows, 1).contains(" done ")
            && status(rows).contains("idle (.venv)")
    })
    .await;
}

/// Let the tasks, and the thread that reads a kernel, hand over what they have.
async fn handed_over() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn results_of_a_cancelled_start_are_dropped() {
    for cancelled in ["search", "start", "restart"] {
        let log = Log::default();
        let (mut old, old_events) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
        let restart_gate = gate();
        old.restart_gate = Some(Arc::clone(&restart_gate));
        old.restarts.lock().expect("restarts").push_back(Ok(()));
        let (new, _new_events) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
        let mut backend = ScriptedBackend::new(&log)
            .finds(Ok(discovery()))
            .starts(Ok(old));
        backend = match cancelled {
            // The search is done twice, and only one kernel is started.
            "search" => backend.finds(Ok(discovery())),
            _ => backend.starts(Ok(new)),
        };
        let (find_gate, start_gate) = (gate(), gate());
        if cancelled == "search" {
            backend.find_gate = Some(Arc::clone(&find_gate));
        }
        if cancelled == "start" {
            backend.start_gate = Some(Arc::clone(&start_gate));
        }
        let (mut driver, input) = driver(printing(), Arc::new(backend));
        press(&input, 'r');
        let (phase, work) = match cancelled {
            "search" => (Phase::Finding, "find"),
            "start" => (Phase::Starting, "start"),
            _ => {
                while driver.session().phase != Phase::Ready || driver.session().sending {
                    turn(&mut driver).await;
                }
                press(&input, '0');
                press(&input, '0');
                (Phase::Restarting, "restart")
            }
        };
        while driver.session().phase != phase {
            turn(&mut driver).await;
        }
        reached(&log, work).await;

        // Cancel and run again, and only then let the old work end, so that
        // what it reports is read after the keys.
        for c in ['i', 'i', 'r'] {
            press(&input, c);
        }
        let died = KernelEvent::Died {
            exit: ProcessExit::Signal(9),
            stderr_tail: String::new(),
        };
        match cancelled {
            "search" => find_gate.add_permits(1),
            "start" => {
                old_events.send(died).expect("read");
                start_gate.add_permits(1);
            }
            _ => {
                restart_gate.add_permits(1);
                old_events.send(died).expect("read");
            }
        }
        handed_over().await;
        turn(&mut driver).await;
        // The new search or start is still awaited.
        let awaited = match cancelled {
            "search" => Phase::Finding,
            _ => Phase::Starting,
        };
        assert_eq!(driver.session().phase, awaited, "{cancelled}");
        match cancelled {
            "search" => find_gate.add_permits(1),
            "start" => start_gate.add_permits(1),
            _ => {}
        }
        while driver.session().phase != Phase::Ready || driver.session().sending {
            turn(&mut driver).await;
        }
        handed_over().await;

        let session = driver.session();
        assert_eq!(session.screen().kernel, "busy", "{cancelled}");
        assert!(session.message.is_none(), "{cancelled}");
        let entries = entries(&log);
        let count = |what| entries.iter().filter(|&entry| entry == what).count();
        let left = count("start") - count("kernel dropped");
        assert_eq!(left, 1, "{cancelled}: {entries:?}");
    }
}

#[test]
fn pace_waits_a_frame_time_after_a_frame() {
    let start = Instant::now();
    let after = |ms| start + Duration::from_millis(ms);
    let mut pace = Pace::default();
    assert!(pace.due(start));
    assert_eq!(pace.next(), None);
    pace.drew(start, after(1));
    assert!(!pace.due(after(33)));
    assert!(pace.due(after(34)));
    assert_eq!(pace.next(), Some(after(34)));
}

#[test]
fn pace_leaves_twice_the_time_of_a_slow_frame() {
    let start = Instant::now();
    let after = |ms| start + Duration::from_millis(ms);
    let mut pace = Pace::default();
    pace.drew(start, after(30));
    assert!(!pace.due(after(89)));
    assert!(pace.due(after(90)));
}

#[test]
fn pace_does_not_wait_for_long_after_the_terminal_stalled() {
    let start = Instant::now();
    let mut pace = Pace::default();
    // Writing a frame blocks while nothing reads the terminal, as on a remote
    // machine whose connection was suspended.
    let ended = start + Duration::from_secs(600);
    pace.drew(start, ended);
    assert!(pace.due(ended + Duration::from_secs(1)));
}

#[tokio::test]
async fn keys_are_read_before_the_events_of_the_kernel() {
    let log = Log::default();
    let (mut driver, input) = sent(&log).await;
    let kernel = driver.kernel_sender();
    for n in 0..2500 {
        let msg = Msg::Kernel(stream("m1", &format!("{n}\n")));
        kernel.send(msg).expect("read");
    }
    // Often enough that reading the channels in a random order shows.
    for _ in 0..20 {
        press(&input, 'j');
        assert_eq!(turn(&mut driver).await, Turn::Draw);
        assert_eq!(output(&driver), "");
    }

    let mut applied = Vec::new();
    let mut lines = 0;
    while lines < 2500 {
        turn(&mut driver).await;
        let now = output(&driver).lines().count();
        applied.push(now - lines);
        lines = now;
    }
    assert_eq!(applied, [1000, 1000, 500]);
    let expected: String = (0..2500).map(|n| format!("{n}\n")).collect();
    assert_eq!(output(&driver), expected);
}

#[tokio::test]
async fn the_first_turn_draws_without_input() {
    let (mut driver, _input) = driver(printing(), Arc::new(ScriptedBackend::new(&Log::default())));
    assert_eq!(turn(&mut driver).await, Turn::Draw);
}

#[tokio::test]
async fn frames_of_output_are_a_frame_time_apart() {
    let log = Log::default();
    let (mut driver, input) = sent(&log).await;
    let kernel = driver.kernel_sender();
    let mut drawn = Vec::new();
    for text in ["a\n", "b\n"] {
        kernel.send(Msg::Kernel(stream("m1", text))).expect("read");
        while turn(&mut driver).await != Turn::Draw {}
        drawn.push(Instant::now());
    }
    assert!(
        drawn[1] - drawn[0] >= Duration::from_millis(33),
        "{drawn:?}"
    );
    // A key does not wait for the frame time.
    press(&input, 'j');
    assert_eq!(turn(&mut driver).await, Turn::Draw);
}

#[tokio::test]
async fn a_resize_is_drawn_at_once_in_the_new_size() {
    let log = Log::default();
    let (mut driver, input) = sent(&log).await;
    let kernel = driver.kernel_sender();
    // A frame of output, so that the next one of its kind has to wait.
    kernel.send(Msg::Kernel(stream("m1", "a\n"))).expect("read");
    while turn(&mut driver).await != Turn::Draw {}
    let resize = Event::Terminal(TerminalEvent::Resize(60, 10));
    input.send(resize).expect("the driver reads");
    assert_eq!(turn(&mut driver).await, Turn::Draw);
    let viewer = &driver.session().viewer;
    assert_eq!((viewer.columns, viewer.rows), (60, 10));
}

#[tokio::test]
async fn held_keys_do_not_keep_output_off_the_screen() {
    let log = Log::default();
    let (mut driver, input) = sent(&log).await;
    let kernel = driver.kernel_sender();
    let held = input.clone();
    let keys = tokio::spawn(async move {
        for _ in 0..50 {
            press(&held, 'j');
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    kernel
        .send(Msg::Kernel(stream("m1", "during\n")))
        .expect("read");
    frames_until(&mut driver, |rows| shows(rows, "during")).await;
    assert!(
        !keys.is_finished(),
        "the output waited for the keys to stop"
    );
    keys.abort();
}

#[tokio::test]
async fn a_change_that_missed_a_frame_is_drawn_in_the_next_one() {
    let log = Log::default();
    let (mut driver, input) = sent(&log).await;
    let kernel = driver.kernel_sender();
    kernel
        .send(Msg::Kernel(stream("m1", "first\n")))
        .expect("read");
    frames_until(&mut driver, |rows| shows(rows, "first")).await;
    press(&input, ']');
    press(&input, 'r');
    frames_until(&mut driver, |rows| border(rows, 2).contains(" queued ")).await;
}

/// The number of output lines the drawn first cell holds, counted from the
/// last one, which ends in `n` for the line after `0` to `n - 1`.
fn shown_lines(driver: &Driver<ScriptedBackend>) -> usize {
    let shown = driver.session().viewer.visible.get(&0).expect("visible");
    let last = shown.cell.lines.last().expect("a line");
    let text: String = last.spans.iter().map(|span| span.text.as_str()).collect();
    let number = text.trim().rsplit(' ').next().unwrap_or_default();
    number.parse::<usize>().map_or(0, |n| n + 1)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement for release builds"]
async fn bench_live() {
    for (name, prefix) in [
        ("plain", ""),
        ("colored", "\u{1b}[32mINFO\u{1b}[0m step "),
        ("Japanese", "\u{5b66}\u{7fd2}\u{4e2d}\u{3067}\u{3059} "),
    ] {
        let (key, output) = measure_live(prefix).await;
        println!("{name}: key to frame at most {key:?}, output to frame at most {output:?}");
        assert!(key <= Duration::from_millis(100), "{name}: {key:?}");
        assert!(output <= Duration::from_millis(100), "{name}: {output:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement for release builds"]
async fn bench_keys_while_waiting() {
    for state in ["idle", "busy", "restarting", "not responding", "dead"] {
        let log = Log::default();
        let (mut kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
        kernel.restart_gate = Some(gate());
        let (mut driver, input) = tall(&log, kernel).await;
        let kernel = driver.kernel_sender();
        let say = |msg| kernel.send(msg).expect("read");
        match state {
            "idle" => say(Msg::Kernel(reply("m1"))),
            "restarting" => {
                press(&input, '0');
                press(&input, '0');
            }
            "not responding" => say(Msg::Kernel(KernelEvent::Unresponsive)),
            "dead" => say(common::died()),
            _ => {}
        }
        if state != "busy" {
            turn(&mut driver).await;
        }
        if state == "dead" {
            // Closes the message, which would take the keys.
            press(&input, 'q');
            turn(&mut driver).await;
        }
        assert_eq!(driver.session().screen().kernel, state);

        let mut worst = Duration::ZERO;
        for _ in 0..100 {
            let pressed = Instant::now();
            press(&input, 'j');
            assert_eq!(driver.turn().await, Turn::Draw);
            let (screen, images) = driver.parts();
            let _ = common::rows_with(&screen, images);
            let ended = Instant::now();
            driver.drew(ended);
            worst = worst.max(ended - pressed);
        }
        println!("{state}: key to frame at most {worst:?}");
        assert!(worst <= Duration::from_millis(100), "{state}: {worst:?}");
    }
}

/// The longest times from a key to its frame and from an output to its frame
/// while a cell writes lines of `prefix` and a number without pause.
async fn measure_live(prefix: &'static str) -> (Duration, Duration) {
    const LINES: usize = 100_000;
    const BATCH: usize = 1000;
    let log = Log::default();
    let (mut driver, input) = sent(&log).await;
    let kernel = driver.kernel_sender();
    let batches = Arc::new(Mutex::new(Vec::new()));
    let flowing = Arc::clone(&batches);
    let producer = std::thread::spawn(move || {
        for start in (0..LINES).step_by(BATCH) {
            let began = Instant::now();
            let batch = (start + BATCH, began);
            flowing.lock().expect("batches").push(batch);
            for n in start..start + BATCH {
                let msg = Msg::Kernel(stream("m1", &format!("{prefix}{n}\n")));
                kernel.send(msg).expect("read");
            }
            // Such a cell keeps a core busy. If this slept instead, the CPU
            // could lower its clock, and the times would show that.
            while began.elapsed() < Duration::from_millis(10) {
                std::hint::spin_loop();
            }
        }
    });
    let typist = Typist::new(input);

    let (mut worst_key, mut worst_output) = (Duration::ZERO, Duration::ZERO);
    let (mut shown_batches, mut shown) = (0, 0);
    let deadline = Instant::now() + Duration::from_secs(60);
    while shown < LINES {
        assert!(Instant::now() < deadline, "shown {shown}");
        let start = Instant::now();
        if driver.turn().await != Turn::Draw {
            continue;
        }
        let (screen, images) = driver.parts();
        let _ = common::rows_with(&screen, images);
        let end = Instant::now();
        driver.drew(end);
        worst_key = worst_key.max(typist.answered(start, end));
        shown = shown_lines(&driver);
        for &(upto, at) in &batches.lock().expect("batches")[shown_batches..] {
            if upto > shown {
                break;
            }
            worst_output = worst_output.max(end - at);
            shown_batches += 1;
        }
    }
    producer.join().expect("producer");
    typist.stop();
    assert_eq!(output(&driver).lines().count(), LINES);
    (worst_key, worst_output)
}

/// Presses `j` and `k` in turn every 20 milliseconds.
struct Typist {
    /// When each key was pressed that has no frame yet.
    pressed: Arc<Mutex<VecDeque<Instant>>>,
    stopped: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl Typist {
    fn new(input: UnboundedSender<Event>) -> Typist {
        let pressed = Arc::new(Mutex::new(VecDeque::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let (keys, stop) = (Arc::clone(&pressed), Arc::clone(&stopped));
        let thread = std::thread::spawn(move || {
            for c in ['j', 'k'].iter().cycle() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                keys.lock().expect("keys").push_back(Instant::now());
                press(&input, *c);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Typist {
            pressed,
            stopped,
            thread,
        }
    }

    /// The longest time from a key to the frame that ended at `end`, whose turn
    /// began at `start` and applied the keys sent before.
    fn answered(&self, start: Instant, end: Instant) -> Duration {
        let mut worst = Duration::ZERO;
        let mut waiting = self.pressed.lock().expect("keys");
        while waiting.front().is_some_and(|&at| at < start) {
            let at = waiting.pop_front().expect("a key");
            worst = worst.max(end - at);
        }
        worst
    }

    fn stop(self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.thread.join().expect("typist");
    }
}

/// What a save took at most.
#[derive(Default)]
struct SaveTimes {
    /// From `s` to the end of the save.
    save: Duration,
    /// From `s` to its frame. The notebook is copied in that turn.
    copy: Duration,
    /// From another key to its frame.
    key: Duration,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement for release builds"]
async fn bench_save() {
    let lines = |count: usize| -> String { (0..count).map(|n| format!("line {n}\n")).collect() };
    let long = vec![common::code_cell(
        "long()",
        Some(1),
        &[common::stream("stdout", &lines(100_000))],
    )];
    // Streams of one name in a row would be one output.
    let short: Vec<String> = (0..1000)
        .map(|n| common::stream(["stdout", "stderr"][n % 2], &format!("line {n}\n")))
        .collect();
    let many = vec![common::code_cell("many()", Some(1), &short); 100];
    for (name, cells) in [("one long output", long), ("many short outputs", many)] {
        let SaveTimes { save, copy, key } = measure_save(&cells).await;
        println!(
            "{name}: saved in at most {save:?}, s to frame at most {copy:?}, \
             key to frame at most {key:?}"
        );
        assert!(save <= Duration::from_secs(1), "{name}: {save:?}");
        assert!(copy <= Duration::from_millis(100), "{name}: {copy:?}");
        assert!(key <= Duration::from_millis(100), "{name}: {key:?}");
    }
}

/// Save a notebook of a cell that runs and `cells` ten times over, while keys
/// are pressed.
async fn measure_save(cells: &[String]) -> SaveTimes {
    let dir = case_dir("bench-save");
    let path = dir.join("nb.ipynb");
    let mut all = vec![common::code_cell("print(1)", None, &[])];
    all.extend_from_slice(cells);
    let text = europa_core::serialize(&common::notebook(&all));
    std::fs::write(&path, text).expect("writes");
    let file = NotebookFile::new(path);
    let (notebook, base) = file.read().expect("reads");

    let log = Log::default();
    let (kernel, _) = ScriptedKernel::new(&log, vec![("m1", vec![])]);
    let mut backend = ScriptedBackend::new(&log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel));
    backend.file = Some(file);
    let (mut driver, input) = driver_from(notebook, base, Arc::new(backend));
    press(&input, 'r');
    frames_until(&mut driver, |rows| status(rows).contains("busy")).await;
    while driver.session().sending {
        turn(&mut driver).await;
    }
    let kernel = driver.kernel_sender();
    let typist = Typist::new(input.clone());

    let mut worst = SaveTimes::default();
    for n in 0..10 {
        let output = Msg::Kernel(stream("m1", &format!("{n}\n")));
        kernel.send(output).expect("read");
        while !driver.session().screen().unsaved {
            turn(&mut driver).await;
        }
        let asked = Instant::now();
        press(&input, 's');
        let mut copied = false;
        while driver.session().screen().unsaved {
            assert!(asked.elapsed() < Duration::from_secs(20), "never saved");
            let start = Instant::now();
            if driver.turn().await != Turn::Draw {
                continue;
            }
            let (screen, images) = driver.parts();
            let _ = common::rows_with(&screen, images);
            let end = Instant::now();
            driver.drew(end);
            if !copied {
                worst.copy = worst.copy.max(end - asked);
                copied = true;
            }
            worst.key = worst.key.max(typist.answered(start, end));
        }
        worst.save = worst.save.max(asked.elapsed());
    }
    typist.stop();
    std::fs::remove_dir_all(dir).expect("removes");
    worst
}

/// A tall notebook whose first cell runs as `m1` and has output that is not
/// saved, on a disk that answers a save only when the returned end asks it to.
async fn slow_disk(
    log: &Log,
) -> (
    Driver<ScriptedBackend>,
    UnboundedSender<Event>,
    std::sync::mpsc::Sender<()>,
) {
    let (kernel, _) = ScriptedKernel::new(log, vec![("m1", vec![stream("m1", "first\n")])]);
    let (answer, held) = std::sync::mpsc::channel();
    let written = Baseline::of(b"written", SystemTime::UNIX_EPOCH);
    let mut backend = ScriptedBackend::new(log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel))
        .saves(Ok(written.clone()))
        .saves(Ok(written));
    backend.save_gate = Some(Mutex::new(held));
    let (mut driver, input) = driver(common::large_notebook(10), Arc::new(backend));
    press(&input, 'r');
    frames_until(&mut driver, |rows| status(rows).contains("unsaved  busy")).await;
    (driver, input, answer)
}

#[tokio::test]
async fn keys_and_output_go_on_while_a_save_hangs() {
    let log = Log::default();
    let (mut driver, input, answer) = slow_disk(&log).await;
    press(&input, 's');
    turn(&mut driver).await;
    reached(&log, "save").await;

    let before = driver.session().viewer.position;
    press(&input, 'j');
    assert_eq!(turn(&mut driver).await, Turn::Draw);
    assert_ne!(driver.session().viewer.position, before);
    let kernel = driver.kernel_sender();
    kernel
        .send(Msg::Kernel(stream("m1", "second\n")))
        .expect("read");
    frames_until(&mut driver, |rows| shows(rows, "second")).await;

    // The output that came meanwhile is left for the next save.
    answer.send(()).expect("held");
    let saved = |rows: &[String]| shows(rows, "! Saved.");
    let frames = frames_until(&mut driver, saved).await;
    assert!(status(&frames[frames.len() - 1]).contains("unsaved"));
    press(&input, 's');
    turn(&mut driver).await;
    answer.send(()).expect("held");
    let frames = frames_until(&mut driver, saved).await;
    assert!(!status(&frames[frames.len() - 1]).contains("unsaved"));
}

#[tokio::test]
async fn a_lost_input_a_signal_and_q_end_the_loop() {
    let quit = Turn::Quit { interrupt: false };
    for (end, expected) in [
        (
            Event::InputFailed(std::io::Error::other("gone")),
            Turn::InputLost("gone".to_owned()),
        ),
        (Event::Signal(15), Turn::Signal(15)),
    ] {
        let backend = Arc::new(ScriptedBackend::new(&Log::default()));
        let (mut driver, input) = driver(printing(), backend);
        turn(&mut driver).await;
        input.send(end).expect("the driver reads");
        assert_eq!(turn(&mut driver).await, expected);
    }
    let backend = Arc::new(ScriptedBackend::new(&Log::default()));
    let (mut driver, input) = driver(printing(), backend);
    turn(&mut driver).await;
    press(&input, 'q');
    press(&input, ']');
    assert_eq!(turn(&mut driver).await, quit);
    assert_eq!(
        driver.session().viewer.selected,
        0,
        "applied after quitting"
    );
}

#[tokio::test]
async fn a_save_that_hangs_can_be_left() {
    let log = Log::default();
    let (mut driver, input, _answer) = slow_disk(&log).await;
    press(&input, 's');
    turn(&mut driver).await;
    reached(&log, "save").await;
    for c in ['q', 'q'] {
        press(&input, c);
        assert_eq!(turn(&mut driver).await, Turn::Draw);
    }
    press(&input, 'd');
    assert_eq!(turn(&mut driver).await, Turn::Quit { interrupt: true });
    let stopped = tokio::time::timeout(Duration::from_secs(2), driver.stop(true)).await;
    assert_eq!(stopped, Ok(None));
}

/// Ending from outside neither asks nor saves.
#[tokio::test]
async fn a_signal_does_not_wait_for_an_answer() {
    for (end, expected) in [
        (
            Event::InputFailed(std::io::Error::other("gone")),
            Turn::InputLost("gone".to_owned()),
        ),
        (Event::Signal(15), Turn::Signal(15)),
    ] {
        let log = Log::default();
        let (mut driver, input, _answer) = slow_disk(&log).await;
        press(&input, 'q');
        turn(&mut driver).await;
        assert!(driver.session().question.is_some());
        input.send(end).expect("the driver reads");
        assert_eq!(turn(&mut driver).await, expected);
        // A save starts in a thread of its own.
        handed_over().await;
        let asked = entries(&log);
        assert!(!asked
            .iter()
            .any(|entry| entry == "save" || entry == "check"));
    }
}

#[tokio::test]
async fn the_result_of_a_cancelled_reload_is_dropped() {
    let log = Log::default();
    let (answer, held) = std::sync::mpsc::channel();
    let holding = |source: &str| {
        let notebook = common::notebook(&[common::code_cell(source, None, &[])]);
        let base = Baseline::of(source.as_bytes(), SystemTime::UNIX_EPOCH);
        Ok((notebook, base))
    };
    let mut backend = ScriptedBackend::new(&log)
        .saves(Err(SaveError::Changed))
        .saves(Err(SaveError::Changed))
        .reads(holding("cancelled"))
        .reads(holding("wanted"));
    backend.read_gate = Some(Mutex::new(held));
    let (mut driver, input) = driver(printing(), Arc::new(backend));
    let reading = |rows: &[String]| shows(rows, "? Reading the file. Esc cancel");
    for time in 0..2 {
        press(&input, 's');
        let asked = |rows: &[String]| rows.iter().any(|row| row.contains("l reload"));
        frames_until(&mut driver, asked).await;
        press(&input, 'l');
        frames_until(&mut driver, reading).await;
        if time == 0 {
            let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
            let esc = Event::Terminal(TerminalEvent::Key(esc));
            input.send(esc).expect("the driver reads");
            turn(&mut driver).await;
        }
    }
    answer.send(()).expect("held");
    handed_over().await;
    turn(&mut driver).await;
    assert!(
        driver.session().question.is_some(),
        "the second one goes on"
    );
    answer.send(()).expect("held");
    let frames = frames_until(&mut driver, |rows| shows(rows, "! Reloaded the file.")).await;
    assert!(shows(&frames[frames.len() - 1], "wanted"));
}

/// The whole way from an edit in another program to a save, on a real file.
#[tokio::test]
async fn a_file_edited_elsewhere_can_be_reloaded() {
    let path = case_dir("driver-reload").join("nb.ipynb");
    let holding = |source: &str| {
        let notebook = common::notebook(&[common::code_cell(source, None, &[])]);
        europa_core::serialize(&notebook)
    };
    std::fs::write(&path, holding("old")).expect("writes");
    let file = NotebookFile::new(path.clone());
    let (notebook, base) = file.read().expect("reads");
    let log = Log::default();
    let run = vec![stream("m1", "out\n"), reply("m1")];
    let (kernel, _) = ScriptedKernel::new(&log, vec![("m1", run)]);
    let mut backend = ScriptedBackend::new(&log)
        .finds(Ok(discovery()))
        .starts(Ok(kernel));
    backend.file = Some(file.clone());
    let (mut driver, input) = driver_from(notebook, base, Arc::new(backend));

    std::fs::write(&path, "broken").expect("writes");
    let asked = |rows: &[String]| rows.iter().any(|row| row.contains("l reload"));
    press(&input, 's');
    frames_until(&mut driver, asked).await;
    press(&input, 'l');
    let failed = format!("Cannot reload {}:", path.display());
    let told = |rows: &[String]| {
        rows.concat()
            .replace(' ', "")
            .contains(&failed.replace(' ', ""))
    };
    frames_until(&mut driver, told).await;
    press(&input, 'q');
    frames_until(&mut driver, asked).await;

    std::fs::write(&path, holding("edited")).expect("writes");
    press(&input, 'l');
    frames_until(&mut driver, |rows| shows(rows, "edited")).await;
    let text = std::fs::read_to_string(&path).expect("reads");
    assert_eq!(text, holding("edited"));

    press(&input, 'r');
    frames_until(&mut driver, |rows| {
        shows(rows, "out") && border(rows, 1).contains(" done ")
    })
    .await;
    press(&input, 's');
    frames_until(&mut driver, |rows| shows(rows, "! Saved.")).await;
    let (saved, _) = file.read().expect("reads");
    assert_eq!(
        saved,
        europa_core::parse(europa_core::serialize(&driver.session().notebook).as_bytes())
            .expect("loads")
    );

    // Unsaved results take another way to the file, which asks first too.
    std::fs::write(&path, holding("edited again")).expect("writes");
    let late = Msg::Kernel(stream("m1", "late\n"));
    driver.kernel_sender().send(late).expect("read");
    frames_until(&mut driver, |rows| status(rows).contains("unsaved")).await;
    press(&input, 's');
    frames_until(&mut driver, asked).await;
    let text = std::fs::read_to_string(&path).expect("reads");
    assert_eq!(text, holding("edited again"));
}

//! Running cells with a real kernel. Ignored unless a Python is given.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use europa_core::{Cell, CellExecState, KernelLaunch, Notebook, Output, RenderOptions};
use europa_kernel::LocalKernel;
use signal_hook::consts::SIGTERM;
use signal_hook::iterator::Signals;
use tokio::sync::mpsc::UnboundedSender;

use crate::driver::{Driver, Event, Turn};
use crate::notebook_file::NotebookFile;
use crate::runner::LocalBackend;
use crate::session::Session;
use crate::tests::common;
use crate::tests::scripted::{border, case_dir, frames_until, press, shows};

/// The Python with ipykernel that these tests run.
fn python() -> PathBuf {
    std::env::var_os("EUROPA_KERNEL_PYTHON")
        .map(PathBuf::from)
        .expect("set EUROPA_KERNEL_PYTHON to a Python that has ipykernel")
}

/// The names in `dir`, and the bytes and the time of `file`.
fn contents(dir: &Path, file: &Path) -> (Vec<String>, Vec<u8>, SystemTime) {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("lists")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    let bytes = std::fs::read(file).expect("reads");
    let modified = std::fs::metadata(file).and_then(|data| data.modified());
    (names, bytes, modified.expect("metadata"))
}

/// Write `notebook` as `live.ipynb` in `dir`, with a configuration naming the
/// Python, and open it in a driver as the application does, with its first two
/// cells asked for.
fn open(dir: &Path, notebook: Notebook) -> (Driver<LocalBackend>, UnboundedSender<Event>, PathBuf) {
    let python = python().display().to_string();
    let config = dir.join("config.toml");
    std::fs::write(&config, format!("[kernel]\npython = '{python}'\n")).expect("write");
    let backend = |file| LocalBackend {
        file,
        config: Some(config),
    };
    let (driver, input, path) = drive(dir, notebook, backend);
    for c in ['r', ']', 'r'] {
        press(&input, c);
    }
    (driver, input, path)
}

/// Write `notebook` as `live.ipynb` in `dir`, and open it in a driver that runs
/// it with the backend that `backend` makes of that file.
fn drive(
    dir: &Path,
    notebook: Notebook,
    backend: impl FnOnce(NotebookFile) -> LocalBackend,
) -> (Driver<LocalBackend>, UnboundedSender<Event>, PathBuf) {
    let path = dir.join("live.ipynb");
    std::fs::write(&path, europa_core::serialize(&notebook)).expect("write");
    let file = NotebookFile::new(path.clone());
    let (_, base) = file.read().expect("reads");
    let mut painter = common::TestPainter::default();
    let options = RenderOptions::new(80.try_into().expect("non-zero"));
    let session = Session::open(notebook, &path, base, 80, 24, options, &mut painter);
    let backend = Arc::new(backend(file));
    let (driver, input) = Driver::new(session, backend, common::halfblocks());
    (driver, input, path)
}

/// Turn the loop until `done` holds for the session.
async fn until(driver: &mut Driver<LocalBackend>, done: impl Fn(&Session) -> bool) {
    // Longer than a handshake is waited for. Kernels that start at once can
    // take each other's ports, and such a start is tried again after that.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !done(driver.session()) {
        let turn = tokio::time::timeout_at(deadline, driver.turn()).await;
        let turn = turn.unwrap_or_else(|_| {
            let session = driver.session();
            let message = session.message.as_ref().map(|message| &message.text);
            panic!("{:?}: {:?}, {message:?}", session.phase, session.exec)
        });
        if turn == Turn::Draw {
            driver.drew(tokio::time::Instant::now());
        }
    }
}

/// The stage and the execution count of the cell `index`.
fn stage(session: &Session, index: usize) -> (CellExecState, Option<i64>) {
    let cell = &session.notebook.cells[index];
    let Cell::Code(code) = cell else {
        panic!("no code cell");
    };
    (session.exec.state(cell.id()), code.execution_count)
}

/// The text on the stdout and the names of the errors of the cell `index`.
fn printed(session: &Session, index: usize) -> Vec<&str> {
    let Cell::Code(cell) = &session.notebook.cells[index] else {
        panic!("no code cell");
    };
    fn text(output: &Output) -> &str {
        match output {
            Output::Stream(stream) => stream.text.text(),
            Output::Error(error) => &error.ename,
            output => panic!("{output:?}"),
        }
    }
    cell.outputs.iter().map(text).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a Python with ipykernel"]
async fn real_kernel_runs_two_cells() {
    let dir = case_dir("real-two-cells");
    let slow = "import time\nfor i in range(3):\n    print(i, flush=True)\n    time.sleep(0.5)";
    // The cells run in the directory of the notebook.
    let second = "import os\nprint(\"second\", os.path.exists(\"live.ipynb\"))";
    let notebook = common::notebook(&[
        common::code_cell(slow, None, &[]),
        common::code_cell(second, None, &[]),
    ]);
    let (mut driver, _, path) = open(&dir, notebook);
    let before = contents(&dir, &path);

    let frames = frames_until(&mut driver, |rows| {
        shows(rows, "second True")
            && border(rows, 1).contains(" done ")
            && border(rows, 2).contains(" done ")
    })
    .await;
    let live = frames
        .iter()
        .any(|rows| shows(rows, "0") && border(rows, 1).contains(" running "));
    assert!(live, "no output before the first cell ended");
    for rows in &frames {
        if border(rows, 2).contains(" running ") {
            assert!(border(rows, 1).contains(" done "), "{rows:?}");
        }
    }
    assert_eq!(contents(&dir, &path), before);
}

/// What a child process writes goes through a thread of ipykernel, which can
/// send it after the cell has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a Python with ipykernel"]
async fn real_kernel_output_after_the_cell_ended_is_shown() {
    let dir = case_dir("real-late-output");
    let child = "import subprocess\nsubprocess.Popen(['sh', '-c', 'echo first; sleep 0.5; echo second'])\nNone";
    let notebook = common::notebook(&[
        common::code_cell(child, None, &[]),
        common::code_cell("1 + 1", None, &[]),
    ]);
    let (mut driver, _, _) = open(&dir, notebook);
    let frames = frames_until(&mut driver, |rows| shows(rows, "second")).await;
    let last = frames.last().expect("a frame");
    assert!(shows(last, "first"), "{last:?}");
    assert!(border(last, 1).contains(" done "), "{last:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a Python with ipykernel"]
async fn real_kernel_interrupts_and_restarts() {
    let dir = case_dir("real-interrupt-restart");
    let sleeping = "import time\nprint('start', flush=True)\nwhile True:\n    time.sleep(0.1)";
    let notebook = common::notebook(&[
        common::code_cell("x = 42", None, &[]),
        common::code_cell(sleeping, None, &[]),
        common::code_cell("print(x)", None, &[]),
    ]);
    let (mut driver, input, _) = open(&dir, notebook);
    let asleep = |session: &Session| {
        stage(session, 1).0 == CellExecState::Running && printed(session, 1) == ["start\n"]
    };
    until(&mut driver, asleep).await;

    press(&input, 'i');
    press(&input, 'i');
    until(&mut driver, |session| {
        stage(session, 1).0 == CellExecState::Error
    })
    .await;
    assert_eq!(
        printed(driver.session(), 1),
        ["start\n", "KeyboardInterrupt"]
    );
    // The interrupt left the variable of the first cell.
    press(&input, ']');
    press(&input, 'r');
    until(&mut driver, |session| {
        stage(session, 2).0 == CellExecState::Done
    })
    .await;
    assert_eq!(printed(driver.session(), 2), ["42\n"]);

    press(&input, '0');
    press(&input, '0');
    until(&mut driver, |session| {
        session.screen().kernel == "restarting"
    })
    .await;
    until(&mut driver, |session| session.screen().kernel == "idle").await;
    for (index, left) in [(0, Vec::new()), (2, vec!["42\n"])] {
        assert_eq!(stage(driver.session(), index).0, CellExecState::Done);
        assert_eq!(printed(driver.session(), index), left);
    }
    // The new kernel has none of the variables.
    press(&input, 'r');
    until(&mut driver, |session| {
        stage(session, 2) == (CellExecState::Error, Some(1))
    })
    .await;
    assert_eq!(printed(driver.session(), 2), ["NameError"]);

    press(&input, '[');
    press(&input, 'r');
    until(&mut driver, asleep).await;
    press(&input, '0');
    press(&input, '0');
    until(&mut driver, |session| {
        session.screen().kernel == "restarting"
    })
    .await;
    until(&mut driver, |session| session.screen().kernel == "idle").await;
    assert_eq!(stage(driver.session(), 1), (CellExecState::Idle, None));
    assert_eq!(printed(driver.session(), 1), ["start\n"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a Python with ipykernel"]
async fn real_kernel_results_survive_a_save() {
    let dir = case_dir("real-save");
    let notebook = common::notebook(&[
        common::code_cell("x = 42\nx", None, &[]),
        common::code_cell("print(x + 1)", None, &[]),
    ]);
    let (mut driver, input, path) = open(&dir, notebook);
    let before = contents(&dir, &path);
    until(&mut driver, |session| {
        stage(session, 1) == (CellExecState::Done, Some(2))
            && printed(session, 1) == ["43\n"]
            && session.exec.running().is_none()
    })
    .await;
    assert_eq!(contents(&dir, &path), before, "written without a save");

    press(&input, 's');
    until(&mut driver, |session| !session.screen().unsaved).await;
    let (names, bytes, _) = contents(&dir, &path);
    assert_eq!(names, before.0);
    let shown = europa_core::serialize(&driver.session().notebook);
    assert_eq!(String::from_utf8(bytes).expect("text"), shown);
    let (read, _) = NotebookFile::new(path).read().expect("reads");
    assert_eq!(europa_core::serialize(&read), shown);
    for (index, outputs) in [(0, 1), (1, 1)] {
        let Cell::Code(cell) = &read.cells[index] else {
            panic!("no code cell");
        };
        assert_eq!(cell.outputs.len(), outputs, "{index}");
        assert_eq!(cell.execution_count, Some(index as i64 + 1));
    }
}

/// Set for the child of [`real_kernel_is_gone_after_a_panic`], to the place
/// it panics at.
const PANIC_PROBE: &str = "EUROPA_TUI_PANIC_PROBE";

/// The child: start a kernel that nothing drops, then panic. It does nothing
/// without its variable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "the child of real_kernel_is_gone_after_a_panic"]
async fn panic_probe() {
    let Some(place) = std::env::var_os(PANIC_PROBE) else {
        return;
    };
    crate::panic_hook::install(|| {});
    let launch = KernelLaunch::new(python(), "python3");
    let (kernel, _) = LocalKernel::spawn(launch).await.expect("starts");
    let kernel = Box::leak(Box::new(kernel));
    let file = kernel.connection_file().expect("a connection file");
    println!("kernel-file={}", file.display());
    println!("kernel-pid={}", kernel.process_id().expect("running"));
    std::io::stdout().flush().expect("flushes");
    if place == "task" {
        tokio::spawn(async { panic!("the probe panics in a task") });
        tokio::time::sleep(Duration::from_secs(60)).await;
    } else {
        panic!("the probe panics on the thread of its hook");
    }
}

/// Whether the process `pid` still exists.
fn alive(pid: &str) -> bool {
    let status = Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status();
    status.expect("runs kill").success()
}

/// Set for the child of [`real_kernel_is_gone_however_europa_ends`], to the
/// state of the kernel and the way to end Europa, such as `running quit`.
const ENDING_PROBE: &str = "EUROPA_TUI_ENDING_PROBE";

/// The child: bring a kernel into a state, then end Europa one way. It does
/// nothing without its variable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "the child of real_kernel_is_gone_however_europa_ends"]
async fn ending_probe() {
    let Some(case) = std::env::var_os(ENDING_PROBE) else {
        return;
    };
    let case = case.into_string().expect("a case");
    let (state, end) = case.split_once(' ').expect("a state and an end");
    crate::panic_hook::install(|| {});
    let (mut driver, input) = reach(&std::env::temp_dir(), state).await;
    match end {
        "quit" => {
            let interrupt = driver.interrupts();
            assert_eq!(driver.stop(interrupt).await, None);
        }
        "signal" => {
            let signals = Signals::new([SIGTERM]).expect("handles");
            crate::app::watch_signals(input, signals);
            signal("-TERM", &std::process::id().to_string());
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                let turn = tokio::time::timeout_at(deadline, driver.turn()).await;
                match turn.expect("the signal") {
                    Turn::Signal(number) => {
                        assert_eq!(number, SIGTERM);
                        break;
                    }
                    Turn::Draw => driver.drew(tokio::time::Instant::now()),
                    _ => {}
                }
            }
            // As the application does, which leaves the rest to its end.
            drop(driver);
            std::process::exit(128 + SIGTERM);
        }
        "hook" => panic!("the probe panics on the thread of its hook"),
        _ => {
            tokio::spawn(async { panic!("the probe panics in a task") });
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }
}

/// Open a notebook in `dir` and run it until the kernel is in `state`.
async fn reach(dir: &Path, state: &str) -> (Driver<LocalBackend>, UnboundedSender<Event>) {
    let source = match state {
        "running" => "print('start', flush=True)\nimport time\nwhile True:\n    time.sleep(0.1)",
        "stopping" => {
            "import signal, time\nsignal.signal(signal.SIGINT, signal.SIG_IGN)\n\
             print('start', flush=True)\ntime.sleep(60)"
        }
        // The pid of the kernel, to freeze it.
        "silent" => "import os\nprint(os.getpid())",
        _ => "x = 1",
    };
    let notebook = common::notebook(&[common::code_cell(source, None, &[])]);
    let (mut driver, input, _) = drive(dir, notebook, LocalBackend::new);
    press(&input, 'r');
    if matches!(state, "running" | "stopping") {
        until(&mut driver, |session| {
            stage(session, 0).0 == CellExecState::Running && printed(session, 0) == ["start\n"]
        })
        .await;
    } else {
        until(&mut driver, |session| {
            stage(session, 0).0 == CellExecState::Done
        })
        .await;
    }
    match state {
        "stopping" | "starting" => {
            // The interpreter of the new kernel hangs.
            if state == "starting" {
                std::fs::write(dir.join("slow"), "").expect("writes");
            }
            let started = pids(dir).lines().count();
            press(&input, '0');
            press(&input, '0');
            until(&mut driver, |session| {
                session.screen().kernel == "restarting"
            })
            .await;
            if state == "starting" {
                let waiting = Instant::now();
                while pids(dir).lines().count() == started {
                    assert!(waiting.elapsed() < Duration::from_secs(10), "no new pid");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
        "silent" => {
            signal("-STOP", printed(driver.session(), 0)[0].trim());
            until(&mut driver, |session| {
                session.screen().kernel == "not responding"
            })
            .await;
        }
        _ => {}
    }
    (driver, input)
}

/// Send the signal `which` to the process `pid`.
fn signal(which: &str, pid: &str) {
    let status = Command::new("kill").args([which, pid]).status();
    assert!(status.expect("runs kill").success(), "kill {which} {pid}");
}

/// The pids that the interpreters started in `dir` noted, one a line.
fn pids(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("pids")).unwrap_or_default()
}

/// A directory for the child of `case`, with a configuration whose Python notes
/// its pid, and hangs once the file `slow` is there.
fn probe_dir(case: &str) -> PathBuf {
    let dir = case_dir(&format!("ending-{}", case.replace(' ', "-")));
    let wrapper = dir.join("noting-python");
    let script = format!(
        "#!/bin/sh\necho $$ >> '{}'\nif [ -e '{}' ]; then exec sleep 600; fi\nexec '{}' \"$@\"\n",
        dir.join("pids").display(),
        dir.join("slow").display(),
        python().display()
    );
    std::fs::write(&wrapper, script).expect("write");
    let executable = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(&wrapper, executable).expect("chmod");
    let config = dir.join("europa");
    std::fs::create_dir(&config).expect("create");
    let text = format!("[kernel]\npython = '{}'\n", wrapper.display());
    std::fs::write(config.join("config.toml"), text).expect("write");
    dir
}

/// Run [`ending_probe`] for `case` in `dir`, and assert that it ended with
/// `code` and left neither a process nor a connection file.
fn ends_clean(dir: &Path, case: &str, code: i32) {
    let child = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", "tests::real_kernel::ending_probe"])
        .args(["--ignored", "--nocapture"])
        .env(ENDING_PROBE, case)
        .env("TMPDIR", dir)
        .env("XDG_CONFIG_HOME", dir)
        .env("EUROPA_KERNEL_PYTHON", python())
        .output()
        .expect("runs the probe");
    assert_eq!(
        child.status.code(),
        Some(code),
        "{case}:\n{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let pids = pids(dir);
    assert!(!pids.is_empty(), "{case}: no kernel started");
    let waiting = Instant::now();
    loop {
        let running: Vec<&str> = pids.lines().filter(|pid| alive(pid)).collect();
        let files: Vec<String> = std::fs::read_dir(dir)
            .expect("lists")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("europa-kernel-"))
            .collect();
        if running.is_empty() && files.is_empty() {
            return;
        }
        assert!(
            waiting.elapsed() < Duration::from_secs(10),
            "{case}: {running:?} alive, {files:?} left"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "needs a Python with ipykernel"]
fn real_kernel_is_gone_however_europa_ends() {
    let ends = [("quit", 0), ("signal", 143), ("hook", 101), ("task", 101)];
    let mut cases = Vec::new();
    for state in ["idle", "running", "stopping", "starting", "silent"] {
        for (end, code) in ends {
            let case = format!("{state} {end}");
            // All are written before a child starts: a child being forked can
            // hold a script open for writing, which then cannot be run.
            cases.push((probe_dir(&case), case, code));
        }
    }
    // The children do not depend on each other, so four run at a time.
    for four in cases.chunks(4) {
        std::thread::scope(|scope| {
            for (dir, case, code) in four {
                scope.spawn(move || ends_clean(dir, case, *code));
            }
        });
    }
}

#[test]
#[ignore = "needs a Python with ipykernel"]
fn real_kernel_is_gone_after_a_panic() {
    for place in ["hook", "task"] {
        let child = Command::new(std::env::current_exe().expect("the test binary"))
            .args(["--exact", "tests::real_kernel::panic_probe"])
            .args(["--ignored", "--nocapture"])
            .env(PANIC_PROBE, place)
            .env("EUROPA_KERNEL_PYTHON", python())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .expect("runs the probe");
        assert_eq!(child.status.code(), Some(101), "{place}");
        let printed = String::from_utf8_lossy(&child.stdout);
        // libtest may print the name of the test in front of the first line.
        let value = |name: &str| {
            let line = printed.lines().find_map(|line| line.split_once(name));
            line.unwrap_or_else(|| panic!("no {name}: {printed}"))
                .1
                .trim()
                .to_owned()
        };
        let file = PathBuf::from(value("kernel-file="));
        let pid = value("kernel-pid=");
        let waiting = Instant::now();
        while alive(&pid) || file.exists() {
            assert!(
                waiting.elapsed() < Duration::from_secs(10),
                "{place}: kernel {pid} alive {}, file {file:?} left {}",
                alive(&pid),
                file.exists()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a Python with ipykernel"]
async fn real_kernel_quitting_without_saving_leaves_the_file() {
    let dir = case_dir("real-discard");
    let notebook = common::notebook(&[
        common::code_cell("print(1)", None, &[]),
        common::code_cell("print(2)", None, &[]),
    ]);
    let (mut driver, input, path) = open(&dir, notebook);
    let before = contents(&dir, &path);
    until(&mut driver, |session| {
        stage(session, 1).0 == CellExecState::Done && session.screen().unsaved
    })
    .await;
    press(&input, 'q');
    until(&mut driver, |session| session.question.is_some()).await;
    press(&input, 'd');
    let quits = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match driver.turn().await {
                Turn::Draw => driver.drew(tokio::time::Instant::now()),
                Turn::Wait => {}
                end => break end,
            }
        }
    });
    let quit = Turn::Quit { interrupt: false };
    assert_eq!(quits.await.expect("in time"), quit);
    assert_eq!(driver.stop(false).await, None);
    assert_eq!(contents(&dir, &path), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a Python with ipykernel"]
async fn real_kernel_variables_outlive_a_reload() {
    let dir = case_dir("real-reload");
    let notebook = common::notebook(&[
        common::code_cell("x = 42", None, &[]),
        common::code_cell("print(x)", None, &[]),
    ]);
    let (mut driver, input, path) = open(&dir, notebook);
    until(&mut driver, |session| printed(session, 1) == ["42\n"]).await;
    until(&mut driver, |session| session.exec.running().is_none()).await;
    press(&input, 's');
    until(&mut driver, |session| !session.screen().unsaved).await;
    press(&input, 'r');
    until(&mut driver, |session| {
        stage(session, 1) == (CellExecState::Done, Some(3)) && session.screen().unsaved
    })
    .await;

    // Another program changes the source meanwhile.
    let text = std::fs::read_to_string(&path).expect("reads");
    let edited = text.replace("print(x)", "print(x + 1)");
    assert_ne!(edited, text);
    std::fs::write(&path, &edited).expect("writes");
    press(&input, 's');
    until(&mut driver, |session| session.question.is_some()).await;
    press(&input, 'l');
    until(&mut driver, |session| session.question.is_none()).await;
    assert_eq!(std::fs::read_to_string(&path).expect("reads"), edited);
    assert!(!driver.session().screen().unsaved);

    press(&input, 'r');
    until(&mut driver, |session| {
        let kernel = session.screen().kernel;
        assert!(matches!(kernel, "idle" | "busy"), "{kernel}");
        printed(session, 1) == ["43\n"]
    })
    .await;
}

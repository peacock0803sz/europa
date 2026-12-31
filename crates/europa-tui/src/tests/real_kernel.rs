//! Running cells with a real kernel. Ignored unless a Python is given.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use europa_core::{KernelLaunch, Notebook, RenderOptions};
use europa_kernel::LocalKernel;

use crate::driver::Driver;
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
/// Python, and open it in a driver as the application does.
fn open(dir: &Path, notebook: Notebook) -> (Driver<LocalBackend>, PathBuf) {
    let python = python().display().to_string();
    let config = dir.join("config.toml");
    std::fs::write(&config, format!("[kernel]\npython = '{python}'\n")).expect("write");
    let path = dir.join("live.ipynb");
    std::fs::write(&path, europa_core::serialize(&notebook)).expect("write");
    let mut painter = common::TestPainter {
        language: notebook.source_language(),
        calls: Vec::new(),
    };
    let options = RenderOptions::new(80.try_into().expect("non-zero"));
    let session = Session::open(notebook, &path, 80, 24, options, &mut painter);
    let backend = LocalBackend {
        notebook: path.clone(),
        config: Some(config),
    };
    let (driver, input) = Driver::new(session, Arc::new(backend), common::halfblocks());
    for c in ['r', ']', 'r'] {
        press(&input, c);
    }
    (driver, path)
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
    let (mut driver, path) = open(&dir, notebook);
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
    let (mut driver, _) = open(&dir, notebook);
    let frames = frames_until(&mut driver, |rows| shows(rows, "second")).await;
    let last = frames.last().expect("a frame");
    assert!(shows(last, "first"), "{last:?}");
    assert!(border(last, 1).contains(" done "), "{last:?}");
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
    crate::panic_hook::install();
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

//! Running cells with a real kernel. Ignored unless a Python is given.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use europa_core::{Notebook, RenderOptions};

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
    let notebook = common::notebook(&[
        common::code_cell(slow, None, &[]),
        common::code_cell("print(\"second\")", None, &[]),
    ]);
    let (mut driver, path) = open(&dir, notebook);
    let before = contents(&dir, &path);

    let frames = frames_until(&mut driver, |rows| {
        shows(rows, "second")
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

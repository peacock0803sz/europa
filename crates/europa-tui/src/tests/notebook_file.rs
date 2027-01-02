//! Reading the notebook file and noticing changes, on files of a temporary
//! directory.

use std::fs::{File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use crate::notebook_file::{Baseline, NotebookFile, ReadCause, SaveError};
use crate::tests::common;
use crate::tests::scripted::case_dir;

/// A name in a directory with its mode, its time and its bytes, which are none
/// for anything but a file that can be read.
type Entry = (String, u32, SystemTime, Option<Vec<u8>>);

/// Everything in `dir`, to tell whether something changed.
fn listing(dir: &Path) -> Vec<Entry> {
    let mut entries: Vec<Entry> = std::fs::read_dir(dir)
        .expect("lists")
        .map(|entry| {
            let entry = entry.expect("entry");
            let data = entry.metadata().expect("metadata");
            let bytes = data.is_file().then(|| std::fs::read(entry.path()).ok());
            (
                entry.file_name().to_string_lossy().into_owned(),
                data.permissions().mode(),
                data.modified().expect("a time"),
                bytes.flatten(),
            )
        })
        .collect();
    entries.sort();
    entries
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, Permissions::from_mode(mode)).expect("sets the mode");
}

/// Move the time of `path` by `seconds`, as writing it later would.
fn move_time(path: &Path, seconds: u64) {
    let file = File::options().append(true).open(path).expect("opens");
    let before = file.metadata().and_then(|data| data.modified());
    let after = before.expect("a time") + Duration::from_secs(seconds);
    file.set_modified(after).expect("sets the time");
}

/// Whether permissions stop nothing, as for root, where the tests of them
/// cannot hold.
fn ignores_permissions(dir: &Path) -> bool {
    let path = dir.join("locked");
    std::fs::write(&path, "").expect("writes");
    set_mode(&path, 0o000);
    let opened = File::open(&path).is_ok();
    std::fs::remove_file(&path).expect("removes");
    opened
}

/// The bytes of a notebook whose one cell holds `source`.
fn bytes(source: &str) -> Vec<u8> {
    let cells = [common::code_cell(source, None, &[])];
    europa_core::serialize(&common::notebook(&cells)).into_bytes()
}

/// The file `nb.ipynb` holding `bytes("a")` in a directory of its own, read.
fn opened(case: &str) -> (PathBuf, PathBuf, NotebookFile, Baseline) {
    let dir = case_dir(&format!("file-{case}"));
    let path = dir.join("nb.ipynb");
    std::fs::write(&path, bytes("a")).expect("writes");
    let file = NotebookFile::new(path.clone());
    let (_, base) = file.read().expect("reads");
    (dir, path, file, base)
}

#[test]
fn reading_gives_what_parsing_gives() {
    let (dir, path, file, _) = opened("read");
    let (notebook, _) = file.read().expect("reads");
    assert_eq!(Ok(notebook), europa_core::parse(&bytes("a")));

    std::fs::write(&path, "not json").expect("writes");
    let error = file.read().expect_err("not a notebook");
    assert_eq!(error.path, path);
    assert!(matches!(error.cause, ReadCause::Parse(_)), "{error:?}");
    let words = error.cause.to_string();
    assert!(words.starts_with("invalid JSON at 1:"), "{words}");

    std::fs::remove_file(&path).expect("removes");
    for path in [path, dir] {
        let error = NotebookFile::new(path.clone()).read();
        let error = error.expect_err("nothing to read");
        // The words of the error that reading it otherwise gives.
        let reason = std::fs::read(&path).expect_err("nothing to read");
        assert_eq!(error.cause, ReadCause::Io(reason.to_string()));
    }
}

#[test]
fn an_untouched_file_is_not_read_again() {
    let (dir, path, file, base) = opened("untouched");
    if ignores_permissions(&dir) {
        return;
    }
    // Reading it would fail, and count as a change.
    set_mode(&path, 0o200);
    let before = listing(&dir);
    assert_eq!(file.check(&base), Ok(base));
    assert_eq!(listing(&dir), before);
}

#[test]
fn a_file_that_holds_the_same_has_not_changed() {
    let (dir, path, file, mut base) = opened("touched");
    for _ in 0..20 {
        move_time(&path, 7);
        let before = listing(&dir);
        base = file.check(&base).expect("only the time changed");
        assert_eq!(listing(&dir), before);
    }
    let other = dir.join("other");
    std::fs::write(&other, bytes("a")).expect("writes");
    std::fs::rename(&other, &path).expect("replaces");
    move_time(&path, 7);
    base = file.check(&base).expect("replaced by the same");
    if ignores_permissions(&dir) {
        return;
    }
    // The new time is what the next check compares with.
    set_mode(&path, 0o200);
    assert_eq!(file.check(&base).map(|_| ()), Ok(()));
}

#[test]
fn a_changed_file_is_told_apart_from_one_that_is_gone() {
    type Change = fn(&Path, &Path);
    let changes: [(&str, Change, SaveError); 6] = [
        (
            "longer",
            |_, path| std::fs::write(path, bytes("longer")).expect("writes"),
            SaveError::Changed,
        ),
        (
            "same length",
            |_, path| {
                std::fs::write(path, bytes("b")).expect("writes");
                move_time(path, 7);
            },
            SaveError::Changed,
        ),
        (
            "unreadable",
            |_, path| {
                move_time(path, 7);
                set_mode(path, 0o200);
            },
            SaveError::Changed,
        ),
        (
            "deleted",
            |_, path| std::fs::remove_file(path).expect("removes"),
            SaveError::Gone,
        ),
        (
            "renamed",
            |dir, path| std::fs::rename(path, dir.join("new.ipynb")).expect("renames"),
            SaveError::Gone,
        ),
        (
            "without its directory",
            |dir, _| std::fs::remove_dir_all(dir).expect("removes"),
            SaveError::Gone,
        ),
    ];
    for (name, change, expected) in changes {
        let (dir, path, file, base) = opened("changed");
        if name == "unreadable" && ignores_permissions(&dir) {
            continue;
        }
        change(&dir, &path);
        let before = dir.exists().then(|| listing(&dir));
        assert_eq!(file.check(&base), Err(expected), "{name}");
        assert_eq!(dir.exists().then(|| listing(&dir)), before, "{name}");
    }
}

#[test]
fn what_is_no_regular_file_is_refused_at_once() {
    for name in ["pipe", "directory"] {
        let (dir, path, file, base) = opened("no-file");
        std::fs::remove_file(&path).expect("removes");
        if name == "pipe" {
            let made = Command::new("mkfifo").arg(&path).status();
            assert!(made.expect("runs mkfifo").success());
        } else {
            std::fs::create_dir(&path).expect("creates");
        }
        let before = listing(&dir);
        // Opening a pipe that nothing writes to would block.
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || sender.send(file.check(&base)));
        let checked = receiver.recv_timeout(Duration::from_secs(2));
        let Ok(Err(SaveError::Failed { path: named, .. })) = checked else {
            panic!("{name}: {checked:?}");
        };
        assert_eq!(named, path, "{name}");
        assert_eq!(listing(&dir), before, "{name}");
    }
}

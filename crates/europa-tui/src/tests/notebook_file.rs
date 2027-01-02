//! Reading and writing the notebook file and noticing changes, on files of a
//! temporary directory.

use std::fs::{File, Permissions};
use std::io::{BufRead, BufReader, Error, ErrorKind, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use europa_core::{Cell, Notebook};
use ratatui::crossterm::event::KeyCode;

use crate::notebook_file::{finish, or_fsync, Baseline, NotebookFile, ReadCause, SaveError};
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

fn time(path: &Path) -> SystemTime {
    let data = std::fs::metadata(path).expect("metadata");
    data.modified().expect("a time")
}

fn set_time(path: &Path, modified: SystemTime) {
    let file = File::options().append(true).open(path).expect("opens");
    file.set_modified(modified).expect("sets the time");
}

/// Move the time of `path` by `seconds`, as writing it later would.
fn move_time(path: &Path, seconds: u64) {
    set_time(path, time(path) + Duration::from_secs(seconds));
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
    let changes: [(&str, Change, SaveError); 8] = [
        (
            "longer",
            |_, path| std::fs::write(path, bytes("longer")).expect("writes"),
            SaveError::Changed,
        ),
        (
            "longer within a clock tick",
            |_, path| {
                let before = time(path);
                std::fs::write(path, bytes("longer")).expect("writes");
                set_time(path, before);
            },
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
            "same length from a backup",
            |_, path| {
                let before = time(path) - Duration::from_secs(7);
                std::fs::write(path, bytes("b")).expect("writes");
                set_time(path, before);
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

/// The notebook of `bytes("a")` after its cell ran, with outputs that the
/// screen cuts or cannot show.
fn ran() -> Notebook {
    let long: String = (0..5000).map(|n| format!("line {n}\n")).collect();
    let unknown = r#"{"output_type":"display_data","metadata":{},"data":{"application/x-europa":{"z":1,"a":[2]}}}"#;
    let outputs = [common::stream("stdout", &long), unknown.to_owned()];
    common::notebook(&[common::code_cell("a", Some(3), &outputs)])
}

#[test]
fn a_saved_notebook_reads_back() {
    let (_, path, file, base) = opened("save");
    let notebook = ran();
    let saved = file.save(&notebook, &base, false).expect("saves");
    let text = europa_core::serialize(&notebook);
    assert_eq!(std::fs::read(&path).expect("reads"), text.as_bytes());
    let (read, now) = file.read().expect("reads");
    assert_eq!(europa_core::serialize(&read), text);
    assert_eq!(saved, now);
}

#[test]
fn a_save_changes_only_the_cell_that_ran() {
    let (_, path, file, _) = opened("save-one");
    let cells: Vec<String> = ["a", "b", "c"]
        .iter()
        .map(|source| {
            let old = common::stream("stdout", "old\n");
            common::code_cell(source, Some(1), &[old])
        })
        .collect();
    let before = europa_core::serialize(&common::notebook(&cells));
    std::fs::write(&path, &before).expect("writes");
    let (notebook, base) = file.read().expect("reads");

    let (mut session, mut painter) = common::session(notebook, 80, 24);
    let _ = common::press(&mut session, &mut painter, KeyCode::Char(']'));
    let _ = common::until_execute(&mut session, &mut painter);
    for msg in [common::sent("m1"), common::kernel_stream("m1", "new\n")] {
        let _ = common::update(&mut session, msg, &mut painter);
    }
    file.save(&session.notebook, &base, false).expect("saves");

    let (mut saved, _) = file.read().expect("reads");
    let original = europa_core::parse(before.as_bytes()).expect("loads");
    let (Cell::Code(new), Cell::Code(old)) = (&mut saved.cells[1], &original.cells[1]) else {
        panic!("no code cells");
    };
    assert_ne!(new.outputs, old.outputs);
    new.outputs = old.outputs.clone();
    new.execution_count = old.execution_count;
    assert_eq!(europa_core::serialize(&saved), before);
}

#[test]
fn a_save_stops_at_a_change_by_another_program() {
    let (dir, path, file, mut base) = opened("save-changed");
    for n in 0..20 {
        // The length changes along, as the time may not within a clock tick.
        std::fs::write(&path, bytes(&"b".repeat(n + 2))).expect("writes");
        let before = listing(&dir);
        let refused = file.save(&ran(), &base, false);
        assert_eq!(refused, Err(SaveError::Changed), "{n}");
        assert_eq!(listing(&dir), before, "{n}");
    }
    base = file.save(&ran(), &base, true).expect("overwrites");
    assert_eq!(file.check(&base), Ok(base.clone()));

    std::fs::remove_file(&path).expect("removes");
    assert_eq!(file.save(&ran(), &base, false), Err(SaveError::Gone));
    assert_eq!(listing(&dir), []);
    base = file.save(&ran(), &base, true).expect("writes it again");
    assert_eq!(file.check(&base), Ok(base.clone()));
    let names: Vec<String> = listing(&dir).into_iter().map(|entry| entry.0).collect();
    assert_eq!(names, ["nb.ipynb"]);
}

#[test]
fn a_link_stays_a_link() {
    let (dir, path, _, _) = opened("save-link");
    std::fs::create_dir(dir.join("links")).expect("creates");
    // A relative link starts at its own directory, and can lead to another.
    let (first, second) = (dir.join("links/first"), dir.join("second"));
    symlink("../nb.ipynb", &first).expect("links");
    symlink("links/first", &second).expect("links");
    let file = NotebookFile::new(second.clone());
    let (_, base) = file.read().expect("reads");

    let base = file.save(&ran(), &base, false).expect("saves");
    let text = europa_core::serialize(&ran());
    assert_eq!(std::fs::read(&path).expect("reads"), text.as_bytes());
    std::fs::write(&path, bytes("elsewhere")).expect("writes");
    assert_eq!(file.check(&base), Err(SaveError::Changed));
    std::fs::remove_file(&path).expect("removes");
    assert_eq!(file.check(&base), Err(SaveError::Gone));
    file.save(&ran(), &base, true).expect("writes it again");
    assert_eq!(std::fs::read(&path).expect("reads"), text.as_bytes());
    for link in [first, second] {
        let data = std::fs::symlink_metadata(&link).expect("metadata");
        assert!(data.is_symlink(), "{link:?}");
    }
    assert!(std::fs::symlink_metadata(&path).expect("there").is_file());
}

#[test]
fn a_save_keeps_the_mode() {
    let mode = |path: &Path| {
        let data = std::fs::metadata(path).expect("metadata");
        data.permissions().mode() & 0o7777
    };
    for wanted in [0o600, 0o644, 0o664] {
        let (_, path, file, _) = opened("save-mode");
        set_mode(&path, wanted);
        let (_, base) = file.read().expect("reads");
        file.save(&ran(), &base, false).expect("saves");
        assert_eq!(mode(&path), wanted);
        // The mode it had when it was read, as there is none to keep.
        std::fs::remove_file(&path).expect("removes");
        file.save(&ran(), &base, true).expect("writes it again");
        assert_eq!(mode(&path), wanted);
    }
    let (_, path, file, base) = opened("save-mode");
    set_mode(&path, 0o600);
    file.save(&ran(), &base, false).expect("saves");
    assert_eq!(mode(&path), 0o600, "made private after it was read");
}

/// Some mounts show even the files that this user makes as those of root.
#[test]
fn a_mode_that_may_not_be_set_is_fine_when_it_is_right() {
    // Stands for a file on such a mount, and stays as it is.
    let file = File::open("/etc/hosts").expect("opens");
    let old = file.metadata().expect("metadata");
    let finished = finish(&file, Some(&old), 0).expect("has nothing to set");
    assert_eq!(finished.permissions(), old.permissions());
}

/// macOS syncs in a way that SMB and WebDAV shares refuse, with an error each.
#[test]
fn a_share_that_refuses_to_sync_fully_is_synced_plainly() {
    let (_, path, _, _) = opened("sync");
    let file = File::open(&path).expect("opens");
    // No system can sync a pipe, so that the plain way fails too.
    let (_reader, writer) = std::io::pipe().expect("a pipe");
    let pipe = File::from(OwnedFd::from(writer));
    for refusal in [libc::ENOTSUP, libc::ENOTTY] {
        let refused = || Err(Error::from_raw_os_error(refusal));
        or_fsync(&file, refused()).expect("is synced");
        or_fsync(&pipe, refused()).expect_err("is not synced");
    }
    // Lost bytes are told once, so that asking again would hide them.
    let lost = or_fsync(&file, Err(Error::from_raw_os_error(libc::EIO)));
    assert_eq!(lost.expect_err("is lost").raw_os_error(), Some(libc::EIO));
    or_fsync(&pipe, Ok(())).expect("was synced");
}

/// Why a save of `file` failed, which has to name the file.
fn failure(saved: Result<Baseline, SaveError>, path: &Path) -> String {
    let error = saved.expect_err("the save fails");
    assert!(matches!(error, SaveError::Failed { .. }), "{error:?}");
    let words = error.to_string();
    let named = format!("Cannot save {}:\n", path.display());
    assert!(words.starts_with(&named), "{words}");
    words
}

#[test]
fn a_save_that_is_not_allowed_changes_nothing() {
    let (dir, path, file, base) = opened("save-refused");
    if ignores_permissions(&dir) {
        return;
    }
    set_mode(&path, 0o444);
    let before = listing(&dir);
    let words = failure(file.save(&ran(), &base, false), &path);
    assert!(words.contains("Permission denied"), "{words}");
    assert_eq!(listing(&dir), before);
    set_mode(&path, 0o644);

    let before = listing(&dir);
    set_mode(&dir, 0o555);
    let words = failure(file.save(&ran(), &base, false), &path);
    let reason = format!("{}: Permission denied", dir.display());
    assert!(words.contains(&reason), "{words}");
    set_mode(&dir, 0o755);
    assert_eq!(listing(&dir), before);

    let base = file.save(&ran(), &base, false).expect("allowed again");
    std::fs::remove_dir_all(&dir).expect("removes");
    let words = failure(file.save(&ran(), &base, true), &path);
    let reason = format!("{}: No such file", dir.display());
    assert!(words.contains(&reason), "{words}");
    assert!(!dir.exists(), "the directory was made");
}

#[test]
fn what_is_no_regular_file_is_not_replaced() {
    for name in ["pipe", "directory"] {
        let (dir, path, file, base) = opened("save-no-file");
        std::fs::remove_file(&path).expect("removes");
        if name == "pipe" {
            let made = Command::new("mkfifo").arg(&path).status();
            assert!(made.expect("runs mkfifo").success());
        } else {
            std::fs::create_dir(&path).expect("creates");
        }
        let before = listing(&dir);
        // Opening a pipe that nothing reads would block.
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || sender.send(file.save(&ran(), &base, true)));
        let saved = receiver.recv_timeout(Duration::from_secs(5));
        let words = failure(saved.expect("in time"), &path);
        assert!(words.contains("not a regular file"), "{words}");
        assert_eq!(listing(&dir), before, "{name}");
    }
}

#[test]
fn a_write_that_fails_halfway_leaves_the_old_file() {
    let (dir, path, file, base) = opened("save-halfway");
    let before = listing(&dir);
    let saved = file.save_with(&ran(), &base, false, |file, bytes| {
        file.write_all(&bytes[..bytes.len() / 2])?;
        Err(ErrorKind::StorageFull.into())
    });
    let words = failure(saved, &path);
    assert!(words.contains("no storage space"), "{words}");
    assert_eq!(listing(&dir), before);
}

/// Names in `dir` besides the notebook.
fn others(dir: &Path) -> Vec<String> {
    let names = listing(dir).into_iter().map(|entry| entry.0);
    names.filter(|name| name != "nb.ipynb").collect()
}

#[test]
fn abandoning_a_save_removes_its_file() {
    let (dir, path, file, base) = opened("abandon");
    let before = listing(&dir);
    let (started, starting) = mpsc::channel();
    let (go_on, held) = mpsc::channel::<()>();
    let saving = file.clone();
    let old = base.clone();
    let save = std::thread::spawn(move || {
        saving.save_with(&ran(), &old, false, |file, bytes| {
            file.write_all(&bytes[..10])?;
            started.send(()).expect("the test waits");
            held.recv().expect("the test goes on");
            file.write_all(&bytes[10..])
        })
    });
    starting.recv().expect("starts");
    let unfinished = others(&dir);
    assert_eq!(unfinished.len(), 1);
    // A kill can leave it, with a notebook in it that nobody else may read.
    let data = std::fs::metadata(dir.join(&unfinished[0])).expect("metadata");
    assert_eq!(data.permissions().mode() & 0o7777, 0o600);
    file.abandon();
    assert_eq!(listing(&dir), before);
    go_on.send(()).expect("held");
    let _ = failure(save.join().expect("no panic"), &path);
    assert_eq!(listing(&dir), before);

    // Nothing is written from then on.
    let _ = failure(file.save(&ran(), &base, false), &path);
    assert_eq!(listing(&dir), before);
}

/// Every end of Europa abandons, whether something was saved or not.
#[test]
fn abandoning_no_save_leaves_the_file() {
    let (dir, _, file, base) = opened("abandon-none");
    let before = listing(&dir);
    file.abandon();
    assert_eq!(listing(&dir), before);

    let file = NotebookFile::new(file.path().to_path_buf());
    file.save(&ran(), &base, false).expect("saves");
    let before = listing(&dir);
    file.abandon();
    assert_eq!(listing(&dir), before);
}

#[test]
fn abandoning_does_not_wait_for_a_stuck_disk() {
    let (_, _, file, _) = opened("abandon-stuck");
    let started = Instant::now();
    file.while_stuck(|| file.abandon());
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// Set for the child of [`save_survives_a_kill`], to the file it saves.
const SAVING_PROBE: &str = "EUROPA_TUI_SAVING_PROBE";

/// Goes before the microseconds that one save took the child.
const SAVING: &str = "saving-started=";

/// Two notebooks of about 5 MB that the child saves in turn.
fn in_turn() -> [Notebook; 2] {
    ["one", "two"].map(|source| {
        let line = format!("{source} {}\n", "x".repeat(95));
        let output = common::stream("stdout", &line.repeat(50_000));
        common::notebook(&[common::code_cell(source, Some(1), &[output])])
    })
}

/// The child: save until it is killed, or for a while when nobody is left to do
/// that. It does nothing without its variable.
#[test]
#[ignore = "the child of save_survives_a_kill"]
fn saving_probe() {
    let Some(path) = std::env::var_os(SAVING_PROBE) else {
        return;
    };
    let file = NotebookFile::new(path.into());
    let (_, base) = file.read().expect("reads");
    for (n, notebook) in in_turn().iter().cycle().take(100).enumerate() {
        let started = Instant::now();
        file.save(notebook, &base, true).expect("saves");
        // The first one is slower than those that follow.
        if n == 1 {
            println!("{SAVING}{}", started.elapsed().as_micros());
            std::io::stdout().flush().expect("flushes");
        }
    }
}

#[test]
#[ignore = "kills a hundred processes"]
fn save_survives_a_kill() {
    const KILLS: u32 = 100;
    const AT_ONCE: u32 = 4;
    let texts = in_turn().map(|notebook| europa_core::serialize(&notebook).into_bytes());
    let texts = &texts;
    let halfway: usize = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..AT_ONCE)
            .map(|thread| {
                scope.spawn(move || {
                    let (dir, path, _, _) = opened(&format!("kill-{thread}"));
                    let mut halfway = 0;
                    // The kills of all threads are spread over one save.
                    for kill in (thread..KILLS).step_by(AT_ONCE as usize) {
                        kill_during_save(&path, f64::from(kill) / f64::from(KILLS));
                        let left = std::fs::read(&path).expect("reads");
                        assert!(texts.contains(&left), "{kill}: neither of the two");
                        for name in others(&dir) {
                            assert!(name.starts_with(".europa-"), "{name}");
                            std::fs::remove_file(dir.join(name)).expect("removes");
                            halfway += 1;
                        }
                    }
                    std::fs::remove_dir_all(dir).expect("removes");
                    halfway
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("no failure"))
            .sum()
    });
    println!("{halfway} of {KILLS} kills came while a file was written");
    assert!(halfway > 0, "no kill came while a file was written");
}

/// Run [`saving_probe`] on `path`, and kill it after `part` of the time that
/// one of its saves takes.
fn kill_during_save(path: &Path, part: f64) {
    let mut child = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", "tests::notebook_file::saving_probe"])
        .args(["--ignored", "--nocapture"])
        .env(SAVING_PROBE, path)
        .stdout(Stdio::piped())
        .spawn()
        .expect("runs the probe");
    let stdout = BufReader::new(child.stdout.take().expect("piped"));
    // libtest writes lines of its own, and can put the name of the test in
    // front of this one.
    let took = stdout.lines().find_map(|line| {
        let line = line.expect("reads");
        line.split_once(SAVING).map(|(_, took)| took.to_owned())
    });
    let took = took.expect("the child saves").parse().expect("a number");
    std::thread::sleep(Duration::from_micros(took).mul_f64(part));
    child.kill().expect("kills");
    child.wait().expect("ends");
}

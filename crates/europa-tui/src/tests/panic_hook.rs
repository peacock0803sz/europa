//! What a panic leaves of the terminal, without Python.

use std::process::{Command, Output};

/// Set for the child of the tests below, to the thread it panics in.
const PROBE: &str = "EUROPA_TUI_PANIC_HOOK_PROBE";

/// The child: panic in the thread of the hook or in another one. It does
/// nothing without its variable.
#[test]
fn panicking_child() {
    let Some(thread) = std::env::var_os(PROBE) else {
        return;
    };
    crate::panic_hook::install(|| println!("cleaned up"));
    if thread == "its own" {
        panic!("the probe panics in the thread of its hook");
    }
    let thread = std::thread::spawn(|| panic!("the probe panics in a thread"));
    let _ = thread.join();
}

/// Run [`panicking_child`] until its panic in `thread` ended it.
fn panics_in(thread: &str) -> Output {
    let child = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", "tests::panic_hook::panicking_child"])
        .arg("--nocapture")
        .env(PROBE, thread)
        .output()
        .expect("runs the probe");
    assert_eq!(child.status.code(), Some(101), "{thread}");
    child
}

#[test]
fn a_panic_in_another_thread_shows_the_cursor_and_ends_the_program() {
    let child = panics_in("another");
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(stderr.contains("the probe panics in a thread"), "{stderr}");
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(stdout.contains("\u{1b}[?25h"), "{stdout:?}");
}

#[test]
fn a_panic_cleans_up_once_before_it_ends_the_program() {
    for thread in ["its own", "another"] {
        let child = panics_in(thread);
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert_eq!(stdout.matches("cleaned up").count(), 1, "{stdout:?}");
    }
}

//! What a panic leaves of the terminal, without Python.

use std::process::Command;

/// Set for the child of the test below.
const PROBE: &str = "EUROPA_TUI_PANIC_HOOK_PROBE";

/// The child: panic in a thread other than the one of the hook. It does
/// nothing without its variable.
#[test]
fn panicking_child() {
    if std::env::var_os(PROBE).is_none() {
        return;
    }
    crate::panic_hook::install();
    let thread = std::thread::spawn(|| panic!("the probe panics in a thread"));
    let _ = thread.join();
}

#[test]
fn a_panic_in_another_thread_shows_the_cursor_and_ends_the_program() {
    let child = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", "tests::panic_hook::panicking_child"])
        .arg("--nocapture")
        .env(PROBE, "1")
        .output()
        .expect("runs the probe");
    assert_eq!(child.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(stderr.contains("the probe panics in a thread"), "{stderr}");
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(stdout.contains("\u{1b}[?25h"), "{stdout:?}");
}

//! One probe: does an interpreter import `ipykernel`?

use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

use europa_core::{ProbeOutcome, ProcessExit};

use crate::process::{spawn_command, Watched};
use crate::registry::Registry;

/// Python that imports `ipykernel` from the environment alone.
///
/// With `-c`, an empty string heads `sys.path` and stands for the current
/// directory; removing it keeps a file there from passing for the module. The
/// line is valid Python 2 as well, so a Python 2 without `ipykernel` reports
/// the missing module rather than a syntax error.
const PROBE_CODE: &str =
    "import sys; sys.path[:] = [p for p in sys.path if p != '']; import ipykernel";

/// Lines of standard error kept in a report.
const TAIL_LINES: usize = 5;

/// Start `python` once and report whether it imports `ipykernel`.
///
/// The child is listed in `registry` while it runs, and it is stopped when it
/// outlives `timeout` or when the future is dropped.
pub(crate) async fn probe(python: &Path, timeout: Duration, registry: &Registry) -> ProbeOutcome {
    probe_with(python, timeout, registry, || {}).await
}

/// [`probe`] with a hook between the start of the child and its registration.
///
/// Tests use the hook to run an emergency stop while the child is not listed
/// yet.
pub(crate) async fn probe_with(
    python: &Path,
    timeout: Duration,
    registry: &Registry,
    before_register: impl FnOnce(),
) -> ProbeOutcome {
    if registry.is_stopped() {
        return refusal();
    }
    // The clock includes the start, so a slow start counts against `timeout`.
    let started = Instant::now();
    // `-B` keeps the probe from writing `__pycache__` into an environment that
    // may not be chosen.
    let args = [OsStr::new("-B"), OsStr::new("-c"), OsStr::new(PROBE_CODE)];
    // From the root directory, relative `PYTHONPATH` entries do not depend on
    // where Europa was started.
    let watched = match spawn_command(python, &args, Some(Path::new("/"))) {
        Ok(watched) => watched,
        Err(error) => {
            return ProbeOutcome::NotExecutable {
                detail: start_failure(&error),
            }
        }
    };
    before_register();
    let _listed = Listed::new(registry, watched.pid);
    // A stop that ran before the registration did not see this child, which
    // dropping the handle ends.
    if registry.is_stopped() {
        drop(watched);
        return refusal();
    }
    outcome(watched, timeout, timeout.saturating_sub(started.elapsed())).await
}

/// A child listed in a registry until this is dropped, also when the probe
/// future is.
///
/// `Watched` forgets its pid only in the global registry, so a registry that
/// a test passes in needs this.
struct Listed<'a> {
    /// Where the child is listed.
    registry: &'a Registry,
    /// The child.
    pid: u32,
}

impl<'a> Listed<'a> {
    fn new(registry: &'a Registry, pid: u32) -> Self {
        registry.register(pid, None);
        Self { registry, pid }
    }
}

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.registry.unregister(self.pid);
    }
}

/// Wait up to `remaining` for the probe and judge how it ended.
///
/// Returning drops the handle, which stops a child that still runs.
async fn outcome(mut watched: Watched, timeout: Duration, remaining: Duration) -> ProbeOutcome {
    match watched.wait_exit(remaining).await {
        None => ProbeOutcome::TimedOut { after: timeout },
        Some(ProcessExit::Code(0)) => ProbeOutcome::Usable,
        Some(exit) => {
            let tail = watched
                .stderr
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .tail();
            ProbeOutcome::CannotImport {
                exit,
                stderr_tail: last_lines(&tail),
            }
        }
    }
}

/// Why an interpreter that the facts showed as present did not start.
///
/// The file was there a moment ago, so a missing entry is most likely the
/// program its `#!` line or its ELF header names, as with a Python built for
/// another system's loader on NixOS. "No such file" alone would contradict
/// the path printed beside it.
fn start_failure(error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        format!("{error}; its `#!` interpreter or program loader may be missing")
    } else {
        error.to_string()
    }
}

/// Outcome of a probe that an emergency stop did not allow.
fn refusal() -> ProbeOutcome {
    ProbeOutcome::NotExecutable {
        detail: "Europa is stopping".to_owned(),
    }
}

/// The last [`TAIL_LINES`] lines of `text`, without a trailing newline.
fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use europa_core::ProcessExit;
    use std::future::Future;
    use std::path::PathBuf;
    use std::time::Instant;
    use tempfile::TempDir;

    /// A probe timeout that no test waits out.
    const LONG: Duration = Duration::from_secs(30);

    /// A temporary directory holding an executable fake Python.
    fn fake(body: &str) -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = write(&dir, "python", format!("#!/bin/sh\n{body}\n").as_bytes());
        (dir, path)
    }

    /// An executable file in `dir`.
    fn write(dir: &TempDir, name: &str, content: &[u8]) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let path = dir.path().join(name);
        std::fs::write(&path, content).expect("writes");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    /// A sleeper that records its pid in `pid_file`.
    fn sleeper(pid_file: &Path) -> (TempDir, PathBuf) {
        fake(&format!(
            "echo $$ > '{}'; exec sleep 30",
            pid_file.display()
        ))
    }

    /// Probe again once when another test's `fork` still held the new script
    /// open for writing.
    async fn unbusy<F>(probe: impl Fn() -> F) -> ProbeOutcome
    where
        F: Future<Output = ProbeOutcome>,
    {
        let outcome = probe().await;
        match &outcome {
            ProbeOutcome::NotExecutable { detail } if detail.contains("Text file busy") => {
                probe().await
            }
            _ => outcome,
        }
    }

    async fn run(python: &Path, timeout: Duration, registry: &Registry) -> ProbeOutcome {
        unbusy(|| probe(python, timeout, registry)).await
    }

    /// The pid that a sleeper wrote, once all of it is there.
    fn written_pid(file: &Path) -> Option<i32> {
        std::fs::read_to_string(file).ok()?.trim().parse().ok()
    }

    /// Wait for the pid that a sleeper writes.
    async fn recorded_pid(file: &Path) -> i32 {
        let start = Instant::now();
        loop {
            if let Some(pid) = written_pid(file) {
                return pid;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no pid written");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait up to two seconds for `pid` to vanish.
    async fn vanishes(pid: i32) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            // SAFETY: signal 0 sends nothing and only probes.
            let probed = unsafe { libc::kill(pid, 0) };
            if probed != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    fn stopping() -> ProbeOutcome {
        ProbeOutcome::NotExecutable {
            detail: "Europa is stopping".to_owned(),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn accepts_a_clean_exit() {
        static REGISTRY: Registry = Registry::new();
        let (_dir, python) = fake("exit 0");
        assert_eq!(run(&python, LONG, &REGISTRY).await, ProbeOutcome::Usable);
        assert!(REGISTRY.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn keeps_the_last_five_lines_of_a_failure() {
        static REGISTRY: Registry = Registry::new();
        let (_dir, python) = fake("for i in 1 2 3 4 5 6 7; do echo line$i >&2; done; exit 1");
        assert_eq!(
            run(&python, LONG, &REGISTRY).await,
            ProbeOutcome::CannotImport {
                exit: ProcessExit::Code(1),
                stderr_tail: "line3\nline4\nline5\nline6\nline7".to_owned(),
            }
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ignores_standard_output() {
        static REGISTRY: Registry = Registry::new();
        let (_dir, python) = fake("echo out; echo err >&2; exit 1");
        let outcome = run(&python, LONG, &REGISTRY).await;
        let ProbeOutcome::CannotImport { stderr_tail, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(stderr_tail, "err");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn imports_from_the_root_directory_without_isolation() {
        static REGISTRY: Registry = Registry::new();
        let record = tempfile::NamedTempFile::new().expect("temp file");
        let (_dir, python) = fake(&format!(
            "printf '%s\\n' \"$PWD\" \"$@\" > '{}'",
            record.path().display()
        ));
        assert_eq!(run(&python, LONG, &REGISTRY).await, ProbeOutcome::Usable);
        assert_eq!(
            std::fs::read_to_string(record.path()).expect("reads"),
            "/\n-B\n-c\nimport sys; sys.path[:] = [p for p in sys.path if p != '']; import ipykernel\n"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_why_an_interpreter_did_not_start() {
        static REGISTRY: Registry = Registry::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let python = write(&dir, "python", b"#!/nonexistent-europa-interpreter\n");
        let outcome = run(&python, LONG, &REGISTRY).await;
        let ProbeOutcome::NotExecutable { detail } = outcome else {
            panic!("{outcome:?}");
        };
        assert!(
            detail.ends_with("; its `#!` interpreter or program loader may be missing"),
            "{detail}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn explains_a_file_that_is_no_program() {
        static REGISTRY: Registry = Registry::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let python = write(&dir, "python", b"\x7fXYZ");
        // Both platforms run a file without a `#!` line through `/bin/sh`,
        // whose complaint then explains the failure. On Linux the kernel
        // refuses the file and glibc's `execvp` retries it; the Linux-only
        // `pre_exec` hook makes Rust use that call rather than
        // `posix_spawnp`. macOS starts the child with `posix_spawnp`, which
        // retries the file itself.
        let outcome = run(&python, LONG, &REGISTRY).await;
        let ProbeOutcome::CannotImport { stderr_tail, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert!(!stderr_tail.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stops_a_probe_that_runs_too_long() {
        static REGISTRY: Registry = Registry::new();
        let record = tempfile::tempdir().expect("temp dir");
        let pid_file = record.path().join("pid");
        let (_dir, python) = sleeper(&pid_file);
        let limit = Duration::from_millis(500);
        let start = Instant::now();
        let outcome = run(&python, limit, &REGISTRY).await;
        assert!(start.elapsed() < Duration::from_millis(1500));
        assert_eq!(outcome, ProbeOutcome::TimedOut { after: limit });
        assert!(pid_file.exists(), "stopped before it wrote its pid");
        let pid = recorded_pid(&pid_file).await;
        assert!(vanishes(pid).await, "process {pid} survives");
        assert!(REGISTRY.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stops_the_child_when_the_probe_is_dropped() {
        static REGISTRY: Registry = Registry::new();
        let record = tempfile::tempdir().expect("temp dir");
        let pid_file = record.path().join("pid");
        let (_dir, python) = sleeper(&pid_file);
        let task = tokio::spawn(async move { run(&python, LONG, &REGISTRY).await });
        let pid = recorded_pid(&pid_file).await;
        task.abort();
        assert!(task.await.expect_err("aborted").is_cancelled());
        assert!(vanishes(pid).await, "process {pid} survives");
        assert!(REGISTRY.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn starts_nothing_after_an_emergency_stop() {
        static REGISTRY: Registry = Registry::new();
        let record = tempfile::tempdir().expect("temp dir");
        let pid_file = record.path().join("pid");
        let (_dir, python) = sleeper(&pid_file);
        let task = tokio::spawn(async move { run(&python, LONG, &REGISTRY).await });
        let pid = recorded_pid(&pid_file).await;
        // A stop before the listing would be the case of the next test.
        let start = Instant::now();
        while REGISTRY.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(5), "never listed");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        REGISTRY.kill_all();
        let outcome = task.await.expect("probe task");
        assert!(
            matches!(
                outcome,
                ProbeOutcome::CannotImport {
                    exit: ProcessExit::Signal(9),
                    ..
                }
            ),
            "{outcome:?}"
        );
        assert!(vanishes(pid).await, "process {pid} survives");

        // Starting this one would fail with its own reason, so only a check
        // before the start gives the reason of the stop.
        let missing = Path::new("/nonexistent-europa-python");
        assert_eq!(run(missing, LONG, &REGISTRY).await, stopping());
        assert!(REGISTRY.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stops_a_child_that_the_emergency_stop_missed() {
        static REGISTRY: Registry = Registry::new();
        let record = tempfile::tempdir().expect("temp dir");
        let pid_file = record.path().join("pid");
        let (_dir, python) = sleeper(&pid_file);
        let limit = Duration::from_secs(5);
        let start = Instant::now();
        let outcome = unbusy(|| {
            probe_with(&python, limit, &REGISTRY, || {
                // Once the pid is written, the child is surely running.
                while written_pid(&pid_file).is_none() {
                    assert!(start.elapsed() < limit, "no pid written");
                    std::thread::sleep(Duration::from_millis(20));
                }
                REGISTRY.kill_all();
            })
        })
        .await;
        assert!(start.elapsed() < limit);
        assert_eq!(outcome, stopping());
        let pid = recorded_pid(&pid_file).await;
        assert!(vanishes(pid).await, "process {pid} survives");
        assert!(REGISTRY.is_empty());
    }
}

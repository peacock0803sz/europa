//! The one line notices of the session: their words, and when each goes. The
//! words of its questions are here too, which take the same line and stay until
//! they are answered.

/// What a notice is about, which says when it goes away by itself. Every notice
/// goes at the next key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    /// Anything that only the next key takes away.
    Plain,
    /// An interrupt that was asked for: it was sent, its result is awaited, or
    /// the cell still runs.
    Interrupt,
    /// The start of a kernel: one still starts, or the one that runs was
    /// restarted.
    Start,
    /// The kernel does not answer.
    Silent,
    /// The notebook is being saved.
    Save,
}

/// One line to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    /// The line, without the leading `! `.
    pub(crate) text: String,
    /// What it is about.
    pub(crate) kind: NoticeKind,
    /// Queued cells that an interrupt or a failure cancelled, which the notices
    /// that take its place keep telling until the next key.
    pub(crate) cancelled: usize,
}

impl Notice {
    /// A notice that only the next key takes away, about no cancelled cell.
    pub(crate) fn plain(text: impl Into<String>) -> Notice {
        Notice {
            text: text.into(),
            kind: NoticeKind::Plain,
            cancelled: 0,
        }
    }
}

/// A run or a restart was asked for in a notebook of another language.
pub(crate) const PYTHON_ONLY: &str = "Europa runs Python notebooks only.";
/// An interrupt was asked for.
pub(crate) const INTERRUPT_SENT: &str = "Interrupt sent.";
/// The kernel went idle, and the reply of the interrupted run is awaited.
pub(crate) const WAITING: &str = "Waiting for the result of the cell.";
/// That reply never came.
pub(crate) const NO_RESULT: &str = "The kernel ended the cell without a result.";
/// An interrupted cell runs on after a while.
pub(crate) const STILL_RUNNING: &str =
    "Still running. Ctrl-C interrupts again, 00 restarts the kernel.";
/// The kernel does not answer its heartbeat.
pub(crate) const NOT_RESPONDING: &str = "The kernel is not responding. 00 restarts it.";
/// An interrupt was asked for while nothing runs.
pub(crate) const NOTHING_RUNS: &str = "No cell is running. Press q to quit.";
/// A restart was asked for while a kernel already starts.
pub(crate) const STILL_STARTING: &str = "The kernel is still starting. Ctrl-C stops it.";
/// An interrupt gave up a kernel that was starting.
pub(crate) const STOPPED: &str = "Stopped starting the kernel.";
/// A restart ended.
pub(crate) const RESTARTED: &str = "The kernel restarted, and its variables are gone.";
/// A save ended.
pub(crate) const SAVED: &str = "Saved.";
/// A save was asked for with every result in the file.
pub(crate) const NOTHING_TO_SAVE: &str = "No changes to save.";
/// A save was asked for during another one.
pub(crate) const STILL_SAVING: &str = "Still saving.";
/// The program ends after a save.
pub(crate) const QUITTING: &str = "Quitting once the save ends. Press q to choose again.";
/// The file was read again.
pub(crate) const RELOADED: &str = "Reloaded the file.";

/// The question when another program changed the file that is to be written.
pub(crate) const CHANGED: &str = "Changed on disk: o overwrite, l reload, Esc cancel";
/// The same with results that reading the file would lose.
pub(crate) const CHANGED_UNSAVED: &str =
    "Changed on disk: o overwrite, l reload (drops unsaved results), Esc cancel";
/// The same after reading it was refused, for as long as cells run.
pub(crate) const REFUSED: &str =
    "No reload while cells run: wait or press Ctrl-C. o overwrite, Esc cancel";
/// The same while the file is read.
pub(crate) const READING: &str = "Reading the file. Esc cancel";
/// The question when that file is gone.
pub(crate) const GONE: &str = "The file is gone: o write it again, Esc cancel";
/// The question when ending would lose results.
pub(crate) const UNSAVED_RESULTS: &str =
    "Unsaved results: s save and quit, d discard and quit, Esc go back";

/// The words for `count` cells that were taken off the queue.
pub(crate) fn not_run(count: usize) -> String {
    format!("{count} queued cell(s) not run.")
}

/// The cells that the notice tells were cancelled.
fn carried(notice: &Option<Notice>) -> usize {
    notice.as_ref().map_or(0, |shown| shown.cancelled)
}

/// Put a notice of `kind` saying `words` in place of the one shown, which goes
/// on telling how many cells were cancelled, `more` of them included.
pub(crate) fn tell(notice: &mut Option<Notice>, kind: NoticeKind, words: &str, more: usize) {
    let cancelled = carried(notice) + more;
    let text = if cancelled > 0 {
        format!("{words} {}", not_run(cancelled))
    } else {
        words.to_owned()
    };
    *notice = Some(Notice {
        text,
        kind,
        cancelled,
    });
}

/// Like [`tell`] for `words` of unknown length, which the count goes before so
/// that it is not cut off.
pub(crate) fn tell_unbounded(notice: &mut Option<Notice>, words: &str) {
    let cancelled = carried(notice);
    let text = if cancelled > 0 {
        format!("{} {words}", not_run(cancelled))
    } else {
        words.to_owned()
    };
    *notice = Some(Notice {
        text,
        kind: NoticeKind::Plain,
        cancelled,
    });
}

/// Like [`tell`] for `words` that leave no room for the count on 80 columns.
/// The count shows again once the notice is tidied.
pub(crate) fn tell_uncounted(notice: &mut Option<Notice>, kind: NoticeKind, words: &str) {
    *notice = Some(Notice {
        text: words.to_owned(),
        kind,
        cancelled: carried(notice),
    });
}

/// Take away a notice of `kind`, which no longer holds, leaving only the count
/// of the cancelled cells.
pub(crate) fn tidy(notice: &mut Option<Notice>, kind: NoticeKind) {
    let Some(shown) = notice.as_ref().filter(|shown| shown.kind == kind) else {
        return;
    };
    let cancelled = shown.cancelled;
    *notice = (cancelled > 0).then(|| Notice {
        cancelled,
        ..Notice::plain(not_run(cancelled))
    });
}

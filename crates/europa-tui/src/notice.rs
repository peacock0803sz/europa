//! The one line notices of the session: their words, and when each goes.

/// What a notice is about, which says when it goes away by itself. Every notice
/// goes at the next key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    /// Anything that only the next key takes away.
    Plain,
    /// An interrupt that was asked for: it was sent, its result is awaited, or
    /// the cell still runs.
    Interrupt,
}

/// One line to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    /// The line, without the leading `! `.
    pub(crate) text: String,
    /// What it is about.
    pub(crate) kind: NoticeKind,
    /// Queued cells that an interrupt cancelled, which the notices that take
    /// its place keep telling until the next key.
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

/// The words for `count` cells that an interrupt took off the queue.
pub(crate) fn not_run(count: usize) -> String {
    format!("{count} queued cell(s) not run.")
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

//! A text shown in place of the cells, wrapped to the terminal and scrolled.

use std::num::NonZeroU16;

use europa_core::{RenderOptions, SourceLanguage, StyledLine};

/// A message that needs the whole screen to be read.
pub(crate) struct Message {
    /// The text as it was given.
    pub(crate) text: String,
    /// The text wrapped to the current width.
    pub(crate) lines: Vec<StyledLine>,
    /// Line shown at the top, never past the point where the last line is at
    /// the bottom of the screen.
    pub(crate) top: usize,
}

impl Message {
    /// Wrap `text` for a terminal of `columns` by `rows`. The message takes
    /// `rows - 1` lines, above the status line.
    pub(crate) fn new(text: String, columns: u16, rows: u16) -> Message {
        let mut message = Message {
            text,
            lines: Vec::new(),
            top: 0,
        };
        message.resize(columns, rows);
        message
    }

    /// Wrap the text again for a terminal of `columns` by `rows`, keeping the
    /// top in range.
    pub(crate) fn resize(&mut self, columns: u16, rows: u16) {
        let width = NonZeroU16::new(columns.max(1)).expect("non-zero");
        // Rendering as plain source wraps the lines and turns control
        // characters into pictures, so that none of them reaches the terminal.
        self.lines = europa_render::render_source(
            &self.text,
            SourceLanguage::Plain,
            &RenderOptions::new(width),
        );
        self.top = self.top.min(self.last_top(rows));
    }

    /// Move one line down, or up when `down` is false, on a terminal of `rows`
    /// lines.
    pub(crate) fn scroll(&mut self, down: bool, rows: u16) {
        self.top = if down {
            (self.top + 1).min(self.last_top(rows))
        } else {
            self.top.saturating_sub(1)
        };
    }

    /// The top that puts the last line at the bottom of the screen.
    fn last_top(&self, rows: u16) -> usize {
        match usize::from(rows.saturating_sub(1)) {
            0 => 0,
            viewport => self.lines.len().saturating_sub(viewport),
        }
    }
}

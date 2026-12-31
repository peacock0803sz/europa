//! Wrapping of a logical line at the width of the area to draw in.
//!
//! Widths come from the same Unicode tables that ratatui uses to place text,
//! so a line that fits here also fits on the screen it is drawn on.

use std::num::NonZeroU16;

use europa_core::{Style, StyledSpan};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::ansi::Visible;

/// Columns between tab stops.
const TAB_STOP: usize = 8;

/// Break one logical line into display lines at most `width` columns wide.
///
/// A line is broken where the width is reached, even inside a word. A grapheme
/// cluster that does not fit in the columns that are left goes to the next
/// line, so a wide character or a base with its combining marks is never
/// split. A cluster wider than the whole width stays whole on a line of its
/// own. A logical line with no characters gives one empty display line.
pub(crate) fn wrap(runs: &[StyledSpan], width: NonZeroU16) -> Vec<Vec<StyledSpan>> {
    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
    let mut lines = Lines::new(width);
    // Tabs are counted from the start of the logical line and not of the
    // display line, so that where a tab ends does not depend on the width.
    let mut column = 0;
    let mut run = 0;
    let mut run_end = runs.first().map_or(0, |first| first.text.len());
    for (start, cluster) in text.grapheme_indices(true) {
        // A cluster can reach over the end of a run, and then it keeps the
        // style it began with.
        while start >= run_end {
            run += 1;
            run_end += runs[run].text.len();
        }
        let style = runs[run].style;
        if cluster == "\t" {
            let spaces = TAB_STOP - column % TAB_STOP;
            for _ in 0..spaces {
                lines.put(" ", 1, style);
            }
            column += spaces;
        } else {
            let columns = UnicodeWidthStr::width(cluster);
            lines.put(cluster, columns, style);
            column += columns;
        }
    }
    lines.finish()
}

/// The number of display lines that [`wrap`] breaks a logical line into, found
/// by reading it to its end without building them.
///
/// `None` when one of the characters is not known to be a cluster of its own.
/// It may join the ones beside it, which only the segmentation in [`wrap`]
/// tells.
pub(crate) fn count(line: &mut Visible<'_>, width: NonZeroU16) -> Option<usize> {
    let mut room = Room::new(width);
    let mut lines = 1;
    let mut column = 0;
    while let Some((c, _)) = line.next() {
        let columns = match c {
            // Most text is ASCII, of which a whole stretch takes one step.
            ' '..='~' => {
                let ascii = 1 + line.skip_ascii();
                lines += room.take_each(ascii);
                ascii
            }
            '\t' => {
                let spaces = TAB_STOP - column % TAB_STOP;
                lines += room.take_each(spaces);
                spaces
            }
            c => {
                let columns = columns_alone(c)?;
                lines += usize::from(room.take(columns));
                columns
            }
        };
        column += columns;
    }
    Some(lines)
}

/// The columns of a character that is a cluster of its own between any others
/// that have an answer here, or `None` for one that may not be.
///
/// These are the characters that long outputs are mostly made of, not all that
/// never combine. A test checks each of them against the segmentation.
fn columns_alone(c: char) -> Option<usize> {
    match c {
        ' '..='~' => Some(1),
        // Kana, ideographs and Hangul syllables, whose width needs no lookup.
        '\u{3041}'..='\u{3096}'
        | '\u{309b}'..='\u{30ff}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7a3}' => Some(2),
        // East Asian punctuation, and forms of full and half width.
        '\u{3000}'..='\u{3029}'
        | '\u{3030}'..='\u{303f}'
        | '\u{ff01}'..='\u{ff9d}'
        | '\u{ffe0}'..='\u{ffe6}' => UnicodeWidthChar::width(c),
        // Latin, Greek and Cyrillic.
        '\u{a1}'..='\u{ac}'
        | '\u{ae}'..='\u{2ff}'
        | '\u{370}'..='\u{482}'
        | '\u{48a}'..='\u{52f}' => UnicodeWidthChar::width(c),
        // Punctuation, arrows, mathematics, boxes, blocks and symbols.
        '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}' | '\u{2190}'..='\u{27bf}' => {
            UnicodeWidthChar::width(c)
        }
        // Emoji, without the skin tones, which join the one before them.
        '\u{1f300}'..='\u{1f3fa}' | '\u{1f400}'..='\u{1faff}' => UnicodeWidthChar::width(c),
        _ => None,
    }
}

/// The beginning of `text` that fits in `width` columns, cut between grapheme
/// clusters.
pub(crate) fn cut(text: &str, width: NonZeroU16) -> String {
    let mut used = 0;
    let mut kept = String::new();
    for cluster in text.graphemes(true) {
        used += UnicodeWidthStr::width(cluster);
        if used > usize::from(width.get()) {
            break;
        }
        kept.push_str(cluster);
    }
    kept
}

/// The columns of the display line being filled.
struct Room {
    width: usize,
    used: usize,
}

impl Room {
    fn new(width: NonZeroU16) -> Self {
        Self {
            width: usize::from(width.get()),
            used: 0,
        }
    }

    /// Take `columns` columns for a cluster, and return whether it starts a new
    /// display line because it does not fit on the current one.
    fn take(&mut self, columns: usize) -> bool {
        // A cluster of no width never starts a line, and any cluster is placed
        // on an empty line however wide it is, or it would never be placed.
        let starts_line = columns > 0 && self.used > 0 && self.used + columns > self.width;
        if starts_line {
            self.used = 0;
        }
        self.used += columns;
        starts_line
    }

    /// Take `count` clusters of one column each, and return how many display
    /// lines they start.
    fn take_each(&mut self, count: usize) -> usize {
        let free = self.width.saturating_sub(self.used);
        if count <= free {
            self.used += count;
            return 0;
        }
        let rest = count - free;
        let lines = rest.div_ceil(self.width);
        self.used = rest - (lines - 1) * self.width;
        lines
    }
}

struct Lines {
    room: Room,
    done: Vec<Vec<StyledSpan>>,
    line: Vec<StyledSpan>,
}

impl Lines {
    fn new(width: NonZeroU16) -> Self {
        Self {
            room: Room::new(width),
            done: Vec::new(),
            line: Vec::new(),
        }
    }

    /// Add a cluster that takes `columns` columns to the current line, or to
    /// a new one when it does not fit.
    fn put(&mut self, cluster: &str, columns: usize, style: Style) {
        if self.room.take(columns) {
            self.done.push(std::mem::take(&mut self.line));
        }
        match self.line.last_mut() {
            Some(last) if last.style == style => last.text.push_str(cluster),
            _ => self.line.push(StyledSpan {
                text: cluster.to_owned(),
                style,
            }),
        }
    }

    fn finish(mut self) -> Vec<Vec<StyledSpan>> {
        // A line that is exactly full starts no new line until a cluster
        // comes that needs one.
        if !self.line.is_empty() || self.done.is_empty() {
            self.done.push(self.line);
        }
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ansi::parse_line;

    #[test]
    fn characters_counted_alone_join_with_nothing() {
        let mut checked = 0;
        for c in '\0'..=char::MAX {
            let Some(columns) = columns_alone(c) else {
                continue;
            };
            checked += 1;
            assert_eq!(UnicodeWidthStr::width(c.to_string().as_str()), columns);
            for pair in [[c, 'a'], ['a', c], [c, c]] {
                let pair: String = pair.iter().collect();
                assert_eq!(pair.graphemes(true).count(), 2, "{pair:?}");
            }
        }
        assert!(checked > 40_000, "{checked}");
    }

    #[test]
    fn counting_agrees_with_wrapping() {
        // The last two take no columns.
        let alphabet = [
            "a",
            "\u{3042}",
            "\t",
            "\u{e9}",
            "\u{1f680}",
            "\u{8}",
            "\u{1b}[1m",
        ];
        let mut lines = vec![String::new()];
        for _ in 0..=4 {
            for line in &lines {
                let runs = parse_line(line, &mut Style::default());
                for width in 1..=10 {
                    let width = NonZeroU16::new(width).expect("non-zero");
                    let built = wrap(&runs, width).len();
                    let counted = count(&mut Visible::new(line, Style::default()), width);
                    assert_eq!(counted, Some(built), "{line:?} {width}");
                }
            }
            let longer = |line: &String| alphabet.map(|next| format!("{line}{next}"));
            lines = lines.iter().flat_map(longer).collect();
        }
    }

    #[test]
    fn characters_that_can_join_are_not_counted() {
        let width = NonZeroU16::new(80).expect("non-zero");
        for line in [
            "e\u{301}",
            "\u{304b}\u{3099}",
            "\u{2764}\u{fe0f}",
            "\u{1f468}\u{200d}\u{1f469}",
            "\u{1f44b}\u{1f3fd}",
            "\u{1f1ef}\u{1f1f5}",
        ] {
            let counted = count(&mut Visible::new(line, Style::default()), width);
            assert_eq!(counted, None, "{line:?}");
        }
    }
}

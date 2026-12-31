//! Escape sequences and control characters in the text of an output.
//!
//! The text comes from a kernel or a notebook file, so it can hold any escape
//! sequence. Only SGR, which sets colors and attributes, is kept. Every other
//! escape sequence and control character is dropped, so that nothing in the
//! result can change the state of the terminal it is drawn on.

use std::str::Chars;

use europa_core::{Color, Style, StyledSpan};

/// The text that is still to be read.
struct Input<'a>(Chars<'a>);

impl<'a> Input<'a> {
    fn new(text: &'a str) -> Self {
        Self(text.chars())
    }

    fn peek(&self) -> Option<char> {
        self.0.clone().next()
    }

    fn next(&mut self) -> Option<char> {
        self.0.next()
    }

    /// Take the text before the first byte that `keep` turns down.
    ///
    /// Reading bytes and copying nothing keeps long outputs quick. `keep` must
    /// give one answer for all bytes beyond ASCII, or a character could be cut.
    fn take_while(&mut self, keep: impl Fn(u8) -> bool) -> &'a str {
        let text = self.0.as_str();
        let end = text.bytes().position(|byte| !keep(byte));
        let (taken, rest) = text.split_at(end.unwrap_or(text.len()));
        self.0 = rest.chars();
        taken
    }

    /// Go past `end` if it comes next, and return whether it did.
    fn take(&mut self, end: &str) -> bool {
        let rest = self.0.as_str().strip_prefix(end);
        if let Some(rest) = rest {
            self.0 = rest.chars();
        }
        rest.is_some()
    }
}

/// Keep only the visible characters of `text`, dropping escape sequences.
///
/// Characters from Markdown and HTML keep the styling their converter gives
/// them, so even SGR sequences are dropped rather than read as styling.
/// Newlines and tabs are kept and every other control character is dropped.
pub(crate) fn strip(text: &str) -> String {
    let mut kept = String::new();
    let mut input = Input::new(text);
    while let Some(c) = input.next() {
        match c {
            '\u{1b}' => {
                let mut ignored = Style::default();
                escape(&mut input, &mut ignored);
            }
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => kept.push(c),
        }
    }
    kept
}

/// Split `body` at its newlines into logical lines, each as runs of one style.
///
/// The style starts plain and carries over from one line to the next. A line
/// that ends in a newline is returned even when it is empty. The text after
/// the last newline is returned only when a character is left in it, so a body
/// that ends in a newline or in an escape sequence adds no empty line.
pub(crate) fn parse(body: &str) -> Vec<Vec<StyledSpan>> {
    let mut lines = Vec::new();
    let mut style = Style::default();
    // No escape sequence reaches past a newline, so each line can be read on
    // its own once the style is carried over.
    for line in body.split_inclusive('\n') {
        let (line, ended) = match line.strip_suffix('\n') {
            Some(line) => (line, true),
            None => (line, false),
        };
        let runs = parse_line(line, &mut style);
        if ended || !runs.is_empty() {
            lines.push(runs);
        }
    }
    lines
}

/// Read one line without a newline as runs of one style, starting with
/// `style` and leaving in it the style the line ends in.
pub(crate) fn parse_line(line: &str, style: &mut Style) -> Vec<StyledSpan> {
    let mut runs: Vec<StyledSpan> = Vec::new();
    let mut visible = Visible::new(line, *style);
    for (c, style) in visible.by_ref() {
        push(&mut runs, c, style);
    }
    *style = visible.style;
    runs
}

/// The visible characters of one line without a newline, each with its style.
pub(crate) struct Visible<'a> {
    input: Input<'a>,
    /// The style after the characters read so far. Once all are read, it is
    /// the one the line ends in.
    pub(crate) style: Style,
}

impl<'a> Visible<'a> {
    /// Read `line`, which starts in `style`.
    pub(crate) fn new(line: &'a str, style: Style) -> Self {
        Self {
            input: Input::new(line),
            style,
        }
    }

    /// Step over the printable ASCII that comes next, returning how many
    /// characters that is.
    pub(crate) fn skip_ascii(&mut self) -> usize {
        self.input
            .take_while(|byte| matches!(byte, b' '..=b'~'))
            .len()
    }
}

impl Iterator for Visible<'_> {
    type Item = (char, Style);

    // `wrap::count` goes through the hidden lines of a long output with this.
    #[inline]
    fn next(&mut self) -> Option<(char, Style)> {
        loop {
            match self.input.next()? {
                '\u{1b}' => escape(&mut self.input, &mut self.style),
                // C1 controls such as U+009B are dropped like the other
                // controls instead of starting a sequence: UTF-8 terminals
                // mostly ignore them and kernels do not send them.
                c if c.is_control() && c != '\t' => {}
                c => return Some((c, self.style)),
            }
        }
    }
}

fn push(runs: &mut Vec<StyledSpan>, c: char, style: Style) {
    match runs.last_mut() {
        Some(last) if last.style == style => last.text.push(c),
        _ => runs.push(StyledSpan {
            text: c.to_string(),
            style,
        }),
    }
}

/// Read the rest of an escape sequence, after its ESC.
fn escape(input: &mut Input<'_>, style: &mut Style) {
    match input.peek() {
        Some('[') => {
            input.next();
            csi(input, style);
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            input.next();
            skip_string(input);
        }
        // Any other sequence is intermediate characters and a final one.
        Some(' '..='~') => {
            input.take_while(|byte| matches!(byte, b' '..=b'/'));
            if let Some('0'..='~') = input.peek() {
                input.next();
            }
        }
        // The ESC stands alone, and what follows is ordinary text.
        _ => {}
    }
}

/// Read a control sequence, after `ESC [`, and apply it if it is SGR.
fn csi(input: &mut Input<'_>, style: &mut Style) {
    let params = input.take_while(|byte| matches!(byte, b' '..=b'?'));
    // Another character is not part of the sequence, so the sequence ends here
    // and the character is read as the text or sequence it is.
    let Some('@'..='~') = input.peek() else {
        return;
    };
    // `<`, `=`, `>` and `?` mark a private sequence and an intermediate
    // character another one, neither of which is SGR.
    if input.next() == Some('m') && params.bytes().all(|byte| matches!(byte, b'0'..=b';')) {
        sgr(params, style);
    }
}

/// Skip a string sequence, after `ESC ]` or the like, up to BEL or `ESC \`.
///
/// A terminal would go on past a newline, but a sequence that never ends
/// would then swallow the rest of the output, so a newline ends it, and so
/// does an ESC that does not start `ESC \`. A sequence that is well formed
/// holds neither, so it is read as a terminal reads it.
fn skip_string(input: &mut Input<'_>) {
    input.take_while(|byte| !matches!(byte, b'\x07' | b'\n' | b'\x1b'));
    let _ = input.take("\u{7}") || input.take("\u{1b}\\");
}

/// Apply the arguments of an SGR sequence, separated by `;`.
fn sgr(params: &str, style: &mut Style) {
    // An empty argument is 0. One that holds ':' or is too large for a byte
    // does not parse, and only that argument is skipped.
    let mut args = params.split(';').map(|arg| match arg {
        "" => Some(0),
        _ => arg.parse::<u8>().ok(),
    });
    while let Some(arg) = args.next() {
        match arg {
            Some(0) => *style = Style::default(),
            Some(1) => style.bold = true,
            Some(2) => style.dim = true,
            Some(3) => style.italic = true,
            Some(4) => style.underline = true,
            Some(7) => style.reverse = true,
            Some(9) => style.strikethrough = true,
            Some(22) => {
                style.bold = false;
                style.dim = false;
            }
            Some(23) => style.italic = false,
            Some(24) => style.underline = false,
            Some(27) => style.reverse = false,
            Some(29) => style.strikethrough = false,
            Some(n @ 30..=37) => style.fg = Some(Color::Indexed(n - 30)),
            Some(n @ 90..=97) => style.fg = Some(Color::Indexed(n - 90 + 8)),
            Some(n @ 40..=47) => style.bg = Some(Color::Indexed(n - 40)),
            Some(n @ 100..=107) => style.bg = Some(Color::Indexed(n - 100 + 8)),
            Some(38) => style.fg = extended(&mut args).or(style.fg),
            Some(48) => style.bg = extended(&mut args).or(style.bg),
            // The color of underlines has no place in a style, but its
            // arguments must be read so that they are not taken for numbers.
            Some(58) => {
                let _ = extended(&mut args);
            }
            Some(39) => style.fg = None,
            Some(49) => style.bg = None,
            _ => {}
        }
    }
}

/// Read the color after 38, 48 or 58: `5;n` or `2;r;g;b`.
///
/// A color that is incomplete or does not fit in a byte is `None`. If what
/// follows is neither form, the rest of the arguments cannot be told from
/// ordinary numbers, so they are skipped.
fn extended(args: &mut impl Iterator<Item = Option<u8>>) -> Option<Color> {
    match args.next()? {
        Some(5) => args.next()?.map(Color::Indexed),
        Some(2) => {
            let (r, g, b) = (args.next()?, args.next()?, args.next()?);
            Some(Color::Rgb(r?, g?, b?))
        }
        _ => {
            args.for_each(drop);
            None
        }
    }
}

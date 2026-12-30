//! Frame drawing of the viewer.

use std::num::NonZeroU16;
use std::path::Path;

use europa_core::{Notebook, PythonSource, SourceLanguage};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use crate::image_view::{ImageRenderer, Placement};
use crate::message::Message;
use crate::viewer::Viewer;

/// File name for the status line, without control characters.
pub(crate) fn status_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|part| part.to_string_lossy().into_owned())
        .unwrap_or_default();
    let width = NonZeroU16::new(u16::MAX).expect("non-zero");
    let options = europa_core::RenderOptions::new(width);
    let lines = europa_render::render_source(&name, SourceLanguage::Plain, &options);
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push('\u{240a}');
        }
        for span in &line.spans {
            out.push_str(&span.text);
        }
    }
    if name.is_empty() {
        return out;
    }
    if lines.is_empty() {
        return String::new();
    }
    out
}

/// What a frame is drawn from.
pub(crate) struct Screen<'a> {
    /// Position of the viewport and the rendered cells.
    pub(crate) viewer: &'a Viewer,
    /// Notebook that the pixels of images are decoded from again.
    pub(crate) notebook: &'a Notebook,
    /// State of the kernel, as the status line words it.
    pub(crate) kernel: &'a str,
    /// Where the Python of the kernel came from, once one has been found.
    pub(crate) source: Option<&'a PythonSource>,
    /// A one line notice, without the `! ` the frame puts before it.
    pub(crate) notice: Option<&'a str>,
    /// A message shown in place of the cells and the notice.
    pub(crate) message: Option<&'a Message>,
}

/// Draw the visible cells, or the message in their place, and the status line.
///
/// Returns where the images went, which is nowhere while a message is shown.
pub(crate) fn view(
    screen: &Screen<'_>,
    buf: &mut Buffer,
    renderer: &mut ImageRenderer,
) -> Vec<Placement> {
    let viewer = screen.viewer;
    // A terminal that has shrunk hands over a smaller buffer before its resize
    // event arrives, when output redraws the screen in between, and writing
    // outside a buffer panics.
    let columns = viewer.columns.min(buf.area.width);
    let rows = viewer.rows.min(buf.area.height);
    if rows == 0 || columns == 0 {
        return Vec::new();
    }
    let height = rows - 1;
    let placements = if let Some(message) = screen.message {
        draw_message(message, Rect::new(0, 0, columns, height), buf);
        Vec::new()
    } else {
        // A notice takes the line above the status line. Only the cells that
        // are drawn lose it: the position and what is visible stay as they are.
        let notice = screen.notice.filter(|_| height > 0);
        let cells = height - u16::from(notice.is_some());
        let placements = draw_cells(screen, Rect::new(0, 0, columns, cells), buf, renderer);
        if let Some(notice) = notice {
            draw_notice_line(notice, Rect::new(0, height - 1, columns, 1), buf);
        }
        placements
    };
    draw_status(screen, Rect::new(0, rows - 1, columns, 1), buf);
    placements
}

/// Draw the lines of `message` from its top into `area`.
fn draw_message(message: &Message, area: Rect, buf: &mut Buffer) {
    for (row, line) in (0..area.height).zip(message.lines.iter().skip(message.top)) {
        crate::cell_view::draw_line(buf, Rect::new(area.x, area.y + row, area.width, 1), line);
    }
}

/// Draw `! ` and the first line of `notice` into `line`, in bold.
fn draw_notice_line(notice: &str, line: Rect, buf: &mut Buffer) {
    let width = NonZeroU16::new(line.width.max(1)).expect("non-zero");
    // Rendered like a message, so that control characters become pictures, and
    // a notice wider than the line or with newlines is cut to its first line.
    let lines = europa_render::render_source(
        &format!("! {notice}"),
        SourceLanguage::Plain,
        &europa_core::RenderOptions::new(width),
    );
    if let Some(mut first) = lines.into_iter().next() {
        for span in &mut first.spans {
            span.style.bold = true;
        }
        crate::cell_view::draw_line(buf, line, &first);
    }
}

/// Draw the visible cells of the notebook into `area`, and mark the selected
/// one.
fn draw_cells(
    screen: &Screen<'_>,
    area: Rect,
    buf: &mut Buffer,
    renderer: &mut ImageRenderer,
) -> Vec<Placement> {
    let Screen {
        viewer, notebook, ..
    } = *screen;
    let height = area.height;
    let columns = area.width;
    let mut placements = Vec::new();
    let mut used: u16 = 0;
    let mut ordered: Vec<usize> = viewer.visible.keys().copied().collect();
    ordered.sort_unstable();
    for (order, index) in ordered.iter().enumerate() {
        let Some(cell) = viewer.visible.get(index).map(|shown| &shown.cell) else {
            continue;
        };
        let scroll = if order == 0 { viewer.position.row } else { 0 };
        let remaining = height.saturating_sub(used);
        if remaining == 0 {
            break;
        }
        let cell_lines = cell.lines.len();
        let shown = (cell_lines.saturating_sub(scroll) as u16).min(remaining);
        if shown == 0 {
            continue;
        }
        let area = Rect::new(0, used, columns, shown);
        let outputs: &[europa_core::Output] = match notebook.cells.get(*index) {
            Some(europa_core::Cell::Code(code)) => &code.outputs,
            _ => &[],
        };
        placements.extend(crate::cell_view::visible_placements(area, cell, scroll));
        crate::cell_view::draw_cell(buf, area, cell, outputs, scroll, renderer);
        // The mark goes over the border line when the frame is drawn, so that
        // moving the selection draws no cell again.
        if *index == viewer.selected && scroll == 0 {
            buf.set_stringn(area.x, area.y, ">>", usize::from(area.width), Style::new());
        }
        used += shown;
    }
    if viewer.cell_count == 0 && height >= 1 {
        let style = Style::new().add_modifier(Modifier::DIM);
        buf.set_stringn(0, 0, "[no cells]", usize::from(columns), style);
    }
    placements
}

/// Columns kept blank between the file name and the text on the right.
const STATUS_GAP: usize = 2;

/// Draw the status line into `line`, which is one row tall.
///
/// The right end holds the state of the kernel with the source of its Python,
/// the selected cell and the range of visible cells, and the file name takes
/// the columns before them, or the way out of a message and the lines of it on
/// screen. When the right text does not fit, the source goes first and then
/// the text is cut at its right end, so that the state of the kernel stays.
fn draw_status(screen: &Screen<'_>, line: Rect, buf: &mut Buffer) {
    let viewer = screen.viewer;
    let count = viewer.cell_count;
    let range = match viewer.visible_range() {
        None => format!("/{count}"),
        Some((first, last)) if first == last => format!("{}/{count}", first + 1),
        Some((first, last)) => format!("{}-{}/{}", first + 1, last + 1, count),
    };
    let cell = if count > 0 {
        format!("  cell {}", viewer.selected + 1)
    } else {
        String::new()
    };
    let right = |source: Option<&PythonSource>| match source {
        Some(source) => format!("{} ({source}){cell}  {range}", screen.kernel),
        None => format!("{}{cell}  {range}", screen.kernel),
    };
    // Columns and not characters are counted, since a wide character takes
    // two of them.
    let width = usize::from(line.width);
    let mut text = right(screen.source);
    if Span::raw(text.as_str()).width() > width {
        text = right(None);
    }
    let text_width = Span::raw(text.as_str()).width().min(width);
    let name_width = (width - text_width).saturating_sub(STATUS_GAP);
    let style = Style::new().add_modifier(Modifier::REVERSED);
    buf.set_stringn(line.x, line.y, " ".repeat(width), width, style);
    // The text fits in `line`, so the offset fits in a `u16`.
    let start = line.x + (width - text_width) as u16;
    buf.set_stringn(start, line.y, &text, text_width, style);
    // The message, if one is shown, takes the lines above the status line.
    let left = match screen.message {
        Some(message) => message_hint(message, usize::from(line.y)),
        None => viewer.file_name.clone(),
    };
    buf.set_stringn(line.x, line.y, &left, name_width, style);
}

/// The keys of a message and the lines of it shown in `viewport` lines.
fn message_hint(message: &Message, viewport: usize) -> String {
    let total = message.lines.len();
    let first = message.top + 1;
    let last = (message.top + viewport).min(total);
    let range = if last < first {
        format!("/{total}")
    } else {
        format!("{first}-{last}/{total}")
    };
    format!("q close  j/k scroll  {range}")
}

//! Frame drawing of the viewer.

use std::num::NonZeroU16;
use std::path::Path;

use europa_core::{Notebook, PythonSource, RenderedCell, SourceLanguage};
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
    /// Whether results are not in the file yet.
    pub(crate) unsaved: bool,
    /// A one line notice, without the `! ` the frame puts before it.
    pub(crate) notice: Option<&'a str>,
    /// A question shown in place of the notice until it is answered, without
    /// the `? ` the frame puts before it.
    pub(crate) question: Option<&'a str>,
    /// A message shown in place of the cells, the notice and the question.
    pub(crate) message: Option<&'a Message>,
}

/// Where the images of the next frame go, which is nowhere while a message is
/// shown.
///
/// Found without drawing. The data of a Kitty image is only in the first frame
/// that it is drawn in, and a frame drawn to be thrown away would lose it.
pub(crate) fn placements(screen: &Screen<'_>) -> Vec<Placement> {
    if screen.message.is_some() {
        return Vec::new();
    }
    let viewer = screen.viewer;
    let area = cells_area(screen, viewer.columns, viewer.rows);
    cells_in(viewer, area)
        .iter()
        .flat_map(|placed| {
            crate::cell_view::visible_placements(placed.area, placed.cell, placed.scroll)
        })
        .collect()
}

/// Draw the visible cells, or the message in their place, and the status line.
pub(crate) fn view(screen: &Screen<'_>, buf: &mut Buffer, renderer: &mut ImageRenderer) {
    let viewer = screen.viewer;
    // A terminal that has shrunk hands over a smaller buffer before its resize
    // event arrives, when output redraws the screen in between, and writing
    // outside a buffer panics.
    let columns = viewer.columns.min(buf.area.width);
    let rows = viewer.rows.min(buf.area.height);
    if rows == 0 || columns == 0 {
        return;
    }
    let height = rows - 1;
    let last = Rect::new(0, height, columns, 1);
    if let Some(message) = screen.message {
        draw_message(message, Rect::new(0, 0, columns, height), buf);
    } else {
        let area = cells_area(screen, columns, rows);
        draw_cells(screen, area, buf, renderer);
        match told(screen) {
            Some(told) if height > 0 => {
                draw_told(&told, Rect::new(0, area.bottom(), columns, 1), buf);
            }
            // Keys do nothing else while a question waits, so it has to show
            // even on the only line there is.
            Some(told) if screen.question.is_some() => return draw_told(&told, last, buf),
            _ => {}
        }
    }
    draw_status(screen, last, buf);
}

/// The line above the status line: the question, or else the notice, with the
/// mark that tells them apart.
fn told(screen: &Screen<'_>) -> Option<String> {
    let question = screen.question.map(|question| format!("? {question}"));
    question.or_else(|| screen.notice.map(|notice| format!("! {notice}")))
}

/// The part of a frame of `columns` by `rows` that the cells take.
///
/// The status line takes the last line, and a notice or a question the one
/// above it. Only the cells that are drawn lose that one: the position and what
/// is visible stay as they are.
fn cells_area(screen: &Screen<'_>, columns: u16, rows: u16) -> Rect {
    let height = rows.saturating_sub(1);
    let told = u16::from(height > 0 && (screen.notice.is_some() || screen.question.is_some()));
    Rect::new(0, 0, columns, height - told)
}

/// A visible cell and its place in a frame.
struct Placed<'a> {
    /// Index of the cell in the notebook.
    index: usize,
    cell: &'a RenderedCell,
    /// The line of the frame for the border that marks the selected cell.
    mark: Option<Rect>,
    /// The lines of the frame it takes, without a border that stays above
    /// them.
    area: Rect,
    /// The first line of the cell in `area`.
    scroll: usize,
}

/// The visible cells that fit in `area`, from the top down.
///
/// The border of the selected cell stays on the first line of `area` when it
/// is scrolled above it, and hides the line of the cell that would be there.
/// In an area of one line it would hide all there is to read.
fn cells_in(viewer: &Viewer, area: Rect) -> Vec<Placed<'_>> {
    let mut cells = Vec::new();
    let mut top = area.top();
    // Only the first cell can start above the area.
    let mut scroll = viewer.position.row;
    for (&index, shown) in &viewer.visible {
        let cell = &shown.cell;
        let selected = index == viewer.selected;
        let border = Rect::new(area.x, top, area.width, 1);
        let stays = selected && scroll > 0 && area.height > 1;
        if stays {
            top += 1;
            scroll += 1;
        }
        let lines = cell.lines.len().saturating_sub(scroll);
        // No more than the lines that are left, so it fits in a `u16`.
        let lines = lines.min(usize::from(area.bottom() - top)) as u16;
        // A border that stays can hide the last line of its cell.
        if lines > 0 || stays {
            let mark = (stays || (selected && scroll == 0)).then_some(border);
            let area = Rect::new(area.x, top, area.width, lines);
            cells.push(Placed {
                index,
                cell,
                mark,
                area,
                scroll,
            });
        }
        top += lines;
        scroll = 0;
    }
    cells
}

/// Draw the lines of `message` from its top into `area`.
fn draw_message(message: &Message, area: Rect, buf: &mut Buffer) {
    for (row, line) in (0..area.height).zip(message.lines.iter().skip(message.top)) {
        crate::cell_view::draw_line(buf, Rect::new(area.x, area.y + row, area.width, 1), line);
    }
}

/// Draw the first line of a notice or a question, `told`, into `line`, in bold.
fn draw_told(told: &str, line: Rect, buf: &mut Buffer) {
    let width = NonZeroU16::new(line.width.max(1)).expect("non-zero");
    // Rendered like a message, so that control characters become pictures, and
    // a notice wider than the line or with newlines is cut to its first line.
    let lines = europa_render::render_source(
        told,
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
fn draw_cells(screen: &Screen<'_>, area: Rect, buf: &mut Buffer, renderer: &mut ImageRenderer) {
    let Screen {
        viewer, notebook, ..
    } = *screen;
    for placed in cells_in(viewer, area) {
        let Placed {
            index,
            cell,
            mark,
            area,
            scroll,
        } = placed;
        let outputs: &[europa_core::Output] = match notebook.cells.get(index) {
            Some(europa_core::Cell::Code(code)) => &code.outputs,
            _ => &[],
        };
        crate::cell_view::draw_cell(buf, area, cell, outputs, scroll, renderer);
        // The mark goes over the border line when the frame is drawn, so that
        // moving the selection draws no cell again. The border is reversed
        // besides, which stands out in the colors of any terminal.
        if let Some(line) = mark {
            // Not among the lines drawn above when it stays on the screen.
            if let Some(border) = cell.lines.first() {
                crate::cell_view::draw_line(buf, line, border);
            }
            buf.set_stringn(line.x, line.y, ">>", usize::from(line.width), Style::new());
            buf.set_style(line, Style::new().add_modifier(Modifier::REVERSED));
        }
    }
    if viewer.cell_count == 0 && area.height >= 1 {
        let style = Style::new().add_modifier(Modifier::DIM);
        buf.set_stringn(0, 0, "[no cells]", usize::from(area.width), style);
    }
}

/// Columns kept blank between the file name and the text on the right.
const STATUS_GAP: usize = 2;

/// Draw the status line into `line`, which is one row tall.
///
/// The right end holds whether results are unsaved, the state of the kernel with
/// the source of its Python, the selected cell and the range of visible cells,
/// and the file name takes the columns before them, or the way out of a message
/// and the lines of it on screen. When the right text does not fit, the source
/// goes first and then the text is cut at its right end, so that the two at its
/// start stay: what ending would lose, and the state of the kernel.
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
    let unsaved = if screen.unsaved { "unsaved  " } else { "" };
    let right = |source: Option<&PythonSource>| match source {
        Some(source) => format!("{unsaved}{} ({source}){cell}  {range}", screen.kernel),
        None => format!("{unsaved}{}{cell}  {range}", screen.kernel),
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

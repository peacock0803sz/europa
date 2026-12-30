//! Frame drawing of the viewer.

use std::num::NonZeroU16;
use std::path::Path;

use europa_core::{Notebook, SourceLanguage};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::image_view::{ImageRenderer, Placement};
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
}

/// Draw the visible cells and the status line.
pub(crate) fn view(
    screen: &Screen<'_>,
    buf: &mut Buffer,
    renderer: &mut ImageRenderer,
) -> Vec<Placement> {
    let Screen { viewer, notebook } = *screen;
    // A terminal that has shrunk hands over a smaller buffer before its resize
    // event arrives, when output redraws the screen in between, and writing
    // outside a buffer panics.
    let columns = viewer.columns.min(buf.area.width);
    let rows = viewer.rows.min(buf.area.height);
    if rows == 0 || columns == 0 {
        return Vec::new();
    }
    let height = rows - 1;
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
        used += shown;
    }
    if viewer.cell_count == 0 && height >= 1 {
        let style = Style::new().add_modifier(Modifier::DIM);
        buf.set_stringn(0, 0, "[no cells]", usize::from(columns), style);
    }
    draw_status(viewer, Rect::new(0, rows - 1, columns, 1), buf);
    placements
}

/// Draw the status line into `line`, which is one row tall.
fn draw_status(viewer: &Viewer, line: Rect, buf: &mut Buffer) {
    let count = viewer.cell_count;
    let range = match viewer.visible_range() {
        None => format!("/{count}"),
        Some((first, last)) if first == last => format!("{}/{count}", first + 1),
        Some((first, last)) => format!("{}-{}/{}", first + 1, last + 1, count),
    };
    let width = usize::from(line.width);
    let range_shown: String = if range.chars().count() > width {
        range.chars().take(width).collect()
    } else {
        range
    };
    let remaining = width.saturating_sub(range_shown.chars().count());
    let file_shown: String = if viewer.file_name.chars().count() > remaining {
        viewer.file_name.chars().take(remaining).collect()
    } else {
        viewer.file_name.clone()
    };
    let gaps = width
        .saturating_sub(file_shown.chars().count())
        .saturating_sub(range_shown.chars().count());
    let mut text = file_shown;
    text.extend(std::iter::repeat_n(' ', gaps));
    text.push_str(&range_shown);
    let style = Style::new().add_modifier(Modifier::REVERSED);
    buf.set_stringn(line.x, line.y, &text, width, style);
}

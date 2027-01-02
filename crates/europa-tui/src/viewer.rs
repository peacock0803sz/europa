//! Viewer state and its transitions.

use std::collections::BTreeMap;

use europa_core::{CellExecState, RenderOptions, RenderedCell};

/// Where the top of the viewport is.
///
/// `row` is the line within the cell, with 0 being the border line of the
/// cell, and is smaller than the height of the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Position {
    /// Index of the cell at the top, counting from 0.
    pub(crate) cell: usize,
    /// Line within that cell, counting from its border line.
    pub(crate) row: usize,
}

/// What a key press means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    /// Move down one line.
    Down,
    /// Move up one line.
    Up,
    /// Select the next cell.
    NextCell,
    /// Show the border of the selected cell, or select the previous cell.
    PrevCell,
    /// Wait for the next key to decide on selecting the first cell.
    GPrefix,
    /// Select the last cell and move to the bottom.
    Bottom,
    /// Run the selected cell, `r`.
    RunCell,
    /// Run every cell that has code, `R`.
    RunAll,
    /// Close the message being shown, `Esc`.
    Close,
    /// Quit, or close the message being shown, `q`.
    Quit,
    /// Interrupt the running cell, `Ctrl-C`, even while a message is shown.
    Interrupt,
    /// Wait for the next key to decide on interrupting, `i`.
    InterruptPrefix,
    /// Wait for the next key to decide on restarting, `0`.
    RestartPrefix,
    /// Save the results, `s`.
    Save,
    /// Save the results, `Ctrl-S`. A question that offers `s` does not take it.
    SaveChord,
    /// Write over what another program changed, `o`, when asked.
    Overwrite,
    /// End without saving, `d`, when asked.
    Discard,
    /// Show what another program wrote, `l`, when asked.
    Reload,
    /// Any other key.
    Other,
}

/// Input given to the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Input {
    /// A key was pressed.
    Key(Key),
    /// The terminal changed size.
    Resize {
        /// New width in columns.
        columns: u16,
        /// New height in lines.
        rows: u16,
        /// New size of a cell in pixels.
        cell_pixels: europa_core::CellPixels,
    },
}

/// What the viewer asks the event loop to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Keep going.
    None,
    /// Quit, which the session can ask about first.
    Quit,
}

/// One visible cell as it was drawn.
pub(crate) struct Shown {
    /// Display lines and image slots of the cell.
    pub(crate) cell: RenderedCell,
    /// Execution state the cell was drawn in. A cell whose state differs now
    /// is drawn again.
    pub(crate) state: CellExecState,
}

/// Makes display lines for one cell.
pub(crate) trait CellRenderer {
    /// Render the cell `index` with `options`.
    fn render(&mut self, index: usize, options: &RenderOptions) -> Shown;
}

/// What the viewer shows.
pub(crate) struct Viewer {
    /// File name shown in the status line.
    pub(crate) file_name: String,
    /// Number of cells in the notebook.
    pub(crate) cell_count: usize,
    /// Where the top of the viewport is.
    pub(crate) position: Position,
    /// Width the cells are rendered for.
    pub(crate) columns: u16,
    /// Height of the terminal in lines.
    pub(crate) rows: u16,
    /// How cells are rendered.
    pub(crate) options: RenderOptions,
    /// Index of the selected cell, which stays 0 without cells.
    ///
    /// Smaller than `cell_count` when there is a cell. Only the movement keys
    /// and [`Viewer::reopen`] change it: redrawing cells and resizing never do.
    pub(crate) selected: usize,
    /// Rendered cells that are visible.
    ///
    /// The keys are consecutive numbers starting at `position.cell`, ending
    /// where their heights reach the viewport lines or at the last cell. It
    /// is empty when the viewport has no lines, the width is zero, or there
    /// are no cells.
    ///
    /// The position stays between the first display position and the bottom
    /// limit. When visible is not empty, `position.row` is smaller than the
    /// lines of `visible[&position.cell]`.
    ///
    /// The background is decided when opening and stays the same until the
    /// viewer closes.
    pub(crate) visible: BTreeMap<usize, Shown>,
    /// Waiting for the second `g` of `gg`.
    pub(crate) pending_g: bool,
}

impl Viewer {
    /// Open a notebook at its first display position, rendering only visible cells.
    pub(crate) fn open(
        file_name: String,
        cell_count: usize,
        columns: u16,
        rows: u16,
        options: RenderOptions,
        renderer: &mut dyn CellRenderer,
    ) -> Viewer {
        let width = std::num::NonZeroU16::new(columns.max(1)).expect("non-zero");
        let mut options = options;
        options.width = width;
        let mut viewer = Viewer {
            file_name,
            cell_count,
            position: Position { cell: 0, row: 0 },
            columns,
            rows,
            options,
            selected: 0,
            visible: std::collections::BTreeMap::new(),
            pending_g: false,
        };
        viewer.fill_visible(renderer);
        viewer
    }

    /// Draw again the cells in `stale`, keeping the top line where it is.
    ///
    /// The row stays inside the top cell when that cell shrank, and the view
    /// moves up when the cells from the top line down no longer fill it. The
    /// selection stays as it is. Indices of cells that do not show are
    /// ignored.
    pub(crate) fn refresh(&mut self, stale: &[usize], renderer: &mut dyn CellRenderer) {
        let top = self.position.cell;
        let redraw_top = stale.contains(&top) && self.visible.contains_key(&top);
        // Dropping them all first and drawing only what the viewport needs
        // leaves out a cell that one above it, now taller, pushes out of view.
        for index in stale {
            self.visible.remove(index);
        }
        if redraw_top {
            self.draw_top(renderer);
        }
        self.fill_from_top(renderer);
    }

    /// Show another notebook of `cell_count` cells in place of this one, with
    /// the cell `selected` selected and `position` at the top, rendering only
    /// visible cells.
    ///
    /// The row stays inside the top cell, and the view moves up when the cells
    /// from there do not fill it. Without cells, the selection and the position
    /// are 0. The size, the file name and the options stay as they are.
    pub(crate) fn reopen(
        &mut self,
        cell_count: usize,
        selected: usize,
        position: Position,
        renderer: &mut dyn CellRenderer,
    ) {
        self.visible.clear();
        self.cell_count = cell_count;
        self.selected = selected.min(cell_count.saturating_sub(1));
        self.position = Position {
            cell: position.cell.min(cell_count.saturating_sub(1)),
            row: position.row,
        };
        if self.can_move() {
            self.draw_top(renderer);
        } else {
            // Nothing is drawn that tells how tall the cell is.
            self.position.row = 0;
        }
        self.fill_from_top(renderer);
    }

    /// Draw the top cell, and keep the row inside it.
    fn draw_top(&mut self, renderer: &mut dyn CellRenderer) {
        let top = self.position.cell;
        let rendered = renderer.render(top, &self.options);
        let height = rendered.cell.lines.len();
        self.visible.insert(top, rendered);
        self.position.row = self.position.row.min(height.saturating_sub(1));
    }

    /// Draw what the view misses from the top line down, moving up when the
    /// cells from there no longer fill it.
    fn fill_from_top(&mut self, renderer: &mut dyn CellRenderer) {
        self.fill_visible(renderer);
        if needs_bottom(self) {
            self.position = self.bottom(renderer);
            self.fill_visible(renderer);
        }
    }

    /// First and last cells with at least one visible line.
    pub(crate) fn visible_range(&self) -> Option<(usize, usize)> {
        let first = *self.visible.keys().next()?;
        let last = *self.visible.keys().next_back()?;
        Some((first, last))
    }

    fn viewport_lines(&self) -> usize {
        usize::from(self.rows.saturating_sub(1))
    }

    /// Whether there are cells and room to show them, which moving needs.
    fn can_move(&self) -> bool {
        self.viewport_lines() != 0 && self.cell_count != 0 && self.columns != 0
    }

    fn visible_sum(&self) -> usize {
        let mut sum = 0usize;
        let mut first = true;
        let mut ordered: Vec<usize> = self.visible.keys().copied().collect();
        ordered.sort_unstable();
        for index in ordered {
            if let Some(shown) = self.visible.get(&index) {
                if first {
                    sum += shown.cell.lines.len().saturating_sub(self.position.row);
                    first = false;
                } else {
                    sum += shown.cell.lines.len();
                }
            }
        }
        sum
    }

    fn last_visible(&self) -> Option<usize> {
        self.visible.keys().copied().max()
    }

    fn bottom(&mut self, renderer: &mut dyn CellRenderer) -> Position {
        let height = self.viewport_lines();
        if height == 0 || self.columns == 0 || self.cell_count == 0 {
            return Position { cell: 0, row: 0 };
        }
        let mut sum = 0usize;
        let mut index = self.cell_count;
        while index > 0 {
            index -= 1;
            if !self.visible.contains_key(&index) {
                let rendered = renderer.render(index, &self.options);
                self.visible.insert(index, rendered);
            }
            let cell_height = self
                .visible
                .get(&index)
                .map(|shown| shown.cell.lines.len())
                .unwrap_or(0);
            sum += cell_height;
            if sum >= height {
                return Position {
                    cell: index,
                    row: sum - height,
                };
            }
        }
        Position { cell: 0, row: 0 }
    }

    fn fill_visible(&mut self, renderer: &mut dyn CellRenderer) {
        let height = self.viewport_lines();
        if height == 0 || self.columns == 0 || self.cell_count == 0 {
            self.visible.clear();
            return;
        }
        let mut used = 0usize;
        let mut index = self.position.cell;
        let mut first = true;
        while index < self.cell_count {
            if !self.visible.contains_key(&index) {
                let rendered = renderer.render(index, &self.options);
                self.visible.insert(index, rendered);
            }
            let cell_height = self
                .visible
                .get(&index)
                .map(|shown| shown.cell.lines.len())
                .unwrap_or(0);
            let shown = if first {
                cell_height.saturating_sub(self.position.row)
            } else {
                cell_height
            };
            used += shown;
            first = false;
            if used >= height || index + 1 >= self.cell_count {
                index += 1;
                break;
            }
            index += 1;
        }
        let end = index;
        self.visible
            .retain(|key, _| *key >= self.position.cell && *key < end);
    }
}

/// Apply one input to the viewer without touching IO.
pub(crate) fn update(viewer: &mut Viewer, input: Input, renderer: &mut dyn CellRenderer) -> Effect {
    match input {
        Input::Resize { .. } => {
            apply_resize(viewer, input, renderer);
            Effect::None
        }
        Input::Key(key) => {
            if viewer.pending_g {
                match key {
                    Key::GPrefix => {
                        viewer.pending_g = false;
                        step_top(viewer, renderer);
                        return Effect::None;
                    }
                    _ => {
                        viewer.pending_g = false;
                    }
                }
            }
            match key {
                // The session can ask first and go on, so that a `g` before it
                // must not count for one after it.
                Key::Quit => Effect::Quit,
                Key::GPrefix => {
                    viewer.pending_g = true;
                    Effect::None
                }
                // The session takes the keys that run and interrupt cells,
                // restart the kernel, save and close messages; to the viewer
                // they are like any other key.
                Key::Other
                | Key::RunCell
                | Key::RunAll
                | Key::Interrupt
                | Key::InterruptPrefix
                | Key::RestartPrefix
                | Key::Save
                | Key::SaveChord
                | Key::Overwrite
                | Key::Discard
                | Key::Reload
                | Key::Close => {
                    viewer.pending_g = false;
                    Effect::None
                }
                Key::Down => {
                    viewer.pending_g = false;
                    step_down(viewer, renderer);
                    select_visible(viewer);
                    Effect::None
                }
                Key::Up => {
                    viewer.pending_g = false;
                    step_up(viewer, renderer);
                    select_visible(viewer);
                    Effect::None
                }
                Key::NextCell => {
                    viewer.pending_g = false;
                    step_next_cell(viewer, renderer);
                    Effect::None
                }
                Key::PrevCell => {
                    viewer.pending_g = false;
                    step_prev_cell(viewer, renderer);
                    Effect::None
                }
                Key::Bottom => {
                    viewer.pending_g = false;
                    step_bottom(viewer, renderer);
                    Effect::None
                }
            }
        }
    }
}

fn needs_bottom(viewer: &Viewer) -> bool {
    if viewer.cell_count == 0 || viewer.viewport_lines() == 0 {
        return false;
    }
    let Some(last) = viewer.last_visible() else {
        return false;
    };
    if last + 1 < viewer.cell_count {
        return false;
    }
    viewer.visible_sum() < viewer.viewport_lines()
}

/// After a line move, keep the selection on a cell that shows: when it
/// scrolled out of the viewport, the nearest cell in it takes over.
fn select_visible(viewer: &mut Viewer) {
    if let Some((first, last)) = viewer.visible_range() {
        viewer.selected = viewer.selected.clamp(first, last);
    }
}

/// Put the border of `cell` at the top of the viewport, or stop at the bottom
/// limit when the cells from it down do not fill the viewport.
fn show_from(viewer: &mut Viewer, cell: usize, renderer: &mut dyn CellRenderer) {
    let height = viewer.viewport_lines();
    let mut sum = 0usize;
    let mut index = cell;
    while index < viewer.cell_count {
        if !viewer.visible.contains_key(&index) {
            let rendered = renderer.render(index, &viewer.options);
            viewer.visible.insert(index, rendered);
        }
        let cell_height = viewer
            .visible
            .get(&index)
            .map(|shown| shown.cell.lines.len())
            .unwrap_or(0);
        sum += cell_height;
        if sum >= height {
            viewer.position = Position { cell, row: 0 };
            viewer.fill_visible(renderer);
            return;
        }
        index += 1;
    }
    viewer.position = viewer.bottom(renderer);
    viewer.fill_visible(renderer);
}

fn step_top(viewer: &mut Viewer, renderer: &mut dyn CellRenderer) {
    if !viewer.can_move() {
        return;
    }
    viewer.selected = 0;
    viewer.position = Position { cell: 0, row: 0 };
    viewer.fill_visible(renderer);
}

fn step_down(viewer: &mut Viewer, renderer: &mut dyn CellRenderer) {
    if !viewer.can_move() {
        return;
    }
    let height = viewer.viewport_lines();
    let sum = viewer.visible_sum();
    let last = viewer.last_visible().unwrap_or(viewer.position.cell);
    if sum <= height && last + 1 >= viewer.cell_count {
        return;
    }
    let first_height = viewer
        .visible
        .get(&viewer.position.cell)
        .map(|shown| shown.cell.lines.len())
        .unwrap_or(0);
    if viewer.position.row + 1 < first_height {
        viewer.position.row += 1;
    } else if viewer.position.cell + 1 < viewer.cell_count {
        viewer.position.cell += 1;
        viewer.position.row = 0;
    } else {
        return;
    }
    viewer.fill_visible(renderer);
}

fn step_up(viewer: &mut Viewer, renderer: &mut dyn CellRenderer) {
    if !viewer.can_move() {
        return;
    }
    if viewer.position.row > 0 {
        viewer.position.row -= 1;
    } else if viewer.position.cell > 0 {
        let prev = viewer.position.cell - 1;
        if !viewer.visible.contains_key(&prev) {
            let rendered = renderer.render(prev, &viewer.options);
            viewer.visible.insert(prev, rendered);
        }
        let prev_height = viewer
            .visible
            .get(&prev)
            .map(|shown| shown.cell.lines.len())
            .unwrap_or(1);
        viewer.position.cell = prev;
        viewer.position.row = prev_height.saturating_sub(1);
    } else {
        return;
    }
    viewer.fill_visible(renderer);
}

fn step_next_cell(viewer: &mut Viewer, renderer: &mut dyn CellRenderer) {
    if !viewer.can_move() {
        return;
    }
    if viewer.selected + 1 < viewer.cell_count {
        viewer.selected += 1;
        show_from(viewer, viewer.selected, renderer);
    } else {
        viewer.position = viewer.bottom(renderer);
        viewer.fill_visible(renderer);
    }
}

fn step_prev_cell(viewer: &mut Viewer, renderer: &mut dyn CellRenderer) {
    if !viewer.can_move() {
        return;
    }
    // With the border of the selected cell above the viewport, show it first.
    if (viewer.position.cell, viewer.position.row) > (viewer.selected, 0) {
        show_from(viewer, viewer.selected, renderer);
    } else if viewer.selected > 0 {
        viewer.selected -= 1;
        show_from(viewer, viewer.selected, renderer);
    }
}

fn step_bottom(viewer: &mut Viewer, renderer: &mut dyn CellRenderer) {
    if !viewer.can_move() {
        return;
    }
    viewer.selected = viewer.cell_count - 1;
    viewer.position = viewer.bottom(renderer);
    viewer.fill_visible(renderer);
}

fn apply_resize(viewer: &mut Viewer, input: Input, renderer: &mut dyn CellRenderer) {
    let Input::Resize {
        columns,
        rows,
        cell_pixels,
    } = input
    else {
        return;
    };
    if columns != viewer.columns || cell_pixels != viewer.options.cell_pixels {
        let old_height = viewer
            .visible
            .get(&viewer.position.cell)
            .map(|shown| shown.cell.lines.len());
        viewer.visible.clear();
        viewer.columns = columns;
        viewer.rows = rows;
        viewer.options.width = std::num::NonZeroU16::new(columns.max(1)).expect("non-zero");
        viewer.options.cell_pixels = cell_pixels;
        let first = viewer.position.cell;
        let new_height = if viewer.cell_count == 0 {
            0
        } else {
            let index = first.min(viewer.cell_count - 1);
            let rendered = renderer.render(index, &viewer.options);
            viewer.visible.insert(index, rendered);
            viewer
                .visible
                .get(&index)
                .map(|shown| shown.cell.lines.len())
                .unwrap_or(0)
        };
        viewer.position = match (old_height, new_height) {
            (Some(old), new) if old > 0 => Position {
                cell: first,
                row: viewer.position.row * new / old,
            },
            _ => Position {
                cell: first,
                row: 0,
            },
        };
        if viewer.cell_count > 0 {
            let index = viewer.position.cell.min(viewer.cell_count - 1);
            let height = viewer
                .visible
                .get(&index)
                .map(|shown| shown.cell.lines.len())
                .unwrap_or(0);
            if viewer.position.row >= height.max(1) {
                viewer.position.row = height.saturating_sub(1);
            }
        }
        viewer.fill_visible(renderer);
        if needs_bottom(viewer) {
            viewer.position = viewer.bottom(renderer);
            viewer.fill_visible(renderer);
        }
    } else if rows != viewer.rows {
        viewer.rows = rows;
        viewer.fill_visible(renderer);
        if needs_bottom(viewer) {
            viewer.position = viewer.bottom(renderer);
            viewer.fill_visible(renderer);
        }
    }
}

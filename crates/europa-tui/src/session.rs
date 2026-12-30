//! The state of an open notebook, and the function that advances it.
//!
//! [`update`] applies one [`Msg`] and returns the [`Effect`]s to perform. It
//! touches no terminal, kernel, file or clock, so running cells can be tested
//! from the messages alone.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use europa_core::{
    Cell, CellExecState, CellPixels, Discovery, DiscoveryError, ExecState, KernelError,
    KernelEvent, KernelLaunch, MsgId, Notebook, RenderOptions, RenderedCell, SpawnError,
};

use crate::config::ConfigError;
use crate::message::Message;
use crate::viewer::{Key, Viewer};
use crate::viewer_view::Screen;

/// Where the kernel stands. Both an idle and a busy kernel are [`Ready`], told
/// apart by whether a cell is running.
///
/// [`Ready`]: Phase::Ready
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// No kernel was started.
    Off,
    /// A Python is being looked for.
    Finding,
    /// A kernel is starting.
    Starting,
    /// A kernel runs.
    Ready,
    /// The kernel died.
    Dead,
}

/// One input of [`update`].
#[derive(Debug, Clone)]
pub(crate) enum Msg {
    /// A key was pressed.
    Key(Key),
    /// The terminal changed size.
    Resize {
        /// New width in columns.
        columns: u16,
        /// New height in lines.
        rows: u16,
        /// New size of a cell in pixels.
        cell_pixels: CellPixels,
    },
    /// The search of [`Effect::Find`] ended.
    Found(Result<Discovery, FindError>),
    /// The start of [`Effect::Start`] ended.
    Started(Result<(), SpawnError>),
    /// The send of [`Effect::Execute`] ended.
    Sent(Result<MsgId, KernelError>),
    /// The kernel reported something.
    Kernel(KernelEvent),
}

/// Work the caller of [`update`] performs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Read the configuration and look for a Python, answered by
    /// [`Msg::Found`].
    Find,
    /// Start a kernel, answered by [`Msg::Started`].
    Start(KernelLaunch),
    /// Send code to the kernel, answered by exactly one [`Msg::Sent`].
    Execute {
        /// Source of the cell to run.
        code: String,
    },
    /// End the program.
    Quit {
        /// Interrupt the running cell before shutting the kernel down.
        interrupt: bool,
    },
}

/// Why no Python was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FindError {
    /// The configuration file cannot be used.
    Config(ConfigError),
    /// The search found no Python.
    Discovery {
        /// What the search reported.
        error: DiscoveryError,
        /// The configuration file that was looked for.
        config: Option<PathBuf>,
    },
}

impl std::fmt::Display for FindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let _ = f;
        todo!()
    }
}

/// Makes the display lines of one cell.
///
/// The cell is handed over, so that a painter does not borrow the notebook,
/// which running cells changes.
pub(crate) trait CellPainter {
    /// Draw `cell`, the one at `index` of the notebook, in `state`.
    fn paint(
        &mut self,
        index: usize,
        cell: &Cell,
        state: CellExecState,
        options: &RenderOptions,
    ) -> RenderedCell;
}

/// An open notebook and everything about running its cells.
///
/// These hold between any two calls of [`update`]:
///
/// - `python` is set while `phase` is `Starting`, `Ready` or `Dead`.
/// - While `sending` is set, `phase` is `Ready` and a cell is running.
/// - `held` is empty unless `sending` is set or `phase` is `Starting`.
/// - `exec` is never built anew. A new one would let a new kernel replace the
///   displays that a dead one left.
pub(crate) struct Session {
    /// Position, selection and the cells on screen.
    pub(crate) viewer: Viewer,
    /// The open notebook, of which only outputs and execution counts change.
    pub(crate) notebook: Notebook,
    /// Queue, execution states and unsaved changes.
    pub(crate) exec: ExecState,
    /// Where the kernel stands.
    pub(crate) phase: Phase,
    /// The Python that was found, which is then kept.
    pub(crate) python: Option<Discovery>,
    /// Directory of the notebook, where its kernel runs.
    pub(crate) notebook_dir: PathBuf,
    /// Whether the result of a send is awaited.
    pub(crate) sending: bool,
    /// Kernel events put aside until the kernel is ready for them.
    pub(crate) held: VecDeque<KernelEvent>,
    /// Ids of the cells whose outputs or execution count changed since they
    /// were drawn.
    pub(crate) changed: BTreeSet<String>,
    /// One line to tell the user, without the leading `! `.
    pub(crate) notice: Option<String>,
    /// Long text shown in place of the cells.
    pub(crate) message: Option<Message>,
}

impl Session {
    /// Open `notebook`, read from the absolute `path`, drawing only the cells
    /// that show. Nothing is started.
    pub(crate) fn open(
        notebook: Notebook,
        path: &Path,
        columns: u16,
        rows: u16,
        options: RenderOptions,
        painter: &mut dyn CellPainter,
    ) -> Session {
        let _ = (notebook, path, columns, rows, options, painter);
        todo!()
    }

    /// Draw again the cells on screen that changed since they were drawn.
    pub(crate) fn settle(&mut self, painter: &mut dyn CellPainter) {
        let _ = painter;
        todo!()
    }

    /// What a frame shows.
    pub(crate) fn screen(&self) -> Screen<'_> {
        todo!()
    }
}

/// Apply one message to the session, returning what to do about it.
pub(crate) fn update(
    session: &mut Session,
    msg: Msg,
    painter: &mut dyn CellPainter,
) -> Vec<Effect> {
    let _ = (session, msg, painter);
    todo!()
}

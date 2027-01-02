//! The state of an open notebook, and the function that advances it.
//!
//! [`update`] applies one [`Msg`] and returns the [`Effect`]s to perform. It
//! touches no terminal, kernel, file or clock, so running cells can be tested
//! from the messages alone.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use europa_core::{
    abandon_run, apply_iopub, begin_run, kernel_died_message, Cell, CellExecState, CellPixels,
    Discovery, DiscoveryError, ExecEvent, ExecState, KernelError, KernelEvent, KernelLaunch, MsgId,
    Notebook, PythonSource, Rejection, RenderOptions, RenderedCell, ReplyStatus, SourceLanguage,
    SpawnError, WarningReason,
};

use crate::config::ConfigError;
use crate::message::Message;
use crate::notebook_file::{Baseline, ReadError, SaveError};
use crate::notice::{self, Notice, NoticeKind};
use crate::viewer::{self, CellRenderer, Input, Key, Position, Shown, Viewer};
use crate::viewer_view::{status_name, Screen};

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
    /// The kernel is restarting.
    Restarting,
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
    /// The time of [`Effect::Timer`] passed.
    Timer(Timer),
    /// The restart of [`Effect::Restart`] failed. One that succeeds is told by
    /// [`KernelEvent::Restarted`].
    RestartFailed(KernelError),
    /// The work of [`Effect::Check`] or [`Effect::Save`] ended.
    Saved(Result<Baseline, SaveError>),
    /// The work of [`Effect::Reload`] ended.
    Reloaded(Result<(Notebook, Baseline), ReadError>),
}

/// What a passed time is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Timer {
    /// An interrupted cell may still be running.
    StillRunning,
    /// The reply of an interrupted run that went idle may be lost.
    NoReply,
}

/// How long an interrupted cell may go on before the user is told so.
const STILL_RUNNING_AFTER: Duration = Duration::from_secs(5);

/// How long the reply of an interrupted run may trail its idle status, which
/// comes on another channel.
const NO_REPLY_AFTER: Duration = Duration::from_secs(1);

/// Work the caller of [`update`] performs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    /// Read the configuration and look for a Python, answered by
    /// [`Msg::Found`].
    Find,
    /// Start a kernel, answered by [`Msg::Started`].
    Start(KernelLaunch),
    /// Send code to the kernel, answered by one [`Msg::Sent`], unless an
    /// [`Effect::Restart`] or an [`Effect::Cancel`] comes before the answer.
    Execute {
        /// Source of the cell to run.
        code: String,
    },
    /// Interrupt the running cell. Nothing answers it.
    Interrupt,
    /// Restart the kernel, answered by [`Msg::RestartFailed`] when it fails.
    Restart {
        /// Interrupt the running cell first, as the kernel otherwise waits out
        /// its grace to end.
        interrupt: bool,
    },
    /// Give up the search, the start or the restart, and drop the kernel.
    /// Nothing answers it.
    Cancel,
    /// Send one [`Msg::Timer`] after `after`, in place of one asked for before
    /// with the same `timer`.
    Timer {
        /// What the time is for.
        timer: Timer,
        /// How long to wait.
        after: Duration,
    },
    /// Look for a change of the file by another program, answered by one
    /// [`Msg::Saved`].
    Check {
        /// The file as Europa last read or wrote it.
        base: Baseline,
    },
    /// Write the notebook to its file, answered by one [`Msg::Saved`].
    Save {
        /// What to write, which goes on changing in the session meanwhile.
        notebook: Notebook,
        /// The file as Europa last read or wrote it.
        base: Baseline,
        /// Write over what another program changed, without looking for it.
        overwrite: bool,
    },
    /// Read the notebook file again, answered by one [`Msg::Reloaded`].
    Reload,
    /// End the program.
    Quit {
        /// Interrupt the running cell before shutting the kernel down.
        interrupt: bool,
    },
}

/// Work on the notebook file that is under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Work {
    /// A save was asked for.
    Save {
        /// Whether the notebook is written. Without unsaved results, only a
        /// change by another program is looked for.
        writes: bool,
        /// What to do once that succeeded.
        then: Then,
    },
    /// The file is being read again.
    Reload,
}

/// What follows a save that succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Then {
    /// Go on.
    Stay,
    /// End the program, unless something is unsaved by then, which is asked
    /// about.
    QuitIfClean,
    /// End the program, after another save if something is unsaved by then.
    SaveAgain,
    /// End the program. What changed during the save is lost, or a cell that
    /// prints without pause would never let Europa end.
    Quit,
}

/// What the user is asked. Until the answer, only the keys it names and `Ctrl-C`
/// do something, while cells and a save that is under way go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Question {
    /// Whether to overwrite what another program did to the file, or to read it.
    Conflict {
        /// The file is gone, and not changed.
        gone: bool,
        /// The save was to end the program, which overwriting then does.
        quits: bool,
        /// Reading the file was refused, as cells were running.
        refused: bool,
    },
    /// Whether to save before the program ends.
    Quit,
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
    /// Write the message that is shown in place of the cells.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(ConfigError { path, reason }) => write!(
                f,
                "Cannot use the Europa config {}:\n{reason}\n\n\
                 Fix or remove the file, then run the cell again. \
                 Europa did not look for another Python.",
                path.display()
            ),
            Self::Discovery { error, config } => {
                write!(f, "{error}")?;
                if let Some(path) = config {
                    write!(f, "\n\nEuropa config: {}", path.display())?;
                }
                Ok(())
            }
        }
    }
}

/// Makes the display lines of one cell.
///
/// The cell is handed over, so that a painter does not borrow the notebook,
/// which running cells changes.
pub(crate) trait CellPainter {
    /// Draw `cell`, the one at `index` of the notebook, in `state`, with its
    /// source highlighted as `language`.
    fn paint(
        &mut self,
        index: usize,
        cell: &Cell,
        language: SourceLanguage,
        state: CellExecState,
        options: &RenderOptions,
    ) -> RenderedCell;
}

/// An open notebook and everything about running its cells.
///
/// These hold between any two calls of [`update`]:
///
/// - `python` is set while `phase` is `Starting`, `Ready` or `Dead`.
/// - While `phase` is `Off` or `Dead`, no cell is running or queued. The next
///   one asked for is then the one that starts a kernel.
/// - While `sending` is set, `phase` is `Ready` and a cell is running.
/// - While `interrupt_due` is set, `sending` is set too.
/// - While `interrupted` is set, `phase` is `Ready`, a cell is running and
///   `sending` is not set.
/// - While `silent` is set, `phase` is `Ready`.
/// - While `phase` is `Restarting`, `python` is set and `held` is empty.
/// - `held` is empty unless `sending` is set or `phase` is `Starting`.
/// - While `question` is a `Conflict`, `work` is not set or is `Reload`.
/// - While `work` is `Reload`, `question` is a `Conflict` about a file that is
///   not gone, and no cell is running or queued.
/// - While `question` is `Quit`, `work` is not set or is a save that goes on
///   with `QuitIfClean`, and there is something to lose: results are unsaved, or
///   that save is writing.
/// - `exec` is built anew only together with `notebook`. A new one alone would
///   let a new kernel replace the displays that a dead one left, while those go
///   with the notebook that held them.
pub(crate) struct Session {
    /// Position, selection and the cells on screen.
    pub(crate) viewer: Viewer,
    /// The open notebook. Running cells changes only outputs and execution
    /// counts, and reloading replaces all of it.
    pub(crate) notebook: Notebook,
    /// Queue, execution states and unsaved changes.
    pub(crate) exec: ExecState,
    /// Where the kernel stands.
    pub(crate) phase: Phase,
    /// The Python that was found, which is then kept.
    pub(crate) python: Option<Discovery>,
    /// Directory of the notebook, where its kernel runs.
    pub(crate) notebook_dir: PathBuf,
    /// The notebook file as Europa last read or wrote it.
    pub(crate) base: Baseline,
    /// Work on that file whose result is awaited.
    pub(crate) work: Option<Work>,
    /// The question that waits for an answer, shown unless a message is.
    pub(crate) question: Option<Question>,
    /// Whether the result of a send is awaited.
    pub(crate) sending: bool,
    /// The first of two presses that interrupt, `i`, or restart, `0`.
    pub(crate) pending: Option<Key>,
    /// Whether to interrupt the cell once the result of its send is known.
    pub(crate) interrupt_due: bool,
    /// Whether an interrupt of the running cell was asked for.
    pub(crate) interrupted: bool,
    /// Whether the kernel does not answer its heartbeat.
    pub(crate) silent: bool,
    /// Kernel events put aside until the result of the start or of the send
    /// is known.
    pub(crate) held: VecDeque<KernelEvent>,
    /// Ids of the cells whose outputs or execution count changed since they
    /// were drawn.
    pub(crate) changed: BTreeSet<String>,
    /// One line to tell the user.
    pub(crate) notice: Option<Notice>,
    /// Long text shown in place of the cells.
    pub(crate) message: Option<Message>,
}

impl Session {
    /// Open `notebook`, read from the absolute `path` when its file was `base`,
    /// drawing only the cells that show. Nothing is started.
    pub(crate) fn open(
        notebook: Notebook,
        path: &Path,
        base: Baseline,
        columns: u16,
        rows: u16,
        options: RenderOptions,
        painter: &mut dyn CellPainter,
    ) -> Session {
        let exec = ExecState::default();
        let mut changed = BTreeSet::new();
        let mut cells = Cells {
            notebook: &notebook,
            exec: &exec,
            changed: &mut changed,
            painter,
        };
        let viewer = Viewer::open(
            status_name(path),
            notebook.cells.len(),
            columns,
            rows,
            options,
            &mut cells,
        );
        Session {
            viewer,
            notebook_dir: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            base,
            work: None,
            question: None,
            notebook,
            exec,
            phase: Phase::Off,
            python: None,
            sending: false,
            pending: None,
            interrupt_due: false,
            interrupted: false,
            silent: false,
            held: VecDeque::new(),
            changed,
            notice: None,
            message: None,
        }
    }

    /// Draw again the cells on screen that changed since they were drawn.
    pub(crate) fn settle(&mut self, painter: &mut dyn CellPainter) {
        let stale: Vec<usize> = self
            .viewer
            .visible
            .iter()
            .filter(|(&index, shown)| {
                let id = self.notebook.cells[index].id();
                self.changed.contains(id) || shown.state != self.exec.state(id)
            })
            .map(|(&index, _)| index)
            .collect();
        let mut cells = Cells {
            notebook: &self.notebook,
            exec: &self.exec,
            changed: &mut self.changed,
            painter,
        };
        self.viewer.refresh(&stale, &mut cells);
        // A cell that does not show is drawn anew when it comes into view.
        self.changed.clear();
    }

    /// What a frame shows.
    pub(crate) fn screen(&self) -> Screen<'_> {
        Screen {
            viewer: &self.viewer,
            notebook: &self.notebook,
            kernel: self.kernel_label(),
            source: self.python.as_ref().map(|found| &found.source),
            unsaved: self.exec.is_dirty(),
            notice: self.notice.as_ref().map(|notice| notice.text.as_str()),
            question: self.question_words(),
            message: self.message.as_ref(),
        }
    }

    /// The words of the question that waits for an answer.
    fn question_words(&self) -> Option<&'static str> {
        Some(match self.question? {
            Question::Conflict { gone: true, .. } => notice::GONE,
            Question::Conflict { .. } if self.work == Some(Work::Reload) => notice::READING,
            // Once the cells have ended, the file can be read.
            Question::Conflict { refused: true, .. } if self.exec.running().is_some() => {
                notice::REFUSED
            }
            Question::Conflict { .. } if self.exec.is_dirty() => notice::CHANGED_UNSAVED,
            Question::Conflict { .. } => notice::CHANGED,
            Question::Quit => notice::UNSAVED_RESULTS,
        })
    }

    /// Whether ending has a running cell to interrupt, without which the
    /// kernel would keep running it until it is killed.
    pub(crate) fn interrupts(&self) -> bool {
        self.phase == Phase::Ready && self.exec.running().is_some()
    }

    /// The words for the kernel in the status line.
    fn kernel_label(&self) -> &'static str {
        match self.phase {
            Phase::Off => "no kernel",
            Phase::Finding => "finding python",
            Phase::Starting => "starting",
            Phase::Ready if self.silent => "not responding",
            Phase::Ready if self.exec.running().is_some() => "busy",
            Phase::Ready => "idle",
            Phase::Restarting => "restarting",
            Phase::Dead => "dead",
        }
    }

    /// Hand an input that moves or resizes to the viewer.
    fn move_view(&mut self, input: Input, painter: &mut dyn CellPainter) -> viewer::Effect {
        let mut cells = Cells {
            notebook: &self.notebook,
            exec: &self.exec,
            changed: &mut self.changed,
            painter,
        };
        viewer::update(&mut self.viewer, input, &mut cells)
    }

    /// Queue the selected cell, or every cell with code from the top, or say
    /// why none can run.
    fn run(&mut self, all: bool) -> Vec<Effect> {
        if self.notebook.source_language() != SourceLanguage::Python {
            return self.refuse(notice::PYTHON_ONLY);
        }
        let selected = self.viewer.selected;
        let ids: Vec<String> = self
            .notebook
            .cells
            .iter()
            .enumerate()
            .filter(|&(index, cell)| (all || index == selected) && runnable(cell))
            .map(|(_, cell)| cell.id().to_owned())
            .collect();
        if ids.is_empty() {
            return self.refuse(if all || self.notebook.cells.is_empty() {
                "No cell in this notebook has code to run."
            } else {
                "This cell has no code to run."
            });
        }
        self.enqueue(ids)
    }

    fn refuse(&mut self, why: &str) -> Vec<Effect> {
        self.notice = Some(Notice::plain(why));
        Vec::new()
    }

    /// Queue the cells in this order, and see to one that starts running.
    fn enqueue(&mut self, ids: Vec<String>) -> Vec<Effect> {
        let mut effects = Vec::new();
        for cell_id in ids {
            let applied = self.exec.apply(ExecEvent::Enqueue { cell_id });
            if applied.effect.is_some() {
                effects.extend(self.promoted());
            }
        }
        effects
    }

    /// See to the cell that just became the running one.
    fn promoted(&mut self) -> Vec<Effect> {
        match self.phase {
            Phase::Off | Phase::Dead => self.start_kernel(),
            Phase::Ready => self.send_running(),
            // Sent once the kernel runs.
            Phase::Finding | Phase::Starting | Phase::Restarting => Vec::new(),
        }
    }

    /// Start a kernel, looking for a Python first unless one was found.
    fn start_kernel(&mut self) -> Vec<Effect> {
        match self.launch() {
            Some(launch) => {
                self.phase = Phase::Starting;
                vec![Effect::Start(launch)]
            }
            None => {
                self.phase = Phase::Finding;
                vec![Effect::Find]
            }
        }
    }

    /// Restart the kernel that runs or died, start one when none was started,
    /// or say that one is starting.
    fn restart(&mut self) -> Vec<Effect> {
        if self.notebook.source_language() != SourceLanguage::Python {
            return self.refuse(notice::PYTHON_ONLY);
        }
        match self.phase {
            Phase::Off => self.start_kernel(),
            Phase::Ready | Phase::Dead => {
                // Asked first, as leaving the kernel forgets the running cell.
                let interrupt = self.exec.running().is_some();
                self.leave_kernel(Phase::Restarting);
                vec![Effect::Restart { interrupt }]
            }
            Phase::Finding | Phase::Starting | Phase::Restarting => {
                let starting = notice::STILL_STARTING;
                notice::tell(&mut self.notice, NoticeKind::Start, starting, 0);
                Vec::new()
            }
        }
    }

    /// The new kernel runs: send what was asked for during the restart.
    fn restarted(&mut self) -> Vec<Effect> {
        self.phase = Phase::Ready;
        let restarted = notice::RESTARTED;
        notice::tell(&mut self.notice, NoticeKind::Start, restarted, 0);
        self.send_running()
    }

    /// How to start a kernel with the Python found, if one was found.
    fn launch(&self) -> Option<KernelLaunch> {
        let python = &self.python.as_ref()?.python;
        let name = self.notebook.kernel_name().unwrap_or_default();
        let mut launch = KernelLaunch::new(python, name);
        launch.cwd = Some(self.notebook_dir.clone());
        Some(launch)
    }

    /// Send the source of the running cell.
    fn send_running(&mut self) -> Vec<Effect> {
        let Some(running) = self.exec.running() else {
            return Vec::new();
        };
        let code = self.notebook.cells.iter().find_map(|cell| match cell {
            Cell::Code(code) if cell.id() == running => Some(code.source.text().to_owned()),
            _ => None,
        });
        let Some(code) = code else {
            return Vec::new();
        };
        self.sending = true;
        vec![Effect::Execute { code }]
    }

    /// Record the message id of the running cell, dropping what its last run
    /// left.
    fn begin(&mut self, msg_id: MsgId) {
        let Some(cell_id) = self.exec.running().map(str::to_owned) else {
            return;
        };
        if begin_run(&mut self.exec, &mut self.notebook, &cell_id, msg_id) {
            self.changed.insert(cell_id);
        }
    }

    /// Return the queued and running cells to idle, emptying the count of a run
    /// that was cut off.
    fn reset(&mut self) {
        if let Some(cell_id) = abandon_run(&mut self.exec, &mut self.notebook) {
            self.changed.insert(cell_id);
        }
        self.sending = false;
        self.interrupt_due = false;
        self.interrupted = false;
        notice::tidy(&mut self.notice, NoticeKind::Interrupt);
        notice::tidy(&mut self.notice, NoticeKind::Start);
    }

    /// The kernel answers its heartbeat again, or is left behind. A reset
    /// keeps the silence: a send can fail while the kernel stays silent, and it
    /// does not report that twice.
    fn hear_again(&mut self) {
        self.silent = false;
        notice::tidy(&mut self.notice, NoticeKind::Silent);
    }

    /// Leave the kernel behind, or the search or the start of one, for `phase`.
    ///
    /// Every way out goes through here, as what stayed would count for the next
    /// kernel: a cell still running would keep it from starting, an event put
    /// aside would read as its own, and it would never take the silence back.
    fn leave_kernel(&mut self, phase: Phase) {
        self.reset();
        self.held.clear();
        self.hear_again();
        self.phase = phase;
    }

    /// Take every waiting cell off the queue, returning how many.
    fn cancel_queue(&mut self) -> usize {
        self.exec.apply(ExecEvent::CancelQueue).cancelled.len()
    }

    /// Interrupt the running cell and cancel the waiting ones, give up a kernel
    /// that is starting, or say that no cell runs.
    fn interrupt(&mut self) -> Vec<Effect> {
        match self.phase {
            // A start that hangs takes about 2 minutes to fail by itself.
            Phase::Finding | Phase::Starting | Phase::Restarting => {
                // The first cell reads as running, and can wait for a rerun too.
                let running = self.exec.running();
                let waiting = self.exec.queue().filter(|&cell| Some(cell) != running);
                let cancelled = waiting.count() + usize::from(running.is_some());
                self.leave_kernel(Phase::Off);
                let stopped = notice::STOPPED;
                notice::tell(&mut self.notice, NoticeKind::Plain, stopped, cancelled);
                vec![Effect::Cancel]
            }
            // Asked of the kernel once the send has a result, which may end
            // the run.
            Phase::Ready if self.sending => {
                let cancelled = self.cancel_queue();
                self.interrupt_due = true;
                let sent = notice::INTERRUPT_SENT;
                notice::tell(&mut self.notice, NoticeKind::Interrupt, sent, cancelled);
                Vec::new()
            }
            Phase::Ready if self.exec.running().is_some() => {
                let cancelled = self.cancel_queue();
                self.signal_running(cancelled)
            }
            Phase::Off | Phase::Ready | Phase::Dead => {
                // A message and a question keep the keys, and nothing waits
                // behind them.
                if self.message.is_none() && self.question.is_none() {
                    self.notice = Some(Notice::plain(notice::NOTHING_RUNS));
                }
                Vec::new()
            }
        }
    }

    /// Ask for the interrupt of the running cell, after `cancelled` cells were
    /// taken off the queue.
    fn signal_running(&mut self, cancelled: usize) -> Vec<Effect> {
        self.interrupted = true;
        let kind = NoticeKind::Interrupt;
        // A run that went idle has nothing left to interrupt.
        if self.exec.unanswered().is_some() {
            notice::tell(&mut self.notice, kind, notice::WAITING, cancelled);
            return vec![await_reply()];
        }
        notice::tell(&mut self.notice, kind, notice::INTERRUPT_SENT, cancelled);
        vec![
            Effect::Interrupt,
            Effect::Timer {
                timer: Timer::StillRunning,
                after: STILL_RUNNING_AFTER,
            },
        ]
    }

    /// Apply the events put aside, in order, until one of them has the next
    /// cell sent.
    fn release(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        while !self.sending {
            let Some(event) = self.held.pop_front() else {
                break;
            };
            effects.extend(self.apply_event(event));
        }
        effects
    }

    /// Apply what the kernel reported, unless it is about a kernel that is
    /// gone.
    fn apply_event(&mut self, event: KernelEvent) -> Vec<Effect> {
        match self.phase {
            // What the old kernel said comes before the Restarted event, on the
            // same channel, while the restart answers on another one.
            Phase::Restarting => match event {
                KernelEvent::Restarted { .. } => self.restarted(),
                _ => Vec::new(),
            },
            // Left over by a kernel that is gone.
            Phase::Off | Phase::Finding | Phase::Dead => Vec::new(),
            Phase::Starting | Phase::Ready => self.apply_report(event),
        }
    }

    /// Apply what the kernel that runs reported.
    fn apply_report(&mut self, event: KernelEvent) -> Vec<Effect> {
        match event {
            KernelEvent::Iopub(msg) => {
                if let Some(applied) = apply_iopub(&mut self.exec, &mut self.notebook, &msg) {
                    self.changed.extend(applied.changed);
                }
                Vec::new()
            }
            KernelEvent::Status { .. } | KernelEvent::ExecuteReply { .. } => {
                let Some(event) = event.exec_event() else {
                    return Vec::new();
                };
                let applied = self.exec.apply(event);
                // The reply of the running cell ends its interrupt too.
                if applied.cell.is_some() {
                    self.interrupted = false;
                    notice::tidy(&mut self.notice, NoticeKind::Interrupt);
                }
                if !applied.cancelled.is_empty() {
                    let cancelled = applied.cancelled.len();
                    let not_run = notice::not_run(cancelled);
                    self.notice = Some(Notice {
                        // For the end of a save or of a reload, which can take
                        // its place before anyone has seen it.
                        cancelled,
                        ..Notice::plain(format!("Stopped after the failure: {not_run}"))
                    });
                }
                if applied.effect.is_some() {
                    self.send_running()
                } else if self.interrupted && self.exec.unanswered().is_some() {
                    vec![await_reply()]
                } else {
                    Vec::new()
                }
            }
            KernelEvent::Died { exit, stderr_tail } => {
                self.leave_kernel(Phase::Dead);
                self.show(kernel_died_message(exit, &stderr_tail));
                Vec::new()
            }
            KernelEvent::Warning { reason, detail, .. } => {
                let notice = match reason {
                    WarningReason::BadSignature => {
                        "Ignored a kernel message whose signature does not match.".to_owned()
                    }
                    WarningReason::Malformed => {
                        format!("Ignored a kernel message that could not be read: {detail}")
                    }
                    // Europa has no use for the message types it does not know.
                    WarningReason::UnknownType => return Vec::new(),
                };
                notice::tell_unbounded(&mut self.notice, &notice);
                Vec::new()
            }
            KernelEvent::Unresponsive => {
                self.silent = true;
                let words = notice::NOT_RESPONDING;
                notice::tell(&mut self.notice, NoticeKind::Silent, words, 0);
                Vec::new()
            }
            KernelEvent::Responsive => {
                self.hear_again();
                Vec::new()
            }
            // Only a restart, which drops the rest, waits for it.
            KernelEvent::Restarted { .. } => Vec::new(),
        }
    }

    /// Save the results as a key asked for, or say that a save is under way.
    fn save_pressed(&mut self) -> Vec<Effect> {
        if self.work.is_some() {
            let saving = notice::STILL_SAVING;
            notice::tell(&mut self.notice, NoticeKind::Save, saving, 0);
            return Vec::new();
        }
        self.start_save(Then::Stay)
    }

    /// Save the results. Without results to save, only a change by another
    /// program is looked for.
    fn start_save(&mut self, then: Then) -> Vec<Effect> {
        if self.exec.is_dirty() {
            return self.write(false, then);
        }
        let writes = false;
        self.work = Some(Work::Save { writes, then });
        let base = self.base.clone();
        vec![Effect::Check { base }]
    }

    /// Write the notebook as it is now.
    fn write(&mut self, overwrite: bool, then: Then) -> Vec<Effect> {
        let _ = self.exec.apply(ExecEvent::SaveStarted);
        let writes = true;
        self.work = Some(Work::Save { writes, then });
        vec![Effect::Save {
            notebook: self.notebook.clone(),
            base: self.base.clone(),
            overwrite,
        }]
    }

    /// See to the result of a save.
    fn saved(&mut self, result: Result<Baseline, SaveError>) -> Vec<Effect> {
        let Some(Work::Save { writes, then }) = self.work else {
            return Vec::new();
        };
        self.work = None;
        notice::tidy(&mut self.notice, NoticeKind::Save);
        match result {
            Ok(base) => {
                self.base = base;
                let words = if writes {
                    let _ = self.exec.apply(ExecEvent::Saved);
                    notice::SAVED
                } else {
                    notice::NOTHING_TO_SAVE
                };
                match then {
                    Then::Stay => {}
                    Then::SaveAgain if self.exec.is_dirty() => return self.save_and_quit(),
                    Then::QuitIfClean if self.exec.is_dirty() => {
                        self.question = Some(Question::Quit);
                    }
                    Then::QuitIfClean | Then::SaveAgain | Then::Quit => return self.end(),
                }
                notice::tell(&mut self.notice, NoticeKind::Plain, words, 0);
            }
            Err(error @ (SaveError::Changed | SaveError::Gone)) => {
                self.question = Some(Question::Conflict {
                    gone: error == SaveError::Gone,
                    quits: then != Then::Stay,
                    refused: false,
                });
            }
            Err(error @ SaveError::Failed { .. }) => {
                // The overwriting that quitting would have cut off is over.
                if !self.exec.is_dirty() {
                    self.question = None;
                }
                self.show(error.to_string());
            }
        }
        Vec::new()
    }

    /// End the program, or ask first when that would lose something. A save
    /// that is under way is waited for, until `q` is pressed once more.
    fn quit(&mut self) -> Vec<Effect> {
        let unsaved = self.exec.is_dirty();
        match &mut self.work {
            Some(Work::Save { then, .. }) if *then == Then::Stay => {
                *then = Then::QuitIfClean;
                let quitting = notice::QUITTING;
                notice::tell(&mut self.notice, NoticeKind::Save, quitting, 0);
                Vec::new()
            }
            // Overwriting was asked for, and ending now would cut it off.
            Some(Work::Save { writes, then }) if *writes || unsaved => {
                // For when the save ends before the answer.
                *then = Then::QuitIfClean;
                self.question = Some(Question::Quit);
                Vec::new()
            }
            None if unsaved => {
                self.question = Some(Question::Quit);
                Vec::new()
            }
            _ => self.end(),
        }
    }

    /// Save the results and end the program after that.
    fn save_and_quit(&mut self) -> Vec<Effect> {
        let quitting = notice::QUITTING;
        notice::tell(&mut self.notice, NoticeKind::Save, quitting, 0);
        match &mut self.work {
            Some(Work::Save { then, .. }) => {
                *then = Then::SaveAgain;
                Vec::new()
            }
            _ => self.start_save(Then::Quit),
        }
    }

    /// End the program.
    fn end(&mut self) -> Vec<Effect> {
        self.question = None;
        vec![Effect::Quit {
            interrupt: self.interrupts(),
        }]
    }

    /// Take `key` as the answer to `question`. A question can come up while the
    /// user is typing, so a key that it does not name does nothing, except for
    /// `Ctrl-C`.
    fn answer(&mut self, question: Question, key: Key) -> Vec<Effect> {
        match (question, key) {
            (_, Key::Interrupt) => self.interrupt(),
            (Question::Conflict { quits, .. }, Key::Overwrite) if self.work.is_none() => {
                self.question = None;
                if !quits {
                    return self.write(true, Then::Stay);
                }
                let quitting = notice::QUITTING;
                notice::tell(&mut self.notice, NoticeKind::Save, quitting, 0);
                self.write(true, Then::Quit)
            }
            (
                Question::Conflict {
                    gone: false, quits, ..
                },
                Key::Reload,
            ) if self.work.is_none() => {
                // Those cells would go on without a place for their output.
                if self.exec.running().is_some() {
                    self.question = Some(Question::Conflict {
                        gone: false,
                        quits,
                        refused: true,
                    });
                    return Vec::new();
                }
                self.work = Some(Work::Reload);
                vec![Effect::Reload]
            }
            (Question::Conflict { .. }, Key::Close) => {
                self.question = None;
                // What is being read is not wanted any more.
                self.work = None;
                Vec::new()
            }
            (Question::Quit, Key::Save) => {
                self.question = None;
                self.save_and_quit()
            }
            (Question::Quit, Key::Discard) => self.end(),
            (Question::Quit, Key::Close) => {
                self.question = None;
                if let Some(Work::Save { then, .. }) = &mut self.work {
                    *then = Then::Stay;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Put the notebook that was read in place of the open one, or say why it
    /// could not be read. The kernel and its variables stay.
    fn reloaded(
        &mut self,
        result: Result<(Notebook, Baseline), ReadError>,
        painter: &mut dyn CellPainter,
    ) -> Vec<Effect> {
        if self.work != Some(Work::Reload) {
            return Vec::new();
        }
        self.work = None;
        let (notebook, base) = match result {
            Ok(read) => read,
            Err(error) => {
                self.show(error.to_string());
                return Vec::new();
            }
        };
        // The same cell again, or else the one that is in its place now, or the
        // last one.
        let last = notebook.cells.len().saturating_sub(1);
        let follow = |index: usize| {
            let id = self.notebook.cells.get(index).map(Cell::id);
            let same = notebook.cells.iter().position(|cell| Some(cell.id()) == id);
            (same.unwrap_or(index.min(last)), same.is_some())
        };
        let (selected, _) = follow(self.viewer.selected);
        let (cell, same) = follow(self.viewer.position.cell);
        // A line of another cell means nothing.
        let row = if same { self.viewer.position.row } else { 0 };

        self.notebook = notebook;
        self.base = base;
        // Every cell idle and nothing unsaved. What the runs before this still
        // send belongs to outputs that are gone, and finds no cell.
        self.exec = ExecState::default();
        self.changed.clear();
        self.question = None;
        let mut cells = Cells {
            notebook: &self.notebook,
            exec: &self.exec,
            changed: &mut self.changed,
            painter,
        };
        let count = self.notebook.cells.len();
        let position = Position { cell, row };
        self.viewer.reopen(count, selected, position, &mut cells);
        let reloaded = notice::RELOADED;
        notice::tell(&mut self.notice, NoticeKind::Plain, reloaded, 0);
        Vec::new()
    }

    /// Show `text` in place of the cells, instead of any text shown before.
    fn show(&mut self, text: String) {
        self.message = Some(Message::new(text, self.viewer.columns, self.viewer.rows));
    }
}

/// What to say when an environment next to the notebook was passed over,
/// which the user likely meant to use.
fn skipped_venv(found: &Discovery) -> Option<String> {
    let report = found.skipped.iter().find(|report| {
        matches!(report.source, PythonSource::DotVenv | PythonSource::Venv)
            && matches!(report.rejection, Rejection::CannotImport { .. })
    })?;
    Some(format!(
        "{} cannot import ipykernel; using {}",
        report.source,
        found.python.display()
    ))
}

/// Wait for the reply of an interrupted run that went idle.
fn await_reply() -> Effect {
    Effect::Timer {
        timer: Timer::NoReply,
        after: NO_REPLY_AFTER,
    }
}

/// Whether a cell holds code to run.
fn runnable(cell: &Cell) -> bool {
    matches!(cell, Cell::Code(code) if !code.source.text().trim().is_empty())
}

/// Draws cells of a session as they are now.
struct Cells<'a> {
    notebook: &'a Notebook,
    exec: &'a ExecState,
    changed: &'a mut BTreeSet<String>,
    painter: &'a mut dyn CellPainter,
}

impl CellRenderer for Cells<'_> {
    fn render(&mut self, index: usize, options: &RenderOptions) -> Shown {
        let cell = &self.notebook.cells[index];
        // A cell drawn now is up to date, so that settling does not draw it
        // once more.
        self.changed.remove(cell.id());
        let state = self.exec.state(cell.id());
        let language = self.notebook.source_language();
        let cell = self.painter.paint(index, cell, language, state, options);
        Shown { cell, state }
    }
}

/// Apply one message to the session, returning what to do about it.
///
/// A message that does not fit where the session stands changes nothing. What
/// comes from work that was given up can fit the work that took its place, so
/// the caller leaves it out.
pub(crate) fn update(
    session: &mut Session,
    msg: Msg,
    painter: &mut dyn CellPainter,
) -> Vec<Effect> {
    match msg {
        Msg::Key(key) => key_pressed(session, key, painter),
        Msg::Resize {
            columns,
            rows,
            cell_pixels,
        } => {
            let input = Input::Resize {
                columns,
                rows,
                cell_pixels,
            };
            let _ = session.move_view(input, painter);
            if let Some(message) = &mut session.message {
                message.resize(columns, rows);
            }
            Vec::new()
        }
        Msg::Found(Ok(found)) if session.phase == Phase::Finding => {
            if let Some(notice) = skipped_venv(&found) {
                notice::tell_unbounded(&mut session.notice, &notice);
            }
            session.python = Some(found);
            session.phase = Phase::Starting;
            session.launch().map(Effect::Start).into_iter().collect()
        }
        Msg::Found(Err(error)) if session.phase == Phase::Finding => {
            session.leave_kernel(Phase::Off);
            session.show(error.to_string());
            Vec::new()
        }
        Msg::Started(Ok(())) if session.phase == Phase::Starting => {
            session.phase = Phase::Ready;
            // `Ctrl-C` would stop the cell from here on, and not the start.
            notice::tidy(&mut session.notice, NoticeKind::Start);
            if session.exec.running().is_some() {
                session.send_running()
            } else {
                // `00` started the kernel with no cell to run, so no send holds
                // back what it reported meanwhile.
                session.release()
            }
        }
        Msg::Started(Err(error)) if session.phase == Phase::Starting => {
            session.leave_kernel(Phase::Off);
            session.show(error.to_string());
            Vec::new()
        }
        Msg::Sent(result) if session.sending => {
            session.sending = false;
            match result {
                Ok(msg_id) => {
                    session.begin(msg_id);
                    let mut effects = session.release();
                    // Asked for during the send, unless what was put aside
                    // ended the run: a cell sent after it was asked for runs.
                    let due = std::mem::take(&mut session.interrupt_due);
                    if due && !session.sending && session.exec.running().is_some() {
                        effects.extend(session.signal_running(0));
                    }
                    effects
                }
                Err(error) => {
                    session.reset();
                    // A dead kernel is told by the event of its death.
                    if !matches!(error, KernelError::Dead { .. }) {
                        let text = format!("Could not run the cell: {error}");
                        notice::tell_unbounded(&mut session.notice, &text);
                    }
                    session.release()
                }
            }
        }
        // Events can overtake the result of a send, or that of the start, and
        // what they belong to is only known after it.
        Msg::Kernel(event) if session.sending || session.phase == Phase::Starting => {
            session.held.push_back(event);
            Vec::new()
        }
        Msg::Kernel(event) => session.apply_event(event),
        Msg::Timer(Timer::StillRunning) => {
            if session.interrupted && session.exec.running().is_some() {
                let kind = NoticeKind::Interrupt;
                notice::tell_uncounted(&mut session.notice, kind, notice::STILL_RUNNING);
            }
            Vec::new()
        }
        Msg::Timer(Timer::NoReply) => {
            let unanswered = session.exec.unanswered().cloned();
            if let Some(parent) = unanswered.filter(|_| session.interrupted) {
                // ipykernel sends no reply for a run that an interrupt hit
                // while it prepared or cleaned up the cell, so the run ends here
                // and a reply that comes after all changes nothing.
                let applied = session.exec.apply(ExecEvent::Reply {
                    parent,
                    status: ReplyStatus::Aborted,
                });
                session.interrupted = false;
                let cancelled = applied.cancelled.len();
                let kind = NoticeKind::Plain;
                notice::tell(&mut session.notice, kind, notice::NO_RESULT, cancelled);
            }
            Vec::new()
        }
        Msg::RestartFailed(error) if session.phase == Phase::Restarting => {
            // The cells asked for during the restart have no kernel to go to.
            session.leave_kernel(Phase::Dead);
            session.show(error.to_string());
            Vec::new()
        }
        Msg::Found(_) | Msg::Started(_) | Msg::Sent(_) | Msg::RestartFailed(_) => Vec::new(),
        Msg::Saved(result) => session.saved(result),
        Msg::Reloaded(result) => session.reloaded(result, painter),
    }
}

fn key_pressed(session: &mut Session, key: Key, painter: &mut dyn CellPainter) -> Vec<Effect> {
    // Any key parts the two presses of a pair, except the second one.
    let pending = session.pending.take();
    // A message takes the keys for itself, and the notice waits behind it.
    if let Some(message) = &mut session.message {
        match key {
            Key::Quit | Key::Close => session.message = None,
            Key::Down => message.scroll(true, session.viewer.rows),
            Key::Up => message.scroll(false, session.viewer.rows),
            Key::Interrupt => return session.interrupt(),
            _ => {}
        }
        return Vec::new();
    }
    // So does a question, and the notice that came meanwhile shows after it.
    if let Some(question) = session.question {
        session.viewer.pending_g = false;
        return session.answer(question, key);
    }
    session.notice = None;
    // The viewer moves on the movement keys, and only ends a pending `g` on
    // the keys that run, interrupt, restart or save.
    let quit = session.move_view(Input::Key(key), painter) == viewer::Effect::Quit;
    match key {
        Key::RunCell => session.run(false),
        Key::RunAll => session.run(true),
        Key::Interrupt => session.interrupt(),
        Key::InterruptPrefix | Key::RestartPrefix if pending != Some(key) => {
            session.pending = Some(key);
            Vec::new()
        }
        Key::InterruptPrefix => session.interrupt(),
        Key::RestartPrefix => session.restart(),
        Key::Save | Key::SaveChord => session.save_pressed(),
        _ if quit => session.quit(),
        _ => Vec::new(),
    }
}

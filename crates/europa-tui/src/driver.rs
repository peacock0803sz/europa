//! One turn of the event loop, which needs no terminal.

use std::sync::Arc;
use std::time::Duration;

use europa_core::{Cell, CellExecState, RenderOptions, RenderedCell, SourceLanguage};
use ratatui::crossterm::event::{self, Event as TerminalEvent};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

use crate::image_view::ImageRenderer;
use crate::keymap;
#[cfg(test)]
use crate::runner::KernelSender;
use crate::runner::{Backend, Runner};
use crate::session::{self, CellPainter, Effect, Msg, Session};
use crate::viewer_view::Screen;

/// Frames of new output are at least this far apart, about 30 a second.
const FRAME_TIME: Duration = Duration::from_millis(33);

/// The longest pause after a frame of new output. Writing a frame blocks for
/// as long as nothing reads the terminal, and output must not stay off the
/// screen for longer because of that.
const MAX_PAUSE: Duration = Duration::from_secs(1);

/// The most kernel events one turn applies, about ten frames of what a kernel
/// that prints without pause sends.
const EVENTS_PER_TURN: usize = 1000;

/// One value on the input channel.
#[derive(Debug)]
pub(crate) enum Event {
    /// The terminal reported something.
    Terminal(event::Event),
    /// The terminal can no longer be read.
    InputFailed(std::io::Error),
    /// A signal asks the program to end.
    Signal(i32),
    /// An effect ended, which counts only while `work` is the latest.
    Done { work: u64, msg: Msg },
    /// Work on the notebook file ended, which counts only while `number` is the
    /// latest.
    File { number: u64, msg: Msg },
}

/// What the loop does after a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Turn {
    /// Draw a frame, and report its end with [`Driver::drew`].
    Draw,
    /// Go on without drawing.
    Wait,
    /// The user quits.
    Quit {
        /// Interrupt the running cell before shutting the kernel down.
        interrupt: bool,
    },
    /// A signal ends the program.
    Signal(i32),
    /// The terminal can no longer be used, for this reason.
    InputLost(String),
}

/// When the next frame of new output may be drawn.
#[derive(Debug, Default)]
pub(crate) struct Pace {
    /// The earliest time of the next frame, or none when any time will do.
    next: Option<Instant>,
}

impl Pace {
    /// Whether a frame may be drawn at `now`.
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now >= next)
    }

    /// A frame was drawn from `started` to `ended`. The next one waits the
    /// frame time, or twice what this one took when that is longer, so that
    /// slow frames still leave time for keys. It never waits more than
    /// [`MAX_PAUSE`].
    pub(crate) fn drew(&mut self, started: Instant, ended: Instant) {
        let took = ended.saturating_duration_since(started);
        self.next = Some(ended + (took * 2).clamp(FRAME_TIME, MAX_PAUSE));
    }

    /// The earliest time of the next frame, or none when any time will do.
    pub(crate) fn next(&self) -> Option<Instant> {
        self.next
    }
}

/// The session, the effects it asks for and the frames to draw.
pub(crate) struct Driver<B: Backend> {
    session: Session,
    runner: Runner<B>,
    events: UnboundedReceiver<Event>,
    kernel_events: UnboundedReceiver<(u64, Msg)>,
    images: ImageRenderer,
    pace: Pace,
    /// Whether something changed since the cells were last drawn.
    dirty: bool,
    /// When the cells of the frame being drawn were drawn again, or none when
    /// the frame holds them as they were.
    settled: Option<Instant>,
}

impl<B: Backend> Driver<B> {
    /// A driver for `session`, and the sender of its input channel.
    ///
    /// The first turn draws without waiting for input.
    pub(crate) fn new(
        session: Session,
        backend: Arc<B>,
        images: ImageRenderer,
    ) -> (Self, UnboundedSender<Event>) {
        let (events, events_in) = mpsc::unbounded_channel();
        let (kernel_events, kernel_events_in) = mpsc::unbounded_channel();
        let driver = Driver {
            session,
            runner: Runner::new(backend, events.clone(), kernel_events),
            events: events_in,
            kernel_events: kernel_events_in,
            images,
            pace: Pace::default(),
            dirty: true,
            settled: None,
        };
        (driver, events)
    }

    /// Apply what arrived, or wait for it, and say what comes next.
    ///
    /// Inputs are read before the events of the kernel, so that keys are not
    /// held back by output. A key or a resize asks for a frame at once, and
    /// other changes once the frame time has passed.
    pub(crate) async fn turn(&mut self) -> Turn {
        let mut keyed = false;
        let mut batch = Vec::new();
        let wake = self.pace.next().unwrap_or_else(Instant::now);
        tokio::select! {
            biased;
            Some(event) = self.events.recv() => {
                if let Some(end) = self.inputs(event, &mut keyed) {
                    return end;
                }
            }
            _ = self.kernel_events.recv_many(&mut batch, EVENTS_PER_TURN) => {
                for (heard, msg) in batch.drain(..) {
                    // What a kernel that was given up still says.
                    if self.runner.hears() != Some(heard) {
                        continue;
                    }
                    if let Some(end) = self.apply(msg) {
                        return end;
                    }
                }
            }
            () = tokio::time::sleep_until(wake), if self.dirty => {}
        }
        // Checked after any branch: a kernel that never pauses would keep the
        // timer from being reached.
        let now = Instant::now();
        if self.dirty && self.pace.due(now) {
            let mut painter = ImagePainter {
                language: self.session.notebook.source_language(),
                images: &mut self.images,
            };
            self.session.settle(&mut painter);
            self.dirty = false;
            self.settled = Some(now);
            Turn::Draw
        } else if keyed {
            Turn::Draw
        } else {
            Turn::Wait
        }
    }

    /// The frame that [`Turn::Draw`] asked for ended at `ended`.
    pub(crate) fn drew(&mut self, ended: Instant) {
        // Only frames of new output are paced. Counting the others would put
        // the next one off for as long as a key is held down.
        if let Some(started) = self.settled.take() {
            self.pace.drew(started, ended);
        }
    }

    /// What to draw, and the renderer to draw its images with.
    pub(crate) fn parts(&mut self) -> (Screen<'_>, &mut ImageRenderer) {
        (self.session.screen(), &mut self.images)
    }

    /// Apply `first` and every other input that has arrived, returning how
    /// the loop ends if one of them ends it. Sets `keyed` when one of them is a
    /// key or a resize.
    fn inputs(&mut self, first: Event, keyed: &mut bool) -> Option<Turn> {
        let mut next = Some(first);
        while let Some(event) = next {
            if let Some(end) = self.input(event, keyed) {
                return Some(end);
            }
            next = self.events.try_recv().ok();
        }
        None
    }

    fn input(&mut self, event: Event, keyed: &mut bool) -> Option<Turn> {
        let msg = match event {
            Event::Terminal(TerminalEvent::Key(key)) => {
                let key = keymap::key_from(key)?;
                *keyed = true;
                Msg::Key(key)
            }
            Event::Terminal(TerminalEvent::Resize(columns, rows)) => {
                *keyed = true;
                self.images.on_resize();
                Msg::Resize {
                    columns,
                    rows,
                    cell_pixels: self.images.cell_pixels(),
                }
            }
            Event::Terminal(_) => return None,
            // The result of work that was given up.
            Event::Done { work, .. } if work != self.runner.work() => return None,
            Event::File { number, .. } if number != self.runner.file() => return None,
            Event::Done { msg, .. } | Event::File { msg, .. } => msg,
            Event::InputFailed(error) => return Some(Turn::InputLost(error.to_string())),
            Event::Signal(number) => return Some(Turn::Signal(number)),
        };
        self.apply(msg)
    }

    /// Give `msg` to the session and start what it asks for. A quit ends the
    /// loop at once, leaving what has not been applied.
    fn apply(&mut self, msg: Msg) -> Option<Turn> {
        let mut painter = ImagePainter {
            language: self.session.notebook.source_language(),
            images: &mut self.images,
        };
        let effects = session::update(&mut self.session, msg, &mut painter);
        self.dirty = true;
        for effect in effects {
            match effect {
                Effect::Quit { interrupt } => return Some(Turn::Quit { interrupt }),
                effect => self.runner.run(effect),
            }
        }
        None
    }

    /// The session, for tests to look into.
    #[cfg(test)]
    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    /// A sender of the kernel channel, for tests to fill it.
    #[cfg(test)]
    pub(crate) fn kernel_sender(&self) -> KernelSender {
        self.runner.kernel_sender()
    }

    /// Whether ending has a running cell to interrupt.
    pub(crate) fn interrupts(&self) -> bool {
        self.session.interrupts()
    }

    /// Stop the kernel, returning the number of a signal that arrives before it
    /// is gone.
    pub(crate) async fn stop(&mut self, interrupt: bool) -> Option<i32> {
        let events = &mut self.events;
        let signal = async {
            loop {
                match events.recv().await {
                    Some(Event::Signal(number)) => return number,
                    Some(_) => {}
                    // The runner keeps a sender, so this does not happen.
                    None => return std::future::pending().await,
                }
            }
        };
        tokio::select! {
            biased;
            () = self.runner.stop(interrupt) => None,
            number = signal => Some(number),
        }
    }
}

/// Draws cells for the terminal, keeping the pixels of their images.
pub(crate) struct ImagePainter<'a> {
    /// How code source is highlighted.
    pub(crate) language: SourceLanguage,
    /// Renderer that keeps the decoded pixels.
    pub(crate) images: &'a mut ImageRenderer,
}

impl CellPainter for ImagePainter<'_> {
    fn paint(
        &mut self,
        index: usize,
        cell: &Cell,
        state: CellExecState,
        options: &RenderOptions,
    ) -> RenderedCell {
        crate::cell_display::cell_display(
            cell,
            index + 1,
            self.language,
            state,
            options,
            &mut |source, image| {
                self.images.insert(source, image);
            },
        )
    }
}

//! One turn of the event loop, which needs no terminal.

use std::io;
use std::sync::Arc;

use europa_core::{Cell, CellExecState, KernelEvent, RenderOptions, RenderedCell, SourceLanguage};
use ratatui::crossterm::event::{self, Event as TerminalEvent};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

use crate::image_view::ImageRenderer;
use crate::keymap;
use crate::runner::{Backend, Runner};
use crate::session::{self, CellPainter, Effect, Msg, Session};
use crate::viewer_view::Screen;

/// One value on the input channel.
#[derive(Debug)]
pub(crate) enum Event {
    /// The terminal reported something.
    Terminal(event::Event),
    /// The terminal can no longer be read.
    InputFailed(io::Error),
    /// A signal asks the program to end.
    Signal(i32),
    /// An effect ended.
    Done(Msg),
}

/// What the loop does after a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// The input can no longer be read.
    InputLost,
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
        let _ = now;
        todo!()
    }

    /// A frame was drawn from `started` to `ended`.
    pub(crate) fn drew(&mut self, started: Instant, ended: Instant) {
        let _ = (started, ended);
        todo!()
    }

    /// The earliest time of the next frame, or none when any time will do.
    pub(crate) fn next(&self) -> Option<Instant> {
        todo!()
    }
}

/// The session, the effects it asks for and the frames to draw.
pub(crate) struct Driver<B: Backend> {
    session: Session,
    runner: Runner<B>,
    events: UnboundedReceiver<Event>,
    kernel_events: UnboundedReceiver<KernelEvent>,
    images: ImageRenderer,
    pace: Pace,
    /// Whether something changed since the cells were last drawn.
    dirty: bool,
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
        };
        (driver, events)
    }

    /// Apply what arrived, or wait for it, and say what comes next.
    ///
    /// Inputs are read before the events of the kernel, so that keys are not
    /// held back by output.
    pub(crate) async fn turn(&mut self) -> Turn {
        if !self.dirty {
            let end = tokio::select! {
                biased;
                Some(event) = self.events.recv() => self.inputs(event),
                Some(event) = self.kernel_events.recv() => self.apply(Msg::Kernel(event)),
            };
            if let Some(end) = end {
                return end;
            }
        }
        if !self.dirty {
            return Turn::Wait;
        }
        let mut painter = ImagePainter {
            language: self.session.notebook.source_language(),
            images: &mut self.images,
        };
        self.session.settle(&mut painter);
        self.dirty = false;
        Turn::Draw
    }

    /// The frame that [`Turn::Draw`] asked for ended at `ended`.
    pub(crate) fn drew(&mut self, ended: Instant) {
        // Frames are not paced yet.
        let _ = ended;
    }

    /// What to draw, and the renderer to draw its images with.
    pub(crate) fn parts(&mut self) -> (Screen<'_>, &mut ImageRenderer) {
        (self.session.screen(), &mut self.images)
    }

    /// Apply `first` and every other input that has arrived, returning how
    /// the loop ends if one of them ends it.
    fn inputs(&mut self, first: Event) -> Option<Turn> {
        let mut next = Some(first);
        while let Some(event) = next {
            if let Some(end) = self.input(event) {
                return Some(end);
            }
            next = self.events.try_recv().ok();
        }
        None
    }

    fn input(&mut self, event: Event) -> Option<Turn> {
        let msg = match event {
            Event::Terminal(TerminalEvent::Key(key)) => Msg::Key(keymap::key_from(key)?),
            Event::Terminal(TerminalEvent::Resize(columns, rows)) => {
                self.images.on_resize();
                Msg::Resize {
                    columns,
                    rows,
                    cell_pixels: self.images.cell_pixels(),
                }
            }
            Event::Terminal(_) => return None,
            Event::Done(msg) => msg,
            Event::InputFailed(_) => return Some(Turn::InputLost),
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

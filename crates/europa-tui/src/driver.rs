//! One turn of the event loop, which needs no terminal.

use std::io;
use std::sync::Arc;

use europa_core::{Cell, CellExecState, KernelEvent, RenderOptions, RenderedCell, SourceLanguage};
use ratatui::crossterm;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

use crate::image_view::ImageRenderer;
use crate::runner::{Backend, Runner};
use crate::session::{CellPainter, Msg, Session};
use crate::viewer_view::Screen;

/// One value on the input channel.
#[derive(Debug)]
pub(crate) enum Event {
    /// The terminal reported something.
    Terminal(crossterm::event::Event),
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
    pub(crate) async fn turn(&mut self) -> Turn {
        todo!()
    }

    /// The frame that [`Turn::Draw`] asked for ended at `ended`.
    pub(crate) fn drew(&mut self, ended: Instant) {
        let _ = ended;
        todo!()
    }

    /// What to draw, and the renderer to draw its images with.
    pub(crate) fn parts(&mut self) -> (Screen<'_>, &mut ImageRenderer) {
        todo!()
    }

    /// Stop the kernel, returning the number of a signal that arrives before it
    /// is gone.
    pub(crate) async fn stop(&mut self, interrupt: bool) -> Option<i32> {
        let _ = interrupt;
        todo!()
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

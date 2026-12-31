//! Startup, the threads that read the terminal and the signals, and drawing.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;

use europa_core::{ImageProtocolChoice, RenderOptions};
use ratatui::crossterm::event;
use ratatui::{DefaultTerminal, Terminal};
use signal_hook::iterator::Signals;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

use crate::driver::{Driver, Event, ImagePainter, Turn};
use crate::exit::{EX_DATAERR, EX_IOERR, EX_NOINPUT};
use crate::image_view::{clear_screen, ImageRenderer};
use crate::runner::{Backend, LocalBackend};
use crate::session::Session;
use crate::viewer_view::{placements, view, Screen};

/// Run the viewer for `args`, returning the exit code.
pub(crate) fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let path = match crate::cli::parse(args) {
        Ok(path) => path,
        Err(code) => return code,
    };
    // The kernel runs in the directory of the notebook, which has to be named
    // from the root for that.
    let path = match std::path::absolute(&path) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("europa: {}: {error}", path.display());
            return ExitCode::from(EX_NOINPUT);
        }
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("europa: {}: {error}", path.display());
            return ExitCode::from(EX_NOINPUT);
        }
    };
    let notebook = match europa_core::parse(&bytes) {
        Ok(notebook) => notebook,
        Err(error) => {
            eprintln!("europa: {}: {error}", path.display());
            return ExitCode::from(EX_DATAERR);
        }
    };
    if !std::io::stdin().is_terminal() {
        eprintln!("europa: standard input is not a terminal");
        return ExitCode::from(EX_IOERR);
    }
    if !std::io::stdout().is_terminal() {
        eprintln!("europa: standard output is not a terminal");
        return ExitCode::from(EX_IOERR);
    }
    let signals = match Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ]) {
        Ok(signals) => signals,
        Err(error) => {
            eprintln!("europa: cannot handle signals: {error}");
            return ExitCode::from(EX_IOERR);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("europa: cannot start the async runtime: {error}");
            return ExitCode::from(EX_IOERR);
        }
    };
    // Before `try_init`, whose hook then restores the terminal before a panic
    // is written.
    crate::panic_hook::install();
    let mut terminal = match ratatui::try_init() {
        Ok(terminal) => terminal,
        Err(_) => {
            ratatui::restore();
            return ExitCode::from(EX_IOERR);
        }
    };
    // Asks the terminal before the input thread starts reading from it.
    let mut images = ImageRenderer::new(ImageProtocolChoice::Auto);
    let size = match terminal.size() {
        Ok(size) => size,
        Err(_) => {
            ratatui::restore();
            return ExitCode::from(EX_IOERR);
        }
    };
    let mut options =
        RenderOptions::new(std::num::NonZeroU16::new(size.width.max(1)).expect("non-zero"));
    options.background = images.background();
    options.cell_pixels = images.cell_pixels();
    let language = notebook.source_language();
    let mut painter = ImagePainter {
        language,
        images: &mut images,
    };
    let session = Session::open(
        notebook,
        &path,
        size.width,
        size.height,
        options,
        &mut painter,
    );
    let (mut driver, input) = Driver::new(session, Arc::new(LocalBackend::new(path)), images);
    watch(input, signals);
    let end = runtime.block_on(run_loop(&mut terminal, &mut driver));
    // `ratatui::restore` prints a failure to standard error, which panics when
    // the window was closed, and the program would abort.
    let _ = ratatui::try_restore();
    // Restoring leaves the cursor hidden until the terminal is dropped, and the
    // kernel can take seconds to end.
    if terminal.show_cursor().is_err() {
        // Dropping it would try again, and print the failure too.
        std::mem::forget(terminal);
    }
    let (interrupt, code) = match end {
        Turn::Quit { interrupt } => (interrupt, ExitCode::SUCCESS),
        // The signal thread has killed the kernels, so nothing is waited for.
        Turn::Signal(number) => return signalled(number),
        _ => (driver.interrupts(), ExitCode::from(EX_IOERR)),
    };
    match runtime.block_on(driver.stop(interrupt)) {
        Some(number) => signalled(number),
        None => code,
    }
}

/// The exit code of a program that the signal `number` ended.
fn signalled(number: i32) -> ExitCode {
    ExitCode::from((128 + number) as u8)
}

/// Send what the terminal and the signals report to the loop, each from a
/// thread of its own because both block while waiting.
fn watch(input: UnboundedSender<Event>, mut signals: Signals) {
    let keys = input.clone();
    std::thread::spawn(move || loop {
        match event::read() {
            Ok(event) => {
                if keys.send(Event::Terminal(event)).is_err() {
                    break;
                }
            }
            Err(_) => {
                let _ = keys.send(Event::InputFailed);
                break;
            }
        }
    });
    std::thread::spawn(move || {
        for signal in signals.forever() {
            // Killed from here, because the loop may be busy drawing.
            europa_kernel::kill_all_kernels();
            if input.send(Event::Signal(signal)).is_err() {
                break;
            }
        }
    });
}

/// Turn the loop and draw its frames until one of its turns ends it.
async fn run_loop<B: Backend>(terminal: &mut DefaultTerminal, driver: &mut Driver<B>) -> Turn {
    let mut failures = 0;
    loop {
        match driver.turn().await {
            Turn::Draw => {
                let (screen, images) = driver.parts();
                match draw_frame(terminal, &screen, images) {
                    Ok(()) => failures = 0,
                    Err(_) => failures += 1,
                }
                // A terminal that cannot be written ends the program like one
                // that cannot be read.
                if failures >= 2 {
                    return Turn::InputLost;
                }
                driver.drew(Instant::now());
            }
            Turn::Wait => {}
            end => return end,
        }
    }
}

/// Draw a frame, and once more with half-blocks for its images when writing it
/// fails.
pub(crate) fn draw_frame<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    screen: &Screen<'_>,
    renderer: &mut ImageRenderer,
) -> Result<(), B::Error> {
    if renderer.placements_changed(&placements(screen)) {
        clear_screen(terminal)?;
    }
    let failed = terminal
        .draw(|frame| view(screen, frame.buffer_mut(), renderer))
        .is_err();
    if failed {
        renderer.fall_back_visible();
        clear_screen(terminal)?;
        terminal.draw(|frame| view(screen, frame.buffer_mut(), renderer))?;
    }
    Ok(())
}

//! What a panic leaves behind.

use ratatui::crossterm::{cursor, execute};

/// Kill the kernels when a thread panics and do `cleanup`, and end the program
/// when the thread is not the one that called this.
///
/// Without ending it, the loop would go on drawing on a terminal that the
/// panic already restored. Call it before `ratatui::try_init`, whose hook then
/// runs first and restores the terminal before the panic message is written.
pub(crate) fn install(cleanup: impl Fn() + Send + Sync + 'static) {
    let installed = std::thread::current().id();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        europa_kernel::kill_all_kernels();
        previous(info);
        // After the message, as this can take a second.
        cleanup();
        if std::thread::current().id() != installed {
            // Restoring the terminal leaves the cursor hidden. Dropping the
            // terminal shows it again, which exiting from here skips.
            let _ = execute!(std::io::stdout(), cursor::Show);
            std::process::exit(101);
        }
    }));
}

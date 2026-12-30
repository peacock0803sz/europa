//! What a panic leaves behind.

/// Kill the kernels when a thread panics, and end the program when the thread
/// is not the one that called this.
///
/// Call it before `ratatui::try_init`, whose hook then runs first and restores
/// the terminal before the panic message is written.
pub(crate) fn install() {
    todo!()
}

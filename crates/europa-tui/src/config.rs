//! The configuration file of Europa.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A configuration file that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigError {
    /// The file that was read.
    pub(crate) path: PathBuf,
    /// What is wrong with it.
    pub(crate) reason: String,
}

/// Where the configuration file is, from the values of `XDG_CONFIG_HOME` and
/// `HOME`.
pub(crate) fn path(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let _ = (xdg, home);
    todo!()
}

/// Take `kernel.python` out of the text of a configuration file, or say what
/// is wrong with the text.
pub(crate) fn parse(text: &str) -> Result<Option<PathBuf>, String> {
    let _ = text;
    todo!()
}

/// Read `kernel.python` from the configuration file at `path`, which need not
/// exist.
pub(crate) fn read(path: &Path) -> Result<Option<PathBuf>, ConfigError> {
    let _ = path;
    todo!()
}

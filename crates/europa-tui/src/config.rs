//! The configuration file of Europa.

use std::path::PathBuf;

/// A configuration file that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigError {
    /// The file that was read.
    pub(crate) path: PathBuf,
    /// What is wrong with it.
    pub(crate) reason: String,
}

//! The configuration file of Europa.

use std::ffi::OsString;
use std::io::ErrorKind;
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
/// `HOME`. A relative value does not count, as the XDG specification asks.
pub(crate) fn path(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute =
        |value: Option<OsString>| value.map(PathBuf::from).filter(|dir| dir.is_absolute());
    let base = absolute(xdg).or_else(|| absolute(home).map(|home| home.join(".config")))?;
    Some(base.join("europa").join("config.toml"))
}

/// Take `kernel.python` out of the text of a configuration file, or say what
/// is wrong with the text.
///
/// The other settings are left alone, so that a file written for them still
/// works.
pub(crate) fn parse(text: &str) -> Result<Option<PathBuf>, String> {
    let table: toml::Table = text
        .parse()
        .map_err(|error: toml::de::Error| error.to_string())?;
    let Some(kernel) = table.get("kernel") else {
        return Ok(None);
    };
    let Some(kernel) = kernel.as_table() else {
        return Err("kernel is not a table".to_owned());
    };
    match kernel.get("python") {
        None => Ok(None),
        Some(toml::Value::String(python)) => Ok(Some(PathBuf::from(python))),
        Some(_) => Err("kernel.python is not a string".to_owned()),
    }
}

/// Read `kernel.python` from the configuration file at `path`, which need not
/// exist.
pub(crate) fn read(path: &Path) -> Result<Option<PathBuf>, ConfigError> {
    let unusable = |reason: String| ConfigError {
        path: path.to_path_buf(),
        reason,
    };
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(unusable),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unusable(error.to_string())),
    }
}

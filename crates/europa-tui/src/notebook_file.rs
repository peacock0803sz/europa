//! The file of the open notebook: reading it, and noticing what other programs
//! do to it.
//!
//! Nothing else in this crate touches that file. These calls block, so the
//! runner makes them from a thread of their own.

use std::fs::{File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use europa_core::{Notebook, ParseError};
use sha2::{Digest, Sha256};

/// The notebook file as Europa last read or wrote it. A file that differs was
/// changed by another program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Baseline {
    modified: SystemTime,
    len: u64,
    /// For writing the file again after it was deleted. The default mode would
    /// show a private notebook to others.
    mode: u32,
    /// Decides whether a file is overwritten without asking, so two contents
    /// must not be taken for the same.
    digest: [u8; 32],
}

impl Baseline {
    /// A file with `metadata` that holds `bytes`.
    fn new(metadata: &Metadata, bytes: &[u8]) -> io::Result<Baseline> {
        Ok(Baseline {
            modified: metadata.modified()?,
            len: bytes.len() as u64,
            mode: mode(metadata),
            digest: Sha256::digest(bytes).into(),
        })
    }

    /// A file that held `bytes` at `modified`, for tests without one.
    #[cfg(test)]
    pub(crate) fn of(bytes: &[u8], modified: SystemTime) -> Baseline {
        Baseline {
            modified,
            len: bytes.len() as u64,
            mode: 0o644,
            digest: Sha256::digest(bytes).into(),
        }
    }
}

/// The permission bits of a file, without its type.
fn mode(metadata: &Metadata) -> u32 {
    metadata.permissions().mode() & 0o7777
}

/// Why the notebook was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SaveError {
    /// Another program changed the file, or it cannot be read to tell.
    Changed,
    /// The file is gone.
    Gone,
    /// The file cannot be written.
    Failed {
        /// The notebook file.
        path: PathBuf,
        /// What went wrong.
        reason: String,
    },
}

/// Why the notebook was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadError {
    /// The notebook file.
    pub(crate) path: PathBuf,
    /// What went wrong.
    pub(crate) cause: ReadCause,
}

/// What went wrong while reading a notebook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadCause {
    /// The file cannot be read, for this reason.
    Io(String),
    /// What it holds is not a notebook.
    Parse(ParseError),
}

impl std::fmt::Display for ReadCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(reason) => f.write_str(reason),
            Self::Parse(error) => error.fmt(f),
        }
    }
}

/// The file of the open notebook.
#[derive(Debug, Clone)]
pub(crate) struct NotebookFile {
    path: PathBuf,
}

impl NotebookFile {
    /// The file at the absolute `path`, which is not touched yet.
    pub(crate) fn new(path: PathBuf) -> NotebookFile {
        NotebookFile { path }
    }

    /// Read the notebook, and what tells a later change of its file.
    pub(crate) fn read(&self) -> Result<(Notebook, Baseline), ReadError> {
        let failed = |cause| ReadError {
            path: self.path.clone(),
            cause,
        };
        let unreadable = |error: io::Error| failed(ReadCause::Io(error.to_string()));
        let mut file = File::open(&self.path).map_err(unreadable)?;
        // Before the bytes: a program that writes in between leaves a later
        // time, which the next check notices.
        let metadata = file.metadata().map_err(unreadable)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(unreadable)?;
        let base = Baseline::new(&metadata, &bytes).map_err(unreadable)?;
        let notebook =
            europa_core::parse(&bytes).map_err(|error| failed(ReadCause::Parse(error)))?;
        Ok((notebook, base))
    }

    /// Look for a change by another program since `base`, and return what to
    /// compare with next time when there is none.
    ///
    /// A file that was only touched, or replaced by one that holds the same, is
    /// not a change. It is read only when its time differs and its size does not.
    pub(crate) fn check(&self, base: &Baseline) -> Result<Baseline, SaveError> {
        let metadata = std::fs::metadata(&self.path).map_err(|error| match error.kind() {
            ErrorKind::NotFound => SaveError::Gone,
            _ => SaveError::Changed,
        })?;
        // Reading a pipe would wait for what is written to it.
        if !metadata.is_file() {
            return Err(self.failed(NO_REGULAR_FILE));
        }
        let modified = metadata.modified().map_err(|_| SaveError::Changed)?;
        if metadata.len() != base.len {
            return Err(SaveError::Changed);
        }
        if modified == base.modified {
            return Ok(base.clone());
        }
        let bytes = std::fs::read(&self.path).map_err(|_| SaveError::Changed)?;
        // With the time from before the bytes were read, as in `read`.
        let now = Baseline::new(&metadata, &bytes).map_err(|_| SaveError::Changed)?;
        if now.digest == base.digest {
            Ok(now)
        } else {
            Err(SaveError::Changed)
        }
    }

    fn failed(&self, reason: impl Into<String>) -> SaveError {
        SaveError::Failed {
            path: self.path.clone(),
            reason: reason.into(),
        }
    }
}

/// Why a pipe, a directory or a device is not written.
const NO_REGULAR_FILE: &str = "It is not a regular file.";

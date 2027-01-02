//! The file of the open notebook: reading and writing it, and noticing what
//! other programs do to it.
//!
//! Nothing else in this crate touches that file. These calls block, so the
//! runner makes them from a thread of their own.

use std::fs::{File, Metadata, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{fchown, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use europa_core::{Notebook, ParseError};
use sha2::{Digest, Sha256};
use tempfile::TempPath;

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

impl std::fmt::Display for SaveError {
    /// Write the message that is shown in place of the cells when the file
    /// cannot be written. The other two are asked about instead.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed => f.write_str("Another program changed the file."),
            Self::Gone => f.write_str("The file is gone."),
            Self::Failed { path, reason } => write!(
                f,
                "Cannot save {}:\n{reason}\n\n\
                 Nothing was written, and any unsaved results are still only in \
                 memory. Fix the cause, then press s to save again.",
                path.display()
            ),
        }
    }
}

/// Why the notebook was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadError {
    /// The notebook file.
    pub(crate) path: PathBuf,
    /// What went wrong.
    pub(crate) cause: ReadCause,
}

impl std::fmt::Display for ReadError {
    /// Write the message that is shown in place of the cells when the file
    /// cannot be read again. At startup there is no screen yet, and the cause
    /// alone goes to standard error.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { path, cause } = self;
        write!(
            f,
            "Cannot reload {}:\n{cause}\n\n\
             The notebook on screen and its unsaved results are kept.",
            path.display()
        )
    }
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
    /// Shared by the clones, so that the end of Europa finds the save that
    /// another thread is busy with.
    unfinished: Arc<Mutex<Unfinished>>,
}

impl NotebookFile {
    /// The file at the absolute `path`, which is not touched yet.
    pub(crate) fn new(path: PathBuf) -> NotebookFile {
        NotebookFile {
            path,
            unfinished: Arc::default(),
        }
    }

    /// The absolute path it was given.
    pub(crate) fn path(&self) -> &Path {
        &self.path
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

    /// Write `notebook` to the file, and return what tells a later change.
    ///
    /// Nothing is written when another program changed the file since `base`,
    /// unless `overwrite` is set. The file holds either what it held or the
    /// whole notebook, whatever stops the save.
    pub(crate) fn save(
        &self,
        notebook: &Notebook,
        base: &Baseline,
        overwrite: bool,
    ) -> Result<Baseline, SaveError> {
        self.save_with(notebook, base, overwrite, |file, bytes| {
            file.write_all(bytes)
        })
    }

    /// [`NotebookFile::save`] with `fill` to write the bytes, which tests let
    /// fail or stop halfway. That otherwise takes a disk that is full or stuck.
    pub(crate) fn save_with(
        &self,
        notebook: &Notebook,
        base: &Baseline,
        overwrite: bool,
        fill: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    ) -> Result<Baseline, SaveError> {
        if !overwrite {
            self.check(base)?;
        }
        let bytes = europa_core::serialize(notebook).into_bytes();
        self.replace(base, &bytes, fill)
            .map_err(|error| self.failed(error.to_string()))
    }

    /// Put a new file that holds `bytes` in place of the notebook file.
    ///
    /// Renaming over the old file is a single step to everyone who looks, while
    /// writing into it could stop halfway.
    fn replace(
        &self,
        base: &Baseline,
        bytes: &[u8],
        fill: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    ) -> io::Result<Baseline> {
        // A link would be replaced itself, and its target left as it was.
        let target = follow(&self.path)?;
        let old = match std::fs::metadata(&target) {
            Ok(old) => Some(old),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(old) = &old {
            // Asked first, as opening a pipe would wait for its reader.
            if !old.is_file() {
                return Err(io::Error::other(NO_REGULAR_FILE));
            }
            // Renaming only asks whether the directory may be written, and
            // would replace a file that is read only.
            OpenOptions::new().write(true).open(&target)?;
        }
        let mut file = self.make_temp(target.parent().unwrap_or(&target))?;
        let filled = fill(&mut file, bytes)
            .and_then(|()| finish(&file, old.as_ref(), base.mode))
            .and_then(|written| Baseline::new(&written, bytes));
        // Held until the end, so that `abandon` waits for the rename. The file is
        // out of its reach by now, and would stay if Europa ended in between.
        let mut unfinished = lock(&self.unfinished);
        let temp = unfinished.temp.take();
        let saved = filled?;
        let temp = temp.ok_or_else(ending)?;
        temp.persist(&target).map_err(|error| error.error)?;
        Ok(saved)
    }

    /// Make the file in `dir` that is to replace the notebook, and put it where
    /// [`NotebookFile::abandon`] finds it.
    fn make_temp(&self, dir: &Path) -> io::Result<File> {
        let mut unfinished = lock(&self.unfinished);
        if unfinished.closed {
            return Err(ending());
        }
        // A name of its own, as the name of the notebook with something added
        // could be longer than a name may be.
        let (file, temp) = tempfile::Builder::new()
            .prefix(".europa-")
            .suffix(".tmp")
            .make_in(dir, |path| {
                let mut private = OpenOptions::new();
                private.write(true).create_new(true).mode(0o600).open(path)
            })
            .map_err(|error| {
                // The user knows nothing of this file, but can tell what is
                // wrong with the directory.
                io::Error::new(error.kind(), format!("{}: {error}", dir.display()))
            })?
            .into_parts();
        unfinished.temp = Some(temp);
        Ok(file)
    }

    /// Remove what a save in progress left beside the notebook, and let none
    /// write anything from now on. Called when Europa ends.
    ///
    /// Takes a second at most, after which the file can stay: on a disk that
    /// does not answer, making or removing it does not end.
    pub(crate) fn abandon(&self) {
        let unfinished = Arc::clone(&self.unfinished);
        let (done, removed) = mpsc::channel();
        let removing = std::thread::Builder::new().spawn(move || {
            let mut unfinished = lock(&unfinished);
            unfinished.closed = true;
            unfinished.temp = None;
            let _ = done.send(());
        });
        // Without a thread, its end of the channel is gone and this returns.
        drop(removing);
        let _ = removed.recv_timeout(ABANDON_TIME);
    }

    /// Do `work` while a save is stuck making or moving its file.
    #[cfg(test)]
    pub(crate) fn while_stuck(&self, work: impl FnOnce()) {
        let _stuck = lock(&self.unfinished);
        work();
    }

    fn failed(&self, reason: impl Into<String>) -> SaveError {
        SaveError::Failed {
            path: self.path.clone(),
            reason: reason.into(),
        }
    }
}

/// How long the end of Europa waits for the file of a save to be removed.
const ABANDON_TIME: Duration = Duration::from_secs(1);

/// What a save has to undo when it does not come to its end.
#[derive(Debug, Default)]
struct Unfinished {
    /// Europa ends, and no file may be made any more.
    closed: bool,
    /// The file that is to replace the notebook, which is removed with this.
    temp: Option<TempPath>,
}

fn lock(unfinished: &Mutex<Unfinished>) -> MutexGuard<'_, Unfinished> {
    unfinished.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a save stops that the end of Europa overtook.
fn ending() -> io::Error {
    io::Error::other("Europa is ending.")
}

/// Give `file`, which holds the notebook by now, the owner and the mode of the
/// `old` one, or `last_mode` when that is gone, and have it reach the disk.
pub(crate) fn finish(file: &File, old: Option<&Metadata>, last_mode: u32) -> io::Result<Metadata> {
    if let Some(old) = old {
        // Only root may give a file away. The group alone still keeps a
        // shared notebook readable for the others.
        let (owner, group) = (Some(old.uid()), Some(old.gid()));
        if fchown(file, owner, group).is_err() {
            let _ = fchown(file, None, group);
        }
    }
    // After the owner, as changing that clears some of the bits.
    let wanted = old.map_or(last_mode, mode);
    // A network share or a memory card can give every file one owner and one
    // mode, and then refuses to set even that mode to anyone but the owner.
    if mode(&file.metadata()?) != wanted {
        file.set_permissions(Permissions::from_mode(wanted))?;
    }
    // Renaming can reach the disk before the bytes do, and a power cut in
    // between would leave an empty file.
    sync(file)?;
    file.metadata()
}

/// Have the bytes of `file` reach the disk, or the server of a network share.
fn sync(file: &File) -> io::Result<()> {
    let synced = file.sync_all();
    // Elsewhere that is `fsync` already.
    if cfg!(target_vendor = "apple") {
        or_fsync(file, synced)
    } else {
        synced
    }
}

/// What `sync_all` gave on macOS, or what `fsync` gives after a refusal.
///
/// There `sync_all` also has the drive empty its own cache. An SMB server
/// without Apple's extensions cannot be asked for that, nor can a WebDAV server,
/// and the share answers `ENOTSUP` or `ENOTTY`. Any other error can be about
/// lost bytes, which `fsync` might not tell a second time.
pub(crate) fn or_fsync(file: &File, synced: io::Result<()>) -> io::Result<()> {
    let refused = |error: &io::Error| {
        let number = error.raw_os_error();
        matches!(number, Some(libc::ENOTSUP | libc::ENOTTY))
    };
    if !synced.as_ref().is_err_and(refused) {
        return synced;
    }
    // SAFETY: `fsync` touches no memory of ours, and `file` keeps its
    // descriptor open during the call.
    match unsafe { libc::fsync(file.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The most links that are followed to the notebook file, as Linux does.
const MAX_LINKS: usize = 40;

/// Follow the links at `path` to where its file is, or was before it was
/// deleted, which `std::fs::canonicalize` does not tell.
fn follow(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        match std::fs::read_link(&path) {
            // One that is not absolute starts at the directory of the link.
            Ok(link) => path = path.parent().unwrap_or(&path).join(link),
            // Not a link, or nothing there.
            Err(error) if matches!(error.kind(), ErrorKind::InvalidInput | ErrorKind::NotFound) => {
                return Ok(path)
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("Too many levels of symbolic links"))
}

/// Why a pipe, a directory or a device is not written.
const NO_REGULAR_FILE: &str = "It is not a regular file.";

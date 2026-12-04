//! Filesystem errors, and the temporary files extensions run through.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use git_lfs_pointer::{CopyError, Oid};
use tempfile::NamedTempFile;

/// A filesystem operation that failed: what it was, on which path, and the
/// [`io::Error`] as its source.
#[derive(Debug, thiserror::Error)]
#[error("{}", self.describe())]
pub struct FileError {
    action: FileAction,
    path: PathBuf,
    #[source]
    source: io::Error,
}

/// The kind of filesystem operation in a [`FileError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileAction {
    /// Creating a directory.
    CreateDir,
    /// Creating a temporary file in a directory.
    CreateTemp,
    /// Opening a file.
    Open,
    /// Reading a file.
    Read,
    /// Writing to a file.
    Write,
}

impl FileError {
    /// An error for `action` on `path`.
    pub fn new(action: FileAction, path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self {
            action,
            path: path.into(),
            source,
        }
    }

    /// What was being done.
    pub fn action(&self) -> FileAction {
        self.action
    }

    /// The path it was done to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The operating system's error.
    pub fn io_error(&self) -> &io::Error {
        &self.source
    }

    fn describe(&self) -> String {
        let path = self.path.display();
        match self.action {
            FileAction::CreateDir => format!("creating directory {path}"),
            FileAction::CreateTemp => format!("creating a temporary file in {path}"),
            FileAction::Open => format!("opening file at {path}"),
            FileAction::Read => format!("reading file at {path}"),
            FileAction::Write => format!("writing to {path}"),
        }
    }
}

/// The temporary files an extension chain passes its content through.
pub(crate) struct Stages<'a> {
    dir: &'a Path,
}

/// Why filling a stage failed: reading its input, or the temporary file.
pub(crate) enum FillError {
    Read(io::Error),
    File(FileError),
}

impl<'a> Stages<'a> {
    /// Stages in `dir`, which is created if needed.
    pub(crate) fn new(dir: &'a Path) -> Result<Self, FileError> {
        std::fs::create_dir_all(dir).map_err(|e| FileError::new(FileAction::CreateDir, dir, e))?;
        Ok(Self { dir })
    }

    /// Copy `src` into a new temporary file, returning it and the OID of
    /// what was copied.
    pub(crate) fn fill(&self, src: &mut impl Read) -> Result<(NamedTempFile, Oid), FillError> {
        let mut tmp = NamedTempFile::new_in(self.dir)
            .map_err(|e| FillError::File(FileError::new(FileAction::CreateTemp, self.dir, e)))?;
        let written = match git_lfs_pointer::copy_and_hash(src, tmp.as_file_mut()) {
            Ok((oid, _)) => tmp.as_file_mut().flush().map(|()| oid),
            Err(CopyError::Read(e)) => return Err(FillError::Read(e)),
            Err(e) => Err(e.into_io_error()),
        };
        let oid = written
            .map_err(|e| FillError::File(FileError::new(FileAction::Write, tmp.path(), e)))?;
        Ok((tmp, oid))
    }

    /// Open a stage to read it back.
    pub(crate) fn open(tmp: &NamedTempFile) -> Result<File, FileError> {
        File::open(tmp.path()).map_err(|e| FileError::new(FileAction::Open, tmp.path(), e))
    }
}

/// Copy `src` to `dst`, saying which side failed.
pub(crate) fn copy(src: &mut impl Read, dst: &mut impl Write) -> Result<(), CopyError> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CopyError::Read(e)),
        };
        dst.write_all(&buf[..n]).map_err(CopyError::Write)?;
    }
}

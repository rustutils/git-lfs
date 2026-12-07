//! Filesystem errors.

use std::io;
use std::path::{Path, PathBuf};

/// A filesystem operation that failed.
///
/// It holds what the operation was and on which path, with the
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

//! Running pointer extensions, and the temporary files their content
//! passes through.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use git_lfs_pointer::{CopyError, Oid};
use tempfile::NamedTempFile;

use crate::ExtensionCommands;
use crate::error::{FileAction, FileError};
use crate::extension::{exit_text, extension_command};

/// The filter an extension runs for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// The clean filter.
    Clean,
    /// The smudge filter.
    Smudge,
}

impl fmt::Display for Filter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Clean => "clean",
            Self::Smudge => "smudge",
        })
    }
}

/// Why running a pointer extension failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ExtensionRunError {
    /// The extension has an empty command for the filter.
    #[error("extension {name:?} has no {filter} command configured")]
    MissingCommand {
        /// The extension's name.
        name: String,
        /// The filter it was to run for.
        filter: Filter,
    },
    /// The extension's program couldn't be started, usually because it
    /// isn't on `PATH`.
    #[error("can't start extension {name:?}")]
    Spawn {
        /// The extension's name.
        name: String,
        #[source]
        source: io::Error,
    },
    /// The extension's output couldn't be read, or waiting for it to exit
    /// failed.
    #[error("can't read the output of extension {name:?}")]
    Io {
        /// The extension's name.
        name: String,
        #[source]
        source: io::Error,
    },
    /// The extension exited with a non-zero status.
    #[error("extension {name:?} {}", exit_text(*status))]
    Failed {
        /// The extension's name.
        name: String,
        /// Its exit code, or `None` if a signal killed it.
        status: Option<i32>,
    },
}

/// Why [`Stages::run`] failed: the extension, or a temporary file.
pub(crate) enum RunError {
    Extension(ExtensionRunError),
    File(FileError),
}

impl From<ExtensionRunError> for RunError {
    fn from(e: ExtensionRunError) -> Self {
        Self::Extension(e)
    }
}

impl From<FileError> for RunError {
    fn from(e: FileError) -> Self {
        Self::File(e)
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
        match git_lfs_pointer::copy_and_hash(src, tmp.as_file_mut()) {
            Ok((oid, _)) => Ok((tmp, oid)),
            Err(CopyError::Read(e)) => Err(FillError::Read(e)),
            Err(CopyError::Write(e)) => Err(FillError::File(FileError::new(
                FileAction::Write,
                tmp.path(),
                e,
            ))),
        }
    }

    /// Open a stage to read it back.
    pub(crate) fn open(tmp: &NamedTempFile) -> Result<File, FileError> {
        File::open(tmp.path()).map_err(|e| FileError::new(FileAction::Open, tmp.path(), e))
    }

    /// Run `extension`'s command for `filter` on the stage `input`, and
    /// return its output as the next stage, with its OID.
    ///
    /// `path` replaces `%f` in the command. The program runs in `cwd`, or
    /// in the current directory.
    pub(crate) fn run(
        &self,
        extension: &ExtensionCommands,
        filter: Filter,
        path: &Path,
        cwd: Option<&Path>,
        input: &NamedTempFile,
    ) -> Result<(NamedTempFile, Oid), RunError> {
        let name = || extension.name.clone();
        let command = match filter {
            Filter::Clean => &extension.clean,
            Filter::Smudge => &extension.smudge,
        };
        let (program, args) =
            extension_command(command, path).ok_or_else(|| ExtensionRunError::MissingCommand {
                name: name(),
                filter,
            })?;
        let mut command = Command::new(program);
        command
            .args(&args)
            .stdin(Self::open(input)?)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }
        let mut child = command.spawn().map_err(|source| ExtensionRunError::Spawn {
            name: name(),
            source,
        })?;
        let mut stdout = child.stdout.take().expect("piped stdout");
        let io_error = |source| ExtensionRunError::Io {
            name: name(),
            source,
        };
        let output = self.fill(&mut stdout).map_err(|e| match e {
            FillError::Read(e) => RunError::Extension(io_error(e)),
            FillError::File(e) => RunError::File(e),
        })?;
        let status = child.wait().map_err(io_error)?;
        if !status.success() {
            return Err(ExtensionRunError::Failed {
                name: name(),
                status: status.code(),
            }
            .into());
        }
        Ok(output)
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

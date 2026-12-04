//! Errors from running `git`.

use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// An error from running `git`.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A `git` command failed. The message names the command, and the
    /// source says why.
    #[error("running {command}")]
    Command {
        /// The command, as `git` and its arguments, without `-C <dir>`.
        command: GitCommand,
        #[source]
        source: CommandFailure,
    },
    /// The directory isn't in a Git repository. Holds git's message.
    #[error("{0}")]
    NotARepository(String),
    /// The repository has no working tree, as when it's bare or the
    /// directory is inside the Git directory. Holds git's message.
    #[error("{0}")]
    NoWorkTree(String),
}

/// Why a `git` command failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CommandFailure {
    /// `git` couldn't be started, such as when it isn't installed.
    #[error("can't start git")]
    Spawn(#[source] io::Error),
    /// Reading from or writing to `git` failed.
    #[error("can't talk to git")]
    Io(#[source] io::Error),
    /// `git` exited with an error.
    #[error("{}", exited(*code, stderr))]
    Exited {
        /// Its exit code, or `None` if a signal ended it.
        code: Option<i32>,
        /// What it wrote to stderr, trimmed.
        stderr: String,
    },
    /// `git` printed something that couldn't be parsed.
    #[error("unexpected output: {0}")]
    UnexpectedOutput(String),
}

fn exited(code: Option<i32>, stderr: &str) -> String {
    let status = match code {
        Some(code) => format!("exited with code {code}"),
        None => "killed by a signal".to_owned(),
    };
    if stderr.is_empty() {
        status
    } else {
        format!("{status}: {stderr}")
    }
}

/// A `git` command as text, for error messages.
///
/// `-C <dir>` is left out, and long commands are cut short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommand(String);

/// The longest command kept in full.
const MAX_COMMAND: usize = 200;

impl GitCommand {
    /// The text for `command`.
    pub fn of(command: &Command) -> Self {
        let mut text = command.get_program().to_string_lossy().into_owned();
        let mut args = command.get_args();
        while let Some(arg) = args.next() {
            if arg == "-C" {
                args.next();
                continue;
            }
            text.push(' ');
            text.push_str(&quote(arg));
        }
        if text.chars().count() > MAX_COMMAND {
            text = text.chars().take(MAX_COMMAND).collect();
            text.push('…');
        }
        Self(text)
    }
}

/// An argument as typed in a shell, quoted when it needs to be.
fn quote(arg: &OsStr) -> String {
    let arg = arg.to_string_lossy();
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_=./:@%^~+,".contains(c));
    if plain {
        arg.into_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

impl fmt::Display for GitCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error {
    /// The error for `command` failing with `failure`.
    pub fn command(command: &Command, failure: CommandFailure) -> Self {
        Self::Command {
            command: GitCommand::of(command),
            source: failure,
        }
    }

    /// The error for `command` failing to start.
    pub fn spawn(command: &Command, source: io::Error) -> Self {
        Self::command(command, CommandFailure::Spawn(source))
    }

    /// The error for reading from or writing to `command` failing.
    pub fn io(command: &Command, source: io::Error) -> Self {
        Self::command(command, CommandFailure::Io(source))
    }

    /// The error for `command` exiting with `code`, having written
    /// `stderr`.
    pub fn exited(command: &Command, code: Option<i32>, stderr: impl AsRef<str>) -> Self {
        Self::command(
            command,
            CommandFailure::Exited {
                code,
                stderr: stderr.as_ref().trim().to_owned(),
            },
        )
    }

    /// The error for `command` exiting unsuccessfully with `out`.
    pub fn from_output(command: &Command, out: &Output) -> Self {
        Self::exited(
            command,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr),
        )
    }

    /// The error for `command` printing something that couldn't be parsed.
    pub fn unexpected(command: &Command, what: impl Into<String>) -> Self {
        Self::command(command, CommandFailure::UnexpectedOutput(what.into()))
    }

    /// Why the command failed, if this is a failed command.
    pub fn failure(&self) -> Option<&CommandFailure> {
        match self {
            Self::Command { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// An I/O error is copied with its kind and message.
impl Clone for Error {
    fn clone(&self) -> Self {
        match self {
            Self::Command { command, source } => Self::Command {
                command: command.clone(),
                source: source.clone(),
            },
            Self::NotARepository(m) => Self::NotARepository(m.clone()),
            Self::NoWorkTree(m) => Self::NoWorkTree(m.clone()),
        }
    }
}

/// An I/O error is copied with its kind and message.
impl Clone for CommandFailure {
    fn clone(&self) -> Self {
        let copy = |e: &io::Error| io::Error::new(e.kind(), e.to_string());
        match self {
            Self::Spawn(e) => Self::Spawn(copy(e)),
            Self::Io(e) => Self::Io(copy(e)),
            Self::Exited { code, stderr } => Self::Exited {
                code: *code,
                stderr: stderr.clone(),
            },
            Self::UnexpectedOutput(m) => Self::UnexpectedOutput(m.clone()),
        }
    }
}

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
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileAction {
    /// Reading a file.
    Read,
    /// Listing a directory.
    ReadDir,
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
    pub fn action(&self) -> &FileAction {
        &self.action
    }

    /// The path it was done on.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The error from the operating system.
    pub fn io_error(&self) -> &io::Error {
        &self.source
    }

    fn describe(&self) -> String {
        let path = self.path.display();
        match self.action {
            FileAction::Read => format!("reading file at {path}"),
            FileAction::ReadDir => format!("listing directory {path}"),
        }
    }
}

/// Run `command` and return its output, which may be a failure.
pub(crate) fn output(command: &mut Command) -> Result<Output, Error> {
    command.output().map_err(|e| Error::spawn(command, e))
}

/// Run `command` and return its output if it succeeded.
pub(crate) fn checked_output(command: &mut Command) -> Result<Output, Error> {
    let out = output(command)?;
    if !out.status.success() {
        return Err(Error::from_output(command, &out));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_text_leaves_out_the_directory_and_quotes() {
        let mut cmd = Command::new("git");
        cmd.args([
            "-C",
            "/some/dir",
            "log",
            "--format=%H %P",
            "-G",
            "oid sha256:",
        ]);
        assert_eq!(
            GitCommand::of(&cmd).to_string(),
            "git log '--format=%H %P' -G 'oid sha256:'"
        );
    }

    #[test]
    fn long_commands_are_cut_short() {
        let mut cmd = Command::new("git");
        cmd.arg("rev-list")
            .args(std::iter::repeat_n("refs/heads/main", 30));
        let text = GitCommand::of(&cmd).to_string();
        assert_eq!(text.chars().count(), MAX_COMMAND + 1);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn exit_messages() {
        let mut cmd = Command::new("git");
        cmd.args(["rev-parse", "nope"]);
        let err = Error::exited(&cmd, Some(128), "fatal: bad revision 'nope'\n");
        assert_eq!(err.to_string(), "running git rev-parse nope");
        assert_eq!(
            err.failure().unwrap().to_string(),
            "exited with code 128: fatal: bad revision 'nope'"
        );
        let err = Error::exited(&cmd, None, "");
        assert_eq!(err.failure().unwrap().to_string(), "killed by a signal");
    }
}

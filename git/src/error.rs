//! Errors from running `git`.
//!
//! An [`Error`] says what a function of this crate was doing, such as
//! reading a tree. Its source is the [`CommandError`] for the `git`
//! command that failed, which names the command, and that one's source is
//! the [`CommandFailure`], which says why.

use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// What failed, with the `git` command that failed as its source.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The directory isn't in a Git repository. Holds git's message.
    #[error("{0}")]
    NotARepository(String),
    /// The repository has no working tree, as when it's bare or the
    /// directory is inside the Git directory. Holds git's message.
    #[error("{0}")]
    NoWorkTree(String),
    /// Finding the repository's directories failed.
    #[error("can't find the repository")]
    FindRepository {
        #[source]
        source: CommandError,
    },
    /// Reading the Git config failed.
    #[error("can't read the Git config")]
    ReadConfig {
        #[source]
        source: CommandError,
    },
    /// Reading `.lfsconfig` failed.
    #[error("can't read .lfsconfig")]
    ReadLfsConfig {
        #[source]
        source: CommandError,
    },
    /// Reading a key from the Git config failed.
    #[error("can't read {key} from the Git config")]
    GetConfig {
        key: String,
        #[source]
        source: CommandError,
    },
    /// Setting a key in the Git config failed.
    #[error("can't set {key} in the Git config")]
    SetConfig {
        key: String,
        #[source]
        source: CommandError,
    },
    /// Removing a key from the Git config failed.
    #[error("can't unset {key} in the Git config")]
    UnsetConfig {
        key: String,
        #[source]
        source: CommandError,
    },
    /// Finding the branch `HEAD` points at failed.
    #[error("can't find the current branch")]
    CurrentBranch {
        #[source]
        source: CommandError,
    },
    /// Looking up a ref, such as `HEAD`, failed.
    #[error("can't look up {name:?}")]
    LookUpRef {
        name: String,
        #[source]
        source: CommandError,
    },
    /// Listing the remotes failed.
    #[error("can't list the remotes")]
    ListRemotes {
        #[source]
        source: CommandError,
    },
    /// Listing the refs failed.
    #[error("can't list the refs")]
    ListRefs {
        #[source]
        source: CommandError,
    },
    /// Listing the worktrees failed.
    #[error("can't list the worktrees")]
    ListWorktrees {
        #[source]
        source: CommandError,
    },
    /// Listing the objects the given refs reach failed.
    #[error("can't list the objects in {}", list(refs))]
    ListObjects {
        refs: Vec<String>,
        #[source]
        source: CommandError,
    },
    /// Reading objects from the object database failed.
    #[error("can't read objects from the repository")]
    ReadObjects {
        #[source]
        source: CommandError,
    },
    /// Reading one object failed.
    #[error("can't read object {name:?}")]
    ReadObject {
        name: String,
        #[source]
        source: CommandError,
    },
    /// Reading the tree of a ref or commit failed.
    #[error("can't read the tree of {reference:?}")]
    ReadTree {
        reference: String,
        #[source]
        source: CommandError,
    },
    /// Finding the pointers in a ref's recent history failed.
    #[error("can't scan the history of {reference:?}")]
    ScanHistory {
        reference: String,
        #[source]
        source: CommandError,
    },
    /// Finding the pointers in the index failed.
    #[error("can't scan the index")]
    ScanIndex {
        #[source]
        source: CommandError,
    },
    /// Finding the pointers in the stash failed.
    #[error("can't scan the stash")]
    ScanStash {
        #[source]
        source: CommandError,
    },
    /// Comparing the index with a tree failed.
    #[error("can't compare the index with {reference:?}")]
    DiffIndex {
        reference: String,
        #[source]
        source: CommandError,
    },
    /// Finding the ID of the empty tree failed.
    #[error("can't find the ID of the empty tree")]
    EmptyTree {
        #[source]
        source: CommandError,
    },
}

/// Refs for a message: quoted, comma-separated, and cut short.
fn list(refs: &[String]) -> String {
    const SHOWN: usize = 3;
    let mut text = refs
        .iter()
        .take(SHOWN)
        .map(|r| format!("{r:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    if refs.len() > SHOWN {
        text.push_str(&format!(" and {} more", refs.len() - SHOWN));
    }
    text
}

impl Error {
    /// The failed command underneath, if there is one.
    pub fn command_error(&self) -> Option<&CommandError> {
        use Error::*;
        match self {
            NotARepository(_) | NoWorkTree(_) => None,
            FindRepository { source }
            | ReadConfig { source }
            | ReadLfsConfig { source }
            | GetConfig { source, .. }
            | SetConfig { source, .. }
            | UnsetConfig { source, .. }
            | CurrentBranch { source }
            | LookUpRef { source, .. }
            | ListRemotes { source }
            | ListRefs { source }
            | ListWorktrees { source }
            | ListObjects { source, .. }
            | ReadObjects { source }
            | ReadObject { source, .. }
            | ReadTree { source, .. }
            | ScanHistory { source, .. }
            | ScanIndex { source }
            | ScanStash { source }
            | DiffIndex { source, .. }
            | EmptyTree { source } => Some(source),
        }
    }

    /// Why the command underneath failed, if there is one.
    pub fn failure(&self) -> Option<&CommandFailure> {
        self.command_error().map(CommandError::failure)
    }
}

/// A `git` command that failed: the command, and why as its source.
#[derive(Debug, Clone, thiserror::Error)]
#[error("running {command}")]
pub struct CommandError {
    command: GitCommand,
    #[source]
    failure: CommandFailure,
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
    /// gix failed, for the gitoxide backend.
    #[error("gix failed")]
    Gix(#[source] std::sync::Arc<dyn std::error::Error + Send + Sync>),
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

impl CommandError {
    /// The error for `command` failing with `failure`.
    pub fn new(command: &Command, failure: CommandFailure) -> Self {
        Self {
            command: GitCommand::of(command),
            failure,
        }
    }

    /// The error for the command `command` describes failing with
    /// `failure`, when the [`Command`] is gone.
    pub fn of(command: GitCommand, failure: CommandFailure) -> Self {
        Self { command, failure }
    }

    /// The error for `command` failing to start.
    pub fn spawn(command: &Command, source: io::Error) -> Self {
        Self::new(command, CommandFailure::Spawn(source))
    }

    /// The error for reading from or writing to `command` failing.
    pub fn io(command: &Command, source: io::Error) -> Self {
        Self::new(command, CommandFailure::Io(source))
    }

    /// The error for `command` exiting with `code`, having written
    /// `stderr`.
    pub fn exited(command: &Command, code: Option<i32>, stderr: impl AsRef<str>) -> Self {
        Self::new(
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
        Self::new(command, CommandFailure::UnexpectedOutput(what.into()))
    }

    /// The error for gix failing at `operation`, written like the Git
    /// command that does the same, such as `cat-file blob <id>`.
    pub fn gix(
        operation: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            command: GitCommand(format!("gix {}", operation.into())),
            failure: CommandFailure::Gix(std::sync::Arc::new(source)),
        }
    }

    /// The command, as text.
    pub fn command(&self) -> &GitCommand {
        &self.command
    }

    /// Why it failed.
    pub fn failure(&self) -> &CommandFailure {
        &self.failure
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
            Self::Gix(e) => Self::Gix(e.clone()),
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
pub(crate) fn output(command: &mut Command) -> Result<Output, CommandError> {
    command
        .output()
        .map_err(|e| CommandError::spawn(command, e))
}

/// Run `command` and return its output if it succeeded.
pub(crate) fn checked_output(command: &mut Command) -> Result<Output, CommandError> {
    let out = output(command)?;
    if !out.status.success() {
        return Err(CommandError::from_output(command, &out));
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
        let err = CommandError::exited(&cmd, Some(128), "fatal: bad revision 'nope'\n");
        assert_eq!(err.to_string(), "running git rev-parse nope");
        assert_eq!(
            err.failure().to_string(),
            "exited with code 128: fatal: bad revision 'nope'"
        );
        let err = CommandError::exited(&cmd, None, "");
        assert_eq!(err.failure().to_string(), "killed by a signal");
    }

    #[test]
    fn many_refs_are_cut_short() {
        let refs: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).into();
        assert_eq!(list(&refs), r#""a", "b", "c" and 2 more"#);
    }
}

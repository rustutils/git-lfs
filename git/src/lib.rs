//! Ask the user's installed `git` about a repository.
//!
//! Git LFS needs to know things only Git can answer: where the repository
//! lives, what its config says, which objects each ref reaches, and which
//! attributes apply to a path. This crate answers them by running the `git`
//! binary, so behavior matches whatever Git the user has. Parsing stable file
//! formats like `.gitattributes` is done in-process.
//!
//! Start with [`Repo::open`]. A [`Repo`] holds the repository's directories
//! and its [`Config`], which is git's config and `.lfsconfig`, and looks up
//! the current branch and the remotes when first asked. All of it is read
//! once, so a command that opens one `Repo` and passes it along doesn't ask
//! `git` the same thing twice.
//!
//! Functions that need any of that take a `&Repo`. The others take a
//! directory inside the repository as their first argument and run `git`
//! there.
//!
//! Functions that run `git` return [`Error`] when it can't be started or
//! exits with an error.

use std::io;
use std::path::Path;
use std::process::Command;

pub mod aliases;
pub mod attr;
pub mod cat_file;
mod child_stderr;
pub mod config;
pub mod diff_index;
pub mod endpoint;
pub mod extension;
pub mod fetch_prune;
pub mod http_options;
pub mod path;
pub mod pktline;
pub mod refs;
pub mod repo;
pub mod rev_list;
pub mod scanner;
pub mod trace;
mod wildmatch;

pub use attr::AttrSet;
pub use config::{Config, ConfigScope};
pub use http_options::{ExtraHeaders, HttpConfig, HttpOptions};
pub use path::{expand_tilde, lfs_alternate_dirs};
pub use repo::Repo;

/// An error from running `git`.
///
/// Each kind displays as git's own message, after `git: `, except
/// [`Io`](Self::Io).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// `git` couldn't be started or talked to, such as when it isn't
    /// installed.
    #[error("io error invoking git: {0}")]
    Io(#[from] io::Error),
    /// The directory isn't in a Git repository. Holds git's message.
    #[error("git: {0}")]
    NotARepository(String),
    /// The repository has no working tree, as when it's bare or the
    /// directory is inside the Git directory. Holds git's message.
    #[error("git: {0}")]
    NoWorkTree(String),
    /// `git` exited with an error.
    #[error("git: {message}")]
    Exited {
        /// Its exit code, or `None` if a signal ended it.
        code: Option<i32>,
        /// What it wrote to stderr, sometimes after which command it was.
        message: String,
    },
    /// `git` printed something that couldn't be parsed.
    #[error("git: {0}")]
    UnexpectedOutput(String),
}

impl Error {
    /// The error for a `git` that exited with `code`.
    pub(crate) fn exited(code: Option<i32>, message: impl Into<String>) -> Self {
        Self::Exited {
            code,
            message: message.into(),
        }
    }

    /// The error for a `git` that exited unsuccessfully with `out`, with
    /// its stderr as the message.
    pub(crate) fn from_output(out: &std::process::Output) -> Self {
        Self::exited(
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim(),
        )
    }
}

/// An I/O error is copied with its kind and message.
impl Clone for Error {
    fn clone(&self) -> Self {
        match self {
            Self::Io(e) => Self::Io(io::Error::new(e.kind(), e.to_string())),
            Self::NotARepository(m) => Self::NotARepository(m.clone()),
            Self::NoWorkTree(m) => Self::NoWorkTree(m.clone()),
            Self::Exited { code, message } => Self::exited(*code, message.clone()),
            Self::UnexpectedOutput(m) => Self::UnexpectedOutput(m.clone()),
        }
    }
}

/// A path as Git printed it, which needn't be UTF-8.
///
/// The bytes are kept on Unix. Elsewhere paths are Unicode, so bytes that
/// aren't UTF-8 are replaced.
pub(crate) fn path_from_bytes(bytes: &[u8]) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(bytes).into()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

/// Run `git -C <cwd> <args>` and return its trimmed stdout on success.
pub(crate) fn run_git(cwd: &Path, args: &[&str]) -> Result<String, Error> {
    let out = Command::new("git").arg("-C").arg(cwd).args(args).output()?;
    if !out.status.success() {
        return Err(Error::from_output(&out));
    }
    Ok(String::from_utf8(out.stdout)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
        .trim()
        .to_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    /// Shared test helpers for setting up real git repos.
    ///
    /// Each helper runs the `git` binary, so tests using them are
    /// integration-level despite living next to their module.
    pub mod commit_helper {
        use std::path::Path;
        use std::process::Command;

        use tempfile::TempDir;

        /// Initialize a fresh repo with a deterministic identity and branch
        /// so tests don't depend on the developer's git config.
        pub fn init_repo() -> TempDir {
            // Fail loudly if the test process inherits GIT_DIR or
            // GIT_WORK_TREE. With those set, `git init <tempdir>`
            // ignores the path and operates on the inherited git-dir
            // instead, and every subsequent assertion would silently
            // exercise the wrong repo. The `Justfile` pre-commit
            // recipe strips these. This is the canary if anything
            // else slips through.
            for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
                assert!(
                    std::env::var_os(var).is_none(),
                    "{var} is set in the test process — git subprocesses \
                     will ignore the per-test tempdir. Run via \
                     `just pre-commit` (which strips it) or \
                     `env -u {var} cargo test`."
                );
            }
            let tmp = TempDir::new().unwrap();
            run(tmp.path(), &["init", "--quiet", "--initial-branch=main"]);
            run(tmp.path(), &["config", "user.email", "test@example.com"]);
            run(tmp.path(), &["config", "user.name", "test"]);
            // Disable signing so contributor environments with sign.commit
            // configured globally don't fail tests.
            run(tmp.path(), &["config", "commit.gpgsign", "false"]);
            tmp
        }

        /// Add and commit `content` at `path` (relative to the repo root).
        /// Call `head_oid` for the resulting commit's SHA.
        pub fn commit_file(repo: &TempDir, path: &str, content: &[u8]) {
            std::fs::write(repo.path().join(path), content).unwrap();
            run(repo.path(), &["add", path]);
            run(
                repo.path(),
                &["commit", "--quiet", "-m", &format!("add {path}")],
            );
        }

        /// Hex OID of the commit currently at HEAD.
        pub fn head_oid(repo: &TempDir) -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        }

        fn run(cwd: &Path, args: &[&str]) {
            let status = Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        }
    }
}

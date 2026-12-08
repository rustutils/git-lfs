//! How this crate gets its answers from Git.
//!
//! A [`Backend`] does what this crate needs from a repository, such as
//! finding its directories or listing its config. Its methods are
//! operations, not Git commands, so that something other than the `git`
//! binary could answer them. A [`Repo`](crate::Repo) holds one, and the
//! rest of the crate goes through it.
//!
//! [`Shell`] is the only backend. It runs `git`.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

use crate::config::ConfigList;
use crate::refs::{Ref, WorktreeEntry};
use crate::repo::Layout;
use crate::{CommandError, Error};

mod shell;

pub(crate) use shell::Shell;

/// The operations this crate needs from Git, for one directory.
///
/// The directory is the one the backend was made for, which needn't be
/// in a repository. An operation that needs a repository is only asked
/// for once [`layout`](Self::layout) has found one.
pub(crate) trait Backend: fmt::Debug + Send + Sync {
    /// The directories of the repository containing the directory.
    ///
    /// Errors with [`Error::NotARepository`] outside a repository, and
    /// with [`Error::FindRepository`] if the backend can't look.
    fn layout(&self) -> Result<Layout, Error>;

    /// Git's config, with includes, in the order Git reads it.
    ///
    /// Outside a repository that's the global and system config.
    fn config(&self) -> Result<ConfigList, CommandError>;

    /// The config file at `path`, with includes.
    fn config_file(&self, path: &Path) -> Result<ConfigList, CommandError>;

    /// A blob read as a config file, with includes, such as
    /// `:.lfsconfig` for the index or `HEAD:.lfsconfig`.
    ///
    /// `None` if the blob or the ref doesn't exist or can't be parsed.
    fn config_blob(&self, revision: &str) -> Result<Option<ConfigList>, CommandError>;

    /// The short name of the branch `HEAD` points at. `None` when it's
    /// detached.
    fn current_branch(&self) -> Result<Option<String>, CommandError>;

    /// The names of the remotes, in the order Git lists them.
    fn remotes(&self) -> Result<Vec<String>, CommandError>;

    /// The ID of the object that `rev` names. `None` if it names none.
    fn resolve(&self, rev: &OsStr) -> Result<Option<String>, CommandError>;

    /// The full name of the ref that `rev` means, such as
    /// `refs/heads/main` for `main`, or its short name with `short`.
    ///
    /// Empty for a revision that isn't a ref, and `None` if `rev` names
    /// nothing or is ambiguous.
    fn ref_name(&self, rev: &str, short: bool) -> Result<Option<String>, CommandError>;

    /// The full name of the ref that `name` means, with its bytes kept,
    /// even when a file has the same name.
    ///
    /// Empty when `name` isn't a ref, or when several refs match.
    fn full_ref_name(&self, name: &OsStr) -> Result<Vec<u8>, CommandError>;

    /// Whether there is a ref with the full name `name`.
    fn ref_exists(&self, name: &OsStr) -> Result<bool, CommandError>;

    /// Point the ref `name` at `new`, if it points at `old` now.
    fn update_ref(&self, name: &OsStr, new: &str, old: &str) -> Result<(), CommandError>;

    /// The refs whose names start with one of `prefixes`, or every ref
    /// if there are none, sorted by name.
    fn refs(&self, prefixes: &[&str]) -> Result<Vec<Ref>, CommandError>;

    /// Every ref with the committer time of its commit, in seconds since
    /// the Unix epoch, newest first. A ref that doesn't point at a
    /// commit has no time.
    fn refs_by_date(&self) -> Result<Vec<(String, String, Option<i64>)>, CommandError>;

    /// The committer time of the commit that `rev` names, in seconds
    /// since the Unix epoch. `None` if it names none.
    fn committer_time(&self, rev: &str) -> Result<Option<i64>, CommandError>;

    /// The remote-tracking branches that contain `commit`, such as
    /// `origin/main`, in Git's order.
    fn remote_branches_containing(&self, commit: &str) -> Result<Vec<String>, CommandError>;

    /// The main worktree, unless the repository is bare, and every
    /// linked worktree.
    fn worktrees(&self) -> Result<Vec<WorktreeEntry>, CommandError>;
}

//! How this crate gets its answers from Git.
//!
//! A [`Backend`] does what this crate needs from a repository, such as
//! finding its directories or listing its config. Its methods are
//! operations, not Git commands, so that something other than the `git`
//! binary could answer them. A [`Repo`](crate::Repo) holds one, and the
//! rest of the crate goes through it.
//!
//! [`Shell`] is the only backend. It runs `git`.

use std::fmt;
use std::path::Path;

use crate::config::ConfigList;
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
}

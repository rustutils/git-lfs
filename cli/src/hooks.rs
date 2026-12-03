//! The `post-checkout`, `post-commit`, and `post-merge` hook entry points.
//!
//! All three keep lockable files read-only: files matching a `lockable`
//! pattern in `.gitattributes` lose their write bit unless the user holds
//! the lock, so nobody edits a file without locking it first. A checkout,
//! commit, or merge can add such files or change which files are lockable.
//!
//! Each hook walks every file in the index. Upstream's `post-checkout` and
//! `post-commit` only check the paths that changed.

use crate::lockable;

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    /// The hook was run with the wrong number of arguments, so not by Git.
    /// Holds the hook's name. The message is upstream's.
    #[error("This should be run through Git's {0} hook.  Run `git lfs update` to install it.")]
    NotRunByGit(&'static str),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Run `post-checkout <prev-sha> <post-sha> <flag>`.
///
/// The flag is 1 for a branch checkout and 0 for a file checkout. Only the
/// argument count is checked.
pub fn post_checkout(repo: &git_lfs_git::Repo, args: &[String]) -> Result<(), HookError> {
    if args.len() != 3 {
        return Err(HookError::NotRunByGit("post-checkout"));
    }
    fix_write_flags(repo, "post-checkout");
    Ok(())
}

/// Run `post-commit`. Git passes no arguments, and any are ignored, as in
/// upstream.
pub fn post_commit(repo: &git_lfs_git::Repo) {
    fix_write_flags(repo, "post-commit");
}

/// Run `post-merge <squash-flag>`.
///
/// Only the argument count is checked.
pub fn post_merge(repo: &git_lfs_git::Repo, args: &[String]) -> Result<(), HookError> {
    if args.len() != 1 {
        return Err(HookError::NotRunByGit("post-merge"));
    }
    fix_write_flags(repo, "post-merge");
    Ok(())
}

/// Set the mode of every lockable file, for the hook named `hook`.
///
/// A failure is only a warning, as in upstream, so that it doesn't become
/// the exit status of the `git checkout`, `git commit` or `git merge` that
/// ran the hook.
fn fix_write_flags(repo: &git_lfs_git::Repo, hook: &str) {
    if let Err(e) = lockable::enforce_workdir(repo) {
        eprintln!("Warning: {hook} locked file check failed: {e}");
    }
}

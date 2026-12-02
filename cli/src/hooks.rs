//! The `post-checkout`, `post-commit`, and `post-merge` hook entry points.
//!
//! All three keep lockable files read-only: files matching a `lockable`
//! pattern in `.gitattributes` lose their write bit unless the user holds
//! the lock, so nobody edits a file without locking it first. A checkout,
//! commit, or merge can add such files or change which files are lockable.
//!
//! Each hook walks every file in the index. Upstream's `post-checkout` and
//! `post-commit` only check the paths that changed.

use std::path::Path;

use crate::lockable;

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("{0}")]
    Usage(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Run `post-checkout <prev-sha> <post-sha> <flag>`.
///
/// The flag is 1 for a branch checkout and 0 for a file checkout. Only the
/// argument count is checked.
pub fn post_checkout(
    cwd: &Path,
    config: &git_lfs_git::Config,
    args: &[String],
) -> Result<(), HookError> {
    if args.len() != 3 {
        return Err(HookError::Usage(
            "post-checkout: expected 3 args (prev-sha, post-sha, flag); \
             this should be run through Git's post-checkout hook"
                .into(),
        ));
    }
    fix_write_flags(cwd, config, "post-checkout");
    Ok(())
}

/// Run `post-commit`, which takes no arguments.
pub fn post_commit(
    cwd: &Path,
    config: &git_lfs_git::Config,
    args: &[String],
) -> Result<(), HookError> {
    if !args.is_empty() {
        return Err(HookError::Usage(format!(
            "post-commit: expected 0 args, got {}",
            args.len()
        )));
    }
    fix_write_flags(cwd, config, "post-commit");
    Ok(())
}

/// Run `post-merge <squash-flag>`.
///
/// Only the argument count is checked.
pub fn post_merge(
    cwd: &Path,
    config: &git_lfs_git::Config,
    args: &[String],
) -> Result<(), HookError> {
    if args.len() != 1 {
        return Err(HookError::Usage(
            "post-merge: expected 1 arg (squash-flag); \
             this should be run through Git's post-merge hook"
                .into(),
        ));
    }
    fix_write_flags(cwd, config, "post-merge");
    Ok(())
}

/// Set the mode of every lockable file, for the hook named `hook`.
///
/// A failure is only a warning, as in upstream, so that it doesn't become
/// the exit status of the `git checkout`, `git commit` or `git merge` that
/// ran the hook.
fn fix_write_flags(cwd: &Path, config: &git_lfs_git::Config, hook: &str) {
    if let Err(e) = lockable::enforce_workdir(cwd, config) {
        eprintln!("Warning: {hook} locked file check failed: {e}");
    }
}

//! The `post-checkout`, `post-commit`, and `post-merge` hook entry points.
//!
//! All three keep lockable files read-only: files matching a `lockable`
//! pattern in `.gitattributes` lose their write bit unless the user holds
//! the lock, so nobody edits a file without locking it first. A checkout,
//! commit, or merge can add such files or change which files are lockable.
//!
//! As in upstream, `post-commit` and a branch checkout only check the
//! paths that changed. Git doesn't tell `post-merge` what changed, so it
//! checks every file in the index, as does a checkout of files.

use crate::lockable;

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    /// The hook was run with the wrong number of arguments, so not by Git.
    /// Holds the hook's name. The message is upstream's.
    #[error("This should be run through Git's {0} hook.  Run `git lfs update` to install it.")]
    NotRunByGit(&'static str),
}

/// Run `post-checkout <prev-sha> <post-sha> <flag>`.
///
/// The flag is 1 for a branch checkout and 0 for a file checkout. Only the
/// argument count is checked.
pub fn post_checkout(repo: &git_lfs_git::Repo, args: &[String]) -> Result<(), HookError> {
    let [prev, post, flag] = args else {
        return Err(HookError::NotRunByGit("post-checkout"));
    };
    // A clone's checkout has no previous commit, all zeros.
    if flag == "1" && !prev.bytes().all(|b| b == b'0') {
        fix_changed(repo, "post-checkout", prev, Some(post));
    } else {
        fix_write_flags(repo, "post-checkout");
    }
    Ok(())
}

/// Run `post-commit`. Git passes no arguments, and any are ignored, as in
/// upstream.
pub fn post_commit(repo: &git_lfs_git::Repo) {
    fix_changed(repo, "post-commit", "HEAD", None);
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
        eprint!(
            "Warning: {hook} locked file check failed: {}",
            crate::error::trace(&e)
        );
    }
}

/// Set the mode of the lockable files that changed between `from` and
/// `to`, as [`git_lfs_git::index::changed_files`] finds them, for the hook named
/// `hook`. If that fails, every lockable file is checked, as upstream's
/// post-checkout does.
fn fix_changed(repo: &git_lfs_git::Repo, hook: &str, from: &str, to: Option<&str>) {
    if !lockable::lockable_readonly_enabled(repo.config()) {
        return;
    }
    let files = match git_lfs_git::index::changed_files(repo.cwd(), from, to) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("Warning: {hook} rev diff failed: {e}\nFalling back on full scan.");
            return fix_write_flags(repo, hook);
        }
    };
    if let Err(e) = lockable::enforce_paths(repo, files) {
        eprint!(
            "Warning: {hook} locked file check failed: {}",
            crate::error::trace(&e)
        );
    }
}

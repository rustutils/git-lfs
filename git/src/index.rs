//! The index and the working tree: listing, comparing, and updating them.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{CommandError, CommandFailure, Repo};

fn git(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd);
    command
}

/// The paths in the index, or only those `pathspec` matches, relative to
/// the directory `repo` was opened for.
///
/// A submodule is listed as its own path, without its contents. If Git
/// fails, the list is empty. Errors only if Git can't be run.
pub fn ls_files(repo: &Repo, pathspec: Option<&OsStr>) -> Result<Vec<PathBuf>, CommandError> {
    match repo.backend().ls_files(pathspec) {
        Err(e) if matches!(e.failure(), CommandFailure::Exited { .. }) => Ok(Vec::new()),
        result => result,
    }
}

/// The paths in the index that the exclude pattern `pattern` matches, as
/// in a `.gitignore`, relative to the directory `repo` was opened for.
/// Bytes that aren't UTF-8 are replaced.
///
/// Empty if Git fails.
pub fn ls_files_excluded(repo: &Repo, pattern: &OsStr) -> Vec<String> {
    repo.backend()
        .ls_files_excluded(pattern)
        .unwrap_or_default()
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

/// The paths that differ between the commits `from` and `to`, or that
/// `from` changed from its parent without `to`.
///
/// A root commit lists all of its files.
pub fn changed_files(
    repo: &Repo,
    from: &str,
    to: Option<&str>,
) -> Result<Vec<PathBuf>, CommandError> {
    repo.backend().changed_files(from, to)
}

/// Whether `git status` has anything to say about `path`, relative to the
/// root of the working tree: a staged or unstaged change, or an untracked
/// file.
///
/// False if Git fails.
pub fn has_changes(repo: &Repo, path: &Path) -> bool {
    repo.backend().has_changes(path).unwrap_or(false)
}

/// Whether any tracked file has a staged or unstaged change. Untracked
/// files don't count.
pub fn has_tracked_changes(repo: &Repo) -> Result<bool, CommandError> {
    repo.backend().has_tracked_changes()
}

/// Refresh the index's cached file information for `paths`, relative to
/// the root of the working tree, so that Git doesn't take a rewritten
/// file for a modified one.
///
/// A path that is still modified isn't an error.
pub fn refresh(repo: &Repo, paths: &[PathBuf]) -> Result<(), CommandError> {
    repo.backend().refresh_index(Some(paths))
}

/// Check out `HEAD` over the working tree and the index, which discards
/// the changes to tracked files.
pub fn checkout_head(cwd: &Path) -> Result<(), CommandError> {
    let mut command = git(cwd);
    command.args(["checkout", "-f", "HEAD", "--"]);
    crate::error::checked_output(&mut command)?;
    Ok(())
}

/// Stage `paths`. Git's messages go to stderr, so a failure has only the
/// exit code.
pub fn add(cwd: &Path, paths: &[OsString]) -> Result<(), CommandError> {
    let mut command = git(cwd);
    command.arg("add").args(paths);
    let status = command
        .status()
        .map_err(|e| CommandError::spawn(&command, e))?;
    if !status.success() {
        return Err(CommandError::exited(&command, status.code(), ""));
    }
    Ok(())
}

/// Whether the index differs from `HEAD` in any of `paths`.
pub fn has_staged_changes(cwd: &Path, paths: &[OsString]) -> Result<bool, CommandError> {
    let mut command = git(cwd);
    command
        .args(["diff", "--cached", "--quiet", "--"])
        .args(paths);
    let status = command
        .status()
        .map_err(|e| CommandError::spawn(&command, e))?;
    Ok(!status.success())
}

/// Commit `paths` as they are in the working tree, with `message`, and
/// leave anything else that is staged as it is.
pub fn commit_only(cwd: &Path, message: &OsStr, paths: &[OsString]) -> Result<(), CommandError> {
    let mut command = git(cwd);
    command
        .args(["commit", "-q", "--allow-empty-message", "-m"])
        .arg(message)
        .args(["--only", "--"])
        .args(paths);
    crate::error::checked_output(&mut command)?;
    Ok(())
}

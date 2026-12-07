//! The index and the working tree: listing, comparing, and updating them.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::CommandError;

fn git(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd);
    command
}

/// The paths in NUL-separated output, with their bytes kept on Unix.
fn split_paths(output: &[u8]) -> Vec<PathBuf> {
    output
        .split(|&b| b == 0)
        .filter(|path| !path.is_empty())
        .map(crate::path_from_bytes)
        .collect()
}

/// The paths in the index, or only those `pathspec` matches.
///
/// A submodule is listed as its own path, without its contents. If
/// `git ls-files` fails, the list is empty. Errors only if Git can't be
/// run.
pub fn ls_files(cwd: &Path, pathspec: Option<&OsStr>) -> Result<Vec<PathBuf>, CommandError> {
    let mut command = git(cwd);
    command.args(["ls-files", "-z"]);
    if let Some(pathspec) = pathspec {
        command.arg("--").arg(pathspec);
    }
    let out = crate::error::output(&mut command)?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    Ok(split_paths(&out.stdout))
}

/// The paths in the index that the exclude pattern `pattern` matches, as
/// in a `.gitignore`. Bytes that aren't UTF-8 are replaced.
///
/// Empty if Git fails.
pub fn ls_files_excluded(cwd: &Path, pattern: &OsStr) -> Vec<String> {
    let out = git(cwd)
        .args(["ls-files", "--ignored", "--cached", "-z", "-x"])
        .arg(pattern)
        .output();
    match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// The paths that differ between the commits `from` and `to`, or that
/// `from` changed from its parent without `to`.
///
/// A root commit lists all of its files.
pub fn changed_files(
    cwd: &Path,
    from: &str,
    to: Option<&str>,
) -> Result<Vec<PathBuf>, CommandError> {
    let mut command = git(cwd);
    command.args([
        "diff-tree",
        "--no-commit-id",
        "--name-only",
        "-r",
        "-z",
        "--root",
        from,
    ]);
    command.args(to);
    command.arg("--");
    let out = crate::error::checked_output(&mut command)?;
    Ok(split_paths(&out.stdout))
}

/// Whether `git status` has anything to say about `path`: a staged or
/// unstaged change, or an untracked file.
///
/// False if `git status` fails.
pub fn has_changes(root: &Path, path: &Path) -> bool {
    let out = git(root)
        .args(["status", "--porcelain", "--"])
        .arg(path)
        .output();
    matches!(out, Ok(out) if out.status.success() && !out.stdout.is_empty())
}

/// Whether any tracked file has a staged or unstaged change. Untracked
/// files don't count.
pub fn has_tracked_changes(cwd: &Path) -> Result<bool, CommandError> {
    let mut command = git(cwd);
    command.args(["status", "--porcelain", "--untracked-files=no"]);
    let out = crate::error::checked_output(&mut command)?;
    Ok(!out.stdout.trim_ascii().is_empty())
}

/// Refresh the index's cached file information for `paths`, so that Git
/// doesn't take a rewritten file for a modified one.
///
/// A path that is still modified isn't an error.
pub fn refresh(root: &Path, paths: &[PathBuf]) -> Result<(), CommandError> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut command = git(root);
    command
        // With `-q`, a path that is still modified isn't an error.
        .args(["update-index", "-q", "--refresh", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| CommandError::spawn(&command, e))?;
    if let Some(mut stdin) = child.stdin.take() {
        for path in paths {
            stdin
                .write_all(path.as_os_str().as_encoded_bytes())
                .and_then(|()| stdin.write_all(b"\0"))
                .map_err(|e| CommandError::io(&command, e))?;
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| CommandError::io(&command, e))?;
    if !out.status.success() {
        return Err(CommandError::from_output(&command, &out));
    }
    Ok(())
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

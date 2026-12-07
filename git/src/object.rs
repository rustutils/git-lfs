//! Single Git objects: whether one exists, reading one, and writing one.
//!
//! To read many objects, use [`cat_file`](crate::cat_file), which keeps
//! one `git cat-file` running.

use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};

use crate::CommandError;

/// Whether the object `id` is in the repository.
pub fn exists(cwd: &Path, id: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["cat-file", "-e", id])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The content of object `id`, which must be of type `kind`, such as
/// `blob` or `tag`.
pub fn read(cwd: &Path, kind: &str, id: &str) -> Result<Vec<u8>, CommandError> {
    crate::error::checked_output(&mut cat_file(cwd, kind, id)).map(|out| out.stdout)
}

/// The content of object `id` as `git cat-file -p` prints it, which for
/// a blob is the content itself.
pub fn read_pretty(cwd: &Path, id: &str) -> Result<Vec<u8>, CommandError> {
    read(cwd, "-p", id)
}

/// Read the content of object `id`, of type `kind`, with `consume`, as
/// Git writes it out.
pub fn read_with<T>(
    cwd: &Path,
    kind: &str,
    id: &str,
    consume: impl FnOnce(&mut ChildStdout) -> T,
) -> Result<T, CommandError> {
    let mut command = cat_file(cwd, kind, id);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| CommandError::spawn(&command, e))?;
    let mut stdout = child.stdout.take().expect("piped");
    let value = consume(&mut stdout);
    drop(stdout);
    let out = child
        .wait_with_output()
        .map_err(|e| CommandError::io(&command, e))?;
    if !out.status.success() {
        return Err(CommandError::from_output(&command, &out));
    }
    Ok(value)
}

fn cat_file(cwd: &Path, kind: &str, id: &str) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd).args(["cat-file", kind, id]);
    command
}

/// Write `content` to the repository as an object of type `kind`, and
/// return its ID.
pub fn write(cwd: &Path, kind: &str, content: &[u8]) -> Result<String, CommandError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(["hash-object", "-t", kind, "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| CommandError::spawn(&command, e))?;
    {
        let mut stdin = child.stdin.take().expect("piped");
        stdin
            .write_all(content)
            .map_err(|e| CommandError::io(&command, e))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| CommandError::io(&command, e))?;
    if !out.status.success() {
        return Err(CommandError::from_output(&command, &out));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Whether the repository in the current directory names objects by
/// SHA-256. False outside a repository.
pub fn uses_sha256() -> bool {
    Command::new("git")
        .args(["rev-parse", "--show-object-format"])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"sha256")
}

/// The line `git ls-tree` prints for `path` in the tree of `treeish`: its
/// mode, type, ID and name. Empty if the tree has no such entry.
///
/// `None` if Git fails.
pub fn tree_entry(cwd: &Path, treeish: &OsStr, path: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .arg("ls-tree")
        .arg(treeish)
        .args(["--", path])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

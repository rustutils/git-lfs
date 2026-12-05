//! Makes lockable files read-only unless the user holds their lock.
//!
//! A file is lockable if `.gitattributes` gives it the `lockable`
//! attribute. Other files are never changed here. On Unix, making a file
//! writable adds only the owner's write bit, and making it read-only
//! removes all write bits.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use git_lfs_git::AttrSet;

/// Paths the user holds locks for, relative to the repository root with
/// `/` separators.
///
/// `Empty` means no locks, whether because none are held or because they
/// couldn't be found out.
pub enum HeldLocks {
    Empty,
    Paths(HashSet<String>),
}

impl HeldLocks {
    pub fn contains(&self, path: &str) -> bool {
        match self {
            Self::Empty => false,
            Self::Paths(set) => set.contains(path),
        }
    }

    /// The locks `git lfs lock` recorded in the local cache, as upstream's
    /// hooks use.
    ///
    /// Only if the cache can't be read is the server asked, as upstream
    /// does too.
    pub fn load(repo: &git_lfs_git::Repo) -> Self {
        match crate::lock_cache::read_checked(repo) {
            Some(locks) => Self::from_paths(locks.into_iter().map(|l| l.path).collect()),
            None => Self::from_server(repo),
        }
    }

    fn from_paths(held: HashSet<String>) -> Self {
        if held.is_empty() {
            Self::Empty
        } else {
            Self::Paths(held)
        }
    }

    /// Ask the default remote's server which locks are ours.
    ///
    /// A failure keeps the locks found before it, so a hook never fails
    /// because of it. A failure on the first page gives `Empty`, which
    /// makes every lockable file read-only.
    fn from_server(repo: &git_lfs_git::Repo) -> Self {
        let mut found = Vec::new();
        let _ = our_locks_from_server(repo, &mut found);
        Self::from_paths(found.into_iter().map(|l| l.path).collect())
    }
}

/// Why our locks couldn't all be fetched from the server.
#[derive(Debug, thiserror::Error)]
pub enum FetchLocksError {
    /// The async runtime couldn't be started.
    #[error("can't start the async runtime")]
    Runtime(#[source] io::Error),
    /// The lock client couldn't be set up.
    #[error(transparent)]
    Setup(crate::fetcher::SetupError),
    /// A page of the list couldn't be fetched.
    #[error(transparent)]
    Verify(crate::lock_client::LockClientError),
}

/// Add our locks on the default remote's server to `found`, over HTTP or
/// pure SSH, whichever the lock commands use.
///
/// On a failure, `found` has the locks from the pages before it.
pub fn our_locks_from_server(
    repo: &git_lfs_git::Repo,
    found: &mut Vec<git_lfs_api::Lock>,
) -> Result<(), FetchLocksError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(FetchLocksError::Runtime)?;
    let client = crate::lock_client::build_lock_client(repo, None, std::sync::Arc::new(runtime))
        .map_err(FetchLocksError::Setup)?;
    let mut req = git_lfs_api::VerifyLocksRequest::default();
    loop {
        let page = client.verify_locks(&req).map_err(FetchLocksError::Verify)?;
        found.extend(page.ours);
        // An empty cursor ends the list too.
        match page.next_cursor.filter(|c| !c.is_empty()) {
            Some(c) => req.cursor = Some(c),
            None => return Ok(()),
        }
    }
}

/// Make each lockable path in `paths` writable if its lock is held, and
/// read-only otherwise.
pub fn apply_modes<I>(cwd: &Path, paths: I, attrs: &AttrSet, held: &HeldLocks) -> io::Result<()>
where
    I: IntoIterator<Item = PathBuf>,
{
    for path in paths {
        // Patterns and lock paths are matched as text.
        let name = path.to_string_lossy();
        if !attrs.is_lockable(&name) {
            continue;
        }
        chmod_writable(cwd, &path, held.contains(&name))?;
    }
    Ok(())
}

/// Make `path`, relative to `cwd`, writable whether or not it's lockable.
///
/// `git lfs lock` calls this after taking a lock, and `git lfs track
/// --not-lockable` to undo an earlier read-only mode.
pub fn force_writable(cwd: &Path, path: impl AsRef<Path>) -> io::Result<()> {
    chmod_writable(cwd, path.as_ref(), true)
}

/// Make `path` read-only if it's lockable. `git lfs unlock` calls this.
pub fn enforce_readonly_if_lockable(
    cwd: &Path,
    attrs: &AttrSet,
    path: impl AsRef<Path>,
) -> io::Result<()> {
    let path = path.as_ref();
    if !attrs.is_lockable(&path.to_string_lossy()) {
        return Ok(());
    }
    chmod_writable(cwd, path, false)
}

/// Set the mode of every lockable file in the index.
///
/// The post-merge hook calls this, and the other hooks when they can't
/// tell what changed. The locks are only looked up if some file is
/// lockable.
pub fn enforce_workdir(repo: &git_lfs_git::Repo) -> io::Result<()> {
    if !lockable_readonly_enabled(repo.config()) {
        return Ok(());
    }
    enforce_paths(repo, ls_files(repo.cwd())?)
}

/// Set the mode of the lockable files among `files`, paths relative to
/// the work tree's root.
///
/// The locks are only looked up if some file is lockable.
pub fn enforce_paths(repo: &git_lfs_git::Repo, files: Vec<PathBuf>) -> io::Result<()> {
    if !lockable_readonly_enabled(repo.config()) {
        return Ok(());
    }
    let attrs = AttrSet::from_workdir(repo.cwd()).map_err(io::Error::other)?;
    if !files
        .iter()
        .any(|f| attrs.is_lockable(&f.to_string_lossy()))
    {
        return Ok(());
    }
    let held = HeldLocks::load(repo);
    apply_modes(repo.cwd(), files, &attrs, &held)
}

/// Whether lockable files should be made read-only.
///
/// True unless `GIT_LFS_SET_LOCKABLE_READONLY` or
/// `lfs.setlockablereadonly` is false, as in upstream's
/// `SetLockableFilesReadOnly`. `.lfsconfig` can't set it.
pub fn lockable_readonly_enabled(config: &git_lfs_git::Config) -> bool {
    if !git_lfs_git::config::env_bool("GIT_LFS_SET_LOCKABLE_READONLY", true) {
        return false;
    }
    config.bool("lfs.setlockablereadonly", true)
}

/// The paths that differ between the commits `from` and `to`, or that
/// `from` changed from its parent without `to`, like upstream's
/// `GetFilesChanged`.
///
/// Unlike upstream, a root commit lists all of its files.
pub fn changed_files(cwd: &Path, from: &str, to: Option<&str>) -> io::Result<Vec<PathBuf>> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd).args([
        "diff-tree",
        "--no-commit-id",
        "--name-only",
        "-r",
        "-z",
        "--root",
        from,
    ]);
    cmd.args(to);
    cmd.arg("--");
    let out = cmd
        .output()
        .map_err(|e| io::Error::other(git_lfs_git::CommandError::spawn(&cmd, e)))?;
    if !out.status.success() {
        return Err(io::Error::other(git_lfs_git::CommandError::from_output(
            &cmd, &out,
        )));
    }
    Ok(split_paths(&out.stdout))
}

/// List the paths in the index.
///
/// A submodule is listed as its own path, without its contents. A failed
/// `git ls-files` gives an empty list.
pub fn ls_files(cwd: &Path) -> io::Result<Vec<PathBuf>> {
    ls_files_inner(cwd, &[])
}

/// List the paths in the index that match the `.gitattributes` pattern
/// `pattern`, as a pathspec.
///
/// `git lfs track` uses this to find the files whose lockable state it
/// just changed.
pub fn ls_files_matching(cwd: &Path, pattern: &OsStr) -> io::Result<Vec<PathBuf>> {
    // A leading `/` anchors a `.gitattributes` pattern at the root, but in
    // a pathspec it's an absolute path that git rejects, so it's dropped.
    let bytes = pattern.as_encoded_bytes();
    let stripped = bytes
        .strip_prefix(b"/")
        .filter(|s| !s.is_empty())
        .unwrap_or(bytes);
    ls_files_inner(
        cwd,
        &["--".as_ref(), &crate::ref_args::from_bytes(stripped)],
    )
}

fn ls_files_inner(cwd: &Path, extra: &[&OsStr]) -> io::Result<Vec<PathBuf>> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd).args(["ls-files", "-z"]);
    for a in extra {
        cmd.arg(a);
    }
    let out = cmd.output()?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    Ok(split_paths(&out.stdout))
}

/// The paths in NUL-separated Git output, with their bytes kept on Unix.
fn split_paths(output: &[u8]) -> Vec<PathBuf> {
    output
        .split(|&b| b == 0)
        .filter(|c| !c.is_empty())
        .map(|b| crate::ref_args::from_bytes(b).into())
        .collect()
}

#[cfg(unix)]
fn chmod_writable(cwd: &Path, path: &Path, writable: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let full = cwd.join(path);
    let meta = match fs::metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.is_file() {
        return Ok(());
    }
    let mut perms = meta.permissions();
    let mode = perms.mode();
    let new_mode = if writable {
        mode | 0o200
    } else {
        mode & !0o222
    };
    if new_mode != mode {
        perms.set_mode(new_mode);
        fs::set_permissions(&full, perms)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn chmod_writable(cwd: &Path, path: &Path, writable: bool) -> io::Result<()> {
    let full = cwd.join(path);
    let meta = match fs::metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.is_file() {
        return Ok(());
    }
    let mut perms = meta.permissions();
    perms.set_readonly(!writable);
    fs::set_permissions(&full, perms)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn held_locks_contains() {
        let mut set = HashSet::new();
        set.insert("a.dat".to_string());
        let h = HeldLocks::Paths(set);
        assert!(h.contains("a.dat"));
        assert!(!h.contains("b.dat"));

        let empty = HeldLocks::Empty;
        assert!(!empty.contains("a.dat"));
    }

    #[cfg(unix)]
    #[test]
    fn apply_modes_strips_write_for_lockable_unheld() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("foo.dat"), "x").unwrap();
        std::fs::write(tmp.path().join(".gitattributes"), "*.dat lockable\n").unwrap();
        let attrs = AttrSet::from_workdir(tmp.path()).unwrap();
        apply_modes(
            tmp.path(),
            [PathBuf::from("foo.dat")],
            &attrs,
            &HeldLocks::Empty,
        )
        .unwrap();
        let mode = std::fs::metadata(tmp.path().join("foo.dat"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode & 0o222, 0, "no write bits expected; got {mode:o}");
    }

    #[cfg(unix)]
    #[test]
    fn apply_modes_keeps_writable_for_held_lockable() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("foo.dat"), "x").unwrap();
        std::fs::write(tmp.path().join(".gitattributes"), "*.dat lockable\n").unwrap();
        let attrs = AttrSet::from_workdir(tmp.path()).unwrap();
        let mut held_set = HashSet::new();
        held_set.insert("foo.dat".to_string());
        apply_modes(
            tmp.path(),
            [PathBuf::from("foo.dat")],
            &attrs,
            &HeldLocks::Paths(held_set),
        )
        .unwrap();
        let mode = std::fs::metadata(tmp.path().join("foo.dat"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_ne!(mode & 0o200, 0, "owner write expected; got {mode:o}");
    }

    #[cfg(unix)]
    #[test]
    fn apply_modes_leaves_non_lockable_alone() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let f = tmp.path().join("foo.bin");
        std::fs::write(&f, "x").unwrap();
        // Start writable.
        let mut p = std::fs::metadata(&f).unwrap().permissions();
        p.set_mode(0o644);
        std::fs::set_permissions(&f, p).unwrap();

        let attrs = AttrSet::from_workdir(tmp.path()).unwrap(); // empty
        apply_modes(
            tmp.path(),
            [PathBuf::from("foo.bin")],
            &attrs,
            &HeldLocks::Empty,
        )
        .unwrap();
        let mode = std::fs::metadata(&f).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "non-lockable file should be untouched");
    }

    #[cfg(unix)]
    #[test]
    fn force_writable_adds_owner_write() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let f = tmp.path().join("foo.dat");
        std::fs::write(&f, "x").unwrap();
        let mut p = std::fs::metadata(&f).unwrap().permissions();
        p.set_mode(0o444);
        std::fs::set_permissions(&f, p).unwrap();

        force_writable(tmp.path(), "foo.dat").unwrap();
        let mode = std::fs::metadata(&f).unwrap().permissions().mode() & 0o777;
        assert_ne!(mode & 0o200, 0, "owner write expected after force_writable");
    }
}

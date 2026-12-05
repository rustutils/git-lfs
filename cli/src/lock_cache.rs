//! Local record of the user's own locks, for `git lfs locks --local`.
//!
//! `git lfs lock` adds each lock it takes and `git lfs unlock` removes it.
//! The record is one JSON array in `<lfs dir>/cache/locks.json`, shared by
//! all remotes and refs. Concurrent updates can lose entries, since nothing
//! locks the file.
//!
//! The results of the last full `git lfs locks` search are saved under
//! `<lfs dir>/cache/locks/<ref>/`, for `git lfs locks --cached`, in the same
//! place and format as upstream.
//!
//! Every update here is best-effort: errors are ignored, so a failed
//! update never fails the lock command.
//!
//! Upstream records the user's locks in `<lfs dir>/lockcache.db`, in its
//! own format. When that file exists, the first read here rebuilds ours
//! from the server and deletes it, so a clone has one record, which is
//! never stale. See [`adopt_upstream`].

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Once;

use git_lfs_api::Lock;
use serde::Serialize;

/// Path of the cache file for the repository at `cwd`.
pub fn cache_path(repo: &git_lfs_git::Repo) -> Result<PathBuf, git_lfs_git::Error> {
    Ok(repo.lfs_dir()?.join("cache").join("locks.json"))
}

/// Path of upstream's record of the user's locks.
fn upstream_cache_path(repo: &git_lfs_git::Repo) -> Result<PathBuf, git_lfs_git::Error> {
    Ok(repo.lfs_dir()?.join("lockcache.db"))
}

/// Replace upstream's record of the user's locks with ours, built from
/// the server.
///
/// After a switch from upstream, our record would be empty or stale, and
/// the hooks would make files the user holds locks on read-only. Upstream's
/// file is deleted only once ours has the server's full list. Until then a
/// warning says what failed, and our record is used as it is.
///
/// Tried once for each process.
fn adopt_upstream(repo: &git_lfs_git::Repo) {
    static TRIED: Once = Once::new();
    TRIED.call_once(|| {
        let (Ok(ours), Ok(theirs)) = (cache_path(repo), upstream_cache_path(repo)) else {
            return;
        };
        if !theirs.exists() {
            return;
        }
        let mut locks = Vec::new();
        match crate::lockable::our_locks_from_server(repo, &mut locks) {
            Ok(()) => {
                if write(&ours, &locks).is_ok() {
                    log::trace!(
                        "lock cache: replaced {} with the server's list",
                        theirs.display()
                    );
                    let _ = fs::remove_file(&theirs);
                }
            }
            Err(e) => eprint!(
                "warning: can't get your locks from the server to replace {}\n  -> {}\
                 hint: until then, files you hold locks on may be read-only. Run \
                 `git lfs locks --verify` to try again\n",
                theirs.display(),
                crate::error::trace(&e),
            ),
        }
    });
}

/// Read the cached locks, or none if the file is missing or invalid.
pub fn read(repo: &git_lfs_git::Repo) -> Vec<Lock> {
    adopt_upstream(repo);
    let Ok(path) = cache_path(repo) else {
        return Vec::new();
    };
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    serde_json::from_slice::<Vec<Lock>>(&bytes).unwrap_or_default()
}

/// Read the cached locks, telling a cache that can't be read apart from
/// a missing one.
///
/// A missing cache gives no locks. `None` means the file exists but can't
/// be read or parsed.
pub fn read_checked(repo: &git_lfs_git::Repo) -> Option<Vec<Lock>> {
    adopt_upstream(repo);
    let path = cache_path(repo).ok()?;
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
        Err(_) => None,
    }
}

/// Add `lock` to the cache, replacing an entry with the same id.
pub fn add(repo: &git_lfs_git::Repo, lock: &Lock) {
    let Ok(path) = cache_path(repo) else {
        return;
    };
    let mut locks = read(repo);
    locks.retain(|l| l.id != lock.id);
    locks.push(lock.clone());
    let _ = write(&path, &locks);
}

/// Replace the cached locks with `locks`, the server's full list.
///
/// Upstream's record is deleted too, since ours is now up to date.
pub fn replace(repo: &git_lfs_git::Repo, locks: &[Lock]) {
    if let Ok(path) = cache_path(repo)
        && write(&path, locks).is_ok()
        && let Ok(theirs) = upstream_cache_path(repo)
    {
        let _ = fs::remove_file(theirs);
    }
}

/// Remove the entry with `id`, if there is one.
pub fn remove_by_id(repo: &git_lfs_git::Repo, id: &str) {
    let Ok(path) = cache_path(repo) else {
        return;
    };
    let mut locks = read(repo);
    let before = locks.len();
    locks.retain(|l| l.id != id);
    if locks.len() == before {
        return;
    }
    let _ = write(&path, &locks);
}

/// Remove every entry for `repo_relative_path`.
///
/// Path-based unlock calls this as well as [`remove_by_id`], in case the
/// cache has the path under a different id.
pub fn remove_by_path(repo: &git_lfs_git::Repo, repo_relative_path: &str) {
    let Ok(file) = cache_path(repo) else {
        return;
    };
    let mut locks = read(repo);
    let before = locks.len();
    locks.retain(|l| l.path != repo_relative_path);
    if locks.len() == before {
        return;
    }
    let _ = write(&file, &locks);
}

/// Path of the saved search results of `kind` for `refspec`.
///
/// `kind` is `remote` for a plain search, or `verifiable` for one with
/// `--verify`. Only the plain names in `refspec` are used, so a `--ref`
/// with `..` or an absolute path stays inside the cache directory.
pub fn search_path(
    repo: &git_lfs_git::Repo,
    refspec: Option<&str>,
    kind: &str,
) -> Result<PathBuf, git_lfs_git::Error> {
    let mut dir = repo.lfs_dir()?.join("cache").join("locks");
    if let Some(r) = refspec {
        dir.extend(Path::new(r).components().filter_map(|c| match c {
            std::path::Component::Normal(name) => Some(name),
            _ => None,
        }));
    }
    Ok(dir.join(kind))
}

/// Save search results to `path`.
pub fn save_search<T: Serialize + ?Sized>(path: &Path, results: &T) {
    let Ok(bytes) = serde_json::to_vec(results) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, bytes);
}

fn write(path: &Path, locks: &[Lock]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(locks).map_err(io::Error::other)?;
    fs::write(path, bytes)
}

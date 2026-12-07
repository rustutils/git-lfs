//! The current refspec, recently updated refs, and linked worktrees.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{CommandError, Config, Error, Repo};

/// The ref to send with download requests: the branch that the current
/// one merges from.
///
/// This is the current branch's `branch.<name>.merge` if set, or else
/// `refs/heads/<name>`. Returns `None` on a detached HEAD.
pub fn current_refspec(repo: &Repo) -> Result<Option<String>, Error> {
    Ok(repo
        .current_branch()?
        .map(|branch| tracking_ref(repo.config(), branch)))
}

/// The ref to send with lock and upload requests: the one that pushing
/// the current branch to `remote` updates.
///
/// Without `remote`, that's the remote pushes go to. Returns `None` on a
/// detached HEAD.
pub fn push_refspec(repo: &Repo, remote: Option<&str>) -> Result<Option<String>, Error> {
    match repo.current_branch()? {
        Some(branch) => push_refspec_for(repo, remote, branch).map(Some),
        None => Ok(None),
    }
}

/// The ref that pushing `branch` to `remote` updates, by `push.default`.
///
/// As in upstream, `upstream` gives the branch it merges from, and so
/// does `simple`, the default, when `remote` is the one the branch pulls
/// from. Anything else gives the branch of the same name.
pub fn push_refspec_for(repo: &Repo, remote: Option<&str>, branch: &str) -> Result<String, Error> {
    let same_name = format!("refs/heads/{branch}");
    Ok(match config_value(repo.config(), "push.default") {
        None | Some("simple") => {
            let remote = match remote {
                Some(remote) => remote.to_owned(),
                None => match crate::endpoint::push_remote(repo)? {
                    Some(remote) => remote,
                    None => crate::endpoint::default_remote(repo)?,
                },
            };
            let pulls_from = config_value(repo.config(), &format!("branch.{branch}.remote"));
            if pulls_from == Some(remote.as_str()) {
                tracking_ref(repo.config(), branch)
            } else {
                same_name
            }
        }
        Some("upstream" | "tracking") => tracking_ref(repo.config(), branch),
        Some(_) => same_name,
    })
}

/// The ref that `branch` merges from, or its own if none is set.
fn tracking_ref(config: &Config, branch: &str) -> String {
    config_value(config, &format!("branch.{branch}.merge"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("refs/heads/{branch}"))
}

/// Whether `HEAD` names a commit, which it doesn't before the first one.
///
/// Errors when git can't tell, as outside a repository.
pub fn head_exists(cwd: &Path) -> Result<bool, Error> {
    head_exists_command(cwd).map_err(|source| Error::LookUpRef {
        name: "HEAD".to_owned(),
        source,
    })
}

/// [`head_exists`], with the error from the `git` command it runs.
fn head_exists_command(cwd: &Path) -> Result<bool, CommandError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"]);
    let out = crate::error::output(&mut command)?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(CommandError::from_output(&command, &out)),
    }
}

/// The ID of the object that `rev` names.
///
/// `None` if it names none, or Git can't be asked.
pub fn resolve(cwd: &Path, rev: impl AsRef<OsStr>) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(rev)
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|id| !id.is_empty())
}

/// The committer time of the commit that `rev` names, or `None` if it
/// names none.
pub fn committer_time(cwd: &Path, rev: &str) -> Option<SystemTime> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["log", "-1", "--format=%ct", rev])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let seconds: i64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(seconds as u64))
}

/// The full name of the ref that `rev` means, such as `refs/heads/main`
/// for `main`, or for a `HEAD` or an `@{u}` that is it.
///
/// Empty for a revision that isn't a ref, such as a commit ID. `None` if
/// Git fails, as it does when `rev` names nothing.
pub fn symbolic_full_name(cwd: &Path, rev: &str) -> Option<String> {
    rev_parse_name(cwd, "--symbolic-full-name", rev)
}

/// The short name of the ref that `rev` means, such as `main` for
/// `refs/heads/main`. Otherwise like [`symbolic_full_name`].
pub fn abbrev_ref(cwd: &Path, rev: &str) -> Option<String> {
    rev_parse_name(cwd, "--abbrev-ref", rev)
}

fn rev_parse_name(cwd: &Path, option: &str, rev: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", option, rev])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The full name of the ref that `name` means, with its bytes kept, even
/// when a file has the same name.
///
/// Empty when `name` isn't a ref, or when several refs match. Errors only
/// if Git can't be run.
pub fn full_name(cwd: &Path, name: &OsStr) -> Result<Vec<u8>, CommandError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--symbolic-full-name"])
        .arg(name)
        .arg("--");
    let out = crate::error::output(&mut command)?;
    let line = out.stdout.split(|&b| b == b'\n').next().unwrap_or_default();
    Ok(line.to_vec())
}

/// Whether there is a ref with the full name `name`.
pub fn exists(cwd: &Path, name: &OsStr) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["show-ref", "--verify", "--quiet"])
        .arg(name)
        .status()
        .is_ok_and(|status| status.success())
}

/// Point the ref `name` at `new`, if it points at `old` now.
pub fn update(cwd: &Path, name: &OsStr, new: &str, old: &str) -> Result<(), CommandError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .arg("update-ref")
        .arg(name)
        .args([new, old]);
    crate::error::checked_output(&mut command)?;
    Ok(())
}

/// The remote-tracking branches that contain `treeish`, such as
/// `origin/main`, in Git's order. `None` if Git fails.
pub fn remote_branches_containing(cwd: &Path, treeish: &str) -> Option<Vec<String>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["branch", "-r", "--contains", treeish])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// The value of `key`, if it's set and not empty.
fn config_value<'a>(config: &'a Config, key: &str) -> Option<&'a str> {
    config.get(key).filter(|v| !v.is_empty())
}

/// One ref returned by [`recent_branches`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RecentRef {
    /// Full ref name, such as `refs/heads/main`.
    ///
    /// Bytes that aren't UTF-8 are replaced, so name the ref to Git by
    /// [`oid`](Self::oid) instead.
    pub full: String,
    /// Object ID the ref points at, in hex.
    pub oid: String,
    /// Which namespace the ref is in.
    pub kind: RefKind,
    /// Committer date of the ref's commit, in seconds since the Unix epoch.
    pub committer_unix: i64,
}

/// Which namespace a ref is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RefKind {
    /// Under `refs/heads/`.
    LocalBranch,
    /// Under `refs/remotes/`.
    RemoteBranch,
    /// Under `refs/tags/`.
    Tag,
    /// Anything else (`refs/notes/`, `refs/stash`, custom namespaces).
    Other,
}

/// The output of `git for-each-ref --format=<format>` for the refs
/// matching `patterns`, or every ref if there are none: a line per ref.
///
/// Ref names keep their bytes, which needn't be UTF-8.
pub fn for_each_ref(cwd: &Path, format: &str, patterns: &[&str]) -> Result<Vec<u8>, Error> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .arg("for-each-ref")
        .arg(format!("--format={format}"))
        .args(patterns);
    crate::error::checked_output(&mut command)
        .map(|out| out.stdout)
        .map_err(|source| Error::ListRefs { source })
}

/// Refs whose commit was committed at or after `since`, newest first.
///
/// Like upstream's `RecentBranches` in `git/git.go`. Remote-tracking refs
/// are left out unless `include_remote_branches` is set, and with
/// `only_remote` only those of that remote are kept. Refs that don't
/// point directly at a commit, such as annotated tags, are left out.
pub fn recent_branches(
    cwd: &Path,
    since: SystemTime,
    include_remote_branches: bool,
    only_remote: Option<&str>,
) -> Result<Vec<RecentRef>, Error> {
    recent_branches_command(cwd, since, include_remote_branches, only_remote)
        .map_err(|source| Error::ListRefs { source })
}

/// [`recent_branches`], with the error from the `git` command it runs.
fn recent_branches_command(
    cwd: &Path,
    since: SystemTime,
    include_remote_branches: bool,
    only_remote: Option<&str>,
) -> Result<Vec<RecentRef>, CommandError> {
    let since_unix: i64 = since
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd).args([
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname) %(objectname) %(committerdate:unix)",
        "refs",
    ]);
    let out = crate::error::checked_output(&mut command)?;

    let mut result = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(full), Some(oid), Some(unix_str)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(committer_unix) = unix_str.trim().parse::<i64>() else {
            continue;
        };
        // Sorted newest first, so every remaining ref is older too.
        if committer_unix < since_unix {
            break;
        }
        let kind = classify_ref(full);
        if matches!(kind, RefKind::RemoteBranch) {
            if !include_remote_branches {
                continue;
            }
            if let Some(remote) = only_remote {
                let prefix = format!("refs/remotes/{remote}/");
                if !full.starts_with(&prefix) {
                    continue;
                }
            }
        }
        result.push(RecentRef {
            full: full.to_owned(),
            oid: oid.to_owned(),
            kind,
            committer_unix,
        });
    }
    Ok(result)
}

/// One worktree from [`worktrees`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorktreeEntry {
    /// Absolute path to the worktree's directory.
    pub dir: std::path::PathBuf,
    /// Commit the worktree's HEAD points at, or `None` if git didn't
    /// report one.
    ///
    /// On an unborn branch git reports the all-zero object ID, which is
    /// returned as is.
    pub head: Option<String>,
    /// Whether git considers the worktree prunable, usually because its
    /// directory was deleted and `git worktree prune` hasn't run since.
    pub prunable: bool,
}

/// The main worktree and every linked worktree.
///
/// Runs `git worktree list --porcelain -z`. Git before 2.36 has no `-z`,
/// so there it runs without, as upstream does, and a worktree path with a
/// newline in it can't be read. A bare main repository is left out.
pub fn worktrees(cwd: &Path) -> Result<Vec<WorktreeEntry>, Error> {
    worktrees_command(cwd).map_err(|source| Error::ListWorktrees { source })
}

/// [`worktrees`], with the error from the `git` command it runs.
fn worktrees_command(cwd: &Path) -> Result<Vec<WorktreeEntry>, CommandError> {
    let list = |nul: bool| {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(cwd)
            .args(["worktree", "list", "--porcelain"]);
        if nul {
            command.arg("-z");
        }
        crate::error::output(&mut command).map(|out| (command, out))
    };
    let (command, out) = list(true)?;
    if out.status.success() {
        return Ok(parse_worktree_list(&out.stdout, 0));
    }
    // A usage error, as for an unknown option.
    if out.status.code() == Some(129) {
        let (command, out) = list(false)?;
        if out.status.success() {
            return Ok(parse_worktree_list(&out.stdout, b'\n'));
        }
        return Err(CommandError::from_output(&command, &out));
    }
    Err(CommandError::from_output(&command, &out))
}

/// Parse `git worktree list --porcelain`, whose lines end in `end`: NUL
/// with `-z`, newline without. An empty line ends an entry.
fn parse_worktree_list(bytes: &[u8], end: u8) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for record in bytes.split(|&b| b == end) {
        let Ok(line) = std::str::from_utf8(record) else {
            continue;
        };
        if line.is_empty() {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            current = Some(WorktreeEntry {
                dir: std::path::PathBuf::from(rest),
                head: None,
                prunable: false,
            });
        } else if let Some(rest) = line.strip_prefix("HEAD ")
            && let Some(c) = current.as_mut()
        {
            c.head = Some(rest.to_owned());
        } else if line.starts_with("prunable")
            && let Some(c) = current.as_mut()
        {
            c.prunable = true;
        } else if line == "bare" {
            // A bare repository has no index or HEAD tree to look at.
            current = None;
        }
    }
    if let Some(entry) = current.take() {
        entries.push(entry);
    }
    entries
}

fn classify_ref(full: &str) -> RefKind {
    if full.starts_with("refs/heads/") {
        RefKind::LocalBranch
    } else if full.starts_with("refs/remotes/") {
        RefKind::RemoteBranch
    } else if full.starts_with("refs/tags/") {
        RefKind::Tag
    } else {
        RefKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::commit_helper;

    #[test]
    fn worktree_list_parses_with_and_without_nul() {
        let lines = [
            "worktree /repo",
            "HEAD 1111111111111111111111111111111111111111",
            "branch refs/heads/main",
            "",
            "worktree /linked",
            "HEAD 2222222222222222222222222222222222222222",
            "detached",
            "prunable gitdir file points to non-existent location",
            "",
        ];
        let nul: Vec<u8> = lines
            .iter()
            .flat_map(|l| [l.as_bytes(), b"\0"].concat())
            .collect();
        let newline = lines.iter().map(|l| format!("{l}\n")).collect::<String>();
        for entries in [
            parse_worktree_list(&nul, 0),
            parse_worktree_list(newline.as_bytes(), b'\n'),
        ] {
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].dir, std::path::Path::new("/repo"));
            assert_eq!(
                entries[0].head.as_deref(),
                Some("1111111111111111111111111111111111111111")
            );
            assert!(!entries[0].prunable);
            assert_eq!(entries[1].dir, std::path::Path::new("/linked"));
            assert!(entries[1].prunable);
        }
    }

    #[test]
    fn refspec_falls_back_to_current_branch() {
        let tmp = commit_helper::init_repo();
        commit_helper::commit_file(&tmp, "a.txt", b"hi");
        // init_repo uses --initial-branch=main.
        assert_eq!(
            current_refspec(&crate::Repo::open(tmp.path()).unwrap())
                .unwrap()
                .as_deref(),
            Some("refs/heads/main"),
        );
    }

    #[test]
    fn refspec_prefers_tracked_upstream() {
        let tmp = commit_helper::init_repo();
        commit_helper::commit_file(&tmp, "a.txt", b"hi");
        std::process::Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["config", "branch.main.merge", "refs/heads/tracked"])
            .status()
            .unwrap();
        assert_eq!(
            current_refspec(&crate::Repo::open(tmp.path()).unwrap())
                .unwrap()
                .as_deref(),
            Some("refs/heads/tracked"),
        );
    }

    #[test]
    fn recent_branches_returns_main_for_fresh_repo() {
        let tmp = commit_helper::init_repo();
        commit_helper::commit_file(&tmp, "a.txt", b"hi");
        let refs = recent_branches(tmp.path(), UNIX_EPOCH, true, None).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].full, "refs/heads/main");
        assert_eq!(refs[0].kind, RefKind::LocalBranch);
    }

    #[test]
    fn recent_branches_drops_remotes_when_excluded() {
        let tmp = commit_helper::init_repo();
        commit_helper::commit_file(&tmp, "a.txt", b"hi");
        // Synthesize a remote-tracking ref by pointing it at HEAD.
        let head = commit_helper::head_oid(&tmp);
        Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["update-ref", "refs/remotes/origin/main", &head])
            .status()
            .unwrap();
        let with_remotes = recent_branches(tmp.path(), UNIX_EPOCH, true, None).unwrap();
        let without = recent_branches(tmp.path(), UNIX_EPOCH, false, None).unwrap();
        assert!(
            with_remotes
                .iter()
                .any(|r| r.full == "refs/remotes/origin/main")
        );
        assert!(!without.iter().any(|r| r.full == "refs/remotes/origin/main"));
        // Local branch always survives.
        assert!(without.iter().any(|r| r.full == "refs/heads/main"));
    }

    #[test]
    fn recent_branches_only_remote_filter() {
        let tmp = commit_helper::init_repo();
        commit_helper::commit_file(&tmp, "a.txt", b"hi");
        let head = commit_helper::head_oid(&tmp);
        for r in ["refs/remotes/origin/main", "refs/remotes/upstream/main"] {
            Command::new("git")
                .arg("-C")
                .arg(tmp.path())
                .args(["update-ref", r, &head])
                .status()
                .unwrap();
        }
        let only_origin = recent_branches(tmp.path(), UNIX_EPOCH, true, Some("origin")).unwrap();
        assert!(
            only_origin
                .iter()
                .any(|r| r.full == "refs/remotes/origin/main")
        );
        assert!(
            !only_origin
                .iter()
                .any(|r| r.full == "refs/remotes/upstream/main")
        );
    }

    #[test]
    fn recent_branches_skips_old_refs() {
        let tmp = commit_helper::init_repo();
        commit_helper::commit_file(&tmp, "a.txt", b"hi");
        // Cutoff strictly in the future, so no refs qualify.
        let future = SystemTime::now() + std::time::Duration::from_secs(86400);
        let refs = recent_branches(tmp.path(), future, true, None).unwrap();
        assert!(refs.is_empty());
    }

    #[test]
    fn refspec_none_on_detached_head() {
        let tmp = commit_helper::init_repo();
        commit_helper::commit_file(&tmp, "a.txt", b"hi");
        let head = commit_helper::head_oid(&tmp);
        std::process::Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["checkout", "--quiet", &head])
            .status()
            .unwrap();
        assert_eq!(
            current_refspec(&crate::Repo::open(tmp.path()).unwrap()).unwrap(),
            None
        );
    }
}

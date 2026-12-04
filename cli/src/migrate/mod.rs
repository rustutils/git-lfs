//! `git lfs migrate`: report on or rewrite history for LFS.
//!
//! [`info()`] walks history read-only and reports file sizes by
//! extension. [`import()`] and [`export()`] rewrite history by piping
//! `git fast-export` through a [`transform`] into `git fast-import`,
//! converting matching blobs to or from LFS pointers. This module holds
//! the ref selection, path filtering, and size helpers they share.

mod export;
mod fast_export;
mod fast_import;
mod import;
mod info;
mod pipeline;
mod rewritten;
mod transform;

pub use export::{ExportOptions, export};
pub use import::{ImportOptions, import};
pub use info::{InfoOptions, PointerMode, info};
pub(crate) use pipeline::working_tree_dirty;

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;

use git_lfs_git::attr::PathPatterns;

#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] git_lfs_store::StoreError),
    /// The attributes files couldn't be read.
    #[error("can't read the attributes files")]
    Attributes(#[from] git_lfs_git::FileError),
    #[error("{0}")]
    Other(String),
    /// A usage error, printed without the `git-lfs:` prefix.
    ///
    /// The migrate shell tests compare these messages exactly.
    #[error("{0}")]
    Usage(String),
}

/// Which refs a subcommand walks.
///
/// Explicit branches, the current branch by default, or every local ref
/// with `--everything`.
#[derive(Debug, Clone, Default)]
pub struct RefSelection {
    pub branches: Vec<String>,
    pub everything: bool,
    /// `--include-ref`.
    pub include_ref: Vec<String>,
    /// `--exclude-ref`.
    pub exclude_ref: Vec<String>,
    /// `--skip-fetch`: don't fetch the remotes before leaving out what
    /// they have.
    pub skip_fetch: bool,
}

impl RefSelection {
    /// The refs to include in the walk and those to exclude.
    ///
    /// Adds `--include-ref` and `--exclude-ref` to the refs from
    /// [`resolve_refs`], checks that each is a commit, and leaves out
    /// commits already on a remote as [`exclude_remote_refs`] says. The
    /// included refs can be empty, as on an unborn branch.
    pub(super) fn select(
        &self,
        repo: &git_lfs_git::Repo,
    ) -> Result<(Vec<OsString>, Vec<OsString>), MigrateError> {
        let (mut include_refs, mut exclude_refs) = resolve_refs(repo, self)?;
        for r in self.include_ref.iter().map(OsString::from) {
            if !include_refs.contains(&r) {
                include_refs.push(r);
            }
        }
        for r in self.exclude_ref.iter().map(OsString::from) {
            if !exclude_refs.contains(&r) {
                exclude_refs.push(r);
            }
        }
        validate_refs(repo.cwd(), &include_refs, &exclude_refs)?;
        exclude_remote_refs(repo, self, &mut exclude_refs)?;
        Ok((include_refs, exclude_refs))
    }
}

impl RefSelection {
    /// Fail if no ref was named and HEAD is detached.
    ///
    /// Import and export rewrite branches. Upstream rewrites the commits
    /// from a detached HEAD but moves no ref, so nothing visibly changes.
    pub(super) fn require_branch(&self, repo: &git_lfs_git::Repo) -> Result<(), MigrateError> {
        if self.everything
            || !self.branches.is_empty()
            || !git_lfs_git::refs::head_exists(repo.cwd())?
            || repo.current_branch()?.is_some()
        {
            return Ok(());
        }
        Err(MigrateError::Other(
            "HEAD is detached: name a branch to migrate, or use --everything".into(),
        ))
    }
}

/// Resolve the refs to include and exclude in the walk.
///
/// A `^name` argument is an exclude. With no arguments this is the
/// current branch, `HEAD` when it's detached, or nothing on an unborn
/// branch.
fn resolve_refs(
    repo: &git_lfs_git::Repo,
    sel: &RefSelection,
) -> Result<(Vec<OsString>, Vec<OsString>), MigrateError> {
    if sel.everything {
        if !sel.branches.is_empty() {
            return Err(MigrateError::Usage(
                "Cannot use --everything with explicit reference arguments".into(),
            ));
        }
        return Ok((all_local_refs(repo.cwd())?, Vec::new()));
    }

    if sel.branches.is_empty() {
        // An unborn HEAD still has a branch name, which rev-list would
        // reject.
        if !git_lfs_git::refs::head_exists(repo.cwd())? {
            return Ok((Vec::new(), Vec::new()));
        }
        let Some(head) = repo.current_branch()? else {
            return Ok((vec!["HEAD".into()], Vec::new()));
        };
        return Ok((vec![head.into()], Vec::new()));
    }

    let mut include = Vec::new();
    let mut exclude = Vec::new();
    for arg in &sel.branches {
        if let Some(rest) = arg.strip_prefix('^') {
            exclude.push(full_ref_name(repo.cwd(), rest).into());
        } else {
            include.push(full_ref_name(repo.cwd(), arg).into());
        }
    }
    Ok((include, exclude))
}

/// The full name of the ref that `name` means, such as `refs/heads/main`
/// for `main`.
///
/// A short name can also be a path, which Git then refuses as ambiguous,
/// and the rewritten ref is written under the name given. Git picks the
/// ref, so a tag wins over a branch of the same name. Anything that isn't
/// a ref, such as a commit ID, is returned as it is.
fn full_ref_name(cwd: &Path, name: &str) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--symbolic-full-name", name, "--"])
        .output();
    if let Ok(o) = out
        && o.status.success()
        && let Some(full) = String::from_utf8_lossy(&o.stdout).lines().next()
        && full.starts_with("refs/")
    {
        return full.to_owned();
    }
    // Git prints no name when several refs match. Take the first in the
    // order Git itself looks them up.
    ["refs/", "refs/tags/", "refs/heads/", "refs/remotes/"]
        .iter()
        .map(|prefix| format!("{prefix}{name}"))
        .find(|candidate| {
            Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(["show-ref", "--verify", "--quiet", candidate])
                .status()
                .is_ok_and(|s| s.success())
        })
        .unwrap_or_else(|| name.to_owned())
}

/// Fail if any ref doesn't resolve to a commit.
///
/// The message is upstream's, which the shell tests grep.
fn validate_refs(
    cwd: &Path,
    include: &[OsString],
    exclude: &[OsString],
) -> Result<(), MigrateError> {
    for r in include.iter().chain(exclude.iter()) {
        let mut commit = r.clone();
        commit.push("^{commit}");
        let out = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(commit)
            .output();
        let ok = matches!(out, Ok(o) if o.status.success());
        if !ok {
            return Err(MigrateError::Other(format!("Git can't resolve ref: {r:?}")));
        }
    }
    Ok(())
}

/// Exclude the remote-tracking refs from the walk, so commits already
/// on a remote aren't rewritten.
///
/// As upstream, this applies unless the refs were chosen with
/// `--everything`, `--include-ref`, or `--exclude-ref`, so also with
/// branch arguments, and not in a bare repository. Unless `skip_fetch`,
/// every remote is fetched first, so that the refs are current, and a
/// fetch that fails is an error. The commits of each remote's tags are
/// excluded then too, as [`remote_tag_commits`] finds them.
fn exclude_remote_refs(
    repo: &git_lfs_git::Repo,
    sel: &RefSelection,
    exclude_refs: &mut Vec<OsString>,
) -> Result<(), MigrateError> {
    if sel.everything
        || !sel.include_ref.is_empty()
        || !sel.exclude_ref.is_empty()
        || repo.is_bare()
    {
        return Ok(());
    }
    if !sel.skip_fetch {
        fetch_remotes(repo)?;
    }
    let mut excluded = list_remote_tracking_refs(repo.cwd());
    if !sel.skip_fetch {
        excluded.extend(remote_tag_commits(repo)?.into_iter().map(OsString::from));
    }
    for r in excluded {
        if !exclude_refs.contains(&r) {
            exclude_refs.push(r);
        }
    }
    Ok(())
}

/// The commits that the remotes' tags point at, and that this repository
/// has.
///
/// Upstream lists the tags with `git ls-remote` too, and excludes the
/// local tags of the same names. The remote's own commits are used here,
/// so a local tag that points elsewhere doesn't matter. A commit this
/// repository doesn't have can't be in the walk.
fn remote_tag_commits(repo: &git_lfs_git::Repo) -> Result<Vec<String>, MigrateError> {
    use git_lfs_git::cat_file::{CatFileBatchCheck, CatFileHeader};
    // By tag name, with the peeled commit of an annotated tag in place of
    // the tag object.
    let mut tags: std::collections::BTreeMap<String, String> = Default::default();
    for remote in repo.remotes()? {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo.cwd())
            .args(["ls-remote", "--tags", "-q", remote.as_str()])
            .output()?;
        if !out.status.success() {
            return Err(MigrateError::Other(format!(
                "git ls-remote failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let Some((oid, name)) = line.split_once('\t') else {
                continue;
            };
            let key = format!("{remote}\t{}", name.trim_end_matches("^{}"));
            if name.ends_with("^{}") || !tags.contains_key(&key) {
                tags.insert(key, oid.to_owned());
            }
        }
    }
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let mut check = CatFileBatchCheck::spawn(repo.cwd())?;
    let mut commits = Vec::new();
    for oid in tags.into_values() {
        if matches!(check.check(&oid)?, CatFileHeader::Found { .. }) && !commits.contains(&oid) {
            commits.push(oid);
        }
    }
    Ok(commits)
}

/// Run `git fetch` for every remote.
fn fetch_remotes(repo: &git_lfs_git::Repo) -> Result<(), MigrateError> {
    let cwd = repo.cwd();
    let remotes = repo.remotes()?;
    if remotes.is_empty() {
        return Ok(());
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd).arg("fetch");
    if remotes.len() > 1 {
        cmd.args(["--multiple", "--"]);
    }
    let out = cmd.args(remotes).output()?;
    if !out.status.success() {
        return Err(MigrateError::Other(format!(
            "git fetch failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

/// Every ref under `refs/remotes/`, or none if `git` fails.
pub(super) fn list_remote_tracking_refs(cwd: &Path) -> Vec<OsString> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["for-each-ref", "--format=%(refname)", "refs/remotes/"])
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    crate::ref_args::lines(&out.stdout)
}

/// The refs `--everything` rewrites.
///
/// Every ref except remote-tracking ones and the special refs upstream's
/// `isSpecialGitRef` skips: the stash, notes, bisect, and replace refs.
/// Upstream also rewrites remote-tracking branches.
pub(super) fn all_local_refs(cwd: &Path) -> Result<Vec<OsString>, MigrateError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["for-each-ref", "--format=%(objecttype) %(refname)"])
        .output()?;
    if !out.status.success() {
        return Err(MigrateError::Other(format!(
            "git for-each-ref failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(crate::ref_args::lines(&out.stdout)
        .into_iter()
        .filter_map(|line| {
            let lossy = line.to_string_lossy();
            let (kind, name) = lossy.split_once(' ')?;
            if name.starts_with("refs/remotes/") || is_special_ref(name) {
                return None;
            }
            // The name keeps its bytes, which `lossy` may not have.
            let name = crate::ref_args::from_bytes(&line.as_encoded_bytes()[kind.len() + 1..]);
            // A tag of a tree or a blob has no history to rewrite.
            (kind == "commit" || peels_to_commit(cwd, &name)).then_some(name)
        })
        .collect())
}

/// Whether `refname`, a tag object, leads to a commit.
fn peels_to_commit(cwd: &Path, refname: &OsStr) -> bool {
    let mut commit = refname.to_owned();
    commit.push("^{commit}");
    Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(commit)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Whether `refname` isn't history, and so mustn't be rewritten.
fn is_special_ref(refname: &str) -> bool {
    refname == "refs/stash"
        || ["refs/notes/", "refs/bisect/", "refs/replace/"]
            .iter()
            .any(|prefix| refname.starts_with(prefix))
}

// An `--include` or `--exclude` pattern is escaped like one for
// `git lfs track`.
pub(super) use crate::track::escape_attr_pattern;

/// The `--include` or `--exclude` patterns, or `None` if there are none.
///
/// They match like `.gitattributes` patterns, as upstream: `a.txt`
/// matches `a.txt` in any directory, and `/a.txt` only at the root. They
/// ignore case if `core.ignorecase` is set.
pub(super) fn build_patterns(
    config: &git_lfs_git::Config,
    patterns: &[String],
) -> Option<PathPatterns> {
    if patterns.is_empty() {
        return None;
    }
    let ignore_case = config.bool("core.ignorecase", false);
    Some(PathPatterns::new(patterns, ignore_case))
}

pub(super) fn path_matches(
    path: &str,
    include: &Option<PathPatterns>,
    exclude: &Option<PathPatterns>,
) -> bool {
    if let Some(ex) = exclude
        && ex.is_match(path)
    {
        return false;
    }
    match include {
        Some(inc) => inc.is_match(path),
        None => true,
    }
}

/// The group `migrate info` reports a path under.
///
/// `assets/foo.png` becomes `*.png` and `.gitattributes` becomes
/// `*.gitattributes`. A file name with no dot, or ending in one, is its
/// own group.
pub(super) fn ext_group(path: &str) -> String {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    if let Some(idx) = leaf.rfind('.')
        && idx < leaf.len() - 1
    {
        return format!("*{}", &leaf[idx..]);
    }
    leaf.to_owned()
}

/// Whether the top-level `.gitattributes` is a symlink at the tip of
/// any of `refs`.
///
/// Earlier commits aren't checked. A ref that `git ls-tree` fails on
/// counts as no symlink.
pub(super) fn any_attrs_symlink(cwd: &Path, refs: &[OsString]) -> bool {
    for r in refs {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .arg("ls-tree")
            .arg(r)
            .args(["--", ".gitattributes"])
            .output();
        let Ok(out) = out else { continue };
        if !out.status.success() {
            continue;
        }
        let line = String::from_utf8_lossy(&out.stdout);
        if line.starts_with("120000") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_group_uses_extension() {
        assert_eq!(ext_group("foo.png"), "*.png");
        assert_eq!(ext_group("a/b/c.jpg"), "*.jpg");
        assert_eq!(ext_group("path/with.many.dots/file.tar.gz"), "*.gz");
    }

    #[test]
    fn ext_group_no_extension_uses_basename() {
        assert_eq!(ext_group("README"), "README");
        assert_eq!(ext_group("path/Makefile"), "Makefile");
    }

    #[test]
    fn ext_group_dotfiles_use_leading_dot_as_extension() {
        // Matches upstream, which reports `.gitattributes` as
        // `*.gitattributes`.
        assert_eq!(ext_group(".gitignore"), "*.gitignore");
        assert_eq!(ext_group("path/.env"), "*.env");
    }

    #[test]
    fn path_matches_include_and_exclude() {
        let inc = Some(PathPatterns::new(["*.bin"], false));
        let exc = Some(PathPatterns::new(["skip.bin"], false));
        assert!(path_matches("foo.bin", &inc, &exc));
        assert!(!path_matches("foo.txt", &inc, &exc));
        assert!(!path_matches("dir/skip.bin", &inc, &exc));
    }
}

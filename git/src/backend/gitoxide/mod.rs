//! A backend that reads the repository with gix, and runs `git` for
//! what it doesn't cover.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

mod config;
mod diff_index;
mod index;
mod objects;
mod refs;

use super::{Backend, DiffSide, HeaderReader, LogPointers, ObjectReader, Shell};
use crate::config::{ConfigList, ConfigScope};
use crate::diff_index::DiffEntry;
use crate::object::TreeEntry;
use crate::refs::{Ref, WorktreeEntry};
use crate::repo::Layout;
use crate::rev_list::{Limits, RevListEntry};
use crate::{CommandError, Error};

/// Git's message where there's no working tree.
const NO_WORK_TREE: &str = "fatal: this operation must be run in a work tree";

/// Reads with gix, and hands everything else to [`Shell`].
#[derive(Debug)]
pub(crate) struct Gitoxide {
    repo: gix::ThreadSafeRepository,
    layout: Layout,
    shell: Shell,
    /// Whether this is a partial clone, where Git fetches a missing
    /// object, and gix doesn't.
    promisor: bool,
    /// Whether the directory is the root of the working tree, which
    /// `git ls-tree` takes paths from.
    at_top: bool,
}

impl Gitoxide {
    /// A backend for the repository containing `cwd`, and its layout.
    ///
    /// `None` if gix can't open it, or it's a kind of repository gix
    /// doesn't read the way Git does. The caller uses [`Shell`] then.
    pub(crate) fn open(cwd: &Path) -> Option<(Self, Layout)> {
        // gix doesn't read these, so it would look in the wrong place.
        for name in [
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
        ] {
            if std::env::var_os(name).is_some_and(|v| !v.is_empty()) {
                log::trace!("gitoxide: {name} is set");
                return None;
            }
        }
        let Some(parameters) = config::parameters() else {
            log::trace!("gitoxide: can't parse GIT_CONFIG_PARAMETERS");
            return None;
        };
        let repo = match gix::ThreadSafeRepository::discover_with_environment_overrides_opts(
            cwd,
            Default::default(),
            |options, _| options.cli_overrides(parameters),
        ) {
            Ok(repo) => repo,
            Err(e) => {
                log::trace!("gitoxide: can't open {}: {e}", cwd.display());
                return None;
            }
        };
        let local = repo.to_thread_local();
        // Git refuses a repository it doesn't trust, which gix would open
        // with part of its config.
        if local.git_dir_trust() != gix::sec::Trust::Full {
            log::trace!("gitoxide: the repository isn't trusted");
            return None;
        }
        let refs = local.config_snapshot().string("extensions.refStorage");
        if refs.is_some_and(|value| !value.eq_ignore_ascii_case(b"files")) {
            log::trace!("gitoxide: refs in another format than files");
            return None;
        }
        let real = |path: &Path| {
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                cwd.join(path)
            };
            std::fs::canonicalize(&path).unwrap_or_else(|_| crate::path::clean(&path))
        };
        // Git refuses a working tree that doesn't exist, such as a
        // relative `GIT_WORK_TREE` that names nothing from here.
        if let Some(root) = local.workdir()
            && !cwd.join(root).is_dir()
        {
            log::trace!("gitoxide: no working tree at {}", root.display());
            return None;
        }
        let git_dir = real(local.git_dir());
        // A linked worktree of a bare repository has a working tree,
        // though the shared `core.bare` is true.
        let bare = local.workdir().is_none();
        // Inside the Git directory there's no working tree, unless one
        // is set explicitly.
        let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        let explicit =
            set("GIT_WORK_TREE") || local.config_snapshot().string("core.worktree").is_some();
        // With `GIT_DIR` alone, Git takes the current directory as the
        // root of the working tree.
        let root = match local.workdir() {
            Some(_) if set("GIT_DIR") && !explicit => Some(cwd),
            root => root,
        };
        let work_tree = match root {
            Some(root) if explicit || !real(cwd).starts_with(&git_dir) => Ok(real(root)),
            _ => Err(Error::NoWorkTree(NO_WORK_TREE.to_owned())),
        };
        let layout = Layout {
            git_dir,
            common_dir: real(local.common_dir()),
            bare,
            work_tree,
        };
        let top = layout.work_tree.as_ref().unwrap_or(&layout.git_dir).clone();
        let config = local.config_snapshot();
        let promisor = config.string("extensions.partialClone").is_some()
            || local
                .remote_names()
                .iter()
                .any(|name| config.boolean(&format!("remote.{name}.promisor")) == Some(true));
        let backend = Self {
            at_top: real(cwd) == top,
            repo,
            layout: layout.clone(),
            shell: Shell::new(cwd, &top),
            promisor,
        };
        Some((backend, layout))
    }
}

impl Backend for Gitoxide {
    fn layout(&self) -> Result<Layout, Error> {
        Ok(self.layout.clone())
    }

    fn inside_work_tree(&self) -> Option<bool> {
        self.shell.inside_work_tree()
    }

    fn inside_git_dir(&self) -> Option<bool> {
        self.shell.inside_git_dir()
    }

    fn prefix(&self) -> Option<String> {
        self.shell.prefix()
    }

    fn empty_tree(&self) -> Result<String, CommandError> {
        let hash = self.repo.to_thread_local().object_hash();
        Ok(gix::ObjectId::empty_tree(hash).to_hex().to_string())
    }

    fn config(&self) -> Result<ConfigList, CommandError> {
        Ok(config::list(
            self.repo.to_thread_local().config_snapshot().plumbing(),
        ))
    }

    fn config_file(&self, path: &Path) -> Result<ConfigList, CommandError> {
        // Git says why a file can't be read or parsed.
        match std::fs::read(path).ok().as_deref().and_then(config::parse) {
            Some(entries) => Ok(entries),
            None => self.shell.config_file(path),
        }
    }

    fn config_blob(&self, revision: &str) -> Result<Option<ConfigList>, CommandError> {
        let repo = self.repo.to_thread_local();
        // Like Git, nothing to read where the revision names nothing.
        let Ok(id) = repo.rev_parse_single(revision) else {
            return Ok(None);
        };
        // An object that's missing locally, as in a partial clone, is
        // Git's to fetch.
        let Ok(object) = id.object() else {
            return self.shell.config_blob(revision);
        };
        if object.kind != gix::object::Kind::Blob {
            return Ok(None);
        }
        Ok(match config::parse(&object.data) {
            Some(entries) => Some(entries),
            None => self.shell.config_blob(revision)?,
        })
    }

    fn current_branch(&self) -> Result<Option<String>, CommandError> {
        match refs::current_branch(&self.repo.to_thread_local()) {
            Some(branch) => Ok(branch),
            None => self.shell.current_branch(),
        }
    }

    fn remotes(&self) -> Result<Vec<String>, CommandError> {
        Ok(refs::remotes(&self.repo.to_thread_local()))
    }

    fn config_get(&self, scope: ConfigScope, key: &str) -> Result<Option<String>, CommandError> {
        let found = (scope == ConfigScope::Local)
            .then(|| config::local_value(&self.layout.common_dir, key))
            .flatten();
        match found {
            Some(value) => Ok(value),
            None => self.shell.config_get(scope, key),
        }
    }

    fn config_set(&self, scope: ConfigScope, key: &str, value: &str) -> Result<(), CommandError> {
        self.shell.config_set(scope, key, value)
    }

    fn config_unset(&self, scope: ConfigScope, key: &str) -> Result<(), CommandError> {
        self.shell.config_unset(scope, key)
    }

    fn config_matching(&self, pattern: &str) -> Result<Vec<(String, String)>, CommandError> {
        self.shell.config_matching(pattern)
    }

    fn resolve(&self, rev: &OsStr) -> Result<Option<String>, CommandError> {
        match refs::resolve(&self.repo.to_thread_local(), rev) {
            Some(id) => Ok(id),
            None => self.shell.resolve(rev),
        }
    }

    fn ref_name(&self, rev: &str, short: bool) -> Result<Option<String>, CommandError> {
        self.shell.ref_name(rev, short)
    }

    fn full_ref_name(&self, name: &OsStr) -> Result<Vec<u8>, CommandError> {
        self.shell.full_ref_name(name)
    }

    fn ref_exists(&self, name: &OsStr) -> Result<bool, CommandError> {
        match refs::exists(&self.repo.to_thread_local(), name) {
            Some(exists) => Ok(exists),
            None => self.shell.ref_exists(name),
        }
    }

    fn update_ref(&self, name: &OsStr, new: &str, old: &str) -> Result<(), CommandError> {
        self.shell.update_ref(name, new, old)
    }

    fn refs(&self, prefixes: &[&str]) -> Result<Vec<Ref>, CommandError> {
        match refs::list(&self.repo.to_thread_local(), prefixes) {
            Some(refs) => Ok(refs),
            None => self.shell.refs(prefixes),
        }
    }

    fn refs_by_date(&self) -> Result<Vec<(String, String, Option<i64>)>, CommandError> {
        self.shell.refs_by_date()
    }

    fn committer_time(&self, rev: &str) -> Result<Option<i64>, CommandError> {
        self.shell.committer_time(rev)
    }

    fn remote_branches_containing(&self, commit: &str) -> Result<Vec<String>, CommandError> {
        self.shell.remote_branches_containing(commit)
    }

    fn worktrees(&self) -> Result<Vec<WorktreeEntry>, CommandError> {
        self.shell.worktrees()
    }

    fn header_reader(&self) -> Result<Box<dyn HeaderReader>, CommandError> {
        let repo = self.repo.to_thread_local();
        let shell = self.shell.clone();
        Ok(Box::new(objects::Headers::new(repo, self.promisor, shell)))
    }

    fn object_reader(&self) -> Result<Box<dyn ObjectReader>, CommandError> {
        let repo = self.repo.to_thread_local();
        let shell = self.shell.clone();
        Ok(Box::new(objects::Objects::new(repo, self.promisor, shell)))
    }

    fn object_exists(&self, id: &str) -> Result<bool, CommandError> {
        match objects::exists(&self.repo.to_thread_local(), self.promisor, id) {
            Some(exists) => Ok(exists),
            None => self.shell.object_exists(id),
        }
    }

    fn read_object(
        &self,
        kind: &str,
        id: &str,
        consume: &mut dyn FnMut(&mut dyn Read) -> io::Result<()>,
    ) -> Result<(), CommandError> {
        match objects::content(&self.repo.to_thread_local(), kind, id) {
            Some(data) => consume(&mut data.as_slice())
                .map_err(|e| CommandError::gix(format!("cat-file {kind} {id}"), e)),
            None => self.shell.read_object(kind, id, consume),
        }
    }

    fn write_object(&self, kind: &str, content: &[u8]) -> Result<String, CommandError> {
        self.shell.write_object(kind, content)
    }

    fn uses_sha256(&self) -> Result<bool, CommandError> {
        Ok(self.repo.to_thread_local().object_hash() == gix::hash::Kind::Sha256)
    }

    fn tree_entry(&self, treeish: &OsStr, path: &str) -> Result<Option<TreeEntry>, CommandError> {
        let found = self
            .at_top
            .then(|| objects::tree_entry(&self.repo.to_thread_local(), treeish, path))
            .flatten();
        match found {
            Some(entry) => Ok(entry),
            None => self.shell.tree_entry(treeish, path),
        }
    }

    fn tree_blobs(&self, treeish: &str) -> Result<Vec<(String, String, PathBuf)>, CommandError> {
        match objects::tree_blobs(&self.repo.to_thread_local(), treeish) {
            Some(blobs) => Ok(blobs),
            None => self.shell.tree_blobs(treeish),
        }
    }

    fn index_entries_with_attr(
        &self,
        attr: &str,
        value: &str,
    ) -> Result<Vec<(String, String, PathBuf)>, CommandError> {
        match index::entries_with_attr(&self.repo.to_thread_local(), attr, value) {
            Some(entries) => Ok(entries),
            None => self.shell.index_entries_with_attr(attr, value),
        }
    }

    fn diff_index(
        &self,
        treeish: &str,
        cached: bool,
        renames: bool,
        lfs_filter: bool,
    ) -> Result<Vec<DiffEntry>, CommandError> {
        let repo = self.repo.to_thread_local();
        match diff_index::diff_index(repo, treeish, cached, renames, lfs_filter) {
            Some(entries) => Ok(entries),
            None => self.shell.diff_index(treeish, cached, renames, lfs_filter),
        }
    }

    fn refresh_index(&self, paths: Option<&[PathBuf]>) -> Result<(), CommandError> {
        self.shell.refresh_index(paths)
    }

    fn ls_files(&self, pathspec: Option<&OsStr>) -> Result<Vec<PathBuf>, CommandError> {
        self.shell.ls_files(pathspec)
    }

    fn ls_files_excluded(&self, pattern: &OsStr) -> Result<Vec<PathBuf>, CommandError> {
        self.shell.ls_files_excluded(pattern)
    }

    fn changed_files(&self, from: &str, to: Option<&str>) -> Result<Vec<PathBuf>, CommandError> {
        self.shell.changed_files(from, to)
    }

    fn has_changes(&self, path: &Path) -> Result<bool, CommandError> {
        self.shell.has_changes(path)
    }

    fn has_tracked_changes(&self) -> Result<bool, CommandError> {
        self.shell.has_tracked_changes()
    }

    fn rev_list_objects(
        &self,
        include: &[&str],
        exclude: &[&str],
        limits: &Limits,
    ) -> Result<Vec<RevListEntry>, CommandError> {
        self.shell.rev_list_objects(include, exclude, limits)
    }

    fn commits(
        &self,
        include: &[OsString],
        exclude: &[OsString],
    ) -> Result<Vec<String>, CommandError> {
        self.shell.commits(include, exclude)
    }

    fn changed_paths(
        &self,
        include: &[&str],
        exclude: &[&str],
        limits: &Limits,
    ) -> Result<Vec<String>, CommandError> {
        self.shell.changed_paths(include, exclude, limits)
    }

    fn reflog(&self, name: &str) -> Result<Vec<String>, CommandError> {
        self.shell.reflog(name)
    }

    fn log_pointers(
        &self,
        revs: &[String],
        since: Option<i64>,
        first_parent: bool,
        side: DiffSide,
    ) -> Result<LogPointers, CommandError> {
        self.shell.log_pointers(revs, since, first_parent, side)
    }
}

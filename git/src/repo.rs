//! A repository as one command sees it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use crate::backend::{Backend, Shell};
use crate::{CommandError, Config, Error};

/// A directory, the repository it's in, and that repository's config.
///
/// Everything is looked up at most once and remembered, so a command
/// should open one `Repo` and pass it to whatever needs it. The
/// directories and the config are read by [`open`](Self::open). The
/// current branch and the remotes are read when first asked for.
///
/// A `Repo` doesn't notice later changes. After a command changes the
/// config, the branch or the remotes, open another one.
///
/// The directory needn't be in a repository. Then only the config, from
/// the global and system files, is there.
#[derive(Debug, Clone)]
pub struct Repo {
    cwd: PathBuf,
    backend: Arc<dyn Backend>,
    config: Config,
    layout: Result<Layout, Error>,
    current_branch: OnceLock<Result<Option<String>, Error>>,
    remotes: OnceLock<Result<Vec<String>, Error>>,
}

/// Where a repository's directories are.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    pub(crate) git_dir: PathBuf,
    pub(crate) common_dir: PathBuf,
    pub(crate) bare: bool,
    /// The root of the working tree, or git's reason for there being
    /// none.
    pub(crate) work_tree: Result<PathBuf, Error>,
}

impl Repo {
    /// Look at the repository containing `cwd` and read its config.
    ///
    /// Fails if `git` can't be run or can't read the config. Being
    /// outside a repository isn't an error.
    pub fn open(cwd: &Path) -> Result<Self, Error> {
        let (shell, layout) = Shell::open(cwd);
        let backend: Arc<dyn Backend> = Arc::new(shell);
        let layout = match layout {
            // Git couldn't be run at all.
            Err(e @ Error::FindRepository { .. }) => return Err(e),
            layout => layout,
        };
        let (work_tree, bare) = match &layout {
            Ok(layout) => (layout.work_tree.as_deref().ok(), layout.bare),
            Err(_) => (None, false),
        };
        let config = Config::load_in(&*backend, cwd, work_tree, bare)?;
        Ok(Self {
            cwd: cwd.to_path_buf(),
            backend,
            config,
            layout,
            current_branch: OnceLock::new(),
            remotes: OnceLock::new(),
        })
    }

    /// The repository containing `cwd`, with `config` in place of the
    /// config it would read.
    ///
    /// If `git` can't be run, this is as outside a repository.
    pub fn open_with_config(cwd: &Path, config: Config) -> Self {
        let (shell, layout) = Shell::open(cwd);
        Self {
            cwd: cwd.to_path_buf(),
            layout,
            backend: Arc::new(shell),
            config,
            current_branch: OnceLock::new(),
            remotes: OnceLock::new(),
        }
    }

    /// The directory this was opened for, where `git` is run.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The backend that answers for this repository.
    pub(crate) fn backend(&self) -> &dyn Backend {
        &*self.backend
    }

    /// Git's config and `.lfsconfig`, as they were when this was opened.
    pub fn config(&self) -> &Config {
        &self.config
    }

    fn layout(&self) -> Result<&Layout, Error> {
        self.layout.as_ref().map_err(Error::clone)
    }

    /// Whether the directory is in a repository.
    pub fn exists(&self) -> bool {
        self.layout.is_ok()
    }

    /// The absolute path of the Git directory of this worktree.
    ///
    /// In a linked worktree this is `.git/worktrees/<name>`, not the
    /// main `.git`. Use it for per-worktree state such as `HEAD` and the
    /// index, and [`common_dir`](Self::common_dir) for state shared by
    /// all worktrees. Errors outside a repository.
    pub fn git_dir(&self) -> Result<&Path, Error> {
        Ok(&self.layout()?.git_dir)
    }

    /// The Git directory shared by all worktrees of the repository.
    ///
    /// This is the main `.git`, even from a linked worktree. Without
    /// linked worktrees it's the same as [`git_dir`](Self::git_dir). Use
    /// it for state stored once per repository, such as objects and the
    /// LFS directory. Errors outside a repository.
    ///
    /// The path is absolute if the directory this was opened for is.
    pub fn common_dir(&self) -> Result<&Path, Error> {
        Ok(&self.layout()?.common_dir)
    }

    /// The root of the working tree.
    ///
    /// Honors `GIT_WORK_TREE`, so the directory this was opened for may
    /// be outside it. Errors in a bare repository, inside the Git
    /// directory, and outside any repository.
    pub fn work_tree(&self) -> Result<&Path, Error> {
        self.layout()?.work_tree.as_deref().map_err(Error::clone)
    }

    /// Whether the repository is bare. False outside a repository.
    pub fn is_bare(&self) -> bool {
        self.layout.as_ref().is_ok_and(|layout| layout.bare)
    }

    /// The LFS directory: `lfs` in the [`common_dir`](Self::common_dir),
    /// or the directory that `lfs.storage` names.
    ///
    /// A relative `lfs.storage` is taken from the common directory. All
    /// worktrees share the directory. It is not created.
    pub fn lfs_dir(&self) -> Result<PathBuf, Error> {
        let common = self.common_dir()?;
        let storage = self.config.get("lfs.storage").filter(|s| !s.is_empty());
        Ok(match storage {
            Some(storage) => crate::path::clean(&common.join(storage)),
            None => common.join("lfs"),
        })
    }

    /// The short name of the current branch.
    ///
    /// `None` on a detached `HEAD` and outside a repository. Errors when
    /// git can't read `HEAD`.
    pub fn current_branch(&self) -> Result<Option<&str>, Error> {
        self.current_branch
            .get_or_init(|| {
                if !self.exists() {
                    return Ok(None);
                }
                self.backend
                    .current_branch()
                    .map_err(|source| Error::CurrentBranch { source })
            })
            .as_ref()
            .map(Option::as_deref)
            .map_err(Error::clone)
    }

    /// The names of the remotes, in the order `git remote` lists them.
    ///
    /// Empty outside a repository.
    pub fn remotes(&self) -> Result<&[String], Error> {
        self.remotes
            .get_or_init(|| {
                if !self.exists() {
                    return Ok(Vec::new());
                }
                self.backend
                    .remotes()
                    .map_err(|source| Error::ListRemotes { source })
            })
            .as_deref()
            .map_err(Error::clone)
    }
}

/// What `git version` prints, such as `git version 2.39.5`, or `None` if
/// Git can't be run.
pub fn git_version() -> Option<String> {
    let out = Command::new("git").arg("version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The Git directory of the repository that `path` is in, as an absolute
/// path.
///
/// `GIT_*` variables are cleared, so they can't point Git elsewhere.
pub fn git_dir_at(path: &Path) -> Result<PathBuf, CommandError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--absolute-git-dir"]);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let out = crate::error::checked_output(&mut command)?;
    Ok(PathBuf::from(
        String::from_utf8_lossy(&out.stdout).trim_end_matches('\n'),
    ))
}

/// Whether `cwd` is inside a working tree. `None` if Git can't tell, as
/// outside a repository.
pub fn is_inside_work_tree(cwd: &Path) -> Option<bool> {
    rev_parse_bool(cwd, "--is-inside-work-tree")
}

/// Whether `cwd` is inside a Git directory. `None` if Git can't tell, as
/// outside a repository.
pub fn is_inside_git_dir(cwd: &Path) -> Option<bool> {
    rev_parse_bool(cwd, "--is-inside-git-dir")
}

fn rev_parse_bool(cwd: &Path, flag: &str) -> Option<bool> {
    match crate::run_git(cwd, &["rev-parse", flag]).ok()?.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// `cwd` relative to the root of the working tree, with a trailing `/`.
///
/// Empty at the root, and `None` if Git fails.
pub fn prefix(cwd: &Path) -> Option<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--show-prefix"]);
    let out = crate::error::checked_output(&mut command).ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::commit_helper::{commit_file, init_repo};

    fn git(cwd: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn finds_the_directories_from_a_subdirectory() {
        let tmp = init_repo();
        let root = tmp.path().canonicalize().unwrap();
        let sub = root.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        let repo = Repo::open(&sub).unwrap();
        assert!(repo.exists());
        assert!(!repo.is_bare());
        assert_eq!(repo.cwd(), sub);
        assert_eq!(repo.work_tree().unwrap(), root);
        assert_eq!(repo.git_dir().unwrap(), root.join(".git"));
        assert_eq!(repo.common_dir().unwrap(), root.join(".git"));
        assert_eq!(repo.lfs_dir().unwrap(), root.join(".git/lfs"));
    }

    #[test]
    fn a_bare_repository_has_no_work_tree() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        git(&dir, &["init", "--quiet", "--bare"]);
        let repo = Repo::open(&dir).unwrap();
        assert!(repo.exists());
        assert!(repo.is_bare());
        assert_eq!(repo.git_dir().unwrap(), dir);
        assert_eq!(repo.common_dir().unwrap(), dir);
        let err = repo.work_tree().unwrap_err();
        assert!(matches!(err, Error::NoWorkTree(_)), "{err:?}");
        assert!(
            err.to_string().contains("must be run in a work tree"),
            "{err}"
        );
    }

    #[test]
    fn inside_the_git_directory_there_is_no_work_tree() {
        let tmp = init_repo();
        let git_dir = tmp.path().canonicalize().unwrap().join(".git");
        let repo = Repo::open(&git_dir).unwrap();
        assert!(!repo.is_bare());
        assert_eq!(repo.git_dir().unwrap(), git_dir);
        assert!(repo.work_tree().is_err());
    }

    #[test]
    fn a_linked_worktree_shares_the_common_directory() {
        let tmp = init_repo();
        commit_file(&tmp, "a.txt", b"a");
        let root = tmp.path().canonicalize().unwrap();
        let other = tempfile::TempDir::new().unwrap();
        let wt = other.path().canonicalize().unwrap().join("wt");
        git(
            &root,
            &[
                "worktree",
                "add",
                "--quiet",
                wt.to_str().unwrap(),
                "-b",
                "wt",
            ],
        );
        let repo = Repo::open(&wt).unwrap();
        assert_eq!(repo.work_tree().unwrap(), wt);
        assert_eq!(repo.git_dir().unwrap(), root.join(".git/worktrees/wt"));
        assert_eq!(repo.common_dir().unwrap(), root.join(".git"));
        assert_eq!(repo.lfs_dir().unwrap(), root.join(".git/lfs"));
        assert_eq!(repo.current_branch().unwrap(), Some("wt"));
    }

    #[test]
    fn outside_a_repository_only_the_config_is_there() {
        let tmp = tempfile::TempDir::new().unwrap();
        // A ceiling keeps git from finding a repository above the
        // temporary directory.
        let out = Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["rev-parse", "--git-dir"])
            .output()
            .unwrap();
        if out.status.success() {
            return;
        }
        let repo = Repo::open(tmp.path()).unwrap();
        assert!(!repo.exists());
        assert!(!repo.is_bare());
        let err = repo.git_dir().unwrap_err();
        assert!(matches!(err, Error::NotARepository(_)), "{err:?}");
        assert!(err.to_string().contains("not a git repository"), "{err}");
        assert!(repo.common_dir().is_err());
        assert!(repo.work_tree().is_err());
        assert!(repo.lfs_dir().is_err());
        assert_eq!(repo.current_branch().unwrap(), None);
        assert!(repo.remotes().unwrap().is_empty());
    }

    #[test]
    fn lfs_storage_moves_the_lfs_directory() {
        let tmp = init_repo();
        let root = tmp.path().canonicalize().unwrap();
        git(&root, &["config", "lfs.storage", "../store"]);
        let repo = Repo::open(&root).unwrap();
        assert_eq!(repo.lfs_dir().unwrap(), root.join("store"));
    }

    #[test]
    fn the_branch_and_remotes_are_read_once() {
        let tmp = init_repo();
        let root = tmp.path();
        commit_file(&tmp, "a.txt", b"a");
        git(root, &["remote", "add", "origin", "https://example.com/a"]);
        let repo = Repo::open(root).unwrap();
        assert_eq!(repo.current_branch().unwrap(), Some("main"));
        assert_eq!(repo.remotes().unwrap(), ["origin"]);

        git(root, &["checkout", "--quiet", "-b", "other"]);
        git(root, &["remote", "add", "second", "https://example.com/b"]);
        assert_eq!(repo.current_branch().unwrap(), Some("main"));
        assert_eq!(repo.remotes().unwrap(), ["origin"]);

        let again = Repo::open(root).unwrap();
        assert_eq!(again.current_branch().unwrap(), Some("other"));
        assert_eq!(again.remotes().unwrap(), ["origin", "second"]);
    }

    #[test]
    fn a_detached_head_has_no_branch() {
        let tmp = init_repo();
        commit_file(&tmp, "a.txt", b"a");
        git(tmp.path(), &["checkout", "--quiet", "--detach"]);
        let repo = Repo::open(tmp.path()).unwrap();
        assert_eq!(repo.current_branch().unwrap(), None);
    }

    #[test]
    fn git_failing_is_an_error_not_an_empty_answer() {
        let tmp = init_repo();
        commit_file(&tmp, "a.txt", b"a");
        let repo = Repo::open(tmp.path()).unwrap();
        // Every git command fails once the config can't be parsed.
        let path = tmp.path().join(".git/config");
        let mut config = std::fs::read_to_string(&path).unwrap();
        config.push_str("[bad\n");
        std::fs::write(&path, config).unwrap();

        assert!(Repo::open(tmp.path()).is_err());
        let err = repo.current_branch().unwrap_err();
        assert!(
            matches!(
                err.failure(),
                Some(crate::CommandFailure::Exited {
                    code: Some(128),
                    ..
                })
            ),
            "{err:?}"
        );
        // Asking again gives the remembered error.
        let err = repo.current_branch().unwrap_err();
        assert_eq!(err.to_string(), "can't find the current branch");
        assert_eq!(
            err.command_error().unwrap().to_string(),
            "running git symbolic-ref --quiet --short HEAD"
        );
        let failure = err.failure().unwrap().to_string();
        assert!(
            failure.starts_with("exited with code 128: fatal: bad config line"),
            "{failure}"
        );
        assert!(repo.remotes().is_err());
        assert!(crate::refs::current_refspec(&repo).is_err());
        assert!(crate::refs::push_refspec(&repo, None).is_err());
        assert!(crate::endpoint::push_remote(&repo).is_err());
        assert!(crate::refs::head_exists(&repo).is_err());
        assert!(crate::scanner::scan_stashed(&repo).is_err());
    }

    #[test]
    fn reads_lfsconfig_from_the_work_tree() {
        let tmp = init_repo();
        std::fs::write(
            tmp.path().join(".lfsconfig"),
            "[lfs]\n\turl = https://example.com/lfs\n",
        )
        .unwrap();
        let sub = tmp.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let repo = Repo::open(&sub).unwrap();
        assert_eq!(
            repo.config().get("lfs.url"),
            Some("https://example.com/lfs")
        );
    }
}

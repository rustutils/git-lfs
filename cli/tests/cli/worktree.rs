//! `t-worktree.sh`.

use crate::env::{Expected, Layout};
use crate::harness::{Repo, Test};

/// A repository `name` with one commit, so it can have worktrees.
fn committed<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.init(name);
    repo.write("tmp.txt", "a\n");
    repo.git(["add", "tmp.txt"]).ok();
    repo.git(["commit", "-m", "Initial commit"]).ok();
    repo
}

/// Add the worktree `name` next to `repo`.
fn add_worktree<'a>(t: &'a Test, repo: &Repo, name: &str) -> Repo<'a> {
    let path = t.dir().join(name);
    repo.git(["worktree", "add", path.to_str().unwrap()]).ok();
    t.repo(name)
}

#[test]
fn git_worktree() {
    let t = Test::new();
    let name = "worktree-main";
    let repo = committed(&t, name);
    let git_dir = repo.path().join(".git");
    Expected::new(repo.path(), Layout::Repo(Some(repo.path()), &git_dir)).check(&t);

    let worktree_name = "worktree-2";
    let worktree = add_worktree(&t, &repo, worktree_name);

    // Its Git directory has its index, but the objects are in the main one.
    let worktree_git_dir = git_dir.join("worktrees").join(worktree_name);
    Expected::new(
        worktree.path(),
        Layout::Linked(worktree.path(), &worktree_git_dir, &git_dir),
    )
    .check(&t);
}

#[test]
fn git_worktree_with_hooks() {
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    let repo = committed(&t, "worktree-hooks");
    let worktree_name = "worktree-2-hook";
    let worktree = add_worktree(&t, &repo, worktree_name);
    let worktree_hooks = repo
        .git_dir()
        .join("worktrees")
        .join(worktree_name)
        .join("hooks");
    let pre_push = repo.git_dir().join("hooks/pre-push");
    assert!(!worktree_hooks.exists());
    assert!(!pre_push.exists());

    worktree.lfs(["install"]).ok();

    // In the main repository's hooks, not the worktree's.
    assert!(!worktree_hooks.exists());
    let mode = std::fs::metadata(&pre_push).unwrap().permissions().mode();
    assert_ne!(mode & 0o111, 0, "{mode:o}");
}

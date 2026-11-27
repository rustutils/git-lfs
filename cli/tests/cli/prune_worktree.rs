//! `t-prune-worktree.sh`.

use crate::harness::{Commit, Repo, Test};

/// Track `*.dat` in the clone `dir` of the new remote repository `name`.
fn tracked<'a>(t: &'a Test, name: &str, dir: &str) -> Repo<'a> {
    t.remote(name);
    let repo = t.clone(name, dir);
    repo.lfs(["track", "*.dat"]).ok().has("Tracking \"*.dat\"");
    repo
}

/// Check what `git lfs prune --dry-run` in `repo` reports.
#[track_caller]
fn assert_prune(repo: &Repo, local: usize, retained: usize) {
    let run = repo
        .lfs_command()
        .args(["prune", "--dry-run"])
        .merged()
        .run()
        .ok()
        .has(&format!(
            "{local} local objects, {retained} retained, done."
        ));
    let pruned = local - retained;
    if pruned == 0 {
        assert_eq!(run.count("files would be pruned"), 0, "{run}");
    } else {
        run.has(&format!("{pruned} files would be pruned"));
    }
}

/// Keep only what's checked out, and never `foo`.
fn retain_checkouts_only(repo: &Repo) {
    for (key, value) in [
        ("lfs.fetchrecentrefsdays", "0"),
        ("lfs.fetchrecentremoterefs", "true"),
        ("lfs.fetchrecentcommitsdays", "0"),
        ("lfs.fetchexclude", "/foo"),
    ] {
        repo.git(["config", key, value]).ok();
    }
}

/// Add the worktree `dir` next to `repo`, on `branch`, and stage
/// `indexed.dat` holding `contents` in it.
fn worktree_with_staged<'a>(
    t: &'a Test,
    repo: &Repo,
    dir: &str,
    branch: &str,
    contents: &str,
) -> Repo<'a> {
    repo.git(["worktree", "add", &format!("../{dir}"), branch])
        .ok();
    let worktree = t.repo(dir);
    worktree.write("indexed.dat", format!("{contents}\n"));
    worktree.lfs(["track", "*.dat"]).ok();
    worktree.git(["add", "indexed.dat"]).ok();
    worktree
}

#[test]
fn prune_worktree() {
    let t = Test::new();
    let name = "prune_worktree";
    let repo = tracked(&t, &format!("remote_{name}"), name);
    repo.add_commits(&[
        Commit::new()
            .days_ago(40)
            .file("file.dat", "Always pruned 1"),
        Commit::new()
            .days_ago(35)
            .new_branch("branch1")
            .file("file.dat", "Always pruned 2"),
        Commit::new()
            .days_ago(20)
            .file("file.dat", "Worktree 1 head")
            .file("foo/file.dat", "Worktree 1 excluded by filter"),
        Commit::new()
            .days_ago(30)
            .on("main")
            .new_branch("branch2")
            .file("file.dat", "Always pruned 3"),
        Commit::new()
            .days_ago(15)
            .file("file.dat", "Worktree 2 head")
            .file("foo/file.dat", "Worktree 2 excluded by filter"),
        Commit::new()
            .days_ago(30)
            .on("main")
            .file("file.dat", "First checkout HEAD"),
    ]);
    repo.git([
        "push",
        "origin",
        "main:main",
        "branch1:branch1",
        "branch2:branch2",
    ])
    .ok();
    retain_checkouts_only(&repo);

    // Only the checkout is kept.
    assert_prune(&repo, 8, 1);

    let w1 = worktree_with_staged(
        &t,
        &repo,
        &format!("w1_{name}"),
        "branch1",
        "Worktree 1 indexed",
    );
    worktree_with_staged(
        &t,
        &repo,
        &format!("w2_{name}"),
        "branch2",
        "Worktree 2 indexed",
    );

    // Each worktree's HEAD, apart from `foo`, and its staged file too.
    assert_prune(&repo, 10, 5);
    assert_prune(&w1, 10, 5);

    // The removed worktree's staged file goes, but Git still has its HEAD.
    std::fs::remove_dir_all(w1.path()).unwrap();
    assert_prune(&repo, 10, 4);

    repo.git(["worktree", "prune"]).ok();
    assert_prune(&repo, 10, 3);
}

/// Without remote branches, every object is unpushed, so prune keeps
/// them all.
#[test]
fn prune_worktree_bare_main() {
    let t = Test::new();
    let name = "prune_worktree_bare";
    let remote = format!("remote_{name}");
    let repo = tracked(&t, &remote, name);
    repo.add_commits(&[
        Commit::new()
            .days_ago(40)
            .file("file.dat", "Always pruned 1"),
        Commit::new()
            .days_ago(35)
            .new_branch("branch1")
            .file("file.dat", "Always pruned 2"),
        Commit::new()
            .days_ago(20)
            .file("file.dat", "Worktree 1 head")
            .file("foo/file.dat", "Worktree 1 excluded by filter"),
        Commit::new()
            .days_ago(30)
            .on("main")
            .file("file.dat", "First checkout HEAD"),
    ]);
    repo.git(["push", "origin", "main:main", "branch1:branch1"])
        .ok();

    let bare_dir = format!("{name}-bare");
    t.repo("")
        .git(["clone", "--bare", &t.remote_url(&remote), &bare_dir])
        .ok();
    let bare = t.repo(&bare_dir);
    bare.lfs(["fetch", "--all"]).ok();
    retain_checkouts_only(&bare);
    let w1 = worktree_with_staged(
        &t,
        &bare,
        &format!("w1_{name}"),
        "branch1",
        "Worktree 1 indexed",
    );

    assert_prune(&w1, 6, 6);
}

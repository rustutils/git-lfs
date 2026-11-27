//! `t-track-wildcards.sh`.
//!
//! The files committed before tracking are aged and the index refreshed,
//! so `git add` only cleans them again if `track` touched them. The shell
//! sleeps a second instead.

use crate::harness::{Repo, Test};

/// A repository `name` with `a.dat` and `dir/b.dat` committed before
/// they're tracked.
fn untracked_files<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.init(name);
    repo.write("a.dat", "contents");
    repo.write("dir/b.dat", "contents");
    repo.git(["add", "a.dat", "dir/b.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.command("touch")
        .args(["-d", "10 seconds ago", "a.dat", "dir/b.dat"])
        .run()
        .ok();
    repo.git(["update-index", "--refresh"]).ok();
    repo
}

/// Commit `c.dat` and `dir/d.dat`, after tracking.
fn add_more(repo: &Repo) {
    repo.write("c.dat", "contents");
    repo.write("dir/d.dat", "contents");
    repo.git(["add", "c.dat", "dir/d.dat"]).ok();
    repo.git(["commit", "-m", "more lfs files"]).ok();
}

/// The paths `git lfs ls-files` lists.
fn lfs_files(repo: &Repo) -> Vec<String> {
    let run = repo.lfs(["ls-files", "--name-only"]).ok();
    run.stdout().lines().map(str::to_owned).collect()
}

/// The pattern only matches at the top.
#[test]
fn track_files_using_wildcard_pattern_with_leading_slash() {
    let t = Test::new();
    let repo = untracked_files(&t, "track-wildcard-leading-slash");

    repo.lfs(["track", "/*.dat"]).ok();
    assert!(repo.read(".gitattributes").contains("/*.dat"));
    repo.git(["add", ".gitattributes", "a.dat", "dir/b.dat"])
        .ok();
    repo.git(["commit", "-m", "convert to LFS"]).ok();
    assert_eq!(lfs_files(&repo), ["a.dat"]);

    add_more(&repo);
    assert_eq!(lfs_files(&repo), ["a.dat", "c.dat"]);
}

#[test]
fn track_files_using_filename_pattern_with_leading_slash() {
    let t = Test::new();
    let repo = untracked_files(&t, "track-absolute-leading-slash");

    // The first two are already in Git, the others aren't yet.
    for pattern in ["/a.dat", "/dir/b.dat", "/c.dat", "/dir/d.dat"] {
        repo.lfs(["track", pattern])
            .ok()
            .has(&format!("Tracking \"{pattern}\""));
    }
    repo.git(["add", ".gitattributes", "a.dat", "dir/b.dat"])
        .ok();
    repo.git(["commit", "-m", "convert to LFS"]).ok();
    assert_eq!(lfs_files(&repo), ["a.dat", "dir/b.dat"]);

    add_more(&repo);
    assert_eq!(
        lfs_files(&repo),
        ["a.dat", "c.dat", "dir/b.dat", "dir/d.dat"]
    );
}

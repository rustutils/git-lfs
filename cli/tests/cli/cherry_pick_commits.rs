//! `t-cherry-pick-commits.sh`.

use crate::harness::Test;

/// The objects are downloaded as the commits are picked. The shell only
/// checks that the cherry-pick succeeds.
#[test]
fn cherry_pick_two_commits_without_lfs_cache() {
    let t = Test::new();
    let repo = t.remote_and_clone("cherry-pick-commits-cherry-pick-commits");
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.git(["branch", "secondbranch"]).ok();
    let mut commits = Vec::new();
    for name in ["a", "b"] {
        repo.write(&format!("{name}.dat"), format!("smudge {name}\n"));
        repo.git(["add", &format!("{name}.dat")]).ok();
        repo.git(["commit", "-m", &format!("add {name}.dat")]).ok();
        commits.push(repo.rev_parse("HEAD"));
    }
    repo.git(["push", "origin", "main"]).ok();
    repo.git(["checkout", "secondbranch"]).ok();
    repo.remove_local_objects();

    repo.git(["cherry-pick", &commits[0], &commits[1]]).ok();

    assert_eq!(repo.read("a.dat"), "smudge a\n");
    assert_eq!(repo.read("b.dat"), "smudge b\n");
}

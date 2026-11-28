//! `t-push-file-with-branch-name.sh`.

use crate::harness::Test;

/// A file named like the pushed branch doesn't confuse `push --all`.
#[test]
fn push_a_file_with_the_same_name_as_a_branch() {
    let t = Test::new();
    let name = "push-file-with-branch-name";
    t.remote(name);
    let repo = t.clone(name, "repo");
    repo.lfs(["track", "main"]).ok();
    repo.write("main", "main\n");
    repo.git(["add", ".gitattributes", "main"]).ok();
    repo.git(["commit", "-m", "add main"]).ok();

    repo.lfs_command()
        .args(["push", "--all", "origin", "main"])
        .merged()
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 5 B");
}

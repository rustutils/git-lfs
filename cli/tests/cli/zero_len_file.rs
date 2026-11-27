//! `t-zero-len-file.sh`.
//!
//! The pull test is part of the push test here, as it needs its push.

use crate::harness::{Test, oid};

#[test]
fn push_and_pull_zero_len_file() {
    let t = Test::new();
    let name = "zero-len-file";
    t.remote(name);
    let repo = t.clone(name, "repo");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("empty.dat", "");
    repo.write("full.dat", "full");
    repo.git(["add", ".gitattributes", "empty.dat", "full.dat"])
        .ok();
    repo.git(["commit", "-m", "add files"]).ok();

    // An empty file isn't stored as a pointer.
    assert_eq!(repo.blob("main", "empty.dat").as_deref(), Some(""));
    repo.assert_pointer("main", "full.dat", &oid("full"), 4);

    repo.git(["push", "origin", "main"])
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 4 B");

    let clone = t.clone(name, "clone");
    clone.assert_clean_status();
    assert_eq!(clone.read("empty.dat"), "");
    assert_eq!(clone.read("full.dat"), "full");
}

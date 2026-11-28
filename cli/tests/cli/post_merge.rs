//! `t-post-merge.sh`.
//!
//! The history is `t-post-checkout.sh`'s.

use crate::harness::Test;
use crate::post_checkout::pushed;

#[test]
fn post_merge() {
    let t = Test::new();
    let repo = pushed(&t, "post-merge", "*.dat", "");
    assert_eq!(repo.read("file1.dat"), "file 1 updated commit 2");
    assert_eq!(repo.read("file2.dat"), "file 2 updated commit 3");
    assert_eq!(repo.read("file3.big"), "file 3 creation");
    assert_eq!(repo.read("file4.big"), "file 4 creation");
    assert!(!repo.path().join("file5.dat").exists());
    assert!(!repo.path().join("file6.big").exists());
    repo.refute_writeable("file1.dat");
    repo.refute_writeable("file2.dat");
    repo.assert_writeable("file3.big");
    repo.assert_writeable("file4.big");

    // With read-only turned off, the merged lockable files are writeable.
    repo.command("git")
        .args(["merge", "origin/branch2"])
        .env("GIT_LFS_SET_LOCKABLE_READONLY", "0")
        .run()
        .ok();
    repo.assert_writeable("file2.dat");
    repo.assert_writeable("file5.dat");

    // With it on, they're read-only, and still updated.
    repo.git(["reset", "--hard", "HEAD^"]).ok();
    repo.git(["merge", "origin/branch2"]).ok();
    repo.refute_writeable("file2.dat");
    repo.refute_writeable("file5.dat");
    assert_eq!(repo.read("file2.dat"), "file 2 updated in branch2");
    assert_eq!(repo.read("file5.dat"), "file 5 creation in branch2");
}

//! `t-version.sh`.

use crate::harness::Test;

/// `git lfs --version` prints the same as `git lfs version`.
///
/// The shell test prints a diff when they differ, but doesn't fail.
#[test]
fn git_lfs_version_is_a_synonym_of_git_lfs_version() {
    let t = Test::new();
    let dir = t.dir().join("git-lfs-version-synonymous");
    std::fs::create_dir(&dir).unwrap();
    let version = t.command(&dir, "git").args(["lfs", "version"]).run().ok();
    let flag = t.command(&dir, "git").args(["lfs", "--version"]).run().ok();
    assert!(version.stdout().starts_with("git-lfs/"), "{version}");
    assert_eq!(version.stdout(), flag.stdout());
}

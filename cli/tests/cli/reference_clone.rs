//! `t-reference-clone.sh`.
//!
//! The server's copy of the object is deleted, so it can only come from
//! the reference repository, hard linked.

use std::os::unix::fs::MetadataExt;

use crate::harness::{Repo, Test, oid};

/// Commit and push `a.dat` in `repo`, the reference, and delete the
/// object from the server.
fn push_and_delete(t: &Test, repo: &Repo, name: &str) -> String {
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a");
    repo.git(["add", "a.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.git(["push", "origin", "main"]).ok();
    let oid = oid("a");
    t.server().delete_object(name, &oid);
    oid
}

/// Clone the remote repository `name` into `dir` with `reference`'s
/// objects.
fn reference_clone<'a>(t: &'a Test, name: &str, reference: &Repo, dir: &str) -> Repo<'a> {
    let git_dir = reference.path().join(".git");
    t.repo("")
        .git([
            "clone",
            "--reference",
            git_dir.to_str().unwrap(),
            &t.remote_url(name),
            dir,
        ])
        .ok();
    t.repo(dir)
}

/// Check that `a` and `b` share the object `oid`'s file.
#[track_caller]
fn assert_same_inode(a: &Repo, b: &Repo, oid: &str) {
    let ino = |r: &Repo| std::fs::metadata(r.local_object_path(oid)).unwrap().ino();
    assert_eq!(ino(a), ino(b));
}

#[test]
fn clone_with_reference() {
    let t = Test::new();
    let name = "reference-clone";
    t.remote(name);
    let reference = t.clone(name, "clone_reference_repo");
    let oid = push_and_delete(&t, &reference, name);

    let repo = reference_clone(&t, name, &reference, "test_repo");

    repo.assert_pointer("main", "a.dat", &oid, 1);
    assert_same_inode(&repo, &reference, &oid);
}

#[test]
fn fetch_from_clone_reference() {
    let t = Test::new();
    let name = "reference-clone2";
    t.remote(name);
    let reference = t.clone(name, "clone_reference_repo2");
    let repo = reference_clone(&t, name, &reference, "test_repo2");
    let oid = push_and_delete(&t, &reference, name);

    repo.command("git")
        .args(["pull", "origin", "main"])
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .run()
        .ok();
    repo.lfs(["pull"]).ok();

    repo.assert_pointer("main", "a.dat", &oid, 1);
    assert_same_inode(&repo, &reference, &oid);
}

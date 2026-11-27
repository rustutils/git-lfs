//! `t-commit-delete-push.sh`.

use crate::harness::{Repo, Test, oid};

const DELETED: &str = "ee31ef227442936872744b50d3297385c08b40ffc7baeaf34a39e6d81d6cd9ee";
const ADDED: &str = "3428719b7688c78a0cc8ba4b9e80b4e464c815fbccfd4b20695a15ffcefc22af";

/// Check that a dry run of `git lfs push` lists `objects`.
#[track_caller]
fn assert_dry_run(repo: &Repo, objects: &[(&str, &str)]) {
    let mut run = repo.lfs(["push", "origin", "main", "--dry-run"]).ok();
    for (oid, path) in objects {
        run = run.has(&format!("push {oid} => {path}"));
    }
}

/// An object whose file was deleted in a later commit is still pushed.
#[test]
fn commit_delete_then_push() {
    let t = Test::new();
    let name = "commit-delete-push";
    t.remote(name);
    let repo = t.clone(name, "repo");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("deleted.dat", "deleted\n");
    assert_eq!(oid("deleted\n"), DELETED);
    repo.git(["add", "deleted.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add deleted file"]).ok();
    assert_dry_run(&repo, &[(DELETED, "deleted.dat")]);
    repo.assert_pointer("main", "deleted.dat", DELETED, 8);

    repo.write("added.dat", "added\n");
    assert_eq!(oid("added\n"), ADDED);
    repo.git(["add", "added.dat"]).ok();
    repo.git(["commit", "-m", "add file"]).ok();
    assert_dry_run(&repo, &[(DELETED, "deleted.dat"), (ADDED, "added.dat")]);

    repo.git(["rm", "deleted.dat"]).ok();
    repo.git(["commit", "-m", "did not need deleted.dat after all"])
        .ok();
    assert_dry_run(&repo, &[(DELETED, "deleted.dat"), (ADDED, "added.dat")]);

    repo.git(["push", "origin", "main"]).ok();

    t.assert_server_objects(name, &[DELETED, ADDED], &[]);
}

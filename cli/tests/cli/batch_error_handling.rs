//! `t-batch-error-handling.sh`.

use crate::harness::{Test, oid};

/// The `badbatch` repository's batch endpoint answers with a 203 and a
/// body that isn't JSON.
#[test]
fn batch_error_handling() {
    let t = Test::new();
    let name = "badbatch";
    t.remote(name);
    t.clone(name, "clone");
    let repo = t.clone(name, "repo");
    repo.lfs(["track", "*.dat"]).ok().has("Tracking \"*.dat\"");
    repo.write("a.dat", "a");
    repo.git(["add", "a.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add a.dat"])
        .ok()
        .has("main (root-commit)")
        .has("2 files changed")
        .has("create mode 100644 a.dat")
        .has("create mode 100644 .gitattributes");
    assert_eq!(repo.read("a.dat"), "a");
    repo.assert_pointer("main", "a.dat", &oid("a"), 1);
    t.assert_server_objects(name, &[], &[&oid("a")]);

    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .has("Unable to parse HTTP response");
}

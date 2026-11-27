//! `t-batch-unknown-oids.sh`.

use crate::harness::{Test, oid};

/// For this content, the server answers with an object the client didn't
/// ask for.
#[test]
fn transfer_queue_rejects_unknown_oids() {
    let t = Test::new();
    let name = "unknown-oids";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    let contents = "unknown-oid";
    repo.write("a.dat", contents);
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add objects"]).ok();

    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .fails()
        .has("[unknown-oid] The server returned an unknown OID.");

    t.assert_server_objects(name, &[], &[&oid(contents)]);
}

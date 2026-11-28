//! `t-upload-redirect.sh`.

use crate::harness::{Test, oid};

/// An upload follows the storage server's 307 redirect.
#[test]
fn redirect_upload() {
    let t = Test::new();
    let name = "redirect-storage-upload";
    t.remote(name);
    let repo = t.clone(name, "redirect-repo-upload");
    repo.write("a.dat", name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok()
        .has("api: redirect");
    t.assert_server_objects(name, &[&oid(name)], &[]);
}

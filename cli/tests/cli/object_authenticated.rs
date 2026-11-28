//! `t-object-authenticated.sh`.

use crate::harness::Test;

/// For this content, the server marks the upload action as authenticated,
/// and fails the upload if it has credentials. It doesn't store the
/// object either way.
#[test]
fn download_authenticated_object() {
    let t = Test::new();
    let name = "object-authenticated";
    t.remote(name);
    let repo = t.clone(name, "without-creds");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("hi.dat", "object-authenticated");
    repo.git(["add", "hi.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    repo.lfs_command()
        .args(["push", "origin", "main"])
        .env("GIT_CURL_VERBOSE", "1")
        .merged()
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 20 B");
}

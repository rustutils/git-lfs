//! `t-push-bad-dns.sh`.

use crate::harness::{Test, oid};

/// A push fails when the LFS endpoint's host doesn't resolve.
#[test]
fn push_upload_to_bad_dns() {
    let t = Test::new();
    let name = "push-bad-dns";
    t.remote(name);
    let repo = t.clone(name, name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("good.dat", "hi");
    repo.git(["add", ".gitattributes", "good.dat"]).ok();
    repo.git(["commit", "-m", "welp"]).ok();

    let url = t.server().url();
    let port = url.rsplit(':').next().unwrap();
    // The reserved `.invalid` domain fails at once, where a bare name can
    // wait on the resolver's search domains.
    let bad = format!("http://git-lfs-bad-dns.invalid:{port}");
    repo.git(["config", "lfs.url", &bad]).ok();

    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .run()
        .fails();
    t.assert_server_objects(name, &[], &[&oid("hi")]);
}

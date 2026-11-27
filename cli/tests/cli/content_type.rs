//! `t-content-type.sh`.

use crate::harness::{Repo, Run, Test};

/// The remote repository `name` with a gzipped tarball `a.tar.gz`
/// committed.
fn with_tarball<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.tar.gz"]).ok();
    repo.write("a.txt", "aaaaaaaaaa");
    repo.command("tar")
        .args(["-czf", "a.tar.gz", "a.txt"])
        .run()
        .ok();
    std::fs::remove_file(repo.path().join("a.txt")).unwrap();
    repo.git(["add", ".gitattributes", "a.tar.gz"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo
}

fn push_verbose(repo: &Repo) -> Run {
    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_CURL_VERBOSE", "1")
        .merged()
        .run()
        .ok()
}

#[test]
fn content_type_is_enabled_by_default() {
    let t = Test::new();
    let repo = with_tarball(&t, "content-type-enabled-default");

    let run = push_verbose(&repo);

    assert_eq!(run.count("Content-Type: application/x-gzip"), 1, "{run}");
    assert_eq!(
        run.count("Content-Type: application/octet-stream"),
        0,
        "{run}"
    );
}

#[test]
fn content_type_is_disabled_by_configuration() {
    let t = Test::new();
    let repo = with_tarball(&t, "content-type-disabled-by-configuration");
    repo.git([
        "config",
        &format!("lfs.{}.contenttype", t.server().url()),
        "0",
    ])
    .ok();

    let run = push_verbose(&repo);

    assert_eq!(run.count("Content-Type: application/x-gzip"), 0, "{run}");
    assert_eq!(
        run.count("Content-Type: application/octet-stream"),
        1,
        "{run}"
    );
}

/// The server rejects this content's upload with a 422.
#[test]
fn content_type_warning_message() {
    let t = Test::new();
    let repo = t.remote_and_clone("content-type-warning-message");
    repo.lfs(["track", "*.txt"]).ok();
    repo.write("a.txt", "status-storage-422");
    repo.git(["add", ".gitattributes", "a.txt"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .has("info: Uploading failed due to unsupported Content-Type header(s).")
        .has("info: Consider disabling Content-Type detection with:")
        .has("info:   $ git config lfs.contenttype false");
}

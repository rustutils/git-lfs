//! `t-no-remote.sh`.
//!
//! The shell checks that the archive lists the file. These also check its
//! contents, which only the right server has.

use crate::harness::{Repo, Test};

/// Check that `repo`'s archive of `rev` has `file` holding its own name
/// and a newline, and lacks `absent`.
#[track_caller]
fn assert_archive(repo: &Repo, rev: &str, file: &str, absent: &str) {
    repo.git(["archive", rev, "-o", "archive.out"]).ok();
    let run = repo
        .command("tar")
        .args(["-xOf", "archive.out", file])
        .run()
        .ok();
    assert_eq!(run.stdout(), format!("{file}\n"));
    repo.command("tar")
        .args(["-tf", "archive.out"])
        .run()
        .ok()
        .lacks(absent);
}

/// A bare repository in `dir`.
fn bare<'a>(t: &'a Test, dir: &str) -> Repo<'a> {
    t.repo("").git(["init", "--bare", dir]).ok();
    t.repo(dir)
}

/// `FETCH_HEAD` gives the server.
#[test]
fn fetch_lfs_tracked_file_despite_no_remote() {
    let t = Test::new();
    let src = "no-remote-src";
    let rev = t.remote_with_file(src, "test_file.dat").rev_parse("HEAD");
    let dst = bare(&t, "no-remote-dst");

    dst.git([
        "fetch",
        &t.remote_url(src),
        "refs/heads/main:refs/heads/main",
    ])
    .ok();

    assert_archive(&dst, &rev, "test_file.dat", "test_file_B.dat");
}

/// With a remote, `FETCH_HEAD` isn't used, though it names another
/// server.
#[test]
fn fallback_ignored_when_remote_present() {
    let t = Test::new();
    let (a, b) = ("no-remote-src-A", "no-remote-src-B");
    let rev = t.remote_with_file(a, "test_file_A.dat").rev_parse("HEAD");
    t.remote_with_file(b, "test_file_B.dat");
    let dst = bare(&t, "no-remote-dst-2");

    dst.git(["remote", "add", "origin", &t.remote_url(a)]).ok();
    dst.git(["fetch"]).ok();
    dst.git(["fetch", &t.remote_url(b), "refs/heads/main:refs/heads/main"])
        .ok();

    assert_archive(&dst, &rev, "test_file_A.dat", "test_file_B.dat");
}

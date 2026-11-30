//! `t-expired.sh`.
//!
//! The repository's name makes the server, or `lfs-ssh-echo`, give a reply
//! that has already expired: by its `expires_at` time, its `expires_in`
//! seconds, or both.

use crate::harness::{Repo, Run, Test, oid};

/// A clone of the new remote `name`, with `a.dat` committed.
fn setup<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.write("a.dat", "contents");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo
}

fn traced_push(repo: &Repo<'_>) -> Run {
    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
}

/// The upload action in the batch reply has expired, so the push fails
/// without uploading.
fn expired_action(name: &str) {
    let t = Test::new();
    let repo = setup(&t, name);
    traced_push(&repo).fails();
    t.assert_server_objects(name, &[], &[&oid("contents")]);
}

#[test]
fn expired_action_absolute_time() {
    expired_action("expired-absolute");
}

#[test]
fn expired_action_relative_time() {
    expired_action("expired-relative");
}

#[test]
fn expired_action_both_time() {
    expired_action("expired-both");
}

/// The reply of `git-lfs-authenticate` has expired, so it isn't reused
/// from the cache.
fn ssh_expired(name: &str) {
    let t = Test::new();
    let repo = setup(&t, name);
    let url = t.remote_url(name).replace("http://", "ssh://git@");
    repo.git(["config", "lfs.url", &url]).ok();
    traced_push(&repo).has("ssh cache expired");
}

#[test]
fn ssh_expired_absolute_time_git_lfs_authenticate() {
    ssh_expired("ssh-expired-absolute");
}

#[test]
fn ssh_expired_relative_time_git_lfs_authenticate() {
    ssh_expired("ssh-expired-relative");
}

#[test]
fn ssh_expired_both_time_git_lfs_authenticate() {
    ssh_expired("ssh-expired-both");
}

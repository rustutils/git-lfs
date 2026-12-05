//! `t-push-failures-local.sh`.
//!
//! Each test runs over HTTP and over pure SSH, where the server is
//! `git-lfs-transfer` and stores the objects in the remote repository.

use crate::harness::{Repo, Run, Test, oid};

#[derive(Clone, Copy, PartialEq)]
enum Transport {
    Http,
    Ssh,
}

/// A clone of the new remote `name`, with `present.dat` and `other`.dat
/// committed, each holding its own name without `.dat`.
fn setup<'a>(t: &'a Test, name: &str, transport: Transport, other: &str) -> Repo<'a> {
    if transport == Transport::Ssh {
        t.pure_ssh();
    }
    let repo = t.remote_and_clone(name);
    if transport == Transport::Ssh {
        repo.git(["config", "lfs.url", &t.ssh_remote(name)]).ok();
    }
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.write("present.dat", "present");
    repo.write(&format!("{other}.dat"), other);
    repo.git(["add", "present.dat", &format!("{other}.dat")])
        .ok();
    repo.git(["commit", "-m", "add objects"]).ok();
    repo
}

fn push(repo: &Repo<'_>, transport: Transport) -> Run {
    let run = repo
        .command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged()
        .run();
    match transport {
        Transport::Http => run,
        Transport::Ssh => run.has("pure SSH connection successful"),
    }
}

/// Check which of `present` and the object with the contents `other` the
/// remote has, on the server for HTTP and in the repository for SSH.
#[track_caller]
fn assert_remote(t: &Test, name: &str, transport: Transport, has_present: bool, other: &str) {
    let present = oid("present");
    let other = oid(other);
    match transport {
        Transport::Http if has_present => {
            t.assert_server_objects(name, &[&present], &[&other]);
        }
        Transport::Http => t.assert_server_objects(name, &[], &[&present, &other]),
        Transport::Ssh => {
            if has_present {
                t.assert_remote_object(name, &present, 7);
            } else {
                t.refute_remote_object(name, &present);
            }
            t.refute_remote_object(name, &other);
        }
    }
}

fn allow_missing_object(name: &str, transport: Transport) {
    let t = Test::new();
    let repo = setup(&t, name, transport, "missing");
    repo.delete_local_object(&oid("missing"));
    repo.git(["config", "lfs.allowincompletepush", "true"]).ok();

    push(&repo, transport)
        .ok()
        .has("Git LFS upload missing objects:")
        .has(&format!("  (missing) missing.dat ({})", oid("missing")));
    assert_remote(&t, name, transport, true, "missing");
}

#[test]
fn push_allow_missing_object_lfs_allowincompletepush_true() {
    allow_missing_object("push-allow-missing-object", Transport::Http);
}

#[test]
fn push_allow_missing_object_lfs_allowincompletepush_true_git_lfs_transfer() {
    allow_missing_object("push-ssh-allow-missing-object", Transport::Ssh);
}

/// A missing object stops the push before anything is uploaded.
fn reject_missing_object(name: &str, transport: Transport, allow_incomplete: Option<&str>) {
    let t = Test::new();
    let repo = setup(&t, name, transport, "missing");
    let missing = oid("missing");
    repo.delete_local_object(&missing);
    if let Some(value) = allow_incomplete {
        repo.git(["config", "lfs.allowincompletepush", value]).ok();
    }

    let run = push(&repo, transport);
    assert_eq!(run.code(), Some(1), "{run}");
    run.has(&format!(
        "tq: stopping batched queue, object \"{missing}\" missing locally and on remote"
    ))
    .has("Git LFS upload failed:")
    .has(&format!("  (missing) missing.dat ({missing})"))
    .has("hint: Your push was rejected due to missing or corrupt local objects.")
    .has("hint: You can disable this check with: `git config lfs.allowincompletepush true`");
    assert_remote(&t, name, transport, false, "missing");
}

#[test]
fn push_reject_missing_object_lfs_allowincompletepush_false() {
    reject_missing_object("push-reject-missing-object", Transport::Http, Some("false"));
}

#[test]
fn push_reject_missing_object_lfs_allowincompletepush_false_git_lfs_transfer() {
    reject_missing_object(
        "push-ssh-reject-missing-object",
        Transport::Ssh,
        Some("false"),
    );
}

#[test]
fn push_reject_missing_object_lfs_allowincompletepush_default() {
    reject_missing_object("push-reject-missing-object-default", Transport::Http, None);
}

#[test]
fn push_reject_missing_object_lfs_allowincompletepush_default_git_lfs_transfer() {
    reject_missing_object(
        "push-ssh-reject-missing-object-default",
        Transport::Ssh,
        None,
    );
}

/// A corrupt object fails the push, but the other object is uploaded.
fn reject_corrupt_object(name: &str, transport: Transport) {
    let t = Test::new();
    let repo = setup(&t, name, transport, "corrupt");
    let corrupt = oid("corrupt");
    repo.corrupt_local_object(&corrupt);

    let run = push(&repo, transport);
    assert_eq!(run.code(), Some(1), "{run}");
    run.has("Git LFS upload failed:")
        .has(&format!("  (corrupt) corrupt.dat ({corrupt})"));
    assert_remote(&t, name, transport, true, "corrupt");
}

#[test]
fn push_reject_corrupt_object_lfs_allowincompletepush_default() {
    reject_corrupt_object("push-reject-corrupt-object", Transport::Http);
}

#[test]
fn push_reject_corrupt_object_lfs_allowincompletepush_default_git_lfs_transfer() {
    reject_corrupt_object("push-ssh-reject-corrupt-object-default", Transport::Ssh);
}

/// Over SSH with `git-lfs-authenticate`, a push asks the server whether it
/// has the objects missing locally, and one it has doesn't stop the push.
#[test]
fn push_missing_object_the_server_has_over_git_lfs_authenticate() {
    let t = Test::new();
    let name = "push-authenticate-missing-on-server";
    let repo = setup(&t, name, Transport::Http, "other");
    let url = t.remote_url(name).replace("http://", "ssh://git@");
    repo.git(["config", "lfs.url", &url]).ok();
    repo.lfs(["push", "origin", "main"]).ok();
    repo.delete_local_object(&oid("other"));

    push(&repo, Transport::Http)
        .ok()
        .has(&format!("git-lfs-authenticate /{name} upload"))
        .lacks("missing locally and on remote");
    t.assert_server_objects(name, &[&oid("present"), &oid("other")], &[]);
}

/// A failed batch request while checking for objects missing locally
/// fails the push.
#[test]
fn push_missing_object_with_a_failing_batch_fails() {
    let t = Test::new();
    let name = "push-ssh-missing-batch-fails";
    let repo = setup(&t, name, Transport::Ssh, "missing");
    repo.delete_local_object(&oid("missing"));

    repo.command("git")
        .args(["push", "origin", "main"])
        .env("LFSTEST_TRANSFER_FAIL", "batch 500")
        .merged()
        .run()
        .fails()
        .has("batch response: status 500 from server (injected failure)")
        .lacks("missing locally and on remote");
    t.refute_remote_object(name, &oid("present"));
}

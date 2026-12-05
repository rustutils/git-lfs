//! `t-credentials-protect.sh`.
//!
//! Credentials aren't requested for a path, here from `lfs.url`, with a line
//! feed, a carriage return, or a null byte. With
//! `credential.protectProtocol` off, a carriage return is allowed.

use crate::harness::{Run, Test, oid};

/// Commit a file to the clone `name`, with an LFS endpoint whose repository
/// name has `byte` percent-encoded. It's on `localhost`, so credentials are
/// filled for its URL rather than the Git remote's. Returns the test and the
/// endpoint's repository name, as the server decodes it.
fn setup(name: &str, byte: char) -> (Test, String) {
    let t = Test::new();
    t.write_creds("localhost", ":user:pass");
    t.remote(name);
    let repo = t.clone(name, name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a");
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    let escaped = format!("test%{:02x}{name}", u32::from(byte));
    let url = format!("{}/{escaped}.git/info/lfs", t.localhost_url());
    repo.git(["config", "lfs.url", &url]).ok();
    (t, format!("test{byte}{name}"))
}

fn push(t: &Test, name: &str) -> Run {
    t.repo(name)
        .lfs_command()
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
}

/// Check that the push failed for want of credentials, which were refused
/// with `reason`. Refused before Git ran, so a request without the path
/// never reached the credential helper.
#[track_caller]
fn assert_refused(t: &Test, test_name: &str, run: Run, reason: &str) {
    let prefix = format!("batch response: Git credentials for {}", t.localhost_url());
    let run = run.fails().has(reason).lacks("CREDS RECV");
    assert!(
        run.output()
            .lines()
            .any(|l| l.contains(&prefix) && l.contains(" not found")),
        "{run}"
    );
    t.assert_server_objects(test_name, &[], &[&oid("a")]);
}

#[test]
fn credentials_rejected_with_line_feed() {
    let name = "protect-linefeed";
    let (t, test_name) = setup(name, '\n');
    let reason = "credential value for path contains newline";
    assert_refused(&t, &test_name, push(&t, name), reason);
    t.repo(name)
        .git(["config", "credential.protectProtocol", "false"])
        .ok();
    assert_refused(&t, &test_name, push(&t, name), reason);
}

#[test]
fn credentials_rejected_with_carriage_return() {
    let name = "protect-return";
    let (t, test_name) = setup(name, '\r');
    let reason = "credential value for path contains carriage return";
    assert_refused(&t, &test_name, push(&t, name), reason);
    t.repo(name)
        .git(["config", "credential.protectProtocol", "false"])
        .ok();
    let run = push(&t, name).ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (1/1)"), 1, "{run}");
    t.assert_server_objects(&test_name, &[&oid("a")], &[]);
}

/// Without `GIT_TRACE`, the push's error says why the credentials were
/// refused, with the hint for a carriage return. The lock check before the
/// push is refused first, so this checks the reason survives to the batch
/// request.
#[test]
fn credentials_refused_say_why() {
    for (byte, reason, hint) in [('\r', "carriage return", true), ('\n', "newline", false)] {
        let name = "protect-why";
        let (t, _) = setup(name, byte);
        let run = t
            .repo(name)
            .lfs_command()
            .args(["push", "origin", "main"])
            .merged()
            .run()
            .fails();
        let cause = format!("  -> credential value for path contains {reason}: ");
        assert_eq!(run.count(&cause), 1, "{run}");
        let hint_line = "hint: If this is intended, set `credential.protectProtocol=false`";
        assert_eq!(run.count(hint_line), usize::from(hint), "{run}");
    }
}

#[test]
fn credentials_rejected_with_null_byte() {
    let name = "protect-null";
    let (t, test_name) = setup(name, '\0');
    let reason = "credential value for path contains null byte";
    assert_refused(&t, &test_name, push(&t, name), reason);
    t.repo(name)
        .git(["config", "credential.protectProtocol", "false"])
        .ok();
    assert_refused(&t, &test_name, push(&t, name), reason);
}

//! `t-custom-transfers-protect.sh`.
//!
//! A repository's `.lfsconfig` names a custom transfer adapter that is
//! committed to the repository. Cloning it must not run the adapter, since
//! `.lfsconfig` can't set the adapter's path.

use crate::harness::{Test, helper_dir, oid};

/// Commit an adapter to the remote `name`, set in `.lfsconfig` with `key`,
/// then clone it and check the adapter didn't run.
///
/// The `custom-transfer` repositories ask the server for its `testcustom`
/// adapter, so they set `lfs.url` and clone over HTTP. The standalone ones
/// clone the local directory.
fn check_injection(name: &str, key: &str) {
    let t = Test::new();
    let over_http = name.starts_with("custom-transfer");
    t.remote(name);
    let repo = t.clone(name, name);
    repo.lfs(["track", "*.bin"]).ok();
    repo.write("test.bin", "test");
    repo.git(["add", ".gitattributes", "test.bin"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    if over_http {
        repo.git(["push", "origin", "main"]).ok();
        repo.git([
            "config",
            "--file",
            ".lfsconfig",
            "lfs.url",
            &t.endpoint(name),
        ])
        .ok();
    }
    repo.git(["config", "--file", ".lfsconfig", key, "./adapter"])
        .ok();
    std::fs::copy(
        helper_dir().join("lfstest-exploitcheck"),
        repo.path().join("adapter"),
    )
    .unwrap();
    repo.git(["add", ".lfsconfig", "adapter"]).ok();
    repo.git(["commit", "-m", "exploit"]).ok();
    if over_http {
        repo.git(["push", "origin", "main"]).ok();
    }

    let source = if over_http {
        t.remote_url(name)
    } else {
        name.to_owned()
    };
    let target = format!("{name}-assert");
    let run = t
        .command(t.dir(), "git")
        .args(["clone", &source, &target])
        .env("GIT_TRACE", "1")
        .merged()
        .run();
    let clone = t.repo(&target);
    assert!(!clone.path().join("exploit").exists(), "{run}");
    clone.assert_local_object(&oid("test"), 4);
    let run = run.ok().lacks("xfer[adapter]: exploit");
    let run = if over_http {
        run.has("tq: starting transfer adapter \"basic\"")
    } else {
        run
    };
    let execs = run
        .output()
        .lines()
        .filter(|l| l.contains("exec: ") && l.contains("adapter"))
        .count();
    assert_eq!(execs, 0, "{run}");
}

#[test]
fn access_config_with_injected_custom_adapter() {
    check_injection(
        "custom-transfer-config-access-injection",
        "lfs.customtransfer.testcustom.path.access",
    );
}

#[test]
fn access_config_with_injected_standalone_custom_adapter() {
    check_injection(
        "standalone-file-config-access-injection",
        "lfs.customtransfer.lfs-standalone-file.path.access",
    );
}

#[test]
fn remote_config_with_injected_custom_adapter() {
    check_injection(
        "custom-transfer-config-remote-injection",
        "remote.lfs.customtransfer.testcustom.path.lfsurl",
    );
}

#[test]
fn remote_config_with_injected_standalone_custom_adapter() {
    check_injection(
        "standalone-file-config-remote-injection",
        "remote.lfs.customtransfer.lfs-standalone-file.path.lfsurl",
    );
}

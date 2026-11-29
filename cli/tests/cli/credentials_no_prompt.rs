//! `t-credentials-no-prompt.sh`.

use crate::harness::{Repo, Test};

/// A clone of a new remote `name`, with `a.dat` committed.
fn setup<'a>(t: &'a Test, name: &str, dir: &str) -> Repo<'a> {
    t.remote(name);
    let repo = t.clone(name, dir);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "hi\n");
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo
}

/// With a credential helper that has nothing and no prompting, the push
/// fails to authorize.
#[test]
fn attempt_private_access_without_credential_helper() {
    let t = Test::new();
    let name = "credentials-no-prompt";
    let repo = setup(&t, name, "without-creds");
    t.git_config_global("credential.helper", "lfsnoop");
    repo.git(["config", "credential.helper", "lfsnoop"]).ok();

    let url = t.remote_url(name);
    let run = repo
        .command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .merged()
        .run();
    let out = run.output();
    assert!(
        out.contains(&format!("Authorization error: {url}"))
            || out.contains(&format!("Git credentials for {url} not found")),
        "{run}"
    );
}

/// A missing askpass program falls back to the credential helpers.
#[test]
fn askpass_push_with_bad_askpass() {
    let t = Test::new();
    let repo = setup(&t, "askpass-with-bad-askpass", "askpass-with-bad-askpass");
    repo.git(["config", "credential.helper", ""]).ok();
    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "lfs-askpass-2")
        .env("SSH_ASKPASS", "dont-call-me")
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .has("failed to find GIT_ASKPASS command")
        .has("creds: git credential fill");
}

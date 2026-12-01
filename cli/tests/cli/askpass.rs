//! `t-askpass.sh`.

use crate::harness::{Repo, Run, Test, oid};

/// A clone of a new remote `name`, with `a.dat` committed and no
/// credential helper.
fn setup<'a>(t: &'a Test, name: &str, contents: &str) -> Repo<'a> {
    t.remote(name);
    let repo = t.clone(name, name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", contents);
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.git(["config", "credential.helper", ""]).ok();
    repo
}

/// `git push origin main`, traced, with `env` set.
fn push(repo: &Repo, env: &[(&str, &str)]) -> Run {
    let mut cmd = repo
        .command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .env("GIT_CURL_VERBOSE", "1");
    for (key, value) in env {
        cmd = cmd.env(key, value);
    }
    cmd.merged().run()
}

/// The trace lines for asking `lfs-askpass` for the username and password
/// of the remote `name`.
fn prompts(t: &Test, name: &str) -> [String; 2] {
    let url = t.remote_url(name);
    let user_url = url.replacen("http://", "http://user@", 1);
    [
        format!("filling with GIT_ASKPASS: lfs-askpass Username for \"{url}\""),
        format!("filling with GIT_ASKPASS: lfs-askpass Password for \"{user_url}\""),
    ]
}

/// Check a push asked `lfs-askpass` once for each and succeeded.
#[track_caller]
fn assert_asked_once(t: &Test, name: &str, run: Run) {
    let [user, pass] = prompts(t, name);
    run.ok().has(&user).has(&pass).has("main -> main");
}

#[test]
fn askpass_push_with_git_askpass() {
    let t = Test::new();
    let name = "askpass-with-git-environ";
    let repo = setup(&t, name, "hello\n");
    let run = push(
        &repo,
        &[
            ("LFS_ASKPASS_USERNAME", "user"),
            ("LFS_ASKPASS_PASSWORD", "pass"),
            ("GIT_ASKPASS", "lfs-askpass"),
            ("SSH_ASKPASS", "dont-call-me"),
        ],
    );
    assert_asked_once(&t, name, run);
}

#[test]
fn askpass_push_with_core_askpass() {
    let t = Test::new();
    let name = "askpass-with-config";
    let repo = setup(&t, name, "hello\n");
    repo.git(["config", "core.askPass", "lfs-askpass"]).ok();
    let run = push(
        &repo,
        &[
            ("LFS_ASKPASS_PASSWORD", "pass"),
            ("SSH_ASKPASS", "dont-call-me"),
        ],
    );
    assert_asked_once(&t, name, run);
}

/// A wrong password gets a 403 from the locking and batch APIs, after
/// asking once for each.
#[test]
fn askpass_push_with_core_askpass_and_wrong_password() {
    let t = Test::new();
    let name = "askpass-with-config-bad-password";
    let repo = setup(&t, name, "a");
    repo.git(["config", "core.askPass", "lfs-askpass"]).ok();
    let run = push(
        &repo,
        &[
            ("LFS_ASKPASS_PASSWORD", "wrong"),
            ("SSH_ASKPASS", "dont-call-me"),
        ],
    );
    let url = t.remote_url(name);
    let [user, pass] = prompts(&t, name);
    assert_eq!(run.count("Uploading LFS objects: 100% (1/1)"), 0, "{run}");
    let locks = run
        .output()
        .lines()
        .filter(|l| {
            l.contains(&format!("Authorization error: {url}")) && l.contains("/locks/verify")
        })
        .count();
    assert_eq!(locks, 1, "{run}");
    assert_eq!(
        run.count(&format!("batch response: Authorization error: {url}")),
        1,
        "{run}"
    );
    assert_eq!(run.count(&user), 2, "{run}");
    assert_eq!(run.count(&pass), 2, "{run}");
    t.assert_server_objects(name, &[], &[&oid("a")]);
}

/// With 401s instead, each API asks again until it reaches the limit on
/// authentication attempts. The first locking request has no credentials,
/// so it doesn't ask or count toward the limit.
#[test]
fn askpass_push_with_core_askpass_and_wrong_password_and_401_response() {
    let t = Test::new();
    let name = "askpass-with-config-bad-password-401-unauth";
    let repo = setup(&t, name, "a");
    repo.git(["config", "core.askPass", "lfs-askpass"]).ok();
    let run = push(
        &repo,
        &[
            ("LFS_ASKPASS_PASSWORD", "wrong"),
            ("SSH_ASKPASS", "dont-call-me"),
        ],
    );
    let [user, pass] = prompts(&t, name);
    assert_eq!(run.count("Uploading LFS objects: 100% (1/1)"), 0, "{run}");
    assert_eq!(
        run.count("api: too many authentication attempts"),
        2,
        "{run}"
    );
    assert_eq!(
        run.count("batch response: too many authentication attempts"),
        1,
        "{run}"
    );
    assert_eq!(run.count(&user), 6, "{run}");
    assert_eq!(run.count(&pass), 6, "{run}");
    t.assert_server_objects(name, &[], &[&oid("a")]);
}

#[test]
fn askpass_push_with_ssh_askpass() {
    let t = Test::new();
    let name = "askpass-with-ssh-environ";
    let repo = setup(&t, name, "hello\n");
    let run = push(
        &repo,
        &[
            ("LFS_ASKPASS_USERNAME", "user"),
            ("LFS_ASKPASS_PASSWORD", "pass"),
            ("SSH_ASKPASS", "lfs-askpass"),
        ],
    );
    assert_asked_once(&t, name, run);
}

/// Credentials in the remote URL are used without asking.
#[test]
fn askpass_defaults_to_provided_credentials() {
    let t = Test::new();
    let name = "askpass-provided-creds";
    let repo = setup(&t, name, "hello\n");
    let url = t
        .remote_url(name)
        .replacen("http://", "http://user:pass@", 1);
    repo.git(["remote", "set-url", "origin", &url]).ok();
    push(
        &repo,
        &[
            ("LFS_ASKPASS_USERNAME", "fakeuser"),
            ("LFS_ASKPASS_PASSWORD", "fakepass"),
            ("GIT_ASKPASS", "lfs-askpass"),
        ],
    )
    .ok()
    .lacks("filling with GIT_ASKPASS")
    .has("main -> main");
}

/// Not in t-askpass: the lines about running the askpass program are
/// trace output, so they need `GIT_TRACE`.
#[test]
fn askpass_is_quiet_without_git_trace() {
    let t = Test::new();
    let name = "askpass-without-trace";
    let repo = setup(&t, name, "quiet\n");
    let push = |program: &str| {
        repo.command("git")
            .args(["push", "origin", "main"])
            .env("LFS_ASKPASS_USERNAME", "user")
            .env("LFS_ASKPASS_PASSWORD", "pass")
            .env("GIT_ASKPASS", program)
            .merged()
            .run()
    };
    // A program that doesn't exist isn't reported either.
    push("lfs-askpass-missing").lacks("GIT_ASKPASS");
    push("lfs-askpass")
        .ok()
        .has("main -> main")
        .lacks("GIT_ASKPASS");
    t.assert_server_objects(name, &[&oid("quiet\n")], &[]);
}

/// Not in t-askpass: with a username in the remote's URL, only the
/// password is asked for.
#[test]
fn askpass_with_username_in_the_url() {
    let t = Test::new();
    let name = "askpass-username-in-url";
    let repo = setup(&t, name, "known user\n");
    push(&repo, &[("GIT_ASKPASS", "lfs-askpass")]).ok();
    repo.remove_local_objects();
    let with_user = t.remote_url(name).replacen("http://", "http://user@", 1);
    repo.git(["config", "remote.origin.url", &with_user]).ok();

    let run = repo
        .lfs_command()
        .args(["fetch"])
        .env("GIT_TRACE", "1")
        .env("GIT_ASKPASS", "lfs-askpass")
        .merged()
        .run()
        .ok();
    assert_eq!(run.count("lfs-askpass Username for"), 0, "{run}");
    let prompt = format!("lfs-askpass Password for \"{with_user}\"");
    assert_eq!(run.count(&prompt), 1, "{run}");
    repo.assert_local_object(&oid("known user\n"), 11);
}

//! `t-ssh.sh`.
//!
//! `lfs-ssh-echo` stands in for `ssh`. With `GIT_TRACE`, the SSH command
//! line shows in the output as Git's trace of an `exec`, quoted for a shell,
//! so the tests check the quoting there.
//!
//! "ssh with port in scp-like lfs.url" isn't from the shell suite.

use crate::harness::{Repo, Run, Test, oid};

/// The server's host and port.
fn host_port(t: &Test) -> String {
    t.server().url().replace("http://", "")
}

/// A clone of the new remote `name` with `file` committed, containing
/// `test`.
fn commit_file<'a>(t: &'a Test, name: &str, file: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    let pattern = format!("*.{}", file.rsplit('.').next().unwrap());
    repo.lfs(["track", &pattern]).ok();
    repo.write(file, "test");
    repo.git(["add", ".gitattributes", file]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo
}

fn traced_push(repo: &Repo<'_>) -> crate::harness::Cmd {
    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged()
}

/// A host of `-oProxyCommand=...` must reach `ssh` as a host, after `--`
/// or without its dash, never as an option. `lfs-ssh-echo` then refuses it.
fn check_proxy_command(name: &str, variant: Option<&str>, exec: &str) {
    let t = Test::new();
    let repo = commit_file(&t, name, "test.dat");
    let url = format!(
        "ssh://-oProxyCommand=ssh-proxy-test/{}/{name}",
        host_port(&t)
    );
    repo.git(["config", "lfs.url", &url]).ok();

    let push = traced_push(&repo);
    let push = match variant {
        Some(variant) => push.env("GIT_SSH_VARIANT", variant),
        None => push,
    };
    let run = push.run().fails();
    assert!(
        !run.lines_with(&["expected", "git@127.0.0.1"]).is_empty(),
        "{run}"
    );
    assert!(!run.lines_with(&[exec, "'"]).is_empty(), "{run}");
}

#[test]
fn ssh_with_proxy_command_in_lfs_url_default_variant() {
    check_proxy_command(
        "batch-ssh-proxy-default",
        None,
        "lfs-ssh-echo -- '-oProxyCommand",
    );
}

#[test]
fn ssh_with_proxy_command_in_lfs_url_custom_variant() {
    check_proxy_command(
        "batch-ssh-proxy-simple",
        Some("simple"),
        "lfs-ssh-echo 'oProxyCommand",
    );
}

/// The repository `name` makes `lfs-ssh-echo` act as if the server had no
/// `git-lfs-authenticate`. The lock and batch requests then each fall back
/// to an HTTPS URL, which fails, as its host is invalid.
fn check_authenticate_unavailable(name: &str) {
    let t = Test::new();
    let repo = commit_file(&t, name, "test.dat");
    let encoded = match name.strip_suffix("-newline") {
        Some(name) => format!("{name}%0A-newline"),
        None => name.to_owned(),
    };
    let host_port = host_port(&t);
    let (host, port) = host_port.split_once(':').unwrap();
    let host = format!("{host}.invalid");
    let url = format!("ssh://git@{host}:{port}/{encoded}");
    repo.git(["config", "lfs.url", &url]).ok();
    // Without SSH transfers, the only SSH commands are the authenticate
    // ones.
    repo.git(["config", "lfs.sshTransfer", "never"]).ok();

    let run = traced_push(&repo).run().fails();
    if let Some(name) = name.strip_suffix("-newline") {
        let command = format!(r"git-lfs-authenticate '\''/{name}");
        let execs = run.lines_with(&["exec: lfs-ssh-echo", &command]);
        assert_eq!(execs.len(), 2, "{run}");
        assert_eq!(run.count(r"exec (cont.): -newline'\'' upload"), 2, "{run}");
    } else {
        let command = format!("git-lfs-authenticate /{name} upload");
        let execs = run.lines_with(&["exec: lfs-ssh-echo", &command]);
        assert_eq!(execs.len(), 2, "{run}");
    }
    let fallback = format!(
        "ssh: git@{host} does not provide git-lfs-authenticate, \
         falling back to guessed LFS endpoint"
    );
    assert_eq!(run.count(&fallback), 2, "{run}");
    let post = format!("HTTP: POST https://{host}/{encoded}/");
    assert_eq!(run.count(&post), 2, "{run}");
}

#[test]
fn ssh_git_lfs_authenticate_unavailable_fallback_to_https() {
    check_authenticate_unavailable("ssh-unavailable");
}

#[test]
fn ssh_git_lfs_authenticate_unavailable_fallback_to_https_url_encoded_newline() {
    check_authenticate_unavailable("ssh-unavailable-newline");
}

#[test]
fn ssh_git_lfs_authenticate_unavailable_message_fallback_to_https() {
    check_authenticate_unavailable("ssh-unavailable-message");
}

/// The repository's name makes `lfs-ssh-echo` reply with an `href` that
/// has a line feed in it.
#[test]
fn ssh_git_lfs_authenticate_invalid_url() {
    let t = Test::new();
    let name = "ssh-invalid-url";
    let repo = commit_file(&t, name, "test.bin");
    let url = format!("ssh://git@{}/{name}", host_port(&t));
    repo.git(["config", "lfs.url", &url]).ok();

    let run = traced_push(&repo).run().fails();
    let parse = format!(r#"batch request: parse "{}\n-newline"#, t.remote_url(name));
    let lines = run.lines_with(&[&parse, r#"": net/url: invalid control character in URL"#]);
    assert!(!lines.is_empty(), "{run}");
    run.has("Uploading LFS objects:   0% (0/1), 0 B");
}

#[derive(Clone, Copy, PartialEq)]
enum RemoteCommand {
    Authenticate,
    Transfer,
}

/// How the injected command is separated from the repository's path, and
/// whether the URL has it percent-encoded.
#[derive(Clone, Copy, PartialEq)]
enum Injection {
    Raw,
    Encoded,
    RawList,
    EncodedNewline,
}

/// An LFS URL whose path ends in a shell command, `touch exploit`, must
/// reach `ssh` quoted as one argument, so the command never runs. The
/// push then succeeds, to a repository with the command in its name.
fn check_injection(
    remote_command: RemoteCommand,
    ssh_command: &str,
    url_option: &str,
    injection: Injection,
) {
    let t = Test::new();
    let (command, injection_name) = (
        match remote_command {
            RemoteCommand::Authenticate => "authenticate",
            RemoteCommand::Transfer => "transfer",
        },
        match injection {
            Injection::Raw => "raw",
            Injection::Encoded => "encoded",
            Injection::RawList => "raw-list",
            Injection::EncodedNewline => "encoded-newline",
        },
    );
    if remote_command == RemoteCommand::Transfer {
        t.pure_ssh();
    }
    let name = format!("ssh-injection-{command}-{ssh_command}-{url_option}-{injection_name}");
    let repo = commit_file(&t, &name, "test.bin");
    // Fewer requests to look through.
    repo.git(["config", "lfs.locksVerify", "false"]).ok();

    let delimiter = match injection {
        Injection::RawList => "||",
        Injection::EncodedNewline => "\n",
        Injection::Raw | Injection::Encoded => ";",
    };
    let exploit = format!("{delimiter} touch exploit");
    let encoded_exploit = exploit
        .replace('\n', "%0a")
        .replace(' ', "%20")
        .replace(';', "%3b")
        .replace('|', "%7c");

    let (url, path) = match remote_command {
        RemoteCommand::Authenticate => {
            repo.git(["config", "lfs.sshTransfer", "never"]).ok();
            if injection == Injection::EncodedNewline {
                // `git credential fill` refuses a path with a line feed.
                let home = t.home();
                t.command(&home, "git")
                    .args(["config", "--global", "--unset", "credential.useHttpPath"])
                    .run()
                    .ok();
            }
            let url = format!("ssh://git@{}/{name}", host_port(&t));
            (url, format!("/{name}{exploit}"))
        }
        RemoteCommand::Transfer => {
            // Only SSH transfers, so no authenticate commands.
            repo.git(["config", "lfs.sshTransfer", "always"]).ok();
            // `git-lfs-transfer` needs a repository to store objects in.
            let path = format!("{}{exploit}", t.remote_dir(&name).display());
            t.command(t.dir(), "git").args(["init", &path]).run().ok();
            (t.ssh_remote(&name), path)
        }
    };
    let url = match injection {
        Injection::Encoded | Injection::EncodedNewline => format!("{url}{encoded_exploit}"),
        Injection::Raw | Injection::RawList => format!("{url}{exploit}"),
    };
    repo.git(["config", &format!("lfs.{url_option}"), &url])
        .ok();

    // With `GIT_SSH_COMMAND`, the SSH command runs through `sh -c`, so
    // the trace quotes it once more.
    let push = traced_push(&repo);
    let (push, before, expected) = if ssh_command == "custom" {
        (
            push.env("GIT_SSH_COMMAND", "lfs-ssh-echo -vvv"),
            "sh -c 'lfs-ssh-echo -vvv",
            format!(r"'\''git-lfs-{command} '\''\'\'''\''{path}'\''\'\'''\'' upload'\'''"),
        )
    } else {
        (
            push,
            "lfs-ssh-echo",
            format!(r"'git-lfs-{command} '\''{path}'\'' upload'"),
        )
    };
    let run = push.run();
    assert!(!repo.path().join("exploit").exists(), "{run}");
    let run = run.ok();

    // The trace continues a command after a line feed on the next line.
    let (first, continued) = match expected.split_once('\n') {
        Some((first, continued)) => (first, Some(continued)),
        None => (expected.as_str(), None),
    };
    let exec = format!("exec: {before}");
    assert!(!run.lines_with(&[&exec, first]).is_empty(), "{run}");
    if let Some(continued) = continued {
        check_has(&run, &format!("exec (cont.): {continued}"));
    }

    let object = oid("test");
    t.assert_server_objects(&name, &[], &[&object]);
    match remote_command {
        // `lfs-ssh-echo` replies with an `href` made from the path it got,
        // so the object goes to a repository with the command in its name.
        RemoteCommand::Authenticate => {
            t.assert_server_objects(&format!("{name}{exploit}"), &[&object], &[]);
        }
        RemoteCommand::Transfer => {
            let stored = std::path::Path::new(&path)
                .join(".git/lfs/objects")
                .join(&object[..2])
                .join(&object[2..4])
                .join(&object);
            let size = std::fs::metadata(&stored).map(|m| m.len()).ok();
            assert_eq!(size, Some(4), "{}", stored.display());
        }
    }
}

#[track_caller]
fn check_has(run: &Run, text: &str) {
    assert!(run.output().contains(text), "no {text:?} in output\n{run}");
}

#[test]
fn git_lfs_authenticate_with_injected_command_lfs_url() {
    check_injection(
        RemoteCommand::Authenticate,
        "default",
        "url",
        Injection::Raw,
    );
}

#[test]
fn git_lfs_authenticate_with_injected_command_lfs_url_url_encoded_git_ssh_command() {
    check_injection(
        RemoteCommand::Authenticate,
        "custom",
        "url",
        Injection::Encoded,
    );
}

#[test]
fn git_lfs_authenticate_with_injected_command_lfs_pushurl_command_list_git_ssh_command() {
    check_injection(
        RemoteCommand::Authenticate,
        "custom",
        "pushurl",
        Injection::RawList,
    );
}

#[test]
fn git_lfs_authenticate_with_injected_command_lfs_pushurl_url_encoded_newline() {
    check_injection(
        RemoteCommand::Authenticate,
        "default",
        "pushurl",
        Injection::EncodedNewline,
    );
}

#[test]
fn git_lfs_transfer_with_injected_command_lfs_url() {
    check_injection(RemoteCommand::Transfer, "default", "url", Injection::Raw);
}

#[test]
fn git_lfs_transfer_with_injected_command_lfs_url_url_encoded_git_ssh_command() {
    check_injection(RemoteCommand::Transfer, "custom", "url", Injection::Encoded);
}

#[test]
fn git_lfs_transfer_with_injected_command_lfs_pushurl_command_list_git_ssh_command() {
    check_injection(
        RemoteCommand::Transfer,
        "custom",
        "pushurl",
        Injection::RawList,
    );
}

#[test]
fn git_lfs_transfer_with_injected_command_lfs_pushurl_url_encoded_newline() {
    check_injection(
        RemoteCommand::Transfer,
        "default",
        "pushurl",
        Injection::EncodedNewline,
    );
}

/// Git's scp-like form with a port, `[user@host:port]:path`. The port
/// reaches `ssh` as `-p`, and the push goes through.
#[test]
fn ssh_with_port_in_scp_like_lfs_url() {
    let t = Test::new();
    let name = "ssh-scp-like-port";
    let repo = commit_file(&t, name, "test.dat");
    let host_port = host_port(&t);
    let port = host_port.split_once(':').unwrap().1;
    let url = format!("[git@{host_port}]:{name}");
    repo.git(["config", "lfs.url", &url]).ok();

    let run = traced_push(&repo).run().ok();
    let port_option = format!("-p {port}");
    let command = format!("git-lfs-authenticate {name} upload");
    let execs = run.lines_with(&[
        "exec: lfs-ssh-echo",
        &port_option,
        "git@127.0.0.1",
        &command,
    ]);
    assert!(!execs.is_empty(), "{run}");
    t.assert_server_objects(name, &[&oid("test")], &[]);
}

/// With the TortoisePlink variant, the SSH command line starts with
/// `-batch`, and the port is given with `-P`, as for PuTTY.
#[test]
fn ssh_with_tortoiseplink_variant() {
    let t = Test::new();
    let name = "ssh-tortoiseplink";
    let repo = commit_file(&t, name, "test.dat");
    let url = format!("ssh://git@{}/{name}", host_port(&t));
    repo.git(["config", "lfs.url", &url]).ok();
    let run = traced_push(&repo)
        .env("GIT_SSH_VARIANT", "tortoiseplink")
        .run();
    let port = host_port(&t).rsplit(':').next().unwrap().to_owned();
    let exec = format!(
        "lfs-ssh-echo -batch -P {port} git@127.0.0.1 'git-lfs-authenticate /{name} upload'"
    );
    assert!(!run.lines_with(&["exec: ", &exec]).is_empty(), "{run}");
}

/// A clone of the new remote `name` whose LFS requests go over
/// `git-lfs-authenticate`.
fn authenticate_repo<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = commit_file(t, name, "test.dat");
    let url = format!("ssh://git@{}/{name}", host_port(t));
    repo.git(["config", "lfs.url", &url]).ok();
    repo.git(["config", "lfs.sshtransfer", "never"]).ok();
    repo
}

/// A `git-lfs-authenticate` answer without an expiry is cached for the
/// whole run, unless `lfs.defaulttokenttl` gives it one.
#[test]
fn ssh_authentication_with_default_token_ttl() {
    for ttl in [None, Some("1")] {
        let t = Test::new();
        let repo = authenticate_repo(&t, "ssh-default-token-ttl");
        if let Some(ttl) = ttl {
            repo.git(["config", "lfs.defaulttokenttl", ttl]).ok();
        }
        let run = traced_push(&repo).run().ok();
        assert_eq!(run.count("ssh cache expired: ") > 0, ttl.is_some(), "{run}");
        assert_eq!(run.count("ssh cache: ") > 0, ttl.is_none(), "{run}");
    }
}

/// `lfs.ssh.retries` sets how many times a failed `git-lfs-authenticate`
/// is run again, and the error is the last run's.
#[test]
fn ssh_authentication_with_lfs_ssh_retries() {
    let t = Test::new();
    let repo = commit_file(&t, "ssh-retries", "test.dat");
    repo.remove_local_objects();
    repo.git(["config", "lfs.url", "ssh://git@example.invalid/repo"])
        .ok();
    repo.git(["config", "lfs.sshtransfer", "never"]).ok();
    // An SSH command that fails as `ssh` itself does, and logs each run.
    let runs = t.dir().join("ssh-runs");
    let script = t.dir().join("failing-ssh");
    std::fs::write(
        &script,
        format!(
            "echo \"$@\" >> '{}'\necho boom >&2\nexit 255\n",
            runs.display()
        ),
    )
    .unwrap();
    let ssh_command = format!("sh '{}'", script.display());

    for (retries, expected) in [("2", 3), ("0", 1), ("-1", 1)] {
        let _ = std::fs::remove_file(&runs);
        repo.git(["config", "lfs.ssh.retries", retries]).ok();

        let run = repo
            .lfs_command()
            .args(["fetch"])
            .env("GIT_SSH_COMMAND", &ssh_command)
            .run()
            .fails()
            .lacks("malformed");

        let error = format!(
            "can't authenticate with git@example.invalid over SSH\n  \
             -> running {ssh_command} git@example.invalid \
             'git-lfs-authenticate /repo download'\n  \
             -> exited with code 255: boom\n"
        );
        assert!(run.stderr().contains(&error), "{run}");
        let log = std::fs::read_to_string(&runs).unwrap();
        assert!(log.contains("git-lfs-authenticate"), "{log}");
        assert_eq!(log.lines().count(), expected, "retries {retries}: {log}");
    }
}

/// Without `GIT_SSH` or `GIT_SSH_COMMAND`, `core.sshCommand` is the SSH
/// command, run by the shell. `GIT_SSH` comes before it.
#[test]
fn ssh_with_core_sshcommand() {
    let t = Test::new();
    let repo = authenticate_repo(&t, "ssh-core-sshcommand");
    repo.git(["config", "core.sshCommand", "lfs-ssh-echo"]).ok();
    let run = traced_push(&repo).env_remove("GIT_SSH").run().ok();
    let port = host_port(&t).rsplit(':').next().unwrap().to_owned();
    let exec = format!("exec: sh -c 'lfs-ssh-echo -p {port} git@127.0.0.1 ");
    assert!(run.count(&exec) > 0, "{run}");

    repo.git(["config", "core.sshCommand", "false"]).ok();
    repo.write("test.dat", "changed");
    repo.commit_all("change test.dat");
    traced_push(&repo).run().ok().lacks("exec: sh -c");
}

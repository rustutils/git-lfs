//! `t-locks.sh`.

use crate::harness::{Repo, Run, Test};

/// Lock `path`, check the server has the lock, and return its ID.
fn lock(t: &Test, repo: &Repo, name: &str, path: &str) -> String {
    t.assert_lock(name, &repo.lfs(["lock", "--json", path]).ok(), path)
}

/// Check that `run` printed `n` lines on stdout.
#[track_caller]
fn assert_lines(run: &Run, n: usize) {
    assert_eq!(run.stdout().lines().count(), n, "{run}");
}

/// A clone of the new remote `name`, in `dir`, with `files` tracked,
/// committed, and pushed, each holding its own name.
fn files_setup<'a>(t: &'a Test, name: &str, dir: &str, files: &[&str]) -> Repo<'a> {
    t.remote(name);
    let repo = t.clone(name, dir);
    repo.lfs(["track", "*.dat"]).ok();
    for file in files {
        repo.write(file, format!("{file}\n"));
    }
    repo.git(["add", "."]).ok();
    let mut run = repo
        .git(["commit", "-m", "add files"])
        .ok()
        .has(&format!("{} files changed", files.len() + 1))
        .has("create mode 100644 .gitattributes");
    for file in files {
        run = run.has(&format!("create mode 100644 {file}"));
    }
    repo.git(["push", "origin", "main"])
        .ok()
        .has("main -> main");
    repo
}

#[test]
fn list_a_single_lock_with_bad_ref() {
    let t = Test::new();
    let name = "locks-list-other-branch-required";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("f.dat", "f\n");
    repo.git(["add", ".gitattributes", "f.dat"]).ok();
    repo.git(["commit", "-m", "add f.dat"]).ok();
    repo.git(["push", "origin", "main:other"]).ok();
    repo.git(["checkout", "-b", "other"]).ok();
    lock(&t, &repo, name, "f.dat");

    repo.git(["checkout", "main"]).ok();
    repo.lfs(["locks", "--path", "f.dat"])
        .fails()
        .has(r#"Expected ref "refs/heads/other", got "refs/heads/main""#);
}

#[test]
fn list_a_single_lock() {
    let t = Test::new();
    let name = "locks-list-main-branch-required";
    t.remote_with_file(name, "f.dat");
    let repo = t.clone(name, name);
    lock(&t, &repo, name, "f.dat");

    let run = repo
        .lfs(["locks", "--path", "f.dat"])
        .ok()
        .has("f.dat")
        .has("Git LFS Tests");
    assert_lines(&run, 1);
}

#[test]
fn list_a_single_lock_remote_overrides_push_default() {
    let t = Test::new();
    let name = "locks-list-remote";
    t.remote_with_file(name, "a.dat");
    let repo = t.clone(name, name);
    let id = lock(&t, &repo, name, "a.dat");
    repo.git(["remote", "add", "bad-remote", "invalid-url"])
        .ok();

    for (key, unset) in [
        ("remote.pushDefault", true),
        ("branch.main.pushRemote", false),
    ] {
        repo.git(["config", key, "bad-remote"]).ok();
        repo.lfs(["locks"]).fails();
        let run = repo
            .lfs(["locks", "--remote", "origin", "--path", "a.dat"])
            .ok()
            .has("a.dat")
            .has(&format!("ID:{id}"));
        assert_lines(&run, 1);
        if unset {
            repo.git(["config", "--unset", key]).ok();
        }
    }
}

/// The `.lfsconfig` names a default push remote that doesn't exist, whose
/// URL is a repository without the locking API. Both are ignored, and the
/// locks come from `origin`.
#[test]
fn list_a_single_lock_with_invalid_default_push_remote_in_lfsconfig() {
    let t = Test::new();
    let name = "locks-list-invalid-remote-push-default";
    let repo = t.remote_and_clone(name);
    let id = lock(&t, &repo, name, "test.bin");

    let unsupported = format!("{}/locksunsupported.git", t.server().url());
    let lfsconfig = |key: &str, value: &str| {
        repo.git(["config", "--file", ".lfsconfig", key, value])
            .ok();
    };
    lfsconfig("remote.other.origin.url", &unsupported);
    lfsconfig("remote.pushDefault", "other.origin");

    let run = repo
        .lfs_command()
        .args(["locks", "--path", "test.bin"])
        .env("GIT_CURL_VERBOSE", "1")
        .run()
        .ok()
        .has("test.bin")
        .has(&format!("ID:{id}"))
        .lacks("locksunsupported")
        .lacks("404 Not Found");
    assert_lines(&run, 1);
}

/// `git lfs locks --path f.dat` with `GIT_TRACE`, and with `lfs.<url>.
/// sshtransfer` set to `ssh_transfer`, if any.
fn traced_locks(repo: &Repo, url: &str, ssh_transfer: Option<&str>) -> Run {
    let config = ssh_transfer.map(|value| format!("lfs.{url}.sshtransfer={value}"));
    let mut command = repo.command("git").env("GIT_TRACE", "1");
    if let Some(config) = &config {
        command = command.args(["-c", config]);
    }
    command.args(["lfs", "locks", "--path", "f.dat"]).run()
}

/// Without a `git-lfs-transfer` on the server, an SSH URL gets its HTTP
/// endpoint from `git-lfs-authenticate`.
#[test]
fn list_a_single_lock_ssh_git_lfs_authenticate() {
    let t = Test::new();
    let name = "locks-list-ssh";
    t.remote_with_file(name, "f.dat");
    let repo = t.clone(name, name);
    let url = t.remote_url(name).replace("http://", "ssh://git@");
    repo.git(["config", "lfs.url", &url]).ok();
    lock(&t, &repo, name, "f.dat");

    let authenticate = format!("git-lfs-authenticate /{name} download");
    for ssh_transfer in [None, Some("never")] {
        let run = traced_locks(&repo, &url, ssh_transfer).ok();
        assert_lines(&run, 1);
        let stdout = run.stdout();
        assert!(stdout.contains("f.dat"), "{run}");
        assert!(stdout.contains("Git LFS Tests"), "{run}");
        let execs = run.lines_with(&["lfs-ssh-echo", &authenticate]);
        assert!(!execs.is_empty(), "{run}");
        if ssh_transfer.is_some() {
            assert!(run.stderr().contains("skipping pure SSH protocol"), "{run}");
        }
    }

    let run = traced_locks(&repo, &url, Some("always")).fails();
    let disabled = "git-lfs-authenticate has been disabled by request";
    assert!(run.stderr().contains(disabled), "{run}");
}

#[test]
fn list_a_single_lock_ssh_git_lfs_transfer() {
    let t = Test::new();
    t.pure_ssh();
    let name = "locks-list-ssh-pure";
    t.remote_with_file(name, "f.dat");
    let repo = t.clone(name, name);
    let url = t.ssh_remote(name);
    repo.git(["config", "lfs.url", &url]).ok();
    let run = repo.lfs(["lock", "--json", "f.dat"]).ok();
    t.assert_lock_ssh(name, &run, "f.dat");

    let repo_dir = format!("{name}.git");
    for ssh_transfer in [None, Some("always"), Some("negotiate")] {
        let run = traced_locks(&repo, &url, ssh_transfer).ok();
        assert_lines(&run, 1);
        assert!(run.stdout().contains("f.dat"), "{run}");
        let execs = run.lines_with(&["lfs-ssh-echo", "git-lfs-transfer ", &repo_dir, " download"]);
        assert!(!execs.is_empty(), "{run}");
    }
}

#[test]
fn list_a_single_lock_json() {
    let t = Test::new();
    let name = "locks_list_single_json";
    let repo = t.remote_with_file(name, "f_json.dat");
    lock(&t, &repo, name, "f_json.dat");
    repo.lfs(["locks", "--json", "--path", "f_json.dat"])
        .ok()
        .has(r#""path":"f_json.dat""#)
        .has(r#""owner":{"name":"Git LFS Tests"}"#);
}

#[test]
fn list_locks_with_a_limit() {
    let t = Test::new();
    let name = "locks_list_limit";
    let files = ["g_1.dat", "g_2.dat"];
    let repo = files_setup(&t, name, "clone_locks_list_limit", &files);
    for file in files {
        lock(&t, &repo, name, file);
    }
    assert_lines(&repo.lfs(["locks", "--limit", "1"]).ok(), 1);
}

/// The server returns at most three locks at a time, so four take two
/// pages.
#[test]
fn list_locks_with_pagination() {
    let t = Test::new();
    let name = "locks_list_paginate";
    let files = ["h_1.dat", "h_2.dat", "h_3.dat", "h_4.dat", "h_5.dat"];
    let repo = files_setup(&t, name, "clone_locks_list_paginate", &files);
    for file in files {
        lock(&t, &repo, name, file);
    }
    assert_lines(&repo.lfs(["locks", "--limit", "4"]).ok(), 4);
}

const CACHED: [&str; 2] = ["cached1.dat", "cached2.dat"];

#[test]
fn cached_locks() {
    let t = Test::new();
    let name = "remote_cached_locks";
    let repo = files_setup(&t, name, "clone_cached_locks", &CACHED);
    for file in CACHED {
        lock(&t, &repo, name, file);
    }
    assert_lines(&repo.lfs(["locks", "--local"]).ok(), 2);

    // Without the remote, the locks must come from the local records.
    repo.git(["remote", "remove", "origin"]).ok();
    let run = repo
        .lfs(["locks", "--local", "--path", "cached1.dat"])
        .ok()
        .has("cached1.dat");
    assert_lines(&run, 1);
    assert_lines(&repo.lfs(["locks", "--local", "--limit", "1"]).ok(), 1);
}

/// A lock or unlock that fails for one of its files still records the
/// others.
#[test]
fn cached_locks_with_failed_lock() {
    let t = Test::new();
    let name = "remote_cached-locks-failed-lock";
    let repo = files_setup(&t, name, "clone_cached-locks-failed-lock", &CACHED);
    lock(&t, &repo, name, "cached1.dat");
    // cached1.dat is already locked.
    let run = repo.lfs(["lock", "--json", "cached1.dat", "cached2.dat"]);
    t.assert_lock(name, &run, "cached2.dat");
    assert_lines(&repo.lfs(["locks", "--local"]).ok(), 2);

    repo.lfs(["unlock", "--json", "cached1.dat"]).ok();
    // cached1.dat is already unlocked.
    repo.lfs(["unlock", "--json", "cached1.dat", "cached2.dat"]);
    assert_lines(&repo.lfs(["locks", "--local"]).ok(), 0);
}

/// The saved results of a search stay inside the cache directory, whatever
/// `--ref` says. Upstream has no `--ref`.
#[test]
fn locks_with_a_ref_that_leaves_the_cache_directory() {
    let t = Test::new();
    let name = "locks-ref-escape";
    t.remote_with_file(name, "f.dat");
    let repo = t.clone(name, name);
    lock(&t, &repo, name, "f.dat");

    // From `.git/lfs/cache/locks`, this is the working tree.
    repo.lfs(["locks", "--ref", "../../../../escaped"]).ok();
    assert!(!repo.path().join("escaped").exists());
    assert!(
        repo.git_dir()
            .join("lfs/cache/locks/escaped/remote")
            .is_file()
    );
}

/// Listing locks on a server that's down says why below upstream's line,
/// with the hint for a refused connection.
#[test]
fn locks_on_a_server_that_is_down_says_why() {
    let t = Test::new();
    let repo = t.init("locks-server-down");
    // A port that was free a moment ago.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}/repo.git");
    repo.git(["remote", "add", "origin", &url]).ok();

    let run = repo.lfs_command().args(["locks"]).run();
    assert_eq!(run.code(), Some(2), "{run}");
    let stderr = run.stderr();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(
        lines[0],
        format!("lock api: can't connect to 127.0.0.1:{port}"),
        "{run}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("  -> Connection refused")),
        "{run}"
    );
    run.has("hint: check that the LFS server is running at that address");
}

/// `locks --local` filters the local records by `--id`, and prints them
/// as JSON with `--json`.
#[test]
fn local_locks_by_id_and_as_json() {
    let t = Test::new();
    let name = "local-locks-id-json";
    let repo = files_setup(&t, name, name, &["a.dat", "b.dat"]);
    let a = lock(&t, &repo, name, "a.dat");
    lock(&t, &repo, name, "b.dat");

    let run = repo.lfs(["locks", "--local", "--id", &a]).ok();
    assert_lines(&run, 1);
    run.has("a.dat").has(&format!("ID:{a}"));
    assert_lines(&repo.lfs(["locks", "--local", "--id", "nope"]).ok(), 0);

    let run = repo.lfs(["locks", "--local", "--json"]).ok();
    let locks: serde_json::Value = serde_json::from_str(&run.stdout()).unwrap();
    let mut paths: Vec<&str> = locks
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["path"].as_str().unwrap())
        .collect();
    paths.sort();
    assert_eq!(paths, ["a.dat", "b.dat"], "{run}");
}

/// `locks --cached` and `locks --verify --cached` with a saved search
/// that isn't valid JSON fail with exit code 2.
#[test]
fn cached_locks_that_cannot_be_parsed() {
    let t = Test::new();
    let name = "cached-locks-corrupt";
    let repo = files_setup(&t, name, name, &["a.dat"]);
    lock(&t, &repo, name, "a.dat");
    repo.lfs(["locks"]).ok();
    repo.lfs(["locks", "--verify"]).ok();

    let dir = repo.git_dir().join("lfs/cache/locks/refs/heads/main");
    for (file, args) in [
        ("remote", &["locks", "--cached"][..]),
        ("verifiable", &["locks", "--verify", "--cached"]),
    ] {
        std::fs::write(dir.join(file), "{not json").unwrap();
        let run = repo.lfs(args);
        assert_eq!(run.code(), Some(2), "{args:?}\n{run}");
        assert_eq!(run.stdout(), "", "{args:?}\n{run}");
        assert!(
            run.stderr().starts_with("Error while retrieving locks: "),
            "{args:?}\n{run}"
        );
    }
}

/// `locks --verify --limit` prints at most that many locks in all, though
/// the server has more.
#[test]
fn verify_locks_with_a_limit() {
    let t = Test::new();
    let name = "verify-locks-limit";
    let repo = files_setup(&t, name, name, &["a.dat", "b.dat", "c.dat"]);
    for file in ["a.dat", "b.dat", "c.dat"] {
        lock(&t, &repo, name, file);
    }
    assert_lines(&repo.lfs(["locks", "--verify"]).ok(), 3);
    for limit in [1, 2] {
        let run = repo
            .lfs(["locks", "--verify", "--limit", &limit.to_string()])
            .ok();
        assert_lines(&run, limit);
    }
}

/// `locks --verify` against a server that answers it with 500 fails with
/// exit code 2 and prints no locks.
#[test]
fn verify_locks_with_a_server_error() {
    let t = Test::new();
    let name = "verify-locks-verify-5xx";
    let repo = files_setup(&t, name, name, &["a.dat"]);
    lock(&t, &repo, name, "a.dat");
    let run = repo.lfs(["locks", "--verify"]);
    assert_eq!(run.code(), Some(2), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
}

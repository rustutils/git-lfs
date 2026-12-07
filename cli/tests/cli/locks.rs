//! `t-locks.sh`.

use crate::harness::{Repo, Run, Test, oid};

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
    let refused = crate::harness::RefusedPort::new();
    let port = refused.port();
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

/// `locks --cached` fails before any search. After one, it lists the last
/// search made without filters, with or without `--verify`, and doesn't
/// ask the server.
#[test]
fn cached_locks_list_the_last_search() {
    let t = Test::new();
    let name = "cached-locks-search";
    let repo = files_setup(&t, name, name, &["a.dat", "theirs.dat"]);
    lock(&t, &repo, name, "a.dat");
    lock(&t, &repo, name, "theirs.dat");

    let run = repo.lfs(["locks", "--cached"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("Error while retrieving locks: no cached locks present");

    let live = repo.lfs(["locks"]).ok();
    assert_lines(&live, 2);
    let live_verify = repo.lfs(["locks", "--verify", "--json"]).ok();
    // A search with a filter isn't saved.
    assert_lines(&repo.lfs(["locks", "--path", "a.dat"]).ok(), 1);

    let refused = crate::harness::RefusedPort::new();
    let url = format!("http://127.0.0.1:{}/repo.git", refused.port());
    repo.git(["config", "lfs.url", &url]).ok();
    repo.lfs(["locks"]).fails();
    let cached = repo.lfs(["locks", "--cached"]).ok();
    assert_eq!(cached.stdout(), live.stdout(), "{cached}");
    let cached_verify = repo.lfs(["locks", "--cached", "--verify", "--json"]).ok();
    assert_eq!(cached_verify.stdout(), live_verify.stdout());
    cached_verify.has("theirs.dat");
}

/// `locks --cached` can't be combined with `--limit`, a filter, or
/// `--local`.
#[test]
fn cached_locks_with_other_options() {
    let t = Test::new();
    let repo = t.init("cached-locks-options");
    for (args, other) in [
        (&["--limit", "1"][..], "--limit"),
        (&["--id", "1"], "filters"),
        (&["--path", "a.dat"], "filters"),
        (&["--local"], "--local"),
    ] {
        let run = repo.lfs(["locks", "--cached"].iter().chain(args));
        assert_eq!(run.code(), Some(2), "{run}");
        run.has(&format!("--cached option can't be combined with {other}"));
    }
}

/// `locks --verify` can't be combined with `--local` or a filter.
#[test]
fn verify_locks_with_other_options() {
    let t = Test::new();
    let repo = t.init("verify-locks-options");
    for (args, other) in [
        (&["--local"][..], "--local"),
        (&["--id", "1"], "filters"),
        (&["--path", "a.dat"], "filters"),
    ] {
        let run = repo.lfs(["locks", "--verify"].iter().chain(args));
        assert_eq!(run.code(), Some(2), "{run}");
        run.has(&format!("--verify option can't be combined with {other}"));
    }
}

/// `locks --verify` marks our locks with `O`, and indents the others by as
/// much. The server counts a path with "theirs" in it as someone else's.
#[test]
fn verify_locks_marks_our_locks() {
    let t = Test::new();
    let name = "verify-locks-ours";
    let repo = files_setup(&t, name, name, &["a.dat", "theirs.dat"]);
    lock(&t, &repo, name, "a.dat");
    lock(&t, &repo, name, "theirs.dat");

    let run = repo.lfs(["locks", "--verify"]).ok();
    assert_lines(&run, 2);
    let stdout = run.stdout();
    assert!(stdout.lines().any(|l| l.starts_with("O a.dat")), "{run}");
    assert!(
        stdout.lines().any(|l| l.starts_with("  theirs.dat")),
        "{run}"
    );
}

/// `locks --verify` replaces the local records with our locks on the
/// server: it adds one taken in another clone, drops one that's gone, and
/// leaves out other people's.
#[test]
fn verify_locks_refreshes_the_local_records() {
    let t = Test::new();
    let name = "verify-locks-refresh";
    let files = ["gone.dat", "mine.dat", "theirs.dat"];
    let repo = files_setup(&t, name, name, &files);
    let other = t.clone(name, "verify-locks-refresh-other");
    lock(&t, &repo, name, "gone.dat");
    other.lfs(["unlock", "gone.dat"]).ok();
    lock(&t, &other, name, "mine.dat");
    lock(&t, &other, name, "theirs.dat");

    let local = repo.lfs(["locks", "--local"]).ok().has("gone.dat");
    assert_lines(&local, 1);
    assert_lines(&repo.lfs(["locks", "--verify"]).ok(), 2);
    let local = repo.lfs(["locks", "--local"]).ok().has("mine.dat");
    assert_lines(&local, 1);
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

/// A clone of `name` whose LFS URL is the pure SSH server, with `count`
/// locks on `lock-<n>.dat` written into the server's lock store, in
/// `lfstest-git-lfs-transfer`'s format.
fn ssh_locks_setup<'a>(t: &'a Test, name: &str, count: usize) -> Repo<'a> {
    t.pure_ssh();
    t.remote_with_file(name, "f.dat");
    let repo = t.clone(name, name);
    repo.git(["config", "lfs.url", &t.ssh_remote(name)]).ok();
    let locks = t.remote_dir(name).join("lfs/locks");
    std::fs::create_dir_all(&locks).unwrap();
    for n in 0..count {
        let path = format!("lock-{n}.dat");
        std::fs::write(
            locks.join(oid(format!("v1:{path}"))),
            format!("v1:1:{path}"),
        )
        .unwrap();
    }
    repo
}

/// Over pure SSH, `locks` follows the server's cursor past its page of 100
/// locks, with and without `--verify`, and `--limit` stops it early.
#[test]
fn locks_over_pure_ssh_follow_the_cursor() {
    let t = Test::new();
    let repo = ssh_locks_setup(&t, "locks-ssh-pages", 105);

    assert_lines(&repo.lfs(["locks"]).ok(), 105);
    let run = repo.lfs(["locks", "--verify"]).ok();
    assert_lines(&run, 105);
    assert_eq!(run.count("O lock-"), 105, "{run}");
    assert_lines(&repo.lfs(["locks", "--limit", "3"]).ok(), 3);
    assert_lines(&repo.lfs(["locks", "--verify", "--limit", "3"]).ok(), 3);
}

/// Over pure SSH, `locks --id` and `locks --path` find one lock, and a
/// path without a lock, which the server answers with 404, lists nothing.
/// The server ignores `id`, as scutiger's does, so upstream lists every
/// lock, as NOTES.md records.
#[test]
fn locks_over_pure_ssh_by_id_and_path() {
    let t = Test::new();
    let repo = ssh_locks_setup(&t, "locks-ssh-filters", 3);
    let id = oid("v1:lock-1.dat");

    let run = repo.lfs(["locks", "--id", &id]).ok();
    assert_lines(&run, 1);
    run.has("lock-1.dat");
    let run = repo.lfs(["locks", "--path", "lock-2.dat"]).ok();
    assert_lines(&run, 1);
    run.has("lock-2.dat");
    assert_eq!(repo.lfs(["locks", "--path", "f.dat"]).ok().stdout(), "");
}

/// Over pure SSH, locking a locked file fails with the server's message,
/// in upstream's words.
#[test]
fn lock_over_pure_ssh_conflict() {
    let t = Test::new();
    let repo = ssh_locks_setup(&t, "lock-ssh-conflict", 0);
    repo.lfs(["lock", "f.dat"]).ok();
    let run = repo.lfs(["lock", "f.dat"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("Locking f.dat failed: server unable to create lock: conflict");
}

/// When the local lock cache can't be read, `track --lockable` asks the
/// server which locks are ours, following its cursor: a file whose lock is
/// past the first page stays writable, and the others become read-only.
/// Upstream's cache is another file, as NOTES.md records, so it doesn't
/// take this path.
#[test]
fn track_lockable_finds_held_locks_past_the_first_page() {
    let t = Test::new();
    let repo = ssh_locks_setup(&t, "track-lockable-ssh-pages", 105);
    // The server lists locks in ID order, 100 to a page.
    let last = (0..105)
        .map(|n| format!("lock-{n}.dat"))
        .max_by_key(|path| oid(format!("v1:{path}")))
        .unwrap();
    repo.write(&last, "locked\n");
    repo.write("free.dat", "free\n");
    repo.git(["add", &last, "free.dat"]).ok();
    repo.git(["commit", "-m", "add files"]).ok();
    repo.write(".git/lfs/cache/locks.json", "{not json");

    repo.lfs(["track", "--lockable", "*.dat"]).ok();
    let readonly = |path: &str| {
        let meta = std::fs::metadata(repo.path().join(path)).unwrap();
        meta.permissions().readonly()
    };
    assert!(!readonly(&last), "{last} is read-only");
    assert!(readonly("free.dat"), "free.dat is writable");
}

/// An `http.extraHeader` whose name can't be sent fails the request, as in
/// upstream, instead of being left out.
#[test]
fn locks_with_an_extra_header_that_cannot_be_sent() {
    let t = Test::new();
    let name = "locks-bad-extra-header";
    let repo = files_setup(&t, name, name, &["a.dat"]);
    repo.lfs(["locks"]).ok();
    repo.git(["config", "http.extraHeader", "Bad Name: v"]).ok();
    repo.lfs(["locks"]).fails().has("header");
}

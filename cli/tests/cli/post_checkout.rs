//! `t-post-checkout.sh`.

use crate::harness::{Commit, Repo, Test};

/// The history both tests push, with the lockable files under `dir`:
/// `file1` to `file5` lockable, the `.big` files not, and `branch2` off
/// `main`.
fn history(dir: &str) -> Vec<Commit> {
    let f = |n: u32| format!("{dir}file{n}.dat");
    vec![
        Commit::new()
            .days_ago(10)
            .file(&f(1), "file 1 creation")
            .file(&f(2), "file 2 creation"),
        Commit::new()
            .days_ago(7)
            .file(&f(1), "file 1 updated commit 2")
            .file("file3.big", "file 3 creation")
            .file("file4.big", "file 4 creation")
            .tag("atag"),
        Commit::new()
            .days_ago(5)
            .file(&f(2), "file 2 updated commit 3"),
        Commit::new()
            .days_ago(3)
            .new_branch("branch2")
            .file(&f(5), "file 5 creation in branch2")
            .file("file6.big", "file 6 creation in branch2"),
        Commit::new()
            .days_ago(1)
            .file(&f(2), "file 2 updated in branch2")
            .file("file3.big", "file 3 updated in branch2"),
    ]
}

/// Push [`history`] to the remote repository `name` with `pattern`
/// lockable, and clone it again.
pub(crate) fn pushed<'a>(t: &'a Test, name: &str, pattern: &str, dir: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "--lockable", pattern]).ok();
    repo.lfs(["track", "*.big"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add git attributes"]).ok();
    // So the commits can write over the files.
    repo.git(["config", "lfs.setlockablereadonly", "false"])
        .ok();
    repo.add_commits(&history(dir));
    repo.git(["push", "-u", "origin", "main", "branch2"]).ok();

    std::fs::remove_dir_all(repo.path()).unwrap();
    t.clone(name, name)
}

/// Check that `paths` are read-only.
#[track_caller]
fn refute_writeable(repo: &Repo, paths: &[&str]) {
    for path in paths {
        repo.refute_writeable(path);
    }
}

/// Check that `paths` are writeable.
#[track_caller]
fn assert_writeable(repo: &Repo, paths: &[&str]) {
    for path in paths {
        repo.assert_writeable(path);
    }
}

/// Check the clone of [`history`] on `main` and after checking out
/// `branch2`.
#[track_caller]
fn assert_checkouts(repo: &Repo, dir: &str) {
    let f = |n: u32| format!("{dir}file{n}.dat");
    let (f1, f2, f5) = (f(1), f(2), f(5));

    assert_eq!(repo.read(&f1), "file 1 updated commit 2");
    assert_eq!(repo.read(&f2), "file 2 updated commit 3");
    assert_eq!(repo.read("file3.big"), "file 3 creation");
    assert_eq!(repo.read("file4.big"), "file 4 creation");
    assert!(!repo.path().join(&f5).exists());
    assert!(!repo.path().join("file6.big").exists());
    // The hook made the lockable files read-only.
    refute_writeable(repo, &[&f1, &f2]);
    assert_writeable(repo, &["file3.big", "file4.big"]);

    repo.git(["checkout", "branch2"]).ok();
    assert!(repo.path().join(&f5).exists());
    assert!(repo.path().join("file6.big").exists());
    refute_writeable(repo, &[&f1, &f2, &f5]);
    assert_writeable(repo, &["file3.big", "file4.big", "file6.big"]);
    // Read-only files were still updated.
    assert_eq!(repo.read(&f2), "file 2 updated in branch2");
    assert_eq!(repo.read("file3.big"), "file 3 updated in branch2");
}

/// Remove the `.dat` files and check the lockable ones out again.
fn restore(repo: &Repo) {
    for entry in std::fs::read_dir(repo.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "dat") {
            std::fs::remove_file(path).unwrap();
        }
    }
    repo.git(["checkout", "file1.dat", "file2.dat", "file5.dat"])
        .ok();
}

#[test]
fn post_checkout() {
    let t = Test::new();
    let name = "post-checkout";
    let repo = pushed(&t, name, "*.dat", "");
    repo.write("untracked.dat", "");

    assert_checkouts(&repo, "");
    repo.assert_writeable("untracked.dat");

    // Without a diff, the hook looks at every file.
    restore(&repo);
    assert_eq!(repo.read("file1.dat"), "file 1 updated commit 2");
    assert_eq!(repo.read("file2.dat"), "file 2 updated in branch2");
    assert_eq!(repo.read("file5.dat"), "file 5 creation in branch2");
    refute_writeable(&repo, &["file1.dat", "file2.dat", "file5.dat"]);

    // Locked files stay writeable.
    repo.lfs(["lock", "file1.dat"]).ok();
    repo.lfs(["lock", "file2.dat"]).ok();
    assert_writeable(&repo, &["file1.dat", "file2.dat"]);
    restore(&repo);
    assert_writeable(&repo, &["file1.dat", "file2.dat"]);
    repo.refute_writeable("file5.dat");
}

#[test]
fn post_checkout_with_subdirectories() {
    let t = Test::new();
    let name = "post-checkout-subdirectories";
    let repo = pushed(&t, name, "bin/*.dat", "bin/");

    assert_checkouts(&repo, "bin/");
}

/// Upstream's issue 6120: an invalid pattern is reported, not a panic.
#[test]
fn post_checkout_with_an_invalid_attribute_pattern() {
    let t = Test::new();
    let repo = t.init("post-checkout-invalid-attribute-pattern");

    for (pattern, error) in [
        (
            "file[[:space:]]with[[:space]]incomplete_class",
            "unclosed character class",
        ),
        (
            "file[[:space:]]with[[:invalid:]]class",
            "wildmatch: unknown class",
        ),
    ] {
        repo.write(".gitattributes", format!("{pattern} lockable\n"));
        let zero = "0".repeat(40);
        let run = repo
            .lfs_command()
            .args(["post-checkout", &zero, &zero, "1"])
            .env("GIT_TRACE", "1")
            .merged()
            .run()
            .ok()
            .has("/.gitattributes: invalid attribute pattern")
            .has(&format!("invalid attribute pattern \"{pattern}\": {error}"))
            .lacks("panic");
        assert!(
            run.output().contains("Error parsing attributes from "),
            "{run}"
        );
    }
}

/// A pattern with a backslash that escapes nothing, which upstream reads as
/// a slash, is valid. An invalid pattern in `info/attributes` is reported
/// for that file.
#[test]
fn post_checkout_with_backslashes_and_info_attributes() {
    let t = Test::new();
    let repo = t.init("post-checkout-backslash-pattern");
    let post_checkout = || {
        let zero = "0".repeat(40);
        repo.lfs_command()
            .args(["post-checkout", &zero, &zero, "1"])
            .env("GIT_TRACE", "1")
            .merged()
            .run()
            .ok()
    };

    repo.write(".gitattributes", "trailing\\ lockable\nx[a\\ lockable\n");
    post_checkout().lacks("invalid attribute pattern");

    let pattern = "a[[:space]]";
    repo.write(".git/info/attributes", format!("{pattern} lockable\n"));
    post_checkout()
        .has("/info/attributes: invalid attribute pattern")
        .has(&format!(
            "invalid attribute pattern \"{pattern}\": unclosed character class"
        ));
}

/// When the lockable files can't be checked, `git checkout` still succeeds.
/// Ours warns. Upstream reads the attributes another way and has nothing to
/// warn about here.
#[cfg(unix)]
#[test]
fn post_checkout_warns_when_the_check_fails() {
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = pushed(&t, "post-checkout-warns", "*.dat", "");
    // An attributes file that can't be read.
    repo.write("sub/.gitattributes", "*.bin lockable\n");
    let attrs = repo.path().join("sub/.gitattributes");
    std::fs::set_permissions(&attrs, std::fs::Permissions::from_mode(0o000)).unwrap();

    let run = repo
        .command("git")
        .args(["checkout", "branch2"])
        .merged()
        .run();
    std::fs::set_permissions(&attrs, std::fs::Permissions::from_mode(0o644)).unwrap();
    run.ok();
}

/// A hook run with the wrong number of arguments says so on stdout and exits 1,
/// like upstream. `post-commit` ignores its arguments.
#[test]
fn hooks_not_run_by_git_exit_1() {
    let t = Test::new();
    let repo = t.init("hooks-not-run-by-git");
    for (args, hook) in [
        (&["post-checkout"][..], "post-checkout"),
        (&["post-merge", "a", "b"], "post-merge"),
        (&["pre-push"], "pre-push"),
    ] {
        let run = repo.lfs(args);
        assert_eq!(run.code(), Some(1), "{run}");
        assert_eq!(
            run.stdout(),
            format!(
                "This should be run through Git's {hook} hook.  \
                 Run `git lfs update` to install it.\n"
            ),
        );
    }
    repo.lfs(["post-commit", "extra"]).ok();
}

/// Like upstream, a branch checkout only checks the files that differ between
/// the two commits. A lockable file made writable by hand, which is the same on
/// both, stays writable.
#[test]
fn post_checkout_only_checks_changed_files() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    let repo = t.remote_and_clone("post-checkout-changed-only");
    repo.lfs(["track", "--lockable", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.git(["checkout", "-b", "other"]).ok();
    repo.write("b.dat", "b\n");
    repo.git(["add", "b.dat"]).ok();
    repo.git(["commit", "-m", "add b.dat"]).ok();
    repo.git(["checkout", "main"]).ok();

    let a = repo.path().join("a.dat");
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o644)).unwrap();
    repo.git(["checkout", "other"]).ok();

    repo.assert_writeable("a.dat");
    repo.refute_writeable("b.dat");
}

/// Upstream's record of the user's locks, `lockcache.db`, as upstream 3.8.1
/// writes it with no locks in it.
const UPSTREAM_EMPTY_LOCK_CACHE: &[u8] = &[
    0x03, 0x04, 0x00, 0x08, 0x0d, 0x7f, 0x04, 0x01, 0x02, 0xff, 0x80, 0x00, 0x01, 0x0c, 0x01, 0x10,
    0x00, 0x00, 0x04, 0xff, 0x80, 0x00, 0x00,
];

/// A clone of [`history`] whose user holds the lock on `file1.dat`, with
/// upstream's record of the user's locks in place of ours. It's stale: it
/// lists no locks.
fn switched_from_upstream<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = pushed(t, name, "*.dat", "");
    repo.lfs(["lock", "file1.dat"]).ok();
    let lfs = repo.path().join(".git/lfs");
    let _ = std::fs::remove_file(lfs.join("cache/locks.json"));
    std::fs::write(lfs.join("lockcache.db"), UPSTREAM_EMPTY_LOCK_CACHE).unwrap();
    repo
}

/// After a switch from upstream, the hook gets the user's locks from the
/// server, so a file they hold the lock on stays writable. Upstream's
/// record is deleted, and `git lfs locks --local` lists the lock.
#[test]
fn post_checkout_after_switching_from_upstream() {
    let t = Test::new();
    let repo = switched_from_upstream(&t, "post-checkout-from-upstream");

    for file in ["file1.dat", "file2.dat"] {
        std::fs::remove_file(repo.path().join(file)).unwrap();
    }
    repo.git(["checkout", "file1.dat", "file2.dat"]).ok();
    repo.assert_writeable("file1.dat");
    repo.refute_writeable("file2.dat");
    assert!(!repo.path().join(".git/lfs/lockcache.db").exists());
    let run = repo.lfs(["locks", "--local"]).ok();
    assert_eq!(run.count("file1.dat"), 1, "{run}");
}

/// When the server can't be reached, upstream's record is kept for a later
/// try, the hook warns, and the checkout succeeds. `git lfs locks --verify`
/// then replaces it, once the server is back.
#[test]
fn post_checkout_after_switching_from_upstream_with_the_server_down() {
    let t = Test::new();
    let repo = switched_from_upstream(&t, "post-checkout-from-upstream-down");
    // A port that was free a moment ago.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    repo.git(["config", "lfs.url", &format!("http://127.0.0.1:{port}/")])
        .ok();

    std::fs::remove_file(repo.path().join("file1.dat")).unwrap();
    let run = repo.git(["checkout", "file1.dat"]).ok();
    run.has("warning: can't get your locks from the server to replace ")
        .has("hint: until then, files you hold locks on may be read-only. Run");
    repo.refute_writeable("file1.dat");
    let upstream_cache = repo.path().join(".git/lfs/lockcache.db");
    assert!(upstream_cache.exists());

    repo.git(["config", "--unset", "lfs.url"]).ok();
    repo.lfs(["locks", "--verify"]).ok();
    assert!(!upstream_cache.exists());
    std::fs::remove_file(repo.path().join("file1.dat")).unwrap();
    repo.git(["checkout", "file1.dat"]).ok().lacks("warning:");
    repo.assert_writeable("file1.dat");
}

/// A lockable file whose name isn't UTF-8 is made read-only by a checkout,
/// as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn post_checkout_a_file_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = t.init("post-checkout-not-utf8");
    repo.lfs(["track", "--lockable", "*.bin"]).ok();
    repo.commit_all("lockable *.bin");
    let name = OsStr::from_bytes(b"\xffa.bin");
    repo.git(["checkout", "-q", "-b", "other"]).ok();
    std::fs::write(repo.path().join(name), "a\n").unwrap();
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add a file"]).ok();
    repo.git(["checkout", "-q", "main"]).ok();
    repo.git(["checkout", "-q", "other"]).ok();
    repo.refute_writeable(name);
}

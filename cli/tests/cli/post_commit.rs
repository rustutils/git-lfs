//! `t-post-commit.sh`.

use crate::harness::{Repo, Test};

/// Track `*.dat` as lockable and `*.big` as not, and commit that.
fn track_lockable(repo: &Repo) {
    repo.lfs(["track", "--lockable", "*.dat"]).ok();
    repo.lfs(["track", "*.big"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add git attributes"]).ok();
}

/// Write the four files, and stage the `.dat` ones.
fn write_files(repo: &Repo) {
    repo.write("pcfile1.dat", "Come with me\n");
    repo.write("pcfile2.dat", "and you'll be\n");
    repo.write("pcfile3.big", "in a world\n");
    repo.write("pcfile4.big", "of pure imagination\n");
    repo.git(["add", "pcfile1.dat", "pcfile2.dat"]).ok();
}

#[test]
fn post_commit() {
    let t = Test::new();
    let repo = t.remote_and_clone("post-commit");
    track_lockable(&repo);
    write_files(&repo);

    repo.git(["commit", "-m", "Committed large files"]).ok();

    // Lockable files are read-only, as they aren't locked.
    repo.refute_writeable("pcfile1.dat");
    repo.refute_writeable("pcfile2.dat");
    repo.assert_writeable("pcfile3.big");
    repo.assert_writeable("pcfile4.big");

    repo.git(["push", "-u", "origin", "main"]).ok();
    repo.lfs(["lock", "pcfile1.dat"]).ok();
    repo.lfs(["lock", "pcfile2.dat"]).ok();
    repo.write("pcfile1.dat", "Take a look\n");
    repo.write("pcfile2.dat", "and you'll see\n");
    repo.git(["add", "pcfile1.dat", "pcfile2.dat"]).ok();
    repo.git(["commit", "-m", "Updated"]).ok();

    // Locked files stay writeable.
    repo.assert_writeable("pcfile1.dat");
    repo.assert_writeable("pcfile2.dat");
}

/// A lockable file that isn't an LFS file.
#[test]
fn post_commit_locked_file_outside_of_lfs() {
    let t = Test::new();
    let repo = t.remote_and_clone("post-commit-external");
    repo.lfs(["install"]).ok();
    // Two commits: the hook compares with HEAD, which the first doesn't
    // have.
    repo.write(".gitattributes", "*.dat lockable\n");
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    repo.write("a.dat", "hello\n");
    repo.git(["add", "a.dat"]).ok();
    repo.assert_writeable("a.dat");
    repo.git(["commit", "-m", "add a.dat"]).ok();

    repo.refute_writeable("a.dat");
}

/// Ours doesn't trace `filepathfilter:` lines, which the shell checks.
/// So the submodule also has a file the hook would make read-only.
#[test]
fn post_commit_does_not_enter_submodules() {
    let t = Test::new();
    let repo = t.remote_and_clone("post-commit-submodules");
    track_lockable(&repo);
    let sub = t.init("post-commit-submodules/submodule");
    sub.write("foo", "abc\n");
    sub.write("foo.dat", "abc\n");
    sub.git(["add", "foo", "foo.dat"]).ok();
    sub.git(["commit", "-m", "foo"]).ok();
    repo.git(["submodule", "add", "./submodule", "submodule"])
        .ok();
    repo.git(["commit", "-m", "Add submodule"]).ok();
    write_files(&repo);

    repo.command("git")
        .args(["commit", "-m", "Committed large files"])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok()
        .lacks("submodule/foo");

    repo.refute_writeable("pcfile1.dat");
    repo.assert_writeable("submodule/foo.dat");
}

/// Like upstream, the hook only checks the files the commit changed. A lockable
/// file made writable by hand, which the commit doesn't touch, stays writable.
#[test]
fn post_commit_only_checks_changed_files() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    let repo = t.remote_and_clone("post-commit-changed-only");
    track_lockable(&repo);
    repo.write("a.dat", "a\n");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.refute_writeable("a.dat");

    let a = repo.path().join("a.dat");
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o644)).unwrap();
    repo.write("b.dat", "b\n");
    repo.git(["add", "b.dat"]).ok();
    repo.git(["commit", "-m", "add b.dat"]).ok();

    repo.assert_writeable("a.dat");
    repo.refute_writeable("b.dat");
}

/// The remote `name` with lockable `a.dat` and `b.dat` committed and
/// pushed, in a clone.
fn two_lockable_files<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    track_lockable(&repo);
    repo.write("a.dat", "a\n");
    repo.write("b.dat", "b\n");
    repo.git(["add", "a.dat", "b.dat"]).ok();
    repo.git(["commit", "-m", "add files"]).ok();
    repo.git(["push", "-u", "origin", "main"]).ok();
    repo
}

fn make_writeable(repo: &Repo, path: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = repo.path().join(path);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

/// The hook takes our locks from the local records, without asking the
/// server: a lock the server no longer has still counts, and one taken in
/// another clone doesn't.
#[test]
fn post_commit_uses_the_local_lock_records() {
    let t = Test::new();
    let name = "post-commit-lock-records";
    let repo = two_lockable_files(&t, name);
    repo.lfs(["lock", "a.dat"]).ok();
    let other = t.clone(name, "post-commit-lock-records-other");
    other.lfs(["unlock", "--force", "a.dat"]).ok();
    other.lfs(["lock", "b.dat"]).ok();
    assert_eq!(t.server().locked_paths(name), ["b.dat"]);

    make_writeable(&repo, "b.dat");
    repo.write("a.dat", "a again\n");
    repo.write("b.dat", "b again\n");
    repo.git(["add", "a.dat", "b.dat"]).ok();
    repo.git(["commit", "-m", "change files"]).ok();

    repo.assert_writeable("a.dat");
    repo.refute_writeable("b.dat");
}

/// When the local lock records can't be read, the hook asks the server
/// which locks are ours, and an empty `next_cursor` ends the list.
#[test]
fn post_commit_asks_the_server_when_the_lock_records_are_damaged() {
    let t = Test::new();
    let name = "post-commit-verify-empty-cursor";
    let repo = two_lockable_files(&t, name);
    repo.lfs(["lock", "a.dat"]).ok();
    make_writeable(&repo, "b.dat");
    repo.write(".git/lfs/cache/locks.json", "{not json");

    // The last commit added both files. A hook that keeps asking for the
    // next page is stopped after a while, with b.dat still writeable.
    let b = repo.path().join("b.dat");
    let started = std::time::Instant::now();
    repo.lfs_command()
        .args(["post-commit"])
        .interrupt_when(move || {
            let read_only = std::fs::metadata(&b).unwrap().permissions().readonly();
            read_only || started.elapsed() > std::time::Duration::from_secs(20)
        })
        .run();

    repo.assert_writeable("a.dat");
    repo.refute_writeable("b.dat");
}

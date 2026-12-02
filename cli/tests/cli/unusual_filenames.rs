//! `t-unusual-filenames.sh`.

use crate::harness::Test;

/// A file whose name starts with a dash isn't taken for a flag.
///
/// The shell test writes an unset variable to the file, so it holds just a
/// newline.
#[test]
fn push_unusually_named_files() {
    let t = Test::new();
    let name = "unusual-filenames";
    t.remote(name);
    let repo = t.clone(name, "repo");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("-dash.dat", "\n");
    repo.git(["add", "--", ".gitattributes", "-dash.dat"]).ok();
    repo.git(["commit", "-m", "add files"]).ok();

    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 1 B");
}

/// Not from the shell suite. A file whose name isn't UTF-8, here Latin-1,
/// doesn't stop the commands that scan the repository.
#[cfg(target_os = "linux")]
#[test]
fn file_name_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let name = "unusual-filenames-latin1";
    t.remote(name);
    let repo = t.clone(name, "repo-latin1");
    repo.lfs(["track", "*.dat"]).ok();
    let file = OsStr::from_bytes(b"caf\xe9.dat");
    std::fs::write(repo.path().join(file), "coffee\n").unwrap();
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add files"]).ok();

    repo.lfs(["ls-files"]).ok().has(".dat");
    repo.lfs(["status"]).ok();
    repo.lfs(["fsck"]).ok();
    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 7 B");
    repo.lfs(["prune"]).ok();

    let other = t.clone(name, "other-latin1");
    other.lfs(["fetch", "--all"]).ok();
    other.lfs(["pull"]).ok();
    other.lfs(["checkout"]).ok();
    assert_eq!(std::fs::read(other.path().join(file)).unwrap(), b"coffee\n");
}

//! `t-tempfile.sh`.

use std::time::{Duration, UNIX_EPOCH};

use crate::harness::Test;

/// Any command cleans up temporary files older than an hour, but leaves
/// directories and newer files.
#[test]
fn cleans_only_temp_files_and_directories_older_than_an_hour() {
    let t = Test::new();
    let repo = t.init("tempfile");
    repo.lfs(["track", "*.bin"]).ok();
    repo.write("abc.bin", "foo\n");
    repo.git(["add", "abc.bin"]).ok();
    repo.git(["commit", "-m", "Add abc.bin"]).ok();

    let tmp = ".git/lfs/tmp";
    repo.write(&format!("{tmp}/to-preserve"), "");
    repo.write(&format!("{tmp}/dir-to-preserve/file"), "");
    repo.write(&format!("{tmp}/to-destroy"), "");
    // 2001-09-17 00:00 UTC, as in the shell test.
    let past = UNIX_EPOCH + Duration::from_secs(1_000_684_800);
    for old in ["to-destroy", "dir-to-preserve/file"] {
        repo.set_mtime(&format!("{tmp}/{old}"), past);
    }

    repo.lfs(["ls-files"]).ok();

    let dir = repo.path().join(tmp);
    assert!(dir.join("to-preserve").is_file());
    assert!(dir.join("dir-to-preserve/file").is_file());
    assert!(!dir.join("to-destroy").exists());
}

/// With `GIT_TRACE`, a command says which temporary files it removes, as
/// upstream does: an old one, and one for an object that's already stored,
/// whatever its age.
#[test]
fn traces_the_temp_files_it_removes() {
    let t = Test::new();
    let repo = t.init("tempfile-trace");
    repo.lfs(["track", "*.bin"]).ok();
    repo.write("abc.bin", "foo\n");
    repo.git(["add", "abc.bin"]).ok();

    let tmp = ".git/lfs/tmp";
    let stored = format!("{}-123", crate::harness::oid("foo\n"));
    for name in ["to-preserve", "to-destroy", &stored] {
        repo.write(&format!("{tmp}/{name}"), "");
    }
    let past = UNIX_EPOCH + Duration::from_secs(1_000_684_800);
    repo.set_mtime(&format!("{tmp}/to-destroy"), past);

    let run = repo
        .lfs_command()
        .args(["env"])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok();

    let dir = repo.path().join(tmp);
    assert!(dir.join("to-preserve").is_file());
    assert!(!dir.join("to-destroy").exists());
    assert!(!dir.join(&stored).exists());
    // The trace has the path Git reports, with symlinks such as macOS's
    // /var resolved.
    let traced = dir.canonicalize().unwrap();
    let removed = |what: &str, name: &str| {
        let path = traced.join(name);
        format!("Removing {what} tmp object file: {}", path.display())
    };
    assert_eq!(run.count(&removed("existing", &stored)), 1, "{run}");
    assert_eq!(run.count(&removed("old", "to-destroy")), 1, "{run}");
    assert_eq!(run.count("tmp object file"), 2, "{run}");
}

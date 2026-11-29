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

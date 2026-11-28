//! `t-tempfile.sh`.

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
    for old in ["to-destroy", "dir-to-preserve/file"] {
        repo.command("touch")
            .args(["-t", "200109170000.00", &format!("{tmp}/{old}")])
            .env("TZ", "UTC")
            .run()
            .ok();
    }

    repo.lfs(["ls-files"]).ok();

    let dir = repo.path().join(tmp);
    assert!(dir.join("to-preserve").is_file());
    assert!(dir.join("dir-to-preserve/file").is_file());
    assert!(!dir.join("to-destroy").exists());
}

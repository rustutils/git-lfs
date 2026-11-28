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

//! `t-mergetool.sh`.

use crate::harness::Test;

/// The merge tool gets each side's contents, not pointers.
#[test]
fn mergetool_works_with_large_files() {
    let t = Test::new();
    let repo = t.init("mergetool-works-with-large-files");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("conflict.dat", "base");
    repo.git(["add", ".gitattributes", "conflict.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.git(["checkout", "-b", "conflict"]).ok();
    repo.write("conflict.dat", "b");
    repo.git(["add", "conflict.dat"]).ok();
    repo.git(["commit", "-m", "conflict.dat: b"]).ok();
    repo.git(["checkout", "main"]).ok();
    repo.write("conflict.dat", "a");
    repo.git(["add", "conflict.dat"]).ok();
    repo.git(["commit", "-m", "conflict.dat: a"]).ok();
    repo.git(["merge", "conflict"]).fails();
    repo.git([
        "config",
        "mergetool.inspect.cmd",
        r#"for i in BASE LOCAL REMOTE; do echo "\$$i=$(eval "cat \"\$$i\"")"; done; exit 1"#,
    ])
    .ok();
    repo.git(["config", "mergetool.inspect.trustExitCode", "true"])
        .ok();

    repo.command("git")
        .args([
            "mergetool",
            "--no-prompt",
            "--tool=inspect",
            "--",
            "conflict.dat",
        ])
        .stdin("y\n".repeat(10))
        .merged()
        .run()
        .has("$BASE=base")
        .has("$LOCAL=a")
        .has("$REMOTE=b");
}

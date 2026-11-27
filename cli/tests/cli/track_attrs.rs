//! `t-track-attrs.sh`.

use crate::harness::Test;

/// The file is aged before it's added, so Git trusts its cached stat and
/// only sees a change if `track` touches it. The shell sleeps a second
/// instead.
#[test]
fn track_no_modify_attrs() {
    let t = Test::new();
    let repo = t.init("track-no-modify-attrs");
    repo.write("a.dat", "contents\n");
    repo.command("touch")
        .args(["-d", "10 seconds ago", "a.dat"])
        .run()
        .ok();
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.write(
        ".gitattributes",
        "*.dat filter=lfs diff=lfs merge=lfs -text\n",
    );
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "asdf"]).ok();
    assert_eq!(repo.git(["status", "--porcelain"]).ok().stdout(), "");

    repo.lfs(["track", "--no-modify-attrs", "*.dat"]).ok();

    assert_eq!(
        repo.git(["status", "--porcelain"]).ok().stdout(),
        " M a.dat\n"
    );
}

#[test]
fn track_dry_run() {
    let t = Test::new();
    let repo = t.init("track-dry-run");

    repo.lfs(["track", "--dry-run", "*.dat"]).ok();

    repo.write("a.dat", "contents\n");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.refute_pointer("main", "a.dat");
}

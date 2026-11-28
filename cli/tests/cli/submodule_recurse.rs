//! `t-submodule-recurse.sh`.

use crate::harness::Test;

/// Checking out a branch that moves an LFS submodule works with and without
/// `submodule.recurse`, and leaves no crash log behind.
#[test]
fn submodule_with_submodule_recurse_true() {
    let t = Test::new();
    let name = "submodule-recurse-test-repo";
    let subname = "submodule-recurse-test-submodule";
    t.remote(name);
    t.remote(subname);

    let sub = t.clone(subname, "submodule");
    sub.lfs(["track", "*.dat"]).ok().has("Tracking \"*.dat\"");
    sub.write("file.dat", "foo\n");
    sub.git(["add", ".gitattributes", "file.dat"]).ok();
    sub.git(["commit", "-a", "-m", "add file"]).ok();
    sub.git(["push", "origin", "main"]).ok();
    let subcommit1 = sub.rev_parse("HEAD");
    sub.write("file.dat", "bar\n");
    sub.git(["add", "file.dat"]).ok();
    sub.git(["commit", "-a", "-m", "update file"]).ok();
    sub.git(["push", "origin", "main"]).ok();
    let subcommit2 = sub.rev_parse("HEAD");

    let repo = t.clone(name, "repo");
    repo.git(["submodule", "add", &t.remote_url(subname), "submodule"])
        .ok();
    repo.git(["submodule", "update", "--init", "--recursive"])
        .ok();
    repo.git(["-C", "submodule", "reset", "--hard", &subcommit1])
        .ok();
    repo.git(["add", ".gitmodules", "submodule"]).ok();
    repo.git(["commit", "-m", "add submodule"]).ok();
    repo.git(["push", "origin", "main"]).ok();
    repo.git(["checkout", "-b", "feature"]).ok();
    repo.git(["-C", "submodule", "reset", "--hard", &subcommit2])
        .ok();
    repo.git(["add", ".gitmodules", "submodule"]).ok();
    repo.git(["commit", "-m", "update submodule"]).ok();
    repo.git(["push", "origin", "feature"]).ok();

    // Only `submodule.recurse` moves the submodule along with the checkout.
    for (dir, recurse, data) in [
        ("repo-no-recurse", false, "foo\n"),
        ("repo-recurse", true, "bar\n"),
    ] {
        let clone = t.clone(name, dir);
        if recurse {
            clone.git(["config", "submodule.recurse", "true"]).ok();
        }
        clone
            .git(["submodule", "update", "--init", "--recursive"])
            .ok();
        clone.git(["checkout", "feature"]).ok();
        assert_eq!(clone.read("submodule/file.dat"), data, "{dir}");
        for logs in ["submodule/lfs/logs", ".git/modules/submodule/lfs/logs"] {
            assert!(!clone.path().join(logs).exists(), "{dir}: {logs}");
        }
    }
}

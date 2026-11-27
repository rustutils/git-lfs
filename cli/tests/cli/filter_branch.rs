//! `t-filter-branch.sh`.

use crate::harness::{Test, oid};

/// Upstream's issue 1773: tracking files inside a tree filter.
#[test]
fn filter_branch() {
    let t = Test::new();
    let repo = t.remote_and_clone("filter-branch");
    let files = [
        ("a.dat", "contents (a)"),
        ("b.dat", "contents (b)"),
        ("c.dat", "contents (c)"),
    ];
    for (path, contents) in files {
        repo.write(path, contents);
        repo.git(["add", path]).ok();
        repo.git(["commit", "-m", &format!("add {path}")]).ok();
    }

    repo.command("git")
        .args([
            "filter-branch",
            "-f",
            "--prune-empty",
            "--tree-filter",
            "git rm --cached -r -q . && git lfs track '*.dat' && git add .",
            "--tag-name-filter",
            "cat",
            "--",
            "--all",
        ])
        .env("FILTER_BRANCH_SQUELCH_WARNING", "1")
        .run()
        .ok();

    for (path, contents) in files {
        repo.assert_pointer("main", path, &oid(contents), 12);
    }
}

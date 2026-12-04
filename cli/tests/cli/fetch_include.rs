//! `t-fetch-include.sh`.
//!
//! The shell's setup test is part of each test here.

use crate::harness::{Repo, Test, oid};

const NAME: &str = "fetch-include";
const CONTENTS: &str = "big file";

/// Push `big/a/a1.big` and `big/b/b1.big`, both [`CONTENTS`], with three
/// more files sharing other contents.
fn setup(t: &Test) {
    t.remote(NAME);
    let repo = t.clone(NAME, "repo");
    repo.lfs(["track", "*.big"]).ok();
    for path in ["big/a/a1.big", "big/b/b1.big"] {
        repo.write(path, CONTENTS);
    }
    for n in 1..=3 {
        repo.write(&format!("big/big{n}.big"), "big file 2");
    }
    repo.git(["add", ".gitattributes", "big"]).ok();
    let mut run = repo
        .git(["commit", "-m", "commit"])
        .ok()
        .has("6 files changed");
    for path in [
        ".gitattributes",
        "big/a/a1.big",
        "big/b/b1.big",
        "big/big1.big",
        "big/big2.big",
        "big/big3.big",
    ] {
        run = run.has(&format!("create mode 100644 {path}"));
    }
    repo.git(["push", "origin", "main"])
        .ok()
        .has("Uploading LFS objects: 100% (2/2), 18 B");
    t.assert_server_objects(NAME, &[&oid(CONTENTS)], &[]);
}

/// A repository in `dir` that pulled [`NAME`] without smudging.
fn pulled<'a>(t: &'a Test, dir: &str) -> Repo<'a> {
    let repo = t.init(dir);
    repo.lfs(["install", "--local", "--skip-smudge"]).ok();
    repo.git(["remote", "add", "origin", &t.remote_url(NAME)])
        .ok();
    repo.git(["pull", "origin", "main"]).ok();
    repo.refute_local_object(&oid(CONTENTS));
    repo.lfs(["ls-files"]).ok();
    repo
}

/// Fetch with `--include=include` and check the shared object arrived.
fn assert_include_fetches(include: &str) {
    let t = Test::new();
    setup(&t);
    let repo = pulled(&t, "clone");

    repo.lfs(["fetch", &format!("--include={include}")]).ok();

    repo.assert_local_object(&oid(CONTENTS), 8);
}

#[test]
fn fetch_include_first_matching_file() {
    assert_include_fetches("big/a");
}

#[test]
fn fetch_include_second_matching_file() {
    assert_include_fetches("big/b");
}

/// An invalid pattern in `-I` or `-X` fails `fetch` and `pull`, so a typo
/// isn't taken as a pattern that matches nothing. Upstream matches nothing
/// and exits 0.
#[test]
fn fetch_and_pull_invalid_pattern() {
    let t = Test::new();
    let repo = t.init("fetch-invalid-pattern");
    repo.write("a.txt", "a\n");
    repo.commit_all("a");
    for command in ["fetch", "pull"] {
        for flag in ["-I", "-X"] {
            let run = repo.lfs([command, flag, "[abc"]);
            assert_eq!(run.code(), Some(2), "{run}");
            run.has("invalid pattern \"[abc\"");
        }
    }
}

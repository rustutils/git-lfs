//! `t-submodule.sh`.
//!
//! The env test needs the first test's repositories, so they're one test
//! here. It compares all of `git lfs env`, where the shell checks the
//! endpoint and directories.

use std::path::Path;

use crate::env::{Expected, Layout};
use crate::harness::Test;

const NAME: &str = "submodule-test-repo";
const SUBMODULE: &str = "submodule-test-submodule";

#[test]
fn submodule_local_git_dir_and_env() {
    let t = Test::new();
    t.remote(NAME);
    t.remote(SUBMODULE);
    let submod = t.clone(SUBMODULE, "submod");
    submod.write("dir/README", "sub module\n");
    submod.git(["add", "dir/README"]).ok();
    submod.git(["commit", "-a", "-m", "submodule readme"]).ok();
    submod.git(["push", "origin", "main"]).ok();

    let repo = t.clone(NAME, "repo");
    repo.git(["submodule", "add", &t.remote_url(SUBMODULE), "sub"])
        .ok();
    repo.git(["submodule", "update"]).ok();
    repo.git(["add", ".gitmodules", "sub"]).ok();
    repo.git(["commit", "-m", "add submodule"]).ok();
    repo.git(["push", "origin", "main"]).ok();
    assert_eq!(repo.read("sub/dir/README"), "sub module\n");

    let endpoint = |name: &str| format!("Endpoint={} (auth=none)", t.endpoint(name));
    let git_dir = repo.path().join(".git");
    let sub = repo.path().join("sub");
    let sub_git_dir = git_dir.join("modules/sub");
    let cases: [(&Path, Layout, &str); 4] = [
        (repo.path(), Layout::Repo(Some(repo.path()), &git_dir), NAME),
        (&git_dir, Layout::Repo(None, &git_dir), NAME),
        (&sub, Layout::Repo(Some(&sub), &sub_git_dir), SUBMODULE),
        (
            &sub.join("dir"),
            Layout::Repo(Some(&sub), &sub_git_dir),
            SUBMODULE,
        ),
    ];
    for (cwd, layout, name) in cases {
        Expected::new(cwd, layout)
            .endpoint(endpoint(name))
            .check(&t);
    }
}

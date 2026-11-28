//! `t-repo-format.sh`.

use crate::harness::{Repo, Test};

/// The repository's `lfs.repositoryFormatVersion`, if set.
fn format_version(repo: &Repo) -> String {
    repo.git(["config", "--local", "lfs.repositoryFormatVersion"])
        .stdout()
        .trim()
        .to_owned()
}

/// `track` sets the format version to 0, and refuses to run on a repository
/// with a newer one. The global setting doesn't count.
#[test]
fn repository_format_version() {
    let t = Test::new();
    let repo = t.init("lfs-repo-version");
    assert_eq!(format_version(&repo), "");

    repo.lfs(["track", "*.dat"]).ok();
    assert_eq!(format_version(&repo), "0");

    repo.git(["config", "--local", "lfs.repositoryFormatVersion", "1"])
        .ok();
    repo.lfs(["track", "*.bin"])
        .fails()
        .has("Unknown repository format version: 1");

    repo.git([
        "config",
        "--local",
        "--unset",
        "lfs.repositoryFormatVersion",
    ])
    .ok();
    t.git_config_global("lfs.repositoryFormatVersion", "1");
    repo.lfs(["track", "*.bin"]).ok();
}

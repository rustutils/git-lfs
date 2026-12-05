//! `t-repo-format.sh`.

use crate::harness::{Repo, Test, git_lfs};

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

/// Each command that upstream checks the format version in refuses an
/// unknown one, with exit code 128.
#[test]
fn commands_refuse_an_unknown_repository_format_version() {
    let t = Test::new();
    let repo = t.init("lfs-repo-version-commands");
    repo.git(["config", "--local", "lfs.repositoryFormatVersion", "1"])
        .ok();
    let commands: &[&[&str]] = &[
        &["checkout"],
        &["dedup"],
        &["fetch"],
        &["fsck"],
        &["install", "--local"],
        &["ls-files"],
        &["migrate", "export", "--include=*.dat"],
        &["migrate", "import", "--include=*.dat"],
        &["migrate", "info"],
        &["pull"],
        &["status"],
        &["untrack", "*.dat"],
        &["update"],
    ];
    for args in commands {
        let run = repo.lfs_command().args(*args).null_stdin().run();
        assert_eq!(run.code(), Some(128), "{args:?}: {}", run.output());
        assert!(
            run.stdout()
                .contains("Unknown repository format version: 1"),
            "{args:?}: {}",
            run.output()
        );
    }
    for filter in ["clean", "smudge", "filter-process"] {
        let run = repo.lfs_command().args([filter]).stdin("").run();
        assert_eq!(run.code(), Some(128), "{filter}: {}", run.output());
        assert!(
            run.stdout()
                .contains("Unknown repository format version: 1"),
            "{filter}: {}",
            run.output()
        );
    }
}

/// `ls-files` and the clean filter set the format version to 0 when it's
/// unset.
#[test]
fn commands_set_repository_format_version_0() {
    let t = Test::new();
    let repo = t.init("lfs-repo-version-set");
    repo.lfs(["ls-files"]).ok();
    assert_eq!(format_version(&repo), "0");

    let repo = t.init("lfs-repo-version-clean");
    repo.lfs_command().args(["clean"]).stdin("a").run().ok();
    assert_eq!(format_version(&repo), "0");
}

/// `clone` sets the format version of the new repository to 0, and refuses
/// to go on in one that `git clone -c` gave another.
#[test]
fn clone_checks_repository_format_version() {
    let t = Test::new();
    let name = "lfs-repo-version-clone";
    t.remote(name);
    let url = t.remote_url(name);
    let run = |args: &[&str]| t.command(t.dir(), git_lfs()).args(args).run();

    run(&["clone", &url, "zero"]).ok();
    assert_eq!(format_version(&t.repo("zero")), "0");

    let failed = run(&["clone", "-c", "lfs.repositoryFormatVersion=1", &url, "one"]);
    assert_eq!(failed.code(), Some(128), "{}", failed.output());
    assert!(
        failed
            .stdout()
            .contains("Unknown repository format version: 1"),
        "{}",
        failed.output()
    );
}

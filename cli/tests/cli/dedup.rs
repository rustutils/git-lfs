//! `t-dedup.sh`.
//!
//! Each test stops early where the file system can't clone files, as the
//! shell's do. A tmpfs can't, so to run them, point `TMPDIR` at a file
//! system that can, such as Btrfs or XFS.

use crate::harness::{Repo, Run, Test};

const UNSUPPORTED: &str = "This system does not support de-duplication";

/// Run `git lfs dedup` with `args` in `repo`, or `None` where the file
/// system can't clone files.
fn dedup(repo: &Repo, args: &[&str]) -> Option<Run> {
    let run = repo.lfs_command().args(["dedup"]).args(args).merged().run();
    (!run.output().contains(UNSUPPORTED)).then_some(run)
}

/// Configure the extension `foo`.
fn configure_extension(repo: &Repo) {
    for (key, value) in [
        ("clean", "foo-clean %f"),
        ("smudge", "foo-smudge %f"),
        ("priority", "0"),
    ] {
        repo.git(["config", &format!("lfs.extension.foo.{key}"), value])
            .ok();
    }
}

fn unset_extension(repo: &Repo) {
    for key in ["clean", "smudge", "priority"] {
        repo.git(["config", "--unset", &format!("lfs.extension.foo.{key}")])
            .ok();
    }
}

const EXTENSIONS: &str = "This platform supports file de-duplication, however, Git LFS \
     extensions are configured and therefore de-duplication can not be used.";

#[test]
fn dedup_() {
    let t = Test::new();
    let repo = t.init("dedup");
    configure_extension(&repo);
    let Some(run) = dedup(&repo, &[]) else {
        return;
    };
    run.has(EXTENSIONS);
    unset_extension(&repo);

    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "test data\n");
    repo.write("b.dat", "test data 2\n");
    repo.git(["add", ".gitattributes", "a.dat", "b.dat"]).ok();
    repo.git(["commit", "-m", "first commit"]).ok();
    repo.delete_local_object(&crate::harness::oid("test data 2\n"));

    let run = dedup(&repo, &[]).unwrap().has("Success: a.dat");
    let output = run.output();
    assert!(
        output.lines().any(|l| {
            let mut words = l.split_whitespace();
            matches!(words.next(), Some("Success:" | "Skipped:")) && words.next() == Some("b.dat")
        }),
        "{run}"
    );
}

#[test]
fn dedup_test() {
    let t = Test::new();
    let repo = t.init("dedup_test");
    configure_extension(&repo);
    let Some(run) = dedup(&repo, &["--test"]) else {
        return;
    };
    run.has(EXTENSIONS);
    unset_extension(&repo);

    dedup(&repo, &["--test"])
        .unwrap()
        .has("This platform and repository support file de-duplication.");
}

#[test]
fn dedup_dirty_workdir() {
    let t = Test::new();
    let repo = t.init("dedup_dirty_workdir");
    repo.write("a.dat", "test data\n");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "first commit"]).ok();
    repo.append("a.dat", "modify\n");

    let Some(run) = dedup(&repo, &[]) else {
        return;
    };
    run.has("Working tree is dirty. Please commit or reset your change.");
}

/// `dedup` outside a repository says so and exits 128.
#[test]
fn dedup_outside_git_repository() {
    let t = Test::new();
    let outside = t.repo("outside");
    std::fs::create_dir(outside.path()).unwrap();
    let run = outside.lfs_command().args(["dedup"]).run();
    assert_eq!(run.code(), Some(128), "{run}");
    assert_eq!(run.stdout(), "Not in a Git repository.\n", "{run}");
}

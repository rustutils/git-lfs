//! `t-path.sh`.
//!
//! A `git` in the working directory must never run in place of the one on
//! `PATH`. The shell suite's third test is for Windows only.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::harness::{Test, git_lfs, helper_dir};

/// The directory of the real `git`.
fn git_dir() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .find(|dir| dir.join("git").is_file())
        .expect("no git on PATH")
}

/// A `PATH` of `dirs`, with `git-lfs` and the test helpers first.
fn path_of(dirs: &[&Path]) -> OsString {
    let git_lfs = git_lfs();
    let bins = [git_lfs.parent().unwrap(), helper_dir()];
    std::env::join_paths(bins.iter().chain(dirs)).unwrap()
}

/// Put the malicious `git` in `dir`.
fn plant_git(dir: &Path) {
    std::fs::copy(helper_dir().join("lfstest-exploitcheck"), dir.join("git")).unwrap();
}

#[test]
fn does_not_look_in_current_directory_for_git() {
    let t = Test::new();
    let repo = t.init("t-path");
    plant_git(repo.path());

    // `env` ignores errors from `git config`, so it succeeds either way.
    repo.lfs_command()
        .args(["env"])
        .env("PATH", path_of(&[]))
        .merged()
        .run()
        .ok()
        .lacks("exploit");
    assert!(!repo.path().join("exploit").exists());
}

#[test]
fn does_not_look_in_current_directory_for_git_with_credential_helper() {
    let t = Test::new();
    let name = "t-path-credentials";
    t.remote(name);
    let repo = t.clone(name, "credentials-1");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("z.dat", "abc");
    repo.git(["add", "z.dat", ".gitattributes"]).ok();
    // Commit the malicious `git`, then remove it so it doesn't run before
    // the pull below.
    plant_git(repo.path());
    repo.git(["add", "git"]).ok();
    std::fs::remove_file(repo.path().join("git")).unwrap();
    repo.git(["commit", "-m", "Add files"]).ok();
    repo.git(["push", "origin", "HEAD"]).ok();

    // Without the smudge filter, the clone runs no `git-lfs` while the
    // malicious `git` is checked out.
    t.command(t.dir(), git_lfs()).args(["uninstall"]).run().ok();
    let clone = t.clone(name, "t-path-credentials-2");
    let _ = std::fs::remove_file(clone.path().join("exploit"));
    t.command(t.dir(), git_lfs()).args(["install"]).run().ok();

    // The pull runs `git config`, then `git credential` to download z.dat.
    let run = clone
        .lfs_command()
        .args(["pull"])
        .env("PATH", path_of(&[&git_dir()]))
        .merged()
        .run();
    let run = run.lacks("exploit");
    assert!(!clone.path().join("exploit").exists(), "{run}");
    assert_eq!(clone.read("z.dat"), "abc", "{run}");
}

//! `t-attributes.sh`.
//!
//! `track` only resolves macros as it reads the attribute files, starting
//! with the deepest. So it doesn't expand a macro from the top-level file
//! in `dir/.gitattributes`, though Git does. These tests don't check that.

use crate::harness::{Repo, Test, oid};

const MACRO: &str = "[attr]lfs filter=lfs diff=lfs merge=lfs -text\n";

/// Write `contents` to `path`, commit it, and return its object ID.
fn add(repo: &Repo, path: &str, contents: &str) -> String {
    repo.write(path, contents);
    repo.git(["add", path]).ok();
    repo.git(["commit", "-m", path]).ok();
    oid(contents)
}

/// Commit the attribute files `files`.
fn commit_attributes(repo: &Repo, files: &[(&str, &str)]) {
    for (path, contents) in files {
        repo.write(path, contents);
        repo.git(["add", path]).ok();
    }
    repo.git(["commit", "-m", "initial import"]).ok();
}

/// Check that `git lfs track pattern` in `repo` says it's already
/// supported.
#[track_caller]
fn assert_already_supported(repo: &Repo, pattern: &str) {
    repo.lfs_command()
        .args(["track", pattern])
        .merged()
        .run()
        .ok()
        .has(&format!("\"{pattern}\" already supported"));
}

#[test]
fn macros() {
    let t = Test::new();
    let repo = t.remote_and_clone("attributes");
    std::fs::create_dir(repo.path().join("dir")).unwrap();
    commit_attributes(
        &repo,
        &[
            (".gitattributes", &format!("{MACRO}*.dat lfs\n")),
            (
                "dir/.gitattributes",
                "[attr]lfs2 filter=lfs diff=lfs merge=lfs -text\n*.bin lfs2\n",
            ),
        ],
    );

    let foo = add(&repo, "foo.dat", "some data");
    repo.assert_local_object(&foo, 9);

    // Git only reads macros from the top-level file.
    let bin = add(&repo, "dir/foo.bin", "other data");
    repo.refute_local_object(&bin);

    assert_already_supported(&repo, "*.dat");
    repo.at("dir")
        .lfs_command()
        .args(["track", "*.bin"])
        .merged()
        .run()
        .ok()
        .lacks("already supported");
}

/// Write `contents` to the global attributes file in `t`'s home.
fn global_attributes(t: &Test, contents: &str) {
    let dir = t.home().join(".config/git");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("attributes"), contents).unwrap();
}

#[test]
fn macros_with_home() {
    let t = Test::new();
    let repo = t.remote_and_clone("attributes-home");
    global_attributes(&t, &format!("{MACRO}*.dat lfs\n"));

    let foo = add(&repo, "foo.dat", "some data");
    repo.assert_local_object(&foo, 9);

    repo.lfs_command()
        .args(["track"])
        .merged()
        .run()
        .ok()
        .has("*.dat");
}

#[test]
fn macros_with_home_split() {
    let t = Test::new();
    let repo = t.remote_and_clone("attributes-home-split");
    global_attributes(&t, MACRO);
    commit_attributes(&repo, &[(".gitattributes", "*.dat lfs\n")]);

    let foo = add(&repo, "foo.dat", "some data");
    repo.assert_local_object(&foo, 9);

    assert_already_supported(&repo, "*.dat");
}

#[test]
fn macros_with_unspecified_flag() {
    let t = Test::new();
    let repo = t.remote_and_clone("attributes");
    std::fs::create_dir(repo.path().join("dir")).unwrap();
    commit_attributes(
        &repo,
        &[
            (".gitattributes", &format!("{MACRO}**/*.dat lfs\n")),
            ("dir/.gitattributes", "*.dat !lfs\n"),
        ],
    );

    let foo = add(&repo, "foo.dat", "some data");
    repo.assert_local_object(&foo, 9);

    let other = add(&repo, "dir/foo.dat", "other data");
    repo.refute_local_object(&other);

    assert_already_supported(&repo, "**/*.dat");
}

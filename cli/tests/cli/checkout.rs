//! `t-checkout.sh`.

use std::os::unix::fs::{PermissionsExt, symlink};

use crate::conflicts::{self, CaseSymlinks, is_symlink, remove};
use crate::harness::{Repo, Run, Test, git_lfs, oid, pointer};

const NAME: &str = "t-checkout";
const CONTENTS: &str = "something something";
const FILES: [&str; 5] = [
    "file1.dat",
    "file2.dat",
    "file3.dat",
    "folder1/nested.dat",
    "folder2/folder3/folder4/nested.dat",
];

/// The first part of the shell suite's "checkout" test, which later tests
/// use: the remote `t-checkout`, and its clone `repo` with five files of
/// the same contents committed and pushed.
fn setup(t: &Test) -> Repo<'_> {
    let repo = t.remote_and_clone(NAME);
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    // The same contents everywhere is one object.
    for file in FILES {
        repo.write(file, CONTENTS);
    }
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add files"]).ok();
    assert_files(&repo, &FILES);
    repo.assert_pointer("main", "file1.dat", &oid(CONTENTS), CONTENTS.len());
    repo.git(["push", "origin", "main"]).ok();
    repo
}

/// Check that each of `files` is checked out.
#[track_caller]
fn assert_files(repo: &Repo, files: &[&str]) {
    for file in files {
        assert_eq!(repo.read(file), CONTENTS, "{file}");
    }
}

/// Check that none of `files` exists.
#[track_caller]
fn assert_missing(repo: &Repo, files: &[&str]) {
    for file in files {
        assert!(!repo.path().join(file).exists(), "{file} exists");
    }
}

/// Remove the files from [`setup`] from the working tree.
fn remove_files(repo: &Repo) {
    for file in [
        "file1.dat",
        "file2.dat",
        "file3.dat",
        "folder1/nested.dat",
        "folder2",
    ] {
        remove(&repo.path().join(file));
    }
}

#[test]
fn checkout() {
    let t = Test::new();
    let repo = setup(&t);
    remove_files(&repo);

    // It replaces everything.
    repo.lfs_command()
        .args(["checkout"])
        .env("GIT_TRACE", "1")
        .run()
        .ok()
        .has("Checking out LFS objects: 100% (5/5), 95 B")
        .has(r#"accepting "file1.dat""#)
        .lacks(r#"rejecting "file1.dat""#);
    assert_files(&repo, &FILES);
    repo.assert_clean_status();

    // It skips files deleted in the index.
    repo.git(["rm", "file1.dat"]).ok();
    repo.lfs(["checkout"]).ok();
    assert_missing(&repo, &["file1.dat"]);
    repo.assert_clean_worktree_except(&["file1.dat"]);

    repo.git(["reset", "--hard"]).ok();
    remove_files(&repo);

    // With a path.
    repo.lfs(["checkout", "file2.dat"]).ok();
    assert_files(&repo, &["file2.dat"]);
    assert_missing(
        &repo,
        &["file1.dat", "file3.dat", "folder1/nested.dat", "folder2"],
    );
    repo.assert_clean_worktree_except(&[
        "file1.dat",
        "file3.dat",
        "folder1/nested.dat",
        "folder2/folder3/folder4/nested.dat",
    ]);

    // With a pattern.
    repo.lfs(["checkout", "file*.dat"]).ok();
    assert_files(&repo, &["file1.dat", "file3.dat"]);
    assert_missing(&repo, &["folder1/nested.dat", "folder2"]);
    repo.assert_clean_worktree_except(&[
        "folder1/nested.dat",
        "folder2/folder3/folder4/nested.dat",
    ]);

    // In a subdirectory, paths are relative to it.
    remove(&repo.path().join("file1.dat"));
    let folder1 = repo.at("folder1");
    let others_missing = || {
        assert_missing(&repo, &["file1.dat", "folder2"]);
        repo.assert_clean_worktree_except(&["file1.dat", "folder2/folder3/folder4/nested.dat"]);
    };
    folder1.lfs(["checkout", "nested.dat"]).ok();
    assert_files(&repo, &["folder1/nested.dat"]);
    others_missing();

    remove(&repo.path().join("folder1/nested.dat"));
    folder1.lfs(["checkout", "."]).ok();
    assert_files(&repo, &["folder1/nested.dat"]);
    others_missing();

    folder1.lfs(["checkout", ".."]).ok();
    assert_files(&repo, &["file1.dat", "folder2/folder3/folder4/nested.dat"]);
    repo.assert_clean_status();

    remove(&repo.path().join("folder2"));
    folder1.lfs(["checkout", "../folder2/**"]).ok();
    assert_files(&repo, &["folder2/folder3/folder4/nested.dat"]);
    repo.assert_clean_status();

    // A directory, missing, existing, with a trailing slash, and as a
    // pattern.
    for (args, mkdir) in [
        (["checkout", "folder2"], false),
        (["checkout", "folder2"], true),
        (["checkout", "folder2/"], false),
        (["checkout", "folder2/**"], false),
    ] {
        remove(&repo.path().join("folder2"));
        if mkdir {
            std::fs::create_dir(repo.path().join("folder2")).unwrap();
        }
        repo.lfs(args).ok();
        assert_files(&repo, &["folder2/folder3/folder4/nested.dat"]);
        repo.assert_clean_status();
    }

    // "." at the root.
    remove_files(&repo);
    remove(&repo.path().join("folder1"));
    repo.lfs(["checkout", "."]).ok();
    assert_files(&repo, &FILES);
    repo.assert_clean_status();

    // Into existing directories.
    remove(&repo.path().join("folder1/nested.dat"));
    remove(&repo.path().join("folder2/folder3/folder4"));
    repo.lfs(["checkout"]).ok();
    assert_files(
        &repo,
        &["folder1/nested.dat", "folder2/folder3/folder4/nested.dat"],
    );
    repo.assert_clean_status();

    // Missing objects don't make it fail, and leave pointers.
    repo.git(["push", "origin", "main"]).ok();
    repo.remove_local_objects();
    for file in ["file1.dat", "file2.dat", "file3.dat"] {
        remove(&repo.path().join(file));
    }
    repo.lfs(["checkout"]).ok();
    let pointer = pointer(&oid(CONTENTS), CONTENTS.len());
    for file in ["file1.dat", "file2.dat", "file3.dat"] {
        assert_eq!(repo.read(file), pointer, "{file}");
    }
    assert_files(&repo, &FILES[3..]);
    repo.assert_clean_worktree_except(&["file1.dat", "file2.dat", "file3.dat"]);
}

/// The repository `name` with `files` containing "a" committed.
fn conflict_setup<'a>(t: &'a Test, name: &str, files: &[&str]) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    for file in files {
        repo.write(file, "a");
    }
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo
}

/// Run `git lfs checkout` from the subdirectory `cwd`, and check it
/// succeeds.
fn checkout_in<'a>(repo: &'a Repo) -> impl Fn(&str) -> Run + 'a {
    move |cwd| repo.at(cwd).lfs(["checkout"]).ok()
}

#[test]
fn checkout_skip_directory_file_conflicts() {
    let t = Test::new();
    let files = ["dir1/a.dat", "dir2/dir3/dir4/a.dat"];
    let repo = conflict_setup(&t, "checkout-skip-dir-file-conflicts", &files);
    conflicts::directory_file(&repo, checkout_in(&repo));
}

#[test]
fn checkout_skip_directory_symlink_conflicts() {
    let t = Test::new();
    let files = ["dir1/a.dat", "dir2/dir3/dir4/a.dat"];
    let repo = conflict_setup(&t, "checkout-skip-dir-symlink-conflicts", &files);
    conflicts::directory_symlink(&t, &repo, checkout_in(&repo));
}

#[test]
fn checkout_skip_file_symlink_conflicts() {
    let t = Test::new();
    let files = ["a.dat", "dir1/dir2/dir3/a.dat"];
    let repo = conflict_setup(&t, "checkout-skip-file-symlink-conflicts", &files);
    conflicts::file_symlink(&t, &repo, checkout_in(&repo));
}

#[test]
fn checkout_skip_case_based_symlink_conflicts() {
    let t = Test::new();
    conflicts::case_symlinks(
        &t,
        CaseSymlinks {
            name: "checkout-skip-case-symlink-conflicts",
            prepare: &|clone| {
                clone.lfs(["fetch", "origin", "main"]).ok();
                clone.assert_local_object(&oid("a"), 1);
            },
            run: &|clone| clone.lfs(["checkout"]).ok(),
            progress: Some("Checking out LFS objects: 100% (4/4), 4 B"),
        },
    );
}

#[test]
fn checkout_skip_changed_files() {
    let t = Test::new();
    let repo = conflict_setup(&t, "checkout-skip-changed-files", &["a.dat"]);
    conflicts::changed_files(&repo, checkout_in(&repo));
}

#[test]
fn checkout_break_hard_links_to_existing_files() {
    let t = Test::new();
    let name = "checkout-break-file-hardlinks";
    let repo = conflict_setup(&t, name, &["a.dat", "dir1/dir2/dir3/a.dat"]);
    repo.git(["push", "origin", "main"]).ok();
    assert!(t.server().object(name, &oid("a")).is_some());

    let clone = t.clone_skip_smudge(name, &format!("{name}-assert"));
    clone.lfs(["fetch", "origin", "main"]).ok();
    clone.assert_local_object(&oid("a"), 1);
    conflicts::hard_links(&t, &clone, checkout_in(&clone));
}

#[test]
fn checkout_without_clean_filter() {
    let t = Test::new();
    setup(&t);
    t.command(t.dir(), git_lfs()).args(["uninstall"]).run().ok();

    t.command(t.dir(), "git")
        .args(["clone", &t.remote_url(NAME), "checkout-without-clean"])
        .run()
        .ok();
    let repo = t.repo("checkout-without-clean");
    repo.lfs(["uninstall"]).ok();
    repo.git(["config", "--list"])
        .ok()
        .lacks("filter.lfs.clean");

    repo.lfs(["checkout"]).ok().has("Git LFS is not installed");
    let pointer = pointer(&oid(CONTENTS), CONTENTS.len());
    for file in FILES {
        assert_eq!(repo.read(file), pointer, "{file}");
    }
}

#[test]
fn checkout_outside_git_repository() {
    let t = Test::new();
    let outside = t.repo("outside");
    std::fs::create_dir(outside.path()).unwrap();
    let run = outside.lfs(["checkout"]);
    assert_eq!(run.code(), Some(128), "{run}");
    run.has("Not in a Git repository");
}

/// A new repository in `dir`, with `*.bin` tracked.
fn local_repo<'a>(t: &'a Test, dir: &str) -> Repo<'a> {
    t.command(t.dir(), "git").args(["init", dir]).run().ok();
    let repo = t.repo(dir);
    repo.lfs(["track", "*.bin"]).ok();
    repo
}

#[test]
fn checkout_read_only_directory() {
    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = local_repo(&t, "checkout-read-only");
    repo.write("dir/a.bin", "a");
    repo.git(["add", ".gitattributes", "dir/a.bin"]).ok();
    repo.git(["commit", "-m", "add dir/a.bin"]).ok();

    remove(&repo.path().join("dir/a.bin"));
    let dir = repo.path().join("dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    // It reports an error, but exits 0.
    let run = repo.lfs(["checkout"]).ok();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    repo.assert_local_object(&oid("a"), 1);
    assert!(!repo.path().join("dir/a.bin").exists());
    run.has(r#"could not check out "dir/a.bin""#)
        .has("could not create working directory file")
        .has("permission denied");
}

/// A pointer file that can't be replaced, because its directory is
/// read-only, fails the checkout with the file and the reason.
#[test]
fn checkout_pointer_in_read_only_directory_says_why() {
    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = local_repo(&t, "checkout-read-only-pointer");
    repo.write("dir/a.bin", "a");
    repo.git(["add", ".gitattributes", "dir/a.bin"]).ok();
    repo.git(["commit", "-m", "add dir/a.bin"]).ok();

    repo.write("dir/a.bin", pointer(&oid("a"), 1));
    let dir = repo.path().join("dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = repo.lfs_command().args(["checkout"]).run();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_ne!(run.code(), Some(0), "{run}");
    let stderr = run.stderr();
    let lines: Vec<&str> = stderr.lines().collect();
    let start = lines
        .iter()
        .position(|l| *l == "can't check out dir/a.bin")
        .unwrap_or_else(|| panic!("{run}"));
    // Resolved, as macOS's temporary directory is under a symlink.
    let file = dir.canonicalize().unwrap().join("a.bin");
    assert_eq!(
        lines[start + 1],
        format!("  -> removing {}", file.display()),
        "{run}"
    );
    assert!(
        lines[start + 2].starts_with("  -> Permission denied"),
        "{run}"
    );
    run.has("hint: check that you can write to that file's directory, and who owns it");
}

#[test]
fn checkout_read_only_file() {
    let t = Test::new();
    let name = "checkout-locked";
    let file = "a.txt";
    t.remote_with_file(name, file);

    let clone = t.clone_skip_smudge(name, "checkout-locked-assert");
    let path = clone.path().join(file);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let writable = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o200 != 0;

    assert!(!writable());
    clone.assert_pointer("refs/heads/main", file, &oid(format!("{file}\n")), 6);
    clone.lfs(["fetch"]).ok();
    clone.lfs(["checkout", file]).ok();
    assert!(!writable());
    assert_eq!(clone.read(file), format!("{file}\n"));
}

#[test]
fn checkout_with_empty_file_doesnt_modify_mtime() {
    let t = Test::new();
    let repo = local_repo(&t, "checkout-empty-file");
    repo.commit_all("gitattributes");
    repo.write("abc.bin", "abc");
    repo.commit_all("abc");

    let path = repo.path().join("foo.bin");
    repo.write("foo.bin", "");
    let mtime = || std::fs::metadata(&path).unwrap().modified().unwrap();
    let before = mtime();
    repo.commit_all("foo");

    repo.lfs(["checkout"]).ok();
    assert_eq!(mtime(), before);
}

#[test]
fn checkout_conflicts() {
    let t = Test::new();
    let name = "checkout-conflicts";
    t.remote_with_file(name, "file1.dat");
    let repo = t.clone(name, &format!("{name}_checkout"));
    let read = |path: &std::path::Path| std::fs::read_to_string(path).unwrap();

    repo.git(["tag", "base"]).ok();
    repo.git(["checkout", "-b", "first"]).ok();
    repo.write("file1.dat", "abc123\n");
    repo.git(["add", "-u"]).ok();
    repo.write("other.txt", "first\n");
    repo.git(["add", "other.txt"]).ok();
    repo.git(["commit", "-m", "first"]).ok();

    let together = "--to and exactly one of --theirs, --ours, and --base must be used together";
    let one_path = "--to requires exactly one Git LFS object file path";
    for (args, message) in [
        (&["--to", "base.txt"][..], together),
        (&["--base"], together),
        (
            &["--to", "base.txt", "--ours", "--theirs"],
            "at most one of --base, --theirs, and --ours is allowed",
        ),
        (&["--to", "base.txt", "--base"], one_path),
        (&["--to", "base.txt", "--base", "abc", "def"], one_path),
        (
            &["--to", "base.txt", "--base", "file1.dat"],
            "not in the middle of a merge",
        ),
    ] {
        repo.lfs_command()
            .args(["checkout"])
            .args(args)
            .run()
            .has(message);
    }

    repo.git(["checkout", "-b", "second", "main"]).ok();
    repo.write("file1.dat", "def456\n");
    repo.git(["add", "-u"]).ok();
    repo.write("other.txt", "second\n");
    repo.git(["add", "other.txt"]).ok();
    repo.git(["commit", "-m", "second"]).ok();

    // The merge conflicts.
    repo.git(["merge", "first"]).fails();

    let assert_dir = t.dir().join(format!("{name}-assert"));
    let theirs = assert_dir.join("dir1/dir2/theirs.txt");
    let theirs_str = theirs.to_str().unwrap();
    let base = repo.path().join("base.txt");
    let ours = t.dir().join("ours.txt");

    repo.lfs(["checkout", "--to", "base.txt", "--base", "file1.dat"])
        .ok();
    repo.lfs(["checkout", "--to", "../ours.txt", "--ours", "file1.dat"])
        .ok();
    repo.lfs(["checkout", "--to", theirs_str, "--theirs", "file1.dat"])
        .ok();
    assert_eq!(read(&base), "file1.dat\n");
    assert_eq!(read(&ours), "def456\n");
    assert_eq!(read(&theirs), "abc123\n");

    // From a subdirectory, paths are relative to it.
    remove(&base);
    remove(&ours);
    remove(&assert_dir);
    std::fs::create_dir_all(repo.path().join("dir1/dir2")).unwrap();
    let sub = repo.at("dir1/dir2");
    sub.lfs(["checkout", "--to", "base.txt", "--base", "../../file1.dat"])
        .ok();
    sub.lfs([
        "checkout",
        "--to",
        "../../../ours.txt",
        "--ours",
        "../../file1.dat",
    ])
    .ok();
    sub.lfs([
        "checkout",
        "--to",
        theirs_str,
        "--theirs",
        "../../file1.dat",
    ])
    .ok();
    assert_eq!(repo.read("dir1/dir2/base.txt"), "file1.dat\n");
    assert_eq!(read(&ours), "def456\n");
    assert_eq!(read(&theirs), "abc123\n");

    // A symlink in the --to path's directories is followed.
    remove(&assert_dir);
    std::fs::create_dir_all(assert_dir.join("link1")).unwrap();
    symlink("link1", assert_dir.join("dir1")).unwrap();
    repo.lfs(["checkout", "--to", theirs_str, "--theirs", "file1.dat"])
        .ok();
    assert!(is_symlink(&assert_dir.join("dir1")));
    assert_eq!(read(&assert_dir.join("link1/dir2/theirs.txt")), "abc123\n");

    // A symlink at the --to path is replaced, not written through.
    let link1 = repo.path().join("link1");
    let link2 = t.dir().join("link2");
    for path in [&base, &link1, &ours, &link2] {
        remove(path);
    }
    symlink("link1", &base).unwrap();
    symlink("link2", &ours).unwrap();
    repo.lfs(["checkout", "--to", "base.txt", "--base", "file1.dat"])
        .ok();
    repo.lfs(["checkout", "--to", "../ours.txt", "--ours", "file1.dat"])
        .ok();
    assert!(!is_symlink(&base));
    assert!(!is_symlink(&ours));
    assert!(!link1.exists());
    assert!(!link2.exists());
    assert_eq!(read(&base), "file1.dat\n");
    assert_eq!(read(&ours), "def456\n");

    // A hard link at the --to path is broken, not written through.
    for path in [&base, &link1, &ours, &link2] {
        remove(path);
    }
    std::fs::write(&link1, "link1").unwrap();
    std::fs::write(&link2, "link2").unwrap();
    std::fs::hard_link(&link1, &base).unwrap();
    std::fs::hard_link(&link2, &ours).unwrap();
    repo.lfs(["checkout", "--to", "base.txt", "--base", "file1.dat"])
        .ok();
    repo.lfs(["checkout", "--to", "../ours.txt", "--ours", "file1.dat"])
        .ok();
    assert_eq!(read(&link1), "link1");
    assert_eq!(read(&link2), "link2");
    assert_eq!(read(&base), "file1.dat\n");
    assert_eq!(read(&ours), "def456\n");

    repo.lfs(["checkout", "--to", "base.txt", "--ours", "other.txt"])
        .has("Could not find decoder pointer for object");
    repo.lfs(["checkout", "--to", "base.txt", "--ours", "."])
        .has("Could not checkout")
        .has(r#"Git can't resolve ref: ":2:.""#);
}

#[test]
fn checkout_git_work_tree() {
    let t = Test::new();
    setup(&t);
    let work_tree = "checkout-work-tree";
    let git_dir = "checkout-work-tree-git";
    std::fs::create_dir(t.dir().join(work_tree)).unwrap();
    std::fs::create_dir(t.dir().join(git_dir)).unwrap();
    let run = |program: std::path::PathBuf, args: &[&str]| {
        t.command(t.dir(), program)
            .args(args)
            .env("GIT_WORK_TREE", work_tree)
            .env("GIT_DIR", git_dir)
            .run()
            .ok();
    };

    run("git".into(), &["init"]);
    run(
        "git".into(),
        &["remote", "add", "origin", &t.remote_url(NAME)],
    );
    run(git_lfs(), &["uninstall", "--skip-repo"]);
    run("git".into(), &["fetch", "origin"]);
    run("git".into(), &["checkout", "-B", "main", "origin/main"]);
    run(git_lfs(), &["install"]);
    run(git_lfs(), &["fetch"]);
    run(git_lfs(), &["checkout"]);

    let file = t.dir().join(work_tree).join("file1.dat");
    assert_eq!(std::fs::read_to_string(file).unwrap(), CONTENTS);
}

#[test]
fn checkout_bare_repository() {
    let t = Test::new();
    t.command(t.dir(), "git")
        .args(["init", "--bare", "checkout-bare"])
        .run()
        .ok();
    let run = t.repo("checkout-bare").lfs(["checkout"]).ok();
    assert_eq!(
        run.output().trim(),
        "This operation must be run in a work tree."
    );
}

#[test]
fn checkout_sparse_with_partial_clone_and_sparse_index() {
    let t = Test::new();
    let name = "checkout-sparse";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a");
    repo.write("in-dir/b.dat", "b");
    repo.write("out-dir/c.dat", "c");
    repo.commit_all("add files");
    repo.git(["push", "origin", "main"]).ok();
    for contents in ["a", "b", "c"] {
        assert!(t.server().object(name, &oid(contents)).is_some());
    }

    // A partial clone with a cone-mode sparse checkout of one directory,
    // and a sparse index, without which git ls-files lists every file.
    t.command(t.dir(), "git")
        .args([
            "clone",
            "--filter=tree:0",
            "--depth=1",
            "--no-checkout",
            &t.remote_url(name),
            "checkout-sparse-partial",
        ])
        .run()
        .ok();
    let partial = t.repo("checkout-sparse-partial");
    partial
        .git(["sparse-checkout", "init", "--cone", "--sparse-index"])
        .ok();
    partial.git(["sparse-checkout", "set", "in-dir"]).ok();
    partial.git(["checkout", "main"]).ok();
    assert!(partial.path().join("in-dir").is_dir());
    assert!(!partial.path().join("out-dir").exists());
    partial.assert_local_object(&oid("a"), 1);
    partial.assert_local_object(&oid("b"), 1);
    partial.refute_local_object(&oid("c"));

    // Checkout lists files with git ls-files, and skips files outside the
    // sparse cone. Upstream does that with Git 2.42 or later only, and
    // checks out everything before that. We do it with every Git version.
    let skipped = r#"Skipped checkout for "out-dir/c.dat""#;
    let c = partial.path().join("out-dir/c.dat");
    partial.lfs(["checkout"]).ok().lacks(skipped);
    assert!(!c.exists());

    // Fetch everything, including objects outside the cone.
    partial.lfs(["fetch", "origin", "main"]).ok();
    partial.assert_local_object(&oid("c"), 1);

    let progress = "Checking out LFS objects: 100% (3/3), 3 B";
    partial.lfs(["checkout"]).ok().lacks(progress);
    assert!(!c.exists());
}

/// The repository `name` with `*.dat` tracked, the case-inverting
/// extension, and `dir1/abc.dat` committed. Returns the extension's log.
fn extension_setup<'a>(t: &'a Test, name: &str) -> (Repo<'a>, std::path::PathBuf) {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    let log = repo.case_inverter_extension();
    repo.write("dir1/abc.dat", "abc");
    repo.git(["add", ".gitattributes", "dir1"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.assert_local_object(&oid("ABC"), 3);
    (repo, log)
}

/// Check the extension smudged `dir1/abc.dat`, then clear its log.
#[track_caller]
fn assert_smudged(log: &std::path::Path) {
    let text = std::fs::read_to_string(log).unwrap();
    assert!(text.contains("smudge: dir1/abc.dat"), "{text}");
    std::fs::remove_file(log).unwrap();
}

#[test]
fn checkout_pointer_extension() {
    let t = Test::new();
    let (repo, log) = extension_setup(&t, "checkout-pointer-extension");

    remove(&repo.path().join("dir1"));
    remove(&log);
    repo.lfs(["checkout"]).ok();
    assert_eq!(repo.read("dir1/abc.dat"), "abc");
    assert_smudged(&log);

    // From a subdirectory, the extension still runs at the root.
    remove(&repo.path().join("dir1"));
    std::fs::create_dir(repo.path().join("dir2")).unwrap();
    repo.at("dir2").lfs(["checkout"]).ok();
    assert_eq!(repo.read("dir1/abc.dat"), "abc");
    assert_smudged(&log);
}

#[test]
fn checkout_pointer_extension_with_conflict() {
    let t = Test::new();
    let name = "checkout-pointer-extension-conflict";
    let (repo, log) = extension_setup(&t, name);

    repo.git(["checkout", "-b", "theirs"]).ok();
    repo.write("dir1/abc.dat", "Abc");
    repo.git(["add", "dir1"]).ok();
    repo.git(["commit", "-m", "theirs"]).ok();

    repo.git(["checkout", "main"]).ok();
    repo.write("dir1/abc.dat", "aBc");
    repo.git(["add", "dir1"]).ok();
    repo.git(["commit", "-m", "ours"]).ok();

    repo.git(["merge", "theirs"]).fails();
    remove(&log);

    repo.lfs(["checkout", "--to", "base.txt", "--base", "dir1/abc.dat"])
        .ok();
    assert_eq!(repo.read("base.txt"), "abc");
    assert_smudged(&log);

    repo.at("dir1")
        .lfs(["checkout", "--to", "../ours.txt", "--ours", "abc.dat"])
        .ok();
    assert_eq!(repo.read("ours.txt"), "aBc");
    assert_smudged(&log);

    let theirs = t.dir().join(format!("{name}-assert/dir1/dir2/theirs.txt"));
    std::fs::create_dir(repo.path().join("dir2")).unwrap();
    repo.at("dir2")
        .lfs([
            "checkout",
            "--to",
            theirs.to_str().unwrap(),
            "--theirs",
            "../dir1/abc.dat",
        ])
        .ok();
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "Abc");
    assert_smudged(&log);
}

/// A repository with `a.dat` committed as a pointer with an extension
/// line, whose object isn't local. Returns the pointer text too.
fn pointer_without_object<'a>(t: &'a Test, dir: &str) -> (Repo<'a>, String) {
    let repo = t.init(dir);
    repo.lfs(["track", "*.dat"]).ok();
    let id = oid("not local");
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\n\
         ext-0-foo sha256:{id}\n\
         oid sha256:{id}\n\
         size 9\n"
    );
    repo.write("a.dat", &pointer);
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a pointer"]).ok();
    assert_eq!(repo.blob("HEAD", "a.dat").as_deref(), Some(&pointer[..]));
    (repo, pointer)
}

/// A pointer file whose object isn't local is left as it is, extension lines
/// included.
#[test]
fn checkout_leaves_a_pointer_whose_object_is_not_local() {
    let t = Test::new();
    let (repo, pointer) = pointer_without_object(&t, "checkout-pointer-kept");

    repo.lfs(["checkout"])
        .ok()
        .has(r#"Skipped checkout for "a.dat", content not local."#);
    assert_eq!(repo.read("a.dat"), pointer);
}

/// A file whose object isn't local, in a directory that was deleted, gets
/// its pointer written, and the other files are checked out.
#[test]
fn checkout_writes_a_pointer_in_a_deleted_directory() {
    let t = Test::new();
    let repo = t.init("checkout-pointer-deleted-dir");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "hello world\n");
    repo.write("dir/z.dat", "missing");
    repo.commit_all("add files");
    let missing = oid("missing");
    repo.delete_local_object(&missing);
    std::fs::remove_file(repo.path().join("a.dat")).unwrap();
    std::fs::remove_dir_all(repo.path().join("dir")).unwrap();

    repo.lfs(["checkout"])
        .ok()
        .has(r#"Skipped checkout for "dir/z.dat", content not local."#);
    assert_eq!(repo.read("dir/z.dat"), pointer(&missing, 7));
    assert_eq!(repo.read("a.dat"), "hello world\n");
}

/// The same for a read-only pointer file, which doesn't stop the checkout.
#[cfg(unix)]
#[test]
fn checkout_leaves_a_read_only_pointer_whose_object_is_not_local() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    if t.is_root() {
        return;
    }
    let (repo, pointer) = pointer_without_object(&t, "checkout-pointer-read-only");
    let path = repo.path().join("a.dat");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();

    repo.lfs(["checkout"])
        .ok()
        .has(r#"Skipped checkout for "a.dat", content not local."#);
    assert_eq!(repo.read("a.dat"), pointer);
    repo.refute_writeable("a.dat");
}

/// Progress goes to stderr, and stdout stays empty. Upstream writes it to
/// stdout.
#[test]
fn checkout_progress_goes_to_stderr() {
    let t = Test::new();
    let repo = t.init("repo");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "one"]).ok();
    std::fs::remove_file(repo.path().join("a.dat")).unwrap();

    let run = repo.lfs(["checkout"]).ok();

    assert_eq!(run.stdout(), "", "{run}");
    assert!(
        run.stderr()
            .contains("Checking out LFS objects: 100% (1/1), 2 B"),
        "{run}"
    );
    assert_eq!(repo.read("a.dat"), "a\n");
}

/// With no pointers in the repository, checkout says there's nothing to do.
#[test]
fn checkout_without_pointers() {
    let t = Test::new();
    let repo = t.init("checkout-no-pointers");
    repo.write("plain.txt", "plain\n");
    repo.commit_all("plain");

    let run = repo.lfs(["checkout"]).ok();
    assert!(run.stdout().contains("Nothing to checkout"), "{run}");
}

/// Whether the filter is installed is decided by `filter.lfs.clean`, as for
/// `git lfs pull`. Checkout used to look at `filter.lfs.smudge`.
#[test]
fn checkout_with_only_the_clean_filter() {
    let t = Test::new();
    let repo = setup(&t);
    t.command(t.dir(), git_lfs()).args(["uninstall"]).run().ok();
    repo.git(["config", "filter.lfs.clean", "git-lfs clean -- %f"])
        .ok();
    remove_files(&repo);

    repo.lfs(["checkout"])
        .ok()
        .lacks("Git LFS is not installed");
    assert_files(&repo, &FILES);
}

/// A file whose name has a newline in it is checked out and the index takes its
/// new stat data, so Git doesn't see it as modified. Upstream leaves the index
/// stale for such a name.
#[test]
fn checkout_refreshes_the_index_for_a_name_with_a_newline() {
    let t = Test::new();
    let repo = t.remote_and_clone("t-checkout-newline");
    repo.lfs(["track", "*.dat"]).ok();
    let name = "new\nline.dat";
    repo.write(name, CONTENTS);
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add file"]).ok();

    // Put the pointer in place of the content, then tell the index about
    // it, so that only checkout's write makes the index stale.
    std::fs::write(
        repo.path().join(name),
        pointer(&oid(CONTENTS), CONTENTS.len()),
    )
    .unwrap();
    let _ = repo.git(["update-index", "-q", "--refresh"]);
    std::thread::sleep(std::time::Duration::from_millis(1100));

    repo.lfs(["checkout"]).ok();
    assert_eq!(repo.read(name), CONTENTS);
    repo.git(["diff-files", "--quiet"]).ok();
}

/// A file with local changes isn't overwritten, small or too large to be
/// a pointer, as in upstream.
#[test]
fn checkout_keeps_modified_files() {
    let t = Test::new();
    let repo = setup(&t);
    let small = "changed\n";
    let large = "x".repeat(2048);
    repo.write("file1.dat", small);
    repo.write("file2.dat", &large);

    repo.lfs(["checkout"]).ok();

    assert_eq!(repo.read("file1.dat"), small);
    assert_eq!(repo.read("file2.dat"), large);
    assert_files(&repo, &["file3.dat"]);
}

/// A stored object that doesn't match the pointer of a file with an
/// extension isn't written to the working tree, as in upstream.
#[test]
fn checkout_pointer_extension_with_a_corrupt_object() {
    let t = Test::new();
    let (repo, _log) = extension_setup(&t, "checkout-extension-corrupt");
    std::fs::write(repo.local_object_path(&oid("ABC")), "XYZ").unwrap();
    remove(&repo.path().join("dir1/abc.dat"));

    let run = repo.git(["checkout", "--", "dir1/abc.dat"]);
    assert_ne!(run.code(), Some(0), "{run}");
    let written = std::fs::read(repo.path().join("dir1/abc.dat")).unwrap_or_default();
    assert!(!written.starts_with(b"xyz"), "{written:?}");
}

/// A pointer that names an extension that isn't configured fails to
/// smudge, with upstream's message.
#[test]
fn checkout_pointer_extension_not_configured() {
    let t = Test::new();
    let (repo, _log) = extension_setup(&t, "checkout-extension-unconfigured");
    repo.git(["config", "--remove-section", "lfs.extension.caseinverter"])
        .ok();
    let pointer = repo.git(["cat-file", "-p", "HEAD:dir1/abc.dat"]).ok();

    let run = repo
        .lfs_command()
        .args(["smudge", "dir1/abc.dat"])
        .stdin(pointer.stdout_bytes().to_vec())
        .run();
    assert_ne!(run.code(), Some(0), "{run}");
    run.has("extension 'caseinverter' is not configured");
}

/// Path arguments match as `.gitignore` patterns do. From the root, `sub`
/// matches a directory of that name at any depth, and `a/*.bin` only files
/// right in `a`. From a subdirectory, they're anchored there.
#[test]
fn checkout_patterns_match_as_gitignore() {
    let t = Test::new();
    let repo = t.init("checkout-gitignore-patterns");
    repo.lfs(["track", "*.bin"]).ok();
    let files = ["sub/b.bin", "top/sub/a.bin", "a/x.bin", "a/b/c.bin"];
    for path in files {
        repo.write(path, path);
    }
    repo.commit_all("files");

    for (dir, pattern, expected) in [
        (".", "sub", "sub/b.bin top/sub/a.bin"),
        (".", "/sub", "sub/b.bin"),
        (".", "a/*.bin", "a/x.bin"),
        (".", "b", "a/b/c.bin"),
        ("a", "b", "a/b/c.bin"),
        ("a", ".", "a/x.bin a/b/c.bin"),
        ("top", "sub", "top/sub/a.bin"),
        ("a", "../sub", "sub/b.bin top/sub/a.bin"),
    ] {
        for path in files {
            let pointer = repo.git(["cat-file", "-p", &format!("HEAD:{path}")]).ok();
            repo.write(path, pointer.stdout_bytes());
        }
        repo.at(dir).lfs(["checkout", pattern]).ok();
        let written: Vec<_> = files
            .into_iter()
            .filter(|path| repo.read(path) == *path)
            .collect();
        assert_eq!(written.join(" "), expected, "checkout {pattern} in {dir}");
    }
}

/// `.` in a subdirectory means only that directory, not one of the same
/// name elsewhere. Upstream also checks out `top/a/b.bin` from `a`.
#[test]
fn checkout_dot_in_a_subdirectory_means_only_it() {
    let t = Test::new();
    let repo = t.init("checkout-dot-in-subdirectory");
    repo.lfs(["track", "*.bin"]).ok();
    for path in ["a/a.bin", "top/a/b.bin"] {
        repo.write(path, path);
    }
    repo.commit_all("files");
    for path in ["a/a.bin", "top/a/b.bin"] {
        let pointer = repo.git(["cat-file", "-p", &format!("HEAD:{path}")]).ok();
        repo.write(path, pointer.stdout_bytes());
    }

    repo.at("a").lfs(["checkout", "."]).ok();
    assert_eq!(repo.read("a/a.bin"), "a/a.bin");
    assert_ne!(repo.read("top/a/b.bin"), "top/a/b.bin");
}

/// An invalid pattern fails, so a typo isn't taken as a pattern that
/// matches nothing. Upstream matches nothing and exits 0.
#[test]
fn checkout_invalid_pattern() {
    let t = Test::new();
    let repo = t.init("checkout-invalid-pattern");
    repo.write("a.txt", "a\n");
    repo.commit_all("a");
    let run = repo.lfs(["checkout", "[abc"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("invalid pattern \"[abc\"");
}

/// A path outside the repository fails, from the root or a subdirectory,
/// rather than matching nothing. Upstream exits 0.
#[test]
fn checkout_path_outside_the_repository() {
    let t = Test::new();
    let repo = t.init("checkout-outside");
    repo.write("sub/a.txt", "a\n");
    repo.commit_all("a");
    let run = repo.lfs(["checkout", "../x"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("path is outside the repository: ../x");
    let run = repo.at("sub").lfs(["checkout", "../../x"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("path is outside the repository: ../../x");
}

/// `--to` that can't write its file says which path failed, and why.
#[test]
fn checkout_to_a_path_that_cannot_be_written_says_why() {
    let t = Test::new();
    let name = "checkout-to-unwritable";
    t.remote_with_file(name, "file1.dat");
    let repo = t.clone(name, &format!("{name}_checkout"));
    repo.git(["checkout", "-b", "first"]).ok();
    repo.write("file1.dat", "abc123\n");
    repo.git(["commit", "-am", "first"]).ok();
    repo.git(["checkout", "-b", "second", "main"]).ok();
    repo.write("file1.dat", "def456\n");
    repo.git(["commit", "-am", "second"]).ok();
    repo.git(["merge", "first"]).fails();
    // A file where `--to` needs a directory.
    repo.write("blocker", "x\n");

    let run = repo
        .lfs_command()
        .args([
            "checkout",
            "--to",
            "blocker/ours.txt",
            "--ours",
            "file1.dat",
        ])
        .run();
    assert_ne!(run.code(), Some(0), "{run}");
    // Resolved, as macOS's temporary directory is under a symlink.
    let blocker = repo.path().join("blocker").canonicalize().unwrap();
    run.has("can't check out")
        .has(&format!("  -> creating directory {}", blocker.display()));
}

/// A clone of `name` with `file1.dat` in conflict: "first" (theirs) has
/// `abc123`, "second" (ours) has `def456`. Both branches are pushed, so
/// their objects are on the server.
fn conflicted_clone<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    t.remote_with_file(name, "file1.dat");
    let repo = t.clone(name, &format!("{name}_checkout"));
    for (branch, contents) in [("first", "abc123\n"), ("second", "def456\n")] {
        repo.git(["checkout", "-b", branch, "main"]).ok();
        repo.write("file1.dat", contents);
        repo.git(["commit", "-am", branch]).ok();
        repo.git(["push", "origin", branch]).ok();
    }
    repo.git(["merge", "first"]).fails();
    repo
}

/// `--to` downloads the stage's object when it isn't in the local store.
/// Upstream fails instead, as NOTES.md records.
#[test]
fn checkout_to_downloads_a_missing_object() {
    let t = Test::new();
    let repo = conflicted_clone(&t, "checkout-to-download");
    let theirs = oid("abc123\n");
    repo.delete_local_object(&theirs);

    repo.lfs(["checkout", "--to", "theirs.txt", "--theirs", "file1.dat"])
        .ok();
    assert_eq!(repo.read("theirs.txt"), "abc123\n");
    repo.assert_local_object(&theirs, 7);
}

/// `--to` outside a repository says so.
#[test]
fn checkout_to_outside_git_repository() {
    let t = Test::new();
    let outside = t.repo("outside");
    std::fs::create_dir(outside.path()).unwrap();
    let run = outside
        .lfs_command()
        .args(["checkout", "--to", "x.txt", "--ours", "a.dat"])
        .run();
    assert_ne!(run.code(), Some(0), "{run}");
    run.has("Not in a Git repository");
}

/// `--to` in a bare repository says it needs a work tree, on stdout and
/// with exit code 0, as plain `checkout` does.
#[test]
fn checkout_to_in_bare_repository() {
    let t = Test::new();
    t.command(t.dir(), "git")
        .args(["init", "--bare", "checkout-to-bare"])
        .run()
        .ok();
    let run = t
        .repo("checkout-to-bare")
        .lfs(["checkout", "--to", "x.txt", "--ours", "a.dat"])
        .ok();
    assert_eq!(
        run.output().trim(),
        "This operation must be run in a work tree."
    );
}

/// A path argument starting with `./` checks out only that file.
#[test]
fn checkout_dot_slash_path() {
    let t = Test::new();
    let repo = t.remote_and_clone("checkout-dot-slash");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.write("b.dat", "b\n");
    repo.commit_all("add");
    std::fs::remove_file(repo.path().join("a.dat")).unwrap();
    std::fs::remove_file(repo.path().join("b.dat")).unwrap();

    repo.lfs(["checkout", "./a.dat"]).ok();
    assert_eq!(repo.read("a.dat"), "a\n");
    assert!(!repo.path().join("b.dat").exists());
}

/// A path whose name isn't UTF-8 is checked out, also with `--to` in a
/// merge, as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn checkout_a_file_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let repo = local_repo(&t, "checkout-not-utf8");
    let name = OsStr::from_bytes(b"\xffa.bin");
    let write = |contents: &str| std::fs::write(repo.path().join(name), contents).unwrap();
    write("base\n");
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "base"]).ok();

    std::fs::remove_file(repo.path().join(name)).unwrap();
    repo.lfs([OsStr::new("checkout"), name]).ok();
    assert_eq!(std::fs::read(repo.path().join(name)).unwrap(), b"base\n");

    repo.git(["checkout", "-q", "-b", "first"]).ok();
    write("first\n");
    repo.git(["commit", "-q", "-am", "first"]).ok();
    repo.git(["checkout", "-q", "-b", "second", "HEAD~1"]).ok();
    write("second\n");
    repo.git(["commit", "-q", "-am", "second"]).ok();
    repo.git(["merge", "first"]).fails();

    repo.lfs([
        OsStr::new("checkout"),
        OsStr::new("--to"),
        OsStr::new("ours.txt"),
        OsStr::new("--ours"),
        name,
    ])
    .ok();
    assert_eq!(repo.read("ours.txt"), "second\n");
}

/// A file whose name isn't UTF-8 and whose object isn't local is quoted as
/// Go quotes it in the line that says it was skipped, as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn checkout_skips_a_file_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let repo = local_repo(&t, "checkout-skip-not-utf8");
    let name = OsStr::from_bytes(b"\xffa.bin");
    std::fs::write(repo.path().join(name), "a\n").unwrap();
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add a file"]).ok();
    std::fs::remove_file(repo.path().join(name)).unwrap();
    repo.remove_local_objects();

    let run = repo.lfs(["checkout"]).ok();
    run.has("Skipped checkout for \"\\xffa.bin\", content not local.");
}

/// A failed index update after the files are written is reported and
/// logged, but the command succeeds, as the files were checked out.
#[test]
fn checkout_reports_a_failed_index_update() {
    let t = Test::new();
    let repo = t.init("checkout-index-locked");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    // Git without nanosecond timestamps, such as Ubuntu's, would see the
    // file checkout writes within the same second as unchanged, and
    // wouldn't need the index.
    repo.age(&["a.dat"]);
    repo.commit_all("a");
    let pointer = repo.git(["cat-file", "-p", "HEAD:a.dat"]).ok();
    repo.write("a.dat", pointer.stdout_bytes());
    repo.write(".git/index.lock", "");

    repo.lfs(["checkout"])
        .ok()
        .has("Error updating the Git index:")
        .has("Errors logged to");
    assert_eq!(repo.read("a.dat"), "a\n");
    assert_eq!(crate::logs::log_files(&repo).len(), 1);
}

//! `t-migrate-fixup.sh`.
//!
//! Where the shell tests grep `.gitattributes` for a line, these check
//! that `--fixup` left it as it was.

use crate::harness::{Repo, Run, Test, oid, sized};
use crate::migrate_fixtures::{self as fixtures, Attrs};

/// Run `git lfs migrate import --fixup --yes` with `args`, with stderr
/// merged into stdout.
fn fixup(repo: &Repo, args: &[&str]) -> Run {
    repo.lfs_command()
        .args(["migrate", "import", "--fixup", "--yes"])
        .args(args)
        .merged()
        .run()
}

/// The object ID of the contents of `path` at `rev`.
fn oid_at(repo: &Repo, rev: &str, path: &str) -> String {
    oid(repo.blob(rev, path).expect("no such blob"))
}

/// Check that `fixup --everything` on the corrupt fixture changed as
/// `attrs` says converts `a.txt` and leaves `.gitattributes` alone.
fn assert_fixes_a_txt(attrs: Attrs) {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked_corrupt(&t, attrs);
    let txt = oid_at(&repo, "main", "a.txt");
    let attributes = repo.blob("main", ".gitattributes");

    fixup(&repo, &["--everything"]).ok();

    repo.assert_pointer("refs/heads/main", "a.txt", &txt, 120);
    repo.assert_local_object(&txt, 120);
    assert_eq!(repo.blob("refs/heads/main", ".gitattributes"), attributes);
}

#[test]
fn migrate_import_fixup() {
    assert_fixes_a_txt(Attrs::Plain);
}

#[test]
fn migrate_import_fixup_special_attributes() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked_corrupt(&t, Attrs::Special);
    let files = ["a.txt", "a.dat", "a.bat", "a.out", "a.bin"];
    let oids: Vec<String> = files.iter().map(|f| oid_at(&repo, "main", f)).collect();

    fixup(&repo, &["--everything"]).ok();

    for (file, oid) in files.iter().zip(&oids) {
        repo.assert_pointer("refs/heads/main", file, oid, 120);
        repo.assert_local_object(oid, 120);
    }
}

#[test]
fn migrate_import_fixup_complex_nested() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_complex_tracked(&t);
    let a = oid_at(&repo, "main", "a.txt");
    let b = oid_at(&repo, "main", "dir/b.txt");
    let attributes = repo.blob("main", ".gitattributes");
    let dir_attributes = repo.blob("main", "dir/.gitattributes");

    fixup(&repo, &["--everything"]).ok();

    repo.assert_pointer("refs/heads/main", "a.txt", &a, 1);
    repo.refute_pointer("refs/heads/main", "dir/b.txt");
    repo.assert_local_object(&a, 1);
    repo.refute_local_object(&b);
    assert_eq!(repo.blob("refs/heads/main", ".gitattributes"), attributes);
    assert_eq!(
        repo.blob("refs/heads/main", "dir/.gitattributes"),
        dir_attributes
    );
}

/// A directory's `.gitattributes` wins over the root's, also when the directory
/// sorts before `.gitattributes`.
#[test]
fn migrate_import_fixup_nested_dir_sorting_first() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_complex_tracked_dash_dir(&t);
    let a = oid_at(&repo, "main", "a.txt");

    fixup(&repo, &["--everything"]).ok();

    repo.assert_pointer("refs/heads/main", "a.txt", &a, 1);
    repo.refute_pointer("refs/heads/main", "-dir/b.txt");
}

/// Check that `fixup --everything` with `flag` fails with `message`, and
/// leaves `main` alone.
fn assert_refused(flag: &str, message: &str) {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked_corrupt(&t, Attrs::Plain);
    let main = repo.rev_parse("main");

    fixup(&repo, &["--everything", flag]).fails().has(message);

    assert_eq!(repo.rev_parse("main"), main, "main moved");
}

#[test]
fn migrate_import_fixup_include() {
    assert_refused(
        "--include=*.txt",
        "Cannot use --fixup with --include, --exclude",
    );
}

#[test]
fn migrate_import_fixup_exclude() {
    assert_refused(
        "--exclude=*.txt",
        "Cannot use --fixup with --include, --exclude",
    );
}

#[test]
fn migrate_import_fixup_no_rewrite() {
    assert_refused(
        "--no-rewrite",
        "--no-rewrite and --fixup cannot be combined",
    );
}

/// Without `--yes`, `--fixup` and `--no-rewrite` refuse a working tree with
/// uncommitted changes, and leave the changes in place.
#[test]
fn migrate_import_fixup_and_no_rewrite_refuse_a_dirty_working_tree() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked_corrupt(&t, Attrs::Plain);
    repo.write("note.md", "committed\n");
    repo.git(["add", "note.md"]).ok();
    repo.git(["commit", "-m", "add note.md"]).ok();
    let main = repo.rev_parse("main");
    repo.write("note.md", "uncommitted edit\n");

    for args in [&["--fixup"][..], &["--no-rewrite", "a.txt"]] {
        repo.lfs_command()
            .args(["migrate", "import"])
            .args(args)
            .merged()
            .run()
            .fails()
            .has("working copy must not be dirty");
        assert_eq!(repo.read("note.md"), "uncommitted edit\n", "{args:?}");
        assert_eq!(repo.rev_parse("main"), main, "{args:?}");
    }
}

/// A clone has the remote's annotated tag, on a commit no branch has. The
/// fixup succeeds, though there's nothing to fix on `main`.
#[test]
fn migrate_import_fixup_with_remote_tags() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked_corrupt(&t, Attrs::Plain);
    repo.lfs(["uninstall"]).ok();
    repo.write("b.txt", sized("b.txt", 120));
    repo.git(["add", "b.txt"]).ok();
    repo.git(["commit", "-m", "b.txt"]).ok();
    repo.git(["tag", "-m", "tag1", "-a", "tag1"]).ok();
    repo.git(["reset", "--hard", "HEAD^"]).ok();
    repo.lfs(["install"]).ok();
    t.command(t.dir(), "git")
        .args(["clone", repo.path().to_str().unwrap(), "clone"])
        .run()
        .ok();
    let clone = t.repo("clone");

    fixup(&clone, &["main"]).ok();
}

#[test]
fn migrate_import_fixup_gitattributes_symlink() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked_corrupt(&t, Attrs::Link);
    let main = repo.rev_parse("main");

    fixup(&repo, &["--everything"])
        .fails()
        .has("expected '.gitattributes' to be a file, got a symbolic link");

    assert_eq!(repo.rev_parse("main"), main, "main moved");
    let tree = repo
        .git(["ls-tree", "main", "--", ".gitattributes"])
        .ok()
        .stdout();
    assert!(tree.starts_with("120000 blob "), "{tree}");
}

#[test]
fn migrate_import_fixup_gitattributes_with_macro() {
    assert_fixes_a_txt(Attrs::Macro);
}

#[test]
fn migrate_import_fixup_gitattributes_with_lfs_macro() {
    assert_fixes_a_txt(Attrs::LfsMacro);
}

/// Check that `fixup --everything` prints nothing on stdout and leaves
/// HEAD alone.
#[track_caller]
fn assert_nothing_to_fix(repo: &Repo) {
    let head = repo.rev_parse("HEAD");
    let run = repo
        .lfs_command()
        .args(["migrate", "import", "--everything", "--fixup", "--yes"])
        .run()
        .ok();
    assert_eq!(run.stdout(), "", "{run}");
    assert_eq!(repo.rev_parse("HEAD"), head, "HEAD moved");
}

#[test]
fn migrate_import_no_potential_fixup_fixup_no_gitattributes() {
    let t = Test::new();
    let repo = fixtures::multiple_local_branches(&t);
    assert_nothing_to_fix(&repo);
}

#[test]
fn migrate_import_no_potential_fixup_fixup_gitattributes_with_macro() {
    let t = Test::new();
    let repo = fixtures::multiple_local_branches(&t);
    repo.write(".gitattributes", "[attr]foo foo\n");
    repo.write("a.md", sized("a.md macro", 30));
    repo.git(["add", ".gitattributes", "a.md"]).ok();
    repo.git(["commit", "-m", "macro"]).ok();
    assert_nothing_to_fix(&repo);
}

/// A file is fixed by its own path, also when another file with the same
/// content isn't tracked.
#[test]
fn migrate_import_fixup_same_content_at_tracked_and_untracked_paths() {
    let t = Test::new();
    let repo = t.init("migrate-fixup-shared-content");
    repo.write(
        ".gitattributes",
        "*.txt filter=lfs diff=lfs merge=lfs -text\n",
    );
    // In each pair, one name is tracked. The tracked one comes first in
    // one pair and last in the other.
    let first = sized("first", 60);
    let second = sized("second", 70);
    repo.write("a.txt", &first);
    repo.write("b.md", &first);
    repo.write("c.md", &second);
    repo.write("d.txt", &second);
    repo.lfs(["uninstall"]).ok();
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.lfs(["install"]).ok();

    fixup(&repo, &["--everything"]).ok();

    repo.assert_pointer("refs/heads/main", "a.txt", &oid(&first), 60);
    repo.assert_pointer("refs/heads/main", "d.txt", &oid(&second), 70);
    assert_eq!(repo.blob("refs/heads/main", "b.md"), Some(first));
    assert_eq!(repo.blob("refs/heads/main", "c.md"), Some(second));
}

/// A clone whose `main` has `a.txt` committed outside LFS and pushed,
/// then `b.txt` the same way in a commit that isn't pushed.
fn pushed_and_unpushed_corrupt(t: &Test) -> Repo<'_> {
    let repo = t.remote_and_clone("fixup-pushed");
    repo.write(
        ".gitattributes",
        "*.txt filter=lfs diff=lfs merge=lfs -text\n",
    );
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "track"]).ok();
    repo.lfs(["uninstall"]).ok();
    for name in ["a.txt", "b.txt"] {
        repo.write(name, sized(name, 120));
        repo.git(["add", name]).ok();
        repo.git(["commit", "-m", name]).ok();
        if name == "a.txt" {
            repo.git(["push", "origin", "main"]).ok();
        }
    }
    repo.lfs(["install"]).ok();
    repo
}

/// A commit that's already on the remote is left alone, as by a plain import.
#[test]
fn migrate_import_fixup_leaves_pushed_commits() {
    let t = Test::new();
    let repo = pushed_and_unpushed_corrupt(&t);
    let pushed = repo.rev_parse("origin/main");
    let b = oid_at(&repo, "main", "b.txt");

    fixup(&repo, &[]).ok();

    assert_eq!(repo.rev_parse("main^"), pushed);
    repo.assert_pointer("refs/heads/main", "b.txt", &b, 120);
}

/// `--exclude-ref` stops the walk, and `--include-ref` starts one.
#[test]
fn migrate_import_fixup_ref_options() {
    let t = Test::new();
    let repo = pushed_and_unpushed_corrupt(&t);
    let a = oid_at(&repo, "main", "a.txt");
    let b = oid_at(&repo, "main", "b.txt");
    repo.git(["branch", "other", "main"]).ok();
    repo.git(["tag", "keep", "main^"]).ok();
    let kept = repo.rev_parse("keep");

    fixup(
        &repo,
        &["--include-ref=refs/heads/other", "--exclude-ref=keep"],
    )
    .ok();

    assert_eq!(repo.rev_parse("keep"), kept);
    assert_eq!(repo.rev_parse("other^"), kept);
    repo.assert_pointer("refs/heads/other", "b.txt", &b, 120);
    // The rewritten commit's whole tree is fixed, as by upstream.
    repo.assert_pointer("refs/heads/other", "a.txt", &a, 120);
    // `main` was on the same commit, so it moved too.
    assert_eq!(repo.rev_parse("main"), repo.rev_parse("other"));
}

/// A tag on a rewritten commit moves with it.
#[test]
fn migrate_import_fixup_moves_tags() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked_corrupt(&t, Attrs::Plain);
    repo.git(["tag", "v1", "main"]).ok();

    fixup(&repo, &["main"]).ok();

    assert_eq!(repo.rev_parse("v1"), repo.rev_parse("main"));
}

/// With nothing to fix, `--fixup` still prints upstream's progress lines,
/// and nothing on stdout.
#[test]
fn migrate_import_fixup_prints_upstream_progress() {
    let t = Test::new();
    let repo = fixtures::single_local_branch_tracked(&t, Attrs::Plain);
    let run = repo
        .lfs_command()
        .args(["migrate", "import", "--fixup", "--yes"])
        .run()
        .ok();
    assert_eq!(run.stdout(), "", "{run}");
    assert_eq!(
        fixtures::done_lines(&run.stderr()),
        [
            "Fetching remote refs: ..., done.",
            "Sorting commits: ..., done.",
            "Rewriting commits: 100% (2/2), done.",
            "Updating refs: ..., done.",
            "Checkout: ..., done.",
        ],
    );
}

/// `--fixup` converts a file added after the commit that adds
/// `.gitattributes`, and leaves a symlink as it is.
#[cfg(unix)]
#[test]
fn migrate_import_fixup_keeps_symlinks() {
    let t = Test::new();
    let repo = t.init("migrate-fixup-symlink");
    // Without the filters, the files are committed as they are.
    repo.lfs(["uninstall"]).ok();
    repo.write(
        ".gitattributes",
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    );
    repo.write("a.bin", "aaa\n");
    repo.commit_all("one");
    repo.write("b.bin", "bbb\n");
    repo.commit_all("two");
    std::os::unix::fs::symlink("a.bin", repo.path().join("link")).unwrap();
    repo.commit_all("three");

    fixup(&repo, &["--everything"]).ok();

    repo.assert_pointer("refs/heads/main", "a.bin", &oid("aaa\n"), 4);
    repo.assert_pointer("refs/heads/main", "b.bin", &oid("bbb\n"), 4);
    let link = repo.git(["ls-tree", "refs/heads/main", "link"]).ok();
    assert!(link.stdout().starts_with("120000 blob "), "{link}");
    assert_eq!(
        repo.blob("refs/heads/main", "link").as_deref(),
        Some("a.bin")
    );
}

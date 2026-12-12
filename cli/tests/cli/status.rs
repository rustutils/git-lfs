//! `t-status.sh`.
//!
//! "status in a nested sub directory" isn't from the shell suite, whose
//! sub directory test only has a file above the directory.

use crate::harness::{Repo, Run, Test, git_lfs, oid};
#[cfg(unix)]
use crate::harness::{git_runs, gitoxide, runs_of};

/// The first 7 characters of the OID of `contents`, as status shows them.
fn short(contents: &str) -> String {
    oid(contents)[..7].to_owned()
}

/// Check that stdout is `expected`, give or take a final newline, as the
/// shell's `$(...)` compares it.
#[track_caller]
fn assert_output(run: &Run, expected: &str) {
    assert_eq!(run.stdout().trim_end_matches('\n'), expected, "{run}");
}

#[track_caller]
fn assert_status(repo: &Repo, expected: &str) {
    assert_output(&repo.lfs(["status"]).ok(), expected);
}

/// The default output, with `pushed` naming the objects to push, if
/// there's an upstream branch, and `staged` and `unstaged` the lines of
/// the other two sections.
fn expected(pushed: Option<&[String]>, staged: &[String], unstaged: &[String]) -> String {
    let mut out = String::from("On branch main\n");
    if let Some(pushed) = pushed {
        out += "Objects to be pushed to origin/main:\n\n";
        for line in pushed {
            out += &format!("\t{line}\n");
        }
    }
    out += "\nObjects to be committed:\n\n";
    for line in staged {
        out += &format!("\t{line}\n");
    }
    out += "\nObjects not staged for commit:";
    if !unstaged.is_empty() {
        out += "\n\n";
        out += &unstaged
            .iter()
            .map(|l| format!("\t{l}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    out
}

/// A new repository `name` with `*.dat` tracked, uncommitted.
fn tracked<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.init(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo
}

/// `file1.dat` committed and changed, `file2.dat` added, and `file3.dat`
/// added and changed.
fn changes_setup<'a>(t: &'a Test, name: &str, newline: &str) -> Repo<'a> {
    let repo = tracked(t, name);
    repo.write("file1.dat", format!("some data{newline}"));
    repo.git(["add", "file1.dat"]).ok();
    repo.git(["commit", "-m", "file1.dat"]).ok();
    repo.write("file1.dat", format!("other data{newline}"));
    repo.write("file2.dat", format!("file2 data{newline}"));
    repo.git(["add", "file2.dat"]).ok();
    repo.write("file3.dat", format!("file3 data{newline}"));
    repo.git(["add", "file3.dat"]).ok();
    repo.write("file3.dat", format!("file3 other data{newline}"));
    repo
}

#[test]
fn status() {
    let t = Test::new();
    let repo = changes_setup(&t, "repo-1", "");
    assert_status(
        &repo,
        &expected(
            None,
            &[
                format!("file2.dat (LFS: {})", short("file2 data")),
                format!("file3.dat (LFS: {})", short("file3 data")),
            ],
            &[
                format!(
                    "file1.dat (LFS: {} -> File: {})",
                    short("some data"),
                    short("other data")
                ),
                format!("file3.dat (File: {})", short("file3 other data")),
            ],
        ),
    );
}

#[test]
fn status_porcelain() {
    let t = Test::new();
    let repo = changes_setup(&t, "repo-2", "\n");
    let run = repo.lfs(["status", "--porcelain"]).ok();
    assert_output(&run, " M file1.dat\nA  file3.dat\nA  file2.dat");
    // Beyond the shell test: with both, `--porcelain` wins.
    let run = repo.lfs(["status", "--json", "--porcelain"]).ok();
    assert_output(&run, " M file1.dat\nA  file3.dat\nA  file2.dat");
}

#[test]
fn status_json() {
    let t = Test::new();
    let repo = tracked(&t, "repo-3");
    repo.write("file1.dat", "some data\n");
    repo.git(["add", "file1.dat"]).ok();
    repo.git(["commit", "-m", "file1.dat"]).ok();
    let json = |expected: &str| {
        assert_output(&repo.lfs(["status", "--json"]).ok(), expected);
    };

    repo.write("file1.dat", "other data\n");
    json(r#"{"files":{"file1.dat":{"status":"M"}}}"#);

    repo.git(["add", "file1.dat"]).ok();
    repo.git(["commit", "-m", "file1.dat changed"]).ok();
    repo.git(["mv", "file1.dat", "file2.dat"]).ok();
    json(r#"{"files":{"file2.dat":{"status":"R","from":"file1.dat"}}}"#);

    // Files outside LFS aren't listed.
    repo.git(["commit", "-m", "file1.dat -> file2.dat"]).ok();
    repo.write("test1.txt", "hi\n");
    repo.git(["add", "test1.txt"]).ok();
    json(r#"{"files":{}}"#);
}

#[test]
fn status_in_a_sub_directory() {
    let t = Test::new();
    let repo = tracked(&t, "status-sub-directory");
    repo.write("file.dat", "asdf");
    std::fs::create_dir(repo.path().join("dir")).unwrap();
    repo.git(["add", ".gitattributes", "file.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.write("file.dat", "ASDF");

    let run = repo.at("dir").lfs(["status"]).ok();
    assert_output(
        &run,
        &expected(
            None,
            &[],
            &["../file.dat (LFS: f0e4c2f -> File: 99b3bcf)".into()],
        ),
    );
}

/// Paths are relative to the current directory: plain for a file in it,
/// and through `..` for one above it or beside it.
#[test]
fn status_in_a_nested_sub_directory() {
    let t = Test::new();
    let repo = tracked(&t, "status-nested-sub-directory");
    repo.write("above.dat", "asdf");
    repo.git(["add", ".gitattributes", "above.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.write("above.dat", "ASDF");
    for file in [
        "sub/deep/here.dat",
        "sub/deep/below/it.dat",
        "sub/beside/it.dat",
    ] {
        repo.write(file, file);
    }
    repo.git(["add", "sub"]).ok();

    let run = repo.at("sub/deep").lfs(["status"]).ok();
    let staged = ["../beside/it.dat", "below/it.dat", "here.dat"];
    let files = [
        "sub/beside/it.dat",
        "sub/deep/below/it.dat",
        "sub/deep/here.dat",
    ];
    let staged: Vec<String> = staged
        .iter()
        .zip(files)
        .map(|(shown, file)| format!("{shown} (LFS: {})", short(file)))
        .collect();
    assert_output(
        &run,
        &expected(
            None,
            &staged,
            &["../../above.dat (LFS: f0e4c2f -> File: 99b3bcf)".into()],
        ),
    );
}

#[test]
fn status_outside_git_repository() {
    let t = Test::new();
    let run = t.command(t.dir(), git_lfs()).args(["status"]).run();
    assert_eq!(run.code(), Some(128), "{run}");
    assert!(run.stdout().contains("Not in a Git repository"), "{run}");
}

/// Without a commit, there's no branch line.
#[test]
fn status_before_initial_commit() {
    let t = Test::new();
    let repo = tracked(&t, "repo-initial");
    // Nothing to show isn't an error.
    repo.lfs(["status"]).ok();

    repo.write("file1.dat", "some data");
    repo.git(["add", "file1.dat"]).ok();
    let expected = expected(
        None,
        &[format!("file1.dat (LFS: {})", short("some data"))],
        &[],
    );
    let expected = expected.strip_prefix("On branch main\n").unwrap();
    assert_status(&repo, expected);
}

#[test]
fn status_shows_multiple_files_with_identical_contents() {
    let t = Test::new();
    let repo = tracked(&t, "uniq-status");
    repo.write("a.dat", "contents");
    repo.write("b.dat", "contents");
    repo.git(["add", "--all", "."]).ok();
    let run = repo.lfs(["status"]).ok();
    assert_eq!(run.count("a.dat"), 1, "{run}");
    assert_eq!(run.count("b.dat"), 1, "{run}");
}

/// A new repository `name` with `*.dat` tracked and committed.
fn committed<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = tracked(t, name);
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo
}

#[test]
fn status_shows_multiple_copies_of_partially_staged_files() {
    let t = Test::new();
    let repo = committed(&t, "status-partially-staged");
    repo.write("a.dat", "part 1");
    repo.git(["add", "a.dat"]).ok();
    repo.write("a.dat", "part 2");
    assert_status(
        &repo,
        &expected(
            None,
            &[format!("a.dat (LFS: {})", short("part 1"))],
            &[format!("a.dat (File: {})", short("part 2"))],
        ),
    );
}

const CONTENTS: &str = "contents";
const CONTENTS_NEW: &str = "contents +extra";

#[test]
fn status_lfs_to_lfs_change() {
    let t = Test::new();
    let repo = t.remote_and_clone("status-lfs-to-lfs-change");
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "track *.dat files"]).ok();
    repo.write("a.dat", CONTENTS);
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.write("a.dat", CONTENTS_NEW);
    repo.git(["add", "a.dat"]).ok();

    let line = format!(
        "a.dat (LFS: {} -> LFS: {})",
        short(CONTENTS),
        short(CONTENTS_NEW)
    );
    assert_status(&repo, &expected(None, &[line], &[]));
}

/// A clone of the new remote `name` with `a.dat` committed outside LFS,
/// then `*.dat` tracked.
fn git_then_lfs<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.write("a.dat", CONTENTS);
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "track *.dat files"]).ok();
    repo
}

#[test]
fn status_git_to_lfs_change() {
    let t = Test::new();
    let repo = git_then_lfs(&t, "status-git-to-lfs-change");
    repo.write("a.dat", CONTENTS_NEW);
    repo.git(["add", "a.dat"]).ok();

    let line = format!(
        "a.dat (Git: {} -> LFS: {})",
        short(CONTENTS),
        short(CONTENTS_NEW)
    );
    assert_status(&repo, &expected(None, &[line], &[]));
}

/// Adding the file again in a clone converts it to LFS, as the clean
/// filter now applies.
#[test]
fn status_git_to_lfs_conversion() {
    let t = Test::new();
    let name = "status-git-to-lfs-conversion";
    let repo = git_then_lfs(&t, name);
    repo.git(["push", "origin", "main"]).ok();

    let clone = t.clone(name, &format!("{name}-2"));
    clone.git(["add", "a.dat"]).ok();
    let run = clone.lfs_command().args(["status"]).merged().run().ok();
    let line = format!(
        "a.dat (Git: {} -> LFS: {})",
        short(CONTENTS),
        short(CONTENTS)
    );
    assert_output(&run, &expected(Some(&[]), &[line], &[]));
}

#[test]
fn status_missing_objects() {
    let t = Test::new();
    let repo = tracked(&t, "status-missing-objects");
    repo.write("a.dat", "a");
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    // Remove the Git object for the file's contents, not its pointer.
    let blob = repo
        .git(["hash-object", "-t", "blob", "--", "a.dat"])
        .ok()
        .stdout();
    let blob = blob.trim();
    let path = repo
        .git_dir()
        .join("objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    let _ = std::fs::remove_file(path);

    // An unstaged change against a source that doesn't exist.
    repo.write("a.dat", "b");
    repo.git(["add", "a.dat"]).ok();
    repo.lfs(["status"])
        .ok()
        .has(&format!("a.dat (?: <missing> -> LFS: {})", short("b")));
}

/// A clone of the new remote `name`, with `*.dat` tracked and pushed, and
/// then `a.dat` committed.
fn unpushed<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.git(["push", "-u", "origin", "main"]).ok();
    repo.write("a.dat", "a");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a large file"]).ok();
    repo
}

#[test]
fn status_unpushed_objects() {
    let t = Test::new();
    let repo = unpushed(&t, "status-unpushed-objects");
    let pushed = [format!("a.dat ({})", oid("a"))];
    assert_status(&repo, &expected(Some(&pushed), &[], &[]));
}

/// We exit 1 here where upstream exits 128 (see NOTES.md). The shell test
/// only checks for failure.
#[test]
fn status_without_a_working_copy() {
    let t = Test::new();
    let name = "status-no-working-copy.git";
    t.command(t.dir(), "git")
        .args(["init", "--bare", name])
        .run()
        .ok();
    let run = t.repo(name).lfs_command().args(["status"]).merged().run();
    // Not checked by t-status, but upstream exits 128 here.
    assert_eq!(run.code(), Some(128), "{run}");
    assert_output(&run, "This operation must be run in a work tree.");
}

#[test]
fn status_deleted_files() {
    let t = Test::new();
    let repo = unpushed(&t, "status-deleted-files");
    repo.git(["rm", "a.dat"]).ok();
    let pushed = [format!("a.dat ({})", oid("a"))];
    let staged = [format!("a.dat (LFS: {} -> File: deleted)", short("a"))];
    assert_status(&repo, &expected(Some(&pushed), &staged, &[]));
}

#[test]
fn status_file_to_dir() {
    let t = Test::new();
    let repo = t.remote_and_clone("status-file-to-dir");
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.write("test", "file");
    repo.git(["add", "test"]).ok();
    repo.git(["commit", "-m", "add test"]).ok();

    repo.git(["rm", "test"]).ok();
    repo.write("test/a.dat", "a");
    repo.git(["add", "test"]).ok();
    repo.git(["commit", "-m", "add files"]).ok();
    repo.git(["reset", "HEAD~"]).ok();
    repo.git(["add", "test"]).ok();

    let staged = [
        format!("test (Git: {} -> File: deleted)", short("file")),
        format!("test/a.dat (LFS: {})", short("a")),
    ];
    assert_status(&repo, &expected(None, &staged, &[]));
}

/// A permission change isn't listed.
#[test]
fn status_permission_change() {
    let t = Test::new();
    let repo = t.remote_and_clone("status-permission-change");
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "track *.dat"]).ok();
    repo.write("a.dat", CONTENTS);
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();

    let path = repo.path().join("a.dat");
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o400);
    std::fs::set_permissions(&path, perms).unwrap();

    let run = repo.lfs_command().args(["status"]).merged().run().ok();
    assert_output(&run, &expected(None, &[], &[]));
}

/// In a SHA-256 repository, staged files show before the first commit, where
/// the empty tree stands in for `HEAD`.
#[test]
fn status_before_the_first_commit_in_a_sha256_repository() {
    let t = Test::new();
    let dir = t.dir().join("status-sha256");
    std::fs::create_dir(&dir).unwrap();
    t.command(&dir, "git")
        .args(["init", "--object-format=sha256"])
        .run()
        .ok();
    let repo = t.repo("status-sha256");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.git(["add", "a.dat", ".gitattributes"]).ok();

    repo.lfs(["status"]).ok().has("a.dat (LFS: ");
    repo.lfs(["ls-files"]).ok().has("a.dat");
}

/// On a detached HEAD, `status` names the commit as `git status` does.
/// Upstream prints "On branch HEAD".
#[test]
fn status_detached_head() {
    let t = Test::new();
    let repo = t.init("status-detached");
    repo.write("a.txt", "a\n");
    repo.commit_all("a");
    repo.git(["checkout", "-q", "--detach"]).ok();
    let short = repo.git(["rev-parse", "--short", "HEAD"]).ok().stdout();
    let run = repo.lfs(["status"]).ok();
    assert_eq!(
        run.stdout().lines().next(),
        Some(format!("HEAD detached at {}", short.trim()).as_str()),
        "{run}"
    );
}

/// A staged rename shows the old and new path, for an LFS file and a Git
/// file, in each output format. The plain output ends with a blank line.
#[test]
fn status_staged_rename() {
    let t = Test::new();
    let repo = tracked(&t, "status-rename");
    repo.write("a.dat", "hello\n");
    repo.write("p.txt", "plain\n");
    repo.commit_all("add files");
    std::fs::create_dir(repo.path().join("sub")).unwrap();
    repo.git(["mv", "a.dat", "sub/b.dat"]).ok();
    repo.git(["mv", "p.txt", "q.txt"]).ok();

    let lfs = &crate::harness::oid("hello\n")[..7];
    let git = &crate::harness::oid("plain\n")[..7];
    assert_eq!(
        repo.lfs(["status"]).ok().stdout(),
        format!(
            "On branch main\n\nObjects to be committed:\n\n\
             \tp.txt -> q.txt (Git: {git} -> Git: {git})\n\
             \ta.dat -> sub/b.dat (LFS: {lfs} -> LFS: {lfs})\n\
             \nObjects not staged for commit:\n\n\n"
        )
    );
    assert_eq!(
        repo.lfs(["status", "--porcelain"]).ok().stdout(),
        "R  p.txt -> q.txt\nR  a.dat -> sub/b.dat\n"
    );
    let json: serde_json::Value =
        serde_json::from_str(&repo.lfs(["status", "--json"]).ok().stdout()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "files": { "sub/b.dat": { "status": "R", "from": "a.dat" } } })
    );
}

/// A file whose name isn't ASCII is quoted as Git quotes it, as in
/// upstream, which takes the names Git prints. With `core.quotepath` off,
/// the name is printed with its bytes.
#[cfg(target_os = "linux")]
#[test]
fn status_a_file_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let repo = tracked(&t, "status-not-utf8");
    let name = OsStr::from_bytes(b"\xffa.dat");
    std::fs::write(repo.path().join(name), "a\n").unwrap();
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add a file"]).ok();
    std::fs::write(repo.path().join(name), "b\n").unwrap();
    repo.git(["add", "."]).ok();

    let run = repo.lfs(["status"]).ok();
    run.has(&format!("\t\"\\377a.dat\" (LFS: {} -> LFS: ", short("a\n")));
    let run = repo.lfs(["status", "--porcelain"]).ok();
    assert_eq!(run.stdout(), " M \"\\377a.dat\"\n", "{run}");
    let run = repo.lfs(["status", "--json"]).ok();
    assert_eq!(
        run.stdout(),
        "{\"files\":{\"\\\"\\\\377a.dat\\\"\":{\"status\":\"M\"}}}\n",
        "{run}"
    );
    let run = repo
        .git(["-c", "core.quotepath=false", "lfs", "status", "--porcelain"])
        .ok();
    assert_eq!(run.stdout_bytes(), b" M \xffa.dat\n", "{run}");
}

/// An unpushed file whose name isn't UTF-8 is listed with its bytes, as
/// upstream lists the names `git rev-list --objects` prints.
#[cfg(target_os = "linux")]
#[test]
fn status_an_unpushed_file_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let repo = unpushed(&t, "status-unpushed-not-utf8");
    std::fs::write(repo.path().join(OsStr::from_bytes(b"\xffb.dat")), "b").unwrap();
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add a file"]).ok();

    let run = repo.lfs(["status"]).ok();
    let line = [b"\t\xffb.dat (".as_slice(), oid("b").as_bytes(), b")\n"].concat();
    assert!(
        run.stdout_bytes().windows(line.len()).any(|w| w == line),
        "{run}"
    );
}

/// The upstream branch is named `origin/main` even when a local branch has
/// that name, and the objects are compared against the remote branch.
#[test]
fn status_names_the_upstream_branch_when_a_local_branch_has_its_name() {
    let t = Test::new();
    let repo = t.remote_with_file("status-upstream-name-clash", "a.dat");
    repo.git(["branch", "origin/main"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("b.dat", "b\n");
    repo.git(["add", ".gitattributes", "b.dat"]).ok();
    repo.git(["commit", "-m", "b"]).ok();

    repo.lfs(["status"])
        .ok()
        .has("Objects to be pushed to origin/main:")
        .has(&format!("b.dat ({})", oid("b\n")))
        .lacks("a.dat (");
}

/// With the gitoxide backend, `status` compares `HEAD` with the index and
/// the working tree without `git diff-index`.
#[cfg(unix)]
#[test]
fn status_with_gitoxide_runs_no_diff_index() {
    if !gitoxide() {
        return;
    }
    let t = Test::new();
    let repo = t.init("status-gitoxide-diff-index");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.write("b.dat", "b\n");
    repo.commit_all("add a.dat and b.dat");
    repo.write("a.dat", "staged\n");
    repo.git(["add", "a.dat"]).ok();
    repo.write("b.dat", "unstaged\n");
    repo.git(["mv", "a.dat", "c.dat"]).ok();
    let log = git_runs(&t, &repo, &["status"]);
    let runs = runs_of(&log, "diff-index");
    assert!(runs.is_empty(), "git diff-index ran:\n{}", runs.join("\n"));
}

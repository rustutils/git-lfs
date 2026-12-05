//! `t-standalone-file.sh`.
//!
//! A remote with a `file://` URL, or a local path, uses the built-in
//! `lfs-standalone-file` adapter, which reads and writes the other
//! repository's objects directly.

use std::path::Path;

use crate::harness::{Commit, Repo, Run, Test, sized};

/// Clone the server's bare repository `name` straight from its directory,
/// with `suffix` after the path, into `name`.
fn local_clone<'a>(t: &'a Test, name: &str, suffix: &str) -> Repo<'a> {
    t.remote(name);
    let path = t.dir().join("remote").join(format!("{name}.git"));
    t.repo("")
        .git(["clone", &format!("{}{suffix}", path.display()), name])
        .ok();
    t.repo(name)
}

/// Contents of `size` bytes for `path` in commit `n`.
fn data(path: &str, n: usize, size: usize) -> String {
    sized(&format!("{path} {n}"), size)
}

/// Track `*.dat`, and commit 12 objects on the new branch `test`.
fn commit_history(repo: &Repo) {
    repo.lfs(["track", "*.dat"]).ok().has("Tracking \"*.dat\"");
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "Tracking"]).ok();
    repo.git(["checkout", "-b", "test"]).ok();

    let commits: [(u32, &[(&str, usize)]); 4] = [
        (10, &[("file1.dat", 1024), ("file2.dat", 750)]),
        (
            7,
            &[("file1.dat", 1050), ("file3.dat", 660), ("file4.dat", 230)],
        ),
        (5, &[("file5.dat", 1200), ("file6.dat", 300)]),
        (
            2,
            &[
                ("file3.dat", 120),
                ("file5.dat", 450),
                ("file7.dat", 520),
                ("file8.dat", 2048),
            ],
        ),
    ];
    let history: Vec<Commit> = commits
        .iter()
        .enumerate()
        .map(|(n, (days, files))| {
            let mut commit = Commit::new().days_ago(*days);
            if n == 0 {
                commit = commit.file("verify.dat", "send-verify-action");
            }
            for (path, size) in *files {
                commit = commit.file(path, data(path, n, *size));
            }
            commit
        })
        .collect();
    repo.add_commits(&history);
}

/// Run `program` with `args` in `dir` with transfer tracing.
fn traced(dir: &Repo, program: &str, args: &[&str]) -> Run {
    dir.command(program)
        .args(args)
        .env("GIT_TRACE", "1")
        .env("GIT_TRANSFER_TRACE", "1")
        .merged()
        .run()
}

fn traced_lfs(dir: &Repo, args: &[&str]) -> Run {
    traced(dir, &crate::harness::git_lfs().to_string_lossy(), args)
}

const STARTED: &str = "xfer: started custom adapter process";

/// Push `test` through the standalone adapter, without verifying locks.
/// Ours doesn't trace a `locks/verify` request it can't make, so this also
/// checks for the warning it prints instead.
fn push_standalone(repo: &Repo) {
    let run = traced(repo, "git", &["push", "origin", "test"])
        .ok()
        .has(STARTED)
        .has("Uploading LFS objects: 100% (12/12)")
        .lacks("locking API");
    let output = run.output();
    assert!(
        !output.lines().any(|l| l.ends_with("locks/verify")),
        "{run}"
    );
}

/// The object files under `git_dir`'s `lfs/objects`, relative to
/// `git_dir`, sorted.
fn object_files(git_dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
    let mut out = Vec::new();
    walk(&git_dir.join("lfs/objects"), git_dir, &mut out);
    out.sort();
    out
}

/// Push to the repository whose Git directory is `git_dir`, and fetch
/// everything back.
fn assert_upload_download(repo: &Repo, git_dir: &Path) {
    commit_history(repo);
    push_standalone(repo);
    let ours = object_files(&repo.git_dir());
    assert_eq!(ours.len(), 12);
    assert_eq!(ours, object_files(git_dir));

    std::fs::remove_dir_all(repo.git_dir().join("lfs/objects")).unwrap();
    traced_lfs(repo, &["fetch", "--all"]).ok();
    assert_eq!(object_files(&repo.git_dir()).len(), 12);
}

#[test]
fn standalone_file_upload_download_bare() {
    let t = Test::new();
    let name = "standalone-file-upload-download-bare";
    let other = format!("{name}-2.git");
    t.repo("").git(["init", "--bare", &other]).ok();
    let git_dir = t.dir().join(&other);
    let repo = local_clone(&t, name, "");
    repo.git([
        "remote",
        "set-url",
        "origin",
        &format!("file://{}", git_dir.display()),
    ])
    .ok();

    assert_upload_download(&repo, &git_dir);
}

#[test]
fn standalone_file_upload_download_non_bare() {
    let t = Test::new();
    let name = "standalone-file-upload-download-non-bare";
    let other = format!("{name}-2.git");
    t.repo("").git(["init", &other]).ok();
    let work = t.dir().join(&other);
    let repo = local_clone(&t, name, "");
    repo.git([
        "remote",
        "set-url",
        "origin",
        &format!("file://{}", work.display()),
    ])
    .ok();

    assert_upload_download(&repo, &work.join(".git"));
}

/// The other objects still download, but the fetch fails.
#[test]
fn standalone_file_download_missing_file() {
    let t = Test::new();
    let name = "standalone-file-download-missing-file";
    let other = t.dir().join(format!("{name}-2.git"));
    t.repo("")
        .git(["init", "--bare", other.to_str().unwrap()])
        .ok();
    let repo = local_clone(&t, name, "");
    repo.git([
        "remote",
        "set-url",
        "origin",
        &format!("file://{}", other.display()),
    ])
    .ok();
    commit_history(&repo);
    push_standalone(&repo);

    let theirs = object_files(&other);
    std::fs::remove_file(other.join(&theirs[0])).unwrap();
    std::fs::remove_dir_all(repo.git_dir().join("lfs/objects")).unwrap();

    traced_lfs(&repo, &["fetch", "--all"]).fails();

    assert_eq!(object_files(&repo.git_dir()).len(), 11);
}

#[test]
fn standalone_file_clone() {
    let t = Test::new();
    let name = "standalone-file-clone";
    let repo = local_clone(&t, name, "");
    commit_history(&repo);

    traced(
        &t.repo(""),
        "git",
        &[
            "clone",
            &format!("file://{}", repo.path().display()),
            "repo3",
        ],
    )
    .ok()
    .has(STARTED);
}

/// Clone `repo` by its absolute path, that clone by a relative one, and
/// `repo` by its absolute path again, each with `suffix`. The shell's
/// third clone uses a native path, the same as the first here.
fn assert_local_path_clones(t: &Test, repo: &Repo, name: &str, suffix: &str) {
    commit_history(repo);
    let first = format!("{name}-repo1");
    let sources = [
        format!("{}{suffix}", repo.path().display()),
        format!("{first}{suffix}"),
        format!("{}{suffix}", repo.path().display()),
    ];
    for (n, source) in sources.iter().enumerate() {
        let dir = format!("{name}-repo{}", n + 1);
        traced(&t.repo(""), "git", &["clone", source, &dir])
            .ok()
            .has(STARTED);
        t.repo(&dir).lfs(["fsck"]).ok();
    }
}

#[test]
fn standalone_file_local_path() {
    let t = Test::new();
    let name = "standalone-file-local-path";
    let repo = local_clone(&t, name, "");
    assert_local_path_clones(&t, &repo, name, "");
}

/// The shell's clones use `$suffix`, which it never sets, so only the
/// first clone has a trailing slash.
#[test]
fn standalone_file_local_path_trailing_slash() {
    let t = Test::new();
    let name = "standalone-file-local-path-trailing-slash";
    let repo = local_clone(&t, name, "/");
    assert_local_path_clones(&t, &repo, name, "");
}

/// Initialize the bare repository `dir` and return its path.
fn bare(t: &Test, dir: &str) -> std::path::PathBuf {
    t.repo("").git(["init", "--bare", dir]).ok();
    t.dir().join(dir)
}

fn file_url(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// `lfs.url` wins over the remote's URL.
#[test]
fn standalone_file_lfs_url_file_url() {
    let t = Test::new();
    let name = "standalone-file-lfsurl";
    let repo = local_clone(&t, name, "");
    let other = bare(&t, &format!("{name}-2.git"));
    let wrong = bare(&t, &format!("{name}-3.git"));
    repo.git(["remote", "set-url", "origin", &file_url(&wrong)])
        .ok();
    repo.git(["config", "lfs.url", &file_url(&other)]).ok();
    commit_history(&repo);

    push_standalone(&repo);

    assert_eq!(object_files(&wrong), Vec::<String>::new());
    assert_eq!(object_files(&other).len(), 12);
}

/// An HTTP `lfs.url` uses the server, not the adapter.
#[test]
fn standalone_file_lfs_url_http_url() {
    let t = Test::new();
    let name = "standalone-file-lfsurl-http";
    let repo = t.remote_and_clone(name);
    let wrong = bare(&t, &format!("{name}-2.git"));
    repo.git(["remote", "set-url", "origin", &file_url(&wrong)])
        .ok();
    repo.git(["config", "lfs.url", &t.endpoint(name)]).ok();
    commit_history(&repo);
    let server = t.remote_url(name);

    traced(&repo, "git", &["push", "origin", "test"])
        .ok()
        .lacks(STARTED)
        .has(&server);
    assert_eq!(object_files(&wrong), Vec::<String>::new());

    std::fs::remove_dir_all(repo.git_dir().join("lfs/objects")).unwrap();
    traced_lfs(&repo, &["fetch", "--all"])
        .ok()
        .lacks(STARTED)
        .has(&server);
    repo.lfs(["fsck"]).ok();
}

/// The remote is a directory, but not a repository.
#[test]
fn standalone_file_error() {
    let t = Test::new();
    let name = "standalone-file-error";
    let repo = t.remote_and_clone(name);
    let other = t.dir().join(format!("{name}-2.git"));
    std::fs::create_dir(&other).unwrap();
    repo.git(["remote", "set-url", "origin", &file_url(&other)])
        .ok();
    commit_history(&repo);

    let run = repo.git(["push", "origin", "test"]).fails();

    let stderr = run.stderr();
    assert!(
        stderr.lines().any(|l| l
            .find("not")
            .is_some_and(|i| l[i..].contains("a git repository"))),
        "{run}"
    );
}

/// `standalone-file` outside a repository says so and exits 128. Upstream
/// runs it anyway, as NOTES.md records.
#[test]
fn standalone_file_outside_git_repository() {
    let t = Test::new();
    let outside = t.repo("outside");
    std::fs::create_dir(outside.path()).unwrap();
    let run = outside.lfs_command().args(["standalone-file"]).run();
    assert_eq!(run.code(), Some(128), "{run}");
    assert_eq!(run.stdout(), "Not in a Git repository.\n", "{run}");
}

/// `git lfs push` to a `file://` URL, rather than a remote's name, copies
/// the objects into that repository.
#[test]
fn standalone_file_push_to_a_file_url() {
    let t = Test::new();
    let name = "standalone-file-push-url";
    let repo = local_clone(&t, name, "");
    let other = bare(&t, &format!("{name}-2.git"));
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");

    repo.lfs(["push", &file_url(&other), "main"]).ok();
    let a = crate::harness::oid("a\n");
    assert_eq!(
        object_files(&other),
        [format!("lfs/objects/{}/{}/{a}", &a[..2], &a[2..4])]
    );
}

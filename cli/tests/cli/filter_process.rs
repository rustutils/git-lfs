//! `t-filter-process.sh`.
//!
//! The shell suite skips itself with Git older than 2.11, which lacks the
//! filter protocol. These assume a newer Git.
//!
//! "ignore file size on disk when cleaning" puts upstream's
//! `lfstest-badlocalfile` between Git and the filter, to empty the file
//! while Git sends it. Here the test talks to the filter itself, with the
//! file already empty.
//!
//! The two large-file tests at the end aren't from the shell suite, whose
//! files all fit in one packet.

use crate::harness::{Repo, Test, oid, pointer, sized};

/// Upstream's largest pointer, from `lfstest-getlimit --max-pointer-size`.
const MAX_POINTER_SIZE: usize = 1024;

/// Git's largest pkt-line, from `lfstest-getlimit --max-pktline-len`.
const MAX_PKTLINE_LEN: usize = 65520;

/// `git` with the filter settings that make it use `filter-process`, as
/// the shell tests pass with `-c`.
const FILTER_PROCESS_ONLY: [&str; 8] = [
    "-c",
    "filter.lfs.process=git-lfs filter-process",
    "-c",
    "filter.lfs.clean=false",
    "-c",
    "filter.lfs.smudge=false",
    "-c",
    "filter.lfs.required=true",
];

/// Clone the remote repository `name` into `dir` with only
/// `filter-process` configured.
fn clone_with_filter_process<'a>(t: &'a Test, name: &str, dir: &str) -> Repo<'a> {
    t.repo("")
        .git(
            FILTER_PROCESS_ONLY
                .iter()
                .copied()
                .chain(["clone", &t.remote_url(name), dir]),
        )
        .ok();
    t.repo(dir)
}

/// The remote repository `name`, cloned into `dir`, with `*.dat` tracked
/// and `a.dat` on `main` and `b.dat` on `b`, which is checked out.
fn branches_a_and_b<'a>(t: &'a Test, name: &str, dir: &str) -> Repo<'a> {
    t.remote(name);
    let repo = t.clone(name, dir);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.write("a.dat", "contents_a");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.git(["checkout", "-b", "b"]).ok();
    repo.write("b.dat", "contents_b");
    repo.git(["add", "b.dat"]).ok();
    repo.git(["commit", "-m", "add b.dat"]).ok();
    repo
}

/// The current branch's name.
fn branch(repo: &Repo) -> String {
    repo.git(["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .stdout()
        .trim_end()
        .to_owned()
}

#[test]
fn filter_process_checking_out_a_branch() {
    let t = Test::new();
    let name = "filter_process_checkout";
    let repo = branches_a_and_b(&t, name, "repo");
    repo.git(["push", "origin", "--all"]).ok();

    let clone = clone_with_filter_process(&t, name, &format!("{name}-assert"));

    assert_eq!(branch(&clone), "main");
    assert_eq!(clone.read("a.dat"), "contents_a");
    clone.assert_pointer("main", "a.dat", &oid("contents_a"), 10);
    clone.git(["checkout", "b"]).ok();
    assert_eq!(branch(&clone), "b");
    assert_eq!(clone.read("b.dat"), "contents_b");
    clone.assert_pointer("b", "b.dat", &oid("contents_b"), 10);
}

#[test]
fn filter_process_include_exclude() {
    let t = Test::new();
    let name = "t-filter-process-includeexclude";
    t.remote(name);
    let repo = t.clone(name, name);
    repo.lfs(["track", "*.dat"]).ok();
    for path in ["a.dat", "foo/a.dat", "foo/bar/a.dat"] {
        repo.write(path, "contents_a");
    }
    repo.git(["add", ".gitattributes", "a.dat", "foo"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.git(["push", "origin", "main"]).ok();
    t.git_config_global("lfs.fetchinclude", "/foo");
    t.git_config_global("lfs.fetchexclude", "/foo/bar");

    let clone = clone_with_filter_process(&t, name, &format!("{name}-assert"));

    let a = oid("contents_a");
    assert_eq!(clone.read("a.dat"), pointer(&a, 10));
    assert_eq!(clone.read("foo/a.dat"), "contents_a");
    assert_eq!(clone.read("foo/bar/a.dat"), pointer(&a, 10));
    for path in ["a.dat", "foo/a.dat", "foo/bar/a.dat"] {
        clone.assert_pointer("main", path, &a, 10);
    }
}

#[test]
fn filter_process_adding_a_file() {
    let t = Test::new();
    let name = "filter_process_add";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.write("a.dat", "contents");

    repo.git(["add", "a.dat"]).ok();

    let staged = repo.git(["cat-file", "-p", ":a.dat"]).ok().stdout();
    assert_eq!(staged, pointer(&oid("contents"), 8));
}

#[test]
fn filter_process_pointer_extension() {
    let t = Test::new();
    let repo = t.init("filter-process-pointer-extension");
    // So Git uses `filter.lfs.process`.
    repo.git(["config", "--global", "--unset", "filter.lfs.clean"])
        .ok();
    repo.git(["config", "--global", "--unset", "filter.lfs.smudge"])
        .ok();
    let log = repo.case_inverter_extension();
    repo.lfs(["track", "*.dat"]).ok();
    let contents = "abc\ndef";
    let inverted = "ABC\nDEF";
    repo.write("dir1/abc.dat", contents);
    repo.git(["add", ".gitattributes", "dir1"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    let staged = repo.git(["cat-file", "-p", ":dir1/abc.dat"]).ok().stdout();
    assert_eq!(
        staged,
        format!(
            "version https://git-lfs.github.com/spec/v1\n\
             ext-0-caseinverter sha256:{}\n\
             oid sha256:{}\n\
             size 7\n",
            oid(contents),
            oid(inverted)
        )
    );
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("clean: dir1/abc.dat"), "{logged}");
    repo.assert_local_object(&oid(inverted), 7);

    // Checked out from the top, then from a subdirectory.
    for dir in ["", "dir2"] {
        std::fs::remove_dir_all(repo.path().join("dir1")).unwrap();
        std::fs::remove_file(&log).unwrap();
        let cwd = if dir.is_empty() {
            repo.at("")
        } else {
            std::fs::create_dir_all(repo.path().join(dir)).unwrap();
            repo.at(dir)
        };
        let pathspec = if dir.is_empty() { "." } else { ".." };

        cwd.git(["checkout", "--", pathspec]).ok();

        assert_eq!(repo.read("dir1/abc.dat"), contents, "from {dir:?}");
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(logged.contains("smudge: dir1/abc.dat"), "{logged}");
    }
}

/// A file as large as a read buffer (upstream's issue 1697).
#[test]
fn filter_process_non_pointer_file_of_maximum_pointer_size() {
    let t = Test::new();
    let repo = t.init("repo-file-max-pointer-size");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("first.dat", vec![0u8; MAX_POINTER_SIZE]);
    repo.write("second.dat", "any contents");

    repo.git(["add", "."]).ok();
}

/// `git hash-object --stdin --path` runs the filter on stdin, whatever is
/// on disk at the path (upstream's issue 3884).
#[test]
fn filter_process_hash_object_stdin_path_does_not_hang() {
    let t = Test::new();
    let repo = t.init("repo-hash-object");
    repo.lfs(["track", "*.dat"]).ok();
    let hash_pointer = |contents: &[u8]| {
        repo.command("git")
            .args(["hash-object", "--stdin"])
            .stdin(pointer(&oid(contents), contents.len()))
            .run()
            .ok()
            .stdout()
    };
    let hash_at = |path: &str, contents: &[u8]| {
        repo.command("git")
            .args(["hash-object", "--path", path, "--stdin"])
            .stdin(contents.to_vec())
            .run()
            .ok()
            .stdout()
    };
    repo.write("first.dat", vec![0u8; MAX_POINTER_SIZE * 1000 / 1024]);
    repo.write("second.dat", "a\n");

    // Longer than the input, shorter, and absent.
    let expected = hash_pointer(b"test");
    for path in ["first.dat", "second.dat", "third.dat"] {
        assert_eq!(hash_at(path, b"test"), expected, "{path}");
    }

    // Larger than a pkt-line.
    let large = vec![0u8; MAX_PKTLINE_LEN + MAX_POINTER_SIZE + 1];
    repo.write("large.dat", &large);
    assert_eq!(hash_at("large.dat", &large), hash_pointer(&large));

    repo.git(["add", "."]).ok();
}

#[test]
fn filter_process_checking_out_a_branch_with_skip_smudge_and_checkout_index() {
    let t = Test::new();
    let repo = branches_a_and_b(&t, "filter-process-skip-smudge-checkout-index", "repo");
    repo.lfs(["install", "--local", "--skip-smudge"]).ok();
    repo.git(["checkout", "main"]).ok();

    std::fs::remove_file(repo.path().join("a.dat")).unwrap();
    repo.git(["checkout-index", "-af"]).ok();
    repo.lfs(["pointer", "--check", "--file", "a.dat"]).ok();
    repo.assert_pointer("main", "a.dat", &oid("contents_a"), 10);

    repo.git(["checkout", "b"]).ok();
    for path in ["a.dat", "b.dat"] {
        std::fs::remove_file(repo.path().join(path)).unwrap();
    }
    repo.git(["checkout-index", "-af"]).ok();
    repo.lfs(["pointer", "--check", "--file", "a.dat"]).ok();
    repo.lfs(["pointer", "--check", "--file", "b.dat"]).ok();
    repo.assert_pointer("b", "b.dat", &oid("contents_b"), 10);
}

/// One pkt-line holding `data`.
fn pkt(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:04x}", data.len() + 4).into_bytes();
    out.extend_from_slice(data);
    out
}

const FLUSH: &[u8] = b"0000";

/// Split `stream` into pkt-lines, with `None` for each flush.
fn pkts(mut stream: &[u8]) -> Vec<Option<Vec<u8>>> {
    let mut out = Vec::new();
    while !stream.is_empty() {
        let len = usize::from_str_radix(std::str::from_utf8(&stream[..4]).unwrap(), 16).unwrap();
        if len == 0 {
            out.push(None);
            stream = &stream[4..];
        } else {
            out.push(Some(stream[4..len].to_vec()));
            stream = &stream[len..];
        }
    }
    out
}

/// `git archive` runs the filter on files that are already downloaded, so
/// it has no reason to connect to the server.
#[test]
fn filter_process_git_archive_does_not_invoke_ssh() {
    let t = Test::new();
    t.pure_ssh();
    let name = "filter-process-archive";
    let repo = t.remote_and_clone(name);
    let url = t.ssh_remote(name);
    repo.git(["config", "lfs.url", &url]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("test.dat", "test");
    repo.git(["add", ".gitattributes", "test.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo.git(["push", "origin", "main"]).ok();

    let dir = format!("{name}-2");
    let run = t
        .command(t.dir(), "git")
        .args(["clone", &url, &dir])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok();
    let repo_dir = format!("{name}.git");
    let execs = run.lines_with(&["lfs-ssh-echo", "git-lfs-transfer ", &repo_dir, " download"]);
    assert!(!execs.is_empty(), "{run}");

    t.repo(&dir)
        .command("git")
        .args(["archive", "-o", "foo.tar", "HEAD"])
        .env("GIT_TRACE", "1")
        .env("GIT_TRACE_PACKET", "1")
        .merged()
        .run()
        .ok()
        .lacks("pure SSH");
}

/// The file on disk is smaller than what Git sends, and smaller than a
/// read buffer (upstream's PR 6011).
#[test]
fn filter_process_ignore_file_size_on_disk_when_cleaning() {
    let t = Test::new();
    let repo = t.remote_and_clone("filter-process-ignore-file-size");
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    let contents = vec![0u8; MAX_POINTER_SIZE * 2];
    repo.write("large.dat", "");

    let mut input = Vec::new();
    for line in [&b"git-filter-client\n"[..], b"version=2\n"] {
        input.extend(pkt(line));
    }
    input.extend(FLUSH);
    for line in [&b"capability=clean\n"[..], b"capability=smudge\n"] {
        input.extend(pkt(line));
    }
    input.extend(FLUSH);
    for line in [&b"command=clean\n"[..], b"pathname=large.dat\n"] {
        input.extend(pkt(line));
    }
    input.extend(FLUSH);
    input.extend(pkt(&contents));
    input.extend(FLUSH);
    let run = repo
        .lfs_command()
        .args(["filter-process"])
        .stdin(input)
        .run()
        .ok();

    assert!(!run.stderr().contains("unknown command"), "{run}");
    // After the handshake's two flushes: the status, then the content.
    let lines = pkts(run.stdout().as_bytes());
    let mut flushes = lines.iter().enumerate().filter(|(_, l)| l.is_none());
    let start = flushes.nth(1).expect("no handshake").0 + 1;
    let response = &lines[start..];
    assert_eq!(
        response[0].as_deref(),
        Some(&b"status=success\n"[..]),
        "{run}"
    );
    assert_eq!(response[1], None, "{run}");
    let content: Vec<u8> = response[2..]
        .iter()
        .map_while(|l| l.clone())
        .flatten()
        .collect();
    assert_eq!(
        String::from_utf8(content).unwrap(),
        pointer(&oid(&contents), contents.len())
    );
}

/// Run `git` with `args` and only `filter-process` configured.
fn git_with_filter_process(repo: &Repo, args: &[&str]) -> crate::harness::Run {
    repo.command("git")
        .args(FILTER_PROCESS_ONLY)
        .args(args)
        .merged()
        .run()
}

/// A file of many packets goes through Git's `add` and `checkout`
/// unchanged. The filter reads it as Git sends it.
#[test]
fn filter_process_large_file() {
    let t = Test::new();
    let repo = t.init("filter-process-large");
    repo.lfs(["track", "*.dat"]).ok();
    let contents = sized("large", 5 * 1024 * 1024);
    repo.write("large.dat", &contents);

    git_with_filter_process(&repo, &["add", ".gitattributes", "large.dat"]).ok();
    repo.git(["commit", "-m", "add large.dat"]).ok();
    repo.assert_pointer("main", "large.dat", &oid(&contents), contents.len());
    repo.assert_local_object(&oid(&contents), contents.len());

    std::fs::remove_file(repo.path().join("large.dat")).unwrap();
    git_with_filter_process(&repo, &["checkout", "--", "large.dat"]).ok();
    assert!(repo.read("large.dat") == contents);
}

/// A large file that was committed before it was tracked isn't a pointer,
/// so the smudge filter gives it back as it is. Git sends all of it before
/// reading the reply, so the filter must take it all in first.
#[test]
fn filter_process_large_file_that_is_not_a_pointer() {
    let t = Test::new();
    let repo = t.init("filter-process-large-not-a-pointer");
    let contents = sized("large", 3 * 1024 * 1024);
    repo.write("large.dat", &contents);
    repo.git(["add", "large.dat"]).ok();
    repo.git(["commit", "-m", "add large.dat"]).ok();
    repo.write(
        ".gitattributes",
        "*.dat filter=lfs diff=lfs merge=lfs -text\n",
    );

    std::fs::remove_file(repo.path().join("large.dat")).unwrap();
    git_with_filter_process(&repo, &["checkout", "--", "large.dat"])
        .ok()
        .has("Encountered 1 file that should have been a pointer, but wasn't:")
        .has("\tlarge.dat");
    assert!(repo.read("large.dat") == contents);
}

/// Git sends a file's name as the bytes it is, and one that isn't UTF-8 used to
/// end the whole session.
#[cfg(target_os = "linux")]
#[test]
fn filter_process_takes_a_file_name_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let repo = t.init("repo");
    repo.write(".gitattributes", "*.dat filter=lfs -text\n");
    // café.dat, in Latin-1.
    let name = OsStr::from_bytes(b"caf\xe9.dat");
    let file = repo.path().join(name);
    std::fs::write(&file, "contents\n").unwrap();

    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add"]).ok();
    repo.assert_local_object(&oid("contents\n"), 9);

    std::fs::remove_file(&file).unwrap();
    repo.command("git")
        .args(["checkout", "--"])
        .args([name])
        .run()
        .ok();
    assert_eq!(std::fs::read(&file).unwrap(), b"contents\n");
}

/// Git only learns that the filter failed, so the reason goes to stderr.
/// Upstream prints nothing.
#[test]
fn filter_process_says_why_a_clean_or_smudge_failed() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = t.init("repo");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "one"]).ok();
    let set_mode = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };

    // A smudge that can't read the object.
    let object = repo.local_object_path(&oid("a\n"));
    set_mode(&object, 0o000);
    std::fs::remove_file(repo.path().join("a.dat")).unwrap();
    let run = repo.git(["checkout", "--", "a.dat"]).fails();
    set_mode(&object, 0o644);
    run.has("a.dat").has("Permission denied").has("git-lfs: ");

    // A clean that can't store the object.
    repo.git(["checkout", "--", "a.dat"]).ok();
    let lfs = repo.git_dir().join("lfs");
    for dir in ["objects", "tmp"] {
        set_mode(&lfs.join(dir), 0o555);
    }
    repo.write("b.dat", "b\n");
    let run = repo.git(["add", "b.dat"]).fails();
    for dir in ["objects", "tmp"] {
        set_mode(&lfs.join(dir), 0o755);
    }
    run.has("b.dat").has("Permission denied").has("git-lfs: ");
}

/// Not in the shell suite: when Git lets the filter delay files, as in a
/// clone, the missing objects are downloaded in one batch, like upstream,
/// rather than one at a time.
#[test]
fn filter_process_downloads_delayed_files_in_one_batch() {
    let t = Test::new();
    let name = "filter_process_delay";
    t.remote(name);
    let repo = t.clone(name, "repo");
    repo.lfs(["track", "*.dat"]).ok();
    for f in ["a", "b", "c"] {
        repo.write(&format!("{f}.dat"), format!("contents_{f}"));
    }
    repo.commit_all("add three files");
    repo.git(["push", "origin", "main"]).ok();

    let dir = format!("{name}-assert");
    let run = t
        .repo("")
        .command("git")
        .args(
            FILTER_PROCESS_ONLY
                .iter()
                .copied()
                .chain(["clone", &t.remote_url(name), &dir]),
        )
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok();
    let batches = run.lines_with(&["tq: sending batch of size"]);
    assert_eq!(batches.len(), 1, "{run}");
    assert!(batches[0].ends_with("tq: sending batch of size 3"), "{run}");
    let clone = t.repo(&dir);
    for f in ["a", "b", "c"] {
        assert_eq!(clone.read(&format!("{f}.dat")), format!("contents_{f}"));
    }
}

/// Not in the shell suite: a file whose name isn't UTF-8 is delayed too,
/// and named back to Git exactly, as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn filter_process_delays_a_file_name_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let name = "filter_process_delay_not_utf8";
    t.remote(name);
    let repo = t.clone(name, "repo");
    repo.lfs(["track", "*.dat"]).ok();
    let file = OsStr::from_bytes(b"caf\xe9.dat");
    std::fs::write(repo.path().join(file), "coffee").unwrap();
    repo.write("a.dat", "contents_a");
    repo.commit_all("add two files");
    repo.git(["push", "origin", "main"]).ok();

    let dir = format!("{name}-assert");
    let run = t
        .repo("")
        .command("git")
        .args(
            FILTER_PROCESS_ONLY
                .iter()
                .copied()
                .chain(["clone", &t.remote_url(name), &dir]),
        )
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok();
    let batches = run.lines_with(&["tq: sending batch of size"]);
    assert_eq!(batches.len(), 1, "{run}");
    assert!(batches[0].ends_with("tq: sending batch of size 2"), "{run}");
    let clone = t.repo(&dir);
    assert_eq!(std::fs::read(clone.path().join(file)).unwrap(), b"coffee");
    assert_eq!(clone.read("a.dat"), "contents_a");
}

/// With `lfs.skipdownloaderrors`, a failed download gives Git the pointer,
/// so the checkout goes on. Without it, the checkout fails.
#[test]
fn filter_process_skips_download_errors_when_asked() {
    let t = Test::new();
    let repo = t.init("filter-process-skip-download-errors");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    repo.remove_local_objects();
    std::fs::remove_file(repo.path().join("a.dat")).unwrap();
    let refused = crate::harness::RefusedPort::new();
    let url = format!("http://127.0.0.1:{}/repo", refused.port());
    repo.git(["config", "lfs.url", &url]).ok();
    repo.git(["config", "lfs.transfer.maxretries", "1"]).ok();
    // The process filter is the one Git runs.
    let process = repo.git(["config", "filter.lfs.process"]).ok();
    assert_eq!(process.stdout().trim(), "git-lfs filter-process");

    repo.git(["checkout", "--", "a.dat"]).fails();

    repo.git(["config", "lfs.skipdownloaderrors", "true"]).ok();
    repo.git(["checkout", "--", "a.dat"]).ok();
    assert_eq!(repo.read("a.dat"), pointer(&oid("a\n"), 2));
}

/// With a character device such as `/dev/null` on stdin, `filter-process`
/// exits 1 without output, before it installs the hooks.
#[test]
fn filter_process_refuses_a_character_device_on_stdin() {
    let t = Test::new();
    let repo = t.init("filter-process-null-stdin");
    let run = repo
        .lfs_command()
        .args(["filter-process"])
        .null_stdin()
        .run();
    assert_eq!(run.code(), Some(1), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
    assert_eq!(
        run.stderr(),
        "Cannot read from STDIN: This command should be run by the Git filter process\n"
    );
    assert!(!repo.git_dir().join("hooks/pre-push").exists());
}

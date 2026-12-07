//! `t-smudge.sh`.
//!
//! "smudge with temp file" runs in the first test's clone. Here it sets up
//! its own. "smudge with large invalid pointer" isn't from the shell suite.

use crate::harness::{Repo, Run, Test, oid, pointer, sized};

/// The object ID of `smudge a\n`.
const A_OID: &str = "fcf5015df7a9089a7aa7fe74139d4b8f7d62e52d5a34f9a87aeffc8e8c668254";

/// Upstream's in-memory spool buffer, which the shell test gets from
/// `lfstest-getlimit --max-spool-mem-buffer-size`.
const MAX_SPOOL_MEM_BUFFER_SIZE: usize = 1024;

/// The pointer for `smudge a\n`.
fn a_pointer() -> String {
    pointer(A_OID, 9)
}

/// Run `git lfs smudge` with `args` in `repo`, with `stdin`.
fn run_smudge(repo: &Repo, args: &[&str], stdin: impl Into<Vec<u8>>) -> Run {
    repo.lfs_command()
        .args(["smudge"])
        .args(args)
        .stdin(stdin)
        .run()
}

/// The remote repository `name`, cloned into `dir`, with `a.dat` holding
/// `smudge a\n` committed. With `push`, it's pushed and the local objects
/// removed.
///
/// Before the push, smudge reads the object from the local store.
fn a_dat<'a>(t: &'a Test, name: &str, dir: &str, push: bool) -> Repo<'a> {
    t.remote(name);
    let repo = t.clone(name, dir);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "smudge a\n");
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    assert_eq!(
        run_smudge(&repo, &[], a_pointer()).ok().stdout(),
        "smudge a\n"
    );
    if push {
        repo.git(["push", "origin", "main"]).ok();
        repo.remove_local_objects();
    }
    repo
}

#[test]
fn smudge() {
    let t = Test::new();

    // Downloads it from the server.
    let repo = a_dat(&t, "t-smudge", "repo", true);

    assert_eq!(
        run_smudge(&repo, &[], a_pointer()).ok().stdout(),
        "smudge a\n"
    );
    // And keeps it.
    repo.assert_local_object(A_OID, 9);
}

/// Without a remote, `lfs.url` alone says where to download from.
#[test]
fn smudge_with_lfs_url_and_no_remote() {
    let t = Test::new();
    let name = "t-smudge-lfs-url";
    a_dat(&t, name, "pushed", true);
    let repo = t.init("no-remote");
    repo.git(["config", "lfs.url", &t.endpoint(name)]).ok();

    let run = run_smudge(&repo, &[], a_pointer()).ok();

    assert_eq!(run.stdout(), "smudge a\n");
    repo.assert_local_object(A_OID, 9);
}

/// Without a remote or `lfs.url`, smudging an object that isn't local
/// fails, naming the missing endpoint, and gives back the pointer.
#[test]
fn smudge_without_endpoint() {
    let t = Test::new();
    let repo = t.init("no-endpoint");

    let run = run_smudge(&repo, &[], a_pointer());

    assert_eq!(run.code(), Some(2), "{run}");
    assert_eq!(run.stdout(), a_pointer(), "{run}");
    assert!(
        run.stderr().ends_with(
            "can't find the LFS endpoint\n  \
             -> no LFS endpoint could be determined for remote \"origin\"\n"
        ),
        "{run}"
    );
}

/// When the server wants credentials and no helper has any, smudge fails
/// without prompting, and gives back the pointer.
#[test]
fn smudge_without_credentials() {
    let t = Test::new();
    let name = "requirecreds-smudge";
    t.write_creds("127.0.0.1", ":requirecreds:pass");
    let repo = a_dat(&t, name, "repo", true);
    t.git_config_global("credential.helper", "lfsnoop");

    let run = repo
        .lfs_command()
        .args(["smudge"])
        .stdin(a_pointer())
        .env("GIT_TERMINAL_PROMPT", "0")
        .run();

    assert_eq!(run.code(), Some(2), "{run}");
    assert_eq!(run.stdout(), a_pointer(), "{run}");
    let not_found = format!("Git credentials for {} not found", t.remote_url(name));
    assert!(run.stderr().contains(&not_found), "{run}");
    repo.refute_local_object(A_OID);
}

/// A leftover temporary file for the object doesn't get in the way.
#[test]
fn smudge_with_temp_file() {
    let t = Test::new();
    let repo = a_dat(&t, "t-smudge", "repo", true);
    repo.write(&format!(".git/lfs/tmp/objects/{A_OID}-1"), "");

    let run = repo
        .lfs_command()
        .args(["smudge"])
        .stdin(a_pointer())
        .env("GIT_TRACE", "5")
        .run()
        .ok();

    assert_eq!(run.stdout(), "smudge a\n");
}

/// Input that isn't a pointer comes out as it went in, also when it's more
/// than the in-memory spool buffer (upstream's PRs 1922, 1932, and 5617).
#[test]
fn smudge_with_invalid_pointer() {
    let t = Test::new();
    let repo = t.init("repo");
    let spool = sized("spool", MAX_SPOOL_MEM_BUFFER_SIZE * 2);

    for input in ["wat\n", "not a git-lfs file\n", "version \n", &spool] {
        let run = run_smudge(&repo, &[], input).ok();
        assert_eq!(run.stdout(), input);
    }
}

/// The same for a file too large for our own in-memory buffer, which goes
/// through a temporary file.
#[test]
fn smudge_with_large_invalid_pointer() {
    let t = Test::new();
    let repo = t.init("repo");
    let large = sized("large", 3 * 1024 * 1024);
    let run = run_smudge(&repo, &[], large.as_str()).ok();
    assert!(run.stdout() == large);
    // The temporary file is gone.
    let tmp = repo.git_dir().join("lfs/tmp");
    let left: Vec<_> = std::fs::read_dir(&tmp).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn smudge_with_pointer_extension() {
    let t = Test::new();
    let repo = t.init("smudge-pointer-extension");
    let log = repo.case_inverter_extension();
    repo.lfs(["track", "*.dat"]).ok();
    let contents = "abc\ndef";
    let inverted = "ABC\nDEF";
    repo.write("dir1/abc.dat", contents);
    repo.git(["add", ".gitattributes", "dir1"]).ok();
    repo.assert_local_object(&oid(inverted), 7);
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\n\
         ext-0-caseinverter sha256:{}\n\
         oid sha256:{}\n\
         size 7\n",
        oid(contents),
        oid(inverted)
    );

    let run = run_smudge(&repo, &["--", "dir1/abc.dat"], pointer).ok();

    assert_eq!(run.stdout(), contents);
    let log = std::fs::read_to_string(log).unwrap();
    assert!(log.contains("smudge: dir1/abc.dat"), "{log}");
}

/// Check that smudging `path` in `repo` downloads the object, or gives
/// back the pointer if `downloads` is false.
#[track_caller]
fn assert_smudges(repo: &Repo, path: &str, downloads: bool) {
    let run = run_smudge(repo, &[path], a_pointer()).ok();
    let expected = if downloads {
        "smudge a\n".to_owned()
    } else {
        a_pointer()
    };
    assert_eq!(run.stdout(), expected, "{path}");
}

#[test]
fn smudge_include_exclude() {
    let t = Test::new();
    let repo = a_dat(&t, "t-smudge-includeexclude", "includeexclude", true);

    repo.git(["config", "lfs.fetchexclude", "a*"]).ok();
    assert_smudges(&repo, "a.dat", false);

    repo.write("foo/a.dat", "smudge a\n");
    repo.write("foo/bar/a.dat", "smudge a\n");
    repo.git(["add", "foo"]).ok();
    repo.git(["commit", "-m", "add foo"]).ok();
    repo.git(["push", "origin", "main"]).ok();
    repo.remove_local_objects();
    repo.git(["config", "lfs.fetchinclude", "/foo"]).ok();
    repo.git(["config", "lfs.fetchexclude", "/foo/bar"]).ok();

    assert_smudges(&repo, "a.dat", false);
    assert_smudges(&repo, "foo/a.dat", true);
    assert_smudges(&repo, "foo/bar/a.dat", false);
}

/// Clone the remote repository `name` into `dir`, with `env` set.
fn clone_with<'a>(t: &'a Test, name: &str, dir: &str, env: &[(&str, &str)]) -> Repo<'a> {
    let mut cmd = t
        .command(t.dir(), "git")
        .args(["clone", &t.remote_url(name), dir]);
    for (key, value) in env {
        cmd = cmd.env(key, value);
    }
    cmd.run().ok();
    t.repo(dir)
}

#[test]
fn smudge_with_skip() {
    let t = Test::new();
    let name = "t-smudge-skip";
    let repo = a_dat(&t, name, "skip", true);

    // Skipping only stops downloads, so the local objects are gone.
    let run = repo
        .lfs_command()
        .args(["smudge"])
        .stdin(a_pointer())
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .run()
        .ok();
    assert_eq!(run.stdout(), a_pointer());

    // A clone with the variable set.
    let clone = clone_with(&t, name, "skip-clone-env", &[("GIT_LFS_SKIP_SMUDGE", "1")]);
    assert_eq!(clone.read("a.dat"), a_pointer());
    clone.lfs(["pull"]).ok();
    assert_eq!(clone.read("a.dat"), "smudge a\n");

    // Without it.
    let clone = clone_with(&t, name, "no-skip", &[]);
    assert_eq!(clone.read("a.dat"), "smudge a\n");

    // With `install --skip-smudge`.
    clone.lfs(["install", "--skip-smudge"]).ok();
    let skipped = clone_with(&t, name, "skip-clone-init", &[]);
    assert_eq!(skipped.read("a.dat"), a_pointer());
    skipped.lfs(["install", "--force"]).ok();
}

/// `GIT_LFS_SKIP_SMUDGE` is read as a boolean: only a true value skips.
#[test]
fn smudge_with_skip_values() {
    let t = Test::new();
    let repo = a_dat(&t, "t-smudge-skip-values", "skip-values", true);
    for (value, skips) in [
        ("no", false),
        ("false", false),
        ("0", false),
        ("off", false),
        ("yes", true),
    ] {
        repo.remove_local_objects();
        let run = repo
            .lfs_command()
            .args(["smudge"])
            .stdin(a_pointer())
            .env("GIT_LFS_SKIP_SMUDGE", value)
            .run()
            .ok();
        let expected = if skips {
            a_pointer()
        } else {
            "smudge a\n".into()
        };
        assert_eq!(run.stdout(), expected, "GIT_LFS_SKIP_SMUDGE={value}");
    }
}

#[test]
fn smudge_clone_with_include_exclude() {
    let t = Test::new();
    let name = "smudge_include_exclude";
    t.remote(name);
    let repo = t.clone(name, &format!("repo_{name}"));
    repo.lfs_command()
        .args(["track", "*.dat"])
        .merged()
        .run()
        .ok()
        .has("Tracking \"*.dat\"");
    let a = oid("a");
    repo.write("a.dat", "a");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add a.dat"])
        .ok()
        .has("main (root-commit)")
        .has("2 files changed")
        .has("create mode 100644 a.dat")
        .has("create mode 100644 .gitattributes");
    assert_eq!(repo.read("a.dat"), "a");
    repo.assert_local_object(&a, 1);
    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 1 B")
        .has("main -> main");
    t.assert_server_objects(name, &[&a], &[]);

    // The clone succeeds without downloading.
    let clone_dir = format!("clone_{name}");
    t.repo("")
        .git([
            "-c",
            "lfs.fetchexclude=a*",
            "clone",
            &t.remote_url(name),
            &clone_dir,
        ])
        .ok();
    t.repo(&clone_dir).refute_local_object(&a);
    std::fs::remove_dir_all(t.dir().join(&clone_dir)).unwrap();

    let b = oid("b");
    let c = oid("c");
    repo.write("foo/b.dat", "b");
    repo.write("foo/bar/c.dat", "c");
    repo.git(["add", "foo"]).ok();
    repo.git(["commit", "-m", "add foo"]).ok();
    repo.assert_local_object(&b, 1);
    repo.assert_local_object(&c, 1);
    repo.git(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&b, &c], &[]);

    t.git_config_global("lfs.fetchinclude", "/foo");
    t.git_config_global("lfs.fetchexclude", "/foo/bar");
    let clone = t.clone(name, &clone_dir);
    clone.refute_local_object(&a);
    clone.assert_local_object(&b, 1);
    clone.refute_local_object(&c);
}

#[test]
fn smudge_skip_download_failure() {
    let t = Test::new();
    let repo = a_dat(&t, "t-smudge-skipdownloadfail", "skipdownloadfail", true);
    repo.git(["remote", "set-url", "origin", "httpnope://nope.com/nope"])
        .ok();
    // Git LFS reads this URL as SSH to the host `httpnope`. Fail at once,
    // instead of waiting for that name to not resolve.
    repo.git(["config", "core.sshCommand", "false"]).ok();

    run_smudge(&repo, &["a.dat"], a_pointer()).fails();

    repo.git(["config", "lfs.skipdownloaderrors", "true"]).ok();
    let run = run_smudge(&repo, &["a.dat"], a_pointer()).ok();
    assert_eq!(run.stdout(), a_pointer());

    repo.git(["config", "--unset", "lfs.skipdownloaderrors"])
        .ok();
    repo.lfs_command()
        .args(["smudge", "a.dat"])
        .stdin(a_pointer())
        .env("GIT_LFS_SKIP_DOWNLOAD_ERRORS", "1")
        .run()
        .ok();
}

/// The only remote isn't `origin`, and there's no ref to say which to
/// use, so smudge uses that one.
#[test]
fn smudge_no_ref_non_origin() {
    let t = Test::new();
    let name = "t-smudge-no-ref-non-origin";
    let first = a_dat(&t, name, &format!("{name}-1"), false);
    first.git(["push", "origin", "main"]).ok();
    let main = first.rev_parse("main");

    let repo = t.init(name);
    repo.git(["config", "remote.random.url", &t.remote_url(name)])
        .ok();
    repo.git(["fetch", &t.remote_url(name)]).ok();
    repo.git(["checkout", &main]).ok();

    assert_eq!(repo.read("a.dat"), "smudge a\n");
}

/// With a character device such as `/dev/null` on stdin, `smudge`
/// exits 1 without output, before it installs the hooks.
#[test]
fn smudge_refuses_a_character_device_on_stdin() {
    let t = Test::new();
    let repo = t.init("smudge-null-stdin");
    let run = repo.lfs_command().args(["smudge"]).null_stdin().run();
    assert_eq!(run.code(), Some(1), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
    assert_eq!(
        run.stderr(),
        "Cannot read from STDIN: This command should be run by the Git 'smudge' filter\n"
    );
    assert!(!repo.git_dir().join("hooks/pre-push").exists());
}

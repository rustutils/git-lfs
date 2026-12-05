//! `t-custom-transfers.sh`.
//!
//! A repository named `custom-transfer-...` makes the server offer its
//! `testcustom` transfer. `lfstest-customadapter` and
//! `lfstest-standalonecustomadapter` are the adapters, from `tests/cmd`.

use std::path::Path;

use crate::harness::{Commit, Repo, Run, Test, oid, sized};

/// Run `git` with `args` and both traces.
fn traced(repo: &Repo<'_>, args: &[&str]) -> crate::harness::Cmd {
    repo.command("git")
        .args(args)
        .env("GIT_TRACE", "1")
        .env("GIT_TRANSFER_TRACE", "1")
        .merged()
}

#[test]
fn custom_transfer_wrong_path() {
    let t = Test::new();
    let repo = t.remote_and_clone("custom-transfer-wrong-path");
    repo.git([
        "config",
        "lfs.customtransfer.testcustom.path",
        "path-to-nothing",
    ])
    .ok();
    repo.lfs(["track", "*.dat"]).ok().has("Tracking \"*.dat\"");
    repo.write(
        "a.dat",
        "jksgdfljkgsdlkjafg lsjdgf alkjgsd lkfjag sldjkgf alkjsgdflkjagsd kljfg asdjgf kalsd",
    );
    repo.git(["add", "a.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();

    traced(&repo, &["push", "origin", "main"])
        .run()
        .fails()
        .has("xfer: adapter \"testcustom\" Begin()")
        .has("xfer: Aborting worker process");
}

/// Four commits with 12 objects between them, enough work for several
/// adapter processes.
fn add_objects(repo: &Repo<'_>) {
    let file = |commit: Commit, name: &str, size: usize| commit.file(name, sized(name, size));
    let mut commits = [
        Commit::new()
            .days_ago(10)
            .file("verify.dat", "send-verify-action"),
        Commit::new().days_ago(7),
        Commit::new().days_ago(5),
        Commit::new().days_ago(2),
    ];
    let files: [&[(&str, usize)]; 4] = [
        &[("file1.dat", 1024), ("file2.dat", 750)],
        &[("file1.dat", 1050), ("file3.dat", 660), ("file4.dat", 230)],
        &[("file5.dat", 1200), ("file6.dat", 300)],
        &[
            ("file3.dat", 120),
            ("file5.dat", 450),
            ("file7.dat", 520),
            ("file8.dat", 2048),
        ],
    ];
    for (commit, files) in commits.iter_mut().zip(files) {
        for (name, size) in files {
            *commit = file(std::mem::replace(commit, Commit::new()), name, *size);
        }
    }
    repo.add_commits(&commits);
}

/// The number of files under `dir`.
fn count_files(dir: &Path) -> usize {
    let entries = std::fs::read_dir(dir).unwrap();
    entries
        .map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() { count_files(&path) } else { 1 }
        })
        .sum()
}

#[track_caller]
fn assert_local_objects(repo: &Repo<'_>, count: usize) {
    assert_eq!(count_files(&repo.git_dir().join("lfs/objects")), count);
}

#[test]
fn custom_transfer_upload_download() {
    let t = Test::new();
    let repo = t.remote_and_clone("custom-transfer-upload-download");
    repo.git([
        "config",
        "lfs.customtransfer.testcustom.path",
        "lfstest-customadapter",
    ])
    .ok();
    repo.lfs(["track", "*.dat"]).ok().has("Tracking \"*.dat\"");
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "Tracking"]).ok();
    add_objects(&repo);

    traced(&repo, &["push", "origin", "main"])
        .run()
        .ok()
        .has("xfer: started custom adapter process")
        .has("xfer[lfstest-customadapter]:")
        .has("Uploading LFS objects: 100% (12/12)");

    repo.remove_local_objects();
    traced(&repo, &["lfs", "fetch", "--all"])
        .run()
        .ok()
        .has("xfer: started custom adapter process")
        .has("xfer[lfstest-customadapter]:")
        .has("Terminating test custom adapter gracefully");
    assert_local_objects(&repo, 12);
}

/// The adapter's process is kept from one batch to the next.
#[test]
fn custom_transfer_keeps_the_adapter_between_batches() {
    let t = Test::new();
    let repo = t.remote_and_clone("custom-transfer-batches");
    repo.git([
        "config",
        "lfs.customtransfer.testcustom.path",
        "lfstest-customadapter",
    ])
    .ok();
    repo.git(["config", "lfs.transfer.batchSize", "4"]).ok();
    repo.git(["config", "lfs.concurrentTransfers", "1"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "Tracking"]).ok();
    add_objects(&repo);

    let run = traced(&repo, &["push", "origin", "main"])
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (12/12)");
    assert_eq!(
        run.count("xfer: started custom adapter process"),
        1,
        "{run}"
    );
}

/// An adapter may write bytes that aren't UTF-8 to stderr, and what it writes
/// after them is still read.
#[cfg(unix)]
#[test]
fn custom_transfer_with_stderr_that_is_not_utf8() {
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    let repo = t.remote_and_clone("custom-transfer-stderr");
    let adapter = t.dir().join("latin1-adapter");
    std::fs::write(
        &adapter,
        "#!/bin/sh\nprintf 'caf\\351\\n' >&2\nexec lfstest-customadapter \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();
    repo.command("git")
        .args(["config", "lfs.customtransfer.testcustom.path"])
        .args([&adapter])
        .run()
        .ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "Tracking"]).ok();
    add_objects(&repo);

    let run = traced(&repo, &["push", "origin", "main"])
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (12/12)");
    let traced = run.count("xfer[latin1-adapter]:");
    assert!(traced > 1, "{traced} lines\n{run}");
}

/// Clone the new remote `name` from its directory, not through the server.
fn clone_from_directory<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    t.remote(name);
    let url = t.remote_dir(name);
    t.command(t.dir(), "git")
        .args(["clone".as_ref(), url.as_os_str(), name.as_ref()])
        .run()
        .ok();
    t.repo(name)
}

/// A standalone agent transfers objects without the server's batch API.
/// `lfstest-standalonecustomadapter` copies them to and from a directory.
/// `configure` selects it for the clone of `name`.
fn standalone(name: &str, configure: impl Fn(&Repo<'_>)) -> Run {
    let t = Test::new();
    let repo = clone_from_directory(&t, name);
    for (key, value) in [
        ("path", "lfstest-standalonecustomadapter"),
        ("concurrent", "false"),
    ] {
        let key = format!("lfs.customtransfer.testcustom.{key}");
        repo.git(["config", &key, value]).ok();
    }
    configure(&repo);
    let backup = repo.path().join(format!("test-{name}-backup"));
    std::fs::create_dir(&backup).unwrap();
    repo.lfs(["track", "*.dat"]).ok().has("Tracking \"*.dat\"");
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "Tracking"]).ok();
    add_objects(&repo);

    let run = traced(&repo, &["push", "origin", "main"])
        .env("TEST_STANDALONE_BACKUP_PATH", &backup)
        .run()
        .ok()
        .has("xfer: started custom adapter process")
        .has("xfer[lfstest-standalonecustomadapter]:")
        .has("Uploading LFS objects: 100% (12/12)");
    // A standalone agent doesn't verify locks.
    let verifies = run
        .output()
        .lines()
        .filter(|l| l.ends_with("locks/verify"))
        .count();
    assert_eq!(verifies, 0, "{run}");

    repo.remove_local_objects();
    let run = traced(&repo, &["lfs", "fetch", "--all"])
        .env("TEST_STANDALONE_BACKUP_PATH", &backup)
        .run()
        .ok()
        .has("xfer: started custom adapter process")
        .has("xfer[lfstest-standalonecustomadapter]:")
        .has("Terminating test custom adapter gracefully");
    assert_local_objects(&repo, 12);
    repo.lfs(["fsck"]).ok();
    run
}

#[test]
fn custom_transfer_standalone() {
    let configure = |repo: &Repo<'_>| {
        let args = "--arg1 '--arg2 --arg3' --arg4";
        repo.git(["config", "lfs.customtransfer.testcustom.args", args])
            .ok();
        repo.git(["config", "lfs.standalonetransferagent", "testcustom"])
            .ok();
    };
    standalone("custom-transfer-standalone", configure)
        .has("Saw argument \"--arg1\"")
        .has("Saw argument \"--arg2 --arg3\"")
        .has("Saw argument \"--arg4\"");
}

/// The agent set for a URL prefix of the LFS URL wins over the general one.
#[test]
fn custom_transfer_standalone_urlmatch() {
    let configure = |repo: &Repo<'_>| {
        for (key, value) in [
            (
                "remote.origin.lfsurl",
                "https://git.example.com/example/path/to/repo",
            ),
            (
                "lfs.https://git.example.com/example/path/.standalonetransferagent",
                "testcustom",
            ),
            ("lfs.standalonetransferagent", "invalid-agent"),
        ] {
            repo.git(["config", key, value]).ok();
        }
    };
    standalone("custom-transfer-standalone-urlmatch", configure);
}

const UNREGISTERED: &str = "not a registered custom transfer adapter";

/// Commit `file`, containing its name without the extension, in `repo`.
fn commit_bin(repo: &Repo<'_>, file: &str) -> String {
    let contents = file.strip_suffix(".bin").unwrap();
    repo.write(file, contents);
    repo.git(["add", file]).ok();
    repo.git(["commit", "-m", &format!("add {file}")]).ok();
    oid(contents)
}

/// With a `file://` remote, the internal `lfs-standalone-file` adapter can
/// be the standalone agent without any `lfs.customtransfer.*` settings.
#[test]
fn standalone_agent_without_custom_group_file_transfers_allowed() {
    let t = Test::new();
    let name = "custom-transfer-standalone-valid-file";
    let repo = clone_from_directory(&t, name);
    repo.git([
        "config",
        "lfs.standaloneTransferAgent",
        "lfs-standalone-file",
    ])
    .ok();
    repo.lfs(["track", "*.bin"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    let object = commit_bin(&repo, "a.bin");

    traced(&repo, &["push", "origin", "main"]).run().ok();
    t.assert_remote_object(name, &object, 1);

    repo.remove_local_objects();
    traced(&repo, &["lfs", "pull"])
        .run()
        .ok()
        .lacks(UNREGISTERED);
    repo.assert_local_object(&object, 1);
}

/// With an HTTP remote, that adapter has no directory to copy from.
#[test]
fn standalone_agent_without_custom_group_file_transfers_disallowed() {
    let t = Test::new();
    let repo = t.remote_and_clone("custom-transfer-standalone-invalid-file");
    repo.lfs(["track", "*.bin"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    let object = commit_bin(&repo, "a.bin");
    repo.git(["push", "origin", "main"]).ok();
    repo.git([
        "config",
        "lfs.standaloneTransferAgent",
        "lfs-standalone-file",
    ])
    .ok();

    repo.remove_local_objects();
    traced(&repo, &["lfs", "pull"])
        .run()
        .fails()
        .has("error initializing custom adapter \"lfs-standalone-file\"")
        .has("error creating handler: no valid file:// URLs found")
        .has("Failed to fetch some objects")
        .lacks(UNREGISTERED);
    repo.refute_local_object(&object);
}

/// A standalone agent named like the internal adapter `agent` is ignored,
/// and so is a custom adapter registered under that name.
fn standalone_agent_ignored(name: &str, agent: &str, ssh: bool) {
    let t = Test::new();
    if ssh {
        t.pure_ssh();
    }
    let repo = t.remote_and_clone(name);
    if ssh {
        repo.git(["config", "lfs.url", &t.ssh_remote(name)]).ok();
    }
    repo.git(["config", "lfs.standaloneTransferAgent", agent])
        .ok();
    repo.lfs(["track", "*.bin"]).ok();
    repo.git(["add", ".gitattributes"]).ok();

    let ignoring = format!("standalone agent \"{agent}\" is {UNREGISTERED}; ignoring");
    for (file, with_custom_adapter) in [("a.bin", false), ("b.bin", true)] {
        if with_custom_adapter {
            let key = format!("lfs.customTransfer.{agent}.path");
            repo.git(["config", &key, "path-to-nothing"]).ok();
        }
        let conflicts = |run: Run| {
            if !with_custom_adapter {
                return run;
            }
            ["upload", "download"].iter().fold(run, |run, direction| {
                run.has(&format!(
                    "custom {direction} transfer adapter \"{agent}\" ignored \
                     due to conflict with standard adapter"
                ))
            })
        };
        let object = commit_bin(&repo, file);

        let run = traced(&repo, &["push", "origin", "main"]).run().ok();
        conflicts(run.has(&ignoring));
        if ssh {
            t.assert_remote_object(name, &object, 1);
        } else {
            t.assert_server_objects(name, &[&object], &[]);
        }

        repo.remove_local_objects();
        let run = traced(&repo, &["lfs", "pull"]).run().ok();
        conflicts(run.has(&ignoring));
        repo.assert_local_object(&object, 1);
    }
}

#[test]
fn standalone_agent_without_custom_group_ignored_basic_transfers() {
    standalone_agent_ignored("custom-transfer-standalone-ignored-basic", "basic", false);
}

#[test]
fn standalone_agent_without_custom_group_ignored_basic_transfers_not_ssh() {
    standalone_agent_ignored("custom-transfer-standalone-ignored-basic-ssh", "ssh", false);
}

#[test]
fn standalone_agent_without_custom_group_ignored_ssh_transfers() {
    standalone_agent_ignored("custom-transfer-standalone-ignored-ssh", "ssh", true);
}

/// A repository whose server offers `testcustom`, with the adapter
/// configured and `.gitattributes` committed.
fn custom_repo<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.git([
        "config",
        "lfs.customtransfer.testcustom.path",
        "lfstest-customadapter",
    ])
    .ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "Tracking"]).ok();
    add_objects(&repo);
    repo
}

/// With `lfs.basictransfersonly`, a configured custom adapter isn't used.
#[test]
fn custom_transfer_with_basic_transfers_only() {
    let t = Test::new();
    let repo = custom_repo(&t, "custom-transfer-basic-only");
    repo.git(["config", "lfs.basictransfersonly", "true"]).ok();

    traced(&repo, &["push", "origin", "main"])
        .run()
        .ok()
        .lacks("started custom adapter process")
        .has("Uploading LFS objects: 100% (12/12)");
    repo.remove_local_objects();
    traced(&repo, &["lfs", "fetch", "--all"])
        .run()
        .ok()
        .lacks("started custom adapter process");
    assert_local_objects(&repo, 12);
}

/// An adapter with `direction=download` is used for downloads only.
#[test]
fn custom_transfer_for_downloads_only() {
    let t = Test::new();
    let repo = custom_repo(&t, "custom-transfer-download-only");
    repo.git([
        "config",
        "lfs.customtransfer.testcustom.direction",
        "download",
    ])
    .ok();

    traced(&repo, &["push", "origin", "main"])
        .run()
        .ok()
        .lacks("started custom adapter process")
        .has("Uploading LFS objects: 100% (12/12)");
    repo.remove_local_objects();
    traced(&repo, &["lfs", "fetch", "--all"])
        .run()
        .ok()
        .has("started custom adapter process");
    assert_local_objects(&repo, 12);
}

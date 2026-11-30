//! `t-batch-storage-corrupt.sh`.
//!
//! A download that doesn't match its OID fails, leaves nothing in the local
//! store, and stops `git pull` from moving `HEAD`.

use crate::harness::{Repo, Run, Test, oid};

/// The server sends an object with these contents back with the case of
/// each letter inverted.
const CONTENTS: &str = "storage-download-corrupt";
const INVERTED: &str = "STORAGE-DOWNLOAD-CORRUPT";

#[derive(Clone, Copy, PartialEq)]
enum Transfer {
    Http,
    Ssh,
    CustomAdapter,
}

/// Run `git` with `args` and both traces.
fn traced(repo: &Repo<'_>, args: &[&str]) -> Run {
    repo.command("git")
        .args(args)
        .env("GIT_TRACE", "1")
        .env("GIT_TRANSFER_TRACE", "1")
        .merged()
        .run()
}

fn download_corrupt_object(name: &str, transfer: Transfer) {
    let t = Test::new();
    if transfer == Transfer::Ssh {
        t.pure_ssh();
    }
    let repo = t.remote_and_clone(name);
    match transfer {
        Transfer::Http => {}
        Transfer::Ssh => {
            repo.git(["config", "lfs.url", &t.ssh_remote(name)]).ok();
        }
        Transfer::CustomAdapter => {
            let key = "lfs.customTransfer.testcustom.path";
            repo.git(["config", key, "lfstest-customadapter"]).ok();
        }
    }
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    let initial = repo.rev_parse("HEAD");
    repo.write("a.dat", CONTENTS);
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();

    let (object, inverted) = (oid(CONTENTS), oid(INVERTED));
    let adapter_started = |run: Run| match transfer {
        Transfer::CustomAdapter => run
            .has("tq: starting transfer adapter")
            .has("xfer: started custom adapter process"),
        _ => run,
    };
    adapter_started(traced(&repo, &["push", "origin", "main"]).ok());
    match transfer {
        Transfer::Ssh => {
            t.assert_remote_object(name, &object, CONTENTS.len() as u64);
            // `git-lfs-transfer` sends what the repository has, so corrupt
            // that.
            let stored = t
                .remote_dir(name)
                .join("lfs/objects")
                .join(&object[..2])
                .join(&object[2..4])
                .join(&object);
            std::fs::write(stored, INVERTED).unwrap();
        }
        _ => t.assert_server_objects(name, &[&object], &[]),
    }
    std::fs::remove_file(repo.path().join("a.dat")).unwrap();
    repo.remove_local_objects();

    let mismatch = |run: Run| match transfer {
        Transfer::CustomAdapter => run.has("downloaded file failed checks").has(&format!(
            "has an invalid hash {inverted}, expected {object}"
        )),
        _ => run.has(&format!(
            "expected OID {object}, got {inverted} after {} bytes written",
            CONTENTS.len()
        )),
    };
    let refute_local = || {
        repo.refute_local_object(&object);
        repo.refute_local_object(&inverted);
    };

    let run = traced(&repo, &["lfs", "pull"]).fails();
    mismatch(adapter_started(run)).has("Failed to fetch some objects");
    refute_local();
    let files = repo.lfs(["ls-files"]).ok();
    assert_eq!(
        files.stdout().trim_end(),
        format!("{} - a.dat", &object[..10])
    );
    let run = repo.lfs(["fsck", "--objects"]);
    assert_eq!(run.code(), Some(1), "{run}");
    run.has(&format!(
        "objects: openError: a.dat ({object}) could not be checked: "
    ));

    // `git pull` must not move `HEAD` once the smudge filter fails.
    repo.git(["reset", "--hard", "HEAD^"]).ok();
    let run = traced(&repo, &["pull", "origin", "main"]).fails();
    mismatch(adapter_started(run))
        .has(&format!("Smudge error: Error downloading a.dat ({object})"));
    refute_local();
    assert_eq!(repo.rev_parse("HEAD"), initial);
    assert_eq!(repo.lfs(["ls-files"]).ok().stdout(), "");
    repo.lfs(["fsck", "--objects"]).ok().has("Git LFS fsck OK");
}

#[test]
fn batch_storage_http_download_of_corrupt_object() {
    download_corrupt_object("batch-storage-download-corrupt-http", Transfer::Http);
}

#[test]
fn batch_storage_ssh_download_of_corrupt_object() {
    download_corrupt_object("batch-storage-download-corrupt-ssh", Transfer::Ssh);
}

/// The repository's name makes the server offer its custom transfer.
#[test]
fn batch_storage_custom_adapter_download_of_corrupt_object() {
    download_corrupt_object(
        "custom-transfer-batch-storage-download-corrupt",
        Transfer::CustomAdapter,
    );
}

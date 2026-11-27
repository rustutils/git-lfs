//! `t-batch-storage-upload-tus.sh`.
//!
//! Repositories named `batch-storage-upload-tus*` offer tus, and the
//! `-interrupt` one fails each upload from offset 0 after a third of it.

use crate::harness::{Run, Test, oid};

/// This content makes the server return a verify action too.
const VERIFY: &str = "send-verify-action";
const CONTENTS: &str = "test";

/// Push `a.dat` and `verify.dat` to the remote repository `name` over tus.
fn push(t: &Test, name: &str) -> Run {
    let repo = t.remote_and_clone(name);
    repo.git(["config", "lfs.tusTransfers", "true"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", CONTENTS);
    repo.write("verify.dat", VERIFY);
    repo.git(["add", ".gitattributes", "a.dat", "verify.dat"])
        .ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    let run = repo
        .command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .env("GIT_CURL_VERBOSE", "1")
        .merged()
        .run()
        .ok();
    t.assert_server_objects(name, &[&oid(CONTENTS), &oid(VERIFY)], &[]);
    run
}

/// Check that `run` has `n` lines that end with `suffix`.
#[track_caller]
fn assert_lines_ending(run: &Run, suffix: &str, n: usize) {
    let output = run.output();
    let count = output.lines().filter(|l| l.ends_with(suffix)).count();
    assert_eq!(count, n, "{suffix:?}\n{run}");
}

/// Check the trace lines for each object, with `attempts` HEAD and PATCH
/// requests.
#[track_caller]
fn assert_requests(run: &Run, attempts: usize) {
    for contents in [CONTENTS, VERIFY] {
        let oid = oid(contents);
        assert_lines_ending(
            run,
            &format!("xfer: tus.io uploading \"{oid}\" from start"),
            1,
        );
        for method in ["HEAD", "PATCH"] {
            let line = format!("xfer: sending tus.io {method} request for \"{oid}\"");
            assert_eq!(run.count(&line), attempts, "{line}\n{run}");
        }
    }
}

#[test]
fn batch_storage_http_upload_with_tus_protocol() {
    let t = Test::new();
    let run = push(&t, "batch-storage-upload-tus");

    assert_eq!(run.count("204 No Content"), 2, "{run}");
    assert_eq!(run.count("Upload-Offset: 0"), 4, "{run}");
    for contents in [CONTENTS, VERIFY] {
        assert_lines_ending(&run, &format!("Upload-Offset: {}", contents.len()), 1);
    }
    assert_requests(&run, 1);
    assert_eq!(run.count("xfer: tus.io resuming upload"), 0, "{run}");
}

#[test]
fn batch_storage_http_upload_retries_with_tus_protocol() {
    let t = Test::new();
    let run = push(&t, "batch-storage-upload-tus-interrupt");

    // The first attempts start from 0 and stop a third of the way.
    assert_eq!(run.count("500 Internal Server Error"), 2, "{run}");
    assert_eq!(run.count("Upload-Offset: 0"), 4, "{run}");

    // The second ones resume from there.
    assert_eq!(run.count("204 No Content"), 2, "{run}");
    for contents in [CONTENTS, VERIFY] {
        let third = contents.len() / 3;
        assert_lines_ending(&run, &format!("Upload-Offset: {third}"), 2);
        assert_lines_ending(&run, &format!("Upload-Offset: {}", contents.len()), 1);
        assert_lines_ending(
            &run,
            &format!(
                "xfer: tus.io resuming upload \"{}\" from {third}",
                oid(contents)
            ),
            1,
        );
    }
    assert_requests(&run, 2);
}

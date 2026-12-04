//! Where `GIT_TRACE` sends the trace.

use std::fs;

use crate::harness::{Test, git_lfs};

/// With `GIT_TRACE` set to an absolute path, the trace goes to that file
/// instead of stderr, like upstream.
#[test]
fn trace_to_a_file() {
    let t = Test::new();
    let repo = t.remote_with_file("trace-to-a-file", "a.txt");
    repo.remove_local_objects();
    let log = t.dir().join("trace.log");
    let run = repo
        .lfs_command()
        .args(["fetch", "origin", "main"])
        .env("GIT_TRACE", &log)
        .run()
        .ok();
    let line = "tq: sending batch of size 1";
    let trace = fs::read_to_string(&log).unwrap();
    assert!(trace.contains(line), "{trace}");
    assert!(!run.stderr().contains(line), "{run}");
}

/// With `GIT_TRACE` set to a number of 3 or more, the trace goes to that
/// file descriptor.
#[test]
fn trace_to_a_file_descriptor() {
    let t = Test::new();
    let repo = t.remote_with_file("trace-to-a-file-descriptor", "a.txt");
    repo.remove_local_objects();
    let log = t.dir().join("trace.log");
    let run = repo
        .command("sh")
        .args([
            "-c",
            r#""$0" fetch origin main 7>"$1""#,
            &git_lfs().to_string_lossy(),
            &log.to_string_lossy(),
        ])
        .env("GIT_TRACE", "7")
        .run()
        .ok();
    let line = "tq: sending batch of size 1";
    let trace = fs::read_to_string(&log).unwrap();
    assert!(trace.contains(line), "{trace}");
    assert!(!run.stderr().contains(line), "{run}");
}

/// A `GIT_TRACE` path that can't be opened is reported, and the trace goes
/// to stderr.
#[test]
fn trace_to_a_file_that_cannot_be_opened() {
    let t = Test::new();
    let repo = t.remote_with_file("trace-bad-path", "a.txt");
    repo.remove_local_objects();
    let log = t.dir().join("missing/trace.log");
    let run = repo
        .lfs_command()
        .args(["fetch", "origin", "main"])
        .env("GIT_TRACE", &log)
        .run()
        .ok();
    run.has(&format!("Could not open '{}' for tracing: ", log.display()))
        .has("Defaulting to tracing on stderr...")
        .has("tq: sending batch of size 1");
}

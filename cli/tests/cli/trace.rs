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

/// The trace lines of the fetch, as `GIT_TRACE` writes them to a file, with
/// `TZ` set to `tz`.
fn trace_lines(name: &str, tz: &str) -> Vec<String> {
    let t = Test::new();
    let repo = t.remote_with_file(name, "a.txt");
    repo.remove_local_objects();
    let log = t.dir().join("trace.log");
    repo.lfs_command()
        .args(["fetch", "origin", "main"])
        .env("GIT_TRACE", &log)
        .env("TZ", tz)
        .run()
        .ok();
    let trace = fs::read_to_string(&log).unwrap();
    trace
        .lines()
        .filter(|l| l.contains("tq: sending batch of size 1"))
        .map(str::to_owned)
        .collect()
}

/// The minutes since midnight of a trace line, which starts with the time
/// as `HH:MM:SS.ffffff` and then `trace git-lfs:`, like upstream's.
#[track_caller]
fn minutes(line: &str) -> u32 {
    let (time, rest) = line.split_once(' ').expect(line);
    assert_eq!(rest, "trace git-lfs: tq: sending batch of size 1", "{line}");
    let b = time.as_bytes();
    let ok = b.len() == 15
        && [2, 5].iter().all(|&i| b[i] == b':')
        && b[8] == b'.'
        && b.iter()
            .enumerate()
            .all(|(i, c)| [2, 5, 8].contains(&i) || c.is_ascii_digit());
    assert!(ok, "{line}");
    time[..2].parse::<u32>().unwrap() * 60 + time[3..5].parse::<u32>().unwrap()
}

/// Trace lines start with the local time, then `trace git-lfs:`. The zone
/// is one Go knows, as upstream ignores a POSIX `TZ` such as `XXX-5`.
#[test]
fn trace_lines_start_with_the_local_time() {
    // UTC+5 all year.
    let zone = "Asia/Karachi";
    assert!(
        std::path::Path::new("/usr/share/zoneinfo")
            .join(zone)
            .exists(),
        "this test needs the time zone database, such as the tzdata package"
    );
    let utc = trace_lines("trace-time-utc", "UTC");
    let east = trace_lines("trace-time-east", zone);
    assert_eq!(utc.len(), 1, "{utc:?}");
    assert_eq!(east.len(), 1, "{east:?}");
    // Five hours ahead, give or take the minute between the two runs.
    let diff = (minutes(&east[0]) + 1440 - minutes(&utc[0])) % 1440;
    assert!((299..=301).contains(&diff), "{utc:?} {east:?}");
}

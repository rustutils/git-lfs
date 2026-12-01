//! `t-logs.sh`.

use crate::harness::Test;

/// An unknown command writes a log, which `logs last` prints.
#[test]
fn logs() {
    let t = Test::new();
    let repo = t.init("logs");

    let run = repo.lfs(["logs", "boomtown"]);
    assert_eq!(run.code(), Some(2), "{run}");

    let dir = repo.git_dir().join("lfs/logs");
    let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    assert_eq!(entries.len(), 1);
    let log = std::fs::read_to_string(entries[0].as_ref().unwrap().path()).unwrap();
    assert!(log.contains("$ git-lfs logs boomtown"), "{log}");
    let last = repo.lfs(["logs", "last"]).ok().stdout();
    assert_eq!(last.trim_end(), log.trim_end());
}

/// Not in t-logs: a log that doesn't exist is an error with exit code 2.
#[test]
fn logs_show_missing_log() {
    let t = Test::new();
    let repo = t.init("logs-missing");
    let run = repo.lfs(["logs", "show", "nope"]);
    assert_eq!(run.code(), Some(2), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
    assert_eq!(run.stderr(), "Error reading log: nope\n", "{run}");
}

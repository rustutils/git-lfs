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

/// `logs` lists the log files by name and skips directories, `logs last`
/// prints the last by name, and `logs clear` removes the log directory.
/// With no logs, `logs` prints nothing and `logs last` says so.
#[test]
fn logs_list_last_and_clear() {
    let t = Test::new();
    let repo = t.init("logs-list");
    let no_logs = |repo: &crate::harness::Repo| {
        assert_eq!(repo.lfs(["logs"]).ok().stdout(), "");
        assert_eq!(
            repo.lfs(["logs", "last"]).ok().stdout(),
            "No logs to show\n"
        );
    };
    no_logs(&repo);

    let dir = repo.git_dir().join("lfs/logs");
    // Neither the order they're written in nor its reverse is sorted.
    std::fs::create_dir_all(dir.join("d.log")).unwrap();
    std::fs::write(dir.join("b.log"), "second\n").unwrap();
    std::fs::write(dir.join("a.log"), "first\n").unwrap();
    std::fs::write(dir.join("c.log"), "third\n").unwrap();
    assert_eq!(repo.lfs(["logs"]).ok().stdout(), "a.log\nb.log\nc.log\n");
    assert_eq!(repo.lfs(["logs", "last"]).ok().stdout(), "third\n");
    assert_eq!(repo.lfs(["logs", "show", "a.log"]).ok().stdout(), "first\n");

    let clear = repo.lfs(["logs", "clear"]).ok();
    assert_eq!(clear.stdout(), format!("Cleared {}\n", dir.display()));
    assert!(!dir.exists());
    no_logs(&repo);
}

/// A log that doesn't exist is an error with exit code 2.
#[test]
fn logs_show_missing_log() {
    let t = Test::new();
    let repo = t.init("logs-missing");
    let run = repo.lfs(["logs", "show", "nope"]);
    assert_eq!(run.code(), Some(2), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
    assert_eq!(run.stderr(), "Error reading log: nope\n", "{run}");
}

/// `logs` and its subcommands outside a repository say so and exit 128,
/// and `logs clear` leaves an `lfs/logs` in the current directory alone.
/// Upstream deletes it, as NOTES.md records.
#[test]
fn logs_outside_git_repository() {
    let t = Test::new();
    let outside = t.repo("outside");
    std::fs::create_dir_all(outside.path().join("lfs/logs")).unwrap();
    outside.write("lfs/logs/notes.txt", "keep\n");
    for args in [&["logs"][..], &["logs", "last"], &["logs", "clear"]] {
        let run = outside.lfs_command().args(args).run();
        assert_eq!(run.code(), Some(128), "{run}");
        assert_eq!(run.stdout(), "Not in a Git repository.\n", "{run}");
    }
    assert_eq!(outside.read("lfs/logs/notes.txt"), "keep\n");
}

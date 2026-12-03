//! `t-usage.sh`.
//!
//! Our help comes from clap, so it prints clap's usage line instead of
//! upstream's `git lfs <command> [<args>]`. Clap also rejects unknown flags
//! like `--foo` before it sees `-h`, so those cases are left out.

use crate::harness::{Test, git_lfs};

const USAGE: &str = "Usage: git lfs [COMMAND]";

/// Each way of asking for help prints the usage line on stdout and exits
/// 0, also with no command at all.
#[test]
fn usage_no_command_specified() {
    let t = Test::new();
    // `git lfs --help` is handled by Git, not Git LFS.
    for args in [&[][..], &["-h"], &["help"]] {
        let out = t.command(t.dir(), "git").args(["lfs"]).args(args).run();
        let out = out.ok();
        assert!(out.stdout().contains(USAGE), "git lfs {args:?}\n{out}");
    }
    for args in [&[][..], &["-h"], &["help"], &["--help"]] {
        let out = t.command(t.dir(), git_lfs()).args(args).run().ok();
        assert!(out.stdout().contains(USAGE), "git-lfs {args:?}\n{out}");
    }
}

/// Not in t-usage: a command line that can't be parsed exits 127, and
/// says why on stderr.
#[test]
fn usage_errors_exit_127() {
    let t = Test::new();
    let repo = t.init("usage-errors");
    for args in [
        &["bogus"][..],
        &["--bogus"],
        &["fetch", "--bogus"],
        &["fetch", "--recent=x"],
        &["track", "--bogus"],
    ] {
        let run = repo.lfs(args.iter().copied());
        assert_eq!(run.code(), Some(127), "{args:?}\n{run}");
        assert!(!run.stderr().is_empty(), "{args:?}\n{run}");
    }
}

/// Not in t-usage: `untrack` and `migrate`, which upstream runs without
/// arguments, exit 0, as there. `lock` is checked with its tests.
#[test]
fn usage_commands_without_arguments_exit_0() {
    let t = Test::new();
    let repo = t.init("usage-no-arguments");
    let run = repo.lfs(["untrack"]).ok();
    assert_eq!(run.stdout(), "git lfs untrack <path> [path]*\n");
    repo.lfs(["migrate"]).ok();
}

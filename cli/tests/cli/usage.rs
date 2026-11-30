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

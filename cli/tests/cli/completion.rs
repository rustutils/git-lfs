//! `t-completion.sh`.

use std::path::Path;

use crate::harness::Test;

/// Check that `git lfs completion shell` prints the script in
/// `tests/fixtures/completions`.
#[track_caller]
fn assert_script(shell: &str) {
    let t = Test::new();
    let expected = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures/completions")
        .join(format!("git-lfs-completion.{shell}"));
    let expected = std::fs::read_to_string(expected).unwrap();

    let run = t.repo("").lfs(["completion", shell]).ok();

    assert!(run.stdout() == expected, "{shell} script differs");
}

#[test]
fn completion_bash_script() {
    assert_script("bash");
}

#[test]
fn completion_fish_script() {
    assert_script("fish");
}

#[test]
fn completion_zsh_script() {
    assert_script("zsh");
}

#[test]
fn completion_missing_shell_argument() {
    let t = Test::new();
    t.repo("")
        .lfs_command()
        .args(["completion"])
        .merged()
        .run()
        .has("accepts 1 arg");
}

#[test]
fn completion_invalid_shell_argument() {
    let t = Test::new();
    t.repo("")
        .lfs_command()
        .args(["completion", "ksh"])
        .merged()
        .run()
        .has("invalid argument");
}

/// Run `git lfs <args>` and check its exact stdout and stderr.
#[track_caller]
fn assert_complete(args: &[&str], stdout: &str, stderr: &str) {
    let t = Test::new();
    let run = t.repo("").lfs_command().args(args).run();
    assert_eq!(run.code(), Some(0), "{run}");
    assert_eq!(run.stdout(), stdout, "{run}");
    assert_eq!(run.stderr(), stderr, "{run}");
}

const NO_FILE_COMP: &str = "Completion ended with directive: ShellCompDirectiveNoFileComp\n";
const DEFAULT: &str = "Completion ended with directive: ShellCompDirectiveDefault\n";

/// `__completeNoDesc` and `__complete` print one candidate a line, then
/// the directive, and name the directive on stderr. Only `__complete`
/// adds descriptions, after a tab.
#[test]
fn complete_prints_candidates_and_directive() {
    assert_complete(
        &["__completeNoDesc", "lo"],
        "lock\nlocks\nlogs\n:4\n",
        NO_FILE_COMP,
    );
    assert_complete(
        &["__completeNoDesc", "completion", ""],
        "bash\nfish\nzsh\n:4\n",
        NO_FILE_COMP,
    );
    assert_complete(&["__completeNoDesc", "track", ""], ":0\n", DEFAULT);
    assert_complete(&["__completeNoDesc", "--version", ""], ":0\n", DEFAULT);
    assert_complete(
        &["__completeNoDesc", "push", "--help", ""],
        ":4\n",
        NO_FILE_COMP,
    );

    let t = Test::new();
    let run = t.repo("").lfs(["__complete", "push", "--dry"]).ok();
    let stdout = run.stdout();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{run}");
    assert!(lines[0].starts_with("--dry-run\t"), "{run}");
    assert_eq!(lines[1], ":4", "{run}");
}

/// An unknown command or flag gives no candidates, and cobra's error on
/// stderr.
#[test]
fn complete_reports_unknown_commands_and_flags() {
    assert_complete(
        &["__completeNoDesc", "nope", ""],
        ":0\n",
        &format!("[Debug] [Error] unable to find a command for arguments: [nope]\n{DEFAULT}"),
    );
    assert_complete(
        &["__completeNoDesc", "track", "--nope="],
        ":0\n",
        &format!("[Debug] [Error] Subcommand 'track' does not support flag 'nope'\n{DEFAULT}"),
    );
}

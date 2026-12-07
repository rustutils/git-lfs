//! `t-uninstall.sh`.
//!
//! Where the shell tests check one hook, these check all four.

use crate::harness::{Repo, Test};
use crate::install::{
    HOOKS, assert_default_filters, assert_other_global_filters, assert_scope_conflict, config,
    mkdir, set_other_global_filters,
};

pub(crate) const GLOBAL_REMOVED: &str = "Global Git LFS configuration has been removed.";

const HOOKS_REMOVED: &str = "Hooks for this repository have been removed.";

/// Check that none of the three filter settings that `git config` reads in
/// `dir` with `args` is set, or each is empty, as the shell's `[ "" = ...
/// ]` checks.
#[track_caller]
pub(crate) fn assert_no_filters(dir: &Repo, args: &[&str]) {
    for key in [
        "filter.lfs.smudge",
        "filter.lfs.clean",
        "filter.lfs.process",
    ] {
        assert_eq!(config(dir, args, key).unwrap_or_default(), "", "{key}");
    }
}

/// Check that each of the four hooks in `repo` exists or not, as `exists`
/// says.
#[track_caller]
fn assert_hooks_exist(repo: &Repo, exists: bool) {
    for name in HOOKS {
        let path = repo.path().join(".git/hooks").join(name);
        assert_eq!(path.exists(), exists, "{name}");
    }
}

/// A repository `name` with `git lfs install` run in it.
fn installed_repo<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.init(name);
    repo.lfs(["install"]).ok();
    assert_hooks_exist(&repo, true);
    assert!(repo.read(".git/hooks/pre-push").contains("git-lfs"));
    assert_default_filters(&repo, &[]);
    repo
}

#[test]
fn uninstall_outside_repository() {
    let t = Test::new();
    let dir = mkdir(&t, "uninstall-test");
    assert_default_filters(&dir, &[]);

    // Uninstall more than once, for upstream's issue 529. The shell test
    // never runs it twice in a row, so this test adds that. Upstream warns
    // the second time, since the section is gone, but still succeeds.
    dir.lfs(["uninstall"]).ok();
    assert!(!dir.path().join("lfs").exists(), "lfs directory made");
    dir.lfs(["uninstall"]).ok();

    for opts in [&[][..], &["--skip-repo"]] {
        dir.lfs(["install"]).ok();

        let run = dir.lfs_command().args(["uninstall"]).args(opts).run().ok();

        assert!(run.stdout().contains(GLOBAL_REMOVED), "{run}");
        assert_no_filters(&dir, &["--global"]);
        let gitconfig = std::fs::read_to_string(t.home().join(".gitconfig")).unwrap();
        assert!(!gitconfig.contains("filter \"lfs\""), "{gitconfig}");
    }
}

#[test]
fn uninstall_outside_repository_without_access_to_git_lfs() {
    let t = Test::new();
    let dir = mkdir(&t, "uninstall-no-lfs");
    dir.write(".git/lfs", "");
    dir.write("lfs", "");
    for key in [
        "filter.lfs.smudge",
        "filter.lfs.clean",
        "filter.lfs.process",
    ] {
        assert_ne!(
            config(&dir, &["--global"], key).unwrap_or_default(),
            "",
            "{key}"
        );
    }

    dir.lfs(["uninstall"]).ok();

    assert_no_filters(&dir, &["--global"]);
}

#[test]
fn uninstall_inside_repository_with_skip_repo() {
    let t = Test::new();
    let repo = installed_repo(&t, "t-uninstall-skip-repo");

    repo.lfs(["uninstall", "--skip-repo"]).ok();

    assert_hooks_exist(&repo, true);
    assert_no_filters(&repo, &[]);
}

#[test]
fn uninstall_inside_repository_with_default_pre_push_hook() {
    let t = Test::new();
    let repo = installed_repo(&t, "t-uninstall-hook");

    repo.lfs(["uninstall"]).ok();

    assert_hooks_exist(&repo, false);
    assert_no_filters(&repo, &[]);
}

#[test]
fn uninstall_inside_repository_without_lfs_pre_push_hook() {
    let t = Test::new();
    let repo = installed_repo(&t, "t-uninstall-no-hook");
    repo.write(".git/hooks/pre-push", "something something git-lfs\n");

    repo.lfs(["uninstall"]).ok();

    assert_eq!(
        repo.read(".git/hooks/pre-push"),
        "something something git-lfs\n"
    );
    // The hooks that are still ours are removed.
    for name in &HOOKS[1..] {
        let path = repo.path().join(".git/hooks").join(name);
        assert!(!path.exists(), "{name} left");
    }
    assert_no_filters(&repo, &[]);
}

#[test]
fn uninstall_hooks_inside_repository() {
    let t = Test::new();
    let repo = installed_repo(&t, "t-uninstall-only-hook");

    repo.lfs(["uninstall", "hooks"]).ok();

    assert_hooks_exist(&repo, false);
    assert_default_filters(&repo, &[]);
}

#[test]
fn uninstall_local_outside_repository() {
    let t = Test::new();
    let dir = t.repo("");

    let run = dir
        .lfs_command()
        .args(["uninstall", "--local"])
        .run()
        .fails();

    assert_eq!(run.stdout(), "Not in a Git repository.\n");
}

#[test]
fn uninstall_local_with_conflicting_scope() {
    let t = Test::new();
    let repo = t.init("t-uninstall-scope-conflict");
    assert_scope_conflict(&repo, &["uninstall", "--local", "--system"]);
}

#[test]
fn uninstall_local() {
    let t = Test::new();
    set_other_global_filters(&t);
    let repo = t.init("t-uninstall-local");
    repo.lfs(["install", "--local"]).ok();
    assert_default_filters(&repo, &[]);
    assert_default_filters(&repo, &["--local"]);
    assert_other_global_filters(&repo);

    assert_hooks_exist(&repo, true);

    let run = repo
        .lfs_command()
        .args(["uninstall", "--local"])
        .merged()
        .run()
        .ok()
        .lacks(GLOBAL_REMOVED);

    // Upstream says nothing about the local configuration.
    assert_eq!(run.stdout(), format!("{HOOKS_REMOVED}\n"), "{run}");
    assert_hooks_exist(&repo, false);
    assert_other_global_filters(&repo);
    assert_no_filters(&repo, &["--local"]);
    assert_eq!(config(&repo, &["--local"], "filter.lfs.required"), None);
    assert_eq!(
        config(&repo, &[], "filter.lfs.smudge").as_deref(),
        Some("global smudge")
    );
}

/// `uninstall --local` succeeds in a repository with no local settings
/// and no hooks.
#[test]
fn uninstall_local_with_nothing_installed() {
    let t = Test::new();
    let repo = t.init("t-uninstall-local-nothing");

    repo.lfs(["uninstall", "--local"]).ok();

    assert_hooks_exist(&repo, false);
    assert_default_filters(&repo, &["--global"]);
}

/// A setting that can't be unset is a warning, and the hooks are still
/// removed.
#[test]
fn uninstall_local_with_failed_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    // Root is exempt from permissions.
    if t.is_root() {
        return;
    }
    let repo = t.init("t-uninstall-local-perms");
    repo.lfs(["install", "--local"]).ok();
    assert_hooks_exist(&repo, true);
    // Git can't create `.git/config.lock`, but `.git/hooks` is writable.
    let git_dir = repo.path().join(".git");
    std::fs::set_permissions(&git_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let run = repo.lfs(["uninstall", "--local"]);

    std::fs::set_permissions(&git_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = run.ok();
    assert!(run.stdout().starts_with("warning: "), "{run}");
    assert!(run.stdout().contains(HOOKS_REMOVED), "{run}");
    assert_hooks_exist(&repo, false);
    assert_default_filters(&repo, &["--local"]);
}

/// A filter setting with several values is removed as a whole.
#[test]
fn uninstall_local_with_a_setting_set_twice() {
    let t = Test::new();
    let repo = t.init("t-uninstall-local-twice");
    repo.lfs(["install", "--local"]).ok();
    repo.git(["config", "--local", "--add", "filter.lfs.clean", "other"])
        .ok();

    repo.lfs(["uninstall", "--local"]).ok();

    assert_no_filters(&repo, &["--local"]);
}

/// `--file` is meant for other global config files, such as
/// `$XDG_CONFIG_HOME/git/config`, so it says the global config was
/// removed.
#[test]
fn uninstall_file() {
    let t = Test::new();
    set_other_global_filters(&t);
    let repo = t.init("t-uninstall-file");
    repo.lfs(["install", "--file=test-file"]).ok();
    assert_default_filters(&repo, &["--file", "test-file"]);
    assert_other_global_filters(&repo);

    repo.lfs_command()
        .args(["uninstall", "--file=test-file"])
        .merged()
        .run()
        .ok()
        .has(GLOBAL_REMOVED);

    assert_other_global_filters(&repo);
    assert_no_filters(&repo, &["--file", "test-file"]);
    assert_eq!(
        config(&repo, &[], "filter.lfs.smudge").as_deref(),
        Some("global smudge")
    );
}

/// Hooks written from an older template are removed too.
#[test]
fn uninstall_hooks_from_an_older_template() {
    let t = Test::new();
    let repo = installed_repo(&t, "t-uninstall-older-hooks");
    for name in HOOKS {
        let hook = format!(
            "#!/bin/sh\ncommand -v git-lfs >/dev/null 2>&1 || {{ echo >&2 \"\\nThis \
             repository is configured for Git LFS but 'git-lfs' was not found on your \
             path. If you no longer wish to use Git LFS, remove this hook by deleting \
             '.git/hooks/{name}'.\\n\"; exit 2; }}\ngit lfs {name} \"$@\"\n"
        );
        repo.write(&format!(".git/hooks/{name}"), hook);
    }

    repo.lfs(["uninstall", "hooks"]).ok();

    assert_hooks_exist(&repo, false);
}

/// A mode other than `hooks` is refused, and the global config is left as
/// it was. Upstream ignores it and uninstalls, as NOTES.md records.
#[test]
fn uninstall_unknown_mode_fails() {
    let t = Test::new();
    let repo = t.init("uninstall-unknown-mode");
    let run = repo.lfs_command().args(["uninstall", "bogus"]).run();
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("unknown mode \"bogus\"");
    repo.git(["config", "--global", "filter.lfs.clean"])
        .ok()
        .has("git-lfs clean -- %f");
}

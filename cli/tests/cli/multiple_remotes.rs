//! `t-multiple-remotes.sh`.
//!
//! The shell suite skips itself with Git older than 2.27, which doesn't
//! send the treeish to the filter. These assume a newer Git.
//!
//! The remotes are `file://` URLs, so objects move through the standalone
//! transfer agent. Where the shell tests that are meant to succeed only
//! check the exit status, these also check that `a.bin` has its contents.

use crate::harness::{Repo, Test, oid};

const A_BIN: &str = "1234";

/// A repository `dir` with remotes `mr` and `fr`, the remote
/// repositories `main` and `fork`, as `file://` URLs, both fetched.
fn consumer<'a>(t: &'a Test, dir: &str, main: &str, fork: &str) -> Repo<'a> {
    let repo = t.init(dir);
    for (remote, name) in [("mr", main), ("fr", fork)] {
        let path = t.dir().join("remote").join(format!("{name}.git"));
        let url = format!("file://{}", path.display());
        repo.git(["remote", "add", remote, &url]).ok();
        repo.git(["fetch", remote]).ok();
    }
    repo
}

/// Two remote repositories for `case`: on `main`, `a.bin` is a commit
/// ahead of `fork`. Returns a fresh repository with both as remotes.
fn forks<'a>(t: &'a Test, case: &str) -> Repo<'a> {
    let main = format!("t-multiple-remotes-{case}-main-remote");
    let fork = format!("t-multiple-remotes-{case}-fork-remote");
    t.remote(&main);
    t.remote(&fork);
    let repo = consumer(t, &format!("{case}-main-repo"), &main, &fork);
    repo.git(["checkout", "-b", "main"]).ok();
    repo.lfs(["track", "*.bin"]).ok();
    repo.git(["add", "--all"]).ok();
    repo.git(["commit", "-m", "Initial commit"]).ok();
    repo.git(["push", "-u", "mr", "main"]).ok();
    repo.git(["push", "-u", "fr", "main"]).ok();
    repo.write("a.bin", A_BIN);
    repo.git(["add", "--all"]).ok();
    repo.git(["commit", "-m", "Add Bin file"]).ok();
    repo.git(["push", "mr", "main"]).ok();
    consumer(t, &format!("{case}-fork-repo"), &main, &fork)
}

/// Set `lfs.remote.searchall` and `lfs.remote.autodetect`.
fn remote_config(repo: &Repo, searchall: bool, autodetect: bool) {
    repo.git(["config", "lfs.remote.searchall", &searchall.to_string()])
        .ok();
    repo.git(["config", "lfs.remote.autodetect", &autodetect.to_string()])
        .ok();
}

/// [`forks`] with `fr/main` checked out and the remote settings given.
fn on_fork<'a>(t: &'a Test, case: &str, searchall: bool, autodetect: bool) -> Repo<'a> {
    let repo = forks(t, case);
    repo.git(["checkout", "fr/main"]).ok();
    remote_config(&repo, searchall, autodetect);
    repo
}

/// Check that `args` brings in `a.bin` with its contents.
#[track_caller]
fn assert_accepts(repo: &Repo, args: &[&str]) {
    repo.git(args).ok();
    assert_eq!(repo.read("a.bin"), A_BIN);
}

/// Check that `args` fails, as `a.bin` can't be downloaded.
#[track_caller]
fn assert_rejects(repo: &Repo, args: &[&str]) {
    repo.git(args).fails();
}

/// [`forks`] with a sparse checkout of `.gitignore` only and `mr/main`
/// checked out, then the remote settings given.
fn sparse<'a>(t: &'a Test, case: &str, autodetect: bool) -> Repo<'a> {
    let repo = forks(t, case);
    repo.git(["sparse-checkout", "init", "--no-cone"]).ok();
    repo.git(["sparse-checkout", "set", "/.gitignore"]).ok();
    repo.git(["checkout", "mr/main"]).ok();
    remote_config(&repo, false, autodetect);
    repo
}

/// [`forks`] on a branch `main` that tracks `fr/main`, with the remote
/// settings given.
fn tracking_fork<'a>(t: &'a Test, case: &str, searchall: bool) -> Repo<'a> {
    let repo = forks(t, case);
    repo.git(["checkout", "-b", "main", "--track", "fr/main"])
        .ok();
    remote_config(&repo, searchall, false);
    repo
}

#[test]
fn accept_reset_to_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "a-reset", false, true);
    assert_accepts(&repo, &["reset", "--hard", "mr/main"]);
}

#[test]
fn accept_pull_from_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "a-pull", false, true);
    assert_accepts(&repo, &["pull", "mr", "main"]);
}

#[test]
fn accept_checkout_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "a-checkout", false, true);
    assert_accepts(&repo, &["checkout", "mr/main"]);
}

#[test]
fn accept_rebase_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "a-rebase", false, true);
    assert_accepts(&repo, &["rebase", "mr/main"]);
}

#[test]
fn accept_add_bin_file_with_sparsecheckout() {
    let t = Test::new();
    let repo = sparse(&t, "a-sparsecheckout", true);
    assert_accepts(&repo, &["sparse-checkout", "add", "a.bin"]);
}

#[test]
fn accept_cherry_pick_head_different_remote() {
    let t = Test::new();
    let repo = tracking_fork(&t, "a-cherrypick", true);
    assert_accepts(&repo, &["cherry-pick", "mr/main"]);
}

#[test]
fn reject_reset_to_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "r-reset", false, false);
    assert_rejects(&repo, &["reset", "--hard", "mr/main"]);
}

#[test]
fn reject_pull_from_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "r-pull", false, false);
    assert_rejects(&repo, &["pull", "mr", "main"]);
}

#[test]
fn reject_checkout_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "r-checkout", false, false);
    assert_rejects(&repo, &["checkout", "mr/main"]);
}

#[test]
fn reject_rebase_different_remote() {
    let t = Test::new();
    let repo = on_fork(&t, "r-rebase", false, false);
    assert_rejects(&repo, &["rebase", "mr/main"]);
}

#[test]
fn reject_add_bin_file_with_sparsecheckout() {
    let t = Test::new();
    let repo = sparse(&t, "r-sparsecheckout", false);
    assert_rejects(&repo, &["sparse-checkout", "add", "a.bin"]);
}

#[test]
fn reject_cherry_pick_head_different_remote() {
    let t = Test::new();
    let repo = tracking_fork(&t, "r-cherrypick", false);
    assert_rejects(&repo, &["cherry-pick", "mr/main"]);
}

/// A clone of the remote `<case>-origin` with a second remote `other`,
/// the remote `<case>-other`. `a.bin` was pushed to `other` only, and
/// isn't in the local store.
fn pushed_to_other<'a>(t: &'a Test, case: &str) -> Repo<'a> {
    let origin = format!("{case}-origin");
    let other = format!("{case}-other");
    t.remote(&origin);
    t.remote(&other);
    let repo = t.clone(&origin, case);
    repo.lfs(["track", "*.bin"]).ok();
    repo.write("a.bin", A_BIN);
    repo.git(["add", "--all"]).ok();
    repo.git(["commit", "-m", "Add Bin file"]).ok();
    repo.git(["remote", "add", "other", &t.remote_url(&other)])
        .ok();
    repo.git(["push", "other", "main"]).ok();
    t.assert_server_objects(&other, &[&oid(A_BIN)], &[]);
    t.assert_server_objects(&origin, &[], &[&oid(A_BIN)]);
    repo.remove_local_objects();
    repo
}

/// Without a remote on the command line, the one the current branch tracks is
/// used.
#[test]
fn default_remote_is_the_one_the_branch_tracks() {
    let t = Test::new();
    let repo = pushed_to_other(&t, "default-remote-tracking");

    // On `origin`, which doesn't have the object.
    repo.lfs(["fetch"]).fails();
    repo.refute_local_object(&oid(A_BIN));

    repo.git(["config", "branch.main.remote", "other"]).ok();
    repo.lfs(["env"])
        .ok()
        .has(&format!(
            "Endpoint (other)={}",
            t.endpoint("default-remote-tracking-other")
        ))
        .lacks("Endpoint=");
    repo.lfs(["fetch"]).ok();
    repo.assert_local_object(&oid(A_BIN), A_BIN.len());

    // The smudge filter uses it too.
    repo.remove_local_objects();
    std::fs::remove_file(repo.path().join("a.bin")).unwrap();
    repo.git(["checkout", "a.bin"]).ok();
    assert_eq!(repo.read("a.bin"), A_BIN);
}

/// `remote.lfsdefault` names the remote for a branch that tracks none.
#[test]
fn default_remote_from_remote_lfsdefault() {
    let t = Test::new();
    let repo = pushed_to_other(&t, "default-remote-lfsdefault");
    repo.git(["config", "remote.lfsdefault", "other"]).ok();

    // The branch's remote comes first, and the clone made it `origin`.
    repo.lfs(["fetch"]).fails();
    repo.refute_local_object(&oid(A_BIN));

    repo.git(["config", "--unset", "branch.main.remote"]).ok();
    repo.lfs(["pull"]).ok();
    repo.assert_local_object(&oid(A_BIN), A_BIN.len());
}

/// With a remote whose name has a slash, `lfs.remote.autodetect` can't
/// tell which remote a branch came from, so it doesn't pick one, and
/// checking out the other remote's branch can't download `a.bin`.
#[test]
fn reject_checkout_different_remote_with_a_slash_in_a_remote_name() {
    let t = Test::new();
    let repo = on_fork(&t, "r-slash", false, true);
    let fork = t
        .dir()
        .join("remote/t-multiple-remotes-r-slash-fork-remote.git");
    repo.git([
        "remote",
        "add",
        "x/y",
        &format!("file://{}", fork.display()),
    ])
    .ok();
    assert_rejects(&repo, &["checkout", "mr/main"]);
}

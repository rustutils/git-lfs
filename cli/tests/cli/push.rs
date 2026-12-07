//! `t-push.sh`.

use crate::harness::{Commit, Repo, Test, oid};

/// A clone of a new remote repository `name`, with `a.dat` tracked and
/// committed but not pushed.
fn push_repo_setup<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    set_locksverify(t, &repo, name, false);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "push a\n");
    repo.commit_all("add a.dat");
    repo
}

fn set_locksverify(t: &Test, repo: &Repo, name: &str, value: bool) {
    let key = format!("lfs.{}.locksverify", t.endpoint(name));
    repo.git(["config", &key, &value.to_string()]).ok();
}

#[test]
fn push_with_good_ref() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-main-branch-required");
    repo.lfs(["push", "origin", "main"]).ok();
}

#[test]
fn push_with_tracked_ref() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-tracked-branch-required");
    repo.git(["config", "push.default", "upstream"]).ok();
    repo.git(["config", "branch.main.merge", "refs/heads/tracked"])
        .ok();
    repo.lfs(["push", "origin", "main"]).ok();
}

/// With the remote-tracking branch at an earlier commit, only the objects
/// of the commits after it are uploaded.
#[test]
fn push_only_objects_not_on_the_remote_tracking_ref() {
    let t = Test::new();
    let name = "push-after-tracking-ref";
    let repo = push_repo_setup(&t, name);
    repo.git(["push", "origin", "main"]).ok();
    repo.write("b.dat", "push b\n");
    repo.commit_all("add b.dat");

    let run = repo.lfs(["push", "--dry-run", "origin", "HEAD"]).ok();
    assert_eq!(
        run.stdout(),
        format!("push {} => b.dat\n", oid("push b\n")),
        "{run}"
    );

    repo.lfs(["push", "origin", "HEAD"])
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 7 B");
    t.assert_server_objects(name, &[&oid("push a\n"), &oid("push b\n")], &[]);
}

/// A line of `--stdin` that isn't UTF-8 is an invalid ref like any other. It
/// used to end the input, so the command saw no refs at all.
#[test]
fn push_via_stdin_with_a_line_that_is_not_utf8() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-stdin-not-utf8");
    repo.lfs_command()
        .args(["push", "--dry-run", "origin", "--stdin"])
        .stdin(b"b\xffd\nmain\n".to_vec())
        .run()
        .fails()
        .has("Invalid ref argument")
        .lacks("At least one ref must be supplied");
}

#[test]
fn push_with_invalid_ref() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-invalid-branch-required");
    repo.lfs(["push", "origin", "jibberish"])
        .fails()
        .has("Invalid ref argument");
}

#[test]
fn push_with_bad_ref() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-other-branch-required");
    repo.lfs(["push", "origin", "main"])
        .fails()
        .has(r#"batch response: Expected ref "refs/heads/other", got "refs/heads/main""#);
}

#[test]
fn push_with_nothing() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-nothing");
    repo.lfs(["push", "origin"])
        .has("At least one ref must be supplied without --all");
}

/// Without refs or object IDs, the message goes to stdout and the push exits 1,
/// like upstream.
#[test]
fn push_with_nothing_exits_1() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-nothing-exit");
    for (args, message) in [
        (
            &["push", "origin"][..],
            "At least one ref must be supplied without --all\n",
        ),
        (
            &["push", "--object-id", "origin"],
            "At least one object ID must be supplied with --object-id\n",
        ),
    ] {
        let run = repo.lfs(args);
        assert_eq!(run.code(), Some(1), "{run}");
        assert_eq!(run.stdout(), message, "{run}");
    }
}

#[test]
fn push_with_given_remote_configured_push_remote() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-given-and-config");
    repo.git(["remote", "add", "bad-remote", "invalid-url"])
        .ok();
    repo.git(["config", "branch.main.pushRemote", "bad-remote"])
        .ok();
    repo.lfs(["push", "--all", "origin"]).ok();
}

#[test]
fn push_via_stdin_with_extra_arguments() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-stdin-extra-args");
    // Beyond the shell test: it stops there, with exit code 2.
    let run = repo
        .lfs_command()
        .args(["push", "origin", "--stdin", "--dry-run", "another-ref"])
        .stdin("main\n")
        .run()
        .fails()
        .has("Further command line arguments are ignored with --stdin")
        .lacks("push ");
    assert_eq!(run.code(), Some(2), "{run}");
}

#[test]
fn push() {
    let t = Test::new();
    let repo = t.remote_and_clone("t-push");
    set_locksverify(&t, &repo, "t-push", true);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "push a\n");
    repo.commit_all("add a.dat");
    let a = format!("push {} => a.dat", oid("push a\n"));
    let b = format!("push {} => b.dat", oid("push b\n"));

    let run = repo
        .lfs(["push", "--dry-run", "origin", "main"])
        .ok()
        .has(&a);
    assert_eq!(run.count_lines("push "), 1);

    repo.lfs(["push", "origin", "main"])
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 7 B");

    repo.git(["checkout", "-b", "push-b"]).ok();
    repo.write("b.dat", "push b\n");
    repo.commit_all("add b.dat");

    let run = repo
        .lfs(["push", "--dry-run", "origin", "push-b"])
        .ok()
        .has(&a)
        .has(&b);
    assert_eq!(run.count_lines("push "), 2);

    let run = repo
        .lfs_command()
        .args(["push", "--dry-run", "origin", "--stdin"])
        .stdin("push-b\n\n")
        .run()
        .ok()
        .has(&a)
        .has(&b);
    assert_eq!(run.count_lines("push "), 2);

    // Simulate a remote ref.
    let head = repo.git(["rev-parse", "HEAD"]).ok().stdout();
    repo.write(".git/refs/remotes/origin/HEAD", head);
    let run = repo.lfs(["push", "--dry-run", "origin", "push-b"]).ok();
    assert_eq!(run.count_lines("push "), 0);
    std::fs::remove_dir_all(repo.path().join(".git/refs/remotes")).unwrap();

    repo.lfs(["push", "origin", "push-b"])
        .ok()
        .has("Uploading LFS objects: 100% (2/2), 14 B");
}

/// The objects in the `push --all` tests' history.
struct Oids {
    initial: String,
    update: String,
    branch: String,
    tagged: String,
    main: String,
    /// In `file2.dat`, which the last commit deletes.
    extra: String,
}

impl Oids {
    fn new() -> Self {
        Self {
            initial: oid("initial"),
            update: oid("update"),
            branch: oid("branch"),
            tagged: oid("tagged"),
            main: oid("main"),
            extra: oid("extra"),
        }
    }

    fn all(&self) -> [&str; 6] {
        [
            &self.initial,
            &self.update,
            &self.branch,
            &self.tagged,
            &self.main,
            &self.extra,
        ]
    }
}

/// The setup the `push --all` tests share: a history with a branch, a tag,
/// and a deleted file, and `origin` pointing at a new empty repository.
struct PushAll<'a> {
    t: &'a Test,
    repo: Repo<'a>,
    /// The repository `origin` points at.
    remote: String,
    extra: String,
}

impl<'a> PushAll<'a> {
    fn setup(t: &'a Test, suffix: &str) -> (Self, Oids) {
        let name = format!("t-push-all-{suffix}");
        t.remote(&name);
        let repo = t.clone(&name, &format!("push-all-{suffix}"));
        set_locksverify(t, &repo, &name, true);
        repo.lfs(["track", "*.dat"]).ok();
        repo.add_commits(&[
            Commit::new().file("file1.dat", "initial"),
            Commit::new().file("file1.dat", "update"),
            Commit::new()
                .new_branch("branch")
                .file("file1.dat", "branch"),
            Commit::new()
                .on("main")
                .tag("tag")
                .file("file1.dat", "tagged"),
            Commit::new()
                .file("file1.dat", "main")
                .file("file2.dat", "extra"),
        ]);
        repo.git(["rm", "file2.dat"]).ok();
        repo.git(["commit", "-m", "remove file2.dat"]).ok();

        // Simulate a remote ref.
        let head = repo.git(["rev-parse", "HEAD"]).ok().stdout();
        repo.write(".git/refs/remotes/origin/HEAD", head);

        let remote = format!("{name}-{suffix}");
        repo.alternate_remote(&remote);
        set_locksverify(t, &repo, &remote, true);
        let oids = Oids::new();
        let p = Self {
            t,
            repo,
            remote,
            extra: oids.extra.clone(),
        };
        (p, oids)
    }

    /// Check that a dry run lists exactly `oids`, the extra one as
    /// `file2.dat` and the rest as `file1.dat`.
    #[track_caller]
    fn assert_dry_run(&self, args: &[&str], stdin: &str, oids: &[&str]) {
        let run = self.repo.lfs_command().args(args).stdin(stdin).run().ok();
        for oid in oids {
            let file = if *oid == self.extra {
                "file2.dat"
            } else {
                "file1.dat"
            };
            let line = format!("push {oid} => {file}");
            assert!(run.output().contains(&line), "no {line:?}\n{run}");
        }
        assert_eq!(run.count_lines("push "), oids.len(), "{run}");
    }

    /// Point `origin` at another new repository, push only the first
    /// object there, and delete it locally.
    fn push_first_object_to_new_remote(&mut self, oids: &Oids) {
        self.remote = format!("{}-2", self.remote);
        self.repo.alternate_remote(&self.remote);
        set_locksverify(self.t, &self.repo, &self.remote, true);
        self.repo
            .lfs(["push", "--object-id", "origin", &oids.initial])
            .ok();
        let all = oids.all();
        self.t
            .assert_server_objects(&self.remote, &all[..1], &all[1..]);
        self.repo.delete_local_object(&oids.initial);
    }
}

#[test]
fn push_all_no_ref_args() {
    let t = Test::new();
    let (mut p, oids) = PushAll::setup(&t, "everything");
    let all = oids.all();
    let dry_run = ["push", "--dry-run", "--all", "origin"];

    p.assert_dry_run(&dry_run, "", &all);
    let run = p.repo.git(["push", "--all", "origin"]).ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (6/6)"), 1, "{run}");
    t.assert_server_objects(&p.remote, &all, &[]);

    // Push while missing old objects locally.
    p.push_first_object_to_new_remote(&oids);

    // A dry run lists the missing local object, which the server has.
    p.assert_dry_run(&dry_run, "", &all);
    p.repo
        .git(["push", "--all", "origin"])
        .ok()
        .has("Uploading LFS objects: 100% (6/6)");
    t.assert_server_objects(&p.remote, &all, &[]);
}

#[test]
fn push_all_1_ref_arg() {
    let t = Test::new();
    let (mut p, oids) = PushAll::setup(&t, "ref");
    let all = oids.all();
    // The tagged object is in main and the tag.
    let (branch, rest) = all.split_at(3);
    let dry_run = ["push", "--dry-run", "--all", "origin", "branch"];

    p.assert_dry_run(&dry_run, "", branch);
    let run = p.repo.lfs(["push", "--all", "origin", "branch"]).ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (3/3)"), 1, "{run}");
    t.assert_server_objects(&p.remote, branch, rest);

    p.push_first_object_to_new_remote(&oids);

    // The dry run doesn't change.
    p.assert_dry_run(&dry_run, "", branch);
    let run = p.repo.git(["push", "origin", "branch"]).ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (3/3)"), 1, "{run}");
    t.assert_server_objects(&p.remote, &branch[1..], rest);
}

#[test]
fn push_all_multiple_ref_args() {
    let t = Test::new();
    let (mut p, oids) = PushAll::setup(&t, "multiple-refs");
    let all = oids.all();
    // The main object is only in main.
    let (refs, rest) = all.split_at(4);
    let dry_run = ["push", "--dry-run", "--all", "origin", "branch", "tag"];

    p.assert_dry_run(&dry_run, "", refs);
    p.assert_dry_run(
        &["push", "--dry-run", "--all", "origin", "--stdin"],
        "branch\ntag",
        refs,
    );

    let run = p
        .repo
        .lfs(["push", "--all", "origin", "branch", "tag"])
        .ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (4/4)"), 1, "{run}");
    t.assert_server_objects(&p.remote, refs, rest);

    p.push_first_object_to_new_remote(&oids);

    // The dry run doesn't change.
    p.assert_dry_run(&dry_run, "", refs);
    let run = p
        .repo
        .git(["push", "origin", "branch", "refs/tags/tag"])
        .ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (4/4)"), 1, "{run}");
    t.assert_server_objects(&p.remote, &refs[1..], rest);
}

#[test]
fn push_all_ref_with_deleted_files() {
    let t = Test::new();
    let (mut p, oids) = PushAll::setup(&t, "ref-with-deleted");
    let main = [
        oids.initial.as_str(),
        &oids.update,
        &oids.tagged,
        &oids.main,
        &oids.extra,
    ];
    // Only in the branch.
    let branch = [oids.branch.as_str()];
    let dry_run = ["push", "--dry-run", "--all", "origin", "main"];

    p.assert_dry_run(&dry_run, "", &main);
    let run = p.repo.lfs(["push", "--all", "origin", "main"]).ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (5/5)"), 1, "{run}");
    t.assert_server_objects(&p.remote, &main, &branch);

    p.push_first_object_to_new_remote(&oids);

    // The dry run doesn't change.
    p.assert_dry_run(&dry_run, "", &main);
    let run = p.repo.git(["push", "origin", "main"]).ok();
    assert_eq!(run.count("Uploading LFS objects: 100% (5/5)"), 1, "{run}");
    t.assert_server_objects(&p.remote, &main[1..], &branch);
}

/// A clone of the new remote repository `name` in `dir`, with `a.dat`
/// tracked and committed.
fn object_id_setup<'a>(t: &'a Test, name: &str, dir: &str) -> Repo<'a> {
    t.remote(name);
    let repo = t.clone(name, dir);
    set_locksverify(t, &repo, name, true);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "push a\n");
    repo.commit_all("add a.dat");
    repo
}

#[test]
fn push_object_ids() {
    let t = Test::new();
    let repo = object_id_setup(&t, "t-push", "repo2");
    let a = oid("push a\n");
    let b = oid("push b\n");

    repo.lfs(["push", "--object-id", "origin", "--dry-run"])
        .has("At least one object ID must be supplied with --object-id");

    repo.lfs(["push", "--object-id", "origin", &a])
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 7 B");

    repo.write("b.dat", "push b\n");
    repo.commit_all("add b.dat");

    repo.lfs(["push", "--object-id", "origin", &a, &b])
        .ok()
        .has("Uploading LFS objects: 100% (2/2), 14 B");
}

#[test]
fn push_object_ids_via_stdin() {
    let t = Test::new();
    let repo = object_id_setup(&t, "t-push", "repo3");
    let a = oid("push a\n");
    let b = oid("push b\n");
    let push = |stdin: String, extra: &[&str]| {
        repo.lfs_command()
            .args(["push", "--object-id", "origin", "--stdin", "--dry-run"])
            .args(extra)
            .stdin(stdin)
            .run()
    };

    push(String::new(), &[]).lacks("At least one object ID must be supplied with --object-id");
    push(format!("{a}\n"), &["c0ffee"])
        .has("Further command line arguments are ignored with --stdin");
    push(format!("{a}\n"), &[]).has(&format!("push {a} =>"));

    repo.write("b.dat", "push b\n");
    repo.commit_all("add b.dat");

    push(format!("{a}\n{b}\n\n"), &[])
        .has(&format!("push {a} =>"))
        .has(&format!("push {b} =>"));
}

#[test]
fn push_modified_files() {
    let t = Test::new();
    let name = "t-push-modified";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.add_commits(&[
        Commit::new().file("file1.dat", "filecontent1"),
        Commit::new().file("file1.dat", "filecontent2"),
        Commit::new()
            .new_branch("other_branch")
            .file("file1.dat", "filecontent5"),
        Commit::new()
            .on("main")
            .file("file1.dat", "filecontent3")
            .file("file2.dat", "filecontent4"),
    ]);

    repo.lfs(["push", "origin", "main"]).ok();
    repo.lfs(["push", "origin", "other_branch"]).ok();
    let oids: Vec<String> = (1..=5).map(|i| oid(format!("filecontent{i}"))).collect();
    let oids: Vec<&str> = oids.iter().map(String::as_str).collect();
    t.assert_server_objects(name, &oids, &[]);
}

#[test]
fn push_with_invalid_remote() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "t-push");
    repo.lfs(["push", "not-a-remote"])
        .has("Invalid remote name");
}

#[test]
fn push_ambiguous_branch_name() {
    let t = Test::new();
    let repo = t.remote_and_clone("t-push-ambiguous-branch");
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    repo.add_commits(&[
        Commit::new()
            .file("file1.dat", "filecontent0")
            .file("file2.dat", "filecontent1"),
        Commit::new()
            .new_branch("ambiguous")
            .file("file3.dat", "filecontent2"),
        Commit::new().file("file4.dat", "filecontent3"),
        Commit::new().on("main").file("file1.dat", "filecontent4"),
    ]);

    // A tag with the same name as the branch.
    repo.git(["tag", "ambiguous"]).ok();

    repo.lfs(["push", "origin", "main"]).ok();
    // This works, because the scan uses the commit, not the ref name.
    repo.lfs(["push", "origin", "ambiguous"]).ok();
}

#[test]
fn push_retry_with_expired_actions() {
    let t = Test::new();
    let repo = t.remote_and_clone("push_retry_expired_action");
    repo.lfs(["track", "*.dat"]).ok();
    let contents = "return-expired-action";
    repo.write("a.dat", contents);
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat, .gitattributes"])
        .ok()
        .has("main (root-commit)")
        .has("2 files changed")
        .has("create mode 100644 a.dat")
        .has("create mode 100644 .gitattributes");

    let expected = format!(
        r#"enqueue retry #1 after 0.25s for "{}" (size: {}): LFS: action "upload" expires at"#,
        oid(contents),
        contents.len()
    );
    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .run()
        .ok()
        .has(&expected)
        .has("Uploading LFS objects: 100% (1/1), 21 B");
}

#[test]
fn push_to_raw_remote_url() {
    let t = Test::new();
    t.remote("push-raw");
    let repo = t.repo("push-raw");
    std::fs::create_dir(repo.path()).unwrap();
    repo.git(["init"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    let contents = "raw";
    repo.write("raw.dat", contents);
    repo.git(["add", "raw.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add"])
        .ok()
        .has("main (root-commit)")
        .has("2 files changed")
        .has("create mode 100644 raw.dat")
        .has("create mode 100644 .gitattributes");

    t.assert_server_objects("push-raw", &[], &[&oid(contents)]);
    repo.lfs(["push", &t.remote_url("push-raw"), "main"]).ok();
    t.assert_server_objects("push-raw", &[&oid(contents)], &[]);
}

#[test]
fn push_with_invalid_object_size() {
    let t = Test::new();
    let name = "push-invalid-object-size";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    let contents = "return-invalid-size";
    repo.write("a.dat", contents);
    repo.git(["add", "a.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add a.dat, .gitattributes"])
        .ok()
        .has("main (root-commit)")
        .has("2 files changed")
        .has("create mode 100644 a.dat")
        .has("create mode 100644 .gitattributes");

    let run = repo.git(["push", "origin", "main"]).fails();
    assert!(run.stderr().contains("invalid size (got: -1)"), "{run}");
    assert!(!run.stderr().contains("panic"), "{run}");
    t.assert_server_objects(name, &[], &[&oid(contents)]);
}

#[test]
fn push_with_deprecated_links() {
    let t = Test::new();
    let name = "t-push-deprecated";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.commit_all("initial commit");
    let contents = "send-deprecated-links";
    repo.write("a.dat", contents);
    repo.commit_all("add a.dat");

    repo.git(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid(contents)], &[]);
}

#[test]
fn push_with_invalid_push_insteadof() {
    let t = Test::new();
    let repo = push_repo_setup(&t, "push-invalid-pushinsteadof");
    let storage = format!("{}/storage/", t.server().url());
    // Rewrite the upload href, and turn rewriting on.
    let key = format!("url.{}/storage/invalid.pushInsteadOf", t.server().url());
    repo.git(["config", &key, &storage]).ok();
    repo.git(["config", "lfs.transfer.enablehrefrewrite", "true"])
        .ok();

    let run = repo.lfs(["push", "origin", "main"]);
    assert_eq!(run.code(), Some(2), "{run}");
    // The rewritten href is used.
    run.has(&format!(
        "LFS: Authorization error: {}/storage/invalid",
        t.server().url()
    ));

    // Pushing works without the rewriting.
    repo.git(["config", "--unset", "lfs.transfer.enablehrefrewrite"])
        .ok();
    repo.lfs(["push", "origin", "main"]).ok();
}

/// A clone of the new remote repository `name`, with `*.dat` tracked, and
/// `a.dat` committed and pushed.
fn server_data_setup<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.commit_all("initial commit");
    repo.write("a.dat", "abc123");
    repo.commit_all("add a.dat");
    repo.git(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid("abc123")], &[]);
    repo
}

#[test]
fn push_with_data_the_server_already_has() {
    let t = Test::new();
    let name = "push-server-data";
    let repo = server_data_setup(&t, name);

    repo.git(["checkout", "-b", "side"]).ok();
    // A different file name, so the test fails if the push runs the wrong
    // object through the clean filter.
    repo.write("b.dat", "def456");
    repo.commit_all("add b.dat");

    // The server already has this one.
    repo.delete_local_object(&oid("abc123"));

    // Push to the URL, so there are no "origin/*" refs that show what the
    // server has. The push walks the whole history, and mustn't fail on
    // the deleted object.
    repo.git(["push", &t.remote_url(name), "side"]).ok();
    t.assert_server_objects(name, &[&oid("def456")], &[]);
}

#[test]
fn push_with_multiple_refs_and_data_the_server_already_has() {
    let t = Test::new();
    let name = "push-multi-ref-server-data";
    let repo = server_data_setup(&t, name);

    repo.write("b.dat", "def456");
    repo.commit_all("add b.dat");
    // A new ref would normally mean walking the whole history, but not
    // when pushing more than one ref.
    repo.git(["tag", "-m", "v1.0.0", "-a", "v1.0.0"]).ok();
    // The server already has this one.
    repo.delete_local_object(&oid("abc123"));

    // Push to the URL, so there are no "origin/*" refs that show what the
    // server has.
    let run = repo
        .command("git")
        .args(["push", &t.remote_url(name), "main", "v1.0.0"])
        .env("GIT_TRACE", "1")
        .env("GIT_TRANSFER_TRACE", "1")
        .env("GIT_CURL_VERBOSE", "1")
        .run()
        .ok();
    // No batch request for the object in the earlier main, which the
    // remote has.
    assert_eq!(run.count(&oid("abc123")), 0, "{run}");
    t.assert_server_objects(name, &[&oid("def456")], &[]);
}

#[test]
fn push_with_multiple_tag_refs() {
    let t = Test::new();
    let name = "push-multi-ref-tags";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.commit_all("initial commit");
    repo.write("a.dat", "abc123");
    repo.commit_all("add a.dat");
    repo.git(["tag", "v1.0.0"]).ok();

    repo.git(["push", "origin", "main", "v1.0.0"]).ok();
    t.assert_server_objects(name, &[&oid("abc123")], &[]);

    repo.write("b.dat", "def456");
    repo.commit_all("add b.dat");
    repo.git(["tag", "v1.0.1"]).ok();

    repo.lfs(["push", "origin", "v1.0.1"]).ok();
    t.assert_server_objects(name, &[&oid("def456")], &[]);
}

#[test]
fn push_custom_reference() {
    let t = Test::new();
    let name = "push-custom-reference";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.add_commits(&[Commit::new().file("file.dat", "filecontent")]);

    // A ref outside refs/heads, refs/tags, and refs/remotes.
    repo.git([
        "update-ref",
        "refs/custom/remote/heads/main",
        "refs/heads/main",
    ])
    .ok();
    repo.lfs(["push", "origin", "refs/custom/remote/heads/main"])
        .ok();
    t.assert_server_objects(name, &[&oid("filecontent")], &[]);
}

#[test]
fn push_object_id_invalid_value() {
    let t = Test::new();
    let (p, oids) = PushAll::setup(&t, "push-invalid-oid");
    p.repo
        .lfs(["push", "--object-id", "origin", ""])
        .has("too short object ID");
    p.repo
        .lfs(["push", "--object-id", "origin", &oids.initial[..3]])
        .has("too short object ID");
}

/// `git lfs push` sends the ref that a `git push` would update, by
/// `push.default`. The server only accepts `main`, and the branch is set to
/// merge from `tracked`.
#[test]
fn push_sends_the_ref_that_push_default_picks() {
    let t = Test::new();
    let name = "push-default-main-branch-required";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    repo.git(["config", "branch.main.merge", "refs/heads/tracked"])
        .ok();
    repo.git(["config", "branch.main.remote", "origin"]).ok();

    repo.lfs(["push", "origin", "main"])
        .fails()
        .has(r#"got "refs/heads/tracked""#);
    t.assert_server_objects(name, &[], &[&oid("a\n")]);

    repo.git(["config", "push.default", "current"]).ok();
    repo.lfs(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid("a\n")], &[]);
}

/// A client certificate or key file that can't be used fails the push with
/// upstream's message, and nothing is uploaded. A missing file gets a hint
/// naming the setting.
#[test]
fn push_fails_on_a_client_certificate_it_cannot_use() {
    let t = Test::new();
    let name = "push-broken-client-cert";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    let missing = t.dir().join("missing.pem");
    let missing = missing.to_str().unwrap();
    let cert = t.dir().join("client.crt");
    std::fs::write(&cert, t.server().client_cert_pem()).unwrap();
    let cert = cert.to_str().unwrap();
    let key = t.dir().join("client.key");
    std::fs::write(&key, t.server().client_key_pem()).unwrap();
    let key = key.to_str().unwrap();

    repo.git(["config", "http.sslCert", missing]).ok();
    repo.git(["config", "http.sslKey", missing]).ok();
    repo.lfs(["push", "origin", "main"])
        .fails()
        .has("hint: check the path that http.sslCert names");

    let cases = [
        (
            missing,
            missing,
            format!("Error reading client cert file {missing:?}: "),
        ),
        (
            cert,
            missing,
            format!("Error reading client key file {missing:?}: "),
        ),
        (
            cert,
            "/dev/null",
            "Error decoding PEM block from \"/dev/null\"".to_owned(),
        ),
        (
            "/dev/null",
            "/dev/null",
            "Error decoding PEM block from \"/dev/null\"".to_owned(),
        ),
        (cert, cert, "Error reading client cert/key: ".to_owned()),
        // PEM, but no certificate in it.
        (key, key, "Error reading client cert/key: ".to_owned()),
    ];
    for (cert, key, message) in cases {
        repo.git(["config", "http.sslCert", cert]).ok();
        repo.git(["config", "http.sslKey", key]).ok();
        repo.lfs(["push", "origin", "main"]).fails().has(&message);
        t.assert_server_objects(name, &[], &[&oid("a\n")]);
    }

    repo.git(["config", "--unset", "http.sslKey"]).ok();
    repo.lfs(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid("a\n")], &[]);
}

/// The locking commands fail the same way, with a hint for a key file that
/// isn't PEM.
#[test]
fn locks_fails_on_a_client_key_it_cannot_use() {
    let t = Test::new();
    let repo = t.remote_and_clone("locks-broken-client-key");
    repo.git(["config", "http.sslCert", "/dev/null"]).ok();
    repo.git(["config", "http.sslKey", "/dev/null"]).ok();
    repo.lfs(["locks"])
        .fails()
        .has("Error decoding PEM block from \"/dev/null\"")
        .has("hint: http.sslKey should name a PEM file with the private key");
}

/// An `http.sslCAInfo` file that can't be read fails the push, as it does in
/// Git. Upstream ignores the setting then, and checks the server against the
/// system's CAs.
#[test]
fn push_fails_on_a_ca_file_it_cannot_read() {
    let t = Test::new();
    let name = "push-missing-ca-file";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    let missing = t.dir().join("missing.pem");
    let missing = missing.to_str().unwrap();

    repo.git(["config", "http.sslCAInfo", missing]).ok();
    let message = format!("Error reading http.sslCAInfo file {missing:?}: ");
    repo.lfs(["push", "origin", "main"]).fails().has(&message);
    t.assert_server_objects(name, &[], &[&oid("a\n")]);

    repo.git(["config", "http.sslCAInfo", "/dev/null"]).ok();
    repo.lfs(["push", "origin", "main"])
        .fails()
        .has("No certificate in http.sslCAInfo file \"/dev/null\"")
        .has("hint: http.sslCAInfo should name a PEM file with the CA certificates");

    // With verification off the file isn't needed.
    repo.git(["config", "http.sslVerify", "false"]).ok();
    repo.lfs(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid("a\n")], &[]);
}

/// An encrypted `http.sslKey` fails the push when the credential helpers
/// have no passphrase for it, or a wrong one. Without one, upstream
/// crashes, as NOTES.md records.
#[test]
fn push_fails_on_an_encrypted_key_it_cannot_decrypt() {
    let t = Test::new();
    let name = "push-encrypted-key";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    let cert = t.dir().join("client.crt");
    std::fs::write(&cert, t.server().client_cert_pem()).unwrap();
    let key = t.dir().join("client-encrypted.key");
    std::fs::write(&key, t.server().client_key_encrypted_pem()).unwrap();
    repo.git(["config", "http.sslCert", cert.to_str().unwrap()])
        .ok();
    repo.git(["config", "http.sslKey", key.to_str().unwrap()])
        .ok();
    let message = format!("Error reading client key file {key:?}: ");

    let run = repo
        .lfs_command()
        .args(["push", "origin", "main"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .run();
    assert_ne!(run.code(), Some(0), "{run}");
    run.has(&message);

    // The helper looks the passphrase up by the key's path.
    let creds = format!("--{}", key.display()).replace('/', "-");
    t.write_creds(&creds, "::wrong");
    repo.lfs(["push", "origin", "main"]).fails().has(&message);
    t.assert_server_objects(name, &[], &[&oid("a\n")]);
}

/// A remote whose LFS endpoint is on the HTTPS server, with a commit to
/// push.
fn https_remote<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    let endpoint = format!("{}/{name}.git/info/lfs", t.server().ssl_url());
    repo.git(["config", "lfs.url", &endpoint]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    repo
}

/// An `http.sslCAInfo` whose only certificate can't be parsed trusts no
/// server.
#[test]
fn push_with_a_ca_file_of_unusable_certificates_fails() {
    let t = Test::new();
    let name = "push-unusable-ca";
    let repo = https_remote(&t, name);
    let ca = t.dir().join("bad-ca.pem");
    std::fs::write(
        &ca,
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    repo.git(["config", "http.sslCAInfo", ca.to_str().unwrap()])
        .ok();
    repo.lfs(["push", "origin", "main"])
        .fails()
        .has("no usable CA certificate in http.sslcainfo");
    t.assert_server_objects(name, &[], &[&oid("a\n")]);
}

/// An `http.sslVerify` that isn't a boolean leaves verification on, with a
/// warning. Upstream turns it off, as NOTES.md records.
#[test]
fn push_with_an_invalid_ssl_verify_still_verifies() {
    let t = Test::new();
    let name = "push-invalid-sslverify";
    let repo = https_remote(&t, name);
    // A certificate that didn't issue the server's.
    let ca = t.dir().join("other-ca.pem");
    std::fs::write(&ca, t.server().client_cert_pem()).unwrap();
    repo.git(["config", "http.sslCAInfo", ca.to_str().unwrap()])
        .ok();

    repo.git(["config", "http.sslVerify", "maybe"]).ok();
    repo.lfs(["push", "origin", "main"])
        .fails()
        .has("warning: http.sslVerify has the invalid value \"maybe\"");
    t.assert_server_objects(name, &[], &[&oid("a\n")]);

    repo.git(["config", "http.sslVerify", "false"]).ok();
    repo.lfs(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid("a\n")], &[]);
}

/// `GIT_SSL_NO_VERIFY` turns verification off, even where `http.sslVerify`
/// turns it on.
#[test]
fn push_with_git_ssl_no_verify() {
    let t = Test::new();
    let name = "push-git-ssl-no-verify";
    let repo = https_remote(&t, name);
    // A certificate that didn't issue the server's.
    let ca = t.dir().join("other-ca.pem");
    std::fs::write(&ca, t.server().client_cert_pem()).unwrap();
    repo.git(["config", "http.sslCAInfo", ca.to_str().unwrap()])
        .ok();
    repo.git(["config", "http.sslVerify", "true"]).ok();

    repo.lfs(["push", "origin", "main"]).fails();
    t.assert_server_objects(name, &[], &[&oid("a\n")]);

    repo.lfs_command()
        .args(["push", "origin", "main"])
        .env("GIT_SSL_NO_VERIFY", "1")
        .run()
        .ok();
    t.assert_server_objects(name, &[&oid("a\n")], &[]);
}

/// A client certificate is sent when there's no `http.sslCAInfo` and
/// `http.sslVerify` is off.
#[test]
fn push_with_a_client_certificate_and_no_ca_file() {
    let t = Test::new();
    let name = "push-client-cert-no-ca";
    let repo = t.remote_and_clone(name);
    let base = t.server().client_cert_url();
    let endpoint = format!("{base}/{name}.git/info/lfs");
    repo.git(["config", "lfs.url", &endpoint]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    t.command(&t.home(), "git")
        .args(["config", "--global", "--unset", "http.sslcainfo"])
        .run()
        .ok();
    repo.git(["config", "http.sslVerify", "false"]).ok();

    // The server ends the handshake without a certificate.
    repo.lfs(["push", "origin", "main"]).fails();
    t.assert_server_objects(name, &[], &[&oid("a\n")]);

    let cert = t.dir().join("client.crt");
    std::fs::write(&cert, t.server().client_cert_pem()).unwrap();
    let key = t.dir().join("client.key");
    std::fs::write(&key, t.server().client_key_pem()).unwrap();
    repo.git(["config", "http.sslCert", cert.to_str().unwrap()])
        .ok();
    repo.git(["config", "http.sslKey", key.to_str().unwrap()])
        .ok();
    repo.lfs(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid("a\n")], &[]);
}

/// The ref sent is the pushed branch's, not the current one's. The server only
/// accepts `main`.
#[test]
fn push_sends_the_ref_of_the_branch_pushed() {
    let t = Test::new();
    let name = "push-other-main-branch-required";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");
    repo.git(["checkout", "-b", "other"]).ok();

    repo.lfs(["push", "origin", "other"])
        .fails()
        .has(r#"got "refs/heads/other""#);
    repo.lfs(["push", "origin", "main"]).ok();
    t.assert_server_objects(name, &[&oid("a\n")], &[]);
}

/// `GIT_TRACE` set to a value that means off prints no trace lines, and any
/// other value prints them all. Some lines used to be printed for `false`, `no`
/// and `off`.
#[test]
fn push_traces_only_when_git_trace_is_on() {
    let t = Test::new();
    let repo = t.remote_and_clone("push-git-trace-values");
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("add a.dat");

    for value in ["", "0", "false", "No", "off"] {
        repo.lfs_command()
            .args(["push", "--dry-run", "origin", "main"])
            .env("GIT_TRACE", value)
            .run()
            .ok();
        let run = repo
            .lfs_command()
            .args(["push", "origin", "main"])
            .env("GIT_TRACE", value)
            .run()
            .ok();
        for line in ["HTTP: ", "tq: ", "creds: ", "xfer: "] {
            assert!(!run.output().contains(line), "GIT_TRACE={value:?}\n{run}");
        }
        repo.write("a.dat", format!("{value} again\n"));
        repo.commit_all("change a.dat");
    }

    let run = repo
        .lfs_command()
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "true")
        .run()
        .ok();
    assert!(run.output().contains("HTTP: "), "{run}");
}

/// A clone of a new remote repository `name`, with `a.dat` on `main` and
/// `b.dat` on `other`, which is checked out. Nothing is pushed.
fn two_branches<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = push_repo_setup(t, name);
    repo.git(["checkout", "-b", "other"]).ok();
    repo.write("b.dat", "push b\n");
    repo.commit_all("add b.dat");
    repo
}

/// Each ref is uploaded with its own name in the batch request, not the current
/// branch's. This server only accepts `main`, so only `main`'s object gets
/// there.
#[test]
fn push_several_refs_sends_each_refs_name() {
    let t = Test::new();
    let name = "push-several-refs-main-branch-required";
    let repo = two_branches(&t, name);

    let run = repo.lfs(["push", "origin", "main", "other"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has(r#"Expected ref "refs/heads/main", got "refs/heads/other""#);
    t.assert_server_objects(name, &[&oid("push a\n")], &[&oid("push b\n")]);
}

/// Like [`push_several_refs_sends_each_refs_name`], with `--all`.
#[test]
fn push_all_sends_each_refs_name() {
    let t = Test::new();
    let name = "push-all-refs-main-branch-required";
    let repo = two_branches(&t, name);

    let run = repo.lfs(["push", "--all", "origin"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has(r#"Expected ref "refs/heads/main", got "refs/heads/other""#);
    t.assert_server_objects(name, &[&oid("push a\n")], &[&oid("push b\n")]);
}

/// When a batch request fails after others succeeded, the summary counts the
/// objects those uploaded.
#[test]
fn push_counts_objects_uploaded_before_a_failed_batch() {
    let t = Test::new();
    let name = "push-failed-batch";
    let repo = t.remote_and_clone(name);
    set_locksverify(&t, &repo, name, false);
    repo.git(["config", "lfs.transfer.batchSize", "1"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    // One commit, so both orders objects by path. The request for the
    // last one fails.
    repo.write("a.dat", "push a\n");
    repo.write("b.dat", "push b\n");
    repo.write("c.dat", "status-batch-request-422");
    repo.commit_all("add three objects");

    let run = repo.lfs(["push", "origin", "main"]);
    assert_eq!(run.code(), Some(2), "{run}");
    assert!(
        run.lines_with(&["Uploading LFS objects:", "(2/3)"]).len() == 1,
        "{run}"
    );
    t.assert_server_objects(
        name,
        &[&oid("push a\n"), &oid("push b\n")],
        &[&oid("status-batch-request-422")],
    );
}

/// A branch whose name isn't UTF-8 can be pushed by name, on the command line
/// or with `--stdin`, as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn push_a_branch_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let name = "push-not-utf8";
    let repo = push_repo_setup(&t, name);
    let branch = OsStr::from_bytes(b"br\xff");
    repo.git([OsStr::new("branch"), branch]).ok();
    repo.lfs([
        OsStr::new("push"),
        OsStr::new("--dry-run"),
        OsStr::new("origin"),
        branch,
    ])
    .ok()
    .has(&format!("push {} => a.dat", oid("push a\n")));
    repo.lfs_command()
        .args(["push", "origin", "--stdin"])
        .stdin(b"br\xff\n".to_vec())
        .run()
        .ok();
    t.assert_server_objects(name, &[&oid("push a\n")], &[]);
}

/// A push to an LFS server nothing listens on says it can't connect, then
/// why, one layer a line, and hints at checking the server and endpoint.
#[test]
fn push_to_a_server_that_is_down_says_why() {
    let t = Test::new();
    let repo = t.init("push-server-down");
    let refused = crate::harness::RefusedPort::new();
    let port = refused.port();
    let url = format!("http://127.0.0.1:{port}/repo.git");
    repo.git(["remote", "add", "origin", &url]).ok();
    repo.git(["config", "lfs.url", &format!("{url}/info/lfs")])
        .ok();
    repo.git(["config", "lfs.locksverify", "false"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "a\n");
    repo.commit_all("a");

    let run = repo.lfs(["push", "origin", "main"]);
    assert_eq!(run.code(), Some(2), "{run}");
    let stderr = run.stderr();
    let lines: Vec<&str> = stderr.lines().collect();
    let headline = lines
        .iter()
        .position(|l| l.ends_with(&format!("can't connect to 127.0.0.1:{port}")))
        .unwrap_or_else(|| panic!("no headline\n{run}"));
    assert!(
        lines[headline + 1..]
            .iter()
            .any(|l| l.starts_with("  -> Connection refused")),
        "{run}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("hint: check that the LFS server is running")),
        "{run}"
    );
}

/// A push where every object is corrupt uploads nothing, lists them, and
/// says why it was rejected. `lfs.allowincompletepush` doesn't let it
/// through, so the hint doesn't suggest it. Upstream lets it through, as
/// NOTES.md records.
#[test]
fn push_with_every_object_corrupt_fails() {
    let t = Test::new();
    let name = "push-every-object-corrupt";
    let repo = object_id_setup(&t, name, "repo");
    repo.write("b.dat", "push b\n");
    repo.commit_all("add b.dat");
    let a = oid("push a\n");
    let b = oid("push b\n");
    repo.corrupt_local_object(&a);
    repo.corrupt_local_object(&b);

    let run = repo.lfs(["push", "origin", "main"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("Git LFS upload failed:")
        .has(&format!("  (corrupt) a.dat ({a})"))
        .has(&format!("  (corrupt) b.dat ({b})"))
        .has("hint: Your push was rejected due to missing or corrupt local objects.");
    t.assert_server_objects(name, &[], &[&a, &b]);

    repo.git(["config", "lfs.allowincompletepush", "true"]).ok();
    let run = repo.lfs(["push", "origin", "main"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("Git LFS upload failed:")
        .lacks("lfs.allowincompletepush");
    t.assert_server_objects(name, &[], &[&a, &b]);
}

/// `push --object-id` with an object ID that isn't in the store, or isn't
/// one, fails with exit code 2, naming it, and uploads nothing.
#[test]
fn push_object_id_not_in_store_fails() {
    let t = Test::new();
    let name = "push-object-id-absent";
    let repo = object_id_setup(&t, name, "repo");
    let a = oid("push a\n");
    let absent = oid("absent\n");
    let not_hex = format!("{}g", &a[..63]);
    for bad in [absent.as_str(), &not_hex] {
        let run = repo.lfs(["push", "--object-id", "origin", &a, bad]);
        assert_eq!(run.code(), Some(2), "{run}");
        run.has(bad);
    }
    t.assert_server_objects(name, &[], &[&a]);
}

/// `push --object-id` to an LFS server nothing listens on prints the
/// progress line, then fails with the batch error and exit code 2.
#[test]
fn push_object_id_to_a_server_that_is_down_fails() {
    let t = Test::new();
    let repo = object_id_setup(&t, "push-object-id-down", "repo");
    let refused = crate::harness::RefusedPort::new();
    let port = refused.port();
    repo.git(["config", "lfs.url", &format!("http://127.0.0.1:{port}/")])
        .ok();

    let run = repo.lfs(["push", "--object-id", "origin", &oid("push a\n")]);
    assert_eq!(run.code(), Some(2), "{run}");
    assert!(
        run.stdout()
            .contains("Uploading LFS objects:   0% (0/1), 0 B"),
        "{run}"
    );
    assert!(
        run.stderr()
            .lines()
            .any(|l| l.contains("batch response: ") && l.contains(&format!("127.0.0.1:{port}"))),
        "{run}"
    );
}

/// Batch requests and uploads follow ten redirects.
#[test]
fn push_follows_ten_redirects() {
    let t = Test::new();
    let repo = push_redirected(&t, "push-redirects", 10, 10);
    repo.lfs(["push", "origin", "main"]).ok();
}

/// An eleventh redirect fails a batch request or an upload. Upstream
/// follows any number, as NOTES.md records.
#[test]
fn push_fails_on_an_eleventh_redirect() {
    let t = Test::new();
    for (name, batch, upload) in [
        ("push-redirects-batch", 11, 1),
        ("push-redirects-upload", 1, 11),
    ] {
        let repo = push_redirected(&t, name, batch, upload);
        repo.lfs(["push", "origin", "main"])
            .fails()
            .has("too many redirects");
    }
}

/// A repository for `push_repo_setup` whose batch requests are
/// redirected `batch` times and uploads `upload` times.
fn push_redirected<'a>(t: &'a Test, name: &str, batch: usize, upload: usize) -> Repo<'a> {
    let repo = push_repo_setup(t, name);
    let url = t.server().url();
    let chain = "redirect307/rel/".repeat(batch);
    let lfs_url = format!("{url}/{chain}{name}.git/info/lfs");
    repo.git(["config", "lfs.url", &lfs_url]).ok();
    let key = format!("lfs.{lfs_url}.locksverify");
    repo.git(["config", &key, "false"]).ok();
    // Storage URLs go through `redirect307/objects`, which redirects once.
    repo.git(["config", "lfs.transfer.enablehrefrewrite", "true"])
        .ok();
    let chain = "redirect307/rel/".repeat(upload - 1);
    repo.git([
        "config",
        &format!("url.{url}/{chain}redirect307/objects/.insteadOf"),
        &format!("{url}/storage/"),
    ])
    .ok();
    repo
}

/// Under `GIT_CURL_VERBOSE`, Basic credentials are masked unless
/// `LFS_DEBUG_HTTP` is true, by upstream's reading of a boolean.
#[test]
fn push_shows_credentials_only_with_lfs_debug_http() {
    for (value, shown) in [("1", true), ("yes", true), ("no", false), ("x", false)] {
        let t = Test::new();
        let name = format!("push-debug-http-{value}");
        let repo = push_repo_setup(&t, &name);
        let run = repo
            .lfs_command()
            .args(["push", "origin", "main"])
            .env("GIT_CURL_VERBOSE", "1")
            .env("LFS_DEBUG_HTTP", value)
            .merged()
            .run()
            .ok();
        assert!(run.count("Authorization: Basic") > 0, "{run}");
        // "user:pass"
        assert_eq!(run.count("Basic dXNlcjpwYXNz") > 0, shown, "{value}\n{run}");
        assert_eq!(run.count("Basic * * * * *") > 0, !shown, "{value}\n{run}");
    }
}

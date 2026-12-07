//! `t-clone.sh`.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::harness::{Commit, Repo, Run, Test, git_lfs, oid, pointer, sized};

/// Run `git lfs clone` with `args` in the test's directory.
fn lfs_clone(t: &Test, args: &[&str]) -> Run {
    t.command(t.dir(), git_lfs())
        .args(["clone"])
        .args(args)
        .run()
}

/// Check the clone's hooks are installed, that it has no stray `lfs`
/// directory, and that its status is clean.
#[track_caller]
fn assert_cloned(repo: &Repo) {
    assert_hooks(&repo.git_dir());
    assert!(!repo.path().join("lfs").exists(), "lfs directory");
    repo.assert_clean_status();
}

#[track_caller]
fn assert_hooks(git_dir: &Path) {
    for hook in ["post-checkout", "post-commit", "post-merge", "pre-push"] {
        let path = git_dir.join("hooks").join(hook);
        let mode = std::fs::metadata(&path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            .permissions()
            .mode();
        assert!(mode & 0o111 != 0, "{} isn't executable", path.display());
    }
}

#[track_caller]
fn assert_sizes(repo: &Repo, sizes: &[(&str, usize)]) {
    for (file, size) in sizes {
        assert_eq!(repo.read(file).len(), *size, "{file}");
    }
}

/// The history the clone tests push, the sizes of three of its files
/// after the last commit, and how many objects a checkout downloads.
struct History {
    commits: Vec<Commit>,
    sizes: [(&'static str, usize); 3],
    objects: usize,
}

/// Three commits, with seven objects of which six are checked out.
fn large_history() -> History {
    History {
        commits: vec![
            Commit::new()
                .days_ago(10)
                .file("file1.dat", sized("file1", 100))
                .file("file2.dat", sized("file2", 75)),
            Commit::new()
                .days_ago(7)
                .file("file1.dat", sized("file1", 110))
                .file("file3.dat", sized("file3", 66))
                .file("file4.dat", sized("file4", 23)),
            Commit::new()
                .days_ago(10)
                .file("file5.dat", sized("file5", 120))
                .file("file6.dat", sized("file6", 30)),
        ],
        sizes: [("file1.dat", 110), ("file2.dat", 75), ("file3.dat", 66)],
        objects: 6,
    }
}

/// Two commits with three objects.
fn small_history() -> History {
    History {
        commits: vec![
            Commit::new()
                .days_ago(5)
                .file("file1.dat", sized("file1", 100))
                .file("file2.dat", sized("file2", 75)),
            Commit::new()
                .days_ago(1)
                .file("file3.dat", sized("file3", 30)),
        ],
        sizes: [("file1.dat", 100), ("file2.dat", 75), ("file3.dat", 30)],
        objects: 3,
    }
}

/// Create the remote `name`, and push `history` to it through `base`, one
/// of the server's URLs.
fn push_history(t: &Test, base: &str, name: &str, history: &History) {
    t.remote(name);
    t.command(t.dir(), "git")
        .args(["clone", &format!("{base}/{name}"), name])
        .run()
        .ok();
    let repo = t.repo(name);
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    repo.commit_all("Track *.dat");
    repo.add_commits(&history.commits);
    repo.git(["push", "origin", "main"]).ok();
}

/// `git lfs clone` `url` into `dir`, or the directory Git picks, and check
/// the result.
#[track_caller]
fn check_lfs_clone(t: &Test, url: &str, dir: Option<&str>, history: &History) {
    let mut args = vec![url];
    args.extend(dir);
    lfs_clone(t, &args)
        .ok()
        .has("Cloning into")
        .has("Downloading LFS objects:")
        .lacks("filter")
        .lacks("error");
    let dir = dir.unwrap_or_else(|| url.rsplit('/').next().unwrap());
    let repo = t.repo(dir);
    assert_sizes(&repo, &history.sizes);
    assert_cloned(&repo);
}

/// `git clone` `url`, letting the smudge filter download the objects, and
/// check the result.
#[track_caller]
fn check_git_clone(t: &Test, url: &str, history: &History) {
    t.command(t.dir(), "git")
        .args(["clone", url])
        .run()
        .ok()
        .has("Cloning into");
    let repo = t.repo(url.rsplit('/').next().unwrap());
    assert_sizes(&repo, &history.sizes);
    let objects = repo.git_dir().join("lfs/objects");
    assert_eq!(count_files(&objects), history.objects);
    assert_cloned(&repo);
}

fn count_files(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                count_files(&entry.path())
            } else {
                1
            }
        })
        .sum()
}

fn remove_dir(t: &Test, dir: &str) {
    std::fs::remove_dir_all(t.dir().join(dir)).unwrap();
}

/// The clones `clone` and the cookie test make, from `base`.
fn clone_both_ways(t: &Test, base: &str, name: &str) {
    let history = large_history();
    push_history(t, base, name, &history);
    let url = format!("{base}/{name}");

    check_lfs_clone(t, &url, Some(&format!("{name}1")), &history);
    // The clone the history was pushed from is in the implied directory.
    remove_dir(t, name);
    check_lfs_clone(t, &url, None, &history);
    remove_dir(t, name);
    check_git_clone(t, &url, &history);
}

#[test]
fn clone() {
    let t = Test::new();
    clone_both_ways(&t, t.server().url(), "t-clone");
}

#[test]
fn clone_ssl() {
    let t = Test::new();
    let name = "test-cloneSSL";
    let base = t.server().ssl_url();
    let history = small_history();
    push_history(&t, base, name, &history);
    let url = format!("{base}/{name}");

    check_lfs_clone(&t, &url, Some("testcloneSSL1"), &history);
    remove_dir(&t, name);
    check_git_clone(&t, &url, &history);
}

/// The client certificate tests, with the certificate and keys at
/// `cert`, `key`, and `encrypted` in the global config, relative to `home`
/// if they start with `~/`.
fn client_cert_clones(t: &Test, name: &str, [cert, key, encrypted]: [&str; 3]) {
    let home = t.home();
    let server = t.server();
    for (path, pem) in [
        (cert, server.client_cert_pem()),
        (key, server.client_key_pem()),
        (encrypted, server.client_key_encrypted_pem()),
    ] {
        let path = path
            .strip_prefix("~/")
            .map_or(path.into(), |p| home.join(p));
        std::fs::write(path, pem).unwrap();
    }
    // The passphrase for the certificate and the encrypted key, which Git
    // asks for with their paths and no host.
    for path in [cert, encrypted] {
        let path = path
            .strip_prefix("~/")
            .map_or(path.into(), |p| home.join(p));
        let name = format!("--{}", path.display()).replace('/', "-");
        t.write_creds(&name, "::pass");
    }

    let base = server.client_cert_url();
    t.git_config_global(&format!("http.{base}/.sslCert"), cert);
    t.git_config_global(&format!("http.{base}/.sslKey"), key);

    let history = small_history();
    push_history(t, base, name, &history);
    let url = format!("{base}/{name}");

    // With the plain key, then the encrypted one.
    for encrypted_key in [false, true] {
        if encrypted_key {
            t.git_config_global(&format!("http.{base}/.sslKey"), encrypted);
            t.git_config_global("http.sslCertPasswordProtected", "true");
        }
        check_lfs_clone(t, &url, Some(&format!("{name}-{encrypted_key}")), &history);
        remove_dir(t, name);
        check_git_clone(t, &url, &history);
    }
}

#[test]
fn clone_client_cert() {
    let t = Test::new();
    let home = t.home();
    let paths = ["cert.pem", "key.pem", "key-encrypted.pem"].map(|f| home.join(f));
    let paths = paths.each_ref().map(|p| p.to_str().unwrap());
    client_cert_clones(&t, "test-cloneClientCert", paths);
}

#[test]
fn clone_client_cert_with_homedir_certs() {
    let t = Test::new();
    client_cert_clones(
        &t,
        "test-cloneClientCert-homedir",
        [
            "~/lfs-client-cert-file",
            "~/lfs-client-key-file",
            "~/lfs-client-key-file-encrypted",
        ],
    );
}

/// The passphrase of an encrypted client key is asked for as a password
/// only, since a key has no username.
#[test]
fn askpass_gets_only_the_password_prompt_for_a_client_key() {
    let t = Test::new();
    let home = t.home();
    let server = t.server();
    let [cert, key, encrypted] = ["cert.pem", "key.pem", "key-encrypted.pem"].map(|f| home.join(f));
    std::fs::write(&cert, server.client_cert_pem()).unwrap();
    std::fs::write(&key, server.client_key_pem()).unwrap();
    std::fs::write(&encrypted, server.client_key_encrypted_pem()).unwrap();
    let base = server.client_cert_url();
    t.git_config_global(&format!("http.{base}/.sslCert"), cert.to_str().unwrap());
    t.git_config_global(&format!("http.{base}/.sslKey"), key.to_str().unwrap());

    let name = "askpass-client-key";
    push_history(&t, base, name, &small_history());
    let repo = t.repo(name);
    repo.remove_local_objects();
    repo.git(["config", "credential.helper", ""]).ok();
    let sslkey = format!("http.{base}/.sslKey");
    t.git_config_global(&sslkey, encrypted.to_str().unwrap());

    let run = repo
        .lfs_command()
        .args(["fetch"])
        .env("GIT_TRACE", "1")
        .env("GIT_ASKPASS", "lfs-askpass")
        .merged()
        .run()
        .ok();
    assert_eq!(run.count("lfs-askpass Username for \"cert:"), 0, "{run}");
    let prompt = format!(
        "lfs-askpass Password for \"cert://{}\"",
        encrypted.display()
    );
    assert!(run.count(&prompt) >= 1, "{run}");
}

#[test]
fn clone_with_flags() {
    let t = Test::new();
    let name = "t-clone-flags";
    t.remote(name);
    let repo = t.clone(name, name);
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    repo.commit_all("Track *.dat");
    repo.add_commits(&[
        Commit::new()
            .days_ago(10)
            .file("file1.dat", sized("file1", 100))
            .file("file2.dat", sized("file2", 75)),
        Commit::new()
            .days_ago(7)
            .new_branch("branch2")
            .file("fileonbranch2.dat", sized("fileonbranch2", 66)),
        Commit::new()
            .days_ago(3)
            .on("main")
            .file("file3.dat", sized("file3", 120))
            .file("file4.dat", sized("file4", 30)),
    ]);
    repo.git(["push", "origin", "main", "branch2"]).ok();

    let url = t.remote_url(name);
    let dir = "testflagsclone1";
    let template = t.dir().join("templatedir");
    std::fs::create_dir(&template).unwrap();

    // Many of these do nothing here, but they aren't rejected.
    lfs_clone(
        &t,
        &[
            "--template",
            template.to_str().unwrap(),
            "--local",
            "--no-hardlinks",
            "--shared",
            "--verbose",
            "--progress",
            "--recursive",
            &url,
            dir,
        ],
    )
    .ok();
    remove_dir(&t, dir);

    // Without a checkout, the objects of the default branch are fetched.
    let assert_main_objects = |clone: &Repo| {
        for (file, size) in [("file1", 100), ("file2", 75), ("file3", 120), ("file4", 30)] {
            clone.assert_local_object(&oid(sized(file, size)), size);
        }
    };
    lfs_clone(&t, &["--quiet", "--no-checkout", &url, dir]).ok();
    assert!(!t.dir().join(dir).join("file1.dat").exists());
    assert_main_objects(&t.repo(dir));
    remove_dir(&t, dir);

    lfs_clone(
        &t,
        &[
            "--branch",
            "branch2",
            "--recurse-submodules",
            "--origin",
            "differentorigin",
            &url,
            dir,
        ],
    )
    .ok();
    let clone = t.repo(dir);
    // Only on branch2.
    assert!(clone.path().join("fileonbranch2.dat").exists());
    clone.git(["remote", "get-url", "differentorigin"]).ok();
    assert_cloned(&clone);
    remove_dir(&t, dir);

    let git_dir = t.dir().join("separategitdir");
    lfs_clone(
        &t,
        &["--separate-git-dir", git_dir.to_str().unwrap(), &url, dir],
    )
    .ok();
    let dot_git = t.dir().join(dir).join(".git");
    assert!(dot_git.is_file(), ".git isn't a file");
    assert!(git_dir.join("objects").is_dir());
    assert_hooks(&git_dir);
    let clone = t.repo(dir);
    assert!(!clone.path().join("lfs").exists(), "lfs directory");
    clone.assert_clean_status();
    remove_dir(&t, dir);

    lfs_clone(&t, &["--bare", &url, dir]).ok();
    assert!(t.dir().join(dir).join("objects").is_dir());
    assert_hooks(&t.dir().join(dir));
    assert_main_objects(&t.repo(dir));
    remove_dir(&t, dir);

    lfs_clone(&t, &["-l", "-v", "-n", "-s", "-b", "branch2", &url, dir]).ok();
}

/// Commit `a.dat` and `b.dat`, with "a" and "b", to the new remote
/// `name`.
fn ab_setup<'a>(t: &'a Test, name: &str, extra: &[&str]) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    repo.write("a.dat", "a");
    for file in extra {
        repo.write(file, "a");
    }
    repo.write("b.dat", "b");
    repo.git(["add", "."]).ok();
    let changed = format!("{} files changed", 3 + extra.len());
    repo.git(["commit", "-m", "add a.dat, b.dat"])
        .ok()
        .has("main (root-commit)")
        .has(&changed)
        .has("create mode 100644 a.dat")
        .has("create mode 100644 b.dat")
        .has("create mode 100644 .gitattributes");
    repo
}

#[test]
fn clone_with_include_exclude_args() {
    let t = Test::new();
    let name = "clone_include_exclude";
    let repo = ab_setup(&t, name, &["a-dupe.dat", "dupe-a.dat"]);
    repo.git(["push", "origin", "main"])
        .ok()
        .has("main -> main")
        .has("Uploading LFS objects: 100% (2/2), 2 B");
    let url = t.remote_url(name);
    let (a, b) = (oid("a"), oid("b"));

    lfs_clone(&t, &[&url, "clone_with_includes", "-I", "a*.dat"]).ok();
    let clone = t.repo("clone_with_includes");
    clone.assert_local_object(&a, 1);
    clone.refute_local_object(&b);
    assert_eq!(clone.read("a.dat"), "a");
    assert_eq!(clone.read("a-dupe.dat"), "a");
    assert_eq!(clone.read("dupe-a.dat"), pointer(&a, 1));
    assert_eq!(clone.read("b.dat"), pointer(&b, 1));
    assert_cloned(&clone);

    lfs_clone(
        &t,
        &[&url, "clone_with_excludes", "-I", "b.dat", "-X", "a.dat"],
    )
    .ok();
    let clone = t.repo("clone_with_excludes");
    clone.assert_local_object(&b, 1);
    clone.refute_local_object(&a);
    assert_eq!(clone.read("a.dat"), pointer(&a, 1));
    assert_eq!(clone.read("b.dat"), "b");
    assert_cloned(&clone);
}

#[test]
fn clone_with_lfsconfig() {
    let t = Test::new();
    let name = "clone_with_lfsconfig";
    let repo = ab_setup(&t, name, &[]);
    let url = t.remote_url(name);
    let (a, b) = (oid("a"), oid("b"));

    let set_lfsconfig = |settings: &[(&str, &str)], message: &str| {
        for (key, value) in settings {
            repo.git(["config", "-f", ".lfsconfig", *key, *value]).ok();
        }
        repo.git(["add", ".lfsconfig"]).ok();
        repo.git(["commit", "-m", message])
            .ok()
            .has("main")
            .has("1 file changed");
    };
    // Clone into `dir` with `args`, and check which object it fetched.
    let check = |dir: &str, args: &[&str], fetched: &str, skipped: &str| {
        let mut all = vec![url.as_str(), dir];
        all.extend(args);
        lfs_clone(&t, &all).ok();
        let clone = t.repo(dir);
        clone.assert_local_object(fetched, 1);
        clone.refute_local_object(skipped);
        assert_cloned(&clone);
    };

    set_lfsconfig(&[("lfs.fetchinclude", "a*")], "config lfs.fetchinclude a*");
    repo.git(["push", "origin", "main"])
        .ok()
        .has("main -> main")
        .has("Uploading LFS objects: 100% (2/2), 2 B");
    check("clone_with_config_include", &[], &a, &b);
    check(
        "clone_with_config_include_and_args",
        &["-I", "b.dat"],
        &b,
        &a,
    );

    set_lfsconfig(
        &[("lfs.fetchinclude", "b*"), ("lfs.fetchexclude", "a*")],
        "config lfs.fetchinclude b*",
    );
    repo.git(["push", "origin", "main"])
        .ok()
        .has("main -> main");
    check("clone_with_config_exclude", &[], &b, &a);
    check(
        "clone_with_config_exclude_and_args",
        &["-I", "a.dat", "-X", "b.dat"],
        &a,
        &b,
    );
}

#[test]
fn clone_without_clean_filter() {
    let t = Test::new();
    let name = "clone_with_clean";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    repo.write("a.dat", "a");
    repo.git(["add", "a.dat", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "add a.dat"])
        .ok()
        .has("main (root-commit)");
    repo.git(["push", "origin", "main"])
        .ok()
        .has("main -> main")
        .has("Uploading LFS objects: 100% (1/1), 1 B");

    t.command(t.dir(), git_lfs()).args(["uninstall"]).run().ok();
    t.command(t.dir(), "git")
        .args(["config", "--list"])
        .run()
        .ok()
        .lacks("filter.lfs.clean");

    let dir = "clone_without_clean";
    let run = lfs_clone(&t, &[&t.remote_url(name), dir, "-I", "a*.dat"]).ok();
    assert!(run.stdout().contains("Git LFS is not installed"), "{run}");
    let clone = t.repo(dir);
    let a = oid("a");
    clone.assert_local_object(&a, 1);
    assert_eq!(clone.read("a.dat"), pointer(&a, 1));
}

/// Track `*.dat`, write `contents` to `file`, and add the submodules in
/// `submodules`, as (path, remote) pairs.
fn commit_with_submodules(
    t: &Test,
    repo: &Repo,
    file: &str,
    contents: &str,
    submodules: &[(&str, &str)],
    message: &str,
) {
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    repo.write(file, contents);
    for (path, remote) in submodules {
        repo.git(["submodule", "add", &t.remote_url(remote), path])
            .ok();
        repo.git(["submodule", "update"]).ok();
    }
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", message]).ok();
    repo.git(["push", "origin", "main"]).ok();
}

#[test]
fn clone_with_submodules() {
    let t = Test::new();
    let (root, sub1, sub2) = ("submod-root", "submod-level1", "submod-level2");
    for name in [root, sub1, sub2] {
        t.remote(name);
    }
    let contents_sub2 = "Inception. Now, before you bother telling me it's impossible...";
    let contents_sub1 = "We're dreaming?";
    let contents_root = "Downwards is the only way forwards.";

    let repo = t.clone(sub2, "submod2");
    commit_with_submodules(
        &t,
        &repo,
        "sub2.dat",
        contents_sub2,
        &[],
        "Nested submodule level 2",
    );
    let repo = t.clone(sub1, "submod1");
    commit_with_submodules(
        &t,
        &repo,
        "sub1.dat",
        contents_sub1,
        &[("sub2", sub2)],
        "Nested submodule level 1",
    );
    let repo = t.clone(root, "rootrepo");
    commit_with_submodules(
        &t,
        &repo,
        "root.dat",
        contents_root,
        &[("sub1", sub1)],
        "Root repo",
    );

    lfs_clone(&t, &["--recursive", &t.remote_url(root), "submod-clone"]).ok();
    let clone = t.repo("submod-clone");
    assert_cloned(&clone);
    for (dir, file, contents) in [
        ("", "root.dat", contents_root),
        ("sub1", "sub1.dat", contents_sub1),
        ("sub1/sub2", "sub2.dat", contents_sub2),
    ] {
        let repo = clone.at(dir);
        repo.assert_local_object(&oid(contents), contents.len());
        assert_eq!(repo.read(file).len(), contents.len(), "{dir}/{file}");
    }
}

/// A submodule whose `git lfs pull` fails makes the clone exit 2.
#[test]
fn clone_with_a_submodule_that_cannot_be_pulled() {
    let t = Test::new();
    let (root, sub) = ("submod-fail-root", "submod-fail-sub");
    t.remote(root);
    t.remote(sub);
    let contents = "gone from the server";
    let repo = t.clone(sub, "submod-fail-sub");
    commit_with_submodules(&t, &repo, "sub.dat", contents, &[], "Submodule");
    let repo = t.clone(root, "submod-fail-root");
    commit_with_submodules(&t, &repo, "root.dat", "root", &[("sub", sub)], "Root repo");
    t.server().delete_object(sub, &oid(contents));

    let run = lfs_clone(
        &t,
        &["--recursive", &t.remote_url(root), "submod-fail-clone"],
    );
    assert_eq!(run.code(), Some(2), "{run}");
    assert!(
        run.stderr()
            .contains("Error performing `git lfs pull` for submodules"),
        "{run}"
    );
}

#[test]
fn clone_in_current_directory() {
    let t = Test::new();
    let name = "clone_in_current_dir";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok().has(r#"Tracking "*.dat""#);
    let contents = "contents";
    repo.write("a.dat", contents);
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"])
        .ok()
        .has("main (root-commit)")
        .has("2 files changed")
        .has("create mode 100644 a.dat")
        .has("create mode 100644 .gitattributes");
    repo.git(["push", "origin", "main"]).ok();

    let dir = format!("{name}-clone");
    std::fs::create_dir(t.dir().join(&dir)).unwrap();
    let clone = t.repo(&dir);
    clone
        .lfs_command()
        .args(["clone", &t.remote_url(name), "."])
        .run()
        .ok();
    clone.lfs(["fsck"]).ok();
    clone.assert_local_object(&oid(contents), 8);
    assert_cloned(&clone);
}

#[test]
fn clone_empty_repository() {
    let t = Test::new();
    let name = "clone_empty";
    t.remote(name);
    lfs_clone(&t, &[&t.remote_url(name), name]).ok();
}

#[test]
fn clone_bare_empty_repository() {
    let t = Test::new();
    let name = "clone_bare_empty";
    t.remote(name);
    lfs_clone(&t, &[&t.remote_url(name), name, "--bare"]).ok();
}

/// The server wants a cookie for repositories named `require-cookie-*`.
/// Go's cookie jar ignores cookies for IP addresses, so the clone uses
/// localhost, which needs its own credentials.
#[test]
fn clone_http_server_proxy_require_cookies() {
    let t = Test::new();
    let cookies = t.dir().join("cookies.txt");
    std::fs::write(
        &cookies,
        "localhost\tTRUE\t/\tFALSE\t2145916800\tCOOKIE_GITLFS\tsecret\n",
    )
    .unwrap();
    t.git_config_global("http.cookieFile", cookies.to_str().unwrap());
    t.write_creds("localhost", ":user:pass");
    clone_both_ways(&t, &t.localhost_url(), "require-cookie-test");
}

/// A hook that came with the clone, from a template, and isn't ours is
/// reported, as by `git lfs install`.
#[test]
fn clone_with_a_hook_from_a_template() {
    let t = Test::new();
    let name = "clone-template-hook";
    t.remote_with_file(name, "a.dat");
    let hooks = t.dir().join("template/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-push");
    std::fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let template = format!("--template={}", t.dir().join("template").display());
    let run = lfs_clone(&t, &[&template, &t.remote_url(name), "clone"])
        .fails()
        .has("Hook already exists: pre-push")
        .has("\techo mine");
    assert_eq!(run.code(), Some(2), "{run}");
    // The clone is there, and the hook is as it was.
    let clone = t.repo("clone");
    assert_eq!(
        std::fs::read_to_string(clone.git_dir().join("hooks/pre-push")).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
}

/// With `--skip-repo`, a hook from a template that isn't ours is left
/// alone and the clone succeeds. `--include=` and `--exclude=` pick the
/// objects, and the repository can follow `--`.
#[test]
fn clone_with_skip_repo_and_options_in_equals_form() {
    let t = Test::new();
    let name = "clone-skip-repo";
    let repo = ab_setup(&t, name, &[]);
    repo.git(["push", "origin", "main"]).ok();
    let hooks = t.dir().join("template/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-push");
    std::fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let template = format!("--template={}", t.dir().join("template").display());
    lfs_clone(
        &t,
        &[
            &template,
            "--skip-repo",
            "--include=*.dat",
            "--exclude=b.dat",
            "--",
            &t.remote_url(name),
            "clone",
        ],
    )
    .ok();
    let clone = t.repo("clone");
    assert_eq!(
        std::fs::read_to_string(clone.git_dir().join("hooks/pre-push")).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
    assert_eq!(clone.read("a.dat"), "a");
    assert_eq!(clone.read("b.dat"), pointer(&oid("b"), 1));
}

/// When `git clone` fails, so does `git lfs clone`, with exit code 2 and
/// Git's exit status.
#[test]
fn clone_when_git_clone_fails() {
    let t = Test::new();
    let run = lfs_clone(&t, &["--", "--not-an-option", "clone"]);
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("error: unknown option `not-an-option'")
        .has("`git clone` failed: exit status 129");
    assert!(!t.dir().join("clone").exists());
}

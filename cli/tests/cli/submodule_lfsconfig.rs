//! `t-submodule-lfsconfig.sh`.

use crate::harness::{Repo, Test, helper_dir, oid};

const LFS_NAME: &str = "submodule-config-test-lfs";
const REPO_NAME: &str = "submodule-config-test-repo";
const SUB_NAME: &str = "submodule-config-test-submodule";
const SUB_CONTENT: &str = "submodule lfs file";
const REPO_CONTENT: &str = "repository lfs file";

/// A repository with a submodule, each with an LFS file. Both store their
/// objects in a third remote, set in their `.lfsconfig`.
fn setup(t: &Test) {
    t.remote(LFS_NAME);
    t.remote(SUB_NAME);
    let sub = t.clone(SUB_NAME, "submod");
    sub.git([
        "config",
        "-f",
        ".lfsconfig",
        "lfs.url",
        &t.endpoint(LFS_NAME),
    ])
    .ok();
    sub.lfs(["track", "*.dat"]).ok();
    sub.write("dir/test.dat", SUB_CONTENT);
    sub.git(["add", ".lfsconfig", ".gitattributes", "dir"]).ok();
    sub.git(["commit", "-m", "create submodule"]).ok();
    sub.git(["push", "origin", "main"]).ok();
    t.assert_server_objects(LFS_NAME, &[&oid(SUB_CONTENT)], &[]);

    t.remote(REPO_NAME);
    let repo = t.clone(REPO_NAME, "repo");
    repo.git([
        "config",
        "-f",
        ".lfsconfig",
        "lfs.url",
        &t.endpoint(LFS_NAME),
    ])
    .ok();
    repo.git([
        "submodule",
        "add",
        "-b",
        "main",
        &t.remote_url(SUB_NAME),
        "sub",
    ])
    .ok();
    repo.git(["submodule", "update"]).ok();
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("dir/test.dat", REPO_CONTENT);
    repo.git([
        "add",
        ".gitattributes",
        ".lfsconfig",
        ".gitmodules",
        "dir",
        "sub",
    ])
    .ok();
    repo.git(["commit", "-m", "create repo"]).ok();
    repo.git(["push", "origin", "main"]).ok();
    t.assert_server_objects(LFS_NAME, &[&oid(REPO_CONTENT)], &[]);
}

#[test]
fn submodule_env_with_lfsconfig() {
    let t = Test::new();
    setup(&t);
    let endpoint = format!("Endpoint={} (auth=basic)\n", t.endpoint(LFS_NAME));
    let repo = t.repo("repo");
    for dir in ["", "sub", "sub/dir"] {
        let run = repo.at(dir).lfs(["env"]).ok();
        assert!(run.stdout().contains(&endpoint), "{dir:?}\n{run}");
    }
}

#[test]
fn submodule_update_init_remote_with_lfsconfig() {
    let t = Test::new();
    setup(&t);
    let clone = t.clone(REPO_NAME, "clone");
    assert_eq!(clone.read("dir/test.dat"), REPO_CONTENT);
    clone
        .git(["submodule", "update", "--init", "--remote"])
        .ok();
    assert_eq!(clone.read("sub/dir/test.dat"), SUB_CONTENT);
}

/// Stage a submodule entry for a placeholder commit, with a URL in
/// `.gitmodules` that adds the config lines `inject`.
fn add_exploit_submodule(t: &Test, repo: &Repo<'_>, name: &str, inject: &str) {
    repo.git(["commit", "--allow-empty", "-m", "exploit submodule"])
        .ok();
    let commit = repo.rev_parse("HEAD");
    repo.git(["update-ref", "-d", "refs/heads/main"]).ok();
    let url = format!("{}-submodule\n{inject}", t.remote_url(name));
    let gitmodules = [
        ("submodule.exploit.path", "exploit-submodule"),
        ("submodule.exploit.url", url.as_str()),
    ];
    for (key, value) in gitmodules {
        repo.git(["config", "--file", ".gitmodules", key, value])
            .ok();
    }
    repo.git([
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{commit},exploit-submodule"),
    ])
    .ok();
}

/// Copy the malicious program into `repo` as `name`.
fn plant(repo: &Repo<'_>, name: &str) {
    std::fs::copy(
        helper_dir().join("lfstest-exploitcheck"),
        repo.path().join(name),
    )
    .unwrap();
}

/// `git submodule init` copies a submodule's URL into `.git/config`. A URL
/// with a line feed must not add a config line there, here one overriding
/// the standalone adapter used for local remotes.
#[test]
fn submodule_url_with_injected_custom_adapter() {
    let t = Test::new();
    let name = "submodule-adapter-injection";
    let repo = t.init(name);
    repo.lfs(["track", "*.bin"]).ok();
    repo.write("test.bin", "test");
    plant(&repo, "adapter");
    add_exploit_submodule(
        &t,
        &repo,
        name,
        "lfs.customtransfer.lfs-standalone-file.path=./adapter",
    );
    repo.git([
        "add",
        ".gitattributes",
        ".gitmodules",
        "adapter",
        "test.bin",
    ])
    .ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    t.command(t.dir(), "git")
        .args(["clone", name, &format!("{name}-assert")])
        .run()
        .ok();
    let clone = t.repo(&format!("{name}-assert"));
    clone.git(["submodule", "init"]).ok();
    std::fs::remove_dir_all(clone.git_dir().join("lfs/objects")).unwrap();

    let run = clone
        .lfs_command()
        .args(["pull"])
        .env("GIT_TRACE", "1")
        .merged()
        .run();
    assert!(!clone.path().join("exploit").exists(), "{run}");
    let run = run.ok();
    let execs = run
        .output()
        .lines()
        .filter(|l| l.contains("exec: ") && l.contains("adapter"))
        .count();
    assert_eq!(execs, 0, "{run}");
    clone.assert_local_object(&oid("test"), 4);
}

/// As above, with a line adding a pointer extension, which must not run
/// when a file is added.
#[test]
fn submodule_url_with_injected_pointer_extension() {
    let t = Test::new();
    let name = "submodule-pointer-extension-injection";
    let repo = t.init(name);
    repo.lfs(["track", "*.bin"]).ok();
    add_exploit_submodule(
        &t,
        &repo,
        name,
        "lfs.extension.exploit.clean=./ext-clean %f\nlfs.extension.exploit.priority=1",
    );
    plant(&repo, "ext-clean");
    repo.git(["add", ".gitattributes", ".gitmodules", "ext-clean"])
        .ok();
    repo.git(["submodule", "init"]).ok();

    repo.write("test.bin", "test");
    let run = repo
        .command("git")
        .args(["add", "test.bin"])
        .env("GIT_TRACE", "1")
        .merged()
        .run();
    assert!(!repo.path().join("exploit").exists(), "{run}");
    let execs = run
        .output()
        .lines()
        .filter(|l| l.contains("exec: ") && l.contains("ext-clean"))
        .count();
    assert_eq!(execs, 0, "{run}");
    repo.git(["cat-file", "-p", ":test.bin"])
        .ok()
        .lacks("ext-0-exploit");
    repo.assert_local_object(&oid("test"), 4);
}

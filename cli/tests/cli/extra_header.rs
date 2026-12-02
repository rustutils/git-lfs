//! `t-extra-header.sh`.
//!
//! The `requirecreds` tests run with `GIT_TRACE`, so that the checks for
//! credential lines can fail. The shell tests run without it.

use crate::harness::{Repo, Test};

/// Commit `a.dat` in `repo`, tracked.
fn commit_dat(repo: &Repo) {
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", "contents");
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
}

/// Push `main` with `X-Foo` headers configured as `key`, and check that
/// both went with the requests.
fn assert_pushes_headers(repo: &Repo, key: &str) {
    for value in ["X-Foo: bar", "X-Foo: baz"] {
        repo.git(["config", "--add", key, value]).ok();
    }
    commit_dat(repo);

    repo.command("git")
        .args(["push", "origin", "main"])
        .env("GIT_CURL_VERBOSE", "1")
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok()
        .has("> X-Foo: bar")
        .has("> X-Foo: baz");
}

#[test]
fn http_url_extraheader() {
    let t = Test::new();
    let name = "copy-headers";
    let repo = t.remote_and_clone(name);
    let key = format!("http.{}.extraHeader", t.endpoint(name));
    assert_pushes_headers(&repo, &key);
}

/// Not from the shell suite. Only the headers of the key whose URL
/// matches best are sent, and those of `http.extraHeader` only when no
/// URL matches.
#[test]
fn http_url_extraheader_best_match_only() {
    let t = Test::new();
    let name = "best-headers";
    let repo = t.remote_and_clone(name);
    commit_dat(&repo);
    let push = || {
        repo.lfs_command()
            .args(["push", "origin", "main"])
            .env("GIT_CURL_VERBOSE", "1")
            .merged()
            .run()
            .ok()
    };
    repo.git(["config", "http.extraHeader", "X-Level: all"])
        .ok();
    push().has("> X-Level: all");

    let server = format!("http.{}/.extraHeader", t.server().url());
    repo.git(["config", &server, "X-Level: server"]).ok();
    push().has("> X-Level: server").lacks("> X-Level: all");

    let endpoint = format!("http.{}.extraHeader", t.endpoint(name));
    for value in ["X-Level: repo", "X-Level: repo again"] {
        repo.git(["config", "--add", &endpoint, value]).ok();
    }
    push()
        .has("> X-Level: repo")
        .has("> X-Level: repo again")
        .lacks("> X-Level: server")
        .lacks("> X-Level: all");
}

/// Basic credentials for the user the `requirecreds` repositories want,
/// who isn't the one in the credential store.
const AUTH: &str = "Basic cmVxdWlyZWNyZWRzOnBhc3M=";

/// Push `main` and check that no credentials were looked up.
#[track_caller]
fn assert_pushes_without_credentials(repo: &Repo) {
    commit_dat(repo);
    let run = repo
        .command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok();
    for line in [
        "creds: filling with GIT_ASKPASS",
        "creds: git credential approve",
        "creds: git credential cache",
        "creds: git credential fill",
        "creds: git credential reject",
    ] {
        assert_eq!(run.count(line), 0, "{line}\n{run}");
    }
}

#[test]
fn http_url_extraheader_with_authorization() {
    let t = Test::new();
    let repo = t.remote_and_clone("requirecreds-extraHeader");
    repo.git([
        "config",
        "--add",
        "http.extraHeader",
        &format!("Authorization: {AUTH}"),
    ])
    .ok();

    assert_pushes_without_credentials(&repo);
}

/// The header's name in the wrong case still counts.
#[test]
fn http_url_extraheader_with_authorization_casing() {
    let t = Test::new();
    let repo = t.remote_and_clone("requirecreds-extraHeaderCasing");
    repo.git(["config", "--local", "--add", "lfs.access", "basic"])
        .ok();
    repo.git([
        "config",
        "--local",
        "--add",
        "http.extraHeader",
        &format!("AUTHORIZATION: {AUTH}"),
    ])
    .ok();

    assert_pushes_without_credentials(&repo);
}

/// A key for the Git URL applies to the LFS one, without the URL's case
/// changed, and with `ExtraHeader` in any case.
#[test]
fn http_url_extraheader_with_mixed_case_urls() {
    let t = Test::new();
    let name = "Mixed-Case-Headers";
    let repo = t.remote_and_clone(name);
    let key = format!("http.{}.git.ExtraHeader", t.remote_url(name));
    assert_pushes_headers(&repo, &key);
}

/// The `User-Agent` of the request that `git lfs locks` makes in a new
/// repository, after `setup` has changed the command.
fn sent_user_agent(dir: &str, config: Option<&str>, env: Option<&str>) -> String {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/repo.git/info/lfs",
        listener.local_addr().unwrap()
    );
    // Answer one request with a 404, and hand back its head.
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
            head.push(byte[0]);
        }
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        String::from_utf8_lossy(&head).into_owned()
    });

    let t = Test::new();
    let repo = t.init(dir);
    repo.git(["config", "lfs.url", &url]).ok();
    // Git's own setting, which Git LFS leaves to Git.
    repo.git(["config", "http.userAgent", "for-git-only"]).ok();
    if let Some(value) = config {
        repo.git(["config", "lfs.useragent", value]).ok();
    }
    let mut command = repo.lfs_command().args(["locks"]);
    if let Some(value) = env {
        command = command.env("GIT_LFS_USER_AGENT", value);
    }
    command.run().fails();

    let head = server.join().unwrap();
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("user-agent")
                .then(|| value.to_owned())
        })
        .unwrap_or_else(|| panic!("no User-Agent in:\n{head}"))
}

/// Not from the shell suite. Every request has a `User-Agent`, with our
/// own name and not upstream's `git-lfs`.
#[test]
fn requests_have_a_user_agent() {
    let agent = sent_user_agent("user-agent", None, None);
    assert!(agent.starts_with("git-lfs-rs/"), "{agent}");
}

/// Not from the shell suite. `lfs.useragent` replaces the `User-Agent`,
/// and `GIT_LFS_USER_AGENT` wins over it.
#[test]
fn user_agent_can_be_set() {
    let agent = sent_user_agent("user-agent-config", Some("from-config/1"), None);
    assert_eq!(agent, "from-config/1");
    let agent = sent_user_agent("user-agent-env", Some("from-config/1"), Some("from-env/2"));
    assert_eq!(agent, "from-env/2");
}

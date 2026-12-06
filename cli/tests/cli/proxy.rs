//! Proxies, from `http.proxy` and the environment.
//!
//! Neither we nor upstream send a request to a loopback address through a
//! proxy, so the LFS URL here names a host that only the proxy can reach.

use crate::harness::{Cmd, RecordingProxy, RefusedPort, Repo, Test};

const HOST: &str = "lfs.test";

/// A clone of a remote with one LFS file and no local objects, whose LFS
/// URL is on [`HOST`], with a proxy in front of the test server.
fn setup(t: &Test) -> (Repo<'_>, RecordingProxy) {
    t.write_creds(HOST, ":user:pass");
    let repo = t.remote_with_file("proxy", "a.dat");
    repo.remove_local_objects();
    let server = t.server().url().trim_start_matches("http://").to_owned();
    let port = server.rsplit_once(':').unwrap().1;
    repo.git(["config", "lfs.url", &lfs_url(port)]).ok();
    (repo, RecordingProxy::new(&server))
}

fn lfs_url(port: &str) -> String {
    format!("http://{HOST}:{port}/proxy.git/info/lfs")
}

/// `git lfs fetch` in `repo`.
fn fetch(repo: &Repo) -> Cmd {
    repo.lfs_command().args(["fetch"])
}

/// A proxy URL nothing listens on, and the port that keeps it that way.
fn dead_proxy() -> (String, RefusedPort) {
    let port = RefusedPort::new();
    (format!("http://127.0.0.1:{}", port.port()), port)
}

/// `http.proxy`, and `http.<url>.proxy` for the LFS URL, are used.
#[test]
fn proxy_setting_is_used() {
    for scoped in [false, true] {
        let t = Test::new();
        let (repo, proxy) = setup(&t);
        let key = match scoped {
            false => "http.proxy".to_owned(),
            true => format!(
                "http.{}.proxy",
                repo.git(["config", "lfs.url"]).ok().stdout().trim()
            ),
        };
        repo.git(["config", &key, &proxy.url()]).ok();
        let run = fetch(&repo).run().ok();
        assert!(
            proxy.sent().contains(&format!("POST http://{HOST}:")),
            "{key}: {run}\n{}",
            proxy.sent()
        );
    }
}

/// `http.proxy` wins over the proxy environment variables.
#[test]
fn proxy_setting_wins_over_the_environment() {
    let t = Test::new();
    let (repo, proxy) = setup(&t);
    let (dead, _port) = dead_proxy();
    repo.git(["config", "http.proxy", &proxy.url()]).ok();
    fetch(&repo)
        .env("HTTP_PROXY", &dead)
        .env("HTTPS_PROXY", &dead)
        .env("http_proxy", &dead)
        .run()
        .ok();
    assert!(proxy.sent().contains(HOST), "{}", proxy.sent());
}

/// Without `http.proxy`, `HTTP_PROXY` is used.
#[test]
fn proxy_from_the_environment_is_used() {
    let t = Test::new();
    let (repo, proxy) = setup(&t);
    fetch(&repo).env("HTTP_PROXY", proxy.url()).run().ok();
    assert!(proxy.sent().contains(HOST), "{}", proxy.sent());
}

/// A host that `NO_PROXY` lists doesn't go through `http.proxy`.
#[test]
fn no_proxy_bypasses_the_proxy_setting() {
    let t = Test::new();
    let (repo, proxy) = setup(&t);
    repo.git(["config", "http.proxy", &proxy.url()]).ok();
    // The host doesn't resolve without the proxy.
    fetch(&repo).env("NO_PROXY", HOST).run().fails();
    assert_eq!(proxy.sent(), "");
}

/// A request to a loopback address doesn't go through a proxy.
#[test]
fn loopback_addresses_are_not_proxied() {
    let t = Test::new();
    let (repo, _proxy) = setup(&t);
    let (dead, _port) = dead_proxy();
    repo.git(["config", "--unset", "lfs.url"]).ok();
    repo.git(["config", "http.proxy", &dead]).ok();
    fetch(&repo).run().ok();
}

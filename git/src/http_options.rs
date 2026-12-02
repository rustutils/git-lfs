//! Read git's `http.<key>` and `http.<url>.<key>` settings.
//!
//! [`HttpOptions`] holds the TLS settings and `http.cookieFile` for one URL,
//! and [`HttpConfig`] reads them once to look up for many URLs.
//! [`ExtraHeaders`] gives the `http.extraHeader` values for a URL, and
//! [`lfs_url_bool`] reads URL-scoped `lfs.<url>.<key>` booleans.
//!
//! A URL-scoped key applies when its URL equals the request URL or is a
//! prefix of it ending at a `/`, compared without case. The longest match
//! wins. This is simpler than git's matching, which also handles
//! wildcards, user names and default ports.
//!
//! Other TLS settings, such as `http.sslCertPasswordProtected`, are not
//! read.

use std::path::Path;
use std::process::Command;

use crate::{Config, Error};

/// HTTP settings that apply to one URL.
///
/// Two URLs with equal options can share an HTTP client.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct HttpOptions {
    /// `http.sslCAInfo`: path to a PEM bundle of trusted CAs.
    pub ssl_ca_info: Option<String>,
    /// `http.sslVerify`: whether to verify the server's certificate.
    ///
    /// `None` when unset or not a boolean, which means verify. Only `false`,
    /// `no`, `off`, `0`, and `f` turn verification off, or a true
    /// `GIT_SSL_NO_VERIFY`, which takes precedence. Upstream also turns
    /// it off for a global value it doesn't recognize, such as a typo.
    pub ssl_verify: Option<bool>,
    /// The `http.sslVerify` value, when it's set but isn't a boolean.
    ///
    /// Verification stays on. The caller can warn about it.
    pub ssl_verify_invalid: Option<String>,
    /// `http.sslCert`: path to a PEM client certificate, used with
    /// [`Self::ssl_key`]. A leading `~` is expanded here, as for the other
    /// paths.
    pub ssl_cert: Option<String>,
    /// `http.sslKey`: path to the client certificate's PEM private key.
    pub ssl_key: Option<String>,
    /// `http.cookieFile`: path to a Netscape-format cookie file to send
    /// cookies from, such as a load balancer's session cookie.
    pub cookie_file: Option<String>,
}

impl HttpOptions {
    /// Read the settings for `url`.
    ///
    /// Each setting comes from the best matching `http.<url>.<key>`, or
    /// from `http.<key>` when none matches. To look up several URLs, use
    /// [`HttpConfig`], which reads the config once.
    pub fn for_url(cwd: &Path, url: &str) -> Result<Self, Error> {
        Ok(HttpConfig::load(cwd)?.options_for(url))
    }
}

/// The `http.*` TLS and cookie settings, read once, to look up per URL.
#[derive(Debug, Clone, Default)]
pub struct HttpConfig {
    /// Every `http.<url>.<key>` entry, as `(url, key, value)`.
    scoped: Vec<(String, String, String)>,
    /// The unscoped `http.<key>` values, by lowercase key.
    global: Vec<(&'static str, Option<String>)>,
    /// `GIT_SSL_NO_VERIFY`, which turns verification off for every URL.
    no_verify: bool,
}

/// The settings [`HttpOptions`] holds, as lowercase keys.
const KEYS: [&str; 5] = ["sslverify", "sslcainfo", "sslcert", "sslkey", "cookiefile"];

/// Split `<section>.<url>.<key>` into the URL and the key, for the
/// entries of `section`, which may itself have a dot.
fn split_scoped<'a>(section: &str, full_key: &'a str) -> Option<(&'a str, &'a str)> {
    let rest = full_key.strip_prefix(section)?.strip_prefix('.')?;
    rest.rsplit_once('.')
}

impl Config {
    /// The value of the `<section>.<url>.<key>` whose URL matches `url`
    /// best, or else of `<section>.<key>`.
    ///
    /// The longest URL is the best match, and of two entries for it the
    /// later one. `section` may have a dot, as `lfs.transfer` does. The
    /// entries `.lfsconfig` may set, such as `lfs.<url>.access`, count
    /// too, and git's config wins for the same URL.
    pub fn url_get(&self, section: &str, url: &str, key: &str) -> Option<&str> {
        self.entries()
            .enumerate()
            .filter_map(|(at, (full_key, value))| {
                let (prefix, subkey) = split_scoped(section, full_key)?;
                (subkey.eq_ignore_ascii_case(key) && url_matches(prefix, url)).then_some((
                    prefix.len(),
                    at,
                    value,
                ))
            })
            .max_by_key(|(len, at, _)| (*len, *at))
            .map(|(_, _, value)| value.trim())
            .or_else(|| self.get(&format!("{section}.{key}")))
    }

    /// The boolean [`url_get`](Self::url_get) finds, read with
    /// [`parse_bool`](crate::config::parse_bool).
    pub fn url_bool(&self, section: &str, url: &str, key: &str, default: bool) -> bool {
        crate::config::parse_bool(self.url_get(section, url, key), default)
    }

    /// Every `http.<url>.<key>` entry, as `(url, key, value)`.
    fn http_scoped(&self) -> Vec<(String, String, String)> {
        self.entries()
            .filter_map(|(full_key, value)| {
                let (prefix, subkey) = split_scoped("http", full_key)?;
                Some((prefix.to_owned(), subkey.to_owned(), value.to_owned()))
            })
            .collect()
    }
}

impl HttpConfig {
    /// Take the settings from `config`, and `GIT_SSL_NO_VERIFY` from the
    /// environment.
    pub fn from_config(config: &Config) -> Self {
        Self {
            scoped: config.http_scoped(),
            global: KEYS
                .iter()
                .map(|key| (*key, config.get(&format!("http.{key}")).map(str::to_owned)))
                .collect(),
            no_verify: crate::config::env_bool("GIT_SSL_NO_VERIFY", false),
        }
    }

    /// Read the settings from git's merged config, and
    /// `GIT_SSL_NO_VERIFY` from the environment.
    pub fn load(cwd: &Path) -> Result<Self, Error> {
        let scoped = read_scoped_entries(cwd)?;
        let global = KEYS
            .iter()
            .map(|key| (*key, get_global(cwd, &format!("http.{key}")).ok().flatten()))
            .collect();
        Ok(Self {
            scoped,
            global,
            no_verify: crate::config::env_bool("GIT_SSL_NO_VERIFY", false),
        })
    }

    /// The settings for a request to `url`.
    pub fn options_for(&self, url: &str) -> HttpOptions {
        let mut matching: Vec<&(String, String, String)> = self
            .scoped
            .iter()
            .filter(|(prefix, _, _)| url_matches(prefix, url))
            // Latest first, so a key set twice for a URL gives its last
            // value, as in Git. The sort below keeps this order.
            .rev()
            .collect();
        matching.sort_by_key(|e| std::cmp::Reverse(e.0.len()));
        let get = |key: &str| {
            matching
                .iter()
                .find(|(_, k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, _, v)| v.clone())
                .or_else(|| {
                    self.global
                        .iter()
                        .find(|(k, _)| *k == key)
                        .and_then(|(_, v)| v.clone())
                })
        };
        let ssl_verify_raw = get("sslverify");
        let (ssl_verify, ssl_verify_invalid) = if self.no_verify {
            (Some(false), None)
        } else {
            let verify = ssl_verify_raw.as_deref().and_then(parse_ssl_verify);
            let invalid = ssl_verify_raw.filter(|v| !v.is_empty() && verify.is_none());
            (verify, invalid)
        };
        HttpOptions {
            ssl_ca_info: get("sslcainfo"),
            ssl_verify,
            ssl_verify_invalid,
            ssl_cert: get("sslcert").map(expand),
            ssl_key: get("sslkey").map(expand),
            cookie_file: get("cookiefile").map(expand),
        }
    }
}

/// A path setting with `~` expanded, as upstream does for these.
fn expand(path: String) -> String {
    crate::path::expand_tilde(&path)
        .to_string_lossy()
        .into_owned()
}

/// URL-scoped entries that match one URL, as `(url, key, value)`, longest
/// URL first.
struct Scoped(Vec<(String, String, String)>);

impl Scoped {
    /// The value of `key` from the longest matching URL.
    fn lookup(&self, key: &str) -> Option<String> {
        let key = key.to_ascii_lowercase();
        self.0
            .iter()
            .find(|(_, k, _)| k.to_ascii_lowercase() == key)
            .map(|(_, _, v)| v.clone())
    }
}

/// Read every `http.<url>.<key>` entry as `(url, key, value)`.
fn read_scoped_entries(cwd: &Path) -> Result<Vec<(String, String, String)>, Error> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "config",
            "--includes",
            "--null",
            "--get-regexp",
            r"^http\..+\..+$",
        ])
        .output()?;
    if !out.status.success() {
        // Exit 1 means nothing matched. Other failures are treated the
        // same.
        return Ok(Vec::new());
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let mut entries: Vec<(String, String, String)> = Vec::new();
    for record in raw.split('\0').filter(|s| !s.is_empty()) {
        // With `--null`, each record is the key, a newline, then the
        // value.
        let (key_full, value) = match record.split_once('\n') {
            Some((k, v)) => (k, v),
            None => (record, ""),
        };
        // `http.<url>.<subkey>`, where the URL may contain dots.
        let parts: Vec<&str> = key_full.splitn(2, '.').collect();
        if parts.len() != 2 || parts[0] != "http" {
            continue;
        }
        let rest = parts[1];
        let last_dot = rest.rfind('.').unwrap_or(rest.len());
        if last_dot == rest.len() {
            continue;
        }
        let prefix = &rest[..last_dot];
        let subkey = &rest[last_dot + 1..];
        entries.push((prefix.to_owned(), subkey.to_owned(), value.to_owned()));
    }
    Ok(entries)
}

/// Read `key` from git's merged config.
///
/// Returns `Ok(None)` if the key is unset or the config can't be read.
fn get_global(cwd: &Path, key: &str) -> Result<Option<String>, Error> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["config", "--includes", "--get", key])
        .output()?;
    match out.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
        Some(1) | Some(128) | Some(129) => Ok(None),
        _ => Err(Error::Failed(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        )),
    }
}

/// Read every value of `key` from git's merged config, in config order.
fn get_all_global(cwd: &Path, key: &str) -> Vec<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["config", "--includes", "--get-all", key])
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// `http.extraHeader` settings, looked up per request URL.
///
/// [`ExtraHeaders::load`] reads the config once. Upstream applies these to
/// every request, including those to storage hosts in action URLs, so look
/// them up for each request's own URL.
#[derive(Debug, Clone, Default)]
pub struct ExtraHeaders {
    /// `(url, header line)` for each `http.<url>.extraHeader` value.
    scoped: Vec<(String, String)>,
    /// Each `http.extraHeader` value.
    global: Vec<String>,
}

impl ExtraHeaders {
    /// Take the `http.extraHeader` and `http.<url>.extraHeader` values
    /// from `config`.
    pub fn from_config(config: &Config) -> Self {
        Self {
            scoped: config
                .http_scoped()
                .into_iter()
                .filter(|(_, subkey, _)| subkey.eq_ignore_ascii_case("extraheader"))
                .map(|(prefix, _, value)| (prefix, value))
                .collect(),
            global: config
                .get_all("http.extraheader")
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Read the `http.extraHeader` and `http.<url>.extraHeader` values.
    pub fn load(cwd: &Path) -> Self {
        let scoped = read_scoped_entries(cwd)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, subkey, _)| subkey.eq_ignore_ascii_case("extraheader"))
            .map(|(prefix, _, value)| (prefix, value))
            .collect();
        let global = get_all_global(cwd, "http.extraHeader");
        Self { scoped, global }
    }

    /// The headers for a request to `url`, as `(name, value)` pairs.
    ///
    /// These are the values of the `http.<url>.extraHeader` key whose URL
    /// matches best, the longest, or those of `http.extraHeader` when no
    /// URL matches, as in upstream's `URLConfig.GetAll`. Git itself adds
    /// up every key that matches. Values without a `:` are skipped.
    /// Header names are returned as written.
    pub fn for_url(&self, url: &str) -> Vec<(String, String)> {
        let best = self
            .scoped
            .iter()
            .filter(|(prefix, _)| url_matches(prefix, url))
            .map(|(prefix, _)| prefix.trim_end_matches('/').len())
            .max();
        let lines: Vec<&String> = match best {
            Some(best) => self
                .scoped
                .iter()
                .filter(|(prefix, _)| {
                    prefix.trim_end_matches('/').len() == best && url_matches(prefix, url)
                })
                .map(|(_, line)| line)
                .collect(),
            None => self.global.iter().collect(),
        };
        lines
            .into_iter()
            .filter_map(|line| parse_header_line(line))
            .collect()
    }
}

/// Split `Name: Value` at the first `:` and trim both halves.
///
/// Returns `None` if there is no `:` or the name is empty. The value may
/// be empty.
fn parse_header_line(s: &str) -> Option<(String, String)> {
    let (name, value) = s.split_once(':')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some((name.to_owned(), value.trim().to_owned()))
}

/// Read the boolean `lfs.<url>.<subkey>` that best matches `url`.
///
/// Falls back to `lfs.<subkey>`, then to `default` when neither is set.
/// URLs match as in [`HttpOptions::for_url`]. A set value other than
/// `true`, `1`, `yes` or `on` reads as false.
pub fn lfs_url_bool(cwd: &Path, url: &str, subkey: &str, default: bool) -> bool {
    let scoped = lfs_scoped_keys(cwd, url).unwrap_or(Scoped(Vec::new()));
    let value = scoped
        .lookup(subkey)
        .or_else(|| get_global(cwd, &format!("lfs.{subkey}")).ok().flatten());
    crate::config::parse_bool(value.as_deref(), default)
}

/// Read the string `lfs.<url>.<subkey>` that best matches `url`.
///
/// Falls back to `lfs.<subkey>`. URLs match as in [`HttpOptions::for_url`].
pub fn lfs_url_value(cwd: &Path, url: &str, subkey: &str) -> Option<String> {
    url_value(cwd, "lfs", url, subkey)
}

/// Read the string `<section>.<url>.<subkey>` that best matches `url`,
/// such as `lfs.transfer.<url>.httpDownloadEncoding`.
///
/// Falls back to `<section>.<subkey>`. URLs match as in
/// [`HttpOptions::for_url`].
pub fn url_value(cwd: &Path, section: &str, url: &str, subkey: &str) -> Option<String> {
    let scoped = scoped_keys_in(cwd, section, url).unwrap_or(Scoped(Vec::new()));
    if let Some(v) = scoped.lookup(subkey) {
        return Some(v);
    }
    get_global(cwd, &format!("{section}.{subkey}"))
        .ok()
        .flatten()
}

/// Read the `lfs.<url>.<key>` entries that match `url`, like
/// [`scoped_keys`] does for `http.*`.
fn lfs_scoped_keys(cwd: &Path, url: &str) -> Result<Scoped, Error> {
    scoped_keys_in(cwd, "lfs", url)
}

/// Read the `<section>.<url>.<key>` entries that match `url`. `section`
/// may itself have a dot, as `lfs.transfer` does.
///
/// The entries `.lfsconfig` may set, such as `lfs.<url>.access`, are read
/// too. For the same URL, git's config wins.
fn scoped_keys_in(cwd: &Path, section: &str, url: &str) -> Result<Scoped, Error> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "config",
            "--includes",
            "--null",
            "--get-regexp",
            &format!(r"^{}\..+\..+$", section.replace('.', r"\.")),
        ])
        .output()?;
    // Exit 1 means nothing matched. Other failures are treated the same.
    let raw = if out.status.success() {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        String::new()
    };
    let from_git = raw.split('\0').filter(|s| !s.is_empty()).map(|record| {
        record
            .split_once('\n')
            .map_or((record.to_owned(), String::new()), |(k, v)| {
                (k.to_owned(), v.to_owned())
            })
    });
    let mut entries: Vec<(String, String, String)> = Vec::new();
    // `.lfsconfig` first, so that git's config is the later of the two.
    for (key_full, value) in crate::config::lfsconfig_entries(cwd)
        .into_iter()
        .chain(from_git)
    {
        let Some(rest) = key_full
            .strip_prefix(section)
            .and_then(|r| r.strip_prefix('.'))
        else {
            continue;
        };
        let Some(last_dot) = rest.rfind('.') else {
            continue;
        };
        let prefix = &rest[..last_dot];
        let subkey = &rest[last_dot + 1..];
        if url_matches(prefix, url) {
            entries.push((prefix.to_owned(), subkey.to_owned(), value));
        }
    }
    // Latest first, so a key set twice for a URL gives its last value, as
    // in Git. The sort keeps this order.
    entries.reverse();
    entries.sort_by_key(|e| std::cmp::Reverse(e.0.len()));
    Ok(Scoped(entries))
}

/// Whether the URL from a scoped key applies to the request `url`.
///
/// Trailing slashes are ignored and the whole URL is compared without
/// case, so unlike git, paths are case-insensitive too.
///
/// Like upstream, the `.git` of a default LFS URL is optional in the
/// prefix: `https://host/repo` matches `https://host/repo.git/info/lfs`.
///
/// As in Git, a key without a username applies whatever the request's
/// username, and a password in the request never counts.
fn url_matches(prefix: &str, url: &str) -> bool {
    let p = prefix.trim_end_matches('/').to_ascii_lowercase();
    let matches_as = |url: &str| {
        let u = url.trim_end_matches('/').to_ascii_lowercase();
        let matches = |u: &str| u == p || u.starts_with(&format!("{p}/"));
        matches(&u)
            || u.strip_suffix(".git/info/lfs")
                .is_some_and(|repo| matches(&format!("{repo}/info/lfs")))
    };
    matches_as(url) || matches_as(&without_password(url)) || matches_as(&url_without_userinfo(url))
}

/// Where the `user:password@` of `url` starts and ends, the `@` included.
fn userinfo_span(url: &str) -> Option<(usize, usize)> {
    let start = url.find("://")? + 3;
    let authority_end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| start + i);
    let at = url[start..authority_end].rfind('@')?;
    Some((start, start + at + 1))
}

/// `url` without its username and password.
///
/// The rest is kept as written. This is the URL to name a server by, in
/// a config key or a message.
pub fn url_without_userinfo(url: &str) -> String {
    match userinfo_span(url) {
        Some((start, end)) => format!("{}{}", &url[..start], &url[end..]),
        None => url.to_owned(),
    }
}

/// `url` with its username but not its password.
fn without_password(url: &str) -> String {
    let Some((start, end)) = userinfo_span(url) else {
        return url.to_owned();
    };
    match url[start..end].find(':') {
        Some(colon) => format!("{}@{}", &url[..start + colon], &url[end..]),
        None => url.to_owned(),
    }
}

/// Parse an `http.sslVerify` value.
///
/// Returns `None` for anything that isn't one of Git's boolean spellings, so
/// a typo can't turn verification off.
fn parse_ssl_verify(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "t" => Some(true),
        "false" | "no" | "off" | "0" | "f" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// A new repository with `git config <key> <value>` set.
    fn repo_with(key: &str, value: &str) -> TempDir {
        let tmp = TempDir::new().unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(tmp.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        git(&["init", "--quiet"]);
        git(&["config", key, value]);
        tmp
    }

    /// The snapshot answers as the lookups that run `git config` do.
    #[test]
    fn snapshot_matches_the_live_url_lookups() {
        let tmp = repo_with("lfs.contenttype", "false");
        std::fs::write(
            tmp.path().join(".git/config"),
            "[lfs]\n\tcontenttype = false\n\tlocksverify = true\n\
             [lfs \"https://host\"]\n\taccess = basic\n\tlocksverify = false\n\
             [lfs \"https://host/repo\"]\n\taccess = none\n\taccess = ntlm\n\
             [lfs \"https://host/repo.git/info/lfs\"]\n\tcontentType = true\n\
             [lfs \"transfer\"]\n\thttpDownloadEncoding = gzip\n\
             [lfs \"transfer.https://host/repo\"]\n\thttpDownloadEncoding = identity\n\
             [http]\n\tsslVerify = false\n\tcookieFile = ~/cookies\n\
             \textraHeader = X-All: one\n\textraHeader = X-All: two\n\
             [http \"https://host\"]\n\tsslVerify = true\n\tsslCAInfo = /ca\n\
             \textraHeader = X-Host: a\n\
             [http \"https://host/repo\"]\n\tsslCert = /cert\n\tsslKey = /key\n\
             \textraHeader = X-Repo: b\n\textraHeader = X-Repo: c\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join(".lfsconfig"),
            "[lfs \"https://other\"]\n\taccess = basic\n\
             [lfs \"https://host/repo\"]\n\taccess = basic\n",
        )
        .unwrap();
        let cwd = tmp.path();
        let config = Config::load(cwd).unwrap();
        let old_http = HttpConfig::load(cwd).unwrap();
        let new_http = HttpConfig::from_config(&config);
        let old_headers = ExtraHeaders::load(cwd);
        let new_headers = ExtraHeaders::from_config(&config);

        for url in [
            "https://host/repo.git/info/lfs",
            "https://host/repo.git/info/lfs/objects/batch",
            "https://host/elsewhere",
            "https://user:pass@host/repo/x",
            "https://other/x",
            "https://unknown/x",
        ] {
            for key in ["access", "locksverify", "contenttype", "unset"] {
                assert_eq!(
                    config.url_get("lfs", url, key).map(str::to_owned),
                    lfs_url_value(cwd, url, key),
                    "{url} {key}"
                );
                assert_eq!(
                    config.url_bool("lfs", url, key, true),
                    lfs_url_bool(cwd, url, key, true),
                    "{url} {key}"
                );
            }
            assert_eq!(
                config
                    .url_get("lfs.transfer", url, "httpdownloadencoding")
                    .map(str::to_owned),
                url_value(cwd, "lfs.transfer", url, "httpdownloadencoding"),
                "{url}"
            );
            assert_eq!(
                new_http.options_for(url),
                old_http.options_for(url),
                "{url}"
            );
            assert_eq!(new_headers.for_url(url), old_headers.for_url(url), "{url}");
        }
        // Not only equal, but what the settings say.
        let repo = "https://host/repo.git/info/lfs";
        assert_eq!(config.url_get("lfs", repo, "access"), Some("ntlm"));
        assert_eq!(
            config.url_get("lfs", "https://other/x", "access"),
            Some("basic")
        );
        assert!(config.url_bool("lfs", repo, "contenttype", false));
        assert_eq!(
            new_http.options_for(repo).ssl_cert.as_deref(),
            Some("/cert")
        );
    }

    #[test]
    fn url_matches_default_lfs_url_without_git_suffix() {
        let url = "https://host/org/repo.git/info/lfs";
        assert!(url_matches("https://host/org/repo.git/info/lfs", url));
        assert!(url_matches("https://host/org/repo/info/lfs", url));
        assert!(url_matches("https://host/org/repo", url));
        assert!(url_matches("https://host/org/", url));
        assert!(!url_matches("https://host/org/rep", url));
        assert!(!url_matches("https://host/org/repo/other", url));
        // Only before `info/lfs`.
        assert!(!url_matches(
            "https://host/org/repo",
            "https://host/org/repo.git/x"
        ));
    }

    #[test]
    fn url_matches_whatever_the_username_unless_the_key_has_one() {
        let url = "https://alice:secret@host/repo.git/info/lfs";
        assert!(url_matches("https://host", url));
        assert!(url_matches("https://host/repo", url));
        assert!(url_matches("https://alice@host/repo", url));
        assert!(url_matches("https://alice:secret@host", url));
        assert!(!url_matches("https://bob@host", url));
        assert!(!url_matches("https://other", url));
    }

    #[test]
    fn url_without_userinfo_keeps_the_rest() {
        for (url, want) in [
            ("https://alice:secret@host/a@b", "https://host/a@b"),
            ("https://alice@host:8080", "https://host:8080"),
            ("https://host/a@b", "https://host/a@b"),
            ("ssh://git@host/repo", "ssh://host/repo"),
            ("git@host:repo", "git@host:repo"),
        ] {
            assert_eq!(url_without_userinfo(url), want);
        }
    }

    #[test]
    fn options_follow_the_request_url() {
        let config = HttpConfig {
            scoped: vec![
                (
                    "https://lfs.test".into(),
                    "sslVerify".into(),
                    "false".into(),
                ),
                (
                    "https://lfs.test/repo".into(),
                    "sslCAInfo".into(),
                    "/ca.pem".into(),
                ),
            ],
            global: vec![("sslcainfo", Some("/global.pem".into()))],
            no_verify: false,
        };
        let lfs = config.options_for("https://lfs.test/repo/info/lfs");
        assert_eq!(lfs.ssl_verify, Some(false));
        assert_eq!(lfs.ssl_ca_info.as_deref(), Some("/ca.pem"));

        let storage = config.options_for("https://storage.test/abc");
        assert_eq!(storage.ssl_verify, None);
        assert_eq!(storage.ssl_ca_info.as_deref(), Some("/global.pem"));
    }

    #[test]
    fn a_scoped_key_set_twice_gives_its_last_value() {
        let repo = repo_with("http.https://lfs.test.sslCAInfo", "/first.pem");
        let add = |key: &str, value: &str| {
            let status = Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(["config", "--add", key, value])
                .status()
                .unwrap();
            assert!(status.success());
        };
        add("http.https://lfs.test.sslCAInfo", "/last.pem");
        add("lfs.https://lfs.test.access", "basic");
        add("lfs.https://lfs.test.access", "none");

        let opts = HttpOptions::for_url(repo.path(), "https://lfs.test/x").unwrap();
        assert_eq!(opts.ssl_ca_info.as_deref(), Some("/last.pem"));
        let access = lfs_url_value(repo.path(), "https://lfs.test/x", "access");
        assert_eq!(access.as_deref(), Some("none"));
    }

    #[test]
    fn invalid_ssl_verify_keeps_verification_on() {
        for key in ["http.sslVerify", "http.https://lfs.test.sslVerify"] {
            let repo = repo_with(key, "ture");
            let opts = HttpOptions::for_url(repo.path(), "https://lfs.test/x").unwrap();
            assert_ne!(opts.ssl_verify, Some(false), "{key}");
        }
    }

    #[test]
    fn ssl_verify_false_values_turn_verification_off() {
        for value in ["false", "no", "off", "0", "f", "FALSE"] {
            let repo = repo_with("http.sslVerify", value);
            let opts = HttpOptions::for_url(repo.path(), "https://lfs.test/x").unwrap();
            assert_eq!(opts.ssl_verify, Some(false), "{value}");
        }
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn extra_headers_follow_the_request_url() {
        let headers = ExtraHeaders {
            scoped: vec![
                ("https://lfs.test".into(), "X-Host: lfs".into()),
                ("https://lfs.test/repo".into(), "X-Repo: repo".into()),
                ("https://other.test".into(), "X-Other: other".into()),
            ],
            global: vec!["X-All: all".into(), "not a header".into()],
        };
        assert_eq!(
            headers.for_url("https://lfs.test/repo/info/lfs/objects/batch"),
            pairs(&[("X-Repo", "repo")])
        );
        assert_eq!(
            headers.for_url("https://lfs.test/elsewhere"),
            pairs(&[("X-Host", "lfs")])
        );
        assert_eq!(
            headers.for_url("https://storage.test/object"),
            pairs(&[("X-All", "all")])
        );
    }
}

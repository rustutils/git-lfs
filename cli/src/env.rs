//! `git lfs env`: print the Git LFS settings for the current repository.
//!
//! It prints the same lines as upstream, in the same order, except that
//! endpoint URLs are printed without any password.
//!
//! Like upstream, it warns about `lfs.*` keys set more than once with
//! different values.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use git_lfs_git::Config;
use git_lfs_git::endpoint::{Operation, SshInfo, resolve_endpoint, resolve_endpoint_for};

/// The filter settings printed at the end, as their raw config values.
///
/// An unset key prints as `""`, which tests tell apart from the values
/// `git lfs install` writes.
const FILTER_KEYS: &[&str] = &[
    "filter.lfs.process",
    "filter.lfs.smudge",
    "filter.lfs.clean",
];

pub fn run(repo: &git_lfs_git::Repo) {
    warn_clashes(repo.config());
    println!("git-lfs/{} (rust)", env!("CARGO_PKG_VERSION"));
    println!("{}", git_version());
    println!();

    let git_dir = repo.git_dir().ok();
    let common_dir = repo.common_dir().ok();

    if let Some(git_dir) = git_dir.as_ref() {
        emit_endpoints(repo);
        // The two only differ in linked worktrees.
        let common = common_dir.unwrap_or(git_dir);
        emit_paths_in_repo(repo, git_dir, common);
    } else {
        emit_paths_outside_repo();
    }

    emit_settings(repo.config());
    match git_dir.as_ref() {
        Some(_) => {
            let lfs_dir = repo.lfs_dir().unwrap_or_default();
            println!("LfsStorageDir={}", lfs_dir.display());
        }
        None => println!("LfsStorageDir=lfs"),
    }
    println!("AccessDownload={}", endpoint_access(repo, false));
    println!("AccessUpload={}", endpoint_access(repo, true));
    let tus = bool_config(repo.config(), "lfs.tustransfers");
    let basic_only = bool_config(repo.config(), "lfs.basictransfersonly");
    let customs = custom_transfer_methods(repo.config());
    println!(
        "DownloadTransfers={}",
        transfer_list(&customs, false, basic_only)
    );
    println!(
        "UploadTransfers={}",
        transfer_list(&customs, tus, basic_only)
    );
    // Upstream prints the excludes first.
    for (name, key) in [
        ("FetchExclude", "lfs.fetchexclude"),
        ("FetchInclude", "lfs.fetchinclude"),
    ] {
        let paths = clean_paths(repo.config(), key);
        if !paths.is_empty() {
            println!("{name}={}", paths.join(", "));
        }
    }
    for ext in git_lfs_git::extension::list_extensions(repo.config()) {
        println!("Extension[{}]={}", ext.priority, ext.name);
    }

    // Every `GIT_` environment variable, like upstream. Path variables
    // like `GIT_DIR` were made absolute at startup, so print the values
    // the user set instead.
    // `vars_os`, since `vars` panics on a value that isn't UTF-8.
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .filter(|(k, _)| k.starts_with("GIT_"))
        .map(|(k, v)| {
            let restored = crate::original_path_env(&k)
                .map(|os| os.to_string_lossy().into_owned())
                .unwrap_or(v);
            (k, restored)
        })
        .collect();
    vars.sort();
    for (k, v) in vars {
        println!("{k}={v}");
    }

    // Outside a repository this still finds global and system values. A
    // config that can't be read prints `""`.
    for key in FILTER_KEYS {
        let value = repo.config().get(key).unwrap_or_default();
        println!("git config {key} = {value:?}");
    }
}

/// Warn about `lfs.*` keys set more than once with different values, in
/// upstream's format, which t-config 13 matches.
fn warn_clashes(config: &Config) {
    for clash in config.clashes() {
        let earlier: Vec<String> = clash.earlier.iter().map(|v| go_quote(v)).collect();
        eprintln!("warning: These `git config` values clash:");
        eprintln!(
            "  git config {} = [{}]",
            go_quote(&clash.key),
            earlier.join(" ")
        );
        eprintln!(
            "  git config {} = {}",
            go_quote(&clash.key),
            go_quote(&clash.value)
        );
    }
}

/// Quote `s` like Go's `%q`, which upstream prints config values with.
pub(crate) fn go_quote(s: &str) -> String {
    go_quote_bytes(s.as_bytes())
}

/// Quote `bytes` like Go's `%q`, which escapes each byte that isn't part
/// of valid UTF-8 as `\xNN`. Upstream prints file names this way.
pub(crate) fn go_quote_bytes(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in bytes.utf8_chunks() {
        quote_chars(&mut out, chunk.valid());
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out.push('"');
    out
}

/// Quote a file name as Git prints it without `-z`, which upstream passes
/// on.
///
/// A name with a control character, `"` or `\\` is put in quotes, with C
/// escapes. So is one with a byte above 0x7f when `quote_path` is set, as
/// `core.quotepath` sets it by default. Other names are left as they are.
pub(crate) fn git_quote(name: &[u8], quote_path: bool) -> std::borrow::Cow<'_, [u8]> {
    let special = |b: u8| b < 0x20 || b == b'"' || b == b'\\' || b == 0x7f;
    let needs_escape = |b: u8| special(b) || (quote_path && b > 0x7f);
    if !name.iter().any(|&b| needs_escape(b)) {
        return name.into();
    }
    let mut out = vec![b'"'];
    for &b in name {
        match b {
            0x07 => out.extend_from_slice(b"\\a"),
            0x08 => out.extend_from_slice(b"\\b"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            0x0b => out.extend_from_slice(b"\\v"),
            0x0c => out.extend_from_slice(b"\\f"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b if needs_escape(b) => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
            b => out.push(b),
        }
    }
    out.push(b'"');
    out.into()
}

/// Append `s` to `out` with Go's `%q` escapes, without the quotes.
fn quote_chars(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{b}' => out.push_str("\\v"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_control() => {
                let n = u32::from(c);
                if n < 0x80 {
                    out.push_str(&format!("\\x{n:02x}"));
                } else {
                    out.push_str(&format!("\\u{n:04x}"));
                }
            }
            c => out.push(c),
        }
    }
}

/// `url` with any password removed, for display.
///
/// Other URLs are returned unchanged, so their formatting is kept exactly.
fn without_password(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(mut parsed) if parsed.password().is_some() => {
            let _ = parsed.set_password(None);
            parsed.to_string()
        }
        _ => url.to_owned(),
    }
}

/// Print the `Endpoint=` line and an `Endpoint (<remote>)=` line for each
/// other remote.
///
/// Like upstream, `Endpoint=` is only printed when the default remote is
/// `origin`, and then only when `origin` exists or `lfs.url` or
/// `GIT_LFS_URL` is set. With another default remote, such as the only
/// one or the one the branch tracks, every remote gets a line with its
/// name.
fn emit_endpoints(repo: &git_lfs_git::Repo) {
    let remotes = remotes(repo.cwd());
    let default_is_origin =
        git_lfs_git::endpoint::default_remote(repo).is_ok_and(|remote| remote == "origin");
    let has_origin = remotes.iter().any(|r| r == "origin");
    let has_default_url =
        std::env::var_os("GIT_LFS_URL").is_some() || repo.config().get("lfs.url").is_some();
    if default_is_origin && (has_origin || has_default_url) {
        print_endpoint(repo, "Endpoint", None);
    }
    for r in &remotes {
        if default_is_origin && r == "origin" {
            continue;
        }
        print_endpoint(repo, &format!("Endpoint ({r})"), Some(r));
    }
}

/// Print the endpoint of `remote` after `label`, and its SSH line. As
/// upstream, an endpoint that can't be resolved, such as one from
/// `ssh:///repo`, is `<unknown>`.
fn print_endpoint(repo: &git_lfs_git::Repo, label: &str, remote: Option<&str>) {
    match resolve_endpoint(repo, remote) {
        Ok(info) => {
            let auth = access_for(repo.config(), &info.url);
            println!("{label}={} (auth={auth})", without_password(&info.url));
            print_ssh_line(&info.ssh);
        }
        Err(_) => println!("{label}=<unknown> (auth=none)"),
    }
}

/// Print the `  SSH=<user@host>:<path>` line that follows an endpoint
/// resolved from an SSH URL. An IPv6 address goes in square brackets, to
/// tell its colons from the one before the path.
fn print_ssh_line(ssh: &Option<SshInfo>) {
    if let Some(info) = ssh {
        let (user, host) = match info.user_and_host.rsplit_once('@') {
            Some((user, host)) => (format!("{user}@"), host),
            None => (String::new(), info.user_and_host.as_str()),
        };
        if host.contains(':') {
            println!("  SSH={user}[{host}]:{}", info.path);
        } else {
            println!("  SSH={user}{host}:{}", info.path);
        }
    }
}

fn emit_paths_in_repo(repo: &git_lfs_git::Repo, git_dir: &Path, common_dir: &Path) {
    let lfs_dir = repo.lfs_dir().unwrap_or_else(|_| common_dir.join("lfs"));
    let media_dir = lfs_dir.join("objects");
    let tmp_dir = lfs_dir.join("tmp");
    let working_dir = working_dir(repo.cwd());

    if let Some(wd) = working_dir {
        println!("LocalWorkingDir={}", wd.display());
    } else {
        // A bare repository.
        println!("LocalWorkingDir=");
    }
    println!("LocalGitDir={}", git_dir.display());
    // In a linked worktree, the Git directory is
    // `.git/worktrees/<name>` and the storage directory is the shared
    // `.git`.
    println!("LocalGitStorageDir={}", common_dir.display());
    println!("LocalMediaDir={}", media_dir.display());
    let references: Vec<String> = git_lfs_git::lfs_alternate_dirs(repo)
        .unwrap_or_default()
        .iter()
        .map(|dir| dir.display().to_string())
        .collect();
    println!("LocalReferenceDirs={}", references.join(", "));
    println!("TempDir={}", tmp_dir.display());
}

fn emit_paths_outside_repo() {
    println!("LocalWorkingDir=");
    println!("LocalGitDir=");
    println!("LocalGitStorageDir=");
    // Upstream prints these relative paths outside a repository.
    println!(
        "LocalMediaDir={}",
        PathBuf::from("lfs").join("objects").display()
    );
    println!("LocalReferenceDirs=");
    println!("TempDir={}", PathBuf::from("lfs").join("tmp").display());
}

/// Print the transfer, fetch, and prune settings.
fn emit_settings(config: &Config) {
    println!("ConcurrentTransfers={}", concurrent_transfers(config));
    println!("TusTransfers={}", bool_config(config, "lfs.tustransfers"));
    println!(
        "BasicTransfersOnly={}",
        bool_config(config, "lfs.basictransfersonly")
    );
    println!("SkipDownloadErrors={}", skip_download_errors(config));
    let fp = git_lfs_git::fetch_prune::FetchPruneConfig::from_config(config);
    println!("FetchRecentAlways={}", fp.fetch_recent_always);
    println!("FetchRecentRefsDays={}", fp.fetch_recent_refs_days);
    println!("FetchRecentCommitsDays={}", fp.fetch_recent_commits_days);
    println!(
        "FetchRecentRefsIncludeRemotes={}",
        fp.fetch_recent_refs_include_remotes
    );
    println!("PruneOffsetDays={}", fp.prune_offset_days);
    println!("PruneVerifyRemoteAlways={}", fp.prune_verify_remote_always);
    println!(
        "PruneVerifyUnreachableAlways={}",
        fp.prune_verify_unreachable_always
    );
    println!("PruneRemoteName={}", fp.prune_remote_name);
}

/// Whether `lfs.skipdownloaderrors` or `GIT_LFS_SKIP_DOWNLOAD_ERRORS` is
/// true.
///
/// When it is, `git lfs smudge` writes the pointer instead of failing
/// when a download fails.
pub(crate) fn skip_download_errors(config: &Config) -> bool {
    git_lfs_git::config::env_bool("GIT_LFS_SKIP_DOWNLOAD_ERRORS", false)
        || bool_config(config, "lfs.skipdownloaderrors")
}

/// Whether the boolean setting `key` is true.
fn bool_config(config: &Config, key: &str) -> bool {
    config.bool(key, false)
}

/// The names of the custom transfer adapters, sorted.
fn custom_transfer_methods(config: &Config) -> Vec<String> {
    let mut names: Vec<String> = crate::fetcher::configured_adapters(config)
        .into_iter()
        .map(|a| a.name)
        .collect();
    names.sort();
    names
}

/// The value of `DownloadTransfers` or `UploadTransfers`.
///
/// The built-in adapters come first, then the custom ones, then `tus` if
/// `with_tus` is set. With `basic_only`, from `lfs.basictransfersonly`,
/// it's only `basic`, as upstream.
fn transfer_list(customs: &[String], with_tus: bool, basic_only: bool) -> String {
    if basic_only {
        return "basic".into();
    }
    let mut parts: Vec<&str> = vec!["basic", "lfs-standalone-file", "ssh"];
    for c in customs {
        parts.push(c.as_str());
    }
    if with_tus {
        parts.push("tus");
    }
    parts.join(",")
}

/// `lfs.concurrenttransfers` if set, or else the default of 8, which is
/// also what transfers use.
fn concurrent_transfers(config: &Config) -> usize {
    if let Some(v) = config.get("lfs.concurrenttransfers")
        && let Ok(n) = v.parse::<usize>()
        && n > 0
    {
        return n;
    }
    8
}

/// The `lfs.<url>.access` value for `url`, or `none`.
///
/// Like upstream, the key has the URL without its username and password,
/// the value is lowercased, and `private` means `basic`.
fn access_for(config: &Config, url: &str) -> String {
    let access_url = match url::Url::parse(url) {
        Ok(mut parsed) if !parsed.username().is_empty() || parsed.password().is_some() => {
            let _ = parsed.set_password(None);
            let _ = parsed.set_username("");
            parsed.to_string()
        }
        _ => url.to_owned(),
    };
    let value = config.url_get("lfs", &access_url, "access");
    match value {
        Some(value) if !value.is_empty() => match value.to_lowercase().as_str() {
            "private" => "basic".to_owned(),
            other => other.to_owned(),
        },
        _ => "none".to_owned(),
    }
}

/// The access mode of the default remote's endpoint for downloads, or
/// of the push remote's for uploads if `upload`.
fn endpoint_access(repo: &git_lfs_git::Repo, upload: bool) -> String {
    let (operation, remote) = if upload {
        let Ok(remote) = git_lfs_git::endpoint::push_remote(repo) else {
            return "none".to_owned();
        };
        (Operation::Upload, remote)
    } else {
        (Operation::Download, None)
    };
    match resolve_endpoint_for(repo, remote.as_deref(), operation) {
        Ok(info) => access_for(repo.config(), &info.url),
        Err(_) => "none".to_owned(),
    }
}

/// The paths in a comma-separated config value such as `lfs.fetchinclude`,
/// each trimmed and without one trailing slash, like upstream's
/// `CleanPaths`.
fn clean_paths(config: &Config, key: &str) -> Vec<String> {
    let value = config.get(key).unwrap_or_default();
    if value.trim().is_empty() {
        return Vec::new();
    }
    value
        .trim()
        .split(',')
        .map(|part| {
            let part = part.trim();
            part.strip_suffix('/')
                .or_else(|| part.strip_suffix('\\'))
                .unwrap_or(part)
                .to_owned()
        })
        .collect()
}

fn git_version() -> String {
    crate::git_version::output().unwrap_or_else(|| "git version unknown".to_owned())
}

fn working_dir(cwd: &Path) -> Option<std::path::PathBuf> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(s))
    }
}

fn remotes(cwd: &Path) -> Vec<String> {
    Command::new("git")
        .arg("-C")
        .arg(cwd)
        .arg("remote")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_passwords_are_removed() {
        assert_eq!(
            without_password("https://alice:s3cret@host/repo.git/info/lfs"),
            "https://alice@host/repo.git/info/lfs"
        );
        // Without a password, the URL is printed as it was.
        assert_eq!(without_password("http://foo/bar"), "http://foo/bar");
        assert_eq!(without_password("git@host:repo.git"), "git@host:repo.git");
    }

    #[test]
    fn git_quote_quotes_like_git() {
        assert_eq!(git_quote(b"a b.bin", true), b"a b.bin".as_slice());
        assert_eq!(
            git_quote("caf\u{e9}".as_bytes(), true),
            br#""caf\303\251""#.as_slice()
        );
        assert_eq!(
            git_quote("caf\u{e9}".as_bytes(), false),
            "caf\u{e9}".as_bytes()
        );
        assert_eq!(git_quote(b"\xffa", false), b"\xffa".as_slice());
        assert_eq!(
            git_quote(b"a\"b\\c\td\x01\x7f", false),
            br#""a\"b\\c\td\001\177""#.as_slice()
        );
    }

    #[test]
    fn go_quote_escapes_like_go() {
        assert_eq!(go_quote("http://a"), r#""http://a""#);
        assert_eq!(go_quote_bytes(b"\xffa\xc3.bin"), r#""\xffa\xc3.bin""#);
        assert_eq!(go_quote("a\"b\\c\nd\u{7}\u{1}é"), r#""a\"b\\c\nd\a\x01é""#);
        assert_eq!(
            go_quote("\r\t\u{8}\u{b}\u{c}\u{7f}\u{85}😀"),
            r#""\r\t\b\v\f\x7f\u0085😀""#
        );
    }
}

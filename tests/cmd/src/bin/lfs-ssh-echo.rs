//! Rust port of upstream's `t/cmd/lfs-ssh-echo.go`, the stand-in for `ssh`
//! that the tests set as `GIT_SSH`.
//!
//! It expects one of:
//!
//! ```text
//! lfs-ssh-echo [-v[v[v]]] [-oControlMaster=(yes|no) -oControlPath=PATH]
//!     [-p PORT] [--] git@127.0.0.1[.invalid] COMMAND
//! ```
//!
//! With `-oControlMaster=yes` it creates the control path, which must not
//! exist, and removes it when done. With `no`, the path must exist.
//!
//! A `git-lfs-transfer`, `git-upload-pack`, or `git-receive-pack` command
//! runs through `sh -c`. A `git-lfs-authenticate REPO OPERATION` command
//! prints a JSON reply with an `href` of
//! `http://127.0.0.1[:PORT]/REPO.git/info/lfs`. Some repository names change
//! that:
//!
//! - `ssh-unavailable`, also with a line feed and `-newline` after it,
//!   exits 127, as if the command wasn't found.
//! - `ssh-unavailable-message` exits 1 with Gerrit's message for that.
//! - `ssh-invalid-url` gives an `href` with a line feed in it.
//! - `ssh-expired-absolute`, `ssh-expired-relative`, and `ssh-expired-both`
//!   give a reply that expired five minutes or five seconds ago.
//!
//! An authenticate or transfer command split by an injected `; touch
//! exploit` creates the file `exploit` instead of running anything.

use std::process::{Command, ExitCode};
use std::time::{Duration, SystemTime};

use lfstest_server::rfc3339;

/// Go's zero `time.Time`, which upstream's helper prints for a reply
/// without an expiry time.
const ZERO_TIME: &str = "0001-01-01T00:00:00Z";

/// Split `line` into words like a POSIX shell, as upstream's helper does
/// with `github.com/google/shlex`.
///
/// Single quotes keep everything literal. Double quotes and a backslash
/// keep the next character literal. A `#` at the start of a word begins a
/// comment that runs to the end of the line.
fn shlex(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\r' | '\n' => words.extend(word.take()),
            '#' if word.is_none() => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => word.push(chars.next()?),
                        c => word.push(c),
                    }
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}

/// Escape `path` like Go's `url.URL.EscapedPath`.
fn escape_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+,/:;=@".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Removes the control path when the master connection ends.
struct ControlPath(Option<String>);

impl Drop for ControlPath {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Check the `-oControlMaster` and `-oControlPath` options, the latter in
/// `path_arg`.
fn control_path(master: &str, path_arg: Option<&str>) -> Result<ControlPath, String> {
    let master = match master {
        "yes" => true,
        "no" => false,
        _ => {
            return Err(format!(
                "expected \"-oControlMaster=yes\" or \"-oControlMaster=no\", \
                 got \"-oControlMaster={master}\""
            ));
        }
    };
    let Some(path) = path_arg.and_then(|a| a.strip_prefix("-oControlPath=")) else {
        return Err("expected \"-oControlPath\"".into());
    };
    if master {
        match std::fs::File::create_new(path) {
            Ok(_) => Ok(ControlPath(Some(path.to_owned()))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(format!("expected {path:?} to not exist"))
            }
            Err(e) => Err(format!("unable to create {path:?}: {e}")),
        }
    } else {
        match std::fs::File::open(path) {
            Ok(_) => Ok(ControlPath(None)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(format!("expected {path:?} to exist"))
            }
            Err(e) => Err(format!("unable to open {path:?}: {e}")),
        }
    }
}

/// The JSON reply of `git-lfs-authenticate` for `repo`.
fn authenticate_reply(repo: &str, port: &str) -> String {
    let url_repo = match repo {
        "ssh-invalid-url" => format!("{repo}\n-newline"),
        _ => escape_path(repo),
    };
    let href = format!("http://127.0.0.1{port}/{url_repo}.git/info/lfs");
    let expired = rfc3339(SystemTime::now() - Duration::from_secs(5 * 60));
    let (expires_at, expires_in) = match repo {
        "ssh-expired-absolute" => (expired.as_str(), None),
        "ssh-expired-relative" => (ZERO_TIME, Some(-5)),
        "ssh-expired-both" => (expired.as_str(), Some(-5)),
        _ => (ZERO_TIME, None),
    };
    let mut reply = serde_json::json!({
        "href": href,
        "header": null,
        "expires_at": expires_at,
    });
    if let Some(expires_in) = expires_in {
        reply["expires_in"] = expires_in.into();
    }
    reply.to_string()
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let mut offset = 1;
    let arg = |offset: usize| -> Result<&str, String> {
        if args.len() < offset + 2 {
            return Err(format!("got {} args: {args:?}", args.len()));
        }
        Ok(&args[offset])
    };

    if matches!(arg(offset)?, "-v" | "-vv" | "-vvv") {
        offset += 1;
    }
    let mut _control = ControlPath(None);
    if let Some(master) = arg(offset)?.strip_prefix("-oControlMaster=") {
        _control = control_path(master, args.get(offset + 1).map(String::as_str))?;
        offset += 2;
    }
    let mut port = String::new();
    if arg(offset)? == "-p" {
        let value = &args[offset + 1];
        let number: i64 = value
            .parse()
            .map_err(|e| format!("unable to parse port {value:?}: {e}"))?;
        if number < 1 {
            return Err(format!("invalid port: {number}"));
        }
        port = format!(":{number}");
        offset += 2;
    }
    if arg(offset)? == "--" {
        offset += 1;
    }
    let host = arg(offset)?;
    if host != "git@127.0.0.1" && host != "git@127.0.0.1.invalid" {
        return Err(format!(
            "expected \"git@127.0.0.1\" or \"git@127.0.0.1.invalid\", got {host:?}"
        ));
    }

    // Either `git-lfs-(authenticate|transfer) 'REPO' OPERATION` or
    // `git-(upload|receive)-pack 'REPO'`.
    let command = &args[offset + 1];
    let words = shlex(command).filter(|words| words.len() >= 2);
    let Some(words) = words else {
        return Err(format!("bad command line: {command}\nargs: {args:?}"));
    };
    let program = words[0].as_str();
    let lfs_command = matches!(program, "git-lfs-authenticate" | "git-lfs-transfer");

    // A client that doesn't quote REPO lets `; touch exploit` through as
    // its own words. Simulate the `touch`, and run nothing.
    if lfs_command && words.len() > 3 && words[2] == "touch" && words[3] == "exploit" {
        if let Err(e) = std::fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open("exploit")
        {
            eprint!("error simulating command {command:?}: {e}");
        }
        eprint!("simulated command {command:?}");
        return Ok(ExitCode::SUCCESS);
    }

    if matches!(
        program,
        "git-lfs-transfer" | "git-upload-pack" | "git-receive-pack"
    ) {
        let status = Command::new("sh")
            .args(["-c", command])
            .status()
            .map_err(|e| format!("error running command {command:?}: {e}"))?;
        if !status.success() {
            // Like `os.Exit`, this skips removing the control path.
            std::process::exit(status.code().unwrap_or(1));
        }
        return Ok(ExitCode::SUCCESS);
    }

    let repo = words[1].trim_start_matches('/');
    match repo {
        "ssh-unavailable" | "ssh-unavailable\n-newline" => std::process::exit(127),
        "ssh-unavailable-message" => {
            return Err("fatal: Gerrit Code Review: git-lfs-authenticate: not found".into());
        }
        _ => {}
    }
    println!("{}", authenticate_reply(repo, &port));
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match run(&args) {
        Ok(code) => code,
        Err(message) => {
            eprint!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        shlex(line).unwrap()
    }

    #[test]
    fn shlex_splits_on_whitespace() {
        assert_eq!(words("a  b\tc\nd"), ["a", "b", "c", "d"]);
        assert_eq!(words("  "), [] as [&str; 0]);
    }

    #[test]
    fn shlex_keeps_quoted_text_together() {
        assert_eq!(
            words("git-lfs-transfer '/a b; touch exploit' upload"),
            ["git-lfs-transfer", "/a b; touch exploit", "upload"]
        );
        assert_eq!(words(r#"a "b \" c" d"#), ["a", "b \" c", "d"]);
        assert_eq!(words(r"a\ b 'c'\''d'"), ["a b", "c'd"]);
        assert_eq!(words("a '' b"), ["a", "", "b"]);
    }

    #[test]
    fn shlex_skips_comments_at_the_start_of_a_word() {
        assert_eq!(words("a #b c\nd e#f"), ["a", "d", "e#f"]);
    }

    #[test]
    fn shlex_fails_on_an_open_quote_or_escape() {
        assert_eq!(shlex("a 'b"), None);
        assert_eq!(shlex("a \"b"), None);
        assert_eq!(shlex("a \\"), None);
    }

    #[test]
    fn escape_path_matches_go() {
        assert_eq!(escape_path("a/b-c_d.e~f"), "a/b-c_d.e~f");
        assert_eq!(escape_path("r; touch exploit"), "r;%20touch%20exploit");
        assert_eq!(escape_path("r|| x\n?"), "r%7C%7C%20x%0A%3F");
        assert_eq!(escape_path("$&+,:=@"), "$&+,:=@");
    }

    #[test]
    fn authenticate_reply_has_the_endpoint() {
        let reply: serde_json::Value =
            serde_json::from_str(&authenticate_reply("repo", ":8080")).unwrap();
        assert_eq!(reply["href"], "http://127.0.0.1:8080/repo.git/info/lfs");
        assert_eq!(reply["expires_at"], ZERO_TIME);
        assert!(reply.get("expires_in").is_none());

        let reply: serde_json::Value =
            serde_json::from_str(&authenticate_reply("ssh-expired-both", "")).unwrap();
        assert_ne!(reply["expires_at"], ZERO_TIME);
        assert_eq!(reply["expires_in"], -5);
    }
}

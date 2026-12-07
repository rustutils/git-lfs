//! Prompt for credentials with an askpass program.

use std::process::{Command, Stdio};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_encode};

use crate::helper::{Credentials, FillContext, Helper, HelperError, HelperOutcome};
use crate::query::Query;
use crate::{CommandError, CommandFailure};

/// A [`Helper`] that asks an askpass program for the username and password.
///
/// The program runs once per field, with the prompt `Username for "<url>"`
/// or `Password for "<url>"` as its only argument, and prints the answer on
/// stdout. If it exits non-zero or writes anything to stderr, fill fails. An
/// empty answer is kept, as in upstream: a token for a username often has
/// an empty password. Approve and reject do nothing.
///
/// A username in the [`FillContext`] isn't asked for, even an empty one.
///
/// Each run is logged first, as a
/// `creds: filling with GIT_ASKPASS: <command>` trace line.
///
/// The Git LFS CLI takes the program from `GIT_ASKPASS`, `core.askpass`, or
/// `SSH_ASKPASS`, in that order, and uses this helper only when no
/// `credential.helper` is configured.
#[derive(Debug, Clone)]
pub struct AskpassHelper {
    program: String,
}

impl AskpassHelper {
    /// Build a helper that runs `program`.
    ///
    /// `program` is the path of the executable, which gets the prompt as
    /// its only argument, as Git and upstream run it. It isn't split, so
    /// a path may contain spaces.
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
        }
    }

    fn spawn(&self, prompt: &str) -> Result<String, HelperError> {
        let prog = self.program.as_str();
        if prog.is_empty() {
            return Err(HelperError::EmptyAskpass);
        }
        let args = [prompt];
        let fail = |failure| HelperError::from(CommandError::new(prog, &args, failure));

        log::trace!("creds: filling with GIT_ASKPASS: {prog} {}", args.join(" "));

        let out = match Command::new(prog)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
        {
            Ok(o) => o,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // t-credentials-no-prompt.sh greps for this line.
                log::trace!("creds: failed to find GIT_ASKPASS command: {prog}");
                return Err(fail(CommandFailure::Spawn(e)));
            }
            Err(e) => return Err(fail(CommandFailure::Spawn(e))),
        };
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if !out.status.success() {
            return Err(fail(CommandFailure::Exited {
                code: out.status.code(),
                stderr,
            }));
        }
        // Like upstream, any stderr output means failure.
        if !out.stderr.is_empty() {
            return Err(fail(CommandFailure::Stderr(stderr)));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
}

impl Helper for AskpassHelper {
    fn fill(&self, query: &Query) -> Result<Option<Credentials>, HelperError> {
        self.fill_with_context(query, &FillContext::default())
    }

    fn fill_with_context(
        &self,
        query: &Query,
        ctx: &FillContext,
    ) -> Result<Option<Credentials>, HelperError> {
        // A username that's given isn't asked for, even an empty one, as
        // for the passphrase of a client key.
        let username = match &ctx.username {
            Some(username) => username.clone(),
            None => self.spawn(&format!("Username for \"{}\"", format_url(query, None)))?,
        };
        // Without a username, the password prompt's URL has none either.
        let user_url = format_url(query, Some(username.as_str()).filter(|u| !u.is_empty()));
        let password = self.spawn(&format!("Password for \"{user_url}\""))?;
        Ok(Some(Credentials::new(username, password)))
    }

    fn approve(&self, _query: &Query, _creds: &Credentials) -> Result<HelperOutcome, HelperError> {
        Ok(HelperOutcome::Continue)
    }

    fn reject(&self, _query: &Query, _creds: &Credentials) -> Result<HelperOutcome, HelperError> {
        Ok(HelperOutcome::Continue)
    }
}

/// The characters Go's `net/url` leaves as they are in a path.
const PATH: &AsciiSet = &USERNAME.remove(b'/').remove(b':').remove(b'@');

/// The characters Go's `net/url` leaves as they are in a username.
const USERNAME: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b',')
    .remove(b';')
    .remove(b'=');

/// Format `query` as a URL for a prompt, with `username` before the host
/// if given.
///
/// The username and path are percent-encoded as upstream's are, by Go's
/// `url.URL.String`. Without a host, as for a client key, the path follows
/// the `//` directly.
fn format_url(query: &Query, username: Option<&str>) -> String {
    let mut url = format!("{}://", query.protocol);
    if let Some(username) = username {
        url.extend(percent_encode(username.as_bytes(), USERNAME));
        url.push('@');
    }
    url.push_str(&query.host);
    if !query.host.is_empty() && !query.path.is_empty() && !query.path.starts_with(b"/") {
        url.push('/');
    }
    url.extend(percent_encode(&query.path, PATH));
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_url_no_username() {
        let q = Query {
            protocol: "https".into(),
            host: "git.example.com".into(),
            path: "foo/bar.git".into(),
        };
        assert_eq!(format_url(&q, None), "https://git.example.com/foo/bar.git");
    }

    #[test]
    fn format_url_with_username() {
        let q = Query {
            protocol: "https".into(),
            host: "git.example.com".into(),
            path: "foo/bar.git".into(),
        };
        assert_eq!(
            format_url(&q, Some("alice")),
            "https://alice@git.example.com/foo/bar.git",
        );
    }

    /// A client key has no host, and its path is absolute.
    #[test]
    fn format_url_no_host() {
        let q = Query::new("cert", "", "/home/me/key.pem");
        assert_eq!(format_url(&q, None), "cert:///home/me/key.pem");
    }

    #[test]
    fn format_url_escapes_like_go() {
        let q = Query::new("https", "h", "a b/c?d@e:f");
        assert_eq!(
            format_url(&q, Some("me@example.com:x/y")),
            "https://me%40example.com%3Ax%2Fy@h/a%20b/c%3Fd@e:f",
        );
    }

    #[test]
    fn format_url_no_path() {
        let q = Query {
            protocol: "http".into(),
            host: "h:42".into(),
            path: Vec::new(),
        };
        assert_eq!(format_url(&q, None), "http://h:42");
    }

    /// An executable script in a directory whose name has a space, which
    /// must still run as one program.
    ///
    /// A shell writes it, so this process never has it open for writing.
    /// If it did, a child that another test's thread starts meanwhile
    /// would hold a copy of that handle until its `exec`, and running the
    /// script in that moment fails with "text file busy".
    #[cfg(unix)]
    fn script(tmp: &tempfile::TempDir, body: &str) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let dir = tmp.path().join("my tools");
        std::fs::create_dir_all(&dir).unwrap();
        let prog = dir.join("ask");
        let mut shell = Command::new("sh")
            .args(["-c", r#"cat >"$1" && chmod 755 "$1""#, "sh"])
            .arg(&prog)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        shell
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        assert!(shell.wait().unwrap().success());
        prog.display().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn fill_runs_program_and_returns_credentials() {
        // Answers each prompt differently, so both must have run.
        let tmp = tempfile::TempDir::new().unwrap();
        let prog = script(
            &tmp,
            "#!/bin/sh\n\
             case \"$1\" in\n\
               Username*) echo alice;;\n\
               Password*) echo s3cret;;\n\
             esac\n",
        );
        let helper = AskpassHelper::new(prog);
        let q = Query {
            protocol: "https".into(),
            host: "h.example".into(),
            path: "repo".into(),
        };
        let creds = helper.fill(&q).unwrap().expect("creds");
        assert_eq!(creds.username, "alice");
        assert_eq!(creds.password, "s3cret");
    }

    /// An askpass program that exits with an error, or that writes to
    /// stderr though it succeeds, fails the fill with what it wrote.
    #[cfg(unix)]
    #[test]
    fn fill_fails_when_the_program_does() {
        let q = Query {
            protocol: "https".into(),
            host: "h.example".into(),
            path: Vec::new(),
        };
        for (body, expected) in [
            ("echo nope >&2; exit 3", "exited with code 3: nope"),
            (
                "echo alice; echo careful >&2",
                "it wrote to stderr: careful",
            ),
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let prog = script(&tmp, &format!("#!/bin/sh\n{body}\n"));
            let err = AskpassHelper::new(prog).fill(&q).unwrap_err();
            let chain = std::iter::successors(Some(&err as &dyn std::error::Error), |e| e.source())
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            assert!(chain.iter().any(|m| m == expected), "{chain:?}");
        }
    }

    /// Empty answers are credentials too. The password prompt names the
    /// user only if there is one.
    #[cfg(unix)]
    #[test]
    fn fill_keeps_empty_answers() {
        let q = Query {
            protocol: "https".into(),
            host: "h.example".into(),
            path: Vec::new(),
        };
        let tmp = tempfile::TempDir::new().unwrap();
        let token_only = script(
            &tmp,
            "#!/bin/sh\ncase \"$1\" in Username*) echo token;; esac\n",
        );
        let creds = AskpassHelper::new(token_only).fill(&q).unwrap();
        assert_eq!(creds, Some(Credentials::new("token", "")));

        let tmp = tempfile::TempDir::new().unwrap();
        let password_only = script(
            &tmp,
            "#!/bin/sh\ncase \"$1\" in 'Password for \"https://h.example\"') echo pw;; esac\n",
        );
        let creds = AskpassHelper::new(password_only).fill(&q).unwrap();
        assert_eq!(creds, Some(Credentials::new("", "pw")));
    }
}

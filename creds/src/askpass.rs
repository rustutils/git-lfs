//! Prompt for credentials with an askpass program.

use std::io::Write;
use std::process::{Command, Stdio};

use crate::helper::{Credentials, FillContext, Helper, HelperError, HelperOutcome};
use crate::query::Query;
use crate::trace::trace_enabled;

/// A [`Helper`] that asks an askpass program for the username and password.
///
/// The program runs once per field, with the prompt `Username for "<url>"`
/// or `Password for "<url>"` as its last argument, and prints the answer on
/// stdout. If it exits non-zero or writes anything to stderr, fill fails. An
/// empty answer is kept, as in upstream: a token for a username often has
/// an empty password. Approve and reject do nothing.
///
/// Under `GIT_TRACE`, `creds: filling with GIT_ASKPASS: <command>` is
/// printed to stderr before each run.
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
            return Err(HelperError::Failed("askpass program is empty".into()));
        }
        let args = [prompt];

        if trace_enabled() {
            let mut e = std::io::stderr().lock();
            let _ = write!(e, "creds: filling with GIT_ASKPASS: {prog}");
            for a in &args {
                let _ = write!(e, " {a}");
            }
            let _ = writeln!(e);
        }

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
                if trace_enabled() {
                    let mut e2 = std::io::stderr().lock();
                    let _ = writeln!(e2, "creds: failed to find GIT_ASKPASS command: {prog}");
                }
                return Err(e.into());
            }
            Err(e) => return Err(e.into()),
        };
        if !out.status.success() {
            return Err(HelperError::Failed(format!(
                "askpass {prog:?} exited {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim(),
            )));
        }
        // Like upstream, any stderr output means failure.
        if !out.stderr.is_empty() {
            return Err(HelperError::Failed(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            ));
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
        // The password prompt's URL includes the username, as upstream's
        // does. A username that's already known isn't asked for.
        let bare_url = format_url(query, None);
        let username = match ctx.username.as_deref() {
            Some(username) if !username.is_empty() => username.to_owned(),
            _ => self.spawn(&format!("Username for \"{bare_url}\""))?,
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

/// Format `query` as a URL for a prompt, with `username` before the host
/// if given.
fn format_url(query: &Query, username: Option<&str>) -> String {
    let mut s = String::with_capacity(query.host.len() + query.path.len() + 16);
    s.push_str(&query.protocol);
    s.push_str("://");
    if let Some(u) = username {
        s.push_str(u);
        s.push('@');
    }
    s.push_str(&query.host);
    if !query.path.is_empty() {
        s.push('/');
        s.push_str(&query.path);
    }
    s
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

    #[test]
    fn format_url_no_path() {
        let q = Query {
            protocol: "http".into(),
            host: "h:42".into(),
            path: String::new(),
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

    /// Empty answers are credentials too. The password prompt names the
    /// user only if there is one.
    #[cfg(unix)]
    #[test]
    fn fill_keeps_empty_answers() {
        let q = Query {
            protocol: "https".into(),
            host: "h.example".into(),
            path: String::new(),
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

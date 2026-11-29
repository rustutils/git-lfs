//! Rust port of upstream's `t/cmd/git-credential-lfstest.go`, the credential
//! helper the tests configure as `lfstest`.
//!
//! `get` looks up credentials in files under `CREDSDIR`: first
//! `<host>--<path>`, with each `/` in the path replaced by `-`, then
//! `<host>`. The port in `host` is ignored. Each line of a file is one of:
//!
//! - `skip::`, to give no credentials.
//! - `:USERNAME:PASSWORD`, a username and password. If the request has a
//!   username, only a line with the same one matches.
//! - `AUTHTYPE::CREDENTIAL`, a credential of another type, given only when
//!   the request has `capability[]=authtype`.
//! - `AUTHTYPE::CREDENTIAL:MATCH:STATE:MULTISTAGE`, like the above, but
//!   matching only if `MATCH` is empty or the request has
//!   `state[]=lfstest:MATCH`. With the state capability, the reply has
//!   `state[]=lfstest:STATE`, and `continue=1` if `MULTISTAGE` is `true`.
//!
//! The first line that matches wins. `LFS_TEST_CREDS_WWWAUTH` set to
//! `required` fails a request without a `Basic` `wwwauth[]`, and set to
//! `forbidden` fails one with any `wwwauth[]`.
//!
//! `store` and `erase` do nothing. Each line received and sent is logged to
//! stderr.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::ExitCode;

/// The capabilities the helper supports.
const CAPABILITIES: [&str; 2] = ["authtype", "state"];

enum Credential {
    Skip,
    Basic {
        username: String,
        password: String,
    },
    Typed {
        authtype: String,
        credential: String,
        match_state: String,
        state: String,
        multistage: bool,
    },
}

/// The request's `key=value` lines, in order.
struct Request(Vec<(String, String)>);

impl Request {
    fn first(&self, key: &str) -> Option<&str> {
        self.all(key).next()
    }

    fn all<'a, 'k>(&'a self, key: &'k str) -> impl Iterator<Item = &'a str> + use<'a, 'k> {
        self.0
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

impl Credential {
    fn parse(line: &str, file: &Path) -> Result<Self, String> {
        let pieces: Vec<&str> = line.trim().split(':').collect();
        if pieces.len() != 3 && pieces.len() != 6 {
            return Err(format!(
                "Invalid data {line:?} while reading {:?}",
                file.display()
            ));
        }
        Ok(if pieces[0] == "skip" {
            Self::Skip
        } else if pieces[0].is_empty() {
            Self::Basic {
                username: pieces[1].into(),
                password: pieces[2].into(),
            }
        } else {
            let field = |i: usize| pieces.get(i).copied().unwrap_or_default().to_owned();
            Self::Typed {
                authtype: pieces[0].into(),
                credential: pieces[2].into(),
                match_state: field(3),
                state: field(4),
                multistage: field(5) == "true",
            }
        })
    }

    /// The reply's lines for `req`, or none if this doesn't match.
    fn reply(&self, req: &Request, capabilities: &BTreeSet<&str>) -> Vec<(String, String)> {
        let mut reply = Vec::new();
        match self {
            Self::Skip => {}
            Self::Typed {
                authtype,
                credential,
                match_state,
                state,
                multistage,
            } if capabilities.contains("authtype") && !credential.is_empty() => {
                let has_state = capabilities.contains("state");
                let wanted = format!("lfstest:{match_state}");
                if match_state.is_empty() || (has_state && req.all("state[]").any(|s| s == wanted))
                {
                    reply.push(("authtype".into(), authtype.clone()));
                    reply.push(("credential".into(), credential.clone()));
                    if has_state {
                        reply.push(("state[]".into(), format!("lfstest:{state}")));
                        if *multistage {
                            reply.push(("continue".into(), "1".into()));
                        }
                    }
                }
            }
            Self::Typed { .. } => {}
            Self::Basic { username, password } => match req.first("username") {
                None => {
                    reply.push(("username".into(), username.clone()));
                    reply.push(("password".into(), password.clone()));
                }
                Some(wanted) if wanted == username => {
                    reply.push(("password".into(), password.clone()));
                }
                Some(_) => {}
            },
        }
        reply
    }
}

fn read_file(file: &Path) -> Result<Vec<Credential>, String> {
    let contents = std::fs::read_to_string(file)
        .map_err(|e| format!("Error opening {:?}: {e}", file.display()))?;
    contents
        .trim()
        .split('\n')
        .map(|line| Credential::parse(line, file))
        .collect()
}

fn creds_for(dir: &Path, host: &str, path: &str) -> Result<Vec<Credential>, String> {
    if !path.is_empty()
        && let Ok(creds) = read_file(&dir.join(format!("{host}--{}", path.replace('/', "-"))))
    {
        return Ok(creds);
    }
    if host.is_empty() {
        return Err("No file available; empty 'host' key in credentials".into());
    }
    read_file(&dir.join(host))
}

fn fill() -> Result<(), String> {
    let mut lines = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| format!("reading standard input: {e}"))?;
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("bad line: {line}"));
        };
        eprintln!("CREDS RECV: {line}");
        lines.push((key.to_owned(), value.trim().to_owned()));
    }
    let req = Request(lines);

    let host = req.first("host").unwrap_or_default();
    let host = host.split_once(':').map_or(host, |(h, _)| h);
    let dir = std::env::var_os("CREDSDIR").unwrap_or_default();
    let creds = creds_for(Path::new(&dir), host, req.first("path").unwrap_or_default())?;

    let capabilities: BTreeSet<&str> = req
        .all("capability[]")
        .filter(|c| CAPABILITIES.contains(c))
        .collect();
    let reply = creds
        .iter()
        .map(|c| c.reply(&req, &capabilities))
        .find(|r| !r.is_empty())
        .unwrap_or_default();

    let wwwauth = req.first("wwwauth[]").unwrap_or_default();
    match std::env::var("LFS_TEST_CREDS_WWWAUTH").as_deref() {
        Ok("required") if !wwwauth.starts_with("Basic ") => {
            return Err("Missing required 'wwwauth[]' key in credentials".into());
        }
        Ok("forbidden") if !wwwauth.is_empty() => {
            return Err("Unexpected 'wwwauth[]' key in credentials".into());
        }
        _ => {}
    }
    if reply.is_empty() {
        return Ok(());
    }

    // Capabilities first, so a reader can parse the reply in one pass.
    let capabilities = capabilities
        .iter()
        .map(|c| ("capability[]".to_owned(), c.to_string()));
    let mut out = std::io::stdout().lock();
    for (key, value) in capabilities.chain(reply) {
        eprintln!("CREDS SEND: {key}={value}");
        let _ = writeln!(out, "{key}={value}");
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("wrong number of args: {}", args.len());
        return ExitCode::FAILURE;
    }
    let result = match args[1].as_str() {
        "get" => fill(),
        cmd @ ("store" | "erase") => {
            eprintln!("CREDS received command: {cmd} (ignored)");
            Ok(())
        }
        cmd => Err(format!("bad cmd: {cmd}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

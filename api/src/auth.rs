use reqwest::RequestBuilder;
use reqwest::header::{AUTHORIZATION, HeaderValue};

/// Authentication to attach to API requests.
///
/// The value passed to [`Client::new`](crate::Client::new) is where a client
/// starts. A client with a credential helper replaces it with filled
/// credentials after a 401. Finding credentials is the job of
/// [`git_lfs_creds`].
///
/// Its `Debug` output leaves out passwords, tokens and credentials.
#[derive(Clone)]
#[non_exhaustive]
pub enum Auth {
    /// No `Authorization` header.
    None,
    /// HTTP Basic auth, sent as `Authorization: Basic <base64(user:pass)>`.
    Basic {
        /// The username, possibly empty.
        username: String,
        /// The password or token.
        password: String,
    },
    /// Bearer token, sent as `Authorization: Bearer <token>`.
    Bearer(String),
    /// A scheme chosen by a credential helper that supports
    /// `capability[]=authtype`.
    ///
    /// Sent as `Authorization: <authtype> <credential>`. A value that isn't
    /// a valid header value is not sent at all.
    Custom {
        /// The scheme, such as `Bearer`.
        authtype: String,
        /// What follows the scheme in the header.
        credential: String,
    },
}

impl From<&git_lfs_creds::Credentials> for Auth {
    /// An `authtype` with a `credential` gives [`Auth::Custom`]. Anything
    /// else gives [`Auth::Basic`].
    fn from(creds: &git_lfs_creds::Credentials) -> Self {
        match (&creds.authtype, &creds.credential) {
            (Some(authtype), Some(credential)) => Auth::Custom {
                authtype: authtype.clone(),
                credential: credential.clone(),
            },
            _ => Auth::Basic {
                username: creds.username.clone(),
                password: creds.password.clone(),
            },
        }
    }
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use git_lfs_creds::redact::Redacted;
        match self {
            Auth::None => f.write_str("None"),
            Auth::Basic { username, password } => f
                .debug_struct("Basic")
                .field("username", username)
                .field("password", &Redacted(password))
                .finish(),
            Auth::Bearer(token) => f.debug_tuple("Bearer").field(&Redacted(token)).finish(),
            Auth::Custom {
                authtype,
                credential,
            } => f
                .debug_struct("Custom")
                .field("authtype", authtype)
                .field("credential", &Redacted(credential))
                .finish(),
        }
    }
}

impl Auth {
    pub(crate) fn apply(&self, req: RequestBuilder) -> RequestBuilder {
        match self {
            Auth::None => req,
            Auth::Basic { username, password } => req.basic_auth(username, Some(password)),
            Auth::Bearer(token) => req.bearer_auth(token),
            Auth::Custom {
                authtype,
                credential,
            } => {
                let raw = format!("{authtype} {credential}");
                match HeaderValue::try_from(raw) {
                    Ok(v) => req.header(AUTHORIZATION, v),
                    Err(_) => req,
                }
            }
        }
    }

    /// The value of the `Authorization` header this sends, if any.
    pub fn header_value(&self) -> Option<String> {
        use base64::Engine as _;
        match self {
            Auth::None => None,
            Auth::Basic { username, password } => Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
            )),
            Auth::Bearer(token) => Some(format!("Bearer {token}")),
            Auth::Custom {
                authtype,
                credential,
            } => Some(format!("{authtype} {credential}")),
        }
    }

    /// The `Authorization` line for the `GIT_CURL_VERBOSE` dump.
    ///
    /// Basic is masked unless `LFS_DEBUG_HTTP` is set, as in upstream's
    /// `traceHTTPDump`. Bearer and custom values print as they are, and the
    /// multistage shell tests grep for them.
    pub(crate) fn verbose_line(&self) -> Option<String> {
        let value = self.header_value()?;
        Some(verbose_header_line("Authorization", &value))
    }
}

/// Format a header for the `GIT_CURL_VERBOSE` dump.
///
/// Basic credentials are masked, as in upstream's `traceHTTPDump`, unless
/// `LFS_DEBUG_HTTP` is set. Other schemes, such as Bearer, are shown, as
/// upstream does.
pub fn verbose_header_line(name: &str, value: &str) -> String {
    // Upstream's boolean values. Any other value is false.
    let debug = std::env::var("LFS_DEBUG_HTTP").is_ok_and(|v| {
        matches!(
            v.to_ascii_lowercase().as_str(),
            "true" | "1" | "on" | "yes" | "t"
        )
    });
    header_line(name, value, debug)
}

fn header_line(name: &str, value: &str, unmasked: bool) -> String {
    let basic = name.eq_ignore_ascii_case("authorization")
        && value.trim_start().to_ascii_lowercase().starts_with("basic");
    if basic && !unmasked {
        "Authorization: Basic * * * * *".to_owned()
    } else {
        format!("{name}: {value}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn debug_output_leaves_out_secrets() {
        let auths = [
            Auth::Basic {
                username: "alice".into(),
                password: "hunter2".into(),
            },
            Auth::Bearer("tok-bearer".into()),
            Auth::Custom {
                authtype: "Token".into(),
                credential: "tok-custom".into(),
            },
        ];
        let action = crate::Action {
            href: "https://lfs.test/obj".into(),
            header: [("Authorization".into(), "Bearer tok-action".into())].into(),
            token: Some("tok-ssh".into()),
            ..crate::Action::default()
        };
        let out = format!("{auths:?} {action:?}");
        for secret in ["hunter2", "tok-"] {
            assert!(!out.contains(secret), "{out}");
        }
        for kept in ["alice", "Token", "https://lfs.test/obj", "Authorization"] {
            assert!(out.contains(kept), "{out}");
        }
    }

    use super::*;

    #[test]
    fn basic_credentials_are_masked() {
        assert_eq!(
            header_line("authorization", "Basic YWxpY2U6czNjcmV0", false),
            "Authorization: Basic * * * * *"
        );
        assert_eq!(
            header_line("Authorization", "Basic YWxpY2U6czNjcmV0", true),
            "Authorization: Basic YWxpY2U6czNjcmV0"
        );
    }

    #[test]
    fn other_headers_are_shown() {
        assert_eq!(
            header_line("Authorization", "Bearer token", false),
            "Authorization: Bearer token"
        );
        assert_eq!(header_line("X-Foo", "bar", false), "X-Foo: bar");
    }
}

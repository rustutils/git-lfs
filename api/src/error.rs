use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// Error body an LFS server sends with a non-2xx response.
///
/// The batch and locking APIs use the same shape.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerError {
    /// Human-readable description.
    pub message: String,
    /// Server-assigned request identifier, useful for debugging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// URL where the user can report the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documentation_url: Option<String>,
}

/// `error`'s message followed by those of its sources, joined by `: `.
///
/// reqwest's own message is only the outermost one, such as "error sending
/// request for url (...)", without the cause, such as an untrusted
/// certificate. A source whose message is already in the text so far is
/// skipped.
pub fn with_causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let message = cause.to_string();
        if !message.is_empty() && !text.contains(&message) {
            text.push_str(": ");
            text.push_str(&message);
        }
        source = cause.source();
    }
    text
}

/// Errors returned by the API client.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ApiError {
    /// Network, TLS, or connection failure.
    #[error("transport error: {}", with_causes(.0))]
    Transport(#[from] reqwest::Error),

    /// The server returned a non-success HTTP status.
    ///
    /// Displays the `message` from the error body if there is one. Otherwise
    /// a 401 or 403 displays as `Authorization error: <url>`, as upstream
    /// does, and any other status as `server returned status N`.
    #[error("{}", format_status(*status, url.as_deref(), body.as_ref()))]
    Status {
        /// HTTP status code.
        status: u16,
        /// URL of the request that failed.
        url: Option<String>,
        /// `LFS-Authenticate` response header, which names the auth scheme
        /// the server wants. Servers send it with 401 responses.
        lfs_authenticate: Option<String>,
        /// Parsed error body, if the response had one.
        body: Option<ServerError>,
        /// Delay from the `Retry-After` response header.
        ///
        /// When set, the caller should wait this long before retrying
        /// instead of using its own backoff.
        retry_after: Option<Duration>,
    },

    /// A response body couldn't be read, or didn't match the expected
    /// schema.
    #[error("malformed response body: {0}")]
    Decode(String),

    /// A request body or query couldn't be serialized.
    #[error("serializing request: {0}")]
    Encode(String),

    /// The `href` from `git-lfs-authenticate` isn't a URL.
    #[error("ssh href {href:?}: {message}")]
    InvalidHref {
        href: String,
        /// Why it couldn't be parsed.
        message: String,
    },

    /// A credential helper failed to store credentials that worked.
    #[error("can't save the credentials")]
    SaveCredentials(#[source] git_lfs_creds::HelperError),

    /// A credential helper failed to erase credentials that were refused.
    #[error("can't erase the credentials")]
    EraseCredentials(#[source] git_lfs_creds::HelperError),

    /// A task running a credential helper or `git-lfs-authenticate`
    /// panicked or was cancelled.
    #[error("{0}")]
    Task(String),

    /// A successful response's body wasn't the expected JSON.
    ///
    /// Displays with upstream's wording, which the shell tests match.
    #[error("Unable to parse HTTP response for {method} {url}: {message}")]
    ResponseParse {
        /// Request method, such as `POST`.
        method: String,
        /// URL the response came from, after redirects.
        url: String,
        /// The JSON parser's error.
        message: String,
    },

    /// The request URL couldn't be built from the endpoint.
    #[error("url error: {0}")]
    Url(#[from] url::ParseError),

    /// No credential helper could supply credentials after a 401.
    ///
    /// Displays as upstream does: `Git credentials for <url> not found.`,
    /// without the period when a helper failed.
    #[error("Git credentials for {url} not found{}", if source.is_some() { "" } else { "." })]
    CredentialsNotFound {
        /// URL the credentials were requested for.
        url: String,
        /// Error from the helper, if one failed rather than finding nothing.
        #[source]
        source: Option<git_lfs_creds::HelperError>,
    },

    /// The server kept answering 401 after every allowed auth attempt.
    #[error("too many authentication attempts")]
    AuthAttemptsExceeded,
    /// The `href` from `git-lfs-authenticate` contains a control character,
    /// such as a newline.
    ///
    /// The `url` crate would strip it, so it's rejected first, with
    /// upstream's message.
    #[error("parse {href:?}: net/url: invalid control character in URL")]
    ControlCharacterInHref { href: String },
    /// SSH auth failed: `git-lfs-authenticate` failed or is disabled.
    ///
    /// Returned by an [`SshResolver`](crate::SshResolver).
    #[error(transparent)]
    SshAuth(#[from] git_lfs_creds::SshAuthError),
    /// A redirect wasn't followed: from HTTPS to HTTP, or one too many.
    #[error("{0}")]
    Redirect(String),
}

/// Render an [`ApiError::Status`] for the user.
///
/// Upstream shows the server's `message` verbatim and falls back to
/// `Authorization error: <url>` for 401 and 403. Shell tests match both.
fn format_status(status: u16, url: Option<&str>, body: Option<&ServerError>) -> String {
    if let Some(b) = body
        && !b.message.is_empty()
    {
        return b.message.clone();
    }
    if matches!(status, 401 | 403)
        && let Some(u) = url
    {
        return format!("Authorization error: {u}");
    }
    format!("server returned status {status}")
}

impl ApiError {
    /// `true` for a 401 response.
    ///
    /// With a credential helper attached the client handles 401s itself, so
    /// this only happens without one.
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, ApiError::Status { status: 401, .. })
    }

    /// `true` for a 403 response.
    pub fn is_forbidden(&self) -> bool {
        matches!(self, ApiError::Status { status: 403, .. })
    }

    /// `true` for a 404 response.
    pub fn is_not_found(&self) -> bool {
        matches!(self, ApiError::Status { status: 404, .. })
    }

    /// `true` for errors worth retrying with backoff.
    ///
    /// These are 408, 429, and 5xx responses. Upstream only retries a 429,
    /// but a 5xx from a proxy is often gone in seconds. A request that
    /// failed to connect isn't included: the client already sent it again.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            ApiError::Status {
                status: 408 | 429 | 500..=599,
                ..
            }
        )
    }

    /// How long the server asked the caller to wait, from `Retry-After`.
    ///
    /// `None` when the error isn't a status error or the header was absent
    /// or unparseable. The caller should then use its own backoff.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            ApiError::Status { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

/// Parse a `Retry-After` header value into how long to wait from now.
///
/// Accepts the delay in seconds, such as `5`, and the date form, such as
/// `Sun, 06 Nov 1994 08:49:37 GMT`. A date in the past is no wait.
/// Returns `None` for anything else.
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    parse_retry_after_at(value, SystemTime::now())
}

fn parse_retry_after_at(value: &str, now: SystemTime) -> Option<Duration> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at = parse_http_date(trimmed)?;
    Some(at.duration_since(now).unwrap_or_default())
}

/// Parse an HTTP date, `<day>, DD Mon YYYY hh:mm:ss GMT`.
///
/// This is the only form a server may send now. The day of the week
/// isn't checked.
fn parse_http_date(s: &str) -> Option<SystemTime> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut fields = s.split_ascii_whitespace();
    let _weekday = fields.next()?.strip_suffix(',')?;
    let day: u32 = fields.next()?.parse().ok()?;
    let month_name = fields.next()?;
    let month = MONTHS.iter().position(|m| *m == month_name)? as u32 + 1;
    let year: i32 = fields.next()?.parse().ok()?;
    let mut clock = fields.next()?.split(':');
    let hour: u64 = clock.next()?.parse().ok()?;
    let min: u64 = clock.next()?.parse().ok()?;
    let sec: u64 = clock.next()?.parse().ok()?;
    let zone = fields.next()?;
    if clock.next().is_some()
        || fields.next().is_some()
        || !matches!(zone, "GMT" | "UTC")
        || !(1..=31).contains(&day)
        || hour > 23
        || min > 59
        || sec > 60
    {
        return None;
    }
    let days = u64::try_from(git_lfs_creds::days_from_civil(year, month, day)).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(
        days * 86400 + hour * 3600 + min * 60 + sec,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_as_a_date() {
        // `date -u -d 'Sun, 06 Nov 1994 08:49:37 GMT' +%s` gives 784111777.
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_777);
        let date = "Sun, 06 Nov 1994 08:49:37 GMT";
        let before = at - Duration::from_secs(90);
        assert_eq!(
            parse_retry_after_at(date, before),
            Some(Duration::from_secs(90))
        );
        // A date that has passed is no wait.
        let after = at + Duration::from_secs(5);
        assert_eq!(parse_retry_after_at(date, after), Some(Duration::ZERO));

        assert_eq!(
            parse_retry_after_at(" 5 ", before),
            Some(Duration::from_secs(5))
        );
        for bad in [
            "soon",
            "-5",
            "Sun, 06 Nov 1994 08:49:37 PST",
            "Sun, 06 Foo 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49 GMT",
            "06 Nov 1994 08:49:37 GMT",
        ] {
            assert_eq!(parse_retry_after_at(bad, before), None, "{bad}");
        }
    }

    /// An error with a message and an optional source.
    #[derive(Debug)]
    struct Chain(&'static str, Option<Box<Chain>>);

    impl std::fmt::Display for Chain {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for Chain {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|e| e as _)
        }
    }

    #[test]
    fn causes_are_appended_once() {
        let error = Chain(
            "error sending request",
            Some(Box::new(Chain(
                "client error (Connect)",
                Some(Box::new(Chain(
                    "client error (Connect)",
                    Some(Box::new(Chain("invalid peer certificate", None))),
                ))),
            ))),
        );
        assert_eq!(
            with_causes(&error),
            "error sending request: client error (Connect): invalid peer certificate"
        );
    }
}

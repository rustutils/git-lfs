//! The key credential helpers look credentials up by.

use percent_encoding::percent_decode_str;
use url::Url;

/// What a [`Helper`] looks credentials up by.
///
/// These are the `protocol`, `host`, and `path` fields of `git credential`
/// input. A username in the URL is not included.
///
/// [`Helper`]: crate::Helper
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Query {
    /// URL scheme, such as `https`.
    pub protocol: String,
    /// Host, with `:port` when the URL has a port other than the scheme's
    /// default.
    pub host: String,
    /// Path without the leading slash, or empty for none.
    ///
    /// Bytes, since a percent-decoded path needn't be UTF-8. An empty path
    /// isn't sent to `git credential`, so helpers match on host alone.
    pub path: Vec<u8>,
}

impl Query {
    /// Build a query from its parts.
    ///
    /// See the fields for their forms.
    pub fn new(
        protocol: impl Into<String>,
        host: impl Into<String>,
        path: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            protocol: protocol.into(),
            host: host.into(),
            path: path.into(),
        }
    }

    /// Build a query from a URL, including its path.
    ///
    /// Call [`without_path`](Self::without_path) for host-only matching,
    /// which is what `git credential` does unless `useHttpPath` is set.
    ///
    /// The path is percent-decoded, as upstream sends it. That way a
    /// newline, NUL, or carriage return hidden as `%0a`, `%00`, or `%0d`
    /// reaches the check that rejects it.
    pub fn from_url(url: &Url) -> Self {
        let raw_path = url.path().trim_start_matches('/');
        Self {
            protocol: url.scheme().to_owned(),
            host: host_with_port(url),
            path: percent_decode_str(raw_path).collect(),
        }
    }

    /// The path, with any bytes that aren't UTF-8 replaced, for messages.
    pub fn path_lossy(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.path)
    }

    /// The same query with the path cleared.
    #[must_use]
    pub fn without_path(mut self) -> Self {
        self.path.clear();
        self
    }
}

fn host_with_port(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        // Only reachable for schemes without a host, since `url` requires
        // one for http and https.
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_url_extracts_protocol_host_path() {
        let q =
            Query::from_url(&Url::parse("https://git.example.com/foo/bar.git/info/lfs").unwrap());
        assert_eq!(q.protocol, "https");
        assert_eq!(q.host, "git.example.com");
        assert_eq!(q.path, b"foo/bar.git/info/lfs");
    }

    #[test]
    fn from_url_includes_port() {
        let q = Query::from_url(&Url::parse("http://localhost:8080/lfs").unwrap());
        assert_eq!(q.host, "localhost:8080");
    }

    #[test]
    fn without_path_clears_path() {
        let q = Query::from_url(&Url::parse("https://h.example/a/b").unwrap()).without_path();
        assert!(q.path.is_empty());
    }

    #[test]
    fn from_url_decodes_percent_escapes_in_path() {
        // `%0a` (newline) in the URL must reach the credential helper as a
        // literal `\n` so git's `protectProtocol` can reject it. Mirrors
        // upstream's `url.URL.Path` behavior in Go.
        let q =
            Query::from_url(&Url::parse("https://h.example/test%0aprotect-linefeed.git").unwrap());
        assert_eq!(q.path, b"test\nprotect-linefeed.git");
    }

    #[test]
    fn from_url_preserves_invalid_percent_sequences() {
        // `%25` decodes to a literal `%`, which isn't decoded again.
        let q = Query::from_url(&Url::parse("https://h.example/100%25done").unwrap());
        assert_eq!(q.path, b"100%done");
    }

    #[test]
    fn from_url_keeps_decoded_bytes_that_are_not_utf8() {
        let q = Query::from_url(&Url::parse("https://h.example/caf%E9.git").unwrap());
        assert_eq!(q.path, b"caf\xe9.git");
        assert_eq!(q.path_lossy(), "caf\u{fffd}.git");
    }
}

//! The HTTP client for each action URL.

use std::fmt;
use std::sync::Arc;

use crate::TransferError;

/// Picks the `reqwest::Client` for each action URL.
///
/// Upstream looks up the `http.<url>.*` TLS settings for each request's
/// own URL, so a storage host can need different settings from the LFS
/// endpoint. [`per_url`](Self::per_url) lets the caller pick a client for
/// each URL, and [`single`](Self::single) uses one client for all of them.
///
/// The clients must not follow redirects themselves, as with
/// [`git_lfs_api::http_client`].
#[derive(Clone)]
pub struct HttpClients(Source);

/// Gives the client for a URL, or the reason there is none.
type Pick =
    dyn Fn(&str) -> Result<reqwest::Client, Box<dyn std::error::Error + Send + Sync>> + Send + Sync;

#[derive(Clone)]
enum Source {
    Single(reqwest::Client),
    PerUrl(Arc<Pick>),
}

impl HttpClients {
    /// Use `client` for every URL.
    pub fn single(client: reqwest::Client) -> Self {
        Self(Source::Single(client))
    }

    /// Call `pick` with each request's URL to get its client.
    ///
    /// It's called for every request, so it should be cheap, for example
    /// by caching clients. An error from it, such as a client certificate
    /// that can't be read, fails the request with
    /// [`TransferError::HttpClient`].
    pub fn per_url(
        pick: impl Fn(&str) -> Result<reqwest::Client, Box<dyn std::error::Error + Send + Sync>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self(Source::PerUrl(Arc::new(pick)))
    }

    /// The client for a request to `url`.
    pub fn for_url(&self, url: &str) -> Result<reqwest::Client, TransferError> {
        match &self.0 {
            Source::Single(client) => Ok(client.clone()),
            Source::PerUrl(pick) => pick(url).map_err(TransferError::HttpClient),
        }
    }
}

impl From<reqwest::Client> for HttpClients {
    fn from(client: reqwest::Client) -> Self {
        Self::single(client)
    }
}

impl fmt::Debug for HttpClients {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Source::Single(_) => f.write_str("HttpClients::Single"),
            Source::PerUrl(_) => f.write_str("HttpClients::PerUrl"),
        }
    }
}

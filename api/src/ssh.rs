//! Hook for LFS endpoints reached over SSH.
//!
//! For an SSH remote, Git LFS runs `git-lfs-authenticate` over SSH to get an
//! HTTPS URL and headers for the API. This crate doesn't run SSH itself.
//! Instead, the [`Client`](crate::Client) asks an [`SshResolver`] once per API
//! call. A non-empty [`SshAuth::href`] replaces the endpoint for that call,
//! and [`SshAuth::headers`] are added to the request.
//!
//! Caching is up to the resolver. [`git_lfs_creds::SshAuthClient`] runs the
//! command and caches the responses.

use std::sync::Arc;

use crate::error::ApiError;

pub use git_lfs_creds::{SshAuth, SshOperation};

impl From<crate::Operation> for SshOperation {
    fn from(op: crate::Operation) -> Self {
        match op {
            crate::Operation::Upload => Self::Upload,
            crate::Operation::Download => Self::Download,
        }
    }
}

/// Supplies SSH auth for each API call.
///
/// Implementations usually cache responses, so the SSH command doesn't run
/// on every call.
pub trait SshResolver: Send + Sync {
    /// Resolve auth for `operation`.
    ///
    /// `SshAuth::default()` means no override: the client uses the
    /// configured endpoint and its own auth.
    fn resolve(&self, operation: SshOperation) -> Result<SshAuth, ApiError>;
}

/// A shared [`SshResolver`], as taken by
/// [`Client::with_ssh_resolver`](crate::Client::with_ssh_resolver).
pub type SharedSshResolver = Arc<dyn SshResolver>;

//! Lock client for `git lfs lock`, `unlock`, and `locks`, and for the
//! pre-push lock check.
//!
//! [`LockClient`] sends lock requests over HTTP or pure SSH, chosen by
//! `lfs.<url>.sshtransfer` (see [`build_lock_client_with_api`]). Over SSH,
//! it uses a one-connection pool of git-lfs-transfer sessions. The
//! negotiate variant tries pure SSH and falls back to HTTP if the pool
//! can't start, then keeps that choice.
//!
//! An SSH pool starts on the first request for its operation and is never
//! shut down. Like upstream, there is one for each operation.

use crate::fetcher::SetupError;
use std::sync::{Arc, Mutex};

use git_lfs_api::{
    ApiError, Client as ApiClient, CreateLockError, CreateLockRequest, DeleteLockRequest,
    ListLocksFilter, Lock, LockList, Owner, Ref, VerifyLocksRequest, VerifyLocksResponse,
};
use git_lfs_creds::Operation;
use git_lfs_transfer::sshtransfer::connection::ConnectionError;
use git_lfs_transfer::sshtransfer::lock as ssh_lock;
use git_lfs_transfer::sshtransfer::pool::Pool;
use tokio::runtime::Runtime;

use crate::fetcher::SshPools;

/// Closure that starts the SSH lock pool for an operation.
///
/// The SSH protocol only allows `lock` and `unlock` on an upload
/// connection. `list-lock` works on either.
pub type SshLockPoolSpawner =
    Arc<dyn Fn(Operation) -> Result<Arc<Pool>, ConnectionError> + Send + Sync>;

/// Error from a [`LockClient`] call.
///
/// A conflict is [`Conflict`](Self::Conflict) over either transport, so
/// callers don't need to know which one was used.
///
/// `Api` is boxed because [`ApiError`] is large enough to trip clippy's
/// `result_large_err`.
#[derive(Debug, thiserror::Error)]
pub enum LockClientError {
    /// The path is already locked.
    #[error("lock conflict: {message}")]
    Conflict {
        existing: Option<Lock>,
        message: String,
    },
    /// An HTTP API error. Not transparent, so the hint lookup finds the
    /// [`ApiError`].
    #[error("{0}")]
    Api(#[source] Box<ApiError>),
    /// The SSH pool couldn't start, or the connection failed.
    #[error("ssh: {0}")]
    Ssh(#[source] ConnectionError),
    /// The SSH server said the lock succeeded but didn't describe it.
    #[error("ssh lock response missing lock attributes (status {status})")]
    MissingLock { status: u16 },
    /// The SSH server returned an error status other than a conflict.
    #[error("ssh: status {status}: {message}")]
    SshStatus { status: u16, message: String },
}

impl From<ApiError> for LockClientError {
    fn from(e: ApiError) -> Self {
        LockClientError::Api(Box::new(e))
    }
}

impl From<CreateLockError> for LockClientError {
    fn from(e: CreateLockError) -> Self {
        match e {
            CreateLockError::Conflict { existing, message } => {
                LockClientError::Conflict { existing, message }
            }
            CreateLockError::Api(a) => LockClientError::Api(Box::new(a)),
        }
    }
}

impl From<ConnectionError> for LockClientError {
    fn from(e: ConnectionError) -> Self {
        LockClientError::Ssh(e)
    }
}

/// One page of locks, from either transport.
#[derive(Debug, Clone, Default)]
pub struct LockPage {
    pub locks: Vec<Lock>,
    /// Cursor for the next page, if there is one.
    pub next_cursor: Option<String>,
}

/// One page of locks split into ours and theirs, from either transport.
///
/// Over SSH the split comes from the `owner` lines that `list-lock` returns
/// on an upload connection.
#[derive(Debug, Clone, Default)]
pub struct VerifyPage {
    pub ours: Vec<Lock>,
    pub theirs: Vec<Lock>,
    pub next_cursor: Option<String>,
}

/// Lock client over HTTP, pure SSH, or pure SSH with HTTP fallback.
pub enum LockClient {
    Http(HttpLockClient),
    Ssh(SshLockClient),
    /// Pure SSH, or HTTP if the SSH pool can't start.
    Negotiate(NegotiateLockClient),
}

impl LockClient {
    /// Build an HTTP client that runs `api`'s requests on `runtime`.
    pub fn http(api: ApiClient, runtime: Arc<Runtime>) -> Self {
        Self::Http(HttpLockClient { api, runtime })
    }

    /// Build a pure-SSH client. The pool starts on the first request.
    pub fn ssh(spawner: SshLockPoolSpawner) -> Self {
        Self::Ssh(SshLockClient::new(spawner))
    }

    /// Build a client that tries pure SSH on the first request and uses
    /// HTTP from then on if the pool can't start.
    pub fn negotiate(
        spawner: SshLockPoolSpawner,
        http_api: ApiClient,
        runtime: Arc<Runtime>,
    ) -> Self {
        Self::Negotiate(NegotiateLockClient {
            spawner,
            http: HttpLockClient {
                api: http_api,
                runtime,
            },
            state: Mutex::new(NegotiateState::Untried),
        })
    }

    /// Create a lock for `path` scoped to `refspec` (if set).
    pub fn create_lock(&self, path: &str, refspec: Option<&str>) -> Result<Lock, LockClientError> {
        match self {
            LockClient::Http(c) => c.create_lock(path, refspec),
            LockClient::Ssh(c) => c.create_lock(path, refspec),
            LockClient::Negotiate(c) => match c.resolve(Operation::Upload) {
                ResolvedLockBackend::Ssh(s) => s.create_lock(path, refspec),
                ResolvedLockBackend::Http => c.http.create_lock(path, refspec),
            },
        }
    }

    /// Delete the lock with the given id.
    ///
    /// `force` asks an HTTP server to delete another user's lock. It isn't
    /// sent over SSH.
    pub fn delete_lock(
        &self,
        id: &str,
        refspec: Option<&str>,
        force: bool,
    ) -> Result<Lock, LockClientError> {
        match self {
            LockClient::Http(c) => c.delete_lock(id, refspec, force),
            LockClient::Ssh(c) => c.delete_lock(id, refspec, force),
            LockClient::Negotiate(c) => match c.resolve(Operation::Upload) {
                ResolvedLockBackend::Ssh(s) => s.delete_lock(id, refspec, force),
                ResolvedLockBackend::Http => c.http.delete_lock(id, refspec, force),
            },
        }
    }

    /// List one page of locks. The caller follows `next_cursor`.
    pub fn list_locks(&self, filter: &ListLocksFilter) -> Result<LockPage, LockClientError> {
        match self {
            LockClient::Http(c) => c.list_locks(filter),
            LockClient::Ssh(c) => c.list_locks(filter),
            LockClient::Negotiate(c) => match c.resolve(Operation::Download) {
                ResolvedLockBackend::Ssh(s) => s.list_locks(filter),
                ResolvedLockBackend::Http => c.http.list_locks(filter),
            },
        }
    }

    /// List one page of locks split into ours and theirs.
    pub fn verify_locks(&self, req: &VerifyLocksRequest) -> Result<VerifyPage, LockClientError> {
        match self {
            LockClient::Http(c) => c.verify_locks(req),
            LockClient::Ssh(c) => c.verify_locks(req),
            LockClient::Negotiate(c) => match c.resolve(Operation::Upload) {
                ResolvedLockBackend::Ssh(s) => s.verify_locks(req),
                ResolvedLockBackend::Http => c.http.verify_locks(req),
            },
        }
    }
}

/// HTTP lock client that runs the async [`ApiClient`] calls on a runtime.
pub struct HttpLockClient {
    api: ApiClient,
    runtime: Arc<Runtime>,
}

impl HttpLockClient {
    fn create_lock(&self, path: &str, refspec: Option<&str>) -> Result<Lock, LockClientError> {
        let mut req = CreateLockRequest::new(path.to_owned());
        if let Some(r) = refspec {
            req = req.with_ref(Ref::new(r.to_owned()));
        }
        self.runtime
            .block_on(self.api.create_lock(&req))
            .map_err(Into::into)
    }

    fn delete_lock(
        &self,
        id: &str,
        refspec: Option<&str>,
        force: bool,
    ) -> Result<Lock, LockClientError> {
        let mut req = DeleteLockRequest::default();
        req.force = force;
        req.r#ref = refspec.map(|r| Ref::new(r.to_owned()));
        self.runtime
            .block_on(self.api.delete_lock(id, &req))
            .map_err(Into::into)
    }

    fn list_locks(&self, filter: &ListLocksFilter) -> Result<LockPage, LockClientError> {
        let page: LockList = self.runtime.block_on(self.api.list_locks(filter))?;
        Ok(LockPage {
            locks: page.locks,
            next_cursor: page.next_cursor,
        })
    }

    fn verify_locks(&self, req: &VerifyLocksRequest) -> Result<VerifyPage, LockClientError> {
        let resp: VerifyLocksResponse = self.runtime.block_on(self.api.verify_locks(req))?;
        Ok(VerifyPage {
            ours: resp.ours,
            theirs: resp.theirs,
            next_cursor: resp.next_cursor,
        })
    }
}

/// Pure-SSH lock client.
///
/// Starts a pool on the first request for each operation and keeps it for
/// the client's lifetime.
pub struct SshLockClient {
    spawner: SshLockPoolSpawner,
    state: Mutex<SshPoolsStarted>,
}

/// The SSH pools that have started. A failed start isn't remembered, so
/// the next request tries again.
#[derive(Default)]
struct SshPoolsStarted {
    download: Option<Arc<Pool>>,
    upload: Option<Arc<Pool>>,
}

impl SshLockClient {
    fn new(spawner: SshLockPoolSpawner) -> Self {
        Self {
            spawner,
            state: Mutex::new(SshPoolsStarted::default()),
        }
    }

    /// Return the pool for `op`, starting it if it hasn't started.
    ///
    /// Unlocking by path lists the locks and then deletes one, and the
    /// `unlock` must go over an upload connection.
    fn pool(&self, op: Operation) -> Result<Arc<Pool>, LockClientError> {
        let mut state = self.state.lock().unwrap();
        let slot = match op {
            Operation::Download => &mut state.download,
            Operation::Upload => &mut state.upload,
        };
        if let Some(pool) = slot {
            return Ok(pool.clone());
        }
        let pool = (self.spawner)(op)?;
        *slot = Some(pool.clone());
        Ok(pool)
    }

    fn create_lock(&self, path: &str, refspec: Option<&str>) -> Result<Lock, LockClientError> {
        let pool = self.pool(Operation::Upload)?;
        let mut opts = ssh_lock::LockOptions::default();
        opts.refname = refspec.map(str::to_owned);
        let mut guard = pool.acquire().map_err(LockClientError::from)?;
        let resp = ssh_lock::lock(guard.connection(), path, &opts)?;
        // A whole response was read, whatever its status.
        guard.release();
        translate_lock_response(resp)
    }

    fn delete_lock(
        &self,
        id: &str,
        refspec: Option<&str>,
        _force: bool,
    ) -> Result<Lock, LockClientError> {
        // The protocol has a `force` argument, but upstream's
        // `sshLockClient.Unlock` doesn't send it either.
        let pool = self.pool(Operation::Upload)?;
        let mut opts = ssh_lock::UnlockOptions::default();
        opts.refname = refspec.map(str::to_owned);
        let mut guard = pool.acquire().map_err(LockClientError::from)?;
        let resp = ssh_lock::unlock(guard.connection(), id, &opts)?;
        // A whole response was read, whatever its status.
        guard.release();
        translate_lock_response(resp)
    }

    fn list_locks(&self, filter: &ListLocksFilter) -> Result<LockPage, LockClientError> {
        let pool = self.pool(Operation::Download)?;
        let mut f = ssh_lock::ListFilter::default();
        f.path = filter.path.clone();
        f.id = filter.id.clone();
        f.cursor = filter.cursor.clone();
        f.limit = filter.limit;
        f.refname = filter.refspec.clone();
        let mut guard = pool.acquire().map_err(LockClientError::from)?;
        let resp = ssh_lock::list(guard.connection(), &f)?;
        // A whole response was read, whatever its status.
        guard.release();
        let mut page = translate_list_response(resp, filter.path.is_some())?;
        // Scutiger ignores the `id` argument and lists every lock, so the
        // page is filtered here.
        if let Some(id) = &filter.id {
            page.locks.retain(|lock| &lock.id == id);
        }
        Ok(page)
    }

    fn verify_locks(&self, req: &VerifyLocksRequest) -> Result<VerifyPage, LockClientError> {
        // SSH has no verify command. On an upload connection, `list-lock`
        // adds an `owner` line to each lock saying ours or theirs.
        let pool = self.pool(Operation::Upload)?;
        let mut f = ssh_lock::ListFilter::default();
        f.cursor = req.cursor.clone();
        f.limit = req.limit;
        f.refname = req.r#ref.as_ref().map(|r| r.name.clone());
        let mut guard = pool.acquire().map_err(LockClientError::from)?;
        let resp = ssh_lock::list(guard.connection(), &f)?;
        // A whole response was read, whatever its status.
        guard.release();
        if !(200..300).contains(&resp.status) {
            return Err(LockClientError::SshStatus {
                status: resp.status,
                message: resp.message.unwrap_or_default(),
            });
        }
        let mut ours = Vec::new();
        let mut theirs = Vec::new();
        for (spec, owner) in resp.locks {
            let lock = lock_from_spec(spec);
            match owner {
                ssh_lock::Owner::Ours => ours.push(lock),
                ssh_lock::Owner::Theirs => theirs.push(lock),
                ssh_lock::Owner::Unknown => {}
            }
        }
        Ok(VerifyPage {
            ours,
            theirs,
            next_cursor: resp.next_cursor,
        })
    }
}

/// Lock client that tries pure SSH first and falls back to HTTP if the
/// pool can't start.
///
/// The first request decides, and the choice is kept for the client's
/// lifetime.
pub struct NegotiateLockClient {
    spawner: SshLockPoolSpawner,
    http: HttpLockClient,
    state: Mutex<NegotiateState>,
}

enum NegotiateState {
    Untried,
    Ssh(Arc<SshLockClient>),
    Fallback,
}

/// The transport [`NegotiateLockClient::resolve`] picked.
enum ResolvedLockBackend {
    Ssh(Arc<SshLockClient>),
    Http,
}

impl NegotiateLockClient {
    fn resolve(&self, op: Operation) -> ResolvedLockBackend {
        let mut state = self.state.lock().unwrap();
        match &*state {
            NegotiateState::Ssh(s) => return ResolvedLockBackend::Ssh(s.clone()),
            NegotiateState::Fallback => return ResolvedLockBackend::Http,
            NegotiateState::Untried => {}
        }
        let ssh = SshLockClient::new(self.spawner.clone());
        match ssh.pool(op) {
            Ok(_) => {
                let arc = Arc::new(ssh);
                *state = NegotiateState::Ssh(arc.clone());
                ResolvedLockBackend::Ssh(arc)
            }
            Err(_) => {
                *state = NegotiateState::Fallback;
                ResolvedLockBackend::Http
            }
        }
    }
}

/// Turn an SSH `lock` or `unlock` response into a result.
///
/// A 409 becomes [`LockClientError::Conflict`], as it is over HTTP.
fn translate_lock_response(resp: ssh_lock::LockResponse) -> Result<Lock, LockClientError> {
    let status = resp.status;
    let is_success = (200..300).contains(&status);
    if is_success {
        if let Some(spec) = resp.lock {
            return Ok(lock_from_spec(spec));
        }
        return Err(LockClientError::MissingLock { status });
    }
    if status == 409 {
        let existing = resp.lock.map(lock_from_spec);
        return Err(LockClientError::Conflict {
            existing,
            message: resp.message.unwrap_or_else(|| "conflict".into()),
        });
    }
    Err(LockClientError::SshStatus {
        status,
        message: resp.message.unwrap_or_default(),
    })
}

/// Turn an SSH `list-lock` response into a [`LockPage`].
///
/// With a path filter, a 404 means no lock matches (scutiger answers that
/// way), so it becomes an empty page.
fn translate_list_response(
    resp: ssh_lock::ListResponse,
    had_path_filter: bool,
) -> Result<LockPage, LockClientError> {
    if (200..300).contains(&resp.status) {
        let locks = resp
            .locks
            .into_iter()
            .map(|(spec, _owner)| lock_from_spec(spec))
            .collect();
        return Ok(LockPage {
            locks,
            next_cursor: resp.next_cursor,
        });
    }
    if resp.status == 404 && had_path_filter {
        return Ok(LockPage::default());
    }
    Err(LockClientError::SshStatus {
        status: resp.status,
        message: resp.message.unwrap_or_default(),
    })
}

/// Convert an SSH lock into the API crate's [`Lock`].
fn lock_from_spec(spec: ssh_lock::LockSpec) -> Lock {
    let mut lock = Lock::new(spec.id, spec.path, spec.locked_at);
    lock.owner = spec.ownername.map(Owner::new);
    lock
}

/// Build a [`LockClient`] for the endpoint of `remote`.
///
/// See [`build_lock_client_with_api`]. `runtime` runs the HTTP requests.
pub(crate) fn build_lock_client(
    repo: &git_lfs_git::Repo,
    remote: Option<&str>,
    runtime: Arc<Runtime>,
) -> Result<LockClient, SetupError> {
    let remote = lock_remote(repo, remote).map_err(SetupError::LockRemote)?;
    let api = crate::fetcher::build_api_client(repo, remote.as_deref())?;
    build_lock_client_with_api(repo, remote.as_deref(), runtime, api, None)
}

/// The remote whose lock API to use: `remote` if given, else the push
/// remote, else `None` for the default remote.
pub(crate) fn lock_remote(
    repo: &git_lfs_git::Repo,
    remote: Option<&str>,
) -> Result<Option<String>, git_lfs_git::Error> {
    match remote {
        Some(remote) => Ok(Some(remote.to_owned())),
        None => git_lfs_git::endpoint::push_remote(repo),
    }
}

/// Build a [`LockClient`] that uses `api` for HTTP.
///
/// The transport depends on the endpoint and `lfs.<url>.sshtransfer`:
///
/// - An HTTP endpoint, or `never`: [`LockClient::Http`].
/// - An SSH endpoint with `always`: [`LockClient::Ssh`].
/// - An SSH endpoint with any other value, or none:
///   [`LockClient::Negotiate`].
///
/// [`LfsFetcher`](crate::fetcher::LfsFetcher) passes its own API client, so
/// its cached credentials and git-lfs-authenticate response are reused.
/// `t-batch-transfer.sh` counts git-lfs-authenticate runs.
pub(crate) fn build_lock_client_with_api(
    repo: &git_lfs_git::Repo,
    remote: Option<&str>,
    runtime: Arc<Runtime>,
    api: ApiClient,
    ssh_pools: Option<Arc<SshPools>>,
) -> Result<LockClient, SetupError> {
    let info = git_lfs_git::endpoint::resolve_endpoint_for(
        repo,
        remote,
        git_lfs_git::endpoint::Operation::Upload,
    )
    .map_err(SetupError::endpoint)?;
    let Some(ssh) = info.ssh else {
        return Ok(LockClient::http(api, runtime));
    };
    let pools = ssh_pools.unwrap_or_else(|| Arc::new(SshPools::new(repo.config(), ssh)));
    // Lock requests are sent one at a time, so one connection is enough.
    let spawner: SshLockPoolSpawner = Arc::new(move |operation| pools.get(operation, 1));
    match crate::fetcher::read_sshtransfer_for(repo.config(), &info.url).as_deref() {
        Some("never") => Ok(LockClient::http(api, runtime)),
        Some("always") => Ok(LockClient::ssh(spawner)),
        _ => Ok(LockClient::negotiate(spawner, api, runtime)),
    }
}

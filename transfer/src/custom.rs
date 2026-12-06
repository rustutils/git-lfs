//! Custom transfer adapters: external processes that move objects.
//!
//! The protocol is in [`docs/custom-transfers.md`][spec]: line-delimited
//! JSON over the process's stdin and stdout. Each process handles one
//! transfer at a time, so a [`Workers`] pool starts up to
//! `lfs.concurrenttransfers` of them, or one when the adapter isn't
//! `concurrent`. Processes start when an object first needs one, and get
//! a `terminate` message when the batch is done.
//!
//! Each line the process writes to stderr is traced as
//! `xfer[<name>]: <line>`, like upstream.
//!
//! [spec]: https://gitlab.com/rustutils/git-lfs/-/blob/master/docs/custom-transfers.md

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use git_lfs_api::Action;
use git_lfs_pointer::Oid;
use git_lfs_store::{Store, StoreError};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::{FileAction, FileError, TransferError};
use crate::event::Event;

/// A custom transfer adapter, from the `lfs.customtransfer.<name>.*`
/// settings.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustomAdapter {
    /// The name offered to the server and matched against its choice.
    pub name: String,
    /// The program to run. It's quoted for the shell, then run with
    /// [`args`](Self::args) through `sh -c`.
    pub path: String,
    /// Arguments, expanded by the shell.
    pub args: String,
    /// Whether to run several processes at once. Default true.
    pub concurrent: bool,
    /// Whether the adapter downloads.
    pub download: bool,
    /// Whether the adapter uploads.
    pub upload: bool,
}

impl CustomAdapter {
    /// An adapter that runs `path`, without arguments, in both directions,
    /// with one process per concurrent transfer. These are upstream's
    /// defaults.
    pub fn new(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
            args: String::new(),
            concurrent: true,
            download: true,
            upload: true,
        }
    }

    /// Whether the adapter handles `upload`s or downloads.
    pub fn handles(&self, upload: bool) -> bool {
        if upload { self.upload } else { self.download }
    }
}

/// How long a process gets to exit after `terminate`, as in upstream.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

/// The processes of one adapter, for one batch in one direction.
pub(crate) struct Workers {
    adapter: CustomAdapter,
    upload: bool,
    /// The `remote` sent in the `init` message.
    remote: String,
    /// `lfs.concurrenttransfers`, sent in the `init` message.
    concurrency: usize,
    /// Limits the number of processes.
    slots: Semaphore,
    idle: Mutex<Vec<Worker>>,
    next_id: AtomicUsize,
    /// Stops the transfers. A process stopped in the middle of one gets
    /// `terminate`.
    cancel: CancellationToken,
}

impl Workers {
    pub(crate) fn new(
        adapter: CustomAdapter,
        upload: bool,
        remote: String,
        concurrency: usize,
        cancel: CancellationToken,
    ) -> Self {
        let workers = if adapter.concurrent {
            concurrency.max(1)
        } else {
            1
        };
        transfer_trace(format_args!(
            "xfer: adapter {:?} Begin() with {workers} workers",
            adapter.name
        ));
        Self {
            adapter,
            upload,
            remote,
            concurrency,
            slots: Semaphore::new(workers),
            idle: Mutex::new(Vec::new()),
            next_id: AtomicUsize::new(0),
            cancel,
        }
    }

    /// Download `oid` into `store`.
    pub(crate) async fn download(
        &self,
        store: Arc<Store>,
        oid: &str,
        size: u64,
        action: Option<&Action>,
        events: Option<&UnboundedSender<Event>>,
    ) -> Result<(), TransferError> {
        let request = TransferRequest {
            event: "download",
            oid,
            size,
            path: None,
            action,
        };
        let path = self.transfer(&request, events).await?;
        let path = path.ok_or_else(|| CustomError::NoPath {
            name: self.adapter.name.clone(),
            oid: oid.to_owned(),
        })?;
        let expected = Oid::from_hex(oid)?;
        // The store hashes the file, so a bad download isn't kept.
        let result = tokio::task::spawn_blocking(move || {
            let inserted = match std::fs::File::open(&path) {
                Ok(mut file) => match store.insert_verified(expected, &mut file) {
                    Ok(_) => Ok(()),
                    Err(StoreError::HashMismatch { expected, actual }) => Err(CheckError::Hash {
                        path: path.clone(),
                        actual,
                        expected,
                    }),
                    Err(e) => Err(CheckError::Store(e)),
                },
                Err(e) => Err(CheckError::Open(FileError::new(FileAction::Open, &path, e))),
            };
            let _ = std::fs::remove_file(&path);
            inserted
        })
        .await
        .map_err(TransferError::Task)?;
        result.map_err(|source| CustomError::FailedChecks { source }.into())
    }

    /// Upload `oid` from `store`.
    pub(crate) async fn upload(
        &self,
        store: &Store,
        oid: &str,
        size: u64,
        action: Option<&Action>,
        events: Option<&UnboundedSender<Event>>,
    ) -> Result<(), TransferError> {
        let path = store.object_path(Oid::from_hex(oid)?);
        let request = TransferRequest {
            event: "upload",
            oid,
            size,
            path: Some(&path),
            action,
        };
        self.transfer(&request, events).await.map(|_| ())
    }

    /// Send `request` to an idle process and read its replies up to
    /// `complete`, returning the `path` it gave.
    ///
    /// A process that can't be talked to is killed, and the next transfer
    /// starts a new one.
    async fn transfer(
        &self,
        request: &TransferRequest<'_>,
        events: Option<&UnboundedSender<Event>>,
    ) -> Result<Option<PathBuf>, TransferError> {
        let _slot = self.slots.acquire().await.expect("semaphore live");
        if self.cancel.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        let idle = self.idle.lock().await.pop();
        let mut worker = match idle {
            Some(w) => w,
            None => self.start().await?,
        };
        let outcome = {
            let exchange = worker.transfer(&self.adapter.name, request, events);
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => None,
                outcome = exchange => Some(outcome),
            }
        };
        let Some(outcome) = outcome else {
            worker.shutdown().await;
            return Err(TransferError::Cancelled);
        };
        match outcome {
            Ok(result) => {
                self.idle.lock().await.push(worker);
                result
            }
            Err(e) => {
                worker.abort().await;
                Err(into_custom(e))
            }
        }
    }

    /// Start a process and send it `init`.
    async fn start(&self) -> Result<Worker, TransferError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        transfer_trace(format_args!(
            "xfer: starting up custom transfer process {:?} for worker {id}",
            self.adapter.name
        ));
        let mut worker = Worker::spawn(&self.adapter, id)?;
        let init = InitRequest {
            event: "init",
            operation: if self.upload { "upload" } else { "download" },
            remote: &self.remote,
            concurrent: self.adapter.concurrent,
            concurrenttransfers: self.concurrency,
        };
        let reply = match worker.exchange(&init).await {
            Ok(reply) => reply,
            Err(e) => {
                worker.abort().await;
                return Err(into_custom(e));
            }
        };
        if let Some(err) = reply.error {
            worker.abort().await;
            return Err(CustomError::Init {
                name: self.adapter.name.clone(),
                worker: id,
                error: err,
            }
            .into());
        }
        transfer_trace(format_args!(
            "xfer: started custom adapter process {:?} for worker {id} OK",
            self.adapter.path
        ));
        Ok(worker)
    }

    /// Send `terminate` to every process and wait for them to exit.
    pub(crate) async fn shutdown(&self) {
        let workers = std::mem::take(&mut *self.idle.lock().await);
        for worker in workers {
            worker.shutdown().await;
        }
    }
}

/// One running adapter process.
struct Worker {
    id: usize,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    /// Traces the process's stderr until it closes.
    stderr: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn(adapter: &CustomAdapter, id: usize) -> Result<Self, TransferError> {
        let script = format!(
            "{} {}",
            git_lfs_creds::shell_quote(&adapter.path),
            adapter.args
        );
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|source| CustomError::Start {
                path: adapter.path.clone(),
                source,
            })?;
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("piped"));
        let stderr = child.stderr.take().expect("piped");
        let name = Path::new(&adapter.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| adapter.path.clone());
        let stderr = tokio::spawn(async move {
            // By bytes, since a line needn't be UTF-8. If this stopped
            // reading, the adapter's next write to stderr would fail.
            let mut reader = BufReader::new(stderr);
            let mut line = Vec::new();
            while let Ok(1..) = reader.read_until(b'\n', &mut line).await {
                let text = String::from_utf8_lossy(&line);
                trace(format_args!("xfer[{name}]: {}", text.trim()));
                line.clear();
            }
        });
        Ok(Self {
            id,
            child,
            stdin,
            stdout,
            stderr: Some(stderr),
        })
    }

    async fn send(&mut self, message: &impl Serialize) -> Result<(), TransferError> {
        let mut line = serde_json::to_string(message).map_err(CustomError::Encode)?;
        transfer_trace(format_args!(
            "xfer: Custom adapter worker {} sending message: {line}",
            self.id
        ));
        line.push('\n');
        let stdin = self.stdin.as_mut().ok_or(CustomError::StdinClosed)?;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(CustomError::Io)?;
        stdin.flush().await.map_err(CustomError::Io)?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Response, TransferError> {
        let mut line = String::new();
        if self
            .stdout
            .read_line(&mut line)
            .await
            .map_err(CustomError::Io)?
            == 0
        {
            return Err(CustomError::Closed.into());
        }
        transfer_trace(format_args!(
            "xfer: Custom adapter worker {} received response: {}",
            self.id,
            line.trim()
        ));
        serde_json::from_str(&line).map_err(|e| CustomError::Decode(e).into())
    }

    async fn exchange(&mut self, message: &impl Serialize) -> Result<Response, TransferError> {
        self.send(message).await?;
        self.receive().await
    }

    /// Run one transfer. The outer error means the process can't be used
    /// any more. The inner result is the transfer's own outcome.
    async fn transfer(
        &mut self,
        name: &str,
        request: &TransferRequest<'_>,
        events: Option<&UnboundedSender<Event>>,
    ) -> Result<Result<Option<PathBuf>, TransferError>, TransferError> {
        self.send(request).await?;
        loop {
            let reply = self.receive().await?;
            if reply.oid != request.oid && matches!(reply.event.as_str(), "progress" | "complete") {
                return Err(CustomError::UnexpectedOid {
                    got: reply.oid,
                    expected: request.oid.to_owned(),
                }
                .into());
            }
            match reply.event.as_str() {
                "progress" => {
                    if let Some(s) = events {
                        let _ = s.send(Event::Progress {
                            oid: request.oid.to_owned(),
                            bytes_done: reply.bytes_so_far,
                        });
                    }
                }
                "complete" => {
                    return Ok(match reply.error {
                        Some(error) => Err(CustomError::Transfer {
                            oid: request.oid.to_owned(),
                            error,
                        }
                        .into()),
                        None => Ok(reply.path.filter(|p| !p.as_os_str().is_empty())),
                    });
                }
                other => {
                    return Err(CustomError::InvalidMessage {
                        event: other.to_owned(),
                        name: name.to_owned(),
                    }
                    .into());
                }
            }
        }
    }

    /// Send `terminate`, close the pipes, and wait for the process to exit,
    /// killing it after [`SHUTDOWN_TIMEOUT`].
    async fn shutdown(mut self) {
        transfer_trace(format_args!(
            "xfer: Shutting down adapter worker {}",
            self.id
        ));
        let _ = self.send(&TerminateRequest { event: "terminate" }).await;
        self.stdin = None;
        match tokio::time::timeout(SHUTDOWN_TIMEOUT, self.child.wait()).await {
            Ok(_) => {
                if let Some(stderr) = self.stderr.take() {
                    let _ = stderr.await;
                }
            }
            Err(_) => {
                trace(format_args!(
                    "xfer: error finishing up custom transfer process worker {}, aborting",
                    self.id
                ));
                self.abort().await;
            }
        }
    }

    /// Kill the process.
    async fn abort(&mut self) {
        transfer_trace(format_args!("xfer: Aborting worker process: {}", self.id));
        self.stdin = None;
        let _ = self.child.kill().await;
        if let Some(stderr) = self.stderr.take() {
            let _ = stderr.await;
        }
    }
}

#[derive(Serialize)]
struct InitRequest<'a> {
    event: &'static str,
    operation: &'static str,
    remote: &'a str,
    concurrent: bool,
    concurrenttransfers: usize,
}

#[derive(Serialize)]
struct TransferRequest<'a> {
    event: &'static str,
    oid: &'a str,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a Path>,
    /// `null` for a standalone adapter.
    action: Option<&'a Action>,
}

#[derive(Serialize)]
struct TerminateRequest {
    event: &'static str,
}

/// Any message from the process.
#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    event: String,
    #[serde(default)]
    oid: String,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default, rename = "bytesSoFar")]
    bytes_so_far: u64,
    #[serde(default)]
    error: Option<AdapterError>,
}

/// An error a custom adapter reported.
#[derive(Debug, Clone, Deserialize)]
pub struct AdapterError {
    /// The adapter's error code.
    #[serde(default)]
    pub code: i64,
    /// The adapter's message.
    #[serde(default)]
    pub message: String,
}

impl std::fmt::Display for AdapterError {
    /// Upstream's `ObjectError` format.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

/// Why a custom transfer adapter failed. The headlines are upstream's.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CustomError {
    /// The adapter's program couldn't be started.
    #[error("failed to start custom transfer command {path:?} remote")]
    Start {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// The adapter answered `init` with an error.
    #[error("error initializing custom adapter {name:?} worker {worker}: {error}")]
    Init {
        name: String,
        worker: usize,
        error: AdapterError,
    },
    /// The adapter reported an error for an object.
    #[error("error transferring {oid:?}: {error}")]
    Transfer { oid: String, error: AdapterError },
    /// The adapter answered about another object.
    #[error("unexpected OID {got:?} in response, expecting {expected:?}")]
    UnexpectedOid { got: String, expected: String },
    /// The adapter sent an event that isn't part of the protocol.
    #[error("invalid message {event:?} from custom adapter {name:?}")]
    InvalidMessage { event: String, name: String },
    /// The adapter finished a download without saying where the file is.
    #[error("custom adapter {name:?} sent no path for {oid}")]
    NoPath { name: String, oid: String },
    /// The file the adapter downloaded can't be stored.
    #[error("downloaded file failed checks")]
    FailedChecks {
        #[source]
        source: CheckError,
    },
    /// A message to the adapter couldn't be encoded.
    #[error("can't encode a message for the custom adapter")]
    Encode(#[source] serde_json::Error),
    /// A message from the adapter isn't valid JSON.
    #[error("the custom adapter sent a message that isn't valid JSON")]
    Decode(#[source] serde_json::Error),
    /// The adapter's input was closed already.
    #[error("custom adapter stdin is closed")]
    StdinClosed,
    /// The adapter closed its output.
    #[error("the custom adapter closed its output")]
    Closed,
    /// Reading from or writing to the adapter failed.
    #[error("can't talk to the custom adapter")]
    Io(#[source] std::io::Error),
    /// Another failure while running the adapter.
    #[error(transparent)]
    Other(Box<TransferError>),
}

/// Why a file a custom adapter downloaded can't be stored.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CheckError {
    /// The file doesn't hash to the object's OID. Upstream's wording,
    /// which the shell tests match.
    #[error("file {path:?} has an invalid hash {actual}, expected {expected}")]
    Hash {
        path: PathBuf,
        actual: Oid,
        expected: Oid,
    },
    /// The file can't be opened.
    #[error(transparent)]
    Open(FileError),
    /// The store failed.
    #[error(transparent)]
    Store(StoreError),
}

/// Make a failure to talk to the process a [`TransferError::Custom`], so
/// it isn't retried.
fn into_custom(e: TransferError) -> TransferError {
    match e {
        TransferError::Custom(_) => e,
        other => CustomError::Other(Box::new(other)).into(),
    }
}

fn trace(args: std::fmt::Arguments) {
    log::trace!("{args}");
}

/// Trace an adapter's messages, which upstream only prints with
/// `GIT_TRANSFER_TRACE` or `GIT_CURL_VERBOSE` set as well.
fn transfer_trace(args: std::fmt::Arguments) {
    log::trace!(target: crate::ADAPTER_LOG_TARGET, "{args}");
}

//! Downloads for the smudge filter, from the right remote.
//!
//! By default objects come from the default remote. Two settings change
//! that, as in upstream:
//!
//! - `lfs.remote.autodetect`: on the first smudge request, use the first
//!   remote with a branch containing the commit being checked out, from
//!   `git branch -r --contains <treeish>`. Without a treeish, as in a
//!   sparse checkout, `HEAD` is used. Upstream does this only in
//!   filter-process.
//! - `lfs.remote.searchall`: when a download fails, try every remote in
//!   turn. The first one that works is used for the rest of the session.

use std::collections::HashMap;

use git_lfs_api::ObjectSpec;
use git_lfs_filter::{DelayedObject, Fetch, FetchError, RequestError, SmudgeRequest};
use git_lfs_git::endpoint::Operation;
use git_lfs_pointer::Pointer;
use git_lfs_store::Store;

use crate::fetcher::LfsFetcher;

pub struct SmudgeFetcher {
    repo: git_lfs_git::Repo,
    store: Store,
    autodetect: bool,
    search_all: bool,
    /// Whether the remote has been picked from the first request's
    /// treeish yet.
    detected: bool,
    /// The remote in use. `None` is the default remote.
    remote: Option<String>,
    fetchers: HashMap<Option<String>, LfsFetcher>,
}

impl SmudgeFetcher {
    pub fn new(repo: &git_lfs_git::Repo, store: &Store) -> Self {
        Self {
            repo: repo.clone(),
            store: store.clone(),
            autodetect: repo.config().bool("lfs.remote.autodetect", false),
            search_all: repo.config().bool("lfs.remote.searchall", false),
            detected: false,
            remote: None,
            fetchers: HashMap::new(),
        }
    }

    /// Download `pointer`, with the treeish of the request that needs it,
    /// if Git sent one.
    pub fn fetch(&mut self, pointer: &Pointer, treeish: Option<&str>) -> Result<(), FetchError> {
        self.detect_remote(treeish);
        let remote = self.remote.clone();
        let err = match self.fetcher(remote)?.fetch(pointer) {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if !self.search_all {
            return Err(err);
        }
        trace("git: smudge: default remote failed. searching alternate remotes");
        let remotes = self.repo.remotes().unwrap_or_default().to_vec();
        let mut last = err;
        for remote in remotes {
            match self.fetcher(Some(remote.clone()))?.fetch(pointer) {
                Ok(()) => {
                    // Keep using it, so later objects don't search again.
                    self.remote = Some(remote);
                    return Ok(());
                }
                Err(e) => {
                    trace(&format!("git: download: remote failed {remote} {e}"));
                    last = e;
                }
            }
        }
        Err(last)
    }

    /// Download the objects of delayed smudge requests, in one transfer
    /// from the remote in use.
    ///
    /// Failures are left for [`fetch`](Self::fetch), which filter-process
    /// calls for each object still missing, and which searches the other
    /// remotes with `lfs.remote.searchall`.
    pub fn fetch_delayed(&mut self, objects: &[DelayedObject]) {
        self.detect_remote(objects.first().and_then(|o| o.treeish.as_deref()));
        let fetcher = match self.fetcher(self.remote.clone()) {
            Ok(fetcher) => fetcher,
            Err(e) => {
                trace(&format!("filter-process: delayed download: {e}"));
                return;
            }
        };
        let mut names: HashMap<String, &std::path::Path> = HashMap::new();
        let mut specs = Vec::new();
        for object in objects {
            let oid = object.pointer.oid.to_string();
            if let std::collections::hash_map::Entry::Vacant(entry) = names.entry(oid) {
                specs.push(ObjectSpec::new(entry.key().clone(), object.pointer.size));
                entry.insert(object.pathname.as_path());
            }
        }
        fetcher.set_progress_names(&names);
        if let Err(e) = fetcher.download_many(specs) {
            trace(&format!("filter-process: delayed download: {e}"));
        }
    }

    /// On the first request, with `lfs.remote.autodetect`, use the remote
    /// that `treeish` came from.
    fn detect_remote(&mut self, treeish: Option<&str>) {
        if self.autodetect && !self.detected {
            self.detected = true;
            if let Some(remote) = first_remote_for_treeish(&self.repo, treeish.unwrap_or("HEAD")) {
                self.remote = Some(remote);
            }
        }
    }

    /// Download `pointer` with no request metadata, as `git lfs smudge`
    /// and the other callers do.
    pub fn fetch_plain(&mut self, pointer: &Pointer) -> Result<(), FetchError> {
        self.fetch(pointer, None)
    }

    /// Write `lfs.<url>.access` for each remote used, like
    /// [`LfsFetcher::persist_access_mode`].
    pub fn persist_access_mode(&self) {
        for fetcher in self.fetchers.values() {
            fetcher.persist_access_mode();
        }
    }

    fn fetcher(&mut self, remote: Option<String>) -> Result<&LfsFetcher, FetchError> {
        if !self.fetchers.contains_key(&remote) {
            let fetcher = LfsFetcher::from_repo_with_remote(
                &self.repo,
                &self.store,
                remote.as_deref(),
                Operation::Download,
            )
            .map_err(|e| -> FetchError { e.to_string().into() })?;
            self.fetchers.insert(remote.clone(), fetcher);
        }
        Ok(&self.fetchers[&remote])
    }
}

impl Fetch for SmudgeFetcher {
    fn fetch(&mut self, pointer: &Pointer, request: &SmudgeRequest) -> Result<(), FetchError> {
        SmudgeFetcher::fetch(self, pointer, request.treeish)
    }

    fn fetch_delayed(&mut self, objects: &[DelayedObject]) {
        SmudgeFetcher::fetch_delayed(self, objects);
    }

    /// Print the error in the CLI's shape, marked as ours among Git's
    /// output.
    fn report(&mut self, error: &RequestError) {
        eprint!("git-lfs: {}", crate::error::render(error));
    }
}

/// The remote of the first remote-tracking branch containing `treeish`,
/// like upstream's `FirstRemoteForTreeish`.
///
/// The remote is the part of the branch name before the first slash, so
/// nothing is returned when a remote's name has a slash.
fn first_remote_for_treeish(repo: &git_lfs_git::Repo, treeish: &str) -> Option<String> {
    trace(&format!("git: treeish: {treeish:?}"));
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.cwd())
        .args(["branch", "-r", "--contains", treeish])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let listing = String::from_utf8_lossy(&out.stdout).into_owned();
    let branch = listing.lines().map(str::trim).find(|l| !l.is_empty())?;
    let (remote, _) = branch.split_once('/')?;
    let remotes = repo.remotes().unwrap_or_default();
    if remotes.iter().any(|r| r.contains('/')) {
        trace(&format!(
            "git: ref remote: cannot determine remote for ref {branch} since a remote name contains a slash"
        ));
        return None;
    }
    trace(&format!("git: working remote {remote}"));
    Some(remote.to_owned())
}

fn trace(message: &str) {
    log::trace!("{message}");
}

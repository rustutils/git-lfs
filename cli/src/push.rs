//! `git lfs push`: upload LFS objects to a remote.
//!
//! The arguments after the remote are refs, or OIDs with `--object-id`.
//! For refs, the objects uploaded are those in commits reachable from
//! the refs but not from any `refs/remotes/<remote>/` ref. `--all`
//! without refs uses all local branches and tags. With `--stdin`, the
//! arguments are read from stdin instead.
//!
//! [`upload_in_range`] does the work for both this command and
//! `pre-push`. Objects the server already has come back from the batch
//! without actions and aren't sent again.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use git_lfs_api::ObjectSpec;
use git_lfs_pointer::Oid;
use git_lfs_transfer::Report;

use crate::{LfsFetcher, ref_args};

#[derive(Debug, thiserror::Error)]
pub enum PushCommandError {
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("git for-each-ref failed: {0}")]
    ForEachRef(String),
    #[error("upload failed: {0}")]
    Fetch(#[source] git_lfs_filter::FetchError),
    /// An error whose message is shown as is.
    #[error("{0}")]
    Usage(String),
    /// No refs or object IDs were given. Printed on stdout, with exit
    /// code 1, like upstream.
    #[error("{0}")]
    MissingArgument(&'static str),
}

/// The result of a push.
///
/// `aborted` is set when the push failed after its own error output:
/// lock verification stopped it, an object is missing locally and on the
/// server, an object is corrupt, or an upload failed. Callers exit with
/// code 2 then, like upstream.
#[derive(Debug, Default)]
pub struct PushOutcome {
    pub report: Report,
    pub aborted: bool,
}

/// Arguments for [`push`].
pub struct PushOptions<'a> {
    pub args: &'a [OsString],
    /// The non-empty lines of stdin, read when `stdin` is set.
    pub stdin_lines: &'a [OsString],
    pub dry_run: bool,
    pub all: bool,
    pub stdin: bool,
    pub object_id: bool,
}

/// Run `git lfs push`.
pub fn push(
    repo: &git_lfs_git::Repo,
    remote: &str,
    opts: &PushOptions<'_>,
) -> Result<PushOutcome, PushCommandError> {
    if !is_remote_or_url(repo, remote) {
        return Err(PushCommandError::Usage(format!(
            "Invalid remote name: {remote:?}"
        )));
    }

    // With `--stdin`, nothing may follow the remote. Upstream stops
    // here too, whatever its message says.
    if opts.stdin && !opts.args.is_empty() {
        return Err(PushCommandError::Usage(
            "Further command line arguments are ignored with --stdin".into(),
        ));
    }
    let effective_args = if opts.stdin {
        opts.stdin_lines
    } else {
        opts.args
    };

    if opts.object_id {
        let oids: Vec<String> = effective_args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        return push_by_oid(repo, remote, &oids, opts);
    }

    if opts.all {
        let walk_refs = if effective_args.is_empty() {
            all_local_refs(repo.cwd())?
        } else {
            effective_args.to_vec()
        };
        let updates = ref_updates(repo, remote, &walk_refs)?;
        let excludes_owned = remote_tracking_refs(repo.cwd(), remote)?;
        let excludes: Vec<&str> = excludes_owned.iter().map(String::as_str).collect();
        return upload_in_range(repo, remote, &updates, &excludes, opts.dry_run);
    }

    if effective_args.is_empty() {
        return Err(PushCommandError::MissingArgument(
            "At least one ref must be supplied without --all",
        ));
    }

    // Check refs first so a typo gets `Invalid ref argument` instead of
    // an error from `git rev-list`.
    for r in effective_args {
        if !is_resolvable_ref(repo.cwd(), &ref_args::rev(repo.cwd(), r)) {
            return Err(PushCommandError::Usage(format!(
                "Invalid ref argument: {}",
                r.to_string_lossy()
            )));
        }
    }

    let updates = ref_updates(repo, remote, effective_args)?;
    let excludes_owned = remote_tracking_refs(repo.cwd(), remote)?;
    let excludes: Vec<&str> = excludes_owned.iter().map(String::as_str).collect();
    upload_in_range(repo, remote, &updates, &excludes, opts.dry_run)
}

/// The updates for pushing `refs` to `remote`.
///
/// A branch updates the ref that `push.default` picks, and a tag the tag
/// of the same name. Anything else, such as a commit ID, is sent as
/// given, as upstream does.
fn ref_updates(
    repo: &git_lfs_git::Repo,
    remote: &str,
    refs: &[OsString],
) -> Result<Vec<RefUpdate>, git_lfs_git::Error> {
    let mut updates = Vec::with_capacity(refs.len());
    for name in refs {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(repo.cwd())
            .args(["rev-parse", "--symbolic-full-name"])
            .arg(name)
            .arg("--");
        let out = command
            .output()
            .map_err(|e| git_lfs_git::Error::LookUpRef {
                name: name.to_string_lossy().into_owned(),
                source: git_lfs_git::CommandError::spawn(&command, e),
            })?;
        let full = String::from_utf8_lossy(&out.stdout);
        let full = full.lines().next().unwrap_or_default();
        let remote_ref = match full.strip_prefix("refs/heads/") {
            Some(branch) => git_lfs_git::refs::push_refspec_for(repo, Some(remote), branch)?,
            None if full.starts_with("refs/tags/") => full.to_owned(),
            None => name.to_string_lossy().into_owned(),
        };
        updates.push(RefUpdate {
            local: ref_args::rev(repo.cwd(), name),
            remote_ref: Some(remote_ref),
        });
    }
    Ok(updates)
}

/// Upload the objects named by `oids` from the local store.
///
/// Locks aren't verified, since there are no paths to check, like
/// upstream.
fn push_by_oid(
    repo: &git_lfs_git::Repo,
    remote: &str,
    oids: &[String],
    opts: &PushOptions<'_>,
) -> Result<PushOutcome, PushCommandError> {
    // Empty stdin is allowed, like upstream, to make scripting easier.
    if oids.is_empty() {
        if opts.stdin {
            return Ok(PushOutcome::default());
        }
        return Err(PushCommandError::MissingArgument(
            "At least one object ID must be supplied with --object-id",
        ));
    }

    let store = crate::open_store_with_alternates(repo)?;
    let mut to_upload: Vec<ObjectSpec> = Vec::with_capacity(oids.len());
    for raw in oids {
        let oid = parse_oid(raw)?;
        // This also links the object in from an alternate that has it.
        store.contains(oid);
        let path = store.object_path(oid);
        let size = std::fs::metadata(&path).map(|m| m.len()).map_err(|_| {
            PushCommandError::Usage(format!("object {oid} not found in local LFS store"))
        })?;
        to_upload.push(ObjectSpec::new(oid.to_string(), size));
    }

    if opts.dry_run {
        // There's no path, but t-push.sh checks for `push <oid> =>`.
        for spec in &to_upload {
            println!("push {} => ", spec.oid);
        }
        return Ok(PushOutcome::default());
    }

    let fetcher = LfsFetcher::from_repo_with_remote(
        repo,
        &store,
        Some(remote),
        git_lfs_git::endpoint::Operation::Upload,
    )?;

    let total = to_upload.len();
    let total_bytes: u64 = to_upload.iter().map(|s| s.size).sum();
    let succeeded_bytes_lookup: HashMap<String, u64> =
        to_upload.iter().map(|s| (s.oid.clone(), s.size)).collect();

    // When the whole upload fails, as when the batch request does, the
    // progress line is still printed, like upstream's meter.
    let uploaded = fetcher.upload_many(to_upload);
    fetcher.persist_access_mode();
    let done = match &uploaded {
        Ok(report) => &report.succeeded[..],
        Err(e) => uploaded_before(e),
    };

    let succeeded = done.len();
    let succeeded_bytes: u64 = done
        .iter()
        .filter_map(|oid| succeeded_bytes_lookup.get(oid).copied())
        .sum();
    let percent = if total_bytes == 0 {
        100
    } else {
        ((succeeded_bytes as u128 * 100) / total_bytes as u128) as u32
    };
    println!(
        "Uploading LFS objects: {percent:>3}% ({succeeded}/{total}), {}",
        crate::humanize::format_bytes(succeeded_bytes),
    );
    let report = uploaded.map_err(PushCommandError::Fetch)?;
    for (oid, err) in &report.failed {
        eprint!("[{oid}] {}", crate::error::trace(err));
    }
    Ok(PushOutcome {
        report,
        aborted: false,
    })
}

/// The objects an upload that failed had uploaded, as when a later batch
/// request failed.
fn uploaded_before(e: &git_lfs_filter::FetchError) -> &[String] {
    match e.downcast_ref::<git_lfs_transfer::TransferError>() {
        Some(git_lfs_transfer::TransferError::Partial { report, .. }) => &report.succeeded,
        _ => &[],
    }
}

/// Parse an OID argument, with the error messages t-push.sh checks.
fn parse_oid(raw: &str) -> Result<Oid, PushCommandError> {
    if raw.len() < 64 {
        return Err(PushCommandError::Usage(format!(
            "too short object ID: {raw:?}"
        )));
    }
    raw.parse::<Oid>()
        .map_err(|_| PushCommandError::Usage(format!("invalid object ID: {raw:?}")))
}

/// Whether `name` is a configured remote, looks like a URL, or has an LFS
/// endpoint.
///
/// The last case lets a repository without remotes push to `lfs.url`.
fn is_remote_or_url(repo: &git_lfs_git::Repo, name: &str) -> bool {
    if name.contains("://") || name.starts_with("git@") || std::path::Path::new(name).is_absolute()
    {
        return true;
    }
    let key = format!("remote.{name}.url");
    if repo.config().get(&key).is_some() {
        return true;
    }
    git_lfs_git::endpoint::endpoint_for_remote(repo, Some(name)).is_ok()
}

/// Whether `r` resolves to a commit.
fn is_resolvable_ref(cwd: &Path, r: &str) -> bool {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ])
        .output();
    matches!(out, Ok(o) if o.status.success())
}

/// Every local branch and tag, as full ref names.
fn all_local_refs(cwd: &Path) -> Result<Vec<OsString>, PushCommandError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/",
            "refs/tags/",
        ])
        .output()?;
    if !out.status.success() {
        return Err(PushCommandError::ForEachRef(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(ref_args::lines(&out.stdout))
}

/// A ref being pushed.
pub(crate) struct RefUpdate {
    /// What to scan from: a ref name or a commit ID.
    pub local: String,
    /// The ref it updates on the remote, which the batch and lock requests
    /// name. `None` sends the current branch's.
    pub remote_ref: Option<String>,
}

/// The objects to send with one ref's batch requests.
struct RefObjects {
    remote_ref: Option<String>,
    to_upload: Vec<ObjectSpec>,
    missing: Vec<(ObjectSpec, Option<PathBuf>)>,
}

/// Upload the objects in commits reachable from `updates` but not from
/// `excludes`.
///
/// Each ref is uploaded on its own, with its own name in the batch and
/// lock requests, like upstream. An object goes with the first ref that
/// reaches it. Locks are verified first. Objects missing locally are
/// checked against the server, and fail the push unless the server has
/// them or `lfs.allowincompletepush` is set. Corrupt local objects always
/// fail it, after the others are uploaded. With `dry_run`, only print
/// what would be uploaded.
pub(crate) fn upload_in_range(
    repo: &git_lfs_git::Repo,
    remote: &str,
    updates: &[RefUpdate],
    excludes: &[&str],
    dry_run: bool,
) -> Result<PushOutcome, PushCommandError> {
    upload_in_range_with_args(repo, remote, updates, excludes, &[], dry_run)
}

/// Like [`upload_in_range`], with extra arguments for `git rev-list`.
///
/// `pre-push` passes `--not --remotes=<name>` here. Those arguments only
/// narrow the scan for lock verification: objects they exclude are still
/// checked against the server and uploaded if it's missing them, in case
/// a remote-tracking ref is stale.
pub(crate) fn upload_in_range_with_args(
    repo: &git_lfs_git::Repo,
    remote: &str,
    updates: &[RefUpdate],
    excludes: &[&str],
    extra_rev_list_args: &[&str],
    dry_run: bool,
) -> Result<PushOutcome, PushCommandError> {
    let store = crate::open_store_with_alternates(repo)?;

    // A remote-tracking ref may claim objects the server no longer has,
    // so each ref is scanned again without the extra arguments.
    let mut passes: Vec<&[&str]> = vec![extra_rev_list_args];
    if !extra_rev_list_args.is_empty() {
        passes.push(&[]);
    }

    // An object with the wrong size locally is corrupt, and isn't
    // checked against the server.
    let mut groups: Vec<RefObjects> = Vec::with_capacity(updates.len());
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut paths: HashMap<String, PathBuf> = HashMap::new();
    let mut corrupt: Vec<(ObjectSpec, Option<PathBuf>)> = Vec::new();
    for update in updates {
        let mut group = RefObjects {
            remote_ref: update.remote_ref.clone(),
            to_upload: Vec::new(),
            missing: Vec::new(),
        };
        for args in &passes {
            let pointers = git_lfs_git::scanner::scan_pointers_with_args(
                repo.cwd(),
                &[update.local.as_str()],
                excludes,
                args,
            )?;
            for entry in pointers {
                // An empty file is its own pointer and has no object to
                // upload.
                if entry.size == 0 || !seen.insert(entry.oid) {
                    continue;
                }
                let oid_str = entry.oid.to_string();
                if let Some(p) = entry.path.clone() {
                    paths.entry(oid_str.clone()).or_insert(p);
                }
                let spec = ObjectSpec::new(oid_str, entry.size);
                if store.contains_with_size(entry.oid, entry.size) {
                    group.to_upload.push(spec);
                } else if store.contains(entry.oid) {
                    corrupt.push((spec, entry.path));
                } else {
                    group.missing.push((spec, entry.path));
                }
            }
        }
        groups.push(group);
    }

    if dry_run {
        // List missing and corrupt objects too, like upstream.
        let to_upload = groups.iter().flat_map(|g| &g.to_upload);
        let missing = groups.iter().flat_map(|g| g.missing.iter().map(|(s, _)| s));
        let corrupt = corrupt.iter().map(|(s, _)| s);
        for spec in to_upload.chain(missing).chain(corrupt) {
            if let Some(p) = paths.get(&spec.oid) {
                println!("push {} => {}", spec.oid, p.display());
            }
        }
        return Ok(PushOutcome::default());
    }

    let mut fetcher = LfsFetcher::from_repo_with_remote(
        repo,
        &store,
        Some(remote),
        git_lfs_git::endpoint::Operation::Upload,
    )?;
    let current = git_lfs_git::refs::push_refspec(repo, Some(remote))?;
    let ref_of = |group: &RefObjects| group.remote_ref.clone().or_else(|| current.clone());

    // Verify locks before any batch request. Their locks block the push
    // for every path changed in the range, not only LFS files, since a
    // file can be lockable without being in LFS.
    let endpoint = git_lfs_git::endpoint::resolve_endpoint_for(
        repo,
        Some(remote),
        git_lfs_git::endpoint::Operation::Upload,
    )
    .map_err(|e| std::io::Error::other(e.to_string()))?
    .url;
    let includes: Vec<&str> = updates.iter().map(|u| u.local.as_str()).collect();
    let changed_paths =
        changed_paths_in_range(repo.cwd(), &includes, excludes, extra_rev_list_args)?;
    let mut ours: Vec<git_lfs_api::Lock> = Vec::new();
    let mut theirs: Vec<git_lfs_api::Lock> = Vec::new();
    let mut verified: HashSet<Option<String>> = HashSet::new();
    for group in &groups {
        let remote_ref = ref_of(group);
        if !verified.insert(remote_ref.clone()) {
            continue;
        }
        fetcher = fetcher.with_refspec(remote_ref);
        match fetcher.preflight_verify_locks(Some(remote), remote, &endpoint)? {
            crate::locks_verify::Outcome::Aborted => {
                return Ok(PushOutcome {
                    report: Report::default(),
                    aborted: true,
                });
            }
            crate::locks_verify::Outcome::Skipped => break,
            crate::locks_verify::Outcome::Verified { ours: o, theirs: t } => {
                for lock in o {
                    if !ours.iter().any(|l| l.id == lock.id) {
                        ours.push(lock);
                    }
                }
                for lock in t {
                    if !theirs.iter().any(|l| l.id == lock.id) {
                        theirs.push(lock);
                    }
                }
            }
        }
    }
    let ours_pushed: Vec<&str> = ours
        .iter()
        .map(|l| l.path.as_str())
        .filter(|op| changed_paths.iter().any(|p| p == op))
        .collect();
    if !ours_pushed.is_empty() {
        eprintln!(
            "Consider unlocking your own locked files: \
             (`git lfs unlock <path>`)"
        );
        for op in &ours_pushed {
            eprintln!("* {op}");
        }
    }
    let theirs_blockers: Vec<&git_lfs_api::Lock> = theirs
        .iter()
        .filter(|l| changed_paths.iter().any(|p| p == &l.path))
        .collect();
    if !theirs_blockers.is_empty() {
        eprintln!("Unable to push locked files:");
        for l in &theirs_blockers {
            let owner = l
                .owner
                .as_ref()
                .map(|o| o.name.as_str())
                .unwrap_or("unknown user");
            eprintln!("* {} - {}", l.path, owner);
        }
        eprintln!("Cannot update locked files.");
        return Ok(PushOutcome {
            report: Report::default(),
            aborted: true,
        });
    }

    // Objects missing locally that the server already has count as
    // uploaded in the progress line.
    let mut truly_missing: Vec<(ObjectSpec, Option<PathBuf>)> = Vec::new();
    let mut already_on_server: Vec<ObjectSpec> = Vec::new();
    for group in &mut groups {
        if group.missing.is_empty() {
            continue;
        }
        fetcher = fetcher.with_refspec(ref_of(group));
        let server_has = fetcher
            .check_server_has(group.missing.iter().map(|(s, _)| s.clone()).collect())
            .map_err(PushCommandError::Fetch)?;
        for (spec, path) in std::mem::take(&mut group.missing) {
            if server_has.contains(&spec.oid) {
                already_on_server.push(spec);
            } else {
                truly_missing.push((spec, path));
            }
        }
    }

    if !truly_missing.is_empty() {
        let allow = allow_incomplete_push(repo.config());
        if !allow {
            for (spec, _) in &truly_missing {
                eprintln!(
                    "tq: stopping batched queue, object \"{}\" missing locally and on remote",
                    spec.oid,
                );
            }
            eprintln!("LFS upload failed:");
            for (spec, path) in &truly_missing {
                let path_str = path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                eprintln!("  (missing) {path_str} ({})", spec.oid);
            }
            return Ok(PushOutcome {
                report: Report::default(),
                aborted: true,
            });
        } else {
            eprintln!("LFS upload missing objects");
            for (spec, path) in &truly_missing {
                let path_str = path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                eprintln!("  (missing) {path_str} ({})", spec.oid);
            }
        }
    }

    let to_upload_count: usize = groups.iter().map(|g| g.to_upload.len()).sum();
    if to_upload_count == 0 && already_on_server.is_empty() {
        if !corrupt.is_empty() {
            eprintln!("LFS upload failed:");
            for (spec, path) in &corrupt {
                let path_str = path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                eprintln!("  (corrupt) {path_str} ({})", spec.oid);
            }
            return Ok(PushOutcome {
                report: Report::default(),
                aborted: true,
            });
        }
        return Ok(PushOutcome::default());
    }

    let total = to_upload_count + already_on_server.len();
    let already_on_server_bytes: u64 = already_on_server.iter().map(|s| s.size).sum();
    let to_upload_bytes: u64 = groups
        .iter()
        .flat_map(|g| &g.to_upload)
        .map(|s| s.size)
        .sum();
    let total_bytes = to_upload_bytes + already_on_server_bytes;
    let succeeded_bytes_lookup: HashMap<String, u64> = groups
        .iter()
        .flat_map(|g| &g.to_upload)
        .map(|s| (s.oid.clone(), s.size))
        .collect();

    // A ref whose upload fails doesn't stop the others, like upstream.
    // When one does fail, as when its batch request does, the progress
    // line is still printed, like upstream's meter.
    let mut report = Report::default();
    let mut upload_error = None;
    if to_upload_count > 0 {
        fetcher.set_progress_names(&paths);
        crate::fetch::print_starting_progress(repo.config(), "Uploading", total);
        for group in groups {
            if group.to_upload.is_empty() {
                continue;
            }
            fetcher = fetcher.with_refspec(ref_of(&group));
            match fetcher.upload_many(group.to_upload) {
                Ok(r) => {
                    report.succeeded.extend(r.succeeded);
                    report.failed.extend(r.failed);
                }
                Err(e) => {
                    report.succeeded.extend(uploaded_before(&e).iter().cloned());
                    upload_error.get_or_insert(e);
                }
            }
        }
        fetcher.persist_access_mode();
    }

    let succeeded = report.succeeded.len() + already_on_server.len();
    let succeeded_bytes: u64 = report
        .succeeded
        .iter()
        .filter_map(|oid| succeeded_bytes_lookup.get(oid).copied())
        .sum::<u64>()
        + already_on_server_bytes;
    let percent = if total_bytes == 0 {
        100
    } else {
        ((succeeded_bytes as u128 * 100) / total_bytes as u128) as u32
    };
    println!(
        "Uploading LFS objects: {percent:>3}% ({succeeded}/{total}), {}",
        crate::humanize::format_bytes(succeeded_bytes),
    );
    if let Some(e) = upload_error {
        return Err(PushCommandError::Fetch(e));
    }

    for (oid, err) in &report.failed {
        eprint!("[{oid}] {}", crate::error::trace(err));
    }

    // Corrupt objects fail the push even with `lfs.allowincompletepush`.
    // They're reported after the upload because t-push.sh expects the
    // healthy objects on the server, like upstream.
    let aborted = !corrupt.is_empty() || !report.failed.is_empty();
    if !corrupt.is_empty() {
        eprintln!("LFS upload failed:");
        for (spec, path) in &corrupt {
            let path_str = path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            eprintln!("  (corrupt) {path_str} ({})", spec.oid);
        }
    }

    Ok(PushOutcome { report, aborted })
}

/// Every path changed by a commit reachable from `includes` but not from
/// `excludes` or `extra_rev_list_args`.
fn changed_paths_in_range(
    cwd: &Path,
    includes: &[&str],
    excludes: &[&str],
    extra_rev_list_args: &[&str],
) -> Result<Vec<String>, PushCommandError> {
    if includes.is_empty() {
        return Ok(Vec::new());
    }
    let mut args: Vec<&str> = vec!["log", "-z", "--pretty=format:", "--name-only"];
    args.extend(includes.iter().copied());
    if !excludes.is_empty() {
        args.push("--not");
        args.extend(excludes.iter().copied());
    }
    args.extend(extra_rev_list_args.iter().copied());
    // So a file named like a ref isn't taken as a path.
    args.push("--");
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(&args)
        .output()
        .map_err(PushCommandError::Io)?;
    if !out.status.success() {
        return Err(PushCommandError::Usage(format!(
            "git log failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for raw in out.stdout.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(raw);
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            seen.insert(trimmed.to_owned());
        }
    }
    Ok(seen.into_iter().collect())
}

/// Whether `lfs.allowincompletepush` is true.
fn allow_incomplete_push(config: &git_lfs_git::Config) -> bool {
    config.bool("lfs.allowincompletepush", false)
}

/// Every ref under `refs/remotes/<remote>/`, as full ref names, or as
/// [`ref_args::rev`] gives those that aren't UTF-8.
pub(crate) fn remote_tracking_refs(
    cwd: &Path,
    remote: &str,
) -> Result<Vec<String>, PushCommandError> {
    let pattern = format!("refs/remotes/{remote}/");
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["for-each-ref", "--format=%(refname)", &pattern])
        .output()?;
    if !out.status.success() {
        return Err(PushCommandError::ForEachRef(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(ref_args::lines(&out.stdout)
        .iter()
        .map(|r| ref_args::rev(cwd, r))
        .collect())
}

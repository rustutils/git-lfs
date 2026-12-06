//! `git lfs fetch`: download the LFS objects for some refs into the local
//! store.
//!
//! The first argument is a remote if it names one or looks like a URL, and
//! the rest are refs. Which objects are wanted depends on the arguments:
//!
//! - Refs: the objects in each ref's tree.
//! - `--all`: every object in the history of the given refs, or of all
//!   local branches, tags, and remote-tracking refs.
//! - Neither: the objects in the index.
//!
//! `--recent` or `lfs.fetchrecentalways` adds recent refs and recent
//! history (see [`recent_walk`]). Then the include and exclude patterns
//! drop objects by path, and objects already in the store are dropped
//! unless `--refetch` is given.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use git_lfs_api::ObjectSpec;
use git_lfs_git::attr::PathPatterns;
use git_lfs_git::scanner::{PointerEntry, scan_pointers};
use git_lfs_store::Store;
use git_lfs_transfer::Report;
use serde::Serialize;

use crate::LfsFetcher;

#[derive(Debug, thiserror::Error)]
pub enum FetchCommandError {
    #[error(transparent)]
    Fetcher(#[from] crate::fetcher::FetcherError),
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("could not serialize JSON: {0}")]
    Json(#[source] serde_json::Error),
    #[error("fetch failed: {0}")]
    Fetch(#[source] git_lfs_filter::FetchError),
    /// An error whose message is shown as is.
    #[error("{0}")]
    Usage(String),
    /// Run outside any repository.
    #[error("Not in a Git repository.")]
    NotInRepo,
    /// `--prune` failed.
    #[error(transparent)]
    Prune(Box<crate::prune::PruneError>),
}

/// Arguments for [`fetch`].
pub struct FetchOptions<'a> {
    pub args: &'a [OsString],
    pub stdin_lines: &'a [OsString],
    pub dry_run: bool,
    pub json: bool,
    pub all: bool,
    pub refetch: bool,
    pub stdin: bool,
    pub prune: bool,
    /// `--recent`, which `lfs.fetchrecentalways` also turns on.
    pub recent: bool,
    /// Values of `--include`, each a comma-separated pattern list.
    ///
    /// When empty, `lfs.fetchinclude` applies. A single empty value turns
    /// off the config value.
    pub include: &'a [String],
    /// Values of `--exclude`, used like `include` with `lfs.fetchexclude`.
    pub exclude: &'a [String],
    /// Print `Fetching reference <ref>` on stderr for each ref, as `git
    /// lfs fetch` does and `git lfs pull` doesn't.
    pub announce_refs: bool,
}

/// The result of [`fetch`].
#[derive(Debug, Default)]
pub struct FetchOutcome {
    pub report: Report,
    /// The download endpoint's URL, for upstream's failure message.
    pub endpoint: String,
}

/// Run `git lfs fetch`.
pub fn fetch(
    repo: &git_lfs_git::Repo,
    opts: &FetchOptions<'_>,
) -> Result<FetchOutcome, FetchCommandError> {
    // The dispatcher prints this on stdout and exits 128, like upstream.
    // `--git-dir` also succeeds in a bare repository and when
    // `GIT_WORK_TREE` points away from the current directory.
    if !repo.exists() {
        return Err(FetchCommandError::NotInRepo);
    }

    // With `--stdin`, the refs come from stdin, and the only argument
    // allowed is the remote. Upstream stops here too, whatever its
    // message says.
    if opts.stdin && opts.args.len() > 1 {
        return Err(FetchCommandError::Usage(
            "Further command line arguments are ignored with --stdin".into(),
        ));
    }
    let effective_args = if opts.stdin {
        opts.stdin_lines
    } else {
        opts.args
    };

    // A lone argument that is neither a remote nor a ref is reported as
    // an invalid remote, which t-fetch.sh checks.
    let revs = |refs: &[OsString]| -> Vec<String> {
        refs.iter()
            .map(|r| crate::ref_args::rev(repo.cwd(), r))
            .collect()
    };
    let is_remote = |arg: &OsString| is_remote_or_url(repo.config(), &arg.to_string_lossy());
    let (remote, ref_args): (Option<String>, Vec<String>) = if opts.stdin {
        let remote = opts
            .args
            .first()
            .filter(|s| is_remote(s))
            .map(|s| s.to_string_lossy().into_owned());
        (remote, revs(effective_args))
    } else {
        match effective_args.split_first() {
            Some((first, rest)) if is_remote(first) => {
                (Some(first.to_string_lossy().into_owned()), revs(rest))
            }
            Some((first, []))
                if !is_resolvable_ref(repo.cwd(), &crate::ref_args::rev(repo.cwd(), first)) =>
            {
                return Err(FetchCommandError::Usage(format!(
                    "Invalid remote name: {:?}",
                    first.to_string_lossy()
                )));
            }
            _ => (None, revs(effective_args)),
        }
    };

    // Check refs first so a typo gets upstream's `Invalid ref argument`
    // message, which t-fetch.sh checks.
    for r in &ref_args {
        if !is_resolvable_ref(repo.cwd(), r) {
            return Err(FetchCommandError::Usage(format!(
                "Invalid ref argument: {r}"
            )));
        }
    }

    // Upstream refuses these combinations, in this order.
    if opts.json && opts.prune {
        return Err(FetchCommandError::Usage(
            "Cannot combine --json with --prune".into(),
        ));
    }
    if opts.all && opts.recent {
        return Err(FetchCommandError::Usage(
            "Cannot combine --all with --recent".into(),
        ));
    }
    if opts.all && (!opts.include.is_empty() || !opts.exclude.is_empty()) {
        return Err(FetchCommandError::Usage(
            "Cannot combine --all with --include or --exclude".into(),
        ));
    }

    if opts.all {
        let set = |key| repo.config().get(key).is_some_and(|v| !v.is_empty());
        if set("lfs.fetchinclude") || set("lfs.fetchexclude") {
            eprintln!("Ignoring global include / exclude paths to fulfil --all");
        }
    }
    if opts.announce_refs && !opts.all {
        let head = ["HEAD".to_owned()];
        let names = if ref_args.is_empty() {
            &head[..]
        } else {
            &ref_args[..]
        };
        for name in names {
            if let Some(full) = full_ref_name(repo.cwd(), name) {
                eprintln!("Fetching reference {full}");
            }
        }
    }

    let store = crate::open_store_with_alternates(repo)?;

    let refs_given = !ref_args.is_empty();
    let walk_refs: Vec<String> = if !ref_args.is_empty() {
        ref_args
    } else if opts.all {
        all_local_refs(repo.cwd())?
    } else {
        Vec::new()
    };
    let ref_strs: Vec<&str> = walk_refs.iter().map(String::as_str).collect();

    let mut pointers = if walk_refs.is_empty() {
        // Like upstream with Git 2.42 and later, which reads the index:
        // this respects sparse checkout and avoids walking history in a
        // partial clone.
        git_lfs_git::scanner::scan_index_lfs(repo)?
    } else if opts.all {
        // Upstream prints the count on stdout, where it would spoil the
        // JSON.
        let pointers = if opts.json {
            scan_pointers(repo.cwd(), &ref_strs, &[])?
        } else {
            scan_counting(repo, &ref_strs)?
        };
        if opts.announce_refs && !refs_given {
            eprintln!("Fetching all references...");
        }
        pointers
    } else {
        // Like upstream's `fetchRef`, only each ref's tree. Merge the
        // paths of an object found in several refs, keeping the order objects
        // were first found in so the output is the same on every run.
        use std::collections::HashMap;
        let mut entries: Vec<PointerEntry> = Vec::new();
        let mut index: HashMap<git_lfs_pointer::Oid, usize> = HashMap::new();
        for r in &walk_refs {
            for e in git_lfs_git::scanner::scan_tree(repo.cwd(), r)? {
                match index.get(&e.oid) {
                    Some(&i) => {
                        let existing = &mut entries[i];
                        for p in &e.paths {
                            if !existing.paths.contains(p) {
                                existing.paths.push(p.clone());
                            }
                        }
                    }
                    None => {
                        index.insert(e.oid, entries.len());
                        entries.push(e);
                    }
                }
            }
        }
        entries
    };

    // `--all` already walks the whole history.
    let fp_cfg = git_lfs_git::fetch_prune::FetchPruneConfig::from_config(repo.config());
    let want_recent = (opts.recent || fp_cfg.fetch_recent_always) && !opts.all;
    if want_recent {
        // Without refs, start from HEAD like upstream.
        let anchors: Vec<String> = if walk_refs.is_empty() {
            vec!["HEAD".to_owned()]
        } else {
            walk_refs.clone()
        };
        recent_walk(
            repo,
            &fp_cfg,
            remote.as_deref(),
            &anchors,
            &mut pointers,
            opts.announce_refs,
        )?;
    }

    // `--all` means every object, so it leaves the configured paths out.
    let (include_set, exclude_set) = if opts.all {
        (None, None)
    } else {
        (
            build_pattern_set(repo.config(), opts.include, "lfs.fetchinclude")?,
            build_pattern_set(repo.config(), opts.exclude, "lfs.fetchexclude")?,
        )
    };
    let filtered: Vec<PointerEntry> = pointers
        .into_iter()
        .filter(|p| paths_pass_filter(&p.paths, &include_set, &exclude_set))
        .collect();

    let mut to_fetch: Vec<ObjectSpec> = Vec::new();
    let mut paths: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    for p in &filtered {
        let oid_str = p.oid.to_string();
        if let Some(path) = p.path.clone() {
            paths.entry(oid_str.clone()).or_insert(path);
        }
        // Empty files have no object to download, refetch or not.
        if p.size == 0 || (!opts.refetch && store.contains_with_size(p.oid, p.size)) {
            continue;
        }
        to_fetch.push(ObjectSpec::new(oid_str, p.size));
    }

    if to_fetch.is_empty() {
        if opts.json {
            print_json_transfers(&store, &[], &paths, None)?;
        }
        prune_after_fetch(repo, opts)?;
        return Ok(FetchOutcome::default());
    }

    if opts.dry_run {
        let outcome = if opts.json {
            run_dry_run_with_json(repo, remote.as_deref(), to_fetch, paths, &store)?
        } else {
            for spec in &to_fetch {
                if let Some(p) = paths.get(&spec.oid) {
                    println!("fetch {} => {}", spec.oid, p.display());
                }
            }
            FetchOutcome::default()
        };
        prune_after_fetch(repo, opts)?;
        return Ok(outcome);
    }

    // Create an object directory before contacting the server, so a
    // read-only `.git/lfs/objects` gives this message, which t-fetch.sh
    // checks, instead of a later transfer error.
    if let Some(spec) = to_fetch.first()
        && let Ok(oid) = spec.oid.parse::<git_lfs_pointer::Oid>()
    {
        let dir = store.object_path(oid);
        if let Some(parent) = dir.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            return Err(FetchCommandError::Usage(format!(
                "error trying to create local storage directory in {:?}: {e}",
                parent.display()
            )));
        }
    }

    let fetcher = LfsFetcher::from_repo_with_remote(
        repo,
        &store,
        remote.as_deref(),
        git_lfs_git::endpoint::Operation::Download,
    )?;
    let total = to_fetch.len();
    let total_bytes: u64 = to_fetch.iter().map(|s| s.size).sum();

    // The JSON output includes the batch actions, which the transfer
    // queue doesn't return, so `--json` sends one extra batch request.
    let batch_resp = if opts.json {
        Some(
            fetcher
                .batch(git_lfs_api::Operation::Download, to_fetch.clone())
                .map_err(FetchCommandError::Fetch)?,
        )
    } else {
        None
    };

    fetcher.set_progress_names(&paths);
    if !opts.json {
        print_starting_progress(repo.config(), "Downloading", total);
    }
    let report = match fetcher.download_many(to_fetch.clone()) {
        Ok(report) => report,
        Err(e) => {
            // Like upstream's meter, which ends with its line even when
            // the batch request fails.
            if !opts.json {
                eprintln!("Downloading LFS objects:   0% (0/{total}), 0 B");
            }
            return Err(FetchCommandError::Fetch(e));
        }
    };
    fetcher.persist_access_mode();

    let succeeded = report.succeeded.len();
    let succeeded_bytes: u64 = to_fetch
        .iter()
        .filter(|s| report.succeeded.contains(&s.oid))
        .map(|s| s.size)
        .sum();
    let percent = if total_bytes == 0 {
        100
    } else {
        ((succeeded_bytes as u128 * 100) / total_bytes as u128) as u32
    };

    if opts.json {
        print_json_transfers(&store, &to_fetch, &paths, batch_resp.as_ref())?;
    } else {
        eprintln!(
            "Downloading LFS objects: {percent:>3}% ({succeeded}/{total}), {}",
            crate::humanize::format_bytes(succeeded_bytes),
        );
    }
    for (oid, err) in &report.failed {
        eprint!("[{oid}] {}", crate::error::trace(err));
    }

    prune_after_fetch(repo, opts)?;

    let endpoint = git_lfs_git::endpoint::resolve_endpoint_for(
        repo,
        remote.as_deref(),
        git_lfs_git::endpoint::Operation::Download,
    )
    .map(|info| info.url)
    .unwrap_or_default();
    Ok(FetchOutcome { report, endpoint })
}

/// Run the prune for `--prune`, as upstream does after every fetch, even
/// one with nothing to download.
///
/// With `--dry-run` the prune is a verbose dry run too. The remote checks
/// follow `lfs.pruneverifyremotealways` and
/// `lfs.pruneverifyunreachablealways`.
fn prune_after_fetch(
    repo: &git_lfs_git::Repo,
    opts: &FetchOptions<'_>,
) -> Result<(), FetchCommandError> {
    if !opts.prune {
        return Ok(());
    }
    let prune_opts = crate::prune::Options {
        dry_run: opts.dry_run,
        verbose: opts.dry_run,
        recent: false,
        force: false,
        verify_remote: false,
        no_verify_remote: false,
        verify_unreachable: false,
        no_verify_unreachable: false,
        continue_when_unverified: false,
    };
    crate::prune::run(repo, &prune_opts).map_err(|e| FetchCommandError::Prune(Box::new(e)))
}

/// Print the `--dry-run --json` output, which needs a batch request for
/// the actions.
fn run_dry_run_with_json(
    repo: &git_lfs_git::Repo,
    remote: Option<&str>,
    to_fetch: Vec<ObjectSpec>,
    paths: std::collections::HashMap<String, PathBuf>,
    store: &Store,
) -> Result<FetchOutcome, FetchCommandError> {
    let fetcher = LfsFetcher::from_repo_with_remote(
        repo,
        store,
        remote,
        git_lfs_git::endpoint::Operation::Download,
    )?;
    let resp = fetcher
        .batch(git_lfs_api::Operation::Download, to_fetch.clone())
        .map_err(FetchCommandError::Fetch)?;
    fetcher.persist_access_mode();
    print_json_transfers(store, &to_fetch, &paths, Some(&resp))?;
    Ok(FetchOutcome::default())
}

/// Print the `--json` output.
///
/// t-fetch.sh compares it to upstream's output byte for byte, which is
/// indented by one space.
fn print_json_transfers(
    store: &Store,
    specs: &[ObjectSpec],
    paths: &std::collections::HashMap<String, PathBuf>,
    batch_resp: Option<&git_lfs_api::BatchResponse>,
) -> Result<(), FetchCommandError> {
    #[derive(Serialize)]
    struct Transfer<'a> {
        name: String,
        oid: &'a str,
        size: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        actions: Option<&'a git_lfs_api::Actions>,
        path: String,
    }
    #[derive(Serialize)]
    struct Doc<'a> {
        transfers: Vec<Transfer<'a>>,
    }

    let actions_by_oid: std::collections::HashMap<&str, &git_lfs_api::Actions> = batch_resp
        .map(|r| {
            r.objects
                .iter()
                .filter_map(|o| o.actions.as_ref().map(|a| (o.oid.as_str(), a)))
                .collect()
        })
        .unwrap_or_default();

    let transfers: Vec<Transfer> = specs
        .iter()
        .map(|s| {
            let oid = s
                .oid
                .parse::<git_lfs_pointer::Oid>()
                .expect("oid valid post-batch");
            Transfer {
                name: paths
                    .get(&s.oid)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                oid: &s.oid,
                size: s.size,
                actions: actions_by_oid.get(s.oid.as_str()).copied(),
                path: store.object_path(oid).display().to_string(),
            }
        })
        .collect();
    let doc = Doc { transfers };

    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    serde::Serialize::serialize(&doc, &mut ser).map_err(FetchCommandError::Json)?;
    buf.push(b'\n');
    crate::stdio::write_stdout_bytes(&buf);
    Ok(())
}

/// The patterns in `config_key`, such as `lfs.fetchinclude`.
///
/// `None` if the key isn't set or has no patterns.
pub(crate) fn fetch_filter_set(
    config: &git_lfs_git::Config,
    config_key: &str,
) -> Result<Option<PathPatterns>, FetchCommandError> {
    build_pattern_set(config, &[], config_key)
}

/// Build a pattern set from command-line values, or from `config_key` if
/// there are none.
///
/// Each value is a comma-separated list. Values that hold no patterns,
/// such as `--include ""`, give an empty set instead of the config value.
pub(crate) fn build_pattern_set(
    config: &git_lfs_git::Config,
    cli: &[String],
    config_key: &str,
) -> Result<Option<PathPatterns>, FetchCommandError> {
    if !cli.is_empty() {
        return pattern_set(config, cli);
    }
    match config.get(config_key) {
        Some(value) => pattern_set(config, &[value.to_owned()]),
        None => Ok(None),
    }
}

/// Build a pattern set from command-line values, without a config
/// fallback.
///
/// Each value is a comma-separated list. Returns `None` if they hold no
/// patterns. The patterns match as `.gitignore` patterns do, as upstream's
/// include and exclude patterns: see [`PathPatterns::is_match_or_in_dir`].
/// They ignore case if `core.ignorecase` is set.
///
/// A pattern with a `[` that isn't closed fails, so a typo isn't taken as
/// a pattern that matches nothing.
pub(crate) fn pattern_set(
    config: &git_lfs_git::Config,
    values: &[String],
) -> Result<Option<PathPatterns>, FetchCommandError> {
    let raw: Vec<&str> = values
        .iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        // A trailing slash means the directory's contents, which a pattern
        // without it matches too. Keep a lone slash.
        .map(|p| p.strip_suffix('/').filter(|s| !s.is_empty()).unwrap_or(p))
        .collect();
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(pat) = raw.iter().find(|p| has_unclosed_bracket(p)) {
        return Err(FetchCommandError::Usage(format!(
            "invalid pattern {pat:?}: unclosed character class"
        )));
    }
    Ok(Some(PathPatterns::new(
        raw,
        config.bool("core.ignorecase", false),
    )))
}

/// Whether `pattern` has a `[` without a `]` to close it. A `]` right
/// after the `[`, or after `[!` or `[^`, is part of the class.
pub(crate) fn has_unclosed_bracket(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '[' => {
                let rest = chars.as_str();
                let rest = rest.strip_prefix(['!', '^']).unwrap_or(rest);
                let start = usize::from(rest.starts_with(']'));
                match rest[start..].find(']') {
                    Some(end) => chars = rest[start + end + 1..].chars(),
                    None => return true,
                }
            }
            _ => {}
        }
    }
    false
}

/// Whether any of `paths` passes [`path_passes_filter`].
///
/// An object can be at several paths, and is wanted if any of them is.
/// An object with no known path passes.
pub(crate) fn paths_pass_filter(
    paths: &[PathBuf],
    include: &Option<PathPatterns>,
    exclude: &Option<PathPatterns>,
) -> bool {
    if paths.is_empty() {
        return path_passes_filter(None, include, exclude);
    }
    paths
        .iter()
        .any(|p| path_passes_filter(Some(p), include, exclude))
}

/// Whether `path` matches `include` (if set) and doesn't match `exclude`.
///
/// `None` always passes. The path is matched as text, with bytes that
/// aren't UTF-8 replaced, as the patterns are.
pub(crate) fn path_passes_filter(
    path: Option<&Path>,
    include: &Option<PathPatterns>,
    exclude: &Option<PathPatterns>,
) -> bool {
    let Some(path) = path else { return true };
    let path = path.to_string_lossy().replace('\\', "/");
    if let Some(inc) = include
        && !inc.is_match_or_in_dir(&path)
    {
        return false;
    }
    if let Some(exc) = exclude
        && exc.is_match_or_in_dir(&path)
    {
        return false;
    }
    true
}

/// [`scan_pointers`] for `fetch --all`, printing `N objects found, done.` on
/// stdout after the scan, as upstream does. With a terminal or forced
/// progress, the count is updated as objects are found too.
fn scan_counting(
    repo: &git_lfs_git::Repo,
    refs: &[&str],
) -> Result<Vec<PointerEntry>, git_lfs_git::Error> {
    let found = |n: usize| {
        if n == 1 {
            "1 object found".to_owned()
        } else {
            format!("{n} objects found")
        }
    };
    let live =
        std::io::IsTerminal::is_terminal(&std::io::stdout()) || force_progress(repo.config());
    let width = crate::stdio::terminal_width();
    let pointers = git_lfs_git::scanner::scan_pointers_reporting(repo.cwd(), refs, &[], |n| {
        if live {
            let line = found(n);
            print!("{line:<width$}\r");
            crate::stdio::flush_stdout();
        }
    })?;
    if !pointers.is_empty() {
        println!("{}, done.", found(pointers.len()));
    }
    Ok(pointers)
}

/// Whether `GIT_LFS_FORCE_PROGRESS` or `lfs.forceprogress` asks for every
/// progress update, as on a terminal.
fn force_progress(config: &git_lfs_git::Config) -> bool {
    git_lfs_git::config::env_bool("GIT_LFS_FORCE_PROGRESS", false)
        || config.bool("lfs.forceprogress", false)
}

/// Print a progress meter's first line, `<verb> LFS objects:   0% (0/N), 0
/// B`, when `GIT_LFS_FORCE_PROGRESS` or `lfs.forceprogress` asks for every
/// update. Only the final line is printed otherwise.
pub(crate) fn print_starting_progress(config: &git_lfs_git::Config, verb: &str, total: usize) {
    if force_progress(config) {
        eprintln!("{verb} LFS objects:   0% (0/{total}), 0 B");
    }
}

fn is_remote_or_url(config: &git_lfs_git::Config, name: &str) -> bool {
    if name.contains("://") || name.starts_with("git@") || std::path::Path::new(name).is_absolute()
    {
        return true;
    }
    let key = format!("remote.{name}.url");
    config.get(&key).is_some()
}

/// The output of `git rev-parse <args>`, if it succeeds.
fn rev_parse(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .arg("rev-parse")
        .args(args)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The ID of the commit that `name` resolves to.
fn commit_id(cwd: &Path, name: &str) -> Option<String> {
    rev_parse(cwd, &["--verify", "--quiet", &format!("{name}^{{commit}}")])
}

/// `name` as upstream prints it: the full name of a ref, such as
/// `refs/heads/main` for `main` or for a `HEAD` that is on it, and
/// anything else as it was given.
fn full_ref_name(cwd: &Path, name: &str) -> Option<String> {
    let full = rev_parse(cwd, &["--symbolic-full-name", name])?;
    Some(if full.is_empty() {
        name.to_owned()
    } else {
        full
    })
}

pub(crate) fn is_resolvable_ref(cwd: &Path, r: &str) -> bool {
    // `git rev-parse --verify` rejects ranges, which `git lfs fsck`
    // accepts, so check each side.
    if let Some((a, b)) = r.split_once("...") {
        return is_resolvable_ref(cwd, a) && is_resolvable_ref(cwd, b);
    }
    if let Some((a, b)) = r.split_once("..") {
        return is_resolvable_ref(cwd, a) && is_resolvable_ref(cwd, b);
    }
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

/// Add the objects for `--recent` to `pointers`, like upstream's
/// `fetchRecent`.
///
/// These are the trees of `named_refs` and of refs whose tip is within
/// `lfs.fetchrecentrefsdays` of now, and the earlier versions of files
/// changed on any of them within `lfs.fetchrecentcommitsdays` of that
/// ref's tip. Objects already in `pointers` aren't added again.
fn recent_walk(
    repo: &git_lfs_git::Repo,
    cfg: &git_lfs_git::fetch_prune::FetchPruneConfig,
    remote: Option<&str>,
    named_refs: &[String],
    pointers: &mut Vec<PointerEntry>,
    announce: bool,
) -> Result<(), FetchCommandError> {
    use std::collections::HashSet;
    use std::time::{Duration, SystemTime};

    let now = SystemTime::now();

    // Each as the commit, to give Git, and the name, for messages. A name
    // that isn't UTF-8 has lost its bytes, so Git couldn't find it.
    let mut recent_refs: Vec<(String, String)> = Vec::new();
    if cfg.fetch_recent_refs_days > 0 {
        let since = git_lfs_git::fetch_prune::days_before(now, cfg.fetch_recent_refs_days);
        // Only remote refs of the remote named on the command line, or
        // of the default remote.
        let default = git_lfs_git::endpoint::default_remote(repo)?;
        let only_remote = cfg
            .fetch_recent_refs_include_remotes
            .then(|| remote.unwrap_or(&default));
        let refs = git_lfs_git::refs::recent_branches(
            repo.cwd(),
            since,
            cfg.fetch_recent_refs_include_remotes,
            only_remote,
        )?;
        if announce {
            let days = cfg.fetch_recent_refs_days;
            let unit = if days == 1 { "day" } else { "days" };
            eprintln!("Fetching recent branches within {days} {unit}");
        }
        // Like upstream, skip a ref at a commit that another ref
        // already covers.
        let mut seen: HashSet<String> = named_refs
            .iter()
            .filter_map(|r| commit_id(repo.cwd(), r))
            .collect();
        for r in refs {
            if !seen.insert(r.oid.clone()) {
                continue;
            }
            if announce {
                let short = r
                    .full
                    .strip_prefix("refs/heads/")
                    .or_else(|| r.full.strip_prefix("refs/remotes/"))
                    .unwrap_or(&r.full);
                eprintln!("Fetching reference {short}");
            }
            recent_refs.push((r.oid, r.full));
        }
    }

    let mut have_oids: HashSet<git_lfs_pointer::Oid> = pointers.iter().map(|p| p.oid).collect();

    // Scan the named refs' trees too: when the caller read the index
    // instead, it finds nothing without a `.gitattributes`, as in the
    // t-fetch-recent.sh fixtures.
    let mut all_anchors: Vec<(&str, &str)> = named_refs
        .iter()
        .map(|r| (r.as_str(), r.as_str()))
        .collect();
    for (rev, name) in &recent_refs {
        if !all_anchors.iter().any(|(r, _)| r == rev) {
            all_anchors.push((rev, name));
        }
    }
    for (r, _) in &all_anchors {
        for entry in git_lfs_git::scanner::scan_tree(repo.cwd(), r)? {
            if have_oids.insert(entry.oid) {
                pointers.push(entry);
            }
        }
    }

    // The window ends at each ref's tip commit, not at now.
    if cfg.fetch_recent_commits_days > 0 {
        for (r, name) in &all_anchors {
            let Some(tip_unix) = ref_tip_unix(repo.cwd(), r) else {
                continue;
            };
            if announce {
                let days = cfg.fetch_recent_commits_days;
                let unit = if days == 1 { "day" } else { "days" };
                let name = rev_parse(repo.cwd(), &["--abbrev-ref", name])
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| (*name).to_owned());
                eprintln!("Fetching changes within {days} {unit} of {name}");
            }
            let tip = SystemTime::UNIX_EPOCH + Duration::from_secs(tip_unix as u64);
            let commits_since =
                git_lfs_git::fetch_prune::days_before(tip, cfg.fetch_recent_commits_days);
            for entry in git_lfs_git::scanner::scan_previous_versions(repo.cwd(), r, commits_since)?
            {
                if have_oids.insert(entry.oid) {
                    pointers.push(entry);
                }
            }
        }
    }

    Ok(())
}

/// The committer time of `reference`'s tip as a Unix timestamp, or `None`
/// if it doesn't resolve.
fn ref_tip_unix(cwd: &Path, reference: &str) -> Option<i64> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["log", "-1", "--format=%ct", reference])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn all_local_refs(cwd: &Path) -> Result<Vec<String>, FetchCommandError> {
    // Remote-tracking refs too, so objects only on a branch deleted
    // locally are fetched, as t-fetch-all.sh checks. Upstream runs
    // `git rev-list --all`.
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/",
            "refs/tags/",
            "refs/remotes/",
        ])
        .output()?;
    if !out.status.success() {
        return Err(FetchCommandError::Usage(format!(
            "git for-each-ref failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(crate::ref_args::lines(&out.stdout)
        .iter()
        .map(|r| crate::ref_args::rev(cwd, r))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::has_unclosed_bracket;

    #[test]
    fn unclosed_brackets() {
        for pattern in ["[abc", "a/[", "[!", "[]", "[!]", "[a]["] {
            assert!(has_unclosed_bracket(pattern), "{pattern}");
        }
        for pattern in ["[abc]", "[]]", "[!]x]", "[^a]", "\\[", "a]", "*.bin"] {
            assert!(!has_unclosed_bracket(pattern), "{pattern}");
        }
    }
}

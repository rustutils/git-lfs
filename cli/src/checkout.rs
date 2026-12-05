//! `git lfs checkout`: replace pointer text in the working tree with the
//! object content from the local store.
//!
//! Pointers are found through the index, like `pull`, so files outside a
//! sparse checkout are left alone. Path arguments are gitignore-style
//! patterns relative to the current directory (see [`resolve_user_pattern`]).
//! Only files that are missing or still hold the same pointer are written.
//! Other content in the working tree is left as it is. Nothing is
//! downloaded: a file whose object isn't local gets the pointer text.
//!
//! With `--to` and one of `--base`, `--ours`, or `--theirs`, one merge stage
//! of a conflicted file is written to another path instead, downloading the
//! object if needed (see [`run_to_conflict`]).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use git_lfs_git::scanner::scan_index_lfs;
use git_lfs_pointer::Pointer;
use globset::{Glob, GlobSetBuilder};

use crate::checkout_file::{
    NotLocal, Outcome, checkout_entry, filter_installed, refresh_index, write_object,
};
use crate::error::{FileAction, FileError};
use crate::fetcher::LfsFetcher;

#[derive(Debug, thiserror::Error)]
pub enum CheckoutError {
    #[error(transparent)]
    Fetcher(#[from] crate::fetcher::FetcherError),
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    /// Git couldn't take the new stat data of the files written.
    #[error("can't update the index")]
    RefreshIndex(#[from] git_lfs_git::CommandError),
    /// A path argument is outside the repository.
    #[error("path is outside the repository: {0}")]
    OutsideRepo(String),
    /// A path argument isn't a valid pattern.
    #[error("invalid pattern {pattern:?}: {source}")]
    Pattern {
        pattern: String,
        #[source]
        source: globset::Error,
    },
    /// The patterns couldn't be combined.
    #[error("can't build the pattern set")]
    PatternSet(#[source] globset::Error),
    /// `--to` without the conflicted file in the index. Upstream's wording.
    #[error(
        "Could not checkout (are you not in the middle of a merge?): Git can't resolve ref: {0:?}"
    )]
    NotInMerge(String),
    /// The blob of the conflicted file couldn't be read.
    #[error("Could not read blob {oid}")]
    ReadBlob {
        oid: String,
        #[source]
        source: git_lfs_git::CommandError,
    },
    /// The object for `--to` couldn't be downloaded. Upstream's wording.
    #[error("Error checking out {oid} to {:?}: {source}", to.display())]
    Fetch {
        oid: git_lfs_pointer::Oid,
        to: PathBuf,
        #[source]
        source: git_lfs_filter::FetchError,
    },
    /// Run inside a bare repository, which has no working tree to write
    /// to.
    #[error("This operation must be run in a work tree.")]
    NotInWorkTree,
    /// Run outside any repository. t-checkout.sh checks this message.
    #[error("Not in a Git repository.")]
    NotInRepo,
    /// Invalid combination of `--to`, `--base`, `--ours`, and `--theirs`.
    ///
    /// `main.rs` prints the message to stderr and exits 2, like upstream.
    #[error("{0}")]
    Usage(String),
    #[error(transparent)]
    Checkout(#[from] crate::checkout_file::CheckoutError),
    /// The blob to check out isn't a pointer.
    #[error("Could not find decoder pointer for object {blob:?}")]
    DecodePointer {
        blob: String,
        #[source]
        source: git_lfs_pointer::DecodeError,
    },
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Patterns to filter pointers by. Empty means every pointer in the
    /// index.
    ///
    /// With `--to`, this must hold exactly one path: the conflicted file.
    pub paths: Vec<OsString>,
    /// `--to`: where to write the conflicted file, relative to `cwd`.
    pub to: Option<String>,
    /// `--ours`: merge stage 2.
    pub ours: bool,
    /// `--theirs`: merge stage 3.
    pub theirs: bool,
    /// `--base`: merge stage 1, the common ancestor.
    pub base: bool,
}

pub fn run(repo: &git_lfs_git::Repo, opts: &Options) -> Result<(), CheckoutError> {
    let stage = which_stage(opts)?;
    if opts.to.is_some() || stage.is_some() {
        return run_to_conflict(repo, opts, stage);
    }

    if !repo.exists() {
        return Err(CheckoutError::NotInRepo);
    }

    if repo.is_bare() {
        return Err(CheckoutError::NotInWorkTree);
    }

    if !filter_installed(repo.config()) {
        println!("Cannot checkout LFS objects, Git LFS is not installed.");
        return Ok(());
    }

    let store = crate::open_store_with_alternates(repo)?;
    let repo_root = crate::work_tree(repo)?;
    let smudge_extensions = git_lfs_filter::ExtensionCommands::from_config(repo.config());

    // One entry per OID, possibly with several paths.
    let pointers = scan_index_lfs(repo)?;

    let glob_set = if opts.paths.is_empty() {
        None
    } else {
        let mut builder = GlobSetBuilder::new();
        for pat in &opts.paths {
            // Patterns are matched as text, as the paths below are.
            let pat = pat.to_string_lossy().into_owned();
            let glob_pats = resolve_user_pattern(repo.cwd(), &repo_root, &pat)
                .ok_or_else(|| CheckoutError::OutsideRepo(pat.clone()))?;
            for gp in glob_pats {
                let glob = Glob::new(&gp).map_err(|source| CheckoutError::Pattern {
                    pattern: pat.clone(),
                    source,
                })?;
                builder.add(glob);
            }
        }
        Some(builder.build().map_err(CheckoutError::PatternSet)?)
    };

    // The shell tests grep the `filepathfilter:` trace lines.
    let mut work: Vec<(&git_lfs_git::scanner::PointerEntry, &PathBuf)> = Vec::new();
    for p in &pointers {
        for rel in &p.paths {
            let s = rel.to_string_lossy();
            let accepted = match &glob_set {
                None => true,
                Some(set) => set.is_match(s.as_ref()),
            };
            let verb = if accepted { "accepting" } else { "rejecting" };
            log::trace!("filepathfilter: {verb} {s:?}");
            if accepted {
                work.push((p, rel));
            }
        }
    }

    if work.is_empty() {
        println!("Nothing to checkout.");
        return Ok(());
    }

    let total = work.len();
    // Upstream's meter logs each file's size against the total of all of
    // them.
    let progress = git_lfs_filter::progress::ProgressLog::from_env();
    let total_size: u64 = work.iter().map(|(p, _)| p.size).sum();
    let mut materialized = 0usize;
    let mut materialized_bytes: u64 = 0;
    let mut refreshed_paths: Vec<PathBuf> = Vec::new();
    for (p, rel) in &work {
        let pointer = Pointer::with_extensions(p.oid, p.size, p.extensions.clone());
        let rel_str = rel.to_string_lossy();
        match checkout_entry(
            &store,
            &repo_root,
            rel,
            &pointer,
            &smudge_extensions,
            NotLocal::WritePointer,
        )? {
            Outcome::Skipped => {}
            Outcome::NotLocal => eprintln!(
                "Skipped checkout for {}, content not local. Use fetch to download.",
                crate::env::go_quote_bytes(rel.as_os_str().as_encoded_bytes())
            ),
            Outcome::Written => {
                materialized += 1;
                materialized_bytes += p.size;
                if let Some(log) = &progress {
                    log.line(
                        "checkout",
                        materialized,
                        total,
                        p.size,
                        Some(total_size),
                        &rel_str,
                    );
                }
                refreshed_paths.push((*rel).clone());
            }
        }
    }

    // Refresh the index so the rewritten files don't show as modified.
    refresh_index(&repo_root, &refreshed_paths)?;

    // The final line of upstream's progress meter.
    let percent = (materialized * 100).checked_div(total).unwrap_or(100);
    eprintln!(
        "Checking out LFS objects: {percent:>3}% ({materialized}/{total}), {}",
        crate::humanize::format_bytes(materialized_bytes)
    );
    Ok(())
}

/// Turn a path argument into repo-relative glob patterns.
///
/// The argument is relative to `cwd`, and may start with `./` or `../`.
/// `.` and `..` mean everything under that directory, a trailing `/` means
/// everything under it, and anything else matches a file or everything
/// under a directory of that name. Returns `None` if the path leaves the
/// repository.
fn resolve_user_pattern(cwd: &Path, repo_root: &Path, pat: &str) -> Option<Vec<String>> {
    let cwd_canon = cwd.canonicalize().ok()?;
    let root_canon = repo_root.canonicalize().ok()?;
    let cwd_rel = cwd_canon
        .strip_prefix(&root_canon)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");

    // Strip leading `./` and count `../`, so `../foo/**` from `subdir`
    // becomes `foo/**`.
    let mut remaining = pat;
    let mut pops = 0usize;
    loop {
        if let Some(rest) = remaining.strip_prefix("../") {
            pops += 1;
            remaining = rest;
        } else if let Some(rest) = remaining.strip_prefix("./") {
            remaining = rest;
        } else if remaining == ".." {
            pops += 1;
            remaining = "";
            break;
        } else if remaining == "." {
            remaining = "";
            break;
        } else {
            break;
        }
    }

    let mut prefix_parts: Vec<&str> = if cwd_rel.is_empty() {
        Vec::new()
    } else {
        cwd_rel.split('/').collect()
    };
    if pops > prefix_parts.len() {
        return None;
    }
    for _ in 0..pops {
        prefix_parts.pop();
    }
    let prefix = prefix_parts.join("/");

    let dir_only = remaining.ends_with('/');
    let remaining = remaining.trim_end_matches('/');

    let combined = match (prefix.is_empty(), remaining.is_empty()) {
        (true, true) => "**".to_string(),
        (true, false) => remaining.to_string(),
        (false, true) => format!("{prefix}/**"),
        (false, false) => format!("{prefix}/{remaining}"),
    };
    if combined == "**" || combined.ends_with("/**") {
        return Some(vec![combined]);
    }
    if dir_only {
        return Some(vec![format!("{combined}/**")]);
    }
    let subtree = format!("{combined}/**");
    Some(vec![combined, subtree])
}

/// The merge stage selected by `--base`, `--ours`, or `--theirs`.
///
/// `None` if none is set. More than one is a usage error.
fn which_stage(opts: &Options) -> Result<Option<u8>, CheckoutError> {
    let mut stage = None;
    let mut count = 0u8;
    if opts.base {
        stage = Some(1);
        count += 1;
    }
    if opts.ours {
        stage = Some(2);
        count += 1;
    }
    if opts.theirs {
        stage = Some(3);
        count += 1;
    }
    if count > 1 {
        return Err(CheckoutError::Usage(
            "at most one of --base, --theirs, and --ours is allowed".into(),
        ));
    }
    Ok(stage)
}

/// Write one merge stage of a conflicted file to the `--to` path.
///
/// Reads the pointer at `:<stage>:<file>` in the index, downloads the
/// object if it isn't local, and writes the content to `--to`. Whatever is
/// at that path is removed first, so a symlink or hard link there is
/// replaced rather than written through.
fn run_to_conflict(
    repo: &git_lfs_git::Repo,
    opts: &Options,
    stage: Option<u8>,
) -> Result<(), CheckoutError> {
    let (Some(to), Some(stage)) = (opts.to.as_deref(), stage) else {
        return Err(CheckoutError::Usage(
            "--to and exactly one of --theirs, --ours, and --base must be used together".into(),
        ));
    };
    if opts.paths.len() != 1 {
        return Err(CheckoutError::Usage(
            "--to requires exactly one Git LFS object file path".into(),
        ));
    }
    let file_arg = &opts.paths[0];

    if !repo.exists() {
        return Err(CheckoutError::NotInRepo);
    }
    if repo.is_bare() {
        return Err(CheckoutError::NotInWorkTree);
    }

    let to_path = if Path::new(to).is_absolute() {
        PathBuf::from(to)
    } else {
        repo.cwd().join(to)
    };
    if let Some(parent) = to_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| crate::checkout_file::CheckoutError::File {
            path: to_path.clone(),
            source: FileError::new(FileAction::CreateDir, parent, e),
        })?;
    }

    // `:<stage>:<path>` takes a path from the repository root.
    let repo_root_for_path = crate::work_tree(repo)?;
    let lookup_path = repo_relative_path(repo.cwd(), &repo_root_for_path, file_arg);
    let mut index_ref = OsString::from(format!(":{stage}:"));
    index_ref.push(&lookup_path);
    let blob_oid = match resolve_index_blob(repo.cwd(), &index_ref) {
        Some(oid) => oid,
        None => {
            let ref_str = index_ref.to_string_lossy().into_owned();
            return Err(CheckoutError::NotInMerge(ref_str));
        }
    };

    let blob = read_blob(repo.cwd(), &blob_oid)?;
    let pointer = Pointer::parse(&blob).map_err(|source| CheckoutError::DecodePointer {
        blob: blob_oid.clone(),
        source,
    })?;

    let store = crate::open_store_with_alternates(repo)?;
    if !store.contains_with_size(pointer.oid, pointer.size) {
        let fetcher = LfsFetcher::from_repo(repo, &store)?;
        fetcher
            .fetch(&pointer)
            .map_err(|source| CheckoutError::Fetch {
                oid: pointer.oid,
                to: to_path.clone(),
                source,
            })?;
    }

    let smudge_extensions = git_lfs_filter::ExtensionCommands::from_config(repo.config());
    write_object(
        &store,
        &pointer,
        &to_path,
        &to_path,
        Path::new(&lookup_path),
        &smudge_extensions,
        &repo_root_for_path,
    )?;
    Ok(())
}

/// Make a path argument relative to the repository root.
///
/// Relative paths are joined to `cwd` and `.` and `..` are resolved
/// lexically, like upstream's `NewCurrentToRepoPathConverter`. The root
/// itself becomes `.`, which t-checkout.sh expects in an error message. A
/// path outside the repository is returned unchanged.
fn repo_relative_path(cwd: &Path, repo_root: &Path, raw: &OsStr) -> OsString {
    let absolute = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        cwd.join(raw)
    };
    let normalized = normalize_lexical(&absolute);
    match normalized.strip_prefix(repo_root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".into(),
        Ok(rel) => rel.as_os_str().to_owned(),
        Err(_) => raw.to_owned(),
    }
}

/// Resolve `.` and `..` without touching the filesystem.
///
/// A `..` that would climb above the start of the path is kept.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Resolve `ref_str` to an object ID, or `None` if it doesn't resolve.
fn resolve_index_blob(cwd: &Path, index_ref: &OsStr) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--verify"])
        .arg(index_ref)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

/// Read a blob's content with `git cat-file -p`.
fn read_blob(cwd: &Path, oid: &str) -> Result<Vec<u8>, CheckoutError> {
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd).args(["cat-file", "-p", oid]);
    let failed = |source| CheckoutError::ReadBlob {
        oid: oid.to_owned(),
        source,
    };
    let out = command
        .output()
        .map_err(|e| failed(git_lfs_git::CommandError::spawn(&command, e)))?;
    if !out.status.success() {
        return Err(failed(git_lfs_git::CommandError::from_output(
            &command, &out,
        )));
    }
    Ok(out.stdout)
}

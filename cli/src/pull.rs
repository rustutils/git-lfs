//! `git lfs pull`: fetch, then replace pointer files in the working tree
//! with their content.
//!
//! The files come from the index, so files deleted from the working tree
//! are restored, like upstream. A file is only written if it's missing or
//! holds the pointer for the same object. We write the files ourselves
//! because `git checkout` sees a pointer file that matches the index as
//! unchanged and wouldn't run the smudge filter.

use std::path::PathBuf;

use git_lfs_filter::SmudgeError;
use git_lfs_git::scanner::scan_index_lfs;
use git_lfs_pointer::Pointer;

use crate::checkout_file::{NotLocal, Outcome, checkout_entry, filter_installed, refresh_index};
use crate::fetch::{self, FetchCommandError};
use crate::filter_cmd::collect_smudge_extensions;

#[derive(Debug, thiserror::Error)]
pub enum PullCommandError {
    #[error(transparent)]
    Fetch(#[from] FetchCommandError),
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("git ls-files failed: {0}")]
    LsFiles(String),
    /// Some objects failed to download. Holds the endpoint URL.
    #[error("Failed to fetch some objects from '{0}'")]
    FetchFailures(String),
    #[error("smudge: {0}")]
    Smudge(#[from] SmudgeError),
}

/// Run `git lfs pull` with the given arguments and include and exclude
/// patterns.
pub fn pull_with_filter(
    repo: &git_lfs_git::Repo,
    args: &[String],
    include: &[String],
    exclude: &[String],
) -> Result<(), PullCommandError> {
    let opts = fetch::FetchOptions {
        args,
        stdin_lines: &[],
        dry_run: false,
        json: false,
        all: false,
        refetch: false,
        stdin: false,
        prune: false,
        recent: false,
        include,
        exclude,
        announce_refs: false,
    };
    let outcome = fetch::fetch(repo, &opts)?;
    // Like upstream, the objects that did download are checked out before
    // the failures are reported.
    checkout(repo, include, exclude)?;
    if !outcome.report.failed.is_empty() {
        return Err(PullCommandError::FetchFailures(outcome.endpoint));
    }
    Ok(())
}

/// Replace the pointer files whose objects are in the store with their
/// content.
fn checkout(
    repo: &git_lfs_git::Repo,
    include: &[String],
    exclude: &[String],
) -> Result<(), PullCommandError> {
    // Like upstream's `newSingleCheckout`, which checks
    // `filter.lfs.clean`. The objects are already fetched.
    if !filter_installed(repo.config()) {
        println!(
            "Skipping object checkout, Git LFS is not installed for this repository.\n\
             Consider installing it with 'git lfs install'."
        );
        return Ok(());
    }

    if repo.is_bare() {
        return Ok(());
    }

    // Filter like fetch did, so an excluded file isn't written even if
    // its object happens to be in the store.
    let include_set = fetch::build_pattern_set(repo.config(), include, "lfs.fetchinclude")?;
    let exclude_set = fetch::build_pattern_set(repo.config(), exclude, "lfs.fetchexclude")?;

    let store = crate::open_store_with_alternates(repo)?;
    let repo_root = crate::work_tree(repo).map_err(PullCommandError::LsFiles)?;
    let smudge_extensions = collect_smudge_extensions(repo.config());
    // The index rather than HEAD's tree, so files outside a sparse
    // checkout are left alone.
    let pointers = scan_index_lfs(repo)?;
    let mut rewritten_paths: Vec<PathBuf> = Vec::new();
    for p in &pointers {
        let pointer = Pointer {
            oid: p.oid,
            size: p.size,
            extensions: p.extensions.clone(),
            canonical: true,
        };
        for rel in &p.paths {
            if !fetch::path_passes_filter(Some(rel), &include_set, &exclude_set) {
                continue;
            }
            let outcome = checkout_entry(
                &store,
                &repo_root,
                rel,
                &pointer,
                &smudge_extensions,
                NotLocal::Leave,
            )?;
            if outcome == Outcome::Written {
                rewritten_paths.push(rel.clone());
            }
        }
    }
    refresh_index(&repo_root, &rewritten_paths)?;
    Ok(())
}

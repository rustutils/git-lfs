//! `git lfs migrate export`: replace LFS pointers in history with their
//! objects.
//!
//! The inverse of import, through the same [`pipeline`](super::pipeline).
//! `--include` is required, as upstream. Each commit's `.gitattributes`
//! gets lines turning LFS off for the included patterns. Objects must be
//! in the local store: pointers whose object is missing stay as they
//! are. Afterwards, other local branches and tags that pointed at a
//! rewritten commit are moved, local objects no longer referenced are
//! deleted, and HEAD is force-checked out.

use git_lfs_git::attr::PathPatterns;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use git_lfs_store::Store;

use super::pipeline::{
    ensure_working_copy_clean, print_pre_migrate_refs, refresh_working_tree, run_pipeline,
};
use super::transform::{Mode, Stats};
use super::{MigrateError, RefSelection, build_patterns, escape_attr_pattern};

#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// The refs to walk.
    pub refs: RefSelection,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub object_map: Option<PathBuf>,
    pub verbose: bool,
    pub remote: Option<String>,
    /// Rewrite a dirty working tree without asking.
    pub yes: bool,
}

pub fn export(repo: &git_lfs_git::Repo, opts: &ExportOptions) -> Result<Stats, MigrateError> {
    // Before the dirty check: t-migrate-export expects this error even
    // on a dirty tree.
    if opts.include.is_empty() {
        return Err(MigrateError::Other(
            "One or more files must be specified with --include".into(),
        ));
    }
    if let Some(remote) = opts.remote.as_deref()
        && !remote_exists(repo.cwd(), remote)
    {
        return Err(MigrateError::Other(format!(
            "Invalid remote {remote} provided"
        )));
    }

    // Before the dirty check, since Git reports a symlinked
    // `.gitattributes` as modified. Only HEAD is checked.
    if super::any_attrs_symlink(repo.cwd(), &["HEAD".into()]) {
        return Err(MigrateError::Other(
            "expected '.gitattributes' to be a file, got a symbolic link".into(),
        ));
    }

    ensure_working_copy_clean(repo.cwd(), opts.yes)?;

    opts.refs.require_branch(repo)?;
    let (include_refs, exclude_refs) = opts.refs.select(repo)?;
    if include_refs.is_empty() {
        return Err(MigrateError::Other(
            "no resolvable refs to migrate (empty repo?)".into(),
        ));
    }

    print_pre_migrate_refs(repo.cwd(), &include_refs);

    let store = crate::open_store_with_alternates(repo)?;
    let include = build_patterns(repo.config(), &opts.include);
    let exclude = build_patterns(repo.config(), &opts.exclude);
    download_missing(
        repo,
        &store,
        (&include_refs, &exclude_refs),
        (&include, &exclude),
        opts.remote.as_deref(),
    )?;
    let (attrs_add_initial, attrs_remove_initial) =
        build_export_attrs(&opts.include, &opts.exclude);

    // The marks are needed to move other refs, not just for
    // `--object-map`.
    let marks_tmp = tempfile::NamedTempFile::new().map_err(MigrateError::Io)?;
    let marks_path: Option<&Path> = Some(marks_tmp.path());

    let mut object_map = super::rewritten::create_object_map(opts.object_map.as_deref())?;

    let stats = run_pipeline(
        repo.cwd(),
        &include_refs,
        &exclude_refs,
        super::transform::Options {
            include,
            exclude,
            above: 0,
            attrs_add_initial,
            attrs_remove_initial,
            verbose: opts.verbose,
            skip_path_derived_attrs: false,
            ..Default::default()
        },
        Mode::Export,
        &store,
        marks_path,
    )?;

    let oid_map = super::rewritten::read_oid_map(marks_tmp.path(), &stats.commit_marks)
        .map_err(super::rewritten::marks_error)?;

    // fast-import only updates the refs that were walked. Move the
    // others that pointed at a rewritten commit, as upstream does.
    if !oid_map.is_empty() {
        super::rewritten::update_local_refs(repo.cwd(), &oid_map)?;
    }

    if let Some(out) = &mut object_map {
        super::rewritten::write_object_map(out, &oid_map, &stats.commit_marks)
            .map_err(MigrateError::Io)?;
    }

    refresh_working_tree(repo.cwd())?;

    // Upstream prunes here too, and t-migrate-export checks that the
    // exported objects are gone. It comes after the checkout, so the
    // index no longer has the exported pointers.
    prune_unreferenced(repo, &store)?;

    println!(
        "Expanded {} pointer(s) ({}). Untracked {} pattern(s).",
        stats.blobs_converted,
        crate::humanize::format_bytes(stats.bytes_converted),
        stats.patterns.len(),
    );
    Ok(stats)
}

/// Delete the local objects that `git lfs prune` would, with no days of
/// recent refs, like upstream. Errors deleting a file are ignored.
fn prune_unreferenced(repo: &git_lfs_git::Repo, store: &Store) -> Result<(), MigrateError> {
    let local = store.each_object().map_err(MigrateError::Store)?;
    if local.is_empty() {
        return Ok(());
    }
    let retained = crate::prune::retained_after_export(repo)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    for (oid, _) in local {
        if !retained.contains(&oid) && oid != git_lfs_pointer::Oid::EMPTY {
            let _ = std::fs::remove_file(store.object_path(oid));
        }
    }
    Ok(())
}

/// Whether `remote` is a configured remote.
pub(super) fn remote_exists(cwd: &Path, remote: &str) -> bool {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["remote", "get-url", remote])
        .output();
    matches!(out, Ok(o) if o.status.success())
}

/// The `.gitattributes` lines to add and to remove for export.
///
/// Each `--include` pattern adds `<pat> !text !filter !merge !diff` and
/// removes `<pat> filter=lfs diff=lfs merge=lfs -text`. Each `--exclude`
/// pattern adds `<pat> filter=lfs diff=lfs merge=lfs -text`, so a broad
/// include doesn't untrack it. The patterns are escaped with
/// [`escape_attr_pattern`].
fn build_export_attrs(include: &[String], exclude: &[String]) -> (Vec<String>, Vec<String>) {
    let mut adds: Vec<String> = Vec::new();
    let mut removes: Vec<String> = Vec::new();
    for pat in include {
        let pat = escape_attr_pattern(pat);
        adds.push(format!("{pat} !text !filter !merge !diff"));
        removes.push(format!("{pat} filter=lfs diff=lfs merge=lfs -text"));
    }
    for pat in exclude {
        let pat = escape_attr_pattern(pat);
        adds.push(format!("{pat} filter=lfs diff=lfs merge=lfs -text"));
    }
    (adds, removes)
}

/// Download the objects the export will expand that aren't local, as
/// upstream does before rewriting.
///
/// Those are the objects of every pointer in the selected history at a
/// path the patterns match. A repository whose remote has no LFS endpoint
/// skips this, and its objects must already be local.
fn download_missing(
    repo: &git_lfs_git::Repo,
    store: &Store,
    (include_refs, exclude_refs): (&[OsString], &[OsString]),
    (include, exclude): (&Option<PathPatterns>, &Option<PathPatterns>),
    remote: Option<&str>,
) -> Result<(), MigrateError> {
    use git_lfs_git::endpoint::Operation;

    if git_lfs_git::endpoint::resolve_endpoint_for(repo, remote, Operation::Download).is_err() {
        return Ok(());
    }
    let revs = |refs: &[OsString]| -> Vec<String> {
        refs.iter()
            .map(|r| crate::ref_args::rev(repo.cwd(), r))
            .collect()
    };
    let (include_revs, exclude_revs) = (revs(include_refs), revs(exclude_refs));
    let inc: Vec<&str> = include_revs.iter().map(String::as_str).collect();
    let exc: Vec<&str> = exclude_revs.iter().map(String::as_str).collect();
    let pointers = git_lfs_git::scanner::scan_pointers(repo.cwd(), &inc, &exc)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    let specs: Vec<git_lfs_api::ObjectSpec> = pointers
        .into_iter()
        .filter(|p| {
            p.paths
                .iter()
                .any(|path| super::path_matches(&path.to_string_lossy(), include, exclude))
        })
        .filter(|p| !store.contains_with_size(p.oid, p.size))
        .map(|p| git_lfs_api::ObjectSpec::new(p.oid.to_string(), p.size))
        .collect();
    if specs.is_empty() {
        return Ok(());
    }

    let fetcher =
        crate::fetcher::LfsFetcher::from_repo_with_remote(repo, store, remote, Operation::Download)
            .map_err(MigrateError::Io)?;
    let report = fetcher
        .download_many(specs)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    if let Some((oid, err)) = report.failed.first() {
        return Err(MigrateError::Other(format!("[{oid}] {err}")));
    }
    Ok(())
}

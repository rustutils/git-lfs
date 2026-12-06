//! `git lfs status`: show staged and unstaged changes, and which side of
//! each is an LFS pointer.
//!
//! The default output lists the LFS objects to push to the upstream branch,
//! then the staged and unstaged changes. Each side of a change is shown as
//! LFS (the pointer's OID), Git (the SHA-256 of the blob), or File (the
//! SHA-256 of the working-tree file), as upstream does. `--porcelain` prints
//! one line per path, and `--json` lists only changes to LFS files.

use std::collections::HashSet;
use std::path::Path;

use git_lfs_git::cat_file::CatFileBatch;
use git_lfs_git::diff_index::{DiffEntry, diff_index};
use git_lfs_git::scanner::{PointerEntry, scan_pointers};
use git_lfs_pointer::{Oid, Pointer};
use serde::Serialize;

use crate::env::git_quote;

#[derive(Debug, thiserror::Error)]
pub enum StatusError {
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("could not serialize JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// Run outside any repository. The caller exits 128.
    #[error("Not in a Git repository.")]
    NotInRepo,
    /// Run inside a bare repository. t-status.sh checks this message.
    #[error("This operation must be run in a work tree.")]
    NotInWorkTree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Default,
    Porcelain,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlobKind {
    Lfs,
    Git,
    File,
    /// A blob missing from the object database, such as in a partial
    /// clone.
    Missing,
}

impl BlobKind {
    fn label(self) -> &'static str {
        match self {
            BlobKind::Lfs => "LFS",
            BlobKind::Git => "Git",
            BlobKind::File => "File",
            BlobKind::Missing => "?",
        }
    }
}

/// One side of a change, as shown in the default output.
#[derive(Debug, Clone)]
struct BlobInfo {
    kind: BlobKind,
    /// The first seven hex digits of the hash, or a word such as
    /// `deleted` in its place.
    sha7: Option<String>,
}

impl BlobInfo {
    /// The working-tree file is missing.
    fn deleted() -> Self {
        Self {
            kind: BlobKind::File,
            sha7: Some("deleted".to_owned()),
        }
    }
}

pub fn run(repo: &git_lfs_git::Repo, format: Format) -> Result<(), StatusError> {
    let cwd = repo.cwd();
    if !repo.exists() {
        return Err(StatusError::NotInRepo);
    }
    let Ok(repo_root) = repo.work_tree() else {
        return Err(StatusError::NotInWorkTree);
    };
    let head = current_head(cwd);
    // Before the first commit, every staged file is an addition.
    let has_head = head.is_some();
    // Git's empty tree stands in for HEAD then.
    let empty_tree;
    let refname: &str = match head.as_deref() {
        Some(head) => head,
        None => {
            empty_tree = git_lfs_git::path::empty_tree(cwd)?;
            &empty_tree
        }
    };
    let staged = diff_index(cwd, refname, true)?;
    let combined = diff_index(cwd, refname, false)?;
    let unstaged = subtract(&combined, &staged);

    // Without an upstream branch the section is left out, as upstream
    // does. A failed scan also leaves it out, where upstream fails.
    let push = if has_head && format == Format::Default {
        upstream_tracking_ref(cwd).and_then(|upstream| {
            scan_pointers(repo_root, &["HEAD"], &[upstream.full_ref.as_str()])
                .ok()
                .map(|pointers| (upstream.display, pointers))
        })
    } else {
        None
    };

    match format {
        Format::Default => emit_default(
            repo,
            repo_root,
            refname,
            has_head,
            &staged,
            &unstaged,
            push.as_ref(),
        ),
        Format::Porcelain => emit_porcelain(&staged, &unstaged, quote_path(repo)),
        Format::Json => emit_json(repo_root, &staged, &unstaged, quote_path(repo)),
    }
}

/// The current branch's upstream (`@{u}`).
struct UpstreamRef {
    /// Short name, such as `origin/main`.
    display: String,
    /// Full name, such as `refs/remotes/origin/main`.
    full_ref: String,
}

/// The current branch's upstream, if it has one.
///
/// The short name is the full one without `refs/remotes/`, `refs/heads/`
/// or `refs/tags/`, as upstream names it. Git's own short name would be
/// `remotes/origin/main` if a local branch were named `origin/main`.
fn upstream_tracking_ref(cwd: &Path) -> Option<UpstreamRef> {
    let full = run_git(cwd, &["rev-parse", "--symbolic-full-name", "@{u}"])?;
    let display = ["refs/remotes/", "refs/heads/", "refs/tags/"]
        .iter()
        .find_map(|prefix| full.strip_prefix(prefix))
        .unwrap_or(&full)
        .to_owned();
    Some(UpstreamRef {
        display,
        full_ref: full,
    })
}

fn run_git(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

fn emit_default(
    repo: &git_lfs_git::Repo,
    repo_root: &Path,
    refname: &str,
    has_head: bool,
    staged: &[DiffEntry],
    unstaged: &[DiffEntry],
    push: Option<&(String, Vec<PointerEntry>)>,
) -> Result<(), StatusError> {
    let cwd = repo.cwd();
    let quote_path = quote_path(repo);
    // Like upstream, there's no header line before the first commit.
    if has_head {
        if let Some(branch) = current_branch(cwd) {
            println!("On branch {branch}");
        } else {
            println!("HEAD detached at {}", &refname[..refname.len().min(7)]);
        }
    }

    let mut batch = CatFileBatch::spawn(cwd)?;

    // Entries here show the full OID, unlike the sections below.
    if let Some((remote_branch, pointers)) = push {
        println!("Objects to be pushed to {remote_branch}:");
        println!();
        // Names as `git rev-list --objects` gives them, with their bytes
        // and not quoted, as upstream prints them.
        for p in pointers {
            let mut line = b"\t".to_vec();
            if let Some(path) = &p.path {
                line.extend_from_slice(path.as_os_str().as_encoded_bytes());
            }
            line.extend_from_slice(format!(" ({})\n", p.oid).as_bytes());
            crate::stdio::write_stdout_bytes(&line);
        }
    }

    println!();
    println!("Objects to be committed:");
    println!();
    for e in staged {
        print_entry_line(cwd, repo_root, &mut batch, e, quote_path)?;
    }

    println!();
    println!("Objects not staged for commit:");
    println!();
    for e in unstaged {
        print_entry_line(cwd, repo_root, &mut batch, e, quote_path)?;
    }
    // Upstream ends with a blank line.
    println!();
    Ok(())
}

/// Whether names are quoted when they have bytes above 0x7f, as Git
/// quotes them. Names are printed as Git prints them, as upstream prints
/// them.
fn quote_path(repo: &git_lfs_git::Repo) -> bool {
    repo.config().bool("core.quotepath", true)
}

fn print_entry_line(
    cwd: &Path,
    repo_root: &Path,
    batch: &mut CatFileBatch,
    e: &DiffEntry,
    quote_path: bool,
) -> Result<(), StatusError> {
    let from = blob_info_from(repo_root, batch, e)?;
    let to = blob_info_to(repo_root, batch, e)?;

    let render_from = render_blob(&from);
    let render_to = render_blob(&to);

    let info = if e.status == 'A' {
        // An addition has one side, which `blob_info_from` takes from
        // the destination.
        format!("({render_from})")
    } else {
        format!("({render_from} -> {render_to})")
    };

    // diff-index paths are repo-relative. Show them relative to `cwd`.
    let show =
        |name: &[u8]| git_quote(&display_path(cwd, repo_root, name), quote_path).into_owned();
    let mut line = b"\t".to_vec();
    line.extend_from_slice(&show(&e.src_name_bytes));
    if matches!(e.status, 'R' | 'C') {
        line.extend_from_slice(b" -> ");
        line.extend_from_slice(&show(e.path_bytes()));
    }
    line.extend_from_slice(format!(" {info}\n").as_bytes());
    crate::stdio::write_stdout_bytes(&line);
    Ok(())
}

fn render_blob(b: &BlobInfo) -> String {
    match &b.sha7 {
        Some(sha) => format!("{}: {sha}", b.kind.label()),
        None => b.kind.label().to_owned(),
    }
}

fn emit_porcelain(
    staged: &[DiffEntry],
    unstaged: &[DiffEntry],
    quote_path: bool,
) -> Result<(), StatusError> {
    // Like upstream, a path that is both staged and unstaged is shown
    // with its unstaged change.
    let mut seen: HashSet<&[u8]> = HashSet::new();
    for e in unstaged.iter().chain(staged.iter()) {
        if !seen.insert(e.path_bytes()) {
            continue;
        }
        let mut line = porcelain_line(e, quote_path);
        line.push(b'\n');
        crate::stdio::write_stdout_bytes(&line);
    }
    Ok(())
}

fn porcelain_line(e: &DiffEntry, quote_path: bool) -> Vec<u8> {
    let src = git_quote(&e.src_name_bytes, quote_path);
    let mut line = match e.status {
        'M' => format!(" {} ", e.status),
        _ => format!("{}  ", e.status),
    }
    .into_bytes();
    line.extend_from_slice(&src);
    if matches!(e.status, 'R' | 'C') {
        line.extend_from_slice(b" -> ");
        line.extend_from_slice(&git_quote(e.path_bytes(), quote_path));
    }
    line
}

#[derive(Debug, Serialize)]
struct JsonOutput {
    files: std::collections::BTreeMap<String, JsonEntry>,
}

#[derive(Debug, Serialize)]
struct JsonEntry {
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
}

fn emit_json(
    repo_root: &Path,
    staged: &[DiffEntry],
    unstaged: &[DiffEntry],
    quote_path: bool,
) -> Result<(), StatusError> {
    // JSON holds text, so a name left unquoted with `core.quotepath` off
    // has the bytes that aren't UTF-8 replaced.
    let show = |name: &[u8]| String::from_utf8_lossy(&git_quote(name, quote_path)).into_owned();
    let mut batch = CatFileBatch::spawn(repo_root)?;
    let mut files = std::collections::BTreeMap::new();
    for e in unstaged.iter().chain(staged.iter()) {
        let from = blob_info_from(repo_root, &mut batch, e)?;
        if from.kind != BlobKind::Lfs {
            continue;
        }
        let key = show(e.path_bytes());
        let entry = match e.status {
            'R' | 'C' => JsonEntry {
                status: e.status.to_string(),
                from: Some(show(&e.src_name_bytes)),
            },
            _ => JsonEntry {
                status: e.status.to_string(),
                from: None,
            },
        };
        files.entry(key).or_insert(entry);
    }
    println!("{}", serde_json::to_string(&JsonOutput { files })?);
    Ok(())
}

/// Remove the entries of `b` from `a`, keyed on both blob IDs and the
/// path, as upstream does.
fn subtract(a: &[DiffEntry], b: &[DiffEntry]) -> Vec<DiffEntry> {
    let key = |e: &DiffEntry| {
        let mut key = format!("{}:{}:", e.src_sha, e.dst_sha).into_bytes();
        key.extend_from_slice(e.path_bytes());
        key
    };
    let exclude: HashSet<Vec<u8>> = b.iter().map(key).collect();
    a.iter()
        .filter(|e| !exclude.contains(&key(e)))
        .cloned()
        .collect()
}

/// Make a repo-relative path relative to `cwd`, like upstream's
/// `relativize`.
///
/// The directories the two share are dropped, and each of the others
/// above `cwd` becomes a `..`. From `sub/deep`, `sub/deep/a` shows as `a`
/// and `sub/b` as `../b`. Falls back to the repo-relative path if either
/// directory can't be canonicalized.
fn display_path(cwd: &Path, repo_root: &Path, repo_rel: &[u8]) -> Vec<u8> {
    let (Ok(cwd_abs), Ok(root_abs)) = (cwd.canonicalize(), repo_root.canonicalize()) else {
        return repo_rel.to_vec();
    };
    let Ok(rel_in_repo) = cwd_abs.strip_prefix(&root_abs) else {
        return repo_rel.to_vec();
    };
    let from: Vec<&[u8]> = rel_in_repo
        .components()
        .map(|c| c.as_os_str().as_encoded_bytes())
        .collect();
    relativize(&from, repo_rel)
}

/// The path `to` as seen from the directory with the components `from`,
/// both relative to the same directory.
fn relativize(from: &[&[u8]], to: &[u8]) -> Vec<u8> {
    let to: Vec<&[u8]> = to.split(|&b| b == b'/').collect();
    let shared = from
        .iter()
        .zip(&to)
        .take_while(|(from, to)| from == to)
        .count();
    let mut out = b"../".repeat(from.len() - shared);
    out.extend_from_slice(&to[shared..].join(&b'/'));
    out
}

fn current_head(cwd: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

fn current_branch(cwd: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

/// Classify the source side of a change.
///
/// For an addition, whose source is all zeros, the destination is used,
/// as upstream does.
fn blob_info_from(
    repo_root: &Path,
    batch: &mut CatFileBatch,
    e: &DiffEntry,
) -> Result<BlobInfo, StatusError> {
    let blob_sha = if is_zero_sha(&e.src_sha) {
        &e.dst_sha
    } else {
        &e.src_sha
    };
    blob_info(repo_root, batch, blob_sha, &e.src_name_bytes)
}

/// Classify the destination side of a change.
///
/// An all-zero destination means the working-tree file.
fn blob_info_to(
    repo_root: &Path,
    batch: &mut CatFileBatch,
    e: &DiffEntry,
) -> Result<BlobInfo, StatusError> {
    blob_info(repo_root, batch, &e.dst_sha, e.path_bytes())
}

fn blob_info(
    repo_root: &Path,
    batch: &mut CatFileBatch,
    sha: &str,
    name: &[u8],
) -> Result<BlobInfo, StatusError> {
    if !is_zero_sha(sha) {
        let Some(blob) = batch.read(sha)? else {
            return Ok(BlobInfo {
                kind: BlobKind::Missing,
                sha7: Some("<missing>".to_owned()),
            });
        };
        if let Ok(p) = Pointer::parse(&blob.content) {
            return Ok(BlobInfo {
                kind: BlobKind::Lfs,
                sha7: Some(short(&p.oid.to_string())),
            });
        }
        // Upstream shows the content's SHA-256, not the blob ID.
        let sha = Oid::digest(&blob.content).to_string();
        return Ok(BlobInfo {
            kind: BlobKind::Git,
            sha7: Some(short(&sha)),
        });
    }

    // An all-zero ID means the working-tree file.
    let path = repo_root.join(crate::ref_args::from_bytes(name));
    // Hashed as it's read, so a large file isn't held in memory.
    let hashed = std::fs::File::open(&path).and_then(|mut file| {
        git_lfs_pointer::copy_and_hash(&mut file, &mut std::io::sink())
            .map_err(git_lfs_pointer::CopyError::into_io_error)
    });
    match hashed {
        Ok((oid, _)) => {
            let sha = oid.to_string();
            Ok(BlobInfo {
                kind: BlobKind::File,
                sha7: Some(short(&sha)),
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BlobInfo::deleted()),
        Err(e) if e.kind() == std::io::ErrorKind::IsADirectory => {
            // Replaced by a directory. Upstream shows this as deleted.
            Ok(BlobInfo::deleted())
        }
        Err(e) => Err(e.into()),
    }
}

fn is_zero_sha(sha: &str) -> bool {
    sha.bytes().all(|b| b == b'0')
}

fn short(s: &str) -> String {
    s.chars().take(7).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_zero_sha_handles_lengths() {
        assert!(is_zero_sha("0000000"));
        assert!(is_zero_sha("0000000000000000000000000000000000000000"));
        assert!(!is_zero_sha("0000001"));
        assert!(!is_zero_sha("abc"));
    }

    #[test]
    fn porcelain_modification_has_leading_space() {
        let mut e = DiffEntry::default();
        e.src_sha = "a".into();
        e.dst_sha = "b".into();
        e.status = 'M';
        e.src_name_bytes = b"f.txt".into();
        assert_eq!(porcelain_line(&e, true), b" M f.txt");
    }

    #[test]
    fn porcelain_rename_has_two_paths() {
        let mut e = DiffEntry::default();
        e.src_sha = "a".into();
        e.dst_sha = "b".into();
        e.status = 'R';
        e.similarity = Some(86);
        e.src_name_bytes = b"old".into();
        e.dst_name_bytes = Some(b"n\xffw".into());
        assert_eq!(porcelain_line(&e, true), b"R  old -> \"n\\377w\"");
        assert_eq!(porcelain_line(&e, false), b"R  old -> n\xffw");
    }

    #[test]
    fn subtract_removes_matching_keys_only() {
        let mk = |status: char, src: &str| {
            let mut e = DiffEntry::default();
            e.src_sha = "src".into();
            e.dst_sha = "dst".into();
            e.status = status;
            e.src_name = src.into();
            e.src_name_bytes = src.into();
            e
        };
        let a = vec![mk('M', "a"), mk('M', "b"), mk('M', "c")];
        let b = vec![mk('M', "b")];
        let r = subtract(&a, &b);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].src_name, "a");
        assert_eq!(r[1].src_name, "c");
    }

    #[test]
    fn relativize_drops_shared_directories() {
        let from = |dir: &'static str| -> Vec<&'static [u8]> {
            dir.split('/')
                .filter(|c| !c.is_empty())
                .map(str::as_bytes)
                .collect()
        };
        for (dir, path, shown) in [
            ("", "a.dat", "a.dat"),
            ("", "sub/a.dat", "sub/a.dat"),
            ("sub", "a.dat", "../a.dat"),
            ("sub", "sub/a.dat", "a.dat"),
            ("sub/deep", "sub/deep/a.dat", "a.dat"),
            ("sub/deep", "sub/deep/below/a.dat", "below/a.dat"),
            ("sub/deep", "sub/a.dat", "../a.dat"),
            ("sub/deep", "sub/beside/a.dat", "../beside/a.dat"),
            ("sub/deep", "other/a.dat", "../../other/a.dat"),
            ("sub/deep", "subx/a.dat", "../../subx/a.dat"),
        ] {
            let shown_now = relativize(&from(dir), path.as_bytes());
            assert_eq!(shown_now, shown.as_bytes(), "{path} from {dir:?}");
        }
    }
}

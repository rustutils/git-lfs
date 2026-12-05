//! Run and parse `git diff-index`.
//!
//! [`diff_index`] lists how the index or the working tree differs from a
//! commit. `git lfs status` uses it.

use std::path::Path;
use std::process::Command;

use crate::{CommandError, Error};

/// One changed path from [`diff_index`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct DiffEntry {
    /// Object ID on the commit side, all zeros if the path is new.
    pub src_sha: String,
    /// Object ID on the index or working tree side.
    ///
    /// All zeros if the path was deleted, or if the working tree content
    /// differs from the index and git hasn't hashed it.
    pub dst_sha: String,
    /// Status letter, such as `M` for modified or `R` for renamed.
    pub status: char,
    /// Similarity score in percent, for a rename or copy.
    pub similarity: Option<u16>,
    /// Path on the commit side, with any bytes that aren't UTF-8
    /// replaced.
    pub src_name: String,
    /// New path, for a rename or copy, with any bytes that aren't UTF-8
    /// replaced.
    pub dst_name: Option<String>,
    /// [`src_name`](Self::src_name) with its bytes.
    pub src_name_bytes: Vec<u8>,
    /// [`dst_name`](Self::dst_name) with its bytes.
    pub dst_name_bytes: Option<Vec<u8>>,
}

impl DiffEntry {
    /// The path after the change: [`dst_name`](Self::dst_name) for a rename
    /// or copy, [`src_name`](Self::src_name) otherwise.
    pub fn path(&self) -> &str {
        self.dst_name.as_deref().unwrap_or(&self.src_name)
    }

    /// [`path`](Self::path) with its bytes.
    pub fn path_bytes(&self) -> &[u8] {
        self.dst_name_bytes
            .as_deref()
            .unwrap_or(&self.src_name_bytes)
    }
}

/// Compare `refname` with the index, or with the working tree.
///
/// Runs `git diff-index -M -z`. With `cached`, this compares against the
/// index, which shows staged changes. Without it, this compares against
/// the working tree, which shows staged and unstaged changes together.
/// `-M` detects renames like upstream's `git lfs status`.
///
/// Without `cached`, this first refreshes the index with `git
/// update-index -q --refresh`, so a file whose timestamps or permissions
/// changed but whose content didn't isn't reported.
pub fn diff_index(cwd: &Path, refname: &str, cached: bool) -> Result<Vec<DiffEntry>, Error> {
    diff_index_command(cwd, refname, cached).map_err(|source| Error::DiffIndex {
        reference: refname.to_owned(),
        source,
    })
}

/// [`diff_index`], with the error from the `git` command it runs.
fn diff_index_command(
    cwd: &Path,
    refname: &str,
    cached: bool,
) -> Result<Vec<DiffEntry>, CommandError> {
    if !cached {
        // Best effort: if the index can't be written, such as while
        // another Git command holds its lock, diff-index still works.
        let _ = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(["update-index", "-q", "--refresh"])
            .output();
    }
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd).args(["diff-index", "-M", "-z"]);
    if cached {
        command.arg("--cached");
    }
    command.arg(refname);
    let out = crate::error::checked_output(&mut command)?;
    parse(&out.stdout).map_err(|what| CommandError::unexpected(&command, what))
}

/// One record of `git diff-index -z` output, before its names are
/// decoded.
pub(crate) struct RawEntry<'a> {
    pub dst_mode: &'a str,
    pub src_sha: &'a str,
    pub dst_sha: &'a str,
    pub status: char,
    pub similarity: Option<u16>,
    pub src_name: &'a [u8],
    /// The new path, for a rename or copy.
    pub dst_name: Option<&'a [u8]>,
}

impl RawEntry<'_> {
    /// The path after the change.
    pub fn path(&self) -> &[u8] {
        self.dst_name.unwrap_or(self.src_name)
    }
}

/// Split `git diff-index -z` output into records.
///
/// Each record is `:<src-mode> <dst-mode> <src-sha> <dst-sha> <status>`,
/// then a NUL and the path, then for a rename or copy another NUL and the
/// new path. Each record ends in NUL.
pub(crate) fn parse_raw(bytes: &[u8]) -> Result<Vec<RawEntry<'_>>, String> {
    // Drop the final NUL so splitting doesn't yield an empty last token.
    let trimmed = bytes.strip_suffix(b"\0").unwrap_or(bytes);
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let mut tokens = trimmed.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(meta) = tokens.next() {
        let meta_s = std::str::from_utf8(meta).map_err(|e| format!("non-utf8 metadata: {e}"))?;
        let body = meta_s
            .strip_prefix(':')
            .ok_or_else(|| format!("missing ':' in {meta_s:?}"))?;
        let parts: Vec<&str> = body.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!(
                "expected 5 metadata fields in {meta_s:?}, got {}",
                parts.len()
            ));
        }
        let status_field = parts[4];
        let status = status_field
            .chars()
            .next()
            .ok_or_else(|| format!("empty status in {meta_s:?}"))?;
        let similarity = status_field.get(1..).and_then(|n| n.parse::<u16>().ok());

        let src_name = tokens
            .next()
            .ok_or_else(|| format!("missing src name for {meta_s:?}"))?;
        let dst_name = if matches!(status, 'R' | 'C') {
            Some(
                tokens
                    .next()
                    .ok_or_else(|| format!("missing dst name for {status} record {meta_s:?}"))?,
            )
        } else {
            None
        };

        entries.push(RawEntry {
            dst_mode: parts[1],
            src_sha: parts[2],
            dst_sha: parts[3],
            status,
            similarity,
            src_name,
            dst_name,
        });
    }
    Ok(entries)
}

/// Parse `git diff-index -z` output.
fn parse(bytes: &[u8]) -> Result<Vec<DiffEntry>, String> {
    let lossy = |name: &[u8]| String::from_utf8_lossy(name).into_owned();
    Ok(parse_raw(bytes)?
        .into_iter()
        .map(|raw| DiffEntry {
            src_sha: raw.src_sha.to_owned(),
            dst_sha: raw.dst_sha.to_owned(),
            status: raw.status,
            similarity: raw.similarity,
            src_name: lossy(raw.src_name),
            dst_name: raw.dst_name.map(lossy),
            src_name_bytes: raw.src_name.to_vec(),
            dst_name_bytes: raw.dst_name.map(<[u8]>::to_vec),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_input() {
        assert!(parse(b"").unwrap().is_empty());
        assert!(parse(b"\0").unwrap().is_empty());
    }

    #[test]
    fn parse_modification() {
        let raw = b":100644 100644 abc 123 M\0file.txt\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.src_sha, "abc");
        assert_eq!(e.dst_sha, "123");
        assert_eq!(e.status, 'M');
        assert_eq!(e.similarity, None);
        assert_eq!(e.src_name, "file.txt");
        assert_eq!(e.dst_name, None);
    }

    #[test]
    fn parse_addition_has_zero_src_sha() {
        let raw = b":000000 100644 0000000 1234567 A\0new.bin\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries[0].status, 'A');
        assert_eq!(entries[0].src_sha, "0000000");
        assert_eq!(entries[0].dst_sha, "1234567");
    }

    #[test]
    fn parse_rename_with_score_and_two_paths() {
        let raw = b":100644 100644 abc 123 R86\0old/path.txt\0new/path.txt\0";
        let entries = parse(raw).unwrap();
        let e = &entries[0];
        assert_eq!(e.status, 'R');
        assert_eq!(e.similarity, Some(86));
        assert_eq!(e.src_name, "old/path.txt");
        assert_eq!(e.dst_name.as_deref(), Some("new/path.txt"));
        assert_eq!(e.path(), "new/path.txt");
    }

    #[test]
    fn parse_multiple_records() {
        let raw = b":100644 100644 a 1 M\0a.txt\0\
                   :100644 100644 b 2 M\0b.txt\0\
                   :100644 100644 c 3 R100\0c.txt\0d.txt\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].src_name, "a.txt");
        assert_eq!(entries[1].src_name, "b.txt");
        assert_eq!(entries[2].status, 'R');
        assert_eq!(entries[2].dst_name.as_deref(), Some("d.txt"));
    }

    #[test]
    fn parse_path_with_embedded_special_chars() {
        // With -z, paths are emitted raw, including newlines and tabs
        // that would normally be quote-escaped without -z.
        let raw = b":100644 100644 a 1 M\0name with\nnewline\0";
        let entries = parse(raw).unwrap();
        assert_eq!(entries[0].src_name, "name with\nnewline");
    }

    #[test]
    fn parse_missing_colon_errors() {
        let raw = b"100644 100644 a 1 M\0file\0";
        assert!(parse(raw).is_err());
    }

    #[test]
    fn parse_truncated_record_errors() {
        // Status R, but no dst name follows, so it's malformed.
        let raw = b":100644 100644 a 1 R86\0only-src\0";
        assert!(parse(raw).is_err());
    }

    #[test]
    fn diff_index_against_real_repo_finds_staged_modification() {
        use crate::tests::commit_helper::*;
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"first");
        // Modify and stage.
        std::fs::write(repo.path().join("a.txt"), b"second").unwrap();
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["add", "a.txt"])
            .status()
            .unwrap();

        let staged = diff_index(repo.path(), "HEAD", true).unwrap();
        assert_eq!(staged.len(), 1, "{staged:?}");
        assert_eq!(staged[0].status, 'M');
        assert_eq!(staged[0].src_name, "a.txt");

        // diff_index without --cached compares HEAD with the working
        // tree, so this includes the staged change. The caller is
        // responsible for deduping (which `status` does).
        let unstaged = diff_index(repo.path(), "HEAD", false).unwrap();
        assert_eq!(unstaged.len(), 1);
    }

    #[test]
    fn diff_index_ignores_a_stat_only_change() {
        use crate::tests::commit_helper::*;
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"same");
        // An mtime older than the index's isn't racy, so without a
        // refresh Git reports the file as modified without reading it.
        let f = std::fs::File::options()
            .write(true)
            .open(repo.path().join("a.txt"))
            .unwrap();
        f.set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000),
        )
        .unwrap();
        drop(f);

        let unstaged = diff_index(repo.path(), "HEAD", false).unwrap();
        assert!(unstaged.is_empty(), "{unstaged:?}");
    }
}

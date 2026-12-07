//! List the objects reachable from some refs but not others.
//!
//! [`rev_list`] runs `git rev-list --objects` and returns every commit,
//! tree, and blob it prints. [`scanner`](crate::scanner) uses it to find
//! the blobs that might be LFS pointers.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{CommandError, Error};

/// One object printed by `git rev-list --objects`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RevListEntry {
    /// Object ID in hex.
    pub oid: String,
    /// Path of a tree or blob, `None` for a commit.
    ///
    /// A root tree has an empty name. The path needn't be UTF-8.
    pub name: Option<PathBuf>,
}

/// List the objects reachable from `include` but not from `exclude`.
///
/// Runs `git rev-list --objects --do-walk --stdin`, writing the refs to
/// stdin so a long list can't overflow the command line. Entries come in
/// the order git prints them. Git's stderr goes to ours, so on failure the
/// returned error only has the exit status.
pub fn rev_list(
    cwd: &Path,
    include: &[&str],
    exclude: &[&str],
) -> Result<Vec<RevListEntry>, Error> {
    rev_list_with_args(cwd, include, exclude, &[])
}

/// [`rev_list`] with extra arguments placed before `--stdin`.
///
/// Arguments passed here, unlike refs, show up in the `GIT_TRACE` output.
/// `t-pre-push.sh` checks the trace for `--not --remotes=origin`.
pub fn rev_list_with_args(
    cwd: &Path,
    include: &[&str],
    exclude: &[&str],
    extra_cmdline_args: &[&str],
) -> Result<Vec<RevListEntry>, Error> {
    rev_list_with_args_command(cwd, include, exclude, extra_cmdline_args).map_err(|source| {
        Error::ListObjects {
            refs: include.iter().map(|r| (*r).to_owned()).collect(),
            source,
        }
    })
}

/// [`rev_list_with_args`], with the error from the `git` command it runs.
fn rev_list_with_args_command(
    cwd: &Path,
    include: &[&str],
    exclude: &[&str],
    extra_cmdline_args: &[&str],
) -> Result<Vec<RevListEntry>, CommandError> {
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd);
    command.args(["rev-list", "--objects", "--do-walk"]);
    command.args(extra_cmdline_args);
    command.args(["--stdin", "--"]);
    // Inherit stderr so `GIT_TRACE` output reaches the user, which
    // t-pre-push.sh relies on. The cost is that git's error message
    // doesn't make it into our error.
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| CommandError::spawn(&command, e))?;
    let io = |e| CommandError::io(&command, e);

    {
        let mut stdin = child.stdin.take().expect("piped");
        for r in include {
            writeln!(stdin, "{r}").map_err(io)?;
        }
        for r in exclude {
            writeln!(stdin, "^{r}").map_err(io)?;
        }
        // Close stdin so rev-list starts walking.
    }

    let stdout = child.stdout.take().expect("piped");
    let mut entries = Vec::new();
    for line in BufReader::new(stdout).split(b'\n') {
        let line = line.map_err(io)?;
        if line.is_empty() {
            continue;
        }
        entries.push(parse_line(&line));
    }

    let status = child.wait().map_err(io)?;
    if !status.success() {
        // Its stderr went to the user's terminal.
        return Err(CommandError::exited(&command, status.code(), ""));
    }
    Ok(entries)
}

fn parse_line(line: &[u8]) -> RevListEntry {
    let (oid, name) = match line.iter().position(|b| *b == b' ') {
        Some(space) => (&line[..space], Some(&line[space + 1..])),
        None => (line, None),
    };
    RevListEntry {
        oid: String::from_utf8_lossy(oid).into_owned(),
        name: name.map(crate::path_from_bytes),
    }
}

/// The commits that `include` reaches and `exclude` doesn't, newest
/// first.
pub fn commits(
    cwd: &Path,
    include: &[OsString],
    exclude: &[OsString],
) -> Result<Vec<String>, CommandError> {
    let mut command = Command::new("git");
    command.arg("-C").arg(cwd).arg("rev-list");
    command.args(include);
    command.args(exclude.iter().map(|r| {
        let mut not = OsString::from("^");
        not.push(r);
        not
    }));
    command.arg("--");
    let out = crate::error::checked_output(&mut command)?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect())
}

/// Every path changed by a commit that `include` reaches, and that
/// `exclude` and the revisions `extra` selects don't. Sorted, with each
/// path once.
///
/// `extra` goes after `--not`, like `exclude`, and may hold options such
/// as `--remotes=origin`. Bytes that aren't UTF-8 are replaced.
pub fn changed_paths(
    cwd: &Path,
    include: &[&str],
    exclude: &[&str],
    extra: &[&str],
) -> Result<Vec<String>, CommandError> {
    if include.is_empty() {
        return Ok(Vec::new());
    }
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(["log", "-z", "--pretty=format:", "--name-only"])
        .args(include);
    if !exclude.is_empty() {
        command.arg("--not").args(exclude);
    }
    // So a file named like a ref isn't taken as a path.
    command.args(extra).arg("--");
    let out = crate::error::checked_output(&mut command)?;
    let paths: BTreeSet<String> = out
        .stdout
        .split(|&b| b == 0)
        .map(|raw| String::from_utf8_lossy(raw).trim().to_owned())
        .filter(|path| !path.is_empty())
        .collect();
    Ok(paths.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::commit_helper::*;

    #[test]
    fn parse_line_commit_only() {
        let e = parse_line(b"1234567");
        assert_eq!(e.oid, "1234567");
        assert!(e.name.is_none());
    }

    #[test]
    fn parse_line_blob_with_path() {
        let e = parse_line(b"1234567 path/to/file.bin");
        assert_eq!(e.oid, "1234567");
        assert_eq!(e.name.as_deref(), Some(Path::new("path/to/file.bin")));
    }

    #[test]
    fn rev_list_empty_include_returns_nothing() {
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"hello");
        let entries = rev_list(repo.path(), &[], &[]).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn rev_list_one_commit_yields_commit_tree_and_blob() {
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"hello");
        let entries = rev_list(repo.path(), &["HEAD"], &[]).unwrap();

        // We expect one commit, one root tree, one blob. Order is
        // git-defined but: commit comes first, then the tree, then blobs.
        assert_eq!(entries.len(), 3, "{entries:?}");
        assert!(entries[0].name.is_none(), "commit has no name");
        let blob = entries
            .iter()
            .find(|e| e.name.as_deref() == Some(Path::new("a.txt")));
        assert!(blob.is_some(), "no blob with path 'a.txt' in {entries:?}");
    }

    #[test]
    fn rev_list_excludes_filter_ancestors() {
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"first");
        let first = head_oid(&repo);
        commit_file(&repo, "b.txt", b"second");

        // include=HEAD, exclude=first: only the second commit, its tree,
        // and the new blob (a.txt is unchanged so not re-emitted).
        let entries = rev_list(repo.path(), &["HEAD"], &[&first]).unwrap();
        let blobs: Vec<_> = entries.iter().filter_map(|e| e.name.as_deref()).collect();
        assert!(blobs.contains(&Path::new("b.txt")), "{entries:?}");
        assert!(!blobs.contains(&Path::new("a.txt")), "{entries:?}");
    }

    #[test]
    fn rev_list_unknown_ref_errors() {
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"x");
        // We only inspect that it failed. Stderr goes to the parent (so
        // `GIT_TRACE=1` users see git's error directly), which means our
        // wrapped message doesn't carry git's text.
        let err = rev_list(repo.path(), &["does-not-exist"], &[]).unwrap_err();
        assert!(
            matches!(err.failure(), Some(crate::CommandFailure::Exited { .. })),
            "got {err:?}"
        );
    }
}

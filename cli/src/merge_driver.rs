//! `git lfs merge-driver`: a Git merge driver for LFS files.
//!
//! It's configured as `merge.lfs.driver`, with Git's `%O`, `%A`, and `%B`
//! files passed as `--ancestor`, `--current`, and `--other`. Each input
//! that is a pointer is smudged into a temporary file, downloading the
//! object if needed. Other inputs are copied as they are. The merge
//! program runs under `sh -c` on those files and writes to a fourth one,
//! `%D`, which is then cleaned into a pointer at `--output`.
//!
//! The merge program's exit code is returned, since a nonzero code means
//! there were conflicts.

use crate::error::{FileAction, FileError};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::Command;

use git_lfs_filter::{ExtensionCommands, FetchError, SmudgeError, clean, smudge_with_fetch};
use git_lfs_pointer::Pointer;
use git_lfs_store::Store;
use tempfile::NamedTempFile;

use crate::fetcher::LfsFetcher;

const DEFAULT_PROGRAM: &str = "git merge-file --stdout --marker-size=%L %A %O %B >%D";

#[derive(Debug, thiserror::Error)]
pub enum MergeDriverError {
    #[error(transparent)]
    Fetcher(#[from] crate::fetcher::FetcherError),
    #[error(transparent)]
    File(#[from] crate::error::FileError),
    /// The merge program couldn't be started.
    #[error("can't run the merge program")]
    Program(#[source] io::Error),
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    #[error(transparent)]
    Smudge(#[from] SmudgeError),
    #[error(transparent)]
    Clean(#[from] git_lfs_filter::CleanError),
    #[error("fetch failed: {0}")]
    Fetch(#[source] FetchError),
    #[error("the --ancestor, --current, --other, and --output options are mandatory")]
    MissingOptions,
}

pub struct MergeDriverOpts<'a> {
    pub ancestor: Option<&'a str>,
    pub current: Option<&'a str>,
    pub other: Option<&'a str>,
    pub output: Option<&'a str>,
    pub program: Option<&'a str>,
    pub marker_size: u32,
}

pub fn run<'a>(
    repo: &git_lfs_git::Repo,
    opts: &MergeDriverOpts<'a>,
) -> Result<u8, MergeDriverError> {
    // An empty value counts as missing, as in upstream.
    let given = |v: Option<&'a str>| v.filter(|v| !v.is_empty());
    let (ancestor, current, other, output) = match (
        given(opts.ancestor),
        given(opts.current),
        given(opts.other),
        given(opts.output),
    ) {
        (Some(o), Some(a), Some(b), Some(out)) => (o, a, b, out),
        _ => return Err(MergeDriverError::MissingOptions),
    };

    let store = crate::open_store_with_alternates(repo)?;
    let extensions = ExtensionCommands::from_config(repo.config());
    let fetcher = LfsFetcher::from_repo(repo, &store)?;

    let tmp_dir = store.tmp_dir();
    fs::create_dir_all(&tmp_dir).map_err(FileError::at(FileAction::CreateDir, &tmp_dir))?;

    // The temporary files are deleted when these guards drop.
    let a_tmp = resolve_input(&tmp_dir, "A", current, &store, &fetcher, &extensions)?;
    let o_tmp = resolve_input(&tmp_dir, "O", ancestor, &store, &fetcher, &extensions)?;
    let b_tmp = resolve_input(&tmp_dir, "B", other, &store, &fetcher, &extensions)?;
    let d_tmp =
        NamedTempFile::new_in(&tmp_dir).map_err(FileError::at(FileAction::CreateTemp, &tmp_dir))?;

    let mut specifiers: HashMap<char, String> = HashMap::new();
    specifiers.insert('A', a_tmp.path().display().to_string());
    specifiers.insert('O', o_tmp.path().display().to_string());
    specifiers.insert('B', b_tmp.path().display().to_string());
    specifiers.insert('D', d_tmp.path().display().to_string());
    specifiers.insert('L', opts.marker_size.to_string());

    let program = opts.program.unwrap_or(DEFAULT_PROGRAM);
    let formatted = format_percent_sequences(program, &specifiers);

    let status = Command::new("sh")
        .args(["-c", &formatted])
        .status()
        .map_err(MergeDriverError::Program)?;
    // A nonzero exit means conflicts. The output, conflict markers and
    // all, is still cleaned and written.
    let exit_status = status.code().unwrap_or(1) as u8;

    let mut input =
        File::open(d_tmp.path()).map_err(FileError::at(FileAction::Read, d_tmp.path()))?;
    let out_file = File::create(output).map_err(FileError::at(FileAction::Create, output))?;
    let mut output_writer = BufWriter::new(out_file);
    // Extensions get the `--current` path as `%f`, since that's the file
    // Git writes the result to.
    clean(
        &store,
        &mut input,
        &mut output_writer,
        Path::new(current),
        &extensions,
    )?;
    output_writer
        .flush()
        .map_err(FileError::at(FileAction::Write, output))?;

    Ok(exit_status)
}

/// Copy one of Git's merge inputs into a temporary file in `tmp_dir`,
/// smudging it first if it's a pointer.
fn resolve_input(
    tmp_dir: &Path,
    tag: &str,
    path: &str,
    store: &Store,
    fetcher: &LfsFetcher,
    extensions: &[ExtensionCommands],
) -> Result<NamedTempFile, MergeDriverError> {
    let tmp = tempfile::Builder::new()
        .prefix(&format!("merge-driver-{tag}-"))
        .tempfile_in(tmp_dir)
        .map_err(FileError::at(FileAction::CreateTemp, tmp_dir))?;

    // Smudge copies content that isn't a pointer as it is.
    let mut src = File::open(path).map_err(FileError::at(FileAction::Read, path))?;
    let mut dst =
        File::create(tmp.path()).map_err(FileError::at(FileAction::Create, tmp.path()))?;
    let res = smudge_with_fetch(
        store,
        &mut src,
        &mut dst,
        Path::new(path),
        extensions,
        |p: &Pointer| fetcher.fetch(p),
    );
    match res {
        Ok(_) => {}
        Err(SmudgeError::FetchFailed { source, .. }) => {
            return Err(MergeDriverError::Fetch(source));
        }
        Err(e) => return Err(e.into()),
    }
    dst.flush()
        .map_err(FileError::at(FileAction::Write, tmp.path()))?;
    Ok(tmp)
}

/// Replace each `%X` in `pattern` with the shell-quoted `replacements[X]`.
///
/// `%%` becomes `%`, and an unknown `%X` is dropped, like upstream's
/// `subprocess.FormatPercentSequences`.
fn format_percent_sequences(pattern: &str, replacements: &HashMap<char, String>) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some(key) => {
                if let Some(val) = replacements.get(&key) {
                    out.push_str(&git_lfs_creds::shell_quote(val));
                }
            }
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_substitution_simple() {
        let mut r = HashMap::new();
        r.insert('A', "alpha".to_owned());
        r.insert('B', "beta".to_owned());
        assert_eq!(
            format_percent_sequences("merge %A and %B", &r),
            "merge alpha and beta"
        );
    }

    #[test]
    fn percent_substitution_quotes_unsafe() {
        let mut r = HashMap::new();
        r.insert('A', "/tmp/foo bar".to_owned());
        assert_eq!(format_percent_sequences("cat %A", &r), "cat '/tmp/foo bar'");
    }

    #[test]
    fn percent_substitution_escapes_single_quote() {
        let mut r = HashMap::new();
        r.insert('A', "it's".to_owned());
        assert_eq!(format_percent_sequences("%A", &r), "'it'\\''s'");
    }

    #[test]
    fn double_percent_is_literal() {
        let mut r = HashMap::new();
        r.insert('A', "x".to_owned());
        assert_eq!(format_percent_sequences("100%% done %A", &r), "100% done x");
    }

    #[test]
    fn unknown_specifier_dropped() {
        let r = HashMap::new();
        assert_eq!(format_percent_sequences("foo %Z bar", &r), "foo  bar");
    }
}

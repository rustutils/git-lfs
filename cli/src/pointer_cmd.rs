//! `git lfs pointer`: build a pointer for a file, or check one.
//!
//! - `--check` with `--file` or `--stdin` exits 0 for a pointer and 1 for
//!   anything else. With `--strict`, a pointer that isn't canonical exits 2.
//! - `--file` prints the pointer for a file, through the configured
//!   extensions unless `--no-extensions` is given.
//! - `--pointer` or `--stdin` parses a pointer and echoes it to stderr.
//!   Given with `--file`, the two pointers are compared by Git blob ID.
//!
//! t-pointer.sh checks which stream each line goes to and in what order.

use crate::error::{FileAction, FileError};
use std::io::{Read, Write};
use std::path::PathBuf;

use git_lfs_filter::{CleanError, ExtensionCommands, build_pointer_with_extensions};
use git_lfs_pointer::{CopyError, Pointer, copy_and_hash};
use sha1::{Digest, Sha1};
use sha2::Sha256;

#[derive(Debug, thiserror::Error)]
pub enum PointerError {
    #[error(transparent)]
    File(#[from] crate::error::FileError),
    #[error("can't write to standard error")]
    Stderr(#[source] std::io::Error),
    #[error("can't read standard input")]
    Stdin(#[source] std::io::Error),
    #[error(transparent)]
    Clean(#[from] CleanError),
    #[error("cannot combine --strict with --no-strict")]
    StrictWithNoStrict,
    #[error("cannot combine --check with --pointer")]
    CheckWithPointer,
    #[error("with --check, --file cannot be combined with --stdin")]
    CheckFileWithStdin,
    #[error("must specify either --file or --stdin with --check")]
    CheckWithoutInput,
}

#[derive(Debug, Default)]
pub struct Options {
    pub file: Option<PathBuf>,
    pub pointer: Option<PathBuf>,
    pub stdin: bool,
    pub check: bool,
    pub strict: bool,
    pub no_strict: bool,
    /// `--no-extensions`: build the `--file` pointer without extensions.
    pub no_extensions: bool,
    /// The configured extensions. Empty outside a repository.
    pub extensions: Vec<ExtensionCommands>,
}

/// Run the command and return the exit code.
///
/// The code is 1 if the pointers don't match, a pointer can't be parsed, or
/// there's nothing to do, and 2 if `--check --strict` finds a pointer that
/// isn't canonical.
pub fn run(repo: &git_lfs_git::Repo, opts: &Options) -> Result<i32, PointerError> {
    if opts.check {
        return run_check(opts);
    }

    // Blob IDs are printed only when there are two pointers to compare.
    let comparing = opts.file.is_some() && (opts.pointer.is_some() || opts.stdin);

    let mut something = false;
    let mut built_oid: Option<String> = None;

    let stderr = std::io::stderr();

    // Only extensions with a clean command change the pointer.
    let use_extensions =
        !opts.no_extensions && opts.extensions.iter().any(|e| !e.clean.trim().is_empty());

    if let Some(path) = &opts.file {
        something = true;
        let pointer = if use_extensions {
            let mut file = match std::fs::File::open(path) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("open {}: {}", path.display(), e);
                    return Ok(1);
                }
            };
            let leaf = std::path::Path::new(path.file_name().unwrap_or_default());
            build_pointer_with_extensions(&mut file, leaf, &opts.extensions, &std::env::temp_dir())?
        } else {
            // Hashed as it's read, so a large file isn't held in memory.
            let hashed = std::fs::File::open(path).and_then(|mut file| {
                copy_and_hash(&mut file, &mut std::io::sink()).map_err(CopyError::into_io_error)
            });
            match hashed {
                Ok((oid, size)) => Pointer::new(oid, size),
                Err(e) => {
                    // The format of Go's `os.Open` errors.
                    eprintln!("open {}: {}", path.display(), e);
                    return Ok(1);
                }
            }
        };
        let encoded = pointer.encode();

        // Flush before switching streams, so output merged with `2>&1`
        // keeps its order.
        let mut e = stderr.lock();
        writeln!(e, "Git LFS pointer for {}", path.display()).map_err(PointerError::Stderr)?;
        if use_extensions {
            writeln!(
                e,
                "warning: Using LFS extensions, use --no-extensions for a plain pointer."
            )
            .map_err(PointerError::Stderr)?;
        }
        writeln!(e).map_err(PointerError::Stderr)?;
        e.flush().map_err(PointerError::Stderr)?;
        print!("{encoded}");
        crate::stdio::flush_stdout();
        if comparing {
            // The extra blank line separates this from the next section.
            let blob_oid = git_blob_oid(repo, encoded.as_bytes());
            writeln!(e).map_err(PointerError::Stderr)?;
            writeln!(e, "Git blob OID: {blob_oid}").map_err(PointerError::Stderr)?;
            writeln!(e).map_err(PointerError::Stderr)?;
            e.flush().map_err(PointerError::Stderr)?;
            built_oid = Some(blob_oid);
        }
    }

    // The pointer to echo, and what to call it.
    let given = if let Some(path) = &opts.pointer {
        if opts.stdin {
            // Upstream prints this and exits 1, like a pointer it can't
            // read, not as a usage error.
            eprintln!("cannot read from STDIN and --pointer");
            return Ok(1);
        }
        match std::fs::read(path) {
            Ok(bytes) => Some((path.display().to_string(), bytes)),
            Err(e) => {
                eprintln!("open {}: {}", path.display(), e);
                return Ok(1);
            }
        }
    } else if opts.stdin {
        if !crate::filter_cmd::require_stdin("The --stdin flag expects a pointer file from STDIN.")
        {
            return Ok(1);
        }
        let mut bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut bytes)
            .map_err(PointerError::Stdin)?;
        Some(("STDIN".to_owned(), bytes))
    } else {
        None
    };
    let mut compared_oid: Option<String> = None;
    let mut compared_has_extensions = false;
    if let Some((name, bytes)) = given {
        something = true;
        let Some(section) = emit_compared_section(repo, &stderr, &name, &bytes, comparing)
            .map_err(PointerError::Stderr)?
        else {
            return Ok(1);
        };
        compared_oid = section.blob_oid;
        compared_has_extensions = section.has_extensions;
    }

    if comparing
        && let (Some(a), Some(b)) = (&built_oid, &compared_oid)
        && a != b
    {
        let mut e = stderr.lock();
        writeln!(e).map_err(PointerError::Stderr)?;
        writeln!(e, "Pointers do not match").map_err(PointerError::Stderr)?;
        if use_extensions || compared_has_extensions {
            writeln!(e, "note: Mismatch may be due to differing LFS extensions.")
                .map_err(PointerError::Stderr)?;
        }
        e.flush().map_err(PointerError::Stderr)?;
        return Ok(1);
    }

    if !something {
        let mut e = stderr.lock();
        writeln!(e, "Nothing to do!").map_err(PointerError::Stderr)?;
        e.flush().map_err(PointerError::Stderr)?;
        return Ok(1);
    }
    Ok(0)
}

/// What [`emit_compared_section`] found in a pointer.
struct Compared {
    has_extensions: bool,
    /// The pointer's Git blob ID, when comparing.
    blob_oid: Option<String>,
}

/// Print the `Pointer from <name>` section to stderr.
///
/// The input is echoed only if it parses. Otherwise an error is printed
/// in its place, and `None` returned.
fn emit_compared_section(
    repo: &git_lfs_git::Repo,
    stderr: &std::io::Stderr,
    name: &str,
    bytes: &[u8],
    comparing: bool,
) -> std::io::Result<Option<Compared>> {
    let mut e = stderr.lock();
    writeln!(e, "Pointer from {name}")?;
    writeln!(e)?;
    let Ok(parsed) = Pointer::parse(bytes) else {
        // No trailing newline: t-pointer.sh compares with `printf %s`.
        write!(e, "Pointer file error: invalid header")?;
        e.flush()?;
        return Ok(None);
    };
    e.write_all(bytes)?;
    let blob_oid = if comparing {
        let oid = git_blob_oid(repo, bytes);
        writeln!(e)?;
        writeln!(e, "Git blob OID: {oid}")?;
        Some(oid)
    } else {
        None
    };
    e.flush()?;
    Ok(Some(Compared {
        has_extensions: !parsed.extensions.is_empty(),
        blob_oid,
    }))
}

/// The Git blob ID of `content`, as `git hash-object` gives it in `repo`:
/// SHA-256 in a SHA-256 repository, and SHA-1 in any other and outside a
/// repository.
fn git_blob_oid(repo: &git_lfs_git::Repo, content: &[u8]) -> String {
    static SHA256_REPOSITORY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let sha256 = *SHA256_REPOSITORY.get_or_init(|| git_lfs_git::object::uses_sha256(repo));
    blob_oid(content, sha256)
}

/// The Git blob ID of `content`, with SHA-256 or SHA-1.
fn blob_oid(content: &[u8], sha256: bool) -> String {
    fn hex<D: Digest>(content: &[u8]) -> String {
        let mut hasher = D::new();
        hasher.update(format!("blob {}\0", content.len()));
        hasher.update(content);
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
    if sha256 {
        hex::<Sha256>(content)
    } else {
        hex::<Sha1>(content)
    }
}

fn run_check(opts: &Options) -> Result<i32, PointerError> {
    if opts.strict && opts.no_strict {
        return Err(PointerError::StrictWithNoStrict);
    }
    if opts.pointer.is_some() {
        return Err(PointerError::CheckWithPointer);
    }
    let bytes = match (&opts.file, opts.stdin) {
        (Some(_), true) => {
            return Err(PointerError::CheckFileWithStdin);
        }
        (Some(path), false) => {
            std::fs::read(path).map_err(FileError::at(FileAction::Read, path))?
        }
        (None, true) => {
            let mut buf = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buf)
                .map_err(PointerError::Stdin)?;
            buf
        }
        (None, false) => {
            return Err(PointerError::CheckWithoutInput);
        }
    };
    match Pointer::parse(&bytes) {
        Ok(p) => {
            if opts.strict && !p.canonical {
                Ok(2)
            } else {
                Ok(0)
            }
        }
        Err(_) => Ok(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn check_valid_pointer_returns_zero() {
        let p = Pointer::new(git_lfs_pointer::Oid::EMPTY, 0).encode();
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("p.txt");
        std::fs::write(&path, &p).unwrap();
        let opts = Options {
            check: true,
            file: Some(path),
            ..Default::default()
        };
        assert_eq!(run_check(&opts).unwrap(), 0);
    }

    #[test]
    fn check_invalid_returns_one() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("p.txt");
        std::fs::write(&path, b"not a pointer").unwrap();
        let opts = Options {
            check: true,
            file: Some(path),
            ..Default::default()
        };
        assert_eq!(run_check(&opts).unwrap(), 1);
    }

    #[test]
    fn check_strict_returns_two_for_noncanonical() {
        let oid = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";
        let noncanon =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 12345");

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("p.txt");
        std::fs::write(&path, noncanon.as_bytes()).unwrap();
        let opts = Options {
            check: true,
            strict: true,
            file: Some(path),
            ..Default::default()
        };
        assert_eq!(run_check(&opts).unwrap(), 2);
    }

    #[test]
    fn check_strict_and_no_strict_combined_errors() {
        let opts = Options {
            check: true,
            strict: true,
            no_strict: true,
            file: Some(PathBuf::from("/dev/null")),
            ..Default::default()
        };
        let err = run_check(&opts).unwrap_err();
        assert!(matches!(err, PointerError::StrictWithNoStrict));
    }

    #[test]
    fn check_with_pointer_flag_errors() {
        let opts = Options {
            check: true,
            pointer: Some(PathBuf::from("/dev/null")),
            file: Some(PathBuf::from("/dev/null")),
            ..Default::default()
        };
        let err = run_check(&opts).unwrap_err();
        assert!(matches!(err, PointerError::CheckWithPointer), "got {err:?}");
    }

    #[test]
    fn check_neither_file_nor_stdin_errors() {
        let opts = Options {
            check: true,
            ..Default::default()
        };
        let err = run_check(&opts).unwrap_err();
        assert!(
            matches!(err, PointerError::CheckWithoutInput),
            "got {err:?}"
        );
    }

    #[test]
    fn git_blob_oid_matches_known_value() {
        // `printf hello | git hash-object --stdin`
        let oid = blob_oid(b"hello", false);
        assert_eq!(oid, "b6fc4c620b67d95f953a5c1c1230aaab5db5a1b0");
    }

    #[test]
    fn blob_oid_matches_known_sha256_value() {
        // The same, in a repository made with `--object-format=sha256`.
        assert_eq!(
            blob_oid(b"hello", true),
            "8aec4e4876f854f688d0ebfc8f37598f38e5fd6903cccc850ca36591175aeb60",
        );
    }

    #[test]
    fn git_blob_oid_for_canonical_pointer() {
        // The blob ID t-pointer.sh expects.
        let pointer = "version https://git-lfs.github.com/spec/v1\n\
             oid sha256:6c17f2007cbe934aee6e309b28b2dba3c119c5dff2ef813ed124699efe319868\n\
             size 7\n"
            .to_string();
        assert_eq!(
            blob_oid(pointer.as_bytes(), false),
            "e18acd45d7e3ce0451d1d637f9697aa508e07dee",
        );
    }
}

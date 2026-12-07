//! The clean filter, which stores content and writes a pointer in its place.

use std::io::{self, Read, Write};
use std::path::Path;

use git_lfs_pointer::{Extension, ExtensionError, Oid, Pointer};
use git_lfs_store::{Store, StoreError};
use tempfile::NamedTempFile;

use crate::error::{FileAction, FileError};
use crate::stages::{ExtensionRunError, FillError, Filter, RunError, Stages};
use crate::{ExtensionCommands, detect_pointer};

/// Result of running the [`clean`] filter on a piece of input.
#[derive(Debug)]
#[non_exhaustive]
pub enum CleanOutcome {
    /// The input already parsed as a pointer and was written out unchanged.
    ///
    /// Nothing was stored. This makes cleaning a pointer a no-op, and keeps
    /// a non-canonical pointer's exact bytes so its blob hash doesn't change.
    Passthrough(Pointer),
    /// The input was content.
    ///
    /// It was inserted into the store and the canonical encoding of the new
    /// pointer was written out.
    Stored(Pointer),
}

impl CleanOutcome {
    /// The pointer that was passed through or created.
    pub fn pointer(&self) -> &Pointer {
        match self {
            Self::Passthrough(p) | Self::Stored(p) => p,
        }
    }

    /// Whether the input was already a pointer.
    pub fn was_passthrough(&self) -> bool {
        matches!(self, Self::Passthrough(_))
    }
}

/// Things that can go wrong while running [`clean`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CleanError {
    /// The input couldn't be read.
    #[error("can't read the input")]
    Read(#[source] io::Error),
    /// The pointer couldn't be written.
    #[error("can't write the pointer")]
    Write(#[source] io::Error),
    /// A temporary file the extensions run through failed.
    #[error("can't run the clean extensions")]
    Stage(#[source] FileError),
    /// The store couldn't insert the object.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// An extension failed.
    #[error(transparent)]
    Extension(#[from] ExtensionRunError),
    /// An extension can't be written to a pointer: its name can't be, or
    /// more than ten extensions changed the content.
    #[error("can't record an extension in the pointer")]
    InvalidExtension(#[source] ExtensionError),
    /// Two extensions have the same priority, so their order isn't defined.
    ///
    /// Displays with upstream's wording.
    #[error("duplicate priority {priority} on {name}")]
    DuplicatePriority {
        /// The priority both have.
        priority: u64,
        /// The second extension with it, by name.
        name: String,
    },
}

impl From<RunError> for CleanError {
    fn from(e: RunError) -> Self {
        match e {
            RunError::Extension(e) => Self::Extension(e),
            RunError::File(e) => Self::Stage(e),
        }
    }
}

/// Run the clean filter on `input` and write the pointer to `output`.
///
/// Input shorter than [`MAX_POINTER_SIZE`](git_lfs_pointer::MAX_POINTER_SIZE)
/// that parses as a pointer is written out unchanged. Anything else is
/// streamed through `extensions` by priority, and the last stage's output
/// is inserted into the store. As in upstream, each extension that changes
/// the content gets an `ext-N-<name>` line in the pointer, with the OID of
/// its input, where `N` counts those extensions from 0.
///
/// Fails with [`CleanError::DuplicatePriority`], before reading anything,
/// if two extensions have the same priority.
///
/// `path` is the working-tree path, substituted for `%f` in extension
/// commands. It may be empty when Git didn't pass one.
pub fn clean<R: Read, W: Write>(
    store: &Store,
    input: &mut R,
    output: &mut W,
    path: &Path,
    extensions: &[ExtensionCommands],
) -> Result<CleanOutcome, CleanError> {
    let outcome = clean_content(store, input, output, path, &by_priority(extensions)?)?;
    if let CleanOutcome::Stored(pointer) = &outcome {
        crate::progress::log_file("clean", path, pointer.size);
    }
    Ok(outcome)
}

fn clean_content<R: Read, W: Write>(
    store: &Store,
    input: &mut R,
    output: &mut W,
    path: &Path,
    extensions: &[&ExtensionCommands],
) -> Result<CleanOutcome, CleanError> {
    let (head, maybe_pointer) = detect_pointer(input).map_err(CleanError::Read)?;

    if let Some(pointer) = maybe_pointer {
        output.write_all(&head).map_err(CleanError::Write)?;
        return Ok(CleanOutcome::Passthrough(pointer));
    }

    if extensions.is_empty() {
        let mut combined = head.as_slice().chain(input);
        let (oid, size) = store.insert(&mut combined)?;
        let pointer = Pointer::new(oid, size);
        output
            .write_all(pointer.encode().as_bytes())
            .map_err(CleanError::Write)?;
        return Ok(CleanOutcome::Stored(pointer));
    }

    let mut combined = head.as_slice().chain(input);
    let chain = run_chain(&mut combined, path, extensions, &store.tmp_dir())?;
    // Stored only once every extension has succeeded and can be recorded.
    let mut last = Stages::open(&chain.output).map_err(CleanError::Stage)?;
    let (oid, size) = store.insert(&mut last)?;
    let pointer = Pointer::with_extensions(oid, size, chain.recorded);
    output
        .write_all(pointer.encode().as_bytes())
        .map_err(CleanError::Write)?;
    Ok(CleanOutcome::Stored(pointer))
}

/// Compute the pointer [`clean`] would produce for `input`, without storing
/// anything.
///
/// Runs the same extension chain and hashes the last stage's output.
/// Unlike [`clean`], it doesn't check whether the input is already a
/// pointer. `tmp_dir` holds each stage's intermediate output, for example
/// the store's [`tmp_dir`](Store::tmp_dir) or [`std::env::temp_dir`].
pub fn build_pointer_with_extensions<R: Read>(
    input: &mut R,
    path: &Path,
    extensions: &[ExtensionCommands],
    tmp_dir: &Path,
) -> Result<Pointer, CleanError> {
    let extensions = by_priority(extensions)?;
    if extensions.is_empty() {
        let (oid, size) = git_lfs_pointer::copy_and_hash(input, &mut io::sink())
            .map_err(|e| CleanError::Read(e.into_io_error()))?;
        return Ok(Pointer::new(oid, size));
    }

    let chain = run_chain(input, path, &extensions, tmp_dir)?;
    Ok(Pointer::with_extensions(
        chain.oid,
        chain.size,
        chain.recorded,
    ))
}

/// The result of running the clean extensions.
struct Chain {
    /// The last extension's output.
    output: NamedTempFile,
    oid: Oid,
    size: u64,
    /// The pointer's line for each extension that changed the content.
    recorded: Vec<Extension>,
}

/// Run `extensions` in order over `input`, each on the one before's
/// output, through temporary files in `tmp_dir`.
///
/// An extension that exits with an error fails the whole chain.
fn run_chain<R: Read>(
    input: &mut R,
    path: &Path,
    extensions: &[&ExtensionCommands],
    tmp_dir: &Path,
) -> Result<Chain, CleanError> {
    let stages = Stages::new(tmp_dir).map_err(CleanError::Stage)?;
    let (mut current, mut oid) = stages.fill(input).map_err(|e| match e {
        FillError::Read(e) => CleanError::Read(e),
        FillError::File(e) => CleanError::Stage(e),
    })?;
    let mut recorded = Vec::new();

    for ext in extensions {
        let (output, output_oid) = stages.run(ext, Filter::Clean, path, None, &current)?;
        // As in upstream, an extension that left the content as it was
        // isn't recorded, and the others are numbered in order. An
        // eleventh has no number a pointer can hold.
        if output_oid != oid {
            let order = u8::try_from(recorded.len()).unwrap_or(u8::MAX);
            let extension =
                Extension::new(&ext.name, order, oid).map_err(CleanError::InvalidExtension)?;
            recorded.push(extension);
        }
        (current, oid) = (output, output_oid);
    }

    let size = current
        .as_file()
        .metadata()
        .map_err(|e| CleanError::Stage(FileError::new(FileAction::Read, current.path(), e)))?
        .len();
    Ok(Chain {
        output: current,
        oid,
        size,
        recorded,
    })
}

/// The extensions with a clean command, which clean runs, by priority.
///
/// As in upstream, two extensions with the same priority are an error,
/// whether or not they have a clean command.
fn by_priority(extensions: &[ExtensionCommands]) -> Result<Vec<&ExtensionCommands>, CleanError> {
    let mut sorted: Vec<&ExtensionCommands> = extensions.iter().collect();
    sorted.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.name.cmp(&b.name)));
    if let Some(pair) = sorted
        .windows(2)
        .find(|pair| pair[0].priority == pair[1].priority)
    {
        return Err(CleanError::DuplicatePriority {
            priority: pair[1].priority,
            name: pair[1].name.clone(),
        });
    }
    sorted.retain(|ext| !ext.clean.trim().is_empty());
    Ok(sorted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_lfs_pointer::VERSION_LATEST;
    use tempfile::TempDir;

    fn extension(name: &str, priority: u64, clean: &str) -> ExtensionCommands {
        ExtensionCommands {
            name: name.into(),
            priority,
            clean: clean.into(),
            smudge: String::new(),
        }
    }

    /// The extensions run by priority, whatever order they're given in,
    /// and those without a clean command are left out.
    #[test]
    fn extensions_run_by_priority() {
        let extensions = [
            extension("late", 12, "x"),
            extension("none", 5, " "),
            extension("early", 3, "x"),
        ];
        let names: Vec<&str> = by_priority(&extensions)
            .unwrap()
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["early", "late"]);
    }

    /// Two extensions with the same priority are an error before anything
    /// is read, also when one has no clean command.
    #[test]
    fn duplicate_priority_is_an_error() {
        let (_tmp, store) = fixture();
        let extensions = [extension("b", 1, ""), extension("a", 1, "x")];
        let err = clean(
            &store,
            &mut &b"content"[..],
            &mut Vec::new(),
            Path::new("a.dat"),
            &extensions,
        )
        .unwrap_err();
        assert!(
            matches!(&err, CleanError::DuplicatePriority { priority: 1, name } if name == "b"),
            "{err:?}"
        );
        assert!(!store.root().exists());
    }

    fn fixture() -> (TempDir, Store) {
        let tmp = TempDir::new().unwrap();
        let store = Store::new(tmp.path().join("lfs"));
        (tmp, store)
    }

    fn run(store: &Store, input: &[u8]) -> (CleanOutcome, Vec<u8>) {
        let mut out = Vec::new();
        let outcome = clean(
            store,
            &mut { input },
            &mut out,
            std::path::Path::new(""),
            &[],
        )
        .unwrap();
        (outcome, out)
    }

    // ---------- Stored path ----------

    #[test]
    fn small_content_is_hashed_and_stored() {
        let (_t, store) = fixture();
        let (outcome, out) = run(&store, b"hello world!");
        let p = match outcome {
            CleanOutcome::Stored(p) => p,
            o => panic!("expected Stored, got {o:?}"),
        };
        assert_eq!(p.size, 12);
        assert!(store.contains(p.oid));
        assert_eq!(out, p.encode().as_bytes());
    }

    #[test]
    fn known_sha256_for_abc() {
        let (_t, store) = fixture();
        let (outcome, _) = run(&store, b"abc");
        let expected: Oid = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            .parse()
            .unwrap();
        assert_eq!(outcome.pointer().oid, expected);
    }

    #[test]
    fn pseudo_pointer_with_extra_text_is_hashed() {
        let input = b"version https://git-lfs.github.com/spec/v1\n\
                      oid sha256:7cd8be1d2cd0dd22cd9d229bb6b5785009a05e8b39d405615d882caac56562b5\n\
                      size 1024\n\
                      \n\
                      This is my test pointer.\n";
        let (_t, store) = fixture();
        let (outcome, out) = run(&store, input);
        let p = match outcome {
            CleanOutcome::Stored(p) => p,
            o => panic!("expected Stored, got {o:?}"),
        };
        assert_eq!(p.size, input.len() as u64);
        assert!(store.contains(p.oid));
        assert_eq!(out, p.encode().as_bytes());
    }

    #[test]
    fn oversized_pointer_shaped_input_is_hashed() {
        let mut input = Vec::from(
            &b"version https://git-lfs.github.com/spec/v1\n\
               oid sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\n\
               size 5\n"[..],
        );
        input.extend(std::iter::repeat_n(b'x', 2000));
        let (_t, store) = fixture();
        let (outcome, _) = run(&store, &input);
        let p = match outcome {
            CleanOutcome::Stored(p) => p,
            o => panic!("expected Stored, got {o:?}"),
        };
        assert_eq!(p.size, input.len() as u64);
        assert!(store.contains(p.oid));
    }

    #[test]
    fn streaming_megabyte_input_works() {
        let (_t, store) = fixture();
        let content: Vec<u8> = (0..1_048_576u32).map(|i| (i ^ (i >> 5)) as u8).collect();
        let (outcome, _) = run(&store, &content);
        assert_eq!(outcome.pointer().size, content.len() as u64);
        assert!(store.contains(outcome.pointer().oid));
    }

    // ---------- Passthrough path ----------

    #[test]
    fn canonical_pointer_passes_through_verbatim() {
        let (_t, store) = fixture();
        let oid_hex = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";
        let pointer_text = format!("version {VERSION_LATEST}\noid sha256:{oid_hex}\nsize 12345\n");
        let (outcome, out) = run(&store, pointer_text.as_bytes());
        match &outcome {
            CleanOutcome::Passthrough(p) => assert!(p.canonical),
            o => panic!("expected Passthrough, got {o:?}"),
        }
        assert_eq!(
            out,
            pointer_text.as_bytes(),
            "output must be input verbatim"
        );
        assert!(!store.root().join("objects").exists());
    }

    #[test]
    fn non_canonical_pointer_passes_through_verbatim() {
        // A CRLF pointer parses as non-canonical. Pass-through must keep the
        // CRLFs rather than re-encode it, or the blob hash would change.
        let (_t, store) = fixture();
        let oid_hex = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";
        let crlf = format!("version {VERSION_LATEST}\r\noid sha256:{oid_hex}\r\nsize 12345\r\n");
        let (outcome, out) = run(&store, crlf.as_bytes());
        match &outcome {
            CleanOutcome::Passthrough(p) => assert!(!p.canonical),
            o => panic!("expected Passthrough, got {o:?}"),
        }
        assert_eq!(out, crlf.as_bytes());
    }

    #[test]
    fn empty_input_is_passthrough_empty_pointer() {
        let (_t, store) = fixture();
        let (outcome, out) = run(&store, b"");
        match &outcome {
            CleanOutcome::Passthrough(p) => {
                assert_eq!(p, &Pointer::empty());
            }
            o => panic!("expected Passthrough, got {o:?}"),
        }
        assert!(out.is_empty(), "empty pointer encodes to empty bytes");
    }

    #[test]
    fn passthrough_is_idempotent() {
        let (_t, store) = fixture();
        let (_, first) = run(&store, b"some content here");
        let (outcome2, second) = run(&store, &first);
        assert!(matches!(outcome2, CleanOutcome::Passthrough(_)));
        assert_eq!(first, second);
    }

    // ---------- Extensions ----------

    /// Use `tr a-z A-Z` as the extension, checking the subprocess chain and
    /// the recorded input OID.
    #[test]
    fn single_extension_records_input_oid() {
        let (_t, store) = fixture();
        let exts = vec![ExtensionCommands {
            name: "upper".into(),
            priority: 0,
            clean: "tr a-z A-Z".into(),
            smudge: String::new(),
        }];

        let mut out = Vec::new();
        let outcome = clean(
            &store,
            &mut &b"abc"[..],
            &mut out,
            std::path::Path::new("foo.txt"),
            &exts,
        )
        .unwrap();

        let pointer = match outcome {
            CleanOutcome::Stored(p) => p,
            o => panic!("expected Stored, got {o:?}"),
        };

        // The input was "abc", whose SHA-256 is well known.
        let abc_oid: Oid = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            .parse()
            .unwrap();
        // The output was "ABC", which has another OID.
        let upper_oid: Oid = "b5d4045c3f466fa91fe2cc6abe79232a1a57cdf104f7a26e716e0a1e2789df78"
            .parse()
            .unwrap();

        assert_eq!(pointer.extensions.len(), 1);
        assert_eq!(pointer.extensions[0].name, "upper");
        assert_eq!(pointer.extensions[0].priority, 0);
        assert_eq!(pointer.extensions[0].oid, abc_oid);
        assert_eq!(pointer.oid, upper_oid);
        assert_eq!(pointer.size, 3);
        assert!(store.contains(upper_oid));
        // Stored bytes are "ABC".
        let mut f = store.open(upper_oid).unwrap();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut bytes).unwrap();
        assert_eq!(bytes, b"ABC");
    }

    #[test]
    fn extensions_skipped_for_passthrough_pointer() {
        // If the input is already a pointer, extensions are never invoked.
        let (_t, store) = fixture();
        let oid_hex = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";
        let pointer_text = format!("version {VERSION_LATEST}\noid sha256:{oid_hex}\nsize 12345\n");
        let exts = vec![ExtensionCommands {
            name: "fail".into(),
            priority: 0,
            // /bin/false would be invoked if we got past the passthrough check.
            clean: "false".into(),
            smudge: String::new(),
        }];
        let mut out = Vec::new();
        let outcome = clean(
            &store,
            &mut pointer_text.as_bytes(),
            &mut out,
            std::path::Path::new("x"),
            &exts,
        )
        .unwrap();
        assert!(matches!(outcome, CleanOutcome::Passthrough(_)));
        assert_eq!(out, pointer_text.as_bytes());
    }

    #[test]
    fn a_failed_extension_stores_nothing() {
        let (tmp, store) = fixture();
        // Prints its input, then fails.
        let script = tmp.path().join("ext.sh");
        std::fs::write(&script, "cat\nexit 3\n").unwrap();
        let exts = vec![ExtensionCommands {
            name: "fail".into(),
            priority: 0,
            clean: format!("sh {}", script.display()),
            smudge: String::new(),
        }];
        let mut out = Vec::new();
        let err = clean(
            &store,
            &mut &b"hello"[..],
            &mut out,
            std::path::Path::new("x"),
            &exts,
        )
        .unwrap_err();
        assert!(
            matches!(err, CleanError::Extension(ExtensionRunError::Failed { .. })),
            "{err:?}"
        );
        // The output was the input, so its OID is the input's.
        let oid = Oid::digest(b"hello");
        assert!(!store.contains(oid), "the failed output was stored");
    }

    #[test]
    fn extension_failure_is_propagated() {
        let (_t, store) = fixture();
        let exts = vec![ExtensionCommands {
            name: "fail".into(),
            priority: 0,
            clean: "false".into(),
            smudge: String::new(),
        }];
        let mut out = Vec::new();
        let err = clean(
            &store,
            &mut &b"hello"[..],
            &mut out,
            std::path::Path::new("x"),
            &exts,
        )
        .unwrap_err();
        assert!(
            matches!(err, CleanError::Extension(ExtensionRunError::Failed { .. })),
            "got {err:?}"
        );
    }
}

//! Clean and smudge filters and the filter-process protocol for Git LFS.
//!
//! Git runs a file's content through the clean filter when it's staged and
//! through the smudge filter when it's checked out. [`clean`] stores the
//! content in a [`Store`](git_lfs_store::Store) and writes a pointer in its
//! place. Input that already parses as a pointer is written back unchanged.
//! [`smudge`] does the reverse: it reads a pointer and writes the object's
//! content from the store. Input that isn't a pointer passes through. The
//! [spec] describes how Git LFS hooks into git.
//!
//! [`smudge`] fails with [`SmudgeError::ObjectMissing`] when the store
//! doesn't have the object. [`smudge_with_fetch`] instead calls a closure the
//! caller supplies, which downloads the object into the store and returns a
//! [`FetchError`] if it can't. [`smudge_object_to`] writes the content for a
//! pointer the caller has already parsed, for commands such as pull and
//! checkout.
//!
//! [`filter_process`] serves git's [long-running filter
//! protocol][filter-process], handling many clean and smudge requests in one
//! process. Missing objects are downloaded with a [`Fetch`]. When Git
//! allows it, as in a checkout, the files that need one are delayed, and
//! their objects downloaded together. It also takes the switch for
//! `GIT_LFS_SKIP_SMUDGE` and a path filter (such as `lfs.fetchinclude` and
//! `lfs.fetchexclude`). Skipped and filtered-out paths get the pointer back
//! unchanged.
//!
//! Pointer extensions pipe content through external programs, as
//! [`ExtensionCommands`] describes. [`build_pointer_with_extensions`]
//! computes the pointer without storing anything.
//!
//! [filter-process]: https://git-scm.com/docs/gitattributes#_long_running_filter_process
//! [spec]: https://gitlab.com/rustutils/git-lfs/-/blob/master/docs/spec.md

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use git_lfs_pointer::{MAX_POINTER_SIZE, Pointer};

/// Split an extension's command into the program and its arguments,
/// with `%f` in each argument replaced by `path`, as upstream does.
///
/// Splitting comes first, so a path with spaces stays one argument.
/// `None` if the command is empty.
pub(crate) fn extension_command(command: &str, path: &Path) -> Option<(String, Vec<OsString>)> {
    let mut pieces = command.split_whitespace();
    let prog = pieces.next()?.to_owned();
    let args = pieces
        .map(|piece| {
            let mut arg = OsString::new();
            for (i, part) in piece.split("%f").enumerate() {
                if i > 0 {
                    arg.push(path);
                }
                arg.push(part);
            }
            arg
        })
        .collect();
    Some((prog, args))
}

/// A path as Git sent it, which needn't be UTF-8.
///
/// The bytes are kept on Unix. Elsewhere paths are Unicode, so bytes that
/// aren't UTF-8 are replaced.
pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(bytes).into()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

/// The bytes of `path` to give back to Git, the reverse of
/// [`path_from_bytes`].
pub(crate) fn path_to_bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().into()
    }
    #[cfg(not(unix))]
    {
        match path.to_string_lossy() {
            std::borrow::Cow::Borrowed(s) => s.as_bytes().into(),
            std::borrow::Cow::Owned(s) => s.into_bytes().into(),
        }
    }
}

mod clean;
mod error;
mod extension;
mod filter_process;
pub mod progress;
mod smudge;
mod spool;

pub use clean::{CleanError, CleanOutcome, build_pointer_with_extensions, clean};
pub use error::{FileAction, FileError};
pub use extension::ExtensionCommands;
pub use filter_process::{
    DelayedObject, Fetch, FilterProcessError, HandshakeError, RequestError, SmudgeRequest,
    filter_process,
};
pub use smudge::{SmudgeError, SmudgeOutcome, smudge, smudge_object_to, smudge_with_fetch};
pub use spool::{SpoolError, Spooled, spool};

/// Error returned by the fetch closure passed to [`smudge_with_fetch`] or
/// [`filter_process`].
///
/// Boxed so the caller's fetcher can return any error type that is `Send`
/// and `Sync`. Such errors convert with `?` or `Into`.
pub type FetchError = Box<dyn std::error::Error + Send + Sync>;

/// Read up to [`MAX_POINTER_SIZE`] bytes from `input` and try to parse them
/// as a pointer.
///
/// Returns the bytes read, which callers that treat the input as content
/// must prepend to the rest of the stream. The pointer is `Some` only if the
/// whole input was shorter than [`MAX_POINTER_SIZE`] and parsed.
fn detect_pointer<R: Read>(input: &mut R) -> io::Result<(Vec<u8>, Option<Pointer>)> {
    let mut head = vec![0u8; MAX_POINTER_SIZE];
    let mut filled = 0;
    while filled < head.len() {
        match input.read(&mut head[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    head.truncate(filled);

    let pointer = if filled < MAX_POINTER_SIZE {
        Pointer::parse(&head).ok()
    } else {
        None
    };
    Ok((head, pointer))
}

#[cfg(test)]
mod extension_tests {
    use std::path::Path;

    use super::extension_command;

    #[test]
    fn a_path_with_spaces_stays_one_argument() {
        let path = Path::new("my file.dat");
        let (prog, args) = extension_command("foo --file %f --flag=%f.%f", path).unwrap();
        assert_eq!(prog, "foo");
        assert_eq!(
            args,
            ["--file", "my file.dat", "--flag=my file.dat.my file.dat"]
        );
        assert!(extension_command("  ", path).is_none());
    }
}

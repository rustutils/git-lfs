//! Writes one file's content into the working tree, for `git lfs
//! checkout` and `git lfs pull`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use git_lfs_filter::{ExtensionCommands, SmudgeError, smudge_object_to};
use git_lfs_git::CommandError;
use git_lfs_pointer::Pointer;
use git_lfs_store::Store;

use crate::error::{FileAction, FileError};

/// Why [`checkout_entry`] couldn't write a file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CheckoutError {
    /// The file in the working tree couldn't be read, removed or written.
    #[error("can't check out {}", path.display())]
    File {
        path: PathBuf,
        #[source]
        source: FileError,
    },
    /// The object's content couldn't be written to it.
    #[error("can't check out {}", path.display())]
    Smudge {
        path: PathBuf,
        #[source]
        source: SmudgeError,
    },
}

/// Whether the filter is set up, as upstream's `newSingleCheckout` tests
/// it: `filter.lfs.clean` is set and not empty.
pub fn filter_installed(config: &git_lfs_git::Config) -> bool {
    config
        .get("filter.lfs.clean")
        .is_some_and(|v| !v.is_empty())
}

/// What [`checkout_entry`] did with a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The content was written.
    Written,
    /// The file was left as it was, with any reason already printed.
    Skipped,
    /// The object isn't in the store, so there was nothing to write.
    NotLocal,
}

/// What to do with a file whose object isn't in the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotLocal {
    /// Leave the working tree alone.
    Leave,
    /// Write the pointer if the file is missing, as upstream's checkout
    /// does.
    WritePointer,
}

/// Replace the pointer file at `rel`, a path from `repo_root`, with the
/// content of `pointer`'s object.
///
/// Like upstream's `singleCheckout.Run`, only a missing file or one that
/// holds a pointer to the same object is written, never a symlink or a
/// file with other content, and never through a symlink or a file in the
/// path. An existing file keeps its permissions, so a read-only pointer
/// stays read-only. The messages are upstream's, on stdout, and the
/// shell tests match them.
pub fn checkout_entry(
    store: &Store,
    repo_root: &Path,
    rel: &Path,
    pointer: &Pointer,
    smudge_extensions: &[ExtensionCommands],
    not_local: NotLocal,
) -> Result<Outcome, CheckoutError> {
    // An empty file is its own pointer. Rewriting it would change its
    // mtime, which t-pull.sh checks.
    if pointer.size == 0 {
        return Ok(Outcome::Skipped);
    }
    let rel_str = rel.to_string_lossy();
    let dst = repo_root.join(rel);
    let file_error = |action, e| CheckoutError::File {
        path: rel.to_owned(),
        source: FileError::new(action, &dst, e),
    };

    if let Some(rel_parent) = rel.parent()
        && !rel_parent.as_os_str().is_empty()
        && let Err(msg) = check_safe_parent(repo_root, rel_parent)
    {
        println!("{rel_str:?}: {msg}");
        return Ok(Outcome::Skipped);
    }

    let mut preserved_perms: Option<std::fs::Permissions> = None;
    match std::fs::symlink_metadata(&dst) {
        Ok(meta) if meta.is_file() => {
            preserved_perms = Some(meta.permissions());
            // A file this large is content, so there's no need to read
            // it.
            if meta.len() >= git_lfs_pointer::MAX_POINTER_SIZE as u64 {
                return Ok(Outcome::Skipped);
            }
            let bytes = std::fs::read(&dst).map_err(|e| file_error(FileAction::Read, e))?;
            match Pointer::parse(&bytes) {
                Ok(existing) if existing.oid == pointer.oid => {}
                Ok(_) | Err(_) => return Ok(Outcome::Skipped),
            }
        }
        // A symlink, a directory or something else.
        Ok(_) => {
            println!("{rel_str:?}: not a regular file");
            return Ok(Outcome::Skipped);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(file_error(FileAction::Read, e)),
    }

    let local = store.contains_with_size(pointer.oid, pointer.size);
    if !local && not_local == NotLocal::Leave {
        return Ok(Outcome::NotLocal);
    }

    if let Some(parent) = dst.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        println!("{rel_str:?}: not a directory");
        return Ok(Outcome::Skipped);
    }

    if !local {
        // A file that is there already holds this pointer, so it's left
        // alone.
        if preserved_perms.is_none() {
            std::fs::write(&dst, pointer.encode()).map_err(|e| file_error(FileAction::Write, e))?;
        }
        return Ok(Outcome::NotLocal);
    }

    match write_object(store, pointer, &dst, rel, rel, smudge_extensions, repo_root) {
        Ok(()) => {}
        Err(CheckoutError::File { source, .. })
            if matches!(source.action(), FileAction::Create)
                && source.io_error().kind() == std::io::ErrorKind::PermissionDenied =>
        {
            // A read-only directory. t-pull.sh checks for these messages
            // and that the command goes on.
            println!("could not check out {rel_str:?}");
            println!("could not create working directory file");
            println!("permission denied");
            return Ok(Outcome::Skipped);
        }
        Err(e) => return Err(e),
    }
    if let Some(perms) = preserved_perms {
        let _ = std::fs::set_permissions(&dst, perms);
    }
    Ok(Outcome::Written)
}

/// Replace the file at `dst` with the content of `pointer`'s object, which
/// must be in the store.
///
/// Whatever is at `dst` is removed first, so a read-only file is replaced,
/// and a symlink or hard link is replaced rather than written through.
/// Errors name the file as `name`. Extensions get `path`, from the
/// repository root, as `%f`, and run from `repo_root`, wherever the
/// command runs.
pub fn write_object(
    store: &Store,
    pointer: &Pointer,
    dst: &Path,
    name: &Path,
    path: &Path,
    smudge_extensions: &[ExtensionCommands],
    repo_root: &Path,
) -> Result<(), CheckoutError> {
    let file_error = |action, e| CheckoutError::File {
        path: name.to_owned(),
        source: FileError::new(action, dst, e),
    };
    match std::fs::remove_file(dst) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(file_error(FileAction::Remove, e)),
    }
    let mut out = std::fs::File::create(dst).map_err(|e| file_error(FileAction::Create, e))?;
    smudge_object_to(
        store,
        pointer,
        &mut out,
        path,
        smudge_extensions,
        Some(repo_root),
    )
    .map_err(|source| CheckoutError::Smudge {
        path: name.to_owned(),
        source,
    })
}

/// Check that each existing component of `rel_parent` is a real
/// directory, not a symlink or a file.
///
/// The error is the message to print after the path. Components after
/// the first missing one aren't checked, since they'll be created.
fn check_safe_parent(repo_root: &Path, rel_parent: &Path) -> Result<(), &'static str> {
    let mut current = repo_root.to_path_buf();
    for comp in rel_parent.components() {
        current.push(comp);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                let ft = meta.file_type();
                if ft.is_symlink() || !ft.is_dir() {
                    return Err("not a directory");
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err("not a directory"),
        }
    }
    Ok(())
}

/// `git update-index` failed after the files were written. Upstream's
/// wording.
#[derive(Debug, thiserror::Error)]
#[error("Error updating the Git index:")]
pub struct IndexUpdateFailed(#[source] pub CommandError);

/// Have Git take the new stat data of `paths`, relative to `repo_root`,
/// so the rewritten files don't show as modified.
///
/// A failure, such as with the index locked, is printed and logged, as
/// upstream does, but doesn't fail the command: the files are written.
pub fn refresh_index(repo_root: &Path, paths: &[PathBuf]) {
    if let Err(e) = try_refresh_index(repo_root, paths) {
        let e = IndexUpdateFailed(e);
        eprint!("{}", crate::error::render(&e));
        crate::logs::crash(&crate::error::trace(&e));
    }
}

fn try_refresh_index(repo_root: &Path, paths: &[PathBuf]) -> Result<(), CommandError> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo_root)
        // With `-q`, a path that is still modified isn't an error.
        .args(["update-index", "-q", "--refresh", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| CommandError::spawn(&command, e))?;
    if let Some(mut stdin) = child.stdin.take() {
        for path in paths {
            stdin
                .write_all(path.as_os_str().as_encoded_bytes())
                .and_then(|()| stdin.write_all(b"\0"))
                .map_err(|e| CommandError::io(&command, e))?;
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| CommandError::io(&command, e))?;
    if !out.status.success() {
        return Err(CommandError::from_output(&command, &out));
    }
    Ok(())
}

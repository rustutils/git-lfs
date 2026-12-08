//! Single Git objects: whether one exists, reading one, and writing one.
//!
//! To read many objects, use [`cat_file`](crate::cat_file), which keeps
//! one `git cat-file` running.

use std::ffi::OsStr;
use std::io::Read;

use crate::{CommandError, Repo};

/// Whether the object `id` is in the repository.
pub fn exists(repo: &Repo, id: &str) -> bool {
    repo.backend().object_exists(id).unwrap_or(false)
}

/// The content of object `id`, which must be of type `kind`, such as
/// `blob` or `tag`.
pub fn read(repo: &Repo, kind: &str, id: &str) -> Result<Vec<u8>, CommandError> {
    let mut content = Vec::new();
    repo.backend().read_object(kind, id, &mut |reader| {
        reader.read_to_end(&mut content).map(drop)
    })?;
    Ok(content)
}

/// Read the content of object `id`, of type `kind`, with `consume`, as
/// it's read.
pub fn read_with<T>(
    repo: &Repo,
    kind: &str,
    id: &str,
    consume: impl FnOnce(&mut dyn Read) -> T,
) -> Result<T, CommandError> {
    let mut consume = Some(consume);
    let mut value = None;
    repo.backend().read_object(kind, id, &mut |reader| {
        if let Some(consume) = consume.take() {
            value = Some(consume(reader));
        }
        Ok(())
    })?;
    Ok(value.expect("the backend calls consume once on success"))
}

/// Write `content` to the repository as an object of type `kind`, and
/// return its ID.
pub fn write(repo: &Repo, kind: &str, content: &[u8]) -> Result<String, CommandError> {
    repo.backend().write_object(kind, content)
}

/// Whether the repository names objects by SHA-256. False outside a
/// repository.
pub fn uses_sha256(repo: &Repo) -> bool {
    repo.backend().uses_sha256().unwrap_or(false)
}

/// An entry of a tree, from [`tree_entry`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TreeEntry {
    /// The mode in octal, such as `100644`, or `120000` for a symlink.
    pub mode: String,
    /// The type of the object: `blob`, `tree` or `commit`.
    pub kind: String,
    /// The ID of the object, in hex.
    pub id: String,
}

/// The entry for `path` in the tree of `treeish`.
///
/// `None` if the tree has no such entry, or Git fails.
pub fn tree_entry(repo: &Repo, treeish: &OsStr, path: &str) -> Option<TreeEntry> {
    repo.backend().tree_entry(treeish, path).ok().flatten()
}

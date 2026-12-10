//! Objects read with gix.
//!
//! Where gix can't give Git's answer, such as for an object that a
//! partial clone would fetch, the work goes to [`Shell`].

use std::ffi::OsStr;

use gix::ObjectId;
use gix::bstr::ByteSlice;
use gix::objs::tree::EntryKind;

use crate::CommandError;
use crate::backend::{Backend, HeaderReader, ObjectReader, Shell};
use crate::cat_file::{BlobContent, CatFileHeader};
use crate::object::TreeEntry;

/// What gix found for an object name.
pub(super) enum Lookup<T> {
    Found(T),
    Missing,
    /// Git might answer differently: ask it.
    Unknown,
}

/// The ID that `name` names, as `git cat-file --batch` reads it.
fn object_id(repo: &gix::Repository, name: &str) -> Option<ObjectId> {
    if name.len() == repo.object_hash().len_in_hex()
        && let Ok(id) = ObjectId::from_hex(name.as_bytes())
    {
        return Some(id);
    }
    let id = super::refs::resolve(repo, OsStr::new(name))??;
    ObjectId::from_hex(id.as_bytes()).ok()
}

/// The header of the object `name` names.
pub(super) fn header(repo: &gix::Repository, promisor: bool, name: &str) -> Lookup<CatFileHeader> {
    let Some(id) = object_id(repo, name) else {
        return Lookup::Unknown;
    };
    match repo.try_find_header(id) {
        Ok(Some(header)) => Lookup::Found(CatFileHeader::Found {
            oid: id.to_hex().to_string(),
            kind: header.kind().to_string(),
            size: header.size(),
        }),
        Ok(None) if !promisor => Lookup::Missing,
        _ => Lookup::Unknown,
    }
}

/// The object `name` names, if it's smaller than `limit`, or `None` in
/// `Found` if it isn't.
fn read(
    repo: &gix::Repository,
    promisor: bool,
    name: &str,
    limit: Option<u64>,
) -> Lookup<Option<BlobContent>> {
    let (oid, kind, size) = match header(repo, promisor, name) {
        Lookup::Found(CatFileHeader::Found { oid, kind, size }) => (oid, kind, size),
        Lookup::Found(CatFileHeader::Missing { .. }) | Lookup::Missing => return Lookup::Missing,
        Lookup::Unknown => return Lookup::Unknown,
    };
    if limit.is_some_and(|limit| size >= limit) {
        return Lookup::Found(None);
    }
    let Some(object) = ObjectId::from_hex(oid.as_bytes())
        .ok()
        .and_then(|id| repo.try_find_object(id).ok().flatten())
    else {
        return Lookup::Unknown;
    };
    Lookup::Found(Some(BlobContent {
        oid,
        kind,
        size,
        content: object.detach().data,
    }))
}

/// Reads headers with gix, and with `git cat-file` where it must.
pub(super) struct Headers {
    repo: gix::Repository,
    promisor: bool,
    shell: Shell,
    fallback: Option<Box<dyn HeaderReader>>,
}

impl Headers {
    pub(super) fn new(repo: gix::Repository, promisor: bool, shell: Shell) -> Self {
        Self {
            repo,
            promisor,
            shell,
            fallback: None,
        }
    }
}

impl HeaderReader for Headers {
    fn header(&mut self, name: &str) -> Result<CatFileHeader, CommandError> {
        match header(&self.repo, self.promisor, name) {
            Lookup::Found(header) => Ok(header),
            Lookup::Missing => Ok(CatFileHeader::Missing {
                oid: name.to_owned(),
            }),
            Lookup::Unknown => {
                let fallback = match &mut self.fallback {
                    Some(fallback) => fallback,
                    fallback => fallback.insert(self.shell.header_reader()?),
                };
                fallback.header(name)
            }
        }
    }
}

/// Reads objects with gix, and with `git cat-file` where it must.
pub(super) struct Objects {
    repo: gix::Repository,
    promisor: bool,
    shell: Shell,
    fallback: Option<Box<dyn ObjectReader>>,
}

impl Objects {
    pub(super) fn new(repo: gix::Repository, promisor: bool, shell: Shell) -> Self {
        Self {
            repo,
            promisor,
            shell,
            fallback: None,
        }
    }
}

impl ObjectReader for Objects {
    fn read(
        &mut self,
        name: &str,
        limit: Option<u64>,
    ) -> Result<Option<BlobContent>, CommandError> {
        match read(&self.repo, self.promisor, name, limit) {
            Lookup::Found(content) => Ok(content),
            Lookup::Missing => Ok(None),
            Lookup::Unknown => {
                let fallback = match &mut self.fallback {
                    Some(fallback) => fallback,
                    fallback => fallback.insert(self.shell.object_reader()?),
                };
                fallback.read(name, limit)
            }
        }
    }
}

/// The content of the object with the full ID `id`, if it's of `kind`.
///
/// `None` where `git cat-file <kind>` might do more, as peel a commit to
/// its tree, or say why it can't.
pub(super) fn content(repo: &gix::Repository, kind: &str, id: &str) -> Option<Vec<u8>> {
    if id.len() != repo.object_hash().len_in_hex() {
        return None;
    }
    let id = ObjectId::from_hex(id.as_bytes()).ok()?;
    let object = repo.try_find_object(id).ok()??;
    (object.kind.to_string() == kind).then(|| object.detach().data)
}

/// Whether the object with the full ID `id` exists. `None` where Git
/// might fetch it, or `id` isn't a full ID.
pub(super) fn exists(repo: &gix::Repository, promisor: bool, id: &str) -> Option<bool> {
    if id.len() != repo.object_hash().len_in_hex() {
        return None;
    }
    let id = ObjectId::from_hex(id.as_bytes()).ok()?;
    match repo.has_object(id) {
        true => Some(true),
        false if !promisor => Some(false),
        false => None,
    }
}

/// The tree that `treeish` names.
fn tree<'r>(repo: &'r gix::Repository, treeish: &str) -> Option<gix::Tree<'r>> {
    let id = super::refs::resolve(repo, OsStr::new(treeish))??;
    let id = ObjectId::from_hex(id.as_bytes()).ok()?;
    repo.find_object(id).ok()?.peel_to_tree().ok()
}

/// `ls-tree`'s mode and type for an entry.
fn mode_and_kind(kind: EntryKind) -> (String, &'static str) {
    let mode = match kind {
        EntryKind::Tree => "040000".to_owned(),
        kind => kind.as_octal_str().to_string(),
    };
    let kind = match kind {
        EntryKind::Tree => "tree",
        EntryKind::Commit => "commit",
        _ => "blob",
    };
    (mode, kind)
}

/// The entry at `path`, from the root of the tree `treeish` names, or
/// `Some(None)` if there's none.
///
/// Only for a plain path. `git ls-tree` reads one with a trailing `/` or
/// a glob differently.
pub(super) fn tree_entry(
    repo: &gix::Repository,
    treeish: &OsStr,
    path: &str,
) -> Option<Option<TreeEntry>> {
    if path.is_empty() || path.ends_with('/') || path.contains(['*', '?', '[', '\\']) {
        return None;
    }
    let tree = tree(repo, treeish.to_str()?)?;
    let Some(entry) = tree.lookup_entry_by_path(path).ok()? else {
        return Some(None);
    };
    let (mode, kind) = mode_and_kind(entry.mode().kind());
    Some(Some(TreeEntry {
        mode,
        kind: kind.to_owned(),
        id: entry.object_id().to_hex().to_string(),
    }))
}

/// Every blob under the tree `treeish` names, with its mode and its path
/// from the root, in the order `git ls-tree -r` lists them.
pub(super) fn tree_blobs(
    repo: &gix::Repository,
    treeish: &str,
) -> Option<Vec<(String, String, std::path::PathBuf)>> {
    let tree = tree(repo, treeish)?;
    let mut recorder = gix::traverse::tree::Recorder::default();
    tree.traverse().depthfirst(&mut recorder).ok()?;
    Some(
        recorder
            .records
            .into_iter()
            .filter(|entry| entry.mode.is_blob_or_symlink())
            .map(|entry| {
                let (mode, _) = mode_and_kind(entry.mode.kind());
                (
                    mode,
                    entry.oid.to_hex().to_string(),
                    crate::path_from_bytes(entry.filepath.as_bytes()),
                )
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::super::Gitoxide;
    use crate::backend::{Backend, Shell};
    use crate::tests::commit_helper::{commit_file, init_repo, run};

    /// The object's content as `read_object` gives it, or why it failed.
    fn read(backend: &dyn Backend, kind: &str, id: &str) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        backend
            .read_object(kind, id, &mut |r| r.read_to_end(&mut out).map(drop))
            .map(|()| out)
            .map_err(|e| e.failure().to_string())
    }

    #[test]
    fn knows_the_object_format_as_git_does() {
        for format in ["sha1", "sha256"] {
            let tmp = tempfile::TempDir::new().unwrap();
            let dir = tmp.path();
            run(
                dir,
                &["init", "--quiet", &format!("--object-format={format}")],
            );
            let (gitoxide, _) = Gitoxide::open(dir).unwrap();
            let shell = Shell::open(dir).0;
            assert_eq!(
                gitoxide.uses_sha256().unwrap(),
                shell.uses_sha256().unwrap(),
                "uses sha256 with {format}"
            );
            assert_eq!(
                gitoxide.empty_tree().unwrap(),
                shell.empty_tree().unwrap(),
                "empty tree with {format}"
            );
        }
    }

    #[test]
    fn reads_objects_as_git_does() {
        let tmp = init_repo();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join("sub/deeper")).unwrap();
        std::fs::write(dir.join("sub/deeper/c.txt"), "c").unwrap();
        std::fs::write(dir.join("run.sh"), "#!/bin/sh\n").unwrap();
        run(dir, &["update-index", "--add", "--chmod=+x", "run.sh"]);
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.txt", dir.join("link")).unwrap();
        commit_file(&tmp, "a.txt", b"a");
        run(dir, &["add", "-A"]);
        run(dir, &["commit", "-qm", "more"]);
        let submodule = crate::tests::commit_helper::head_oid(&tmp);
        run(
            dir,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{submodule},sm"),
            ],
        );
        run(dir, &["commit", "-qm", "submodule"]);
        run(dir, &["tag", "-a", "-m", "annotated", "v1"]);

        let (gitoxide, _) = Gitoxide::open(dir).unwrap();
        let shell = Shell::open(dir).0;
        let blob = shell.resolve(OsStr::new("HEAD:a.txt")).unwrap().unwrap();
        let tag = shell.resolve(OsStr::new("v1")).unwrap().unwrap();
        let commit = shell.resolve(OsStr::new("HEAD")).unwrap().unwrap();
        let missing = "0123456789012345678901234567890123456789";

        let names = [
            &*blob,
            &*tag,
            &*commit,
            missing,
            "HEAD",
            "HEAD:a.txt",
            "HEAD:nothing",
            "0123",
        ];
        let (mut ours, mut theirs) = (
            gitoxide.header_reader().unwrap(),
            shell.header_reader().unwrap(),
        );
        for name in names {
            assert_eq!(
                ours.header(name).unwrap(),
                theirs.header(name).unwrap(),
                "header {name}"
            );
        }
        let (mut ours, mut theirs) = (
            gitoxide.object_reader().unwrap(),
            shell.object_reader().unwrap(),
        );
        for name in names {
            for limit in [None, Some(1), Some(1024)] {
                assert_eq!(
                    ours.read(name, limit).unwrap(),
                    theirs.read(name, limit).unwrap(),
                    "read {name} {limit:?}"
                );
            }
        }
        for id in [&*blob, &*commit, missing, "HEAD"] {
            assert_eq!(
                gitoxide.object_exists(id).unwrap(),
                shell.object_exists(id).unwrap(),
                "exists {id}"
            );
        }
        for (kind, id) in [
            ("blob", &*blob),
            ("tag", &*tag),
            ("tree", &*commit),
            ("blob", &*commit),
            ("blob", missing),
        ] {
            assert_eq!(
                read(&gitoxide, kind, id),
                read(&shell, kind, id),
                "read_object {kind} {id}"
            );
        }
        assert_eq!(
            gitoxide.uses_sha256().unwrap(),
            shell.uses_sha256().unwrap()
        );
        for path in [
            "a.txt",
            "sub",
            "sub/deeper/c.txt",
            "run.sh",
            "link",
            "sm",
            "nothing",
            "sub/",
        ] {
            for treeish in ["HEAD", "v1"] {
                assert_eq!(
                    gitoxide.tree_entry(OsStr::new(treeish), path).unwrap(),
                    shell.tree_entry(OsStr::new(treeish), path).unwrap(),
                    "tree entry {treeish} {path}"
                );
            }
        }
        for treeish in ["HEAD", "HEAD~1", "v1", "HEAD^{tree}"] {
            assert_eq!(
                gitoxide.tree_blobs(treeish).unwrap(),
                shell.tree_blobs(treeish).unwrap(),
                "tree blobs {treeish}"
            );
        }
    }
}

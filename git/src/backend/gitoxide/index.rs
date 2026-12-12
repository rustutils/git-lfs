//! The index, read with gix.

use std::path::PathBuf;

use gix::bstr::ByteSlice;
use gix::worktree::stack::state::attributes::Source;

use super::{OrGix, unsupported};
use crate::{GixError, Unsupported};

/// The index entries whose attribute `attr` is set to `value`, as
/// `git ls-files --stage ':(attr:<attr>=<value>)'` lists them: mode, ID
/// and path from the root, in index order.
///
/// Attributes are read from the working tree, or the index where a
/// `.gitattributes` isn't checked out, as Git does. Unsupported for a
/// sparse index, whose directory entries Git expands first.
pub(super) fn entries_with_attr(
    repo: &gix::Repository,
    attr: &str,
    value: &str,
) -> Result<Vec<(String, String, PathBuf)>, GixError> {
    if repo.workdir().is_none() {
        // Git says why it needs one.
        return unsupported(Unsupported::Operation(
            "a repository without a working tree",
        ));
    }
    let index = repo.index_or_empty().or_gix()?;
    if index.is_sparse() {
        return unsupported(Unsupported::SparseIndex);
    }
    let mut stack = repo
        .attributes_only(&index, Source::WorktreeThenIdMapping)
        .or_gix()?;
    let mut outcome = stack.attribute_matches();
    outcome.initialize_with_selection(&Default::default(), [attr]);
    let mut entries = Vec::new();
    for entry in index.entries() {
        let path = entry.path(&index);
        outcome.reset();
        stack
            .at_entry(path, Some(entry.mode))
            .or_gix()?
            .matching_attributes(&mut outcome);
        let set = outcome.iter_selected().any(|found| {
            found
                .assignment
                .state
                .as_bstr()
                .is_some_and(|v| v == value.as_bytes())
        });
        if set {
            entries.push((
                format!("{:o}", entry.mode.bits()),
                entry.id.to_hex().to_string(),
                crate::path_from_bytes(path.as_bytes()),
            ));
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::super::Gitoxide;
    use crate::backend::{Backend, Shell};
    use crate::tests::commit_helper::{init_repo, run};

    #[test]
    fn lists_entries_with_an_attribute_as_git_does() {
        let tmp = init_repo();
        let dir = tmp.path();
        let write = |path: &str, content: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            ".gitattributes",
            "*.bin filter=lfs\n[attr]big filter=lfs\n*.big big\nnot/** -filter\n",
        );
        write("sub/.gitattributes", "*.txt filter=lfs\nkeep.bin !filter\n");
        write(".git/info/attributes", "*.info filter=lfs\n");
        for path in [
            "a.bin",
            "b.txt",
            "c.big",
            "d.info",
            "sub/e.txt",
            "sub/keep.bin",
            "sub/f.bin",
            "not/g.bin",
            "other/h.bin",
        ] {
            write(path, path);
        }
        run(dir, &["add", "-A"]);
        let check = |when: &str| {
            let (gitoxide, _) = Gitoxide::open(dir).unwrap();
            let shell = Shell::open(dir).0;
            for (attr, value) in [("filter", "lfs"), ("filter", "other")] {
                assert_eq!(
                    gitoxide.index_entries_with_attr(attr, value).unwrap(),
                    shell.index_entries_with_attr(attr, value).unwrap(),
                    "{attr}={value} {when}"
                );
            }
        };
        check("with the attributes checked out");
        std::fs::remove_file(dir.join("sub/.gitattributes")).unwrap();
        check("with one only in the index");
    }
}

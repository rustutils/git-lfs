//! Ref names from the command line and from the repository.
//!
//! Git allows ref names that aren't UTF-8. Most of the code passes refs
//! around as strings, so such a name is replaced by the object it points
//! at, which Git treats the same in a revision walk.

use std::ffi::{OsStr, OsString};

use git_lfs_git::Repo;

/// The ref `name` as a revision to give Git: the name itself if it's
/// UTF-8, or else the object it points at.
///
/// A name that isn't UTF-8 and doesn't resolve is kept with the bad
/// bytes replaced, to be reported as the invalid ref it is.
pub(crate) fn rev(repo: &Repo, name: &OsStr) -> String {
    if let Some(s) = name.to_str() {
        return s.to_owned();
    }
    git_lfs_git::refs::resolve(repo, name).unwrap_or_else(|| name.to_string_lossy().into_owned())
}

/// The refs whose names start with one of `prefixes`, or every ref if
/// there are none, each as [`rev`] gives it.
pub(crate) fn revs_matching(
    repo: &Repo,
    prefixes: &[&str],
) -> Result<Vec<String>, git_lfs_git::Error> {
    Ok(names(repo, prefixes)?
        .iter()
        .map(|r| rev(repo, r))
        .collect())
}

/// The full names of the refs whose names start with one of `prefixes`,
/// or of every ref if there are none, with their bytes kept on Unix.
pub(crate) fn names(repo: &Repo, prefixes: &[&str]) -> Result<Vec<OsString>, git_lfs_git::Error> {
    Ok(git_lfs_git::refs::list(repo, prefixes)?
        .iter()
        .map(|r| from_bytes(&r.name))
        .collect())
}

/// `bytes` as an `OsString`. Elsewhere than Unix, bytes that aren't UTF-8
/// are replaced.
pub(crate) fn from_bytes(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        OsStr::from_bytes(bytes).to_owned()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

//! Ref names from the command line, stdin, and `git for-each-ref`.
//!
//! Git allows ref names that aren't UTF-8. Most of the code passes refs
//! around as strings, so such a name is replaced by the object it points
//! at, which Git treats the same in a revision walk.

use std::ffi::{OsStr, OsString};
use std::path::Path;

/// The ref `name` as a revision to give Git: the name itself if it's
/// UTF-8, or else the object it points at.
///
/// A name that isn't UTF-8 and doesn't resolve is kept with the bad
/// bytes replaced, to be reported as the invalid ref it is.
pub(crate) fn rev(cwd: &Path, name: &OsStr) -> String {
    if let Some(s) = name.to_str() {
        return s.to_owned();
    }
    git_lfs_git::refs::resolve(cwd, name).unwrap_or_else(|| name.to_string_lossy().into_owned())
}

/// The refs matching `patterns`, or every ref if there are none, each as
/// [`rev`] gives it.
pub(crate) fn revs_matching(
    cwd: &Path,
    patterns: &[&str],
) -> Result<Vec<String>, git_lfs_git::Error> {
    let out = git_lfs_git::refs::for_each_ref(cwd, "%(refname)", patterns)?;
    Ok(lines(&out).iter().map(|r| rev(cwd, r)).collect())
}

/// The non-empty lines of `output`, such as ref names from Git or the
/// lines of stdin, with their bytes kept on Unix.
pub(crate) fn lines(output: &[u8]) -> Vec<OsString> {
    output
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(from_bytes)
        .collect()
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

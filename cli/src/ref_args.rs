//! Ref names from the command line, stdin, and `git for-each-ref`.
//!
//! Git allows ref names that aren't UTF-8. Most of the code passes refs
//! around as strings, so such a name is replaced by the object it points
//! at, which Git treats the same in a revision walk.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;

/// The ref `name` as a revision to give Git: the name itself if it's
/// UTF-8, or else the object it points at.
///
/// A name that isn't UTF-8 and doesn't resolve is kept with the bad
/// bytes replaced, to be reported as the invalid ref it is.
pub(crate) fn rev(cwd: &Path, name: &OsStr) -> String {
    if let Some(s) = name.to_str() {
        return s.to_owned();
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(name)
        .output();
    match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        _ => name.to_string_lossy().into_owned(),
    }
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

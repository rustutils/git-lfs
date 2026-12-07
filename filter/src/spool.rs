//! Holding input that has to be read before any of it can be written.

use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use git_lfs_pointer::CopyError;

use crate::error::{FileAction, FileError};
use crate::stages::copy;

/// The most of [`spool`]'s input kept in memory.
///
/// Pointers are far smaller.
const IN_MEMORY: u64 = 1024 * 1024;

/// Input read by [`spool`].
#[derive(Debug)]
pub struct Spooled(Inner);

#[derive(Debug)]
enum Inner {
    Memory(Cursor<Vec<u8>>),
    File(File),
}

/// Read all of `input`, to read it back from the start, once or more.
///
/// A megabyte is kept in memory. Larger input goes to an unnamed file in
/// `tmp_dir`, which is created if needed, so a large file never takes its
/// size in memory.
///
/// The smudge filter needs this for input that isn't a pointer, which it
/// writes back out. Git sends all of a file to `git lfs filter-process`
/// before it reads any of the reply, so the reply can't start until the
/// input has been read. A pointer may also be written back out after its
/// download fails.
pub fn spool<R: Read>(input: &mut R, tmp_dir: &Path) -> Result<Spooled, SpoolError> {
    let mut head = Vec::new();
    input
        .take(IN_MEMORY)
        .read_to_end(&mut head)
        .map_err(SpoolError::Read)?;
    if (head.len() as u64) < IN_MEMORY {
        return Ok(Spooled(Inner::Memory(Cursor::new(head))));
    }
    let file_error = |action, e| SpoolError::File(FileError::new(action, tmp_dir, e));
    std::fs::create_dir_all(tmp_dir).map_err(|e| file_error(FileAction::CreateDir, e))?;
    // The file has no name, so errors name its directory.
    let mut file =
        tempfile::tempfile_in(tmp_dir).map_err(|e| file_error(FileAction::CreateTemp, e))?;
    file.write_all(&head)
        .map_err(|e| file_error(FileAction::Write, e))?;
    drop(head);
    copy(input, &mut file).map_err(|e| match e {
        CopyError::Read(e) => SpoolError::Read(e),
        CopyError::Write(e) => file_error(FileAction::Write, e),
    })?;
    file.rewind().map_err(|e| file_error(FileAction::Read, e))?;
    Ok(Spooled(Inner::File(file)))
}

/// Why [`spool`] failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SpoolError {
    /// The input couldn't be read.
    #[error("can't read the input")]
    Read(#[source] io::Error),
    /// The temporary file for large input failed.
    #[error("can't hold the input in a temporary file")]
    File(#[source] FileError),
}

impl Read for Spooled {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.0 {
            Inner::Memory(cursor) => cursor.read(buf),
            Inner::File(file) => file.read(buf),
        }
    }
}

impl Seek for Spooled {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match &mut self.0 {
            Inner::Memory(cursor) => cursor.seek(pos),
            Inner::File(file) => file.seek(pos),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_twice(input: &[u8]) -> (Spooled, Vec<u8>) {
        let tmp = tempfile::TempDir::new().unwrap();
        // The directory doesn't exist yet.
        let mut spooled = spool(&mut { input }, &tmp.path().join("lfs/tmp")).unwrap();
        let mut first = Vec::new();
        spooled.read_to_end(&mut first).unwrap();
        spooled.rewind().unwrap();
        let mut second = Vec::new();
        spooled.read_to_end(&mut second).unwrap();
        assert_eq!(first, second);
        (spooled, first)
    }

    #[test]
    fn small_input_stays_in_memory() {
        let (spooled, read) = read_twice(b"version https://git-lfs.github.com/spec/v1\n");
        assert_eq!(read, b"version https://git-lfs.github.com/spec/v1\n");
        assert!(matches!(spooled.0, Inner::Memory(_)));
        let (spooled, read) = read_twice(b"");
        assert_eq!(read, b"");
        assert!(matches!(spooled.0, Inner::Memory(_)));
    }

    #[test]
    fn large_input_goes_to_a_file() {
        for size in [IN_MEMORY as usize, IN_MEMORY as usize + 1, 3_000_000] {
            let input: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let (spooled, read) = read_twice(&input);
            assert!(read == input, "{size} bytes");
            assert!(matches!(spooled.0, Inner::File(_)), "{size} bytes");
        }
    }
}

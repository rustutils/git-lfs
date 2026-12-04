//! Long-running `git cat-file` processes for reading many objects.
//!
//! [`CatFileBatchCheck`] reads object headers (type and size) and
//! [`CatFileBatch`] reads whole objects. Each keeps one `git cat-file`
//! process alive across lookups, since starting one per object would
//! dominate the cost of scanning thousands of them. The process exits
//! when the value is dropped. What it writes to stderr is read as it runs,
//! and goes into the error if it exits early.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use crate::child_stderr::Drain;
use crate::{CommandError, CommandFailure, Error, GitCommand};

/// An object header, from [`CatFileBatchCheck::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatFileHeader {
    /// The object exists.
    Found {
        /// Object ID in hex.
        oid: String,
        /// Object type: `blob`, `tree`, `commit`, or `tag`.
        kind: String,
        /// Size of the object's content in bytes.
        size: u64,
    },
    /// The object isn't in the repository.
    Missing {
        /// The object name as requested.
        oid: String,
    },
}

/// An object read by [`CatFileBatch::read`].
///
/// Any object type can be read, despite the name.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct BlobContent {
    /// Object ID in hex.
    pub oid: String,
    /// Object type: `blob`, `tree`, `commit`, or `tag`.
    pub kind: String,
    /// Size of [`content`](Self::content) in bytes.
    pub size: u64,
    /// The object's content.
    pub content: Vec<u8>,
}

/// A `git cat-file --batch-check` process, for reading object headers.
///
/// Use it to skip objects not worth reading in full, such as blobs too
/// large to be a pointer.
pub struct CatFileBatchCheck {
    process: Process,
}

/// A running `git cat-file` with its pipes.
struct Process {
    /// The command, for error messages.
    command: GitCommand,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr: Drain,
    child: Child,
}

impl Process {
    /// Start `git cat-file <option>` in `cwd`.
    fn spawn(cwd: &Path, option: &'static str) -> Result<Self, CommandError> {
        let mut command = Command::new("git");
        command.arg("-C").arg(cwd).args(["cat-file", option]);
        Self::start(command)
    }

    fn start(mut command: Command) -> Result<Self, CommandError> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| CommandError::spawn(&command, e))?;
        Ok(Self {
            command: GitCommand::of(&command),
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().expect("piped")),
            stderr: Drain::start(&mut child),
            child,
        })
    }

    /// The error for this process failing with `source`.
    fn error(&self, source: CommandFailure) -> CommandError {
        CommandError::of(self.command.clone(), source)
    }

    /// The error for reading from or writing to it failing.
    fn io(&self, e: io::Error) -> CommandError {
        self.error(CommandFailure::Io(e))
    }

    /// Ask for the object named `oid`, and read the header line of the
    /// reply.
    fn request(&mut self, oid: &str) -> Result<CatFileHeader, CommandError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(self.io(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "its input was closed",
            )));
        };
        // A failed write means it has exited, which the read shows too.
        let _ = writeln!(stdin, "{oid}").and_then(|()| stdin.flush());
        let mut line = String::new();
        if let Err(e) = self.stdout.read_line(&mut line) {
            return Err(self.io(e));
        }
        if line.is_empty() {
            return Err(self.exited());
        }
        parse_header(line.trim_end_matches('\n'))
            .map_err(|what| self.error(CommandFailure::UnexpectedOutput(what)))
    }

    /// Read exactly `buf.len()` bytes of the reply.
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), CommandError> {
        self.stdout.read_exact(buf).map_err(|e| self.io(e))
    }

    /// The error for a process that exited before it replied, with what it
    /// wrote to stderr.
    fn exited(&mut self) -> CommandError {
        drop(self.stdin.take());
        let code = self.child.wait().ok().and_then(|status| status.code());
        let stderr = self.stderr.finish();
        self.error(CommandFailure::Exited { code, stderr })
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Closing stdin makes cat-file exit.
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

impl CatFileBatchCheck {
    /// Start `git cat-file --batch-check` in `cwd`.
    pub fn spawn(cwd: &Path) -> Result<Self, Error> {
        Process::spawn(cwd, "--batch-check")
            .map(|process| Self { process })
            .map_err(|source| Error::ReadObjects { source })
    }

    /// Read the header of the object named `oid`.
    pub fn check(&mut self, oid: &str) -> Result<CatFileHeader, Error> {
        self.process
            .request(oid)
            .map_err(|source| Error::ReadObject {
                name: oid.to_owned(),
                source,
            })
    }
}

/// A `git cat-file --batch` process, for reading whole objects.
pub struct CatFileBatch {
    process: Process,
}

impl CatFileBatch {
    /// Start `git cat-file --batch` in `cwd`.
    pub fn spawn(cwd: &Path) -> Result<Self, Error> {
        Process::spawn(cwd, "--batch")
            .map(|process| Self { process })
            .map_err(|source| Error::ReadObjects { source })
    }

    /// Read the object named `oid` if it's smaller than `limit` bytes.
    ///
    /// `None` if it's missing or isn't that small. A larger object is
    /// skipped without being held in memory, which is what a search for
    /// pointers wants.
    pub fn read_below(&mut self, oid: &str, limit: u64) -> Result<Option<BlobContent>, Error> {
        self.read_below_command(oid, limit)
            .map_err(|source| Error::ReadObject {
                name: oid.to_owned(),
                source,
            })
    }

    /// [`Self::read_below`], with the error from the `git` command it runs.
    fn read_below_command(
        &mut self,
        oid: &str,
        limit: u64,
    ) -> Result<Option<BlobContent>, CommandError> {
        let header = self.process.request(oid)?;
        match header {
            CatFileHeader::Missing { .. } => Ok(None),
            CatFileHeader::Found { size, .. } if size >= limit => {
                // The content and its newline.
                let stdout = &mut self.process.stdout;
                let skipped =
                    std::io::copy(&mut stdout.by_ref().take(size + 1), &mut std::io::sink())
                        .map_err(|e| self.process.io(e))?;
                if skipped != size + 1 {
                    return Err(self.process.error(CommandFailure::UnexpectedOutput(
                        "output ended inside an object".into(),
                    )));
                }
                Ok(None)
            }
            CatFileHeader::Found { oid, kind, size } => {
                let mut content = vec![0u8; size as usize];
                self.process.read_exact(&mut content)?;
                let mut nl = [0u8; 1];
                self.process.read_exact(&mut nl)?;
                Ok(Some(BlobContent {
                    oid,
                    kind,
                    size,
                    content,
                }))
            }
        }
    }

    /// Read the object named `oid`, or `None` if it's missing.
    pub fn read(&mut self, oid: &str) -> Result<Option<BlobContent>, Error> {
        self.read_command(oid).map_err(|source| Error::ReadObject {
            name: oid.to_owned(),
            source,
        })
    }

    /// [`Self::read`], with the error from the `git` command it runs.
    fn read_command(&mut self, oid: &str) -> Result<Option<BlobContent>, CommandError> {
        let header = self.process.request(oid)?;
        match header {
            CatFileHeader::Missing { .. } => Ok(None),
            CatFileHeader::Found { oid, kind, size } => {
                let mut content = vec![0u8; size as usize];
                self.process.read_exact(&mut content)?;
                let mut nl = [0u8; 1];
                self.process.read_exact(&mut nl)?;
                if nl[0] != b'\n' {
                    return Err(self.process.error(CommandFailure::UnexpectedOutput(format!(
                        "expected a newline after the object, got byte 0x{:02x}",
                        nl[0]
                    ))));
                }
                Ok(Some(BlobContent {
                    oid,
                    kind,
                    size,
                    content,
                }))
            }
        }
    }
}

/// Parse a `git cat-file` header line, without its newline.
///
/// The line is `<oid> <type> <size>`, or `<oid> missing`.
fn parse_header(line: &str) -> Result<CatFileHeader, String> {
    let mut parts = line.splitn(3, ' ');
    let oid = parts
        .next()
        .ok_or_else(|| format!("empty header line {line:?}"))?
        .to_owned();
    let second = parts
        .next()
        .ok_or_else(|| format!("malformed header {line:?}"))?;
    if second == "missing" {
        return Ok(CatFileHeader::Missing { oid });
    }
    let size_str = parts
        .next()
        .ok_or_else(|| format!("missing size in {line:?}"))?;
    let size = size_str
        .parse::<u64>()
        .map_err(|e| format!("bad size {size_str:?}: {e}"))?;
    Ok(CatFileHeader::Found {
        oid,
        kind: second.to_owned(),
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::commit_helper::*;

    #[test]
    fn read_below_skips_a_large_blob_and_stays_in_step() {
        let repo = init_repo();
        commit_file(&repo, "big.txt", &[b'x'; 5000]);
        commit_file(&repo, "small.txt", b"small");
        let mut batch = CatFileBatch::spawn(repo.path()).unwrap();

        assert!(batch.read_below("HEAD:big.txt", 1024).unwrap().is_none());
        // The next answer is the next object's, not the rest of the last.
        let small = batch.read_below("HEAD:small.txt", 1024).unwrap().unwrap();
        assert_eq!(small.content, b"small");
        let big = batch.read("HEAD:big.txt").unwrap().unwrap();
        assert_eq!(big.size, 5000);
    }

    #[test]
    fn parse_header_found() {
        let h = parse_header("abc123 blob 42").unwrap();
        match h {
            CatFileHeader::Found { oid, kind, size } => {
                assert_eq!(oid, "abc123");
                assert_eq!(kind, "blob");
                assert_eq!(size, 42);
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn parse_header_missing() {
        let h = parse_header("abc123 missing").unwrap();
        assert!(matches!(h, CatFileHeader::Missing { oid } if oid == "abc123"));
    }

    #[test]
    fn parse_header_malformed() {
        assert!(parse_header("").is_err());
        assert!(parse_header("only-one-token").is_err());
        assert!(parse_header("oid blob not-a-size").is_err());
    }

    #[test]
    fn batch_check_known_blob() {
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"hello");
        // Find the blob OID via ls-tree (cheap shell).
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["ls-tree", "-r", "HEAD"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let blob_oid = stdout.split_whitespace().nth(2).unwrap();

        let mut bc = CatFileBatchCheck::spawn(repo.path()).unwrap();
        let h = bc.check(blob_oid).unwrap();
        match h {
            CatFileHeader::Found { kind, size, .. } => {
                assert_eq!(kind, "blob");
                assert_eq!(size, 5); // "hello"
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn batch_check_missing_oid() {
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"x");
        let mut bc = CatFileBatchCheck::spawn(repo.path()).unwrap();
        let nope = "0000000000000000000000000000000000000001";
        match bc.check(nope).unwrap() {
            CatFileHeader::Missing { oid } => assert_eq!(oid, nope),
            other => panic!("expected Missing, got {other:?}"),
        }
    }

    #[test]
    fn batch_reads_content_and_trailing_newline() {
        let repo = init_repo();
        // Use bytes that include a literal newline in the middle so we
        // exercise the read_exact path rather than relying on read_line.
        let content = b"line one\nline two\n";
        commit_file(&repo, "multi.txt", content);
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["ls-tree", "-r", "HEAD"])
            .output()
            .unwrap();
        let blob_oid = String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .nth(2)
            .unwrap()
            .to_owned();

        let mut b = CatFileBatch::spawn(repo.path()).unwrap();
        let blob = b.read(&blob_oid).unwrap().unwrap();
        assert_eq!(blob.kind, "blob");
        assert_eq!(blob.size, content.len() as u64);
        assert_eq!(blob.content, content);
    }

    #[test]
    fn batch_returns_none_for_missing() {
        let repo = init_repo();
        commit_file(&repo, "x.txt", b"x");
        let mut b = CatFileBatch::spawn(repo.path()).unwrap();
        let r = b.read("0000000000000000000000000000000000000001").unwrap();
        assert!(r.is_none());
    }

    #[test]
    fn batch_handles_many_queries_in_one_session() {
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"AAA");
        commit_file(&repo, "b.txt", b"BBBB");
        commit_file(&repo, "c.txt", b"CCCCC");

        // Collect all blob OIDs.
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["ls-tree", "-r", "HEAD"])
            .output()
            .unwrap();
        let oids: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.split_whitespace().nth(2).unwrap().to_owned())
            .collect();
        assert_eq!(oids.len(), 3);

        let mut b = CatFileBatch::spawn(repo.path()).unwrap();
        let mut sizes = Vec::new();
        for oid in &oids {
            let blob = b.read(oid).unwrap().unwrap();
            sizes.push(blob.size);
        }
        sizes.sort_unstable();
        assert_eq!(sizes, vec![3, 4, 5]);
    }

    /// Stderr that nobody read would block `cat-file` once the pipe is
    /// full, before it answers.
    #[test]
    fn a_lot_of_stderr_does_not_block() {
        use crate::child_stderr::tests::{noisy, within_ten_seconds};
        let repo = init_repo();
        commit_file(&repo, "a.txt", b"hello");
        let cat_file = format!(
            "exec git -C '{}' cat-file --batch-check",
            repo.path().display()
        );
        let header = within_ten_seconds(move || {
            let mut process = Process::start(noisy(&cat_file)).unwrap();
            process.request("HEAD:a.txt")
        });
        assert!(
            matches!(header, Ok(CatFileHeader::Found { size: 5, .. })),
            "{header:?}"
        );
    }

    #[test]
    fn an_early_exit_says_what_git_said() {
        let tmp = tempfile::TempDir::new().unwrap();
        // Not a repository, and nothing above it is taken for one.
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(tmp.path())
            .args(["cat-file", "--batch"])
            .env("GIT_CEILING_DIRECTORIES", tmp.path().parent().unwrap());
        let mut process = Process::start(command).unwrap();
        let error = process.request("HEAD").unwrap_err();
        assert_eq!(error.to_string(), "running git cat-file --batch");
        let failure = error.failure().to_string();
        assert!(
            failure.starts_with("exited with code 128: fatal: not a git repository"),
            "{failure}"
        );
    }
}

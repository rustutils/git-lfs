//! Parser for the `git fast-export` stream format.
//!
//! The format is in `git-fast-import(1)`. This reads what
//! `git fast-export --full-tree` produces: blobs, commits, tags, resets,
//! and the `feature`, `option`, `progress`, `checkpoint`, and `done`
//! commands. [`Reader::next`] reads one [`Command`] at a time. A large
//! blob's content goes to a temporary file, as [`Data`] describes.
//!
//! A commit's file changes end at a blank line or at the next command,
//! so the reader looks one line ahead. The newline after a data block is
//! optional.

use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};

/// Content larger than this is kept in a temporary file.
const IN_MEMORY: u64 = 1024 * 1024;

/// A blob's content, in memory, or in a temporary file if it's larger
/// than 1 MiB.
///
/// These are the files that migrate exists for, so a repository's large
/// files never have to fit in memory. The file is unnamed, and goes away
/// when the value is dropped.
#[derive(Debug)]
pub enum Data {
    Bytes(Vec<u8>),
    File { file: File, len: u64 },
}

impl Data {
    /// Read all of `input`, into a temporary file in `tmp_dir` if it's
    /// large.
    pub fn read_from(input: &mut impl Read, tmp_dir: &Path) -> io::Result<Self> {
        let mut head = Vec::new();
        input.take(IN_MEMORY).read_to_end(&mut head)?;
        if (head.len() as u64) < IN_MEMORY {
            return Ok(Self::Bytes(head));
        }
        std::fs::create_dir_all(tmp_dir)?;
        let mut file = tempfile::tempfile_in(tmp_dir)?;
        io::Write::write_all(&mut file, &head)?;
        let len = head.len() as u64 + io::copy(input, &mut file)?;
        Ok(Self::File { file, len })
    }

    /// An open file of `len` bytes, such as an object in the LFS store.
    pub fn from_file(file: File) -> io::Result<Self> {
        let len = file.metadata()?.len();
        Ok(Self::File { file, len })
    }

    pub fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::File { len, .. } => *len,
        }
    }

    /// The content, if it's in memory. Content in a file is too large to
    /// be a pointer.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::File { .. } => None,
        }
    }

    /// A reader of the content, from the start.
    pub fn reader(&self) -> io::Result<Box<dyn Read + '_>> {
        match self {
            Self::Bytes(bytes) => Ok(Box::new(bytes.as_slice())),
            Self::File { file, len } => {
                let mut file = file;
                file.rewind()?;
                Ok(Box::new(file.take(*len)))
            }
        }
    }

    /// The whole content in memory, for small files such as
    /// `.gitattributes`.
    pub fn to_vec(&self) -> io::Result<Vec<u8>> {
        match self {
            Self::Bytes(bytes) => Ok(bytes.clone()),
            Self::File { .. } => {
                let mut out = Vec::new();
                self.reader()?.read_to_end(&mut out)?;
                Ok(out)
            }
        }
    }
}

impl From<Vec<u8>> for Data {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}

/// Compares the content, for tests.
impl PartialEq for Data {
    fn eq(&self, other: &Self) -> bool {
        match (self.to_vec(), other.to_vec()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Data {}

/// A name from the stream: a path, a ref, or an identity line.
///
/// Git doesn't require these to be UTF-8, and old histories have authors
/// and file names in Latin-1 and other encodings. The bytes are kept and
/// written back as they were. [`Name::as_str`] is for matching and for
/// messages.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Name {
    bytes: Vec<u8>,
    /// The bytes as text with invalid sequences replaced, when they
    /// aren't UTF-8.
    lossy: Option<String>,
}

impl Name {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The name as text. Bytes that aren't UTF-8 are replaced, so don't
    /// write this back to the stream.
    pub fn as_str(&self) -> &str {
        match &self.lossy {
            Some(lossy) => lossy,
            None => std::str::from_utf8(&self.bytes).expect("checked when built"),
        }
    }
}

/// Reads as text, so a name can be matched like a `str`.
impl std::ops::Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl From<Vec<u8>> for Name {
    fn from(bytes: Vec<u8>) -> Self {
        let lossy = match std::str::from_utf8(&bytes) {
            Ok(_) => None,
            Err(_) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        };
        Self { bytes, lossy }
    }
}

impl From<&[u8]> for Name {
    fn from(bytes: &[u8]) -> Self {
        bytes.to_vec().into()
    }
}

impl From<String> for Name {
    fn from(s: String) -> Self {
        Self {
            bytes: s.into_bytes(),
            lossy: None,
        }
    }
}

impl From<&str> for Name {
    fn from(s: &str) -> Self {
        s.to_owned().into()
    }
}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        self.bytes == other.as_bytes()
    }
}

impl PartialEq<&str> for Name {
    fn eq(&self, other: &&str) -> bool {
        self.bytes == other.as_bytes()
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One top-level fast-export command.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Blob(Blob),
    Commit(Commit),
    Tag(Tag),
    Reset(Reset),
    Feature(String),
    Option(String),
    Progress(String),
    Checkpoint,
    Done,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Blob {
    pub mark: Option<u32>,
    pub original_oid: Option<String>,
    pub data: Data,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub ref_name: Name,
    pub mark: Option<u32>,
    pub original_oid: Option<String>,
    /// `<name> <email> <when>`, unparsed.
    pub author: Option<Name>,
    pub committer: Name,
    /// The commit's signatures, each as the rest of its `gpgsig` line,
    /// such as `sha1 openpgp`, and the signature itself.
    pub signatures: Vec<(String, Vec<u8>)>,
    pub encoding: Option<String>,
    pub message: Vec<u8>,
    pub from: Option<String>,
    pub merges: Vec<String>,
    pub file_changes: Vec<FileChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: Name,
    pub mark: Option<u32>,
    pub original_oid: Option<String>,
    pub from: String,
    pub tagger: Option<Name>,
    pub message: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reset {
    pub ref_name: Name,
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileChange {
    /// `M <mode> <dataref> <path>`.
    Modify {
        mode: String,
        dataref: DataRef,
        path: Name,
    },
    /// `M <mode> inline <path>` followed by a data block.
    ModifyInline {
        mode: String,
        path: Name,
        data: Vec<u8>,
    },
    /// `D <path>` or `filedelete <path>`.
    Delete { path: Name },
    /// `deleteall`, which `--full-tree` puts at the start of every
    /// commit.
    DeleteAll,
    /// A line written back as it was: a rename (`R`), a copy (`C`), or a
    /// note (`N`). `--full-tree` without `-M` or `-C` writes none of
    /// the first two.
    Raw(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataRef {
    /// `:<id>`, a mark set earlier in the stream.
    Mark(u32),
    /// An existing object's ID.
    Sha(String),
}

/// Streaming reader for fast-export output.
pub struct Reader<R: Read> {
    inner: BufReader<R>,
    /// Where large blobs go, or `None` to keep them in memory.
    tmp_dir: Option<PathBuf>,
    /// A line read ahead, or the first byte of one after a data block
    /// without its trailing newline.
    pending: Option<Vec<u8>>,
}

impl<R: Read> Reader<R> {
    pub fn new(r: R) -> Self {
        Self {
            inner: BufReader::new(r),
            tmp_dir: None,
            pending: None,
        }
    }

    /// Keep large blobs in temporary files in `tmp_dir`.
    #[must_use]
    pub fn with_tmp_dir(mut self, tmp_dir: PathBuf) -> Self {
        self.tmp_dir = Some(tmp_dir);
        self
    }

    /// Read the next command, or `None` at EOF.
    pub fn next(&mut self) -> io::Result<Option<Command>> {
        loop {
            let Some(line) = self.read_line()? else {
                return Ok(None);
            };
            if line.is_empty() {
                continue;
            }
            return self.parse_command(&line).map(Some);
        }
    }

    fn parse_command(&mut self, first: &[u8]) -> io::Result<Command> {
        if first == b"blob" {
            return Ok(Command::Blob(self.read_blob_body()?));
        }
        if let Some(rest) = first.strip_prefix(b"commit ") {
            return Ok(Command::Commit(self.read_commit_body(rest)?));
        }
        if let Some(rest) = first.strip_prefix(b"tag ") {
            return Ok(Command::Tag(self.read_tag_body(rest)?));
        }
        if let Some(rest) = first.strip_prefix(b"reset ") {
            return Ok(Command::Reset(self.read_reset_body(rest)?));
        }
        if let Some(rest) = first.strip_prefix(b"feature ") {
            return Ok(Command::Feature(text(rest)?));
        }
        if let Some(rest) = first.strip_prefix(b"option ") {
            return Ok(Command::Option(text(rest)?));
        }
        if let Some(rest) = first.strip_prefix(b"progress ") {
            return Ok(Command::Progress(text(rest)?));
        }
        if first == b"checkpoint" {
            return Ok(Command::Checkpoint);
        }
        if first == b"done" {
            return Ok(Command::Done);
        }
        Err(ParseError::Command(show(first)).into())
    }

    fn read_blob_body(&mut self) -> io::Result<Blob> {
        let mut mark = None;
        let mut original_oid = None;
        loop {
            let line = self.read_line()?.ok_or(ParseError::Eof("a blob"))?;
            if let Some(rest) = line.strip_prefix(b"mark :") {
                mark = Some(parse_mark(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"original-oid ") {
                original_oid = Some(text(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"data ") {
                let data = self.read_blob_data(rest)?;
                return Ok(Blob {
                    mark,
                    original_oid,
                    data,
                });
            } else {
                return Err(ParseError::Line("a blob", show(&line)).into());
            }
        }
    }

    fn read_commit_body(&mut self, ref_name: &[u8]) -> io::Result<Commit> {
        let mut mark = None;
        let mut original_oid = None;
        let mut author = None;
        let mut committer: Option<Name> = None;
        let mut signatures = Vec::new();
        let mut encoding = None;
        let mut message = Vec::new();
        let mut from = None;
        let mut merges = Vec::new();
        let mut have_message = false;

        while !have_message {
            let line = self
                .read_line()?
                .ok_or(ParseError::Eof("a commit header"))?;
            if let Some(rest) = line.strip_prefix(b"mark :") {
                mark = Some(parse_mark(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"original-oid ") {
                original_oid = Some(text(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"author ") {
                author = Some(rest.into());
            } else if let Some(rest) = line.strip_prefix(b"committer ") {
                committer = Some(rest.into());
            } else if let Some(rest) = line.strip_prefix(b"gpgsig ") {
                let kind = text(rest)?;
                let data = self
                    .read_line()?
                    .ok_or(ParseError::Eof("a commit signature"))?;
                let Some(len) = data.strip_prefix(b"data ") else {
                    return Err(ParseError::Expected {
                        expected: "the data of a commit signature",
                        got: show(&data),
                    }
                    .into());
                };
                signatures.push((kind, self.read_data_block(len)?));
            } else if let Some(rest) = line.strip_prefix(b"encoding ") {
                encoding = Some(text(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"data ") {
                message = self.read_data_block(rest)?;
                have_message = true;
            } else {
                return Err(ParseError::Line("a commit header", show(&line)).into());
            }
        }

        let mut file_changes = Vec::new();
        while let Some(line) = self.peek_line()? {
            if line.is_empty() {
                self.consume_peek();
                break;
            }
            if is_top_level_keyword(&line) {
                break;
            }
            self.consume_peek();
            if let Some(rest) = line.strip_prefix(b"from ") {
                from = Some(text(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"merge ") {
                merges.push(text(rest)?);
            } else if let Some(rest) = parse_file_change_start(&line) {
                let change = self.complete_file_change(rest)?;
                file_changes.push(change);
            } else {
                return Err(ParseError::Line("a commit", show(&line)).into());
            }
        }

        let committer = committer.ok_or(ParseError::Missing("a commit's committer line"))?;
        Ok(Commit {
            ref_name: ref_name.into(),
            mark,
            original_oid,
            author,
            committer,
            signatures,
            encoding,
            message,
            from,
            merges,
            file_changes,
        })
    }

    /// Finish a file change, reading the data block of an inline modify.
    fn complete_file_change(&mut self, start: FileChangeStart) -> io::Result<FileChange> {
        match start {
            FileChangeStart::Modify {
                mode,
                dataref,
                path,
            } => Ok(FileChange::Modify {
                mode,
                dataref,
                path,
            }),
            FileChangeStart::ModifyInline { mode, path } => {
                let line = self
                    .read_line()?
                    .ok_or(ParseError::Eof("an inline file change"))?;
                let count = line
                    .strip_prefix(b"data ")
                    .ok_or_else(|| ParseError::Expected {
                        expected: "`data <N>` after an inline file change",
                        got: show(&line),
                    })?;
                let data = self.read_data_block(count)?;
                Ok(FileChange::ModifyInline { mode, path, data })
            }
            FileChangeStart::Delete(path) => Ok(FileChange::Delete { path }),
            FileChangeStart::DeleteAll => Ok(FileChange::DeleteAll),
            FileChangeStart::Raw(raw) => Ok(FileChange::Raw(raw)),
        }
    }

    fn read_tag_body(&mut self, name: &[u8]) -> io::Result<Tag> {
        let mut mark = None;
        let mut original_oid = None;
        let mut from: Option<String> = None;
        let mut tagger = None;
        let mut message = Vec::new();
        let mut have_message = false;

        while !have_message {
            let line = self.read_line()?.ok_or(ParseError::Eof("a tag header"))?;
            if let Some(rest) = line.strip_prefix(b"mark :") {
                mark = Some(parse_mark(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"original-oid ") {
                original_oid = Some(text(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"from ") {
                from = Some(text(rest)?);
            } else if let Some(rest) = line.strip_prefix(b"tagger ") {
                tagger = Some(rest.into());
            } else if let Some(rest) = line.strip_prefix(b"data ") {
                message = self.read_data_block(rest)?;
                have_message = true;
            } else {
                return Err(ParseError::Line("a tag header", show(&line)).into());
            }
        }

        let from = from.ok_or(ParseError::Missing("a tag's from line"))?;
        Ok(Tag {
            name: name.into(),
            mark,
            original_oid,
            from,
            tagger,
            message,
        })
    }

    fn read_reset_body(&mut self, ref_name: &[u8]) -> io::Result<Reset> {
        let mut from = None;
        if let Some(line) = self.peek_line()? {
            if line.is_empty() {
                self.consume_peek();
            } else if let Some(rest) = line.strip_prefix(b"from ") {
                from = Some(text(rest)?);
                self.consume_peek();
                if let Some(next) = self.peek_line()?
                    && next.is_empty()
                {
                    self.consume_peek();
                }
            }
        }
        Ok(Reset {
            ref_name: ref_name.into(),
            from,
        })
    }

    /// Read a blob's data block, into a temporary file if it's large.
    fn read_blob_data(&mut self, count: &[u8]) -> io::Result<Data> {
        let Some(tmp_dir) = self.tmp_dir.clone() else {
            return self.read_data_block(count).map(Data::Bytes);
        };
        let count = parse_count(count)?;
        let mut block = (&mut self.inner).take(count);
        let data = Data::read_from(&mut block, &tmp_dir)?;
        if data.len() != count {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.skip_data_newline()?;
        Ok(data)
    }

    fn read_data_block(&mut self, count: &[u8]) -> io::Result<Vec<u8>> {
        let count = parse_count(count)?;
        let mut buf = vec![0u8; count as usize];
        self.inner.read_exact(&mut buf)?;
        self.skip_data_newline()?;
        Ok(buf)
    }

    /// Read past the optional newline after a data block.
    fn skip_data_newline(&mut self) -> io::Result<()> {
        let mut peek = [0u8; 1];
        if self.inner.read(&mut peek)? == 1 && peek[0] != b'\n' {
            self.pending = Some(peek.to_vec());
        }
        Ok(())
    }

    /// Read one line and strip the trailing `\n`. Returns `None` at EOF.
    fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        let line = self.peek_line()?;
        self.consume_peek();
        Ok(line)
    }

    /// The next line without its `\n`, left in place for the next read.
    fn peek_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut line = match self.pending.take() {
            // Either a whole line, or the first byte of one that the data
            // block reader kept.
            Some(p) if p.ends_with(b"\n") => p,
            Some(mut p) => {
                self.inner.read_until(b'\n', &mut p)?;
                p
            }
            None => {
                let mut buf = Vec::new();
                if self.inner.read_until(b'\n', &mut buf)? == 0 {
                    return Ok(None);
                }
                buf
            }
        };
        // Kept with its newline, which marks it as a whole line. The last
        // line of the stream may have none.
        if !line.ends_with(b"\n") {
            line.push(b'\n');
        }
        let stripped = line[..line.len() - 1].to_vec();
        self.pending = Some(line);
        Ok(Some(stripped))
    }

    fn consume_peek(&mut self) {
        self.pending = None;
    }
}

/// A part of the stream that Git writes in ASCII, such as an object ID.
/// The byte count of a `data <count>` line.
fn parse_count(count: &[u8]) -> io::Result<u64> {
    if count.starts_with(b"<<") {
        // The delimited form, which fast-export never writes.
        return Err(ParseError::Delimited(show(count)).into());
    }
    std::str::from_utf8(count)
        .ok()
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| ParseError::Count(show(count)).into())
}

fn text(bytes: &[u8]) -> io::Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| ParseError::NotUtf8(show(bytes)).into())
}

/// What was wrong with the stream from `git fast-export`.
///
/// It travels as the [`io::Error`] the parser returns.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ParseError {
    #[error("unrecognized fast-export command: {0:?}")]
    Command(String),
    /// A line that doesn't belong in the named part of the stream.
    #[error("unexpected line in {0}: {1:?}")]
    Line(&'static str, String),
    /// The stream ended in the named part.
    #[error("the stream ended in {0}")]
    Eof(&'static str),
    #[error("expected {expected}, got {got:?}")]
    Expected { expected: &'static str, got: String },
    #[error("missing {0}")]
    Missing(&'static str),
    #[error("invalid data count {0:?}")]
    Count(String),
    #[error("data <<DELIM form not supported: {0:?}")]
    Delimited(String),
    #[error("unexpected bytes in {0:?}")]
    NotUtf8(String),
    #[error("invalid mark :{0}")]
    Mark(String),
}

impl From<ParseError> for io::Error {
    fn from(e: ParseError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, e)
    }
}

/// A line for an error message.
fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn parse_mark(s: &[u8]) -> io::Result<u32> {
    std::str::from_utf8(s)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ParseError::Mark(show(s)).into())
}

fn is_top_level_keyword(line: &[u8]) -> bool {
    let word = line
        .split(|b| b.is_ascii_whitespace())
        .find(|w| !w.is_empty());
    matches!(
        word,
        Some(
            b"blob"
                | b"commit"
                | b"tag"
                | b"reset"
                | b"feature"
                | b"option"
                | b"progress"
                | b"checkpoint"
                | b"done"
        )
    )
}

/// A parsed file change line, before any inline data block is read.
enum FileChangeStart {
    Modify {
        mode: String,
        dataref: DataRef,
        path: Name,
    },
    ModifyInline {
        mode: String,
        path: Name,
    },
    Delete(Name),
    DeleteAll,
    Raw(Vec<u8>),
}

/// Undo Git's C-style quoting of a path, like Git's `unquote_c_style`.
///
/// fast-export quotes a path that has a space, double quote, backslash,
/// control character, or, with the default `core.quotePath`, a non-ASCII
/// byte. Non-ASCII bytes are written as three-digit octal escapes, so
/// `café` arrives as `caf\303\251`. Unknown escapes are kept as they are.
fn unquote_path(raw: &[u8]) -> Name {
    if !raw.starts_with(b"\"") || !raw.ends_with(b"\"") || raw.len() < 2 {
        return raw.into();
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out: Vec<u8> = Vec::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        let b = inner[i];
        i += 1;
        if b != b'\\' {
            out.push(b);
            continue;
        }
        let Some(&e) = inner.get(i) else {
            out.push(b'\\');
            break;
        };
        i += 1;
        let decoded = match e {
            b'"' => b'"',
            b'\\' => b'\\',
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'v' => 0x0b,
            b'0'..=b'3' if is_octal(inner.get(i)) && is_octal(inner.get(i + 1)) => {
                let value = (e - b'0') * 64 + (inner[i] - b'0') * 8 + (inner[i + 1] - b'0');
                i += 2;
                value
            }
            other => {
                out.push(b'\\');
                other
            }
        };
        out.push(decoded);
    }
    out.into()
}

fn is_octal(b: Option<&u8>) -> bool {
    b.is_some_and(|b| (b'0'..=b'7').contains(b))
}

fn parse_file_change_start(line: &[u8]) -> Option<FileChangeStart> {
    if line == b"deleteall" {
        return Some(FileChangeStart::DeleteAll);
    }
    if let Some(rest) = line.strip_prefix(b"M ") {
        // Unquote so the include and exclude globs see the real path.
        let mut parts = rest.splitn(3, |b| *b == b' ');
        let mode = text(parts.next()?).ok()?;
        let dataref_or_inline = text(parts.next()?).ok()?;
        let path = unquote_path(parts.next()?);
        if dataref_or_inline == "inline" {
            return Some(FileChangeStart::ModifyInline { mode, path });
        }
        let dataref = if let Some(id) = dataref_or_inline.strip_prefix(':') {
            DataRef::Mark(id.parse().ok()?)
        } else {
            DataRef::Sha(dataref_or_inline)
        };
        return Some(FileChangeStart::Modify {
            mode,
            dataref,
            path,
        });
    }
    if let Some(path) = line
        .strip_prefix(b"D ")
        .or_else(|| line.strip_prefix(b"filedelete "))
    {
        return Some(FileChangeStart::Delete(unquote_path(path)));
    }
    if line.starts_with(b"R ") || line.starts_with(b"C ") || line.starts_with(b"N ") {
        return Some(FileChangeStart::Raw(line.to_vec()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquote_path_decodes_octal_escapes() {
        assert_eq!(unquote_path(br#""caf\303\251.bin""#), "café.bin");
        assert_eq!(unquote_path(br#""a b\tc\"d\\e""#), "a b\tc\"d\\e");
        assert_eq!(unquote_path(br#""nul\000""#), "nul\0");
        assert_eq!(unquote_path(b"plain.bin"), "plain.bin");
        // Not a full octal escape, so kept as is.
        assert_eq!(unquote_path(br#""x\39""#), "x\\39");
    }

    #[test]
    fn names_that_are_not_utf8_keep_their_bytes() {
        // Latin-1, as old histories have it.
        let path = unquote_path(br#""caf\351.bin""#);
        assert_eq!(path.as_bytes(), b"caf\xe9.bin");
        assert_eq!(path.as_str(), "caf\u{fffd}.bin");

        let s = b"commit refs/heads/main\n\
                  author J\xf6rg <j@example.com> 1 +0000\n\
                  committer J\xf6rg <j@example.com> 1 +0000\n\
                  data 1\nm\n\
                  M 100644 :1 \"caf\\351.bin\"\n\
                  \n";
        let cmds = read_all(s);
        let Command::Commit(c) = &cmds[0] else {
            panic!("got {cmds:?}");
        };
        assert_eq!(c.committer.as_bytes(), b"J\xf6rg <j@example.com> 1 +0000");
        assert_eq!(
            c.author.as_ref().unwrap().as_bytes(),
            c.committer.as_bytes()
        );
        assert!(matches!(
            &c.file_changes[0],
            FileChange::Modify { path, .. } if path.as_bytes() == b"caf\xe9.bin"
        ));
    }

    fn read_all(input: &[u8]) -> Vec<Command> {
        let mut reader = Reader::new(input);
        let mut out = Vec::new();
        while let Some(cmd) = reader.next().unwrap() {
            out.push(cmd);
        }
        out
    }

    #[test]
    fn parses_simple_blob() {
        let s = b"blob\nmark :1\ndata 5\nhello\n";
        let cmds = read_all(s);
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            Command::Blob(b) => {
                assert_eq!(b.mark, Some(1));
                assert_eq!(b.data.as_bytes(), Some(&b"hello"[..]));
            }
            other => panic!("expected blob, got {other:?}"),
        }
    }

    #[test]
    fn parses_blob_with_original_oid() {
        let s = b"blob\nmark :1\noriginal-oid abc123\ndata 3\nfoo\n";
        let cmds = read_all(s);
        match &cmds[0] {
            Command::Blob(b) => {
                assert_eq!(b.original_oid.as_deref(), Some("abc123"));
                assert_eq!(b.data.as_bytes(), Some(&b"foo"[..]));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_blob_with_binary_data() {
        // A NUL and an LF in the data mustn't confuse the framing.
        let s: Vec<u8> = b"blob\nmark :1\ndata 4\n"
            .iter()
            .copied()
            .chain([0u8, b'\n', 0xff, 0u8])
            .chain(*b"\n")
            .collect();
        let cmds = read_all(&s);
        match &cmds[0] {
            Command::Blob(b) => {
                assert_eq!(b.data.as_bytes(), Some(&[0u8, b'\n', 0xff, 0u8][..]));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_simple_commit() {
        let s = b"commit refs/heads/main\n\
                  mark :2\n\
                  author Alice <a@example> 1234567890 +0000\n\
                  committer Alice <a@example> 1234567890 +0000\n\
                  data 11\n\
                  initial msg\n\
                  M 100644 :1 hello.txt\n\
                  \n";
        let cmds = read_all(s);
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            Command::Commit(c) => {
                assert_eq!(c.ref_name, "refs/heads/main");
                assert_eq!(c.mark, Some(2));
                assert_eq!(
                    c.author.as_deref(),
                    Some("Alice <a@example> 1234567890 +0000")
                );
                assert_eq!(c.message, b"initial msg");
                assert_eq!(c.file_changes.len(), 1);
                match &c.file_changes[0] {
                    FileChange::Modify {
                        mode,
                        dataref,
                        path,
                    } => {
                        assert_eq!(mode, "100644");
                        assert_eq!(dataref, &DataRef::Mark(1));
                        assert_eq!(path, "hello.txt");
                    }
                    other => panic!("got {other:?}"),
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_commit_with_full_tree_deleteall() {
        let s = b"commit refs/heads/main\n\
                  committer A <a@b> 1 +0000\n\
                  data 1\n\
                  m\n\
                  from :1\n\
                  deleteall\n\
                  M 100644 :2 a.txt\n\
                  M 100644 :3 b.txt\n\
                  \n";
        let cmds = read_all(s);
        match &cmds[0] {
            Command::Commit(c) => {
                assert_eq!(c.from.as_deref(), Some(":1"));
                assert_eq!(c.file_changes.len(), 3);
                assert!(matches!(c.file_changes[0], FileChange::DeleteAll));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_commit_with_inline_modify() {
        let s = b"commit refs/heads/main\n\
                  committer A <a@b> 1 +0000\n\
                  data 1\n\
                  m\n\
                  M 100644 inline notes.txt\n\
                  data 5\n\
                  hello\n";
        let cmds = read_all(s);
        match &cmds[0] {
            Command::Commit(c) => {
                assert_eq!(c.file_changes.len(), 1);
                match &c.file_changes[0] {
                    FileChange::ModifyInline { mode, path, data } => {
                        assert_eq!(mode, "100644");
                        assert_eq!(path, "notes.txt");
                        assert_eq!(data, b"hello");
                    }
                    other => panic!("got {other:?}"),
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_reset_with_from() {
        let s = b"reset refs/heads/main\nfrom :42\n\n";
        let cmds = read_all(s);
        match &cmds[0] {
            Command::Reset(r) => {
                assert_eq!(r.ref_name, "refs/heads/main");
                assert_eq!(r.from.as_deref(), Some(":42"));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_reset_without_from() {
        let s = b"reset refs/heads/main\n\nblob\nmark :1\ndata 0\n\n";
        let cmds = read_all(s);
        assert_eq!(cmds.len(), 2);
        match &cmds[0] {
            Command::Reset(r) => {
                assert_eq!(r.ref_name, "refs/heads/main");
                assert_eq!(r.from, None);
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_tag() {
        let s = b"tag v1.0\n\
                  from :5\n\
                  tagger Bob <b@example> 1234 +0000\n\
                  data 8\n\
                  release.\n";
        let cmds = read_all(s);
        match &cmds[0] {
            Command::Tag(t) => {
                assert_eq!(t.name, "v1.0");
                assert_eq!(t.from, ":5");
                assert_eq!(t.message, b"release.");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn parses_feature_option_progress_done() {
        let s = b"feature done\noption git config a=b\nprogress halfway\ndone\n";
        let cmds = read_all(s);
        assert!(matches!(&cmds[0], Command::Feature(s) if s == "done"));
        assert!(matches!(&cmds[1], Command::Option(s) if s == "git config a=b"));
        assert!(matches!(&cmds[2], Command::Progress(s) if s == "halfway"));
        assert!(matches!(&cmds[3], Command::Done));
    }

    #[test]
    fn handles_multiple_commands_back_to_back() {
        let s = b"blob\nmark :1\ndata 1\na\n\
                  blob\nmark :2\ndata 1\nb\n\
                  commit refs/heads/main\n\
                  committer A <a@b> 1 +0000\n\
                  data 1\nm\n\
                  M 100644 :1 a\n\
                  M 100644 :2 b\n\
                  \n";
        let cmds = read_all(s);
        assert_eq!(cmds.len(), 3);
        assert!(matches!(&cmds[0], Command::Blob(_)));
        assert!(matches!(&cmds[1], Command::Blob(_)));
        match &cmds[2] {
            Command::Commit(c) => assert_eq!(c.file_changes.len(), 2),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn errors_on_unknown_command() {
        let s = b"flapdoodle\n";
        let mut reader = Reader::new(&s[..]);
        let err = reader.next().unwrap_err();
        assert!(err.to_string().contains("unrecognized"));
    }

    #[test]
    fn parses_delete_and_keeps_rename_and_copy_as_they_are() {
        let s = b"commit refs/heads/main\n\
                  committer A <a@b> 1 +0000\n\
                  data 1\nm\n\
                  D \"old file.txt\"\n\
                  R \"from a.txt\" to.txt\n\
                  C base.txt copy.txt\n\
                  \n";
        let cmds = read_all(s);
        match &cmds[0] {
            Command::Commit(c) => {
                assert_eq!(c.file_changes.len(), 3);
                assert!(matches!(
                    &c.file_changes[0],
                    FileChange::Delete { path } if path == "old file.txt"
                ));
                assert_eq!(
                    c.file_changes[1],
                    FileChange::Raw(b"R \"from a.txt\" to.txt".to_vec())
                );
                assert_eq!(
                    c.file_changes[2],
                    FileChange::Raw(b"C base.txt copy.txt".to_vec())
                );
            }
            other => panic!("got {other:?}"),
        }
    }
}

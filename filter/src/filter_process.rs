//! Git's long-running filter protocol.
//!
//! After a handshake, Git sends clean and smudge requests over pkt-line
//! framing, and each one is answered with [`clean`] or [`smudge_with_fetch`].
//!
//! When Git offers the `delay` capability, as in a checkout, a smudge
//! request whose object is missing is answered with `status=delayed`. When
//! Git then asks which files are available, the delayed objects are
//! downloaded together with [`Fetch::fetch_delayed`], and Git asks for each
//! file again.

use std::collections::HashMap;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use git_lfs_git::pktline;
use git_lfs_pointer::Pointer;
use git_lfs_store::Store;

use bstr::{ByteSlice, ByteVec};

use crate::{
    CleanError, ExtensionCommands, FetchError, SmudgeError, SmudgeOutcome, SpoolError, Spooled,
    clean, detect_pointer, smudge_with_fetch, spool,
};

/// Why one clean or smudge request failed.
///
/// Git only learns that the request failed, so the reason goes to
/// [`Fetch::report`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RequestError {
    /// Cleaning the file failed.
    #[error("can't clean {}", path.display())]
    Clean {
        path: PathBuf,
        #[source]
        source: CleanError,
    },
    /// Smudging the file failed, other than by a failed download.
    #[error("can't smudge {}", path.display())]
    Smudge {
        path: PathBuf,
        #[source]
        source: SmudgeError,
    },
}

/// Things that can go wrong while running [`filter_process`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FilterProcessError {
    /// Reading from or writing to Git failed.
    #[error("can't talk to Git")]
    Io(#[from] io::Error),
    /// Git's handshake was malformed, or didn't offer version 2 or both the
    /// clean and smudge capabilities.
    #[error("the filter-process handshake failed")]
    Handshake(#[from] HandshakeError),
    /// The content Git sent to smudge couldn't be held.
    #[error("can't smudge {}", path.display())]
    Spool {
        path: PathBuf,
        #[source]
        source: SpoolError,
    },
    /// A request had no `command` header.
    #[error("filter-process: missing required header {0:?}")]
    MissingHeader(&'static str),
    /// A request's command wasn't `clean`, `smudge`, or
    /// `list_available_blobs`.
    #[error("filter-process: unknown command {0:?}")]
    UnknownCommand(String),
}

/// What was wrong with Git's side of the filter-process handshake.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HandshakeError {
    /// Git sent a flush where its welcome should be.
    #[error("expected git-filter-client, got a flush")]
    NoWelcome,
    /// Git's welcome was something else.
    #[error("expected git-filter-client, got {0:?}")]
    Welcome(String),
    /// Git doesn't speak version 2 of the protocol.
    #[error("Git doesn't offer version=2 (it offers {0:?})")]
    NoVersion2(Vec<String>),
    /// Git can't do both clean and smudge.
    #[error("Git doesn't offer {required} (it offers {offered:?})")]
    MissingCapability {
        required: &'static str,
        offered: Vec<String>,
    },
}

/// What Git said about a smudge request, for the `fetch` callback of
/// [`filter_process`].
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct SmudgeRequest<'a> {
    /// The file's path in the working tree.
    pub pathname: &'a Path,
    /// The commit or tree being checked out, from Git's `treeish`
    /// metadata.
    ///
    /// Git leaves it out in some cases, such as a sparse checkout.
    pub treeish: Option<&'a str>,
}

/// A smudge request answered with `status=delayed`, whose object is
/// downloaded before Git asks for the file again.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DelayedObject {
    /// The object's pointer.
    pub pointer: Pointer,
    /// The file's path in the working tree.
    pub pathname: PathBuf,
    /// The request's treeish, as in [`SmudgeRequest`].
    pub treeish: Option<String>,
}

/// Downloads the objects that smudge requests need, for
/// [`filter_process`].
///
/// A closure taking a pointer and a [`SmudgeRequest`] is one, which
/// downloads delayed objects one at a time.
pub trait Fetch {
    /// Download the object for `pointer` into the store.
    fn fetch(&mut self, pointer: &Pointer, request: &SmudgeRequest) -> Result<(), FetchError>;

    /// Download the objects of delayed smudge requests into the store,
    /// together.
    ///
    /// Failures aren't returned. An object still missing when Git asks
    /// for its file again is downloaded with [`fetch`](Self::fetch), which
    /// reports the error. The default does nothing, so each object is
    /// downloaded then, on its own.
    fn fetch_delayed(&mut self, objects: &[DelayedObject]) {
        let _ = objects;
    }

    /// Say why a request failed, as Git only learns that it did.
    ///
    /// The default logs the error and its sources on one line, as an error.
    fn report(&mut self, error: &RequestError) {
        let mut line = format!("git-lfs: {error}");
        let mut source = std::error::Error::source(error);
        while let Some(e) = source {
            let message = e.to_string();
            if !line.contains(&message) {
                line.push_str(": ");
                line.push_str(&message);
            }
            source = e.source();
        }
        log::error!("{line}");
    }
}

impl<F> Fetch for F
where
    F: FnMut(&Pointer, &SmudgeRequest) -> Result<(), FetchError>,
{
    fn fetch(&mut self, pointer: &Pointer, request: &SmudgeRequest) -> Result<(), FetchError> {
        self(pointer, request)
    }
}

/// What [`filter_process`] does with smudge requests.
///
/// Clean requests are unaffected. The default smudges every path, with
/// no extensions.
#[derive(Clone, Copy)]
pub struct FilterProcessOptions<'a> {
    /// Give Git the pointer back unchanged, as `GIT_LFS_SKIP_SMUDGE` asks.
    pub skip_smudge: bool,
    /// After a failed download, give Git the pointer with
    /// `status=success`, so the checkout goes on, as
    /// `lfs.skipdownloaderrors` asks.
    pub skip_download_errors: bool,
    /// The configured pointer extensions, which clean requests run too.
    pub extensions: &'a [ExtensionCommands],
    /// Whether to smudge a path, such as one `lfs.fetchexclude` doesn't
    /// match.
    ///
    /// A path it returns false for gets the pointer back unchanged. It
    /// gets the path with any bytes that aren't UTF-8 replaced.
    pub smudge_path_filter: &'a dyn Fn(&str) -> bool,
}

impl Default for FilterProcessOptions<'_> {
    fn default() -> Self {
        Self {
            skip_smudge: false,
            skip_download_errors: false,
            extensions: &[],
            smudge_path_filter: &|_| true,
        }
    }
}

/// Serve Git's long-running filter protocol on `input` and `output`.
///
/// `input` and `output` are usually stdin and stdout. Returns when Git
/// closes its end. A failed clean or smudge is reported to Git as
/// `status=error` and the session continues. A malformed request ends it
/// with an error.
///
/// A file's content is never held in memory whole. A clean request's
/// content goes to the store as Git sends it. A smudge request's content
/// is read with [`spool`] before the reply starts, since Git sends all of
/// it before reading any reply.
///
/// `fetch` downloads missing objects, as for [`smudge_with_fetch`], and
/// the objects of delayed requests. A closure that always fails makes every
/// missing object a `status=error`.
///
/// Smudge requests whose content isn't a pointer are passed through, and
/// their paths are logged in a warning at the end of the session, as files
/// that should have been pointers.
pub fn filter_process<R, W, F>(
    store: &Store,
    input: R,
    output: W,
    fetch: &mut F,
    options: &FilterProcessOptions,
) -> Result<(), FilterProcessError>
where
    R: Read,
    W: Write,
    F: Fetch,
{
    let FilterProcessOptions {
        skip_smudge,
        skip_download_errors,
        extensions,
        smudge_path_filter,
    } = *options;
    let mut reader = pktline::Reader::new(input);
    let mut writer = pktline::Writer::new(output);

    let can_delay = handshake(&mut reader, &mut writer)?;

    let mut malformed: Vec<PathBuf> = Vec::new();
    // Delayed requests whose objects haven't been downloaded yet.
    let mut pending: Vec<DelayedObject> = Vec::new();
    // The pointers of delayed files, by path, until Git asks for them
    // again, without the content.
    let mut delayed: HashMap<PathBuf, Pointer> = HashMap::new();

    loop {
        // EOF between requests is how Git ends the session.
        let headers = match read_headers(&mut reader) {
            Ok(Some(h)) => h,
            Ok(None) => break,
            Err(FilterProcessError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(e) => return Err(e),
        };

        let Headers {
            map: headers,
            pathname,
        } = headers;
        let pathname = pathname.as_path();
        let mut payload = Payload::new(&mut reader);
        let command = headers
            .get("command")
            .ok_or(FilterProcessError::MissingHeader("command"))?;
        let request = SmudgeRequest {
            pathname,
            treeish: headers.get("treeish").map(String::as_str),
        };

        match command.as_str() {
            "clean" => {
                process_clean(
                    store,
                    &mut writer,
                    &mut payload,
                    pathname,
                    extensions,
                    fetch,
                )?;
            }
            "smudge" => {
                // Reading the content is reading from Git.
                let spool_error = |e| match e {
                    SpoolError::Read(e) => FilterProcessError::Io(e),
                    source => FilterProcessError::Spool {
                        path: pathname.to_owned(),
                        source,
                    },
                };
                let mut content = spool(&mut payload, &store.tmp_dir()).map_err(spool_error)?;
                payload.finish()?;
                if let Some(pointer) = delayed.remove(pathname)
                    && content.seek(io::SeekFrom::End(0))? == 0
                {
                    content = spool(&mut pointer.encode().as_bytes(), &store.tmp_dir())
                        .map_err(spool_error)?;
                }
                content.rewind()?;
                if skip_smudge || !smudge_path_filter(&pathname.to_string_lossy()) {
                    process_smudge_passthrough(&mut writer, &mut content)?;
                    writer.flush()?;
                    continue;
                }
                let may_delay = can_delay && headers.get("can-delay").is_some_and(|v| v == "1");
                if may_delay {
                    let (_, pointer) = detect_pointer(&mut content)?;
                    content.rewind()?;
                    if let Some(pointer) = pointer
                        && !pointer.is_empty()
                        && !store.contains_with_size(pointer.oid, pointer.size)
                    {
                        delayed.insert(pathname.to_owned(), pointer.clone());
                        pending.push(DelayedObject {
                            pointer,
                            pathname: pathname.to_owned(),
                            treeish: request.treeish.map(str::to_owned),
                        });
                        writer.write_text("status=delayed")?;
                        writer.write_flush()?;
                        writer.flush()?;
                        continue;
                    }
                }
                let outcome = process_smudge(
                    store,
                    &mut writer,
                    &mut content,
                    &request,
                    extensions,
                    fetch,
                    skip_download_errors,
                )?;
                if matches!(outcome, Some(SmudgeOutcome::Passthrough)) {
                    malformed.push(pathname.to_owned());
                }
            }
            "list_available_blobs" => {
                // Git sends this once it has asked for every file, and
                // then asks again until the list is empty.
                if !pending.is_empty() {
                    fetch.fetch_delayed(&pending);
                }
                for object in pending.drain(..) {
                    let mut line = b"pathname=".to_vec();
                    line.extend_from_slice(&Vec::from_path_lossy(&object.pathname));
                    line.push(b'\n');
                    writer.write_data(&line)?;
                }
                writer.write_flush()?;
                writer.write_text("status=success")?;
                writer.write_flush()?;
            }
            other => return Err(FilterProcessError::UnknownCommand(other.into())),
        }
        writer.flush()?;
    }

    if !malformed.is_empty() {
        report_malformed(&malformed);
    }
    Ok(())
}

/// Warn about the files that should have been pointers, with upstream's
/// wording.
fn report_malformed(malformed: &[PathBuf]) {
    let mut message = match malformed.len() {
        1 => "Encountered 1 file that should have been a pointer, but wasn't:".to_owned(),
        n => format!("Encountered {n} files that should have been pointers, but weren't:"),
    };
    for name in malformed {
        message.push_str(&format!("\n\t{}", name.display()));
    }
    log::warn!("{message}");
}

/// Exchange versions and capabilities with Git.
///
/// Returns whether Git offered the `delay` capability, which is then ours
/// too.
fn handshake<R: Read, W: Write>(
    reader: &mut pktline::Reader<R>,
    writer: &mut pktline::Writer<W>,
) -> Result<bool, FilterProcessError> {
    let welcome = reader
        .read_text()?
        .into_text()?
        .ok_or(HandshakeError::NoWelcome)?;
    if welcome != "git-filter-client" {
        return Err(HandshakeError::Welcome(welcome).into());
    }
    let mut versions = Vec::new();
    while let Some(line) = reader.read_text()?.into_text()? {
        versions.push(line);
    }
    if !versions.iter().any(|v| v == "version=2") {
        return Err(HandshakeError::NoVersion2(versions).into());
    }
    writer.write_text("git-filter-server")?;
    writer.write_text("version=2")?;
    writer.write_flush()?;
    // Git sends its capabilities only after reading our version reply.
    writer.flush()?;

    let mut caps = Vec::new();
    while let Some(line) = reader.read_text()?.into_text()? {
        caps.push(line);
    }
    for required in ["capability=clean", "capability=smudge"] {
        if !caps.iter().any(|c| c == required) {
            return Err(HandshakeError::MissingCapability {
                required,
                offered: caps,
            }
            .into());
        }
    }
    let delay = caps.iter().any(|c| c == "capability=delay");

    writer.write_text("capability=clean")?;
    writer.write_text("capability=smudge")?;
    if delay {
        writer.write_text("capability=delay")?;
    }
    writer.write_flush()?;
    writer.flush()?;
    Ok(delay)
}

/// A request's headers.
#[derive(Default)]
struct Headers {
    /// Every header but `pathname`, with any bytes that aren't UTF-8
    /// replaced.
    map: HashMap<String, String>,
    /// The `pathname` header, or empty if there wasn't one.
    ///
    /// It needn't be UTF-8. The bytes are kept on Unix. Elsewhere paths
    /// are Unicode, so bytes that aren't UTF-8 are replaced.
    pathname: PathBuf,
}

fn read_headers<R: Read>(
    reader: &mut pktline::Reader<R>,
) -> Result<Option<Headers>, FilterProcessError> {
    // Git doesn't send a bare flush here. Without a header before it,
    // treat it as the end.
    let mut headers: Option<Headers> = None;
    while let Some(line) = read_header(reader)? {
        headers.get_or_insert_default().insert(&line);
    }
    Ok(headers)
}

impl Headers {
    /// Add the header `line`, `key=value`.
    fn insert(&mut self, line: &[u8]) {
        let Some(eq) = line.iter().position(|&b| b == b'=') else {
            return;
        };
        let (key, value) = (&line[..eq], &line[eq + 1..]);
        if key == b"pathname" {
            self.pathname = value.to_path_lossy().into_owned();
        } else {
            self.map.insert(
                String::from_utf8_lossy(key).into_owned(),
                String::from_utf8_lossy(value).into_owned(),
            );
        }
    }
}

/// Read one header line, without its LF, or `None` for a flush packet.
fn read_header<R: Read>(reader: &mut pktline::Reader<R>) -> io::Result<Option<Vec<u8>>> {
    let Some(mut bytes) = reader.read_packet()?.into_data()? else {
        return Ok(None);
    };
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(Some(bytes))
}

/// The content of one request.
///
/// This is the data of each packet up to the flush packet, read from Git
/// as it's needed.
struct Payload<'a, R: Read> {
    reader: &'a mut pktline::Reader<R>,
    packet: Vec<u8>,
    position: usize,
    /// Whether the flush packet has been read.
    ended: bool,
    /// Why reading failed, if it did.
    ///
    /// The request can't be finished then.
    failed: Option<(io::ErrorKind, String)>,
}

impl<'a, R: Read> Payload<'a, R> {
    fn new(reader: &'a mut pktline::Reader<R>) -> Self {
        Self {
            reader,
            packet: Vec::new(),
            position: 0,
            ended: false,
            failed: None,
        }
    }

    /// Read the next packet, if the current one is used up.
    fn fill(&mut self) -> io::Result<()> {
        if let Some((kind, message)) = &self.failed {
            return Err(io::Error::new(*kind, message.clone()));
        }
        while self.position == self.packet.len() && !self.ended {
            match self
                .reader
                .read_packet()
                .and_then(pktline::Packet::into_data)
            {
                Ok(Some(packet)) => {
                    self.packet = packet;
                    self.position = 0;
                }
                Ok(None) => self.ended = true,
                Err(e) => {
                    self.failed = Some((e.kind(), e.to_string()));
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Read past whatever is left, so the next request starts where it
    /// should.
    ///
    /// Fails if reading failed at any point, also earlier.
    fn finish(&mut self) -> io::Result<()> {
        loop {
            self.position = self.packet.len();
            self.fill()?;
            if self.ended {
                return Ok(());
            }
        }
    }
}

impl<R: Read> Read for Payload<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.fill()?;
        let n = buf.len().min(self.packet.len() - self.position);
        buf[..n].copy_from_slice(&self.packet[self.position..self.position + n]);
        self.position += n;
        Ok(n)
    }
}

/// Answer one clean request.
///
/// The reply is `status=success` and a flush, the content and a flush, then
/// the final status and a flush. The content is a pointer, so it's made
/// before any of the reply is written, while Git is still sending the file.
fn process_clean<R: Read, W: Write, F: Fetch>(
    store: &Store,
    writer: &mut pktline::Writer<W>,
    payload: &mut Payload<'_, R>,
    pathname: &Path,
    extensions: &[ExtensionCommands],
    fetch: &mut F,
) -> Result<(), FilterProcessError> {
    let mut pointer = Vec::new();
    let cleaned = clean(store, payload, &mut pointer, pathname, extensions);
    payload.finish()?;
    write_initial_status(writer)?;
    let cleaned = cleaned.map_err(|source| {
        fetch.report(&RequestError::Clean {
            path: pathname.to_owned(),
            source,
        });
    });
    // After a failure there's no content, only its flush.
    let written = run_through_sink(writer, |sink| match cleaned {
        Ok(_) => sink.write_all(&pointer),
        Err(()) => Ok(()),
    });
    write_final_status(writer, cleaned.is_ok() && written.is_ok())?;
    Ok(())
}

/// Answer a smudge request with the pointer unchanged.
fn process_smudge_passthrough<W: Write>(
    writer: &mut pktline::Writer<W>,
    payload: &mut Spooled,
) -> Result<(), FilterProcessError> {
    write_initial_status(writer)?;
    let result = run_through_sink(writer, |sink| io::copy(payload, sink).map(|_| ()));
    write_final_status(writer, result.is_ok())?;
    Ok(())
}

fn process_smudge<W, F>(
    store: &Store,
    writer: &mut pktline::Writer<W>,
    payload: &mut Spooled,
    request: &SmudgeRequest,
    smudge_extensions: &[ExtensionCommands],
    fetch: &mut F,
    skip_download_errors: bool,
) -> Result<Option<SmudgeOutcome>, FilterProcessError>
where
    W: Write,
    F: Fetch,
{
    write_initial_status(writer)?;
    let mut outcome: Option<SmudgeOutcome> = None;
    let result = run_through_sink(writer, |sink| {
        // Git only learns success or error, so say why on stderr.
        match smudge_with_fetch(
            store,
            payload,
            sink,
            request.pathname,
            smudge_extensions,
            |p| fetch.fetch(p, request),
        ) {
            Ok(o) => {
                outcome = Some(o);
                Ok(())
            }
            Err(e) => {
                let line = e.download_error_line();
                let Some(line) = line else {
                    fetch.report(&RequestError::Smudge {
                        path: request.pathname.to_owned(),
                        source: e,
                    });
                    return Err(io::Error::other("smudge failed"));
                };
                log::error!("{line}");
                // Only a failed download is skipped, and nothing has been
                // written yet, so the pointer goes out in its place.
                if skip_download_errors {
                    payload.rewind()?;
                    io::copy(payload, sink)?;
                    return Ok(());
                }
                Err(io::Error::other(e.to_string()))
            }
        }
    });
    write_final_status(writer, result.is_ok())?;
    Ok(outcome)
}

fn write_initial_status<W: Write>(writer: &mut pktline::Writer<W>) -> io::Result<()> {
    writer.write_text("status=success")?;
    writer.write_flush()
}

fn write_final_status<W: Write>(writer: &mut pktline::Writer<W>, ok: bool) -> io::Result<()> {
    // Sent after the content, this overrides the initial `status=success`.
    writer.write_text(if ok { "status=success" } else { "status=error" })?;
    writer.write_flush()
}

/// Run `f` with a pkt-line sink, then write the end-of-content flush.
///
/// The flush is written whether or not `f` fails, and `f`'s result is
/// returned for the final status.
fn run_through_sink<W, F>(writer: &mut pktline::Writer<W>, f: F) -> io::Result<()>
where
    W: Write,
    F: FnOnce(&mut pktline::Sink<'_, W>) -> io::Result<()>,
{
    let result = {
        let mut sink = pktline::Sink::new(writer);
        let r = f(&mut sink);
        sink.flush()?;
        r
    };
    writer.write_flush()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_lfs_pointer::VERSION_LATEST;
    use std::io::Cursor;
    use tempfile::TempDir;

    fn fixture() -> (TempDir, Store) {
        let tmp = TempDir::new().unwrap();
        let store = Store::new(tmp.path().join("lfs"));
        (tmp, store)
    }

    /// Build a stream of pktline packets the way Git would send them.
    struct PktBuilder(Vec<u8>);

    impl PktBuilder {
        fn new() -> Self {
            Self(Vec::new())
        }
        fn text(mut self, s: &str) -> Self {
            let body = format!("{s}\n");
            let total = body.len() + 4;
            self.0.extend_from_slice(format!("{total:04x}").as_bytes());
            self.0.extend_from_slice(body.as_bytes());
            self
        }
        fn data(mut self, b: &[u8]) -> Self {
            let total = b.len() + 4;
            self.0.extend_from_slice(format!("{total:04x}").as_bytes());
            self.0.extend_from_slice(b);
            self
        }
        fn flush(mut self) -> Self {
            self.0.extend_from_slice(b"0000");
            self
        }
        fn build(self) -> Vec<u8> {
            self.0
        }
    }

    /// Decode the response stream into a flat Vec of "packet or flush" tokens
    /// for assertions.
    #[derive(Debug, PartialEq)]
    enum Tok {
        Text(String),
        Bin(Vec<u8>),
        Flush,
    }

    fn decode(bytes: &[u8]) -> Vec<Tok> {
        let mut r = pktline::Reader::new(Cursor::new(bytes));
        let mut out = Vec::new();
        loop {
            match r.read_packet().and_then(pktline::Packet::into_data) {
                Ok(Some(p)) => match String::from_utf8(p.clone()) {
                    Ok(s) => out.push(Tok::Text(s.trim_end_matches('\n').to_owned())),
                    Err(_) => out.push(Tok::Bin(p)),
                },
                Ok(None) => out.push(Tok::Flush),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return out,
                Err(e) => panic!("decode error: {e}"),
            }
        }
    }

    fn handshake_input() -> PktBuilder {
        PktBuilder::new()
            .text("git-filter-client")
            .text("version=2")
            .flush()
            .text("capability=clean")
            .text("capability=smudge")
            .flush()
    }

    /// Fetcher that always errors, for tests that expect no miss.
    fn no_fetch(_p: &Pointer, _r: &SmudgeRequest) -> Result<(), FetchError> {
        Err("test: no fetcher configured".into())
    }

    fn run(store: &Store, input: Vec<u8>) -> Vec<u8> {
        run_with(store, input, false)
    }

    fn run_with(store: &Store, input: Vec<u8>, skip_download_errors: bool) -> Vec<u8> {
        let mut output = Vec::new();
        filter_process(
            store,
            Cursor::new(input),
            &mut output,
            &mut no_fetch,
            &FilterProcessOptions {
                skip_download_errors,
                ..Default::default()
            },
        )
        .unwrap();
        output
    }

    /// The handshake error for `input`.
    fn handshake_error(input: PktBuilder) -> HandshakeError {
        let (_t, store) = fixture();
        let err = filter_process(
            &store,
            Cursor::new(input.build()),
            &mut Vec::new(),
            &mut no_fetch,
            &FilterProcessOptions::default(),
        )
        .unwrap_err();
        match err {
            FilterProcessError::Handshake(e) => e,
            other => panic!("not a handshake error: {other:?}"),
        }
    }

    /// Each way Git's half of the handshake can be wrong is its own error.
    #[test]
    fn handshake_errors() {
        let err = handshake_error(PktBuilder::new().flush());
        assert!(matches!(err, HandshakeError::NoWelcome), "{err:?}");

        let err = handshake_error(PktBuilder::new().text("git-filter-server").flush());
        assert!(matches!(&err, HandshakeError::Welcome(w) if w == "git-filter-server"));

        let input = PktBuilder::new()
            .text("git-filter-client")
            .text("version=3")
            .flush();
        let err = handshake_error(input);
        assert!(matches!(&err, HandshakeError::NoVersion2(v) if v == &["version=3"]));

        let input = PktBuilder::new()
            .text("git-filter-client")
            .text("version=2")
            .flush()
            .text("capability=clean")
            .flush();
        let err = handshake_error(input);
        assert!(
            matches!(
                &err,
                HandshakeError::MissingCapability { required: "capability=smudge", offered }
                    if offered == &["capability=clean"]
            ),
            "{err:?}"
        );
    }

    #[test]
    fn handshake_only_then_clean_shutdown() {
        let (_t, store) = fixture();
        let output = run(&store, handshake_input().build());
        let toks = decode(&output);
        // Server welcome and version, two capabilities, each with a flush.
        assert_eq!(
            toks,
            vec![
                Tok::Text("git-filter-server".into()),
                Tok::Text("version=2".into()),
                Tok::Flush,
                Tok::Text("capability=clean".into()),
                Tok::Text("capability=smudge".into()),
                Tok::Flush,
            ],
        );
    }

    #[test]
    fn clean_request_emits_pointer() {
        let (_t, store) = fixture();
        let input = handshake_input()
            .text("command=clean")
            .text("pathname=hello.bin")
            .flush()
            .data(b"hello world\n")
            .flush()
            .build();
        let output = run(&store, input);

        // Skip past handshake (6 tokens) and find the response.
        let toks = decode(&output);
        let rest = &toks[6..];
        assert_eq!(rest[0], Tok::Text("status=success".into()));
        assert_eq!(rest[1], Tok::Flush);
        // Next packet(s) are the pointer text. Should fit in one packet.
        if let Tok::Text(t) = &rest[2] {
            assert!(t.starts_with("version https://git-lfs.github.com/spec/v1\n"));
            assert!(t.contains("oid sha256:"));
            assert!(t.contains("size 12"));
        } else {
            panic!("expected text pointer, got {:?}", rest[2]);
        }
        assert_eq!(rest[3], Tok::Flush); // end-of-content
        assert_eq!(rest[4], Tok::Text("status=success".into()));
        assert_eq!(rest[5], Tok::Flush);
    }

    #[test]
    fn smudge_request_emits_content() {
        let (_t, store) = fixture();
        // Pre-populate the store via clean(), then ask filter-process to smudge.
        let mut pointer = Vec::new();
        clean(
            &store,
            &mut { &b"smudge a\n"[..] },
            &mut pointer,
            std::path::Path::new(""),
            &[],
        )
        .unwrap();

        let input = handshake_input()
            .text("command=smudge")
            .text("pathname=a.dat")
            .flush()
            .data(&pointer)
            .flush()
            .build();
        let output = run(&store, input);
        let toks = decode(&output);
        let rest = &toks[6..];
        assert_eq!(rest[0], Tok::Text("status=success".into()));
        assert_eq!(rest[1], Tok::Flush);
        // Content "smudge a\n" is short text, so it'll round-trip as a Text token.
        assert_eq!(rest[2], Tok::Text("smudge a".into()));
        assert_eq!(rest[3], Tok::Flush);
        assert_eq!(rest[4], Tok::Text("status=success".into()));
    }

    #[test]
    fn skipped_download_error_sends_the_pointer() {
        let (_t, store) = fixture();
        let unknown = "0000000000000000000000000000000000000000000000000000000000000001";
        let pointer = format!("version {VERSION_LATEST}\noid sha256:{unknown}\nsize 5\n");
        let input = handshake_input()
            .text("command=smudge")
            .text("pathname=missing.dat")
            .flush()
            .data(pointer.as_bytes())
            .flush()
            .build();
        let output = run_with(&store, input, true);
        let toks = decode(&output);
        assert_eq!(toks.last(), Some(&Tok::Flush));
        assert_eq!(
            toks[toks.len() - 2],
            Tok::Text("status=success".into()),
            "{toks:?}"
        );
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains(&format!("oid sha256:{unknown}")), "{text}");
    }

    #[test]
    fn smudge_missing_object_emits_status_error() {
        let (_t, store) = fixture();
        let unknown = "0000000000000000000000000000000000000000000000000000000000000001";
        let pointer = format!("version {VERSION_LATEST}\noid sha256:{unknown}\nsize 5\n");
        let input = handshake_input()
            .text("command=smudge")
            .text("pathname=missing.dat")
            .flush()
            .data(pointer.as_bytes())
            .flush()
            .build();
        let output = run(&store, input);
        let toks = decode(&output);
        let rest = &toks[6..];
        assert_eq!(rest[0], Tok::Text("status=success".into())); // initial
        assert_eq!(rest[1], Tok::Flush);
        // No content, just the end-of-content flush and the error status.
        assert_eq!(rest[2], Tok::Flush);
        assert_eq!(rest[3], Tok::Text("status=error".into()));
        assert_eq!(rest[4], Tok::Flush);
    }

    #[test]
    fn smudge_invokes_fetcher_when_object_missing() {
        let (_t, store) = fixture();
        let content = b"fetched on demand\n";
        // Build the pointer text by cleaning, then wipe the object so the
        // smudge will miss and exercise the fetch path.
        let mut pointer = Vec::new();
        clean(
            &store,
            &mut { &content[..] },
            &mut pointer,
            std::path::Path::new(""),
            &[],
        )
        .unwrap();
        let parsed = git_lfs_pointer::Pointer::parse(&pointer).unwrap();
        std::fs::remove_file(store.object_path(parsed.oid)).unwrap();

        let input = handshake_input()
            .text("command=smudge")
            .text("pathname=a.dat")
            .flush()
            .data(&pointer)
            .flush()
            .build();

        let mut output = Vec::new();
        let store_ref = &store;
        filter_process(
            &store,
            Cursor::new(input),
            &mut output,
            &mut |p: &Pointer, _: &SmudgeRequest| {
                // Stand in for a real download by re-inserting the bytes.
                store_ref.insert(&mut { &content[..] }).unwrap();
                assert_eq!(p.oid, parsed.oid);
                Ok(())
            },
            &FilterProcessOptions::default(),
        )
        .unwrap();

        let toks = decode(&output);
        let rest = &toks[6..];
        assert_eq!(rest[0], Tok::Text("status=success".into()));
        assert_eq!(rest[1], Tok::Flush);
        // Content "fetched on demand\n" comes back as a Text token.
        assert_eq!(rest[2], Tok::Text("fetched on demand".into()));
        assert_eq!(rest[3], Tok::Flush);
        assert_eq!(rest[4], Tok::Text("status=success".into()));
    }

    /// Records the objects it's asked for, and downloads them by putting
    /// `content` in the store.
    struct BatchFetcher<'a> {
        store: &'a Store,
        content: &'a [u8],
        batches: Vec<Vec<String>>,
        single: usize,
    }

    impl Fetch for BatchFetcher<'_> {
        fn fetch(&mut self, _: &Pointer, _: &SmudgeRequest) -> Result<(), FetchError> {
            self.single += 1;
            Err("test: no single fetch".into())
        }

        fn fetch_delayed(&mut self, objects: &[DelayedObject]) {
            self.batches.push(
                objects
                    .iter()
                    .map(|o| o.pathname.to_string_lossy().into_owned())
                    .collect(),
            );
            self.store.insert(&mut { self.content }).unwrap();
        }
    }

    #[test]
    fn delayed_smudge_downloads_in_one_batch() {
        let (_t, store) = fixture();
        let content = b"delayed\n";
        let mut pointer = Vec::new();
        clean(
            &store,
            &mut { &content[..] },
            &mut pointer,
            std::path::Path::new(""),
            &[],
        )
        .unwrap();
        let parsed = Pointer::parse(&pointer).unwrap();
        std::fs::remove_file(store.object_path(parsed.oid)).unwrap();

        let mut input = PktBuilder::new()
            .text("git-filter-client")
            .text("version=2")
            .flush()
            .text("capability=clean")
            .text("capability=smudge")
            .text("capability=delay")
            .flush();
        for path in ["a.dat", "b.dat"] {
            input = input
                .text("command=smudge")
                .text(&format!("pathname={path}"))
                .text("can-delay=1")
                .flush()
                .data(&pointer)
                .flush();
        }
        input = input.text("command=list_available_blobs").flush();
        // Git asks for each file again, without the content.
        for path in ["a.dat", "b.dat"] {
            input = input
                .text("command=smudge")
                .text(&format!("pathname={path}"))
                .flush()
                .flush();
        }
        let input = input.text("command=list_available_blobs").flush().build();

        let mut fetcher = BatchFetcher {
            store: &store,
            content,
            batches: Vec::new(),
            single: 0,
        };
        let mut output = Vec::new();
        filter_process(
            &store,
            Cursor::new(input),
            &mut output,
            &mut fetcher,
            &FilterProcessOptions::default(),
        )
        .unwrap();

        assert_eq!(fetcher.batches, [["a.dat", "b.dat"]]);
        assert_eq!(fetcher.single, 0);
        let text = |s: &str| Tok::Text(s.into());
        let toks = decode(&output);
        assert_eq!(toks[5], text("capability=delay"), "{toks:?}");
        let delayed = [text("status=delayed"), Tok::Flush];
        let listed = [
            text("pathname=a.dat"),
            text("pathname=b.dat"),
            Tok::Flush,
            text("status=success"),
            Tok::Flush,
        ];
        let smudged = [
            text("status=success"),
            Tok::Flush,
            text("delayed"),
            Tok::Flush,
            text("status=success"),
            Tok::Flush,
        ];
        let empty_list = [Tok::Flush, text("status=success"), Tok::Flush];
        let want: Vec<&Tok> = delayed
            .iter()
            .chain(&delayed)
            .chain(&listed)
            .chain(&smudged)
            .chain(&smudged)
            .chain(&empty_list)
            .collect();
        let got: Vec<&Tok> = toks[7..].iter().collect();
        assert_eq!(got, want);
    }

    #[test]
    fn multiple_requests_in_one_session() {
        let (_t, store) = fixture();
        let input = handshake_input()
            .text("command=clean")
            .text("pathname=a.bin")
            .flush()
            .data(b"AAA")
            .flush()
            .text("command=clean")
            .text("pathname=b.bin")
            .flush()
            .data(b"BBB")
            .flush()
            .build();
        let output = run(&store, input);
        let toks = decode(&output);
        // Handshake is 6 tokens, and so is each clean response.
        // (status=success, flush, content, flush, status=success, flush)
        assert_eq!(toks.len(), 6 + 6 + 6, "got tokens: {toks:?}");
    }

    fn clean_request(content: &[&[u8]]) -> PktBuilder {
        let mut request = PktBuilder::new()
            .text("command=clean")
            .text("pathname=a.bin")
            .flush();
        for packet in content {
            request = request.data(packet);
        }
        request.flush()
    }

    #[test]
    fn clean_reads_content_from_many_packets() {
        let (_t, store) = fixture();
        let packets: Vec<Vec<u8>> = (0..3u8).map(|i| vec![i; 60_000]).collect();
        let request = clean_request(&[&packets[0], b"", &packets[1], &packets[2]]);
        let mut input = handshake_input().build();
        input.extend(request.build());

        let output = run(&store, input);
        let (oid, size) = store.insert(&mut packets.concat().as_slice()).unwrap();
        assert_eq!(size, 180_000);
        let pointer = Pointer::new(oid, size).encode();
        let toks = decode(&output);
        assert_eq!(
            toks[6..],
            [
                Tok::Text("status=success".into()),
                Tok::Flush,
                Tok::Text(pointer.trim_end_matches('\n').to_owned()),
                Tok::Flush,
                Tok::Text("status=success".into()),
                Tok::Flush,
            ],
        );
    }

    /// A clean that fails before it has read its content leaves the rest
    /// of it unread. That must be skipped, or it's taken for the next
    /// request.
    #[test]
    fn failed_clean_skips_the_rest_of_its_content() {
        let (_t, store) = fixture();
        let packet = vec![b'x'; 60_000];
        let mut input = handshake_input().build();
        for _ in 0..2 {
            input.extend(clean_request(&[&packet, &packet, &packet]).build());
        }
        // The extension's temporary files can't be made, which fails once
        // the content turns out not to be a pointer, after its first
        // kilobyte.
        std::fs::create_dir_all(store.root()).unwrap();
        std::fs::write(store.tmp_dir(), "").unwrap();
        let extension = ExtensionCommands {
            name: "upper".into(),
            priority: 0,
            clean: "tr a-z A-Z".into(),
            smudge: String::new(),
        };

        let mut output = Vec::new();
        filter_process(
            &store,
            Cursor::new(input),
            &mut output,
            &mut no_fetch,
            &FilterProcessOptions {
                extensions: &[extension],
                ..Default::default()
            },
        )
        .unwrap();
        let failed = [
            Tok::Text("status=success".into()),
            Tok::Flush,
            Tok::Flush,
            Tok::Text("status=error".into()),
            Tok::Flush,
        ];
        let toks = decode(&output);
        assert_eq!(toks[6..11], failed);
        assert_eq!(toks[11..], failed);
    }

    #[test]
    fn content_that_ends_early_ends_the_session_with_an_error() {
        let (_t, store) = fixture();
        for command in ["clean", "smudge"] {
            let input = handshake_input()
                .text(&format!("command={command}"))
                .text("pathname=a.bin")
                .flush()
                .data(&[b'x'; 2000])
                .build();
            let result = filter_process(
                &store,
                Cursor::new(input),
                Vec::new(),
                &mut no_fetch,
                &FilterProcessOptions::default(),
            );
            assert!(
                matches!(&result, Err(FilterProcessError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof),
                "{command}: {result:?}"
            );
        }
    }
}

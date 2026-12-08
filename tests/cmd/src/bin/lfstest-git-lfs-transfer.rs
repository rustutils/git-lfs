//! The server side of the pure SSH transfer protocol, for tests that need a
//! `git-lfs-transfer` on the remote end.
//!
//! ```text
//! lfstest-git-lfs-transfer PATH (upload|download)
//! ```
//!
//! It serves the repository at `PATH`, bare or not, over stdin and stdout,
//! as specified in
//! [`docs/proposals/ssh_adapter.md`](https://gitlab.com/rustutils/git-lfs-rs/-/blob/master/docs/proposals/ssh_adapter.md).
//! Objects go in the repository's `lfs/objects`, laid out as in a clone,
//! and locks in `lfs/locks`.
//!
//! This stands in for [scutiger](https://github.com/bk2204/scutiger)'s
//! `git-lfs-transfer`, which upstream tests against, and replies as it does
//! where the specification leaves a choice. So like scutiger's, it:
//!
//! - advertises only `version=1`, though it supports locking,
//! - ignores the `id` and `refspec` arguments of `list-lock`,
//! - answers `list-lock` for a `path` without a lock with status 404,
//! - stores a lock as a file named by a hash of its path, in scutiger's
//!   format, and takes the file's owner as the lock's.
//!
//! It shares no protocol code with the client it tests, so the two can't
//! agree on a mistake by construction. It doesn't apply
//! `core.sharedRepository`.
//!
//! With `LFSTEST_TRANSFER_FAIL` set to a command and a status, such as
//! `put-object 400`, it carries out that command as usual and then answers
//! it with the status.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use lfstest_server::rfc3339;
use sha2::{Digest, Sha256};

/// The most data in one packet: Git's limit of 65520 bytes, less the four
/// of the length.
const MAX_PACKET_DATA: usize = 65516;

/// The most locks in one `list-lock` reply.
const MAX_LOCKS: usize = 100;

enum Packet {
    Data(Vec<u8>),
    Delim,
    Flush,
}

/// A reply's failure: the status and the message for the client.
struct Failure(u32, String);

impl Failure {
    fn bad_request(message: impl Into<String>) -> Self {
        Self(400, format!("error: {}", message.into()))
    }

    fn not_found() -> Self {
        Self(404, "not found".into())
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self(500, format!("internal error: {e}"))
    }
}

/// A successful reply: the status, its arguments, and what follows the
/// delim packet, if anything.
struct Reply {
    status: u32,
    args: Vec<String>,
    body: Option<Body>,
}

enum Body {
    Lines(Vec<Vec<u8>>),
    File(File),
}

impl Reply {
    fn status(status: u32) -> Self {
        Self {
            status,
            args: Vec::new(),
            body: None,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_oid(oid: &str) -> bool {
    oid.len() == 64 && oid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse_oid(oid: &[u8]) -> Result<&str, Failure> {
    std::str::from_utf8(oid)
        .ok()
        .filter(|oid| valid_oid(oid))
        .ok_or_else(|| Failure::bad_request("invalid LFS oid"))
}

/// Parse `key=value` packets. Each must end in a line feed.
fn parse_args(packets: &[Vec<u8>]) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, Failure> {
    let mut args = BTreeMap::new();
    for packet in packets {
        let Some(line) = packet.strip_suffix(b"\n") else {
            return Err(Failure::bad_request("argument without a line feed"));
        };
        let Some(equals) = line.iter().position(|&b| b == b'=') else {
            return Err(Failure::bad_request("argument without an equals sign"));
        };
        let (key, value) = (&line[..equals], &line[equals + 1..]);
        if args.insert(key.to_vec(), value.to_vec()).is_some() {
            return Err(Failure::bad_request("duplicate argument"));
        }
    }
    Ok(args)
}

fn parse_integer<T: std::str::FromStr>(value: &[u8]) -> Result<T, Failure> {
    std::str::from_utf8(value)
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| Failure::bad_request(format!("invalid integer {:?}", lossy(value))))
}

fn size_arg(args: &BTreeMap<Vec<u8>, Vec<u8>>) -> Result<u64, Failure> {
    let size = args.get(b"size".as_slice());
    parse_integer(size.ok_or_else(|| Failure::bad_request("missing size argument"))?)
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A lock, stored in `lfs/locks` as a file named by its ID, containing
/// `v1:<seconds since the epoch>:<path>`.
struct Lock {
    id: String,
    path: Vec<u8>,
    locked_at: u64,
    owner: Owner,
}

/// The user who owns a lock's file.
#[derive(Clone, Copy, PartialEq)]
struct Owner(Option<u32>);

impl Owner {
    #[cfg(unix)]
    fn of(file: &Path) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self(std::fs::metadata(file).ok().map(|m| m.uid()))
    }

    #[cfg(not(unix))]
    fn of(_file: &Path) -> Self {
        Self(None)
    }

    /// The user's name from `/etc/passwd`, or `uid N` if it isn't there.
    fn name(self) -> String {
        let Some(uid) = self.0 else {
            return "unknown".into();
        };
        let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
        passwd
            .lines()
            .find_map(|line| {
                let mut fields = line.split(':');
                let name = fields.next()?;
                (fields.nth(1)?.parse() == Ok(uid)).then(|| name.to_owned())
            })
            .unwrap_or_else(|| format!("uid {uid}"))
    }
}

impl Lock {
    fn id_for(path: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(b"v1:");
        hash.update(path);
        hex(&hash.finalize())
    }

    fn locked_at(&self) -> String {
        rfc3339(SystemTime::UNIX_EPOCH + Duration::from_secs(self.locked_at))
    }

    /// The lock as the arguments of a `lock` or `unlock` reply.
    fn args(&self) -> Vec<String> {
        vec![
            format!("id={}", self.id),
            format!("path={}", lossy(&self.path)),
            format!("locked-at={}", self.locked_at()),
            format!("ownername={}", self.owner.name()),
        ]
    }

    /// The lock as the lines of a `list-lock` reply. `ours` is whether the
    /// client owns it, if the reply should say.
    fn spec(&self, ours: Option<bool>) -> Vec<Vec<u8>> {
        let id = &self.id;
        let mut path = format!("path {id} ").into_bytes();
        path.extend_from_slice(&self.path);
        path.push(b'\n');
        let mut lines = vec![
            format!("lock {id}\n").into_bytes(),
            path,
            format!("locked-at {id} {}\n", self.locked_at()).into_bytes(),
            format!("ownername {id} {}\n", self.owner.name()).into_bytes(),
        ];
        if let Some(ours) = ours {
            let who = if ours { "ours" } else { "theirs" };
            lines.push(format!("owner {id} {who}\n").into_bytes());
        }
        lines
    }
}

struct Server<R: Read, W: Write> {
    input: R,
    output: W,
    /// The repository's `lfs` directory.
    lfs: PathBuf,
    upload: bool,
    /// The command to fail, and the status to fail it with.
    fail: Option<(String, u32)>,
}

impl<R: Read, W: Write> Server<R, W> {
    fn read_packet(&mut self) -> io::Result<Packet> {
        let mut header = [0; 4];
        self.input.read_exact(&mut header)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid packet length");
        let length = std::str::from_utf8(&header).map_err(|_| invalid())?;
        match usize::from_str_radix(length, 16).map_err(|_| invalid())? {
            0 => Ok(Packet::Flush),
            1 => Ok(Packet::Delim),
            2 | 3 => Err(invalid()),
            length => {
                let mut data = vec![0; length - 4];
                self.input.read_exact(&mut data)?;
                Ok(Packet::Data(data))
            }
        }
    }

    /// Read data packets up to a flush packet, or a delim packet if
    /// `to_delim`. The other of the two is an error.
    fn read_until(&mut self, to_delim: bool) -> Result<Vec<Vec<u8>>, Failure> {
        let mut packets = Vec::new();
        loop {
            match self.read_packet()? {
                Packet::Data(data) => packets.push(data),
                Packet::Delim if to_delim => return Ok(packets),
                Packet::Flush if !to_delim => return Ok(packets),
                Packet::Delim => return Err(Failure::bad_request("unexpected delim packet")),
                Packet::Flush => return Err(Failure::bad_request("unexpected flush packet")),
            }
        }
    }

    fn read_args(&mut self, to_delim: bool) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, Failure> {
        parse_args(&self.read_until(to_delim)?)
    }

    fn write_data(&mut self, data: &[u8]) -> io::Result<()> {
        for chunk in data.chunks(MAX_PACKET_DATA) {
            write!(self.output, "{:04x}", chunk.len() + 4)?;
            self.output.write_all(chunk)?;
        }
        Ok(())
    }

    fn write_line(&mut self, line: &str) -> io::Result<()> {
        self.write_data(format!("{line}\n").as_bytes())
    }

    fn write_delim(&mut self) -> io::Result<()> {
        self.output.write_all(b"0001")
    }

    fn write_flush(&mut self) -> io::Result<()> {
        self.output.write_all(b"0000")?;
        self.output.flush()
    }

    fn send(&mut self, reply: Result<Reply, Failure>) -> io::Result<()> {
        match reply {
            Ok(reply) => {
                self.write_line(&format!("status {:03}", reply.status))?;
                for arg in &reply.args {
                    self.write_line(arg)?;
                }
                match reply.body {
                    None => {}
                    Some(Body::Lines(lines)) => {
                        self.write_delim()?;
                        for line in lines {
                            self.write_data(&line)?;
                        }
                    }
                    Some(Body::File(mut file)) => {
                        self.write_delim()?;
                        let mut buffer = vec![0; MAX_PACKET_DATA];
                        loop {
                            let read = file.read(&mut buffer)?;
                            if read == 0 {
                                break;
                            }
                            self.write_data(&buffer[..read])?;
                        }
                    }
                }
            }
            Err(Failure(status, message)) => {
                self.write_line(&format!("status {status:03}"))?;
                self.write_delim()?;
                self.write_data(message.as_bytes())?;
            }
        }
        self.write_flush()
    }

    fn object_path(&self, oid: &str) -> PathBuf {
        self.lfs
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..4])
            .join(oid)
    }

    fn version(&mut self, version: Option<&[u8]>) -> Result<Reply, Failure> {
        self.read_until(false)?;
        if version != Some(b"1") {
            return Err(Failure(400, "unknown version".into()));
        }
        Ok(Reply {
            body: Some(Body::Lines(Vec::new())),
            ..Reply::status(200)
        })
    }

    /// Answer `batch`: for an upload, `upload` for each object the
    /// repository lacks, and for a download, `download` for each it has.
    /// The others get `noop`.
    fn batch(&mut self) -> Result<Reply, Failure> {
        let args = self.read_args(true)?;
        let objects = self.read_until(false)?;
        if let Some(algo) = args.get(b"hash-algo".as_slice())
            && algo != b"sha256"
        {
            let algo = lossy(algo);
            return Err(Failure::bad_request(format!(
                "{algo} is not a permitted hash algorithm"
            )));
        }
        let mut lines = Vec::new();
        for object in objects {
            let Some(line) = object.strip_suffix(b"\n") else {
                return Err(Failure::bad_request("object without a line feed"));
            };
            let mut fields = line.split(|&b| b == b' ');
            let oid = parse_oid(fields.next().unwrap_or_default())?;
            let size = fields
                .next()
                .ok_or_else(|| Failure::bad_request(format!("object {oid} without a size")))?;
            let size: u64 = parse_integer(size)?;
            let stored = std::fs::metadata(self.object_path(oid)).ok();
            let action = match (self.upload, stored.is_some()) {
                (true, false) => "upload",
                (false, true) => "download",
                _ => "noop",
            };
            let size = stored.map_or(size, |m| m.len());
            lines.push(format!("{oid} {size} {action}\n").into_bytes());
        }
        Ok(Reply {
            body: Some(Body::Lines(lines)),
            ..Reply::status(200)
        })
    }

    /// Answer `put-object`: store the data that follows, once its size and
    /// hash match.
    fn put_object(&mut self, oid: &[u8]) -> Result<Reply, Failure> {
        let args = self.read_args(true);
        // Read the data before failing, so the next command starts where
        // it should.
        let mut file = tempfile::NamedTempFile::new_in(self.lfs.join("incomplete"))?;
        let mut hash = Sha256::new();
        let mut size = 0;
        loop {
            match self.read_packet()? {
                Packet::Data(data) => {
                    hash.update(&data);
                    size += data.len() as u64;
                    file.write_all(&data)?;
                }
                Packet::Flush => break,
                Packet::Delim => return Err(Failure::bad_request("unexpected delim packet")),
            }
        }
        let oid = parse_oid(oid)?;
        let expected = size_arg(&args?)?;
        if size != expected {
            return Err(Failure::bad_request(format!(
                "expected {expected} bytes, got {size}"
            )));
        }
        let actual = hex(&hash.finalize());
        if actual != oid {
            return Err(Failure::bad_request(format!(
                "expected oid {oid}, got {actual}"
            )));
        }
        let path = self.object_path(oid);
        std::fs::create_dir_all(path.parent().unwrap())?;
        file.persist(&path).map_err(|e| e.error)?;
        Ok(Reply::status(200))
    }

    fn verify_object(&mut self, oid: &[u8]) -> Result<Reply, Failure> {
        let args = self.read_args(false)?;
        let oid = parse_oid(oid)?;
        let expected = size_arg(&args)?;
        match std::fs::metadata(self.object_path(oid)) {
            Ok(stored) if stored.len() == expected => Ok(Reply::status(200)),
            Ok(_) => Err(Failure(
                409,
                "mismatched size or cryptographic collision".into(),
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Failure::not_found()),
            Err(e) => Err(e.into()),
        }
    }

    fn get_object(&mut self, oid: &[u8]) -> Result<Reply, Failure> {
        self.read_args(false)?;
        let oid = parse_oid(oid)?;
        let file = match File::open(self.object_path(oid)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Failure::not_found()),
            Err(e) => return Err(e.into()),
        };
        Ok(Reply {
            status: 200,
            args: vec![format!("size={}", file.metadata()?.len())],
            body: Some(Body::File(file)),
        })
    }

    fn lock_file(&self, id: &str) -> PathBuf {
        self.lfs.join("locks").join(id)
    }

    fn lock_by_id(&self, id: &str) -> Result<Option<Lock>, Failure> {
        // An ID is a file name here, so one with a separator isn't a lock.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Ok(None);
        }
        let file = self.lock_file(id);
        let data = match std::fs::read(&file) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut fields = data.splitn(3, |&b| b == b':');
        let (version, time, path) = (fields.next(), fields.next(), fields.next());
        let locked_at = time.and_then(|t| std::str::from_utf8(t).ok()?.parse().ok());
        match (version, locked_at, path) {
            (Some(b"v1"), Some(locked_at), Some(path)) => Ok(Some(Lock {
                id: id.to_owned(),
                path: path.to_vec(),
                locked_at,
                owner: Owner::of(&file),
            })),
            _ => Err(Failure::bad_request("invalid lock file")),
        }
    }

    /// The user this runs as: the owner of a file it creates.
    fn user(&self) -> io::Result<Owner> {
        let file = tempfile::NamedTempFile::new_in(self.lfs.join("tmp"))?;
        Ok(Owner::of(file.path()))
    }

    fn lock(&mut self) -> Result<Reply, Failure> {
        let args = self.read_args(false)?;
        let (Some(path), Some(_)) = (
            args.get(b"path".as_slice()),
            args.get(b"refname".as_slice()),
        ) else {
            return Err(Failure::bad_request("both path and refname required"));
        };
        let id = Lock::id_for(path);
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let mut contents = format!("v1:{}:", now.as_secs()).into_bytes();
        contents.extend_from_slice(path);
        // Linking the finished file into place leaves no moment where a
        // reader sees a lock without its contents.
        let mut file = tempfile::NamedTempFile::new_in(self.lfs.join("tmp"))?;
        file.write_all(&contents)?;
        match std::fs::hard_link(file.path(), self.lock_file(&id)) {
            Ok(()) => {
                let lock = self.lock_by_id(&id)?.ok_or_else(Failure::not_found)?;
                Ok(Reply {
                    args: lock.args(),
                    ..Reply::status(201)
                })
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let lock = self.lock_by_id(&id)?.ok_or_else(Failure::not_found)?;
                Ok(Reply {
                    status: 409,
                    args: lock.args(),
                    body: Some(Body::Lines(vec![b"conflict".to_vec()])),
                })
            }
            Err(e) => Err(e.into()),
        }
    }

    fn list_lock(&mut self) -> Result<Reply, Failure> {
        let args = self.read_args(false)?;
        let limit = match args.get(b"limit".as_slice()) {
            Some(limit) => parse_integer::<usize>(limit)?.min(MAX_LOCKS),
            None => MAX_LOCKS,
        };
        if limit == 0 {
            return Err(Failure::bad_request("a limit of zero"));
        }
        let cursor = args.get(b"cursor".as_slice()).map(|c| lossy(c));
        let after_cursor = |id: &str| cursor.as_deref().is_none_or(|cursor| id >= cursor);
        // Only an upload says whose each lock is.
        let user = self.upload.then(|| self.user()).transpose()?;
        let ours = |lock: &Lock| user.map(|user| user == lock.owner);

        if let Some(path) = args.get(b"path".as_slice()) {
            let id = Lock::id_for(path);
            let lock = self.lock_by_id(&id)?.filter(|_| after_cursor(&id));
            let lock = lock.ok_or_else(Failure::not_found)?;
            return Ok(Reply {
                body: Some(Body::Lines(lock.spec(ours(&lock)))),
                ..Reply::status(200)
            });
        }

        let mut ids = Vec::new();
        for entry in std::fs::read_dir(self.lfs.join("locks"))? {
            let id = entry?.file_name().to_string_lossy().into_owned();
            if after_cursor(&id) {
                ids.push(id);
            }
        }
        ids.sort();
        let mut reply = Reply::status(200);
        let mut lines = Vec::new();
        let mut listed = 0;
        for id in ids {
            let Ok(Some(lock)) = self.lock_by_id(&id) else {
                continue;
            };
            if listed == limit {
                reply.args.push(format!("next-cursor={id}"));
                break;
            }
            lines.extend(lock.spec(ours(&lock)));
            listed += 1;
        }
        reply.body = Some(Body::Lines(lines));
        Ok(reply)
    }

    fn unlock(&mut self, id: &[u8]) -> Result<Reply, Failure> {
        self.read_until(false)?;
        let id = std::str::from_utf8(id).map_err(|_| Failure::bad_request("invalid lock ID"))?;
        let lock = self.lock_by_id(id)?.ok_or_else(Failure::not_found)?;
        match std::fs::remove_file(self.lock_file(id)) {
            Ok(()) => Ok(Reply {
                args: lock.args(),
                ..Reply::status(200)
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Failure::not_found()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                Err(Failure(403, "forbidden".into()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Answer commands until `quit` or the end of the input.
    fn serve(&mut self) -> io::Result<()> {
        self.write_line("version=1")?;
        self.write_flush()?;
        loop {
            let command = match self.read_packet() {
                Ok(Packet::Data(command)) => command,
                Ok(_) => {
                    self.send(Err(Failure(400, "unknown command".into())))?;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(e),
            };
            let command = command.strip_suffix(b"\n").unwrap_or(&command);
            let mut words = command.splitn(2, |&b| b == b' ');
            let (name, arg) = (words.next().unwrap_or_default(), words.next());
            let not_allowed = || Err(Failure(403, "not allowed".into()));
            let mut reply = match (name, arg, self.upload) {
                (b"version", version, _) => self.version(version),
                (b"batch", None, _) => self.batch(),
                (b"put-object", Some(oid), true) => self.put_object(oid),
                (b"verify-object", Some(oid), true) => self.verify_object(oid),
                (b"get-object", Some(oid), false) => self.get_object(oid),
                (b"put-object" | b"verify-object" | b"get-object", Some(_), _) => not_allowed(),
                (b"lock", None, true) => self.lock(),
                (b"list-lock", None, _) => self.list_lock(),
                (b"unlock", Some(id), true) => self.unlock(id),
                (b"quit", None, _) => return self.send(Ok(Reply::status(200))),
                _ => Err(Failure(400, "unknown command".into())),
            };
            if let Some((failing, status)) = &self.fail
                && failing.as_bytes() == name
            {
                reply = Err(Failure(*status, "injected failure".into()));
            }
            self.send(reply)?;
        }
    }
}

/// The Git directory of the repository at `path`, without searching its
/// parent directories.
fn git_dir(path: &Path) -> Option<PathBuf> {
    let is_git_dir = |dir: &Path| dir.join("HEAD").is_file() && dir.join("objects").is_dir();
    [path.join(".git"), path.to_owned()]
        .into_iter()
        .find(|dir| is_git_dir(dir))
}

/// The command and status in `LFSTEST_TRANSFER_FAIL`, if it's set.
fn injected_failure() -> Option<(String, u32)> {
    let value = std::env::var("LFSTEST_TRANSFER_FAIL").ok()?;
    let (command, status) = value.split_once(' ')?;
    Some((command.to_owned(), status.parse().ok()?))
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, operation] = args.as_slice() else {
        eprintln!("usage: lfstest-git-lfs-transfer PATH (upload|download)");
        return ExitCode::from(2);
    };
    let upload = match operation.to_str() {
        Some("upload") => true,
        Some("download") => false,
        _ => {
            eprintln!("unknown operation {operation:?}");
            return ExitCode::from(2);
        }
    };
    let Some(git_dir) = git_dir(Path::new(path)) else {
        eprintln!("could not find repository at {path:?}");
        return ExitCode::from(4);
    };
    let lfs = git_dir.join("lfs");
    let mut server = Server {
        input: BufReader::new(io::stdin().lock()),
        output: BufWriter::new(io::stdout().lock()),
        lfs: lfs.clone(),
        upload,
        fail: injected_failure(),
    };
    let dirs = ["objects", "incomplete", "tmp", "locks"];
    let result = dirs
        .iter()
        .try_for_each(|dir| std::fs::create_dir_all(lfs.join(dir)))
        .and_then(|()| server.serve());
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

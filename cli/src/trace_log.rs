//! Prints what the library crates log: their warnings and errors, and
//! the trace lines that the environment asks for.

use std::fs::{File, OpenOptions};
use std::io::Write as _;

use git_lfs_api::CURL_LOG_TARGET;
use git_lfs_git::trace;
use git_lfs_transfer::ADAPTER_LOG_TARGET;

/// Writes trace lines as upstream does, after the local time and
/// `trace git-lfs:`. Warnings, errors and `GIT_CURL_VERBOSE` output are
/// written as they are, since scripts match them. They go to stderr, and
/// trace lines where `GIT_TRACE` says.
struct Logger {
    /// Where trace lines go, or `None` for stderr.
    trace_out: Option<File>,
    /// `GIT_TRACE`.
    trace: bool,
    /// `GIT_CURL_VERBOSE`, which works without `GIT_TRACE`.
    curl: bool,
    /// `GIT_TRANSFER_TRACE` or `GIT_CURL_VERBOSE`, with `GIT_TRACE`.
    adapter: bool,
}

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        // Our own crates only: the HTTP and TLS libraries log too.
        let ours = metadata.target().starts_with("git_lfs");
        if metadata.level() <= log::Level::Warn {
            // A warning or an error is for the user, with or without
            // `GIT_TRACE`.
            return ours;
        }
        match metadata.target() {
            CURL_LOG_TARGET => self.curl,
            ADAPTER_LOG_TARGET => self.adapter,
            _ => self.trace && ours,
        }
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let traced = record.level() > log::Level::Warn && record.target() != CURL_LOG_TARGET;
        let line = if traced {
            format!("{} trace git-lfs: {}\n", timestamp(), record.args())
        } else {
            format!("{}\n", record.args())
        };
        match &self.trace_out {
            Some(file) if traced => {
                let _ = (&*file).write_all(line.as_bytes());
            }
            _ => {
                let _ = std::io::stderr().lock().write_all(line.as_bytes());
            }
        }
    }

    fn flush(&self) {}
}

/// The local time as `HH:MM:SS.ffffff`, as upstream's trace lines start.
/// Outside Unix, it's UTC.
fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let (h, m, s) = local_hms(secs).unwrap_or_else(|| {
        let day = secs % 86_400;
        (
            (day / 3600) as u32,
            (day % 3600 / 60) as u32,
            (day % 60) as u32,
        )
    });
    format!("{h:02}:{m:02}:{s:02}.{:06}", now.subsec_micros())
}

#[cfg(unix)]
fn local_hms(secs: u64) -> Option<(u32, u32, u32)> {
    // The type comes from `localtime_r`. Naming `libc::time_t` is
    // deprecated on musl.
    let t = secs.try_into().ok()?;
    // SAFETY: `tm` is plain data, which `localtime_r` fills in. It's
    // read only when the call succeeds.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: Both pointers are valid for the call. `localtime_r`, unlike
    // `localtime`, doesn't use shared state for its result.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    Some((tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32))
}

#[cfg(not(unix))]
fn local_hms(_secs: u64) -> Option<(u32, u32, u32)> {
    None
}

/// Start printing the libraries' warnings and errors, and what
/// `GIT_TRACE`, `GIT_CURL_VERBOSE` and `GIT_TRANSFER_TRACE` ask for. They're
/// read once, here.
pub fn install() {
    let trace = trace::enabled();
    let curl = trace::flag("GIT_CURL_VERBOSE");
    let adapter = trace && (curl || trace::flag("GIT_TRANSFER_TRACE"));
    let level = if trace || curl {
        log::LevelFilter::Trace
    } else {
        log::LevelFilter::Warn
    };
    let logger = Logger {
        trace_out: if trace { open_trace_out() } else { None },
        trace,
        curl,
        adapter,
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
}

/// The file `GIT_TRACE` names, or `None` for stderr.
///
/// Like upstream, a file that can't be opened is reported, and the trace
/// goes to stderr. So does a descriptor that isn't open.
fn open_trace_out() -> Option<File> {
    match trace::destination() {
        trace::Destination::File(path) => {
            match OpenOptions::new().append(true).create(true).open(&path) {
                Ok(file) => Some(file),
                Err(e) => {
                    eprintln!(
                        "Could not open '{}' for tracing: {e}\nDefaulting to tracing on stderr...",
                        path.display()
                    );
                    None
                }
            }
        }
        trace::Destination::Descriptor(fd) => open_descriptor(fd),
        _ => None,
    }
}

#[cfg(unix)]
fn open_descriptor(fd: i32) -> Option<File> {
    use std::os::fd::FromRawFd as _;
    // SAFETY: `F_GETFD` only reads the descriptor's flags.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
        return None;
    }
    // SAFETY: The descriptor is open, and it was handed to us for the
    // trace. Nothing else in the process uses it.
    Some(unsafe { File::from_raw_fd(fd) })
}

#[cfg(not(unix))]
fn open_descriptor(_fd: i32) -> Option<File> {
    None
}

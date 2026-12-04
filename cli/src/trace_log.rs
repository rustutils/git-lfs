//! Prints what the library crates log: their warnings and errors, and
//! the trace lines that the environment asks for.

use std::fs::{File, OpenOptions};
use std::io::Write as _;

use git_lfs_api::CURL_LOG_TARGET;
use git_lfs_git::trace;
use git_lfs_transfer::ADAPTER_LOG_TARGET;

/// Writes messages as they are, with nothing added, since scripts and the
/// shell tests match them. Warnings, errors and `GIT_CURL_VERBOSE` output
/// go to stderr, and trace lines where `GIT_TRACE` says.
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
        let line = format!("{}\n", record.args());
        let traced = record.level() > log::Level::Warn && record.target() != CURL_LOG_TARGET;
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

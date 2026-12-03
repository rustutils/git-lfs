//! Prints what the library crates log: their warnings and errors, and
//! the trace lines that the environment asks for.

use std::io::Write as _;

use git_lfs_api::CURL_LOG_TARGET;
use git_lfs_git::trace;
use git_lfs_transfer::ADAPTER_LOG_TARGET;

/// Writes messages to stderr as they are, with nothing added, since
/// scripts and the shell tests match them.
struct Logger {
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
        if self.enabled(record.metadata()) {
            let _ = writeln!(std::io::stderr().lock(), "{}", record.args());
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
        trace,
        curl,
        adapter,
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
}

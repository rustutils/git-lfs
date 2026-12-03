//! Prints the trace lines that the environment asks for.

use std::io::Write as _;

use git_lfs_api::CURL_LOG_TARGET;
use git_lfs_git::trace;
use git_lfs_transfer::ADAPTER_LOG_TARGET;

/// Writes trace lines to stderr as they are, with nothing added, since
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
        match metadata.target() {
            CURL_LOG_TARGET => self.curl,
            ADAPTER_LOG_TARGET => self.adapter,
            // Our own crates only: the HTTP and TLS libraries log too.
            target => self.trace && target.starts_with("git_lfs"),
        }
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let _ = writeln!(std::io::stderr().lock(), "{}", record.args());
        }
    }

    fn flush(&self) {}
}

/// Start printing what `GIT_TRACE`, `GIT_CURL_VERBOSE` and
/// `GIT_TRANSFER_TRACE` ask for. They're read once, here.
pub fn install() {
    let trace = trace::enabled();
    let curl = trace::flag("GIT_CURL_VERBOSE");
    let adapter = trace && (curl || trace::flag("GIT_TRANSFER_TRACE"));
    if !(trace || curl) {
        return;
    }
    let logger = Logger {
        trace,
        curl,
        adapter,
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(log::LevelFilter::Trace);
    }
}

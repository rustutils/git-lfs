//! Printing that stops like upstream when the reader goes away.
//!
//! std's `print!` family panics when a write fails, so `git lfs env | head
//! -1` used to end in a panic. The macros here replace them for the whole
//! crate. A write to a closed pipe ends the process the way it ends Go
//! programs and Git, with SIGPIPE. Other write errors, such as a full disk,
//! are ignored, as Go's `fmt.Println` ignores them.
//!
//! SIGPIPE stays ignored otherwise, as Rust sets it up. Writing to a child
//! process that has exited, such as a credential helper that doesn't read
//! its input, gives an error instead of ending the process.

use std::fmt;
use std::io::{self, Write};

/// Like std's `print!`, but see the module docs.
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::stdio::write_stdout(format_args!($($arg)*))
    };
}

/// Like std's `println!`, but see the module docs.
macro_rules! println {
    () => {
        $crate::stdio::write_stdout(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::stdio::write_stdout(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// Like std's `eprint!`, but see the module docs.
macro_rules! eprint {
    ($($arg:tt)*) => {
        $crate::stdio::write_stderr(format_args!($($arg)*))
    };
}

/// Like std's `eprintln!`, but see the module docs.
macro_rules! eprintln {
    () => {
        $crate::stdio::write_stderr(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::stdio::write_stderr(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// Write to stdout, for [`print!`] and [`println!`].
pub fn write_stdout(args: fmt::Arguments<'_>) {
    handle(io::stdout().write_fmt(args));
}

/// Write to stderr, for [`eprint!`] and [`eprintln!`].
pub fn write_stderr(args: fmt::Arguments<'_>) {
    handle(io::stderr().write_fmt(args));
}

/// Write `bytes` to stdout and flush it.
pub fn write_stdout_bytes(bytes: &[u8]) {
    let mut out = io::stdout().lock();
    handle(out.write_all(bytes).and_then(|()| out.flush()));
}

/// Print `doc` as JSON with a one-space indent and a final newline, as
/// upstream's encoder does.
pub fn print_json_indented<T: serde::Serialize + ?Sized>(doc: &T) -> serde_json::Result<()> {
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut buf = Vec::new();
    doc.serialize(&mut serde_json::Serializer::with_formatter(
        &mut buf, formatter,
    ))?;
    buf.push(b'\n');
    write_stdout_bytes(&buf);
    Ok(())
}

/// Flush stdout, so output that follows on stderr comes after it.
pub fn flush_stdout() {
    handle(io::stdout().flush());
}

fn handle(result: io::Result<()>) {
    if let Err(e) = result
        && e.kind() == io::ErrorKind::BrokenPipe
    {
        die_of_sigpipe();
    }
}

/// End the process with SIGPIPE, as if it hadn't been ignored.
///
/// A shell then reports exit status 141, as for Git and upstream.
#[cfg(unix)]
fn die_of_sigpipe() {
    // SAFETY: Restoring the default action and raising the signal end
    // the process. No handler of ours runs.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        libc::raise(libc::SIGPIPE);
    }
    // The signal is delivered before `raise` returns.
    std::process::exit(141);
}

/// Windows has no SIGPIPE. Go ignores the error there, and so do we.
#[cfg(not(unix))]
fn die_of_sigpipe() {}

/// The width of the terminal on stdout, or 80 if stdout isn't one, as
/// upstream pads its progress lines to.
pub fn terminal_width() -> usize {
    terminal_columns().unwrap_or(80)
}

#[cfg(unix)]
fn terminal_columns() -> Option<usize> {
    // SAFETY: `winsize` is plain data, which `ioctl` fills in. It's read
    // only when the call succeeds.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: `TIOCGWINSZ` writes a `winsize` to the pointer, which is
    // valid for the call.
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == 0;
    (ok && size.ws_col > 0).then_some(usize::from(size.ws_col))
}

#[cfg(not(unix))]
fn terminal_columns() -> Option<usize> {
    None
}

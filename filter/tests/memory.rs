//! `filter_process` must not hold a whole file in memory, however large
//! the file is: these are the files Git LFS exists for.
//!
//! The test binary counts the bytes allocated, and each test checks the
//! peak while one large file goes through the filter.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{self, Read, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use git_lfs_filter::{FilterProcessOptions, SmudgeRequest, filter_process};
use git_lfs_pointer::Pointer;
use git_lfs_store::Store;

/// Counts the bytes allocated now and at their peak.
struct Counting;

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(now, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATED.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The tests share the counters, so they run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The size of the file sent through the filter.
const FILE_SIZE: usize = 64 * 1024 * 1024;

/// The most the filter may allocate on top of what was allocated before.
/// A filter that buffered the file would need all of [`FILE_SIZE`].
const LIMIT: usize = 8 * 1024 * 1024;

/// The most data in one packet.
const PACKET_DATA: usize = 65516;

fn text(line: &str) -> Vec<u8> {
    format!("{:04x}{line}\n", line.len() + 5).into_bytes()
}

/// A filter session with one request for `command` on a file of
/// [`FILE_SIZE`] bytes, made as it's read rather than held in memory.
struct Session {
    /// What's ready to be read.
    ready: Vec<u8>,
    position: usize,
    /// The file's bytes still to send, or `None` once its flush is sent.
    remaining: Option<usize>,
}

impl Session {
    fn new(command: &str) -> Self {
        let mut ready = Vec::new();
        for line in ["git-filter-client", "version=2"] {
            ready.extend(text(line));
        }
        ready.extend(b"0000");
        for line in ["capability=clean", "capability=smudge"] {
            ready.extend(text(line));
        }
        ready.extend(b"0000");
        for line in [&format!("command={command}"), "pathname=big.bin"] {
            ready.extend(text(line));
        }
        ready.extend(b"0000");
        Self {
            ready,
            position: 0,
            remaining: Some(FILE_SIZE),
        }
    }
}

impl Read for Session {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position == self.ready.len() {
            self.position = 0;
            self.ready.clear();
            match self.remaining {
                None => return Ok(0),
                Some(0) => {
                    self.ready.extend(b"0000");
                    self.remaining = None;
                }
                Some(remaining) => {
                    let size = remaining.min(PACKET_DATA);
                    self.ready.extend(format!("{:04x}", size + 4).bytes());
                    // Not a pointer, and not all the same byte.
                    let sent = FILE_SIZE - remaining;
                    self.ready
                        .extend((0..size).map(|i| ((sent + i) % 251) as u8));
                    self.remaining = Some(remaining - size);
                }
            }
        }
        let n = buf.len().min(self.ready.len() - self.position);
        buf[..n].copy_from_slice(&self.ready[self.position..self.position + n]);
        self.position += n;
        Ok(n)
    }
}

/// Counts what's written, and keeps the last kilobyte.
#[derive(Default)]
struct Output {
    written: usize,
    tail: Vec<u8>,
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.written += buf.len();
        self.tail.extend_from_slice(buf);
        let excess = self.tail.len().saturating_sub(1024);
        self.tail.drain(..excess);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Send one large file through `command`, and return the output with the
/// most the filter allocated.
fn run(command: &str) -> (Output, usize) {
    let _guard = ONE_AT_A_TIME.lock().unwrap();
    let tmp = tempfile::TempDir::new().unwrap();
    let store = Store::new(tmp.path().join("lfs"));
    let mut output = Output::default();

    let before = ALLOCATED.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    filter_process(
        &store,
        Session::new(command),
        &mut output,
        &mut |_: &Pointer, _: &SmudgeRequest| Err("no fetch in this test".into()),
        &FilterProcessOptions::default(),
    )
    .unwrap();
    let peak = PEAK.load(Ordering::Relaxed) - before;
    (output, peak)
}

#[test]
fn clean_does_not_hold_the_file_in_memory() {
    let (output, peak) = run("clean");
    let tail = String::from_utf8_lossy(&output.tail).into_owned();
    assert!(tail.contains(&format!("size {FILE_SIZE}\n")), "{tail}");
    assert!(tail.ends_with("00000013status=success\n0000"), "{tail}");
    assert!(peak < LIMIT, "allocated {peak} bytes");
}

/// A smudge request for a file that isn't a pointer gets the file back.
#[test]
fn smudge_does_not_hold_a_file_that_is_not_a_pointer_in_memory() {
    let (output, peak) = run("smudge");
    assert!(output.written > FILE_SIZE, "{} bytes", output.written);
    let tail = String::from_utf8_lossy(&output.tail).into_owned();
    assert!(tail.ends_with("00000013status=success\n0000"), "{tail}");
    assert!(peak < LIMIT, "allocated {peak} bytes");
}

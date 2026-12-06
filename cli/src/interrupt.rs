//! Ctrl-C: stops the transfers that are running, then exits as upstream
//! does, with code 130 after `Exiting because of "interrupt" signal.`.
//!
//! Stopping a transfer, rather than ending the process in the middle of
//! it, lets a custom adapter clean up after `terminate`, and keeps what a
//! download got for the next one to resume from. A second Ctrl-C exits at
//! once.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use git_lfs_transfer::CancelHandle;

/// How long to wait for the transfers to stop before exiting anyway.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// The exit code, 128 and the number of SIGINT, as upstream exits.
const EXIT_CODE: i32 = 130;

#[derive(Default)]
struct State {
    interrupted: bool,
    /// The transfers running, by the ID of their [`Running`] guard.
    running: Vec<(u64, CancelHandle)>,
    next_id: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    interrupted: false,
    running: Vec::new(),
    next_id: 0,
});

/// Notified when a transfer stops running.
static STOPPED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start handling Ctrl-C, on a thread of its own.
///
/// If the thread can't start, Ctrl-C ends the program as it would without
/// this.
pub fn install() {
    let _ = std::thread::Builder::new()
        .name("interrupt".into())
        .spawn(watch);
}

fn watch() {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
    else {
        return;
    };
    runtime.block_on(async {
        if tokio::signal::ctrl_c().await.is_err() {
            return;
        }
        let stop = tokio::task::spawn_blocking(stop_transfers);
        tokio::select! {
            _ = stop => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    });
    exit();
}

/// Cancel the running transfers, and wait for them to stop.
fn stop_transfers() {
    let mut state = state();
    state.interrupted = true;
    for (_, handle) in &state.running {
        handle.cancel();
    }
    let _ = STOPPED
        .wait_timeout_while(state, STOP_TIMEOUT, |state| !state.running.is_empty())
        .map_err(|e| e.into_inner());
}

/// Whether Ctrl-C was pressed.
pub fn interrupted() -> bool {
    state().interrupted
}

/// Print upstream's message and exit with code 130.
///
/// Only the first caller exits. The main thread calls this when its command
/// returns after Ctrl-C, and so does the thread that handles it.
pub fn exit() -> ! {
    static EXITING: Mutex<()> = Mutex::new(());
    let _exiting = EXITING.lock();
    eprintln!("\nExiting because of \"interrupt\" signal.");
    std::process::exit(EXIT_CODE)
}

/// Marks a transfer as running, so Ctrl-C cancels it, until it's dropped.
pub struct Running(u64);

/// Mark the transfer `handle` cancels as running.
///
/// If Ctrl-C was already pressed, it's cancelled at once.
pub fn running(handle: CancelHandle) -> Running {
    let mut state = state();
    if state.interrupted {
        handle.cancel();
    }
    let id = state.next_id;
    state.next_id += 1;
    state.running.push((id, handle));
    Running(id)
}

impl Drop for Running {
    fn drop(&mut self) {
        state().running.retain(|(id, _)| *id != self.0);
        STOPPED.notify_all();
    }
}

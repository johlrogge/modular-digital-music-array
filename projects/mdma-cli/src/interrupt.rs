//! Ctrl-C for commands that look at it between their steps (ADR-057's stick import, the
//! recordings import and export, the USB import): a flag the handler sets, the machine's clock
//! and sleep that notice it at once ([`Pace`]), and the exit code of a command it ended.

use crate::import_view::{Clock, Sleeper};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The exit code of a command that Ctrl-C ended: 128 and SIGINT.
pub(crate) const INTERRUPTED_EXIT_CODE: u8 = 130;

/// Set by SIGINT: the user lets go of the import.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// Whether Ctrl-C was pressed since [`Pace::arm_interrupt`] (and not acknowledged since): the
/// cancel of work that looks between its steps, as the stick import does.
pub(crate) fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

/// The flag itself, for work that takes a cancel flag (hashing: `library_scan::hash_all`).
pub(crate) fn flag() -> &'static AtomicBool {
    &INTERRUPTED
}

/// The machine's clock and sleep, and Ctrl-C: waiting is done in short naps so that the
/// interrupt is noticed at once, and the import (on the node) goes on without us. An export
/// takes the interrupt as its cue to stop its render.
#[derive(Clone, Copy)]
pub(crate) struct Pace {
    started: Instant,
}

impl Pace {
    /// Starts the clock, and makes Ctrl-C let go of the command instead of ending it without a
    /// word.
    pub(crate) fn new() -> Self {
        Self::arm_interrupt();
        Self {
            started: Instant::now(),
        }
    }

    /// Make Ctrl-C set the flag [`Sleeper::sleep`] looks at, instead of ending the command.
    pub(crate) fn arm_interrupt() {
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        unsafe {
            libc::signal(
                libc::SIGINT,
                on_interrupt as *const () as libc::sighandler_t,
            );
        }
    }

    /// Give Ctrl-C its default effect again, which ends the command at once. For work that never
    /// looks at the flag, such as a download, whose partial file is the state to resume from.
    pub(crate) fn release_interrupt() {
        // SAFETY: restoring the default disposition of a signal has no preconditions.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
        }
    }
}

impl Clock for Pace {
    fn now(&self) -> Duration {
        self.started.elapsed()
    }
}

impl Sleeper for Pace {
    fn sleep(&mut self, interval: Duration) -> bool {
        const NAP: Duration = Duration::from_millis(100);
        let until = Instant::now() + interval;
        while Instant::now() < until {
            if INTERRUPTED.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(NAP);
        }
        !INTERRUPTED.load(Ordering::SeqCst)
    }

    fn acknowledge(&mut self) {
        INTERRUPTED.store(false, Ordering::SeqCst);
    }
}

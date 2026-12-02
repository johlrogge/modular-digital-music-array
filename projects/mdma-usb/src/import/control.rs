//! What the poll thread, the socket thread and the import thread tell each other (ADR-039 §4).
//!
//! One import runs at a time. Whoever wants it to stop says why ([`Cancel`]); the import looks
//! between buffers and between takes, and ends, which drops its mount lease and then clears the
//! running mark. The poll thread, when it sees the card it is reading go, waits for that
//! ([`ImportControl::cancel_and_wait`]) before it looks at the reader again, so a new card is not
//! identified against a lease of the old one.

use removable_media::KernelName;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Why a running import is asked to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cancel {
    /// Someone asked it to (`StopImport`).
    Stop,
    /// The card it reads was taken out.
    CardRemoved,
    /// Another card was put in the reader.
    MediumChanged,
}

/// How long the poll thread waits for an import to give its card back.
pub const CANCEL_WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    /// The disk the running import reads.
    running: Option<KernelName>,
    cancel: Option<Cancel>,
}

/// The shared state of the import: whether one runs, on which disk, and whether it is to stop.
#[derive(Default)]
pub struct ImportControl {
    state: Mutex<State>,
    ended: Condvar,
}

/// Held for as long as an import runs; dropping it says the import is over. Drop it after the
/// import's lease on the card.
pub struct Running {
    control: Arc<ImportControl>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut state = self.control.state();
        state.running = None;
        self.control.ended.notify_all();
    }
}

impl ImportControl {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Mark an import of `disk` as running, or `None` if one runs already. Clears any request to
    /// stop that was left for an import that is over.
    pub fn begin(self: &Arc<Self>, disk: &KernelName) -> Option<Running> {
        let mut state = self.state();
        if state.running.is_some() {
            return None;
        }
        state.running = Some(disk.clone());
        state.cancel = None;
        Some(Running {
            control: Arc::clone(self),
        })
    }

    pub fn is_running(&self) -> bool {
        self.state().running.is_some()
    }

    /// Why the import is to stop, if it is. Read between buffers: cheap.
    pub fn cancelled(&self) -> Option<Cancel> {
        self.state().cancel
    }

    /// Ask the import to stop for `why`, whether or not one is marked as running (a test calls the
    /// importer directly). The first reason stays: a card taken out after a `StopImport` is
    /// still a stop.
    #[cfg(test)]
    pub fn cancel(&self, why: Cancel) {
        self.state().cancel.get_or_insert(why);
    }

    /// Wait up to `timeout` for no import to be running, without asking one to stop: a test waits
    /// for the end of the import it started.
    #[cfg(test)]
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let state = self.state();
        let (state, _) = self
            .ended
            .wait_timeout_while(state, timeout, |state| state.running.is_some())
            .unwrap_or_else(|p| p.into_inner());
        state.running.is_none()
    }

    /// `StopImport`: whether an import was running to be asked.
    pub fn stop(&self) -> bool {
        let mut state = self.state();
        if state.running.is_none() {
            return false;
        }
        state.cancel.get_or_insert(Cancel::Stop);
        true
    }

    /// If an import reads `disk`, tell it to stop for `why` and wait up to `timeout` for it to
    /// end and give its card back. True if nothing reads `disk` any more, false if the wait ran
    /// out (the import is in a step that cannot be interrupted: the caller goes on, and the card
    /// that is put in next waits until the lease is dropped).
    pub fn cancel_and_wait(&self, disk: &KernelName, why: Cancel, timeout: Duration) -> bool {
        let mut state = self.state();
        if state.running.as_ref() != Some(disk) {
            return true;
        }
        state.cancel.get_or_insert(why);
        let (state, _) = self
            .ended
            .wait_timeout_while(state, timeout, |state| state.running.is_some())
            .unwrap_or_else(|p| p.into_inner());
        state.running.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn disk(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    fn control() -> Arc<ImportControl> {
        Arc::default()
    }

    #[test]
    fn only_one_import_runs_at_a_time_and_the_mark_goes_with_the_guard() {
        let control = control();
        assert!(!control.is_running());
        let first = control.begin(&disk("sda")).expect("the first starts");
        assert!(control.is_running());
        assert!(control.begin(&disk("sdb")).is_none());
        drop(first);
        assert!(!control.is_running());
        assert!(control.begin(&disk("sdb")).is_some());
    }

    #[test]
    fn the_first_reason_to_stop_stays_and_a_new_import_starts_clean() {
        let control = control();
        let run = control.begin(&disk("sda")).unwrap();
        assert_eq!(control.cancelled(), None);
        assert!(control.stop());
        control.cancel(Cancel::CardRemoved);
        assert_eq!(control.cancelled(), Some(Cancel::Stop));
        drop(run);
        let _again = control.begin(&disk("sda")).unwrap();
        assert_eq!(control.cancelled(), None);
    }

    #[test]
    fn stop_with_nothing_running_is_refused() {
        let control = control();
        assert!(!control.stop());
        assert_eq!(control.cancelled(), None);
    }

    #[test]
    fn cancel_and_wait_for_another_disk_or_no_import_waits_for_nothing() {
        let control = control();
        assert!(control.cancel_and_wait(&disk("sda"), Cancel::CardRemoved, Duration::ZERO));
        let _run = control.begin(&disk("sdb")).unwrap();
        assert!(control.cancel_and_wait(&disk("sda"), Cancel::CardRemoved, Duration::ZERO));
        assert_eq!(
            control.cancelled(),
            None,
            "another disk's import is left alone"
        );
    }

    #[test]
    fn cancel_and_wait_returns_when_the_import_has_ended() {
        let control = control();
        let (seen_cancel, seen_cancel_rx) = mpsc::channel();
        let import = {
            let control = Arc::clone(&control);
            std::thread::spawn(move || {
                let run = control.begin(&disk("sda")).unwrap();
                seen_cancel.send(()).unwrap();
                // The import looks between buffers until it is told to stop.
                while control.cancelled().is_none() {
                    std::thread::yield_now();
                }
                let why = control.cancelled();
                drop(run);
                why
            })
        };
        seen_cancel_rx.recv().unwrap();
        assert!(control.cancel_and_wait(
            &disk("sda"),
            Cancel::CardRemoved,
            Duration::from_secs(60)
        ));
        assert_eq!(import.join().unwrap(), Some(Cancel::CardRemoved));
        assert!(!control.is_running());
    }

    #[test]
    fn cancel_and_wait_gives_up_when_the_import_cannot_be_interrupted() {
        let control = control();
        let _run = control.begin(&disk("sda")).unwrap();
        assert!(!control.cancel_and_wait(&disk("sda"), Cancel::MediumChanged, Duration::ZERO));
        assert_eq!(control.cancelled(), Some(Cancel::MediumChanged));
    }
}

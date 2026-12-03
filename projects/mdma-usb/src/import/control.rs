//! What the poll thread, the socket thread and the import thread tell each other (ADR-039 §4).
//!
//! One import runs at a time. Whoever wants it to stop says why ([`Cancel`]); the import looks
//! between buffers and between takes, and ends, which drops its mount lease and then clears the
//! running mark. The poll thread, when it sees the card it is reading go, waits for that
//! ([`ImportControl::cancel_and_wait`]) before it looks at the reader again, so a new card is not
//! identified against a lease of the old one. That wait is for the card ([`CardHold`]), not for
//! the end of the import: the stage that finishes a copied take may run on after the card is
//! given back.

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
    /// The disk the running import works on, until its last stage has ended.
    running: Option<KernelName>,
    /// The disk whose card the running import still reads: given back (a [`CardHold`] dropped)
    /// before the import ends, once the card is copied from.
    reading: Option<KernelName>,
    cancel: Option<Cancel>,
    /// Which import this is: bumped by `begin`, so that a [`CardHold`] of an earlier import
    /// cannot give back the card of a later one.
    generation: u64,
}

/// The shared state of the import: whether one runs, on which disk, and whether it is to stop.
#[derive(Default)]
pub struct ImportControl {
    state: Mutex<State>,
    /// Signalled when the state changes: an import begins or ends, the card is given back, or a
    /// stop is asked for.
    changed: Condvar,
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
        // The card is given back with the run if nobody did before.
        state.reading = None;
        self.control.changed.notify_all();
    }
}

/// Held by the stage that reads the card, for as long as it does; dropping it says the card is
/// given back (after the import's lease on it) while the import may go on with what it copied.
pub struct CardHold<'a> {
    control: &'a ImportControl,
    generation: u64,
}

impl Drop for CardHold<'_> {
    fn drop(&mut self) {
        let mut state = self.control.state();
        if state.generation == self.generation {
            state.reading = None;
            self.control.changed.notify_all();
        }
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
        state.reading = Some(disk.clone());
        state.cancel = None;
        state.generation += 1;
        Some(Running {
            control: Arc::clone(self),
        })
    }

    /// The guard of the stage that reads the card. Take it before the lease on the card, so that
    /// it is dropped after it.
    pub fn hold_card(&self) -> CardHold<'_> {
        CardHold {
            control: self,
            generation: self.state().generation,
        }
    }

    pub fn is_running(&self) -> bool {
        self.state().running.is_some()
    }

    /// Whether the running import still reads the card of `disk`.
    #[cfg(test)]
    pub fn is_reading(&self, disk: &KernelName) -> bool {
        self.state().reading.as_ref() == Some(disk)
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
        self.changed.notify_all();
    }

    /// Wait up to `timeout` until the import is asked to stop, and say why: a test holds a stage
    /// until then, without spinning.
    #[cfg(test)]
    pub fn wait_cancelled(&self, timeout: Duration) -> Option<Cancel> {
        let state = self.state();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| state.cancel.is_none())
            .unwrap_or_else(|p| p.into_inner());
        state.cancel
    }

    /// Wait up to `timeout` until the import no longer reads the card of `disk`.
    #[cfg(test)]
    pub fn wait_until_given_back(&self, disk: &KernelName, timeout: Duration) -> bool {
        let state = self.state();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| state.reading.as_ref() == Some(disk))
            .unwrap_or_else(|p| p.into_inner());
        state.reading.as_ref() != Some(disk)
    }

    /// Wait up to `timeout` for no import to be running, without asking one to stop: a test waits
    /// for the end of the import it started.
    #[cfg(test)]
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let state = self.state();
        let (state, _) = self
            .changed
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
        self.changed.notify_all();
        true
    }

    /// If an import works on `disk`, tell it to stop for `why` and wait up to `timeout` for it to
    /// give its card back (not for the end of the import: what it copied may still be finished).
    /// True if nothing reads `disk` any more, false if the wait ran out (the import is in a step
    /// that cannot be interrupted: the caller goes on, and the card that is put in next waits
    /// until the lease is dropped).
    ///
    /// An import that has given its card back is left alone: the poll thread only needs the card,
    /// and what the import holds goes on to the end.
    pub fn cancel_and_wait(&self, disk: &KernelName, why: Cancel, timeout: Duration) -> bool {
        let mut state = self.state();
        if state.running.as_ref() != Some(disk) || state.reading.as_ref() != Some(disk) {
            return true;
        }
        state.cancel.get_or_insert(why);
        self.changed.notify_all();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| state.reading.as_ref() == Some(disk))
            .unwrap_or_else(|p| p.into_inner());
        state.reading.as_ref() != Some(disk)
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
                let why = control.wait_cancelled(Duration::from_secs(60));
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
    fn begin_marks_the_card_as_read_and_the_hold_gives_it_back_before_the_run_ends() {
        let control = control();
        assert!(!control.is_reading(&disk("sda")));
        let run = control.begin(&disk("sda")).unwrap();
        assert!(control.is_reading(&disk("sda")));
        assert!(!control.is_reading(&disk("sdb")));
        let hold = control.hold_card();
        drop(hold);
        assert!(!control.is_reading(&disk("sda")));
        assert!(
            control.is_running(),
            "the run goes on after the card is given back"
        );
        drop(run);
        assert!(!control.is_running());
    }

    #[test]
    fn cancel_and_wait_returns_once_the_card_is_given_back_while_the_run_goes_on() {
        let control = control();
        let run = control.begin(&disk("sda")).unwrap();
        let hold = control.hold_card();
        let waited = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                control.cancel_and_wait(&disk("sda"), Cancel::CardRemoved, Duration::from_secs(60))
            });
            // The reader of the card looks between buffers until it is told to stop.
            assert!(control.wait_cancelled(Duration::from_secs(60)).is_some());
            assert!(control.is_running());
            drop(hold);
            waiter.join().unwrap()
        });
        assert!(waited, "the card was given back");
        assert!(control.is_running(), "the finishing stage is still running");
        assert_eq!(control.cancelled(), Some(Cancel::CardRemoved));
        assert!(!control.is_reading(&disk("sda")));
        drop(run);
        assert!(!control.is_running());
    }

    #[test]
    fn cancel_and_wait_leaves_an_import_alone_that_has_given_its_card_back() {
        let control = control();
        let _run = control.begin(&disk("sda")).unwrap();
        drop(control.hold_card());
        assert!(control.cancel_and_wait(&disk("sda"), Cancel::CardRemoved, Duration::ZERO));
        assert_eq!(control.cancelled(), None, "what it still holds goes on");
        assert!(control.is_running());
    }

    #[test]
    fn a_card_held_for_one_disk_does_not_block_a_cancel_for_another() {
        let control = control();
        let _run = control.begin(&disk("sdb")).unwrap();
        let _hold = control.hold_card();
        assert!(control.cancel_and_wait(&disk("sda"), Cancel::CardRemoved, Duration::ZERO));
        assert_eq!(control.cancelled(), None);
        assert!(control.is_reading(&disk("sdb")));
    }

    #[test]
    fn a_hold_of_an_earlier_run_does_not_give_back_the_card_of_the_next() {
        let control = control();
        let first = control.begin(&disk("sda")).unwrap();
        let stale = control.hold_card();
        drop(first);
        let second = control.begin(&disk("sda")).unwrap();
        assert!(control.is_reading(&disk("sda")));
        drop(stale);
        assert!(
            control.is_reading(&disk("sda")),
            "the second run still reads its card"
        );
        drop(second);
        assert!(!control.is_reading(&disk("sda")));
    }

    #[test]
    fn the_end_of_the_run_gives_the_card_back_if_nobody_did() {
        let control = control();
        let run = control.begin(&disk("sda")).unwrap();
        drop(run);
        assert!(!control.is_reading(&disk("sda")));
    }

    #[test]
    fn cancel_and_wait_gives_up_when_the_import_cannot_be_interrupted() {
        let control = control();
        let _run = control.begin(&disk("sda")).unwrap();
        assert!(!control.cancel_and_wait(&disk("sda"), Cancel::MediumChanged, Duration::ZERO));
        assert_eq!(control.cancelled(), Some(Cancel::MediumChanged));
    }
}

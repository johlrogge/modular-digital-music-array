//! Moving a recording to the bin, and bringing it back (ADR-039 §11, slice D2).
//!
//! The bin is facts, not file location: `Bin` writes one `library.lifecycle` fact (`Binned`) and
//! a restore of a binned recording another (`Restored`), each as the user's source, like
//! `SetMetadata`'s edits. No byte is touched, so neither waits for a running import or render.
//! The fold that reads the state back is `library_projection::recordings`; nothing here folds a
//! fact.
//!
//! A restore is a *decision* first ([`RestoreDecision`]), which [`RecordingBin::restore`] carries
//! out for a binned recording (by a fact, under the bin lock a purge holds, so that a restore
//! never lands after a purge) and hands back for a purged one, which needs its audio back from
//! the card (an import job, slice D3). A purge deletes the audio (`crate::purge`, slice D4).

use crate::exclusion::JobSlot;
use crate::import::library::{LibraryError, RecordingsLibrary};
use crate::purge::{startup_backoff, try_hold, BinLock, Purger};
use library_ipc_protocol::{RecordingInfo, RecordingState};
use music_facts::{Lifecycle, Subject};
use music_primitives::RecordingId;
use recordings_facts::{SourceDevice, TakeLayout};
use recordings_protocol::{BinError, RecordingsResponse};
use retry::{Clock, RealClock};
use std::sync::Arc;

/// What a `Restore` of a recording comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreDecision {
    /// The recording is binned: state `Restored`.
    WriteRestored,
    /// The recording is purged: its audio can come back only from the card it was imported from. The
    /// recorder is named when the library knows it.
    ReimportFromCard {
        device: Option<SourceDevice>,
        device_name: Option<String>,
    },
}

/// What a `Restore` of a recording came to in the bin's hands.
#[derive(Debug, Clone, PartialEq)]
pub enum RestoreOutcome {
    /// Answered: restored by a fact, or refused.
    Answered(Box<RecordingsResponse>),
    /// The recording is purged: the caller starts the import job that copies its audio back.
    FromCard {
        device: Option<SourceDevice>,
        device_name: Option<String>,
    },
}

fn answered(response: RecordingsResponse) -> RestoreOutcome {
    RestoreOutcome::Answered(Box::new(response))
}

/// Answers `Bin`, the facts of `Restore`, `Purge` and `EmptyBin`. Not part of the import
/// supervisor: a bin and a restore of a binned recording touch no import and run while one does;
/// a purge holds the job slot and the bin lock and is refused while another job runs.
pub struct RecordingBin {
    library: Arc<dyn RecordingsLibrary>,
    purger: Arc<Purger>,
    /// Held by a purge, an empty and the sweep for their whole run, and by a restore of a binned
    /// recording while it reads the state and writes the fact: never two of them at once.
    lock: BinLock,
}

impl RecordingBin {
    pub fn new(
        library: Arc<dyn RecordingsLibrary>,
        layout: TakeLayout,
        slot: Arc<JobSlot>,
    ) -> Self {
        let lock = BinLock::default();
        let purger = Arc::new(Purger::new(
            Arc::clone(&library),
            layout,
            slot,
            Arc::clone(&lock),
        ));
        Self {
            library,
            purger,
            lock,
        }
    }

    /// The answer to a `Bin` of `id`.
    pub fn bin(&self, id: RecordingId) -> RecordingsResponse {
        match bin(&*self.library, id) {
            Ok(()) => RecordingsResponse::Binned { id },
            Err(error) => RecordingsResponse::BinRefused { error },
        }
    }

    /// What a `Restore` of `id` comes to: a binned recording is restored here, by a fact.
    ///
    /// The state is read and the fact written **while holding the bin lock** that a purge, an
    /// empty and the sweep hold for their whole run. Otherwise a restore that read `Binned`
    /// could write `Restored` after a purge wrote `Purged` and deleted the takes, leaving an
    /// active recording with no audio. The lock is what keeps them apart: it does not depend on
    /// how many requests are answered at once. A purge in progress is `JobRunning`, never a
    /// wait. The restore does not take the job slot, so it still runs beside an import or a
    /// render.
    pub fn restore(&self, id: RecordingId) -> RestoreOutcome {
        let Some(_held) = try_hold(&self.lock) else {
            return answered(RecordingsResponse::BinRefused {
                error: BinError::JobRunning,
            });
        };
        match decide_restore(&*self.library, id) {
            Ok(RestoreDecision::WriteRestored) => {
                answered(match state(&*self.library, id, Lifecycle::Restored) {
                    Ok(()) => RecordingsResponse::Restored { id },
                    Err(error) => RecordingsResponse::BinRefused { error },
                })
            }
            Ok(RestoreDecision::ReimportFromCard {
                device,
                device_name,
            }) => RestoreOutcome::FromCard {
                device,
                device_name,
            },
            Err(error) => answered(RecordingsResponse::BinRefused { error }),
        }
    }

    /// The answer to a `Purge` of `id`.
    pub fn purge(&self, id: RecordingId) -> RecordingsResponse {
        self.purger.purge(id)
    }

    /// The answer to an `EmptyBin`.
    pub fn empty(&self) -> RecordingsResponse {
        self.purger.empty()
    }

    /// At start: finish, on a thread of its own at the lowest priority, any purge a crash cut
    /// short (every recording stated purged has its leftover files removed). The sweep takes
    /// the job slot and the bin lock for each attempt only; when the library is not up yet (or a
    /// job holds the slot) it waits, holding neither, and asks again a bounded number of times
    /// (`Purger::sweep_with_retry`). The thread is returned for a test to wait for.
    pub fn start_sweep(&self) -> Option<std::thread::JoinHandle<()>> {
        self.start_sweep_with(Arc::new(RealClock::start()))
    }

    /// [`start_sweep`](Self::start_sweep) on `clock`.
    pub fn start_sweep_with(
        &self,
        clock: Arc<dyn Clock + Send + Sync>,
    ) -> Option<std::thread::JoinHandle<()>> {
        let purger = Arc::clone(&self.purger);
        let spawned = std::thread::Builder::new()
            .name("usb-sweep".into())
            .spawn(move || {
                background_priority::lower_this_thread();
                match purger.sweep_with_retry(&startup_backoff(), &*clock) {
                    Ok(removed) => tracing::info!(?removed, "swept unfinished purges"),
                    Err(error) => tracing::warn!(%error, "could not sweep unfinished purges"),
                }
            });
        match spawned {
            Ok(handle) => Some(handle),
            Err(error) => {
                tracing::error!(%error, "cannot start the sweep thread");
                None
            }
        }
    }
}

pub(crate) fn library_error(e: LibraryError) -> BinError {
    BinError::Library {
        message: e.to_string(),
    }
}

/// The recording `id`, whatever its state; `NotFound` if the library holds none. Looked up in
/// the list that asks the binned recordings **first** (`list_all_recordings`): a library from
/// before the bin fails there, before anything is written on the strength of a list that would
/// show a binned recording as active. A state this node does not know is refused, not guessed.
fn find(library: &dyn RecordingsLibrary, id: RecordingId) -> Result<RecordingInfo, BinError> {
    let found = library
        .list_all_recordings()
        .map_err(library_error)?
        .into_iter()
        .find(|recording| recording.id == id)
        .ok_or(BinError::NotFound { id })?;
    known(id, found.state)?;
    Ok(found)
}

/// `state` of the recording `id`, unless it is one this node does not know (a newer node's): that
/// is refused, never guessed.
pub(crate) fn known(id: RecordingId, state: RecordingState) -> Result<RecordingState, BinError> {
    match state {
        RecordingState::Unknown => Err(BinError::Library {
            message: format!("the recording {id} is in a state this node does not know"),
        }),
        state => Ok(state),
    }
}

/// State `lifecycle` about the recording `id`, as the user's edit.
pub(crate) fn state(
    library: &dyn RecordingsLibrary,
    id: RecordingId,
    lifecycle: Lifecycle,
) -> Result<(), BinError> {
    let fact = lifecycle.encode().map_err(|e| BinError::Library {
        message: e.to_string(),
    })?;
    library
        .write_user_edit(Subject::Recording(id), vec![fact])
        .map_err(library_error)
}

/// Move the recording `id` to the bin. One that is binned or purged already is in the bin: that
/// succeeds and writes nothing, so asking twice (a client that timed out) is harmless.
pub fn bin(library: &dyn RecordingsLibrary, id: RecordingId) -> Result<(), BinError> {
    match find(library, id)?.state {
        RecordingState::Active => state(library, id, Lifecycle::Binned),
        RecordingState::Binned | RecordingState::Purged | RecordingState::Unknown => Ok(()),
    }
}

/// What a restore of the recording `id` comes to. One that is not in the bin is `NotBinned`.
pub fn decide_restore(
    library: &dyn RecordingsLibrary,
    id: RecordingId,
) -> Result<RestoreDecision, BinError> {
    let recording = find(library, id)?;
    match recording.state {
        RecordingState::Active | RecordingState::Unknown => Err(BinError::NotBinned { id }),
        RecordingState::Binned => Ok(RestoreDecision::WriteRestored),
        RecordingState::Purged => Ok(RestoreDecision::ReimportFromCard {
            device: recording.origin.as_ref().map(|origin| origin.device),
            device_name: recording.origin.map(|origin| origin.device_name),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::library::fake::FakeLibrary;
    use pretty_assertions::assert_eq;
    use recordings_facts::TakeLayout;
    use recordings_facts::{RecordingOrigin, RecordingParts, RecordingsFact};
    use uuid::Uuid;

    fn id(n: u128) -> RecordingId {
        RecordingId::new(Uuid::from_u128(n))
    }

    /// A library that holds the recording `n`, as an import leaves it.
    fn library_with(n: u128) -> FakeLibrary {
        let library = FakeLibrary::new();
        library
            .write(
                Subject::Recording(id(n)),
                vec![RecordingParts(vec![]).encode().unwrap()],
            )
            .unwrap();
        library
    }

    fn state_in(library: &FakeLibrary, n: u128) -> RecordingState {
        library.projection().recording(&id(n)).unwrap().state
    }

    fn lifecycle_keys(library: &FakeLibrary) -> Vec<Vec<String>> {
        library.writes().into_iter().map(|w| w.keys).collect()
    }

    fn purge(library: &FakeLibrary, n: u128) {
        library
            .write_user_edit(
                Subject::Recording(id(n)),
                vec![Lifecycle::Purged.encode().unwrap()],
            )
            .unwrap();
    }

    /// Bin and then restore a binned recording, as the handlers carry it out.
    fn restore(library: &FakeLibrary, n: u128) -> Result<(), BinError> {
        match decide_restore(library, id(n))? {
            RestoreDecision::WriteRestored => state(library, id(n), Lifecycle::Restored),
            RestoreDecision::ReimportFromCard { device_name, .. } => {
                Err(BinError::PurgedNeedsCard {
                    id: id(n),
                    device_name,
                })
            }
        }
    }

    #[test]
    fn bin_hides_the_recording_and_restore_shows_it_again() {
        let library = library_with(1);
        bin(&library, id(1)).unwrap();
        assert_eq!(state_in(&library, 1), RecordingState::Binned);
        assert_eq!(library.projection().recordings(), vec![]);

        restore(&library, 1).unwrap();
        assert_eq!(state_in(&library, 1), RecordingState::Active);
        assert_eq!(library.projection().recordings().len(), 1);
    }

    #[test]
    fn the_facts_are_written_as_the_user_and_one_per_request() {
        let library = library_with(1);
        bin(&library, id(1)).unwrap();
        restore(&library, 1).unwrap();
        assert_eq!(
            lifecycle_keys(&library),
            [
                vec!["recordings.parts".to_string()],
                vec!["library.lifecycle".to_string()],
                vec!["library.lifecycle".to_string()],
            ]
        );
        let sources = library.sources();
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[0].tool, "mdma-usb");
        for edit in &sources[1..] {
            assert!(edit.same_source(&library_ipc_protocol::user_fact_source("0")));
        }
        // The entity is the recording's.
        assert_eq!(library.writes()[1].entity, id(1).entity());
    }

    #[test]
    fn binning_what_is_binned_succeeds_and_writes_nothing() {
        let library = library_with(1);
        bin(&library, id(1)).unwrap();
        let writes = library.writes().len();
        bin(&library, id(1)).unwrap();
        assert_eq!(library.writes().len(), writes);
        assert_eq!(state_in(&library, 1), RecordingState::Binned);
    }

    #[test]
    fn binning_what_is_purged_succeeds_and_writes_nothing() {
        let library = library_with(1);
        purge(&library, 1);
        let writes = library.writes().len();
        bin(&library, id(1)).unwrap();
        assert_eq!(library.writes().len(), writes);
        assert_eq!(state_in(&library, 1), RecordingState::Purged);
    }

    #[test]
    fn an_unknown_recording_is_not_found_and_nothing_is_written() {
        let library = library_with(1);
        let writes = library.writes().len();
        assert_eq!(bin(&library, id(2)), Err(BinError::NotFound { id: id(2) }));
        assert_eq!(restore(&library, 2), Err(BinError::NotFound { id: id(2) }));
        assert_eq!(library.writes().len(), writes);
    }

    #[test]
    fn restoring_what_is_not_in_the_bin_is_refused_and_writes_nothing() {
        let library = library_with(1);
        let writes = library.writes().len();
        assert_eq!(restore(&library, 1), Err(BinError::NotBinned { id: id(1) }));
        assert_eq!(library.writes().len(), writes);
    }

    #[test]
    fn a_binned_recording_is_restored_by_a_fact_and_a_purged_one_from_its_card() {
        let library = library_with(1);
        assert_eq!(
            decide_restore(&library, id(1)),
            Err(BinError::NotBinned { id: id(1) })
        );
        bin(&library, id(1)).unwrap();
        assert_eq!(
            decide_restore(&library, id(1)),
            Ok(RestoreDecision::WriteRestored)
        );

        // A purged recording names the recorder it came from, when its origin says.
        let library = library_with(2);
        let device = SourceDevice::new(Uuid::from_u128(9));
        library
            .write(
                Subject::Recording(id(2)),
                vec![RecordingOrigin {
                    device,
                    device_name: "DR-40X".into(),
                    profile: "dr-40x".into(),
                    continuation_missing: false,
                }
                .encode()
                .unwrap()],
            )
            .unwrap();
        purge(&library, 2);
        let writes = library.writes().len();
        assert_eq!(
            decide_restore(&library, id(2)),
            Ok(RestoreDecision::ReimportFromCard {
                device: Some(device),
                device_name: Some("DR-40X".into()),
            })
        );
        assert_eq!(library.writes().len(), writes, "a decision writes nothing");

        // Without an origin it says what it can.
        let library = library_with(3);
        purge(&library, 3);
        assert_eq!(
            decide_restore(&library, id(3)),
            Ok(RestoreDecision::ReimportFromCard {
                device: None,
                device_name: None,
            })
        );
    }

    #[test]
    fn restoring_a_purged_recording_is_the_refusal_that_needs_its_card_and_writes_nothing() {
        let library = library_with(1);
        purge(&library, 1);
        let writes = library.writes().len();
        assert_eq!(
            restore(&library, 1),
            Err(BinError::PurgedNeedsCard {
                id: id(1),
                device_name: None
            })
        );
        assert_eq!(library.writes().len(), writes);
        assert_eq!(state_in(&library, 1), RecordingState::Purged);
    }

    #[test]
    fn a_library_that_is_down_is_the_refusal_with_its_text() {
        let library = library_with(1);
        let down = BinError::Library {
            message: "the library is down".into(),
        };
        library.fail_reads(true);
        assert_eq!(bin(&library, id(1)), Err(down.clone()));
        assert_eq!(decide_restore(&library, id(1)), Err(down.clone()));
        library.fail_reads(false);
        library.fail_writes(true);
        assert_eq!(bin(&library, id(1)), Err(down));
        assert_eq!(library.writes().len(), 1, "nothing of the request landed");
    }

    #[test]
    fn an_old_library_that_cannot_list_the_binned_ones_fails_the_bin_before_any_write() {
        // Such a library lists every recording as active: a bin written on that list would hide
        // nothing. The binned list is asked first, so the request fails there.
        let library = library_with(1);
        library.fail_binned_reads(true);
        let writes = library.writes().len();
        assert_eq!(
            bin(&library, id(1)),
            Err(BinError::Library {
                message: "the library is down".into()
            })
        );
        assert_eq!(
            decide_restore(&library, id(1)),
            Err(BinError::Library {
                message: "the library is down".into()
            })
        );
        assert_eq!(library.writes().len(), writes, "nothing was written");
        assert_eq!(
            library.asks(),
            ["list_binned_recordings", "list_binned_recordings"],
            "the active list was never asked"
        );
    }

    fn bin_over(library: Arc<FakeLibrary>, slot: &Arc<JobSlot>) -> RecordingBin {
        RecordingBin::new(
            library,
            TakeLayout::new(std::env::temp_dir().join("mdma-usb-bin-test-unused")),
            Arc::clone(slot),
        )
    }

    #[test]
    fn the_answers_name_the_recording() {
        let library = Arc::new(library_with(1));
        let bin_writer = bin_over(library, &Arc::default());
        assert_eq!(
            bin_writer.restore(id(1)),
            answered(RecordingsResponse::BinRefused {
                error: BinError::NotBinned { id: id(1) }
            })
        );
        assert_eq!(
            bin_writer.bin(id(1)),
            RecordingsResponse::Binned { id: id(1) }
        );
        assert_eq!(
            bin_writer.restore(id(1)),
            answered(RecordingsResponse::Restored { id: id(1) })
        );
        assert_eq!(
            bin_writer.bin(id(9)),
            RecordingsResponse::BinRefused {
                error: BinError::NotFound { id: id(9) }
            }
        );
    }

    #[test]
    fn a_binned_restore_during_a_held_purge_is_refused_and_never_leaves_an_active_recording_without_audio(
    ) {
        let library = Arc::new(library_with(1));
        let slot = Arc::<JobSlot>::default();
        let bin_writer = bin_over(library.clone(), &slot);
        bin(&*library, id(1)).unwrap();
        let writes = library.writes().len();
        // The purge holds the bin lock (as `Purger::purge` does for as long as it runs).
        let purging = try_hold(&bin_writer.lock).unwrap();
        assert_eq!(
            bin_writer.restore(id(1)),
            answered(RecordingsResponse::BinRefused {
                error: BinError::JobRunning
            })
        );
        assert_eq!(library.writes().len(), writes, "nothing was written");
        assert_eq!(state_in(&library, 1), RecordingState::Binned);
        // Nor does a second purge run beside the first.
        assert_eq!(
            bin_writer.purge(id(1)),
            RecordingsResponse::BinRefused {
                error: BinError::JobRunning
            }
        );
        assert_eq!(library.writes().len(), writes);
        // The purge goes on to state Purged; a restore after it finds a purged recording, which
        // needs its card, and not a binned one it may state restored.
        purge(&library, 1);
        drop(purging);
        assert_eq!(
            bin_writer.restore(id(1)),
            RestoreOutcome::FromCard {
                device: None,
                device_name: None
            }
        );
        assert_eq!(state_in(&library, 1), RecordingState::Purged);
        assert!(
            try_hold(&bin_writer.lock).is_some(),
            "the restore freed the lock"
        );
    }

    #[test]
    fn a_binned_restore_runs_beside_an_import_or_a_render() {
        use crate::exclusion::Job;
        for job in [Job::Import, Job::Render] {
            let library = Arc::new(library_with(1));
            let slot = Arc::<JobSlot>::default();
            let bin_writer = bin_over(library.clone(), &slot);
            bin(&*library, id(1)).unwrap();
            let _job = slot.claim(job).unwrap();
            assert_eq!(
                bin_writer.restore(id(1)),
                answered(RecordingsResponse::Restored { id: id(1) })
            );
            assert_eq!(state_in(&library, 1), RecordingState::Active);
            assert_eq!(slot.running(), Some(job), "the job still holds the slot");
        }
    }

    #[test]
    fn a_purge_through_the_bin_is_the_purgers_answer() {
        let library = Arc::new(library_with(1));
        let bin_writer = bin_over(library.clone(), &Arc::default());
        assert_eq!(
            bin_writer.purge(id(1)),
            RecordingsResponse::BinRefused {
                error: BinError::NotBinned { id: id(1) }
            }
        );
        bin(&*library, id(1)).unwrap();
        assert!(matches!(
            bin_writer.purge(id(1)),
            RecordingsResponse::Purged { .. }
        ));
        assert!(matches!(
            bin_writer.empty(),
            RecordingsResponse::BinEmptied { .. }
        ));
    }
}

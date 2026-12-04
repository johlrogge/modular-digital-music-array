//! Moving a recording to the bin, and bringing it back (ADR-039 §11, slice D2).
//!
//! The bin is facts, not file location: `Bin` writes one `library.lifecycle` fact (`Binned`) and
//! a restore of a binned recording another (`Restored`), each as the user's source, like
//! `SetMetadata`'s edits. No byte is touched, so neither waits for a running job. The fold that
//! reads the state back is `library_projection::recordings`; nothing here folds a fact.
//!
//! A restore is a *decision* first ([`RestoreDecision`]), which the caller carries out: a binned
//! recording is restored by a fact, a purged one needs its audio back from the card (an import
//! job, which the caller's job slot guards, slice D3).

use crate::import::library::{LibraryError, RecordingsLibrary};
use library_ipc_protocol::{RecordingInfo, RecordingState};
use music_facts::{Lifecycle, Subject};
use music_primitives::RecordingId;
use recordings_facts::SourceDevice;
use recordings_protocol::{BinError, RecordingsResponse};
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

/// Answers `Bin` and the facts of `Restore`. Not part of the import supervisor: it touches no
/// import, and runs while one does.
pub struct RecordingBin {
    library: Arc<dyn RecordingsLibrary>,
}

impl RecordingBin {
    pub fn new(library: Arc<dyn RecordingsLibrary>) -> Self {
        Self { library }
    }

    /// The answer to a `Bin` of `id`.
    pub fn bin(&self, id: RecordingId) -> RecordingsResponse {
        match bin(&*self.library, id) {
            Ok(()) => RecordingsResponse::Binned { id },
            Err(error) => RecordingsResponse::BinRefused { error },
        }
    }

    /// What a `Restore` of `id` comes to: nothing is written.
    pub fn decide_restore(&self, id: RecordingId) -> Result<RestoreDecision, BinError> {
        decide_restore(&*self.library, id)
    }

    /// State `Restored` about `id`, and say so: the carrying out of
    /// [`RestoreDecision::WriteRestored`].
    pub fn write_restored(&self, id: RecordingId) -> RecordingsResponse {
        match state(&*self.library, id, Lifecycle::Restored) {
            Ok(()) => RecordingsResponse::Restored { id },
            Err(error) => RecordingsResponse::BinRefused { error },
        }
    }
}

fn library_error(e: LibraryError) -> BinError {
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
    if found.state == RecordingState::Unknown {
        return Err(BinError::Library {
            message: format!("the recording {id} is in a state this node does not know"),
        });
    }
    Ok(found)
}

/// State `lifecycle` about the recording `id`, as the user's edit.
fn state(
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

    #[test]
    fn the_answers_name_the_recording() {
        let bin_writer = RecordingBin::new(Arc::new(library_with(1)));
        assert_eq!(
            bin_writer.bin(id(1)),
            RecordingsResponse::Binned { id: id(1) }
        );
        assert_eq!(
            bin_writer.write_restored(id(1)),
            RecordingsResponse::Restored { id: id(1) }
        );
        assert_eq!(
            bin_writer.decide_restore(id(1)),
            Err(BinError::NotBinned { id: id(1) })
        );
        assert_eq!(
            bin_writer.bin(id(9)),
            RecordingsResponse::BinRefused {
                error: BinError::NotFound { id: id(9) }
            }
        );
    }
}

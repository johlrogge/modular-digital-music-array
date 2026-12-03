//! The recordings half of the USB source's protocol (ADR-039 §8, slice 3b.3c): starting an import
//! of a recorder's card, watching it and stopping it.
//!
//! The import runs on the node for hours, so a request only starts it and every later request
//! asks how it is going. [`RecordingsRequest`] and [`RecordingsResponse`] are tagged `op`, like
//! the devices requests: the envelope they travel in (`SourceRequest::Recordings`) is already
//! tagged `type`.

use chrono::{DateTime, Utc};
use music_primitives::{CanonicalHash, RecordingId};
pub use recordings_facts::{RecordingMetadata, StoredAs, TakeName};
use serde::{Deserialize, Serialize};
use storage_primitives::ByteSize;
use thiserror::Error;
pub use usb_protocol::{DeviceId, DeviceRef};

/// A take goes over the wire as its file name (`260302_0090.wav`), like every other take
/// reference of this protocol, and is read with or without `.wav`.
mod take_name_text {
    use super::TakeName;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(take: &TakeName, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(take)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<TakeName, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// [`take_name_text`] for a take that may be absent (`null`, or left out).
mod optional_take_name_text {
    use super::TakeName;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        take: &Option<TakeName>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match take {
            Some(take) => serializer.collect_str(take),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<TakeName>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| text.parse().map_err(serde::de::Error::custom))
            .transpose()
    }
}

/// Requests about importing recordings (`SourceRequest::Recordings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum RecordingsRequest {
    /// Start importing the takes of a recorder's card that the library does not hold yet. Without
    /// a `device` the one attached, registered recorder card is imported. Answered at once with
    /// `RecordingsResponse::ImportStatus` (the import then running), or an `Error`.
    StartImport {
        #[serde(default)]
        device: Option<DeviceRef>,
    },
    /// Start importing one recording of a recorder's card: the whole chain of files that has the
    /// take `take` among its parts, and nothing else on the card. A request of its own, not a
    /// field of `StartImport`: a node that does not know it refuses it (an unknown `op`) instead
    /// of dropping the field and importing the whole card. Answered as `StartImport` is; a take
    /// the card does not have ends the import with `ImportError::TakeNotOnCard`.
    StartImportRecording {
        #[serde(default)]
        device: Option<DeviceRef>,
        #[serde(with = "take_name_text")]
        take: TakeName,
    },
    /// How the current or last import is going. Answer with `RecordingsResponse::ImportStatus`.
    GetImportStatus,
    /// Ask a running import to stop. The request takes effect between buffers while a take is
    /// being copied (the copy is then dropped) and between takes; an encode in progress (flac,
    /// possibly minutes) finishes first, and its take is stored. Killing the encoder is a later
    /// improvement. Answer with `RecordingsResponse::ImportStatus`, which is still `Running`
    /// until the import has seen the request.
    StopImport,
    /// State what a recording is called and described as: the fields given are written as one
    /// batch of latest-wins facts, the ones left out stay as they are. Answered with
    /// `RecordingsResponse::MetadataSet` or `MetadataRefused`. A node that predates it cannot
    /// parse the request and refuses it as unsupported, so it is never misread as another.
    SetMetadata {
        id: RecordingId,
        fields: RecordingMetadata,
    },
}

/// Answers to a [`RecordingsRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
// A response is built and read once per request: the status's size costs nothing worth boxing.
#[allow(clippy::large_enum_variant)]
pub enum RecordingsResponse {
    ImportStatus {
        status: ImportStatus,
    },
    Error {
        error: ImportError,
    },
    /// The facts of a `SetMetadata` were written.
    MetadataSet {
        id: RecordingId,
    },
    /// A `SetMetadata` that was not written.
    MetadataRefused {
        error: MetadataError,
    },
}

/// Why a `SetMetadata` was not written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum MetadataError {
    #[error("no recording has the id {id}")]
    RecordingNotFound { id: RecordingId },
    #[error("nothing to set: give at least one field")]
    NothingToSet,
    /// The cover's hash names no image the node holds: it was never uploaded, or is gone.
    #[error("the node holds no cover image {hash}; upload it first")]
    CoverNotFound { hash: CanonicalHash },
    #[error("the library refused or could not be reached: {message}")]
    Library { message: String },
}

/// Where an import is. The last one stays until the next starts, so a client that looks later
/// still learns how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ImportStatus {
    /// No import has run since the service started.
    Idle,
    Running(ImportProgress),
    Finished(ImportSummary),
    /// Stopped by request, with what was done by then.
    Stopped(ImportProgress),
    /// Ended by an error. Whatever was imported before it stays imported; a new import resumes.
    Failed {
        error: ImportError,
        progress: Option<ImportProgress>,
    },
}

impl ImportStatus {
    /// Whether an import is running.
    pub fn is_running(&self) -> bool {
        matches!(self, ImportStatus::Running(_))
    }

    /// The take that named the one recording the import is of, if it was not of the whole card.
    pub fn selection(&self) -> Option<&TakeName> {
        match self {
            ImportStatus::Idle => None,
            ImportStatus::Running(progress) | ImportStatus::Stopped(progress) => {
                progress.selection.as_ref()
            }
            ImportStatus::Finished(summary) => summary.selection.as_ref(),
            ImportStatus::Failed { progress, .. } => progress
                .as_ref()
                .and_then(|progress| progress.selection.as_ref()),
        }
    }
}

/// How far a running import has come.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProgress {
    pub device: DeviceId,
    pub device_name: String,
    /// Takes the import copies, in all.
    pub takes_new: usize,
    /// Takes of the card the library holds already.
    pub takes_known: usize,
    /// Takes copied and stored so far, or found to be stored already under another name.
    pub takes_done: usize,
    /// The bytes of the takes to copy, in all.
    pub bytes_total: ByteSize,
    /// The bytes of those copied so far.
    pub bytes_done: ByteSize,
    /// The take being copied, or copied and waiting to be taken by the finishing stage.
    pub current: Option<CurrentTake>,
    /// The take being finished (encoded and stored) while the next is copied: `Encoding` or
    /// `Storing` (`Verifying` is not reported, see ADR-039 3b.3c item 8). Absent from a node that
    /// does not report it.
    #[serde(default)]
    pub finishing: Option<CurrentTake>,
    /// The takes that could not be imported; their recordings stop there for this run.
    pub failed: Vec<TakeFailure>,
    pub started_at: DateTime<Utc>,
    /// The take that was completed last, set each time `takes_done` grows. Absent before the
    /// first take is done, and from a node that does not report it.
    #[serde(default)]
    pub last_done: Option<DoneTake>,
    /// The take that named the one recording this import is of; none for the whole card. Absent
    /// from a node that does not report it, and then read as the whole card.
    #[serde(default, with = "optional_take_name_text")]
    pub selection: Option<TakeName>,
}

/// A take that was imported: what it became and what it cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoneTake {
    /// The file name on the card.
    pub name: String,
    /// How it is held: a FLAC, or the WAV as it was.
    pub stored: StoredAs,
    /// The bytes copied from the card.
    pub bytes: ByteSize,
    /// How long the take took from copying to its facts written, in whole seconds.
    pub seconds: u64,
    /// How long the take was being finished (encoded, checked and stored), from the end of the
    /// wait for it to its facts written, in whole seconds. Waiting is not counted.
    #[serde(default)]
    pub finish_seconds: Option<u64>,
    /// The budget its encode ran with. Also set for a WAV kept as it is after its FLAC failed the
    /// checks (the encode ran); `None` for a take that was never encoded.
    #[serde(default)]
    pub budget: Option<Budget>,
}

/// How much of the machine an encode was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Budget {
    /// Every core but one: the node was idle.
    Full,
    /// One core: music was playing, or the player could not be asked.
    Quiet,
}

/// A take being worked on, and what is being done to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentTake {
    /// 1-based position among the takes to copy.
    pub number: usize,
    /// The file name on the card.
    pub name: String,
    pub phase: Phase,
    /// The length of the card file, for the take's ETA.
    #[serde(default)]
    pub bytes: Option<ByteSize>,
}

/// What is being done to the current take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    Copying {
        done: ByteSize,
        total: ByteSize,
    },
    /// Encoding to FLAC.
    Encoding,
    /// Proving the FLAC rebuilds the WAV exactly.
    Verifying,
    /// Writing the take and its recording to the library.
    Storing,
}

/// A take that was not imported, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeFailure {
    pub name: String,
    pub cause: String,
}

/// A chain of takes whose parts belong to several recordings: the takes are imported and no
/// recording is touched, for a person to resolve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainConflict {
    /// The file name of the chain's first part.
    pub first_part: String,
    pub recordings: Vec<RecordingId>,
}

/// How an import ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub device: DeviceId,
    pub device_name: String,
    /// Takes copied and stored (or found stored already, from another name or card).
    pub takes_done: usize,
    /// Takes of the card that were there already.
    pub takes_known: usize,
    pub bytes_done: ByteSize,
    pub failed: Vec<TakeFailure>,
    pub conflicts: Vec<ChainConflict>,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    /// The take that was completed last (as in [`ImportProgress::last_done`]), so that a client
    /// that saw the import go from running to finished still learns of its final take.
    #[serde(default)]
    pub last_done: Option<DoneTake>,
    /// As [`ImportProgress::selection`].
    #[serde(default, with = "optional_take_name_text")]
    pub selection: Option<TakeName>,
}

/// Why an import did not start or did not end well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum ImportError {
    #[error("no recorder's card is attached")]
    NoRecorderAttached,
    #[error(
        "several recorders' cards are attached ({}); name one with --device",
        .devices.join(", ")
    )]
    SeveralRecordersAttached { devices: Vec<String> },
    #[error("{device} is not an attached, registered recorder's card; register it first (mdma usb register)")]
    NotRegistered { device: String },
    #[error("an import is already running")]
    AlreadyRunning,
    #[error("no take named {take} on the card; name the file of any part of the recording")]
    TakeNotOnCard {
        #[serde(with = "take_name_text")]
        take: TakeName,
    },
    #[error("not enough space for this import: it needs {need} and {free} is free")]
    NotEnoughSpace { need: ByteSize, free: ByteSize },
    #[error("the card was taken out")]
    CardRemoved,
    #[error("another card was put in the reader")]
    MediumChanged,
    #[error("the card does not carry the marker it was registered with")]
    MarkerMismatch,
    #[error("cannot read {name} from the card: {cause}")]
    ReadFailed { name: String, cause: String },
    #[error("the copy of {name} does not match what was read from the staging area")]
    CopyMismatch { name: String },
    #[error("the library refused or could not be reached: {message}")]
    Library { message: String },
    #[error("{message}")]
    Environment { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn device() -> DeviceId {
        "5b1ce000-0000-4000-8000-000020261201".parse().unwrap()
    }

    fn progress() -> ImportProgress {
        ImportProgress {
            device: device(),
            device_name: "DR-40X".into(),
            takes_new: 25,
            takes_known: 116,
            takes_done: 2,
            bytes_total: ByteSize::new(52_100_000_000),
            bytes_done: ByteSize::new(4_000_000_000),
            current: Some(CurrentTake {
                number: 3,
                name: "260314_0099.wav".into(),
                phase: Phase::Copying {
                    done: ByteSize::new(812_000_000),
                    total: ByteSize::new(2_100_000_000),
                },
                bytes: Some(ByteSize::new(2_100_000_000)),
            }),
            finishing: Some(CurrentTake {
                number: 2,
                name: "260314_0098.wav".into(),
                phase: Phase::Encoding,
                bytes: Some(ByteSize::new(2_000_000_000)),
            }),
            failed: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            last_done: Some(DoneTake {
                name: "260302_0090.wav".into(),
                stored: StoredAs::Flac,
                bytes: ByteSize::new(2_100_000_000),
                seconds: 331,
                finish_seconds: Some(168),
                budget: Some(Budget::Quiet),
            }),
            selection: None,
        }
    }

    fn round_trip<T>(value: &T)
    where
        T: Serialize + for<'a> Deserialize<'a> + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(value).unwrap();
        assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), value, "{json}");
    }

    #[test]
    fn requests_are_tagged_op_and_a_device_is_optional() {
        let start = RecordingsRequest::StartImport {
            device: Some("DR-40X".parse().unwrap()),
        };
        assert_eq!(
            serde_json::to_value(&start).unwrap(),
            json!({"op": "StartImport", "device": "DR-40X"})
        );
        assert_eq!(
            serde_json::to_value(RecordingsRequest::GetImportStatus).unwrap(),
            json!({"op": "GetImportStatus"})
        );
        // A client that leaves the device out gets the single attached card.
        assert_eq!(
            serde_json::from_value::<RecordingsRequest>(json!({"op": "StartImport"})).unwrap(),
            RecordingsRequest::StartImport { device: None }
        );
        round_trip(&start);
        round_trip(&RecordingsRequest::StopImport);
    }

    fn the_metadata() -> RecordingMetadata {
        RecordingMetadata {
            title: Some("Friday night".parse().unwrap()),
            date: Some("2026-03-14".parse().unwrap()),
            ..RecordingMetadata::default()
        }
    }

    fn take_name(text: &str) -> TakeName {
        text.parse().unwrap()
    }

    #[test]
    fn importing_one_recording_is_a_request_of_its_own_that_names_the_take() {
        let one = RecordingsRequest::StartImportRecording {
            device: Some("DR-40X".parse().unwrap()),
            take: take_name("260302_0090"),
        };
        // The take is its file name, as every take reference of the protocol is.
        let json = serde_json::to_value(&one).unwrap();
        assert_eq!(
            json,
            json!({"op": "StartImportRecording", "device": "DR-40X", "take": "260302_0090.wav"})
        );
        // Read with or without the extension.
        assert_eq!(
            serde_json::from_value::<RecordingsRequest>(
                json!({"op": "StartImportRecording", "take": "260302_0090"})
            )
            .unwrap(),
            RecordingsRequest::StartImportRecording {
                device: None,
                take: take_name("260302_0090.wav"),
            }
        );
        round_trip(&one);
        round_trip(&RecordingsRequest::StartImportRecording {
            device: None,
            take: take_name("260302_0090.wav"),
        });
        // The take is what the request is about: without it there is nothing to import.
        assert!(serde_json::from_value::<RecordingsRequest>(
            json!({"op": "StartImportRecording", "device": "DR-40X"})
        )
        .is_err());
        // A name that is not a take's is refused when it is read, not on the card.
        let mut bad = json.clone();
        for text in [
            json!("nope"),
            json!(90),
            json!({"sequence": 90, "date": "2026-03-02"}),
        ] {
            bad["take"] = text;
            assert!(
                serde_json::from_value::<RecordingsRequest>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn set_metadata_carries_the_id_and_only_the_fields_given() {
        let id = RecordingId::new(uuid_from(7));
        let request = RecordingsRequest::SetMetadata {
            id,
            fields: the_metadata(),
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({
                "op": "SetMetadata",
                "id": id,
                "fields": {"title": "Friday night", "date": "2026-03-14"}
            })
        );
        round_trip(&request);
        for response in [
            RecordingsResponse::MetadataSet { id },
            RecordingsResponse::MetadataRefused {
                error: MetadataError::RecordingNotFound { id },
            },
            RecordingsResponse::MetadataRefused {
                error: MetadataError::NothingToSet,
            },
            RecordingsResponse::MetadataRefused {
                error: MetadataError::CoverNotFound {
                    hash: CanonicalHash::from_sha256([0xcd; 32]),
                },
            },
            RecordingsResponse::MetadataRefused {
                error: MetadataError::Library {
                    message: "timed out".into(),
                },
            },
        ] {
            round_trip(&response);
        }
        assert_eq!(
            serde_json::to_value(RecordingsResponse::MetadataRefused {
                error: MetadataError::NothingToSet
            })
            .unwrap(),
            json!({"op": "MetadataRefused", "error": {"error": "nothing_to_set"}})
        );
        assert_eq!(
            MetadataError::NothingToSet.to_string(),
            "nothing to set: give at least one field"
        );
        assert_eq!(
            MetadataError::RecordingNotFound { id }.to_string(),
            format!("no recording has the id {id}")
        );
    }

    #[test]
    fn the_selection_of_a_status_is_a_file_name_and_is_absent_from_an_older_node() {
        let mut selected = progress();
        selected.selection = Some(take_name("260302_0090"));
        let json = serde_json::to_value(&selected).unwrap();
        assert_eq!(json["selection"], json!("260302_0090.wav"));
        round_trip(&selected);
        assert_eq!(
            serde_json::to_value(progress()).unwrap()["selection"],
            json!(null)
        );
        // A node from before the field says nothing of it: the whole card.
        let mut old = json;
        old.as_object_mut().unwrap().remove("selection");
        let read: ImportProgress = serde_json::from_value(old).unwrap();
        assert_eq!(read.selection, None);
        for (status, expected) in [
            (ImportStatus::Idle, None),
            (ImportStatus::Running(selected.clone()), Some("260302_0090")),
            (ImportStatus::Stopped(selected.clone()), Some("260302_0090")),
            (ImportStatus::Running(progress()), None),
            (
                ImportStatus::Failed {
                    error: ImportError::CardRemoved,
                    progress: Some(selected.clone()),
                },
                Some("260302_0090"),
            ),
            (
                ImportStatus::Failed {
                    error: ImportError::CardRemoved,
                    progress: None,
                },
                None,
            ),
        ] {
            assert_eq!(status.selection().copied(), expected.map(take_name));
        }
    }

    /// The requests of the last released node, from before `StartImportRecording` and
    /// `SetMetadata`, as that node's serde reads them.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "op")]
    #[allow(dead_code)]
    enum OlderRecordingsRequest {
        StartImport {
            #[serde(default)]
            device: Option<DeviceRef>,
        },
        GetImportStatus,
        StopImport,
    }

    #[test]
    fn a_set_metadata_with_a_field_that_does_not_fit_is_refused_at_the_wire() {
        let id = RecordingId::new(uuid_from(7));
        for fields in [
            json!({"title": ""}),
            json!({"date": "14/03/2026"}),
            json!({"cover": "sha256:9fb4105e"}),
        ] {
            let request = json!({"op": "SetMetadata", "id": id, "fields": fields});
            assert!(serde_json::from_value::<RecordingsRequest>(request).is_err());
        }
    }

    #[test]
    fn an_older_node_refuses_the_new_requests_and_never_misreads_them() {
        let set = serde_json::to_value(RecordingsRequest::SetMetadata {
            id: RecordingId::new(uuid_from(7)),
            fields: the_metadata(),
        })
        .unwrap();
        let error = serde_json::from_value::<OlderRecordingsRequest>(set).unwrap_err();
        assert!(
            error.to_string().contains("unknown variant `SetMetadata`"),
            "{error}"
        );

        let one = serde_json::to_value(RecordingsRequest::StartImportRecording {
            device: Some("DR-40X".parse().unwrap()),
            take: take_name("260302_0090"),
        })
        .unwrap();
        let error = serde_json::from_value::<OlderRecordingsRequest>(one).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unknown variant `StartImportRecording`"),
            "{error}"
        );
        // What it does read is unchanged, so the model is the node's.
        for old in [
            json!({"op": "StartImport"}),
            json!({"op": "GetImportStatus"}),
            json!({"op": "StopImport"}),
        ] {
            serde_json::from_value::<OlderRecordingsRequest>(old.clone()).unwrap();
            serde_json::from_value::<RecordingsRequest>(old).unwrap();
        }
    }

    #[test]
    fn every_status_round_trips_with_its_state_tag() {
        let summary = ImportSummary {
            device: device(),
            device_name: "DR-40X".into(),
            takes_done: 25,
            takes_known: 116,
            bytes_done: ByteSize::new(52_100_000_000),
            failed: vec![TakeFailure {
                name: "260314_0100.wav".into(),
                cause: "cannot read it".into(),
            }],
            conflicts: vec![ChainConflict {
                first_part: "260314_0099.wav".into(),
                recordings: vec![
                    RecordingId::new(uuid_from(1)),
                    RecordingId::new(uuid_from(2)),
                ],
            }],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            finished_at: "2026-12-02T12:00:00Z".parse().unwrap(),
            last_done: None,
            selection: Some(take_name("260314_0099")),
        };
        assert_eq!(
            serde_json::to_value(&summary).unwrap()["selection"],
            json!("260314_0099.wav")
        );
        assert_eq!(
            ImportStatus::Finished(summary.clone()).selection().copied(),
            Some(take_name("260314_0099"))
        );
        for status in [
            ImportStatus::Idle,
            ImportStatus::Running(progress()),
            ImportStatus::Finished(summary),
            ImportStatus::Stopped(progress()),
            ImportStatus::Failed {
                error: ImportError::CardRemoved,
                progress: Some(progress()),
            },
        ] {
            round_trip(&status);
            round_trip(&RecordingsResponse::ImportStatus { status });
        }
        assert_eq!(
            serde_json::to_value(ImportStatus::Idle).unwrap(),
            json!({"state": "idle"})
        );
        assert_eq!(
            serde_json::to_value(ImportStatus::Running(progress())).unwrap()["state"],
            json!("running")
        );
        assert!(ImportStatus::Running(progress()).is_running());
        assert!(!ImportStatus::Idle.is_running());
    }

    #[test]
    fn the_last_done_take_round_trips_and_a_status_without_it_still_reads() {
        let with = progress();
        let json = serde_json::to_value(&with).unwrap();
        assert_eq!(
            json["last_done"],
            json!({
                "name": "260302_0090.wav",
                "stored": "flac",
                "bytes": serde_json::to_value(ByteSize::new(2_100_000_000)).unwrap(),
                "seconds": 331,
                "finish_seconds": 168,
                "budget": "quiet"
            })
        );
        round_trip(&with);

        // Absent: from a node that does not report it, and before the first take is done.
        let mut without = progress();
        without.last_done = None;
        round_trip(&without);
        let mut old = serde_json::to_value(&with).unwrap();
        old.as_object_mut().unwrap().remove("last_done");
        let read: ImportProgress = serde_json::from_value(old).unwrap();
        assert_eq!(read, without);

        let wav = DoneTake {
            name: "260302_0091.wav".into(),
            stored: StoredAs::Wav,
            bytes: ByteSize::new(1),
            seconds: 0,
            finish_seconds: None,
            budget: None,
        };
        round_trip(&wav);
    }

    #[test]
    fn the_second_slot_and_the_finish_figures_round_trip() {
        let with = progress();
        round_trip(&with);
        let json = serde_json::to_value(&with).unwrap();
        assert_eq!(json["finishing"]["phase"]["phase"], json!("encoding"));
        assert_eq!(
            json["finishing"]["bytes"],
            serde_json::to_value(ByteSize::new(2_000_000_000)).unwrap()
        );
        assert_eq!(json["last_done"]["budget"], json!("quiet"));
        assert_eq!(
            serde_json::to_value(Budget::Full).unwrap(),
            json!("full"),
            "the budget is a snake_case word"
        );
    }

    #[test]
    fn a_0_48_0_status_without_the_new_fields_still_reads() {
        let size = |n: u64| serde_json::to_value(ByteSize::new(n)).unwrap();
        let old = json!({
            "device": device(),
            "device_name": "DR-40X",
            "takes_new": 25,
            "takes_known": 116,
            "takes_done": 2,
            "bytes_total": size(52_100_000_000),
            "bytes_done": size(4_000_000_000),
            "current": {
                "number": 3,
                "name": "260314_0099.wav",
                "phase": {
                    "phase": "copying",
                    "done": size(812_000_000),
                    "total": size(2_100_000_000)
                }
            },
            "failed": [],
            "started_at": "2026-12-02T10:00:00Z",
            "last_done": {
                "name": "260302_0090.wav",
                "stored": "flac",
                "bytes": size(2_100_000_000),
                "seconds": 331
            }
        });
        let read: ImportProgress = serde_json::from_value(old).unwrap();
        assert_eq!(read.finishing, None);
        assert_eq!(read.current.unwrap().bytes, None);
        let done = read.last_done.unwrap();
        assert_eq!((done.finish_seconds, done.budget), (None, None));
        assert_eq!(done.seconds, 331);
    }

    #[test]
    fn a_summary_carries_the_last_done_take_and_reads_without_it() {
        let summary = ImportSummary {
            device: device(),
            device_name: "DR-40X".into(),
            takes_done: 25,
            takes_known: 0,
            bytes_done: ByteSize::new(1),
            failed: vec![],
            conflicts: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            finished_at: "2026-12-02T12:00:00Z".parse().unwrap(),
            last_done: progress().last_done,
            selection: None,
        };
        round_trip(&summary);
        let mut json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["last_done"]["name"], json!("260302_0090.wav"));
        json.as_object_mut().unwrap().remove("last_done");
        let read: ImportSummary = serde_json::from_value(json).unwrap();
        assert_eq!(read.last_done, None);
    }

    fn uuid_from(n: u128) -> uuid::Uuid {
        uuid::Uuid::from_u128(n)
    }

    #[test]
    fn every_error_round_trips_and_says_what_to_do() {
        let errors = [
            ImportError::NoRecorderAttached,
            ImportError::SeveralRecordersAttached {
                devices: vec!["sda1".into(), "sdb1".into()],
            },
            ImportError::NotRegistered {
                device: "sda1".into(),
            },
            ImportError::AlreadyRunning,
            ImportError::TakeNotOnCard {
                take: take_name("260302_0090"),
            },
            ImportError::NotEnoughSpace {
                need: ByteSize::new(60_000_000_000),
                free: ByteSize::new(10_000_000_000),
            },
            ImportError::CardRemoved,
            ImportError::MediumChanged,
            ImportError::MarkerMismatch,
            ImportError::ReadFailed {
                name: "260314_0099.wav".into(),
                cause: "I/O error".into(),
            },
            ImportError::CopyMismatch {
                name: "260314_0099.wav".into(),
            },
            ImportError::Library {
                message: "timed out".into(),
            },
            ImportError::Environment {
                message: "flac is not installed".into(),
            },
        ];
        for error in &errors {
            round_trip(error);
            round_trip(&RecordingsResponse::Error {
                error: error.clone(),
            });
        }
        assert_eq!(
            errors[1].to_string(),
            "several recorders' cards are attached (sda1, sdb1); name one with --device"
        );
        assert_eq!(
            serde_json::to_value(&errors[4]).unwrap(),
            json!({"error": "take_not_on_card", "take": "260302_0090.wav"})
        );
        assert_eq!(
            errors[4].to_string(),
            "no take named 260302_0090.wav on the card; name the file of any part of the recording"
        );
        assert_eq!(
            errors[5].to_string(),
            "not enough space for this import: it needs 60.0 GB and 10.0 GB is free"
        );
        assert_eq!(errors[3].to_string(), "an import is already running");
    }
}

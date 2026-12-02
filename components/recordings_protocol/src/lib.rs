//! The recordings half of the USB source's protocol (ADR-039 §8, slice 3b.3c): starting an import
//! of a recorder's card, watching it and stopping it.
//!
//! The import runs on the node for hours, so a request only starts it and every later request
//! asks how it is going. [`RecordingsRequest`] and [`RecordingsResponse`] are tagged `op`, like
//! the devices requests: the envelope they travel in (`SourceRequest::Recordings`) is already
//! tagged `type`.

use chrono::{DateTime, Utc};
use music_primitives::RecordingId;
use serde::{Deserialize, Serialize};
use storage_primitives::ByteSize;
use thiserror::Error;
pub use usb_protocol::{DeviceId, DeviceRef};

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
    /// How the current or last import is going. Answer with `RecordingsResponse::ImportStatus`.
    GetImportStatus,
    /// Ask a running import to stop. The request takes effect between buffers while a take is
    /// being copied (the copy is then dropped) and between takes; an encode in progress (flac,
    /// possibly minutes) finishes first, and its take is stored. Killing the encoder is a later
    /// improvement. Answer with `RecordingsResponse::ImportStatus`, which is still `Running`
    /// until the import has seen the request.
    StopImport,
}

/// Answers to a [`RecordingsRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum RecordingsResponse {
    ImportStatus { status: ImportStatus },
    Error { error: ImportError },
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
    /// The take being worked on.
    pub current: Option<CurrentTake>,
    /// The takes that could not be imported; their recordings stop there for this run.
    pub failed: Vec<TakeFailure>,
    pub started_at: DateTime<Utc>,
}

/// The take being worked on, and what is being done to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentTake {
    /// 1-based position among the takes to copy.
    pub number: usize,
    /// The file name on the card.
    pub name: String,
    pub phase: Phase,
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
            }),
            failed: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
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
        };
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
            errors[4].to_string(),
            "not enough space for this import: it needs 60.0 GB and 10.0 GB is free"
        );
        assert_eq!(errors[3].to_string(), "an import is already running");
    }
}

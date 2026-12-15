//! The music import of a drive (ADR-048): `Plan` reads the drive and says what an import would do,
//! `Start` carries the plan out. Both run on the node as a job, so a request only starts one and
//! the progress is read with `Status`.
//!
//! Tagged `op`, like [`DevicesRequest`](crate::DevicesRequest): the envelope the requests travel in
//! is already tagged `type`.

use crate::rekordbox::{PlanKind, PlanRows, PlanSection, RekordboxPlanSummary};
use crate::{DeviceRef, DevicesError};
use rekordbox_import_report::{PlaylistId, Selection};
use removable_media::KernelName;
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

/// The most skipped files a plan lists by name (the summary counts all of them): a drive of
/// thousands of unreadable files must not make an answer too big for the socket.
pub const MAX_LISTED: usize = 200;

/// Which plan a `Start` is for: the node's number for the plan it made, so that a plan the person
/// read is the plan that runs, never a newer one made in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlanId(u64);

impl PlanId {
    pub fn new(id: u64) -> Self {
        Self(id)
    }
}

impl fmt::Display for PlanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Requests about importing the music of a drive. Needs `Capability::Import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum ImportRequest {
    /// Mount the drive read-only, walk it, hash every audio file, ask the library what it has
    /// and make the plan: nothing is copied. Answered at once with the job's status
    /// (`Mounting`); the plan is in the status when the phase is `Planned`. `device` is a
    /// partition, or a disk with several (the largest data partition is chosen and the status
    /// says so).
    Plan { device: DeviceRef },
    /// Carry out the plan `plan_id` made for `device`: copy what is new, check each copy against
    /// the hash of the plan and ingest it. Answered at once with the job's status (`Copying`).
    Start { device: DeviceRef, plan_id: PlanId },
    /// Plan the import of a rekordbox stick (ADR-057): mount read-only, read the pdb, hash and
    /// match, and make the plan; nothing is copied or written. Answered at once with the job's
    /// status (`Mounting`, `kind` rekordbox); the plan's summary is in the status when the phase
    /// is `Planned`, its rows are read with `PlanPage`. Nothing is planned on plug-in; this is
    /// asked. A request of its own, so that a node from before it refuses it (as an unknown op)
    /// instead of planning a music import.
    PlanRekordbox { device: DeviceRef },
    /// Carry out the rekordbox plan `plan_id` made for `device` for `selection`, which is
    /// required: a client that has not asked what to import does not import. Answered at once
    /// with the job's status. `Stale` or `NoPlan` as for `Start`; a selection that names a
    /// playlist the plan lacks is `UnknownPlaylist`; a music plan is `NotRekordbox`.
    StartRekordbox {
        device: DeviceRef,
        plan_id: PlanId,
        selection: Selection,
    },
    /// One page of a part of the rekordbox plan `plan_id`, from row `offset`, at most `limit`
    /// rows (clamped to [`MAX_PAGE`](crate::MAX_PAGE)); see [`Page`](crate::Page). Answered with `ImportResponse::Page`, or
    /// `NoPlan`, `Stale`, `NotRekordbox` or `UnknownPlaylist`.
    PlanPage {
        plan_id: PlanId,
        section: PlanSection,
        offset: usize,
        limit: usize,
    },
    /// Stop what runs, or throw a plan away. Nothing half-copied stays. Answered with the status.
    Cancel,
    /// How it goes: the status of the running or the last job, if there is one.
    Status,
    /// The person has seen how job `job` ended: its status is marked `acknowledged`, so that a
    /// client stops asking for attention. Memory only, never the drive. Refused as `Stale` when
    /// `job` is not the last job or it is not over yet. Answered with the status.
    Dismiss { job: u64 },
}

/// How far an import has come. `Planned` is the one phase where nothing runs: the plan waits to
/// be started (or cancelled).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportPhase {
    Mounting,
    Scanning,
    Hashing,
    Planned,
    Copying,
    Done,
    Cancelled,
    Failed,
}

impl ImportPhase {
    /// A job is working.
    pub fn is_running(self) -> bool {
        matches!(
            self,
            ImportPhase::Mounting
                | ImportPhase::Scanning
                | ImportPhase::Hashing
                | ImportPhase::Copying
        )
    }

    /// Nothing more will happen: it is over (a plan that waits is not).
    pub fn is_over(self) -> bool {
        matches!(
            self,
            ImportPhase::Done | ImportPhase::Cancelled | ImportPhase::Failed
        )
    }
}

impl fmt::Display for ImportPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ImportPhase::Mounting => "mounting",
            ImportPhase::Scanning => "scanning",
            ImportPhase::Hashing => "hashing",
            ImportPhase::Planned => "planned",
            ImportPhase::Copying => "copying",
            ImportPhase::Done => "done",
            ImportPhase::Cancelled => "cancelled",
            ImportPhase::Failed => "failed",
        })
    }
}

/// How many files, and how many bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub files: usize,
    pub bytes: u64,
}

/// The plan in numbers: what an import would do with the audio files of the drive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub total: Tally,
    /// Not in the library: these are copied.
    pub new: Tally,
    /// The library has this very file.
    pub by_content: usize,
    /// The library has the original this was converted from.
    pub converted: usize,
    /// The library has the audio under other tags (counted, not acted on).
    pub retagged: usize,
    /// In the library and deleted there: skipped.
    pub deleted: usize,
    /// In the library with its audio purged, and not restorable from this file: skipped.
    #[serde(default)]
    pub purged: usize,
    /// In the library with its audio purged, and brought back by copying this file (also in
    /// `new`).
    #[serde(default)]
    pub restored: usize,
    /// The same bytes as an earlier file of the drive.
    pub twins: usize,
    /// Files and folders that could not be read, and empty files.
    pub unreadable: usize,
    /// What the library cannot hold: names, links, formats.
    pub unsupported: usize,
    /// Files the hashing did not come to (it was cancelled).
    pub cancelled: usize,
}

/// A file or folder that is not imported, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

/// What an import would do: the numbers, and which files are left out and why (at most
/// [`MAX_LISTED`] of each kind; the summary counts all of them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPlan {
    pub summary: ImportSummary,
    pub unsupported: Vec<Skipped>,
    pub unreadable: Vec<Skipped>,
}

/// How far the work is. Counts are of files and bytes in the phase that runs: hashing while it
/// hashes, copying while it copies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProgress {
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Bytes read or copied per second since the phase began; 0 until there is a measure.
    pub bytes_per_sec: u64,
    /// The file being copied.
    pub current: Option<String>,
    /// Files handed to the library that it converts in the background (AIFF to FLAC).
    pub converting: usize,
    /// Hashes taken from the node's cache instead of reading the file.
    pub cache_hits: usize,
}

/// One file that was not imported while the rest went on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFailure {
    pub name: String,
    pub reason: String,
}

/// The job: the running one, or the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbImportStatus {
    pub phase: ImportPhase,
    /// The partition that is read.
    pub device: KernelName,
    /// What the files are called in the inbox: `usb/<label>/...`.
    pub label: String,
    /// Said when the node chose for the person (the partition, a folder name).
    pub note: Option<String>,
    /// Set from `Planned` on: what `Start` names.
    pub plan_id: Option<PlanId>,
    pub progress: ImportProgress,
    /// Set from `Planned` on.
    pub plan: Option<ImportPlan>,
    /// Files ingested so far.
    pub imported: usize,
    /// Files that failed, in all (`failures` lists the first [`MAX_LISTED`]).
    pub failed: usize,
    pub failures: Vec<FileFailure>,
    /// Why it failed, when the phase is `Failed`.
    pub error: Option<String>,
    /// Which job this is: the node's number for it, new at every plan, so that a client can tell
    /// a new job that looks like the last from the last (`Dismiss` names it). 0 from a node from
    /// before it existed.
    #[serde(default)]
    pub job: u64,
    /// The person has seen how the job ended (`Dismiss`).
    #[serde(default)]
    pub acknowledged: bool,
    /// The plan of a rekordbox stick, in numbers; set from `Planned` on for a rekordbox job
    /// (the rows are read with `PlanPage`). None for a music import and from an older node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rekordbox: Option<RekordboxPlanSummary>,
    /// What the job is of, from the first phase on (so that mounting and scanning are worded for
    /// the right import). A status without it is a music import, and a music import is written
    /// without it.
    #[serde(default, skip_serializing_if = "PlanKind::is_music")]
    pub kind: PlanKind,
    /// A rekordbox job has sent every file it copies from the stick: the stick is unmounted and
    /// may be taken out while conversions, facts and playlists finish. Set from then on until the
    /// job is dismissed. Left out while false, so a music import and an older node read as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_sent: bool,
    /// What kind of failure a `Failed` job is, when a client acts on it (`error` stays the
    /// words). None for every other failure and from an older node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<JobFailure>,
}

/// A failure of a job a client acts on, beyond showing its words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobFailure {
    /// The drive planned as a rekordbox stick has no `PIONEER/rekordbox/export.pdb`: it is no
    /// rekordbox stick (a music import may still be).
    NotRekordboxStick,
    /// A failure of a newer node this one does not know.
    #[serde(other)]
    Unknown,
}

/// Why a request was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum ImportRefusal {
    /// The drive named is not one attached (or is two): as the devices say it.
    #[error("{cause}")]
    Device { cause: DevicesError },
    /// Another job holds the node's one slot: `running` says which.
    #[error("busy: {running} is running; try again when it is done")]
    Busy { running: String },
    /// No usable partition, or nothing the import can do with this one.
    #[error("{message}")]
    Unusable { message: String },
    #[error("there is no plan to start; run `plan` first")]
    NoPlan,
    #[error("the plan is not ready yet")]
    NotReady,
    /// The plan is not for this drive any more, or is not the one named.
    #[error("{message}")]
    Stale { message: String },
    /// The node cannot do this yet (a request of a newer protocol than its pipeline).
    #[error("this node cannot {what} yet")]
    Unsupported { what: String },
    /// The plan named is a music plan: a rekordbox request needs a rekordbox plan.
    #[error("that plan is not a rekordbox plan")]
    NotRekordbox,
    /// The plan has no playlist with this id.
    #[error("the plan has no playlist {id}")]
    UnknownPlaylist { id: PlaylistId },
    /// A refusal of a newer node that this one does not know: the request was refused.
    #[serde(other)]
    #[error("the node refused the request")]
    Unknown,
}

/// Answers to an [`ImportRequest`], tagged `op` like it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
// A status is the answer almost always: boxing it would only add a hop at every use.
#[allow(clippy::large_enum_variant)]
pub enum ImportResponse {
    /// The job as it is now; `None` when there has been none. `lines` is what to say of it, in the
    /// words the CLI uses for a screen (`usb_view::status_lines`): the plan while it waits, the
    /// progress while it runs, how it ended after. It is worked out for the answer and not part of
    /// the job; an answer from a node from before it has none.
    Status {
        status: Option<UsbImportStatus>,
        #[serde(default)]
        lines: Vec<String>,
    },
    /// The answer to `PlanPage`: the rows of the section asked for, with the section and offset
    /// echoed so that a client matches an answer to its question.
    Page {
        plan_id: PlanId,
        section: PlanSection,
        offset: usize,
        rows: PlanRows,
    },
    Refused {
        error: ImportRefusal,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn reference(text: &str) -> DeviceRef {
        text.parse().unwrap()
    }

    fn status(phase: ImportPhase) -> UsbImportStatus {
        UsbImportStatus {
            phase,
            device: KernelName::new("sda2").unwrap(),
            label: "MUSIC".into(),
            note: Some("chose sda2, the largest data partition".into()),
            plan_id: Some(PlanId::new(7)),
            progress: ImportProgress {
                files_done: 3,
                files_total: 9,
                bytes_done: 30,
                bytes_total: 90,
                bytes_per_sec: 10,
                current: Some("MUSIC/a.flac".into()),
                converting: 1,
                cache_hits: 2,
            },
            plan: Some(ImportPlan {
                summary: ImportSummary {
                    total: Tally {
                        files: 9,
                        bytes: 90,
                    },
                    new: Tally {
                        files: 5,
                        bytes: 50,
                    },
                    by_content: 2,
                    ..ImportSummary::default()
                },
                unsupported: vec![Skipped {
                    name: "MUSIC/l.flac".into(),
                    reason: "a link".into(),
                }],
                unreadable: vec![],
            }),
            imported: 2,
            failed: 1,
            failures: vec![FileFailure {
                name: "MUSIC/b.flac".into(),
                reason: "changed since it was scanned".into(),
            }],
            error: None,
            job: 4,
            acknowledged: false,
            rekordbox: None,
            kind: PlanKind::Music,
            all_sent: false,
            failure: None,
        }
    }

    #[test]
    fn an_answer_from_before_job_lines_and_acknowledged_existed_reads_with_none() {
        // a status without `job` and `acknowledged`
        let mut json = serde_json::to_value(status(ImportPhase::Failed)).unwrap();
        let object = json.as_object_mut().unwrap();
        object.remove("job");
        object.remove("acknowledged");
        let old: UsbImportStatus = serde_json::from_value(json).unwrap();
        assert_eq!((old.job, old.acknowledged), (0, false));
        // an answer without `lines`
        let answer: ImportResponse =
            serde_json::from_str(r#"{"op":"Status","status":null}"#).unwrap();
        assert_eq!(
            answer,
            ImportResponse::Status {
                status: None,
                lines: vec![]
            }
        );
        // and a new answer read by the field names it is written with
        let json = serde_json::to_value(ImportResponse::Status {
            status: Some(status(ImportPhase::Copying)),
            lines: vec!["copying 3/9 files".into()],
        })
        .unwrap();
        assert_eq!(json["lines"], serde_json::json!(["copying 3/9 files"]));
        assert_eq!(json["status"]["job"], 4);
        assert!(json["status"].get("lines").is_none(), "{json}");
    }

    #[test]
    fn a_dismiss_travels_as_an_op_tagged_request() {
        let request = ImportRequest::Dismiss { job: 4 };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"op":"Dismiss","job":4}"#);
        assert_eq!(
            serde_json::from_str::<ImportRequest>(&json).unwrap(),
            request
        );
    }

    #[test]
    fn requests_travel_as_op_tagged_json_and_read_back() {
        let plan = ImportRequest::Plan {
            device: reference("sda"),
        };
        let json = serde_json::to_string(&plan).unwrap();
        assert_eq!(json, r#"{"op":"Plan","device":"sda"}"#);
        assert_eq!(serde_json::from_str::<ImportRequest>(&json).unwrap(), plan);

        let start = ImportRequest::Start {
            device: reference("MUSIC"),
            plan_id: PlanId::new(7),
        };
        let json = serde_json::to_string(&start).unwrap();
        assert_eq!(json, r#"{"op":"Start","device":"MUSIC","plan_id":7}"#);
        assert_eq!(serde_json::from_str::<ImportRequest>(&json).unwrap(), start);

        for (request, text) in [
            (ImportRequest::Cancel, r#"{"op":"Cancel"}"#),
            (ImportRequest::Status, r#"{"op":"Status"}"#),
        ] {
            assert_eq!(serde_json::to_string(&request).unwrap(), text);
            assert_eq!(
                serde_json::from_str::<ImportRequest>(text).unwrap(),
                request
            );
        }
    }

    #[test]
    fn a_device_that_is_no_reference_is_not_a_request() {
        assert!(serde_json::from_str::<ImportRequest>(r#"{"op":"Plan","device":""}"#).is_err());
    }

    #[test]
    fn a_status_with_a_plan_and_failures_roundtrips() {
        for phase in [
            ImportPhase::Mounting,
            ImportPhase::Scanning,
            ImportPhase::Hashing,
            ImportPhase::Planned,
            ImportPhase::Copying,
            ImportPhase::Done,
            ImportPhase::Cancelled,
            ImportPhase::Failed,
        ] {
            let answer = ImportResponse::Status {
                status: Some(status(phase)),
                lines: vec!["a line".into()],
            };
            let json = serde_json::to_string(&answer).unwrap();
            assert!(
                json.starts_with(r#"{"op":"Status","status":{"phase":""#),
                "{json}"
            );
            assert_eq!(
                serde_json::from_str::<ImportResponse>(&json).unwrap(),
                answer
            );
        }
        let none = ImportResponse::Status {
            status: None,
            lines: vec![],
        };
        let json = serde_json::to_string(&none).unwrap();
        assert_eq!(json, r#"{"op":"Status","status":null,"lines":[]}"#);
        assert_eq!(serde_json::from_str::<ImportResponse>(&json).unwrap(), none);
    }

    #[test]
    fn phases_say_what_runs_and_what_is_over() {
        use ImportPhase::*;
        for (phase, running, over) in [
            (Mounting, true, false),
            (Scanning, true, false),
            (Hashing, true, false),
            (Planned, false, false),
            (Copying, true, false),
            (Done, false, true),
            (Cancelled, false, true),
            (Failed, false, true),
        ] {
            assert_eq!(
                (phase.is_running(), phase.is_over()),
                (running, over),
                "{phase}"
            );
        }
        assert_eq!(
            serde_json::to_string(&Planned).unwrap(),
            "\"planned\"",
            "snake_case on the wire, as it is said"
        );
    }

    #[test]
    fn every_refusal_says_what_to_do_and_roundtrips() {
        let errors = [
            (
                ImportRefusal::Device {
                    cause: DevicesError::NotFound {
                        device: reference("nothing"),
                    },
                },
                "no attached device is named nothing",
            ),
            (
                ImportRefusal::Busy {
                    running: "a render".into(),
                },
                "busy: a render is running; try again when it is done",
            ),
            (
                ImportRefusal::Unusable {
                    message: "sda holds no partition with a file system".into(),
                },
                "sda holds no partition with a file system",
            ),
            (
                ImportRefusal::NoPlan,
                "there is no plan to start; run `plan` first",
            ),
            (ImportRefusal::NotReady, "the plan is not ready yet"),
            (
                ImportRefusal::Stale {
                    message: "plan 3 is not the plan that was made (7)".into(),
                },
                "plan 3 is not the plan that was made (7)",
            ),
        ];
        for (error, text) in errors {
            assert_eq!(error.to_string(), text);
            let answer = ImportResponse::Refused { error };
            let json = serde_json::to_string(&answer).unwrap();
            assert_eq!(
                serde_json::from_str::<ImportResponse>(&json).unwrap(),
                answer
            );
        }
    }
}

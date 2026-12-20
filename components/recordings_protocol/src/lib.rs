//! The recordings half of the USB source's protocol (ADR-039 §8, slice 3b.3c): starting an import
//! of a recorder's card, watching it and stopping it.
//!
//! The import runs on the node for hours, so a request only starts it and every later request
//! asks how it is going. [`RecordingsRequest`] and [`RecordingsResponse`] are tagged `op`, like
//! the devices requests: the envelope they travel in (`SourceRequest::Recordings`) is already
//! tagged `type`.

// The formats and the normalization a render is asked for, so a client builds a request without
// depending on the crates that define them.
pub use audio_transcoder::ExportFormat;
// A client names a capture session to adopt without depending on the capture crates.
pub use capture_protocol::SessionId;
use chrono::{DateTime, Utc};
use music_primitives::{CanonicalHash, CoverHash, RecordingId};
pub use playback_primitives::{Dbfs, Gain, Normalize};
pub use recordings_facts::{ExportKey, RecordingMetadata, StoredAs, TakeName};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use storage_primitives::ByteSize;
use thiserror::Error;
pub use usb_protocol::{DeviceId, DeviceRef};

// The three budgets below are stated to the gateway with the request (`reply_within_ms`), which
// clamps them to `MAX_SOURCE_REPLY`. A client that gives up does not cancel the write, so every
// write behind them must stay idempotent.

/// How long the recordings source may take to write the facts of a `SetMetadata`. The source asks
/// the library for the recordings and then writes the batch, each a request that may take the
/// library's 60 s (`REQUEST_TIMEOUT` in mdma-usb), so this is twice that. Asking again after a
/// timeout is harmless: each fact is latest-wins, so the same fields fold to what once did.
pub const SET_TIMEOUT: Duration = Duration::from_secs(120);

/// How long the recordings source may take to answer a `StartRender`. It answers at once, but the
/// first look at a recording asks the library.
pub const RENDER_TIMEOUT: Duration = Duration::from_secs(60);

/// How long the recordings source may take to move a recording to the bin or restore it: it asks
/// the library for both lists and then writes a fact, each a request that may take the library's
/// 60 s. Asking again is harmless: a recording that is binned is not binned twice, and restoring
/// one that is back says so.
pub const BIN_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a purge may take: the node deletes the files, then answers (a bin of hours of audio
/// is tens of gigabytes), after the library's reads and a fact write. Asking again finishes
/// whatever a purge left behind.
pub const PURGE_TIMEOUT: Duration = Duration::from_secs(600);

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

/// Requests about importing and rendering recordings (`SourceRequest::Recordings`). Not `Eq`:
/// a normalization target is a float.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Move one recording to the bin (ADR-039 §11): one `library.lifecycle` fact stated as the
    /// user's, no byte touched. Binning a recording that is binned or purged already succeeds and
    /// writes nothing. Answered with `RecordingsResponse::Binned` or `BinRefused`.
    ///
    /// A request of its own, and so is `Restore`: a node that predates the bin cannot parse it
    /// and refuses it as unsupported, so a delete is never read as another request.
    Bin { id: RecordingId },
    /// Bring a recording back from the bin. A binned one is restored by one fact, answered with
    /// `RecordingsResponse::Restored`. A purged one (its audio is gone) is re-imported from the
    /// card it came from, into the same recording: that is an import job, which holds the node's
    /// one job slot, and the answer is `RecordingsResponse::ImportStatus` (the job then running)
    /// that `GetImportStatus` goes on to report; the recording is stated `Restored` last, once
    /// every part is back. Refused as `BinRefused`: `JobRunning` while another job runs,
    /// `PurgedNeedsCard` when the recorder's card is not attached.
    Restore { id: RecordingId },
    /// Delete the audio of a recording in the bin for good: its take files that no other
    /// recording outside the purged ones holds, and its exports. Its facts, its covers and its
    /// card's import records stay (so an import skips it). Only a recording in the bin can be
    /// purged. The purge holds the node's one job slot and is answered when it is done, with
    /// `RecordingsResponse::Purged`; refused as `BinRefused`: `NotBinned`, `JobRunning`,
    /// `PurgeFailed` (the purge is stated, a file could not be deleted: run it again).
    ///
    /// A request of its own, and so is `EmptyBin`: a node that predates the purge cannot parse
    /// it and refuses it as unsupported, so a purge is never read as another request.
    Purge { id: RecordingId },
    /// Purge every recording in the bin, as `Purge` does each. Answered with
    /// `RecordingsResponse::BinEmptied`, or refused as `BinRefused`.
    EmptyBin,
    /// Start rendering one recording to a file in `format`, its parts joined and `normalize`d
    /// (ADR-039 §7, §9): a FLAC master, then the export of it. One job runs at a time, and not
    /// while an import does. Answered at once with `RecordingsResponse::RenderStatus` (the job
    /// then running) or `RenderRefused`; the status then says how it goes, and ends in the key
    /// of the file under `cache/`, which the console serves. A render of the same recording,
    /// format, normalization and tags that was made before is found, not made again.
    ///
    /// A request of its own, and so is every one that follows it: a node that predates the
    /// render job cannot parse it and refuses it as unsupported, so it never reads it as another.
    StartRender {
        recording: RecordingId,
        format: ExportFormat,
        normalize: Normalize,
    },
    /// How the current or last render is going. Answer with `RecordingsResponse::RenderStatus`.
    GetRenderStatus,
    /// Ask a running render to stop: it ends between blocks, and leaves no file under a key.
    /// Answer with `RecordingsResponse::RenderStatus`, which is still `Running` until the job
    /// has seen the request.
    StopRender,
    /// Take a finished (or interrupted) capture session of the spool into the recordings layer
    /// (ADR-044 §3): its WAV parts become verified takes of one recording, and the spool's
    /// copies are deleted once they are proved. The adoption holds the node's one job slot and
    /// runs in the background: it is answered at once with `RecordingsResponse::CaptureAdopting`,
    /// or refused as `AdoptRefused`. Asking again is harmless: a session that is adopted is
    /// answered `AlreadyAdopted`, and one that a crash cut short carries on.
    ///
    /// A request of its own: a node that predates it refuses it as unsupported.
    AdoptCapture { session: SessionId },
    /// The capture sessions of the spool that are ended but not yet recordings (still being taken
    /// in, or waiting their turn), so that a client can show them while the adoption runs (it takes
    /// minutes to hours). A session whose recording is stated is not listed: the recording is.
    /// Answered with `RecordingsResponse::PendingCaptures`, or refused as `AdoptRefused` (`Failed`)
    /// when the library cannot be asked.
    ///
    /// A request of its own: a node that predates it refuses it as unsupported.
    ListPendingCaptures,
}

impl RecordingsRequest {
    /// Whether the request is about the render job (its supervisor answers it) and not about
    /// an import or a metadata edit. The one place the render requests are listed; the match is
    /// exhaustive, so a new request must be placed here.
    pub fn is_render(&self) -> bool {
        match self {
            RecordingsRequest::StartRender { .. }
            | RecordingsRequest::GetRenderStatus
            | RecordingsRequest::StopRender => true,
            RecordingsRequest::StartImport { .. }
            | RecordingsRequest::StartImportRecording { .. }
            | RecordingsRequest::GetImportStatus
            | RecordingsRequest::StopImport
            | RecordingsRequest::SetMetadata { .. }
            | RecordingsRequest::Bin { .. }
            | RecordingsRequest::Restore { .. }
            | RecordingsRequest::Purge { .. }
            | RecordingsRequest::EmptyBin
            | RecordingsRequest::AdoptCapture { .. }
            | RecordingsRequest::ListPendingCaptures => false,
        }
    }
}

/// Answers to a [`RecordingsRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// The recording is in the bin (to a `Bin`).
    Binned {
        id: RecordingId,
    },
    /// The recording is out of the bin (to a `Restore`).
    Restored {
        id: RecordingId,
    },
    /// A `Bin`, `Restore`, `Purge` or `EmptyBin` that did nothing (or, for `PurgeFailed`, did
    /// not finish).
    BinRefused {
        error: BinError,
    },
    /// The audio of the recording is deleted for good (to a `Purge`); the totals sit flat in the
    /// answer.
    Purged {
        id: RecordingId,
        #[serde(flatten)]
        totals: PurgeTotals,
    },
    /// The bin is emptied (to an `EmptyBin`): `recordings` were purged, with these totals.
    BinEmptied {
        recordings: usize,
        #[serde(flatten)]
        totals: PurgeTotals,
    },
    /// How the render is going, to a `StartRender`, `GetRenderStatus` or `StopRender`.
    RenderStatus {
        status: RenderStatus,
    },
    /// A `StartRender` that did not start.
    RenderRefused {
        error: RenderError,
    },
    /// The adoption of the capture session has started (to an `AdoptCapture`): it runs on in the
    /// background, and the recording shows up once its takes are proved.
    CaptureAdopting {
        session: SessionId,
    },
    /// An `AdoptCapture` that did not start, or a `ListPendingCaptures` that could not be answered.
    AdoptRefused {
        error: AdoptError,
    },
    /// The sessions not yet adopted, ordered by session id (to a `ListPendingCaptures`).
    PendingCaptures {
        sessions: Vec<PendingCapture>,
    },
}

/// A capture session that ended and is not a recording yet. On the wire its state sits flat:
/// `{"session", "state": "saving", "started_at"}`, and a failed one adds its `reason`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCapture {
    pub session: SessionId,
    #[serde(flatten)]
    pub state: PendingState,
    /// When the capture began (UTC), if the session says: the manifest's time, else the one the
    /// session's id carries.
    pub started_at: Option<DateTime<Utc>>,
}

/// Where a pending capture is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PendingState {
    /// Ended, and not being taken in yet (another adoption runs, or the next look at the spool
    /// has not come).
    Waiting,
    /// Being taken in now: staged, encoded, verified, stated.
    Saving,
    /// The last try failed and the next look at the spool tries again; `reason` is why.
    Failed { reason: String },
}

/// Why a capture session was not adopted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum AdoptError {
    /// The spool holds no such session.
    #[error("no capture session {session} in the spool")]
    NotFound { session: SessionId },
    /// The session is still recording (or its recorder died and has not repaired it yet).
    #[error("the capture session {session} is still recording; adopt it once it has ended")]
    StillRecording { session: SessionId },
    /// The session's takes and recording are stated already: nothing is left to do but what the
    /// answer did (clearing the spool's copies).
    #[error("the capture session {session} is adopted already, as recording {recording}")]
    AlreadyAdopted {
        session: SessionId,
        recording: RecordingId,
    },
    /// Another background job (an import, a render, a purge, another adoption) holds the slot.
    #[error("another job is running; adopt when it has ended")]
    JobRunning,
    /// The session cannot be adopted now (its manifest or parts cannot be read, the node's
    /// registry cannot be written, the library cannot be reached): asking again may work.
    #[error("{message}")]
    Failed { message: String },
    /// The library cannot be asked (not up, timed out): asking again later may work. A client
    /// treats it as the node being unavailable, not as the session being at fault.
    #[error("{message}")]
    LibraryUnavailable { message: String },
}

/// What a purge took off the node's disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeTotals {
    /// The bytes of the files that were removed: take files and exports.
    pub freed: ByteSize,
    /// The take files deleted.
    pub takes_deleted: usize,
    /// The takes that stayed, because a recording outside the purged ones still holds them.
    pub takes_kept_shared: usize,
}

impl PurgeTotals {
    /// Nothing removed, nothing kept.
    pub const fn none() -> Self {
        Self {
            freed: ByteSize::new(0),
            takes_deleted: 0,
            takes_kept_shared: 0,
        }
    }

    pub fn add(&mut self, other: PurgeTotals) {
        self.freed = self.freed.saturating_add(other.freed);
        self.takes_deleted += other.takes_deleted;
        self.takes_kept_shared += other.takes_kept_shared;
    }

    /// Whether any file went.
    pub fn removed_anything(&self) -> bool {
        self.freed.bytes() > 0 || self.takes_deleted > 0
    }
}

/// What a request that finds the bin being emptied is told, whichever job it was for.
pub const BIN_BUSY: &str = "the bin is being emptied; try again when it has ended";

/// Where a render is. The last one stays until the next starts, so a client that looks later
/// still learns how it ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RenderStatus {
    /// No render has run since the service started.
    Idle,
    Running(RenderProgress),
    Finished(RenderDone),
    /// Stopped by request, with how far it had come. Nothing was kept under a key.
    Stopped(RenderProgress),
    /// Ended by an error. A master that was made before the error stays, and the next request
    /// for the same render finds it.
    Failed {
        error: RenderError,
        progress: Option<RenderProgress>,
    },
}

impl RenderStatus {
    /// Whether a render is running.
    pub fn is_running(&self) -> bool {
        matches!(self, RenderStatus::Running(_))
    }

    /// What the render is of; `None` for no render yet, and for one that failed before it made
    /// progress (nothing says whose it was).
    pub fn asked(&self) -> Option<RenderAsk> {
        match self {
            RenderStatus::Idle => None,
            RenderStatus::Running(p) | RenderStatus::Stopped(p) => Some(p.asked()),
            RenderStatus::Finished(done) => Some(RenderAsk {
                recording: done.recording,
                format: done.format,
                normalize: done.normalize,
            }),
            RenderStatus::Failed { progress, .. } => progress.as_ref().map(RenderProgress::asked),
        }
    }
}

/// What a render was asked to make: the recording, the format and the level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderAsk {
    pub recording: RecordingId,
    pub format: ExportFormat,
    pub normalize: Normalize,
}

/// What a running render is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderPhase {
    /// Asking the library for the recording and checking what is already made.
    Preparing,
    /// Reading the parts for their sample peak (once per set of parts; later renders reuse it).
    Measuring,
    /// Joining the parts, applying the gain and encoding the FLAC master.
    Mastering,
    /// Making the file in the format asked for, with its tags and cover.
    Transcoding,
}

/// How far a running render has come.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderProgress {
    pub recording: RecordingId,
    /// What the render was asked for, echoed so that a client can match a status to its request
    /// (the last render's status stays, and another client may have started a render since).
    /// Not optional: no node that predates the render job answers with a status at all.
    pub format: ExportFormat,
    pub normalize: Normalize,
    pub phase: RenderPhase,
    /// Frames of the parts handled in this phase so far, out of `frames_total`. The transcoding
    /// phase is one step for ffmpeg: it reports none done until it ends.
    pub frames_done: u64,
    /// Frames of the recording, in all (the phase measuring and the phase mastering each go
    /// through all of them).
    pub frames_total: u64,
    pub started_at: DateTime<Utc>,
}

impl RenderProgress {
    fn asked(&self) -> RenderAsk {
        RenderAsk {
            recording: self.recording,
            format: self.format,
            normalize: self.normalize,
        }
    }
}

/// A render that ended well.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderDone {
    pub recording: RecordingId,
    /// What the render was asked for (as in [`RenderProgress`]).
    pub format: ExportFormat,
    pub normalize: Normalize,
    /// Names the file, in `cache/`: what the console serves it by (and its `ETag`).
    pub key: ExportKey,
    /// `<recording uuid>.<key>.<extension>`: the file's name in `cache/`
    /// (`TakeLayout::export_file_name`).
    pub file_name: String,
    pub bytes: ByteSize,
    /// The gain that was applied.
    pub gain: Gain,
    /// The recording's sample peak as a fraction of full scale (0 is silence), when the
    /// normalization measured it: absent for `Normalize::None`.
    #[serde(default)]
    pub sample_peak: Option<f64>,
    /// Samples the gain stage had to bring back into range, in the master it made now: 0 when
    /// no gain was applied, and for a master that was found, not made. A normalizing gain never
    /// clamps; a non-zero count says something is wrong.
    pub clamped: u64,
    /// The file was there already: nothing was rendered or transcoded.
    pub cached: bool,
}

/// Why a render did not start or did not end well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum RenderError {
    #[error("a render is already running")]
    AlreadyRunning,
    #[error("an import is running; render when it has ended")]
    ImportRunning,
    /// A purge holds the node's one job slot.
    #[error("{BIN_BUSY}")]
    BinBusy,
    #[error("no recording has the id {id}")]
    RecordingNotFound { id: RecordingId },
    #[error("the recording has no parts to render")]
    NoParts,
    /// A part the node cannot render from: not stored as a FLAC, not identified, or gone.
    #[error("the part {take} cannot be rendered: {reason}")]
    PartNotReady { take: CanonicalHash, reason: String },
    /// The recording's cover names an image the node does not hold.
    #[error("the node holds no cover image {hash}")]
    CoverNotFound { hash: CoverHash },
    #[error(
        "{format} files cannot carry a cover image; take the cover off or choose another format"
    )]
    CoverUnsupported { format: String },
    #[error("a {format} file of {size} does not fit its 32-bit size fields (4 GiB limit); choose flac or a lower rate or depth")]
    TooLarge { format: String, size: ByteSize },
    /// The audio of the parts is refused (the parts differ in format, are not the audio that was
    /// stored, are damaged): asking again gives the same answer.
    #[error("the parts cannot be rendered: {message}")]
    Unrenderable { message: String },
    #[error("the library refused or could not be reached: {message}")]
    Library { message: String },
    /// The machine failed (no flac or ffmpeg, a full disk): asking again may work.
    #[error("{message}")]
    Environment { message: String },
}

/// Why a part's audio cannot be stored as the take it was: the encoder is not the one that made
/// the take, so the same WAV no longer comes out as the same FLAC. Running again cannot help.
/// Said by the node in a part's failure, and recognised by the client to leave the "run again"
/// hint out.
pub const ENCODER_CHANGED: &str = "the encoder has changed since it was imported; this recording cannot be restored from the card";

/// The card a purged recording comes back from, in words: the recorder's name when known.
fn card_text(device_name: &Option<String>) -> String {
    match device_name {
        Some(name) => name.clone(),
        None => "its card".to_string(),
    }
}

fn purge_failed_text(recording: &RecordingId, done: usize, message: &str) -> String {
    let before = match done {
        0 => String::new(),
        1 => "; 1 other recording was purged before it".to_string(),
        n => format!("; {n} recordings were purged before it"),
    };
    format!(
        "the purge of the recording {recording} did not finish: {message}{before}; run it again"
    )
}

/// Why a `Bin` or `Restore` did nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum BinError {
    #[error("no recording has the id {id}")]
    NotFound { id: RecordingId },
    /// A `Restore` of a recording that is not in the bin.
    #[error("the recording {id} is not in the bin")]
    NotBinned { id: RecordingId },
    /// A job that holds the node's one slot stops this (restoring a purged recording re-imports
    /// it, and a purge frees disk), and so does a purge or an empty that holds the bin. Binning,
    /// and restoring a binned recording, never wait for an import or a render; only a purge in
    /// progress refuses the restore.
    #[error("an import, a render or a purge is running; try again when it has ended")]
    JobRunning,
    /// The recording's audio was purged: restoring it re-imports it from its card, which is not
    /// attached.
    ///
    /// `device_name` is the recorder the recording came from (its origin's name), when the library
    /// states one. Absent from a node that does not say.
    #[error(
        "the audio of the recording {id} was purged; attach {} and run restore again",
        card_text(.device_name)
    )]
    PurgedNeedsCard {
        id: RecordingId,
        #[serde(default)]
        device_name: Option<String>,
    },
    /// A purge was stated but a file could not be deleted. Nothing is lost by asking again: a
    /// purge finishes what an earlier one left behind. `recording` is the one that failed, and
    /// `done` how many recordings an `EmptyBin` had purged before it (0 for a `Purge`; absent
    /// from a node that does not say).
    #[error("{}", purge_failed_text(.recording, *.done, .message))]
    PurgeFailed {
        recording: RecordingId,
        #[serde(default)]
        done: usize,
        message: String,
    },
    #[error("the library refused or could not be reached: {message}")]
    Library { message: String },
    /// A refusal a newer node reports that this client does not know: said as it is, never
    /// guessed to be another.
    #[serde(other)]
    #[error("an error this mdma does not know; update it")]
    Unknown,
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
    CoverNotFound { hash: CoverHash },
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

    /// The purged recording the job restores, if it is a restore and not an import.
    pub fn restoring(&self) -> Option<RecordingId> {
        match self {
            ImportStatus::Idle => None,
            ImportStatus::Running(progress) | ImportStatus::Stopped(progress) => progress.restoring,
            ImportStatus::Finished(summary) => summary.restoring,
            ImportStatus::Failed { progress, .. } => {
                progress.as_ref().and_then(|progress| progress.restoring)
            }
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
    /// The chains the import left alone because their recording is in the bin. Absent from a node
    /// that does not report it.
    #[serde(default)]
    pub skipped: Vec<SkippedChain>,
    /// The purged recording this import restores (a `Restore`), none for an import of the card.
    /// Absent from a node that does not report it, and then read as an import.
    #[serde(default)]
    pub restoring: Option<RecordingId>,
}

/// Why a chain of the card was left alone: the state of the recording that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    Binned,
    /// Its audio was deleted for good; `restore` can re-import it only if the original card still
    /// holds the files.
    Purged,
    /// A state this node does not know (or a reason a newer node reports that this client does
    /// not).
    #[serde(other)]
    Unknown,
}

/// A chain of the card that an import did not touch, for its recording is in the bin: nothing was
/// copied or stated of it, and no part was added to that recording. Only `restore` brings it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedChain {
    /// The file name of the chain's first part.
    pub first_part: String,
    pub recording: RecordingId,
    pub reason: SkipReason,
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
    /// As [`ImportProgress::skipped`].
    #[serde(default)]
    pub skipped: Vec<SkippedChain>,
    /// As [`ImportProgress::restoring`]: a finished restore says which recording is back.
    #[serde(default)]
    pub restoring: Option<RecordingId>,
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
    #[error("a render is running; import when it has ended")]
    RenderRunning,
    /// A purge holds the node's one job slot.
    #[error("{BIN_BUSY}")]
    BinBusy,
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
    /// A restore found the card without every part of the purged recording that needs it:
    /// nothing was copied or stated, the recording is still purged.
    #[error(
        "the card does not hold every part of the recording {recording}; missing: {}; nothing was restored",
        .missing.join(", ")
    )]
    RestorePartsMissing {
        recording: RecordingId,
        /// The files (or, for a part with no import record, the takes) the card lacks; a file
        /// that is on the card but could not be read says why in brackets.
        missing: Vec<String>,
    },
    /// A restore ended without the recording back: it is still purged, and running restore again
    /// continues.
    #[error("the recording {recording} was not restored: {}", .causes.join("; "))]
    NotRestored {
        recording: RecordingId,
        causes: Vec<String>,
    },
    /// A restore of a recording that is not purged (any more): there is nothing to copy back.
    #[error("the recording {recording} is not purged (any more); there is nothing to restore")]
    NotPurged { recording: RecordingId },
    #[error("the library refused or could not be reached: {message}")]
    Library { message: String },
    #[error("{message}")]
    Environment { message: String },
    /// An error a newer node reports that this client does not know: said as it is, never
    /// guessed to be another.
    #[serde(other)]
    #[error("an error this mdma does not know; update it")]
    Unknown,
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
            skipped: vec![],
            restoring: None,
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
                    hash: CoverHash::from(CanonicalHash::from_sha256([0xcd; 32])),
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
            skipped: vec![],
            restoring: None,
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
            skipped: vec![],
            restoring: None,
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

    // ---- the render job -----------------------------------------------------------------

    fn render_request() -> RecordingsRequest {
        RecordingsRequest::StartRender {
            recording: RecordingId::new(uuid_from(7)),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
        }
    }

    fn render_progress() -> RenderProgress {
        RenderProgress {
            recording: RecordingId::new(uuid_from(7)),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            phase: RenderPhase::Mastering,
            frames_done: 48_000,
            frames_total: 345_600_000,
            started_at: "2026-12-03T10:00:00Z".parse().unwrap(),
        }
    }

    fn export_key() -> ExportKey {
        ExportKey::from_hex(&"ab".repeat(32)).unwrap()
    }

    fn render_done() -> RenderDone {
        RenderDone {
            recording: RecordingId::new(uuid_from(7)),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            key: export_key(),
            file_name: recordings_facts::TakeLayout::export_file_name(
                &RecordingId::new(uuid_from(7)),
                &export_key(),
                "flac",
            ),
            bytes: ByteSize::new(1_200_000_000),
            gain: Gain::new(-2.5).unwrap(),
            sample_peak: Some(0.5),
            clamped: 0,
            cached: false,
        }
    }

    #[test]
    fn a_render_request_carries_the_recording_the_format_and_the_normalization() {
        let id = RecordingId::new(uuid_from(7));
        assert_eq!(
            serde_json::to_value(render_request()).unwrap(),
            json!({
                "op": "StartRender",
                "recording": id,
                "format": {"flac": {"rate": {"limit": 48000}, "depth": {"max": 24}}},
                "normalize": {"peak": {"target": -1.0}}
            })
        );
        round_trip(&render_request());
        round_trip(&RecordingsRequest::StartRender {
            recording: id,
            format: ExportFormat::Mp3(Default::default()),
            normalize: Normalize::None,
        });
        round_trip(&RecordingsRequest::GetRenderStatus);
        round_trip(&RecordingsRequest::StopRender);
        assert_eq!(
            serde_json::to_value(RecordingsRequest::StopRender).unwrap(),
            json!({"op": "StopRender"})
        );
    }

    #[test]
    fn the_render_requests_are_told_from_the_others_in_one_place() {
        let id = RecordingId::new(uuid_from(7));
        for (request, render) in [
            (render_request(), true),
            (RecordingsRequest::GetRenderStatus, true),
            (RecordingsRequest::StopRender, true),
            (RecordingsRequest::StartImport { device: None }, false),
            (
                RecordingsRequest::StartImportRecording {
                    device: None,
                    take: take_name("260302_0090"),
                },
                false,
            ),
            (RecordingsRequest::GetImportStatus, false),
            (RecordingsRequest::StopImport, false),
            (
                RecordingsRequest::SetMetadata {
                    id,
                    fields: the_metadata(),
                },
                false,
            ),
        ] {
            assert_eq!(request.is_render(), render, "{request:?}");
        }
    }

    #[test]
    fn a_render_request_that_does_not_fit_is_refused_at_the_wire() {
        let id = RecordingId::new(uuid_from(7));
        let format = json!({"flac": {"rate": "keep", "depth": "keep"}});
        for request in [
            json!({"op": "StartRender", "recording": id, "format": format}),
            json!({"op": "StartRender", "recording": id, "normalize": "none"}),
            json!({"op": "StartRender", "format": format, "normalize": "none"}),
            json!({"op": "StartRender", "recording": id, "normalize": "none",
                   "format": {"mp3": {"bitrate": 200, "rate": "auto"}}}),
            json!({"op": "StartRender", "recording": id, "format": format,
                   "normalize": {"peak": {"target": 3.0}}}),
        ] {
            assert!(
                serde_json::from_value::<RecordingsRequest>(request.clone()).is_err(),
                "{request}"
            );
        }
    }

    #[test]
    fn every_render_status_and_answer_round_trips_with_its_state_tag() {
        for status in [
            RenderStatus::Idle,
            RenderStatus::Running(render_progress()),
            RenderStatus::Finished(render_done()),
            RenderStatus::Stopped(render_progress()),
            RenderStatus::Failed {
                error: RenderError::NoParts,
                progress: Some(render_progress()),
            },
            RenderStatus::Failed {
                error: RenderError::ImportRunning,
                progress: None,
            },
        ] {
            round_trip(&status);
            round_trip(&RecordingsResponse::RenderStatus { status });
        }
        assert_eq!(
            serde_json::to_value(RenderStatus::Idle).unwrap(),
            json!({"state": "idle"})
        );
        let running = serde_json::to_value(RenderStatus::Running(render_progress())).unwrap();
        assert_eq!(running["state"], json!("running"));
        assert_eq!(running["phase"], json!("mastering"));
        assert_eq!(running["frames_total"], json!(345_600_000u64));
        assert!(RenderStatus::Running(render_progress()).is_running());
        assert!(!RenderStatus::Idle.is_running());
        assert!(!RenderStatus::Stopped(render_progress()).is_running());
    }

    #[test]
    fn a_status_says_what_the_render_was_asked_to_make_when_it_says_anything() {
        let progress = render_progress();
        let ask = RenderAsk {
            recording: progress.recording,
            format: progress.format,
            normalize: progress.normalize,
        };
        let done = render_done();
        let finished = RenderAsk {
            recording: done.recording,
            format: done.format,
            normalize: done.normalize,
        };
        assert_eq!(RenderStatus::Idle.asked(), None);
        assert_eq!(RenderStatus::Running(progress.clone()).asked(), Some(ask));
        assert_eq!(RenderStatus::Stopped(progress.clone()).asked(), Some(ask));
        assert_eq!(RenderStatus::Finished(done).asked(), Some(finished));
        let failed = |progress| RenderStatus::Failed {
            error: RenderError::NoParts,
            progress,
        };
        assert_eq!(failed(Some(progress)).asked(), Some(ask));
        assert_eq!(failed(None).asked(), None);
    }

    #[test]
    fn a_finished_render_names_its_file_by_the_key_and_says_what_was_done() {
        let done = serde_json::to_value(render_done()).unwrap();
        assert_eq!(done["key"], json!(format!("sha256:{}", export_key().hex())));
        assert_eq!(
            done["file_name"],
            json!(format!(
                "00000000-0000-0000-0000-000000000007.{}.flac",
                "ab".repeat(32)
            ))
        );
        // What the request was, echoed.
        assert_eq!(done["normalize"], json!({"peak": {"target": -1.0}}));
        assert_eq!(
            done["format"],
            json!({"flac": {"rate": {"limit": 48000}, "depth": {"max": 24}}})
        );
        assert_eq!(done["gain"], json!(-2.5));
        assert_eq!(done["clamped"], json!(0));
        assert_eq!(done["cached"], json!(false));
        for phase in [
            (RenderPhase::Preparing, "preparing"),
            (RenderPhase::Measuring, "measuring"),
            (RenderPhase::Mastering, "mastering"),
            (RenderPhase::Transcoding, "transcoding"),
        ] {
            assert_eq!(serde_json::to_value(phase.0).unwrap(), json!(phase.1));
        }
    }

    #[test]
    fn every_render_error_round_trips_says_what_to_do_and_is_refused_as_an_answer() {
        let take = CanonicalHash::from_sha256([1; 32]);
        let errors = [
            RenderError::AlreadyRunning,
            RenderError::ImportRunning,
            RenderError::RecordingNotFound {
                id: RecordingId::new(uuid_from(7)),
            },
            RenderError::NoParts,
            RenderError::PartNotReady {
                take: take.clone(),
                reason: "it is stored as a WAV".into(),
            },
            RenderError::CoverNotFound {
                hash: CoverHash::from(CanonicalHash::from_sha256([2; 32])),
            },
            RenderError::CoverUnsupported {
                format: "wav".into(),
            },
            RenderError::TooLarge {
                format: "wav".into(),
                size: ByteSize::new(5_000_000_000),
            },
            RenderError::Unrenderable {
                message: "the parts differ in format".into(),
            },
            RenderError::Library {
                message: "timed out".into(),
            },
            RenderError::Environment {
                message: "ffmpeg not found".into(),
            },
        ];
        for error in &errors {
            round_trip(error);
            round_trip(&RecordingsResponse::RenderRefused {
                error: error.clone(),
            });
            assert!(!error.to_string().is_empty());
        }
        assert_eq!(
            errors[6].to_string(),
            "wav files cannot carry a cover image; take the cover off or choose another format"
        );
        assert_eq!(
            serde_json::to_value(&errors[1]).unwrap(),
            json!({"error": "import_running"})
        );
        // An import says the same of a render that runs.
        round_trip(&ImportError::RenderRunning);
        assert_eq!(
            ImportError::RenderRunning.to_string(),
            "a render is running; import when it has ended"
        );
    }

    /// The requests of the last released node, from before the render job, as that node's serde
    /// reads them.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "op")]
    #[allow(dead_code)]
    enum PreRenderRecordingsRequest {
        StartImport {
            #[serde(default)]
            device: Option<DeviceRef>,
        },
        StartImportRecording {
            #[serde(default)]
            device: Option<DeviceRef>,
            take: String,
        },
        GetImportStatus,
        StopImport,
        SetMetadata {
            id: RecordingId,
            fields: RecordingMetadata,
        },
    }

    #[test]
    fn an_older_node_refuses_every_render_request_and_never_misreads_one() {
        for (request, name) in [
            (render_request(), "StartRender"),
            (RecordingsRequest::GetRenderStatus, "GetRenderStatus"),
            (RecordingsRequest::StopRender, "StopRender"),
        ] {
            let json = serde_json::to_value(&request).unwrap();
            let error = serde_json::from_value::<PreRenderRecordingsRequest>(json).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("unknown variant `{name}`")),
                "{error}"
            );
        }
        // What that node does read is unchanged, so the model is the node's.
        for old in [
            json!({"op": "StartImport"}),
            json!({"op": "StartImportRecording", "take": "260302_0090.wav"}),
            json!({"op": "GetImportStatus"}),
            json!({"op": "StopImport"}),
            json!({"op": "SetMetadata", "id": RecordingId::new(uuid_from(7)),
                   "fields": {"title": "Friday night"}}),
        ] {
            serde_json::from_value::<PreRenderRecordingsRequest>(old.clone()).unwrap();
            serde_json::from_value::<RecordingsRequest>(old).unwrap();
        }
    }

    /// The requests of the last released node, from before the bin, as that node's serde reads
    /// them.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "op")]
    #[allow(dead_code)]
    enum PreBinRecordingsRequest {
        StartImport {
            #[serde(default)]
            device: Option<DeviceRef>,
        },
        StartImportRecording {
            #[serde(default)]
            device: Option<DeviceRef>,
            take: String,
        },
        GetImportStatus,
        StopImport,
        SetMetadata {
            id: RecordingId,
            fields: RecordingMetadata,
        },
        StartRender {
            recording: RecordingId,
            format: ExportFormat,
            normalize: Normalize,
        },
        GetRenderStatus,
        StopRender,
    }

    fn the_id() -> RecordingId {
        RecordingId::new(uuid_from(7))
    }

    #[test]
    fn bin_and_restore_are_requests_of_their_own_that_name_the_recording() {
        let id = the_id();
        assert_eq!(
            serde_json::to_value(RecordingsRequest::Bin { id }).unwrap(),
            json!({"op": "Bin", "id": id})
        );
        assert_eq!(
            serde_json::to_value(RecordingsRequest::Restore { id }).unwrap(),
            json!({"op": "Restore", "id": id})
        );
        round_trip(&RecordingsRequest::Bin { id });
        round_trip(&RecordingsRequest::Restore { id });
        // Without the recording there is nothing to bin.
        assert!(serde_json::from_value::<RecordingsRequest>(json!({"op": "Bin"})).is_err());
        assert!(serde_json::from_value::<RecordingsRequest>(
            json!({"op": "Restore", "id": "nope"})
        )
        .is_err());
        // Neither is about the render job.
        assert!(!RecordingsRequest::Bin { id }.is_render());
        assert!(!RecordingsRequest::Restore { id }.is_render());
    }

    #[test]
    fn the_answers_to_bin_and_restore_round_trip_with_their_error_tags() {
        let id = the_id();
        for response in [
            RecordingsResponse::Binned { id },
            RecordingsResponse::Restored { id },
            RecordingsResponse::BinRefused {
                error: BinError::NotFound { id },
            },
            RecordingsResponse::BinRefused {
                error: BinError::NotBinned { id },
            },
            RecordingsResponse::BinRefused {
                error: BinError::JobRunning,
            },
            RecordingsResponse::BinRefused {
                error: BinError::PurgedNeedsCard {
                    id,
                    device_name: Some("DR-40X".into()),
                },
            },
            RecordingsResponse::BinRefused {
                error: BinError::PurgedNeedsCard {
                    id,
                    device_name: None,
                },
            },
            RecordingsResponse::BinRefused {
                error: BinError::Library {
                    message: "timed out".into(),
                },
            },
        ] {
            round_trip(&response);
        }
        assert_eq!(
            serde_json::to_value(RecordingsResponse::Binned { id }).unwrap(),
            json!({"op": "Binned", "id": id})
        );
        assert_eq!(
            serde_json::to_value(RecordingsResponse::BinRefused {
                error: BinError::NotBinned { id }
            })
            .unwrap(),
            json!({"op": "BinRefused", "error": {"error": "not_binned", "id": id}})
        );
        assert_eq!(
            serde_json::to_value(RecordingsResponse::BinRefused {
                error: BinError::JobRunning
            })
            .unwrap(),
            json!({"op": "BinRefused", "error": {"error": "job_running"}})
        );
        assert_eq!(
            BinError::NotFound { id }.to_string(),
            format!("no recording has the id {id}")
        );
        assert_eq!(
            BinError::NotBinned { id }.to_string(),
            format!("the recording {id} is not in the bin")
        );
    }

    #[test]
    fn a_purged_refusal_names_the_recorder_and_reads_without_it_from_an_older_node() {
        let id = the_id();
        let named = BinError::PurgedNeedsCard {
            id,
            device_name: Some("DR-40X".into()),
        };
        assert_eq!(
            serde_json::to_value(&named).unwrap(),
            json!({"error": "purged_needs_card", "id": id, "device_name": "DR-40X"})
        );
        assert_eq!(
            named.to_string(),
            format!(
                "the audio of the recording {id} was purged; attach DR-40X and run restore again"
            )
        );
        // Without a name (absent on the wire, or none known) it says what it can.
        let unnamed: BinError =
            serde_json::from_value(json!({"error": "purged_needs_card", "id": id})).unwrap();
        assert_eq!(
            unnamed,
            BinError::PurgedNeedsCard {
                id,
                device_name: None
            }
        );
        assert_eq!(
            unnamed.to_string(),
            format!(
                "the audio of the recording {id} was purged; attach its card and run restore again"
            )
        );
    }

    /// What a node from before the restore of a purged recording reads of an import's error: the
    /// ones it has, and none of the restore's.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "error", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum PreRestoreImportError {
        CardRemoved,
        AlreadyRunning,
        Environment { message: String },
    }

    #[test]
    fn the_restore_errors_name_the_recording_and_an_older_reader_refuses_them() {
        let id = the_id();
        let missing = ImportError::RestorePartsMissing {
            recording: id,
            missing: vec!["260314_0098.wav".into(), "260314_0099.wav".into()],
        };
        let failed = ImportError::NotRestored {
            recording: id,
            causes: vec!["260314_0099.wav: the file is gone from the card".into()],
        };
        round_trip(&missing);
        round_trip(&failed);
        assert_eq!(
            serde_json::to_value(&missing).unwrap(),
            json!({
                "error": "restore_parts_missing",
                "recording": id,
                "missing": ["260314_0098.wav", "260314_0099.wav"],
            })
        );
        assert_eq!(
            missing.to_string(),
            format!("the card does not hold every part of the recording {id}; missing: 260314_0098.wav, 260314_0099.wav; nothing was restored")
        );
        assert_eq!(
            failed.to_string(),
            format!("the recording {id} was not restored: 260314_0099.wav: the file is gone from the card")
        );
        // A client from before them cannot read the status that carries one: it fails to parse
        // and says so, and never takes it for another error.
        for error in [&missing, &failed] {
            let status = serde_json::to_value(ImportStatus::Failed {
                error: error.clone(),
                progress: None,
            })
            .unwrap();
            let old = serde_json::from_value::<PreRestoreImportError>(status["error"].clone());
            assert!(
                old.unwrap_err().to_string().contains("unknown variant"),
                "{status}"
            );
        }
        // What it does read is unchanged.
        for old in [
            json!({"error": "card_removed"}),
            json!({"error": "already_running"}),
            json!({"error": "environment", "message": "x"}),
        ] {
            serde_json::from_value::<PreRestoreImportError>(old.clone()).unwrap();
            serde_json::from_value::<ImportError>(old).unwrap();
        }
    }

    #[test]
    fn a_tag_this_client_does_not_know_reads_as_unknown_and_says_to_update() {
        let said = "an error this mdma does not know; update it";
        let import: ImportError =
            serde_json::from_value(json!({"error": "from_the_future"})).unwrap();
        assert_eq!(import, ImportError::Unknown);
        assert_eq!(import.to_string(), said);
        let bin: BinError =
            serde_json::from_value(json!({"error": "from_the_future", "extra": 1})).unwrap();
        assert_eq!(bin, BinError::Unknown);
        assert_eq!(bin.to_string(), said);
        let reason: SkipReason = serde_json::from_value(json!("from_the_future")).unwrap();
        assert_eq!(reason, SkipReason::Unknown);
        // A whole status with such an error is still a status.
        let status: ImportStatus = serde_json::from_value(json!({
            "state": "failed",
            "error": {"error": "from_the_future"},
            "progress": null,
        }))
        .unwrap();
        assert_eq!(
            status,
            ImportStatus::Failed {
                error: ImportError::Unknown,
                progress: None
            }
        );
        // The tags it does know are not swallowed.
        let known: BinError = serde_json::from_value(json!({"error": "job_running"})).unwrap();
        assert_eq!(known, BinError::JobRunning);
    }

    #[test]
    fn a_restore_of_what_is_not_purged_says_so_and_round_trips() {
        let id = the_id();
        let error = ImportError::NotPurged { recording: id };
        round_trip(&error);
        assert_eq!(
            error.to_string(),
            format!("the recording {id} is not purged (any more); there is nothing to restore")
        );
    }

    #[test]
    fn the_skipped_chains_and_the_restored_recording_ride_the_status_and_are_absent_from_an_older_node(
    ) {
        let id = the_id();
        let skipped = vec![
            SkippedChain {
                first_part: "260314_0002.wav".into(),
                recording: id,
                reason: SkipReason::Binned,
            },
            SkippedChain {
                first_part: "260314_0005.wav".into(),
                recording: id,
                reason: SkipReason::Purged,
            },
        ];
        let mut busy = progress();
        busy.skipped = skipped.clone();
        busy.restoring = Some(id);
        round_trip(&busy);
        let json = serde_json::to_value(&busy).unwrap();
        assert_eq!(
            json["skipped"][1],
            json!({"first_part": "260314_0005.wav", "recording": id, "reason": "purged"})
        );
        assert_eq!(json["restoring"], json!(id));
        assert_eq!(ImportStatus::Running(busy.clone()).restoring(), Some(id));
        assert_eq!(ImportStatus::Idle.restoring(), None);
        assert_eq!(ImportStatus::Running(progress()).restoring(), None);
        assert_eq!(
            ImportStatus::Failed {
                error: ImportError::CardRemoved,
                progress: Some(busy.clone()),
            }
            .restoring(),
            Some(id)
        );
        // A node from before both says nothing of them: no skip, an import.
        let mut old = json;
        old.as_object_mut().unwrap().remove("skipped");
        old.as_object_mut().unwrap().remove("restoring");
        let read: ImportProgress = serde_json::from_value(old).unwrap();
        assert_eq!((read.skipped, read.restoring), (vec![], None));
        // The same for a summary.
        let summary = ImportSummary {
            device: device(),
            device_name: "DR-40X".into(),
            takes_done: 2,
            takes_known: 0,
            bytes_done: ByteSize::new(1),
            failed: vec![],
            conflicts: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            finished_at: "2026-12-02T12:00:00Z".parse().unwrap(),
            last_done: None,
            selection: None,
            skipped,
            restoring: Some(id),
        };
        round_trip(&summary);
        assert_eq!(
            ImportStatus::Finished(summary.clone()).restoring(),
            Some(id)
        );
        let mut old = serde_json::to_value(&summary).unwrap();
        old.as_object_mut().unwrap().remove("skipped");
        old.as_object_mut().unwrap().remove("restoring");
        let read: ImportSummary = serde_json::from_value(old).unwrap();
        assert_eq!((read.skipped, read.restoring), (vec![], None));
    }

    #[test]
    fn an_older_node_refuses_bin_and_restore_and_never_misreads_them() {
        let id = the_id();
        for (request, name) in [
            (RecordingsRequest::Bin { id }, "Bin"),
            (RecordingsRequest::Restore { id }, "Restore"),
        ] {
            let json = serde_json::to_value(&request).unwrap();
            let error = serde_json::from_value::<PreBinRecordingsRequest>(json).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("unknown variant `{name}`")),
                "{error}"
            );
        }
        // What that node does read is unchanged, so the model is the node's.
        for old in [
            json!({"op": "StartImport"}),
            json!({"op": "StartImportRecording", "take": "260302_0090.wav"}),
            json!({"op": "GetImportStatus"}),
            json!({"op": "StopImport"}),
            json!({"op": "SetMetadata", "id": id, "fields": {"title": "Friday night"}}),
            serde_json::to_value(render_request()).unwrap(),
            json!({"op": "GetRenderStatus"}),
            json!({"op": "StopRender"}),
        ] {
            serde_json::from_value::<PreBinRecordingsRequest>(old.clone()).unwrap();
            serde_json::from_value::<RecordingsRequest>(old).unwrap();
        }
    }

    /// The requests of the last released node, from before the purge, as that node's serde reads
    /// them: it has the bin and the restore, and neither `Purge` nor `EmptyBin`.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "op")]
    #[allow(dead_code)]
    enum PrePurgeRecordingsRequest {
        StartImport {
            #[serde(default)]
            device: Option<DeviceRef>,
        },
        GetImportStatus,
        StopImport,
        Bin {
            id: RecordingId,
        },
        Restore {
            id: RecordingId,
        },
    }

    #[test]
    fn purge_and_empty_are_requests_of_their_own_and_an_older_node_refuses_them() {
        let id = the_id();
        assert_eq!(
            serde_json::to_value(RecordingsRequest::Purge { id }).unwrap(),
            json!({"op": "Purge", "id": id})
        );
        assert_eq!(
            serde_json::to_value(RecordingsRequest::EmptyBin).unwrap(),
            json!({"op": "EmptyBin"})
        );
        round_trip(&RecordingsRequest::Purge { id });
        round_trip(&RecordingsRequest::EmptyBin);
        assert!(serde_json::from_value::<RecordingsRequest>(json!({"op": "Purge"})).is_err());
        assert!(!RecordingsRequest::Purge { id }.is_render());
        assert!(!RecordingsRequest::EmptyBin.is_render());
        for (request, name) in [
            (RecordingsRequest::Purge { id }, "Purge"),
            (RecordingsRequest::EmptyBin, "EmptyBin"),
        ] {
            let json = serde_json::to_value(&request).unwrap();
            let error = serde_json::from_value::<PrePurgeRecordingsRequest>(json).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("unknown variant `{name}`")),
                "{error}"
            );
        }
        // What that node does read is unchanged.
        for old in [
            json!({"op": "StartImport"}),
            json!({"op": "Bin", "id": id}),
            json!({"op": "Restore", "id": id}),
        ] {
            serde_json::from_value::<PrePurgeRecordingsRequest>(old.clone()).unwrap();
            serde_json::from_value::<RecordingsRequest>(old).unwrap();
        }
    }

    #[test]
    fn adopting_a_capture_names_the_session_and_every_refusal_round_trips() {
        let session: SessionId = "20261205T101500Z".parse().unwrap();
        let request = RecordingsRequest::AdoptCapture {
            session: session.clone(),
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"op": "AdoptCapture", "session": "20261205T101500Z"})
        );
        round_trip(&request);
        assert!(!request.is_render());
        // A node from before it cannot parse it, and refuses it instead of reading another.
        let error = serde_json::from_value::<PrePurgeRecordingsRequest>(
            serde_json::to_value(&request).unwrap(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("unknown variant `AdoptCapture`"));
        assert!(serde_json::from_value::<RecordingsRequest>(
            json!({"op": "AdoptCapture", "session": "../etc"})
        )
        .is_err());

        round_trip(&RecordingsResponse::CaptureAdopting {
            session: session.clone(),
        });
        for error in [
            AdoptError::NotFound {
                session: session.clone(),
            },
            AdoptError::StillRecording {
                session: session.clone(),
            },
            AdoptError::AlreadyAdopted {
                session: session.clone(),
                recording: the_id(),
            },
            AdoptError::JobRunning,
            AdoptError::Failed {
                message: "no manifest".into(),
            },
            AdoptError::LibraryUnavailable {
                message: "the library: timed out".into(),
            },
        ] {
            round_trip(&RecordingsResponse::AdoptRefused {
                error: error.clone(),
            });
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn listing_the_pending_captures_is_a_request_of_its_own_and_its_answer_says_the_state() {
        let request = RecordingsRequest::ListPendingCaptures;
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"op": "ListPendingCaptures"})
        );
        round_trip(&request);
        assert!(!request.is_render());
        // A node from before it cannot parse it, and refuses it instead of reading another.
        let error = serde_json::from_value::<PrePurgeRecordingsRequest>(
            serde_json::to_value(&request).unwrap(),
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("unknown variant `ListPendingCaptures`"));

        let answer = RecordingsResponse::PendingCaptures {
            sessions: vec![
                PendingCapture {
                    session: "20261205T101500Z".parse().unwrap(),
                    state: PendingState::Saving,
                    started_at: Some("2026-12-05T10:15:00Z".parse().unwrap()),
                },
                PendingCapture {
                    session: "20261205T120000Z".parse().unwrap(),
                    state: PendingState::Waiting,
                    started_at: None,
                },
            ],
        };
        round_trip(&answer);
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            json!({"op": "PendingCaptures", "sessions": [
                {"session": "20261205T101500Z", "state": "saving",
                 "started_at": "2026-12-05T10:15:00Z"},
                {"session": "20261205T120000Z", "state": "waiting", "started_at": null},
            ]})
        );
        // A session that failed says why, flat beside its state.
        let failed = RecordingsResponse::PendingCaptures {
            sessions: vec![PendingCapture {
                session: "20261205T101500Z".parse().unwrap(),
                state: PendingState::Failed {
                    reason: "not enough space".into(),
                },
                started_at: None,
            }],
        };
        round_trip(&failed);
        assert_eq!(
            serde_json::to_value(&failed).unwrap(),
            json!({"op": "PendingCaptures", "sessions": [
                {"session": "20261205T101500Z", "state": "failed",
                 "reason": "not enough space", "started_at": null},
            ]})
        );
    }

    #[test]
    fn the_answers_to_purge_and_empty_say_what_was_freed_and_round_trip() {
        let id = the_id();
        let purged = RecordingsResponse::Purged {
            id,
            totals: PurgeTotals {
                freed: ByteSize::new(2_000_000_000),
                takes_deleted: 3,
                takes_kept_shared: 1,
            },
        };
        let emptied = RecordingsResponse::BinEmptied {
            recordings: 2,
            totals: PurgeTotals {
                freed: ByteSize::new(5),
                takes_deleted: 4,
                takes_kept_shared: 0,
            },
        };
        round_trip(&purged);
        round_trip(&emptied);
        assert_eq!(
            serde_json::to_value(&purged).unwrap(),
            json!({
                "op": "Purged",
                "id": id,
                "freed": serde_json::to_value(ByteSize::new(2_000_000_000)).unwrap(),
                "takes_deleted": 3,
                "takes_kept_shared": 1
            })
        );
        // The totals sit flat in the answer, as the fields did before they were a type.
        assert_eq!(
            serde_json::to_value(&emptied).unwrap(),
            json!({
                "op": "BinEmptied",
                "recordings": 2,
                "freed": serde_json::to_value(ByteSize::new(5)).unwrap(),
                "takes_deleted": 4,
                "takes_kept_shared": 0
            })
        );
        // A refusal is the bin's: nothing was deleted.
        for error in [
            BinError::NotBinned { id },
            BinError::JobRunning,
            BinError::PurgeFailed {
                recording: id,
                done: 0,
                message: "cannot delete a take: permission denied".into(),
            },
        ] {
            round_trip(&RecordingsResponse::BinRefused { error });
        }
        assert_eq!(
            BinError::PurgeFailed {
                recording: id,
                done: 0,
                message: "disk gone".into()
            }
            .to_string(),
            format!("the purge of the recording {id} did not finish: disk gone; run it again")
        );
        assert_eq!(
            BinError::PurgeFailed {
                recording: id,
                done: 2,
                message: "disk gone".into()
            }
            .to_string(),
            format!(
                "the purge of the recording {id} did not finish: disk gone; 2 recordings were purged before it; run it again"
            )
        );
        // `done` is absent from a node that does not say.
        assert!(matches!(
            serde_json::from_value::<BinError>(
                json!({"error": "purge_failed", "recording": id, "message": "x"})
            )
            .unwrap(),
            BinError::PurgeFailed { done: 0, .. }
        ));
        assert_eq!(
            BinError::JobRunning.to_string(),
            "an import, a render or a purge is running; try again when it has ended"
        );
    }

    #[test]
    fn the_totals_add_up_and_the_bin_busy_refusals_name_the_bin() {
        let mut total = PurgeTotals::none();
        assert!(!total.removed_anything());
        total.add(PurgeTotals {
            freed: ByteSize::new(5),
            takes_deleted: 1,
            takes_kept_shared: 2,
        });
        total.add(PurgeTotals {
            freed: ByteSize::new(7),
            takes_deleted: 0,
            takes_kept_shared: 1,
        });
        assert_eq!(
            total,
            PurgeTotals {
                freed: ByteSize::new(12),
                takes_deleted: 1,
                takes_kept_shared: 3,
            }
        );
        assert!(total.removed_anything());
        round_trip(&ImportError::BinBusy);
        round_trip(&RenderError::BinBusy);
        assert_eq!(ImportError::BinBusy.to_string(), BIN_BUSY);
        assert_eq!(RenderError::BinBusy.to_string(), BIN_BUSY);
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

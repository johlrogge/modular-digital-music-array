//! Adopting a capture session into the recordings layer (ADR-044 §3, slice S3).
//!
//! mdma-capture records WAV parts and a manifest into a spool directory and states no facts
//! (ADR-039 §1.5: this service is the only writer of the layer). The spool is a hand-off, like a
//! card in the recorder's slot: a session that is `Finished` (or `Interrupted`, repaired after a
//! crash) is taken in here.
//!
//! For each part, in manifest order, the crash order of the card import (ADR-039 §5.3, the
//! `take_store` calls it makes): stage the WAV, encode and verify it, rename the take into
//! `takes/`, and only then state the take (`recordings.take`, `recordings.imported` with the
//! part's name). Once every take is stated, the recording is stated directly, no chain guessing:
//! its parts in manifest order, its origin (the capture input's device, profile `mdma-capture`)
//! and when it was recorded, in one batch. Only then are the spool's WAVs deleted, and last the
//! session's directory.
//!
//! A crash leaves either the spool intact (and the next run does the part again: a take that is
//! stored and stated is found by the hash of its WAV and only its missing facts are written) or
//! the recording complete (the next run finds its takes and recording, clears the spool, and says
//! `AlreadyAdopted`). The batch that states the recording is atomic, so the recording is never
//! stated twice.
//!
//! Adopting holds the node's one job slot (`Job::Adopt`); recording never does.

mod registry;
pub mod worker;

#[cfg(test)]
mod tests;

use crate::import::library::{LibraryError, RecordingsLibrary};
#[cfg(test)]
use crate::import::worker::StepHook;
use crate::import::{Aborted, Step, StoreFactory};
use crate::known::{known_wavs, missing_blobs};
use crate::register::Mint;
use capture_protocol::SessionId;
use capture_session::{CaptureManifest, MANIFEST_FILE};
use chrono::{DateTime, NaiveDateTime, Utc};
use library_ipc_protocol::{RecordingInfo, TakeRow};
use music_facts::{OpaqueValueError, ServiceValue, Subject};
use music_primitives::{CanonicalHash, RecordingId};
use recordings_facts::{
    ImportRecord, RecordedReading, RecorderTime, RecordingOrigin, RecordingParts, RecordingsFact,
    SourceDevice, TakeInfo,
};
use recordings_protocol::{AdoptError, PendingCapture, PendingState};
use registry::InputRegistry;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use take_store::{Staged, StoreError, TakeStore};
use wav_parts::{PartInfo, SessionState};

/// The origin profile of every recording a capture makes.
pub const CAPTURE_PROFILE: &str = "mdma-capture";

/// A session read from the spool that is ready to be taken in.
pub struct Pending {
    session: SessionId,
    dir: PathBuf,
    manifest: CaptureManifest,
    device: SourceDevice,
    /// The recording the library states for it already, when some of its takes' files are
    /// missing: they are stored again and no second recording is stated.
    adopted: Option<RecordingId>,
}

/// What looking at a session found.
pub enum Prepared {
    /// Nothing is stated about it yet (or not all): to be run.
    Pending(Box<Pending>),
    /// Its takes and recording are stated already (and the spool is cleared).
    Adopted(RecordingId),
}

/// Why a run ended without a recording.
#[derive(Debug)]
pub enum Failure {
    Error(AdoptError),
    /// A test's hook stopped the run, as a crash would: nothing is cleaned up.
    Aborted,
}

impl From<AdoptError> for Failure {
    fn from(error: AdoptError) -> Self {
        Failure::Error(error)
    }
}

impl From<Aborted> for Failure {
    fn from(_: Aborted) -> Self {
        Failure::Aborted
    }
}

fn failed(cause: impl std::fmt::Display) -> AdoptError {
    AdoptError::Failed {
        message: cause.to_string(),
    }
}

fn library_failed(e: LibraryError) -> AdoptError {
    AdoptError::LibraryUnavailable {
        message: format!("the library: {e}"),
    }
}

/// The recording among `recordings` whose parts are `takes`, in order.
fn recording_of(recordings: &[RecordingInfo], takes: &[TakeRow]) -> Option<RecordingId> {
    recordings
        .iter()
        .find(|recording| {
            recording
                .parts
                .iter()
                .map(|part| &part.take)
                .eq(takes.iter().map(|row| &row.take))
        })
        .map(|recording| recording.id)
}

fn cannot_state(e: OpaqueValueError) -> AdoptError {
    failed(format!("cannot state the take: {e}"))
}

/// Takes capture sessions of the spool in.
pub struct Adopter {
    spool: PathBuf,
    open_store: StoreFactory,
    library: Arc<dyn RecordingsLibrary>,
    mint: Arc<dyn Mint>,
    inputs: InputRegistry,
    /// A hook of a test that sits at the steps of the run. Never set in production.
    #[cfg(test)]
    hook: Option<Arc<dyn StepHook>>,
}

impl Adopter {
    pub fn new(
        spool: PathBuf,
        inputs: PathBuf,
        open_store: StoreFactory,
        library: Arc<dyn RecordingsLibrary>,
        mint: Arc<dyn Mint>,
    ) -> Self {
        Self {
            spool,
            open_store,
            library,
            mint,
            inputs: InputRegistry::new(inputs),
            #[cfg(test)]
            hook: None,
        }
    }

    /// Stop the run at the steps `hook` says, as a crash would.
    #[cfg(test)]
    pub fn with_hook(mut self, hook: Arc<dyn StepHook>) -> Self {
        self.hook = Some(hook);
        self
    }

    #[cfg(test)]
    fn reached(&self, step: Step, name: &str) -> Result<(), Aborted> {
        match &self.hook {
            Some(hook) => hook.reached(step, name),
            None => Ok(()),
        }
    }

    #[cfg(not(test))]
    fn reached(&self, _: Step, _: &str) -> Result<(), Aborted> {
        Ok(())
    }

    /// The sessions the spool holds, by id: every directory with a manifest. A spool that does
    /// not exist (no capture package on this node) holds none.
    pub fn sessions(&self) -> Vec<SessionId> {
        let Ok(entries) = fs::read_dir(&self.spool) else {
            return Vec::new();
        };
        let mut sessions: Vec<SessionId> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().join(MANIFEST_FILE).is_file())
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect();
        sessions.sort();
        sessions
    }

    /// The sessions of the spool that are ended and not yet a recording, by id, with when each
    /// began, all `Waiting` (the supervisor knows which one runs): what `prepare` would take in,
    /// minus those whose recording the library states already (they are listed as recordings).
    /// Reads only: nothing is cleared, and an input with no device yet is not given one (a
    /// session of it cannot have been adopted).
    pub fn unadopted(&self) -> Result<Vec<PendingCapture>, AdoptError> {
        let mut unadopted = Vec::new();
        // Read once per scan: the registry, and (only if a session needs it) the recordings.
        let devices = self.inputs.known_devices().map_err(failed)?;
        let mut recordings: Option<Vec<RecordingInfo>> = None;
        for session in self.sessions() {
            let manifest_path = self.spool.join(session.as_str()).join(MANIFEST_FILE);
            let Ok(manifest) = CaptureManifest::read(&manifest_path) else {
                // Not readable: `prepare` says so when it is asked to adopt it.
                continue;
            };
            let parts = &manifest.session.parts;
            if manifest.session.state == SessionState::Recording || parts.is_empty() {
                continue;
            }
            if let Some(device) = devices.get(manifest.device.as_str()) {
                if let Some(matched) = self.matched_takes(parts, device)? {
                    if recordings.is_none() {
                        recordings =
                            Some(self.library.list_all_recordings().map_err(library_failed)?);
                    }
                    let all = recordings.as_deref().unwrap_or_default();
                    if recording_of(all, &matched).is_some() {
                        continue;
                    }
                }
            }
            unadopted.push(PendingCapture {
                started_at: started_at_utc(&manifest, &session),
                session,
                state: PendingState::Waiting,
            });
        }
        Ok(unadopted)
    }

    /// Look at `session`: whether it can be adopted, and if its facts are stated already, clear
    /// what the spool still holds of it. Cheap: no audio is read.
    pub fn prepare(&self, session: &SessionId) -> Result<Prepared, AdoptError> {
        let dir = self.spool.join(session.as_str());
        let manifest_path = dir.join(MANIFEST_FILE);
        if !manifest_path.is_file() {
            return Err(AdoptError::NotFound {
                session: session.clone(),
            });
        }
        let manifest = CaptureManifest::read(&manifest_path)
            .map_err(|e| failed(format!("cannot read the manifest of {session}: {e}")))?;
        if manifest.session.state == SessionState::Recording {
            return Err(AdoptError::StillRecording {
                session: session.clone(),
            });
        }
        let device = self
            .inputs
            .device_for(&manifest.device, &*self.mint)
            .map_err(failed)?;
        let mut pending = Pending {
            session: session.clone(),
            dir,
            manifest,
            device,
            adopted: None,
        };
        // The recording the library states for it already, if any: the one whose parts are the
        // takes imported from this session's parts.
        let found = match self.matched_takes(&pending.manifest.session.parts, &pending.device)? {
            Some(rows) => {
                let all = self.library.list_all_recordings().map_err(library_failed)?;
                recording_of(&all, &rows).map(|recording| (recording, rows))
            }
            None => None,
        };
        if let Some((recording, rows)) = found {
            // The spool is the only copy of a take whose file is not in the store: the facts
            // alone do not prove the audio (as `run` checks, by `missing_blobs`).
            let store = (self.open_store)()
                .map_err(|e| failed(format!("cannot open the take store: {e}")))?;
            let layout = store.layout();
            let missing = missing_blobs(&rows, |take, stored| layout.take(take, stored).exists());
            if missing.is_empty() {
                clear(&pending)?;
                return Ok(Prepared::Adopted(recording));
            }
            // Stated already, but not stored: run stores the parts again, and states no
            // second recording.
            pending.adopted = Some(recording);
        }
        if pending.manifest.session.parts.is_empty() {
            return Err(failed(format!("the session {session} holds no audio")));
        }
        Ok(Prepared::Pending(Box::new(pending)))
    }

    /// The takes imported from `parts` (by name, from the input's `device`), in manifest order;
    /// none if any part has no take yet.
    fn matched_takes(
        &self,
        parts: &[PartInfo],
        device: &SourceDevice,
    ) -> Result<Option<Vec<TakeRow>>, AdoptError> {
        if parts.is_empty() {
            return Ok(None);
        }
        let rows = self
            .library
            .list_takes(Some(device))
            .map_err(library_failed)?;
        let mut matched: Vec<TakeRow> = Vec::new();
        for part in parts {
            let imported = rows.iter().find(|row| {
                row.imports
                    .iter()
                    .any(|i| &i.device == device && i.original_name == part.name)
            });
            match imported {
                Some(row) => matched.push(row.clone()),
                None => return Ok(None),
            }
        }
        Ok(Some(matched))
    }

    /// Take the session in: every part stored and stated, then the recording, then the spool
    /// cleared. The recording's id.
    pub fn run(&self, pending: &Pending) -> Result<RecordingId, Failure> {
        let store =
            (self.open_store)().map_err(|e| failed(format!("cannot open the take store: {e}")))?;
        // What an earlier run that did not finish left behind.
        store
            .sweep()
            .map_err(|e| failed(format!("cannot clear the staging area: {e}")))?;
        let everything = self.library.list_takes(None).map_err(library_failed)?;
        let layout = store.layout();
        let missing = missing_blobs(&everything, |take, stored| {
            layout.take(take, stored).exists()
        });
        let wavs = known_wavs(&everything);
        let held = Held {
            rows: &everything,
            wavs: &wavs,
            missing: &missing,
        };

        let mut takes = Vec::new();
        for part in &pending.manifest.session.parts {
            takes.push(self.take_part(pending, part, &store, &held)?);
        }
        let id = match pending.adopted {
            Some(id) => id,
            None => self.state_recording(pending, takes)?,
        };
        self.reached(Step::RecordingFactsWritten, pending.session.as_str())?;
        clear(pending)?;
        Ok(id)
    }

    /// Stage, store and state the take of one part. The hash of the staged WAV says whether the
    /// library holds this audio already (a run that stopped after stating the take).
    fn take_part(
        &self,
        pending: &Pending,
        part: &PartInfo,
        store: &TakeStore,
        held: &Held,
    ) -> Result<CanonicalHash, Failure> {
        let name = part.name.as_str();
        let path = pending.dir.join(name);
        let cannot = |what: &str, e: &dyn std::fmt::Display| failed(format!("{name}: {what}: {e}"));
        let meta = fs::metadata(&path).map_err(|e| cannot("cannot read the part", &e))?;
        // The copy and the encode in `staging/` need about three times the part.
        let free = store
            .available()
            .map_err(|e| failed(format!("cannot tell how much space is free: {e}")))?;
        if meta.len().saturating_mul(3) > free.bytes() {
            return Err(failed(format!(
                "{name}: not enough space to take it in: {} free, {} needed",
                free,
                storage_primitives::ByteSize::new(meta.len().saturating_mul(3))
            ))
            .into());
        }
        let file = File::open(&path).map_err(|e| cannot("cannot open the part", &e))?;
        let staged = store
            .stage(file, meta.len(), &|| false, &mut |_| {})
            .map_err(|e| cannot("cannot copy the part", &e))?;
        self.reached(Step::Staged, name)?;

        let record = ImportRecord {
            device: pending.device,
            original_name: name.to_string(),
            file_len: meta.len(),
            data_size: part.data_bytes,
            modified: modified_of(&meta),
            edited: false,
            head_sha256: staged.head_sha256.clone(),
            tail_sha256: staged.tail_sha256.clone(),
            imported_at: self.mint.now(),
        };

        // The library holds a take of this very audio, and its blob is there: a run that was cut
        // off after stating it. Only what is missing is stated.
        let stored_already = held
            .wavs
            .get(&staged.content_hash)
            .filter(|take| !held.missing.contains(*take))
            .cloned();
        let (take, mut facts) = match stored_already {
            Some(take) => (take, Vec::new()),
            None => {
                let stored = store
                    .store(&staged)
                    .map_err(|e| self.store_failed(store, &staged, name, &e))?;
                // The same audio comes out as another take: the encoder is not the one that
                // made the take the library holds.
                if let Some(old) = held.wavs.get(&staged.content_hash) {
                    if *old != stored.take {
                        discard(store, &staged);
                        return Err(failed(format!(
                            "{name}: {}",
                            recordings_protocol::ENCODER_CHANGED
                        ))
                        .into());
                    }
                }
                self.reached(Step::Stored, name)?;
                let info: &TakeInfo = &stored.info;
                (
                    stored.take.clone(),
                    vec![info.encode().map_err(cannot_state)?],
                )
            }
        };
        if !held.imported(&take, &pending.device, name) {
            facts.push(record.encode().map_err(cannot_state)?);
        }
        if !facts.is_empty() {
            self.library
                .write(Subject::Content(take.clone()), facts)
                .map_err(library_failed)?;
        }
        self.reached(Step::TakeFactsWritten, name)?;
        discard(store, &staged);
        Ok(take)
    }

    fn store_failed(
        &self,
        store: &TakeStore,
        staged: &Staged,
        name: &str,
        error: &StoreError,
    ) -> AdoptError {
        discard(store, staged);
        failed(format!("{name}: cannot store the take: {error}"))
    }

    /// State the recording: its parts, in manifest order, its origin and when it was recorded.
    fn state_recording(
        &self,
        pending: &Pending,
        takes: Vec<CanonicalHash>,
    ) -> Result<RecordingId, AdoptError> {
        let encode = |e: OpaqueValueError| failed(format!("cannot state the recording: {e}"));
        let mut facts: Vec<ServiceValue> = vec![
            RecordingParts(takes).encode().map_err(encode)?,
            RecordingOrigin {
                device: pending.device,
                device_name: pending.manifest.device.to_string(),
                profile: CAPTURE_PROFILE.to_string(),
                continuation_missing: false,
            }
            .encode()
            .map_err(encode)?,
        ];
        if let Some(started) = started_at(pending) {
            facts.push(
                RecordedReading::At(RecorderTime::new(started))
                    .encode()
                    .map_err(encode)?,
            );
        }
        let id = self.mint.recording_id();
        self.library
            .write(Subject::Recording(id), facts)
            .map_err(library_failed)?;
        Ok(id)
    }
}

/// What the library holds, as one run asked for it.
struct Held<'a> {
    rows: &'a [TakeRow],
    wavs: &'a HashMap<CanonicalHash, CanonicalHash>,
    missing: &'a HashSet<CanonicalHash>,
}

impl Held<'_> {
    /// Whether `take` has an import record of the part `name` from `device`.
    fn imported(&self, take: &CanonicalHash, device: &SourceDevice, name: &str) -> bool {
        self.rows.iter().any(|row| {
            &row.take == take
                && row
                    .imports
                    .iter()
                    .any(|i| &i.device == device && i.original_name == name)
        })
    }
}

/// When the session began, on the node's clock: the manifest's time, else the one its id (the
/// UTC time of the start) says.
fn started_at(pending: &Pending) -> Option<NaiveDateTime> {
    started_at_utc(&pending.manifest, &pending.session).map(|at| at.naive_utc())
}

/// [`started_at`] as an instant.
fn started_at_utc(manifest: &CaptureManifest, session: &SessionId) -> Option<DateTime<Utc>> {
    manifest.session.started_at.or_else(|| {
        NaiveDateTime::parse_from_str(session.as_str(), "%Y%m%dT%H%M%SZ")
            .ok()
            .map(|at| at.and_utc())
    })
}

/// When the file was last written, as a reading of the clock without a zone.
fn modified_of(meta: &fs::Metadata) -> RecorderTime {
    let modified: DateTime<Utc> = meta
        .modified()
        .map_or_else(|_| DateTime::UNIX_EPOCH, DateTime::from);
    RecorderTime::new(modified.naive_utc())
}

fn discard(store: &TakeStore, staged: &Staged) {
    if let Err(e) = store.discard(staged) {
        tracing::warn!(error = %e, "cannot remove a staged copy; the sweep will");
    }
}

/// Delete what the spool holds of a session whose takes are proved and stated: the parts, then
/// the manifest, then the session's directory if nothing else is in it. A file nobody adopted
/// (capture's repair leaves what it does not recognise) is never deleted: the directory stays,
/// and with no manifest the sweep does not see it as a session.
fn clear(pending: &Pending) -> Result<(), AdoptError> {
    let cannot = |what: &Path, e: std::io::Error| {
        failed(format!(
            "the session {} is adopted but {} cannot be removed: {e}",
            pending.session,
            what.display()
        ))
    };
    let parts = pending
        .manifest
        .session
        .parts
        .iter()
        .map(|p| p.name.as_str());
    for name in parts.chain([MANIFEST_FILE]) {
        let path = pending.dir.join(name);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(cannot(&path, e)),
            _ => {}
        }
    }
    match fs::remove_dir(&pending.dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
            tracing::warn!(
                path = %pending.dir.display(),
                "the session is adopted; the directory holds other files and stays"
            );
            Ok(())
        }
        Err(e) => Err(cannot(&pending.dir, e)),
    }
}

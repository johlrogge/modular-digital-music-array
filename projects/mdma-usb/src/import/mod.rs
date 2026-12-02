//! Importing a recorder's card (ADR-039 §3, §4, §6.5; slice 3b.3c).
//!
//! [`Importer::run_once`] is one import, synchronous: it takes a read-only lease on the card for
//! the whole run, plans what to copy from the card and what the library already holds, and then
//! takes the card's files one by one through the crash order of the brief:
//!
//! 1. re-stat the card file (length, modification time, and the medium's `diskseq`), copy it into
//!    `staging/` hashing as it goes (`stage`);
//! 2. a WAV the library holds a take of already (from any card) is not stored again: it only gets
//!    one more import record;
//! 3. otherwise encode, verify and move the take into `takes/` (`store`);
//! 4. state the take (`recordings.take`, then `recordings.imported`) in one batch;
//! 5. state the recording's parts (and, the first time, its origin and when it was recorded) in
//!    one batch;
//! 6. remove what is left of the take in `staging/`.
//!
//! A crash at any point leaves facts that the planner reads as "not done yet" and at most files
//! in `staging/`, which the next run's sweep removes: re-running finishes the job. Nothing is
//! stated about a take before its file is in `takes/`, and a recording only ever grows.
//!
//! A part that cannot be imported (its file changed, or could not be stated) stops its own chain
//! for this run and the run goes on with the next chain. A problem with the machine or the
//! library (no `flac`, a full disk, the library down, a copy that does not match what the encoder
//! read) and a card that went away stop the run. Nothing is retried by itself.

pub mod control;
#[cfg_attr(not(test), expect(dead_code, reason = "wired in 3b.4e step 2.4"))]
mod handoff;
pub mod library;
pub mod worker;

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use crate::hardware::{Hardware, MountError, Mounts};
use crate::known::{known_takes, known_wavs};
use crate::register::Mint;
use crate::table::DeviceTable;
use control::{Cancel, ImportControl};
use device_registry::read_marker;
use library::{LibraryError, RecordingsLibrary};
use library_ipc_protocol::{RecordingInfo, TakeRow};
use music_facts::{OpaqueValueError, ServiceValue, Subject};
use music_primitives::{CanonicalHash, RecordingId};
use recorder_import::{
    decide_parts, plan_import, scan_card, space_needed, Assignment, CardFile, ChainRules,
    PartAction, PartsDecision, PlannedChain, PlannedPart, RecorderProfile,
};
use recordings_facts::{
    ImportRecord, RecordedReading, RecordingOrigin, RecordingParts, RecordingsFact, SourceDevice,
    StoredAs, TakeInfo,
};
use recordings_protocol::{
    ChainConflict, CurrentTake, DoneTake, ImportError, ImportProgress, ImportStatus, ImportSummary,
    Phase, TakeFailure,
};
use removable_media::{DiskSeq, KernelName};
use retry::{Clock, RealClock};
use std::collections::HashMap;
use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use storage_primitives::ByteSize;
use take_store::{timed, PhaseTiming, StageError, Staged, StoreError, TakeStore};
use usb_protocol::{DeviceId, Role};

/// The medium to import from, as it was looked at when the import was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportTarget {
    /// The partition holding the card's files.
    pub device: KernelName,
    /// The reader it is in: what the poll thread watches.
    pub disk: KernelName,
    /// Which medium that was. The import is for this one only.
    pub diskseq: DiskSeq,
    /// The id its marker carries.
    pub id: DeviceId,
    /// The name it is registered under.
    pub name: String,
}

/// The points of a take's import at which a test can stop the run, as a crash would. Each is
/// reported after the work it names is done.
///
/// `stage` and `store` are one call each, so `Copied` and `Staged` leave the disk as it is
/// (the copy is in `staging/`), as do `Encoded` and `Stored` (the take is in `takes/`): they are
/// separate steps because the importer does separate things there (check the file and the
/// medium again and decide on dedup; encode and promote), and a test can name either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The card file is in `staging/` as a complete WAV.
    Copied,
    /// The file and the medium are as they were listed, and whether the take is new is decided.
    Staged,
    /// The WAV was encoded to FLAC and the FLAC verified (not for a WAV that is kept as it is).
    Encoded,
    /// The take is in `takes/`.
    Stored,
    /// `recordings.take` and `recordings.imported` are written.
    TakeFactsWritten,
    /// `recordings.parts` (and origin and recorded) are written.
    RecordingFactsWritten,
}

/// A hook asked the run to stop as a crash would: nothing is cleaned up.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aborted;

/// What one take cost, from its copy to its recording's facts written: each phase in the order it
/// ran (the store's `copy`, the encoder's phases, `sync_flac`, `promote`, then `take_facts` and
/// `recording_facts`; the encoder's parallel checks overlap, each with its own duration) and the
/// whole. All of it is logged as the take completes.
#[derive(Debug, Clone, PartialEq)]
pub struct TakeRecord {
    /// The file name on the card.
    pub name: String,
    pub stored: StoredAs,
    /// The bytes copied from the card.
    pub bytes: u64,
    pub phases: Vec<PhaseTiming>,
    /// From before the take's copy to after its facts: the clock's, not the phases' sum.
    pub total: Duration,
}

impl TakeRecord {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            stored: StoredAs::Flac,
            bytes: 0,
            phases: Vec::new(),
            total: Duration::ZERO,
        }
    }

    /// The take's cost in the log: a line for each phase, and one for the whole.
    fn log(&self) {
        let seconds = |d: Duration| (d.as_secs_f64() * 1000.0).round() / 1000.0;
        let rate = |bytes: u64, d: Duration| {
            let secs = d.as_secs_f64();
            (secs > 0.0).then(|| (bytes as f64 / 1e5 / secs).round() / 10.0)
        };
        for phase in &self.phases {
            tracing::info!(
                take = %self.name,
                phase = phase.phase,
                seconds = seconds(phase.elapsed),
                mb_per_s = phase.mb_per_s().map(|r| (r * 10.0).round() / 10.0),
                "take phase"
            );
        }
        tracing::info!(
            take = %self.name,
            phase = "total",
            stored = self.stored.extension(),
            bytes = self.bytes,
            seconds = seconds(self.total),
            mb_per_s = rate(self.bytes, self.total),
            "take imported"
        );
    }
}

/// Who is told how the import goes. The one in production keeps the status the socket answers
/// from; a test's can also stop the run at a [`Step`].
pub trait Observer {
    /// The progress changed.
    fn progress(&mut self, progress: &ImportProgress);

    /// A take is complete: what it cost.
    fn take_done(&mut self, record: &TakeRecord) {
        let _ = record;
    }

    /// `step` of the take `take` (its file name) is reached. `Err(Aborted)` ends the run on the
    /// spot, as a crash would.
    fn reached(&mut self, step: Step, take: &str) -> Result<(), Aborted> {
        let _ = (step, take);
        Ok(())
    }
}

/// Why a run ends before the end of the plan.
#[derive(Debug)]
enum Stop {
    Cancelled(Cancel),
    Error(ImportError),
    Aborted,
}

impl From<Aborted> for Stop {
    fn from(_: Aborted) -> Self {
        Stop::Aborted
    }
}

/// Why one part was not imported.
#[derive(Debug)]
enum PartError {
    /// This part cannot be imported now: its chain stops for this run and the run goes on.
    Failed(String),
    Stop(Stop),
}

impl From<Stop> for PartError {
    fn from(stop: Stop) -> Self {
        PartError::Stop(stop)
    }
}

impl From<Aborted> for PartError {
    fn from(aborted: Aborted) -> Self {
        PartError::Stop(aborted.into())
    }
}

/// Whether the medium the import was started for is still in its reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Medium {
    Present,
    Gone,
    Changed,
}

/// What the run found out that the final status carries.
#[derive(Default)]
struct Run {
    progress: Option<ImportProgress>,
    conflicts: Vec<ChainConflict>,
}

/// What every part of a run shares.
struct Ctx<'a> {
    target: &'a ImportTarget,
    control: &'a ImportControl,
    root: &'a Path,
    profile: RecorderProfile,
    device: SourceDevice,
    device_name: &'a str,
    store: &'a TakeStore,
}

/// What the library holds that the run keeps current as it writes: which take has each WAV's
/// audio, which recordings hold each take, and each recording's parts.
struct Held {
    wavs: HashMap<CanonicalHash, CanonicalHash>,
    owners: HashMap<CanonicalHash, Vec<RecordingId>>,
    parts: HashMap<RecordingId, Vec<CanonicalHash>>,
}

impl Held {
    fn of(everything: &[TakeRow], recordings: &[RecordingInfo]) -> Self {
        Self {
            wavs: known_wavs(everything),
            owners: everything
                .iter()
                .map(|row| (row.take.clone(), row.recordings.clone()))
                .collect(),
            parts: recordings
                .iter()
                .map(|recording| {
                    (
                        recording.id,
                        recording.parts.iter().map(|p| p.take.clone()).collect(),
                    )
                })
                .collect(),
        }
    }

    /// `parts` were written as the parts of `id`.
    fn record(&mut self, id: RecordingId, parts: &[CanonicalHash]) {
        for take in parts {
            let owners = self.owners.entry(take.clone()).or_default();
            if !owners.contains(&id) {
                owners.push(id);
                owners.sort();
            }
        }
        self.parts.insert(id, parts.to_vec());
    }
}

/// A take that `import_part` stored (or found stored already).
struct Imported {
    take: CanonicalHash,
    /// What is left of it in `staging/`.
    staged: Staged,
    /// Its audio was stored already, from another name or card.
    deduped: bool,
    /// What it has cost so far: its recording's facts are still to come.
    cost: TakeRecord,
}

/// Which recording a chain belongs to as the run goes: the plan's assignment, until a part turns
/// out to be a take that a recording holds already.
struct ChainState {
    assignment: Assignment,
    /// The parts of the recording now (`Existing` only).
    current_parts: Vec<CanonicalHash>,
    /// The recording: given by the plan, found by a part, or minted when the first part is stated.
    recording: Option<RecordingId>,
}

impl ChainState {
    fn of(chain: &PlannedChain, held: &Held) -> Self {
        match &chain.assignment {
            Assignment::Existing(id) => Self {
                assignment: chain.assignment.clone(),
                current_parts: held
                    .parts
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| chain.current_parts.clone()),
                recording: Some(*id),
            },
            other => Self {
                assignment: other.clone(),
                current_parts: Vec::new(),
                recording: None,
            },
        }
    }

    /// `take`, stored before this run, is a part of this chain. If the chain has no recording yet
    /// it joins the recording that holds the take (several: a conflict); if it has one and the
    /// take is in another, that is a conflict. Returns the recordings in conflict, when it
    /// becomes one: the chain then states no more parts.
    fn adopt(&mut self, take: &CanonicalHash, held: &Held) -> Option<Vec<RecordingId>> {
        let owners = held.owners.get(take).cloned().unwrap_or_default();
        if owners.is_empty() || matches!(self.assignment, Assignment::Conflict(_)) {
            return None;
        }
        match self.recording {
            None => match owners.as_slice() {
                [only] => {
                    self.assignment = Assignment::Existing(*only);
                    self.current_parts = held.parts.get(only).cloned().unwrap_or_default();
                    self.recording = Some(*only);
                    None
                }
                _ => self.conflict(owners),
            },
            Some(mine) if owners.contains(&mine) => None,
            Some(mine) => {
                let mut all = owners;
                all.push(mine);
                self.conflict(all)
            }
        }
    }

    fn conflict(&mut self, mut recordings: Vec<RecordingId>) -> Option<Vec<RecordingId>> {
        recordings.sort();
        recordings.dedup();
        self.assignment = Assignment::Conflict(recordings.clone());
        Some(recordings)
    }
}

fn library_error(e: LibraryError) -> Stop {
    Stop::Error(ImportError::Library {
        message: e.to_string(),
    })
}

fn emit(observer: &mut dyn Observer, progress: &ImportProgress) {
    observer.progress(progress);
}

/// Tell the kernel the card file is read from start to end. It is a hint: a failure is only logged.
fn advise_sequential(file: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for as long as `file` is borrowed; offset and length 0 mean
    // the whole file.
    let error = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL) };
    if error != 0 {
        tracing::debug!(
            error = %std::io::Error::from_raw_os_error(error),
            "cannot advise sequential reads"
        );
    }
}

/// The importer: what it needs to do one import, none of it chosen by the card.
pub struct Importer<H> {
    mounts: Arc<Mounts<H>>,
    table: DeviceTable,
    open_store: StoreFactory,
    library: Arc<dyn RecordingsLibrary>,
    mint: Arc<dyn Mint>,
    /// The rules that join files into recordings, where a test does not want the profile's own.
    rules: Option<ChainRules>,
    /// Where the takes' timings come from: the wall clock in production.
    clock: Arc<dyn Clock + Send + Sync>,
}

/// Opens the take store (`TakeStore::open`: an idempotent making of `takes/` and `staging/`).
/// Done at the start of every run, so a store that cannot be opened fails that import and not the
/// service, which still lists devices and registers cards. Called once per run: the per-run
/// first-decision log of the CPU budget relies on it.
pub type StoreFactory = Box<dyn Fn() -> std::io::Result<TakeStore> + Send + Sync>;

impl<H: Hardware> Importer<H> {
    pub fn new(
        mounts: Arc<Mounts<H>>,
        table: DeviceTable,
        open_store: StoreFactory,
        library: Arc<dyn RecordingsLibrary>,
        mint: Arc<dyn Mint>,
    ) -> Self {
        Self {
            mounts,
            table,
            open_store,
            library,
            mint,
            rules: None,
            clock: Arc::new(RealClock::start()),
        }
    }

    /// Time the takes by `clock` (the store's own clock is set where the store is opened).
    #[cfg(test)]
    pub fn with_clock(mut self, clock: Arc<dyn Clock + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    /// Join files by `rules`, not by the profile's: a test groups a few kilobytes of audio.
    #[cfg(test)]
    pub fn with_rules(mut self, rules: ChainRules) -> Self {
        self.rules = Some(rules);
        self
    }

    /// The store, opened as a run opens it.
    #[cfg(test)]
    pub fn store(&self) -> TakeStore {
        (self.open_store)().expect("the store opens")
    }

    /// What time it is, as the node's mint says (a test's is fixed).
    pub fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.mint.now()
    }

    /// One import of the card `target` names, and how it ended. Leaves `staging/` empty (unless
    /// an `observer` aborted the run, which is what a crash does) and the card's lease dropped.
    pub fn run_once(
        &self,
        target: &ImportTarget,
        control: &ImportControl,
        observer: &mut dyn Observer,
    ) -> ImportStatus {
        let fail = |error: ImportError, progress: Option<ImportProgress>| ImportStatus::Failed {
            error,
            progress,
        };
        let store = match (self.open_store)() {
            Ok(store) => store,
            Err(e) => {
                return fail(
                    ImportError::Environment {
                        message: format!("cannot open the take store: {e}"),
                    },
                    None,
                )
            }
        };
        let mut run = Run::default();
        let result = self.execute(target, control, observer, &mut run, &store);
        let progress = run.progress;
        // A crash does not clean up after itself.
        if matches!(result, Err(Stop::Aborted)) {
            return fail(
                ImportError::Environment {
                    message: "the import was aborted by a test".to_string(),
                },
                progress,
            );
        }
        // The partial of a take that did not complete goes, whatever the reason.
        if let Err(e) = store.sweep() {
            tracing::warn!(error = %e, "cannot clear the staging area");
        }
        match (result, progress) {
            (Ok(()), Some(progress)) => ImportStatus::Finished(ImportSummary {
                device: progress.device,
                device_name: progress.device_name,
                takes_done: progress.takes_done,
                takes_known: progress.takes_known,
                bytes_done: progress.bytes_done,
                failed: progress.failed,
                conflicts: run.conflicts,
                started_at: progress.started_at,
                finished_at: self.mint.now(),
                last_done: progress.last_done,
            }),
            (Ok(()), None) => fail(
                ImportError::Environment {
                    message: "the import ended without a plan".to_string(),
                },
                None,
            ),
            (Err(Stop::Cancelled(Cancel::Stop)), Some(progress)) => ImportStatus::Stopped(progress),
            (Err(Stop::Cancelled(Cancel::Stop)), None) => ImportStatus::Idle,
            (Err(Stop::Cancelled(Cancel::CardRemoved)), progress) => {
                fail(ImportError::CardRemoved, progress)
            }
            (Err(Stop::Cancelled(Cancel::MediumChanged)), progress) => {
                fail(ImportError::MediumChanged, progress)
            }
            (Err(Stop::Error(error)), progress) => fail(error, progress),
            (Err(Stop::Aborted), _) => unreachable!("handled above"),
        }
    }

    fn execute(
        &self,
        target: &ImportTarget,
        control: &ImportControl,
        observer: &mut dyn Observer,
        run: &mut Run,
        store: &TakeStore,
    ) -> Result<(), Stop> {
        // The card is given back when this returns: declared before the lease, so it is dropped
        // after it. (The single-stage import reads the card for the whole run.)
        let _hold = control.hold_card();
        // What an earlier run that did not finish left behind.
        store.sweep().map_err(|e| {
            Stop::Error(ImportError::Environment {
                message: format!("cannot clear the staging area: {e}"),
            })
        })?;
        let registration = self
            .table
            .registry()
            .get(&target.id)
            .cloned()
            .ok_or_else(|| {
                Stop::Error(ImportError::NotRegistered {
                    device: target.name.clone(),
                })
            })?;
        let Role::Recordings { profile } = registration.role;

        // One lease for the whole run: the poll thread and status requests share the mount, and
        // nothing unmounts the card under a copy of hours.
        let lease = self
            .mounts
            .lease(&target.device, Some(target.diskseq))
            .map_err(|e| match e {
                MountError::BusyWithAnotherMedium { .. } => Stop::Error(ImportError::MediumChanged),
                other => Stop::Error(ImportError::Environment {
                    message: other.to_string(),
                }),
            })?;
        // The card in the reader carries the marker that was registered, not another's.
        if read_marker(lease.path()) != Some(target.id) {
            return Err(Stop::Error(ImportError::MarkerMismatch));
        }

        let ctx = Ctx {
            target,
            control,
            root: lease.path(),
            profile,
            device: SourceDevice::from(target.id),
            device_name: &target.name,
            store,
        };
        let scan = scan_card(ctx.root, profile)
            .map_err(|e| self.read_failure(target, profile.audio_dir(), &e))?;

        // What the library holds: this card's imports, every WAV from any card, the recordings.
        let ours = self
            .library
            .list_takes(Some(&ctx.device))
            .map_err(library_error)?;
        let everything = self.library.list_takes(None).map_err(library_error)?;
        let recordings = self.library.list_recordings().map_err(library_error)?;
        let known = known_takes(&ours, &ctx.device);
        let mut held = Held::of(&everything, &recordings);

        let rules = self.rules.unwrap_or_else(|| profile.rules());
        let plan = plan_import(&rules, &scan.files, &known, &held.parts);
        let need = space_needed(&plan);
        let free = store.available().map_err(|e| {
            Stop::Error(ImportError::Environment {
                message: format!("cannot tell how much space is free: {e}"),
            })
        })?;

        let copies: Vec<&CardFile> = plan.copies().collect();
        let mut progress = ImportProgress {
            device: target.id,
            device_name: target.name.clone(),
            takes_new: copies.len(),
            takes_known: plan
                .chains
                .iter()
                .flat_map(|chain| &chain.parts)
                .filter(|part| matches!(part.action, PartAction::Known(_)))
                .count(),
            takes_done: 0,
            bytes_total: ByteSize::new(copies.iter().map(|file| file.file_len).sum()),
            bytes_done: ByteSize::new(0),
            current: None,
            finishing: None,
            // A file that looks like a take and cannot be read is not imported, and is said.
            failed: scan
                .unreadable
                .iter()
                .map(|file| TakeFailure {
                    name: file.name.clone(),
                    cause: file.cause.clone(),
                })
                .collect(),
            started_at: self.mint.now(),
            last_done: None,
        };
        emit(observer, &progress);
        run.progress = Some(progress.clone());

        // Refused as a whole, before anything is copied: half a card is worse than none.
        if need > free {
            return Err(Stop::Error(ImportError::NotEnoughSpace { need, free }));
        }

        let outcome = self.carry_out(
            &ctx,
            &plan.chains,
            &mut progress,
            &mut held,
            &mut run.conflicts,
            observer,
        );
        run.progress = Some(progress);
        outcome
    }

    /// Import the chains, in order.
    fn carry_out(
        &self,
        ctx: &Ctx<'_>,
        chains: &[PlannedChain],
        progress: &mut ImportProgress,
        held: &mut Held,
        conflicts: &mut Vec<ChainConflict>,
        observer: &mut dyn Observer,
    ) -> Result<(), Stop> {
        let mut number = 0;
        for chain in chains {
            let first_part = chain.parts[0].file.name.file_name();
            let mut state = ChainState::of(chain, held);
            if let Assignment::Conflict(ids) = &chain.assignment {
                conflicts.push(ChainConflict {
                    first_part: first_part.clone(),
                    recordings: ids.clone(),
                });
            }
            let mut done: Vec<CanonicalHash> = Vec::new();
            for part in &chain.parts {
                if let Some(why) = ctx.control.cancelled() {
                    return Err(Stop::Cancelled(why));
                }
                let name = part.file.name.file_name();
                // What this take cost, and when it began: set once it is copied and stored.
                let mut cost: Option<(TakeRecord, Duration)> = None;
                let (take, staged, deduped) = match &part.action {
                    PartAction::Known(take) => (take.clone(), None, false),
                    PartAction::Copy => {
                        number += 1;
                        let began = self.clock.elapsed();
                        match self.import_part(ctx, part, number, progress, held, observer) {
                            Ok(imported) => {
                                cost = Some((imported.cost, began));
                                (imported.take, Some(imported.staged), imported.deduped)
                            }
                            Err(PartError::Failed(cause)) => {
                                tracing::warn!(%name, %cause, "take not imported");
                                progress.failed.push(TakeFailure { name, cause });
                                progress.current = None;
                                emit(observer, progress);
                                // This chain stops here for this run, so that what is stated of
                                // its recording has no gap; the next chain goes on.
                                break;
                            }
                            Err(PartError::Stop(stop)) => return Err(stop),
                        }
                    }
                };
                // A take that is stored already says which recording the chain belongs to.
                if deduped {
                    if let Some(conflict) = state.adopt(&take, held) {
                        conflicts.push(ChainConflict {
                            first_part: first_part.clone(),
                            recordings: conflict,
                        });
                    }
                }
                done.push(take.clone());
                match decide_parts(&state.assignment, &state.current_parts, &done) {
                    PartsDecision::Write(parts) => {
                        let (written, timing) =
                            timed(&*self.clock, "recording_facts", None, || {
                                self.write_recording(
                                    ctx,
                                    chain,
                                    &mut state.recording,
                                    parts.clone(),
                                )
                            });
                        let id = written?;
                        if let Some((record, _)) = &mut cost {
                            record.phases.push(timing);
                        }
                        held.record(id, &parts);
                        state.assignment = Assignment::Existing(id);
                        state.current_parts = parts;
                        observer.reached(Step::RecordingFactsWritten, &name)?;
                    }
                    PartsDecision::Nothing => {}
                    // The chain contradicts its recording (a take twice, or parts that are not
                    // the recording's in order): stating them would be wrong, and leaving them
                    // out silently would lose a take. It is a conflict, said now and on every
                    // run, since the same files give the same decision.
                    PartsDecision::Diverged => {
                        let mut involved: Vec<RecordingId> = state.recording.into_iter().collect();
                        involved.extend(held.owners.get(&take).cloned().unwrap_or_default());
                        if let Some(recordings) = state.conflict(involved) {
                            conflicts.push(ChainConflict {
                                first_part: first_part.clone(),
                                recordings,
                            });
                        }
                    }
                }
                if let Some(staged) = staged {
                    if let Err(e) = ctx.store.discard(&staged) {
                        tracing::warn!(error = %e, "cannot remove a staged copy; the sweep will");
                    }
                    progress.takes_done += 1;
                }
                if let Some((mut record, began)) = cost {
                    record.total = self.clock.elapsed().saturating_sub(began);
                    progress.last_done = Some(DoneTake {
                        name: record.name.clone(),
                        stored: record.stored,
                        bytes: ByteSize::new(record.bytes),
                        seconds: record.total.as_secs_f64().round() as u64,
                        // Filled in by the two-stage importer (slice 3b.4e step 2.4).
                        finish_seconds: None,
                        budget: None,
                    });
                    record.log();
                    observer.take_done(&record);
                }
                progress.current = None;
                emit(observer, progress);
            }
        }
        Ok(())
    }

    /// Copy, check, store and state one take. Returns the take and what is left of it in
    /// `staging/` to remove once its recording is stated, and what it has cost so far.
    fn import_part(
        &self,
        ctx: &Ctx<'_>,
        part: &PlannedPart,
        number: usize,
        progress: &mut ImportProgress,
        held: &mut Held,
        observer: &mut dyn Observer,
    ) -> Result<Imported, PartError> {
        let file = &part.file;
        let name = file.name.file_name();
        let mut cost = TakeRecord::new(&name);
        let path = ctx.root.join(ctx.profile.audio_dir()).join(&name);
        self.check_card_file(ctx, file, &path, &name)?;

        let base = progress.bytes_done;
        let total = ByteSize::new(file.file_len);
        let current = |phase| {
            Some(CurrentTake {
                number,
                name: name.clone(),
                phase,
                bytes: None,
            })
        };
        progress.current = current(Phase::Copying {
            done: ByteSize::new(0),
            total,
        });
        emit(observer, progress);

        let source = File::open(&path)
            .map_err(|e| PartError::from(self.read_failure(ctx.target, &name, &e)))?;
        advise_sequential(&source);
        let staged = {
            let cancel = || ctx.control.cancelled().is_some();
            let mut copied = |bytes: u64| {
                progress.bytes_done = base.saturating_add(ByteSize::new(bytes));
                progress.current = current(Phase::Copying {
                    done: ByteSize::new(bytes),
                    total,
                });
                emit(observer, progress);
            };
            ctx.store.stage(source, file.file_len, &cancel, &mut copied)
        };
        let staged = staged.map_err(|e| {
            progress.bytes_done = base;
            self.stage_failure(ctx, &name, e)
        })?;
        cost.bytes = staged.bytes;
        cost.phases.extend(staged.timings.iter().copied());
        observer.reached(Step::Copied, &name)?;

        // The file and the medium are what they were when the card was listed: what was copied
        // is what the plan was made for.
        if let Err(e) = self.check_card_file(ctx, file, &path, &name) {
            progress.bytes_done = base;
            let _ = ctx.store.discard(&staged);
            return Err(e);
        }
        observer.reached(Step::Staged, &name)?;

        let record = ImportRecord {
            device: ctx.device,
            original_name: name.clone(),
            file_len: file.file_len,
            data_size: file.data_size,
            modified: file.modified,
            edited: file.edited,
            head_sha256: staged.head_sha256.clone(),
            tail_sha256: staged.tail_sha256.clone(),
            imported_at: self.mint.now(),
        };
        let encode_error = |e: OpaqueValueError| {
            let _ = ctx.store.discard(&staged);
            PartError::Failed(format!("cannot state the take: {e}"))
        };

        // The same WAV, from this card under another name or from another card: its audio is
        // stored. Only the import is new.
        if let Some(take) = held.wavs.get(&staged.content_hash).cloned() {
            let facts = vec![record.encode().map_err(encode_error)?];
            progress.current = current(Phase::Storing);
            emit(observer, progress);
            // The audio is stored already: as the WAV it is itself, else as the FLAC from it.
            cost.stored = if take == staged.content_hash {
                StoredAs::Wav
            } else {
                StoredAs::Flac
            };
            let (written, timing) = timed(&*self.clock, "take_facts", None, || {
                self.library.write(Subject::Content(take.clone()), facts)
            });
            written.map_err(library_error)?;
            cost.phases.push(timing);
            observer.reached(Step::TakeFactsWritten, &name)?;
            return Ok(Imported {
                take,
                staged,
                deduped: true,
                cost,
            });
        }

        progress.current = current(Phase::Encoding);
        emit(observer, progress);
        let stored = ctx
            .store
            .store(&staged)
            .map_err(|e| self.store_failure(&name, e))?;
        cost.stored = stored.stored;
        cost.phases.extend(stored.timings.iter().copied());
        if stored.stored == StoredAs::Flac {
            observer.reached(Step::Encoded, &name)?;
        }
        observer.reached(Step::Stored, &name)?;
        match (&stored.info.encoded_from, stored.stored) {
            (Some(wav), _) => {
                held.wavs.insert(wav.clone(), stored.take.clone());
            }
            (None, StoredAs::Wav) => {
                held.wavs.insert(stored.take.clone(), stored.take.clone());
            }
            (None, StoredAs::Flac) => {}
        }

        progress.current = current(Phase::Storing);
        emit(observer, progress);
        let info: &TakeInfo = &stored.info;
        let facts = vec![
            info.encode().map_err(encode_error)?,
            record.encode().map_err(encode_error)?,
        ];
        let (written, timing) = timed(&*self.clock, "take_facts", None, || {
            self.library
                .write(Subject::Content(stored.take.clone()), facts)
        });
        written.map_err(library_error)?;
        cost.phases.push(timing);
        observer.reached(Step::TakeFactsWritten, &name)?;
        Ok(Imported {
            take: stored.take,
            staged,
            deduped: false,
            cost,
        })
    }

    /// State the recording of `chain`: its parts, and the first time (when its id is minted) its
    /// origin and when it was recorded.
    fn write_recording(
        &self,
        ctx: &Ctx<'_>,
        chain: &PlannedChain,
        recording: &mut Option<RecordingId>,
        parts: Vec<CanonicalHash>,
    ) -> Result<RecordingId, Stop> {
        let encode = |e: OpaqueValueError| {
            Stop::Error(ImportError::Environment {
                message: format!("cannot state the recording: {e}"),
            })
        };
        let mut facts: Vec<ServiceValue> = vec![RecordingParts(parts).encode().map_err(encode)?];
        let (id, first_time) = match *recording {
            Some(id) => (id, false),
            None => (self.mint.recording_id(), true),
        };
        if first_time {
            let first = &chain.parts[0].file;
            facts.push(
                RecordingOrigin {
                    device: ctx.device,
                    device_name: ctx.device_name.to_string(),
                    profile: ctx.profile.id().to_string(),
                    continuation_missing: chain.continuation_missing,
                }
                .encode()
                .map_err(encode)?,
            );
            // The reading at the start of the first part; an edited part says nothing of the time,
            // only its name says the day.
            let recorded = match first.started() {
                Some(started) => RecordedReading::At(started),
                None => RecordedReading::Date(first.name.date),
            };
            facts.push(recorded.encode().map_err(encode)?);
        }
        self.library
            .write(Subject::Recording(id), facts)
            .map_err(library_error)?;
        *recording = Some(id);
        Ok(id)
    }

    /// Where the medium the import is for is now.
    fn medium(&self, target: &ImportTarget) -> Medium {
        let Ok(snapshot) = self.mounts.hardware().snapshot() else {
            // Cannot tell: a read that failed is reported as it failed.
            return Medium::Present;
        };
        match snapshot.disk_of(&target.device) {
            None => Medium::Gone,
            Some(disk) if snapshot.diskseq_of(disk) == Some(target.diskseq) => Medium::Present,
            Some(_) => Medium::Changed,
        }
    }

    fn check_medium(&self, target: &ImportTarget) -> Result<(), Stop> {
        match self.medium(target) {
            Medium::Present => Ok(()),
            Medium::Gone => Err(Stop::Cancelled(Cancel::CardRemoved)),
            Medium::Changed => Err(Stop::Cancelled(Cancel::MediumChanged)),
        }
    }

    /// The card file is the file that was listed: the same medium, the same length, the same
    /// modification time.
    fn check_card_file(
        &self,
        ctx: &Ctx<'_>,
        file: &CardFile,
        path: &Path,
        name: &str,
    ) -> Result<(), PartError> {
        self.check_medium(ctx.target)?;
        let metadata = fs::metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                PartError::Failed("the file is gone from the card".to_string())
            } else {
                PartError::from(self.read_failure(ctx.target, name, &e))
            }
        })?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(recorder_import::RecorderTime::from_system_time);
        if metadata.len() != file.file_len || modified != Some(file.modified) {
            return Err(PartError::Failed(
                "the file changed on the card after it was listed".to_string(),
            ));
        }
        Ok(())
    }

    /// An I/O error reading the card: the card going away if it has, else the read that failed.
    fn read_failure(&self, target: &ImportTarget, name: &str, error: &std::io::Error) -> Stop {
        match self.medium(target) {
            Medium::Gone => Stop::Cancelled(Cancel::CardRemoved),
            Medium::Changed => Stop::Cancelled(Cancel::MediumChanged),
            Medium::Present => Stop::Error(ImportError::ReadFailed {
                name: name.to_string(),
                cause: error.to_string(),
            }),
        }
    }

    fn stage_failure(&self, ctx: &Ctx<'_>, name: &str, error: StageError) -> PartError {
        match error {
            StageError::Cancelled => PartError::Stop(Stop::Cancelled(
                ctx.control.cancelled().unwrap_or(Cancel::Stop),
            )),
            StageError::Read(e) => self.read_failure(ctx.target, name, &e).into(),
            StageError::Write { path, source } => {
                PartError::Stop(Stop::Error(ImportError::Environment {
                    message: format!("cannot write {}: {source}", path.display()),
                }))
            }
            // The card file grew or shrank while it was read: not this run's card file any more.
            StageError::LengthMismatch { .. } => {
                PartError::Failed("the file changed on the card while it was copied".to_string())
            }
        }
    }

    fn store_failure(&self, name: &str, error: StoreError) -> PartError {
        PartError::Stop(Stop::Error(match error {
            StoreError::CopyMismatch { .. } => ImportError::CopyMismatch {
                name: name.to_string(),
            },
            StoreError::Environment(e) => ImportError::Environment {
                message: e.to_string(),
            },
            e @ StoreError::Io { .. } => ImportError::Environment {
                message: e.to_string(),
            },
        }))
    }
}

//! Importing a recorder's card (ADR-039 §3, §4, §6.5; slices 3b.3c and 3b.4e).
//!
//! [`Importer::run_once`] is one import, synchronous: it plans what to copy from the card and
//! what the library already holds, and then works through the plan with two stages that overlap:
//!
//! * the **copying** stage, a scoped thread called `usb-import-copy`, owns the card (a read-only
//!   lease and the [`control::CardHold`]). For each file to copy, in plan order, it re-stats the
//!   card file (length, modification time, and the medium's `diskseq`), copies it into `staging/`
//!   hashing as it goes (`stage`), re-stats it again, and hands it to the other stage. It gives the
//!   card back (unmount, then the hold) once the last file is copied, before that file is handed
//!   over: nothing more is to be read from the card;
//! * the **finishing** stage is the `usb-import` thread itself, and never touches the card. For
//!   each part of each chain, in plan order, it takes the copy from the hand-off and then:
//!   1. a WAV the library holds a take of already (from any card) is not stored again: it only
//!      gets one more import record;
//!   2. otherwise it encodes, verifies and moves the take into `takes/` (`store`);
//!   3. states the take (`recordings.take`, then `recordings.imported`) in one batch;
//!   4. states the recording's parts (and, the first time, its origin and when it was recorded)
//!      in one batch;
//!   5. removes what is left of the take in `staging/`.
//!
//! The hand-off is a rendezvous ([`handoff::Handoff`]): the copying stage's `put` returns once
//! the finishing stage has taken the copy, so staging never holds more than the take being
//! finished (about 2.75 times its size) and one more copy (1 time): the 4 times of
//! [`space_needed`]. A take belongs to the finishing stage once it has taken it; before that it is
//! only a copy, and a stop or a pulled card drops it. (A copy that was complete but never taken
//! stays counted in `bytes_done` of the `Stopped` progress: only a copy that fails is taken back.)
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
mod handoff;
pub mod library;
pub mod worker;

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use crate::hardware::{Hardware, MountError, MountLease, Mounts};
use crate::known::{known_takes, known_wavs};
use crate::register::Mint;
use crate::table::DeviceTable;
use control::{Cancel, CardHold, ImportControl};
use device_registry::read_marker;
use handoff::{ConsumerEnd, Handoff, ProducerEnd, Took};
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
    Budget, ChainConflict, CurrentTake, DoneTake, ImportError, ImportProgress, ImportStatus,
    ImportSummary, Phase, TakeFailure,
};
use removable_media::{DiskSeq, KernelName};
use retry::{Clock, RealClock};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use storage_primitives::ByteSize;
use take_store::{timed, CpuBudget, PhaseTiming, StageError, Staged, StoreError, TakeStore};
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
/// `Copied`, `Staged` and `Handed` are the copying stage's, the others the finishing stage's: the
/// two stages run side by side, so the order between a step of one and a step of the other is
/// not fixed.
///
/// `stage` and `store` are one call each, so `Copied` and `Staged` leave the disk as it is
/// (the copy is in `staging/`), as do `Encoded` and `Stored` (the take is in `takes/`): they are
/// separate steps because the importer does separate things there (check the file and the
/// medium again and decide on dedup; encode and promote), and a test can name either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The card file is in `staging/` as a complete WAV, and the file and the medium are as they
    /// were listed.
    Copied,
    /// The copy is ready to be handed to the finishing stage.
    Staged,
    /// The finishing stage has taken the copy: it is its take now.
    Handed,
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
/// ran (the store's `copy`, the wait to hand the copy over (`handoff`) and the finishing stage's
/// wait for it (`idle`), the encoder's phases, `sync_flac`, `promote`, then `take_facts` and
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
    /// What the finishing stage spent on it, from taking the copy to its facts written. Waiting
    /// is not counted.
    pub finish: Duration,
    /// The budget its encode ran with, if it was encoded.
    pub budget: Option<Budget>,
}

impl TakeRecord {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            stored: StoredAs::Flac,
            bytes: 0,
            phases: Vec::new(),
            total: Duration::ZERO,
            finish: Duration::ZERO,
            budget: None,
        }
    }

    /// The take as the status carries it.
    fn done(&self) -> DoneTake {
        let whole_seconds = |d: Duration| d.as_secs_f64().round() as u64;
        DoneTake {
            name: self.name.clone(),
            stored: self.stored,
            bytes: ByteSize::new(self.bytes),
            seconds: whole_seconds(self.total),
            finish_seconds: Some(whole_seconds(self.finish)),
            budget: self.budget,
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
            finish_seconds = seconds(self.finish),
            budget = ?self.budget,
            mb_per_s = rate(self.bytes, self.total),
            "take imported"
        );
    }
}

/// The budget as the status names it.
fn budget_of(budget: CpuBudget) -> Budget {
    match budget {
        CpuBudget::Quiet => Budget::Quiet,
        CpuBudget::Full { .. } => Budget::Full,
    }
}

/// Who is told how the import goes. The one in production keeps the status the socket answers
/// from; a test's can also stop the run at a [`Step`]. Both stages of the import call it, each
/// from its own thread.
pub trait Observer: Sync {
    /// The progress changed. Called with the progress board locked, so the reports of the two
    /// stages come in the order the board changed, and none goes backwards.
    fn progress(&self, progress: &ImportProgress);

    /// A take is complete: what it cost.
    fn take_done(&self, record: &TakeRecord) {
        let _ = record;
    }

    /// `step` of the take `take` (its file name) is reached. `Err(Aborted)` ends the run on the
    /// spot, as a crash would. Called with nothing locked: a hook may block.
    fn reached(&self, step: Step, take: &str) -> Result<(), Aborted> {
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

/// How a stage ends before the end of its work.
#[derive(Debug)]
enum StageEnd {
    /// For a reason of its own, which may be the run's.
    Run(Stop),
    /// The other stage stopped the run, and what it ended with is the run's: this stage only
    /// stops, and has nothing of its own to say.
    Halted,
}

impl From<Stop> for StageEnd {
    fn from(stop: Stop) -> Self {
        StageEnd::Run(stop)
    }
}

impl From<Aborted> for StageEnd {
    fn from(aborted: Aborted) -> Self {
        StageEnd::Run(aborted.into())
    }
}

/// Why one part was not imported.
#[derive(Debug)]
enum PartError {
    /// This part cannot be imported now: its chain stops for this run and the run goes on.
    Failed(String),
    Stop(StageEnd),
}

impl From<StageEnd> for PartError {
    fn from(end: StageEnd) -> Self {
        PartError::Stop(end)
    }
}

impl From<Stop> for PartError {
    fn from(stop: Stop) -> Self {
        PartError::Stop(stop.into())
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

/// What the copying stage needs of the run: the card, and where to copy to.
struct CardCtx<'a> {
    target: &'a ImportTarget,
    control: &'a ImportControl,
    /// Where the card is mounted.
    root: PathBuf,
    profile: RecorderProfile,
    store: &'a TakeStore,
}

/// What the finishing stage needs of the run. It never touches the card.
struct StoreCtx<'a> {
    control: &'a ImportControl,
    profile: RecorderProfile,
    device: SourceDevice,
    device_name: &'a str,
    store: &'a TakeStore,
}

/// The card, as the copying stage holds it. Dropped in the order of its fields, which is the
/// order that matters: the lease unmounts the card, and only then does the hold tell the poll
/// thread that the card is given back, so that it never looks at a reader that is still mounted.
struct OnCard<'a, H: Hardware> {
    lease: MountLease<H>,
    /// Kept for its drop.
    _hold: CardHold<'a>,
}

/// Where a part is in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    chain: usize,
    part: usize,
    /// 1-based among the parts to copy: stable for the run, whatever stops.
    number: usize,
}

/// A part copied into `staging/` and checked, on its way to the finishing stage.
struct Copied {
    at: Place,
    staged: Staged,
    /// When the copy began, on the importer's clock.
    began: Duration,
    /// When it was ready to be handed over.
    ready: Duration,
}

/// What the copying stage gives the finishing stage, in plan order.
enum Handed {
    Staged(Copied),
    /// The part cannot be imported now (its file changed, or is gone): its chain stops.
    Failed {
        at: Place,
        cause: String,
    },
}

impl Handed {
    fn at(&self) -> Place {
        match self {
            Handed::Staged(copied) => copied.at,
            Handed::Failed { at, .. } => *at,
        }
    }
}

/// What the two stages share while a run goes.
struct Shared<'a> {
    observer: &'a dyn Observer,
    /// The progress, changed by both stages: the copying stage's `current` and `bytes_done`, the
    /// finishing stage's `finishing`, `takes_done`, `last_done` and `failed`.
    board: Mutex<ImportProgress>,
    /// Set by a stage that stops the run for the other too: an error of the finishing stage, a
    /// test's `Aborted`. Not by a copying stage that ends alone (a card that went away): the
    /// finishing stage finishes the take it holds.
    halt: AtomicBool,
    /// The chains the finishing stage stopped: the copying stage copies no more of them.
    stopped: Mutex<HashSet<usize>>,
    /// The number of each part in the plan (0 for what is not copied).
    numbers: Vec<Vec<usize>>,
}

impl<'a> Shared<'a> {
    fn new(observer: &'a dyn Observer, progress: ImportProgress, chains: &[PlannedChain]) -> Self {
        let mut number = 0;
        let numbers = chains
            .iter()
            .map(|chain| {
                chain
                    .parts
                    .iter()
                    .map(|part| {
                        if part.action == PartAction::Copy {
                            number += 1;
                            number
                        } else {
                            0
                        }
                    })
                    .collect()
            })
            .collect();
        Self {
            observer,
            board: Mutex::new(progress),
            halt: AtomicBool::new(false),
            stopped: Mutex::new(HashSet::new()),
            numbers,
        }
    }

    fn board(&self) -> MutexGuard<'_, ImportProgress> {
        self.board.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Change the board and say so, with the board locked.
    fn update(&self, change: impl FnOnce(&mut ImportProgress)) {
        let mut progress = self.board();
        change(&mut progress);
        self.observer.progress(&progress);
    }

    fn read<T>(&self, look: impl FnOnce(&ImportProgress) -> T) -> T {
        look(&self.board())
    }

    fn halted(&self) -> bool {
        self.halt.load(Ordering::SeqCst)
    }

    fn halt(&self) {
        self.halt.store(true, Ordering::SeqCst);
    }

    fn stopped(&self) -> MutexGuard<'_, HashSet<usize>> {
        self.stopped.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn is_stopped(&self, chain: usize) -> bool {
        self.stopped().contains(&chain)
    }

    fn stop_chain(&self, chain: usize) {
        self.stopped().insert(chain);
    }

    /// Where the part `part` of the chain `chain` is in the plan.
    fn place(&self, chain: usize, part: usize) -> Place {
        Place {
            chain,
            part,
            number: self.numbers[chain][part],
        }
    }

    /// Tell the observer a step is reached (with nothing locked), and stop if it aborts the run
    /// or the other stage has.
    fn reached(&self, step: Step, take: &str) -> Result<(), StageEnd> {
        match self.observer.reached(step, take) {
            Err(Aborted) => {
                self.halt();
                Err(Stop::Aborted.into())
            }
            Ok(()) if self.halted() => Err(StageEnd::Halted),
            Ok(()) => Ok(()),
        }
    }

    /// Why a stage is to stop, if it is: a request, else the other stage.
    fn stop_reason(&self, control: &ImportControl) -> Option<StageEnd> {
        match control.cancelled() {
            Some(why) => Some(Stop::Cancelled(why).into()),
            None if self.halted() => Some(StageEnd::Halted),
            None => None,
        }
    }

    /// Whether any part to copy is left after the part `part` of the chain `chain`, in a chain
    /// that is not over for this run: not one of `failed` (the copying stage's), nor stopped.
    fn copies_left_after(
        &self,
        chains: &[PlannedChain],
        chain: usize,
        part: usize,
        failed: &HashSet<usize>,
    ) -> bool {
        let over = |chain: usize| failed.contains(&chain) || self.is_stopped(chain);
        chains.iter().enumerate().skip(chain).any(|(at, planned)| {
            let skip = if at == chain { part + 1 } else { 0 };
            !over(at)
                && planned
                    .parts
                    .iter()
                    .skip(skip)
                    .any(|part| part.action == PartAction::Copy)
        })
    }

    /// The board, as the run leaves it.
    fn into_progress(self) -> ImportProgress {
        self.board.into_inner().unwrap_or_else(|p| p.into_inner())
    }
}

/// Halts the run when dropped: a stage that ends, however it ends (a panic too), leaves nothing
/// for the other to wait for.
struct HaltOnExit<'a, 'b>(&'a Shared<'b>);

impl Drop for HaltOnExit<'_, '_> {
    fn drop(&mut self) {
        self.0.halt();
    }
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

/// A take that `finish_part` stored (or found stored already).
struct Imported {
    take: CanonicalHash,
    /// What is left of it in `staging/`.
    staged: Staged,
    /// Its audio was stored already, from another name or card.
    deduped: bool,
    /// What it has cost so far: its recording's facts are still to come.
    cost: TakeRecord,
}

/// What a take cost, and when its copy began and the finishing stage took it.
struct Costed {
    record: TakeRecord,
    began: Duration,
    taken: Duration,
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

/// How the two stages' endings make the run's: a test's `Aborted` from either is the run's (and
/// nothing is swept); else the first error of the finishing stage, which is earlier in plan order;
/// else the copying stage's. A stage that only stopped because the other did says nothing.
fn combine(finishing: Result<(), StageEnd>, copying: Result<(), StageEnd>) -> Result<(), Stop> {
    let aborted =
        |result: &Result<(), StageEnd>| matches!(result, Err(StageEnd::Run(Stop::Aborted)));
    if aborted(&finishing) || aborted(&copying) {
        return Err(Stop::Aborted);
    }
    let starved = matches!(finishing, Err(StageEnd::Halted)) && copying.is_ok();
    for result in [finishing, copying] {
        match result {
            Ok(()) | Err(StageEnd::Halted) => {}
            Err(StageEnd::Run(stop)) => return Err(stop),
        }
    }
    if starved {
        // The copying stage ended without error while the finishing stage waited for a take.
        return Err(Stop::Error(ImportError::Environment {
            message: "the copying stage ended before the last take".to_string(),
        }));
    }
    Ok(())
}

/// Remove what is left of `staged` in `staging/`; what cannot be removed is for the sweep.
fn discard(store: &TakeStore, staged: &Staged) {
    if let Err(e) = store.discard(staged) {
        tracing::warn!(error = %e, "cannot remove a staged copy; the sweep will");
    }
}

/// The take of `staged` cannot be stated, for `cause`: it is dropped, and its chain stops.
fn refuse(store: &TakeStore, staged: &Staged, cause: impl std::fmt::Display) -> PartError {
    discard(store, staged);
    PartError::Failed(format!("cannot state the take: {cause}"))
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

/// Says a part cannot be stated, where a test wants the finishing stage to fail one.
#[cfg(test)]
type TakeFault = Box<dyn Fn(&str) -> bool + Send + Sync>;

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
    /// The parts (file names) whose take cannot be stated.
    #[cfg(test)]
    take_fault: Option<TakeFault>,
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
            #[cfg(test)]
            take_fault: None,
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

    /// Fail the parts `fault` says yes to when their take is to be stated: the only way a part
    /// fails in the finishing stage that a test can make happen.
    #[cfg(test)]
    pub fn with_take_fault(mut self, fault: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.take_fault = Some(Box::new(fault));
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
        observer: &dyn Observer,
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
        // The partial of a take that did not complete goes, whatever the reason. Both stages have
        // ended by now.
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
        observer: &dyn Observer,
        run: &mut Run,
        store: &TakeStore,
    ) -> Result<(), Stop> {
        // The card is given back when the copying stage drops it: the hold is taken before the
        // lease, so that it goes after it.
        let hold = control.hold_card();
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

        // One lease for the whole copy: the poll thread and status requests share the mount, and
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
        let on_card = OnCard { lease, _hold: hold };
        // The card in the reader carries the marker that was registered, not another's.
        if read_marker(on_card.lease.path()) != Some(target.id) {
            return Err(Stop::Error(ImportError::MarkerMismatch));
        }

        let device = SourceDevice::from(target.id);
        let root = on_card.lease.path().to_path_buf();
        let scan = scan_card(&root, profile)
            .map_err(|e| self.read_failure(target, profile.audio_dir(), &e))?;

        // What the library holds: this card's imports, every WAV from any card, the recordings.
        let ours = self
            .library
            .list_takes(Some(&device))
            .map_err(library_error)?;
        let everything = self.library.list_takes(None).map_err(library_error)?;
        let recordings = self.library.list_recordings().map_err(library_error)?;
        let known = known_takes(&ours, &device);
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
        let progress = ImportProgress {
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
        observer.progress(&progress);
        run.progress = Some(progress.clone());

        // Refused as a whole, before anything is copied: half a card is worse than none.
        if need > free {
            return Err(Stop::Error(ImportError::NotEnoughSpace { need, free }));
        }

        let shared = Shared::new(observer, progress, &plan.chains);
        let handoff = Handoff::<Handed>::default();
        let card = CardCtx {
            target,
            control,
            root,
            profile,
            store,
        };
        let finishing = StoreCtx {
            control,
            profile,
            device,
            device_name: &target.name,
            store,
        };
        let chains = plan.chains.as_slice();
        let conflicts = &mut run.conflicts;

        let result = std::thread::scope(|scope| {
            let (card, shared) = (&card, &shared);
            let end = handoff.producer();
            // Spawned from the import thread, so it works at the same low priority.
            let copying = std::thread::Builder::new()
                .name("usb-import-copy".to_string())
                .spawn_scoped(scope, move || {
                    self.copy_stage(card, on_card, chains, shared, end)
                });
            let copying = match copying {
                Ok(copying) => copying,
                Err(e) => {
                    return Err(Stop::Error(ImportError::Environment {
                        message: format!("cannot start the copying thread: {e}"),
                    }))
                }
            };
            let finished = self.finish_stage(
                &finishing,
                chains,
                shared,
                &mut held,
                conflicts,
                handoff.consumer(),
            );
            let copied = copying.join().unwrap_or_else(|_| {
                Err(Stop::Error(ImportError::Environment {
                    message: "the copying thread panicked".to_string(),
                })
                .into())
            });
            combine(finished, copied)
        });
        run.progress = Some(shared.into_progress());
        result
    }

    // -----------------------------------------------------------------------------------------
    // The copying stage

    /// Copy the parts of the plan that are to be copied and hand them over, and give the card
    /// back: unmount it and say so, and only then close the hand-off.
    fn copy_stage(
        &self,
        card: &CardCtx<'_>,
        on_card: OnCard<'_, H>,
        chains: &[PlannedChain],
        shared: &Shared<'_>,
        end: ProducerEnd<'_, Handed>,
    ) -> Result<(), StageEnd> {
        let mut on_card = Some(on_card);
        let result = self.copy_all(card, &mut on_card, chains, shared, &end);
        drop(on_card);
        drop(end);
        result
    }

    /// `on_card` is dropped as soon as the last copy is made: nothing more is read from the card
    /// then, and the poll thread is not kept waiting for the finishing stage.
    fn copy_all(
        &self,
        card: &CardCtx<'_>,
        on_card: &mut Option<OnCard<'_, H>>,
        chains: &[PlannedChain],
        shared: &Shared<'_>,
        end: &ProducerEnd<'_, Handed>,
    ) -> Result<(), StageEnd> {
        let stop = || shared.stop_reason(card.control).is_some();
        // The chains whose part failed here: no more of them is copied.
        let mut failed: HashSet<usize> = HashSet::new();
        for (chain, planned) in chains.iter().enumerate() {
            for (part, planned_part) in planned.parts.iter().enumerate() {
                if planned_part.action != PartAction::Copy {
                    continue;
                }
                if failed.contains(&chain) || shared.is_stopped(chain) {
                    continue;
                }
                // A cancel is seen before anything is begun, and before anything is handed over.
                if let Some(end) = shared.stop_reason(card.control) {
                    return Err(end);
                }
                let at = shared.place(chain, part);
                let name = planned_part.file.name.file_name();
                let began = self.clock.elapsed();
                let handed = match self.copy_part(card, shared, at, planned_part, began) {
                    Ok(copied) => Handed::Staged(copied),
                    Err(PartError::Failed(cause)) => {
                        failed.insert(chain);
                        Handed::Failed { at, cause }
                    }
                    Err(PartError::Stop(end)) => return Err(end),
                };
                let staged = matches!(handed, Handed::Staged(_));
                if let Some(end) = shared.stop_reason(card.control) {
                    // Copied, and left for the sweep: nobody takes it now.
                    return Err(end);
                }
                if !shared.copies_left_after(chains, chain, part, &failed) {
                    drop(on_card.take());
                }
                if end.put(handed, &stop).is_err() {
                    return Err(shared.stop_reason(card.control).unwrap_or(StageEnd::Halted));
                }
                if staged {
                    shared.reached(Step::Handed, &name)?;
                }
            }
        }
        Ok(())
    }

    /// Copy one part into `staging/`, checking the card file before and after.
    fn copy_part(
        &self,
        card: &CardCtx<'_>,
        shared: &Shared<'_>,
        at: Place,
        part: &PlannedPart,
        began: Duration,
    ) -> Result<Copied, PartError> {
        let file = &part.file;
        let name = file.name.file_name();
        let path = card.root.join(card.profile.audio_dir()).join(&name);
        self.check_card_file(card.target, file, &path, &name)?;

        let base = shared.read(|progress| progress.bytes_done);
        let total = ByteSize::new(file.file_len);
        let copying = |done: u64| {
            Some(CurrentTake {
                number: at.number,
                name: name.clone(),
                phase: Phase::Copying {
                    done: ByteSize::new(done),
                    total,
                },
                bytes: Some(total),
            })
        };
        shared.update(|progress| progress.current = copying(0));

        let staged = match self.stage_and_check(card, shared, part, &path, base, &copying) {
            Ok(staged) => staged,
            Err(e) => {
                // A copy that is dropped is not counted.
                shared.update(|progress| {
                    progress.bytes_done = base;
                    progress.current = None;
                });
                return Err(e);
            }
        };
        shared.update(|progress| progress.current = None);
        shared.reached(Step::Copied, &name)?;
        let ready = self.clock.elapsed();
        shared.reached(Step::Staged, &name)?;
        Ok(Copied {
            at,
            staged,
            began,
            ready,
        })
    }

    /// Stage the card file, and check that it is what was listed (the file and the medium) once it
    /// is copied: what was copied is what the plan was made for.
    fn stage_and_check(
        &self,
        card: &CardCtx<'_>,
        shared: &Shared<'_>,
        part: &PlannedPart,
        path: &Path,
        base: ByteSize,
        copying: &dyn Fn(u64) -> Option<CurrentTake>,
    ) -> Result<Staged, PartError> {
        let file = &part.file;
        let name = file.name.file_name();
        let source = File::open(path)
            .map_err(|e| PartError::from(self.read_failure(card.target, &name, &e)))?;
        advise_sequential(&source);
        let cancel = || shared.stop_reason(card.control).is_some();
        let mut copied = |bytes: u64| {
            shared.update(|progress| {
                progress.bytes_done = base.saturating_add(ByteSize::new(bytes));
                progress.current = copying(bytes);
            });
        };
        let staged = card
            .store
            .stage(source, file.file_len, &cancel, &mut copied)
            .map_err(|e| self.stage_failure(card, shared, &name, e))?;
        if let Err(e) = self.check_card_file(card.target, file, path, &name) {
            let _ = card.store.discard(&staged);
            return Err(e);
        }
        Ok(staged)
    }

    // -----------------------------------------------------------------------------------------
    // The finishing stage

    /// Import the chains, in order, from what the copying stage hands over. The hand-off is closed
    /// when this returns, and the other stage is told to stop, however this ended.
    fn finish_stage(
        &self,
        ctx: &StoreCtx<'_>,
        chains: &[PlannedChain],
        shared: &Shared<'_>,
        held: &mut Held,
        conflicts: &mut Vec<ChainConflict>,
        end: ConsumerEnd<'_, Handed>,
    ) -> Result<(), StageEnd> {
        let _halt = HaltOnExit(shared);
        self.finish_all(ctx, chains, shared, held, conflicts, &end)
    }

    fn finish_all(
        &self,
        ctx: &StoreCtx<'_>,
        chains: &[PlannedChain],
        shared: &Shared<'_>,
        held: &mut Held,
        conflicts: &mut Vec<ChainConflict>,
        end: &ConsumerEnd<'_, Handed>,
    ) -> Result<(), StageEnd> {
        for (chain_at, chain) in chains.iter().enumerate() {
            let first_part = chain.parts[0].file.name.file_name();
            let mut state = ChainState::of(chain, held);
            if let Assignment::Conflict(ids) = &chain.assignment {
                conflicts.push(ChainConflict {
                    first_part: first_part.clone(),
                    recordings: ids.clone(),
                });
            }
            let mut done: Vec<CanonicalHash> = Vec::new();
            for (part_at, part) in chain.parts.iter().enumerate() {
                if let Some(end) = shared.stop_reason(ctx.control) {
                    return Err(end);
                }
                let name = part.file.name.file_name();
                // Everything the finishing stage does for a take says which it is.
                let span = tracing::info_span!("take", take = %name);
                let _entered;
                // What this take cost, and when: set once it is copied and stored.
                let mut cost: Option<Costed> = None;
                let (take, staged, deduped) = match &part.action {
                    PartAction::Known(take) => (take.clone(), None, false),
                    PartAction::Copy => {
                        let at = shared.place(chain_at, part_at);
                        let asked = self.clock.elapsed();
                        let copied = match self.receive(ctx, shared, end, at)? {
                            Handed::Staged(copied) => copied,
                            Handed::Failed { cause, .. } => {
                                self.fail_chain(shared, chain_at, name, cause);
                                break;
                            }
                        };
                        _entered = span.enter();
                        let taken = self.clock.elapsed();
                        let mut record = TakeRecord::new(&name);
                        record.bytes = copied.staged.bytes;
                        record.phases.extend(copied.staged.timings.iter().copied());
                        record.phases.push(PhaseTiming {
                            phase: "handoff",
                            elapsed: taken.saturating_sub(copied.ready),
                            bytes: None,
                        });
                        record.phases.push(PhaseTiming {
                            phase: "idle",
                            elapsed: taken.saturating_sub(asked),
                            bytes: None,
                        });
                        let finished = self.finish_part(
                            ctx,
                            shared,
                            held,
                            part,
                            at.number,
                            copied.staged,
                            record,
                        );
                        match finished {
                            Ok(imported) => {
                                cost = Some(Costed {
                                    record: imported.cost,
                                    began: copied.began,
                                    taken,
                                });
                                (imported.take, Some(imported.staged), imported.deduped)
                            }
                            Err(PartError::Failed(cause)) => {
                                self.fail_chain(shared, chain_at, name, cause);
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
                        if let Some(costed) = &mut cost {
                            costed.record.phases.push(timing);
                        }
                        held.record(id, &parts);
                        state.assignment = Assignment::Existing(id);
                        state.current_parts = parts;
                        shared.reached(Step::RecordingFactsWritten, &name)?;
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
                    discard(ctx.store, &staged);
                }
                if let Some(Costed {
                    mut record,
                    began,
                    taken,
                }) = cost
                {
                    let now = self.clock.elapsed();
                    record.total = now.saturating_sub(began);
                    record.finish = now.saturating_sub(taken);
                    let last = record.done();
                    shared.update(|progress| {
                        progress.takes_done += 1;
                        progress.finishing = None;
                        progress.last_done = Some(last);
                    });
                    record.log();
                    shared.observer.take_done(&record);
                }
            }
        }
        Ok(())
    }

    /// The part could not be imported: its chain stops here, for the copying stage too.
    fn fail_chain(&self, shared: &Shared<'_>, chain: usize, name: String, cause: String) {
        tracing::warn!(%name, %cause, "take not imported");
        shared.stop_chain(chain);
        shared.update(|progress| {
            progress.failed.push(TakeFailure { name, cause });
            progress.finishing = None;
        });
    }

    /// Wait for what the copying stage hands over for the part at `at`. What it handed over for a
    /// chain this stage has stopped is dropped.
    fn receive(
        &self,
        ctx: &StoreCtx<'_>,
        shared: &Shared<'_>,
        end: &ConsumerEnd<'_, Handed>,
        at: Place,
    ) -> Result<Handed, StageEnd> {
        let stop = || shared.stop_reason(ctx.control).is_some();
        loop {
            match end.take(&stop) {
                Took::Item(handed) => {
                    if shared.is_stopped(handed.at().chain) {
                        if let Handed::Staged(copied) = handed {
                            discard(ctx.store, &copied.staged);
                        }
                        continue;
                    }
                    let got = handed.at();
                    if (got.chain, got.part) != (at.chain, at.part) {
                        return Err(Stop::Error(ImportError::Environment {
                            message: format!(
                                "the copying stage handed over part {} of chain {} when part {} of chain {} was next",
                                got.part, got.chain, at.part, at.chain
                            ),
                        })
                        .into());
                    }
                    return Ok(handed);
                }
                // The copying stage ended: what it ended with is the run's.
                Took::Finished => return Err(StageEnd::Halted),
                Took::Stopped => {
                    return Err(shared.stop_reason(ctx.control).unwrap_or(StageEnd::Halted))
                }
            }
        }
    }

    /// Check, store and state one take that was copied. Returns the take and what is left of it in
    /// `staging/` to remove once its recording is stated, and what it has cost so far.
    #[allow(clippy::too_many_arguments)]
    fn finish_part(
        &self,
        ctx: &StoreCtx<'_>,
        shared: &Shared<'_>,
        held: &mut Held,
        part: &PlannedPart,
        number: usize,
        staged: Staged,
        mut cost: TakeRecord,
    ) -> Result<Imported, PartError> {
        let file = &part.file;
        let name = file.name.file_name();
        let total = ByteSize::new(file.file_len);
        let current = |phase| {
            Some(CurrentTake {
                number,
                name: name.clone(),
                phase,
                bytes: Some(total),
            })
        };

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
        let encode_error = |e: OpaqueValueError| refuse(ctx.store, &staged, e);

        // The same WAV, from this card under another name or from another card: its audio is
        // stored. Only the import is new.
        if let Some(take) = held.wavs.get(&staged.content_hash).cloned() {
            let facts = vec![record.encode().map_err(encode_error)?];
            shared.update(|progress| progress.finishing = current(Phase::Storing));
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
            shared.reached(Step::TakeFactsWritten, &name)?;
            return Ok(Imported {
                take,
                staged,
                deduped: true,
                cost,
            });
        }

        shared.update(|progress| progress.finishing = current(Phase::Encoding));
        let stored = ctx
            .store
            .store(&staged)
            .map_err(|e| self.store_failure(&name, e))?;
        cost.stored = stored.stored;
        cost.budget = stored.budget.map(budget_of);
        cost.phases.extend(stored.timings.iter().copied());
        if stored.stored == StoredAs::Flac {
            shared.reached(Step::Encoded, &name)?;
        }
        shared.reached(Step::Stored, &name)?;
        match (&stored.info.encoded_from, stored.stored) {
            (Some(wav), _) => {
                held.wavs.insert(wav.clone(), stored.take.clone());
            }
            (None, StoredAs::Wav) => {
                held.wavs.insert(stored.take.clone(), stored.take.clone());
            }
            (None, StoredAs::Flac) => {}
        }

        shared.update(|progress| progress.finishing = current(Phase::Storing));
        #[cfg(test)]
        if self.take_fault.as_ref().is_some_and(|fault| fault(&name)) {
            return Err(refuse(ctx.store, &staged, "refused by a test"));
        }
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
        shared.reached(Step::TakeFactsWritten, &name)?;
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
        ctx: &StoreCtx<'_>,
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

    // -----------------------------------------------------------------------------------------
    // The card, as the copying stage sees it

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
        target: &ImportTarget,
        file: &CardFile,
        path: &Path,
        name: &str,
    ) -> Result<(), PartError> {
        self.check_medium(target)?;
        let metadata = fs::metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                PartError::Failed("the file is gone from the card".to_string())
            } else {
                PartError::from(self.read_failure(target, name, &e))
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

    fn stage_failure(
        &self,
        card: &CardCtx<'_>,
        shared: &Shared<'_>,
        name: &str,
        error: StageError,
    ) -> PartError {
        match error {
            StageError::Cancelled => PartError::Stop(
                shared
                    .stop_reason(card.control)
                    .unwrap_or(Stop::Cancelled(Cancel::Stop).into()),
            ),
            StageError::Read(e) => self.read_failure(card.target, name, &e).into(),
            StageError::Write { path, source } => {
                PartError::from(Stop::Error(ImportError::Environment {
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
        PartError::from(Stop::Error(match error {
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

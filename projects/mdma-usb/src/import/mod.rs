//! Importing a recorder's card (ADR-039 §3, §4, §6.5; slices 3b.3c and 3b.4e).
//!
//! [`Importer::run_selected`] is one import, synchronous: it plans what to copy from the card and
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
//! A run may be for one recording of the card ([`Importer::run_selected`]): the plan is cut to the
//! chain that has the asked-for take among its parts, between planning and counting the space,
//! and everything after that is the same code about that chain alone.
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
mod copying;
mod finishing;
mod handoff;
pub mod library;
pub mod worker;

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use crate::hardware::{Hardware, MountError, Mounts};
use crate::known::{known_takes, missing_blobs};
use crate::register::Mint;
use crate::table::DeviceTable;
use control::{Cancel, ImportControl};
use copying::{CardCtx, Handed, OnCard};
use device_registry::read_marker;
use finishing::{Finishing, Held, StoreCtx};
use handoff::Handoff;
use library::{LibraryError, RecordingsLibrary};
use library_ipc_protocol::{RecordingInfo, RecordingState};
use music_facts::{Lifecycle, Subject};
use music_primitives::{CanonicalHash, RecordingId};
use recorder_import::{
    plan_import, scan_card, select_recording, select_restore, space_needed, CardFile, ChainRules,
    Hidden, ImportPlan, PartAction, PlanMode, PlannedChain, RecorderProfile, TakeName,
    TakeNotOnCard, Unreadable,
};
use recordings_facts::{SourceDevice, StoredAs};
use recordings_protocol::{
    Budget, ChainConflict, DoneTake, ImportError, ImportProgress, ImportStatus, ImportSummary,
    SkipReason, TakeFailure,
};
use removable_media::{DiskSeq, KernelName};
use retry::{Clock, RealClock};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use storage_primitives::ByteSize;
use take_store::{PhaseTiming, TakeStore};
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

/// What a run is for.
#[derive(Debug, Clone, Copy)]
enum Scope {
    /// The whole card.
    Card,
    /// The one recording that has this take among its parts.
    Recording(TakeName),
    /// The restore of this purged recording: its parts, from the card they came from.
    Restore(RecordingId),
}

impl Scope {
    /// The take that names the one recording, for a run of one recording.
    fn selection(&self) -> Option<TakeName> {
        match self {
            Scope::Recording(take) => Some(*take),
            Scope::Card | Scope::Restore(_) => None,
        }
    }

    /// The recording a restore brings back.
    fn restoring(&self) -> Option<RecordingId> {
        match self {
            Scope::Restore(id) => Some(*id),
            Scope::Card | Scope::Recording(_) => None,
        }
    }
}

/// What the run found out that the final status carries.
#[derive(Default)]
struct Run {
    progress: Option<ImportProgress>,
    conflicts: Vec<ChainConflict>,
}

/// Where a part is in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    chain: usize,
    part: usize,
    /// 1-based among the parts to copy: stable for the run, whatever stops.
    number: usize,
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
                        if part.action.copies() {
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

    /// The finishing stage works on `finishing`. A take it has taken is no longer a copy waiting
    /// to be taken, so it leaves `current` in the same report (the copying stage clears the slot
    /// too, once its hand-over returns, which is later).
    fn finish_take(&self, finishing: recordings_protocol::CurrentTake) {
        self.update(|progress| {
            if progress
                .current
                .as_ref()
                .is_some_and(|current| current.number == finishing.number)
            {
                progress.current = None;
            }
            progress.finishing = Some(finishing);
        });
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
                    .any(|part| part.action.copies())
        })
    }

    /// The board, as the run leaves it.
    fn into_progress(self) -> ImportProgress {
        self.board.into_inner().unwrap_or_else(|p| p.into_inner())
    }
}

/// Halts the run when dropped: a stage that ends, however it ends (a panic too), leaves nothing
/// for the other to wait for. Halting after a successful finishing stage is harmless: the copying
/// stage's `reached(Handed)` for the last take may then return `Halted`, and `combine(Ok, Halted)`
/// is `Ok`.
struct HaltOnExit<'a, 'b>(&'a Shared<'b>);

impl Drop for HaltOnExit<'_, '_> {
    fn drop(&mut self) {
        self.0.halt();
    }
}

fn library_error(e: LibraryError) -> Stop {
    Stop::Error(ImportError::Library {
        message: e.to_string(),
    })
}

/// A chain that was left alone, as the status says it.
pub(super) fn skipped_chain(
    first_part: String,
    recording: RecordingId,
    why: Hidden,
) -> recordings_protocol::SkippedChain {
    recordings_protocol::SkippedChain {
        first_part,
        recording,
        reason: match why {
            Hidden::Binned => SkipReason::Binned,
            Hidden::Purged => SkipReason::Purged,
            Hidden::Unknown => SkipReason::Unknown,
        },
    }
}

fn skipped_chains(plan: &ImportPlan) -> Vec<recordings_protocol::SkippedChain> {
    plan.skipped
        .iter()
        .map(|skip| skipped_chain(skip.first_part.file_name(), skip.recording, skip.why))
        .collect()
}

/// The plan cut to the parts of the purged recording `recording` (what a restore copies back).
/// A card that lacks a part whose blob is also gone is [`ImportError::RestorePartsMissing`],
/// naming the files (by the name of their first import) that it lacks, with why a file that is on
/// the card could not be read: half a recording is not restored. A part whose blob survived does
/// not need the card. `missing` is the takes whose blob is gone.
fn select_restoration(
    plan: ImportPlan,
    recording: &RecordingInfo,
    missing: &HashSet<CanonicalHash>,
    unreadable: &[Unreadable],
) -> Result<ImportPlan, ImportError> {
    let parts: Vec<CanonicalHash> = recording.parts.iter().map(|p| p.take.clone()).collect();
    select_restore(plan, recording.id, &parts, missing).map_err(|lacking| {
        let name_of = |take: &CanonicalHash| {
            let name = recording
                .parts
                .iter()
                .find(|part| &part.take == take)
                .and_then(|part| part.original_name.clone());
            let Some(name) = name else {
                return take.as_str().to_string();
            };
            match unreadable.iter().find(|file| file.name == name) {
                Some(file) => format!("{name} (it cannot be read from the card: {})", file.cause),
                None => name,
            }
        };
        ImportError::RestorePartsMissing {
            recording: recording.id,
            missing: lacking.iter().map(name_of).collect(),
        }
    })
}

/// The plan cut to the recording that has `take` among its parts, and the files of the card that
/// could not be read, cut to those that are of that recording: from its first part to the number
/// after its last (an unreadable part in the middle, or the continuation that is missing, is its
/// business; another recording's file is not).
///
/// A take the card does not have is [`ImportError::TakeNotOnCard`], unless the card has a file by
/// that name that could not be read: then that is the reason, [`ImportError::ReadFailed`].
// `TakeNotOnCard` is the planner's and `ImportError` the protocol's: neither crate knows the
// other, so the conversion is here.
fn select(
    plan: ImportPlan,
    take: &TakeName,
    unreadable: Vec<Unreadable>,
    profile: RecorderProfile,
) -> Result<(ImportPlan, Vec<Unreadable>), ImportError> {
    let plan = select_recording(plan, take).map_err(|TakeNotOnCard { take }| {
        match unreadable.iter().find(|file| file.name == take.file_name()) {
            Some(file) => ImportError::ReadFailed {
                name: file.name.clone(),
                cause: file.cause.clone(),
            },
            None => ImportError::TakeNotOnCard { take },
        }
    })?;
    // The take is of a chain that was skipped (its recording is in the bin): there is no chain to
    // copy, and the plan says why.
    let Some(chain) = plan.chains.first() else {
        return Ok((plan, Vec::new()));
    };
    let (first, last) = (
        chain.parts[0].file.name.sequence.get(),
        chain.parts[chain.parts.len() - 1].file.name.sequence.get(),
    );
    let unreadable = unreadable
        .into_iter()
        .filter(|file| {
            profile
                .parse_take_name(&file.name)
                .is_some_and(|name| (first..=last.saturating_add(1)).contains(&name.sequence.get()))
        })
        .collect();
    Ok((plan, unreadable))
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

    /// The whole card; see [`Importer::run_selected`].
    #[cfg(test)]
    pub fn run_once(
        &self,
        target: &ImportTarget,
        control: &ImportControl,
        observer: &dyn Observer,
    ) -> ImportStatus {
        self.run_selected(target, None, control, observer)
    }

    /// One import of the card `target` names, for the one recording that has the take
    /// `selection` among its parts, or for the whole card without one. Leaves `staging/` empty
    /// (unless an `observer` aborted the run, which is what a crash does) and the card's lease
    /// dropped. The plan is cut to that recording before the space is counted, so the rest of
    /// the run (total, progress, space) is about it alone.
    #[cfg(test)]
    pub fn run_selected(
        &self,
        target: &ImportTarget,
        selection: Option<&TakeName>,
        control: &ImportControl,
        observer: &dyn Observer,
    ) -> ImportStatus {
        let scope = selection.map_or(Scope::Card, |take| Scope::Recording(*take));
        self.run(target, scope, control, observer)
    }

    /// The restore of the purged recording `recording` from the card `target` names: its parts
    /// (every one, or none: a card that lacks one is refused) are copied back, encoded and
    /// verified into the takes they were, their take facts are stated, and then, last,
    /// `Restored`. A run that ends before that leaves the recording purged, and the same run
    /// again finishes it. The rest of the card is not touched.
    #[cfg(test)]
    pub fn run_restore(
        &self,
        target: &ImportTarget,
        recording: RecordingId,
        control: &ImportControl,
        observer: &dyn Observer,
    ) -> ImportStatus {
        self.run(target, Scope::Restore(recording), control, observer)
    }

    /// One run of `scope` (the supervisor's way in; [`Importer::run_selected`] and
    /// [`Importer::run_restore`] are the tests'). Leaves `staging/` empty unless an `observer`
    /// aborted the run, which is what a crash does, and the card's lease dropped.
    fn run(
        &self,
        target: &ImportTarget,
        scope: Scope,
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
        let result = self.execute(target, scope, control, observer, &mut run, &store);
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
                selection: progress.selection,
                skipped: progress.skipped,
                restoring: progress.restoring,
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
        scope: Scope,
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
        // Every recording, the binned and purged ones too: their takes are held, and a card
        // that has them is not new (ADR-039 §11). Skipping them is the planner's to decide.
        let recordings = self.library.list_all_recordings().map_err(library_error)?;
        let known = known_takes(&ours, &device);
        // A take stated as stored whose file is not in the store (its recording was purged) is
        // known but not held: a restore copies it again, nothing else does.
        let layout = store.layout();
        let missing = missing_blobs(&everything, |take, stored| {
            layout.take(take, stored).exists()
        });
        let mut held = Held::of(&everything, &recordings, &missing);

        let rules = self.rules.unwrap_or_else(|| profile.rules());
        let mode = match scope {
            Scope::Restore(recording) => PlanMode::Restore {
                recording,
                missing: &missing,
            },
            Scope::Card | Scope::Recording(_) => PlanMode::Import,
        };
        let plan = plan_import(
            &rules,
            &scan.files,
            &known,
            &held.parts,
            &held.hidden,
            &mode,
        );
        // The recording asked for, whole, or the card: a recording that is imported already is a
        // plan that copies nothing, and a take the card does not have fails before any copy. A
        // restore is for one purged recording, whose parts the card must all hold.
        let (plan, unreadable) = match scope {
            Scope::Restore(id) => {
                let purged = recordings
                    .iter()
                    .find(|recording| {
                        recording.id == id && recording.state == RecordingState::Purged
                    })
                    .ok_or(Stop::Error(ImportError::NotPurged { recording: id }))?;
                let plan = select_restoration(plan, purged, &missing, &scan.unreadable)
                    .map_err(Stop::Error)?;
                (plan, Vec::new())
            }
            Scope::Recording(take) => {
                select(plan, &take, scan.unreadable, profile).map_err(Stop::Error)?
            }
            Scope::Card => (plan, scan.unreadable),
        };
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
            failed: unreadable
                .iter()
                .map(|file| TakeFailure {
                    name: file.name.clone(),
                    cause: file.cause.clone(),
                })
                .collect(),
            started_at: self.mint.now(),
            last_done: None,
            selection: scope.selection(),
            skipped: skipped_chains(&plan),
            restoring: scope.restoring(),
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
        let restoring = scope.restoring();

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
            let finished = Finishing {
                ctx: finishing,
                chains,
                shared,
                held: &mut held,
                conflicts,
                restoring,
                end: handoff.consumer(),
                clock: &*self.clock,
                library: &*self.library,
                mint: &*self.mint,
                #[cfg(test)]
                take_fault: self.take_fault.as_ref(),
            }
            .run();
            let copied = copying.join().unwrap_or_else(|_| {
                Err(Stop::Error(ImportError::Environment {
                    message: "the copying thread panicked".to_string(),
                })
                .into())
            });
            combine(finished, copied)
        });
        run.progress = Some(shared.into_progress());
        result?;
        match scope {
            Scope::Restore(id) => self.finish_restore(id, run),
            Scope::Card | Scope::Recording(_) => Ok(()),
        }
    }

    /// The restore of `recording` ended its plan: if every part is back, state `Restored`, and
    /// only then. Anything short of that leaves the recording purged (the take facts that were
    /// stated are right as they are), and running the restore again carries on.
    fn finish_restore(&self, recording: RecordingId, run: &Run) -> Result<(), Stop> {
        let mut causes: Vec<String> = Vec::new();
        if let Some(progress) = &run.progress {
            causes.extend(
                progress
                    .failed
                    .iter()
                    .map(|failure| format!("{}: {}", failure.name, failure.cause)),
            );
            if progress.takes_done != progress.takes_new && causes.is_empty() {
                causes.push(format!(
                    "{} of {} takes were copied",
                    progress.takes_done, progress.takes_new
                ));
            }
        }
        causes.extend(
            run.conflicts
                .iter()
                .map(|conflict| format!("{} is in several recordings", conflict.first_part)),
        );
        if !causes.is_empty() {
            return Err(Stop::Error(ImportError::NotRestored { recording, causes }));
        }
        let fact = Lifecycle::Restored.encode().map_err(|e| {
            Stop::Error(ImportError::Environment {
                message: format!("cannot state the recording: {e}"),
            })
        })?;
        self.library
            .write_user_edit(Subject::Recording(recording), vec![fact])
            .map_err(library_error)
    }
}

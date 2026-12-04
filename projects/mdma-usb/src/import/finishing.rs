//! The finishing stage of an import: what the copying stage hands over is checked, stored and
//! stated, part by part and chain by chain, in plan order. It never touches the card.

use super::control::ImportControl;
use super::copying::Handed;
use super::handoff::{ConsumerEnd, Took};
use super::library::RecordingsLibrary;
use super::{
    library_error, HaltOnExit, PartError, Place, Shared, StageEnd, Step, Stop, TakeRecord,
};
use crate::known::known_wavs;
use crate::register::Mint;
use library_ipc_protocol::{RecordingInfo, RecordingState, TakeRow};
use music_facts::{OpaqueValueError, ServiceValue, Subject};
use music_primitives::{CanonicalHash, RecordingId};
use recorder_import::{
    decide_parts, Assignment, Hidden, PartAction, PartsDecision, PlannedChain, PlannedPart,
    RecorderProfile,
};
use recordings_facts::{
    ImportRecord, RecordedReading, RecordingOrigin, RecordingParts, RecordingsFact, SourceDevice,
    StoredAs, TakeInfo,
};
use recordings_protocol::{Budget, ChainConflict, CurrentTake, ImportError, Phase, TakeFailure};
use retry::Clock;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use storage_primitives::ByteSize;
use take_store::{timed, CpuBudget, PhaseTiming, Staged, StoreError, TakeStore};
use tracing::span::Entered;

/// What the finishing stage needs of the run. It never touches the card.
pub(super) struct StoreCtx<'a> {
    pub(super) control: &'a ImportControl,
    pub(super) profile: RecorderProfile,
    pub(super) device: SourceDevice,
    pub(super) device_name: &'a str,
    pub(super) store: &'a TakeStore,
}

/// What the library holds that the run keeps current as it writes: which take has each WAV's
/// audio, which recordings hold each take, and each recording's parts.
pub(super) struct Held {
    /// Every WAV the library holds a take of: the WAV's hash to the take, whether or not the
    /// take's blob is in the store (`missing` says which are not).
    all_wavs: HashMap<CanonicalHash, CanonicalHash>,
    /// The WAV each encoded take came from (`encoded_from`), by take.
    sources: HashMap<CanonicalHash, CanonicalHash>,
    /// The takes the library states as stored whose blob is not in the store.
    missing: HashSet<CanonicalHash>,
    owners: HashMap<CanonicalHash, Vec<RecordingId>>,
    pub(super) parts: HashMap<RecordingId, Vec<CanonicalHash>>,
    /// The recordings in the bin (binned, purged, or in a state this node does not know): no
    /// import adds to them (ADR-039 §11).
    pub(super) hidden: HashMap<RecordingId, Hidden>,
}

/// Why a recording in `state` takes no import, if it does not.
fn hidden_of(state: RecordingState) -> Option<Hidden> {
    match state {
        RecordingState::Active => None,
        RecordingState::Binned => Some(Hidden::Binned),
        RecordingState::Purged => Some(Hidden::Purged),
        RecordingState::Unknown => Some(Hidden::Unknown),
    }
}

impl Held {
    /// What the library holds: `everything` is every take, `recordings` every recording whatever
    /// its state, and `missing` the takes whose blob is not in the store. The WAV a take was
    /// encoded from is only a duplicate of a stored WAV while that take's blob is there
    /// (ADR-039 §8.2); the take still says which recording the copy belongs to.
    pub(super) fn of(
        everything: &[TakeRow],
        recordings: &[RecordingInfo],
        missing: &HashSet<CanonicalHash>,
    ) -> Self {
        Self {
            all_wavs: known_wavs(everything),
            sources: everything
                .iter()
                .filter_map(|row| Some((row.take.clone(), row.encoded_from.clone()?)))
                .collect(),
            missing: missing.clone(),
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
            hidden: recordings
                .iter()
                .filter_map(|recording| Some((recording.id, hidden_of(recording.state)?)))
                .collect(),
        }
    }

    /// A recording in the bin that holds `take`, other than `except` (the one a restore is
    /// bringing back).
    fn hidden_owner(
        &self,
        take: &CanonicalHash,
        except: Option<RecordingId>,
    ) -> Option<(RecordingId, Hidden)> {
        self.owners.get(take)?.iter().find_map(|id| {
            self.hidden
                .get(id)
                .filter(|_| Some(*id) != except)
                .map(|why| (*id, *why))
        })
    }

    /// The hash the WAV copied for `take` must have: the one it was encoded from, or itself when
    /// it is kept as a WAV. `None` when nothing says (the take is not stated as encoded).
    fn source_of(&self, take: &CanonicalHash) -> Option<CanonicalHash> {
        self.sources.get(take).cloned().or_else(|| {
            self.all_wavs
                .get(take)
                .filter(|kept| *kept == take)
                .cloned()
        })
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
    /// The take that held this audio before this run (from another name or card), whether or
    /// not its blob was there: it says which recording the chain belongs to.
    preexisting: Option<CanonicalHash>,
    /// A recording in the bin holds the take: nothing was stored, only the import stated.
    hidden: Option<(RecordingId, Hidden)>,
    /// What it has cost so far: its recording's facts are still to come.
    cost: TakeRecord,
}

/// What a take cost, and when its copy began and the finishing stage took it.
struct Costed {
    record: TakeRecord,
    began: Duration,
    taken: Duration,
}

/// A part that is stored, and what is left to do for it.
struct Finished {
    take: CanonicalHash,
    /// What is left of it in `staging/`, if it was copied.
    staged: Option<Staged>,
    /// As [`Imported::preexisting`].
    preexisting: Option<CanonicalHash>,
    /// As [`Imported::hidden`].
    hidden: Option<(RecordingId, Hidden)>,
    /// What it cost, if it was copied.
    cost: Option<Costed>,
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

/// The budget as the status names it.
fn budget_of(budget: CpuBudget) -> Budget {
    match budget {
        CpuBudget::Quiet => Budget::Quiet,
        CpuBudget::Full { .. } => Budget::Full,
    }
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

/// The finishing stage: what it needs of the run and of the importer, and what it keeps current
/// as it goes.
pub(super) struct Finishing<'a> {
    pub(super) ctx: StoreCtx<'a>,
    pub(super) chains: &'a [PlannedChain],
    pub(super) shared: &'a Shared<'a>,
    pub(super) held: &'a mut Held,
    pub(super) conflicts: &'a mut Vec<ChainConflict>,
    /// The purged recording this run restores: the one recording in the bin that may take parts.
    pub(super) restoring: Option<RecordingId>,
    /// What the copying stage hands over.
    pub(super) end: ConsumerEnd<'a, Handed>,
    /// The importer's clock, library and mint.
    pub(super) clock: &'a (dyn Clock + Send + Sync),
    pub(super) library: &'a dyn RecordingsLibrary,
    pub(super) mint: &'a dyn Mint,
    #[cfg(test)]
    pub(super) take_fault: Option<&'a super::TakeFault>,
}

impl Finishing<'_> {
    /// Import the chains, in order, from what the copying stage hands over. The hand-off is closed
    /// when this returns, and the other stage is told to stop, however this ended.
    pub(super) fn run(mut self) -> Result<(), StageEnd> {
        let _halt = HaltOnExit(self.shared);
        self.finish_all()
    }

    fn finish_all(&mut self) -> Result<(), StageEnd> {
        let (chains, shared) = (self.chains, self.shared);
        for (chain_at, chain) in chains.iter().enumerate() {
            let first_part = chain.parts[0].file.name.file_name();
            let mut state = ChainState::of(chain, self.held);
            if let Assignment::Conflict(ids) = &chain.assignment {
                self.conflicts.push(ChainConflict {
                    first_part: first_part.clone(),
                    recordings: ids.clone(),
                });
            }
            let mut done: Vec<CanonicalHash> = Vec::new();
            for (part_at, part) in chain.parts.iter().enumerate() {
                if let Some(end) = shared.stop_reason(self.ctx.control) {
                    return Err(end);
                }
                let name = part.file.name.file_name();
                // Everything the finishing stage does for a take says which it is.
                let span = tracing::info_span!("take", take = %name);
                let _entered;
                let Finished {
                    take,
                    staged,
                    preexisting,
                    hidden,
                    mut cost,
                } = match &part.action {
                    PartAction::Known(take) => Finished {
                        take: take.clone(),
                        staged: None,
                        preexisting: None,
                        hidden: None,
                        cost: None,
                    },
                    PartAction::Copy | PartAction::Recopy(_) => {
                        let at = shared.place(chain_at, part_at);
                        match self.finish_copy(&span, at, part, &name)? {
                            Some((finished, entered)) => {
                                _entered = entered;
                                finished
                            }
                            // This chain stops here for this run, so that what is stated of
                            // its recording has no gap; the next chain goes on.
                            None => break,
                        }
                    }
                };
                // The copy is a take that a recording in the bin holds: nothing is added to that
                // recording, and the rest of the chain is left alone like a chain that was
                // skipped by the plan. (The take's import record was written: the card file is
                // imported.)
                if let Some((recording, why)) = hidden {
                    let skip = super::skipped_chain(first_part.clone(), recording, why);
                    shared.stop_chain(chain_at);
                    shared.update(|progress| {
                        progress.skipped.push(skip);
                        progress.finishing = None;
                    });
                    if let Some(staged) = staged {
                        discard(self.ctx.store, &staged);
                    }
                    break;
                }
                // A take that was held before says which recording the chain belongs to.
                if let Some(held_take) = &preexisting {
                    if let Some(conflict) = state.adopt(held_take, self.held) {
                        self.conflicts.push(ChainConflict {
                            first_part: first_part.clone(),
                            recordings: conflict,
                        });
                    }
                }
                done.push(take.clone());
                match decide_parts(&state.assignment, &state.current_parts, &done) {
                    PartsDecision::Write(parts) => {
                        let (written, timing) = timed(self.clock, "recording_facts", None, || {
                            self.write_recording(chain, &mut state.recording, parts.clone())
                        });
                        let id = written?;
                        if let Some(costed) = &mut cost {
                            costed.record.phases.push(timing);
                        }
                        self.held.record(id, &parts);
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
                        involved.extend(self.held.owners.get(&take).cloned().unwrap_or_default());
                        if let Some(recordings) = state.conflict(involved) {
                            self.conflicts.push(ChainConflict {
                                first_part: first_part.clone(),
                                recordings,
                            });
                        }
                    }
                }
                if let Some(staged) = staged {
                    discard(self.ctx.store, &staged);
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

    /// Take the copy of the part at `at` from the copying stage, and store and state its take.
    /// `None` if the part could not be imported: its chain is stopped. The take's span is entered
    /// once the copy is taken, and stays entered for as long as the returned guard lives.
    fn finish_copy<'s>(
        &mut self,
        span: &'s tracing::Span,
        at: Place,
        part: &PlannedPart,
        name: &str,
    ) -> Result<Option<(Finished, Entered<'s>)>, StageEnd> {
        let asked = self.clock.elapsed();
        let copied = match self.receive(at)? {
            Handed::Staged(copied) => copied,
            Handed::Failed { cause, .. } => {
                self.fail_chain(at.chain, name.to_string(), cause);
                return Ok(None);
            }
        };
        let entered = span.enter();
        let taken = self.clock.elapsed();
        let mut record = TakeRecord::new(name);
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
        match self.finish_part(part, at.number, copied.staged, record) {
            Ok(imported) => Ok(Some((
                Finished {
                    take: imported.take,
                    staged: Some(imported.staged),
                    preexisting: imported.preexisting,
                    hidden: imported.hidden,
                    cost: Some(Costed {
                        record: imported.cost,
                        began: copied.began,
                        taken,
                    }),
                },
                entered,
            ))),
            Err(PartError::Failed(cause)) => {
                self.fail_chain(at.chain, name.to_string(), cause);
                Ok(None)
            }
            Err(PartError::Stop(stop)) => Err(stop),
        }
    }

    /// The part could not be imported: its chain stops here, for the copying stage too.
    fn fail_chain(&self, chain: usize, name: String, cause: String) {
        tracing::warn!(%name, %cause, "take not imported");
        self.shared.stop_chain(chain);
        self.shared.update(|progress| {
            progress.failed.push(TakeFailure { name, cause });
            progress.finishing = None;
        });
    }

    /// Wait for what the copying stage hands over for the part at `at`. What it handed over for a
    /// chain this stage has stopped is dropped.
    fn receive(&self, at: Place) -> Result<Handed, StageEnd> {
        let shared = self.shared;
        let stop = || shared.stop_reason(self.ctx.control).is_some();
        loop {
            match self.end.take(&stop) {
                Took::Item(handed) => {
                    if shared.is_stopped(handed.at().chain) {
                        if let Handed::Staged(copied) = handed {
                            discard(self.ctx.store, &copied.staged);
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
                    return Err(shared
                        .stop_reason(self.ctx.control)
                        .unwrap_or(StageEnd::Halted))
                }
            }
        }
    }

    /// Check, store and state one take that was copied. Returns the take and what is left of it in
    /// `staging/` to remove once its recording is stated, and what it has cost so far.
    fn finish_part(
        &mut self,
        part: &PlannedPart,
        number: usize,
        staged: Staged,
        mut cost: TakeRecord,
    ) -> Result<Imported, PartError> {
        let (shared, store) = (self.shared, self.ctx.store);
        let file = &part.file;
        let name = file.name.file_name();
        let total = ByteSize::new(file.file_len);
        let current = |phase| CurrentTake {
            number,
            name: name.clone(),
            phase,
            bytes: Some(total),
        };

        let record = ImportRecord {
            device: self.ctx.device,
            original_name: name.clone(),
            file_len: file.file_len,
            data_size: file.data_size,
            modified: file.modified,
            edited: file.edited,
            head_sha256: staged.head_sha256.clone(),
            tail_sha256: staged.tail_sha256.clone(),
            imported_at: self.mint.now(),
        };
        let encode_error = |e: OpaqueValueError| refuse(store, &staged, e);
        // A part that is copied again for a restore must come out as the take the recording
        // names; anything else would leave the recording pointing at a blob that is not there.
        let wrong_take = |took: &CanonicalHash| match &part.action {
            PartAction::Recopy(expected) if expected != took => {
                Some(refuse(store, &staged, recordings_protocol::ENCODER_CHANGED))
            }
            _ => None,
        };
        // A part that is copied again must be the file that was imported: its WAV is the one the
        // take was encoded from. A card file that is not fails here, before any encoding.
        if let PartAction::Recopy(expected) = &part.action {
            if self
                .held
                .source_of(expected)
                .is_some_and(|wav| wav != staged.content_hash)
            {
                return Err(refuse(
                    store,
                    &staged,
                    "the file on the card is not the one that was imported (its audio differs)",
                ));
            }
        }

        // The same WAV, from this card under another name or from another card: the library
        // holds a take of its audio.
        let existing = self.held.all_wavs.get(&staged.content_hash).cloned();
        if let Some(take) = &existing {
            if let Some(refused) = wrong_take(take) {
                return Err(refused);
            }
            // A recording in the bin holds it: nothing is stored, no recording takes the copy.
            // Only the import is stated, and the chain is skipped.
            let hidden = self.held.hidden_owner(take, self.restoring);
            // Its blob is there: the audio is stored already, and only the import is new.
            if hidden.is_some() || !self.held.missing.contains(take) {
                let facts = vec![record.encode().map_err(encode_error)?];
                shared.finish_take(current(Phase::Storing));
                // The audio is stored already: as the WAV it is itself, else as the FLAC.
                cost.stored = if *take == staged.content_hash {
                    StoredAs::Wav
                } else {
                    StoredAs::Flac
                };
                let (written, timing) = timed(self.clock, "take_facts", None, || {
                    self.library.write(Subject::Content(take.clone()), facts)
                });
                written.map_err(library_error)?;
                cost.phases.push(timing);
                shared.reached(Step::TakeFactsWritten, &name)?;
                return Ok(Imported {
                    take: take.clone(),
                    staged,
                    preexisting: Some(take.clone()),
                    hidden,
                    cost,
                });
            }
        }

        // No blob to stand for it (or a new audio): it is stored. A take that was held without
        // its blob still says which recording the copy belongs to.
        shared.finish_take(current(Phase::Encoding));
        let stored = store
            .store(&staged)
            .map_err(|e| self.store_failure(&name, e))?;
        if let Some(refused) = wrong_take(&stored.take) {
            return Err(refused);
        }
        // The library holds a take of this very audio, and it comes out as another: the encoder
        // is not the one that made it. Adopting would leave the chain diverged, and the next run
        // would make a recording of it: the part fails, and stays failed the same way.
        if existing.as_ref().is_some_and(|held| *held != stored.take) {
            return Err(refuse(store, &staged, recordings_protocol::ENCODER_CHANGED));
        }
        self.held.missing.remove(&stored.take);
        cost.stored = stored.stored;
        cost.budget = stored.budget.map(budget_of);
        cost.phases.extend(stored.timings.iter().copied());
        if stored.stored == StoredAs::Flac {
            shared.reached(Step::Encoded, &name)?;
        }
        shared.reached(Step::Stored, &name)?;
        match (&stored.info.encoded_from, stored.stored) {
            (Some(wav), _) => {
                self.held.all_wavs.insert(wav.clone(), stored.take.clone());
            }
            (None, StoredAs::Wav) => {
                self.held
                    .all_wavs
                    .insert(stored.take.clone(), stored.take.clone());
            }
            (None, StoredAs::Flac) => {}
        }

        shared.finish_take(current(Phase::Storing));
        #[cfg(test)]
        if self.take_fault.is_some_and(|fault| fault(&name)) {
            return Err(refuse(store, &staged, "refused by a test"));
        }
        let info: &TakeInfo = &stored.info;
        let facts = vec![
            info.encode().map_err(encode_error)?,
            record.encode().map_err(encode_error)?,
        ];
        let (written, timing) = timed(self.clock, "take_facts", None, || {
            self.library
                .write(Subject::Content(stored.take.clone()), facts)
        });
        written.map_err(library_error)?;
        cost.phases.push(timing);
        shared.reached(Step::TakeFactsWritten, &name)?;
        Ok(Imported {
            take: stored.take,
            staged,
            preexisting: existing,
            hidden: None,
            cost,
        })
    }

    /// State the recording of `chain`: its parts, and the first time (when its id is minted) its
    /// origin and when it was recorded.
    fn write_recording(
        &self,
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
                    device: self.ctx.device,
                    device_name: self.ctx.device_name.to_string(),
                    profile: self.ctx.profile.id().to_string(),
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

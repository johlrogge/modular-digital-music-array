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
use library_ipc_protocol::{RecordingInfo, TakeRow};
use music_facts::{OpaqueValueError, ServiceValue, Subject};
use music_primitives::{CanonicalHash, RecordingId};
use recorder_import::{
    decide_parts, Assignment, PartAction, PartsDecision, PlannedChain, PlannedPart, RecorderProfile,
};
use recordings_facts::{
    ImportRecord, RecordedReading, RecordingOrigin, RecordingParts, RecordingsFact, SourceDevice,
    StoredAs, TakeInfo,
};
use recordings_protocol::{Budget, ChainConflict, CurrentTake, ImportError, Phase, TakeFailure};
use retry::Clock;
use std::collections::HashMap;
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
    wavs: HashMap<CanonicalHash, CanonicalHash>,
    owners: HashMap<CanonicalHash, Vec<RecordingId>>,
    pub(super) parts: HashMap<RecordingId, Vec<CanonicalHash>>,
}

impl Held {
    pub(super) fn of(everything: &[TakeRow], recordings: &[RecordingInfo]) -> Self {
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

/// A part that is stored, and what is left to do for it.
struct Finished {
    take: CanonicalHash,
    /// What is left of it in `staging/`, if it was copied.
    staged: Option<Staged>,
    /// Its audio was stored already, from another name or card.
    deduped: bool,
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
                    deduped,
                    mut cost,
                } = match &part.action {
                    PartAction::Known(take) => Finished {
                        take: take.clone(),
                        staged: None,
                        deduped: false,
                        cost: None,
                    },
                    PartAction::Copy => {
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
                // A take that is stored already says which recording the chain belongs to.
                if deduped {
                    if let Some(conflict) = state.adopt(&take, self.held) {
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
                    deduped: imported.deduped,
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
        let current = |phase| {
            Some(CurrentTake {
                number,
                name: name.clone(),
                phase,
                bytes: Some(total),
            })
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

        // The same WAV, from this card under another name or from another card: its audio is
        // stored. Only the import is new.
        if let Some(take) = self.held.wavs.get(&staged.content_hash).cloned() {
            let facts = vec![record.encode().map_err(encode_error)?];
            shared.update(|progress| progress.finishing = current(Phase::Storing));
            // The audio is stored already: as the WAV it is itself, else as the FLAC from it.
            cost.stored = if take == staged.content_hash {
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
                take,
                staged,
                deduped: true,
                cost,
            });
        }

        shared.update(|progress| progress.finishing = current(Phase::Encoding));
        let stored = store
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
                self.held.wavs.insert(wav.clone(), stored.take.clone());
            }
            (None, StoredAs::Wav) => {
                self.held
                    .wavs
                    .insert(stored.take.clone(), stored.take.clone());
            }
            (None, StoredAs::Flac) => {}
        }

        shared.update(|progress| progress.finishing = current(Phase::Storing));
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
            deduped: false,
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

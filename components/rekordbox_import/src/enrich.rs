//! What `--enrich` writes of the matched tracks, and how it counts each fact.
//!
//! The enricher collects data: a tally per kind of fact, one [`Change`] per fact it
//! writes, retracts or keeps, and the warnings. How that is said is `words`.
//!
//! The hashes it is given are the library's own (see `canonical_results`): one hash is one
//! library track, so a grid, a dry-run plan and an energy are each decided once per track.

use crate::backfill;
use crate::grid::{describe, last_import_grid, plan_grid_action, GridAction, Reading};
use crate::metadata::{self, Fact};
use crate::precision::{ImportInput, Precision};
use crate::report::track_ref;
use library_ipc_client::{Bpm, ClaimedCue, ContentHash, CueInfo, Key, LayerName, TrackInfo};
use music_facts::{BeatGrid, MusicValue};
use rekordbox_import_report::{
    Change, ChangeAction, ChangeWhy, FactKind, FactTallies, GridRow, Mode, Section, TrackRef,
    Warning, WarningKind,
};
use rekordbox_xml::RekordboxTrack;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// The key of a rekordbox `Tonality`. rekordbox writes Camelot (`8A`) as well as
/// traditional notation (`Abm`, `C`, `F#m`, `Bb`); `Key`'s parser takes both.
pub(crate) fn parse_tonality(tonality: &str) -> Option<Key> {
    tonality.parse::<Key>().ok()
}

/// What an `--enrich` did, or with `--dry-run` would do, per kind of fact. Every fact the
/// import acts on lands in exactly one of the tally's counts; a track with no such fact (no
/// TEMPO, no BPM, a BPM of 0) is in none. Energy has its own report
/// ([`EnergyReport`](crate::EnergyReport)), so `facts.energy` is empty here.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EnrichReport {
    pub facts: FactTallies,
    /// Every fact written, retracted or kept, grouped by library track, the tracks in the order
    /// their first copy is visited (`words` lists them by section in that order; no line
    /// depends on another's place). With `--dry-run`, the ones that would be.
    pub changes: Vec<Change>,
    pub warnings: Vec<Warning>,
    /// The grids-only re-read: one row per library track (ADR-069 §7).
    pub grid_rows: Vec<GridRow>,
    /// The first failure of a write or retract that is worth another try: the library was
    /// unreachable. A refusal (an older node that does not know the fact, say) is a counted,
    /// reported failure and never set here.
    pub(crate) transient: Option<String>,
}

impl EnrichReport {
    /// Note that a write failed with `error`: transient when the library could not be reached.
    fn note_failure(&mut self, error: &library_ipc_client::ClientError) {
        if error.is_unreachable() && self.transient.is_none() {
            self.transient = Some(error.to_string());
        }
    }

    /// The facts written: what the library receives, which is what the user sees change.
    #[cfg(test)]
    pub fn applied(&self) -> usize {
        self.facts.applied()
    }

    /// The grid changes the summary lists: written, retracted or kept.
    #[cfg(test)]
    pub fn grid_changes(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(
            |c| matches!(c, Change::Grid { action, .. } if *action != ChangeAction::Conflict),
        )
    }
}

/// Add `from`'s counts to `to`'s. Every field is named (no `..`), so a field added to the tally
/// does not compile until it is summed here too.
fn add_tally(
    to: &mut rekordbox_import_report::FactTally,
    from: &rekordbox_import_report::FactTally,
) {
    let rekordbox_import_report::FactTally {
        applied,
        unchanged,
        kept_local,
        kept_mdma_edit,
        failed,
        unknown_source,
        bar_one_late,
    } = *from;
    to.applied += applied;
    to.unchanged += unchanged;
    to.kept_local += kept_local;
    to.kept_mdma_edit += kept_mdma_edit;
    to.failed += failed;
    to.unknown_source += unknown_source;
    to.bar_one_late += bar_one_late;
}

impl EnrichReport {
    /// List `change`. A library track's adopted cues kept (#250 C4) are listed once, however
    /// many of its copies, or batches of them, saw it adopted.
    fn list(&mut self, change: Change) {
        let listed = change.keeps_adopted_cues()
            && self
                .changes
                .iter()
                .any(|c| c.keeps_adopted_cues() && c.entity() == change.entity());
        if !listed {
            self.changes.push(change);
        }
    }

    /// Add what `other` did: the tallies sum, the changes and warnings follow. Every field is
    /// named (no `..`), so a field added to the report or its tallies does not compile until
    /// it is carried here too.
    pub fn absorb(&mut self, other: EnrichReport) {
        let EnrichReport {
            facts:
                FactTallies {
                    bpm,
                    key,
                    beat_grid,
                    cues,
                    energy,
                    metadata,
                },
            changes,
            warnings,
            grid_rows,
            transient,
        } = other;
        let to = &mut self.facts;
        add_tally(&mut to.bpm, &bpm);
        add_tally(&mut to.key, &key);
        add_tally(&mut to.beat_grid, &beat_grid);
        add_tally(&mut to.cues, &cues);
        add_tally(&mut to.metadata, &metadata);
        let rekordbox_import_report::EnergyTally {
            applied,
            cleared,
            kept_local,
            unchanged,
            failed,
        } = energy;
        to.energy.applied += applied;
        to.energy.cleared += cleared;
        to.energy.kept_local += kept_local;
        to.energy.unchanged += unchanged;
        to.energy.failed += failed;
        for change in changes {
            self.list(change);
        }
        self.warnings.extend(warnings);
        self.grid_rows.extend(grid_rows);
        if self.transient.is_none() {
            self.transient = transient;
        }
    }

    /// This report of an attempt that followed `earlier`, one whose writes partly failed
    /// because the library was unreachable. What lasts of `earlier` stands: the facts it wrote
    /// or retracted (this attempt saw them as unchanged, so they count as applied and are
    /// listed), and the warnings this attempt does not repeat, except the failed writes and
    /// retracts themselves (they were the reason to try again). Decisions it listed (a
    /// conflict, an MDMA edit kept) are not carried: this attempt decides them again.
    pub fn after_attempt(mut self, mut earlier: EnrichReport) -> EnrichReport {
        let sections = [
            Section::Bpm,
            Section::Key,
            Section::BeatGrid,
            Section::Cue,
            Section::Metadata,
        ];
        for section in sections {
            if let (Some(now), Some(before)) = (
                self.facts.tally_mut(section),
                earlier.facts.tally_mut(section),
            ) {
                now.applied += before.applied;
                now.unchanged = now.unchanged.saturating_sub(before.applied);
            }
        }
        earlier
            .changes
            .retain(|c| matches!(c.action(), ChangeAction::Write | ChangeAction::Retract));
        earlier.changes.append(&mut self.changes);
        self.changes = earlier.changes;
        let mut carried: Vec<Warning> = Vec::new();
        for warning in earlier.warnings {
            let retried = matches!(
                warning.kind,
                WarningKind::FactWriteFailed { .. } | WarningKind::FactRetractFailed { .. }
            );
            if !retried && !carried.contains(&warning) && !self.warnings.contains(&warning) {
                carried.push(warning);
            }
        }
        carried.append(&mut self.warnings);
        self.warnings = carried;
        self
    }

    /// Why a fact could not be written because the library was unreachable, if one could not:
    /// what is worth another try. A refusal or a value that does not parse is not one.
    pub fn write_failure(&self) -> Option<&str> {
        self.transient.as_deref()
    }
}

/// Decide and write the facts of one library track (`entity`, the library's own hash of it)
/// from all the rekordbox `copies` of it: the grid once (copies that disagree on it are a
/// conflict, MDMA's stays), each copy's BPM, key and cues, the metadata the copies decide
/// together, and with `energy` the rating. The one path of an import (`import_collection`) and
/// of the per-track job (`job`). Writes are idempotent: applying again finds what is written
/// and says unchanged.
///
/// `settled` are copies an earlier call already applied, `fresh` the ones to apply now. The
/// decisions of the whole track (the grid choice, the metadata the copies decide together, the
/// rating copies that dispute) see all of them; the facts of each copy (BPM, key, cues, its
/// rating) are applied and counted for the fresh ones only, so a copy is counted once however
/// often its track is decided again. The report lists the decisions in the order of the
/// copies. `matched` (the dry run's plan) is the same path with no settled copies.
///
/// The dry run's duplicate check (a fact planned once is unchanged for the next copy) does not
/// span calls: the job is real-run only.
#[allow(clippy::too_many_arguments)]
pub fn apply_entity(
    library: &mdma_client::LibraryBackend,
    input: ImportInput,
    dry_run: bool,
    mode: Mode,
    energy: Option<&mut crate::energy::EnergySync>,
    entity: &ContentHash,
    settled: &[&RekordboxTrack],
    fresh: &[&RekordboxTrack],
) -> EnrichReport {
    let mut report = EnrichReport::default();
    let copies: Vec<&RekordboxTrack> = settled.iter().chain(fresh).copied().collect();
    let choice = crate::report::choose_grid(&copies);
    Enricher::new(library, input, dry_run, mode).entity(
        &mut report,
        entity,
        &copies,
        settled.len(),
        &choice,
        energy,
    );
    report
}

/// What happened to a fact the enricher tried to write.
enum Written {
    Applied,
    /// A dry run: an earlier copy of the same library track already planned it.
    Duplicate,
    Failed,
}

/// Writes the facts of matched rekordbox tracks to the library, and counts each one in
/// the [`EnrichReport`] as written, unchanged, kept local or failed.
pub(crate) struct Enricher<'a> {
    library: &'a mdma_client::LibraryBackend,
    /// The source the facts are written as, and the precision they are compared at:
    /// both chosen by the input stage.
    input: ImportInput,
    dry_run: bool,
    /// What the selection imports: BPM, key and grid are applied whatever the kinds say (a
    /// grids-only re-read applies the grid alone).
    mode: Mode,
    /// Dry run only: the facts (library track, kind, new value) already counted as written.
    planned: RefCell<HashSet<(ContentHash, FactKind, Option<String>)>>,
}

impl<'a> Enricher<'a> {
    pub(crate) fn new(
        library: &'a mdma_client::LibraryBackend,
        input: ImportInput,
        dry_run: bool,
        mode: Mode,
    ) -> Self {
        Self {
            library,
            input,
            dry_run,
            mode,
            planned: Default::default(),
        }
    }
}

/// A plain value fact, written or retracted.
fn value(
    track: &TrackRef,
    entity: &ContentHash,
    kind: FactKind,
    old: Option<String>,
    new: String,
) -> Change {
    Change::Value {
        track: track.clone(),
        entity: entity.as_str().to_string(),
        kind,
        action: ChangeAction::Write,
        old,
        new: Some(new),
        why: None,
    }
}

/// `cue` as the cue it states, when it is one.
fn incoming_cue(cue: &MusicValue) -> Option<CueInfo> {
    match cue {
        MusicValue::MemoryCue {
            position_ms,
            kind,
            label,
            index,
        } => Some(CueInfo {
            position_ms: *position_ms,
            kind: kind.clone(),
            label: label.clone(),
            index: *index,
        }),
        _ => None,
    }
}

/// Are `incoming` and `held` the same cue but for the position: the same kind, slot and label?
/// An incoming cue without a label matches whatever label the held one has (USB sticks carry no
/// cue names).
fn same_cue_but_position(precision: Precision, incoming: &CueInfo, held: &CueInfo) -> bool {
    precision.same_cue_kind(&incoming.kind, &held.kind)
        && (incoming.label.is_none() || held.label == incoming.label)
        && held.index == incoming.index
}

/// Does `incoming` state `claim`, rekordbox's cue: the same kind, label and slot at the place
/// rekordbox claimed it, or (unless the grid is rewritten, when claims and incoming cues are both
/// in the new grid's terms and meet raw) at the place the library shows it (a stick made from
/// the library)?
fn states_claim(
    precision: Precision,
    incoming: &CueInfo,
    claim: &ClaimedCue,
    rewrites_grid: bool,
) -> bool {
    let stated_at = |ms: u32| precision.same_ms(incoming.position_ms, ms);
    same_cue_but_position(precision, incoming, &claim.claimed)
        && (stated_at(claim.claimed.position_ms)
            || (!rewrites_grid && stated_at(claim.shown.position_ms)))
}

/// Is `incoming` a cue the library shows, among `shown`? The library shows its cues on its beats
/// (ADR-059 §3). An incoming cue is current where the library shows it (a stick made from the
/// library), or where rekordbox claimed the cue shown: the stick that gave the cues, after the
/// grid was shifted in MDMA.
///
/// An incoming cue that states a live rekordbox claim not being `retired` is current even when
/// the library does not show that claim: a user's cue in its slot hides it (ADR-059 §3), and the
/// claim is still there to be stated, so a re-import writes nothing.
fn is_current_cue(
    precision: Precision,
    track: &TrackInfo,
    incoming: &CueInfo,
    shown: &[CueInfo],
    retired: &[ClaimedCue],
    rewrites_grid: bool,
) -> bool {
    track.rekordbox_cues.iter().any(|claim| {
        !retired.contains(claim) && states_claim(precision, incoming, claim, rewrites_grid)
    }) || shown.iter().any(|c| {
        same_cue_but_position(precision, incoming, c)
            && (precision.same_ms(incoming.position_ms, c.position_ms)
                || track.rekordbox_cues.iter().any(|claim| {
                    claim.shown == *c
                        && precision.same_ms(incoming.position_ms, claim.claimed.position_ms)
                }))
    })
}

/// Did the user adopt `track`'s cues (#250 C4)? As the projection says it (`cue_owner`, from
/// its one predicate of the user's live `CuesAdopted`). A library that does not say is read as
/// not adopted: no adoption predates the field.
fn cues_adopted(track: &TrackInfo) -> bool {
    matches!(
        track.cue_owner,
        Some(library_ipc_client::CueOwner::Yours { adopted: Some(_) })
    )
}

/// The cues the library shows, but for the ones whose rekordbox claim is `retired` (and still
/// live: a claim already retracted is not shown any more).
fn shown_without(track: &TrackInfo, retired: &[ClaimedCue]) -> Vec<CueInfo> {
    let mut shown = track.memory_cues.clone();
    for claim in retired.iter().filter(|c| track.rekordbox_cues.contains(c)) {
        if let Some(at) = shown.iter().position(|c| *c == claim.shown) {
            shown.remove(at);
        }
    }
    shown
}

/// The failing write of `change`, as a warning.
fn write_failed(change: &Change, error: String) -> Warning {
    Warning {
        track: Some(change.track().clone()),
        kind: WarningKind::FactWriteFailed {
            fact: change.kind(),
            error,
        },
    }
}

impl Enricher<'_> {
    /// Write `fact` unless this is a dry run; either way say whether it counts as applied.
    fn write(
        &self,
        report: &mut EnrichReport,
        hash: &ContentHash,
        change: &Change,
        fact: Fact,
    ) -> Written {
        if self.dry_run {
            // Nothing is written, so a second copy would still find the library as it was:
            // a fact already planned is what the real run's second copy sees as unchanged.
            // `hash` is the library's own (see `canonical_results`): one plan per track.
            let new = match change {
                Change::Grid { new, .. } | Change::Value { new, .. } => new.clone(),
            };
            let planned = (hash.clone(), change.kind(), new);
            return if self.planned.borrow_mut().insert(planned) {
                Written::Applied
            } else {
                Written::Duplicate
            };
        }
        let written = match fact {
            Fact::Typed(value) => self.library.write_fact_as(hash, value, &self.input.source),
            Fact::Service(key, value) => {
                self.library
                    .write_service_fact_as(hash, &key, value, &self.input.source)
            }
        };
        match written {
            Ok(()) => Written::Applied,
            Err(e) => {
                report.note_failure(&e);
                report.warnings.push(write_failed(change, e.to_string()));
                Written::Failed
            }
        }
    }

    /// Write `fact` and count it in the tally of its section; an applied one is listed.
    /// Energy is never put: the energy sync counts it.
    fn put(
        &self,
        report: &mut EnrichReport,
        hash: &ContentHash,
        change: Change,
        fact: impl Into<Fact>,
    ) {
        let written = self.write(report, hash, &change, fact.into());
        let Some(tally) = report.facts.tally_mut(change.kind().section()) else {
            return;
        };
        match written {
            Written::Applied => {
                tally.applied += 1;
                report.changes.push(change);
            }
            Written::Duplicate => tally.unchanged += 1,
            Written::Failed => tally.failed += 1,
        }
    }

    /// The facts (and, with `energy`, the rating) of every matched rekordbox track.
    /// `progress` is told how many tracks are done of how many.
    pub(crate) fn matched(
        &self,
        matched: &[(&RekordboxTrack, ContentHash)],
        grid_choices: &std::collections::HashMap<&ContentHash, crate::report::GridChoice<'_>>,
        mut energy: Option<&mut crate::energy::EnergySync>,
        progress: &mut dyn FnMut(usize, usize),
    ) -> EnrichReport {
        let mut report = EnrichReport::default();
        // The rekordbox copies of each library track, in the order its first copy is visited.
        let mut order: Vec<&ContentHash> = Vec::new();
        let mut groups: HashMap<&ContentHash, Vec<&RekordboxTrack>> = HashMap::new();
        for (track, hash) in matched {
            groups
                .entry(hash)
                .or_insert_with(|| {
                    order.push(hash);
                    Vec::new()
                })
                .push(*track);
        }
        let mut done = 0;
        for hash in order {
            progress(done, matched.len());
            let copies = &groups[hash];
            self.entity(
                &mut report,
                hash,
                copies,
                0,
                &grid_choices[hash],
                energy.as_deref_mut(),
            );
            done += copies.len();
        }
        progress(matched.len(), matched.len());
        report
    }

    /// The one decision path for a library track: its grid (decided once, from the choice over
    /// all its rekordbox `copies`), the facts of each copy, the metadata the copies decide
    /// together, and the rating. `entity` is the library's own hash of the track (see
    /// `canonical_results`). The first `settled` copies were applied by an earlier call: they
    /// take part in the decisions and nothing else.
    fn entity(
        &self,
        report: &mut EnrichReport,
        entity: &ContentHash,
        copies: &[&RekordboxTrack],
        settled: usize,
        choice: &crate::report::GridChoice<'_>,
        mut energy: Option<&mut crate::energy::EnergySync>,
    ) {
        let mut grid_decided: HashSet<ContentHash> = HashSet::new();
        // The decisions of the whole track are listed against its first copy, whichever copy
        // is applied now: the same conflict reads the same however the copies arrive.
        let Some(first) = copies.first() else {
            return;
        };
        let group = track_ref(first);
        let mut retired: Vec<ClaimedCue> = Vec::new();
        if let Some(energy) = energy.as_deref_mut() {
            energy.note_copies(copies.iter().map(|track| (*track, entity)));
        }
        for (at, rb_track) in copies.iter().enumerate().skip(settled) {
            // The current facts; when they cannot be fetched everything but the cues is
            // written.
            let fetched = self.library.get_track(entity);
            let existing = fetched.as_ref().ok();
            // Copies of the track that are one grid within 2 ms: the one the library already
            // holds survives, else the one with the most beats (ADR-069 §4).
            let base = last_import_grid(existing);
            let preferred = choice.preferring(
                base.as_ref(),
                existing.and_then(|t| t.beat_grid.as_ref()),
                self.input.precision,
            );
            let choice = preferred.as_ref().unwrap_or(choice);

            let grid_action = if self.mode.is_grids_only() {
                // The grids-only re-read: the evidence gate decides, and the row says what.
                match backfill::plan(&mut grid_decided, entity, choice, existing, &self.input) {
                    Some((action, verdict)) => {
                        if verdict == rekordbox_import_report::GridVerdict::Unread {
                            report.facts.beat_grid.failed += 1;
                        }
                        report
                            .grid_rows
                            .push(backfill::row(&group, verdict, existing, choice));
                        action
                    }
                    None => GridAction::Nothing,
                }
            } else {
                plan_grid_action(
                    &mut grid_decided,
                    entity,
                    choice,
                    last_import_grid(existing).as_ref(),
                    existing.and_then(|t| t.beat_grid.as_ref()),
                    Reading::of(&self.input, existing),
                )
            };
            // Rekordbox's cues are restated only on a track the library gave and whose cues
            // the user did not adopt (ADR-059 §5); else they are left alone and it is said.
            let restate_cues = self.mode.includes(Section::Cue)
                && match &fetched {
                    Ok(track) if cues_adopted(track) => {
                        self.keep_adopted_cues(report, entity, &group);
                        false
                    }
                    Ok(_) => true,
                    Err(e) => {
                        report.warnings.push(Warning {
                            track: Some(track_ref(rb_track)),
                            kind: WarningKind::FactReadFailed {
                                section: Section::Cue,
                                error: e.to_string(),
                            },
                        });
                        false
                    }
                };
            // Rekordbox's cues are restated once per library track, by its first fresh copy,
            // against the cues of all copies; the later copies see them as retracted.
            if at == settled && restate_cues {
                retired = self.retire_cues(report, entity, &group, existing, &grid_action, copies);
            }
            self.track(
                rb_track,
                entity,
                existing,
                grid_action,
                restate_cues.then_some(retired.as_slice()),
                &group,
                report,
            );
            if at == settled && self.mode.includes(Section::Metadata) {
                self.metadata(copies, entity, &fetched, &group, report);
            }
            if let Some(energy) = energy.as_deref_mut() {
                energy.track(
                    self.library,
                    &self.input.source,
                    rb_track,
                    entity,
                    fetched.as_ref(),
                );
                report.warnings.extend(energy.take_warnings());
            }
        }
    }

    /// The facts of one matched rekordbox track. `existing` is the library track as it is
    /// now (none when it could not be fetched: everything but the cues is then written).
    /// `retired` is none when rekordbox's cues are not restated on the track.
    #[allow(clippy::too_many_arguments)]
    fn track(
        &self,
        rb_track: &RekordboxTrack,
        hash: &ContentHash,
        existing: Option<&TrackInfo>,
        grid_action: GridAction,
        retired: Option<&[ClaimedCue]>,
        group: &TrackRef,
        report: &mut EnrichReport,
    ) {
        let who = track_ref(rb_track);
        let rewrites_grid = matches!(grid_action, GridAction::Write { .. });

        // rekordbox writes AverageBpm="0.00" for a track it has not analysed: no BPM.
        // (a grids-only re-read leaves BPM and key alone)
        if let Some(bpm_f32) = rb_track
            .average_bpm
            .filter(|b| *b != 0.0 && self.mode.includes(Section::Bpm))
        {
            match Bpm::from_f32(bpm_f32) {
                Err(e) => {
                    report.warnings.push(Warning {
                        track: Some(who.clone()),
                        kind: WarningKind::BpmUnusable {
                            bpm: bpm_f32.to_string(),
                            error: e.to_string(),
                        },
                    });
                    report.facts.bpm.failed += 1;
                }
                Ok(bpm)
                    if existing
                        .and_then(|t| t.bpm)
                        .is_some_and(|current| self.input.precision.same_bpm(bpm, current)) =>
                {
                    report.facts.bpm.unchanged += 1
                }
                Ok(bpm) => {
                    let old = existing.and_then(|t| t.bpm).map(|b| b.to_string());
                    let change = value(&who, hash, FactKind::Bpm, old, bpm_f32.to_string());
                    self.put(report, hash, change, MusicValue::Bpm(bpm));
                }
            }
        }

        if let Some(tonality) = rb_track
            .tonality
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && self.mode.includes(Section::Key))
        {
            match parse_tonality(tonality) {
                None => {
                    report.warnings.push(Warning {
                        track: Some(who.clone()),
                        kind: WarningKind::KeyNotUnderstood {
                            key: tonality.to_string(),
                        },
                    });
                    report.facts.key.failed += 1;
                }
                Some(key) if existing.and_then(|t| t.key) == Some(key) => {
                    report.facts.key.unchanged += 1
                }
                Some(key) => {
                    let old = existing.and_then(|t| t.key).map(|k| k.to_string());
                    let change = value(&who, hash, FactKind::Key, old, tonality.to_string());
                    self.put(report, hash, change, MusicValue::Key(key));
                }
            }
        }

        self.beat_grid(hash, group, existing, grid_action, report);

        // Cues not restated (none `retired`: adopted, or the track unread): no cue of
        // rekordbox's is stated.
        let Some(retired) = retired else {
            return;
        };
        // Guard: a cue that already exists in the projection is not written. An incoming
        // cue without a label matches whatever label the existing cue has (USB sticks
        // carry no cue names). The cues about to be retracted do not count as existing.
        let shown_now = existing.map(|t| shown_without(t, retired));
        let cues = if self.mode.includes(Section::Cue) {
            rekordbox_roundtrip::cues_from_position_marks(rb_track.cues.marks())
        } else {
            Vec::new()
        };
        for cue in cues {
            let already_current = match (incoming_cue(&cue), existing, &shown_now) {
                (Some(incoming), Some(t), Some(shown)) => is_current_cue(
                    self.input.precision,
                    t,
                    &incoming,
                    shown,
                    retired,
                    rewrites_grid,
                ),
                _ => false,
            };
            if already_current {
                report.facts.cues.unchanged += 1;
            } else {
                let change = value(&who, hash, FactKind::Cue, None, cue.to_string());
                self.put(report, hash, change, cue);
            }
        }
    }

    /// The cues rekordbox claimed that rekordbox no longer states, and so are retracted: an
    /// import restates rekordbox's cues (ADR-059 §3), so a cue it dropped or moved goes, and the
    /// moved one is written as the new claim. Only rekordbox's claims are looked at: a cue of
    /// another source stays. Every slot is stated (hot cues A to H are all editable). `copies`
    /// are all the rekordbox copies of the library track: a cue any of them states stays. A copy
    /// whose cues could not be read ([`Cues::Unread`]) states nothing and says nothing: when no
    /// copy stated its cues, nothing is retracted. Retracted first, as a superseded grid is, and
    /// listed.
    ///
    /// A claim is stated by an incoming cue of the same kind, label and slot at the same place
    /// ([`states_claim`]); when the grid is rewritten by this import, claims and incoming cues
    /// are both in the new grid's terms and meet raw.
    fn retire_cues(
        &self,
        report: &mut EnrichReport,
        hash: &ContentHash,
        who: &TrackRef,
        existing: Option<&TrackInfo>,
        grid_action: &GridAction,
        copies: &[&RekordboxTrack],
    ) -> Vec<ClaimedCue> {
        let Some(t) = existing.filter(|_| self.mode.includes(Section::Cue)) else {
            return Vec::new();
        };
        let precision = self.input.precision;
        let rewrites_grid = matches!(grid_action, GridAction::Write { .. });
        let stated: Vec<&&RekordboxTrack> =
            copies.iter().filter(|copy| copy.cues.is_stated()).collect();
        if stated.is_empty() {
            return Vec::new();
        }
        let incoming: Vec<CueInfo> = stated
            .iter()
            .flat_map(|copy| rekordbox_roundtrip::cues_from_position_marks(copy.cues.marks()))
            .filter_map(|cue| incoming_cue(&cue))
            .collect();
        let stale: Vec<ClaimedCue> = t
            .rekordbox_cues
            .iter()
            .filter(|claim| {
                !incoming
                    .iter()
                    .any(|q| states_claim(precision, q, claim, rewrites_grid))
            })
            .cloned()
            .collect();
        for claim in &stale {
            self.retract_cue(report, hash, who, &claim.claimed);
        }
        stale
    }

    /// List `hash`, a library track whose cues the user adopted, as one whose cues are kept:
    /// the import writes and retracts none of its cues (ADR-059 §5, the named
    /// exception to ADR-063 §4.4). Listed once per library track, by every batch of its copies
    /// that sees it adopted (the report keeps one); a dry run lists it the same.
    fn keep_adopted_cues(&self, report: &mut EnrichReport, hash: &ContentHash, who: &TrackRef) {
        report.list(Change::Value {
            track: who.clone(),
            entity: hash.as_str().to_string(),
            kind: FactKind::Cue,
            action: ChangeAction::KeptMdma,
            old: None,
            new: None,
            why: None,
        });
    }

    /// Retract `claim`, rekordbox's cue, and list it; a dry run lists it once.
    fn retract_cue(
        &self,
        report: &mut EnrichReport,
        hash: &ContentHash,
        who: &TrackRef,
        claim: &CueInfo,
    ) {
        let cue = MusicValue::MemoryCue {
            position_ms: claim.position_ms,
            kind: claim.kind.clone(),
            label: claim.label.clone(),
            index: claim.index,
        };
        let change = Change::Value {
            track: who.clone(),
            entity: hash.as_str().to_string(),
            kind: FactKind::Cue,
            action: ChangeAction::Retract,
            old: Some(cue.to_string()),
            new: None,
            why: None,
        };
        let retracted = if self.dry_run {
            let planned = (hash.clone(), FactKind::Cue, Some(format!("retract {cue}")));
            Ok(self.planned.borrow_mut().insert(planned))
        } else {
            self.library.retract_fact_as(hash, cue, &self.input.source)
        };
        match retracted {
            Ok(true) => {
                report.facts.cues.applied += 1;
                report.changes.push(change);
            }
            // Nothing to retract: already gone, or a duplicate of a dry run's plan.
            Ok(false) => {}
            Err(e) => {
                report.note_failure(&e);
                report.warnings.push(Warning {
                    track: Some(who.clone()),
                    kind: WarningKind::FactRetractFailed {
                        fact: FactKind::Cue,
                        error: e.to_string(),
                        before_write: false,
                    },
                });
                report.facts.cues.failed += 1;
            }
        }
    }

    /// The metadata the rekordbox `copies` of one library track state, once per track: each
    /// field they agree on and that differs from the library's (in the stick's form, see
    /// [`metadata`]) is written and listed `old -> new`; a field they disagree on is left
    /// alone and listed as a conflict. `fetched` is the library track as it is now; when it,
    /// or the track's `rekordbox.*` facts, cannot be read, what needs it is left alone with a
    /// warning.
    fn metadata(
        &self,
        copies: &[&RekordboxTrack],
        hash: &ContentHash,
        fetched: &Result<TrackInfo, library_ipc_client::ClientError>,
        who: &TrackRef,
        report: &mut EnrichReport,
    ) {
        let read_failed = |error: String| Warning {
            track: Some(who.clone()),
            kind: WarningKind::FactReadFailed {
                section: Section::Metadata,
                error,
            },
        };
        let existing = match fetched {
            Ok(existing) => existing,
            Err(e) => {
                report.warnings.push(read_failed(e.to_string()));
                return;
            }
        };
        let service =
            match self
                .library
                .get_service_facts(hash, metadata::NAMESPACE, LayerName::default())
            {
                Ok(service) => Some(service),
                Err(e) => {
                    report.warnings.push(read_failed(e.to_string()));
                    None
                }
            };
        let plan = metadata::plan(copies, existing, service.as_ref());
        let tally = &mut report.facts.metadata;
        tally.unchanged += plan.unchanged;
        tally.failed += plan.failed;
        tally.kept_local += plan.conflicts.len();
        for conflict in plan.conflicts {
            report.changes.push(Change::Value {
                track: who.clone(),
                entity: hash.as_str().to_string(),
                kind: FactKind::Metadata(conflict.field),
                action: ChangeAction::Conflict,
                old: conflict.old,
                new: None,
                why: Some(ChangeWhy::CopiesDisagree {
                    copies: conflict.copies,
                }),
            });
        }
        for field in plan.changes {
            let kind = FactKind::Metadata(field.field);
            let change = value(who, hash, kind, field.old, field.new);
            self.put(report, hash, change, field.fact);
        }
    }

    /// Retract the grid `old` (as stored, as the rekordbox source); true when it was there. A
    /// failure is a warning and a failed grid.
    fn retract_grid(
        &self,
        report: &mut EnrichReport,
        hash: &ContentHash,
        who: &TrackRef,
        old: BeatGrid,
    ) -> bool {
        match self
            .library
            .retract_fact_as(hash, MusicValue::BeatGrid(old), &self.input.source)
        {
            Ok(retracted) => retracted,
            Err(e) => {
                report.note_failure(&e);
                report.warnings.push(Warning {
                    track: Some(who.clone()),
                    kind: WarningKind::FactRetractFailed {
                        fact: FactKind::BeatGrid,
                        error: e.to_string(),
                        before_write: false,
                    },
                });
                report.facts.beat_grid.failed += 1;
                false
            }
        }
    }

    fn beat_grid(
        &self,
        hash: &ContentHash,
        who: &TrackRef,
        existing: Option<&TrackInfo>,
        grid_action: GridAction,
        report: &mut EnrichReport,
    ) {
        let current = existing.and_then(|t| t.beat_grid.as_ref());
        let old = current.map(describe);
        let grid_change = |action, old: Option<String>, new: Option<String>, why| Change::Grid {
            track: who.clone(),
            entity: hash.as_str().to_string(),
            action,
            old,
            new,
            via: None,
            why,
        };
        match grid_action {
            GridAction::Nothing => {}
            GridAction::Conflict { copies } => {
                report.facts.beat_grid.kept_local += 1;
                report.changes.push(grid_change(
                    ChangeAction::Conflict,
                    old,
                    None,
                    ChangeWhy::CopiesDisagree { copies },
                ));
            }
            // A dry run knows whether the retract will find the fact from the method the grid
            // is stored with: both inputs write as the rekordbox source and with a method, so
            // a grid with a method is one the retract cancels. A grid without one (written
            // before methods) may be another source's: the dry run cannot tell, says so, and
            // does not count it as a write, so that a repeated dry run does not promise a
            // write the real run never makes.
            GridAction::RetractTruncation(stored) if self.dry_run => {
                let tally = &mut report.facts.beat_grid;
                let (action, count) = match stored.method {
                    Some(_) => (ChangeAction::Retract, &mut tally.applied),
                    None => (ChangeAction::RetractIfImported, &mut tally.unknown_source),
                };
                *count += 1;
                report.changes.push(grid_change(
                    action,
                    Some(describe(&stored)),
                    None,
                    ChangeWhy::VariableTempo,
                ));
            }
            GridAction::RetractTruncation(stored) => {
                let retracted = self.library.retract_fact_as(
                    hash,
                    MusicValue::BeatGrid(stored),
                    &self.input.source,
                );
                match retracted {
                    Ok(true) => {
                        report.facts.beat_grid.applied += 1;
                        report.changes.push(grid_change(
                            ChangeAction::Retract,
                            Some(describe(&stored)),
                            None,
                            ChangeWhy::VariableTempo,
                        ));
                    }
                    // Nothing to retract: the grid came from another source.
                    Ok(false) => report.facts.beat_grid.unchanged += 1,
                    Err(e) => {
                        report.note_failure(&e);
                        report.warnings.push(Warning {
                            track: Some(who.clone()),
                            kind: WarningKind::FactRetractFailed {
                                fact: FactKind::BeatGrid,
                                error: e.to_string(),
                                before_write: false,
                            },
                        });
                        report.facts.beat_grid.failed += 1;
                    }
                }
            }
            unchanged @ (GridAction::Unchanged | GridAction::BarOneLate) => {
                report.facts.beat_grid.unchanged += 1;
                if unchanged == GridAction::BarOneLate {
                    report.facts.beat_grid.bar_one_late += 1;
                }
                // The grids-only re-read finishes a run cut between the assert and the retract:
                // every other grid the rekordbox source still has live (whatever its method,
                // bar or rebuild: the library lists them all) goes, beneath the exact one it
                // shows. A second run sends retracts that find nothing: the log does not grow.
                let latest = existing
                    .and_then(|t| t.rekordbox_beat_grid)
                    .filter(|g| g.precision() == music_facts::GridPrecision::Fine);
                if let (true, false, Some(latest)) =
                    (self.mode.is_grids_only(), self.dry_run, latest)
                {
                    let superseded: Vec<BeatGrid> = existing
                        .map(|t| t.rekordbox_grids.clone())
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|grid| *grid != latest)
                        .collect();
                    let mut retracted = false;
                    for old in superseded {
                        retracted |= self.retract_grid(report, hash, who, old);
                    }
                    if retracted {
                        report.facts.beat_grid.unchanged -= 1;
                        report.facts.beat_grid.applied += 1;
                    }
                }
            }
            GridAction::KeepMdma { rekordbox } => {
                report.facts.beat_grid.kept_mdma_edit += 1;
                report.changes.push(grid_change(
                    ChangeAction::KeptMdma,
                    old,
                    Some(describe(&rekordbox)),
                    ChangeWhy::EditedInMdma,
                ));
            }
            GridAction::Write {
                grid: new_grid,
                case,
                retract,
            } => {
                // The grid is written with the method this input obtained it by.
                let new_grid = BeatGrid {
                    method: Some(self.input.method),
                    ..new_grid
                };
                let mut change = grid_change(
                    ChangeAction::Write,
                    old,
                    Some(describe(&new_grid)),
                    case.why(),
                );
                if let Change::Grid { via, .. } = &mut change {
                    *via = new_grid.method.map(|m| m.to_string());
                }
                // Assert the new grid first, then retract the superseded one (one order for
                // every import). The new grid is the latest, so it is the one shown, and a run
                // cut between the two leaves a grid: the re-run finds it (and the grids-only
                // re-read retracts the legacy twin it left). A dry run retracts nothing.
                let failed = report.facts.beat_grid.failed;
                self.put(report, hash, change, MusicValue::BeatGrid(new_grid));
                if report.facts.beat_grid.failed != failed {
                    return;
                }
                // (never the grid just written: a retract cancels every equal assertion of the
                // source, the new one too)
                if let (Some(old), false) = (retract.filter(|old| *old != new_grid), self.dry_run) {
                    self.retract_grid(report, hash, who, old);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::{EnergyTally, FactTallies, FactTally};

    /// A tally with every count set, each to another number from `base` on. Named field by
    /// field (no `..`), so a field added to the tally does not compile until it is set here.
    fn every_count(base: usize) -> FactTally {
        FactTally {
            applied: base,
            unchanged: base + 1,
            kept_local: base + 2,
            kept_mdma_edit: base + 3,
            failed: base + 4,
            unknown_source: base + 5,
            bar_one_late: base + 6,
        }
    }

    /// Every tally of a report with every count set, each section to other numbers.
    fn every_tally() -> FactTallies {
        FactTallies {
            bpm: every_count(1),
            key: every_count(11),
            beat_grid: every_count(21),
            cues: every_count(31),
            metadata: every_count(41),
            energy: EnergyTally {
                applied: 51,
                cleared: 52,
                kept_local: 53,
                unchanged: 54,
                failed: 55,
            },
        }
    }

    /// The reports of a stick import's tracks are added up (`absorb`): no count is dropped
    /// (#250: `bar_one_late` was), and the sum of two is each count doubled.
    #[test]
    fn absorbing_a_report_carries_every_count() {
        let report = super::EnrichReport {
            facts: every_tally(),
            ..super::EnrichReport::default()
        };
        let mut sum = super::EnrichReport::default();
        sum.absorb(report.clone());
        assert_eq!(sum.facts, report.facts);

        sum.absorb(report);
        let doubled = |t: FactTally| FactTally {
            applied: 2 * t.applied,
            unchanged: 2 * t.unchanged,
            kept_local: 2 * t.kept_local,
            kept_mdma_edit: 2 * t.kept_mdma_edit,
            failed: 2 * t.failed,
            unknown_source: 2 * t.unknown_source,
            bar_one_late: 2 * t.bar_one_late,
        };
        assert_eq!(
            sum.facts,
            FactTallies {
                bpm: doubled(every_count(1)),
                key: doubled(every_count(11)),
                beat_grid: doubled(every_count(21)),
                cues: doubled(every_count(31)),
                metadata: doubled(every_count(41)),
                energy: EnergyTally {
                    applied: 102,
                    cleared: 104,
                    kept_local: 106,
                    unchanged: 108,
                    failed: 110,
                },
            }
        );
    }

    /// A retract cancels every equal assertion of the source, the one just written too: a
    /// superseded grid that equals the new one is not retracted.
    #[test]
    fn a_superseded_grid_equal_to_the_new_one_is_not_retracted() {
        use crate::grid::{GridAction, GridCase};
        use crate::test_support::{hash, FakeLibrary};
        let lib = FakeLibrary::new();
        let enricher = super::Enricher::new(
            &lib.backend,
            crate::ImportInput::stick("0.66.0"),
            false,
            rekordbox_import_report::Mode::default(),
        );
        let grid = music_facts::BeatGrid {
            method: Some(music_facts::GridMethod::RekordboxStick),
            ..music_facts::BeatGrid::new(500, library_ipc_client::Bpm::from_f32(128.0).unwrap(), 4)
        };
        let who = rekordbox_import_report::TrackRef {
            who: "A - T".into(),
            artist: None,
            title: "T".into(),
            rekordbox_id: 1,
            location: "/a".into(),
        };
        let mut report = super::EnrichReport::default();
        enricher.beat_grid(
            &hash('d'),
            &who,
            None,
            GridAction::Write {
                grid,
                case: GridCase::NoEarlierImport,
                retract: Some(grid),
            },
            &mut report,
        );
        assert_eq!(lib.facts_of(&hash('d')).len(), 1, "{report:?}");
        assert_eq!(report.facts.beat_grid.applied, 1);
    }

    #[test]
    fn a_refusal_is_not_transient_so_it_is_never_retried() {
        use library_ipc_client::{ClientError, ProtocolError};
        let mut report = super::EnrichReport::default();
        report.note_failure(&ClientError::Protocol(ProtocolError::InvalidRequest {
            message: "unknown variant".into(),
        }));
        assert_eq!(report.write_failure(), None);
    }

    #[test]
    fn tonality_in_any_notation_is_a_key() {
        use library_ipc_client::Key;
        for (tonality, expected) in [
            ("Abm", "G#m"),
            ("C", "C"),
            ("F#m", "F#m"),
            ("Bb", "A#"),
            ("8A", "Am"),
            ("11B", "A"),
        ] {
            let key = super::parse_tonality(tonality)
                .unwrap_or_else(|| panic!("{tonality} should parse"));
            assert_eq!(
                key,
                expected.parse::<Key>().unwrap(),
                "{tonality} vs {expected}"
            );
        }
    }

    #[test]
    fn unparseable_tonality_is_not_a_key() {
        assert_eq!(super::parse_tonality("H#"), None);
        assert_eq!(super::parse_tonality("nonsense"), None);
    }
}

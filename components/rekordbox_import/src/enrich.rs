//! What `--enrich` writes of the matched tracks, and how it counts each fact.
//!
//! The enricher collects data: a tally per kind of fact, one [`Change`] per fact it
//! writes, retracts or keeps, and the warnings. How that is said is `words`.
//!
//! The hashes it is given are the library's own (see `canonical_results`): one hash is one
//! library track, so a grid, a dry-run plan and an energy are each decided once per track.

use crate::grid::{describe, last_import_grid, plan_grid_action, GridAction};
use crate::metadata::{self, Fact};
use crate::precision::ImportInput;
use crate::report::track_ref;
use library_ipc_client::{Bpm, ContentHash, Key, LayerName, TrackInfo};
use music_facts::{BeatGrid, MusicValue};
use rekordbox_import_report::{
    Change, ChangeAction, ChangeWhy, FactKind, FactTallies, Kinds, Section, TrackRef, Warning,
    WarningKind,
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
    /// Every fact written, retracted or kept, in the order the tracks were visited.
    /// With `--dry-run`, the ones that would be.
    pub changes: Vec<Change>,
    pub warnings: Vec<Warning>,
}

impl EnrichReport {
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
    /// The kinds of the selection: BPM, key and grid are applied whatever it says.
    kinds: Kinds,
    /// The library tracks whose metadata is decided: all rekordbox copies of a track decide
    /// it together, once.
    metadata_decided: RefCell<HashSet<ContentHash>>,
    /// Dry run only: the facts (library track, kind, new value) already counted as written.
    planned: RefCell<HashSet<(ContentHash, FactKind, Option<String>)>>,
}

impl<'a> Enricher<'a> {
    pub(crate) fn new(
        library: &'a mdma_client::LibraryBackend,
        input: ImportInput,
        dry_run: bool,
        kinds: Kinds,
    ) -> Self {
        Self {
            library,
            input,
            dry_run,
            kinds,
            metadata_decided: Default::default(),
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
        warnings: &mut Vec<Warning>,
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
                warnings.push(write_failed(change, e.to_string()));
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
        let written = self.write(&mut report.warnings, hash, &change, fact.into());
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
        let mut grid_decided: HashSet<ContentHash> = HashSet::new();
        // The rekordbox copies of each library track, for the metadata they decide together.
        let mut copies: HashMap<&ContentHash, Vec<&RekordboxTrack>> = HashMap::new();
        if self.kinds.includes(Section::Metadata) {
            for (track, hash) in matched {
                copies.entry(hash).or_default().push(*track);
            }
        }
        if let Some(energy) = energy.as_deref_mut() {
            energy.note_copies(matched.iter().map(|(track, hash)| (*track, hash)));
        }
        for (done, (rb_track, hash)) in matched.iter().enumerate() {
            progress(done, matched.len());
            // The current facts; when they cannot be fetched everything is written.
            let fetched = self.library.get_track(hash);
            let existing = fetched.as_ref().ok();

            // The BeatGrid is decided once per library track, from the choice over all
            // its rekordbox copies (see `plan_grid_action`). `hash` is the library's own
            // hash of the track (see `canonical_results`), so one track is one decision.
            let grid_action = plan_grid_action(
                &mut grid_decided,
                hash,
                &grid_choices[hash],
                last_import_grid(hash).as_ref(),
                existing.and_then(|t| t.beat_grid.as_ref()),
                self.input.precision,
            );
            self.track(rb_track, hash, existing, grid_action, &mut report);
            if let Some(copies) = copies.get(hash) {
                self.metadata(copies, hash, &fetched, &track_ref(rb_track), &mut report);
            }

            if let Some(energy) = energy.as_deref_mut() {
                energy.track(
                    self.library,
                    &self.input.source,
                    rb_track,
                    hash,
                    fetched.as_ref(),
                );
                report.warnings.extend(energy.take_warnings());
            }
        }
        progress(matched.len(), matched.len());
        report
    }

    /// The facts of one matched rekordbox track. `existing` is the library track as it is
    /// now (none when it could not be fetched: everything is then written).
    fn track(
        &self,
        rb_track: &RekordboxTrack,
        hash: &ContentHash,
        existing: Option<&TrackInfo>,
        grid_action: GridAction,
        report: &mut EnrichReport,
    ) {
        let who = track_ref(rb_track);

        // rekordbox writes AverageBpm="0.00" for a track it has not analysed: no BPM.
        if let Some(bpm_f32) = rb_track.average_bpm.filter(|b| *b != 0.0) {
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
            .filter(|t| !t.is_empty())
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

        self.beat_grid(hash, &who, existing, grid_action, report);

        // Guard: a cue that already exists in the projection is not written. An incoming
        // cue without a label matches whatever label the existing cue has (USB sticks
        // carry no cue names).
        let precision = self.input.precision;
        let cues = if self.kinds.includes(Section::Cue) {
            rekordbox_roundtrip::cues_from_position_marks(&rb_track.position_marks)
        } else {
            Vec::new()
        };
        for cue in cues {
            let already_current = match (&cue, existing) {
                (
                    MusicValue::MemoryCue {
                        position_ms,
                        kind,
                        label,
                        index,
                    },
                    Some(t),
                ) => t.memory_cues.iter().any(|c| {
                    precision.same_ms(*position_ms, c.position_ms)
                        && precision.same_cue_kind(kind, &c.kind)
                        && (label.is_none() || c.label == *label)
                        && c.index == *index
                }),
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
        if !self.metadata_decided.borrow_mut().insert(hash.clone()) {
            return;
        }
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
            GridAction::Unchanged => report.facts.beat_grid.unchanged += 1,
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
                // Retract the superseded grid first, so it cannot resurface when the
                // new one is retracted later. A dry run retracts nothing.
                let retracted = match retract {
                    Some(old) if !self.dry_run => self
                        .library
                        .retract_fact_as(hash, MusicValue::BeatGrid(old), &self.input.source)
                        .map(|_| ()),
                    _ => Ok(()),
                };
                match retracted {
                    Ok(()) => self.put(report, hash, change, MusicValue::BeatGrid(new_grid)),
                    Err(e) => {
                        report.warnings.push(Warning {
                            track: Some(who.clone()),
                            kind: WarningKind::FactRetractFailed {
                                fact: FactKind::BeatGrid,
                                error: e.to_string(),
                                before_write: true,
                            },
                        });
                        report.facts.beat_grid.failed += 1;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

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

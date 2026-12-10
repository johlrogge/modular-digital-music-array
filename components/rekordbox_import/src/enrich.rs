//! What `--enrich` writes of the matched tracks, and how it counts each fact.

use crate::grid::{describe_grid_change, last_import_grid, plan_grid_action, GridAction, GridCase};
use crate::precision::ImportInput;
use crate::report::who;
use library_ipc_client::{Bpm, ContentHash, Key, TrackInfo};
use music_facts::{BeatGrid, MusicValue};
use rekordbox_xml::RekordboxTrack;
use std::io::Write;

/// The key of a rekordbox `Tonality`. rekordbox writes Camelot (`8A`) as well as
/// traditional notation (`Abm`, `C`, `F#m`, `Bb`); `Key`'s parser takes both.
pub(crate) fn parse_tonality(tonality: &str) -> Option<Key> {
    tonality.parse::<Key>().ok()
}

/// What `--enrich` did, or with `--dry-run` would do, for one kind of fact. Every fact
/// the import acts on lands in exactly one of the five. A track with no such fact (no
/// TEMPO, no BPM, a BPM of 0) is in none: there is nothing to count.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    /// Written (retracted, for a grid that was only the first anchor).
    pub applied: usize,
    /// Already what the library shows, or already written for another copy of the track:
    /// nothing written.
    pub unchanged: usize,
    /// The rekordbox copies disagree: the library is left as it is.
    pub kept_local: usize,
    /// A grid edited in MDMA after the last import: MDMA's stays, to be exported.
    pub kept_mdma_edit: usize,
    /// A value that does not parse (a BPM or Tonality), or that the library would not
    /// read or accept: nothing was done.
    pub failed: usize,
}

/// What the playlist writes of an import did, or with `--dry-run` would do.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PlaylistTally {
    /// Playlists written, new and replaced.
    pub written: usize,
    /// Of those, the ones that replaced an existing playlist.
    pub replaced: usize,
    /// Playlists not written: nothing matched, or a name that cannot be used.
    pub skipped: usize,
    pub failed: usize,
}

impl PlaylistTally {
    pub fn summary(&self, dry_run: bool) -> String {
        if dry_run {
            format!(
                "Playlists (dry run): would write {}, skipped {}",
                self.written, self.skipped
            )
        } else {
            format!(
                "Playlists: written {} (replaced {}), skipped {}, failed {}",
                self.written, self.replaced, self.skipped, self.failed
            )
        }
    }
}

impl Tally {
    fn describe(&self, label: &str, dry_run: bool) -> String {
        let apply = if dry_run { "would apply" } else { "applied" };
        format!(
            "  {label:<12} {apply} {}, unchanged {}, kept local {} (conflict), kept MDMA edit {}, \
             failed {}",
            self.applied, self.unchanged, self.kept_local, self.kept_mdma_edit, self.failed
        )
    }
}

/// The tallies of an `--enrich`, per kind of fact. Energy has its own report
/// ([`EnergyReport`](crate::EnergyReport)); playlists have [`PlaylistTally`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EnrichReport {
    pub bpm: Tally,
    pub key: Tally,
    pub beat_grid: Tally,
    pub memory_cues: Tally,
    /// One entry per grid the import changed or kept: old to new first beat and bpm,
    /// with why ([`describe_grid_change`](crate::grid::describe_grid_change)).
    pub grid_changes: Vec<GridChange>,
}

/// A line of the import report about one grid, and the case that applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridChange {
    pub(crate) case: GridCase,
    pub(crate) line: String,
}

impl GridChange {
    /// Edited in both MDMA and rekordbox since the last import.
    pub fn is_conflict(&self) -> bool {
        self.case == GridCase::EditedInBoth
    }

    pub fn line(&self) -> &str {
        &self.line
    }
}

impl EnrichReport {
    /// The facts written: what the library receives, which is what the user sees change.
    pub fn applied(&self) -> usize {
        self.bpm.applied + self.key.applied + self.beat_grid.applied + self.memory_cues.applied
    }

    pub fn summary(&self, dry_run: bool) -> String {
        let head = if dry_run {
            format!(
                "Enrich (dry run, nothing written; {} fact(s) would be written):",
                self.applied()
            )
        } else {
            format!("Enrich ({} fact(s) written):", self.applied())
        };
        let mut lines = vec![
            head,
            self.bpm.describe("BPM", dry_run),
            self.key.describe("Key", dry_run),
            self.beat_grid.describe("Beat grid", dry_run),
        ];
        lines.extend(
            self.grid_changes
                .iter()
                .map(|change| format!("    grid: {}", change.line())),
        );
        lines.push(self.memory_cues.describe("Memory cues", dry_run));
        lines.join("\n")
    }
}

/// Writes the facts of matched rekordbox tracks to the library, and counts each one in
/// the [`EnrichReport`] as written, unchanged, kept local or failed.
pub(crate) struct Enricher<'a> {
    library: &'a mdma_client::LibraryBackend,
    /// The source the facts are written as, and the precision they are compared at:
    /// both chosen by the input stage.
    input: ImportInput,
    dry_run: bool,
    /// Dry run only: the facts (library track, what) already counted as written.
    planned: std::cell::RefCell<std::collections::HashSet<(ContentHash, String)>>,
    /// Where the `[dry-run]` lines go, and where the warnings and failures go.
    out: std::cell::RefCell<&'a mut dyn Write>,
    err: std::cell::RefCell<&'a mut dyn Write>,
}

impl<'a> Enricher<'a> {
    pub(crate) fn new(
        library: &'a mdma_client::LibraryBackend,
        input: ImportInput,
        dry_run: bool,
        out: &'a mut dyn Write,
        err: &'a mut dyn Write,
    ) -> Self {
        Self {
            library,
            input,
            dry_run,
            planned: Default::default(),
            out: out.into(),
            err: err.into(),
        }
    }
}

impl Enricher<'_> {
    /// A line for `out`. These lines are diagnostics: a writer that has failed fails the
    /// summary written to it next.
    fn say(&self, line: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.out.borrow_mut(), "{line}");
    }

    /// A line for `err`.
    fn warn(&self, line: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.err.borrow_mut(), "{line}");
    }

    /// Write `fact` unless this is a dry run; either way count it as applied (or failed).
    fn write(
        &self,
        tally: &mut Tally,
        hash: &ContentHash,
        kind: &str,
        what: &str,
        who: &str,
        fact: MusicValue,
    ) {
        if self.dry_run {
            // Nothing is written, so a second copy would still find the library as it was:
            // a fact already planned is what the real run's second copy sees as unchanged.
            if self
                .planned
                .borrow_mut()
                .insert((hash.clone(), what.to_string()))
            {
                self.say(format_args!("[dry-run] Would write {what} for {who}"));
                tally.applied += 1;
            } else {
                tally.unchanged += 1;
            }
            return;
        }
        match self.library.write_fact_as(hash, fact, &self.input.source) {
            Ok(()) => tally.applied += 1,
            Err(e) => {
                self.warn(format_args!("Failed to write {kind} for {who}: {e}"));
                tally.failed += 1;
            }
        }
    }

    /// The facts (and, with `energy`, the rating) of every matched rekordbox track.
    pub(crate) fn matched(
        &self,
        matched: &[(&RekordboxTrack, ContentHash)],
        grid_choices: &std::collections::HashMap<&ContentHash, crate::report::GridChoice<'_>>,
        mut energy: Option<&mut crate::energy::EnergySync>,
    ) -> EnrichReport {
        let mut report = EnrichReport::default();
        let mut grid_decided: std::collections::HashSet<&ContentHash> =
            std::collections::HashSet::new();
        for (rb_track, hash) in matched {
            // The current facts; when they cannot be fetched everything is written.
            let fetched = self.library.get_track(hash);
            let existing = fetched.as_ref().ok();

            // The BeatGrid is decided once per library track, from the choice over all
            // its rekordbox copies (see `plan_grid_action`).
            let grid_action = plan_grid_action(
                &mut grid_decided,
                hash,
                &grid_choices[hash],
                last_import_grid(hash).as_ref(),
                existing.and_then(|t| t.beat_grid.as_ref()),
                self.input.precision,
            );
            self.track(rb_track, hash, existing, grid_action, &mut report);

            if let Some(energy) = energy.as_deref_mut() {
                let mut err = self.err.borrow_mut();
                energy.track(
                    self.library,
                    &self.input.source,
                    rb_track,
                    hash,
                    fetched.as_ref(),
                    &mut **err,
                );
            }
        }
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
        let who = who(rb_track);

        // rekordbox writes AverageBpm="0.00" for a track it has not analysed: no BPM.
        if let Some(bpm_f32) = rb_track.average_bpm.filter(|b| *b != 0.0) {
            match Bpm::from_f32(bpm_f32) {
                Err(e) => {
                    self.warn(format_args!(
                        "warning: unusable AverageBpm {bpm_f32} for {who} ({e}); no BPM written"
                    ));
                    report.bpm.failed += 1;
                }
                Ok(bpm)
                    if existing
                        .and_then(|t| t.bpm)
                        .is_some_and(|current| self.input.precision.same_bpm(bpm, current)) =>
                {
                    report.bpm.unchanged += 1
                }
                Ok(bpm) => {
                    let what = format!("BPM {bpm_f32}");
                    self.write(
                        &mut report.bpm,
                        hash,
                        "BPM",
                        &what,
                        &who,
                        MusicValue::Bpm(bpm),
                    );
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
                    self.warn(format_args!(
                        "warning: unrecognised Tonality '{tonality}' for {who}; no Key written"
                    ));
                    report.key.failed += 1;
                }
                Some(key) if existing.and_then(|t| t.key) == Some(key) => report.key.unchanged += 1,
                Some(key) => {
                    let what = format!("Key {tonality}");
                    self.write(
                        &mut report.key,
                        hash,
                        "Key",
                        &what,
                        &who,
                        MusicValue::Key(key),
                    );
                }
            }
        }

        self.beat_grid(
            hash,
            &who,
            existing,
            grid_action,
            &mut report.beat_grid,
            &mut report.grid_changes,
        );

        // Guard: a cue that already exists in the projection is not written. An incoming
        // cue without a label matches whatever label the existing cue has (USB sticks
        // carry no cue names).
        let precision = self.input.precision;
        let cues = rekordbox_roundtrip::cues_from_position_marks(&rb_track.position_marks);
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
                report.memory_cues.unchanged += 1;
            } else {
                let what = cue.to_string();
                self.write(&mut report.memory_cues, hash, "MemoryCue", &what, &who, cue);
            }
        }
    }

    fn beat_grid(
        &self,
        hash: &ContentHash,
        who: &str,
        existing: Option<&TrackInfo>,
        grid_action: GridAction,
        tally: &mut Tally,
        changes: &mut Vec<GridChange>,
    ) {
        let current = existing.and_then(|t| t.beat_grid.as_ref());
        match grid_action {
            GridAction::Nothing => {}
            GridAction::Conflict { copies } => {
                tally.kept_local += 1;
                if self.dry_run {
                    self.say(format_args!(
                        "[dry-run] Would write no BeatGrid for {who}: {copies} rekordbox tracks \
                         have different grids"
                    ));
                }
            }
            // The dry run cannot know whether the retract finds the fact (it may be another
            // source's grid): it counts "would apply", where the real run may find
            // "unchanged" when there was nothing to retract.
            GridAction::RetractTruncation(old) if self.dry_run => {
                self.say(format_args!(
                    "[dry-run] Would retract beat grid {old} for {who}: variable tempo, the \
                     grid is only the first anchor"
                ));
                tally.applied += 1;
            }
            GridAction::RetractTruncation(old) => {
                match self.library.retract_fact_as(
                    hash,
                    MusicValue::BeatGrid(old),
                    &self.input.source,
                ) {
                    Ok(true) => tally.applied += 1,
                    // Nothing to retract: the grid came from another source.
                    Ok(false) => tally.unchanged += 1,
                    Err(e) => {
                        self.warn(format_args!("Failed to retract BeatGrid for {who}: {e}"));
                        tally.failed += 1;
                    }
                }
            }
            GridAction::Unchanged => tally.unchanged += 1,
            GridAction::KeepMdma { rekordbox } => {
                tally.kept_mdma_edit += 1;
                let change = GridChange {
                    case: GridCase::EditedInMdma,
                    line: describe_grid_change(who, GridCase::EditedInMdma, current, &rekordbox),
                };
                if self.dry_run {
                    self.say(format_args!(
                        "[dry-run] Would keep MDMA's grid: {}",
                        change.line()
                    ));
                }
                changes.push(change);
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
                let change = GridChange {
                    case,
                    line: describe_grid_change(who, case, current, &new_grid),
                };
                if self.dry_run {
                    self.say(format_args!(
                        "[dry-run] Would write beat grid {new_grid} for {who}"
                    ));
                    tally.applied += 1;
                    changes.push(change);
                    return;
                }
                // Retract the superseded grid first, so it cannot resurface when the
                // new one is retracted later.
                let retracted = match retract {
                    Some(old) => self
                        .library
                        .retract_fact_as(hash, MusicValue::BeatGrid(old), &self.input.source)
                        .map(|_| ()),
                    None => Ok(()),
                };
                match retracted {
                    Ok(()) => {
                        let applied_before = tally.applied;
                        self.write(
                            tally,
                            hash,
                            "BeatGrid",
                            "BeatGrid",
                            who,
                            MusicValue::BeatGrid(new_grid),
                        );
                        if tally.applied > applied_before {
                            changes.push(change);
                        }
                    }
                    Err(e) => {
                        self.warn(format_args!("Failed to write BeatGrid for {who}: {e}"));
                        tally.failed += 1;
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

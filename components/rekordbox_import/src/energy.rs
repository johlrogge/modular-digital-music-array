//! The merge of rekordbox ratings into the energy of the library (ADR-034).
//!
//! Rekordbox XML has no modification time per field, so "the most recent value wins" is
//! decided against the last value exchanged: the stars, per track, as of the last import
//! or export ([`Bases`]). That base is a three-way merge's third leg
//! (`rekordbox_roundtrip::decide`). Where the bases are kept between runs is the caller's.

use std::collections::HashMap;

use library_ipc_client::{ClientError, ContentHash, FactSource, MusicValue, TrackInfo};
use mdma_client::LibraryBackend;
use rekordbox_import_report::{
    Change, ChangeAction, EnergyConflict, EnergyTally, FactKind, Warning, WarningKind,
};
use rekordbox_roundtrip::{decide, Decision, Stars};
use rekordbox_xml::RekordboxTrack;
use serde::{Deserialize, Serialize};

/// The stars last exchanged per track, by content hash; none counts as 0. Serialized as
/// the plain map, so whoever keeps it decides the format around it.
/// The CLI's `rekordbox-exchange.json` depends on this `serde(transparent)` shape.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bases(HashMap<ContentHash, Stars>);

impl Bases {
    /// The bases of an input that is not an exchange MDMA took part in (a USB stick,
    /// ADR-057 decision 6): every base is 0 stars. Nothing of it is ever loaded or kept;
    /// callers drop what `EnergySync::finish` gives back.
    pub fn unrecorded() -> Self {
        Self::default()
    }

    /// The stars last exchanged for `hash`; none counts as 0.
    pub fn base(&self, hash: &ContentHash) -> Stars {
        self.0.get(hash).copied().unwrap_or(Stars::NONE)
    }

    pub fn set_base(&mut self, hash: &ContentHash, stars: Stars) {
        self.0.insert(hash.clone(), stars);
    }
}

/// What an import did, or with `--dry-run` would do, to the energy of the matched tracks.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnergyReport {
    /// What was done to the tracks; `failed` counts the tracks the library would not answer
    /// for or accept: nothing was done to them.
    pub tally: EnergyTally,
    /// Tracks whose energy was left alone though rekordbox changed its rating.
    pub conflicts: Vec<EnergyConflict>,
    /// The energy written or cleared (with a dry run, that would be), per track.
    pub changes: Vec<Change>,
    pub warnings: Vec<Warning>,
}

impl EnergyReport {
    /// The one line for stdout.
    pub fn summary(&self, dry_run: bool) -> String {
        crate::words::energy_summary(&self.tally, dry_run)
    }
}

/// The merge of Rekordbox ratings into the energy of the library, track by track
/// (ADR-034 §2): `new` with the loaded [`Bases`], `track` for each matched track, then
/// `finish`.
///
/// For each track the three stars are the base in the [`Bases`], the rating in Rekordbox
/// now, and the energy the library shows. A change taken from Rekordbox is written as
/// the source the input stage chose (`source`: `rekordbox_source` for XML), or
/// retracted from every source that writes energy when it is a clear. Afterwards the
/// base of every matched track is the rating, conflicts included, so that each is
/// reported once. A dry run writes neither facts nor base. Loading and saving the
/// exchange is the caller's: this only merges.
pub struct EnergySync {
    bases: Bases,
    dry_run: bool,
    report: EnergyReport,
    /// The library tracks merged so far: a track is merged once, however many rekordbox
    /// copies matched it (the hash is the library's own, see `canonical_results`).
    seen: std::collections::HashSet<ContentHash>,
    /// Library tracks whose rekordbox copies rate it differently: left alone, reported.
    disputed: std::collections::HashSet<ContentHash>,
}

impl EnergySync {
    pub fn new(bases: Bases, dry_run: bool) -> Self {
        Self {
            bases,
            dry_run,
            report: EnergyReport::default(),
            seen: Default::default(),
            disputed: Default::default(),
        }
    }

    /// Tell the merge which rekordbox tracks matched which library tracks, before any
    /// `track`: a library track whose copies rate it differently has no one rating to merge,
    /// so it is a conflict and its energy is left as it is.
    pub fn note_copies<'t>(
        &mut self,
        copies: impl IntoIterator<Item = (&'t RekordboxTrack, &'t ContentHash)>,
    ) {
        let mut first: HashMap<&ContentHash, Stars> = HashMap::new();
        for (track, hash) in copies {
            let theirs = Stars::from_rating(track.rating);
            match first.get(hash) {
                None => {
                    first.insert(hash, theirs);
                }
                Some(earlier) if *earlier == theirs => {}
                Some(earlier) => {
                    if self.disputed.insert(hash.clone()) {
                        self.report.conflicts.push(EnergyConflict {
                            track: crate::report::track_ref(track),
                            ours: None,
                            ours_stars: earlier.to_string(),
                            theirs: theirs.to_string(),
                        });
                    }
                }
            }
        }
    }

    /// The warnings so far, taken: a caller that interleaves them with others asks after
    /// each track. What it does not take stays in the [`EnergyReport`].
    pub fn take_warnings(&mut self) -> Vec<Warning> {
        std::mem::take(&mut self.report.warnings)
    }

    /// Merge the rating of one matched track. `shown` is the track as the library has
    /// it, which the caller already fetched; the error when it could not be. What goes
    /// wrong is a warning in the report.
    pub fn track(
        &mut self,
        library: &LibraryBackend,
        source: &FactSource,
        rb_track: &RekordboxTrack,
        hash: &ContentHash,
        shown: Result<&TrackInfo, &ClientError>,
    ) {
        // Once per library track: a later copy of it finds what the first one did.
        if !self.seen.insert(hash.clone()) {
            if !self.disputed.contains(hash) {
                self.report.tally.unchanged += 1;
            }
            return;
        }
        if self.disputed.contains(hash) {
            self.report.tally.kept_local += 1;
            return;
        }
        let who = crate::report::track_ref(rb_track);
        let shown = match shown {
            Ok(track) => track.energy,
            Err(e) => {
                self.report.warnings.push(Warning {
                    track: Some(who),
                    kind: WarningKind::EnergyReadFailed {
                        error: e.to_string(),
                    },
                });
                self.report.tally.failed += 1;
                return;
            }
        };
        let Self {
            bases,
            dry_run,
            report,
            ..
        } = self;
        let dry_run = *dry_run;
        let version = source.version.as_str();
        let theirs = Stars::from_rating(rb_track.rating);
        let ours = Stars::from_energy(shown);
        let change = |action, new: Option<String>| Change::Value {
            track: who.clone(),
            entity: hash.as_str().to_string(),
            kind: FactKind::Energy,
            action,
            old: shown.map(|energy| energy.to_string()),
            new,
            why: None,
        };
        let outcome = match (decide(bases.base(hash), theirs, ours), shown) {
            (Decision::Keep | Decision::Converged, _) => {
                report.tally.unchanged += 1;
                Ok(())
            }
            (Decision::Conflict, Some(ours)) => {
                report.tally.kept_local += 1;
                report.conflicts.push(EnergyConflict {
                    track: who.clone(),
                    ours: Some(ours.value()),
                    ours_stars: Stars::from_energy(Some(ours)).to_string(),
                    theirs: theirs.to_string(),
                });
                Ok(())
            }
            (Decision::Conflict, None) => {
                unreachable!("a conflict needs a local energy: an unrated local gives way")
            }
            (Decision::Take(stars), _) => match stars.to_energy() {
                None if dry_run => {
                    report.tally.cleared += 1;
                    report.changes.push(change(ChangeAction::Retract, None));
                    Ok(())
                }
                None => library.retract_energy(hash, version).map(|_| {
                    report.tally.cleared += 1;
                    report.changes.push(change(ChangeAction::Retract, None));
                }),
                Some(energy) if dry_run => {
                    report.tally.applied += 1;
                    report.changes.push(change(
                        ChangeAction::Write,
                        Some(format!("{energy} ({stars})")),
                    ));
                    Ok(())
                }
                Some(energy) => library
                    .write_fact_as(hash, MusicValue::Energy(energy), source)
                    .map(|()| {
                        report.tally.applied += 1;
                        report.changes.push(change(
                            ChangeAction::Write,
                            Some(format!("{energy} ({stars})")),
                        ));
                    }),
            },
        };
        match outcome {
            Ok(()) if !dry_run => bases.set_base(hash, theirs),
            Ok(()) => {}
            Err(e) => {
                report.warnings.push(Warning {
                    track: Some(who),
                    kind: WarningKind::EnergyWriteFailed {
                        error: e.to_string(),
                    },
                });
                report.tally.failed += 1;
            }
        }
    }

    /// The report, and the bases to keep: none for a dry run, which writes no base.
    pub fn finish(self) -> (EnergyReport, Option<Bases>) {
        if self.dry_run {
            return (self.report, None);
        }
        (self.report, Some(self.bases))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{hash, level, rb, stars, FakeLibrary};
    use library_ipc_client::{energy_sources, rekordbox_source, user_fact_source, LibraryRequest};
    use pretty_assertions::assert_eq;

    /// One import of `tracks` (character, rating) into `lib`, from `bases`, which hold
    /// what the import leaves to keep afterwards.
    fn import(
        lib: &FakeLibrary,
        bases: &mut Bases,
        tracks: &[(char, u32)],
        dry_run: bool,
    ) -> EnergyReport {
        let mut sync = EnergySync::new(bases.clone(), dry_run);
        for (c, rating) in tracks {
            let shown = lib.backend.get_track(&hash(*c));
            sync.track(
                &lib.backend,
                &rekordbox_source("any"),
                &rb(&format!("Track {c}"), *rating),
                &hash(*c),
                shown.as_ref(),
            );
        }
        let (report, kept) = sync.finish();
        if let Some(kept) = kept {
            *bases = kept;
        }
        report
    }

    // ── the decision applied to a library ────────────────────────────────────

    #[test]
    fn a_new_rating_is_applied_as_the_rekordbox_source() {
        let lib = FakeLibrary::with(&[('a', None)]);
        let mut bases = Bases::unrecorded();
        let report = import(&lib, &mut bases, &[('a', 204)], false);
        assert_eq!(
            (
                report.tally.applied,
                report.tally.cleared,
                report.tally.unchanged
            ),
            (1, 0, 0)
        );
        assert_eq!(lib.energy('a'), Some(level(8)));
        let writes = lib.writes();
        assert_eq!(writes.len(), 1);
        match &writes[0] {
            LibraryRequest::WriteFact { fact, source, .. } => {
                assert_eq!(*fact, MusicValue::Energy(level(8)).into());
                let source = source.as_ref().expect("the import states its source");
                assert!(source.same_source(&rekordbox_source("any")));
                assert!(!source.same_source(&user_fact_source("any")));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_rating_cleared_in_rekordbox_clears_the_energy_of_every_source() {
        // The user asserted 6, Rekordbox's import 4 (3 stars was exchanged: base 3).
        let lib = FakeLibrary::with(&[('a', Some(6))]);
        lib.backend
            .write_fact_as(
                &hash('a'),
                MusicValue::Energy(level(5)),
                &rekordbox_source("0"),
            )
            .unwrap();
        let mut bases = Bases::unrecorded();
        bases.set_base(&hash('a'), stars(3));

        let report = import(&lib, &mut bases, &[('a', 0)], false);
        assert_eq!((report.tally.applied, report.tally.cleared), (0, 1));
        assert_eq!(lib.energy('a'), None, "nothing resurfaces");
        // Retracted from every source that writes energy.
        let retracted_by: Vec<FactSource> = lib
            .writes()
            .into_iter()
            .filter_map(|r| match r {
                LibraryRequest::RetractFact { source, .. } => source,
                _ => None,
            })
            .collect();
        for source in energy_sources("any") {
            assert!(retracted_by.iter().any(|s| s.same_source(&source)));
        }
    }

    #[test]
    fn a_rating_that_matches_the_energy_writes_nothing() {
        // Energy 7 is 4 stars: Rekordbox's 4 stars (204) is already what we have.
        let lib = FakeLibrary::with(&[('a', Some(7))]);
        let mut bases = Bases::unrecorded();
        let report = import(&lib, &mut bases, &[('a', 204)], false);
        assert_eq!((report.tally.applied, report.tally.unchanged), (0, 1));
        assert!(lib.writes().is_empty());
        assert_eq!(lib.energy('a'), Some(level(7)), "7 is not rounded to 8");
    }

    #[test]
    fn a_rating_that_did_not_change_keeps_a_local_edit() {
        let lib = FakeLibrary::with(&[('a', Some(9))]);
        let mut bases = Bases::unrecorded();
        bases.set_base(&hash('a'), stars(2));
        let report = import(&lib, &mut bases, &[('a', 102)], false);
        assert_eq!((report.tally.unchanged, report.tally.kept_local), (1, 0));
        assert!(report.conflicts.is_empty());
        assert!(lib.writes().is_empty());
    }

    #[test]
    fn a_conflict_keeps_the_local_energy_and_is_reported_once() {
        let lib = FakeLibrary::with(&[('a', Some(7))]);
        let mut bases = Bases::unrecorded();
        bases.set_base(&hash('a'), stars(1));

        // Rekordbox went 1 to 2 stars; the user had 7 (4 stars).
        let first = import(&lib, &mut bases, &[('a', 102)], false);
        assert_eq!(first.tally.kept_local, 1);
        assert_eq!(first.conflicts.len(), 1);
        assert_eq!(
            crate::words::energy_conflict_line(&first.conflicts[0]),
            "  Artist - Track a: kept MDMA 7 (4★), rekordbox has 2★"
        );
        assert!(lib.writes().is_empty(), "local wins");
        assert_eq!(lib.energy('a'), Some(level(7)));

        // The base moved on to what Rekordbox has, so the next import is quiet.
        let second = import(&lib, &mut bases, &[('a', 102)], false);
        assert!(second.conflicts.is_empty());
        assert_eq!((second.tally.kept_local, second.tally.unchanged), (0, 1));
    }

    #[test]
    fn importing_twice_changes_nothing_the_second_time() {
        let lib = FakeLibrary::with(&[('a', None), ('b', Some(3))]);
        let mut bases = Bases::unrecorded();
        let ratings = [('a', 153), ('b', 0)];
        let first = import(&lib, &mut bases, &ratings, false);
        assert_eq!(first.tally.applied, 1);
        let writes_after_first = lib.writes().len();

        let second = import(&lib, &mut bases, &ratings, false);
        assert_eq!(
            (
                second.tally.applied,
                second.tally.cleared,
                second.tally.unchanged
            ),
            (0, 0, 2)
        );
        assert_eq!(lib.writes().len(), writes_after_first);
    }

    #[test]
    fn a_local_clear_gives_way_to_a_later_rekordbox_change() {
        let lib = FakeLibrary::with(&[('a', None)]);
        let mut bases = Bases::unrecorded();
        bases.set_base(&hash('a'), stars(2));
        let report = import(&lib, &mut bases, &[('a', 255)], false);
        assert_eq!(report.tally.applied, 1);
        assert_eq!(lib.energy('a'), Some(level(10)));
    }

    // ── copies and failures ──────────────────────────────────────────────────

    #[test]
    fn a_track_the_library_cannot_give_is_a_failure_with_a_warning() {
        let lib = FakeLibrary::with(&[('a', None)]);
        let mut bases = Bases::unrecorded();
        let report = import(&lib, &mut bases, &[('a', 204), ('z', 204)], false);
        assert_eq!((report.tally.applied, report.tally.failed), (1, 1));
        assert_eq!(report.warnings.len(), 1);
        assert!(matches!(
            report.warnings[0].kind,
            WarningKind::EnergyReadFailed { .. }
        ));
        assert_eq!(bases.base(&hash('z')), Stars::NONE, "no base for it");
    }

    #[test]
    fn copies_of_a_track_are_merged_once_and_warnings_are_taken_when_asked() {
        let lib = FakeLibrary::with(&[('a', None)]);
        let mut sync = EnergySync::new(Bases::unrecorded(), false);
        let copies = [rb("One", 204), rb("Two", 204)];
        let a = hash('a');
        sync.note_copies(copies.iter().map(|t| (t, &a)));
        for copy in &copies {
            let shown = lib.backend.get_track(&hash('a'));
            sync.track(
                &lib.backend,
                &rekordbox_source("any"),
                copy,
                &hash('a'),
                shown.as_ref(),
            );
        }
        assert!(sync.take_warnings().is_empty());
        let (report, _) = sync.finish();
        assert_eq!((report.tally.applied, report.tally.unchanged), (1, 1));
        assert!(report.conflicts.is_empty());
    }

    #[test]
    fn copies_that_rate_a_track_differently_are_one_conflict_and_no_write() {
        let lib = FakeLibrary::with(&[('a', None)]);
        let mut sync = EnergySync::new(Bases::unrecorded(), false);
        let copies = [rb("One", 204), rb("Two", 102), rb("Three", 51)];
        let a = hash('a');
        sync.note_copies(copies.iter().map(|t| (t, &a)));
        for copy in &copies {
            let shown = lib.backend.get_track(&hash('a'));
            sync.track(
                &lib.backend,
                &rekordbox_source("any"),
                copy,
                &hash('a'),
                shown.as_ref(),
            );
        }
        let (report, bases) = sync.finish();
        assert_eq!((report.tally.applied, report.tally.kept_local), (0, 1));
        assert_eq!(
            report.conflicts.len(),
            1,
            "once, however many copies differ"
        );
        assert_eq!(report.conflicts[0].ours, None);
        assert!(lib.writes().is_empty());
        assert_eq!(bases.unwrap().base(&hash('a')), Stars::NONE);
    }

    // ── reporting ────────────────────────────────────────────────────────────

    #[test]
    fn the_summary_is_one_line_with_the_counts() {
        let report = EnergyReport {
            tally: EnergyTally {
                applied: 12,
                cleared: 1,
                kept_local: 3,
                unchanged: 240,
                failed: 0,
            },
            ..EnergyReport::default()
        };
        assert_eq!(
            report.summary(false),
            "Energy: applied 12, cleared 1, kept local 3 (conflict), unchanged 240, failed 0"
        );
        assert!(report
            .summary(true)
            .starts_with("Energy: would apply 12, would clear 1"));
    }
}

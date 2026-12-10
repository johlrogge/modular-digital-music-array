//! The merge of rekordbox ratings into the energy of the library (ADR-034).
//!
//! Rekordbox XML has no modification time per field, so "the most recent value wins" is
//! decided against the last value exchanged: the stars, per track, as of the last import
//! or export ([`Bases`]). That base is a three-way merge's third leg
//! (`rekordbox_roundtrip::decide`). Where the bases are kept between runs is the caller's.

use std::collections::HashMap;
use std::io::Write;

use library_ipc_client::{
    ClientError, ContentHash, EnergyLevel, FactSource, MusicValue, TrackInfo,
};
use mdma_client::LibraryBackend;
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

/// A track whose energy was left alone though Rekordbox changed its rating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// `Artist - Title`.
    pub track: String,
    pub ours: EnergyLevel,
    pub theirs: Stars,
}

impl Conflict {
    /// `  Artist - Title: kept MDMA 7 (4★), rekordbox has 2★`
    pub fn line(&self) -> String {
        let stars = Stars::from_energy(Some(self.ours));
        format!(
            "  {}: kept MDMA {} ({stars}), rekordbox has {}",
            self.track, self.ours, self.theirs
        )
    }
}

/// What an import did, or with `--dry-run` would do, to the energy of the matched tracks.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnergyReport {
    pub applied: usize,
    pub cleared: usize,
    pub kept_local: usize,
    pub unchanged: usize,
    /// Tracks the library would not answer for or accept: nothing was done to them.
    pub failed: usize,
    pub conflicts: Vec<Conflict>,
    /// `Would ...` lines of a dry run.
    pub would: Vec<String>,
}

impl EnergyReport {
    /// The one line for stdout.
    pub fn summary(&self, dry_run: bool) -> String {
        let (apply, clear) = if dry_run {
            ("would apply", "would clear")
        } else {
            ("applied", "cleared")
        };
        format!(
            "Energy: {apply} {}, {clear} {}, kept local {} (conflict), unchanged {}, failed {}",
            self.applied, self.cleared, self.kept_local, self.unchanged, self.failed
        )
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
}

impl EnergySync {
    pub fn new(bases: Bases, dry_run: bool) -> Self {
        Self {
            bases,
            dry_run,
            report: EnergyReport::default(),
        }
    }

    /// Merge the rating of one matched track. `shown` is the track as the library has
    /// it, which the caller already fetched; the error when it could not be. Warnings go
    /// to `err`.
    pub fn track(
        &mut self,
        library: &LibraryBackend,
        source: &FactSource,
        rb_track: &RekordboxTrack,
        hash: &ContentHash,
        shown: Result<&TrackInfo, &ClientError>,
        err: &mut dyn Write,
    ) {
        let who = crate::report::who(rb_track);
        let shown = match shown {
            Ok(track) => track.energy,
            Err(e) => {
                let _ = writeln!(
                    err,
                    "Failed to read {who} from the library: {e}; its energy was not merged"
                );
                self.report.failed += 1;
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
        let outcome = match (decide(bases.base(hash), theirs, ours), shown) {
            (Decision::Keep | Decision::Converged, _) => {
                report.unchanged += 1;
                Ok(())
            }
            (Decision::Conflict, Some(ours)) => {
                report.kept_local += 1;
                report.conflicts.push(Conflict {
                    track: who.clone(),
                    ours,
                    theirs,
                });
                Ok(())
            }
            (Decision::Conflict, None) => {
                unreachable!("a conflict needs a local energy: an unrated local gives way")
            }
            (Decision::Take(stars), _) => match stars.to_energy() {
                None if dry_run => {
                    report.cleared += 1;
                    report.would.push(format!("Would clear energy for {who}"));
                    Ok(())
                }
                None => library
                    .retract_energy(hash, version)
                    .map(|_| report.cleared += 1),
                Some(energy) if dry_run => {
                    report.applied += 1;
                    report
                        .would
                        .push(format!("Would apply energy {energy} ({stars}) for {who}"));
                    Ok(())
                }
                Some(energy) => library
                    .write_fact_as(hash, MusicValue::Energy(energy), source)
                    .map(|()| report.applied += 1),
            },
        };
        match outcome {
            Ok(()) if !dry_run => bases.set_base(hash, theirs),
            Ok(()) => {}
            Err(e) => {
                let _ = writeln!(err, "Failed to write the energy of {who}: {e}");
                report.failed += 1;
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
                &mut std::io::sink(),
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
            (report.applied, report.cleared, report.unchanged),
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
        assert_eq!((report.applied, report.cleared), (0, 1));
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
        assert_eq!((report.applied, report.unchanged), (0, 1));
        assert!(lib.writes().is_empty());
        assert_eq!(lib.energy('a'), Some(level(7)), "7 is not rounded to 8");
    }

    #[test]
    fn a_rating_that_did_not_change_keeps_a_local_edit() {
        let lib = FakeLibrary::with(&[('a', Some(9))]);
        let mut bases = Bases::unrecorded();
        bases.set_base(&hash('a'), stars(2));
        let report = import(&lib, &mut bases, &[('a', 102)], false);
        assert_eq!((report.unchanged, report.kept_local), (1, 0));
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
        assert_eq!(first.kept_local, 1);
        assert_eq!(first.conflicts.len(), 1);
        assert_eq!(
            first.conflicts[0].line(),
            "  Artist - Track a: kept MDMA 7 (4★), rekordbox has 2★"
        );
        assert!(lib.writes().is_empty(), "local wins");
        assert_eq!(lib.energy('a'), Some(level(7)));

        // The base moved on to what Rekordbox has, so the next import is quiet.
        let second = import(&lib, &mut bases, &[('a', 102)], false);
        assert!(second.conflicts.is_empty());
        assert_eq!((second.kept_local, second.unchanged), (0, 1));
    }

    #[test]
    fn importing_twice_changes_nothing_the_second_time() {
        let lib = FakeLibrary::with(&[('a', None), ('b', Some(3))]);
        let mut bases = Bases::unrecorded();
        let ratings = [('a', 153), ('b', 0)];
        let first = import(&lib, &mut bases, &ratings, false);
        assert_eq!(first.applied, 1);
        let writes_after_first = lib.writes().len();

        let second = import(&lib, &mut bases, &ratings, false);
        assert_eq!(
            (second.applied, second.cleared, second.unchanged),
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
        assert_eq!(report.applied, 1);
        assert_eq!(lib.energy('a'), Some(level(10)));
    }

    // ── reporting ────────────────────────────────────────────────────────────

    #[test]
    fn the_summary_is_one_line_with_the_counts() {
        let report = EnergyReport {
            applied: 12,
            cleared: 1,
            kept_local: 3,
            unchanged: 240,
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

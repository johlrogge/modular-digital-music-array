//! The grids-only re-read of a stick (ADR-069 §7): what is decided about the beat grid of each
//! library track, and the row the report shows for it.
//!
//! One path with the import: the write is `grid::plan_write` (retract the old rekordbox grid
//! verbatim, then assert the new one), carried out by the enricher's `beat_grid`. What is
//! special here is the **evidence gate**: a grid is written only when
//!
//! - (a) the library's live rekordbox grid equals the stick's at the stored precision, which
//!   shows this copy of the track produced it ([`GridCase::FinerPrecision`], its bar 1 re-read
//!   as [`GridCase::BarOne`], or already [`GridVerdict::Unchanged`]); or
//! - (b) the track has no grid at all, and the stick track is probably the library track (the
//!   host's identify checks that with header reads only, ADR-066).
//!
//! Anything else is listed in the report and left alone. A track whose shown grid is not
//! rekordbox's (the user's edit above all) is listed and not upgraded: the shown grid is the
//! latest one, so asserting the stick's would hide it, and there are no source tiers until
//! ADR-063 R1.

use crate::grid::{last_import_grid, plan_grid_action, GridAction, GridCase};
use crate::precision::Precision;
use crate::report::GridChoice;
use library_ipc_client::{ContentHash, GridBy, TrackInfo};
use music_facts::{BeatGrid, GridPrecision};
use rekordbox_import_report::{BeatBaseShift, GridRow, GridVerdict, GridView, TrackRef};
use std::collections::HashSet;

/// What the re-read does about the grid of one library track, decided once from all its copies.
/// `None` for a copy after the first.
pub(crate) fn plan(
    decided: &mut HashSet<ContentHash>,
    hash: &ContentHash,
    choice: &GridChoice<'_>,
    existing: Option<&TrackInfo>,
    precision: Precision,
) -> Option<(GridAction, GridVerdict)> {
    if decided.contains(hash) {
        return None;
    }
    // A library that cannot say what it holds is not written to on a guess: a failure.
    let Some(existing) = existing else {
        decided.insert(hash.clone());
        return Some((GridAction::Nothing, GridVerdict::Unread));
    };
    // The one decision path of the import, with the grid the library really shows: a shown grid
    // that is not rekordbox's (the user's edit, another source's) is the three-way rule's
    // `KeepMdma` or a replacement, never an upgrade: the shown grid is the latest one, so
    // asserting the stick's would hide it (ADR-059 §5).
    let action = plan_grid_action(
        decided,
        hash,
        choice,
        last_import_grid(Some(existing)).as_ref(),
        existing.beat_grid.as_ref(),
        precision,
    );
    // The gate: only an upgrade of the grid this copy produced (a), or a track with no grid
    // (b; the host found its file probable), is written. Everything else is only listed.
    Some(match (choice, action) {
        (GridChoice::Keep, _) => (GridAction::Nothing, GridVerdict::NoGridOnStick),
        (GridChoice::Conflict(_), _) => (GridAction::Nothing, GridVerdict::Conflict),
        (GridChoice::Variable(_), _) => (GridAction::Nothing, GridVerdict::NowVariable),
        (_, GridAction::Unchanged) => (GridAction::Unchanged, GridVerdict::Unchanged),
        // (an upgrade replaces rekordbox's own shown grid: a user's grid that merely equals it
        // would be hidden by it, so it is listed instead)
        (
            _,
            action @ GridAction::Write {
                case: GridCase::FinerPrecision,
                ..
            },
        ) if crate::grid::shown_by_rekordbox(Some(existing)) => {
            (action, GridVerdict::FinerPrecision)
        }
        // rekordbox's bar 1 re-read (#250): over its own shown grid only, like an upgrade; a
        // user's grid that has the same beats is the user's to move (`p`), so it is unchanged
        (
            _,
            action @ GridAction::Write {
                case: GridCase::BarOne,
                ..
            },
        ) => {
            if crate::grid::shown_by_rekordbox(Some(existing)) {
                (action, GridVerdict::BarOne)
            } else {
                (GridAction::Unchanged, GridVerdict::Unchanged)
            }
        }
        (
            _,
            action @ GridAction::Write {
                case: GridCase::New,
                ..
            },
        ) => (action, GridVerdict::New),
        _ => (GridAction::Nothing, GridVerdict::Differs),
    })
}

/// `grid` as a row shows it: the tempo to 4 decimals, the first downbeat, the precision.
fn view(grid: &BeatGrid) -> GridView {
    let nano = grid.grid().map_or_else(
        || music_primitives::NanoBpm::from(grid.bpm).get(),
        |g| g.nano_bpm().get(),
    );
    GridView {
        // (a display: the 4 decimals are exact in an f64 of this size)
        bpm: format!("{:.4}", nano as f64 / 1e9),
        first_downbeat_ms: i64::from(grid.first_bar_start_ms()),
        fine: grid.precision() == GridPrecision::Fine,
    }
}

/// The largest distance, in ms, between a beat of `new` over `0..=span_ms` and the beat of `old`
/// nearest to it.
fn drift_ms(old: &BeatGrid, new: &BeatGrid, span_ms: i64) -> Option<i64> {
    let (old, new) = (old.grid()?, new.grid()?);
    let span = u64::try_from(span_ms).unwrap_or(0);
    new.lines(span, std::num::NonZeroU32::MIN)
        .into_iter()
        .map(|at| i64::try_from(at).unwrap_or(i64::MAX))
        .map(|at| {
            old.beat_ms(old.nearest_beat_number(at.unsigned_abs()))
                .saturating_sub(at)
                .saturating_abs()
        })
        .max()
}

/// How far the stick's grid `new` numbers its beats from the grid the library shows, when the
/// import counted the two the same grid (`Unchanged`, the `FinerPrecision` upgrade or the `BarOne`
/// re-read: bar phase,
/// ADR-059 §7, which does not compare the numbering). The user's cues on beats follow the shown
/// grid's indices, so a write of `new` would move each by this many beats (#250, bar phase (a)).
/// Measured only: nothing is re-numbered.
fn beat_base_shift(
    verdict: GridVerdict,
    existing: Option<&TrackInfo>,
    new: Option<&BeatGrid>,
) -> Option<BeatBaseShift> {
    if !matches!(
        verdict,
        GridVerdict::Unchanged | GridVerdict::FinerPrecision | GridVerdict::BarOne
    ) {
        return None;
    }
    let shown = existing?.beat_grid?.grid()?;
    let new = new?.grid()?;
    Some(BeatBaseShift {
        beats: shown.beat_base_shift(&new),
        beats_per_bar: shown.beats_per_bar().get(),
    })
}

/// The report row of one library track: the case, the grids, how far the beats and the cues on
/// beats move when the grid is replaced.
pub(crate) fn row(
    who: &TrackRef,
    verdict: GridVerdict,
    existing: Option<&TrackInfo>,
    choice: &GridChoice<'_>,
) -> GridRow {
    let old = last_import_grid(existing);
    let (new, span_ms) = match choice {
        GridChoice::Write { grid, span_ms, .. } => (Some(*grid), *span_ms),
        _ => (None, 0),
    };
    let user_grid = existing.is_some_and(|t| t.beat_grid_by == Some(GridBy::User));
    let written = verdict.writes();
    // The cues of rekordbox's claim show on the grid the library shows: moved only when the
    // grid replaced is the one shown (no user's grid above it).
    let cues: &[_] = existing.map_or(&[], |t| t.rekordbox_cues.as_slice());
    let cue_shift_ms = match (&old, &new) {
        (Some(old), Some(new)) if written && !user_grid => cues
            .iter()
            .map(|claim| {
                let at = old.resolve_cue_ms(new, claim.claimed.position_ms);
                i64::from(at.abs_diff(claim.shown.position_ms))
            })
            .max()
            .unwrap_or(0),
        _ => 0,
    };
    GridRow {
        track: who.clone(),
        verdict,
        old: old.as_ref().map(view),
        new: new.as_ref().map(view),
        drift_ms: match (&old, &new) {
            (Some(old), Some(new)) => drift_ms(old, new, span_ms),
            _ => None,
        },
        user_grid,
        cues_on_beat: cues.len(),
        cue_shift_ms,
        beat_base_shift: beat_base_shift(verdict, existing, new.as_ref()),
        user_cues_on_beat: existing.and_then(|t| t.user_cues_on_beat),
        note: match choice {
            GridChoice::Write { copies, .. } => copies.note(),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enrich::EnrichReport;
    use crate::test_support::{hash, rb, FakeLibrary};
    use crate::{apply_entity, ImportInput};
    use library_ipc_client::{rekordbox_source, user_fact_source, Bpm};
    use music_facts::{GridMethod, MusicValue};
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::Mode;
    use rekordbox_xml::xml::{GridEvidence, StickBeat};
    use rekordbox_xml::RekordboxTrack;

    /// The beats of a lattice from 520 ms at `nano_bpm`, `count` of them, as a stick lists them:
    /// bar positions from 1 and the stated 81.22. 81.2166 BPM is Understanding's real tempo.
    fn beats(nano_bpm: u64, count: i64) -> Vec<StickBeat> {
        let lattice = music_primitives::BeatGrid::from_fine(
            520_000_000,
            music_primitives::NanoBpm::new(nano_bpm).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        );
        (0..count)
            .map(|n| StickBeat {
                time_ms: lattice.beat_ms(n) as u32,
                bar_position: (n % 4 + 1) as u8,
                tempo_centi: 8_122,
            })
            .collect()
    }

    /// Understanding on a stick: 363 beats at 81.2166 BPM, a BPM and a key besides.
    fn understanding() -> (RekordboxTrack, Vec<StickBeat>) {
        let beats = beats(81_216_600_000, 363);
        let track = RekordboxTrack {
            tempo: GridEvidence::Beats(beats.clone()),
            average_bpm: Some(81.22),
            tonality: Some("8A".to_string()),
            ..rb("Understanding", 0)
        };
        (track, beats)
    }

    /// What a release before ADR-069 stored for it: 520 ms, 81.22, written from a stick.
    fn legacy() -> BeatGrid {
        BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..BeatGrid::new(520, Bpm::try_from(8_122u32).unwrap(), 4)
        }
    }

    fn rekordbox() -> library_ipc_client::FactSource {
        rekordbox_source("0.60.0")
    }

    /// The grids-only re-read of `track` against the library track `d`.
    fn reread(lib: &FakeLibrary, track: &RekordboxTrack, dry_run: bool) -> EnrichReport {
        apply_entity(
            &lib.backend,
            ImportInput::stick("0.66.0"),
            dry_run,
            Mode::GridsOnly,
            None,
            &hash('d'),
            &[],
            &[track],
        )
    }

    /// The grid facts the library holds of `d`.
    fn grids(lib: &FakeLibrary) -> Vec<BeatGrid> {
        lib.facts_of(&hash('d'))
            .into_iter()
            .filter_map(|fact| match fact {
                MusicValue::BeatGrid(grid) => Some(grid),
                _ => None,
            })
            .collect()
    }

    fn verdicts(report: &EnrichReport) -> Vec<GridVerdict> {
        report.grid_rows.iter().map(|row| row.verdict).collect()
    }

    #[test]
    fn a_track_with_no_grid_gets_the_stick_grid_exact_and_nothing_else() {
        let lib = FakeLibrary::new();
        let (track, beats) = understanding();

        let report = reread(&lib, &track, false);

        assert_eq!(verdicts(&report), [GridVerdict::New]);
        let written = grids(&lib);
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].precision(), GridPrecision::Fine);
        // every one of the 363 beats is where the stick has it: the 81.22 of old drifts 11 ms
        let lattice = written[0].grid().unwrap();
        for (n, beat) in beats.iter().enumerate() {
            assert_eq!(
                lattice.beat_ms(n as i64),
                i64::from(beat.time_ms),
                "beat {n}"
            );
        }
        // no BPM and no key: only the grid
        assert_eq!(
            lib.facts_of(&hash('d')).len(),
            1,
            "{:?}",
            lib.facts_of(&hash('d'))
        );
        assert_eq!(report.facts.beat_grid.applied, 1);
        assert_eq!(report.facts.bpm.applied + report.facts.key.applied, 0);
    }

    #[test]
    fn a_legacy_rekordbox_grid_is_upgraded_and_a_rerun_writes_nothing() {
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(legacy()), rekordbox());
        let (track, _) = understanding();

        let first = reread(&lib, &track, false);
        assert_eq!(verdicts(&first), [GridVerdict::FinerPrecision]);
        let row = &first.grid_rows[0];
        assert_eq!(
            row.old.as_ref().map(|v| (v.fine, v.bpm.as_str())),
            Some((false, "81.2200"))
        );
        assert_eq!(
            row.new.as_ref().map(|v| (v.fine, v.bpm.as_str())),
            Some((true, "81.2166"))
        );
        let drift = row.drift_ms.expect("both grids");
        assert!((10..=12).contains(&drift), "{drift} ms");
        // the legacy grid is retracted, the exact one is the library's
        let held = grids(&lib);
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].precision(), GridPrecision::Fine);
        assert_eq!(first.facts.beat_grid.applied, 1);

        let second = reread(&lib, &track, false);
        assert_eq!(verdicts(&second), [GridVerdict::Unchanged]);
        // (it only asks again for the legacy twin to go: the grids stay what they were)
        assert_eq!(grids(&lib), held, "a re-run changes nothing");
    }

    /// Understanding as the stick really lists it: its first beat (520 ms) on its bar's beat 3,
    /// so the first downbeat is the third beat. The grid an import before #250 wrote for it
    /// (exact, bar 1 on that downbeat), and the stick track.
    fn understanding_from_beat_three() -> (RekordboxTrack, BeatGrid) {
        let mut beats = beats(81_216_600_000, 363);
        for (n, beat) in beats.iter_mut().enumerate() {
            beat.bar_position = ((n + 2) % 4 + 1) as u8;
        }
        let track = RekordboxTrack {
            tempo: GridEvidence::Beats(beats),
            ..rb("Understanding", 0)
        };
        let rekordbox_xml::xml::TempoKind::Constant(constant) = track.tempo.classify(None) else {
            panic!("constant expected");
        };
        let now = rekordbox_roundtrip::grid_from_constant(&constant);
        assert_eq!(now.beat_one, -4, "bar 1 is the bar of the first beat");
        let old = BeatGrid {
            beat_one: 0,
            method: Some(GridMethod::RekordboxStick),
            ..now
        };
        (track, old)
    }

    /// #250: the grids-only re-read counts and writes rekordbox's bar 1 (`BarOne`) once; the dry
    /// run counts it and writes nothing.
    #[test]
    fn the_bar_one_re_read_is_counted_written_once_and_then_unchanged() {
        let lib = FakeLibrary::new();
        let (track, old) = understanding_from_beat_three();
        lib.seed(&hash('d'), MusicValue::BeatGrid(old), rekordbox());

        let dry = reread(&lib, &track, true);
        assert_eq!(verdicts(&dry), [GridVerdict::BarOne]);
        assert_eq!(grids(&lib), [old], "a dry run writes nothing");
        let said = crate::words::render(&rekordbox_import_report::ImportReport {
            dry_run: true,
            facts: Some(dry.facts),
            grid_rows: dry.grid_rows.clone(),
            ..rekordbox_import_report::ImportReport::default()
        })
        .out
        .join("\n");
        assert!(said.contains("1 bar 1 re-read"), "{said}");
        assert!(said.contains("1 would be written"), "{said}");

        let first = reread(&lib, &track, false);
        assert_eq!(verdicts(&first), [GridVerdict::BarOne]);
        let held = grids(&lib);
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(
            (held[0].first_beat_ms, held[0].beat_one),
            (old.first_beat_ms, -4)
        );
        assert_eq!(first.grid_rows[0].cue_shift_ms, 0);
        assert_eq!(first.grid_rows[0].beat_base_shift.map(|s| s.beats), Some(0));

        let second = reread(&lib, &track, false);
        assert_eq!(verdicts(&second), [GridVerdict::Unchanged]);
        assert_eq!(grids(&lib), held);
    }

    /// #250, decision 3: the re-read never replaces a user's grid shown above rekordbox's.
    #[test]
    fn the_bar_one_re_read_leaves_a_user_grid_alone() {
        let lib = FakeLibrary::new();
        let (track, old) = understanding_from_beat_three();
        lib.seed(&hash('d'), MusicValue::BeatGrid(old), rekordbox());
        let user = BeatGrid {
            method: None,
            ..old
        };
        lib.seed(
            &hash('d'),
            MusicValue::BeatGrid(user),
            user_fact_source("0"),
        );
        let before = grids(&lib);

        let report = reread(&lib, &track, false);
        assert_eq!(verdicts(&report), [GridVerdict::Unchanged]);
        assert_eq!(grids(&lib), before);
    }

    #[test]
    fn copies_that_disagree_on_the_grid_are_a_conflict_and_nothing_is_written() {
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(legacy()), rekordbox());
        let (one, _) = understanding();
        // another copy of the track with its beats 100 ms on
        let mut moved = beats(81_216_600_000, 363);
        for beat in &mut moved {
            beat.time_ms += 100;
        }
        let other = RekordboxTrack {
            tempo: GridEvidence::Beats(moved),
            ..rb("Understanding", 0)
        };
        let report = apply_entity(
            &lib.backend,
            ImportInput::stick("0.66.0"),
            false,
            Mode::GridsOnly,
            None,
            &hash('d'),
            &[],
            &[&one, &other],
        );
        assert_eq!(verdicts(&report), [GridVerdict::Conflict]);
        assert_eq!(lib.write_count(), 0);
    }

    #[test]
    fn a_library_that_cannot_be_read_is_a_failure_and_nothing_is_written() {
        let lib = FakeLibrary::with(&[('a', None)]); // knows no track `d`
        let (track, _) = understanding();
        let report = reread(&lib, &track, false);
        assert_eq!(verdicts(&report), [GridVerdict::Unread]);
        assert_eq!(report.facts.beat_grid.failed, 1);
        assert_eq!(lib.write_count(), 0);
    }

    #[test]
    fn a_cut_after_the_retract_is_completed_by_the_rerun() {
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(legacy()), rekordbox());
        // the run was cut after it retracted the legacy grid
        assert!(lib
            .backend
            .retract_fact_as(&hash('d'), MusicValue::BeatGrid(legacy()), &rekordbox())
            .unwrap());
        let (track, _) = understanding();

        let rerun = reread(&lib, &track, false);

        assert_eq!(verdicts(&rerun), [GridVerdict::New]);
        assert_eq!(grids(&lib).len(), 1);
        assert_eq!(
            verdicts(&reread(&lib, &track, false)),
            [GridVerdict::Unchanged]
        );
    }

    #[test]
    fn a_dry_run_says_what_it_would_write_and_writes_nothing() {
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(legacy()), rekordbox());
        let (track, _) = understanding();

        let report = reread(&lib, &track, true);

        assert_eq!(verdicts(&report), [GridVerdict::FinerPrecision]);
        assert_eq!(lib.write_count(), 0);
        assert_eq!(grids(&lib), [legacy()]);
    }

    #[test]
    fn a_users_grid_is_listed_and_not_upgraded_because_the_latest_grid_is_the_one_shown() {
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(legacy()), rekordbox());
        let users = BeatGrid::new(530, Bpm::try_from(8_122u32).unwrap(), 4);
        lib.seed(
            &hash('d'),
            MusicValue::BeatGrid(users),
            user_fact_source("0"),
        );
        let (track, _) = understanding();

        let report = reread(&lib, &track, false);

        // asserting the stick's grid would hide the user's edit: nothing is written
        assert_eq!(verdicts(&report), [GridVerdict::Differs]);
        assert!(report.grid_rows[0].user_grid);
        assert_eq!(lib.write_count(), 0);
        assert_eq!(
            lib.backend.get_track(&hash('d')).unwrap().beat_grid,
            Some(users)
        );
        assert_eq!(grids(&lib).len(), 2);
    }

    #[test]
    fn a_user_grid_that_equals_rekordboxs_legacy_grid_is_listed_not_upgraded() {
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(legacy()), rekordbox());
        // the user's grid is the same value, and the latest: the one shown
        lib.seed(
            &hash('d'),
            MusicValue::BeatGrid(legacy()),
            user_fact_source("0"),
        );
        let (track, _) = understanding();

        let report = reread(&lib, &track, false);

        assert_eq!(verdicts(&report), [GridVerdict::Differs]);
        assert!(report.grid_rows[0].user_grid);
        assert_eq!(lib.write_count(), 0);
    }

    #[test]
    fn every_other_live_rekordbox_grid_goes_after_a_cut_whatever_its_form() {
        let (track, _) = understanding();
        let clean = FakeLibrary::new();
        reread(&clean, &track, false);
        let exact = grids(&clean)[0];
        let variants = [
            BeatGrid {
                method: Some(GridMethod::RekordboxXml),
                ..legacy()
            },
            BeatGrid {
                method: None,
                ..legacy()
            },
            BeatGrid {
                beat_one: 1,
                ..legacy()
            },
        ];
        for old in variants {
            // the exact grid was asserted, the older one not yet retracted
            let lib = FakeLibrary::new();
            lib.seed(&hash('d'), MusicValue::BeatGrid(old), rekordbox());
            lib.seed(&hash('d'), MusicValue::BeatGrid(exact), rekordbox());

            let report = reread(&lib, &track, false);

            assert_eq!(verdicts(&report), [GridVerdict::Unchanged], "{old:?}");
            assert_eq!(grids(&lib), [exact], "{old:?}");
        }
    }

    #[test]
    fn a_grid_this_copy_did_not_produce_is_listed_and_left_alone() {
        let (track, _) = understanding();
        // a rekordbox grid that is not the stick's (edited in rekordbox, or another copy's)
        let lib = FakeLibrary::new();
        let other = BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..BeatGrid::new(400, Bpm::try_from(9_000u32).unwrap(), 4)
        };
        lib.seed(&hash('d'), MusicValue::BeatGrid(other), rekordbox());
        assert_eq!(
            verdicts(&reread(&lib, &track, false)),
            [GridVerdict::Differs]
        );
        assert_eq!(lib.write_count(), 0);
        // a grid of another source: not this copy's either, even with none of rekordbox's
        let lib = FakeLibrary::new();
        lib.seed(
            &hash('d'),
            MusicValue::BeatGrid(other),
            user_fact_source("0"),
        );
        assert_eq!(
            verdicts(&reread(&lib, &track, false)),
            [GridVerdict::Differs]
        );
        assert_eq!(lib.write_count(), 0);
    }

    #[test]
    fn a_stick_track_without_a_grid_or_with_a_variable_one_is_listed() {
        let lib = FakeLibrary::new();
        let none = rb("No grid", 0);
        assert_eq!(
            verdicts(&reread(&lib, &none, false)),
            [GridVerdict::NoGridOnStick]
        );
        // 363 beats that slow down more every beat are no lattice (a steady ms more a beat
        // would be a constant tempo, a little slower)
        let mut slowing = beats(81_216_600_000, 363);
        for (n, beat) in slowing.iter_mut().enumerate() {
            beat.time_ms += (n * n / 100) as u32;
        }
        let variable = RekordboxTrack {
            tempo: GridEvidence::Beats(slowing),
            ..rb("Variable", 0)
        };
        assert_eq!(
            verdicts(&reread(&lib, &variable, false)),
            [GridVerdict::NowVariable]
        );
        assert_eq!(lib.write_count(), 0);
    }

    #[test]
    fn the_rows_carry_the_cues_on_beats_and_how_far_they_move() {
        use library_ipc_client::{ClaimedCue, CueInfo};
        use music_facts::CueKind;
        let (track, _) = understanding();
        let cue_at = |position_ms| CueInfo {
            position_ms,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
        };
        // rekordbox claimed a cue on beat 360 of the legacy grid, 11 ms off the exact one
        let on_beat = legacy().grid().unwrap().beat_ms(360) as u32;
        let mut existing = library_ipc_client::TrackInfo::new(hash('d'));
        existing.rekordbox_beat_grid = Some(legacy());
        existing.beat_grid = Some(legacy());
        existing.rekordbox_cues = vec![ClaimedCue {
            claimed: cue_at(on_beat),
            shown: cue_at(on_beat),
        }];
        let choice = crate::report::choose_grid(&[&track]);

        let row = row(
            &crate::track_ref(&track),
            GridVerdict::FinerPrecision,
            Some(&existing),
            &choice,
        );

        assert_eq!(row.cues_on_beat, 1);
        assert!(
            (10..=12).contains(&row.cue_shift_ms),
            "{} ms",
            row.cue_shift_ms
        );
        assert!(!row.user_grid);
    }

    /// A user's hot cue on beat `beat` (`CueOnBeat`): it shows at that beat of the shown grid.
    fn users_cue(beat: i32, slot: u8) -> MusicValue {
        MusicValue::CueOnBeat {
            beat,
            kind: music_facts::CueKind::Hot,
            label: None,
            index: Some(slot),
            loop_beats: None,
            offset_ms: 0,
            loop_end_offset_ms: 0,
        }
    }

    #[test]
    fn a_stored_grid_numbered_a_bar_earlier_reports_a_beat_base_shift_of_one_bar() {
        // the same beats and bars as the stick's, but beat 0 a bar (4 beats, 2 955 ms) earlier:
        // the stick's beat k is the stored grid's beat k + 4
        let earlier = BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..BeatGrid::new(520 - 2_955, Bpm::try_from(8_122u32).unwrap(), 4)
        };
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(earlier), rekordbox());
        lib.seed(&hash('d'), users_cue(8, 0), user_fact_source("0"));
        lib.seed(&hash('d'), users_cue(16, 1), user_fact_source("0"));
        let (track, _) = understanding();

        let report = reread(&lib, &track, true);

        // the import counts it the same grid (bar phase, ADR-059 §7): an upgrade
        assert_eq!(verdicts(&report), [GridVerdict::FinerPrecision]);
        let row = &report.grid_rows[0];
        assert_eq!(
            row.beat_base_shift,
            Some(rekordbox_import_report::BeatBaseShift {
                beats: 4,
                beats_per_bar: 4
            })
        );
        assert_eq!(row.user_cues_on_beat, Some(2));
        // read-only: the dry run measures, nothing moves
        assert_eq!(lib.write_count(), 0);
    }

    #[test]
    fn the_same_numbering_reports_no_shift_and_another_grid_none() {
        let (track, _) = understanding();
        let lib = FakeLibrary::new();
        lib.seed(&hash('d'), MusicValue::BeatGrid(legacy()), rekordbox());
        let report = reread(&lib, &track, true);
        let row = &report.grid_rows[0];
        assert_eq!(row.verdict, GridVerdict::FinerPrecision);
        assert_eq!(row.beat_base_shift.map(|s| s.beats), Some(0));
        assert_eq!(row.user_cues_on_beat, Some(0), "counted, and none");
        // a grid the stick's is not: no shift is measured
        let lib = FakeLibrary::new();
        let other = BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..BeatGrid::new(400, Bpm::try_from(9_000u32).unwrap(), 4)
        };
        lib.seed(&hash('d'), MusicValue::BeatGrid(other), rekordbox());
        let report = reread(&lib, &track, true);
        let row = &report.grid_rows[0];
        assert_eq!(row.verdict, GridVerdict::Differs);
        assert_eq!(row.beat_base_shift, None);
    }

    /// A library that predates the count (or a gateway that drops it) says nothing of the
    /// user's cues on beats: the row says unknown, never zero.
    #[test]
    fn a_library_that_does_not_count_the_users_cues_leaves_them_unknown() {
        let (track, _) = understanding();
        let mut existing = library_ipc_client::TrackInfo::new(hash('d'));
        existing.rekordbox_beat_grid = Some(legacy());
        existing.beat_grid = Some(legacy());
        assert_eq!(existing.user_cues_on_beat, None);
        let choice = crate::report::choose_grid(&[&track]);

        let row = row(
            &crate::track_ref(&track),
            GridVerdict::FinerPrecision,
            Some(&existing),
            &choice,
        );

        assert_eq!(row.beat_base_shift.map(|s| s.beats), Some(0));
        assert_eq!(row.user_cues_on_beat, None);
    }
}

//! The beat grid of a matched track: the three-way rule (rekordbox is the source of truth
//! for grids, ADR-005 amended 2026-12-08) and what enrich does about it.

use crate::precision::{ImportInput, Precision};
use library_ipc_client::{ContentHash, TrackInfo};
use music_facts::{BeatGrid, GridMethod, GridPrecision};
use rekordbox_import_report::ChangeWhy;

/// What enrich does about the beat grid at one matched rekordbox track.
#[derive(Debug, PartialEq)]
pub(crate) enum GridAction {
    /// Nothing: no TEMPO (`GridChoice::Keep`), or the library track was already
    /// decided at an earlier copy. Counted in no tally.
    Nothing,
    /// The library already has rekordbox's grid: nothing is written.
    Unchanged,
    /// The library has rekordbox's grid but for its bar 1, which a re-read would move, and the
    /// two number their beats from another beat 0, so a re-read would move the cues on beats
    /// (#304): nothing is written, and it is counted (`bar_one_late`).
    BarOneLate,
    /// Assert this grid; `case` says why it replaces the library's grid, for the
    /// report. `retract` is the grid it supersedes (if any), retracted first so the
    /// old one cannot resurface when the new one is later retracted. A retract only
    /// cancels a grid from the same source, so grids of other sources stay.
    Write {
        grid: BeatGrid,
        case: GridCase,
        retract: Option<BeatGrid>,
    },
    /// MDMA's grid was edited in MDMA after the last import and rekordbox's is what
    /// that import wrote: MDMA's stays, to be exported to rekordbox. Counted as kept
    /// MDMA edit, not as a conflict. `rekordbox` is the grid the XML has.
    KeepMdma { rekordbox: BeatGrid },
    /// The copies disagree: no grid is written.
    Conflict { copies: usize },
    /// Variable tempo: no grid is written, and the library's grid is the first
    /// anchor alone, a truncation, so it is retracted (named as stored, method
    /// included).
    RetractTruncation(BeatGrid),
}

/// Why the import replaces, or keeps, a library grid that differs from rekordbox's.
/// Rekordbox is the source of truth for grids (ADR-005, amended 2026-12-08); the base
/// of the three-way decision is the grid the last rekordbox import wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GridCase {
    /// The library had no grid.
    New,
    /// MDMA's grid is the one the last import wrote; rekordbox's differs: it was
    /// edited in rekordbox.
    EditedInRekordbox,
    /// No import is on record that the import can see (the library does not yet
    /// expose it, and the old August imports were tagged User): MDMA's is treated as
    /// unedited, so rekordbox wins.
    NoEarlierImport,
    /// MDMA's grid and rekordbox's both differ from the last import's: a conflict.
    /// Rekordbox's is taken; MDMA's old value stays in the fact log.
    EditedInBoth,
    /// The library's rekordbox grid is at legacy precision (whole ms, hundredths of a BPM) and
    /// the stick's is exact; they agree at the legacy precision. Always written, even when the
    /// two put every beat on the same ms, so the exact marker spreads (ADR-069 §5). Not an edit
    /// in rekordbox.
    FinerPrecision,
    /// The library's rekordbox grid and the incoming one have the same beats and bars and
    /// differ only in beat 1, by whole bars: bar 1 is now the bar rekordbox's first beat sits in
    /// (#250, rule A), where an earlier import put it on the first downbeat. A re-read of
    /// rekordbox, not an edit in it; beat 0 stays, so no cue on a beat moves.
    BarOne,
}

/// What the three-way rule decides for one library track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GridDecision {
    /// The library already has rekordbox's grid.
    Current,
    /// Replace the library's grid with rekordbox's.
    Take(GridCase),
    /// Keep MDMA's grid ([`GridCase::EditedInMdma`]).
    KeepMdma,
    /// The library has rekordbox's grid, but its bar 1 is not rekordbox's and cannot be re-read
    /// in place ([`GridAction::BarOneLate`]).
    BarOneLate,
}

/// What the decision needs beside the grids: how finely the input states them, how it obtained
/// them, and whether the grid the library shows is rekordbox's own.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reading {
    pub(crate) precision: Precision,
    /// A bar 1 is re-read only over a grid the same method gave: a stick's over a stick's, an
    /// XML's over an XML's. The two say bar 1 differently for MDMA's own exports, and would
    /// otherwise take turns rewriting it.
    pub(crate) method: GridMethod,
    /// Whether the grid the library shows is rekordbox's own ([`shown_by_rekordbox`]): a
    /// re-read of it (a finer precision, its bar 1) is never made over a grid shown above it
    /// (a user's that merely equals it would be hidden by it, ADR-059 §5).
    pub(crate) shown_by_rekordbox: bool,
}

impl Reading {
    /// The reading of `input` against the library track as it is now (`existing`).
    pub(crate) fn of(input: &ImportInput, existing: Option<&TrackInfo>) -> Self {
        Self {
            precision: input.precision,
            method: input.method,
            shown_by_rekordbox: shown_by_rekordbox(existing),
        }
    }

    /// The reading at `precision` over rekordbox's own shown grid, by the method of that
    /// precision (a stick's compares beats): what most tests decide with.
    #[cfg(test)]
    pub(crate) fn over_rekordbox(precision: Precision) -> Self {
        Self {
            precision,
            method: if precision.compares_beats() {
                GridMethod::RekordboxStick
            } else {
                GridMethod::RekordboxXml
            },
            shown_by_rekordbox: true,
        }
    }
}

/// Is `info` the grid `grid`, at `precision`? The method is not compared (ADR-057
/// decision 8): an XML grid equal to a stored stick grid at the XML precision is
/// current, whatever method the stored one has. The bar-phase rule of
/// `music_primitives::BeatGrid::bar_phase_offset_ms` (ADR-059 §7), at the input's precision:
/// the same beats and bars. A beat 1 moved by whole bars is the same grid here; whether it is
/// rekordbox's bar 1 re-read is [`moves_bar_one`]'s (#250).
pub(crate) fn same_grid(info: &BeatGrid, grid: &BeatGrid, precision: Precision) -> bool {
    // Compared where the incoming grid is anchored: its beat 0 is a beat of the stored grid, at
    // the ms the stored grid has it (an export writes that very ms), and its beat 1 is a bar
    // start of the stored grid, counted in beats (exact: no second rounding of a beat 1 a few
    // beats from the anchor). So a negative stored anchor equals the first beat an export wrote.
    let same_anchor = match (grid.grid(), info.grid()) {
        (Some(incoming), Some(stored)) => {
            let at = incoming.beat_ms(0);
            let k = stored.nearest_beat_number_at(at);
            let bar = i64::from(stored.beats_per_bar().get());
            let on_a_bar = (k + i64::from(incoming.beat_one()) - i64::from(stored.beat_one()))
                .rem_euclid(bar)
                == 0;
            let ms =
                |at: i64| i32::try_from(at).unwrap_or(if at < 0 { i32::MIN } else { i32::MAX });
            on_a_bar && precision.same_anchor_ms(ms(at), ms(stored.beat_ms(k)))
        }
        _ => precision.same_anchor_ms(grid.first_beat_ms, info.first_beat_ms),
    };
    same_anchor
        && precision.same_bpm(grid.bpm, info.bpm)
        && info.beats_per_bar == grid.beats_per_bar
}

/// Do the stored grid `info` and the incoming exact grid `grid` put the same ms beats over the
/// track (`0..=span_ms`) and the same bars (ADR-069 §5)? The two lists of whole-ms beats are
/// equal (exactly: a beat a ms off is another grid here, unlike two copies of a track, which
/// may differ by `COPY_TOLERANCE_NS`), and the incoming beat 1 is a bar start of the stored
/// grid (its bar 1 is [`moves_bar_one`]'s).
pub(crate) fn same_beats(info: &BeatGrid, grid: &BeatGrid, span_ms: i64) -> bool {
    let (Some(stored), Some(incoming)) = (info.grid(), grid.grid()) else {
        return info.same_grid_as(grid);
    };
    let span = u64::try_from(span_ms).unwrap_or(0);
    let every = std::num::NonZeroU32::MIN;
    let beats = |lattice: &music_primitives::BeatGrid| -> Vec<i64> {
        lattice
            .lines(span, every)
            .into_iter()
            .map(|ms| i64::try_from(ms).unwrap_or(i64::MAX))
            .collect()
    };
    stored.beats_per_bar() == incoming.beats_per_bar()
        && beats(&stored) == beats(&incoming)
        && stored.bar_phase_offset_ms(&incoming) == 0
}

/// [`same_grid`] at the stored precision, or the same with `LegacyStickRebuild` (ADR-059 §8): a
/// stick's downbeat is also equal to a stored grid when the downbeat a pre-V3 import rebuilt
/// from the stick's first beat (`legacy_downbeat_ms`) is. One rule for the library's grid and
/// the last import's alike; removable once ADR-063 compaction has dropped those stored forms.
fn same_as_stored(
    info: &BeatGrid,
    grid: &BeatGrid,
    legacy_downbeat_ms: Option<i32>,
    precision: Precision,
) -> bool {
    same_grid(info, grid, precision)
        || legacy_downbeat_ms.is_some_and(|ms| {
            // What a pre-V3 import stored is a legacy grid: whole ms, hundredths (no fine
            // fields, which would win over the rebuilt anchor).
            let rebuilt = BeatGrid {
                beat_one: 0,
                ..BeatGrid::new(ms, grid.bpm, grid.beats_per_bar)
            };
            same_grid(info, &rebuilt, precision)
        })
}

/// Is the stored grid `info` the incoming `grid`: by the beats between exact grids when the input
/// lists every beat (a stick), else as [`same_as_stored`] (anchor and tempo at the input's
/// precision). An exact grid read at the XML's precision is its rounding, so an XML import after
/// a stick import is unchanged.
pub(crate) fn same_incoming(
    info: &BeatGrid,
    grid: &BeatGrid,
    legacy_downbeat_ms: Option<i32>,
    precision: Precision,
    span_ms: i64,
) -> bool {
    if precision.compares_beats()
        && info.precision() == GridPrecision::Fine
        && grid.precision() == GridPrecision::Fine
    {
        return same_beats(info, grid, span_ms);
    }
    same_as_stored(info, grid, legacy_downbeat_ms, precision)
}

/// Where the incoming grid, the same beats and bars as the stored one (the caller's
/// [`same_incoming`]), has its bar 1 (#250).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarOne {
    /// On the stored grid's bar 1.
    Same,
    /// On another bar, numbered from the same beat 0: a re-read moves no cue on a beat
    /// ([`GridCase::BarOne`]).
    Moved,
    /// On another bar, numbered from another beat 0: a re-read would move the cues on beats
    /// (#304), so it is not made ([`GridAction::BarOneLate`]).
    Late,
}

/// Where the incoming grid has its bar 1 against the stored `info` ([`BarOne`]).
pub(crate) fn bar_one(info: &BeatGrid, incoming: &BeatGrid) -> BarOne {
    let (Some(stored), Some(incoming)) = (info.grid(), incoming.grid()) else {
        return BarOne::Same;
    };
    let shift = stored.beat_base_shift(&incoming);
    // the incoming beat 1, numbered as the stored grid numbers its beats
    if i64::from(incoming.beat_one()) + shift == i64::from(stored.beat_one()) {
        BarOne::Same
    } else if shift == 0 {
        BarOne::Moved
    } else {
        BarOne::Late
    }
}

/// The three-way rule: `base` is the grid the last rekordbox import wrote (the latest
/// grid fact with the rekordbox origin), `mdma` the library's grid now, `rekordbox`
/// the grid of the input, compared at its `reading`'s precision. With no `base`, MDMA's grid
/// counts as unedited. A re-read of rekordbox's own grid (a finer precision, its bar 1) is made
/// only when it is the one shown ([`Reading::shown_by_rekordbox`]).
pub(crate) fn decide_grid(
    base: Option<&BeatGrid>,
    mdma: Option<&BeatGrid>,
    rekordbox: &BeatGrid,
    legacy_downbeat_ms: Option<i32>,
    reading: Reading,
    span_ms: i64,
) -> GridDecision {
    let precision = reading.precision;
    let same = |stored: &BeatGrid| {
        same_incoming(stored, rekordbox, legacy_downbeat_ms, precision, span_ms)
    };
    let Some(mdma) = mdma else {
        return GridDecision::Take(GridCase::New);
    };
    // The rekordbox grid the library shows is at legacy precision and the exact one agrees with it
    // at that precision: the exact one is written, whether or not it moves a beat (ADR-069 §5).
    // `span_ms` is how far the input's beats reach into the track: exact grids are compared by
    // their beats over it. An edit in MDMA shown above the rekordbox grid is the three-way rule's.
    if reading.shown_by_rekordbox
        && precision.compares_beats()
        && rekordbox.precision() == GridPrecision::Fine
        && base.is_some_and(|base| {
            base.precision() == GridPrecision::Hundredths
                && mdma.same_grid_as(base)
                && same_as_stored(base, rekordbox, legacy_downbeat_ms, precision)
        })
    {
        return GridDecision::Take(GridCase::FinerPrecision);
    }
    if same(mdma) {
        // rekordbox's bar 1 is re-read over its own shown grid of the same method only
        let rereads = reading.shown_by_rekordbox && mdma.method == Some(reading.method);
        return match (rereads, bar_one(mdma, rekordbox)) {
            (true, BarOne::Moved) => GridDecision::Take(GridCase::BarOne),
            (true, BarOne::Late) => GridDecision::BarOneLate,
            _ => GridDecision::Current,
        };
    }
    let Some(base) = base else {
        return GridDecision::Take(GridCase::NoEarlierImport);
    };
    // The method does not make a grid edited: only anchor, tempo and bar do.
    if mdma.same_grid_as(base) {
        GridDecision::Take(GridCase::EditedInRekordbox)
    } else if same(base) {
        GridDecision::KeepMdma
    } else {
        GridDecision::Take(GridCase::EditedInBoth)
    }
}

/// The grid the last rekordbox import wrote for this track: the base of the
/// three-way rule ([`decide_grid`]). The library exposes the live grid with the
/// rekordbox origin (`TrackInfo::rekordbox_beat_grid`, issue #203): an edit in MDMA
/// (ADR-059 §5) leaves it beneath the user's. A node or fetch that gives none counts
/// MDMA's grid as unedited: rekordbox wins.
pub(crate) fn last_import_grid(track: Option<&TrackInfo>) -> Option<BeatGrid> {
    track.and_then(|t| t.rekordbox_beat_grid)
}

/// Whether the grid the library shows is rekordbox's own. A re-read ([`GridCase::FinerPrecision`],
/// [`GridCase::BarOne`]) replaces that grid; over any other shown grid (a user's that merely
/// equals it) it would hide it, so it is not made ([`Reading`]).
pub(crate) fn shown_by_rekordbox(existing: Option<&TrackInfo>) -> bool {
    existing.is_some_and(|t| t.beat_grid_by == Some(library_ipc_client::GridBy::Rekordbox))
}

/// `first beat 156 ms, 128.00 bpm, 4/bar`: a grid as a change shows it, without the
/// method (the change's `why` says where it comes from, its `via` how it was obtained).
pub(crate) fn describe(grid: &BeatGrid) -> String {
    BeatGrid {
        method: None,
        ..*grid
    }
    .to_string()
}

impl GridCase {
    /// The case as the report states it.
    pub(crate) fn why(self) -> ChangeWhy {
        match self {
            Self::New => ChangeWhy::NoGrid,
            Self::EditedInRekordbox => ChangeWhy::EditedInRekordbox,
            Self::NoEarlierImport => ChangeWhy::SourceOfTruth,
            Self::EditedInBoth => ChangeWhy::EditedInBoth,
            Self::FinerPrecision => ChangeWhy::PrecisionUpgrade,
            Self::BarOne => ChangeWhy::BarOne,
        }
    }
}

/// What the import does with `grid`, the one grid the input gives, against the library's.
pub(crate) fn plan_write(
    base: Option<&BeatGrid>,
    current: Option<&BeatGrid>,
    grid: &BeatGrid,
    legacy_downbeat_ms: Option<i32>,
    reading: Reading,
    span_ms: i64,
) -> GridAction {
    match decide_grid(base, current, grid, legacy_downbeat_ms, reading, span_ms) {
        GridDecision::Current => GridAction::Unchanged,
        GridDecision::BarOneLate => GridAction::BarOneLate,
        GridDecision::Take(case) => GridAction::Write {
            grid: *grid,
            case,
            // The stored grid, method included: a retract names it exactly. It is the
            // import's own grid (`base`) when there is one: after an edit in MDMA the
            // shown grid is the user's, which this source's retract would not cancel,
            // leaving the old rekordbox grid live under the new one.
            retract: base.or(current).copied(),
        },
        GridDecision::KeepMdma => GridAction::KeepMdma { rekordbox: *grid },
    }
}

/// The grid decision for one library track, taken the first time one of its
/// rekordbox copies is visited (`decided` remembers which have been, by the library's
/// own hash of the track), so the grid is written, retracted or reported once however many
/// copies there are. `base` is the grid the last rekordbox import wrote, when known (see
/// [`decide_grid`]).
pub(crate) fn plan_grid_action(
    decided: &mut std::collections::HashSet<ContentHash>,
    hash: &ContentHash,
    choice: &crate::report::GridChoice<'_>,
    base: Option<&BeatGrid>,
    current: Option<&BeatGrid>,
    reading: Reading,
) -> GridAction {
    use crate::report::GridChoice;
    let precision = reading.precision;
    if !decided.insert(hash.clone()) {
        return GridAction::Nothing;
    }
    match choice {
        GridChoice::Keep => GridAction::Nothing,
        GridChoice::Write {
            grid,
            legacy_downbeat_ms,
            span_ms,
            ..
        } => plan_write(base, current, grid, *legacy_downbeat_ms, reading, *span_ms),
        GridChoice::Conflict(copies) => GridAction::Conflict {
            copies: copies.len(),
        },
        GridChoice::Variable(copies) => copies
            .iter()
            .filter_map(|c| c.first_anchor_grid.as_ref())
            .find(|g| current.is_some_and(|c| same_grid(c, g, precision)))
            // A retract names the stored value, which may be finer than the input's.
            .and(current)
            .map_or(GridAction::Nothing, |c| GridAction::RetractTruncation(*c)),
    }
}

#[cfg(test)]
mod tests {
    use library_ipc_client::ContentHash;
    use music_facts::BeatGrid;
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::ChangeWhy;

    // ── beat grid re-import ──────────────────────────────────────────────────────

    fn grid_value(first_beat_ms: i32) -> BeatGrid {
        BeatGrid::new(
            first_beat_ms,
            library_ipc_client::Bpm::from_u32(120).unwrap(),
            4,
        )
    }

    fn grid_info(first_beat_ms: i32) -> BeatGrid {
        grid_value(first_beat_ms)
    }

    use music_facts::GridMethod;

    fn stick_info(first_beat_ms: i32) -> BeatGrid {
        BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..grid_info(first_beat_ms)
        }
    }

    #[test]
    fn the_grid_comparison_ignores_the_method() {
        assert!(super::same_grid(
            &stick_info(1_000),
            &grid_value(1_000),
            super::Precision::XML
        ));
        assert!(super::same_grid(
            &grid_info(1_000),
            &BeatGrid {
                method: Some(GridMethod::RekordboxXml),
                ..grid_value(1_000)
            },
            super::Precision::STICK
        ));
        assert!(!super::same_grid(
            &stick_info(1_000),
            &grid_value(1_001),
            super::Precision::XML
        ));
    }

    /// An import whose downbeat is not its anchor says so with `beat_one`; it is the stored grid
    /// when beat 1 is a bar start of it (the bar phase; rekordbox says nothing of phrases).
    #[test]
    fn a_downbeat_off_the_anchor_is_compared_by_the_bar_phase() {
        let on_beat = |anchor: i32, beat_one: i32| BeatGrid {
            beat_one,
            ..grid_value(anchor)
        };
        let same = |incoming: &BeatGrid, stored: &BeatGrid| {
            super::same_grid(stored, incoming, super::Precision::STICK)
        };
        // 120 BPM: 500 ms a beat. Anchored at 500 with beat 1 one beat on is the bar start at 1 000.
        assert!(same(&on_beat(500, 1), &grid_value(1_000)));
        assert!(same(&grid_value(1_000), &on_beat(500, 1)));
        // Another bar of the stored grid is the same bars.
        assert!(same(&on_beat(500, 5), &grid_value(1_000)));
        // Beat 1 on another beat of the bar is not.
        assert!(!same(&on_beat(500, 2), &grid_value(1_000)));
        assert!(!same(&on_beat(500, 0), &grid_value(1_000)));
        // A stored grid whose beat 1 is off its anchor is read the same way.
        assert!(same(&grid_value(1_000), &on_beat(0, 2)));
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

        /// ADR-059 §7: the `<TEMPO>` MDMA writes for a grid, read back, is that grid at XML
        /// precision: an import of its own export is unchanged, at any anchor, beat 1 and tempo
        /// (half-millisecond beats included).
        #[test]
        fn a_grid_read_back_from_its_own_tempo_is_unchanged(
            first in -2_000i32..5_000,
            beat_one in -8i32..64,
            centi in proptest::prop_oneof![
                proptest::strategy::Just(12_800u32),
                proptest::strategy::Just(12_000u32),
                6_000u32..=20_000,
            ],
        ) {
            let stored = BeatGrid {
                beat_one,
                ..BeatGrid::new(first, library_ipc_client::Bpm::try_from(centi).unwrap(), 4)
            };
            let anchor = rekordbox_roundtrip::tempo_from_grid(&stored);
            let incoming = rekordbox_roundtrip::grid_from_tempo(&anchor, None).unwrap();
            proptest::prop_assert!(
                super::same_grid(&stored, &incoming, super::Precision::XML),
                "stored {stored} read back as {incoming}"
            );
        }
    }

    #[test]
    fn an_xml_grid_equal_to_a_stored_stick_grid_is_current() {
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &write(grid_value(1_000)),
                None,
                Some(&stick_info(1_000)),
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::Unchanged
        );
    }

    #[test]
    fn a_retract_names_the_stored_method() {
        // A superseded grid is retracted exactly as stored, method included.
        let mut decided = std::collections::HashSet::new();
        let GridAction::Write { retract, .. } = super::plan_grid_action(
            &mut decided,
            &hash_of('a'),
            &write(grid_value(2_500)),
            None,
            Some(&stick_info(1_000)),
            super::Reading::over_rekordbox(XML),
        ) else {
            panic!("a differing grid is written");
        };
        assert_eq!(retract, Some(stick_info(1_000)));
        // A truncation retract names it too.
        let track = RekordboxTrack::default();
        let copy = VariableCopy {
            track: &track,
            deviation: Deviation {
                anchor: 1,
                cause: DeviationCause::OffGrid,
                worst_offset_ms: Some(20.0),
            },
            first_anchor_grid: Some(grid_value(1_000)),
        };
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &GridChoice::Variable(vec![copy]),
                None,
                Some(&stick_info(1_000)),
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::RetractTruncation(stick_info(1_000))
        );
    }

    /// #250: the same beats and bars with beat 1 a whole number of bars away, from the same
    /// beat 0, is rekordbox's bar 1 re-read: written once, then current. For either input, over
    /// a grid of its own method that rekordbox's shows.
    #[test]
    fn a_beat_one_whole_bars_away_on_the_same_beats_is_a_bar_one_re_read() {
        for reading in [
            super::Reading::over_rekordbox(XML),
            super::Reading::over_rekordbox(super::Precision::STICK),
        ] {
            let with_one = |beat_one| BeatGrid {
                beat_one,
                method: Some(reading.method),
                ..grid_value(2_000)
            };
            let (old, new) = (with_one(0), with_one(-4));
            let decide = |base: &BeatGrid, mdma: &BeatGrid, incoming: &BeatGrid| {
                super::decide_grid(Some(base), Some(mdma), incoming, None, reading, 10_000)
            };
            assert_eq!(
                decide(&old, &old, &new),
                GridDecision::Take(GridCase::BarOne)
            );
            assert_eq!(
                decide(&new, &new, &new),
                GridDecision::Current,
                "idempotent"
            );
            // Several bars away is the same case.
            assert_eq!(
                decide(&old, &old, &with_one(60)),
                GridDecision::Take(GridCase::BarOne)
            );
            // A beat 1 off the bars is another grid, edited in rekordbox.
            assert_eq!(
                decide(&old, &old, &with_one(1)),
                GridDecision::Take(GridCase::EditedInRekordbox)
            );
            // An MDMA edit is the three-way rule's, as before.
            let nudged = BeatGrid {
                method: None,
                ..grid_value(2_010)
            };
            assert_eq!(decide(&old, &nudged, &new), GridDecision::KeepMdma);
        }
        assert_eq!(GridCase::BarOne.why(), ChangeWhy::BarOne);
    }

    /// The other input says bar 1 differently for MDMA's own exports: a stick's grid is not
    /// re-read by an XML, nor an XML's by a stick, or the two would take turns rewriting it.
    /// Nor is a grid re-read that rekordbox's does not show (a user's above it).
    #[test]
    fn bar_one_is_re_read_only_over_rekordboxs_shown_grid_of_the_same_method() {
        let stick = super::Reading::over_rekordbox(super::Precision::STICK);
        let xml = super::Reading::over_rekordbox(XML);
        let grid = |method, beat_one| BeatGrid {
            beat_one,
            method: Some(method),
            ..grid_value(2_000)
        };
        let decide = |stored: &BeatGrid, incoming: &BeatGrid, reading| {
            super::decide_grid(Some(stored), Some(stored), incoming, None, reading, 10_000)
        };
        let stick_grid = grid(GridMethod::RekordboxStick, -4);
        let xml_grid = grid(GridMethod::RekordboxXml, 0);
        assert_eq!(decide(&stick_grid, &xml_grid, xml), GridDecision::Current);
        assert_eq!(decide(&xml_grid, &stick_grid, stick), GridDecision::Current);
        let user_shown = super::Reading {
            shown_by_rekordbox: false,
            ..stick
        };
        let old = grid(GridMethod::RekordboxStick, 0);
        assert_eq!(decide(&old, &stick_grid, user_shown), GridDecision::Current);
    }

    /// A grid numbered from another beat 0 (the same bars anchored a bar away, issue #304) is
    /// not re-read: its cues on beats would move. It is counted as left late, or the same when
    /// bar 1 is where it was.
    #[test]
    fn the_same_bars_numbered_from_elsewhere_are_left_late_not_re_read() {
        let stored = stick_info(2_000);
        // 120 BPM: anchored a bar earlier with beat 1 at the same ms.
        let same_one = BeatGrid {
            beat_one: 4,
            ..stick_info(0)
        };
        assert_eq!(super::bar_one(&stored, &same_one), super::BarOne::Same);
        let reading = super::Reading::over_rekordbox(super::Precision::STICK);
        let decide = |incoming: &BeatGrid| {
            super::decide_grid(Some(&stored), Some(&stored), incoming, None, reading, 0)
        };
        assert_eq!(decide(&same_one), GridDecision::Current);
        // Anchored a bar earlier and bar 1 a bar earlier too: late, and not re-read.
        assert_eq!(super::bar_one(&stored, &stick_info(0)), super::BarOne::Late);
        assert_eq!(decide(&stick_info(0)), GridDecision::BarOneLate);
    }

    /// A method alone does not make a grid edited: MDMA's method-less grid equals the
    /// stick grid the last import wrote, so rekordbox's change is an edit in rekordbox.
    #[test]
    fn the_edited_test_ignores_the_method() {
        assert_eq!(
            super::decide_grid(
                Some(&stick_info(156)),
                Some(&grid_info(156)),
                &grid_value(0),
                None,
                super::Reading::over_rekordbox(XML),
                0
            ),
            GridDecision::Take(GridCase::EditedInRekordbox)
        );
    }

    // ── the grid decision per library track ──────────────────────────────────────

    use crate::report::{GridChoice, VariableCopy};

    /// The choice of one grid with no legacy stick downbeat.
    fn write(grid: BeatGrid) -> GridChoice<'static> {
        GridChoice::Write {
            grid,
            legacy_downbeat_ms: None,
            span_ms: 0,
            copies: Default::default(),
        }
    }
    use rekordbox_xml::xml::{Deviation, DeviationCause};
    use rekordbox_xml::RekordboxTrack;

    fn hash_of(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    #[test]
    fn the_grid_is_decided_once_per_library_track_however_many_copies() {
        let (one, two) = (hash_of('a'), hash_of('b'));
        let mut decided = std::collections::HashSet::new();
        let choice = write(grid_value(1_000));

        // Two rekordbox copies of library track `one`: only the first acts.
        let write = super::GridAction::Write {
            grid: grid_value(1_000),
            case: super::GridCase::New,
            retract: None,
        };
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                None,
                super::Reading::over_rekordbox(XML)
            ),
            write
        );
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                None,
                super::Reading::over_rekordbox(XML)
            ),
            super::GridAction::Nothing,
            "the second copy of the same library track does nothing"
        );
        // Another library track is decided on its own.
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &two,
                &choice,
                None,
                None,
                super::Reading::over_rekordbox(XML)
            ),
            write
        );
    }

    // ── the three-way rule: rekordbox is the source of truth for grids ───────────

    use super::{GridAction, GridCase, GridDecision};

    const XML: super::Precision = super::Precision::XML;

    fn decide(base: Option<i32>, mdma: Option<i32>, rekordbox: i32) -> GridDecision {
        super::decide_grid(
            base.map(grid_info).as_ref(),
            mdma.map(grid_info).as_ref(),
            &grid_value(rekordbox),
            None,
            super::Reading::over_rekordbox(XML),
            0,
        )
    }

    /// The rekordbox grid at 0.000 replaces MDMA's stale 156 ms grid; with no
    /// rekordbox-origin grid on record MDMA's counts as unedited.
    #[test]
    fn a_rekordbox_grid_at_zero_replaces_a_stale_mdma_grid() {
        assert_eq!(
            decide(None, Some(156), 0),
            GridDecision::Take(GridCase::NoEarlierImport)
        );
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &write(grid_value(0)),
                None,
                Some(&grid_info(156)),
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::Write {
                grid: grid_value(0),
                case: GridCase::NoEarlierImport,
                retract: Some(grid_value(156))
            }
        );
    }

    #[test]
    fn an_equal_grid_writes_nothing() {
        assert_eq!(decide(None, Some(156), 156), GridDecision::Current);
        assert_eq!(decide(Some(156), Some(156), 156), GridDecision::Current);
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &write(grid_value(156)),
                None,
                Some(&grid_info(156)),
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::Unchanged
        );
    }

    #[test]
    fn no_mdma_grid_takes_rekordboxs() {
        assert_eq!(decide(None, None, 0), GridDecision::Take(GridCase::New));
    }

    /// Case 1: MDMA unchanged since the last import, rekordbox differs.
    #[test]
    fn edited_in_rekordbox_takes_rekordboxs_grid() {
        assert_eq!(
            decide(Some(156), Some(156), 0),
            GridDecision::Take(GridCase::EditedInRekordbox)
        );
    }

    /// Case 2: MDMA edited after the last import, rekordbox still what was imported.
    #[test]
    fn edited_in_mdma_keeps_mdmas_grid_and_reports_it() {
        assert_eq!(decide(Some(156), Some(300), 156), GridDecision::KeepMdma);
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &write(grid_value(156)),
                Some(&grid_info(156)),
                Some(&grid_info(300)),
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::KeepMdma {
                rekordbox: grid_value(156)
            }
        );
    }

    /// Case 3: both changed since the last import: a conflict, rekordbox wins, said so.
    #[test]
    fn edited_in_both_takes_rekordboxs_grid_and_says_so() {
        assert_eq!(
            decide(Some(156), Some(300), 0),
            GridDecision::Take(GridCase::EditedInBoth)
        );
        assert_eq!(GridCase::EditedInBoth.why(), ChangeWhy::EditedInBoth);
    }

    /// Case 4: nothing edited in MDMA (no rekordbox-origin grid yet: the old August
    /// imports): rekordbox wins.
    #[test]
    fn with_no_rekordbox_origin_grid_mdma_counts_as_unedited() {
        assert_eq!(
            decide(None, Some(300), 0),
            GridDecision::Take(GridCase::NoEarlierImport)
        );
    }

    #[test]
    fn a_grid_is_described_by_first_beat_and_bpm_without_its_method() {
        assert_eq!(
            super::describe(&stick_info(156)),
            "first beat 156 ms, 120.00 bpm, 4/bar"
        );
    }

    #[test]
    fn a_conflict_is_reported_once_and_writes_nothing() {
        let one = hash_of('a');
        let (a, b) = (RekordboxTrack::default(), RekordboxTrack::default());
        let choice = GridChoice::Conflict(vec![&a, &b]);
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                None,
                super::Reading::over_rekordbox(XML)
            ),
            super::GridAction::Conflict { copies: 2 }
        );
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                None,
                super::Reading::over_rekordbox(XML)
            ),
            super::GridAction::Nothing
        );
    }

    #[test]
    fn keeping_the_library_grid_does_nothing() {
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &GridChoice::Keep,
                None,
                Some(&grid_info(1_000)),
                super::Reading::over_rekordbox(XML)
            ),
            super::GridAction::Nothing
        );
    }

    #[test]
    fn a_variable_tempo_retracts_the_library_grid_only_if_it_is_the_first_anchor() {
        let track = RekordboxTrack::default();
        let copy = VariableCopy {
            track: &track,
            deviation: Deviation {
                anchor: 1,
                cause: DeviationCause::OffGrid,
                worst_offset_ms: Some(20.0),
            },
            first_anchor_grid: Some(grid_value(1_000)),
        };
        let choice = GridChoice::Variable(vec![copy]);
        let one = hash_of('a');

        // The library has the truncated grid an earlier import wrote: it goes.
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                Some(&grid_info(1_000)),
                super::Reading::over_rekordbox(XML)
            ),
            super::GridAction::RetractTruncation(grid_value(1_000))
        );
        // A different library grid (corrected by hand, or another source) stays.
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                Some(&grid_info(2_500)),
                super::Reading::over_rekordbox(XML)
            ),
            super::GridAction::Nothing
        );
        // No library grid: nothing to retract.
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                None,
                super::Reading::over_rekordbox(XML)
            ),
            super::GridAction::Nothing
        );
    }

    #[test]
    fn a_variable_tempo_retracts_the_stored_grid_when_it_agrees_within_precision() {
        let track = RekordboxTrack::default();
        let copy = VariableCopy {
            track: &track,
            deviation: Deviation {
                anchor: 1,
                cause: DeviationCause::OffGrid,
                worst_offset_ms: Some(20.0),
            },
            first_anchor_grid: Some(grid_value(1_230)),
        };
        let choice = GridChoice::Variable(vec![copy]);
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &choice,
                None,
                Some(&grid_info(1_234)),
                super::Reading::over_rekordbox(super::Precision::new(10, 1))
            ),
            GridAction::RetractTruncation(grid_value(1_234)),
            "the retract names the stored 1234 ms fact, not the input's 1230"
        );
    }

    #[test]
    fn a_first_grid_is_written_without_a_retract() {
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &write(grid_value(1_000)),
                None,
                None,
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::Write {
                grid: grid_value(1_000),
                case: GridCase::New,
                retract: None
            }
        );
    }

    #[test]
    fn a_corrected_grid_retracts_the_superseded_one() {
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &write(grid_value(2_500)),
                None,
                Some(&grid_info(1_000)),
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::Write {
                grid: grid_value(2_500),
                case: GridCase::NoEarlierImport,
                retract: Some(grid_value(1_000))
            }
        );
    }

    // ── precision: a stick's exact grid against a legacy one (ADR-069 §5) ───────

    const STICK: super::Precision = super::Precision::STICK;

    /// An exact grid (4/4, beat 1 on the anchor) at `anchor_ns` and `nano_bpm`, as a fact.
    fn exact(anchor_ns: i64, nano_bpm: u64) -> BeatGrid {
        BeatGrid::from_lattice(&music_primitives::BeatGrid::from_fine(
            anchor_ns,
            music_primitives::NanoBpm::new(nano_bpm).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        ))
    }

    /// Understanding as the stick lists it: 81.2166 BPM from 520.3 ms, 363 beats.
    fn understanding() -> (BeatGrid, i64) {
        let grid = exact(520_300_000, 81_216_600_000);
        let span = grid.grid().unwrap().beat_ms(362);
        (grid, span)
    }

    /// What an import before ADR-069 stored for it: 520 ms, 81.22, a stick's method.
    fn understanding_legacy() -> BeatGrid {
        BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..BeatGrid::new(520, library_ipc_client::Bpm::try_from(8_122u32).unwrap(), 4)
        }
    }

    fn plan(
        base: Option<&BeatGrid>,
        current: Option<&BeatGrid>,
        grid: BeatGrid,
        span_ms: i64,
    ) -> GridAction {
        let choice = GridChoice::Write {
            grid,
            legacy_downbeat_ms: None,
            span_ms,
            copies: Default::default(),
        };
        super::plan_grid_action(
            &mut std::collections::HashSet::new(),
            &hash_of('a'),
            &choice,
            base,
            current,
            super::Reading::over_rekordbox(STICK),
        )
    }

    #[test]
    fn a_legacy_grid_the_stick_has_in_exact_form_is_a_precision_upgrade() {
        let (exact, span) = understanding();
        let legacy = understanding_legacy();
        // The legacy grid is 11 ms off the exact one by the end: it is not the same beats ...
        assert!(!super::same_beats(&legacy, &exact, span));
        // ... but it is what the stick says at the legacy precision: replaced, not "edited".
        assert_eq!(
            plan(Some(&legacy), Some(&legacy), exact, span),
            GridAction::Write {
                grid: exact,
                case: GridCase::FinerPrecision,
                retract: Some(legacy)
            }
        );
        assert_eq!(GridCase::FinerPrecision.why(), ChangeWhy::PrecisionUpgrade);
    }

    #[test]
    fn an_exact_grid_equal_at_the_ms_to_the_legacy_one_is_still_written_so_the_marker_spreads() {
        // 120 BPM from 100 ms: every beat is on a whole ms in both.
        let exact = exact(100_000_000, 120_000_000_000);
        let legacy = BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..BeatGrid::new(100, library_ipc_client::Bpm::from_u32(120).unwrap(), 4)
        };
        assert!(super::same_beats(&legacy, &exact, 60_000));
        assert!(matches!(
            plan(Some(&legacy), Some(&legacy), exact, 60_000),
            GridAction::Write {
                case: GridCase::FinerPrecision,
                ..
            }
        ));
    }

    #[test]
    fn the_exact_grid_again_is_unchanged_so_a_rerun_writes_nothing() {
        let (exact, span) = understanding();
        let stored = BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..exact
        };
        assert_eq!(
            plan(Some(&stored), Some(&stored), exact, span),
            GridAction::Unchanged
        );
    }

    #[test]
    fn an_exact_grid_that_moves_a_beat_is_not_the_stored_one_though_it_rounds_to_it() {
        let (stored, span) = understanding();
        // 81.2170 BPM rounds to the same 81.22 and the same 520 ms, and puts a beat 1 ms off.
        let moved = exact(520_300_000, 81_217_000_000);
        assert_eq!(moved.bpm, stored.bpm);
        assert!(!super::same_beats(&stored, &moved, span));
        assert!(matches!(
            plan(Some(&stored), Some(&stored), moved, span),
            GridAction::Write {
                case: GridCase::EditedInRekordbox,
                ..
            }
        ));
    }

    /// The stored grid is compared to the stick's by the very ms (the tolerance is for fitting
    /// and for copies of a track, not for what is stored): the same grid a ms later is another
    /// grid, edited in rekordbox, not unchanged.
    #[test]
    fn the_same_grid_a_ms_later_is_not_the_stored_one() {
        let (stored, span) = understanding();
        let nudged = exact(521_300_000, 81_216_600_000);
        assert!(!super::same_beats(&stored, &nudged, span));
        assert!(matches!(
            plan(Some(&stored), Some(&stored), nudged, span),
            GridAction::Write {
                case: GridCase::EditedInRekordbox,
                ..
            }
        ));
    }

    #[test]
    fn copies_of_one_beat_list_a_few_nbpm_apart_are_the_same_grid() {
        let (stored, span) = understanding();
        let nearly = exact(520_300_000, 81_216_600_010);
        assert_ne!(stored, nearly);
        assert!(super::same_beats(&stored, &nearly, span));
    }

    #[test]
    fn an_xml_after_a_stick_import_is_unchanged_at_the_xmls_precision() {
        // The XML states hundredths and an ms anchor: the rounding of the exact grid.
        let (exact, _) = understanding();
        let xml = BeatGrid::new(520, exact.bpm, 4);
        let choice = write(xml);
        assert_eq!(
            super::plan_grid_action(
                &mut std::collections::HashSet::new(),
                &hash_of('a'),
                &choice,
                Some(&exact),
                Some(&exact),
                super::Reading::over_rekordbox(XML)
            ),
            GridAction::Unchanged
        );
    }

    #[test]
    fn a_track_with_no_grid_takes_the_exact_one_as_new() {
        let (exact, span) = understanding();
        assert_eq!(
            plan(None, None, exact, span),
            GridAction::Write {
                grid: exact,
                case: GridCase::New,
                retract: None
            }
        );
    }

    #[test]
    fn the_bars_of_an_exact_grid_are_compared_too() {
        let (stored, span) = understanding();
        let other_bar = BeatGrid {
            beat_one: 1,
            ..stored
        };
        assert!(!super::same_beats(&stored, &other_bar, span));
        // A bar on (beat 1 four beats on) is the same bars.
        let a_bar_on = BeatGrid {
            beat_one: 4,
            ..stored
        };
        assert!(super::same_beats(&stored, &a_bar_on, span));
    }
}

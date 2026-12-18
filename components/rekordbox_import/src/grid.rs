//! The beat grid of a matched track: the three-way rule (rekordbox is the source of truth
//! for grids, ADR-005 amended 2026-12-08) and what enrich does about it.

use crate::precision::Precision;
use library_ipc_client::{ContentHash, TrackInfo};
use music_facts::BeatGrid;
use rekordbox_import_report::ChangeWhy;

/// What enrich does about the beat grid at one matched rekordbox track.
#[derive(Debug, PartialEq)]
pub(crate) enum GridAction {
    /// Nothing: no TEMPO (`GridChoice::Keep`), or the library track was already
    /// decided at an earlier copy. Counted in no tally.
    Nothing,
    /// The library already has rekordbox's grid: nothing is written.
    Unchanged,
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
}

/// Is `info` the grid `grid`, at `precision`? The method is not compared (ADR-057
/// decision 8): an XML grid equal to a stored stick grid at the XML precision is
/// current, whatever method the stored one has. The same lattice rule as
/// `music_primitives::BeatGrid::same_lattice` (ADR-059 §7), at the input's precision.
pub(crate) fn same_grid(info: &BeatGrid, grid: &BeatGrid, precision: Precision) -> bool {
    // The lattice, not the field (ADR-059 §7): the incoming anchor is a bar start of the
    // stored grid, so a negative stored anchor equals the first bar start an export wrote.
    let stored_anchor = info.grid().map_or(info.first_beat_ms, |g| {
        let near = g.nearest_bar_start_ms(i64::from(grid.first_beat_ms));
        i32::try_from(near).unwrap_or(info.first_beat_ms)
    });
    precision.same_anchor_ms(grid.first_beat_ms, stored_anchor)
        && precision.same_bpm(grid.bpm, info.bpm)
        && info.beats_per_bar == grid.beats_per_bar
}

/// The three-way rule: `base` is the grid the last rekordbox import wrote (the latest
/// grid fact with the rekordbox origin), `mdma` the library's grid now, `rekordbox`
/// the grid of the input, compared at its `precision`. With no `base`, MDMA's grid
/// counts as unedited.
pub(crate) fn decide_grid(
    base: Option<&BeatGrid>,
    mdma: Option<&BeatGrid>,
    rekordbox: &BeatGrid,
    precision: Precision,
) -> GridDecision {
    let Some(mdma) = mdma else {
        return GridDecision::Take(GridCase::New);
    };
    if same_grid(mdma, rekordbox, precision) {
        return GridDecision::Current;
    }
    let Some(base) = base else {
        return GridDecision::Take(GridCase::NoEarlierImport);
    };
    // The method does not make a grid edited: only anchor, tempo and bar do.
    if mdma.same_grid_as(base) {
        GridDecision::Take(GridCase::EditedInRekordbox)
    } else if same_grid(base, rekordbox, precision) {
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
        }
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
    precision: Precision,
) -> GridAction {
    use crate::report::GridChoice;
    if !decided.insert(hash.clone()) {
        return GridAction::Nothing;
    }
    match choice {
        GridChoice::Keep => GridAction::Nothing,
        GridChoice::Write(grid) => match decide_grid(base, current, grid, precision) {
            GridDecision::Current => GridAction::Unchanged,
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
        },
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
        BeatGrid {
            first_beat_ms,
            bpm: library_ipc_client::Bpm::from_u32(120).unwrap(),
            beats_per_bar: 4,
            method: None,
        }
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

    #[test]
    fn an_xml_grid_equal_to_a_stored_stick_grid_is_current() {
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &GridChoice::Write(grid_value(1_000)),
                None,
                Some(&stick_info(1_000)),
                XML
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
            &GridChoice::Write(grid_value(2_500)),
            None,
            Some(&stick_info(1_000)),
            XML,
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
                worst_offset_ms: 20.0,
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
                XML
            ),
            GridAction::RetractTruncation(stick_info(1_000))
        );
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
                XML
            ),
            GridDecision::Take(GridCase::EditedInRekordbox)
        );
    }

    // ── the grid decision per library track ──────────────────────────────────────

    use crate::report::{GridChoice, VariableCopy};
    use rekordbox_xml::xml::{Deviation, DeviationCause};
    use rekordbox_xml::RekordboxTrack;

    fn hash_of(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    #[test]
    fn the_grid_is_decided_once_per_library_track_however_many_copies() {
        let (one, two) = (hash_of('a'), hash_of('b'));
        let mut decided = std::collections::HashSet::new();
        let choice = GridChoice::Write(grid_value(1_000));

        // Two rekordbox copies of library track `one`: only the first acts.
        let write = super::GridAction::Write {
            grid: grid_value(1_000),
            case: super::GridCase::New,
            retract: None,
        };
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            write
        );
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            super::GridAction::Nothing,
            "the second copy of the same library track does nothing"
        );
        // Another library track is decided on its own.
        assert_eq!(
            super::plan_grid_action(&mut decided, &two, &choice, None, None, XML),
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
            XML,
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
                &GridChoice::Write(grid_value(0)),
                None,
                Some(&grid_info(156)),
                XML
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
                &GridChoice::Write(grid_value(156)),
                None,
                Some(&grid_info(156)),
                XML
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
                &GridChoice::Write(grid_value(156)),
                Some(&grid_info(156)),
                Some(&grid_info(300)),
                XML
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
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            super::GridAction::Conflict { copies: 2 }
        );
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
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
                XML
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
                worst_offset_ms: 20.0,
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
                XML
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
                XML
            ),
            super::GridAction::Nothing
        );
        // No library grid: nothing to retract.
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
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
                worst_offset_ms: 20.0,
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
                super::Precision::new(10, 1)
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
                &GridChoice::Write(grid_value(1_000)),
                None,
                None,
                XML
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
                &GridChoice::Write(grid_value(2_500)),
                None,
                Some(&grid_info(1_000)),
                XML
            ),
            GridAction::Write {
                grid: grid_value(2_500),
                case: GridCase::NoEarlierImport,
                retract: Some(grid_value(1_000))
            }
        );
    }
}

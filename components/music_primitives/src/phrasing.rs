//! The user's phrases of a track (#305, ADR-067 §5; Joakim, Ludwig 1854 and 1855).
//!
//! The user's phrase starts are the real phrases: a phrase runs from its start to the next start
//! or the end of the track, and the bars before the first start are undefined. Bar 1 (beat 1)
//! has nothing to do with phrases: a phrase may start on any bar.
//!
//! The 16-bar lines are only visual guides ([`BeatGrid::phrases`]): one at each start, then
//! every `size` bars from it until the next start; before the first start, every `size` bars
//! from bar 1. A guide that falls on a start is that start. Nothing is refused because of a
//! guide: moving a start ([`Phrasing::tail`]) is refused only when it would reach or pass a
//! neighbouring start, or leave the track.

use std::collections::BTreeSet;
use std::num::NonZeroI32;

use serde::{Deserialize, Serialize};

use crate::{BarsPerPhrase, BeatGrid};

/// Where the user's phrases start: lattice indices of the grid (as a `CueOnBeat`'s beat), in
/// order and each once. Empty when the user set none, which gives the guides of bar 1 alone. On
/// the wire a list of beats, `[272, 336]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PhraseStarts(BTreeSet<i32>);

impl PhraseStarts {
    /// The starts in order.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = i32> + '_ {
        self.0.iter().copied()
    }

    /// Whether there are none.
    // newtype: a yes or no, as a collection says it
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many there are.
    // newtype: a count, as a collection says it
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether a phrase starts on lattice index `beat`.
    // newtype: a lattice index, as a CueOnBeat's beat
    pub fn contains(&self, beat: i32) -> bool {
        self.0.contains(&beat)
    }

    /// The start of the phrase that holds lattice index `beat`: the last start at or before it.
    /// None before the first start, where the bars are undefined.
    // newtype: lattice indices, as a CueOnBeat's beat and BeatGrid::beat_ms take them
    pub fn phrase_at(&self, beat: i64) -> Option<i32> {
        self.iter().rfind(|&s| i64::from(s) <= beat)
    }

    /// The first start after lattice index `beat`, if any.
    // newtype: lattice indices, as a CueOnBeat's beat and BeatGrid::beat_ms take them
    pub fn next_after(&self, beat: i64) -> Option<i32> {
        self.iter().find(|&s| i64::from(s) > beat)
    }
}

impl FromIterator<i32> for PhraseStarts {
    fn from_iter<I: IntoIterator<Item = i32>>(beats: I) -> Self {
        Self(beats.into_iter().collect())
    }
}

/// How a track is cut into phrases: the guides' `size` in bars, and the user's `starts`. The
/// default, 16 bars and no starts, gives the guides of a grid alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Phrasing {
    pub size: BarsPerPhrase,
    pub starts: PhraseStarts,
}

impl Phrasing {
    /// The usual size, 16 bars, and the user's `starts`: how every track is phrased now.
    pub fn of_starts(starts: PhraseStarts) -> Self {
        Self {
            starts,
            ..Self::default()
        }
    }
}

/// What `>` and `<` do (#305): the user's start on `from` moves to `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhraseMove {
    // newtype: a lattice index, as a CueOnBeat's beat
    pub from: i32,
    // newtype: a lattice index, as a CueOnBeat's beat
    pub to: i32,
}

impl PhraseMove {
    /// `starts` with this move made: the one implementation of it (`Sections::moved` is built on
    /// it).
    pub fn applied_to(&self, starts: &PhraseStarts) -> PhraseStarts {
        let mut moved = starts.0.clone();
        moved.remove(&self.from);
        moved.insert(self.to);
        PhraseStarts(moved)
    }
}

/// Why a start cannot move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TailRefusal {
    /// The start would land on or before the start before it, on or past the start after it,
    /// or outside the track: a phrase would vanish.
    #[error(
        "that would move the next phrase onto the one after it, onto this one, or out of the track"
    )]
    WouldCross,
    /// No start of the user's follows the cursor: there is no next phrase to move.
    #[error("no phrase of yours starts after the cursor, so there is none to move")]
    NoNextStart,
}

impl Phrasing {
    /// Move the next start after lattice index `cursor_beat` (the end of the cursor's phrase) by
    /// `bars` (later when positive), on `grid` in a track of `duration_ms`. Refused only when it
    /// would land on or before the start before it, on or past the start after it, or outside
    /// the track (`WouldCross`), and when no start follows the cursor (`NoNextStart`).
    pub fn tail(
        &self,
        grid: &BeatGrid,
        // newtype: a lattice index, as BeatGrid::beat_ms takes it
        cursor_beat: i64,
        bars: NonZeroI32,
        // newtype: ms, as BeatGrid::phrases takes it
        duration_ms: u64,
    ) -> Result<PhraseMove, TailRefusal> {
        let from = self
            .starts
            .next_after(cursor_beat)
            .ok_or(TailRefusal::NoNextStart)?;
        let to = i64::from(from)
            .saturating_add(i64::from(bars.get()) * i64::from(grid.beats_per_bar().get()));
        let before = self.starts.iter().rfind(|&s| s < from).map(i64::from);
        let after = self.starts.next_after(i64::from(from)).map(i64::from);
        let end = i64::try_from(duration_ms).unwrap_or(i64::MAX);
        let inside = before.is_none_or(|b| to > b)
            && after.is_none_or(|a| to < a)
            && to >= grid.first_beat_in_track()
            && grid.beat_ms(to) <= end;
        if !inside {
            return Err(TailRefusal::WouldCross);
        }
        let to = i32::try_from(to).map_err(|_| TailRefusal::WouldCross)?;
        Ok(PhraseMove { from, to })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bpm, NanoBpm};
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use std::num::NonZeroU8;

    /// 120 BPM in 4/4, beat 0 at 100 ms: a beat every 500 ms, 16 bars every 64 beats (32 000 ms).
    fn grid_120() -> BeatGrid {
        BeatGrid::new(100, Bpm::from_u32(120).unwrap(), NonZeroU8::new(4).unwrap())
    }

    /// Gloria-like: 130 BPM, bar 1 on beat 0 at 0 ms, 185 s long.
    fn gloria() -> BeatGrid {
        BeatGrid::new(0, Bpm::from_u32(130).unwrap(), NonZeroU8::new(4).unwrap())
    }

    const GLORIA_MS: u64 = 185_000;

    fn starts(beats: &[i32]) -> Phrasing {
        Phrasing::of_starts(beats.iter().copied().collect())
    }

    fn bars(n: i32) -> NonZeroI32 {
        NonZeroI32::new(n).unwrap()
    }

    fn moved(from: i32, to: i32) -> Result<PhraseMove, TailRefusal> {
        Ok(PhraseMove { from, to })
    }

    #[test]
    fn the_default_phrasing_is_sixteen_bars_and_no_starts() {
        let phrasing = Phrasing::default();
        assert_eq!(phrasing.size, BarsPerPhrase::DEFAULT);
        assert!(phrasing.starts.is_empty());
        assert_eq!(Phrasing::of_starts(PhraseStarts::default()), phrasing);
    }

    #[test]
    fn without_starts_the_guides_are_todays_lines() {
        let g = grid_120();
        assert_eq!(
            g.phrases(100_000, &Phrasing::default()),
            vec![100, 32_100, 64_100, 96_100]
        );
        assert_eq!(
            g.phrases(100_000, &Phrasing::default()),
            g.lines(100_000, std::num::NonZeroU32::new(64).unwrap())
        );
    }

    /// The guides reset at each start: bar 1's every 16 bars up to the first start, then one at
    /// each start and every 16 bars from it, whatever is left before the next.
    #[test]
    fn the_guides_reset_at_each_start() {
        let g = grid_120();
        // Bar 1's guides at 0 and 64 stay; the start at 80 (40 100 ms) is one, then 144.
        assert_eq!(
            g.phrase_beats(100_000, &starts(&[80])),
            vec![0, 64, 80, 144]
        );
        assert_eq!(
            g.phrases(100_000, &starts(&[80])),
            vec![100, 32_100, 40_100, 72_100]
        );
        // Two starts close together: each its own guide, then every 16 bars from the second.
        assert_eq!(
            g.phrase_beats(200_000, &starts(&[80, 100])),
            vec![0, 64, 80, 100, 164, 228, 292, 356]
        );
        // A start on a guide is that guide, once.
        assert_eq!(
            g.phrase_beats(100_000, &starts(&[64])),
            vec![0, 64, 128, 192]
        );
        // A start before bar 1 (a phrase may start on any bar): the bars before it are
        // undefined but for bar 1's guides, and bar 1 is no guide after it.
        let late = grid_120().with_beat_one(32);
        assert_eq!(late.phrase_beats(100_000, &starts(&[8])), vec![8, 72, 136]);
    }

    /// The Gloria-like done-check: a Drop at beat 272 and one at 336 put guides at both, and
    /// bar 1's guide at 256 stays where it is: nothing is forced away.
    #[test]
    fn gloria_with_starts_at_272_and_336() {
        assert_eq!(
            gloria().phrases(GLORIA_MS, &starts(&[272, 336])),
            vec![0, 29_538, 59_077, 88_615, 118_154, 125_538, 155_077, 184_615]
        );
    }

    #[test]
    fn the_phrase_at_a_beat_is_the_last_start_at_or_before_it() {
        let s = starts(&[80, 160]).starts;
        assert_eq!(s.phrase_at(10), None);
        assert_eq!(s.phrase_at(80), Some(80));
        assert_eq!(s.phrase_at(159), Some(80));
        assert_eq!(s.phrase_at(500), Some(160));
        assert_eq!(s.next_after(80), Some(160));
        assert_eq!(s.next_after(160), None);
    }

    #[test]
    fn tail_moves_the_next_start_either_way() {
        let g = grid_120();
        assert_eq!(starts(&[80]).tail(&g, 10, bars(4), 200_000), moved(80, 96));
        assert_eq!(starts(&[80]).tail(&g, 10, bars(-4), 200_000), moved(80, 64));
        // The cursor on a start: the next start is the one after it.
        assert_eq!(
            starts(&[80, 160]).tail(&g, 80, bars(1), 200_000),
            moved(160, 164)
        );
        // No guide is in the way: 16 bars and more are fine.
        assert_eq!(
            starts(&[80]).tail(&g, 10, bars(20), 200_000),
            moved(80, 160)
        );
    }

    #[test]
    fn tail_never_reaches_a_neighbouring_start() {
        let g = grid_120();
        let s = starts(&[40, 80, 160]);
        // The start after it.
        assert_eq!(
            s.tail(&g, 50, bars(20), 200_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(s.tail(&g, 50, bars(19), 200_000), moved(80, 156));
        // The start before it.
        assert_eq!(
            s.tail(&g, 50, bars(-10), 200_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(s.tail(&g, 50, bars(-9), 200_000), moved(80, 44));
    }

    #[test]
    fn tail_never_leaves_the_track() {
        let g = grid_120();
        // 40 000 ms: beat 76 (38 100 ms) is in it, beat 80 (40 100 ms) is not.
        assert_eq!(
            starts(&[64]).tail(&g, 10, bars(4), 40_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(starts(&[64]).tail(&g, 10, bars(3), 40_000), moved(64, 76));
        // Before the track: beat 0 is the first in it (100 ms).
        assert_eq!(
            starts(&[8]).tail(&g, 2, bars(-3), 40_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(starts(&[8]).tail(&g, 2, bars(-2), 40_000), moved(8, 0));
    }

    #[test]
    fn tail_without_a_next_start_has_nothing_to_move() {
        let g = grid_120();
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(1), 200_000),
            Err(TailRefusal::NoNextStart)
        );
        assert_eq!(
            starts(&[80]).tail(&g, 90, bars(-1), 200_000),
            Err(TailRefusal::NoNextStart)
        );
    }

    #[test]
    fn a_move_takes_the_old_start_away_and_puts_the_new_one() {
        let s: PhraseStarts = [80, 160].into_iter().collect();
        let after = PhraseMove { from: 80, to: 96 }.applied_to(&s);
        assert_eq!(after.iter().collect::<Vec<_>>(), vec![96, 160]);
    }

    #[test]
    fn phrase_starts_are_a_list_of_beats_on_the_wire() {
        let s: PhraseStarts = [336, 272].into_iter().collect();
        assert_eq!(serde_json::to_string(&s).unwrap(), "[272,336]");
        let back: PhraseStarts = serde_json::from_str("[272,336]").unwrap();
        assert_eq!(back, s);
    }

    prop_compose! {
        fn any_grid()(
            first_ns in -2_000_000_000i64..120_000_000_000,
            nano in 60_000_000_000u64..=200_000_000_000,
            per_bar in 1u8..=8,
            beat_one in -8i32..8,
        ) -> BeatGrid {
            BeatGrid::from_fine(
                first_ns,
                NanoBpm::new(nano).unwrap(),
                NonZeroU8::new(per_bar).unwrap(),
            )
            .with_beat_one(beat_one)
        }
    }

    proptest! {
        /// Every start in the track is a guide, the guides strictly increase, and between two
        /// guides lies at most a phrase.
        #[test]
        fn starts_are_guides_in_order(
            g in any_grid(),
            picked in proptest::collection::btree_set(0i32..1_200, 0..6),
            duration in 60_000u64..600_000,
        ) {
            let phrasing = Phrasing::of_starts(picked.iter().copied().collect());
            let beats = g.phrase_beats(duration, &phrasing);
            let lines = g.phrases(duration, &phrasing);
            prop_assert_eq!(beats.len(), lines.len());
            prop_assert!(lines.windows(2).all(|w| w[0] < w[1]), "{:?}", lines);
            let end = i64::try_from(duration).unwrap();
            for s in &picked {
                let s = i64::from(*s);
                if s >= g.first_beat_in_track() && g.beat_ms(s) <= end {
                    prop_assert!(beats.contains(&s), "start {} not in {:?}", s, beats);
                }
            }
            let every = i64::from(g.beats_per_bar().get()) * 16;
            prop_assert!(beats.windows(2).all(|w| w[1] - w[0] <= every), "{:?}", beats);
        }

        /// A tail moves exactly one start, by the bars, and leaves the others alone.
        #[test]
        fn a_tail_moves_exactly_one_start(
            g in any_grid(),
            picked in proptest::collection::btree_set(-20i32..600, 0..6),
            cursor in -40i64..600,
            n in -40i32..40,
            duration in 60_000u64..600_000,
        ) {
            let Some(n) = NonZeroI32::new(n) else { return Ok(()); };
            let phrasing = Phrasing::of_starts(picked.iter().copied().collect());
            let Ok(m) = phrasing.tail(&g, cursor, n, duration) else { return Ok(()); };
            let after = m.applied_to(&phrasing.starts);
            prop_assert_eq!(after.len(), phrasing.starts.len());
            let gone: Vec<i32> = phrasing.starts.iter().filter(|s| !after.contains(*s)).collect();
            let came: Vec<i32> = after.iter().filter(|s| !phrasing.starts.contains(*s)).collect();
            prop_assert_eq!(gone, vec![m.from]);
            prop_assert_eq!(came, vec![m.to]);
            prop_assert_eq!(
                i64::from(m.to) - i64::from(m.from),
                i64::from(n.get()) * i64::from(g.beats_per_bar().get())
            );
            // The order of the starts is kept: no start was passed.
            let order = |s: &PhraseStarts, b: i32| s.iter().position(|x| x == b);
            prop_assert_eq!(order(&phrasing.starts, m.from), order(&after, m.to));
        }

        /// No starts gives exactly the lines of the size alone.
        #[test]
        fn no_starts_is_the_grids_lines(g in any_grid(), duration in 0u64..600_000) {
            let every = std::num::NonZeroU32::new(u32::from(g.beats_per_bar().get()) * 16).unwrap();
            prop_assert_eq!(g.phrases(duration, &Phrasing::default()), g.lines(duration, every));
        }
    }
}

//! How a track is cut into phrases (#305, ADR-067 §5): one rule for the lines
//! ([`BeatGrid::phrases`]) and one for moving the end of a phrase ([`Phrasing::tail`]).
//!
//! A phrase ends where the next one starts or the track ends (Joakim, Ludwig 1718 and 1849).
//! Lines are counted every `size` bars from the previous start of the user's, or from beat 1
//! before the first start. A start is always a line, and so is beat 1. Any other line is kept
//! only if a whole phrase fits between it and the next start: a shorter remainder joins the
//! phrase before it, so pushing a phrase's end makes that phrase longer and leaves nothing
//! short behind. After the last start the lines run on to the end of the track.

use std::collections::BTreeSet;
use std::num::NonZeroI32;

use serde::{Deserialize, Serialize};

use crate::{BarsPerPhrase, BeatGrid};

/// Where the user's own phrases start: lattice indices of the grid (as a `CueOnBeat`'s beat),
/// in order and each once. Empty when the user set none, which gives the lines of the size
/// alone. On the wire a list of beats, `[272, 336]`.
///
/// One pointer wide, none for no starts: it rides in every refusal of an edit
/// (`ProtocolError`), which is kept small.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "BTreeSet<i32>", into = "BTreeSet<i32>")]
// Boxed on purpose, to be one pointer wide (above).
#[allow(clippy::box_collection)]
pub struct PhraseStarts(Option<Box<BTreeSet<i32>>>);

impl From<BTreeSet<i32>> for PhraseStarts {
    fn from(beats: BTreeSet<i32>) -> Self {
        Self((!beats.is_empty()).then(|| Box::new(beats)))
    }
}

impl From<PhraseStarts> for BTreeSet<i32> {
    fn from(starts: PhraseStarts) -> Self {
        starts.0.map(|b| *b).unwrap_or_default()
    }
}

impl PhraseStarts {
    /// The starts in order.
    pub fn iter(&self) -> impl Iterator<Item = i32> + '_ {
        self.0.iter().flat_map(|b| b.iter().copied())
    }

    /// Whether there are none.
    // newtype: a yes or no, as a collection says it
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// How many there are.
    // newtype: a count, as a collection says it
    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |b| b.len())
    }

    /// Whether a phrase starts on lattice index `beat`.
    // newtype: a lattice index, as a CueOnBeat's beat
    pub fn contains(&self, beat: i32) -> bool {
        self.0.as_ref().is_some_and(|b| b.contains(&beat))
    }

    /// The first start after lattice index `beat`, if any.
    // newtype: a lattice index, as a CueOnBeat's beat
    fn after(&self, beat: i64) -> Option<i64> {
        self.iter().map(i64::from).find(|&s| s > beat)
    }

    /// Whether lattice index `beat` is one of the starts.
    // newtype: a lattice index, as BeatGrid::beat_ms takes it
    fn holds(&self, beat: i64) -> bool {
        i32::try_from(beat).is_ok_and(|b| self.contains(b))
    }
}

impl FromIterator<i32> for PhraseStarts {
    fn from_iter<I: IntoIterator<Item = i32>>(beats: I) -> Self {
        Self::from(beats.into_iter().collect::<BTreeSet<i32>>())
    }
}

/// How a track is cut into phrases: `size` bars a phrase, and the user's own `starts` (the
/// rule is in the module docs). The default, 16 bars and no starts, gives the lines of a grid
/// alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Phrasing {
    pub size: BarsPerPhrase,
    pub starts: PhraseStarts,
}

/// What `>` and `<` do (#305): the user's start `from` moves to `to`, or, with no `from`, a
/// start is made at `to` (the end of the phrase was a line of the size). `pin` is the start of
/// the cursor's own phrase made a start of the user's, so the phrase stays where it is when its
/// end is pulled in; none when it already is one, or is beat 1. One edit, one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhraseMove {
    // newtype: a lattice index, as a CueOnBeat's beat
    pub from: Option<i32>,
    // newtype: a lattice index, as a CueOnBeat's beat
    pub to: i32,
    // newtype: a lattice index, as a CueOnBeat's beat
    pub pin: Option<i32>,
}

impl PhraseMove {
    /// `starts` with this move made.
    pub fn applied_to(&self, starts: &PhraseStarts) -> PhraseStarts {
        let mut moved = BTreeSet::from(starts.clone());
        if let Some(from) = self.from {
            moved.remove(&from);
        }
        moved.extend(self.pin);
        moved.insert(self.to);
        PhraseStarts::from(moved)
    }
}

/// Why the end of a phrase cannot move. A phrase ends where the next one starts or the track
/// ends, so moving its end moves the next phrase's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TailRefusal {
    /// The next phrase's start would land on or before the start of this phrase, on or past
    /// the start of the phrase after it, or past the end of the track: a phrase would vanish.
    #[error("that would move the next phrase onto the one after it, onto this one, or past the end of the track")]
    WouldCross,
    /// This phrase is the last: it runs to the end of the track, and no phrase starts after it.
    #[error("this is the last phrase: it runs to the end of the track, so there is no next phrase to move")]
    NoPhraseEnd,
}

impl Phrasing {
    /// Move the end of the phrase that holds lattice index `cursor_beat` by `bars` (later when
    /// positive), on `grid` in a track of `duration_ms`. The phrase runs from the line at or
    /// before the cursor (a cursor on a line is in the phrase that starts there) to the next
    /// line, which is the next phrase's start: one of the user's starts moves; a line of the
    /// size becomes a start of the user's, `bars` from where it is. The phrase's own start is
    /// pinned as a start of the user's ([`PhraseMove::pin`]).
    pub fn tail(
        &self,
        grid: &BeatGrid,
        // newtype: a lattice index, as BeatGrid::beat_ms takes it
        cursor_beat: i64,
        bars: NonZeroI32,
        // newtype: ms, as BeatGrid::phrases takes it
        duration_ms: u64,
    ) -> Result<PhraseMove, TailRefusal> {
        let lines = grid.phrase_beats(duration_ms, self);
        let start = lines.iter().copied().rfind(|&line| line <= cursor_beat);
        let next = lines
            .iter()
            .copied()
            .find(|&line| line > cursor_beat)
            .ok_or(TailRefusal::NoPhraseEnd)?;
        let to = next.saturating_add(i64::from(bars.get()) * i64::from(grid.beats_per_bar().get()));
        // The new start lies inside the track, after this phrase's start and before the start
        // of the phrase after the next one.
        let after_this = start.map_or(to >= grid.first_beat_in_track(), |s| to > s);
        let before_the_one_after = self.starts.after(next).is_none_or(|s| to < s);
        let end = i64::try_from(duration_ms).unwrap_or(i64::MAX);
        if !(after_this && before_the_one_after && grid.beat_ms(to) <= end) {
            return Err(TailRefusal::WouldCross);
        }
        let to = i32::try_from(to).map_err(|_| TailRefusal::WouldCross)?;
        let from = i32::try_from(next)
            .ok()
            .filter(|&n| self.starts.contains(n));
        let pin = start
            .filter(|&s| s != i64::from(grid.beat_one()) && !self.starts.holds(s))
            .map(|s| i32::try_from(s).map_err(|_| TailRefusal::WouldCross))
            .transpose()?;
        Ok(PhraseMove { from, to, pin })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bpm, NanoBpm};
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use std::num::NonZeroU8;

    /// 120 BPM in 4/4, beat 0 at 100 ms: a beat every 500 ms, a 16-bar phrase every 64 beats
    /// (32 000 ms).
    fn grid_120() -> BeatGrid {
        BeatGrid::new(100, Bpm::from_u32(120).unwrap(), NonZeroU8::new(4).unwrap())
    }

    /// Gloria-like: 130 BPM, beat 1 on beat 0 at 0 ms, 185 s long.
    fn gloria() -> BeatGrid {
        BeatGrid::new(0, Bpm::from_u32(130).unwrap(), NonZeroU8::new(4).unwrap())
    }

    const GLORIA_MS: u64 = 185_000;

    fn starts(beats: &[i32]) -> Phrasing {
        Phrasing {
            starts: beats.iter().copied().collect(),
            ..Phrasing::default()
        }
    }

    fn bars(n: i32) -> NonZeroI32 {
        NonZeroI32::new(n).unwrap()
    }

    fn moved(from: Option<i32>, to: i32, pin: Option<i32>) -> Result<PhraseMove, TailRefusal> {
        Ok(PhraseMove { from, to, pin })
    }

    /// The phrasing after a push or a pull from `cursor`.
    fn after(phrasing: &Phrasing, g: &BeatGrid, cursor: i64, n: i32, duration: u64) -> Phrasing {
        let m = phrasing.tail(g, cursor, bars(n), duration).unwrap();
        Phrasing {
            starts: m.applied_to(&phrasing.starts),
            ..phrasing.clone()
        }
    }

    #[test]
    fn the_default_phrasing_is_sixteen_bars_and_no_starts() {
        let phrasing = Phrasing::default();
        assert_eq!(phrasing.size, BarsPerPhrase::DEFAULT);
        assert!(phrasing.starts.is_empty());
    }

    #[test]
    fn without_starts_the_lines_are_the_grids_alone() {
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

    /// Lines every 16 bars from beat 1 up to the first start, the last one kept only if a whole
    /// phrase fits before the start; then every 16 bars from each start.
    #[test]
    fn a_start_is_a_line_and_a_short_remainder_joins_the_phrase_before() {
        let g = grid_120();
        // Beat 80 is 40 100 ms: the line at beat 64 (32 100) has 16 beats to the start, so it
        // goes; beat 144 (72 100) comes.
        assert_eq!(
            g.phrases(100_000, &starts(&[80])),
            vec![100, 40_100, 72_100]
        );
        // Two starts: each runs its own lines until the next.
        assert_eq!(
            g.phrases(200_000, &starts(&[80, 100])),
            vec![100, 40_100, 50_100, 82_100, 114_100, 146_100, 178_100]
        );
        // A whole phrase fits between beat 64 and a start at 128: it stays.
        assert_eq!(
            g.phrases(100_000, &starts(&[128])),
            vec![100, 32_100, 64_100, 96_100]
        );
        // Beat 1 is always a line, however close the first start.
        assert_eq!(g.phrases(40_000, &starts(&[16])), vec![100, 8_100]);
    }

    /// A start on beat 272 of Gloria puts lines at 125 538 and 155 077 ms and takes the one at
    /// 118 154 away.
    #[test]
    fn a_start_on_beat_272_of_gloria_moves_its_lines() {
        let before = gloria().phrases(GLORIA_MS, &Phrasing::default());
        assert!(before.contains(&118_154), "{before:?}");
        let after = gloria().phrases(GLORIA_MS, &starts(&[272]));
        assert!(after.contains(&125_538), "{after:?}");
        assert!(after.contains(&155_077), "{after:?}");
        assert!(!after.contains(&118_154), "{after:?}");
    }

    /// The done-check: `4>` from the phrase at 1:28.6 (beats 192 to 256) leaves lines at 192,
    /// 272 and 336, none at 256; `>` again moves the start it made.
    #[test]
    fn pushing_gloria_lengthens_the_phrase_and_leaves_nothing_short() {
        let g = gloria();
        let cursor = g.nearest_beat_number(88_600);
        assert_eq!(cursor, 192);
        assert_eq!(
            Phrasing::default().tail(&g, cursor, bars(4), GLORIA_MS),
            moved(None, 272, Some(192))
        );
        let pushed = after(&Phrasing::default(), &g, cursor, 4, GLORIA_MS);
        let beats = g.phrase_beats(GLORIA_MS, &pushed);
        assert_eq!(beats[..6], [0, 64, 128, 192, 272, 336]);
        assert_eq!(
            g.phrases(GLORIA_MS, &pushed)[3..6],
            [88_615, 125_538, 155_077]
        );
        assert_eq!(
            pushed.tail(&g, cursor, bars(1), GLORIA_MS),
            moved(Some(272), 276, None)
        );
        let again = after(&pushed, &g, cursor, 1, GLORIA_MS);
        assert_eq!(g.phrase_beats(GLORIA_MS, &again)[3..6], [192, 276, 340]);
    }

    /// `4<` from the same phrase gives lines at 192 and 240, 192 pinned as a start; `<` again
    /// moves the start it made, until it would land on 192.
    #[test]
    fn pulling_gloria_keeps_the_phrases_own_start() {
        let g = gloria();
        assert_eq!(
            Phrasing::default().tail(&g, 200, bars(-4), GLORIA_MS),
            moved(None, 240, Some(192))
        );
        let mut pulled = after(&Phrasing::default(), &g, 200, -4, GLORIA_MS);
        assert_eq!(pulled.starts.iter().collect::<Vec<_>>(), vec![192, 240]);
        assert_eq!(
            g.phrase_beats(GLORIA_MS, &pulled)[..6],
            [0, 64, 128, 192, 240, 304]
        );
        for _ in 0..11 {
            pulled = after(&pulled, &g, 193, -1, GLORIA_MS);
        }
        assert_eq!(pulled.starts.iter().collect::<Vec<_>>(), vec![192, 196]);
        assert_eq!(
            pulled.tail(&g, 193, bars(-1), GLORIA_MS),
            Err(TailRefusal::WouldCross)
        );
    }

    #[test]
    fn pushing_a_line_of_the_size_makes_a_start_bars_from_it() {
        let g = grid_120();
        // The cursor's phrase runs from beat 1 (beat 0) to the line at beat 64; beat 1 is not
        // pinned, it is a line anyway.
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(4), 200_000),
            moved(None, 80, None)
        );
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(-4), 200_000),
            moved(None, 48, None)
        );
    }

    #[test]
    fn pushing_a_start_of_the_users_moves_it() {
        let g = grid_120();
        assert_eq!(
            starts(&[80]).tail(&g, 10, bars(4), 200_000),
            moved(Some(80), 96, None)
        );
        assert_eq!(
            starts(&[80]).tail(&g, 79, bars(-1), 200_000),
            moved(Some(80), 76, None)
        );
    }

    /// A cursor on a line is in the phrase that starts there.
    #[test]
    fn a_cursor_on_a_line_is_in_the_phrase_that_starts_there() {
        let g = grid_120();
        assert_eq!(
            Phrasing::default().tail(&g, 64, bars(1), 200_000),
            moved(None, 132, Some(64))
        );
        assert_eq!(
            starts(&[80]).tail(&g, 80, bars(1), 200_000),
            moved(None, 148, None)
        );
    }

    #[test]
    fn the_next_start_never_lands_on_or_before_the_phrases_own() {
        let g = grid_120();
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(-16), 200_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(-17), 200_000),
            Err(TailRefusal::WouldCross)
        );
        // One bar after the phrase's start is fine.
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(-15), 200_000),
            moved(None, 4, None)
        );
    }

    #[test]
    fn the_next_start_never_lands_on_or_past_the_one_after_it() {
        let g = grid_120();
        // Moving the start at 80 onto the one at 160 would make the phrase between vanish.
        assert_eq!(
            starts(&[80, 160]).tail(&g, 10, bars(20), 200_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(
            starts(&[80, 160]).tail(&g, 10, bars(21), 200_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(
            starts(&[80, 160]).tail(&g, 10, bars(19), 200_000),
            moved(Some(80), 156, None)
        );
        // A line of the size made a start may not reach the user's next start either.
        assert_eq!(
            starts(&[200]).tail(&g, 10, bars(34), 200_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(
            starts(&[200]).tail(&g, 10, bars(33), 200_000),
            moved(None, 196, None)
        );
    }

    #[test]
    fn the_next_start_never_lands_past_the_end_of_the_track() {
        let g = grid_120();
        // 40 000 ms: the line at beat 64 (32 100 ms) is in it, beat 80 (40 100 ms) is not.
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(4), 40_000),
            Err(TailRefusal::WouldCross)
        );
        assert_eq!(
            Phrasing::default().tail(&g, 10, bars(3), 40_000),
            moved(None, 76, None)
        );
    }

    #[test]
    fn the_last_phrase_runs_to_the_end_and_has_no_end_to_move() {
        let g = grid_120();
        assert_eq!(
            Phrasing::default().tail(&g, 70, bars(1), 40_000),
            Err(TailRefusal::NoPhraseEnd)
        );
        assert_eq!(
            starts(&[80]).tail(&g, 90, bars(-1), 60_000),
            Err(TailRefusal::NoPhraseEnd)
        );
    }

    /// A cursor before the first line of the track: its phrase starts with the track.
    #[test]
    fn before_the_first_line_the_phrase_starts_with_the_track() {
        // Beat 0 at 10 000 ms: the lines are 64 beats apart, so the first in the track is beat
        // 0 itself; beat -20 is at 0 ms.
        let g = BeatGrid::new(
            10_000,
            Bpm::from_u32(120).unwrap(),
            NonZeroU8::new(4).unwrap(),
        );
        assert_eq!(
            g.phrases(60_000, &Phrasing::default()),
            vec![10_000, 42_000]
        );
        // The cursor at 1 000 ms (beat -18): the end of its phrase is beat 0.
        assert_eq!(
            Phrasing::default().tail(&g, -18, bars(-4), 60_000),
            moved(None, -16, None)
        );
        // Not before the track: beat -20 is at 0 ms, beat -24 before it.
        assert_eq!(
            Phrasing::default().tail(&g, -18, bars(-5), 60_000),
            moved(None, -20, None)
        );
        assert_eq!(
            Phrasing::default().tail(&g, -18, bars(-6), 60_000),
            Err(TailRefusal::WouldCross)
        );
    }

    #[test]
    fn a_move_takes_the_old_start_away_and_puts_the_new_one() {
        let starts: PhraseStarts = [80, 160].into_iter().collect();
        let moved = PhraseMove {
            from: Some(80),
            to: 96,
            pin: None,
        }
        .applied_to(&starts);
        assert_eq!(moved.iter().collect::<Vec<_>>(), vec![96, 160]);
        let made = PhraseMove {
            from: None,
            to: 8,
            pin: Some(4),
        }
        .applied_to(&starts);
        assert_eq!(made.iter().collect::<Vec<_>>(), vec![4, 8, 80, 160]);
    }

    #[test]
    fn phrase_starts_are_one_pointer_wide_and_none_is_empty() {
        assert_eq!(
            std::mem::size_of::<PhraseStarts>(),
            std::mem::size_of::<usize>()
        );
        let none: PhraseStarts = std::iter::empty().collect();
        assert_eq!(none, PhraseStarts::default());
        assert!(none.is_empty());
        assert_eq!(serde_json::from_str::<PhraseStarts>("[]").unwrap(), none);
    }

    #[test]
    fn phrase_starts_are_a_list_of_beats_on_the_wire() {
        let starts: PhraseStarts = [336, 272].into_iter().collect();
        assert_eq!(serde_json::to_string(&starts).unwrap(), "[272,336]");
        let back: PhraseStarts = serde_json::from_str("[272,336]").unwrap();
        assert_eq!(back, starts);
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
        /// Every start in the track is a line, the lines strictly increase, and every phrase is
        /// at least a phrase long, except one that ends at a start of the user's and the last.
        #[test]
        fn starts_are_lines_and_no_phrase_is_short_but_before_a_start(
            g in any_grid(),
            picked in proptest::collection::btree_set(0i32..1_200, 0..6),
            duration in 60_000u64..600_000,
        ) {
            let phrasing = Phrasing { starts: picked.iter().copied().collect(), ..Phrasing::default() };
            let beats = g.phrase_beats(duration, &phrasing);
            let lines = g.phrases(duration, &phrasing);
            prop_assert_eq!(beats.len(), lines.len());
            prop_assert!(lines.windows(2).all(|w| w[0] < w[1]), "{:?}", lines);
            let end = i64::try_from(duration).unwrap();
            for s in &picked {
                if i64::from(*s) >= g.first_beat_in_track() && g.beat_ms(i64::from(*s)) <= end {
                    prop_assert!(beats.contains(&i64::from(*s)), "start {} not in {:?}", s, beats);
                }
            }
            let every = i64::from(g.beats_per_bar().get()) * 16;
            for w in beats.windows(2) {
                let ends_at_a_start = phrasing.starts.holds(w[1]);
                prop_assert!(ends_at_a_start || w[1] - w[0] >= every, "{:?} in {:?}", w, beats);
            }
        }

        /// No starts gives exactly the lines of the size alone.
        #[test]
        fn no_starts_is_the_grids_lines(g in any_grid(), duration in 0u64..600_000) {
            let every = std::num::NonZeroU32::new(u32::from(g.beats_per_bar().get()) * 16).unwrap();
            prop_assert_eq!(g.phrases(duration, &Phrasing::default()), g.lines(duration, every));
        }
    }
}

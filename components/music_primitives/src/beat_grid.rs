use std::num::{NonZeroU32, NonZeroU8};

use crate::Bpm;

/// Hundredths of a BPM per millisecond-beat: one beat lasts
/// `BEAT_NUMERATOR / bpm_hundredths` milliseconds (60 000 ms per minute, times
/// 100 because [`Bpm`] counts hundredths).
const BEAT_NUMERATOR: i128 = 6_000_000;

/// A constant-tempo beat grid: one anchor (`first_beat_ms`, a downbeat) and one
/// tempo for the whole track.
///
/// This is deliberately all there is today: a track's grid is one anchor and
/// one BPM, so a track whose tempo drifts, or whose grid is anchored away from
/// its start, is only as accurate as that single anchor. Variable-tempo grids
/// would be a different type, not a flag on this one.
///
/// All positions are milliseconds from the start of the track. Beat numbers are
/// signed: beat 0 is the anchor, negative beats lie before it.
///
/// The snap rule lives here, so every client (CLI, TUI, console, a hardware
/// remote) snaps the same way and only passes "snap or not".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeatGrid {
    first_beat_ms: i32,
    bpm: Bpm,
    beats_per_bar: NonZeroU8,
}

impl BeatGrid {
    /// A grid anchored at `first_beat_ms` (beat 0; may be negative, ADR-059).
    /// A bar of zero beats has no lines, so it cannot be built.
    pub fn new(first_beat_ms: i32, bpm: Bpm, beats_per_bar: NonZeroU8) -> Self {
        Self {
            first_beat_ms,
            bpm,
            beats_per_bar,
        }
    }

    pub fn first_beat_ms(&self) -> i32 {
        self.first_beat_ms
    }

    /// The same lattice shifted `delta_ms` later (earlier when negative):
    /// every beat moves by exactly `delta_ms`. Saturates at the i32 range.
    pub fn nudged(&self, delta_ms: i32) -> Self {
        Self {
            first_beat_ms: self.first_beat_ms.saturating_add(delta_ms),
            ..*self
        }
    }

    /// Where an export starts the grid (ADR-059 §8): the first beat at or after 0 ms and its
    /// position in its bar. That is the anchor (a downbeat) when beat 0 is in the track, else
    /// the first beat after it that is, so beats before the first bar survive the export.
    pub fn export_anchor(&self) -> ExportAnchor {
        let bar = i64::from(self.beats_per_bar.get());
        let mut beat = 0;
        if self.first_beat_ms < 0 {
            beat = self.nearest_beat_number(0).saturating_sub(2).max(0);
            while self.beat_ms(beat) < 0 {
                beat += 1;
            }
        }
        ExportAnchor {
            beat,
            ms: u32::try_from(self.beat_ms(beat)).unwrap_or(u32::MAX),
            // One-based; `beat_one` is beat 0 until V3.
            beat_in_bar: u8::try_from(beat.rem_euclid(bar) + 1).unwrap_or(1),
        }
    }

    /// The first bar start at or after 0 ms, in whole milliseconds: the anchor itself when
    /// beat 0 is in the track. What a constant-tempo export names as its first beat (the
    /// format counts beats back from it, with their place in the bar).
    pub fn first_bar_start_ms(&self) -> u32 {
        if self.first_beat_ms >= 0 {
            return self.first_beat_ms as u32;
        }
        let bar = i64::from(self.beats_per_bar.get());
        let first = self.export_anchor().beat;
        let bar_start = (first + bar - 1) / bar * bar;
        u32::try_from(self.beat_ms(bar_start)).unwrap_or(u32::MAX)
    }

    /// Whether both grids have the same lattice (ADR-059 §7): the same tempo and bar length,
    /// and the anchor of one a bar start of the other, so the same beats and the same bar
    /// phase whichever bar each is anchored at. (An export starts at the first beat from
    /// zero and reads back as the same lattice.) The import compares by this rule at its
    /// input's precision: `rekordbox_import::grid::same_grid`.
    pub fn same_lattice(&self, other: &Self) -> bool {
        let on = |a: &Self, b: &Self| {
            a.nearest_bar_start_ms(i64::from(b.first_beat_ms)) == i64::from(b.first_beat_ms)
        };
        self.bpm == other.bpm
            && self.beats_per_bar == other.beats_per_bar
            && (on(self, other) || on(other, self))
    }

    pub fn bpm(&self) -> Bpm {
        self.bpm
    }

    pub fn beats_per_bar(&self) -> NonZeroU8 {
        self.beats_per_bar
    }

    fn hundredths(&self) -> i128 {
        i128::from(self.bpm.as_hundredths())
    }

    /// Position of beat `n`, rounded to the nearest millisecond. Negative for
    /// beats that fall before the start of the track. Saturates for beat
    /// numbers too far out to be a position at all.
    pub fn beat_ms(&self, n: i64) -> i64 {
        let h = self.hundredths();
        let offset = (2 * i128::from(n) * BEAT_NUMERATOR + h).div_euclid(2 * h);
        let offset = i64::try_from(offset).unwrap_or(if offset < 0 { i64::MIN } else { i64::MAX });
        i64::from(self.first_beat_ms).saturating_add(offset)
    }

    /// The number of the beat nearest to `ms` (halfway rounds up).
    pub fn nearest_beat_number(&self, ms: u64) -> i64 {
        self.nearest_beat_number_at(i64::try_from(ms).unwrap_or(i64::MAX))
    }

    /// [`nearest_beat_number`](Self::nearest_beat_number) for a position that may be before
    /// the start of the track.
    fn nearest_beat_number_at(&self, ms: i64) -> i64 {
        let offset = i128::from(ms) - i128::from(self.first_beat_ms);
        (offset * self.hundredths() + BEAT_NUMERATOR / 2).div_euclid(BEAT_NUMERATOR) as i64
    }

    /// The bar start (a beat that is a multiple of `beats_per_bar` from beat 0) nearest to `ms`,
    /// which may lie before the start of the track.
    pub fn nearest_bar_start_ms(&self, ms: i64) -> i64 {
        let bar = i64::from(self.beats_per_bar.get());
        let below = self.nearest_beat_number_at(ms).div_euclid(bar) * bar;
        [below - bar, below, below + bar]
            .into_iter()
            .map(|beat| self.beat_ms(beat))
            .min_by_key(|at| (at - ms).abs())
            .unwrap_or(ms)
    }

    /// `ms` snapped to the nearest beat. A beat before the start of the track
    /// is not a position, so it snaps to 0.
    pub fn nearest_beat(&self, ms: u64) -> u64 {
        self.beat_ms(self.nearest_beat_number(ms)).max(0) as u64
    }

    /// Snap `from_ms` to the nearest beat, move `beats` beats (negative goes
    /// back), and clamp to `0..=duration_ms`.
    pub fn step(&self, from_ms: u64, beats: i32, duration_ms: u64) -> u64 {
        let target = self
            .nearest_beat_number(from_ms)
            .saturating_add(i64::from(beats));
        (self.beat_ms(target).max(0) as u64).min(duration_ms)
    }

    /// The lines within `0..=duration_ms`, in order, on every `every_beats`-th
    /// beat counted from the anchor (beat 0), before it as well as after it.
    /// Bars and phrases are this one rule with different `every_beats`.
    pub fn lines(&self, duration_ms: u64, every_beats: NonZeroU32) -> Vec<u64> {
        let every = i64::from(every_beats.get());
        // One line outside each end, so rounding at either end cannot lose one.
        let first = self.nearest_beat_number(0).div_euclid(every) - 1;
        let last = self.nearest_beat_number(duration_ms).div_euclid(every) + 1;
        let end = i64::try_from(duration_ms).unwrap_or(i64::MAX);
        (first..=last)
            .map(|line| self.beat_ms(line.saturating_mul(every)))
            .filter(|at| (0..=end).contains(at))
            .map(|at| at as u64)
            .collect()
    }

    /// The bar lines within `0..=duration_ms`: every `beats_per_bar` beats.
    pub fn bars(&self, duration_ms: u64) -> Vec<u64> {
        self.lines(duration_ms, NonZeroU32::from(self.beats_per_bar))
    }

    /// The phrase lines within `0..=duration_ms`: every `bars_per_phrase` bars.
    pub fn phrases(&self, duration_ms: u64, bars_per_phrase: BarsPerPhrase) -> Vec<u64> {
        let beats = NonZeroU32::from(self.beats_per_bar)
            .saturating_mul(NonZeroU32::from(bars_per_phrase.get()));
        self.lines(duration_ms, beats)
    }
}

/// Where an export starts a grid ([`BeatGrid::export_anchor`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportAnchor {
    /// The beat number counted from beat 0 (0 when beat 0 is in the track).
    pub beat: i64,
    /// Its position, whole milliseconds from the start of the track.
    pub ms: u32,
    /// Its position in its bar, counting from 1.
    pub beat_in_bar: u8,
}

/// How many bars make a phrase. Never zero: a phrase of no bars has no lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarsPerPhrase(NonZeroU8);

impl BarsPerPhrase {
    /// Sixteen bars, the usual dance-music phrase. A per-track size comes later.
    pub const DEFAULT: Self = Self(NonZeroU8::new(16).unwrap());

    pub fn new(bars: NonZeroU8) -> Self {
        Self(bars)
    }

    pub fn get(&self) -> NonZeroU8 {
        self.0
    }
}

impl Default for BarsPerPhrase {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The grid as frames of a stream at a sample rate, for whatever sounds along with it (the
/// editor's metronome).
impl BeatGrid {
    /// The frame beat `n` starts on at `rate` frames per second, rounded to the nearest frame
    /// (halfway rounds up). Negative for beats before the start of the track.
    pub fn beat_frame(&self, n: i64, rate: u32) -> i64 {
        let h = self.hundredths();
        let rate = i128::from(rate);
        let numerator =
            i128::from(self.first_beat_ms) * rate * h + i128::from(n) * rate * BEAT_NUMERATOR;
        let denominator = 1000 * h;
        let frame = (2 * numerator + denominator).div_euclid(2 * denominator);
        i64::try_from(frame).unwrap_or(if frame < 0 { i64::MIN } else { i64::MAX })
    }

    /// Whether beat `n` is the first of a bar (beat 0, the anchor, is).
    pub fn is_bar_start(&self, n: i64) -> bool {
        n.rem_euclid(i64::from(self.beats_per_bar.get())) == 0
    }

    /// The beats whose frame lies in `frames` at `rate`, in order, as `(frame, beat number)`.
    /// Nothing for a rate of 0 or an empty range. Does not allocate.
    pub fn beats_in_frames(
        &self,
        rate: u32,
        frames: std::ops::Range<u64>,
    ) -> impl Iterator<Item = (u64, i64)> {
        let grid = *self;
        let (first, end) = if rate == 0 || frames.start >= frames.end {
            (0, 0)
        } else {
            // One beat of margin each side: a frame is rounded, a beat number is not.
            (
                grid.beat_near(rate, frames.start).saturating_sub(1),
                grid.beat_near(rate, frames.end).saturating_add(2),
            )
        };
        let (start, stop) = (i128::from(frames.start), i128::from(frames.end));
        (first..end).filter_map(move |n| {
            let frame = i128::from(grid.beat_frame(n, rate));
            (start..stop).contains(&frame).then_some((frame as u64, n))
        })
    }

    /// The number of the last beat that starts at or before `frame`, give or take one.
    fn beat_near(&self, rate: u32, frame: u64) -> i64 {
        let h = self.hundredths();
        let rate = i128::from(rate);
        let offset = i128::from(frame) * 1000 * h - i128::from(self.first_beat_ms) * rate * h;
        let n = offset.div_euclid(rate * BEAT_NUMERATOR);
        i64::try_from(n).unwrap_or(if n < 0 { i64::MIN } else { i64::MAX })
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 120 BPM in 4/4, the anchor at 100 ms: a beat every 500 ms.
    fn grid_120() -> BeatGrid {
        BeatGrid::new(100, Bpm::from_u32(120).unwrap(), NonZeroU8::new(4).unwrap())
    }

    fn beats(grid: BeatGrid, rate: u32, range: std::ops::Range<u64>) -> Vec<(u64, i64)> {
        grid.beats_in_frames(rate, range).collect()
    }

    #[test]
    fn beats_fall_on_exact_frames_at_each_sample_rate() {
        for rate in [44_100u32, 48_000, 96_000] {
            let ms = |ms: u64| ms * u64::from(rate) / 1000;
            assert_eq!(
                beats(grid_120(), rate, 0..ms(2_200)),
                vec![
                    (ms(100), 0),
                    (ms(600), 1),
                    (ms(1_100), 2),
                    (ms(1_600), 3),
                    (ms(2_100), 4),
                ],
                "rate {rate}"
            );
        }
    }

    #[test]
    fn a_negative_anchor_gives_negative_frames_that_are_never_listed() {
        let g = BeatGrid::new(
            -300,
            Bpm::from_u32(120).unwrap(),
            NonZeroU8::new(4).unwrap(),
        );
        assert_eq!(g.beat_frame(0, 1000), -300);
        assert_eq!(g.beat_frame(1, 1000), 200);
        assert_eq!(
            beats(g, 1000, 0..1_300),
            vec![(200, 1), (700, 2), (1_200, 3)]
        );
        assert_eq!(beats(g, 48_000, 0..9_600), vec![]);
        assert_eq!(beats(g, 48_000, 0..9_601), vec![(9_600, 1)]);
    }

    #[test]
    fn bar_starts_are_every_beats_per_bar_beats_including_before_the_anchor() {
        let g = grid_120();
        let starts: Vec<i64> = (-5..=5).filter(|n| g.is_bar_start(*n)).collect();
        assert_eq!(starts, vec![-4, 0, 4]);
    }

    #[test]
    fn a_range_holds_its_start_and_not_its_end() {
        let at = |range| beats(grid_120(), 1000, range);
        assert_eq!(at(100..101), vec![(100, 0)]);
        assert_eq!(at(101..600), vec![]);
        assert_eq!(at(101..601), vec![(600, 1)]);
        assert_eq!(at(600..600), vec![]);
        assert_eq!(beats(grid_120(), 0, 0..1_000), vec![]);
    }

    #[test]
    fn consecutive_buffers_neither_miss_nor_repeat_a_beat() {
        for rate in [44_100u32, 48_000, 96_000] {
            let end = u64::from(rate) * 10;
            let whole = beats(grid_120(), rate, 0..end);
            for size in [1u64, 7, 480, 1_024, 4_410, 100_000] {
                let mut joined = Vec::new();
                let mut at = 0;
                while at < end {
                    let to = (at + size).min(end);
                    joined.extend(beats(grid_120(), rate, at..to));
                    at = to;
                }
                assert_eq!(joined, whole, "rate {rate}, buffers of {size}");
            }
        }
    }

    #[test]
    fn a_fractional_tempo_rounds_each_beat_to_the_nearest_frame() {
        // 128 BPM: 468.75 ms a beat; 22 500 frames at 48 kHz, 20 671.875 at 44.1 kHz.
        let g = BeatGrid::new(0, Bpm::from_u32(128).unwrap(), NonZeroU8::new(4).unwrap());
        let frames =
            |rate, to| -> Vec<u64> { beats(g, rate, 0..to).into_iter().map(|(f, _)| f).collect() };
        assert_eq!(frames(48_000, 70_000), vec![0, 22_500, 45_000, 67_500]);
        assert_eq!(frames(44_100, 70_000), vec![0, 20_672, 41_344, 62_016]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;

    /// A grid of whole `bpm`, in bars of `per_bar` beats (not zero).
    fn grid(first_beat_ms: i32, bpm: u32, per_bar: u8) -> BeatGrid {
        BeatGrid::new(
            first_beat_ms,
            Bpm::from_u32(bpm).unwrap(),
            NonZeroU8::new(per_bar).unwrap(),
        )
    }

    /// 120 BPM: one beat every 500 ms, easy to reason about.
    fn grid_120() -> BeatGrid {
        grid(100, 120, 4)
    }

    #[test]
    fn beat_ms_saturates_for_beats_out_of_range() {
        let g = grid_120();
        assert_eq!(g.beat_ms(i64::MAX), i64::MAX);
        assert_eq!(g.beat_ms(i64::MIN), i64::MIN + 100);
    }

    #[test]
    fn beat_ms_walks_in_whole_beats_from_the_anchor() {
        let g = grid_120();
        assert_eq!(g.beat_ms(0), 100);
        assert_eq!(g.beat_ms(1), 600);
        assert_eq!(g.beat_ms(8), 4_100);
        assert_eq!(g.beat_ms(-1), -400);
    }

    #[test]
    fn beat_ms_rounds_a_fractional_period_to_the_nearest_ms() {
        // 128 BPM: 468.75 ms per beat.
        let g = grid(0, 128, 4);
        assert_eq!(g.beat_ms(1), 469);
        assert_eq!(g.beat_ms(2), 938);
        assert_eq!(g.beat_ms(4), 1_875);
    }

    #[test]
    fn nearest_beat_snaps_to_the_closer_beat_and_halves_round_up() {
        let g = grid_120();
        assert_eq!(g.nearest_beat(100), 100);
        assert_eq!(g.nearest_beat(340), 100);
        assert_eq!(g.nearest_beat(360), 600);
        assert_eq!(g.nearest_beat(350), 600, "halfway rounds up");
        assert_eq!(g.nearest_beat(90_000), 90_100);
    }

    #[test]
    fn nearest_beat_before_the_anchor_never_goes_negative() {
        let g = grid(1_000, 120, 4);
        assert_eq!(g.nearest_beat(0), 0, "beat -2 is at 0 ms");
        let late = grid(300, 120, 4);
        assert_eq!(late.nearest_beat(0), 0, "beat -1 is at -200 ms: clamped");
        assert_eq!(late.nearest_beat(100), 300);
    }

    #[test]
    fn step_snaps_first_then_steps() {
        let g = grid_120();
        // 1_230 snaps to beat 2 (1_100); +4 beats is beat 6 (3_100).
        assert_eq!(g.step(1_230, 4, 200_000), 3_100);
        assert_eq!(g.step(1_230, -2, 200_000), 100);
        assert_eq!(g.step(1_230, 0, 200_000), 1_100);
    }

    #[test]
    fn step_clamps_to_the_track() {
        let g = grid_120();
        assert_eq!(g.step(1_100, -32, 200_000), 0);
        assert_eq!(g.step(1_100, 32, 5_000), 5_000);
        assert_eq!(g.step(1_100, i32::MAX, 5_000), 5_000);
        assert_eq!(g.step(1_100, i32::MIN, 5_000), 0);
        assert_eq!(g.step(9_000, 0, 5_000), 5_000, "past the end clamps too");
    }

    #[test]
    fn bars_are_every_beats_per_bar_beats_within_the_track() {
        let g = grid_120();
        // 2 000 ms per bar from the anchor at 100.
        assert_eq!(g.bars(7_000), vec![100, 2_100, 4_100, 6_100]);
        assert_eq!(g.bars(6_100), vec![100, 2_100, 4_100, 6_100], "inclusive");
        assert_eq!(g.bars(50), Vec::<u64>::new());
    }

    #[test]
    fn bars_include_the_ones_before_a_late_anchor() {
        let g = grid(2_500, 120, 4);
        assert_eq!(g.bars(5_000), vec![500, 2_500, 4_500]);
    }

    #[test]
    fn a_one_beat_bar_has_a_line_on_every_beat() {
        assert_eq!(grid(0, 120, 1).bars(1_000), vec![0, 500, 1_000]);
    }

    fn every(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).unwrap()
    }

    fn phrase_of(bars: u8) -> BarsPerPhrase {
        BarsPerPhrase::new(NonZeroU8::new(bars).unwrap())
    }

    #[test]
    fn lines_are_every_n_beats_from_the_anchor() {
        let g = grid_120();
        assert_eq!(g.lines(2_700, every(3)), vec![100, 1_600]);
        assert_eq!(g.lines(2_000, every(1)), vec![100, 600, 1_100, 1_600]);
    }

    #[test]
    fn lines_before_a_late_anchor_stay_within_the_track() {
        // Beat -3 is at 1 000 ms - 1 500 ms < 0: dropped. Beat 0 is at 2 500.
        let g = grid(2_500, 120, 4);
        assert_eq!(g.lines(6_000, every(3)), vec![1_000, 2_500, 4_000, 5_500]);
    }

    #[test]
    fn lines_of_a_very_long_track_stay_bounded_and_end_inside_it() {
        // 20 BPM is 3 000 ms a beat; a 65 025-beat phrase is 195 075 000 ms: about 51 of
        // them in 10^10 ms, and the arithmetic must not wrap on the way.
        let g = grid(0, 20, 255);
        let duration = 10_000_000_000;
        let lines = g.lines(duration, every(65_025));
        assert_eq!(lines.len(), 52);
        assert_eq!(lines[0], 0);
        assert!(lines.windows(2).all(|w| w[0] < w[1]));
        assert!(lines.iter().all(|&l| l <= duration));
    }

    #[test]
    fn the_default_phrase_is_sixteen_bars() {
        assert_eq!(BarsPerPhrase::default(), phrase_of(16));
        assert_eq!(BarsPerPhrase::DEFAULT.get().get(), 16);
    }

    #[test]
    fn phrases_are_every_bars_per_phrase_bars() {
        // 120 BPM in 4/4: a bar is 2 000 ms, a 2-bar phrase 4 000 ms.
        let g = grid_120();
        assert_eq!(g.phrases(9_000, phrase_of(2)), vec![100, 4_100, 8_100]);
        assert_eq!(g.phrases(9_000, phrase_of(1)), g.bars(9_000));
    }

    #[test]
    fn phrases_of_the_default_size_in_a_long_track() {
        // 32 000 ms per 16-bar phrase.
        let g = grid_120();
        assert_eq!(
            g.phrases(100_000, BarsPerPhrase::DEFAULT),
            vec![100, 32_100, 64_100, 96_100]
        );
    }

    prop_compose! {
        fn any_grid()(
            first in 0i32..120_000,
            hundredths in 2_000u32..=99_999,
            per_bar in 1u8..=12,
        ) -> BeatGrid {
            BeatGrid::new(
                first,
                Bpm::try_from(hundredths).unwrap(),
                NonZeroU8::new(per_bar).unwrap(),
            )
        }
    }

    #[test]
    fn nudging_moves_the_anchor_and_may_go_negative() {
        let g = grid_120();
        assert_eq!(g.nudged(5).first_beat_ms(), 105);
        assert_eq!(g.nudged(-250).first_beat_ms(), -150);
        assert_eq!(g.nudged(-250).beat_ms(1), 350);
        assert_eq!(
            g.nudged(i32::MIN).nudged(i32::MIN).first_beat_ms(),
            i32::MIN
        );
    }

    #[test]
    fn a_negative_anchor_only_has_lines_inside_the_track() {
        let g = grid(-100, 120, 4);
        assert_eq!(g.bars(4_000), vec![1_900, 3_900]);
        assert_eq!(g.nearest_beat(0), 0, "beat 0 is at -100 ms: clamped");
        assert_eq!(g.nearest_beat(300), 400);
    }

    #[test]
    fn an_export_starts_at_the_anchor_or_the_first_beat_from_zero_with_its_place_in_the_bar() {
        let at = |g: BeatGrid| {
            let a = g.export_anchor();
            (a.beat, a.ms, a.beat_in_bar)
        };
        assert_eq!(at(grid(250, 120, 4)), (0, 250, 1));
        // Beats at -100, 400, 900, ...: the first from zero is beat 1, the bar's second.
        assert_eq!(at(grid(-100, 120, 4)), (1, 400, 2));
        // A beat exactly at 0 stays there; here it is the start of a bar.
        assert_eq!(at(grid(-2_000, 120, 4)), (4, 0, 1));
    }

    #[test]
    fn the_first_bar_start_from_zero_is_the_anchor_or_the_first_downbeat_after_it() {
        assert_eq!(grid(250, 120, 4).first_bar_start_ms(), 250);
        // Bar starts at -100, 1 900, 3 900.
        assert_eq!(grid(-100, 120, 4).first_bar_start_ms(), 1_900);
        assert_eq!(grid(-2_000, 120, 4).first_bar_start_ms(), 0);
    }

    #[test]
    fn same_lattice_ignores_nothing_but_equal_beats() {
        let g = grid_120();
        assert!(g.same_lattice(&grid(100, 120, 4)));
        assert!(!g.same_lattice(&g.nudged(1)));
        assert!(!g.same_lattice(&grid(100, 121, 4)));
        assert!(!g.same_lattice(&grid(100, 120, 3)));
    }

    #[test]
    fn the_same_lattice_anchored_at_another_bar_is_the_same_lattice() {
        let negative = grid(-100, 120, 4);
        // The export writes the first bar start from zero (1 900 ms); the beat before it
        // (1 400 ms) is the same beats but another bar phase.
        assert!(negative.same_lattice(&grid(1_900, 120, 4)));
        assert!(grid(1_900, 120, 4).same_lattice(&negative));
        assert!(!negative.same_lattice(&grid(1_400, 120, 4)));
        assert!(!negative.same_lattice(&grid(1_901, 120, 4)));
    }

    proptest! {
        #[test]
        fn nudging_moves_every_beat_by_the_delta(
            g in any_grid(),
            delta in -50_000i32..50_000,
            n in -1_000i64..1_000,
        ) {
            prop_assert_eq!(g.nudged(delta).beat_ms(n), g.beat_ms(n) + i64::from(delta));
        }

        #[test]
        fn nudging_back_restores_the_grid(g in any_grid(), delta in -50_000i32..50_000) {
            prop_assert!(g.nudged(delta).nudged(-delta).same_lattice(&g));
        }

        #[test]
        fn nearest_beat_is_monotonic(g in any_grid(), a in 0u64..1_000_000, b in 0u64..1_000_000) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(g.nearest_beat(lo) <= g.nearest_beat(hi));
        }

        #[test]
        fn beat_numbers_round_trip_through_beat_ms(g in any_grid(), n in 0i64..5_000) {
            let at = g.beat_ms(n);
            prop_assume!(at >= 0);
            prop_assert_eq!(g.nearest_beat_number(at as u64), n);
        }

        #[test]
        fn snapping_is_idempotent(g in any_grid(), ms in 0u64..1_000_000) {
            let once = g.nearest_beat(ms);
            prop_assert_eq!(g.nearest_beat(once), once);
        }

        #[test]
        fn step_never_leaves_the_track(
            g in any_grid(),
            from in 0u64..1_000_000,
            beats in any::<i32>(),
            duration in 0u64..1_000_000,
        ) {
            prop_assert!(g.step(from, beats, duration) <= duration);
        }

        #[test]
        fn step_forward_is_monotonic_in_beats(
            g in any_grid(),
            from in 0u64..1_000_000,
            a in -64i32..64,
            b in -64i32..64,
            duration in 0u64..2_000_000,
        ) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(g.step(from, lo, duration) <= g.step(from, hi, duration));
        }

        #[test]
        fn step_is_monotonic_in_the_start(
            g in any_grid(),
            a in 0u64..1_000_000,
            b in 0u64..1_000_000,
            beats in -64i32..64,
            duration in 0u64..2_000_000,
        ) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(g.step(lo, beats, duration) <= g.step(hi, beats, duration));
        }

        #[test]
        fn lines_are_sorted_and_inside_the_track(
            g in any_grid(),
            n in 1u32..=64,
            duration in 0u64..600_000,
        ) {
            let lines = g.lines(duration, every(n));
            prop_assert!(lines.windows(2).all(|w| w[0] < w[1]));
            prop_assert!(lines.iter().all(|&l| l <= duration));
        }

        #[test]
        fn every_line_is_on_a_beat_n_beats_apart(
            g in any_grid(),
            n in 1u32..=64,
            duration in 0u64..600_000,
        ) {
            let lines = g.lines(duration, every(n));
            let numbers: Vec<i64> = lines.iter().map(|&l| g.nearest_beat_number(l)).collect();
            prop_assert!(numbers.iter().all(|k| k.rem_euclid(i64::from(n)) == 0));
            prop_assert!(numbers.windows(2).all(|w| w[1] - w[0] == i64::from(n)));
        }

        #[test]
        fn phrase_lines_are_bar_lines_are_beat_lines(
            g in any_grid(),
            bars in 1u8..=32,
            duration in 0u64..600_000,
        ) {
            let beats = g.lines(duration, every(1));
            let bar_lines = g.bars(duration);
            let phrases = g.phrases(duration, phrase_of(bars));
            prop_assert!(phrases.iter().all(|p| bar_lines.binary_search(p).is_ok()));
            prop_assert!(bar_lines.iter().all(|b| beats.binary_search(b).is_ok()));
        }

        #[test]
        fn no_line_is_missing_at_either_end(
            g in any_grid(),
            n in 1u32..=64,
            duration in 0u64..600_000,
        ) {
            let step = i64::from(n);
            let end = i64::try_from(duration).unwrap();
            let lines = g.lines(duration, every(n));
            match (lines.first(), lines.last()) {
                (Some(&first), Some(&last)) => {
                    let before = g.nearest_beat_number(first) - step;
                    let after = g.nearest_beat_number(last) + step;
                    prop_assert!(g.beat_ms(before) < 0, "a line before the first is inside");
                    prop_assert!(g.beat_ms(after) > end, "a line after the last is inside");
                }
                _ => {
                    // No line at all: no multiple of n near beat 0 is inside the track.
                    let near_zero = g.nearest_beat_number(0).div_euclid(step);
                    for k in near_zero - 2..=near_zero + 2 {
                        prop_assert!(!(0..=end).contains(&g.beat_ms(k * step)));
                    }
                }
            }
        }
    }
}

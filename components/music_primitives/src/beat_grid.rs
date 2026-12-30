use std::num::{NonZeroU32, NonZeroU8};

use crate::{Bpm, NanoBpm, Phrasing};

/// Nanoseconds in a millisecond.
const NS_PER_MS: i64 = 1_000_000;
/// Nano-beats per beat-minute: one beat lasts `NANO_PER_MINUTE / nano_bpm` nanoseconds (60 s per
/// minute in ns, times 10^9 because [`NanoBpm`] counts billionths).
const NANO_PER_MINUTE: i128 = 60_000_000_000_000_000_000;
/// The beat numbers a position is computed for: past this a beat is further than any i64 of
/// milliseconds (the slowest beat is 60 ms, so 2·10^17 beats is 1.2·10^19 ms), so the position
/// saturates, as documented, and no product below can overflow an `i128`.
const MAX_BEAT_NUMBER: i64 = 200_000_000_000_000_000;
/// The highest sample rate [`BeatGrid::beats_in_frames`] looks for beats at: a beat search
/// above 1 MHz is not a sample rate (and would overflow its exact arithmetic), so it finds none.
const MAX_RATE: u32 = 1_000_000;

/// How far, in ns, a lattice may be from a beat rekordbox lists (ADR-069 §4): half a ms (its
/// whole-ms rounding) and 0.25 ms more (its PQTZ is not a clean rounding of one lattice: measured
/// worst 0.728 ms). So every beat is within 0.75 ms of rekordbox's, never more than 1 ms. The one
/// rule of the exact fit, of [`BeatGrid::reproduces`] and so of what two copies agree on.
pub const BEAT_TOLERANCE_NS: i64 = 750_000;
/// What two copies of one track may differ by and still be the same grid: each lattice is within
/// [`BEAT_TOLERANCE_NS`] of its own copy's beats, and the copies may be shifted up to 2 ms
/// against each other (measured on a real stick: the next-smallest real shifts are 10 ms or
/// more), so `BEAT_TOLERANCE_NS + 2 ms` = 2.75 ms.
pub const COPY_TOLERANCE_NS: i64 = BEAT_TOLERANCE_NS + 2 * NS_PER_MS;

/// `round_half_up(x · mul / div)` for `div > 0`, exactly, without the product `x · mul` (so no
/// overflow where `x / div` and `div · mul` fit an `i128`).
fn round_div(x: i128, mul: i128, div: i128) -> i128 {
    let (whole, rest) = (x.div_euclid(div), x.rem_euclid(div));
    whole * mul + (2 * rest * mul + div).div_euclid(2 * div)
}

/// A constant-tempo beat grid: one anchor (`first_beat_ns`, a downbeat) and one
/// tempo for the whole track (ADR-069).
///
/// This is deliberately all there is today: a track's grid is one anchor and
/// one tempo, so a track whose tempo drifts, or whose grid is anchored away from
/// its start, is only as accurate as that single anchor. Variable-tempo grids
/// would be a different type, not a flag on this one.
///
/// The anchor is held in nanoseconds and the tempo in billionths of a BPM, so a grid can
/// name rekordbox's real period and sub-millisecond anchor even over a mix of tens of thousands
/// of beats; a legacy grid (whole ms, hundredths of a BPM) converts exactly (`ms × 10^6`,
/// hundredths `× 10^7`). Every position
/// that is shown, snapped to or stored as a time is whole milliseconds from the start of the
/// track, rounded half up from the exact lattice by the one arithmetic path here. Beat numbers
/// are signed: beat 0 is the anchor, negative beats lie before it.
///
/// The snap rule lives here, so every client (CLI, TUI, console, a hardware
/// remote) snaps the same way and only passes "snap or not".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeatGrid {
    first_beat_ns: i64,
    nano_bpm: NanoBpm,
    beats_per_bar: NonZeroU8,
    /// The lattice index of a bar's beat 1; bars and phrases are counted from it.
    beat_one: i32,
}

impl BeatGrid {
    /// A grid anchored at `first_beat_ms` (beat 0; may be negative, ADR-059), with beat 1 on
    /// beat 0, at a tempo in hundredths. A bar of zero beats has no lines, so it cannot be built.
    pub fn new(first_beat_ms: i32, bpm: Bpm, beats_per_bar: NonZeroU8) -> Self {
        Self::from_fine(
            i64::from(first_beat_ms) * NS_PER_MS,
            NanoBpm::from(bpm),
            beats_per_bar,
        )
    }

    /// A grid anchored at `first_beat_ns` nanoseconds (beat 0; may be negative) at a tempo in
    /// billionths of a BPM, with beat 1 on beat 0.
    pub fn from_fine(first_beat_ns: i64, nano_bpm: NanoBpm, beats_per_bar: NonZeroU8) -> Self {
        Self {
            first_beat_ns,
            nano_bpm,
            beats_per_bar,
            beat_one: 0,
        }
    }

    /// The anchor in whole milliseconds, rounded half up (the legacy wire field).
    pub fn first_beat_ms(&self) -> i32 {
        let ms = self.beat_ms(0);
        i32::try_from(ms).unwrap_or(if ms < 0 { i32::MIN } else { i32::MAX })
    }

    /// The anchor in nanoseconds (exact).
    pub fn first_beat_ns(&self) -> i64 {
        self.first_beat_ns
    }

    /// The tempo in billionths of a BPM (exact).
    pub fn nano_bpm(&self) -> NanoBpm {
        self.nano_bpm
    }

    /// Whether every one of `times` (ms) is a beat of this lattice within `tolerance_ns`
    /// (inclusive): the beat nearest to it is at most that far from it. The caller names the
    /// distance: [`BEAT_TOLERANCE_NS`] for one copy's own beats, [`COPY_TOLERANCE_NS`] for
    /// what two copies may differ by. Exact, in integers.
    pub fn reproduces_within(&self, times: &[i64], tolerance_ns: i64) -> bool {
        let reach = i128::from(tolerance_ns) * self.nano();
        times.iter().all(|&t| {
            let n = self.nearest_beat_number_at(t);
            // |anchor + n·period − t| ≤ tolerance, times the nBPM.
            n.unsigned_abs() <= MAX_BEAT_NUMBER.unsigned_abs()
                && (self.position_scaled(n) - i128::from(t) * i128::from(NS_PER_MS) * self.nano())
                    .abs()
                    <= reach
        })
    }

    /// Whether this lattice is exactly a legacy grid: a whole-ms anchor and a tempo in whole
    /// hundredths of a BPM. What an edit of a legacy grid stays, and what a legacy line holds.
    pub fn legacy_units(&self) -> bool {
        self.first_beat_ns.rem_euclid(NS_PER_MS) == 0 && self.nano_bpm.is_hundredths()
    }

    /// The same lattice at another tempo (the anchor and beat 1 stay).
    pub fn with_nano_bpm(&self, nano_bpm: NanoBpm) -> Self {
        Self { nano_bpm, ..*self }
    }

    /// The same lattice with the anchor at `first_beat_ns`.
    pub fn with_first_beat_ns(&self, first_beat_ns: i64) -> Self {
        Self {
            first_beat_ns,
            ..*self
        }
    }

    /// The lattice index of beat 1 of a bar (ADR-059 §1).
    pub fn beat_one(&self) -> i32 {
        self.beat_one
    }

    /// The same lattice with beat 1 on lattice index `beat_one`.
    pub fn with_beat_one(&self, beat_one: i32) -> Self {
        Self { beat_one, ..*self }
    }

    /// Bar start here (ADR-059 §4): beat 1 moves to the index congruent to `k` (mod the bar)
    /// nearest to where it is, at most half a bar away (a tie moves forward). No beat moves.
    pub fn with_bar_start_at(&self, k: i64) -> Self {
        let bar = i64::from(self.beats_per_bar.get());
        let mut shift = (k - i64::from(self.beat_one)).rem_euclid(bar);
        if shift * 2 > bar {
            shift -= bar;
        }
        self.with_beat_one(clamp_index(i64::from(self.beat_one) + shift))
    }

    /// The first beat of the bar that holds lattice index `k`, counted from beat 1: where a
    /// phrase start placed in that bar sits (#305).
    // newtype: lattice indices, as beat_ms() takes them
    pub fn bar_of(&self, k: i64) -> i64 {
        let bar = i64::from(self.beats_per_bar.get());
        let one = i64::from(self.beat_one);
        one + (k - one).div_euclid(bar) * bar
    }

    /// Phrase start here (ADR-059 §4): beat 1 is lattice index `k`. No beat moves.
    pub fn with_phrase_start_at(&self, k: i64) -> Self {
        self.with_beat_one(clamp_index(k))
    }

    /// The time of beat 1, in milliseconds (signed).
    pub fn beat_one_ms(&self) -> i64 {
        self.beat_ms(i64::from(self.beat_one))
    }

    /// The same lattice shifted `delta_ms` later (earlier when negative):
    /// every beat moves by exactly `delta_ms` (the anchor moves by exactly `10^6 × delta_ms` ns,
    /// so each rounded `beat_ms` shifts by the whole `delta_ms`). Saturates at the i32 ms range.
    pub fn nudged(&self, delta_ms: i32) -> Self {
        const LIMIT: i64 = (i32::MAX as i64) * NS_PER_MS;
        let moved = self
            .first_beat_ns
            .saturating_add(i64::from(delta_ms) * NS_PER_MS);
        Self {
            first_beat_ns: moved.clamp(-LIMIT - NS_PER_MS, LIMIT),
            ..*self
        }
    }

    /// Where a cue at `ms` in this grid's terms (its claimant's, ADR-059 §3) shows on the
    /// `shown` grid: on the same beat index `k` (the nearest one of this grid), at the same
    /// offset `o` from it, so `shown.beat_ms(k) + o`. Exact when `shown` is this lattice.
    ///
    /// - Beats are matched by lattice index, not by time or bar phase: a `shown` grid made from
    ///   this one by a nudge or by moving beat 1 keeps the index base, so `k` is the same
    ///   musical beat. A grid whose anchor was re-based (the same lattice, anchor `n` beats
    ///   later) moves every cue by `n` whole beats.
    /// - Clamped at 0 ms (a cue cannot lie before the track), not at the end of the track;
    ///   cues may collapse onto 0. A loop's start is clamped like any cue; its length is the
    ///   caller's and is kept.
    pub fn resolve_cue_ms(&self, shown: &Self, ms: u32) -> u32 {
        let k = self.nearest_beat_number(u64::from(ms));
        let offset = i64::from(ms) - self.beat_ms(k);
        let at = shown.beat_ms(k).saturating_add(offset);
        u32::try_from(at.max(0)).unwrap_or(u32::MAX)
    }

    /// The number of the beat nearest to `ms` among the beats that are in the track
    /// ([`first_beat_in_track`](Self::first_beat_in_track) on): where a cue set at `ms` is
    /// placed, so its beat is never before the track.
    pub fn nearest_beat_on_track(&self, ms: u64) -> i64 {
        self.nearest_beat_number(ms).max(self.first_beat_in_track())
    }

    /// The number of the first beat of the lattice that is in the track, whichever side of beat
    /// 0 it is (negative when beats precede the anchor inside the track). The one rule of what
    /// is in the track (ADR-059 §1): a beat at or after 0 ms, or less than [`BEAT_TOLERANCE_NS`]
    /// before it, which is the track's first beat within rekordbox's own rounding (Gloria's
    /// bar 1 at -0.54 ms, #250). Such a beat shows at 0 ms.
    pub fn first_beat_in_track(&self) -> i64 {
        let reach = -i128::from(BEAT_TOLERANCE_NS) * self.nano();
        let mut beat = self.nearest_beat_number_at(0).saturating_sub(2);
        while beat.unsigned_abs() <= MAX_BEAT_NUMBER.unsigned_abs()
            && self.position_scaled(beat) < reach
        {
            beat += 1;
        }
        beat
    }

    /// The first beat a format can list (whole ms from 0): the first beat in the track, or the
    /// one after it when that one is a fraction of a ms before 0. Rekordbox's own PQTZ starts
    /// there (Gloria: 461 ms, not the beat at -0.54 ms), so an export that starts there reads
    /// back as the grid it came from.
    pub fn first_listed_beat(&self) -> i64 {
        let first = self.first_beat_in_track();
        if self.beat_ms(first) < 0 {
            first + 1
        } else {
            first
        }
    }

    /// The place of beat `n` in its bar, from 1, counted from beat 1: what a `Battito` says.
    pub fn place_in_bar(&self, n: i64) -> u8 {
        let bar = i64::from(self.beats_per_bar.get());
        // (a place is at most the bar length, a u8)
        ((n - i64::from(self.beat_one)).rem_euclid(bar) + 1) as u8
    }

    /// The first bar start (counted from beat 1) from the first listed beat on, in whole
    /// milliseconds, as the lattice itself has it: the first downbeat a format lists (an export
    /// lists the beats themselves: [`listed_beats`](Self::listed_beats), ADR-059 §8).
    pub fn first_bar_start_ms(&self) -> u32 {
        let bar = i64::from(self.beats_per_bar.get());
        let first = self.first_listed_beat();
        let bar_start = first + (i64::from(self.beat_one) - first).rem_euclid(bar);
        u32::try_from(self.beat_ms(bar_start).max(0)).unwrap_or(u32::MAX)
    }

    /// The beats a format lists, as rekordbox's PQTZ does (ADR-059 §8): from the
    /// [first listed beat](Self::first_listed_beat) to the last one before `duration_ms`, each
    /// at its own whole ms of the lattice, with its [place in the bar](Self::place_in_bar).
    /// A beat that rounds below 0 ms is not listed (Gloria's at -0.54 ms: the list starts at
    /// 461 ms on beat 2, #308); one less than half a ms before 0 rounds to 0 and is listed there,
    /// on its own place, as rekordbox lists it. Each beat is the lattice's own rounding, never a
    /// beat counted from another one, so a format that reads the list back finds this lattice.
    /// What an XML names (`Inizio`, `Battito`) is the first of them.
    pub fn listed_beats(&self, duration_ms: u32) -> impl Iterator<Item = (u8, u32)> + '_ {
        (self.first_listed_beat()..)
            .map(|n| (n, self.beat_ms(n)))
            .take_while(move |&(_, ms)| ms < i64::from(duration_ms))
            // (0 <= ms < duration_ms: the first listed beat is at or after 0 ms)
            .map(|(n, ms)| (self.place_in_bar(n), ms as u32))
    }

    /// Whether both grids have the same lattice (ADR-059 §7): the same tempo and bar length,
    /// and beat 1 at the same time, so the same beats, the same bars and the same phrase
    /// phase. A grid anchored a bar later with the same beat-1 time is the same; one whose
    /// beat 1 is a bar away is not (it counts its phrases from elsewhere). An export names only
    /// the first bar start, so what a read-back can carry is the bar phase:
    /// [`same_bar_phase`](Self::same_bar_phase).
    ///
    /// Compared in fine units, exactly: the same nBPM, and beat 1 at the same instant to the
    /// nanosecond-and-below (the rational `anchor + beat_one · period`), not at the same
    /// rounded millisecond. A legacy grid converts exactly before it is compared.
    pub fn same_lattice(&self, other: &Self) -> bool {
        self.nano_bpm == other.nano_bpm
            && self.beats_per_bar == other.beats_per_bar
            && self.beat_one_scaled() == other.beat_one_scaled()
    }

    /// The time of beat 1 times the nBPM, in exact integer units: comparable between grids of
    /// the same tempo, with no rounding.
    fn beat_one_scaled(&self) -> i128 {
        i128::from(self.first_beat_ns) * self.nano() + i128::from(self.beat_one) * NANO_PER_MINUTE
    }

    /// Whether both grids have the same beats and bars (ADR-059 §7), whichever bar each counts
    /// as its beat 1: the beat 1 of one is a bar start of the other. An export names the first
    /// bar start from zero (ADR-059 §8) and reads back with this relation. The import compares
    /// by it at its input's precision: `rekordbox_import::grid::same_grid`.
    pub fn same_bar_phase(&self, other: &Self) -> bool {
        self.nano_bpm == other.nano_bpm
            && self.beats_per_bar == other.beats_per_bar
            && (self.bar_phase_offset_ms(other) == 0 || other.bar_phase_offset_ms(self) == 0)
    }

    /// Whether both grids have the same bars within `tolerance_ns`: the same bar length, and
    /// the beat 1 of one is a bar start of the other, to within that (the offset of
    /// [`bar_phase_offset_ms`](Self::bar_phase_offset_ms) is whole ms). What two copies of a
    /// track agree on when each may be a ms from the other (`COPY_TOLERANCE_NS`).
    pub fn same_bars_within(&self, other: &Self, tolerance_ns: i64) -> bool {
        let near = |offset_ms: i64| {
            i128::from(offset_ms).abs() * i128::from(NS_PER_MS) <= i128::from(tolerance_ns)
        };
        self.beats_per_bar == other.beats_per_bar
            && (near(self.bar_phase_offset_ms(other)) || near(other.bar_phase_offset_ms(self)))
    }

    /// How far, in ms, the bar start of this grid nearest to `other`'s beat 1 is from it: 0
    /// when `other`'s beat 1 is a bar start of this grid. The one home of the bar-phase rule
    /// (the import applies it at its input's precision to this offset).
    pub fn bar_phase_offset_ms(&self, other: &Self) -> i64 {
        let one = other.beat_one_ms();
        self.nearest_bar_start_ms(one) - one
    }

    /// How many beats of this lattice lie from its beat 0 to the beat nearest `other`'s beat 0:
    /// how far every lattice index moves when `other` replaces this grid (ADR-059 §3, index
    /// alignment). A cue on beat `k` shows at `beat_ms(k)` here and at about
    /// `beat_ms(k + shift)` on `other`. 0 when `other` keeps the index base (a nudge, a moved
    /// beat 1); a multiple of the bar for a grid that is the same bars anchored at another bar
    /// ([`same_bar_phase`](Self::same_bar_phase) does not see it). Exact, in integers.
    pub fn beat_base_shift(&self, other: &Self) -> i64 {
        let offset_ns = i128::from(other.first_beat_ns) - i128::from(self.first_beat_ns);
        let n = round_div(offset_ns, self.nano(), NANO_PER_MINUTE);
        i64::try_from(n).unwrap_or(if n < 0 { i64::MIN } else { i64::MAX })
    }

    /// The tempo in hundredths, rounded from the exact one (what the library shows).
    pub fn bpm(&self) -> Bpm {
        self.nano_bpm.to_bpm()
    }

    pub fn beats_per_bar(&self) -> NonZeroU8 {
        self.beats_per_bar
    }

    fn nano(&self) -> i128 {
        i128::from(self.nano_bpm.get())
    }

    /// The anchor times the nBPM plus `n` beat-minutes: the position of beat `n` in ns times
    /// the nBPM, exactly. `n` is within [`MAX_BEAT_NUMBER`] (≤ 2·10^17 × 6·10^19 ≈ 1.2·10^37).
    fn position_scaled(&self, n: i64) -> i128 {
        i128::from(self.first_beat_ns) * self.nano() + i128::from(n) * NANO_PER_MINUTE
    }

    /// Position of beat `n`, rounded half up to the nearest millisecond from the exact lattice
    /// `first_beat_ns + n · 60e18 / nBPM`. Negative for beats that fall before the start of the
    /// track. Saturates for beat numbers too far out to be a position at all (past
    /// 2·10^17 a beat is further than any i64 of ms, so the saturation is the true answer).
    pub fn beat_ms(&self, n: i64) -> i64 {
        if n.unsigned_abs() > MAX_BEAT_NUMBER.unsigned_abs() {
            return if n < 0 { i64::MIN } else { i64::MAX };
        }
        let ms = round_div(
            self.position_scaled(n),
            1,
            i128::from(NS_PER_MS) * self.nano(),
        );
        i64::try_from(ms).unwrap_or(if ms < 0 { i64::MIN } else { i64::MAX })
    }

    /// The number of the beat nearest to `ms` (halfway rounds up).
    pub fn nearest_beat_number(&self, ms: u64) -> i64 {
        self.nearest_beat_number_at(i64::try_from(ms).unwrap_or(i64::MAX))
    }

    /// [`nearest_beat_number`](Self::nearest_beat_number) for a position that may be before
    /// the start of the track.
    pub fn nearest_beat_number_at(&self, ms: i64) -> i64 {
        let offset_ns = i128::from(ms) * i128::from(NS_PER_MS) - i128::from(self.first_beat_ns);
        let n = round_div(offset_ns, self.nano(), NANO_PER_MINUTE);
        i64::try_from(n).unwrap_or(if n < 0 { i64::MIN } else { i64::MAX })
    }

    /// The bar start (a beat that is a multiple of `beats_per_bar` from beat 1) nearest to
    /// `ms`, which may lie before the start of the track.
    pub fn nearest_bar_start_ms(&self, ms: i64) -> i64 {
        let bar = i64::from(self.beats_per_bar.get());
        let one = i64::from(self.beat_one);
        let below = (self.nearest_beat_number_at(ms) - one).div_euclid(bar) * bar + one;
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
    /// beat counted from beat 1, before it as well as after it.
    /// Bars and phrases are this one rule with different `every_beats`.
    pub fn lines(&self, duration_ms: u64, every_beats: NonZeroU32) -> Vec<u64> {
        let every = i64::from(every_beats.get());
        let one = i64::from(self.beat_one);
        // The lines from the first beat in the track (one rule of what is in it), a beat a
        // fraction of a ms before 0 drawn at 0; one line past the end, so rounding cannot lose it.
        let in_track = self.first_beat_in_track();
        let first = (in_track - one).div_euclid(every) - 1;
        let last = (self.nearest_beat_number(duration_ms) - one).div_euclid(every) + 1;
        let end = i64::try_from(duration_ms).unwrap_or(i64::MAX);
        (first..=last)
            .map(|line| line.saturating_mul(every).saturating_add(one))
            .filter(|&n| n >= in_track)
            .map(|n| self.beat_ms(n).max(0))
            .filter(|&at| at <= end)
            .map(|at| at as u64)
            .collect()
    }

    /// The bar lines within `0..=duration_ms`: every `beats_per_bar` beats.
    pub fn bars(&self, duration_ms: u64) -> Vec<u64> {
        self.lines(duration_ms, NonZeroU32::from(self.beats_per_bar))
    }

    /// Where beat `k` shows, in ms: a beat in the track ([`first_beat_in_track`] on) at its time,
    /// a fraction of a ms before 0 at 0 (as Gloria's bar 1, and its guide); a beat before the
    /// track at its signed time, never clamped. The one mapping of the guides and the starts
    /// (#305).
    ///
    /// [`first_beat_in_track`]: Self::first_beat_in_track
    // newtype: ms and a lattice index, as beat_ms() gives and takes them
    pub fn position_ms(&self, k: i64) -> i64 {
        let at = self.beat_ms(k);
        if k >= self.first_beat_in_track() {
            at.max(0)
        } else {
            at
        }
    }

    /// The phrase guides within `0..=duration_ms` (#305, `phrasing`'s docs): every
    /// `phrasing.size` bars from bar 1 up to the first of the user's starts, then one at each
    /// start and every `phrasing.size` bars from it up to the next. Without starts, every
    /// `phrasing.size` bars from bar 1, as always.
    pub fn phrases(&self, duration_ms: u64, phrasing: &Phrasing) -> Vec<u64> {
        // Every guide is in the track, so its position is not negative.
        self.phrase_beats(duration_ms, phrasing)
            .into_iter()
            .map(|n| u64::try_from(self.position_ms(n)).unwrap_or(0))
            .collect()
    }

    /// The lattice indices of [`phrases`](Self::phrases), in order.
    // newtype: ms and lattice indices, as lines() takes and beat_ms() reads them
    pub(crate) fn phrase_beats(&self, duration_ms: u64, phrasing: &Phrasing) -> Vec<i64> {
        let every = i64::from(self.beats_per_bar.get()) * i64::from(phrasing.size.get().get());
        let in_track = self.first_beat_in_track();
        let end = i64::try_from(duration_ms).unwrap_or(i64::MAX);
        // Before the first start, guides every phrase from bar 1 (from the start of the track);
        // then one at each start and every phrase from it, up to the next start.
        let starts: Vec<i64> = phrasing.starts.iter().map(i64::from).collect();
        let origins = std::iter::once((i64::from(self.beat_one), in_track))
            .chain(starts.iter().map(|&s| (s, s)));
        let untils = starts.iter().map(|&s| Some(s)).chain(std::iter::once(None));
        let mut beats = Vec::new();
        for ((origin, from), until) in origins.zip(untils) {
            let low = from.max(in_track);
            // The first line of the segment at or after `low`.
            let mut n = origin.saturating_add(
                (low.saturating_sub(origin))
                    .saturating_add(every - 1)
                    .div_euclid(every)
                    .saturating_mul(every),
            );
            while until.is_none_or(|u| n < u) && self.beat_ms(n) <= end {
                beats.push(n);
                let next = n.saturating_add(every);
                if next == n {
                    break;
                }
                n = next;
            }
        }
        beats
    }
}

fn clamp_index(k: i64) -> i32 {
    i32::try_from(k).unwrap_or(if k < 0 { i32::MIN } else { i32::MAX })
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
    /// (halfway rounds up). Negative for beats before the start of the track. A beat number
    /// past 2·10^17 is not a position (that is over 10^8 years of beats): it saturates, like
    /// [`beat_ms`](Self::beat_ms). Exact for every other beat number and every `u32` rate.
    pub fn beat_frame(&self, n: i64, rate: u32) -> i64 {
        if n.unsigned_abs() > MAX_BEAT_NUMBER.unsigned_abs() {
            return if n < 0 { i64::MIN } else { i64::MAX };
        }
        // Seconds are ns / 10^9, so the frame is scaled · rate / (10^9 · nBPM).
        let frame = round_div(
            self.position_scaled(n),
            i128::from(rate),
            1_000_000_000 * self.nano(),
        );
        i64::try_from(frame).unwrap_or(if frame < 0 { i64::MIN } else { i64::MAX })
    }

    /// Whether beat `n` is the first of a bar (beat 1 is, and every bar from it).
    pub fn is_bar_start(&self, n: i64) -> bool {
        (n - i64::from(self.beat_one)).rem_euclid(i64::from(self.beats_per_bar.get())) == 0
    }

    /// The beats whose frame lies in `frames` at `rate`, in order, as `(frame, beat number)`.
    /// Nothing for a rate of 0 or above 1 MHz (not a sample rate), or an empty range. Does not
    /// allocate.
    pub fn beats_in_frames(
        &self,
        rate: u32,
        frames: std::ops::Range<u64>,
    ) -> impl Iterator<Item = (u64, i64)> {
        let grid = *self;
        let (first, end) = if rate == 0 || rate > MAX_RATE || frames.start >= frames.end {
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
        let rate = i128::from(rate);
        // floor((frame·10^9 − anchor·rate) · nBPM / (rate · 60e18)), without the product that
        // would overflow: split off the whole multiples of the divisor first (rate ≤ 1 MHz).
        let offset = i128::from(frame) * 1_000_000_000 - i128::from(self.first_beat_ns) * rate;
        let divisor = rate * NANO_PER_MINUTE;
        let (whole, rest) = (offset.div_euclid(divisor), offset.rem_euclid(divisor));
        let n = whole * self.nano() + (rest * self.nano()).div_euclid(divisor);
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

    /// A cue is placed on a beat inside the track: the nearest beat that is not before 0 ms.
    #[test]
    fn the_nearest_beat_on_the_track_is_never_before_the_start() {
        // Beat 0 at 300 ms: 0 ms is nearest to beat -1 (-200 ms), which is not on the track.
        assert_eq!(grid(300, 120, 4).nearest_beat_on_track(0), 0);
        // Beat 0 before the track (-300 ms): the first beat on it is beat 1, at 200 ms.
        assert_eq!(grid(-300, 120, 4).nearest_beat_on_track(0), 1);
        // Elsewhere it is the nearest beat: 3 240 ms is nearest to beat 6 (3 100 ms).
        assert_eq!(grid_120().nearest_beat_on_track(3_240), 6);
        assert_eq!(
            grid_120().nearest_beat_on_track(3_240),
            grid_120().nearest_beat_number(3_240)
        );
    }

    #[test]
    fn beat_ms_saturates_for_beats_out_of_range() {
        let g = grid_120();
        assert_eq!(g.beat_ms(i64::MAX), i64::MAX);
        assert_eq!(g.beat_ms(i64::MIN), i64::MIN);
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

    /// #305: a beat in the track shows where its guide does (within the tolerance before 0 ms,
    /// at 0, as Gloria's bar 1); one before the track is signed, never clamped.
    #[test]
    fn a_position_is_the_guides_in_the_track_and_signed_before_it() {
        let gloria = BeatGrid::from_fine(
            -540_000,
            NanoBpm::from(Bpm::from_u32(130).unwrap()),
            NonZeroU8::new(4).unwrap(),
        );
        assert_eq!(gloria.first_beat_in_track(), 0);
        assert_eq!(gloria.position_ms(0), 0);
        assert_eq!(gloria.position_ms(-1), -462);
        assert_eq!(gloria.position_ms(1), 461);
        // A start before the track keeps its signed time: beat -1 of a grid from 100 ms.
        assert_eq!(grid_120().position_ms(-1), -400);
        assert_eq!(grid_120().first_beat_in_track(), 0);
    }

    /// #305: a start is placed on the first beat of the bar that holds the cursor.
    #[test]
    fn the_bar_of_a_beat_starts_on_its_first_beat_counted_from_beat_one() {
        let g = grid_120();
        assert_eq!(
            (g.bar_of(0), g.bar_of(3), g.bar_of(4), g.bar_of(-1)),
            (0, 0, 4, -4)
        );
        let late = g.with_beat_one(2);
        assert_eq!(
            (
                late.bar_of(1),
                late.bar_of(2),
                late.bar_of(5),
                late.bar_of(6)
            ),
            (-2, 2, 2, 6)
        );
    }

    #[test]
    fn a_one_beat_bar_has_a_line_on_every_beat() {
        assert_eq!(grid(0, 120, 1).bars(1_000), vec![0, 500, 1_000]);
    }

    fn every(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).unwrap()
    }

    fn phrase_of(bars: u8) -> Phrasing {
        Phrasing {
            size: BarsPerPhrase::new(NonZeroU8::new(bars).unwrap()),
            ..Phrasing::default()
        }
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

    /// #250, Gloria: rekordbox's first beat at 461 ms on its bar's beat 2 at 130 BPM puts bar 1
    /// at -0.54 ms, which rounds to -1. A line less than [`BEAT_TOLERANCE_NS`] before the track
    /// is the track's first line, at 0; one further before is not in the track.
    #[test]
    fn a_line_within_the_beat_tolerance_before_the_track_is_at_zero() {
        let gloria = grid(461, 130, 4).with_beat_one(-1);
        assert_eq!(gloria.beat_one_ms(), -1);
        let phrases = gloria.phrases(60_000, &Phrasing::default());
        assert_eq!(phrases, vec![0, 29_538, 59_076]);
        assert_eq!(gloria.bars(2_000), vec![0, 1_846]);
        assert_eq!(gloria.lines(500, every(1)), vec![0, 461]);
        // 0.8 ms before the track (beyond the tolerance) is before it.
        let early = BeatGrid::from_fine(
            499_200_000,
            NanoBpm::from(Bpm::from_u32(120).unwrap()),
            NonZeroU8::new(4).unwrap(),
        );
        assert_eq!(early.lines(1_000, every(1)), vec![499, 999]);
    }

    /// One rule says what is in the track (#250): Gloria's beat 1 at -0.54 ms is, so a cue set at
    /// 0 ms is placed on it and shows at 0, as its line does. A format lists whole ms from 0, so
    /// what an export names starts at the first beat it can list (461 ms, as rekordbox's own
    /// PQTZ does), and its first bar start is the next one, never a wrapped -1.
    #[test]
    fn a_beat_within_the_tolerance_before_the_track_is_in_it_for_cues_and_lines() {
        let gloria = grid(461, 130, 4).with_beat_one(-1);
        assert_eq!(gloria.nearest_beat_on_track(0), -1);
        assert_eq!(gloria.resolve_cue_ms(&gloria, 0), 0);
        assert_eq!(gloria.lines(500, every(1))[0], 0);
        assert_eq!(gloria.first_listed_beat(), 0);
        assert_eq!(gloria.first_bar_start_ms(), 1_846);
        // 0.8 ms before the track is not in it.
        let early = BeatGrid::from_fine(
            499_200_000,
            NanoBpm::from(Bpm::from_u32(120).unwrap()),
            NonZeroU8::new(4).unwrap(),
        );
        assert_eq!(early.nearest_beat_on_track(0), 0);
        assert_eq!(early.first_listed_beat(), 0);
    }

    /// #308: the beats a format lists start at the first listed beat with its place, each at the
    /// lattice's own whole ms, and end before the track does. Gloria's beat 1 at -0.54 ms is not
    /// listed, nor rounded onto 0 ms; its first listed beat is beat 2, at 461 ms.
    #[test]
    fn the_listed_beats_are_the_lattices_own_from_the_first_listed_beat() {
        let gloria = BeatGrid::from_fine(
            1_845_600_000,
            NanoBpm::from(Bpm::from_u32(130).unwrap()),
            NonZeroU8::new(4).unwrap(),
        )
        .with_beat_one(-4);
        let listed: Vec<(u8, u32)> = gloria.listed_beats(2_400).collect();
        assert_eq!(
            listed,
            [(2, 461), (3, 923), (4, 1_384), (1, 1_846), (2, 2_307)]
        );
        // A whole-ms downbeat: the beats before it in the track, rounded each from the lattice.
        let listed: Vec<(u8, u32)> = grid(1_000, 128, 4).listed_beats(1_500).collect();
        assert_eq!(listed, [(3, 63), (4, 531), (1, 1_000), (2, 1_469)]);
        // A beat at 0 ms is listed; one at the end is not.
        let listed: Vec<(u8, u32)> = grid(0, 120, 4).listed_beats(1_000).collect();
        assert_eq!(listed, [(1, 0), (2, 500)]);
        assert_eq!(grid(0, 120, 4).listed_beats(0).count(), 0);
        // Bar 1 0.3 ms before 0 rounds to 0: listed at 0 ms, as beat 1 of its bar.
        let early = BeatGrid::from_fine(
            -300_000,
            NanoBpm::from(Bpm::from_u32(130).unwrap()),
            NonZeroU8::new(4).unwrap(),
        );
        let listed: Vec<(u8, u32)> = early.listed_beats(1_000).collect();
        assert_eq!(listed, [(1, 0), (2, 461), (3, 923)]);
    }

    /// The place of a beat in its bar, from 1, counted from beat 1: what a `Battito` says.
    #[test]
    fn a_beats_place_in_its_bar_counts_from_beat_one() {
        let g = grid(461, 130, 4).with_beat_one(-1);
        assert_eq!(g.place_in_bar(-1), 1);
        assert_eq!(g.place_in_bar(0), 2);
        assert_eq!(g.place_in_bar(3), 1);
        assert_eq!(g.place_in_bar(-2), 4);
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
        assert_eq!(BarsPerPhrase::default(), phrase_of(16).size);
        assert_eq!(BarsPerPhrase::DEFAULT.get().get(), 16);
    }

    #[test]
    fn phrases_are_every_bars_per_phrase_bars() {
        // 120 BPM in 4/4: a bar is 2 000 ms, a 2-bar phrase 4 000 ms.
        let g = grid_120();
        assert_eq!(g.phrases(9_000, &phrase_of(2)), vec![100, 4_100, 8_100]);
        assert_eq!(g.phrases(9_000, &phrase_of(1)), g.bars(9_000));
    }

    #[test]
    fn phrases_of_the_default_size_in_a_long_track() {
        // 32 000 ms per 16-bar phrase.
        let g = grid_120();
        assert_eq!(
            g.phrases(100_000, &Phrasing::default()),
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
    fn a_cue_keeps_its_beat_and_its_offset_on_the_shown_grid() {
        let claimant = grid_120(); // beats at 100, 600, 1100, ...
                                   // Exact where the shown grid is the claimant's.
        assert_eq!(claimant.resolve_cue_ms(&claimant, 1_070), 1_070);
        // A nudge moves every cue by the nudge, off-beat offset kept.
        assert_eq!(claimant.resolve_cue_ms(&claimant.nudged(30), 1_070), 1_100);
        assert_eq!(claimant.resolve_cue_ms(&claimant.nudged(-80), 2_333), 2_253);
        // Moving beat 1 moves no beat, so no cue.
        assert_eq!(
            claimant.resolve_cue_ms(&claimant.with_beat_one(3).nudged(0), 1_070),
            1_070
        );
    }

    /// Beats are matched by lattice index: the same lattice anchored 4 beats later is a
    /// different index base, and every cue moves by 4 whole beats (ADR-059 §3).
    #[test]
    fn a_rebased_anchor_moves_cues_by_whole_beats() {
        let claimant = grid_120();
        let rebased = claimant.nudged(2_000);
        assert_eq!(claimant.resolve_cue_ms(&rebased, 1_070), 3_070);
    }

    #[test]
    fn a_cue_never_shows_before_the_start_of_the_track() {
        let claimant = grid_120();
        assert_eq!(claimant.resolve_cue_ms(&claimant.nudged(-150), 100), 0);
        assert_eq!(claimant.resolve_cue_ms(&claimant.nudged(-150), 400), 250);
    }

    #[test]
    fn a_negative_anchor_only_has_lines_inside_the_track() {
        let g = grid(-100, 120, 4);
        assert_eq!(g.bars(4_000), vec![1_900, 3_900]);
        assert_eq!(g.nearest_beat(0), 0, "beat 0 is at -100 ms: clamped");
        assert_eq!(g.nearest_beat(300), 400);
    }

    #[test]
    fn the_first_bar_start_from_zero_is_the_lattices_own_on_either_side_of_the_anchor() {
        assert_eq!(grid(250, 120, 4).first_bar_start_ms(), 250);
        // Bars every 2 000 ms: the bar starts before an anchor that is inside the track count.
        assert_eq!(grid(2_100, 120, 4).first_bar_start_ms(), 100);
        assert_eq!(
            grid(2_100, 120, 4).with_beat_one(1).first_bar_start_ms(),
            600
        );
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
    fn the_same_bars_anchored_at_another_bar_have_the_same_bar_phase() {
        let negative = grid(-100, 120, 4);
        // The export writes the first bar start from zero (1 900 ms); the beat before it
        // (1 400 ms) is the same beats but another bar phase.
        assert!(negative.same_bar_phase(&grid(1_900, 120, 4)));
        assert!(grid(1_900, 120, 4).same_bar_phase(&negative));
        assert!(!negative.same_bar_phase(&grid(1_400, 120, 4)));
        assert!(!negative.same_bar_phase(&grid(1_901, 120, 4)));
        // Not the same lattice: beat 1 is a bar apart, so phrases would count from elsewhere.
        assert!(!negative.same_lattice(&grid(1_900, 120, 4)));
    }

    #[test]
    fn the_same_bars_anchored_a_bar_later_shift_the_beat_base_by_a_bar() {
        let g = grid_120();
        // anchored 4 beats (2 000 ms) later: the same bars, but beat k there is beat k + 4 here
        let later = grid(2_100, 120, 4);
        assert!(g.same_bar_phase(&later));
        assert_eq!(g.beat_base_shift(&later), 4);
        assert_eq!(later.beat_base_shift(&g), -4);
        assert_eq!(g.beat_ms(4), later.beat_ms(0));
        // the same numbering: no shift, whatever beat 1 or a nudge says
        assert_eq!(g.beat_base_shift(&grid(100, 120, 4)), 0);
        assert_eq!(g.beat_base_shift(&g.with_beat_one(4)), 0);
        assert_eq!(g.beat_base_shift(&g.nudged(3)), 0);
        // a fine tempo against its hundredths: the anchors' beats, not the far ones
        let fine = BeatGrid::from_fine(
            -1_900_000_000,
            NanoBpm::new(119_999_000_000).unwrap(),
            NonZeroU8::new(4).unwrap(),
        );
        assert_eq!(g.beat_base_shift(&fine), -4);
    }

    #[test]
    fn beat_one_is_the_lattice_index_bars_and_phrases_count_from() {
        // 120 BPM, 4/4, beat 0 at 100: beat 3 is at 1 600.
        let g = grid_120().with_beat_one(3);
        assert_eq!(g.bars(6_000), vec![1_600, 3_600, 5_600]);
        assert_eq!(g.phrases(9_000, &phrase_of(2)), vec![1_600, 5_600]);
        assert!(g.is_bar_start(3) && g.is_bar_start(-1) && !g.is_bar_start(0));
        // Bar starts every 4 beats from beat 3: -1 (-400 ms, before the track), 3 (1 600 ms).
        assert_eq!(g.first_bar_start_ms(), 1_600);
    }

    #[test]
    fn beat_one_decides_the_same_lattice() {
        let g = grid_120();
        assert!(g.same_lattice(&g.with_beat_one(0)));
        assert!(!g.same_lattice(&g.with_beat_one(1)));
        assert!(
            !g.same_lattice(&g.with_beat_one(4)),
            "a bar apart: other phrases"
        );
        assert!(g.same_bar_phase(&g.with_beat_one(4)));
        assert!(!g.same_bar_phase(&g.with_beat_one(1)));
        // The same beat 1 reached from a grid anchored a beat later is the same lattice.
        assert!(g.with_beat_one(1).same_lattice(&grid(600, 120, 4)));
    }

    #[test]
    fn a_bar_start_moves_beat_one_at_most_half_a_bar() {
        let g = grid_120();
        assert_eq!(g.with_bar_start_at(1).beat_one(), 1);
        assert_eq!(g.with_bar_start_at(3).beat_one(), -1);
        assert_eq!(g.with_bar_start_at(2).beat_one(), 2, "a tie moves forward");
        assert_eq!(g.with_bar_start_at(-6).beat_one(), 2);
        assert_eq!(g.with_bar_start_at(8).beat_one(), 0);
    }

    #[test]
    fn a_phrase_start_is_beat_one() {
        let g = grid_120().with_phrase_start_at(37);
        assert_eq!(g.beat_one(), 37);
        assert!(g
            .phrases(60_000, &phrase_of(2))
            .contains(&g.beat_ms(37).try_into().unwrap()));
    }

    #[test]
    fn nudging_keeps_beat_one() {
        assert_eq!(grid_120().with_beat_one(5).nudged(7).beat_one(), 5);
    }

    proptest! {
        #[test]
        fn a_bar_start_moves_no_beat_and_beat_one_at_most_half_a_bar(
            g in any_grid(),
            one in -64i32..64,
            k in -1_000i64..1_000,
        ) {
            let g = g.with_beat_one(one);
            let edited = g.with_bar_start_at(k);
            let bar = i64::from(g.beats_per_bar().get());
            prop_assert!(i64::from(edited.beat_one() - one).abs() * 2 <= bar);
            prop_assert_eq!((i64::from(edited.beat_one()) - k).rem_euclid(bar), 0);
            prop_assert_eq!(edited.first_beat_ms(), g.first_beat_ms());
            prop_assert_eq!(edited.bpm(), g.bpm());
            prop_assert!(edited.same_bar_phase(&g.with_phrase_start_at(k)));
        }

        #[test]
        fn a_phrase_start_puts_a_phrase_line_on_the_beat(
            g in any_grid(),
            k in 0i64..2_000,
            bars in 1u8..=32,
        ) {
            let at = g.beat_ms(k);
            prop_assume!(at >= 0);
            let edited = g.with_phrase_start_at(k);
            let lines = edited.phrases(at as u64 + 10, &phrase_of(bars));
            prop_assert!(lines.contains(&(at as u64)));
        }

        #[test]
        fn lattices_with_beat_one_a_bar_apart_are_not_the_same_lattice(
            g in any_grid(),
            one in -64i32..64,
        ) {
            let bar = i32::from(g.beats_per_bar().get());
            let a = g.with_beat_one(one);
            prop_assert!(a.same_lattice(&a));
            prop_assert!(!a.same_lattice(&a.with_beat_one(one + bar)));
            prop_assert!(a.same_bar_phase(&a.with_beat_one(one + bar)));
        }
    }

    prop_compose! {
        /// A grid with a sub-millisecond anchor and a tempo to the billionth of a BPM.
        fn any_fine_grid()(
            first_ns in -2_000_000_000i64..200_000_000_000,
            nano in 20_000_000_000u64..=999_000_000_000,
            per_bar in 1u8..=12,
        ) -> BeatGrid {
            BeatGrid::from_fine(
                first_ns,
                NanoBpm::new(nano).unwrap(),
                NonZeroU8::new(per_bar).unwrap(),
            )
        }
    }

    /// The pre-ADR-069 arithmetic, written out apart from the grid: whole-ms anchor,
    /// hundredths of a BPM, `first + round_half_up(n · 6e6 / hundredths)`.
    fn legacy_beat_ms(first_ms: i32, hundredths: u32, n: i64) -> i64 {
        let h = i128::from(hundredths);
        let offset = (2 * i128::from(n) * 6_000_000 + h).div_euclid(2 * h);
        i64::from(first_ms) + offset as i64
    }

    #[test]
    fn a_fine_grid_names_rekordboxs_real_period() {
        // "Understanding": 81.2166 BPM is 738.765 ms a beat; 362 intervals from 520 ms.
        let g = BeatGrid::from_fine(
            520_000_000,
            NanoBpm::new(81_216_600_000).unwrap(),
            NonZeroU8::new(4).unwrap(),
        );
        assert_eq!(g.bpm().as_hundredths(), 8122);
        assert_eq!(g.first_beat_ms(), 520);
        assert_eq!(g.beat_ms(1), 1_259, "520 + 738.765 rounds up");
        assert_eq!(g.beat_ms(362), 267_953);
    }

    #[test]
    fn legacy_units_say_whether_a_lattice_is_exactly_a_legacy_grid() {
        assert!(grid(450, 128, 4).legacy_units());
        assert!(!grid(450, 128, 4)
            .with_first_beat_ns(450_000_001)
            .legacy_units());
        assert!(!grid(450, 128, 4)
            .with_nano_bpm(NanoBpm::new(128_000_000_001).unwrap())
            .legacy_units());
        assert!(grid(-450, 128, 4).legacy_units(), "a negative whole ms too");
    }

    /// Every one of `times` is a beat of `g` within one copy's own tolerance.
    fn reproduces(g: &BeatGrid, times: &[i64]) -> bool {
        g.reproduces_within(times, BEAT_TOLERANCE_NS)
    }

    #[test]
    fn a_lattice_reproduces_the_beats_it_has_and_not_others() {
        let g = grid(100, 128, 4); // 468.75 ms a beat: 100, 569, 1038, 1506, ...
        assert!(reproduces(&g, &[100, 569, 1_038, 1_506]));
        assert!(!reproduces(&g, &[100, 571]));
        assert!(reproduces(&g, &[]));
        // A few nBPM slower is the same beats here.
        let near = g.with_nano_bpm(NanoBpm::new(127_999_999_990).unwrap());
        assert!(reproduces(&near, &[100, 569, 1_038, 1_506]));
        assert_ne!(near, g);
    }

    #[test]
    fn a_lattice_reproduces_a_beat_within_the_tolerance_and_no_further() {
        let g = grid(100, 128, 4); // beat 1 is at 568.75 ms
        assert!(reproduces(&g, &[568, 569]), "0.75 and 0.25 ms away");
        assert!(!reproduces(&g, &[567]), "1.75 ms away");
        assert!(!reproduces(&g, &[570]), "1.25 ms away");
        // The edge is in: exactly BEAT_TOLERANCE_NS away.
        let on_edge = g.with_first_beat_ns(100_000_000 + BEAT_TOLERANCE_NS);
        assert!(reproduces(&on_edge, &[100]));
        let past_edge = g.with_first_beat_ns(100_000_000 + BEAT_TOLERANCE_NS + 1);
        assert!(!reproduces(&past_edge, &[100]));
        // A looser tolerance is the caller's to name.
        assert!(g.reproduces_within(&[571], COPY_TOLERANCE_NS), "2.25 ms");
        assert!(!g.reproduces_within(&[572], COPY_TOLERANCE_NS), "3.25 ms");
    }

    #[test]
    fn a_legacy_grid_converts_exactly() {
        let g = grid(450, 128, 4);
        assert_eq!(g.first_beat_ns(), 450_000_000);
        assert_eq!(g.nano_bpm().get(), 128_000_000_000);
        assert_eq!(g.first_beat_ms(), 450);
    }

    #[test]
    fn the_anchor_rounds_half_up_to_the_legacy_millisecond() {
        let at = |ns| {
            BeatGrid::from_fine(
                ns,
                NanoBpm::new(120_000_000_000).unwrap(),
                NonZeroU8::new(4).unwrap(),
            )
        };
        assert_eq!(at(520_499_999).first_beat_ms(), 520);
        assert_eq!(at(520_500_000).first_beat_ms(), 521);
        assert_eq!(at(-520_500_000).first_beat_ms(), -520);
        assert_eq!(at(-520_500_001).first_beat_ms(), -521);
    }

    #[test]
    fn same_lattice_compares_in_fine_units() {
        let fine = grid_120().with_first_beat_ns(100_000_001);
        assert!(
            !grid_120().same_lattice(&fine),
            "a nanosecond apart is not the same"
        );
        assert!(fine.same_lattice(&fine));
        let nano = grid_120().with_nano_bpm(NanoBpm::new(120_000_000_001).unwrap());
        assert!(!grid_120().same_lattice(&nano));
        assert_eq!(grid_120().bpm(), nano.bpm(), "the same rounded tempo");
        // Beat 1 at the same instant by two routes: anchor + 1 beat, and anchor moved a beat.
        assert!(grid_120()
            .with_beat_one(1)
            .same_lattice(&grid_120().with_first_beat_ns(600_000_000)));
    }

    /// The headroom: the extremes of every computation are exact or saturate by rule, never
    /// wrap. The slowest beat (60 ms) at the highest beat number a position is computed for.
    #[test]
    fn the_extremes_of_every_computation_fit_or_saturate_by_rule() {
        let fast = BeatGrid::from_fine(
            i64::MAX,
            NanoBpm::new(999_994_999_999).unwrap(),
            NonZeroU8::new(4).unwrap(),
        );
        let slow = BeatGrid::from_fine(
            i64::MIN,
            NanoBpm::new(19_995_000_000).unwrap(),
            NonZeroU8::new(4).unwrap(),
        );
        for g in [fast, slow] {
            for n in [
                i64::MIN,
                -200_000_000_000_000_000,
                0,
                200_000_000_000_000_000,
                i64::MAX,
            ] {
                let _ = g.beat_ms(n);
                for rate in [1, 44_100, 96_000, u32::MAX] {
                    let _ = g.beat_frame(n, rate);
                }
            }
            let _ = g.nearest_beat_number(u64::MAX);
            let _ = g
                .beats_in_frames(1_000_000, u64::MAX - 10..u64::MAX)
                .count();
        }
        // Past 2·10^17 beats a position is not one: it saturates, documented.
        assert_eq!(fast.beat_frame(i64::MAX, 1), i64::MAX);
        assert_eq!(slow.beat_ms(i64::MIN), i64::MIN);
        // Above a sample rate of 1 MHz there is no beat search.
        assert_eq!(
            grid_120().beats_in_frames(1_000_001, 0..1_000_000).count(),
            0
        );
    }

    proptest! {
        /// A legacy grid does exactly what the grid did before it was fine.
        #[test]
        fn a_legacy_grid_beats_are_the_legacy_arithmetic(
            first in -200_000i32..200_000,
            hundredths in 2_000u32..=99_999,
            n in -5_000i64..5_000,
        ) {
            let g = BeatGrid::new(
                first,
                Bpm::try_from(hundredths).unwrap(),
                NonZeroU8::new(4).unwrap(),
            );
            prop_assert_eq!(g.beat_ms(n), legacy_beat_ms(first, hundredths, n));
            prop_assert_eq!(g.bpm().as_hundredths(), hundredths);
        }

        /// A nudge on a ns anchor moves every beat by exactly the delta, whatever the anchor's
        /// nanoseconds.
        #[test]
        fn a_nudge_on_a_nanosecond_anchor_moves_every_beat_by_exactly_the_delta(
            g in any_fine_grid(),
            delta in -50_000i32..50_000,
            n in -2_000i64..2_000,
        ) {
            prop_assert_eq!(g.nudged(delta).beat_ms(n), g.beat_ms(n) + i64::from(delta));
            prop_assert_eq!(
                g.nudged(delta).first_beat_ns(),
                g.first_beat_ns() + i64::from(delta) * 1_000_000
            );
        }

        #[test]
        fn a_fine_beat_is_within_half_a_ms_of_the_exact_lattice(
            g in any_fine_grid(),
            n in -2_000i64..2_000,
        ) {
            let exact_ns = g.first_beat_ns() as f64
                + n as f64 * 60e18 / g.nano_bpm().get() as f64;
            let error_ns = (g.beat_ms(n) as f64 * 1e6 - exact_ns).abs();
            prop_assert!(error_ns <= 500_000.0 + 1.0, "{error_ns}");
        }

        #[test]
        fn fine_beat_numbers_round_trip_and_bars_stay_edits_of_beat_one(
            g in any_fine_grid(),
            n in 0i64..5_000,
            one in -64i32..64,
        ) {
            let at = g.beat_ms(n);
            prop_assume!(at >= 0);
            prop_assert_eq!(g.nearest_beat_number(at as u64), n);
            let edited = g.with_beat_one(one).with_bar_start_at(i64::from(one) + 1);
            prop_assert_eq!(edited.first_beat_ns(), g.first_beat_ns());
            prop_assert_eq!(edited.nano_bpm(), g.nano_bpm());
        }

        #[test]
        fn a_beat_frame_is_the_beat_time_at_the_rate(
            g in any_fine_grid(),
            n in 0i64..2_000,
            rate in prop::sample::select(vec![44_100u32, 48_000, 96_000]),
        ) {
            // Within a frame of the millisecond-rounded beat plus half a ms of rounding.
            let frame = g.beat_frame(n, rate) as f64;
            let ms_frames = g.beat_ms(n) as f64 * f64::from(rate) / 1000.0;
            prop_assert!((frame - ms_frames).abs() <= f64::from(rate) / 2000.0 + 1.0);
        }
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
            let phrases = g.phrases(duration, &phrase_of(bars));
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

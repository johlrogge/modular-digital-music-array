//! The exact-reproduction fit (ADR-069 §4): which constant-tempo lattice has every listed beat
//! within [`BEAT_TOLERANCE_NS`] of where rekordbox has it?

use std::num::NonZeroU8;

use crate::beat_grid::{BeatGrid, BEAT_TOLERANCE_NS};
use crate::nano_bpm::{MAX_NANO, MIN_NANO};
use crate::{Bpm, NanoBpm};

/// Nanoseconds in a millisecond.
const NS_PER_MS: i128 = 1_000_000;
/// `60e18`: one beat lasts `NANO_PER_MINUTE / nBPM` nanoseconds.
const NANO_PER_MINUTE: i128 = 60_000_000_000_000_000_000;
/// The largest beat number or time (ms) a fit takes: 10^12 (a beat list of 10^12 beats, or a time
/// of 30 years, is not a track) keeps every product below an `i128`.
const MAX_INPUT: i64 = 1_000_000_000_000;

/// The beat length in ms of a tempo in nBPM, as a float. Only the report of how far off a failed
/// fit is uses it (never a decision), searching between the tempos allowed.
fn beat_ms_of(nano: u64) -> f64 {
    60e12 / nano as f64
}

/// The lattice a fit found: an anchor (the beat listed at index 0) and a tempo, both exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FineGrid {
    /// Where beat 0 is, in nanoseconds.
    pub first_beat_ns: i64,
    /// The tempo, in billionths of a BPM.
    pub nano_bpm: NanoBpm,
}

impl FineGrid {
    /// This lattice as a [`BeatGrid`] of `beats_per_bar` beats, with beat 1 on beat 0.
    pub fn into_grid(self, beats_per_bar: NonZeroU8) -> BeatGrid {
        BeatGrid::from_fine(self.first_beat_ns, self.nano_bpm, beats_per_bar)
    }
}

/// Why no constant-tempo lattice reproduces the beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    /// The beats are not on one lattice: the smallest worst distance, in ms, that a constant
    /// lattice at any tempo has from a listed beat (a float, for the report only, never a
    /// decision). More than the tolerance.
    TooFar { worst_ms: f64 },
    /// A lattice within the tolerance exists, or the beats say nothing of a tempo (one beat), but
    /// none can be written as a whole-ns anchor and a whole nBPM: the units are too coarse.
    NotRepresentable,
    /// The beats are one lattice, but not at the stated tempo with a whole-ms anchor, which is
    /// all [`fit_legacy`] (an XML's grid) can write.
    NotAtStatedTempo,
}

/// The beats are no constant-tempo lattice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotConstant {
    pub reason: Reason,
    /// The index of the beat that is farthest from the best lattice.
    pub worst_index: i64,
}

impl NotConstant {
    /// How far the best lattice is from the worst beat, in ms, when the beats are too far from
    /// any lattice; none when the fault is the units.
    pub fn worst_ms(&self) -> Option<f64> {
        match self.reason {
            Reason::TooFar { worst_ms } => Some(worst_ms),
            Reason::NotRepresentable | Reason::NotAtStatedTempo => None,
        }
    }
}

/// Fits one constant lattice to `beats`, `(index, time in ms)` (indices need not be
/// consecutive: a missing beat is just not listed; both within 10^12).
///
/// The beats are **Constant if and only if** some lattice (a whole-ns anchor `A`, a whole-nBPM
/// tempo) has `|A + n·P − tₙ| ≤` [`BEAT_TOLERANCE_NS`] for every beat: rekordbox's whole-ms beats
/// are not a clean rounding of one lattice, and its stated tempo is not always the beats'. A
/// lattice that has every beat on the very ms ([`BeatGrid::beat_ms`] gives `tₙ`, rekordbox may
/// round or floor) is preferred to one that is only within the tolerance, so a clean list keeps
/// the grid it always had. It is decided in exact integers, no floats:
///
/// 1. For every pair of beats the constraints give `P ∈ [(Δt−2τ)/Δn, (Δt+2τ)/Δn]`; the feasible
///    tempos are the intersection, an interval whose bounds come from two convex hulls
///    (`min_slope_to_raised`), in O(N log N), cut to whole nBPM.
/// 2. The tempo is the stated one if some anchor fits it (see [`fit_beats_stated`]), else the
///    nBPM nearest the interval's centre; if no whole-ns anchor fits that one, the neighbours in
///    the interval are tried, outward, exhaustively (the interval bounds the count).
/// 3. The anchor is the whole ms nearest the middle of the feasible ns when one is feasible,
///    else that middle (the minimax centre).
///
/// The same beats always give the same grid. A track is declined only when no lattice
/// exists at any tempo, or none can be written in whole ns and nBPM (the strip of
/// feasible lattices is thinner than the units, see the ADR).
pub fn fit_beats(beats: &[(i64, i64)]) -> Result<FineGrid, NotConstant> {
    fit_free(beats, ON_THE_MS).or_else(|_| fit_free(beats, WITHIN_TOLERANCE))
}

/// [`fit_beats`] for a track whose tempo is stated in hundredths (rekordbox's own). Every beat on
/// its very ms always wins over a lattice that is only within the tolerance (rekordbox's grid is
/// the truth); the stated tempo only breaks the tie within a tier, tried in this order: the
/// stated tempo on the ms; the beats' own tempo on the ms (a stated 153.76 over beats at
/// 153.836 is 153.836); the stated tempo within the tolerance; the beats' own tempo within it.
pub fn fit_beats_stated(beats: &[(i64, i64)], stated: Bpm) -> Result<FineGrid, NotConstant> {
    let tempo = NanoBpm::from(stated);
    if let Some(grid) = fit_at(beats, tempo, ON_THE_MS) {
        return Ok(grid);
    }
    if let Ok(grid) = fit_free(beats, ON_THE_MS) {
        return Ok(grid);
    }
    fit_at(beats, tempo, WITHIN_TOLERANCE).map_or_else(|| fit_free(beats, WITHIN_TOLERANCE), Ok)
}

/// The legacy fit of an XML, whose grid is written as the stated hundredths and a whole-ms
/// anchor: that lattice, if it has every beat within the tolerance. No other tempo or anchor
/// will do, so the beats of an XML that carry a drift are not constant.
pub fn fit_legacy(beats: &[(i64, i64)], stated: Bpm) -> Result<FineGrid, NotConstant> {
    fit_at(beats, NanoBpm::from(stated), WITHIN_TOLERANCE)
        .filter(|grid| i128::from(grid.first_beat_ns).rem_euclid(NS_PER_MS) == 0)
        .ok_or_else(|| {
            let declined = decline(beats);
            // The beats are a lattice, only not one at the stated tempo with a whole ms.
            if fit_beats(beats).is_ok() {
                NotConstant {
                    reason: Reason::NotAtStatedTempo,
                    ..declined
                }
            } else {
                declined
            }
        })
}

/// How near a lattice must put a listed beat.
#[derive(Clone, Copy)]
struct Reach {
    /// The distance in ns, inclusive.
    ns: i128,
    /// The late edge is not in, and the tempo bounds of a pair are strict: the lattice rounds
    /// (half up, as [`BeatGrid::beat_ms`] does) to the listed ms, `[T − ½, T + ½)`.
    half_open: bool,
}

/// Every beat rounds to its very ms.
const ON_THE_MS: Reach = Reach {
    ns: NS_PER_MS / 2,
    half_open: true,
};
/// Every beat within [`BEAT_TOLERANCE_NS`].
const WITHIN_TOLERANCE: Reach = Reach {
    ns: BEAT_TOLERANCE_NS as i128,
    half_open: false,
};

/// Why the beats are no lattice, measured at the best tempo there is.
fn decline(beats: &[(i64, i64)]) -> NotConstant {
    minimax(beats, (beat_ms_of(MAX_NANO), beat_ms_of(MIN_NANO))).not_constant()
}

/// Whether the beats are within what the exact arithmetic holds.
fn in_range(beats: &[(i64, i64)]) -> bool {
    beats.iter().all(|&(n, t)| {
        n.unsigned_abs() <= MAX_INPUT.unsigned_abs() && t.unsigned_abs() <= MAX_INPUT.unsigned_abs()
    })
}

/// The lattice at exactly `tempo` that has every beat as near as `reach` says, if there is one.
fn fit_at(beats: &[(i64, i64)], tempo: NanoBpm, reach: Reach) -> Option<FineGrid> {
    in_range(beats).then(|| canonical(beats, tempo, reach))?
}

/// The lattice at any tempo that has every beat as near as `reach` says.
fn fit_free(beats: &[(i64, i64)], reach: Reach) -> Result<FineGrid, NotConstant> {
    let band = (MIN_NANO, MAX_NANO);
    if !in_range(beats) {
        return Err(decline(beats));
    }
    let Some(points) = distinct_beats(beats) else {
        return Err(decline(beats)); // one beat number with two different times
    };
    if points.len() < 2 {
        return Err(decline(beats)); // one beat says nothing of the tempo
    }
    // Whole nBPM that some real lattice reproduces, from the exact tempo interval and the band.
    let Some((low, high)) = feasible_nano(&points, band, reach) else {
        return Err(decline(beats));
    };
    // Nearest the centre first, outward: the interval holds every candidate that can work.
    let centre = (low + high).div_euclid(2);
    let outward = std::iter::once(centre)
        .chain((1..=(high - low)).flat_map(|d| [centre - d, centre + d]))
        .filter(|nano| (low..=high).contains(nano));
    // `low..=high` is within the band, so every candidate is a valid, positive nBPM.
    outward
        .filter_map(|nano| {
            let tempo = NanoBpm::new(u64::try_from(nano).ok()?).ok()?;
            canonical(beats, tempo, reach)
        })
        .next()
        .ok_or_else(|| decline(beats))
}

/// The beats sorted by beat number, one per number: `None` when a number has two different times
/// (no lattice has both).
fn distinct_beats(beats: &[(i64, i64)]) -> Option<Vec<(i64, i64)>> {
    let mut sorted = beats.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted
        .windows(2)
        .all(|w| w[0].0 != w[1].0)
        .then_some(sorted)
}

/// A fraction `num / den` with `den > 0`, compared exactly.
#[derive(Clone, Copy)]
struct Fraction {
    num: i128,
    den: i128,
}

impl Fraction {
    fn less_than(self, other: Self) -> bool {
        self.num * other.den < other.num * self.den
    }
}

/// `min over earlier a, later b of (yᵦ + raise − yₐ) / (nᵦ − nₐ)` for points with distinct,
/// ascending `n`: the slope of the flattest line from a point to one raised by `raise` at a
/// later `n`. For each `b` it is the tangent from the raised point to the upper convex hull of
/// the earlier points, found by binary search, so the whole is O(N log N) in exact integers.
fn min_slope_to_raised(points: &[(i64, i64)], raise: i64) -> Option<Fraction> {
    let mut hull: Vec<(i128, i128)> = Vec::new();
    let mut flattest: Option<Fraction> = None;
    // Which side of the directed line `from → to` the point `p` is on: positive is above it.
    let side = |from: (i128, i128), to: (i128, i128), p: (i128, i128)| {
        (to.0 - from.0) * (p.1 - from.1) - (to.1 - from.1) * (p.0 - from.0)
    };
    for &(n, y) in points {
        let point = (i128::from(n), i128::from(y));
        if !hull.is_empty() {
            let raised = (point.0, point.1 + i128::from(raise));
            // The tangent point: the first hull point whose successor is not above the line to
            // the raised point (the slope falls while it is, and rises after).
            let (mut low, mut high) = (0, hull.len() - 1);
            while low < high {
                let mid = (low + high) / 2;
                if side(hull[mid], raised, hull[mid + 1]) > 0 {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            let from = hull[low];
            let slope = Fraction {
                num: raised.1 - from.1,
                den: raised.0 - from.0,
            };
            if flattest.is_none_or(|best| slope.less_than(best)) {
                flattest = Some(slope);
            }
        }
        // The upper hull: drop the last point while it is not above the line from the one before
        // it to this one.
        while hull.len() >= 2 && side(hull[hull.len() - 2], point, hull[hull.len() - 1]) <= 0 {
            hull.pop();
        }
        hull.push(point);
    }
    flattest
}

/// The whole nBPM, within `band`, at which some real lattice has every beat within the
/// tolerance: `None` when there is none. Exact. Every pair of beats bounds the beat length `P`
/// (ns) to `[(Δt − 2τ)/Δn, (Δt + 2τ)/Δn]`, so the feasible `P` is `[P_low, P_high]` with `P_high` the
/// flattest slope from a beat to a later one raised by 2τ and `P_low` the steepest slope to
/// one lowered by 2τ (the same hull routine on the negated times). `ν = 60e18 / P`.
fn feasible_nano(points: &[(i64, i64)], band: (u64, u64), reach: Reach) -> Option<(i128, i128)> {
    let (mut low, mut high) = (i128::from(band.0), i128::from(band.1));
    let window = i64::try_from(2 * reach.ns).ok()?;
    let strict = i128::from(reach.half_open);
    // The times in ns: the tolerance is a fraction of a ms.
    let ns = |sign: i64| -> Vec<(i64, i64)> {
        points
            .iter()
            .map(|&(n, t)| (n, sign * t * NS_PER_MS as i64))
            .collect()
    };
    if let Some(p_high) = min_slope_to_raised(&ns(1), window) {
        // ν ≥ 60e18 / P_high (ν > when strict), and P must be positive.
        if p_high.num <= 0 {
            return None;
        }
        let bound = NANO_PER_MINUTE * p_high.den;
        low = low.max(ceil_div(bound, p_high.num) + strict * i128::from(bound % p_high.num == 0));
    }
    if let Some(steepest) = min_slope_to_raised(&ns(-1), window) {
        // P_low = -steepest; ν ≤ 60e18 / P_low (ν < when strict) when P_low is positive.
        let p_low_num = -steepest.num;
        if p_low_num > 0 {
            let bound = NANO_PER_MINUTE * steepest.den;
            high =
                high.min(bound.div_euclid(p_low_num) - strict * i128::from(bound % p_low_num == 0));
        }
    }
    (low <= high).then_some((low, high))
}

/// `⌈a / b⌉` for `b > 0`.
fn ceil_div(a: i128, b: i128) -> i128 {
    -((-a).div_euclid(b))
}

/// The best constant lattice by the minimax error, as reals.
struct Minimax {
    /// The largest distance of a beat from the lattice, in ms, at the best one.
    worst_ms: f64,
    worst_index: i64,
}

impl Minimax {
    fn not_constant(&self) -> NotConstant {
        // A best lattice within the tolerance means the fault is the units, not the beats.
        let reason = if self.worst_ms * 1e6 > BEAT_TOLERANCE_NS as f64 {
            Reason::TooFar {
                worst_ms: self.worst_ms,
            }
        } else {
            Reason::NotRepresentable
        };
        NotConstant {
            reason,
            worst_index: self.worst_index,
        }
    }
}

/// The spread of the residuals `tₙ − n·P`: twice the error of the best anchor at this tempo.
fn spread(beats: &[(i64, i64)], beat_ms: f64) -> (f64, f64) {
    beats
        .iter()
        .map(|&(n, t)| t as f64 - n as f64 * beat_ms)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), r| {
            (lo.min(r), hi.max(r))
        })
}

/// The beat length in `beat_ms_range` (ms) with the smallest spread: the spread is convex in
/// `P`, so a ternary search finds it. The one place a distance from a lattice is measured.
fn minimax(beats: &[(i64, i64)], beat_ms_range: (f64, f64)) -> Minimax {
    let first = beats.first().map(|b| b.0);
    if beats.iter().all(|&(n, _)| Some(n) == first) {
        let (lo, hi) = spread(beats, 0.0);
        return Minimax {
            worst_ms: if beats.is_empty() {
                0.0
            } else {
                (hi - lo) / 2.0
            },
            worst_index: beats.first().map_or(0, |b| b.0),
        };
    }
    let width = |p: f64| {
        let (lo, hi) = spread(beats, p);
        hi - lo
    };
    let (mut low, mut high) = beat_ms_range;
    for _ in 0..200 {
        let third = (high - low) / 3.0;
        let (a, b) = (low + third, high - third);
        if width(a) < width(b) {
            high = b;
        } else {
            low = a;
        }
    }
    let beat_ms = (low + high) / 2.0;
    let (lo, hi) = spread(beats, beat_ms);
    let middle = (lo + hi) / 2.0;
    let worst_index = beats
        .iter()
        .max_by(|a, b| {
            let off = |&&(n, t): &&(i64, i64)| (t as f64 - n as f64 * beat_ms - middle).abs();
            off(a).total_cmp(&off(b))
        })
        .map_or(0, |b| b.0);
    Minimax {
        worst_ms: (hi - lo) / 2.0,
        worst_index,
    }
}

/// The canonical anchor of the lattice at `nano`, when some whole-ns anchor puts every beat
/// as near as `reach` says (`A + n·P` within `reach.ns` of `T`): exact integer arithmetic, no
/// floats.
fn canonical(beats: &[(i64, i64)], nano: NanoBpm, reach: Reach) -> Option<FineGrid> {
    let nano_i = i128::from(nano.get());
    // A·ν + n·60e18 ∈ [T·ν − rν, T·ν + rν] for every beat, T in ns: A·ν is in [lo, hi].
    let residual =
        |&(n, t): &(i64, i64)| i128::from(t) * NS_PER_MS * nano_i - i128::from(n) * NANO_PER_MINUTE;
    let high = beats.iter().map(residual).max()?;
    let low = beats.iter().map(residual).min()?;
    let (at_least, at_most) = (high - reach.ns * nano_i, low + reach.ns * nano_i);
    // The smallest A with A·ν ≥ at_least, and the largest with A·ν ≤ at_most (< when half open).
    let first = ceil_div(at_least, nano_i);
    let last = (at_most - i128::from(reach.half_open)).div_euclid(nano_i);
    if first > last {
        return None;
    }
    // The middle of the feasible ns (the minimax centre), or the whole millisecond nearest it
    // when it is feasible (the nearest to the middle is feasible whenever any whole ms is).
    let centre = (first + last).div_euclid(2);
    let whole_ms = (centre + NS_PER_MS / 2).div_euclid(NS_PER_MS) * NS_PER_MS;
    let anchor = if (first..=last).contains(&whole_ms) {
        whole_ms
    } else {
        centre
    };
    Some(FineGrid {
        first_beat_ns: i64::try_from(anchor).ok()?,
        nano_bpm: nano,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;

    fn bar() -> NonZeroU8 {
        NonZeroU8::new(4).unwrap()
    }

    /// The beats a lattice gives: `(n, beat_ms(n))`.
    fn beats_of(grid: &BeatGrid, count: i64) -> Vec<(i64, i64)> {
        (0..count).map(|n| (n, grid.beat_ms(n))).collect()
    }

    fn lattice(first_ns: i64, nano: u64) -> BeatGrid {
        BeatGrid::from_fine(first_ns, NanoBpm::new(nano).unwrap(), bar())
    }

    /// Every beat of `fit` is the listed one.
    fn reproduces(fit: FineGrid, beats: &[(i64, i64)]) -> bool {
        let grid = fit.into_grid(bar());
        beats.iter().all(|&(n, t)| grid.beat_ms(n) == t)
    }

    /// Every beat of `fit` is within [`BEAT_TOLERANCE_NS`] of the listed one, exactly.
    fn within_tolerance(fit: FineGrid, beats: &[(i64, i64)]) -> bool {
        let nano = i128::from(fit.nano_bpm.get());
        beats.iter().all(|&(n, t)| {
            let off = i128::from(fit.first_beat_ns) * nano + i128::from(n) * NANO_PER_MINUTE
                - i128::from(t) * NS_PER_MS * nano;
            off.abs() <= i128::from(BEAT_TOLERANCE_NS) * nano
        })
    }

    /// The beat lists of real tracks on a stick (ms, in order; the first beat is number 0).
    fn fixture(text: &str) -> Vec<(i64, i64)> {
        text.split_whitespace()
            .enumerate()
            .map(|(n, ms)| (n as i64, ms.parse().unwrap()))
            .collect()
    }

    /// Depth, stated 128.00: 778 beats, the worst a hair over half a ms from any one lattice.
    fn depth() -> Vec<(i64, i64)> {
        fixture(include_str!("../tests/fixtures/depth_beat_ms.txt"))
    }

    /// Energy Lake, stated 135.00: 1150 beats, the worst 0.535 ms from any one lattice.
    fn energy_lake() -> Vec<(i64, i64)> {
        fixture(include_str!("../tests/fixtures/energy_lake_beat_ms.txt"))
    }

    /// Björk, Mutual Core, stated 103.00: 1197 beats, the worst 0.733 ms from any one lattice.
    fn mutual_core() -> Vec<(i64, i64)> {
        fixture(include_str!("../tests/fixtures/mutual_core_beat_ms.txt"))
    }

    /// Obsidian (Avsluta's Horizontal Mix), stated 153.76 over beats at 153.8357: 1002 beats, the
    /// first on bar position 2 at 329 ms.
    fn obsidian() -> Vec<(i64, i64)> {
        fixture(include_str!("../tests/fixtures/obsidian_beat_ms.txt"))
    }

    #[test]
    fn real_stick_tracks_with_a_steady_tempo_are_constant_within_the_tolerance() {
        for (name, beats, count, centi) in [
            ("Depth", depth(), 778, 12_800),
            ("Energy Lake", energy_lake(), 1150, 13_500),
            ("Mutual Core", mutual_core(), 1197, 10_300),
        ] {
            assert_eq!(beats.len(), count, "{name}");
            let fit = fit_beats_stated(&beats, Bpm::try_from(centi).unwrap());
            let fit = fit.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert!(within_tolerance(fit, &beats), "{name}: {fit:?}");
            // The stated tempo is feasible, so it is the grid's.
            assert_eq!(fit.nano_bpm.to_bpm().as_hundredths(), centi, "{name}");
        }
    }

    #[test]
    fn a_stated_tempo_the_beats_do_not_have_gives_the_tempo_the_beats_have() {
        let beats = obsidian();
        assert_eq!(beats.len(), 1002);
        let fit = fit_beats_stated(&beats, Bpm::try_from(15_376).unwrap()).unwrap();
        assert!(within_tolerance(fit, &beats));
        let bpm = fit.nano_bpm.get() as f64 / 1e9;
        assert!((bpm - 153.835_691).abs() < 0.000_5, "{bpm}");
        assert_eq!(fit.nano_bpm.to_bpm().as_hundredths(), 15_384);
    }

    /// The probe's case: a clean lattice (rounded to the ms) at a free tempo inside stated ± 0.005
    /// BPM is fitted on the ms, not snapped to the stated tempo that has it up to 0.75 ms off.
    #[test]
    fn a_clean_lattice_near_the_stated_tempo_is_fitted_on_the_ms_not_snapped_to_it() {
        let stated = Bpm::try_from(12_800).unwrap();
        let mut free = 0;
        for first_ns in [
            0, 130_000, 260_000, 390_000, 520_000, 650_000, 780_000, 910_000,
        ] {
            let beats = beats_of(&lattice(first_ns, 128_000_200_000), 1000);
            let fit = fit_beats_stated(&beats, stated).unwrap();
            assert!(reproduces(fit, &beats), "{first_ns}: {fit:?}");
            free += usize::from(fit.nano_bpm.get() != 128_000_000_000);
        }
        assert!(
            free > 0,
            "the stated tempo is not always on the ms: the test must bite"
        );
    }

    #[test]
    fn the_stated_tempo_is_preferred_to_the_beats_own_within_a_tier_and_to_the_free_one_across() {
        // On the ms at 120.00 from 100 ms: at the stated 120.00 on the ms, whatever else fits.
        let beats: Vec<(i64, i64)> = (0..64).map(|n| (n, 100 + n * 500)).collect();
        let fit = fit_beats_stated(&beats, Bpm::from_u32(120).unwrap()).unwrap();
        assert_eq!(fit.nano_bpm.get(), 120_000_000_000);
        // Depth is not on the ms at any tempo, but the stated one fits within the tolerance:
        // that wins over a free tempo that is on the ms for some of its beats.
        let depth = depth();
        let fit = fit_beats_stated(&depth, Bpm::try_from(12_800).unwrap()).unwrap();
        assert_eq!(fit.nano_bpm.get(), 128_000_000_000);
    }

    #[test]
    fn the_legacy_fit_is_the_stated_tempo_and_a_whole_ms_within_the_tolerance() {
        let stated = Bpm::from_u32(128).unwrap();
        // 468.75 ms a beat: beat 2 is at 937.5, listed as 937 (half down): 0.5 ms off, within
        // the tolerance, and not on the ms for a lattice at 0.
        let fit = fit_legacy(&[(0, 0), (2, 937)], stated).unwrap();
        assert_eq!(fit.nano_bpm.get(), 128_000_000_000);
        assert_eq!(fit.first_beat_ns, 0);
        // A drift the stated tempo cannot hold is declined, though another tempo has it.
        let drifting: Vec<(i64, i64)> = (0..300).map(|n| (n, n * 469)).collect();
        assert!(fit_beats(&drifting).is_ok());
        assert_eq!(
            fit_legacy(&drifting, stated).unwrap_err().reason,
            Reason::NotAtStatedTempo
        );
        // Beats the stated tempo fits only between two whole ms (1 ms apart: the anchors that
        // fit are in [0.25, 0.75]) have no whole-ms anchor.
        assert!(fit_legacy(&[(0, 0), (60, 28_126)], stated).is_err());
    }

    #[test]
    fn the_stated_tempo_is_kept_when_the_beats_allow_it_within_the_tolerance() {
        // 120.01 stated, the beats at 120.00 over 12 beats: 0.01 BPM drifts 0.46 ms by the end.
        let beats: Vec<(i64, i64)> = (0..12).map(|n| (n, 100 + n * 500)).collect();
        let fit = fit_beats_stated(&beats, Bpm::try_from(12_001).unwrap()).unwrap();
        assert_eq!(fit.nano_bpm.get(), 120_010_000_000);
        assert!(reproduces(fit, &beats));
    }

    /// Where rekordbox puts a beat of the real lattice `grid`: its position moved by `noise_ns`
    /// (within ±0.25 ms), rounded half up to whole ms. Never more than 0.75 ms from the lattice.
    fn noisy_beats(grid: &BeatGrid, noise_ns: &[i64]) -> Vec<(i64, i64)> {
        noise_ns
            .iter()
            .enumerate()
            .map(|(n, d)| {
                let at = i128::from(grid.first_beat_ns())
                    + (n as i128) * NANO_PER_MINUTE / i128::from(grid.nano_bpm().get())
                    + i128::from(*d);
                (n as i64, (at + 500_000).div_euclid(NS_PER_MS) as i64)
            })
            .collect()
    }

    /// The beats of a real lattice as rekordbox has them: the anchor in picoseconds and the tempo
    /// in trillionths of a BPM (a thousand times finer than the units of the grid), each beat
    /// rounded half up to whole ms, or floored.
    fn real_beats(first_ps: i128, tempo_pbpm: i128, count: i64, floored: bool) -> Vec<(i64, i64)> {
        (0..count)
            .map(|n| {
                // position in ps is A + n·60e24/ν (ps and pBPM); ms is that over 10^9.
                let x = first_ps * tempo_pbpm + i128::from(n) * 60_000_000_000_000_000_000_000_000;
                let per_ms = 1_000_000_000 * tempo_pbpm;
                let ms = if floored {
                    x.div_euclid(per_ms)
                } else {
                    (2 * x + per_ms).div_euclid(2 * per_ms)
                };
                (n, ms as i64)
            })
            .collect()
    }

    /// A real tempo that rounds to `centi` hundredths: `±0.00499999…` BPM of it, in pBPM.
    fn real_tempo(centi: u32, offset_pbpm: i128) -> i128 {
        i128::from(centi) * 10_000_000_000 + offset_pbpm
    }

    #[test]
    fn a_perfect_whole_tempo_gets_a_whole_ms_anchor_and_that_tempo() {
        // 120 BPM from 100 ms.
        let beats: Vec<(i64, i64)> = (0..64).map(|n| (n, 100 + n * 500)).collect();
        let fit = fit_beats_stated(&beats, Bpm::from_u32(120).unwrap()).unwrap();
        assert_eq!(fit.nano_bpm.get(), 120_000_000_000);
        assert_eq!(fit.first_beat_ns % 1_000_000, 0, "a whole ms is feasible");
        assert!(reproduces(fit, &beats));
    }

    #[test]
    fn without_a_stated_tempo_the_exact_interval_is_searched() {
        let beats: Vec<(i64, i64)> = (0..64).map(|n| (n, 100 + n * 500)).collect();
        let fit = fit_beats(&beats).unwrap();
        assert!(reproduces(fit, &beats));
        assert!(
            (fit.nano_bpm.get() as i64 - 120_000_000_000).abs() < 1_000_000_000,
            "{fit:?}"
        );
    }

    #[test]
    fn a_lattice_at_another_hundredth_than_the_stated_one_is_at_the_tempo_the_beats_have() {
        // Beats at 120 BPM over 300 beats cannot be at 120.05 (it drifts 62 ms): the beats
        // decide the tempo, the stated one is a label.
        let beats: Vec<(i64, i64)> = (0..300).map(|n| (n, n * 500)).collect();
        let fit = fit_beats_stated(&beats, Bpm::try_from(12_005).unwrap()).unwrap();
        assert!(reproduces(fit, &beats));
        assert_eq!(fit.nano_bpm.to_bpm().as_hundredths(), 12_000);
    }

    #[test]
    fn the_real_tempo_may_be_anywhere_that_rounds_to_the_stated_one() {
        // Rekordbox's real 81.2166 BPM, stated as 81.22: the lattice is at the real one.
        let real = lattice(520_000_000, 81_216_600_000);
        let beats = beats_of(&real, 363);
        let fit = fit_beats_stated(&beats, Bpm::try_from(8_122).unwrap()).unwrap();
        assert!(reproduces(fit, &beats));
        assert_eq!(fit.nano_bpm.to_bpm().as_hundredths(), 8_122);
        // Not 81.22 itself: that drifts 11 ms by the end.
        assert_ne!(fit.nano_bpm.get(), 81_220_000_000);
    }

    #[test]
    fn no_beats_and_one_beat_with_no_tempo_are_not_a_lattice() {
        assert!(fit_beats(&[]).is_err());
        assert!(fit_beats(&[(0, 100)]).is_err());
        assert!(fit_beats(&[(3, 100), (3, 100)]).is_err());
        // With a stated tempo one beat is a lattice.
        let one = fit_beats_stated(&[(0, 100)], Bpm::from_u32(120).unwrap()).unwrap();
        assert!(reproduces(one, &[(0, 100)]));
        // Two beats at one index that disagree by a ms or more are not.
        let torn = fit_beats_stated(&[(0, 100), (0, 102)], Bpm::from_u32(120).unwrap());
        assert_eq!(torn.unwrap_err().worst_ms(), Some(1.0));
        // Nor is a list beyond what the arithmetic holds.
        assert!(fit_beats(&[(0, 0), (1, MAX_INPUT + 1)]).is_err());
    }

    #[test]
    fn a_jump_of_two_ms_is_not_constant_and_names_the_beat() {
        let mut beats: Vec<(i64, i64)> = (0..40).map(|n| (n, n * 500)).collect();
        beats[20].1 += 2;
        let err = fit_beats(&beats).unwrap_err();
        assert!(err.worst_ms().is_some_and(|ms| ms > 0.75), "{err:?}");
        assert!(beats.iter().any(|b| b.0 == err.worst_index));
    }

    /// The regression seed that a ±8 µBPM search (in the old µs/µBPM units) missed: 932 beats (an ordinary track), the
    /// generating anchor exactly half a ms from a whole ms, on the edge of the rounding. The exact
    /// tempo interval has the generating tempo in it, so it is found.
    #[test]
    fn a_932_beat_lattice_with_its_anchor_on_a_half_ms_is_constant_and_reproduced() {
        let beats = beats_of(&lattice(2_333_500_000, 143_083_281_000), 932);
        let fit = fit_beats(&beats).unwrap();
        assert!(reproduces(fit, &beats));
    }

    /// A 2.5 h mix at 130 BPM, 19 500 beats, rounded half up and floored to whole ms as rekordbox
    /// may: constant, and every beat reproduced.
    #[test]
    fn a_two_and_a_half_hour_mix_is_constant_and_reproduced() {
        for (anchor_ns, name) in [
            (1_234_567_000, "rounded"),
            (1_234_567_000 - 500_000, "floored"),
        ] {
            let beats = beats_of(&lattice(anchor_ns, 130_000_123_456), 19_500);
            let fit = fit_beats(&beats).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert!(reproduces(fit, &beats), "{name}");
            // And with the stated tempo, as a stick has it.
            let stated = fit_beats_stated(&beats, Bpm::try_from(13_000).unwrap()).unwrap();
            assert!(reproduces(stated, &beats), "{name}, stated");
        }
    }

    /// Real lattices (tempo and anchor a thousand times finer than the units), the ordinary
    /// long mixes: 20 000 beats (2.5 h at 130 BPM) and 30 000 (2.9 h at 175 BPM), rounded and
    /// floored as rekordbox does, fixed values. Measured: the tempos that reproduce such a list
    /// are a strip a few nBPM wide, so whole nBPM and whole ns hold it (ADR-069 §4).
    #[test]
    fn real_lattices_of_twenty_and_thirty_thousand_beats_are_constant_and_reproduced() {
        let cases = [
            (
                20_000,
                real_tempo(13_000, 3_123_456_789),
                1_234_567_891_234_i128,
            ),
            (
                20_000,
                real_tempo(13_000, -4_987_654_321),
                2_000_000_000_001,
            ),
            (30_000, real_tempo(17_500, 2_468_135_791), 987_654_321_098),
            (
                30_000,
                real_tempo(17_500, -1_357_924_680),
                3_141_592_653_589,
            ),
        ];
        for (count, tempo, first_ps) in cases {
            for floored in [false, true] {
                let beats = real_beats(first_ps, tempo, count, floored);
                let stated =
                    Bpm::try_from(((tempo + 5_000_000_000) / 10_000_000_000) as u32).unwrap();
                let fit = fit_beats_stated(&beats, stated);
                assert!(
                    fit.is_ok(),
                    "{count} beats at {tempo} pBPM, floored {floored}: {fit:?}"
                );
                let fit = fit.unwrap();
                assert!(
                    reproduces(fit, &beats),
                    "{count} beats at {tempo} pBPM, floored {floored}"
                );
                assert_eq!(fit.nano_bpm.to_bpm(), stated);
            }
        }
    }

    #[test]
    fn a_missing_beat_is_just_not_listed() {
        let beats: Vec<(i64, i64)> = (0..40).filter(|n| *n != 7).map(|n| (n, n * 500)).collect();
        assert!(reproduces(fit_beats(&beats).unwrap(), &beats));
    }

    #[test]
    fn beats_that_run_backwards_or_stand_still_have_no_tempo() {
        // Later beats earlier in time: the beat length would be negative.
        for reach in [ON_THE_MS, WITHIN_TOLERANCE] {
            assert_eq!(
                feasible_nano(&[(0, 10), (1, 0)], (MIN_NANO, MAX_NANO), reach),
                None
            );
            // Two beats on one ms: a beat length under 2 ms is a tempo above the allowed ones.
            assert_eq!(
                feasible_nano(&[(0, 0), (1, 0)], (MIN_NANO, MAX_NANO), reach),
                None
            );
        }
        assert!(fit_beats(&[(0, 10), (1, 0)]).is_err());
        assert!(fit_beats(&[(0, 0), (1, 0)]).is_err());
    }

    #[test]
    fn a_lattice_too_long_for_whole_units_is_declined_with_a_distance() {
        // Two beats 2·10^9 beats apart (some 29 years at 130 BPM): the strip of tempos within
        // 0.75 ms of both is a few tenths of an nBPM wide, so most such lists have no whole
        // nBPM, and no grid.
        let first = 923_076_923_077;
        let declined: Vec<i64> = (0..40)
            .map(|k| first + k)
            .filter(|&t| {
                let beats = [(0, 0), (2_000_000_000, t)];
                let points = distinct_beats(&beats).unwrap();
                let none = feasible_nano(&points, (MIN_NANO, MAX_NANO), WITHIN_TOLERANCE).is_none();
                let err = fit_beats(&beats);
                assert_eq!(none, err.is_err(), "{t}");
                if let Err(err) = err {
                    assert_eq!(err.reason, Reason::NotRepresentable, "{t}");
                }
                none
            })
            .collect();
        assert!(
            !declined.is_empty(),
            "some of 40 lists are thinner than a unit"
        );
        assert!(declined.len() < 40, "and some are not");
    }

    /// `min over a < b of (yᵦ + raise − yₐ) / (nᵦ − nₐ)`, over every pair: the O(N²) definition
    /// that `min_slope_to_raised` finds with hulls.
    fn brute_min_slope(points: &[(i64, i64)], raise: i64) -> Option<Fraction> {
        let mut best: Option<Fraction> = None;
        for (i, &(na, ya)) in points.iter().enumerate() {
            for &(nb, yb) in &points[i + 1..] {
                let slope = Fraction {
                    num: i128::from(yb + raise - ya),
                    den: i128::from(nb - na),
                };
                if best.is_none_or(|b| slope.less_than(b)) {
                    best = Some(slope);
                }
            }
        }
        best
    }

    /// The whole nBPM some real lattice reproduces as near as `reach`, from the definition: for
    /// each pair the beat length is in `[(Δt − 2r)/Δn, (Δt + 2r)/Δn]` (ns; open when
    /// half open), so `ν = 60e18/P` is at least `60e18·Δn/(Δt + 2r)` and at most
    /// `60e18·Δn/(Δt − 2r)` (no hull, one bound per pair).
    fn brute_feasible_nano(
        points: &[(i64, i64)],
        band: (u64, u64),
        reach: Reach,
    ) -> Option<(i128, i128)> {
        let (mut low, mut high) = (i128::from(band.0), i128::from(band.1));
        let window = 2 * reach.ns;
        let strict = i128::from(reach.half_open);
        for (i, &(na, ta)) in points.iter().enumerate() {
            for &(nb, tb) in &points[i + 1..] {
                let (dn, dt) = (i128::from(nb - na), i128::from(tb - ta) * NS_PER_MS);
                let scaled = NANO_PER_MINUTE * dn;
                if dt + window <= 0 {
                    return None; // a beat length of at most 0 ns
                }
                low = low.max(
                    ceil_div(scaled, dt + window)
                        + strict * i128::from(scaled % (dt + window) == 0),
                );
                if dt - window > 0 {
                    high = high.min(
                        scaled.div_euclid(dt - window)
                            - strict * i128::from(scaled % (dt - window) == 0),
                    );
                }
            }
        }
        (low <= high).then_some((low, high))
    }

    /// Whether some real anchor puts every beat as near as `reach` says at the tempo `nano`,
    /// from the definition and nothing else (no hulls, no pair bounds): the anchors that fit a
    /// beat are `[T·ν − n·60e18 − rν, T·ν − n·60e18 + rν]` (the late edge out when half open),
    /// and the beats share one when the widest-apart residuals are within `2rν`.
    fn lattice_exists(points: &[(i64, i64)], nano: i128, reach: Reach) -> bool {
        let residuals = points
            .iter()
            .map(|&(n, t)| i128::from(t) * NS_PER_MS * nano - i128::from(n) * NANO_PER_MINUTE);
        let (Some(low), Some(high)) = (residuals.clone().min(), residuals.max()) else {
            return false;
        };
        let window = 2 * reach.ns * nano;
        if reach.half_open {
            high - low < window
        } else {
            high - low <= window
        }
    }

    fn same_fraction(a: Option<Fraction>, b: Option<Fraction>) -> bool {
        fn reduced(f: Fraction) -> (i128, i128) {
            let (mut x, mut y) = (f.num.abs(), f.den);
            while y != 0 {
                (x, y) = (y, x % y);
            }
            let gcd = x.max(1);
            (f.num / gcd, f.den / gcd)
        }
        a.map(reduced) == b.map(reduced)
    }

    #[test]
    fn a_pair_running_backwards_leaves_no_tempo_before_the_lower_bound_is_looked_at() {
        // The flattest raised slope is (0 + 1 - 10) / 1 = -9: no positive beat length.
        let points = [(0, 10), (1, 0)];
        assert_eq!(
            min_slope_to_raised(&points, 1).map(|f| (f.num, f.den)),
            Some((-9, 1))
        );
        assert_eq!(
            feasible_nano(&points, (MIN_NANO, MAX_NANO), WITHIN_TOLERANCE),
            None
        );
    }

    #[test]
    fn a_normal_lattice_is_bounded_from_both_sides() {
        // Beats 0 and 10 at 0 and 5000 ms: on the very ms the beat length is in (499.9, 500.1)
        // ms, so the tempo is in (6e13 / 500.1, 6e13 / 499.9) nBPM, as whole units
        // 119_976_004_800..=120_024_004_800.
        assert_eq!(
            feasible_nano(&[(0, 0), (10, 5000)], (MIN_NANO, MAX_NANO), ON_THE_MS),
            Some((119_976_004_800, 120_024_004_800))
        );
        // With ±0.75 ms the beat length is in [499.85, 500.15] ms, so the tempo is in
        // [60e18 / 500.15e6, 60e18 / 499.85e6] nBPM, as whole units
        // 119_964_010_797..=120_036_010_803.
        assert_eq!(
            feasible_nano(
                &[(0, 0), (10, 5000)],
                (MIN_NANO, MAX_NANO),
                WITHIN_TOLERANCE
            ),
            Some((119_964_010_797, 120_036_010_803))
        );
    }

    #[test]
    fn the_reduced_form_makes_equal_fractions_compare_equal() {
        let half = Some(Fraction { num: 1, den: 2 });
        assert!(same_fraction(half, Some(Fraction { num: 3, den: 6 })));
        assert!(!same_fraction(half, Some(Fraction { num: 1, den: 3 })));
        assert!(!same_fraction(half, None));
        assert!(same_fraction(None, None));
    }

    /// Beat numbers: a distinct, ascending subset of `0..80` of 2 to 40 beats.
    fn beat_numbers() -> impl Strategy<Value = Vec<i64>> {
        prop::collection::btree_set(0i64..80, 2..=40).prop_map(|s| s.into_iter().collect())
    }

    proptest! {
        /// The hull routines against the pairs: on lattices with ±3 ms of noise, on exact
        /// lattices (collinear points, many ties), and on lists of a few small values (the
        /// degenerate shapes), `min_slope_to_raised` and `feasible_nano` equal the O(N²) definition.
        #[test]
        fn the_hulls_equal_the_pair_by_pair_definition_on_noisy_lattices(
            numbers in beat_numbers(),
            first in 0i64..5_000,
            beat in 200i64..900,
            noise in prop::collection::vec(-3i64..=3, 40),
            noisy in 0u8..4,
        ) {
            // noisy 0 is an exact lattice (collinear), 1..3 add noise of ±noisy ms at most.
            let points: Vec<(i64, i64)> = numbers
                .iter()
                .zip(noise.iter().cycle())
                .map(|(&n, &d)| (n, first + n * beat + d.clamp(-i64::from(noisy), i64::from(noisy))))
                .collect();
            for raise in [1, 2, 1_500] {
                prop_assert!(same_fraction(min_slope_to_raised(&points, raise), brute_min_slope(&points, raise)));
            }
            let negated: Vec<(i64, i64)> = points.iter().map(|&(n, t)| (n, -t)).collect();
            prop_assert!(same_fraction(min_slope_to_raised(&negated, 1), brute_min_slope(&negated, 1)));
            for band in [(MIN_NANO, MAX_NANO), (110_000_000_000, 130_000_000_000)] {
                for reach in [ON_THE_MS, WITHIN_TOLERANCE] {
                    let found = feasible_nano(&points, band, reach);
                    prop_assert_eq!(found, brute_feasible_nano(&points, band, reach));
                    // And from the definition by rationals, at the edges of the interval.
                    if let Some((low, high)) = found {
                        prop_assert!(lattice_exists(&points, low, reach), "at low");
                        prop_assert!(lattice_exists(&points, high, reach), "at high");
                        if low > i128::from(band.0) {
                            prop_assert!(!lattice_exists(&points, low - 1, reach), "below low");
                        }
                        if high < i128::from(band.1) {
                            prop_assert!(!lattice_exists(&points, high + 1, reach), "above high");
                        }
                    }
                }
            }
        }

        #[test]
        fn the_hulls_equal_the_pair_by_pair_definition_on_ties_and_small_values(
            numbers in prop::collection::btree_set(0i64..8, 2..=8),
            times in prop::collection::vec(0i64..5, 8),
        ) {
            let points: Vec<(i64, i64)> = numbers
                .iter()
                .zip(times.iter())
                .map(|(&n, &t)| (n, t))
                .collect();
            prop_assert!(same_fraction(min_slope_to_raised(&points, 1), brute_min_slope(&points, 1)));
            let negated: Vec<(i64, i64)> = points.iter().map(|&(n, t)| (n, -t)).collect();
            prop_assert!(same_fraction(min_slope_to_raised(&negated, 1), brute_min_slope(&negated, 1)));
            for reach in [ON_THE_MS, WITHIN_TOLERANCE] {
                prop_assert_eq!(
                    feasible_nano(&points, (MIN_NANO, MAX_NANO), reach),
                    brute_feasible_nano(&points, (MIN_NANO, MAX_NANO), reach)
                );
            }
        }
    }

    proptest! {
        /// A lattice's beats, rounded half up as `beat_ms` has them, are constant, and the fit
        /// reproduces every one.
        #[test]
        fn a_rounded_lattice_is_constant_and_reproduced(
            first_ns in 0i64..5_000_000_000,
            nano in 60_000_000_000u64..=200_000_000_000,
            count in 2i64..=2_000,
        ) {
            let beats = beats_of(&lattice(first_ns, nano), count);
            let fit = fit_beats(&beats);
            prop_assert!(fit.is_ok(), "{first_ns} {nano} {count}: {fit:?}");
            prop_assert!(reproduces(fit.unwrap(), &beats));
        }

        /// The same for beats floored to whole ms: `floor(x)` is `round_half_up(x - 0.5 ms)`.
        #[test]
        fn a_floored_lattice_is_constant_and_reproduced(
            first_ns in 0i64..5_000_000_000,
            nano in 60_000_000_000u64..=200_000_000_000,
            count in 2i64..=2_000,
        ) {
            let exact = lattice(first_ns - 500_000, nano);
            let beats = beats_of(&exact, count);
            let fit = fit_beats(&beats);
            prop_assert!(fit.is_ok(), "{first_ns} {nano} {count}: {fit:?}");
            prop_assert!(reproduces(fit.unwrap(), &beats));
        }

        /// The ordinary case: a real lattice, tempo and anchor a thousand times finer than the
        /// units (so no whole-unit lattice generated the beats), 120–175 BPM, rounded or floored
        /// as rekordbox does, up to 2 000 beats. Constant, at the stated hundredth, every beat
        /// reproduced.
        #[test]
        fn a_real_lattice_is_constant_and_reproduced(
            first_ps in 0i128..5_000_000_000_000,
            centi in 12_000u32..=17_500,
            offset in -4_999_999_999i128..=4_999_999_999,
            count in 2i64..=2_000,
            floored in any::<bool>(),
        ) {
            let tempo = real_tempo(centi, offset);
            let beats = real_beats(first_ps, tempo, count, floored);
            let stated = Bpm::try_from(centi).unwrap();
            let fit = fit_beats_stated(&beats, stated);
            prop_assert!(fit.is_ok(), "{first_ps} {tempo} {count} {floored}: {fit:?}");
            let fit = fit.unwrap();
            // A lattice rounded or floored to the ms is reproduced on the ms, always. The
            // stated tempo breaks the tie; where it does not fit on the ms the beats' own
            // tempo may round to the next hundredth.
            prop_assert!(reproduces(fit, &beats));
            if count >= 300 {
                prop_assert!(fit.nano_bpm.to_bpm().as_hundredths().abs_diff(centi) <= 1);
            }
        }

        /// Whenever the fit says constant it is right about every beat: it never names a lattice
        /// that moves a beat, whatever the beats are.
        #[test]
        fn a_fit_never_moves_a_beat(
            noise in prop::collection::vec(-2i64..=2, 2..120),
            nano in 60_000_000_000u64..=200_000_000_000,
        ) {
            let base = lattice(250_000_000, nano);
            let beats: Vec<(i64, i64)> = noise
                .iter()
                .enumerate()
                .map(|(n, d)| (n as i64, base.beat_ms(n as i64) + d))
                .collect();
            if let Ok(fit) = fit_beats(&beats) {
                prop_assert!(within_tolerance(fit, &beats));
            }
        }

        /// A tempo step is variable: two sections of a different beat length.
        #[test]
        fn a_tempo_step_is_variable(
            first in 0i64..10_000,
            beat in 300i64..800,
            step in 1i64..20,
            before in 20i64..80,
            after in 20i64..80,
        ) {
            let mut beats: Vec<(i64, i64)> = (0..before).map(|n| (n, first + n * beat)).collect();
            let turn = first + (before - 1) * beat;
            beats.extend((1..=after).map(|k| (before - 1 + k, turn + k * (beat + step))));
            prop_assert!(fit_beats(&beats).is_err());
        }

        /// A 2 ms jump or more, anywhere inside a perfect list, is variable.
        #[test]
        fn a_jump_of_two_ms_or_more_is_variable(
            beat in 300i64..800,
            count in 12i64..80,
            at in 3i64..9,
            jump in prop_oneof![2i64..40, -40i64..=-2],
        ) {
            let mut beats: Vec<(i64, i64)> = (0..count).map(|n| (n, 1_000 + n * beat)).collect();
            for b in &mut beats[at as usize..] {
                b.1 += jump;
            }
            prop_assert!(fit_beats(&beats).is_err(), "{jump} at {at} of {count}");
        }

        /// Per-beat noise of up to ±0.25 ms around the rounding (so up to 0.75 ms from the
        /// lattice) is still one constant grid, at the stated tempo or the beats' own.
        #[test]
        fn a_lattice_with_noise_around_the_rounding_is_constant(
            first_ns in 0i64..5_000_000_000,
            nano in 60_000_000_000u64..=200_000_000_000,
            noise in prop::collection::vec(-250_000i64..=250_000, 2..600),
            stated_off in -80i64..=80,
        ) {
            let grid = lattice(first_ns, nano);
            let beats = noisy_beats(&grid, &noise);
            let fit = fit_beats(&beats);
            prop_assert!(fit.is_ok(), "{first_ns} {nano}: {fit:?}");
            prop_assert!(within_tolerance(fit.unwrap(), &beats));
            // Whatever a rekordbox stated (the hundredth, or one off by up to 0.08 BPM), the
            // beats decide.
            let centi = (nano / 10_000_000) as i64 + stated_off;
            if let Ok(stated) = Bpm::try_from(centi as u32) {
                let fit = fit_beats_stated(&beats, stated);
                prop_assert!(fit.is_ok(), "{first_ns} {nano} {stated:?}: {fit:?}");
                prop_assert!(within_tolerance(fit.unwrap(), &beats));
            }
        }

        /// One beat 2 ms or more off an otherwise perfect list is not noise.
        #[test]
        fn a_single_beat_two_ms_off_is_variable(
            beat in 300i64..800,
            count in 12i64..80,
            at in 5i64..7,
            jump in prop_oneof![2i64..40, -40i64..=-2],
        ) {
            let mut beats: Vec<(i64, i64)> = (0..count).map(|n| (n, 1_000 + n * beat)).collect();
            beats[at as usize].1 += jump;
            prop_assert!(fit_beats(&beats).is_err(), "{jump} at {at} of {count}");
        }

        /// The canonical form is stable: the beats of the fit, listed from any beat number, give
        /// a lattice that reproduces them.
        #[test]
        fn the_canonical_form_is_stable_when_fed_back_in(
            first_ns in 0i64..5_000_000_000,
            nano in 60_000_000_000u64..=200_000_000_000,
            count in 2i64..=300,
            from in 0i64..64,
        ) {
            let beats = beats_of(&lattice(first_ns, nano), count);
            let once = fit_beats(&beats).unwrap();
            let moved: Vec<(i64, i64)> = (from..from + count)
                .map(|n| (n, once.into_grid(bar()).beat_ms(n - from)))
                .collect();
            let again = fit_beats(&moved).unwrap();
            prop_assert!(reproduces(again, &moved));
        }

        /// When the stated tempo and a whole-ms anchor reproduce every beat (they generated
        /// them), they are what the fit returns: the one whole ms in the feasible anchors.
        #[test]
        fn the_stated_tempo_and_a_whole_ms_anchor_win_when_they_are_feasible(
            first_ms in 0i64..5_000,
            centi in 6_000u32..=20_000,
            count in 2i64..=400,
        ) {
            let stated = Bpm::try_from(centi).unwrap();
            let generated = lattice(first_ms * 1_000_000, NanoBpm::from(stated).get());
            let beats = beats_of(&generated, count);
            let fit = fit_beats_stated(&beats, stated).unwrap();
            prop_assert_eq!(fit.nano_bpm, NanoBpm::from(stated));
            prop_assert_eq!(fit.first_beat_ns % 1_000_000, 0);
            prop_assert_eq!(fit.first_beat_ns, first_ms * 1_000_000);
        }
    }
}

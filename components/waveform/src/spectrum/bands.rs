//! The band table of the spectrum (ADR-054 §1.1): 28 ISO third-octave bands, fixed by the
//! format version.

use std::f64::consts::{PI, SQRT_2, TAU};

use crate::filter::MAX_CUTOFF_OF_RATE;
use crate::SampleRate;

/// Bands in an entry.
pub const BAND_COUNT: usize = 28;

/// The ISO nominal centre of each band (Hz), the labels of the table.
pub const NOMINAL_HZ: [f64; BAND_COUNT] = [
    31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0,
    800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0,
    10_000.0, 12_500.0, 16_000.0,
];

/// How many entries each band's plane is shifted earlier to undo its filter's group delay
/// (version 1 of the format). It is [`Band::group_delay_seconds`] times 150, rounded; a test
/// holds the two together.
pub const SHIFT_ENTRIES: [u8; BAND_COUNT] = [
    2, 7, 6, 5, 4, 3, 2, 2, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// `10^(1/20)`: the ratio of a third-octave band's edge to its centre.
const THIRD_OCTAVE_HALF_WIDTH: f64 = 1.122_018_454_301_963_3;

/// The exponent of the exact centres: `fc(n) = 1000 * 10^(n / 10)`, `n = index - 15`.
const FIRST_N: i32 = -15;

/// One of the [`BAND_COUNT`] bands, by index (0 is the lowest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Band(u8);

impl Band {
    pub fn new(index: usize) -> Option<Self> {
        (index < BAND_COUNT).then_some(Self(index as u8))
    }

    /// Every band, lowest first.
    pub fn all() -> impl Iterator<Item = Band> {
        (0..BAND_COUNT as u8).map(Band)
    }

    pub fn index(self) -> usize {
        usize::from(self.0)
    }

    /// The ISO nominal centre (the label).
    pub fn nominal_hz(self) -> f64 {
        NOMINAL_HZ[self.index()]
    }

    /// The exact centre: `1000 * 10^(n/10)`.
    pub fn centre_hz(self) -> f64 {
        1000.0 * 10f64.powf(f64::from(FIRST_N + i32::from(self.0)) / 10.0)
    }

    /// The third-octave width around the centre, `fc * 10^(-1/20)` to `fc * 10^(1/20)`; the
    /// open bands (0 and 27) use the same width.
    pub fn nominal_span_hz(self) -> (f64, f64) {
        let centre = self.centre_hz();
        (
            centre / THIRD_OCTAVE_HALF_WIDTH,
            centre * THIRD_OCTAVE_HALF_WIDTH,
        )
    }

    /// The lower edge, `fc * 10^(-1/20)`; `None` for band 0, which is open downwards.
    pub fn low_edge_hz(self) -> Option<f64> {
        (self.index() > 0).then(|| self.nominal_span_hz().0)
    }

    /// The upper edge, `fc * 10^(1/20)`; `None` for the last band, which is open upwards.
    pub fn high_edge_hz(self) -> Option<f64> {
        (self.index() + 1 < BAND_COUNT).then(|| self.nominal_span_hz().1)
    }

    /// The group delay of the band's filter at its centre, in seconds (analytic).
    ///
    /// - An inner band is a 4th-order Butterworth band-pass of width `bw`: `sqrt 2 / (pi bw)`.
    /// - Band 0 is a 4th-order Butterworth low-pass at its upper edge `fh`:
    ///   `1 / (sin(pi/8) 2 pi fh)`.
    /// - The last band is a high-pass; its delay in the passband is taken as zero.
    pub fn group_delay_seconds(self) -> f64 {
        match (self.low_edge_hz(), self.high_edge_hz()) {
            (Some(low), Some(high)) => SQRT_2 / (PI * (high - low)),
            (None, Some(high)) => 1.0 / ((PI / 8.0).sin() * TAU * high),
            _ => 0.0,
        }
    }

    /// How many entries the band's plane is shifted earlier: [`SHIFT_ENTRIES`].
    pub fn shift_entries(self) -> usize {
        usize::from(SHIFT_ENTRIES[self.index()])
    }

    /// What the band is at `rate`: a band at or above 0.45 of the rate is silent, one that
    /// straddles it is capped there.
    pub(crate) fn plan(self, rate: SampleRate) -> Plan {
        let limit = f64::from(rate.get()) * MAX_CUTOFF_OF_RATE;
        match (self.low_edge_hz(), self.high_edge_hz()) {
            (None, Some(high)) => Plan::LowPass {
                cutoff_hz: high.min(limit),
            },
            (Some(low), Some(high)) if low < limit => Plan::BandPass {
                low_hz: low,
                high_hz: high.min(limit),
            },
            (Some(low), None) if low < limit => Plan::HighPass { cutoff_hz: low },
            _ => Plan::Silent,
        }
    }
}

/// The largest [`Band::shift_entries`]: how far past the end the filters are run.
pub fn max_shift_entries() -> usize {
    Band::all().map(Band::shift_entries).max().unwrap_or(0)
}

/// The filter a band needs at a given rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Plan {
    Silent,
    LowPass { cutoff_hz: f64 },
    BandPass { low_hz: f64, high_hz: f64 },
    HighPass { cutoff_hz: f64 },
}

impl Plan {
    /// The highest frequency the filter passes, or `None` for a high-pass (which needs the
    /// full rate).
    pub(crate) fn top_hz(&self) -> Option<f64> {
        match *self {
            Plan::LowPass { cutoff_hz } => Some(cutoff_hz),
            Plan::BandPass { high_hz, .. } => Some(high_hz),
            Plan::Silent | Plan::HighPass { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::rate;
    use crate::PER_SECOND;

    #[test]
    fn there_are_28_bands_from_31_5_hz_to_16_khz() {
        assert_eq!(Band::all().count(), BAND_COUNT);
        assert_eq!(Band::new(0).unwrap().nominal_hz(), 31.5);
        assert_eq!(Band::new(27).unwrap().nominal_hz(), 16_000.0);
        assert!(Band::new(BAND_COUNT).is_none());
    }

    #[test]
    fn the_exact_centres_are_the_nominal_labels_within_two_percent() {
        for band in Band::all() {
            let ratio = band.centre_hz() / band.nominal_hz();
            assert!((ratio - 1.0).abs() < 0.02, "{} {ratio}", band.index());
        }
        assert!((Band::new(15).unwrap().centre_hz() - 1000.0).abs() < 1e-9);
    }

    #[test]
    fn the_outer_edges_are_the_adr_values_and_the_bands_tile_the_axis() {
        let first = Band::new(0).unwrap();
        let last = Band::new(27).unwrap();
        assert!(first.low_edge_hz().is_none());
        assert!((first.high_edge_hz().unwrap() - 35.5).abs() < 0.05);
        assert!((last.low_edge_hz().unwrap() - 14_100.0).abs() < 50.0);
        assert!(last.high_edge_hz().is_none());
        for pair in Band::all().collect::<Vec<_>>().windows(2) {
            let (below, above) = (pair[0], pair[1]);
            // A third of an octave per band: the next band starts where this one ends.
            let edge = below.high_edge_hz().unwrap();
            assert!((above.low_edge_hz().unwrap() / edge - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn the_half_width_constant_is_ten_to_the_one_twentieth() {
        assert!((THIRD_OCTAVE_HALF_WIDTH - 10f64.powf(0.05)).abs() < 1e-15);
        let (low, high) = Band::new(15).unwrap().nominal_span_hz();
        assert!((low * high - 1000.0 * 1000.0).abs() < 1e-6);
        // The open bands have the same width, just no edge on the open side.
        let (low0, _) = Band::new(0).unwrap().nominal_span_hz();
        assert!(low0 < 31.6 && Band::new(0).unwrap().low_edge_hz().is_none());
    }

    #[test]
    fn the_pinned_shift_table_is_the_analytic_group_delay_in_entries_rounded() {
        let analytic: Vec<f64> = Band::all()
            .map(|band| (band.group_delay_seconds() * f64::from(PER_SECOND)).round())
            .collect();
        let pinned: Vec<f64> = SHIFT_ENTRIES.iter().map(|s| f64::from(*s)).collect();
        assert_eq!(pinned, analytic);
    }

    #[test]
    fn the_shift_of_the_63_hz_band_is_a_few_entries_and_falls_with_frequency() {
        let shift = |i| Band::new(i).unwrap().shift_entries();
        assert_eq!(shift(3), 5);
        assert_eq!(shift(15), 0);
        assert_eq!(shift(27), 0);
        for i in 1..BAND_COUNT - 1 {
            assert!(shift(i) >= shift(i + 1), "{i}");
        }
        assert_eq!(max_shift_entries(), shift(1));
    }

    #[test]
    fn a_band_at_or_above_0_45_of_the_rate_is_silent_and_a_straddling_one_is_capped() {
        // 8 kHz: the limit is 3600 Hz. Band 21 (4 kHz, from 3.56 kHz) straddles it, 22 is above.
        let plan = |i: usize| Band::new(i).unwrap().plan(rate(8000));
        assert!(matches!(plan(20), Plan::BandPass { high_hz, .. } if high_hz < 3600.0));
        let straddling = plan(21);
        assert!(matches!(
            straddling,
            Plan::BandPass { low_hz, high_hz } if low_hz < 3600.0 && high_hz == 3600.0
        ));
        assert_eq!(plan(22), Plan::Silent);
        assert_eq!(plan(27), Plan::Silent);
        assert!(matches!(plan(0), Plan::LowPass { .. }));
    }

    #[test]
    fn the_layout_does_not_depend_on_the_rate_at_normal_rates() {
        for hz in [44_100u32, 48_000, 96_000] {
            let high = Band::new(27).unwrap().plan(rate(hz));
            assert!(matches!(high, Plan::HighPass { .. }));
            let low = Band::new(0).unwrap().plan(rate(hz));
            assert!(matches!(low, Plan::LowPass { .. }));
        }
    }
}

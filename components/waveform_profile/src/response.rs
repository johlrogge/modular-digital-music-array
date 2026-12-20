//! The power response `|H(f)|^2` of a display band's shape (ADR-054 §3.1).

use crate::model::{Hz, Shape, Slope};

impl Slope {
    /// `|H|^2` of the low-pass at `x = f / corner`.
    ///
    /// Butterworth of order n: `1 / (1 + x^2n)`. Linkwitz-Riley is two Butterworth filters
    /// in series (12 dB/oct: two of order 1, 24 dB/oct: two of order 2), so its power is the
    /// square of theirs: a quarter (-6 dB) at the corner.
    fn low_pass_power(self, x: f64) -> f64 {
        let butterworth = |order: i32| 1.0 / (1.0 + x.powi(2 * order));
        match self {
            Slope::Bw6 => butterworth(1),
            Slope::Bw12 => butterworth(2),
            Slope::Bw18 => butterworth(3),
            Slope::Bw24 => butterworth(4),
            Slope::Lr12 => butterworth(1).powi(2),
            Slope::Lr24 => butterworth(2).powi(2),
        }
    }
}

fn low_pass(f: f64, corner: Hz, slope: Slope) -> f64 {
    slope.low_pass_power(f / corner.get())
}

/// The high-pass is the low-pass mirrored about the corner.
fn high_pass(f: f64, corner: Hz, slope: Slope) -> f64 {
    slope.low_pass_power(corner.get() / f)
}

impl Shape {
    /// `|H(f)|^2` at `f` Hz.
    pub(crate) fn power(&self, f: f64) -> f64 {
        match *self {
            Shape::LowPass { corner, slope } => low_pass(f, corner, slope),
            Shape::HighPass { corner, slope } => high_pass(f, corner, slope),
            Shape::BandPass { low, high, slope } => {
                high_pass(f, low, slope) * low_pass(f, high, slope)
            }
            Shape::Bell { centre, q } => {
                let detune = f / centre.get() - centre.get() / f;
                1.0 / (1.0 + q.get().powi(2) * detune * detune)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::QFactor;

    fn hz(v: f64) -> Hz {
        Hz::new(v).unwrap()
    }

    fn corner_power(slope: Slope) -> f64 {
        Shape::LowPass {
            corner: hz(1000.0),
            slope,
        }
        .power(1000.0)
    }

    #[test]
    fn butterworth_is_3_db_down_and_linkwitz_riley_6_db_down_at_the_corner() {
        for slope in [Slope::Bw6, Slope::Bw12, Slope::Bw18, Slope::Bw24] {
            assert!((corner_power(slope) - 0.5).abs() < 1e-12, "{slope:?}");
        }
        for slope in [Slope::Lr12, Slope::Lr24] {
            assert!((corner_power(slope) - 0.25).abs() < 1e-12, "{slope:?}");
        }
    }

    #[test]
    fn slopes_fall_by_their_decibels_per_octave_far_above_the_corner() {
        let db = |slope, f: f64| {
            10.0 * Shape::LowPass {
                corner: hz(100.0),
                slope,
            }
            .power(f)
            .log10()
        };
        for (slope, per_octave) in [
            (Slope::Bw6, 6.0),
            (Slope::Bw12, 12.0),
            (Slope::Bw18, 18.0),
            (Slope::Bw24, 24.0),
            (Slope::Lr12, 12.0),
            (Slope::Lr24, 24.0),
        ] {
            let drop = db(slope, 12_800.0) - db(slope, 25_600.0);
            assert!((drop - per_octave).abs() < 0.1, "{slope:?} {drop}");
        }
    }

    #[test]
    fn a_high_pass_mirrors_the_low_pass() {
        let lp = Shape::LowPass {
            corner: hz(500.0),
            slope: Slope::Lr24,
        };
        let hp = Shape::HighPass {
            corner: hz(500.0),
            slope: Slope::Lr24,
        };
        for k in [1.0, 1.5, 3.0, 10.0] {
            assert!((lp.power(500.0 * k) - hp.power(500.0 / k)).abs() < 1e-12);
        }
    }

    #[test]
    fn a_band_pass_is_the_product_of_its_edges() {
        let shape = Shape::BandPass {
            low: hz(200.0),
            high: hz(2500.0),
            slope: Slope::Bw12,
        };
        let f = 700.0;
        let expected = Shape::HighPass {
            corner: hz(200.0),
            slope: Slope::Bw12,
        }
        .power(f)
            * Shape::LowPass {
                corner: hz(2500.0),
                slope: Slope::Bw12,
            }
            .power(f);
        assert_eq!(shape.power(f), expected);
    }

    #[test]
    fn a_bell_is_one_at_its_centre_symmetric_in_log_frequency_and_half_at_its_q_edges() {
        let q = 2.0;
        let bell = Shape::Bell {
            centre: hz(1000.0),
            q: QFactor::new(q).unwrap(),
        };
        assert_eq!(bell.power(1000.0), 1.0);
        assert!((bell.power(2000.0) - bell.power(500.0)).abs() < 1e-12);
        // f/fc - fc/f = 1/q gives exactly one half.
        let f = 1000.0 * ((1.0 / q) + ((1.0 / q).powi(2) + 4.0).sqrt()) / 2.0;
        assert!((bell.power(f) - 0.5).abs() < 1e-12);
    }
}

//! Weights: how much of each narrow band goes to each display band (ADR-054 §3.2).

use waveform::spectrum::{Band, BAND_COUNT};

use crate::model::{Normalise, Profile};

/// Points inside a narrow band whose power responses are averaged.
pub const POINTS_PER_BAND: usize = 16;

/// `w[d][b]`: the weight of narrow band `b` in display band `d`. Always computed from a
/// [`Profile`], never stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Weights(Vec<[f32; BAND_COUNT]>);

impl Weights {
    /// One row per display band.
    pub fn rows(&self) -> &[[f32; BAND_COUNT]] {
        &self.0
    }

    pub fn display_bands(&self) -> usize {
        self.0.len()
    }
}

/// The frequencies a narrow band is sampled at: the midpoints of 16 equal log-spaced slices
/// between the edges of [`Band::nominal_span_hz`] (the open outer bands are sampled over the
/// same third-octave width).
fn sample_points(band: Band) -> impl Iterator<Item = f64> {
    let (low, high) = band.nominal_span_hz();
    (0..POINTS_PER_BAND)
        .map(move |k| low * (high / low).powf((k as f64 + 0.5) / POINTS_PER_BAND as f64))
}

impl Profile {
    /// The weights of this profile: the mean of `|H_d(f)|^2` over 16 log-spaced points inside
    /// each narrow band. In `Partition` mode each narrow band's weights are divided by their
    /// sum over the display bands, so they add up to 1 (a band the profile does not reach at
    /// all stays 0); in `Independent` mode the raw responses are kept.
    pub fn weights(&self) -> Weights {
        let mut rows: Vec<[f64; BAND_COUNT]> = self
            .bands()
            .iter()
            .map(|display| {
                let mut row = [0.0; BAND_COUNT];
                for band in Band::all() {
                    let sum: f64 = sample_points(band).map(|f| display.shape.power(f)).sum();
                    row[band.index()] = sum / POINTS_PER_BAND as f64;
                }
                row
            })
            .collect();
        if self.normalise() == Normalise::Partition {
            for b in 0..BAND_COUNT {
                let total: f64 = rows.iter().map(|row| row[b]).sum();
                if total > 0.0 {
                    for row in &mut rows {
                        row[b] /= total;
                    }
                }
            }
        }
        Weights(rows.into_iter().map(|row| row.map(|w| w as f32)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::builtins;
    use crate::model::{Colour, Curve, DisplayBand, Hz, ProfileId, Shape, Slope};

    fn display(shape: Shape) -> DisplayBand {
        DisplayBand {
            name: "b".into(),
            colour: Colour::rgb(0, 0, 0),
            shape,
            curve: Curve::literal(1.0, 0.5, 1.0),
            core: None,
        }
    }

    fn two_band(normalise: Normalise) -> Profile {
        let corner = Hz::new(1000.0).unwrap();
        Profile::new(
            ProfileId::new("two").unwrap(),
            "Two",
            normalise,
            vec![
                display(Shape::LowPass {
                    corner,
                    slope: Slope::Bw24,
                }),
                display(Shape::HighPass {
                    corner,
                    slope: Slope::Bw24,
                }),
            ],
        )
        .unwrap()
    }

    #[test]
    fn partition_weights_sum_to_one_for_every_narrow_band() {
        let weights = two_band(Normalise::Partition).weights();
        for b in 0..BAND_COUNT {
            let sum: f32 = weights.rows().iter().map(|row| row[b]).sum();
            assert!((sum - 1.0).abs() < 1e-6, "band {b}: {sum}");
        }
    }

    #[test]
    fn every_partition_builtin_sums_to_one_and_has_no_negative_weight() {
        for profile in builtins() {
            let weights = profile.weights();
            assert_eq!(weights.display_bands(), profile.bands().len());
            for b in 0..BAND_COUNT {
                assert!(weights.rows().iter().all(|row| row[b] >= 0.0));
                if profile.normalise() == Normalise::Partition {
                    let sum: f32 = weights.rows().iter().map(|row| row[b]).sum();
                    assert!((sum - 1.0).abs() < 1e-5, "{} band {b}: {sum}", profile.id());
                }
            }
        }
    }

    #[test]
    fn independent_weights_are_the_raw_responses() {
        let weights = two_band(Normalise::Independent).weights();
        let [low, high] = [&weights.rows()[0], &weights.rows()[1]];
        // 31.5 Hz is far below the 1 kHz corner, 16 kHz far above.
        assert!(low[0] > 0.999 && high[0] < 0.001);
        assert!(low[27] < 0.001 && high[27] > 0.999);
        // The 1 kHz band is centred on the corner and the sample points are symmetric in log
        // frequency, where a Butterworth pair adds up to one: half each.
        assert!((low[15] - 0.5).abs() < 1e-5 && (high[15] - 0.5).abs() < 1e-5);
    }

    #[test]
    fn independent_rows_need_not_add_up_to_one() {
        let profile = Profile::new(
            ProfileId::new("overlap").unwrap(),
            "Overlap",
            Normalise::Independent,
            vec![
                display(Shape::LowPass {
                    corner: Hz::new(1000.0).unwrap(),
                    slope: Slope::Bw12,
                }),
                display(Shape::LowPass {
                    corner: Hz::new(2000.0).unwrap(),
                    slope: Slope::Bw12,
                }),
            ],
        );
        // Both bands pass the bass in full: the rows add up to about 2, not 1.
        let weights = profile.unwrap().weights();
        assert!(weights.rows()[0][0] + weights.rows()[1][0] > 1.9);
    }

    #[test]
    fn sample_points_stay_inside_the_band_and_ascend() {
        for band in Band::all() {
            let points: Vec<f64> = sample_points(band).collect();
            assert_eq!(points.len(), POINTS_PER_BAND);
            assert!(points.windows(2).all(|w| w[0] < w[1]));
            let (low, high) = band.nominal_span_hz();
            assert!(points[0] > low);
            assert!(points[POINTS_PER_BAND - 1] < high);
        }
    }
}

//! The ready-made profiles (ADR-054 §3.3): code, read-only; a custom profile is a copy.
//!
//! Where the ADR marks an edge or a Q as inferred or a placeholder, so is it here.

use crate::model::{
    Colour, Core, Curve, DisplayBand, Hz, Normalise, Profile, ProfileId, QFactor, Shape, Slope,
};

/// The profile used when none is chosen or the chosen id is unknown.
pub const DEFAULT_ID: &str = "cdj-3";

// The rekordbox/CDJ 3-band look: blue low, amber mid, white high. Four opaque colours as measured
// from rekordbox's screenshots (ADR-054, calibration round 2, 2026-12-20): the mid is two-tone, a
// light amber rim with a dark amber core at 0.77 of its height.
const CDJ_BLUE: Colour = Colour::rgb(33, 82, 217);
const CDJ_AMBER: Colour = Colour::rgb(242, 170, 60);
const CDJ_WHITE: Colour = Colour::rgb(243, 235, 217);
const CDJ_AMBER_CORE: Core = Core {
    fraction: 0.77,
    colour: Colour::rgb(169, 106, 38),
};

const RED: Colour = Colour::rgb(0xe5, 0x39, 0x35);
const ORANGE: Colour = Colour::rgb(0xfb, 0x8c, 0x00);
const GREEN: Colour = Colour::rgb(0x43, 0xa0, 0x47);
const BLUE: Colour = Colour::rgb(0x1e, 0x88, 0xe5);

fn hz(v: f64) -> Hz {
    Hz::literal(v)
}

// The height curves (ADR-054, calibration 2026-12-19), fitted against rekordbox's PWV7 data with
// 5-fold cross-validation by track. A band that roughly matches a rekordbox band has a free fit of
// (gain, exponent). A mid-region band that does not line up with rekordbox's 180-1800 Hz mid has its
// exponent fixed at 0.43 and its gain fitted. The CV MAE figures below are in rekordbox's stored bytes;
// the low and mid gains are then scaled to rekordbox's drawn height (x1.44 low, x1.5 mid, measured from
// screenshots 2026-12-20; the mid was x1.23 in round 1, which measured the dark core), the high gains
// and all exponents are unchanged.
// The overview gains (ADR-054, 2026-12-20) are per band region, applied to h(mean E) before the
// per-track normalisation: low 0.88 (round 3: the overview reuses the zoom curve, whose low rose by 1.6/1.4),
// mid 0.41, high 2.0. Round 3 also scaled every low-region zoom gain by 1.60/1.40 (cdj-3 low 1.40 -> 1.60).
const OV_LOW: f64 = 0.88;
const OV_MID: f64 = 0.41;
const OV_HIGH: f64 = 2.0;

/// A curve: height `min(1, gain * E^exponent)` in the zoom, scaled by `overview_gain` in the overview.
const fn curve(gain: f64, exponent: f64, overview_gain: f64) -> Curve {
    Curve::literal(gain, exponent, overview_gain)
}

/// A mid-region band without a rekordbox counterpart: exponent fixed at 0.43, gain fitted.
const fn mid_fixed(gain: f64) -> Curve {
    curve(gain, 0.43, OV_MID)
}

fn band(name: &str, colour: Colour, shape: Shape, curve: Curve) -> DisplayBand {
    DisplayBand {
        name: name.to_string(),
        colour,
        shape,
        curve,
        core: None,
    }
}

/// The band drawn with a darker core in front (the zoom's two-tone mid).
fn with_core(band: DisplayBand, core: Core) -> DisplayBand {
    DisplayBand {
        core: Some(core),
        ..band
    }
}

fn low_pass(name: &str, colour: Colour, corner: f64, slope: Slope, curve: Curve) -> DisplayBand {
    band(
        name,
        colour,
        Shape::LowPass {
            corner: hz(corner),
            slope,
        },
        curve,
    )
}

fn high_pass(name: &str, colour: Colour, corner: f64, slope: Slope, curve: Curve) -> DisplayBand {
    band(
        name,
        colour,
        Shape::HighPass {
            corner: hz(corner),
            slope,
        },
        curve,
    )
}

fn band_pass(
    name: &str,
    colour: Colour,
    (low, high): (f64, f64),
    slope: Slope,
    curve: Curve,
) -> DisplayBand {
    band(
        name,
        colour,
        Shape::BandPass {
            low: hz(low),
            high: hz(high),
            slope,
        },
        curve,
    )
}

fn bell(name: &str, colour: Colour, centre: f64, q: f64, curve: Curve) -> DisplayBand {
    band(
        name,
        colour,
        Shape::Bell {
            centre: hz(centre),
            q: QFactor::literal(q),
        },
        curve,
    )
}

fn profile(id: &str, name: &str, normalise: Normalise, bands: Vec<DisplayBand>) -> Profile {
    Profile::unchecked(ProfileId::literal(id), name, normalise, bands)
}

/// A 3-band isolator: low pass, band pass, high pass at two crossovers.
fn isolator3(
    id: &str,
    name: &str,
    [low, high]: [f64; 2],
    slope: Slope,
    curves: [Curve; 3],
) -> Profile {
    let [c_low, c_mid, c_high] = curves;
    profile(
        id,
        name,
        Normalise::Partition,
        vec![
            low_pass("Low", RED, low, slope, c_low),
            band_pass("Mid", GREEN, (low, high), slope, c_mid),
            high_pass("High", BLUE, high, slope, c_high),
        ],
    )
}

/// A 4-band isolator at three crossovers.
fn isolator4(
    id: &str,
    name: &str,
    [low, mid, high]: [f64; 3],
    slope: Slope,
    curves: [Curve; 4],
) -> Profile {
    let [c_low, c_low_mid, c_high_mid, c_high] = curves;
    profile(
        id,
        name,
        Normalise::Partition,
        vec![
            low_pass("Low", RED, low, slope, c_low),
            band_pass("Low mid", ORANGE, (low, mid), slope, c_low_mid),
            band_pass("High mid", GREEN, (mid, high), slope, c_high_mid),
            high_pass("High", BLUE, high, slope, c_high),
        ],
    )
}

/// Every built-in profile, the default (`cdj-3`) first.
pub fn builtins() -> Vec<Profile> {
    vec![
        // The rekordbox look, fitted to rekordbox's own PWV7 3-band data (ADR-054, calibration
        // 2026-12-19): independent overlapping bands (low pass 300 Hz, band pass 180-1800 Hz, high
        // pass 10 kHz), each drawn by its fitted power law.
        profile(
            "cdj-3",
            "3-band (CDJ-like)",
            Normalise::Independent,
            vec![
                // Within noise of the re-fit (0.98/0.33, 2.09/0.43, 15.0/0.74); re-fit CV MAE 6.92 / 6.52 / 4.12.
                low_pass(
                    "Low",
                    CDJ_BLUE,
                    300.0,
                    Slope::Bw6,
                    curve(1.60, 0.33, OV_LOW),
                ),
                with_core(
                    band_pass(
                        "Mid",
                        CDJ_AMBER,
                        (180.0, 1800.0),
                        Slope::Lr12,
                        curve(3.42, 0.45, OV_MID),
                    ),
                    CDJ_AMBER_CORE,
                ),
                high_pass(
                    "High",
                    CDJ_WHITE,
                    10_000.0,
                    Slope::Bw6,
                    curve(11.9, 0.70, OV_HIGH),
                ),
            ],
        ),
        // Edges are geometric midpoints of the A&H shelf/bell frequencies (inferred).
        // Curves, CV MAE: low 6.89, low mid 7.36 (free fit, matches rekordbox's mid), high mid 11.98
        // (p fixed 0.43, poor), high 4.09.
        isolator4(
            "xone-92",
            "Xone:92 4-band",
            [265.0, 760.0, 2100.0],
            Slope::Bw12,
            [
                curve(1.57, 0.32, OV_LOW),
                curve(2.93, 0.39, OV_MID),
                mid_fixed(4.64),
                curve(6.77, 0.82, OV_HIGH),
            ],
        ),
        // The EQ itself. The bells' Q is not published: 0.7 is a placeholder.
        // Curves, CV MAE: low 6.91, low mid 8.12 (p fixed 0.43), high mid 10.87 (p fixed 0.43, poor), high 3.97.
        profile(
            "xone-92-eq",
            "Xone:92 EQ (bells)",
            Normalise::Independent,
            vec![
                low_pass("Low", RED, 220.0, Slope::Bw12, curve(1.58, 0.32, OV_LOW)),
                bell("Low mid", ORANGE, 320.0, 0.7, mid_fixed(2.36)),
                bell("High mid", GREEN, 1800.0, 0.7, mid_fixed(4.12)),
                high_pass(
                    "High",
                    BLUE,
                    2400.0,
                    Slope::Bw12,
                    curve(6.95, 0.80, OV_HIGH),
                ),
            ],
        ),
        // Slope inferred (24 dB/oct, from A&H's DB-series isolator).
        // Curves, CV MAE: low 6.95, mid 12.07 (p fixed 0.43, poor), high 3.96.
        isolator3(
            "xone-24",
            "Xone:24 / 24C 3-band",
            [500.0, 3500.0],
            Slope::Lr24,
            [
                curve(1.60, 0.34, OV_LOW),
                mid_fixed(3.48),
                curve(6.35, 0.71, OV_HIGH),
            ],
        ),
        // The 24's split with the mid divided at its stated 1.1 kHz (inferred).
        // Curves, CV MAE: low 6.96, low mid 11.07 and high mid 15.32 (p fixed 0.43, poor), high 3.95.
        isolator4(
            "xone-24-4",
            "Xone:24 4-colour",
            [500.0, 1100.0, 3500.0],
            Slope::Lr24,
            [
                curve(1.60, 0.34, OV_LOW),
                mid_fixed(4.69),
                mid_fixed(4.57),
                curve(5.86, 0.69, OV_HIGH),
            ],
        ),
        // Assumed equal to the Xone:24 (Joakim); A&H publishes no 23 frequencies, so its curves (and CV MAE: low 6.95, mid 12.07, high 3.96) are the 24's.
        isolator3(
            "xone-23",
            "Xone:23 / 23C (assumed = Xone:24)",
            [500.0, 3500.0],
            Slope::Lr24,
            [
                curve(1.60, 0.34, OV_LOW),
                mid_fixed(3.48),
                curve(6.35, 0.71, OV_HIGH),
            ],
        ),
        // Curves, CV MAE: low 6.92, mid 11.12 (p fixed 0.43, poor), high 3.95.
        isolator3(
            "xone-px5",
            "Xone:PX5 3-band",
            [400.0, 3500.0],
            Slope::Lr24,
            [
                curve(1.58, 0.33, OV_LOW),
                mid_fixed(3.26),
                curve(6.21, 0.71, OV_HIGH),
            ],
        ),
        // Edges are geometric means of Pioneer's reference points (inferred).
        // Curves, CV MAE: low 6.89, mid 8.97 (free fit, lines up with rekordbox's mid), high 3.96.
        isolator3(
            "pioneer-classic",
            "Pioneer DJM-900NXS / 2000 / 2000NXS 3-band",
            [250.0, 3500.0],
            Slope::Lr24,
            [
                curve(1.54, 0.31, OV_LOW),
                curve(1.92, 0.34, OV_MID),
                curve(6.17, 0.70, OV_HIGH),
            ],
        ),
        // 700 Hz is about the geometric mean of 400 and 1200 (inferred).
        // Curves, CV MAE: low 6.90, low mid 8.77 (free fit), high mid 12.92 (p fixed 0.43, poor), high 4.08.
        isolator4(
            "pioneer-v10",
            "Pioneer DJM-V10 4-band",
            [250.0, 700.0, 2000.0],
            Slope::Lr24,
            [
                curve(1.54, 0.31, OV_LOW),
                curve(2.42, 0.35, OV_MID),
                mid_fixed(4.48),
                curve(5.79, 0.78, OV_HIGH),
            ],
        ),
    ]
}

/// The built-in with this id.
pub fn builtin(id: &str) -> Option<Profile> {
    builtins().into_iter().find(|p| p.id().as_str() == id)
}

/// The fallback profile, `cdj-3`.
pub fn default_profile() -> Profile {
    builtin(DEFAULT_ID).unwrap_or_else(|| unreachable!("{DEFAULT_ID} is a built-in"))
}

/// The built-in named `id`, or the default when there is none (ADR-054 §4.2: an active id that
/// names a missing profile falls back to `cdj-3`). It knows only the built-ins until custom
/// profiles exist (W5).
pub fn resolve(id: &str) -> Profile {
    builtin(id).unwrap_or_else(default_profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ensure_unique_ids;

    #[test]
    fn there_are_nine_builtins_with_unique_ids() {
        let all = builtins();
        assert_eq!(all.len(), 9);
        assert_eq!(ensure_unique_ids(&all), Ok(()));
        let twice = [all[0].clone(), all[0].clone()];
        assert_eq!(
            ensure_unique_ids(&twice),
            Err(crate::ProfileError::DuplicateId(all[0].id().clone()))
        );
    }

    #[test]
    fn every_builtin_passes_the_same_validation_as_a_custom_profile() {
        for p in builtins() {
            let rebuilt = Profile::new(
                ProfileId::new(p.id().as_str()).unwrap(),
                p.name(),
                p.normalise(),
                p.bands().to_vec(),
            );
            assert_eq!(rebuilt.as_ref(), Ok(&p), "{}", p.id());
            // Curves are built without validation: hold them to Curve::new too.
            for band in p.bands() {
                let c = band.curve;
                assert_eq!(
                    Curve::new(c.gain(), c.exponent(), c.overview_gain()),
                    Ok(c),
                    "{} {}",
                    p.id(),
                    band.name
                );
            }
        }
    }

    #[test]
    fn the_default_is_cdj_3_and_unknown_ids_fall_back_to_it() {
        assert_eq!(default_profile().id().as_str(), DEFAULT_ID);
        assert_eq!(builtins()[0].id().as_str(), DEFAULT_ID);
        assert_eq!(resolve("no-such-profile").id().as_str(), DEFAULT_ID);
        assert_eq!(resolve("xone-92").id().as_str(), "xone-92");
        assert!(builtin("no-such-profile").is_none());
    }

    fn lp(corner: f64, slope: Slope) -> Shape {
        Shape::LowPass {
            corner: hz(corner),
            slope,
        }
    }

    fn hp(corner: f64, slope: Slope) -> Shape {
        Shape::HighPass {
            corner: hz(corner),
            slope,
        }
    }

    fn bp(low: f64, high: f64, slope: Slope) -> Shape {
        Shape::BandPass {
            low: hz(low),
            high: hz(high),
            slope,
        }
    }

    fn bell_shape(centre: f64, q: f64) -> Shape {
        Shape::Bell {
            centre: hz(centre),
            q: QFactor::literal(q),
        }
    }

    /// Every built-in as ADR-054 §3.3 lists it: (id, normalise, shapes).
    fn adr_table() -> Vec<(&'static str, Normalise, Vec<Shape>)> {
        use Normalise::{Independent, Partition};
        use Slope::{Bw12, Bw6, Lr12, Lr24};
        vec![
            (
                "cdj-3",
                Independent,
                vec![lp(300.0, Bw6), bp(180.0, 1800.0, Lr12), hp(10_000.0, Bw6)],
            ),
            (
                "xone-92",
                Partition,
                vec![
                    lp(265.0, Bw12),
                    bp(265.0, 760.0, Bw12),
                    bp(760.0, 2100.0, Bw12),
                    hp(2100.0, Bw12),
                ],
            ),
            (
                "xone-92-eq",
                Independent,
                vec![
                    lp(220.0, Bw12),
                    bell_shape(320.0, 0.7),
                    bell_shape(1800.0, 0.7),
                    hp(2400.0, Bw12),
                ],
            ),
            (
                "xone-24",
                Partition,
                vec![lp(500.0, Lr24), bp(500.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "xone-24-4",
                Partition,
                vec![
                    lp(500.0, Lr24),
                    bp(500.0, 1100.0, Lr24),
                    bp(1100.0, 3500.0, Lr24),
                    hp(3500.0, Lr24),
                ],
            ),
            (
                "xone-23",
                Partition,
                vec![lp(500.0, Lr24), bp(500.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "xone-px5",
                Partition,
                vec![lp(400.0, Lr24), bp(400.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "pioneer-classic",
                Partition,
                vec![lp(250.0, Lr24), bp(250.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "pioneer-v10",
                Partition,
                vec![
                    lp(250.0, Lr24),
                    bp(250.0, 700.0, Lr24),
                    bp(700.0, 2000.0, Lr24),
                    hp(2000.0, Lr24),
                ],
            ),
        ]
    }

    #[test]
    fn every_builtin_is_pinned_to_the_adr_table() {
        let all = builtins();
        let table = adr_table();
        assert_eq!(all.len(), table.len());
        for (profile, (id, normalise, shapes)) in all.iter().zip(table) {
            assert_eq!(profile.id().as_str(), id);
            assert_eq!(profile.normalise(), normalise, "{id}");
            let actual: Vec<Shape> = profile.bands().iter().map(|b| b.shape).collect();
            assert_eq!(actual, shapes, "{id}");
        }
    }

    /// (gain, exponent, overview gain).
    type Triple = (f64, f64, f64);

    /// Every built-in band's (gain, exponent, overview gain) as ADR-054's calibration table lists it
    /// (2026-12-20 round 3: low zoom gains x1.60/1.40 over round 2, overview gains 0.88/0.41/2.0).
    fn curve_table() -> Vec<(&'static str, Vec<Triple>)> {
        vec![
            (
                "cdj-3",
                vec![(1.60, 0.33, 0.88), (3.42, 0.45, 0.41), (11.9, 0.70, 2.0)],
            ),
            (
                "xone-92",
                vec![
                    (1.57, 0.32, 0.88),
                    (2.93, 0.39, 0.41),
                    (4.64, 0.43, 0.41),
                    (6.77, 0.82, 2.0),
                ],
            ),
            (
                "xone-92-eq",
                vec![
                    (1.58, 0.32, 0.88),
                    (2.36, 0.43, 0.41),
                    (4.12, 0.43, 0.41),
                    (6.95, 0.80, 2.0),
                ],
            ),
            (
                "xone-24",
                vec![(1.60, 0.34, 0.88), (3.48, 0.43, 0.41), (6.35, 0.71, 2.0)],
            ),
            (
                "xone-24-4",
                vec![
                    (1.60, 0.34, 0.88),
                    (4.69, 0.43, 0.41),
                    (4.57, 0.43, 0.41),
                    (5.86, 0.69, 2.0),
                ],
            ),
            (
                "xone-23",
                vec![(1.60, 0.34, 0.88), (3.48, 0.43, 0.41), (6.35, 0.71, 2.0)],
            ),
            (
                "xone-px5",
                vec![(1.58, 0.33, 0.88), (3.26, 0.43, 0.41), (6.21, 0.71, 2.0)],
            ),
            (
                "pioneer-classic",
                vec![(1.54, 0.31, 0.88), (1.92, 0.34, 0.41), (6.17, 0.70, 2.0)],
            ),
            (
                "pioneer-v10",
                vec![
                    (1.54, 0.31, 0.88),
                    (2.42, 0.35, 0.41),
                    (4.48, 0.43, 0.41),
                    (5.79, 0.78, 2.0),
                ],
            ),
        ]
    }

    #[test]
    fn every_builtin_band_has_its_fitted_curve_and_overview_gain() {
        let all = builtins();
        let table = curve_table();
        assert_eq!(all.len(), table.len());
        for (profile, (id, curves)) in all.iter().zip(table) {
            assert_eq!(profile.id().as_str(), id);
            let actual: Vec<(f64, f64, f64)> = profile
                .bands()
                .iter()
                .map(|b| (b.curve.gain(), b.curve.exponent(), b.curve.overview_gain()))
                .collect();
            assert_eq!(actual, curves, "{id}");
        }
    }

    #[test]
    fn cdj_3_is_blue_amber_white() {
        let colours: Vec<Colour> = builtin("cdj-3")
            .unwrap()
            .bands()
            .iter()
            .map(|b| b.colour)
            .collect();
        assert_eq!(colours, vec![CDJ_BLUE, CDJ_AMBER, CDJ_WHITE]);
        // As measured from rekordbox's screenshots (calibration round 2, 2026-12-20).
        assert_eq!(CDJ_BLUE.to_string(), "#2152d9");
        assert_eq!(CDJ_AMBER.to_string(), "#f2aa3c");
        assert_eq!(CDJ_WHITE.to_string(), "#f3ebd9");
    }

    /// Only the cdj-3 mid has a core (rekordbox's two-tone mid): 0.77 of the mid in dark amber.
    #[test]
    fn only_the_cdj_3_mid_has_a_core() {
        for p in builtins() {
            let cores: Vec<Option<(f64, String)>> = p
                .bands()
                .iter()
                .map(|b| b.core.map(|c| (c.fraction, c.colour.to_string())))
                .collect();
            if p.id().as_str() == "cdj-3" {
                assert_eq!(cores, vec![None, Some((0.77, "#a96a26".to_string())), None]);
            } else {
                assert!(cores.iter().all(Option::is_none), "{}", p.id());
            }
        }
    }

    #[test]
    fn a_partition_crossover_is_shared_between_its_two_display_bands() {
        use waveform::spectrum::Band;
        for profile in builtins()
            .iter()
            .filter(|p| p.normalise() == Normalise::Partition)
        {
            let weights = profile.weights();
            let shapes: Vec<Shape> = profile.bands().iter().map(|b| b.shape).collect();
            for (d, shape) in shapes.iter().enumerate().take(shapes.len() - 1) {
                let crossover = match *shape {
                    Shape::LowPass { corner, .. } => corner.get(),
                    Shape::BandPass { high, .. } => high.get(),
                    other => panic!("{other:?} is not a partition shape"),
                };
                let band = Band::all()
                    .find(|b| {
                        let (low, high) = b.nominal_span_hz();
                        (low..high).contains(&crossover)
                    })
                    .expect("a narrow band holds the crossover");
                let (below, above) = (
                    weights.rows()[d][band.index()],
                    weights.rows()[d + 1][band.index()],
                );
                for share in [below, above] {
                    assert!(
                        (0.3..=0.7).contains(&share),
                        "{} {crossover} Hz: {below} / {above}",
                        profile.id()
                    );
                }
            }
        }
    }
}

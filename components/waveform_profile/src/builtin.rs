//! The ready-made profiles (ADR-054 §3.3): code, read-only; a custom profile is a copy.
//!
//! Where the ADR marks an edge or a Q as inferred or a placeholder, so is it here.

use crate::model::{
    Colour, DisplayBand, Hz, Normalise, Profile, ProfileId, QFactor, Shape, Slope, Style,
};

/// The profile used when none is chosen or the chosen id is unknown.
pub const DEFAULT_ID: &str = "cdj-3";

// The rekordbox/CDJ 3-band look: blue low, amber mid, white high.
const CDJ_BLUE: Colour = Colour::rgb(0x28, 0x6f, 0xf0);
const CDJ_AMBER: Colour = Colour::rgb(0xf2, 0xa9, 0x1c);
const CDJ_WHITE: Colour = Colour::rgb(0xf5, 0xf5, 0xf5);

const RED: Colour = Colour::rgb(0xe5, 0x39, 0x35);
const ORANGE: Colour = Colour::rgb(0xfb, 0x8c, 0x00);
const GREEN: Colour = Colour::rgb(0x43, 0xa0, 0x47);
const BLUE: Colour = Colour::rgb(0x1e, 0x88, 0xe5);

fn hz(v: f64) -> Hz {
    Hz::literal(v)
}

fn band(name: &str, colour: Colour, shape: Shape) -> DisplayBand {
    DisplayBand {
        name: name.to_string(),
        colour,
        shape,
    }
}

fn low_pass(name: &str, colour: Colour, corner: f64, slope: Slope) -> DisplayBand {
    band(
        name,
        colour,
        Shape::LowPass {
            corner: hz(corner),
            slope,
        },
    )
}

fn high_pass(name: &str, colour: Colour, corner: f64, slope: Slope) -> DisplayBand {
    band(
        name,
        colour,
        Shape::HighPass {
            corner: hz(corner),
            slope,
        },
    )
}

fn band_pass(name: &str, colour: Colour, low: f64, high: f64, slope: Slope) -> DisplayBand {
    band(
        name,
        colour,
        Shape::BandPass {
            low: hz(low),
            high: hz(high),
            slope,
        },
    )
}

fn bell(name: &str, colour: Colour, centre: f64, q: f64) -> DisplayBand {
    band(
        name,
        colour,
        Shape::Bell {
            centre: hz(centre),
            q: QFactor::literal(q),
        },
    )
}

fn profile(
    id: &str,
    name: &str,
    style: Style,
    normalise: Normalise,
    bands: Vec<DisplayBand>,
) -> Profile {
    Profile::unchecked(ProfileId::literal(id), name, style, normalise, bands)
}

/// A 3-band isolator: low pass, band pass, high pass at two crossovers.
fn isolator3(id: &str, name: &str, low: f64, high: f64, slope: Slope) -> Profile {
    profile(
        id,
        name,
        Style::Layered,
        Normalise::Partition,
        vec![
            low_pass("Low", RED, low, slope),
            band_pass("Mid", GREEN, low, high, slope),
            high_pass("High", BLUE, high, slope),
        ],
    )
}

/// A 4-band isolator at three crossovers.
fn isolator4(id: &str, name: &str, edges: [f64; 3], slope: Slope) -> Profile {
    let [low, mid, high] = edges;
    profile(
        id,
        name,
        Style::Layered,
        Normalise::Partition,
        vec![
            low_pass("Low", RED, low, slope),
            band_pass("Low mid", ORANGE, low, mid, slope),
            band_pass("High mid", GREEN, mid, high, slope),
            high_pass("High", BLUE, high, slope),
        ],
    )
}

/// Every built-in profile, the default (`cdj-3`) first.
pub fn builtins() -> Vec<Profile> {
    vec![
        // The rekordbox look: unblended bands with sharp cutoffs (layered, Lr24, a partition so the
        // kick does not leak into the mid). Edges 200 Hz / 2.5 kHz are not measured yet (cdj-media#13).
        profile(
            "cdj-3",
            "3-band (CDJ-like)",
            Style::Layered,
            Normalise::Partition,
            vec![
                low_pass("Low", CDJ_BLUE, 200.0, Slope::Lr24),
                band_pass("Mid", CDJ_AMBER, 200.0, 2500.0, Slope::Lr24),
                high_pass("High", CDJ_WHITE, 2500.0, Slope::Lr24),
            ],
        ),
        // Edges are geometric midpoints of the A&H shelf/bell frequencies (inferred).
        isolator4(
            "xone-92",
            "Xone:92 4-band",
            [265.0, 760.0, 2100.0],
            Slope::Bw12,
        ),
        // The EQ itself. The bells' Q is not published: 0.7 is a placeholder.
        profile(
            "xone-92-eq",
            "Xone:92 EQ (bells)",
            Style::Layered,
            Normalise::Independent,
            vec![
                low_pass("Low", RED, 220.0, Slope::Bw12),
                bell("Low mid", ORANGE, 320.0, 0.7),
                bell("High mid", GREEN, 1800.0, 0.7),
                high_pass("High", BLUE, 2400.0, Slope::Bw12),
            ],
        ),
        // Slope inferred (24 dB/oct, from A&H's DB-series isolator).
        isolator3(
            "xone-24",
            "Xone:24 / 24C 3-band",
            500.0,
            3500.0,
            Slope::Lr24,
        ),
        // The 24's split with the mid divided at its stated 1.1 kHz (inferred).
        isolator4(
            "xone-24-4",
            "Xone:24 4-colour",
            [500.0, 1100.0, 3500.0],
            Slope::Lr24,
        ),
        // Assumed equal to the Xone:24 (Joakim); A&H publishes no 23 frequencies.
        isolator3(
            "xone-23",
            "Xone:23 / 23C (assumed = Xone:24)",
            500.0,
            3500.0,
            Slope::Lr24,
        ),
        isolator3("xone-px5", "Xone:PX5 3-band", 400.0, 3500.0, Slope::Lr24),
        // Edges are geometric means of Pioneer's reference points (inferred).
        isolator3(
            "pioneer-classic",
            "Pioneer DJM-900NXS / 2000 / 2000NXS 3-band",
            250.0,
            3500.0,
            Slope::Lr24,
        ),
        // 700 Hz is about the geometric mean of 400 and 1200 (inferred).
        isolator4(
            "pioneer-v10",
            "Pioneer DJM-V10 4-band",
            [250.0, 700.0, 2000.0],
            Slope::Lr24,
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
                p.style(),
                p.normalise(),
                p.bands().to_vec(),
            );
            assert_eq!(rebuilt.as_ref(), Ok(&p), "{}", p.id());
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

    /// Every built-in as ADR-054 §3.3 lists it: (id, normalise, style, shapes).
    fn adr_table() -> Vec<(&'static str, Normalise, Style, Vec<Shape>)> {
        use Normalise::{Independent, Partition};
        use Slope::{Bw12, Lr24};
        use Style::Layered;
        vec![
            (
                "cdj-3",
                Partition,
                Layered,
                vec![lp(200.0, Lr24), bp(200.0, 2500.0, Lr24), hp(2500.0, Lr24)],
            ),
            (
                "xone-92",
                Partition,
                Layered,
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
                Layered,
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
                Layered,
                vec![lp(500.0, Lr24), bp(500.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "xone-24-4",
                Partition,
                Layered,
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
                Layered,
                vec![lp(500.0, Lr24), bp(500.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "xone-px5",
                Partition,
                Layered,
                vec![lp(400.0, Lr24), bp(400.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "pioneer-classic",
                Partition,
                Layered,
                vec![lp(250.0, Lr24), bp(250.0, 3500.0, Lr24), hp(3500.0, Lr24)],
            ),
            (
                "pioneer-v10",
                Partition,
                Layered,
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
        for (profile, (id, normalise, style, shapes)) in all.iter().zip(table) {
            assert_eq!(profile.id().as_str(), id);
            assert_eq!(profile.normalise(), normalise, "{id}");
            assert_eq!(profile.style(), style, "{id}");
            let actual: Vec<Shape> = profile.bands().iter().map(|b| b.shape).collect();
            assert_eq!(actual, shapes, "{id}");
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

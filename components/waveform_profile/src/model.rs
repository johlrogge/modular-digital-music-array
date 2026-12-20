//! The profile model (ADR-054 §3.1) and its validation (§3.2).

use std::fmt;

use crate::error::ProfileError;

pub const MIN_BANDS: usize = 2;
pub const MAX_BANDS: usize = 4;
pub const MIN_FREQUENCY_HZ: f64 = 20.0;
pub const MAX_FREQUENCY_HZ: f64 = 20_000.0;
pub const MIN_Q: f64 = 0.1;
pub const MAX_Q: f64 = 10.0;

fn positive(value: f64) -> Result<f64, ProfileError> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(ProfileError::NotPositive(value))
    }
}

/// A frequency in Hz: finite and above zero. The 20 Hz to 20 kHz range is checked by
/// [`Profile::new`], so an out-of-range value can still be built and be refused with a reason.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Hz(f64);

impl Hz {
    pub fn new(hz: f64) -> Result<Self, ProfileError> {
        positive(hz).map(Self)
    }

    pub fn get(self) -> f64 {
        self.0
    }

    /// For the built-in constants, which are tested to validate.
    pub(crate) const fn literal(hz: f64) -> Self {
        Self(hz)
    }
}

/// The quality factor of a bell: finite and above zero (0.1 to 10 is checked by
/// [`Profile::new`]).
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct QFactor(f64);

impl QFactor {
    pub fn new(q: f64) -> Result<Self, ProfileError> {
        positive(q).map(Self)
    }

    pub fn get(self) -> f64 {
        self.0
    }

    pub(crate) const fn literal(q: f64) -> Self {
        Self(q)
    }
}

/// The slope of a filter edge. `Bw*` are Butterworth (-3 dB at the corner); `Lr*` are
/// Linkwitz-Riley (-6 dB at the corner), two Butterworth filters in series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slope {
    Bw6,
    Bw12,
    Bw18,
    Bw24,
    Lr12,
    Lr24,
}

/// `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Colour {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Colour {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `#rrggbb` (either case).
    pub fn parse(text: &str) -> Result<Self, ProfileError> {
        let invalid = || ProfileError::InvalidColour(text.to_string());
        let hex = text.strip_prefix('#').ok_or_else(invalid)?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| invalid());
        Ok(Self::rgb(channel(0)?, channel(2)?, channel(4)?))
    }
}

impl fmt::Display for Colour {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// The one shape of a display band (ADR-054 §3.1). No shelf: a shelf's region is modelled by
/// its kill filter at the turning point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    LowPass {
        corner: Hz,
        slope: Slope,
    },
    HighPass {
        corner: Hz,
        slope: Slope,
    },
    /// `high_pass(low) * low_pass(high)`.
    BandPass {
        low: Hz,
        high: Hz,
        slope: Slope,
    },
    /// `1 / (1 + q^2 (f/fc - fc/f)^2)`, 1 at the centre.
    Bell {
        centre: Hz,
        q: QFactor,
    },
}

impl Shape {
    /// The lowest and highest frequency the shape names: a low pass starts at the bottom of the
    /// range and a high pass runs to the top, so bands that overlap (rekordbox's do) still order.
    fn span(&self) -> (f64, f64) {
        match *self {
            Shape::LowPass { corner, .. } => (MIN_FREQUENCY_HZ.min(corner.get()), corner.get()),
            Shape::HighPass { corner, .. } => (corner.get(), MAX_FREQUENCY_HZ.max(corner.get())),
            Shape::BandPass { low, high, .. } => (low.get(), high.get()),
            Shape::Bell { centre, .. } => (centre.get(), centre.get()),
        }
    }
}

/// How tall a band draws, as a fraction of full height, from the band's linear energy `E`:
/// `min(1, gain * E^exponent)` (ADR-054 §5). A fixed power law, never normalised per track. The
/// stacked overview draws the same height times `overview_gain` (rekordbox's per-band preview gain).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve {
    gain: f64,
    exponent: f64,
    overview_gain: f64,
}

impl Curve {
    pub fn new(gain: f64, exponent: f64, overview_gain: f64) -> Result<Self, ProfileError> {
        Ok(Self {
            gain: positive(gain)?,
            exponent: positive(exponent)?,
            overview_gain: positive(overview_gain)?,
        })
    }

    pub fn gain(self) -> f64 {
        self.gain
    }

    pub fn exponent(self) -> f64 {
        self.exponent
    }

    pub fn overview_gain(self) -> f64 {
        self.overview_gain
    }

    pub(crate) const fn literal(gain: f64, exponent: f64, overview_gain: f64) -> Self {
        Self {
            gain,
            exponent,
            overview_gain,
        }
    }
}

/// Below this linear energy (-50 dB) a band draws nothing: the power-law curves would otherwise
/// draw a faint line through silent breakdowns where rekordbox draws nothing. The same for every
/// profile.
pub const SILENCE_FLOOR: f64 = 1e-5;

/// The zoom draws every band at most this fraction of the half-height: rekordbox clips there and
/// leaves headroom (ADR-054, calibration round 2). The same for every profile.
pub const ZOOM_HEADROOM: f64 = 0.62;

/// A darker core drawn inside a zoom band (rekordbox's two-tone mid): `fraction` of the band's
/// height, in `colour`. The band itself is drawn in full behind the bands before it, its core in
/// front of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Core {
    pub fraction: f64,
    pub colour: Colour,
}

/// One coloured display band.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayBand {
    pub name: String,
    pub colour: Colour,
    pub shape: Shape,
    pub curve: Curve,
    pub core: Option<Core>,
}

/// How the narrow bands' weights are normalised (ADR-054 §3.2): `Partition` shares each narrow
/// band's energy out over the display bands (total kept); `Independent` keeps the raw
/// responses, so overlapping bells overlap as on the mixer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Normalise {
    Partition,
    Independent,
}

/// A slug: `a-z`, `0-9` and `-`, not empty, not starting or ending with `-`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileId(String);

impl ProfileId {
    pub fn new(id: impl Into<String>) -> Result<Self, ProfileError> {
        let id = id.into();
        let slug = !id.is_empty()
            && !id.starts_with('-')
            && !id.ends_with('-')
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if slug {
            Ok(Self(id))
        } else {
            Err(ProfileError::InvalidId(id))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn literal(id: &str) -> Self {
        Self(id.to_string())
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A valid display profile: the fields are private, so a `Profile` always passed validation
/// (or is a built-in, which a test holds to the same rules).
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    id: ProfileId,
    name: String,
    normalise: Normalise,
    bands: Vec<DisplayBand>,
}

impl Profile {
    /// Validates per ADR-054 §3.2: 2-4 bands, every frequency in 20 Hz to 20 kHz, ascending (a
    /// band-pass's low strictly below its high, and each band starting at or above the previous
    /// band's start and ending at or above its end, so bands may overlap; a low pass covers 20 Hz
    /// to its corner and a high pass its corner to 20 kHz), no two bands of the same shape, every
    /// bell's q in 0.1 to 10, a non-empty name.
    pub fn new(
        id: ProfileId,
        name: impl Into<String>,
        normalise: Normalise,
        bands: Vec<DisplayBand>,
    ) -> Result<Self, ProfileError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ProfileError::EmptyName);
        }
        validate_bands(&bands)?;
        Ok(Self {
            id,
            name,
            normalise,
            bands,
        })
    }

    /// For the built-ins, which a test holds to [`Profile::new`]'s rules.
    pub(crate) fn unchecked(
        id: ProfileId,
        name: &str,
        normalise: Normalise,
        bands: Vec<DisplayBand>,
    ) -> Self {
        Self {
            id,
            name: name.to_string(),
            normalise,
            bands,
        }
    }

    pub fn id(&self) -> &ProfileId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn normalise(&self) -> Normalise {
        self.normalise
    }

    pub fn bands(&self) -> &[DisplayBand] {
        &self.bands
    }
}

fn validate_bands(bands: &[DisplayBand]) -> Result<(), ProfileError> {
    if !(MIN_BANDS..=MAX_BANDS).contains(&bands.len()) {
        return Err(ProfileError::BandCount(bands.len()));
    }
    let (mut previous_start, mut previous_end) = (MIN_FREQUENCY_HZ, MIN_FREQUENCY_HZ);
    for (band, display) in bands.iter().enumerate() {
        if display.name.trim().is_empty() {
            return Err(ProfileError::EmptyBandName { band });
        }
        if bands[..band].iter().any(|b| b.shape == display.shape) {
            return Err(ProfileError::DuplicateBand { band });
        }
        let (start, end) = display.shape.span();
        for hz in [start, end] {
            if !(MIN_FREQUENCY_HZ..=MAX_FREQUENCY_HZ).contains(&hz) {
                return Err(ProfileError::FrequencyOutOfRange { band, hz });
            }
        }
        if let Shape::Bell { q, .. } = display.shape {
            if !(MIN_Q..=MAX_Q).contains(&q.get()) {
                return Err(ProfileError::QOutOfRange { band, q: q.get() });
            }
        }
        let band_pass_inverted = matches!(display.shape, Shape::BandPass { .. }) && start >= end;
        if band_pass_inverted || start < previous_start || end < previous_end {
            return Err(ProfileError::NotAscending { band });
        }
        (previous_start, previous_end) = (start, end);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hz(v: f64) -> Hz {
        Hz::new(v).unwrap()
    }

    fn band(shape: Shape) -> DisplayBand {
        DisplayBand {
            name: "b".into(),
            colour: Colour::rgb(1, 2, 3),
            shape,
            curve: Curve::new(1.0, 0.5, 1.0).unwrap(),
            core: None,
        }
    }

    fn low(corner: f64) -> DisplayBand {
        band(Shape::LowPass {
            corner: hz(corner),
            slope: Slope::Bw12,
        })
    }

    fn high(corner: f64) -> DisplayBand {
        band(Shape::HighPass {
            corner: hz(corner),
            slope: Slope::Bw12,
        })
    }

    fn pass(lo: f64, hi: f64) -> DisplayBand {
        band(Shape::BandPass {
            low: hz(lo),
            high: hz(hi),
            slope: Slope::Bw12,
        })
    }

    fn bell(centre: f64, q: f64) -> DisplayBand {
        band(Shape::Bell {
            centre: hz(centre),
            q: QFactor::new(q).unwrap(),
        })
    }

    fn make(bands: Vec<DisplayBand>) -> Result<Profile, ProfileError> {
        Profile::new(
            ProfileId::new("test").unwrap(),
            "Test",
            Normalise::Partition,
            bands,
        )
    }

    #[test]
    fn validation_table() {
        let cases: Vec<(&str, Vec<DisplayBand>, Result<(), ProfileError>)> = vec![
            ("two bands", vec![low(200.0), high(200.0)], Ok(())),
            (
                "four bands",
                vec![
                    low(200.0),
                    pass(200.0, 1000.0),
                    pass(1000.0, 4000.0),
                    high(4000.0),
                ],
                Ok(()),
            ),
            (
                "bounds are inclusive",
                vec![low(20.0), high(20_000.0)],
                Ok(()),
            ),
            (
                "one band",
                vec![low(200.0)],
                Err(ProfileError::BandCount(1)),
            ),
            (
                "five bands",
                vec![
                    low(100.0),
                    pass(100.0, 200.0),
                    pass(200.0, 400.0),
                    pass(400.0, 800.0),
                    high(800.0),
                ],
                Err(ProfileError::BandCount(5)),
            ),
            ("no bands", vec![], Err(ProfileError::BandCount(0))),
            (
                "below 20 Hz",
                vec![low(10.0), high(200.0)],
                Err(ProfileError::FrequencyOutOfRange { band: 0, hz: 10.0 }),
            ),
            (
                "above 20 kHz",
                vec![low(200.0), high(25_000.0)],
                Err(ProfileError::FrequencyOutOfRange {
                    band: 1,
                    hz: 25_000.0,
                }),
            ),
            (
                "band-pass edge out of range",
                vec![low(200.0), pass(200.0, 30_000.0)],
                Err(ProfileError::FrequencyOutOfRange {
                    band: 1,
                    hz: 30_000.0,
                }),
            ),
            (
                "bands descend",
                vec![high(2000.0), low(200.0)],
                Err(ProfileError::NotAscending { band: 1 }),
            ),
            (
                "band-pass inverted",
                vec![low(200.0), pass(2000.0, 500.0)],
                Err(ProfileError::NotAscending { band: 1 }),
            ),
            (
                "band-pass empty",
                vec![low(200.0), pass(500.0, 500.0)],
                Err(ProfileError::NotAscending { band: 1 }),
            ),
            (
                "band starts before the one before",
                vec![pass(500.0, 1000.0), pass(300.0, 2000.0)],
                Err(ProfileError::NotAscending { band: 1 }),
            ),
            (
                "band ends before the one before",
                vec![pass(500.0, 4000.0), pass(600.0, 2000.0)],
                Err(ProfileError::NotAscending { band: 1 }),
            ),
            (
                "two different low passes overlap",
                vec![low(200.0), low(300.0)],
                Ok(()),
            ),
            (
                "two bands of the same shape",
                vec![low(200.0), low(200.0)],
                Err(ProfileError::DuplicateBand { band: 1 }),
            ),
            (
                "the same shape twice, not next to each other",
                vec![low(200.0), pass(200.0, 1000.0), low(200.0)],
                Err(ProfileError::DuplicateBand { band: 2 }),
            ),
            (
                "bands may overlap (rekordbox's do)",
                vec![low(300.0), pass(180.0, 1800.0), high(10_000.0)],
                Ok(()),
            ),
            (
                "bells ascend",
                vec![
                    low(220.0),
                    bell(320.0, 0.7),
                    bell(1800.0, 0.7),
                    high(2400.0),
                ],
                Ok(()),
            ),
            (
                "q below 0.1",
                vec![low(220.0), bell(320.0, 0.05)],
                Err(ProfileError::QOutOfRange { band: 1, q: 0.05 }),
            ),
            (
                "q above 10",
                vec![low(220.0), bell(320.0, 11.0)],
                Err(ProfileError::QOutOfRange { band: 1, q: 11.0 }),
            ),
            (
                "q bounds are inclusive",
                vec![bell(300.0, 0.1), bell(900.0, 10.0)],
                Ok(()),
            ),
        ];
        for (name, bands, expected) in cases {
            assert_eq!(make(bands).map(|_| ()), expected, "{name}");
        }
    }

    #[test]
    fn numbers_must_be_finite_and_positive() {
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(Hz::new(bad), Err(ProfileError::NotPositive(_))),
                "{bad}"
            );
            assert!(
                matches!(QFactor::new(bad), Err(ProfileError::NotPositive(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_curve_needs_a_finite_positive_gain_exponent_and_overview_gain() {
        let curve = Curve::new(0.97, 0.33, 0.51).unwrap();
        assert_eq!(
            (curve.gain(), curve.exponent(), curve.overview_gain()),
            (0.97, 0.33, 0.51)
        );
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(Curve::new(bad, 0.5, 1.0).is_err(), "gain {bad}");
            assert!(Curve::new(1.0, bad, 1.0).is_err(), "exponent {bad}");
            assert!(Curve::new(1.0, 0.5, bad).is_err(), "overview gain {bad}");
        }
    }

    #[test]
    fn the_silence_floor_is_minus_50_db_of_energy() {
        assert!((10.0 * SILENCE_FLOOR.log10() + 50.0).abs() < 1e-9);
    }

    #[test]
    fn a_display_band_needs_a_name() {
        let mut unnamed = high(200.0);
        unnamed.name = " ".into();
        assert_eq!(
            make(vec![low(200.0), unnamed]).map(|_| ()),
            Err(ProfileError::EmptyBandName { band: 1 })
        );
    }

    #[test]
    fn a_name_is_required() {
        let result = Profile::new(
            ProfileId::new("x").unwrap(),
            "  ",
            Normalise::Independent,
            vec![low(200.0), high(200.0)],
        );
        assert_eq!(result.map(|_| ()), Err(ProfileError::EmptyName));
    }

    #[test]
    fn ids_are_slugs() {
        for good in ["cdj-3", "xone-92", "a", "x1"] {
            assert!(ProfileId::new(good).is_ok(), "{good}");
        }
        for bad in ["", "-a", "a-", "A", "a b", "ä", "a_b"] {
            assert!(ProfileId::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn colours_round_trip_as_rrggbb() {
        let colour = Colour::parse("#E53935").unwrap();
        assert_eq!(colour, Colour::rgb(0xe5, 0x39, 0x35));
        assert_eq!(colour.to_string(), "#e53935");
        for bad in ["e53935", "#e5393", "#e539355", "#gggggg", "", "#"] {
            assert!(Colour::parse(bad).is_err(), "{bad}");
        }
    }
}

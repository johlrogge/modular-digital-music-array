use std::fmt::Display;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Describes an available audio output device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSinkInfo {
    pub name: String,
    pub description: Option<String>,
    pub max_sample_rate: Option<u32>,
}

/// How a track's source rate reaches the output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateConversion {
    /// The sink supports the source rate: samples pass through untouched.
    BitPerfect,
    /// The engine resamples from the source rate to the stream rate (Hz).
    Resampled { from: u32, to: u32 },
    /// The sink's rates are unknown: the source rate is used as is.
    Unchecked,
}

/// The currently active audio output configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioOutputConfig {
    pub device_name: Option<String>,
    /// The rate (Hz) the output stream runs at now; `None` while there is no
    /// output.
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    /// How the audible track reaches `sample_rate`; `None` if nothing is
    /// loaded (or the source predates this field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion: Option<RateConversion>,
}

/// Whether the audio output is actually pulling samples. Reported alongside
/// transport state, never folded into it (see ADR-028).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputHealth {
    /// No output stream exists.
    Absent,
    /// Stream created, no callback observed yet.
    Starting,
    /// Callbacks are arriving.
    Running,
    /// Callbacks have stopped (or never began) for too long.
    Stalled,
}

/// The snake_case name used on the wire.
impl Display for OutputHealth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            OutputHealth::Absent => "absent",
            OutputHealth::Starting => "starting",
            OutputHealth::Running => "running",
            OutputHealth::Stalled => "stalled",
        })
    }
}

/// Identifies a playback session — spans from the first track playing to the queue emptying.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Create a new session ID using the current UTC timestamp in RFC 3339 format.
    pub fn now() -> Self {
        Self(chrono::Utc::now().to_rfc3339())
    }
}

impl Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

// Full and short forms of a content hash live in music_primitives.
pub use music_primitives::{CanonicalHash, ContentHash, NotCanonical};

#[derive(Debug, Error)]
pub enum PlaybackError {
    #[error("Invalid channel number")]
    InvalidChannel,
    #[error("Value out of range")]
    ValueOutOfRange,
}

/// Common behavior for decibel-based measurements
pub trait Db {
    fn to_linear(&self) -> f32;
    fn raw(&self) -> f32;
}

/// Volume level in dBFS (decibels full scale)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f32", into = "f32")]
pub struct Volume(f32);

impl Volume {
    const MIN_DB: f32 = -96.0;
    const MAX_DB: f32 = 0.0; // dBFS can't go above 0

    pub const SILENT: Self = Self(-96.0);
    pub const UNITY: Self = Self(0.0);

    pub fn new(dbfs: f32) -> Result<Self, PlaybackError> {
        if (Self::MIN_DB..=Self::MAX_DB).contains(&dbfs) {
            Ok(Self(dbfs))
        } else {
            Err(PlaybackError::ValueOutOfRange)
        }
    }
}

impl TryFrom<f32> for Volume {
    type Error = PlaybackError;

    fn try_from(value: f32) -> Result<Self, Self::Error> {
        Volume::new(value)
    }
}

impl From<Volume> for f32 {
    fn from(v: Volume) -> f32 {
        v.0
    }
}

impl Db for Volume {
    fn to_linear(&self) -> f32 {
        10.0f32.powf(self.0 / 20.0)
    }

    fn raw(&self) -> f32 {
        self.0
    }
}

/// Longest source name accepted.
const SOURCE_NAME_MAX_LEN: usize = 64;

/// Why a string is not a source name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SourceNameError {
    #[error("source name is empty")]
    Empty,
    #[error("source name {0:?} is longer than {SOURCE_NAME_MAX_LEN} characters")]
    TooLong(String),
    #[error("source name {0:?} must be lowercase letters, digits, '-' and '_'")]
    InvalidChar(String),
}

/// Names a source: a playback source (e.g. "audio") or a music source service
/// (e.g. "bandcamp"). It is also the name of the service's socket file, so it is
/// limited to lowercase ASCII letters, digits, '-' and '_' (never a path).
///
/// A parsed newtype: `new`, `FromStr` and deserialization all validate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SourceName(String);

impl SourceName {
    pub fn new(name: impl Into<String>) -> Result<Self, SourceNameError> {
        let name = name.into();
        if name.is_empty() {
            return Err(SourceNameError::Empty);
        }
        if name.len() > SOURCE_NAME_MAX_LEN {
            return Err(SourceNameError::TooLong(name));
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err(SourceNameError::InvalidChar(name));
        }
        Ok(Self(name))
    }

    /// Returns the canonical audio source name.
    pub fn audio() -> Self {
        Self("audio".to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SourceName {
    type Error = SourceNameError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl std::str::FromStr for SourceName {
    type Err = SourceNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl std::fmt::Display for SourceName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl From<SourceName> for String {
    fn from(s: SourceName) -> Self {
        s.0
    }
}

/// Identifies a playback channel (deck)
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum Deck {
    A,
    B,
}

impl Display for Deck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Deck::A => write!(f, "A"),
            Deck::B => write!(f, "B"),
        }
    }
}

impl Deck {
    /// Every deck.
    pub const ALL: [Deck; 2] = [Deck::A, Deck::B];

    pub fn new(deck: u8) -> Result<Self, PlaybackError> {
        match deck {
            0 => Ok(Self::A),
            1 => Ok(Self::B),
            _ => Err(PlaybackError::InvalidChannel),
        }
    }
}

/// A position within a track, in milliseconds from its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PositionMs(u64);

impl PositionMs {
    pub const START: Self = Self(0);

    pub fn new(ms: u64) -> Self {
        Self(ms)
    }

    pub fn as_millis(self) -> u64 {
        self.0
    }
}

impl From<u64> for PositionMs {
    fn from(ms: u64) -> Self {
        Self(ms)
    }
}

impl Display for PositionMs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}ms", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_ms_is_a_plain_number_on_the_wire() {
        let p = PositionMs::new(90_000);
        assert_eq!(serde_json::to_string(&p).unwrap(), "90000");
        assert_eq!(serde_json::from_str::<PositionMs>("90000").unwrap(), p);
        assert_eq!(p.as_millis(), 90_000);
        assert_eq!(PositionMs::from(5), PositionMs::new(5));
        assert!(PositionMs::START < p);
    }

    #[test]
    fn an_output_config_from_an_older_source_has_no_conversion() {
        let old = r#"{"device_name":"dac","sample_rate":44100,"channels":null}"#;
        let config: AudioOutputConfig = serde_json::from_str(old).unwrap();
        assert_eq!(config.conversion, None);
        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains("conversion"));
    }

    #[test]
    fn a_resampling_conversion_round_trips() {
        let config = AudioOutputConfig {
            device_name: None,
            sample_rate: Some(48_000),
            channels: None,
            conversion: Some(RateConversion::Resampled {
                from: 44_100,
                to: 48_000,
            }),
        };
        let json = serde_json::to_string(&config).unwrap();
        assert_eq!(
            serde_json::from_str::<AudioOutputConfig>(&json).unwrap(),
            config
        );
    }

    #[test]
    fn output_health_serializes_snake_case() {
        for (h, s) in [
            (OutputHealth::Absent, "\"absent\""),
            (OutputHealth::Starting, "\"starting\""),
            (OutputHealth::Running, "\"running\""),
            (OutputHealth::Stalled, "\"stalled\""),
        ] {
            assert_eq!(serde_json::to_string(&h).unwrap(), s);
            assert_eq!(serde_json::from_str::<OutputHealth>(s).unwrap(), h);
            assert_eq!(format!("\"{h}\""), s, "Display matches the wire name");
        }
    }

    mod volume {
        use super::*;
        use pretty_assertions::assert_eq;
        use rstest::rstest;

        #[test]
        fn unity_is_linear_one() {
            assert_eq!(Volume::UNITY.to_linear(), 1.0);
        }

        #[test]
        fn silent_is_near_zero() {
            assert!(Volume::SILENT.to_linear() < 0.0001);
        }

        #[rstest]
        #[case(0.0_f32, 1.0_f32)]
        #[case(-6.0, 0.501)]
        #[case(-20.0, 0.1)]
        fn converts_common_values(#[case] db: f32, #[case] expected: f32) {
            let vol = Volume::new(db).unwrap();
            let actual = vol.to_linear();
            let tolerance = expected * 0.001; // 0.1% tolerance
            assert!(
                (actual - expected).abs() <= tolerance,
                "For {}dBFS: expected {}, got {}",
                db,
                expected,
                actual
            );
        }

        #[test]
        fn rejects_positive_dbfs() {
            assert!(matches!(
                Volume::new(1.0),
                Err(PlaybackError::ValueOutOfRange)
            ));
        }

        #[test]
        fn serialization() {
            let vol = Volume::new(-6.0).unwrap();
            let json = serde_json::to_string(&vol).unwrap();
            let decoded: Volume = serde_json::from_str(&json).unwrap();
            assert_eq!(vol, decoded);
        }

        #[test]
        fn deserializing_out_of_range_returns_error() {
            let result: Result<Volume, _> = serde_json::from_str("10.0");
            assert!(
                result.is_err(),
                "expected error for out-of-range dBFS value"
            );
        }
    }

    mod source_name {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn audio_constructor_returns_audio_string() {
            let s = SourceName::audio();
            assert_eq!(s.as_str(), "audio");
        }

        #[test]
        fn new_constructor_wraps_string() {
            let s = SourceName::new("bandcamp").unwrap();
            assert_eq!(s.as_str(), "bandcamp");
        }

        #[test]
        fn display_shows_inner_string() {
            let s = SourceName::new("beatport").unwrap();
            assert_eq!(s.to_string(), "beatport");
        }

        #[test]
        fn names_that_are_not_socket_file_names_are_rejected() {
            for ok in ["audio", "yt-dlp", "my_source2"] {
                assert!(SourceName::new(ok).is_ok(), "{ok}");
            }
            for bad in ["", "Bandcamp", "a b", "a/b", "..", "a.b", "a\0b"] {
                assert!(SourceName::new(bad).is_err(), "{bad:?} accepted");
            }
            assert!(matches!(
                SourceName::new("x".repeat(65)),
                Err(SourceNameError::TooLong(_))
            ));
            assert!("bandcamp".parse::<SourceName>().is_ok());
            assert!(serde_json::from_str::<SourceName>("\"../x\"").is_err());
        }

        #[test]
        fn serde_round_trip_transparent() {
            let s = SourceName::audio();
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(json, "\"audio\"");
            let decoded: SourceName = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, s);
        }

        #[test]
        fn from_source_name_into_string() {
            let s = SourceName::new("audio").unwrap();
            let st: String = s.into();
            assert_eq!(st, "audio");
        }
    }

    mod channel {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn creates_channel_a() {
            assert!(matches!(Deck::new(0), Ok(Deck::A)));
        }

        #[test]
        fn creates_channel_b() {
            assert!(matches!(Deck::new(1), Ok(Deck::B)));
        }

        #[test]
        fn rejects_invalid_channel() {
            assert!(matches!(Deck::new(2), Err(PlaybackError::InvalidChannel)));
        }

        #[test]
        fn serialization() {
            let channel = Deck::A;
            let json = serde_json::to_string(&channel).unwrap();
            let decoded: Deck = serde_json::from_str(&json).unwrap();
            assert_eq!(channel, decoded);
        }
    }
}

//! The `recordings.*` service facts and their typed values (ADR-039 §6.1).
//!
//! The library stores these as opaque [`ServiceValue`]s and never reads them; the meaning is
//! folded once, by the reader that knows the namespace. Every value here turns into a
//! [`ServiceValue`] with `encode` and back with `decode`, where `decode` answers:
//!
//! - `None` when the value is of another key, so a reader can try one type after another;
//! - `Some(Err(_))` when it is of this key and malformed;
//! - `Some(Ok(_))` otherwise.

use crate::render_key::PartsKey;
use crate::time::RecorderTime;
use chrono::{DateTime, NaiveDate, Utc};
use music_facts::{OpaqueValue, OpaqueValueError, ServiceKey, ServiceValue};
use music_primitives::{CanonicalHash, CoverHash, PcmHash};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A value of a `recordings.*` key that is not what the key says.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed {key} value: {message}")]
pub struct DecodeError {
    pub key: &'static str,
    pub message: String,
}

/// One kind of `recordings.*` fact: its key, and the conversion to and from a [`ServiceValue`].
pub trait RecordingsFact: Serialize + DeserializeOwned + Sized {
    /// The service key, `recordings.<name>`.
    const KEY: &'static str;

    /// The fact's value for the library to store, or why it cannot be one (it has no JSON form,
    /// or is over the 64 KiB limit of a service value, as an enormous refusal text would be).
    fn encode(&self) -> Result<ServiceValue, OpaqueValueError> {
        // KEY is a constant, and a test checks that every key is valid.
        let key = ServiceKey::new(Self::KEY).expect("a recordings key is a valid service key");
        Ok(ServiceValue::new(key, OpaqueValue::from_serialize(self)?))
    }

    /// The typed value, `None` if `value` is of another key (see the module docs).
    fn decode(value: &ServiceValue) -> Option<Result<Self, DecodeError>> {
        if value.key.as_str() != Self::KEY {
            return None;
        }
        Some(
            serde_json::from_value(value.value.as_json().clone()).map_err(|e| DecodeError {
                key: Self::KEY,
                message: e.to_string(),
            }),
        )
    }
}

/// The medium a take was imported from: the `DeviceId` of its marker (ADR-039 §2.2), as a
/// plain UUID so no USB crate is needed to read it. `usb_protocol` converts from `DeviceId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceDevice(Uuid);

impl SourceDevice {
    pub const fn new(id: Uuid) -> Self {
        Self(id)
    }

    pub fn uuid(&self) -> Uuid {
        self.0
    }
}

/// How a take is held in the store (`takes/<hex>.flac` or `.wav`, ADR-039 §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StoredAs {
    Flac,
    Wav,
}

impl StoredAs {
    /// The file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            StoredAs::Flac => "flac",
            StoredAs::Wav => "wav",
        }
    }
}

/// The layout of a take's samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TakeFormat {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
}

/// `recordings.take`, about a take (subject: the `ContentHash` of the stored file). Latest wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeInfo {
    pub stored: StoredAs,
    pub stored_bytes: u64,
    /// The hash of the WAV this take was encoded from, if it was encoded.
    pub encoded_from: Option<CanonicalHash>,
    /// `None` for a WAV kept as it was although its audio could not be identified: no recording
    /// is lost for being unusual. `refusal` then says why.
    pub pcm_hash: Option<PcmHash>,
    pub format: Option<TakeFormat>,
    pub frames: Option<u64>,
    /// Why the take is a WAV although encoding was tried, if it is.
    pub refusal: Option<String>,
}

impl RecordingsFact for TakeInfo {
    const KEY: &'static str = "recordings.take";
}

/// `recordings.imported`, about a take: one import of it. A set: an assert adds a record and a
/// retract of an equal one removes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRecord {
    pub device: SourceDevice,
    pub original_name: String,
    pub file_len: u64,
    pub data_size: u64,
    pub modified: RecorderTime,
    pub edited: bool,
    pub head_sha256: String,
    pub tail_sha256: String,
    pub imported_at: DateTime<Utc>,
}

impl RecordingsFact for ImportRecord {
    const KEY: &'static str = "recordings.imported";
}

/// `recordings.parts`, about a recording (subject: `recording:<uuid>`): its takes in chain
/// order. Latest wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecordingParts(pub Vec<CanonicalHash>);

impl RecordingsFact for RecordingParts {
    const KEY: &'static str = "recordings.parts";
}

/// `recordings.origin`, about a recording: where it came from. Latest wins, written once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingOrigin {
    pub device: SourceDevice,
    pub device_name: String,
    pub profile: String,
    /// The chain ends in a part that should have a continuation which the card did not hold.
    pub continuation_missing: bool,
}

impl RecordingsFact for RecordingOrigin {
    const KEY: &'static str = "recordings.origin";
}

/// `recordings.recorded`, about a recording: when it was made, as the recorder's clock said, with
/// no zone and no instant (ADR-039 §6.1). The instant is worked out at the edge, from the device
/// and a zone, so a clock that was wrong can be corrected without rewriting facts. Latest wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordedReading {
    /// The reading at the start of the first part.
    At(RecorderTime),
    /// Only the day: the first part was edited afterwards, so its time stamp says nothing, and the
    /// day is the one in its name.
    Date(NaiveDate),
}

impl RecordedReading {
    /// The day on the recorder's clock.
    pub fn day(&self) -> RecordingDate {
        RecordingDate::new(match self {
            RecordedReading::At(time) => time.naive().date(),
            RecordedReading::Date(date) => *date,
        })
    }
}

impl RecordingsFact for RecordedReading {
    const KEY: &'static str = "recordings.recorded";
}

/// Why a piece of recording metadata text was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("must not be empty")]
    Empty,
    #[error("must be at most {max} characters")]
    TooLong { max: usize },
    #[error("must not hold control characters")]
    Control,
}

/// `text` trimmed, if it is something a person wrote: not empty, at most `max` characters and
/// free of control characters (a line break is one only where `multiline`, and a `\r\n` of
/// another system is the `\n` of this one).
fn clean_text(text: &str, max: usize, multiline: bool) -> Result<String, TextError> {
    let unix;
    let text = if multiline && text.contains("\r\n") {
        unix = text.replace("\r\n", "\n");
        unix.as_str()
    } else {
        text
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(TextError::Empty);
    }
    if text.chars().count() > max {
        return Err(TextError::TooLong { max });
    }
    if text
        .chars()
        .any(|c| c.is_control() && !(multiline && c == '\n'))
    {
        return Err(TextError::Control);
    }
    Ok(text.to_string())
}

/// A text fact of a recording: a trimmed, non-empty string, validated when it is made and when it
/// is read, so a value that does not fit is unreadable to the fold, never a half-valid one.
macro_rules! text_fact {
    ($(#[$doc:meta])* $name:ident, $key:literal, max = $max:expr, multiline = $multiline:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// The most characters it may hold.
            pub const MAX_CHARS: usize = $max;

            pub fn new(text: impl AsRef<str>) -> Result<Self, TextError> {
                clean_text(text.as_ref(), Self::MAX_CHARS, $multiline).map(Self)
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::str::FromStr for $name {
            type Err = TextError;

            fn from_str(text: &str) -> Result<Self, TextError> {
                Self::new(text)
            }
        }

        impl TryFrom<String> for $name {
            type Error = TextError;

            fn try_from(text: String) -> Result<Self, TextError> {
                Self::new(text)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                value.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl RecordingsFact for $name {
            const KEY: &'static str = $key;
        }
    };
}

text_fact!(
    /// `recordings.title`, about a recording: what it is called. Latest wins.
    RecordingTitle,
    "recordings.title",
    max = 200,
    multiline = false
);
text_fact!(
    /// `recordings.artist`, about a recording: who made it. Latest wins.
    RecordingArtist,
    "recordings.artist",
    max = 200,
    multiline = false
);
text_fact!(
    /// `recordings.genre`, about a recording. Latest wins.
    RecordingGenre,
    "recordings.genre",
    max = 100,
    multiline = false
);
text_fact!(
    /// `recordings.description`, about a recording: free text, which may run over lines. Latest
    /// wins.
    RecordingDescription,
    "recordings.description",
    max = 5000,
    multiline = true
);

/// A date that is not `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("must be a date written YYYY-MM-DD")]
pub struct DateError;

/// `recordings.date`, about a recording: the day it is published under, which the recorder's clock
/// (`recordings.recorded`) stands in for until one is stated. Latest wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RecordingDate(NaiveDate);

impl TryFrom<String> for RecordingDate {
    type Error = DateError;

    /// The same rule as `FromStr`: a stored date is the canonical form or none.
    fn try_from(text: String) -> Result<Self, DateError> {
        text.parse()
    }
}

impl From<RecordingDate> for String {
    fn from(date: RecordingDate) -> String {
        date.to_string()
    }
}

impl RecordingDate {
    pub const fn new(date: NaiveDate) -> Self {
        Self(date)
    }

    pub fn date(&self) -> NaiveDate {
        self.0
    }
}

impl std::str::FromStr for RecordingDate {
    type Err = DateError;

    fn from_str(text: &str) -> Result<Self, DateError> {
        // `%Y-%m-%d` alone would also take `2026-3-4`: the text is the canonical form or no date.
        let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| DateError)?;
        (date.format("%Y-%m-%d").to_string() == text)
            .then_some(Self(date))
            .ok_or(DateError)
    }
}

impl std::fmt::Display for RecordingDate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.format("%Y-%m-%d"))
    }
}

impl RecordingsFact for RecordingDate {
    const KEY: &'static str = "recordings.date";
}

/// `recordings.cover`, about a recording: the hash of its cover image, of any kind the cover
/// store holds (ADR-042, `cover_store::CoverStore`). Latest wins. On the wire it is the plain
/// `"sha256:…"` string it always was.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecordingCover(pub CoverHash);

impl RecordingsFact for RecordingCover {
    const KEY: &'static str = "recordings.cover";
}

/// A sample peak that is not a fraction of full scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a sample peak is a finite, non-negative fraction of full scale")]
pub struct PeakError;

/// The largest absolute sample of audio, as a fraction of full scale (1.0 is 0 dBFS). Finite and
/// not negative, checked when it is made and when it is read.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct SamplePeak(f64);

impl SamplePeak {
    pub fn new(fraction: f64) -> Result<Self, PeakError> {
        if fraction.is_finite() && fraction >= 0.0 {
            Ok(Self(fraction))
        } else {
            Err(PeakError)
        }
    }

    pub fn fraction(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for SamplePeak {
    type Error = PeakError;

    fn try_from(fraction: f64) -> Result<Self, PeakError> {
        Self::new(fraction)
    }
}

impl From<SamplePeak> for f64 {
    fn from(peak: SamplePeak) -> f64 {
        peak.0
    }
}

/// `recordings.measurements`, about a recording: what analysis found in its audio. Derived, never
/// a person's edit: the render job writes it under the importer's own source, once per set of
/// parts, and later renders reuse it. Latest wins.
///
/// It says which parts it was taken from (`parts_key`): a measurement whose key is not the
/// recording's current [`PartsKey`] describes other audio and is taken again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingMeasurements {
    pub sample_peak: SamplePeak,
    pub parts_key: PartsKey,
}

impl RecordingMeasurements {
    /// Whether these were taken from the parts that `parts_key` names.
    pub fn is_current(&self, parts_key: &PartsKey) -> bool {
        self.parts_key == *parts_key
    }
}

impl RecordingsFact for RecordingMeasurements {
    const KEY: &'static str = "recordings.measurements";
}

/// What a recording is described as: each field latest wins, `None` while nothing states it. As
/// a request it is the fields to set; the ones left `None` stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<RecordingTitle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<RecordingArtist>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<RecordingGenre>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<RecordingDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<RecordingDescription>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<RecordingCover>,
}

impl RecordingMetadata {
    /// Whether no field is set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The facts that state the fields set, in a fixed order, to write as one batch.
    pub fn facts(&self) -> Result<Vec<ServiceValue>, OpaqueValueError> {
        fn push<T: RecordingsFact>(
            facts: &mut Vec<ServiceValue>,
            value: &Option<T>,
        ) -> Result<(), OpaqueValueError> {
            if let Some(value) = value {
                facts.push(value.encode()?);
            }
            Ok(())
        }
        let mut facts = Vec::new();
        push(&mut facts, &self.title)?;
        push(&mut facts, &self.artist)?;
        push(&mut facts, &self.genre)?;
        push(&mut facts, &self.date)?;
        push(&mut facts, &self.description)?;
        push(&mut facts, &self.cover)?;
        Ok(facts)
    }

    /// The names of the fields set (`title`, `artist`, ...), in the order of [`facts`](Self::facts):
    /// the key of each fact without its `recordings.`.
    pub fn set_fields(&self) -> Vec<&'static str> {
        fn name<T: RecordingsFact>(names: &mut Vec<&'static str>, value: &Option<T>) {
            if value.is_some() {
                names.push(T::KEY.strip_prefix("recordings.").unwrap_or(T::KEY));
            }
        }
        let mut names = Vec::new();
        name(&mut names, &self.title);
        name(&mut names, &self.artist);
        name(&mut names, &self.genre);
        name(&mut names, &self.date);
        name(&mut names, &self.description);
        name(&mut names, &self.cover);
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDateTime;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn device() -> SourceDevice {
        SourceDevice::new(Uuid::from_u128(0x5b1c_e000_0000_4000_8000_0000_2026_1201))
    }

    fn hash(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(music_primitives::ContentHash::new(format!(
            "sha256:{}",
            byte.repeat(32)
        )))
        .unwrap()
    }

    fn pcm() -> PcmHash {
        PcmHash::from_sha256_v1([7; 32])
    }

    fn reading() -> RecorderTime {
        RecorderTime::new(
            NaiveDateTime::parse_from_str("2026-03-14 23:11:37", "%Y-%m-%d %H:%M:%S").unwrap(),
        )
    }

    fn take(encoded: bool) -> TakeInfo {
        TakeInfo {
            stored: if encoded {
                StoredAs::Flac
            } else {
                StoredAs::Wav
            },
            stored_bytes: 1_400_000_000,
            encoded_from: encoded.then(|| hash("ab")),
            pcm_hash: Some(pcm()),
            format: Some(TakeFormat {
                channels: 2,
                sample_rate: 96_000,
                bits_per_sample: 24,
            }),
            frames: Some(357_000_000),
            refusal: (!encoded).then(|| "flac could not verify".to_string()),
        }
    }

    /// A WAV kept as it was, its audio not identifiable.
    fn unidentified() -> TakeInfo {
        TakeInfo {
            pcm_hash: None,
            format: None,
            frames: None,
            ..take(false)
        }
    }

    fn import() -> ImportRecord {
        ImportRecord {
            device: device(),
            original_name: "260314_0099.wav".to_string(),
            file_len: 2_146_404_140,
            data_size: 2_146_404_096,
            modified: reading(),
            edited: false,
            head_sha256: "aa".repeat(32),
            tail_sha256: "bb".repeat(32),
            imported_at: DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
        }
    }

    fn origin() -> RecordingOrigin {
        RecordingOrigin {
            device: device(),
            device_name: "DR-40X".to_string(),
            profile: "dr-40x".to_string(),
            continuation_missing: true,
        }
    }

    /// `encode` then `decode` gives the value back, and `decode` of `other` is `None`.
    fn round_trips<T: RecordingsFact + PartialEq + std::fmt::Debug>(
        value: T,
        other: &ServiceValue,
    ) {
        let encoded = value.encode().unwrap();
        assert_eq!(encoded.key.as_str(), T::KEY);
        assert_eq!(T::decode(&encoded), Some(Ok(value)));
        assert_eq!(
            T::decode(other),
            None,
            "a value of another key is not {}",
            T::KEY
        );
    }

    #[test]
    fn every_value_round_trips_and_ignores_the_others() {
        let other = origin().encode().unwrap();
        round_trips(take(true), &other);
        round_trips(take(false), &other);
        round_trips(unidentified(), &other);
        round_trips(import(), &other);
        round_trips(RecordingParts(vec![hash("01"), hash("02")]), &other);
        round_trips(RecordingParts(vec![]), &other);
        round_trips(origin(), &import().encode().unwrap());
        round_trips(RecordedReading::At(reading()), &other);
        round_trips(
            RecordedReading::Date(NaiveDate::from_ymd_opt(2026, 3, 14).unwrap()),
            &other,
        );
    }

    #[test]
    fn every_key_is_a_valid_recordings_key() {
        for key in [
            TakeInfo::KEY,
            ImportRecord::KEY,
            RecordingParts::KEY,
            RecordingOrigin::KEY,
            RecordedReading::KEY,
        ] {
            let key = ServiceKey::new(key).unwrap();
            assert_eq!(key.namespace(), "recordings");
        }
    }

    fn with_value(key: &str, value: serde_json::Value) -> ServiceValue {
        ServiceValue::new(
            ServiceKey::new(key).unwrap(),
            OpaqueValue::new(value).unwrap(),
        )
    }

    #[test]
    fn a_value_of_the_right_key_that_does_not_fit_is_an_error_not_none() {
        let malformed = [
            with_value(TakeInfo::KEY, json!({"stored": "ogg"})),
            with_value(ImportRecord::KEY, json!(7)),
            with_value(RecordingParts::KEY, json!({"not": "a list"})),
            with_value(RecordingParts::KEY, json!(["sha256:ok", 3])),
            with_value(RecordingOrigin::KEY, json!(null)),
            with_value(RecordedReading::KEY, json!({"Never": 1})),
        ];
        assert!(matches!(TakeInfo::decode(&malformed[0]), Some(Err(_))));
        assert!(matches!(ImportRecord::decode(&malformed[1]), Some(Err(_))));
        assert!(matches!(
            RecordingParts::decode(&malformed[2]),
            Some(Err(_))
        ));
        assert!(matches!(
            RecordingParts::decode(&malformed[3]),
            Some(Err(_))
        ));
        assert!(matches!(
            RecordingOrigin::decode(&malformed[4]),
            Some(Err(_))
        ));
        assert!(matches!(
            RecordedReading::decode(&malformed[5]),
            Some(Err(_))
        ));

        let error = TakeInfo::decode(&malformed[0]).unwrap().unwrap_err();
        assert_eq!(error.key, "recordings.take");
        assert!(error
            .to_string()
            .starts_with("malformed recordings.take value:"));
    }

    #[test]
    fn a_malformed_hash_is_an_error_not_a_value() {
        // A short or non-canonical hash is no part and no source of an encoding.
        for bad in [json!(["sha256:9fb4105e"]), json!(["abc"])] {
            let value = with_value(RecordingParts::KEY, bad);
            assert!(matches!(RecordingParts::decode(&value), Some(Err(_))));
        }
        let mut take = take(true).encode().unwrap().value.into_json();
        take["encoded_from"] = json!("sha256:9fb4105e");
        let value = with_value(TakeInfo::KEY, take);
        assert!(matches!(TakeInfo::decode(&value), Some(Err(_))));
    }

    #[test]
    fn a_take_without_identified_audio_decodes_with_the_fields_absent_or_null() {
        let mut json = take(false).encode().unwrap().value.into_json();
        let object = json.as_object_mut().unwrap();
        for field in ["pcm_hash", "format", "frames"] {
            object.remove(field);
        }
        let absent = with_value(TakeInfo::KEY, json);
        assert_eq!(TakeInfo::decode(&absent), Some(Ok(unidentified())));
    }

    #[test]
    fn a_value_over_the_limit_is_an_error_and_does_not_panic() {
        let mut huge = take(false);
        huge.refusal = Some("x".repeat(64 * 1024));
        assert!(matches!(huge.encode(), Err(OpaqueValueError::TooLarge(_))));
    }

    #[test]
    fn a_foreign_key_is_none_for_every_type() {
        let foreign = with_value("bandcamp.link", json!({"anything": true}));
        assert_eq!(TakeInfo::decode(&foreign), None);
        assert_eq!(ImportRecord::decode(&foreign), None);
        assert_eq!(RecordingParts::decode(&foreign), None);
        assert_eq!(RecordingOrigin::decode(&foreign), None);
        assert_eq!(RecordedReading::decode(&foreign), None);
    }

    #[test]
    fn the_wire_shapes_are_plain_json() {
        let parts = RecordingParts(vec![hash("01")]).encode().unwrap();
        assert_eq!(parts.value.as_json(), &json!([hash("01").as_str()]));
        let date = RecordedReading::Date(NaiveDate::from_ymd_opt(2026, 3, 14).unwrap())
            .encode()
            .unwrap();
        assert_eq!(date.value.as_json(), &json!({"Date": "2026-03-14"}));
        let at = RecordedReading::At(reading()).encode().unwrap();
        assert_eq!(at.value.as_json(), &json!({"At": "2026-03-14T23:11:37"}));
        assert_eq!(
            take(true).encode().unwrap().value.as_json()["stored"],
            json!("flac")
        );
        assert_eq!(
            serde_json::to_string(&device()).unwrap(),
            "\"5b1ce000-0000-4000-8000-000020261201\""
        );
        assert_eq!(
            device().uuid().to_string(),
            "5b1ce000-0000-4000-8000-000020261201"
        );
    }

    fn metadata() -> RecordingMetadata {
        RecordingMetadata {
            title: Some(RecordingTitle::new("Friday night").unwrap()),
            artist: Some(RecordingArtist::new("DJ Roger").unwrap()),
            genre: Some(RecordingGenre::new("Techno").unwrap()),
            date: Some("2026-03-14".parse().unwrap()),
            description: Some(RecordingDescription::new("Two hours\nlive").unwrap()),
            cover: Some(RecordingCover(hash("cd").into())),
        }
    }

    #[test]
    fn every_metadata_fact_round_trips_and_ignores_the_others() {
        let other = origin().encode().unwrap();
        let m = metadata();
        round_trips(m.title.clone().unwrap(), &other);
        round_trips(m.artist.clone().unwrap(), &other);
        round_trips(m.genre.clone().unwrap(), &other);
        round_trips(m.date.unwrap(), &other);
        round_trips(m.description.clone().unwrap(), &other);
        round_trips(m.cover.clone().unwrap(), &other);
        for key in [
            RecordingTitle::KEY,
            RecordingArtist::KEY,
            RecordingGenre::KEY,
            RecordingDate::KEY,
            RecordingDescription::KEY,
            RecordingCover::KEY,
        ] {
            assert_eq!(ServiceKey::new(key).unwrap().namespace(), "recordings");
        }
    }

    #[test]
    fn the_metadata_wire_shapes_are_plain_json() {
        let m = metadata();
        assert_eq!(
            m.title.unwrap().encode().unwrap().value.as_json(),
            &json!("Friday night")
        );
        assert_eq!(
            m.date.unwrap().encode().unwrap().value.as_json(),
            &json!("2026-03-14")
        );
        assert_eq!(
            m.cover.unwrap().encode().unwrap().value.as_json(),
            &json!(hash("cd").as_str())
        );
    }

    #[test]
    fn a_text_is_trimmed_and_an_empty_long_or_control_one_is_refused() {
        assert_eq!(RecordingTitle::new("  Set  ").unwrap().as_str(), "Set");
        assert_eq!(RecordingTitle::new("  \t "), Err(TextError::Empty));
        assert_eq!(
            RecordingTitle::new("x".repeat(201)),
            Err(TextError::TooLong { max: 200 })
        );
        assert!(RecordingTitle::new("x".repeat(200)).is_ok());
        assert_eq!(RecordingTitle::new("two\nlines"), Err(TextError::Control));
        assert_eq!(RecordingTitle::new("bell\u{7}"), Err(TextError::Control));
        // Only a description runs over lines, and a Windows line break is a plain one.
        assert!(RecordingDescription::new("two\nlines").is_ok());
        assert_eq!(
            RecordingDescription::new("two\r\nlines\r\n")
                .unwrap()
                .as_str(),
            "two\nlines"
        );
        assert_eq!(RecordingTitle::new("two\r\nlines"), Err(TextError::Control));
        assert_eq!(
            RecordingDescription::new("lone\rreturn"),
            Err(TextError::Control)
        );
        assert_eq!(
            RecordingDescription::new("tab\there"),
            Err(TextError::Control)
        );
        assert_eq!(TextError::Empty.to_string(), "must not be empty");
    }

    #[test]
    fn a_text_value_that_does_not_fit_is_an_error_not_none_when_decoded() {
        for bad in [json!(""), json!("  "), json!(3), json!("a\nb")] {
            let value = with_value(RecordingTitle::KEY, bad);
            assert!(matches!(RecordingTitle::decode(&value), Some(Err(_))));
        }
        // A stored date is read by the rule of the typed one: canonical or none.
        for bad in ["2026-02-30", "2026-3-4", "2026-03-14T10:00"] {
            let value = with_value(RecordingDate::KEY, json!(bad));
            assert!(
                matches!(RecordingDate::decode(&value), Some(Err(_))),
                "{bad}"
            );
        }
        let short = with_value(RecordingCover::KEY, json!("sha256:9fb4105e"));
        assert!(matches!(RecordingCover::decode(&short), Some(Err(_))));
    }

    #[test]
    fn a_recordings_cover_fact_written_before_the_cover_store_still_decodes() {
        // The value as prod holds it: the plain "sha256:" string of the image.
        let written = format!("sha256:{}", "cd".repeat(32));
        let line = with_value(RecordingCover::KEY, json!(written));
        let decoded = RecordingCover::decode(&line).unwrap().unwrap();
        assert_eq!(decoded, RecordingCover(hash("cd").into()));
        assert_eq!(decoded.encode().unwrap().value.as_json(), &json!(written));
    }

    #[test]
    fn a_cover_value_that_is_no_image_hash_is_an_error_not_none_when_decoded() {
        let not_hex = format!("sha256:{}", "zz".repeat(32));
        for bad in [json!(3), json!(null), json!(""), json!(not_hex)] {
            let value = with_value(RecordingCover::KEY, bad.clone());
            assert!(
                matches!(RecordingCover::decode(&value), Some(Err(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_date_is_written_year_month_day_and_nothing_else() {
        let date: RecordingDate = "2026-03-14".parse().unwrap();
        assert_eq!(date.date(), NaiveDate::from_ymd_opt(2026, 3, 14).unwrap());
        assert_eq!(date.to_string(), "2026-03-14");
        for bad in [
            "2026-3-14",
            "14/03/2026",
            "2026-02-30",
            "",
            "2026-03-14T10:00",
        ] {
            assert_eq!(bad.parse::<RecordingDate>(), Err(DateError), "{bad}");
        }
        assert_eq!(DateError.to_string(), "must be a date written YYYY-MM-DD");
    }

    #[test]
    fn metadata_states_the_fields_set_in_a_fixed_order_and_none_when_empty() {
        let keys = |m: &RecordingMetadata| -> Vec<String> {
            m.facts()
                .unwrap()
                .iter()
                .map(|f| f.key.as_str().to_string())
                .collect()
        };
        assert!(RecordingMetadata::default().is_empty());
        assert_eq!(keys(&RecordingMetadata::default()), Vec::<String>::new());
        assert!(!metadata().is_empty());
        assert_eq!(
            keys(&metadata()),
            [
                "recordings.title",
                "recordings.artist",
                "recordings.genre",
                "recordings.date",
                "recordings.description",
                "recordings.cover"
            ]
        );
        let only_genre = RecordingMetadata {
            genre: metadata().genre,
            ..RecordingMetadata::default()
        };
        assert_eq!(keys(&only_genre), ["recordings.genre"]);

        // The names of the fields set follow the facts.
        assert_eq!(
            metadata().set_fields(),
            ["title", "artist", "genre", "date", "description", "cover"]
        );
        assert_eq!(only_genre.set_fields(), ["genre"]);
        assert_eq!(
            RecordingMetadata::default().set_fields(),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn metadata_as_a_request_leaves_out_what_is_not_set_and_reads_it_back() {
        let only_title = RecordingMetadata {
            title: metadata().title,
            ..RecordingMetadata::default()
        };
        let json = serde_json::to_value(&only_title).unwrap();
        assert_eq!(json, json!({"title": "Friday night"}));
        assert_eq!(
            serde_json::from_value::<RecordingMetadata>(json).unwrap(),
            only_title
        );
        assert_eq!(
            serde_json::from_value::<RecordingMetadata>(json!({})).unwrap(),
            RecordingMetadata::default()
        );
        // A value that does not fit is refused, not dropped.
        assert!(serde_json::from_value::<RecordingMetadata>(json!({"title": ""})).is_err());
    }

    fn measurements() -> RecordingMeasurements {
        RecordingMeasurements {
            sample_peak: SamplePeak::new(0.6).unwrap(),
            parts_key: PartsKey::of(&[hash("01"), hash("02")]),
        }
    }

    #[test]
    fn measurements_round_trip_exactly_and_ignore_the_others() {
        let other = origin().encode().unwrap();
        // A peak that has no short decimal form still comes back bit for bit.
        let awkward = RecordingMeasurements {
            sample_peak: SamplePeak::new(1.0 / 3.0).unwrap(),
            ..measurements()
        };
        round_trips(measurements(), &other);
        round_trips(awkward, &other);
        assert_eq!(
            ServiceKey::new(RecordingMeasurements::KEY)
                .unwrap()
                .namespace(),
            "recordings"
        );
    }

    #[test]
    fn measurements_are_plain_json_and_a_bad_peak_is_unreadable() {
        let json = measurements().encode().unwrap().value.into_json();
        assert_eq!(json["sample_peak"], json!(0.6));
        assert_eq!(
            json["parts_key"],
            json!(PartsKey::of(&[hash("01"), hash("02")]).hash().as_str())
        );
        for bad in [json!(-0.1), json!("loud"), json!(null)] {
            let mut value = json.clone();
            value["sample_peak"] = bad;
            let value = with_value(RecordingMeasurements::KEY, value);
            assert!(
                matches!(RecordingMeasurements::decode(&value), Some(Err(_))),
                "{value:?}"
            );
        }
        assert_eq!(SamplePeak::new(f64::NAN), Err(PeakError));
        assert_eq!(SamplePeak::new(f64::INFINITY), Err(PeakError));
        assert_eq!(SamplePeak::new(-0.5), Err(PeakError));
        assert_eq!(SamplePeak::new(0.0).unwrap().fraction(), 0.0);
        assert_eq!(SamplePeak::new(1.2).unwrap().fraction(), 1.2);
    }

    #[test]
    fn measurements_are_current_only_for_the_parts_they_were_taken_from() {
        let taken = measurements();
        assert!(taken.is_current(&PartsKey::of(&[hash("01"), hash("02")])));
        assert!(!taken.is_current(&PartsKey::of(&[hash("02"), hash("01")])));
        assert!(!taken.is_current(&PartsKey::of(&[hash("01")])));
    }

    #[test]
    fn a_stored_file_has_the_extension_of_its_form() {
        assert_eq!(StoredAs::Flac.extension(), "flac");
        assert_eq!(StoredAs::Wav.extension(), "wav");
    }
}

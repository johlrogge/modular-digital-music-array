//! The `recordings.*` service facts and their typed values (ADR-039 §6.1).
//!
//! The library stores these as opaque [`ServiceValue`]s and never reads them; the meaning is
//! folded once, by the reader that knows the namespace. Every value here turns into a
//! [`ServiceValue`] with `encode` and back with `decode`, where `decode` answers:
//!
//! - `None` when the value is of another key, so a reader can try one type after another;
//! - `Some(Err(_))` when it is of this key and malformed;
//! - `Some(Ok(_))` otherwise.

use crate::time::RecorderTime;
use chrono::{DateTime, NaiveDate, Utc};
use music_facts::{OpaqueValue, OpaqueValueError, ServiceKey, ServiceValue};
use music_primitives::{CanonicalHash, PcmHash};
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

impl RecordingsFact for RecordedReading {
    const KEY: &'static str = "recordings.recorded";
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

    #[test]
    fn a_stored_file_has_the_extension_of_its_form() {
        assert_eq!(StoredAs::Flac.extension(), "flac");
        assert_eq!(StoredAs::Wav.extension(), "wav");
    }
}

//! Service facts (ADR-035 §2): a fact whose key and value the library never
//! interprets. A service attaches whatever it likes to a subject; the meaning is
//! folded once, by the reader that knows the namespace.
//!
//! The wire form is `{"t":"Service","v":{"k":"<key>","v":<json>}}`, tagged like
//! [`MusicValue`](crate::MusicValue) (`t` names the kind, `v` carries it), so a
//! fact line is uniform whatever it states.

use serde::{Deserialize, Serialize};
use std::fmt;

/// The largest value a service fact may carry, as serialised JSON.
pub const MAX_OPAQUE_VALUE_BYTES: usize = 64 * 1024;

/// A [`ServiceKey`] is not `<namespace>.<name>`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid service key {0:?}: expected <namespace>.<name>, \
     namespace [a-z0-9-]+ and name [a-z0-9_-]+"
)]
pub struct ServiceKeyError(String);

/// The key of a service fact: `<namespace>.<name>` (ADR-035 §2.1), with the
/// namespace matching `[a-z0-9-]+` and the name `[a-z0-9_-]+`. Validated on every
/// way in, the wire included.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ServiceKey(String);

impl ServiceKey {
    pub fn new(key: impl Into<String>) -> Result<Self, ServiceKeyError> {
        let key = key.into();
        let valid = key.split_once('.').is_some_and(|(namespace, name)| {
            !namespace.is_empty()
                && !name.is_empty()
                && namespace
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
                && name
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
        });
        if valid {
            Ok(Self(key))
        } else {
            Err(ServiceKeyError(key))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The part before the dot.
    pub fn namespace(&self) -> &str {
        self.0
            .split_once('.')
            .map_or("", |(namespace, _)| namespace)
    }

    /// The part after the dot.
    pub fn name(&self) -> &str {
        self.0.split_once('.').map_or("", |(_, name)| name)
    }
}

impl TryFrom<String> for ServiceKey {
    type Error = ServiceKeyError;

    fn try_from(key: String) -> Result<Self, Self::Error> {
        Self::new(key)
    }
}

impl From<ServiceKey> for String {
    fn from(key: ServiceKey) -> Self {
        key.0
    }
}

impl fmt::Display for ServiceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A value is over the size limit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("service value is {size} bytes of JSON; the limit is {MAX_OPAQUE_VALUE_BYTES}")]
pub struct OpaqueValueTooLarge {
    pub size: usize,
}

/// A JSON value of at most [`MAX_OPAQUE_VALUE_BYTES`] (64 KiB), which the library
/// stores and returns and never reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "serde_json::Value", into = "serde_json::Value")]
pub struct OpaqueValue(serde_json::Value);

impl OpaqueValue {
    pub fn new(value: serde_json::Value) -> Result<Self, OpaqueValueTooLarge> {
        let size = serde_json::to_vec(&value).map_or(usize::MAX, |bytes| bytes.len());
        if size > MAX_OPAQUE_VALUE_BYTES {
            return Err(OpaqueValueTooLarge { size });
        }
        Ok(Self(value))
    }

    /// Serialise `value` and keep it, if it fits.
    pub fn from_serialize<T: Serialize>(value: &T) -> Result<Self, OpaqueValueError> {
        let json = serde_json::to_value(value)?;
        Ok(Self::new(json)?)
    }

    pub fn as_json(&self) -> &serde_json::Value {
        &self.0
    }

    pub fn into_json(self) -> serde_json::Value {
        self.0
    }
}

impl TryFrom<serde_json::Value> for OpaqueValue {
    type Error = OpaqueValueTooLarge;

    fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<OpaqueValue> for serde_json::Value {
    fn from(value: OpaqueValue) -> Self {
        value.0
    }
}

/// Why a typed value could not become an [`OpaqueValue`].
#[derive(Debug, thiserror::Error)]
pub enum OpaqueValueError {
    #[error("value cannot be serialised: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error(transparent)]
    TooLarge(#[from] OpaqueValueTooLarge),
}

/// One service fact's content: a key and an opaque value (ADR-035 §2.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "ServiceValueWire", into = "ServiceValueWire")]
pub struct ServiceValue {
    pub key: ServiceKey,
    pub value: OpaqueValue,
}

impl ServiceValue {
    pub fn new(key: ServiceKey, value: OpaqueValue) -> Self {
        Self { key, value }
    }
}

/// `{"t":"Service","v":{"k":..,"v":..}}`
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", content = "v")]
enum ServiceValueWire {
    Service(ServiceValueBody),
}

#[derive(Serialize, Deserialize)]
struct ServiceValueBody {
    k: ServiceKey,
    v: OpaqueValue,
}

impl From<ServiceValue> for ServiceValueWire {
    fn from(value: ServiceValue) -> Self {
        Self::Service(ServiceValueBody {
            k: value.key,
            v: value.value,
        })
    }
}

impl From<ServiceValueWire> for ServiceValue {
    fn from(wire: ServiceValueWire) -> Self {
        let ServiceValueWire::Service(body) = wire;
        Self {
            key: body.k,
            value: body.v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    #[case::simple("recordings.take")]
    #[case::digits("bandcamp2.track-id")]
    #[case::hyphens_and_underscores("my-ns.last_synced-at")]
    #[case::numbers_only("1.2")]
    fn a_valid_key_is_accepted(#[case] key: &str) {
        let key = ServiceKey::new(key).unwrap();
        assert_eq!(
            format!("{}.{}", key.namespace(), key.name()),
            key.as_str().to_owned()
        );
    }

    #[rstest]
    #[case::empty("")]
    #[case::no_dot("recordings")]
    #[case::two_dots("a.b.c")]
    #[case::empty_namespace(".take")]
    #[case::empty_name("recordings.")]
    #[case::uppercase_namespace("Recordings.take")]
    #[case::uppercase_name("recordings.Take")]
    #[case::underscore_in_namespace("my_ns.take")]
    #[case::dot_in_name("recordings.ta.ke")]
    #[case::space("recordings.ta ke")]
    #[case::non_ascii("recördings.take")]
    #[case::slash("recordings.ta/ke")]
    fn an_invalid_key_is_refused(#[case] key: &str) {
        assert!(ServiceKey::new(key).is_err(), "{key:?}");
        assert!(
            serde_json::from_value::<ServiceKey>(json!(key)).is_err(),
            "{key:?} on the wire"
        );
    }

    #[test]
    fn a_value_up_to_the_limit_is_kept_and_one_over_is_refused() {
        // A JSON string costs its length plus two quotes.
        let fits = json!("x".repeat(MAX_OPAQUE_VALUE_BYTES - 2));
        assert!(OpaqueValue::new(fits).is_ok());
        let over = json!("x".repeat(MAX_OPAQUE_VALUE_BYTES - 1));
        assert_eq!(
            OpaqueValue::new(over).unwrap_err(),
            OpaqueValueTooLarge {
                size: MAX_OPAQUE_VALUE_BYTES + 1
            }
        );
    }

    #[test]
    fn the_limit_is_enforced_on_the_wire_too() {
        let over = json!("x".repeat(MAX_OPAQUE_VALUE_BYTES));
        assert!(serde_json::from_value::<OpaqueValue>(over).is_err());
    }

    #[test]
    fn from_serialize_reports_what_went_wrong() {
        assert!(OpaqueValue::from_serialize(&vec![1, 2, 3]).is_ok());
        let too_big = "x".repeat(MAX_OPAQUE_VALUE_BYTES);
        assert!(matches!(
            OpaqueValue::from_serialize(&too_big),
            Err(OpaqueValueError::TooLarge(_))
        ));
        // A map with a non-string key has no JSON form.
        let unserialisable = std::collections::BTreeMap::from([((1, 2), 3)]);
        assert!(matches!(
            OpaqueValue::from_serialize(&unserialisable),
            Err(OpaqueValueError::Serialize(_))
        ));
    }

    fn service_value() -> ServiceValue {
        ServiceValue::new(
            ServiceKey::new("recordings.parts").unwrap(),
            OpaqueValue::new(json!(["sha256:aa"])).unwrap(),
        )
    }

    #[test]
    fn the_wire_form_is_tagged_like_a_music_value() {
        let json = serde_json::to_string(&service_value()).unwrap();
        assert_eq!(
            json,
            r#"{"t":"Service","v":{"k":"recordings.parts","v":["sha256:aa"]}}"#
        );
        assert_eq!(
            serde_json::from_str::<ServiceValue>(&json).unwrap(),
            service_value()
        );
    }

    #[test]
    fn a_wire_value_of_another_kind_or_key_is_refused() {
        assert!(serde_json::from_str::<ServiceValue>(
            r#"{"t":"Title","v":{"k":"recordings.parts","v":1}}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ServiceValue>(
            r#"{"t":"Service","v":{"k":"Bad Key","v":1}}"#
        )
        .is_err());
    }

    #[test]
    fn the_value_is_returned_as_stored() {
        let value = service_value();
        assert_eq!(value.value.as_json(), &json!(["sha256:aa"]));
        assert_eq!(value.value.clone().into_json(), json!(["sha256:aa"]));
    }
}

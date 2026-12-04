//! The lifecycle of a library subject as a service fact (ADR-039 §11, ADR-033's bin as facts).
//!
//! `library.lifecycle` is a generic key: any service may state it about any subject it owns the
//! life of. The library stores it opaquely on write; its meaning is folded only in
//! `library_projection`: the latest value across sources, in stream order, is the state; no value
//! is the same as [`Lifecycle::Restored`].

use crate::service::{OpaqueValue, OpaqueValueError, ServiceKey, ServiceValue};
use serde::{Deserialize, Serialize};

/// The service key of a lifecycle fact.
pub const LIFECYCLE_KEY: &str = "library.lifecycle";

/// Where a subject is in its life. The log is never rewritten: a later value replaces an earlier
/// one in the fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    /// Moved to the bin: hidden from lists, nothing deleted, undone by `Restored`.
    Binned,
    /// Taken out of the bin again: as if never binned.
    Restored,
    /// Whatever the subject holds on disk was freed. What that means is the subject's owner's:
    /// for a recording, "audio deleted for good; a restore can re-import it only if the original
    /// card still holds the files" (ADR-039 §11).
    Purged,
}

/// A value of `library.lifecycle` that is not a lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed {LIFECYCLE_KEY} value: {0}")]
pub struct LifecycleDecodeError(pub String);

impl Lifecycle {
    /// The fact's value for the library to store.
    pub fn encode(&self) -> Result<ServiceValue, OpaqueValueError> {
        let key = ServiceKey::new(LIFECYCLE_KEY).expect("the lifecycle key is a valid service key");
        Ok(ServiceValue::new(key, OpaqueValue::from_serialize(self)?))
    }

    /// The typed value; `None` if `value` is of another key, `Some(Err(_))` if it is of this key
    /// and malformed (the same convention as the recordings facts).
    pub fn decode(value: &ServiceValue) -> Option<Result<Self, LifecycleDecodeError>> {
        if value.key.as_str() != LIFECYCLE_KEY {
            return None;
        }
        Some(
            serde_json::from_value(value.value.as_json().clone())
                .map_err(|e| LifecycleDecodeError(e.to_string())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn every_state_round_trips_as_a_plain_word() {
        for (state, word) in [
            (Lifecycle::Binned, "binned"),
            (Lifecycle::Restored, "restored"),
            (Lifecycle::Purged, "purged"),
        ] {
            let encoded = state.encode().unwrap();
            assert_eq!(encoded.key.as_str(), "library.lifecycle");
            assert_eq!(encoded.value.as_json(), &json!(word));
            assert_eq!(Lifecycle::decode(&encoded), Some(Ok(state)));
        }
    }

    #[test]
    fn another_key_is_not_a_lifecycle_and_a_bad_value_is_malformed() {
        let other = ServiceValue::new(
            ServiceKey::new("recordings.title").unwrap(),
            OpaqueValue::new(json!("binned")).unwrap(),
        );
        assert_eq!(Lifecycle::decode(&other), None);
        let bad = ServiceValue::new(
            ServiceKey::new(LIFECYCLE_KEY).unwrap(),
            OpaqueValue::new(json!("shredded")).unwrap(),
        );
        assert!(matches!(Lifecycle::decode(&bad), Some(Err(_))));
    }
}

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The identity of one recording for its whole life (ADR-039 §6.2). A recording is
/// not a [`ContentHash`](crate::ContentHash): its facts are keyed by the entity
/// `recording:<uuid>`, which is made here and nowhere else.
///
/// On the wire and when printed it is the bare UUID; [`entity`](Self::entity) is
/// the fact entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecordingId(Uuid);

/// The text is not a recording id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a recording id (expected a UUID, or recording:<uuid>): {0:?}")]
pub struct RecordingIdParseError(String);

impl RecordingId {
    /// The prefix of a recording's fact entity.
    const ENTITY_PREFIX: &'static str = "recording:";

    pub const fn new(id: Uuid) -> Self {
        Self(id)
    }

    pub fn uuid(&self) -> Uuid {
        self.0
    }

    /// The entity this recording's facts are keyed by: `recording:<uuid>`.
    pub fn entity(&self) -> String {
        format!("{}{}", Self::ENTITY_PREFIX, self.0.hyphenated())
    }

    /// The recording a fact entity names: exactly what [`entity`](Self::entity)
    /// makes, nothing looser (no bare UUID, no uppercase).
    pub fn from_entity(entity: &str) -> Option<Self> {
        let id = Self::parse_uuid(entity.strip_prefix(Self::ENTITY_PREFIX)?)?;
        (id.entity() == entity).then_some(id)
    }

    /// The hyphenated 36-character form only: `Uuid::parse_str` would also take
    /// braced, URN and simple forms.
    fn parse_uuid(text: &str) -> Option<Self> {
        if text.len() != 36 {
            return None;
        }
        Uuid::parse_str(text).ok().map(Self)
    }
}

impl fmt::Display for RecordingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.hyphenated())
    }
}

impl FromStr for RecordingId {
    type Err = RecordingIdParseError;

    /// A bare UUID, or `recording:<uuid>`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bare = text.strip_prefix(Self::ENTITY_PREFIX).unwrap_or(text);
        Self::parse_uuid(bare).ok_or_else(|| RecordingIdParseError(text.to_owned()))
    }
}

impl From<Uuid> for RecordingId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    const UUID: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";

    fn id() -> RecordingId {
        UUID.parse().unwrap()
    }

    #[test]
    fn prints_as_the_bare_uuid_and_the_entity_is_prefixed() {
        assert_eq!(id().to_string(), UUID);
        assert_eq!(id().entity(), format!("recording:{UUID}"));
    }

    #[rstest]
    #[case::bare(UUID.to_string())]
    #[case::entity(format!("recording:{UUID}"))]
    #[case::uppercase(UUID.to_uppercase())]
    fn parses_a_bare_uuid_or_an_entity(#[case] text: String) {
        assert_eq!(text.parse::<RecordingId>().unwrap(), id());
    }

    #[rstest]
    #[case::empty("")]
    #[case::prefix_only("recording:")]
    #[case::not_hex("recording:zzzzzzzz-5f60-4718-8293-a4b5c6d7e8f9")]
    #[case::simple_form("1b2c3d4e5f6047188293a4b5c6d7e8f9")]
    #[case::braced("{1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9}")]
    #[case::urn("urn:uuid:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9")]
    #[case::other_prefix("track:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9")]
    #[case::double_prefix("recording:recording:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9")]
    #[case::trailing(" 1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9")]
    fn refuses_anything_else(#[case] text: &str) {
        assert!(text.parse::<RecordingId>().is_err(), "{text:?}");
    }

    #[test]
    fn an_entity_is_read_back_exactly() {
        assert_eq!(RecordingId::from_entity(&id().entity()), Some(id()));
        // A bare UUID or an uppercase entity is not what `entity()` makes.
        assert_eq!(RecordingId::from_entity(UUID), None);
        assert_eq!(
            RecordingId::from_entity(&format!("recording:{}", UUID.to_uppercase())),
            None
        );
        assert_eq!(RecordingId::from_entity("sha256:abc"), None);
    }

    #[test]
    fn is_made_from_and_gives_back_its_uuid() {
        let uuid = Uuid::parse_str(UUID).unwrap();
        assert_eq!(RecordingId::new(uuid), id());
        assert_eq!(RecordingId::from(uuid), id());
        assert_eq!(id().uuid(), uuid);
    }

    #[test]
    fn a_refusal_names_the_text() {
        let error = "nope".parse::<RecordingId>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "not a recording id (expected a UUID, or recording:<uuid>): \"nope\""
        );
    }

    #[test]
    fn serialises_as_the_bare_uuid() {
        let json = serde_json::to_string(&id()).unwrap();
        assert_eq!(json, format!("\"{UUID}\""));
        assert_eq!(serde_json::from_str::<RecordingId>(&json).unwrap(), id());
        assert!(serde_json::from_str::<RecordingId>("\"nope\"").is_err());
    }
}

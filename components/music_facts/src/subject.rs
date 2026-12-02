use music_primitives::{CanonicalHash, ContentHash, RecordingId};
use serde::{Deserialize, Serialize};
use std::fmt;

/// What a layered service fact is about (ADR-039 §6.6): an owned track or a take,
/// named by its content hash, or a recording, named by its id.
///
/// This is the one place a fact entity is made from a subject and read back.
/// Wire form: the entity string (`sha256:<hex>` or `recording:<uuid>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Subject {
    Content(CanonicalHash),
    Recording(RecordingId),
}

/// The text is not the entity of any subject.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a subject entity (a full sha256 hash or recording:<uuid>): {0:?}")]
pub struct SubjectParseError(String);

impl Subject {
    /// The entity the subject's facts are keyed by.
    pub fn entity(&self) -> String {
        match self {
            Subject::Content(hash) => hash.as_str().to_owned(),
            Subject::Recording(id) => id.entity(),
        }
    }

    /// The subject an entity names, or `None` for anything that is neither a full
    /// content hash nor `recording:<uuid>`.
    pub fn parse_entity(entity: &str) -> Option<Subject> {
        if let Some(id) = RecordingId::from_entity(entity) {
            return Some(Subject::Recording(id));
        }
        CanonicalHash::try_from(ContentHash::new(entity))
            .ok()
            .map(Subject::Content)
    }

    pub fn is_recording(&self) -> bool {
        matches!(self, Subject::Recording(_))
    }
}

impl TryFrom<String> for Subject {
    type Error = SubjectParseError;

    fn try_from(entity: String) -> Result<Self, Self::Error> {
        Subject::parse_entity(&entity).ok_or(SubjectParseError(entity))
    }
}

impl From<Subject> for String {
    fn from(subject: Subject) -> Self {
        subject.entity()
    }
}

impl From<CanonicalHash> for Subject {
    fn from(hash: CanonicalHash) -> Self {
        Subject::Content(hash)
    }
}

impl From<RecordingId> for Subject {
    fn from(id: RecordingId) -> Self {
        Subject::Recording(id)
    }
}

impl fmt::Display for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.entity())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    fn hash() -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!(
            "sha256:{}",
            "0123456789abcdef".repeat(4)
        )))
        .unwrap()
    }

    fn recording() -> RecordingId {
        "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
    }

    #[test]
    fn a_content_subject_is_keyed_by_its_hash() {
        let subject = Subject::Content(hash());
        assert_eq!(subject.entity(), hash().as_str());
        assert_eq!(Subject::parse_entity(&subject.entity()), Some(subject));
    }

    #[test]
    fn a_recording_subject_is_keyed_by_recording_and_its_uuid() {
        let subject = Subject::Recording(recording());
        assert_eq!(
            subject.entity(),
            "recording:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9"
        );
        assert_eq!(subject.to_string(), subject.entity());
        assert_eq!(Subject::parse_entity(&subject.entity()), Some(subject));
    }

    #[rstest]
    #[case::empty("")]
    #[case::short_hash("sha256:9fb4105e")]
    #[case::bare_hash_hex(&"0123456789abcdef".repeat(4))]
    #[case::bare_uuid("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9")]
    #[case::bad_recording("recording:nope")]
    #[case::playlist("playlist:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9")]
    fn anything_else_is_no_subject(#[case] entity: &str) {
        assert_eq!(Subject::parse_entity(entity), None);
        assert!(serde_json::from_str::<Subject>(&format!("\"{entity}\"")).is_err());
    }

    #[test]
    fn the_wire_form_is_the_entity_string() {
        let subject = Subject::Recording(recording());
        let json = serde_json::to_string(&subject).unwrap();
        assert_eq!(json, "\"recording:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9\"");
        assert_eq!(serde_json::from_str::<Subject>(&json).unwrap(), subject);
        assert!(subject.is_recording());
        assert!(!Subject::from(hash()).is_recording());
        assert_eq!(Subject::from(recording()), subject);
    }
}

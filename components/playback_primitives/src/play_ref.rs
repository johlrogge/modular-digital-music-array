use std::fmt::Display;

use music_primitives::{CanonicalHash, RecordingId};
use serde::{Deserialize, Serialize};

/// What is audible, or held as a listen (ADR-065 §4): a library track by its full hash, or a
/// recording by its id. Only the audible item and the held listen are a `PlayRef`; the queue,
/// the held track and the play facts stay [`CanonicalHash`] (ADR-026), so a recording can never
/// be queued or write a play.
///
/// On the wire a track is the bare hash, as it was before recordings could play, and a recording
/// is `{"recording": "<uuid>"}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "Wire", into = "Wire")]
pub enum PlayRef {
    Track(CanonicalHash),
    Recording(RecordingId),
}

/// The wire form of [`PlayRef`]: untagged, so a track stays a bare string.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Wire {
    Track(CanonicalHash),
    Recording { recording: RecordingId },
}

impl From<Wire> for PlayRef {
    fn from(wire: Wire) -> Self {
        match wire {
            Wire::Track(hash) => PlayRef::Track(hash),
            Wire::Recording { recording } => PlayRef::Recording(recording),
        }
    }
}

impl From<PlayRef> for Wire {
    fn from(item: PlayRef) -> Self {
        match item {
            PlayRef::Track(hash) => Wire::Track(hash),
            PlayRef::Recording(recording) => Wire::Recording { recording },
        }
    }
}

impl PlayRef {
    /// The track, if this is one.
    pub fn track(&self) -> Option<&CanonicalHash> {
        match self {
            PlayRef::Track(hash) => Some(hash),
            PlayRef::Recording(_) => None,
        }
    }

    /// The recording, if this is one.
    pub fn recording(&self) -> Option<RecordingId> {
        match self {
            PlayRef::Track(_) => None,
            PlayRef::Recording(id) => Some(*id),
        }
    }
}

impl From<CanonicalHash> for PlayRef {
    fn from(hash: CanonicalHash) -> Self {
        PlayRef::Track(hash)
    }
}

impl From<RecordingId> for PlayRef {
    fn from(id: RecordingId) -> Self {
        PlayRef::Recording(id)
    }
}

/// A track as its hash; a recording as its fact entity, `recording:<uuid>`.
impl Display for PlayRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlayRef::Track(hash) => hash.fmt(f),
            PlayRef::Recording(id) => f.write_str(&id.entity()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use music_primitives::ContentHash;
    use pretty_assertions::assert_eq;

    const HASH: &str = "sha256:9fb4105e0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5";
    const UUID: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";

    fn track() -> PlayRef {
        PlayRef::Track(CanonicalHash::try_from(ContentHash::new(HASH)).unwrap())
    }

    fn recording() -> PlayRef {
        PlayRef::Recording(UUID.parse().unwrap())
    }

    /// Golden: a track is exactly the bare hash it was before recordings could play.
    #[test]
    fn a_track_is_the_bare_hash_on_the_wire() {
        let json = serde_json::to_string(&track()).unwrap();
        assert_eq!(json, format!("\"{HASH}\""));
        assert_eq!(serde_json::from_str::<PlayRef>(&json).unwrap(), track());
    }

    /// Golden: a recording is an object naming it.
    #[test]
    fn a_recording_is_an_object_naming_it_on_the_wire() {
        let json = serde_json::to_string(&recording()).unwrap();
        assert_eq!(json, format!(r#"{{"recording":"{UUID}"}}"#));
        assert_eq!(serde_json::from_str::<PlayRef>(&json).unwrap(), recording());
    }

    #[test]
    fn neither_a_short_hash_nor_a_bare_uuid_is_one() {
        for json in [
            r#""9fb4105e""#.to_string(),
            format!("\"{UUID}\""),
            r#"{"recording":"nope"}"#.to_string(),
            r#"{"track":"x"}"#.to_string(),
        ] {
            assert!(serde_json::from_str::<PlayRef>(&json).is_err(), "{json}");
        }
    }

    #[test]
    fn says_which_it_is_and_prints_as_its_name() {
        assert_eq!(track().track().map(|h| h.as_str()), Some(HASH));
        assert_eq!(track().recording(), None);
        assert_eq!(recording().track(), None);
        assert_eq!(recording().recording(), Some(UUID.parse().unwrap()));
        assert_eq!(track().to_string(), HASH);
        assert_eq!(recording().to_string(), format!("recording:{UUID}"));
    }
}

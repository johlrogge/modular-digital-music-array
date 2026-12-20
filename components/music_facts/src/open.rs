//! Facts a reader may not know (ADR-053). A fact-log line, a replica or an IPC field
//! decodes as [`OpenMusicValue`]: either a [`MusicValue`] this build knows, or an
//! unknown attribute kept as `{t, v}` JSON. The tag then says whose it is
//! ([`FactTag`]).

use crate::{ContentHash, FactSource, MusicValue, OpaqueValue, ServiceKey};
use stainless_facts::{Attr, OpenFact, UnknownAttribute};

/// A [`MusicValue`], or an attribute this build cannot decode.
pub type OpenMusicValue = Attr<MusicValue>;

// A writer inside this build only has known values: the open form of a `MusicValue` is
// `Known`, and serializes to the bytes the value always had.
impl From<MusicValue> for OpenMusicValue {
    fn from(value: MusicValue) -> Self {
        Attr::Known(value)
    }
}

/// A service fact in the owned log's shape (ADR-035, ADR-053): the dotted tag `key` with
/// `value`, `{"t":"rekordbox.composer","v":"..."}`. The library never reads into it.
pub fn dotted_service_value(key: &ServiceKey, value: OpaqueValue) -> OpenMusicValue {
    Attr::Unknown(UnknownAttribute {
        t: key.to_string(),
        v: value.into_json(),
    })
}

/// A fact whose attribute this build may not know.
pub type OpenMusicFact = OpenFact<ContentHash, MusicValue, FactSource>;

/// An attribute as the pair shown to people: a known value as its display name and text,
/// an unknown one as its tag and the compact JSON of its value (ADR-053 §4). The one
/// rendering for `mdma library fact` and the dedup leftovers.
pub fn display_open(value: &OpenMusicValue) -> (String, String) {
    match value {
        Attr::Known(known) => display_known(known),
        Attr::Unknown(unknown) => display_unknown(unknown),
    }
}

/// [`display_open`] of a value this build knows.
pub fn display_known(value: &MusicValue) -> (String, String) {
    (value.display_name().to_string(), value.to_string())
}

/// [`display_open`] of an attribute this build cannot decode.
pub fn display_unknown(unknown: &UnknownAttribute) -> (String, String) {
    (unknown.t.clone(), unknown.v.to_string())
}

/// The tag of the [`ServiceValue`](crate::ServiceValue) wrapper, `{"t":"Service","v":{"k":..}}`
/// (ADR-035 §2): the key is inside the value, not the tag.
const SERVICE_WRAPPER_TAG: &str = "Service";

/// Whose a fact is, by its tag (ADR-053 §3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactTag {
    /// A [`MusicValue`] this build knows.
    Library,
    /// A service-owned kind: a dotted tag that is a [`ServiceKey`], or the
    /// `Service` wrapper carrying one. No [`MusicValue`] tag contains a dot.
    Service(ServiceKey),
    /// Library vocabulary from a newer build: an undotted tag this build does not
    /// know, or a known tag whose payload does not decode. Holds the tag.
    NewerLibrary(String),
    /// Malformed writer output: a dotted tag that is no [`ServiceKey`], or a `Service`
    /// wrapper whose key is none. No library tag contains a dot, so a newer build
    /// cannot have written it and upgrading never helps. Holds the tag.
    Malformed(String),
}

/// Whose an attribute this build cannot decode is: [`FactTag`] without `Library`, which
/// an unknown attribute never is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnknownKind {
    /// A service-owned kind (see [`FactTag::Service`]).
    Service(ServiceKey),
    /// Library vocabulary from a newer build (see [`FactTag::NewerLibrary`]).
    NewerLibrary(String),
    /// Malformed writer output (see [`FactTag::Malformed`]).
    Malformed(String),
}

impl From<UnknownKind> for FactTag {
    fn from(kind: UnknownKind) -> Self {
        match kind {
            UnknownKind::Service(key) => Self::Service(key),
            UnknownKind::NewerLibrary(tag) => Self::NewerLibrary(tag),
            UnknownKind::Malformed(tag) => Self::Malformed(tag),
        }
    }
}

impl FactTag {
    /// The tag of an attribute, known or not.
    pub fn of(attribute: &OpenMusicValue) -> Self {
        match attribute {
            Attr::Known(_) => Self::Library,
            Attr::Unknown(unknown) => Self::of_unknown(unknown).into(),
        }
    }

    /// The tag of an attribute this build cannot decode.
    pub fn of_unknown(unknown: &UnknownAttribute) -> UnknownKind {
        // The service key a tag claims, if it claims one at all: a wrapper without a
        // usable key is as malformed as a bad dotted tag.
        let claimed: Option<Option<ServiceKey>> = if unknown.t == SERVICE_WRAPPER_TAG {
            Some(
                unknown
                    .v
                    .get("k")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|key| ServiceKey::new(key).ok()),
            )
        } else if unknown.t.contains('.') {
            Some(ServiceKey::new(unknown.t.as_str()).ok())
        } else {
            None
        };
        match claimed {
            Some(Some(key)) => UnknownKind::Service(key),
            Some(None) => UnknownKind::Malformed(unknown.t.clone()),
            None => UnknownKind::NewerLibrary(unknown.t.clone()),
        }
    }

    /// Whether an unknown attribute is the `Service` wrapper (`{"t":"Service","v":{"k":..}}`,
    /// the shape of the layer logs) rather than a dotted tag (the owned log's).
    pub fn is_service_wrapper(unknown: &UnknownAttribute) -> bool {
        unknown.t == SERVICE_WRAPPER_TAG
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    fn unknown(t: &str, v: serde_json::Value) -> OpenMusicValue {
        Attr::Unknown(UnknownAttribute { t: t.into(), v })
    }

    fn decode(json: &str) -> OpenMusicValue {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_music_value_converts_to_its_known_open_form_with_the_same_bytes() {
        let value = MusicValue::ItemId("p1".to_string());
        let open: OpenMusicValue = value.clone().into();
        assert_eq!(open, Attr::Known(value.clone()));
        assert_eq!(
            serde_json::to_string(&open).unwrap(),
            serde_json::to_string(&value).unwrap()
        );
    }

    #[test]
    fn a_known_value_is_library() {
        let attr = decode(r#"{"t":"Title","v":"Song"}"#);
        assert!(matches!(attr, Attr::Known(_)));
        assert_eq!(FactTag::of(&attr), FactTag::Library);
    }

    #[test]
    fn a_dotted_key_is_a_service_kind() {
        let attr = decode(r#"{"t":"recordings.take","v":{"n":1}}"#);
        assert_eq!(
            FactTag::of(&attr),
            FactTag::Service(ServiceKey::new("recordings.take").unwrap())
        );
    }

    #[test]
    fn a_dotted_service_value_is_the_service_kind_of_its_key_with_the_value_as_given() {
        let key = ServiceKey::new("rekordbox.composer").unwrap();
        let open = dotted_service_value(&key, OpaqueValue::new(json!("Comp")).unwrap());
        assert_eq!(FactTag::of(&open), FactTag::Service(key));
        assert_eq!(
            serde_json::to_string(&open).unwrap(),
            r#"{"t":"rekordbox.composer","v":"Comp"}"#
        );
        assert_eq!(decode(r#"{"t":"rekordbox.composer","v":"Comp"}"#), open);
    }

    #[test]
    fn the_service_wrapper_is_a_service_kind_by_its_key() {
        let attr = decode(r#"{"t":"Service","v":{"k":"recordings.parts","v":[1]}}"#);
        assert_eq!(
            FactTag::of(&attr),
            FactTag::Service(ServiceKey::new("recordings.parts").unwrap())
        );
    }

    #[test]
    fn an_undotted_unknown_tag_is_newer_library() {
        assert_eq!(
            FactTag::of(&unknown("FileTag", json!(1))),
            FactTag::NewerLibrary("FileTag".to_owned())
        );
    }

    /// No library tag has a dot, so a dotted tag that is no service key is malformed
    /// output, never a newer build's kind: upgrading cannot fix it.
    #[rstest]
    #[case::two_dots("Not.A.Key")]
    #[case::uppercase_namespace("Recordings.take")]
    #[case::empty_name("recordings.")]
    fn a_dotted_tag_that_is_no_service_key_is_malformed(#[case] tag: &str) {
        assert_eq!(
            FactTag::of(&unknown(tag, json!(1))),
            FactTag::Malformed(tag.to_owned())
        );
    }

    #[rstest]
    #[case::no_dot(json!({"k": "nodot", "v": 1}))]
    #[case::no_key(json!({"v": 1}))]
    #[case::key_not_text(json!({"k": 7, "v": 1}))]
    fn a_wrapper_without_a_valid_key_is_malformed(#[case] body: serde_json::Value) {
        assert_eq!(
            FactTag::of(&unknown("Service", body)),
            FactTag::Malformed("Service".to_owned())
        );
    }

    #[test]
    fn a_known_tag_with_a_payload_that_does_not_decode_is_newer_library() {
        let attr = decode(r#"{"t":"Title","v":{"surprise":true}}"#);
        assert_eq!(FactTag::of(&attr), FactTag::NewerLibrary("Title".into()));
    }

    /// A reader that does not know the undo mark (or a mark of a newer shape) sees an unknown
    /// attribute of the library's vocabulary, not a failure (ADR-053).
    #[test]
    fn a_grid_step_mark_this_build_cannot_decode_is_newer_library() {
        let known =
            decode(r#"{"t":"UserGridStep","v":{"step":"undo","at":"2026-12-19T10:00:00Z"}}"#);
        assert_eq!(FactTag::of(&known), FactTag::Library);
        let newer =
            decode(r#"{"t":"UserGridStep","v":{"step":"sideways","at":"2026-12-19T10:00:00Z"}}"#);
        assert_eq!(
            FactTag::of(&newer),
            FactTag::NewerLibrary("UserGridStep".into())
        );
    }

    /// The user's cue on a beat is a library attribute here, and an unknown one to a reader
    /// that predates it (ADR-053): `unknown` stands for that older reader.
    #[test]
    fn a_cue_on_a_beat_is_a_library_attribute_and_one_of_a_newer_shape_is_newer_library() {
        let known =
            decode(r#"{"t":"CueOnBeat","v":{"beat":4,"kind":"Hot","label":null,"index":0}}"#);
        assert_eq!(FactTag::of(&known), FactTag::Library);
        let newer = decode(r#"{"t":"CueOnBeat","v":{"beat":"fourth","kind":"Hot"}}"#);
        assert_eq!(
            FactTag::of(&newer),
            FactTag::NewerLibrary("CueOnBeat".into())
        );
    }

    /// The dotted-tag rule only holds while no library tag has a dot. The tags are
    /// the serde tags, which serde lists when it meets one it does not know.
    #[test]
    fn no_music_value_tag_contains_a_dot() {
        let error = serde_json::from_str::<MusicValue>(r#"{"t":"\u0000nope","v":null}"#)
            .unwrap_err()
            .to_string();
        let tags: Vec<&str> = error
            .split("expected one of ")
            .nth(1)
            .unwrap_or_else(|| panic!("serde does not list the tags: {error}"))
            .split(", ")
            .map(|tag| tag.trim_matches('`'))
            .collect();
        assert!(tags.len() > 30, "too few tags found: {tags:?}");
        assert!(tags.contains(&"Title"), "{tags:?}");
        assert!(
            tags.iter().all(|tag| !tag.contains('.')),
            "a library tag with a dot would read as a service kind: {tags:?}"
        );
    }
}

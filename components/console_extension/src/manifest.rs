//! The extension manifest (`extension.json`): closed types, parsed once, so the console can draw
//! entries and titles without loading the module. See ADR-049 sections 2 and 3.

use serde::{Deserialize, Deserializer, Serialize};
use source_protocol::Capability;
use std::collections::BTreeSet;

/// The console API version an extension is written against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HostApi(pub u32);

impl HostApi {
    /// The only version this console supports.
    pub const CURRENT: HostApi = HostApi(1);
}

/// Why a manifest cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("the manifest is not valid: {0}")]
    Invalid(String),
    #[error("host_api {0} is not supported by this console")]
    UnsupportedHostApi(u32),
    #[error("the manifest requires a capability this console does not know")]
    UnknownCapability,
}

/// A contribution id: `[a-z0-9-]+`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bad id {0:?}: use lowercase letters, digits and '-'")]
pub struct BadId(String);

impl TryFrom<String> for Id {
    type Error = BadId;
    fn try_from(s: String) -> Result<Self, BadId> {
        let ok = !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if ok {
            Ok(Id(s))
        } else {
            Err(BadId(s))
        }
    }
}

impl From<Id> for String {
    fn from(id: Id) -> String {
        id.0
    }
}

impl Id {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `name` is a module file name: `[A-Za-z0-9_-]+\.js`.
pub fn is_module_name(name: &str) -> bool {
    match name.strip_suffix(".js") {
        Some(stem) => {
            !stem.is_empty()
                && stem
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        }
        None => false,
    }
}

/// The module file named by a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ModuleName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bad module name {0:?}: expected [A-Za-z0-9_-]+.js")]
pub struct BadModuleName(String);

impl TryFrom<String> for ModuleName {
    type Error = BadModuleName;
    fn try_from(s: String) -> Result<Self, BadModuleName> {
        if is_module_name(&s) {
            Ok(ModuleName(s))
        } else {
            Err(BadModuleName(s))
        }
    }
}

impl From<ModuleName> for String {
    fn from(m: ModuleName) -> String {
        m.0
    }
}

impl ModuleName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Seconds between polls of a nav entry, clamped to 2..=60; 10 when not given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct PollSeconds(u32);

impl PollSeconds {
    pub const MIN: u32 = 2;
    pub const MAX: u32 = 60;

    pub fn get(self) -> u32 {
        self.0
    }
}

impl Default for PollSeconds {
    fn default() -> Self {
        PollSeconds(10)
    }
}

impl<'de> Deserialize<'de> for PollSeconds {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let n = i64::deserialize(d)?;
        Ok(PollSeconds(
            n.clamp(i64::from(Self::MIN), i64::from(Self::MAX)) as u32,
        ))
    }
}

/// The Settings section an entry goes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    Playback,
    Library,
    System,
}

/// A mount point on a built-in page. v1 has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mount {
    #[serde(rename = "recordings.top")]
    RecordingsTop,
}

/// One thing an extension adds to the console; one variant per slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "slot", rename_all = "snake_case", deny_unknown_fields)]
pub enum Contribution {
    Nav {
        id: Id,
        /// A named anchor of the console's menu. An unknown one is kept: placement is the console's.
        after: String,
        icon: String,
        title: String,
        #[serde(default)]
        poll_s: PollSeconds,
    },
    Page {
        id: Id,
        title: String,
    },
    Settings {
        section: SettingsSection,
        id: Id,
        icon: String,
        title: String,
        #[serde(default)]
        sub: String,
    },
    Panel {
        mount: Mount,
        id: Id,
    },
}

/// A parsed, valid `extension.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub host_api: HostApi,
    #[serde(default)]
    pub requires: BTreeSet<Capability>,
    pub module: ModuleName,
    #[serde(default)]
    pub contributes: Vec<Contribution>,
}

impl Manifest {
    /// Parse and check a manifest. The `host_api` is read first, so a manifest written for a newer
    /// console reads as unsupported rather than as whatever new thing it contains.
    pub fn parse(json: &str) -> Result<Manifest, ManifestError> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| ManifestError::Invalid(e.to_string()))?;
        let api = value
            .get("host_api")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| {
                ManifestError::Invalid("host_api is missing or not a non-negative integer".into())
            })?;
        let api = u32::try_from(api).unwrap_or(u32::MAX);
        if HostApi(api) != HostApi::CURRENT {
            return Err(ManifestError::UnsupportedHostApi(api));
        }
        let manifest: Manifest =
            serde_json::from_value(value).map_err(|e| ManifestError::Invalid(e.to_string()))?;
        if manifest.requires.contains(&Capability::Unknown) {
            return Err(ManifestError::UnknownCapability);
        }
        manifest.check()?;
        Ok(manifest)
    }

    /// The rules serde cannot express: `config` is never required (the console keeps its own
    /// route for it), titles are 1 to 60 characters, ids are unique within a slot, and every nav
    /// and settings entry points at a page of the same id.
    fn check(&self) -> Result<(), ManifestError> {
        let invalid = |msg: String| Err(ManifestError::Invalid(msg));
        if self.requires.contains(&Capability::Config) {
            return invalid("config cannot be required by an extension".into());
        }
        let mut seen: BTreeSet<(&'static str, &Id)> = BTreeSet::new();
        for c in &self.contributes {
            let (slot, id, title) = c.parts();
            if !seen.insert((slot, id)) {
                return invalid(format!("the {slot} id {} is used twice", id.as_str()));
            }
            if let Some(title) = title {
                if !(1..=MAX_TITLE_CHARS).contains(&title.chars().count()) {
                    return invalid(format!(
                        "the title of {slot} {} must be 1 to {MAX_TITLE_CHARS} characters",
                        id.as_str()
                    ));
                }
            }
        }
        for (slot, id) in seen.iter().filter(|(s, _)| *s == "nav" || *s == "settings") {
            if !seen.contains(&("page", *id)) {
                return invalid(format!(
                    "the {slot} entry {} has no page with that id",
                    id.as_str()
                ));
            }
        }
        Ok(())
    }
}

/// Longest title a contribution may have.
pub const MAX_TITLE_CHARS: usize = 60;

impl Contribution {
    /// The slot's name, the contribution's id and its title, when it has one.
    fn parts(&self) -> (&'static str, &Id, Option<&str>) {
        match self {
            Contribution::Nav { id, title, .. } => ("nav", id, Some(title)),
            Contribution::Page { id, title } => ("page", id, Some(title)),
            Contribution::Settings { id, title, .. } => ("settings", id, Some(title)),
            Contribution::Panel { id, .. } => ("panel", id, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const VALID: &str = r#"{
      "host_api": 1,
      "requires": ["import", "devices"],
      "module": "main.js",
      "contributes": [
        { "slot": "nav", "id": "drives", "after": "recordings", "icon": "usb", "title": "Drives", "poll_s": 10 },
        { "slot": "page", "id": "drives", "title": "Drives" },
        { "slot": "settings", "section": "system", "id": "drives", "icon": "usb", "title": "Drives", "sub": "Connected drives" },
        { "slot": "panel", "mount": "recordings.top", "id": "record" }
      ]
    }"#;

    fn with_contribution(c: &str) -> String {
        format!(r#"{{"host_api":1,"module":"main.js","contributes":[{c}]}}"#)
    }

    fn nav_poll(m: &Manifest) -> u32 {
        match &m.contributes[0] {
            Contribution::Nav { poll_s, .. } => poll_s.get(),
            other => panic!("not a nav: {other:?}"),
        }
    }

    #[test]
    fn a_valid_manifest_parses_into_closed_types() {
        let m = Manifest::parse(VALID).unwrap();
        assert_eq!(m.host_api, HostApi(1));
        assert_eq!(
            m.requires,
            BTreeSet::from([Capability::Import, Capability::Devices])
        );
        assert_eq!(m.module.as_str(), "main.js");
        assert_eq!(m.contributes.len(), 4);
        assert!(matches!(
            &m.contributes[3],
            Contribution::Panel {
                mount: Mount::RecordingsTop,
                ..
            }
        ));
        assert!(matches!(
            &m.contributes[2],
            Contribution::Settings {
                section: SettingsSection::System,
                ..
            }
        ));
    }

    #[test]
    fn an_unknown_slot_is_invalid() {
        let json = with_contribution(r#"{"slot":"toolbar","id":"x","title":"X"}"#);
        assert!(matches!(
            Manifest::parse(&json),
            Err(ManifestError::Invalid(_))
        ));
    }

    #[test]
    fn an_unknown_mount_or_field_is_invalid() {
        let json = with_contribution(r#"{"slot":"panel","mount":"home.top","id":"x"}"#);
        assert!(matches!(
            Manifest::parse(&json),
            Err(ManifestError::Invalid(_))
        ));
        let json = with_contribution(r#"{"slot":"page","id":"x","title":"X","color":"red"}"#);
        assert!(matches!(
            Manifest::parse(&json),
            Err(ManifestError::Invalid(_))
        ));
        let json = r#"{"host_api":1,"module":"main.js","extra":true}"#;
        assert!(matches!(
            Manifest::parse(json),
            Err(ManifestError::Invalid(_))
        ));
    }

    #[test]
    fn an_unknown_capability_breaks_the_manifest() {
        let json = r#"{"host_api":1,"requires":["import","teleport"],"module":"main.js"}"#;
        assert_eq!(Manifest::parse(json), Err(ManifestError::UnknownCapability));
    }

    #[test]
    fn bad_ids_and_module_names_are_invalid() {
        for id in ["", "Drives", "my_page", "a b", "a/b"] {
            let json = with_contribution(&format!(r#"{{"slot":"page","id":"{id}","title":"X"}}"#));
            assert!(
                matches!(Manifest::parse(&json), Err(ManifestError::Invalid(_))),
                "id {id:?}"
            );
        }
        for module in ["main", "../main.js", "sub/main.js", ".js", "main.mjs"] {
            let json = format!(r#"{{"host_api":1,"module":"{module}"}}"#);
            assert!(
                matches!(Manifest::parse(&json), Err(ManifestError::Invalid(_))),
                "module {module:?}"
            );
        }
    }

    #[test]
    fn an_unknown_after_anchor_is_kept_as_given() {
        let json = with_contribution(
            r#"{"slot":"nav","id":"x","after":"nowhere","icon":"usb","title":"X"},{"slot":"page","id":"x","title":"X"}"#,
        );
        let m = Manifest::parse(&json).unwrap();
        match &m.contributes[0] {
            Contribution::Nav { after, .. } => assert_eq!(after, "nowhere"),
            other => panic!("not a nav: {other:?}"),
        }
    }

    #[test]
    fn an_unsupported_host_api_is_reported_before_anything_else() {
        let json = r#"{"host_api":2,"module":"main.js","contributes":[{"slot":"hologram"}]}"#;
        assert_eq!(
            Manifest::parse(json),
            Err(ManifestError::UnsupportedHostApi(2))
        );
        assert_eq!(
            Manifest::parse(r#"{"host_api":0,"module":"main.js"}"#),
            Err(ManifestError::UnsupportedHostApi(0))
        );
        assert!(matches!(
            Manifest::parse(r#"{"module":"main.js"}"#),
            Err(ManifestError::Invalid(_))
        ));
    }

    #[test]
    fn poll_s_defaults_to_ten_and_is_clamped() {
        let nav = |poll: &str| {
            with_contribution(&format!(
                r#"{{"slot":"nav","id":"x","after":"home","icon":"usb","title":"X"{poll}}},{{"slot":"page","id":"x","title":"X"}}"#
            ))
        };
        assert_eq!(nav_poll(&Manifest::parse(&nav("")).unwrap()), 10);
        for (given, want) in [
            (0, 2),
            (1, 2),
            (2, 2),
            (30, 30),
            (60, 60),
            (61, 60),
            (9999, 60),
            (-5, 2),
        ] {
            let json = nav(&format!(r#","poll_s":{given}"#));
            assert_eq!(
                nav_poll(&Manifest::parse(&json).unwrap()),
                want,
                "poll_s {given}"
            );
        }
    }

    fn invalid(json: &str) -> bool {
        matches!(Manifest::parse(json), Err(ManifestError::Invalid(_)))
    }

    #[test]
    fn a_nav_or_settings_entry_needs_a_page_with_its_id() {
        let nav = r#"{"slot":"nav","id":"drives","after":"home","icon":"usb","title":"D"}"#;
        let page = |id: &str| format!(r#"{{"slot":"page","id":"{id}","title":"P"}}"#);
        let settings =
            r#"{"slot":"settings","section":"system","id":"drives","icon":"usb","title":"D"}"#;
        // No page at all.
        assert!(invalid(&with_contribution(nav)));
        // A page with another id.
        assert!(invalid(&with_contribution(&format!(
            "{nav},{}",
            page("other")
        ))));
        assert!(invalid(&with_contribution(settings)));
        assert!(invalid(&with_contribution(&format!(
            "{settings},{}",
            page("other")
        ))));
        // A page with the same id.
        assert!(Manifest::parse(&with_contribution(&format!("{nav},{}", page("drives")))).is_ok());
        assert!(Manifest::parse(&with_contribution(&format!(
            "{settings},{}",
            page("drives")
        )))
        .is_ok());
    }

    #[test]
    fn the_reference_error_names_the_id() {
        let nav = r#"{"slot":"nav","id":"drives","after":"home","icon":"usb","title":"D"}"#;
        match Manifest::parse(&with_contribution(nav)) {
            Err(ManifestError::Invalid(msg)) => assert!(msg.contains("drives"), "{msg}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ids_are_unique_within_a_slot() {
        let page = r#"{"slot":"page","id":"p","title":"P"}"#;
        assert!(invalid(&with_contribution(&format!("{page},{page}"))));
        let nav = r#"{"slot":"nav","id":"p","after":"home","icon":"usb","title":"D"}"#;
        assert!(invalid(&with_contribution(&format!("{page},{nav},{nav}"))));
        let panel = r#"{"slot":"panel","mount":"recordings.top","id":"r"}"#;
        assert!(invalid(&with_contribution(&format!("{panel},{panel}"))));
        // The same id in different slots is how a nav entry points at its page.
        assert!(Manifest::parse(&with_contribution(&format!("{page},{nav}"))).is_ok());
    }

    #[test]
    fn config_cannot_be_required_and_empty_requires_is_fine() {
        assert!(invalid(
            r#"{"host_api":1,"requires":["config"],"module":"main.js"}"#
        ));
        assert!(Manifest::parse(r#"{"host_api":1,"requires":[],"module":"main.js"}"#).is_ok());
        assert!(Manifest::parse(r#"{"host_api":1,"module":"main.js"}"#).is_ok());
    }

    #[test]
    fn titles_are_one_to_sixty_characters() {
        let long = "x".repeat(61);
        let ok = "x".repeat(60);
        for (title, good) in [("", false), (long.as_str(), false), (ok.as_str(), true)] {
            let json =
                with_contribution(&format!(r#"{{"slot":"page","id":"p","title":"{title}"}}"#));
            assert_eq!(
                Manifest::parse(&json).is_ok(),
                good,
                "{} chars",
                title.chars().count()
            );
        }
    }

    #[test]
    fn a_float_poll_s_is_invalid() {
        let json = with_contribution(
            r#"{"slot":"nav","id":"p","after":"home","icon":"usb","title":"D","poll_s":5.5},{"slot":"page","id":"p","title":"P"}"#,
        );
        assert!(invalid(&json));
    }

    #[test]
    fn a_non_integer_host_api_says_so() {
        for json in [
            r#"{"host_api":"1","module":"main.js"}"#,
            r#"{"host_api":-1,"module":"main.js"}"#,
        ] {
            match Manifest::parse(json) {
                Err(ManifestError::Invalid(msg)) => {
                    assert!(msg.contains("non-negative integer"), "{msg}")
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn json_garbage_is_invalid() {
        assert!(matches!(
            Manifest::parse("not json"),
            Err(ManifestError::Invalid(_))
        ));
    }

    #[test]
    fn module_names_follow_the_pattern() {
        for ok in ["main.js", "a_b-c.js", "A1.js"] {
            assert!(is_module_name(ok), "{ok}");
        }
        for bad in ["", ".js", "a.json", "a b.js", "a.b.js", "é.js", "a/b.js"] {
            assert!(!is_module_name(bad), "{bad}");
        }
    }
}

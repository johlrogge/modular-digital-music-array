//! Names that carry their rule: a package name and a content tag.

use crate::tag::tag_of;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Whether `pkg` is a package name an extension may have: `mdma-[a-z0-9-]+`.
pub fn is_pkg_name(pkg: &str) -> bool {
    pkg.strip_prefix("mdma-").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

/// The package an extension belongs to: `mdma-[a-z0-9-]+`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PkgName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a package name: expected mdma-[a-z0-9-]+")]
pub struct BadPkgName(String);

impl TryFrom<String> for PkgName {
    type Error = BadPkgName;
    fn try_from(s: String) -> Result<Self, BadPkgName> {
        if is_pkg_name(&s) {
            Ok(PkgName(s))
        } else {
            Err(BadPkgName(s))
        }
    }
}

impl TryFrom<&str> for PkgName {
    type Error = BadPkgName;
    fn try_from(s: &str) -> Result<Self, BadPkgName> {
        PkgName::try_from(s.to_string())
    }
}

impl From<PkgName> for String {
    fn from(p: PkgName) -> String {
        p.0
    }
}

impl PkgName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PkgName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The content tag of an extension snapshot: 8 hex digits. Only a snapshot makes one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct Tag(String);

impl Tag {
    pub(crate) fn of_snapshot(files: &BTreeMap<String, Vec<u8>>) -> Tag {
        Tag(tag_of(
            files.iter().map(|(n, b)| (n.as_str(), b.as_slice())),
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names_follow_the_pattern() {
        for ok in ["mdma-usb", "mdma-a-1"] {
            assert!(PkgName::try_from(ok).is_ok(), "{ok}");
        }
        for bad in [
            "usb",
            "mdma-",
            "mdma-Usb",
            "mdma_usb",
            "other-usb",
            "mdma-a/b",
            "mdma-é",
        ] {
            assert!(PkgName::try_from(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_package_name_serializes_as_a_plain_string() {
        let p = PkgName::try_from("mdma-usb").unwrap();
        assert_eq!(serde_json::to_string(&p).unwrap(), "\"mdma-usb\"");
        assert_eq!(p.to_string(), "mdma-usb");
        assert!(serde_json::from_str::<PkgName>("\"nope\"").is_err());
    }
}

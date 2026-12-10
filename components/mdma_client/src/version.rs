//! Release versions (`MAJOR.MINOR.PATCH`), and what a node's version says about the
//! client that asks: whether the node is newer than the client.

use std::fmt;
use std::str::FromStr;

/// A release version, `MAJOR.MINOR.PATCH`. Versions compare by number, not by text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// The git tag of the release: `v0.55.0`.
    pub fn tag(self) -> String {
        format!("v{self}")
    }
}

impl FromStr for Version {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const WHAT: &str = "is not a release version like 0.55.0";
        let number = |part: &str| {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(WHAT);
            }
            part.parse::<u64>().map_err(|_| WHAT)
        };
        let mut parts = s.strip_prefix('v').unwrap_or(s).split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(WHAT);
        };
        Ok(Self {
            major: number(major)?,
            minor: number(minor)?,
            patch: number(patch)?,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// What is known of the node's version against the client's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeAge {
    /// The node is newer than the client.
    Newer(Version),
    /// The node is the same version or older.
    NotNewer,
    /// The node has not said, or a version could not be read.
    Unknown,
}

impl NodeAge {
    /// `node` against `own`, both as text; `Unknown` when either is no release version.
    pub fn of(node: &str, own: &str) -> Self {
        match (node.parse::<Version>(), own.parse::<Version>()) {
            (Ok(node), Ok(own)) if node > own => Self::Newer(node),
            (Ok(_), Ok(_)) => Self::NotNewer,
            _ => Self::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn a_version_is_three_numbers_with_an_optional_v() {
        assert_eq!(v("0.55.0").to_string(), "0.55.0");
        assert_eq!(v("v0.55.0"), v("0.55.0"));
        assert_eq!(v("0.55.0").tag(), "v0.55.0");
        for bad in [
            "", "0.55", "0.55.0.1", "a.b.c", "0.55.x", "v", "0..1", "-1.0.0", "+1.0.0",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn versions_compare_by_number_not_by_text() {
        assert!(v("0.9.0") < v("0.10.0"));
        assert!(v("0.54.1") < v("0.55.0"));
        assert!(v("1.0.0") > v("0.99.99"));
    }

    #[test]
    fn a_node_is_newer_only_by_number() {
        assert_eq!(NodeAge::of("0.60.0", "0.59.2"), NodeAge::Newer(v("0.60.0")));
        assert_eq!(NodeAge::of("0.10.0", "0.9.0"), NodeAge::Newer(v("0.10.0")));
        assert_eq!(NodeAge::of("0.59.2", "0.59.2"), NodeAge::NotNewer);
        assert_eq!(NodeAge::of("0.9.0", "0.10.0"), NodeAge::NotNewer);
        assert_eq!(NodeAge::of("dev", "0.59.2"), NodeAge::Unknown);
        assert_eq!(NodeAge::of("0.60.0", "0.59.2-dev"), NodeAge::Unknown);
    }
}

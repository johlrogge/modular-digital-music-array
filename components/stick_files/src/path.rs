//! The path of a file on a stick, relative to the stick's root.
//!
//! A [`StickPath`] can only name something on the stick: it is never empty, never absolute
//! and has no `.` or `..` part. That is the first half of keeping a read on the stick; the
//! second half (links that lead out of it) is [`StickFiles`](crate::StickFiles)'s.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// A path on a stick, relative to its root, such as `PIONEER/rekordbox/export.pdb`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StickPath(PathBuf);

/// Why a text is not a path on a stick.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StickPathError {
    #[error("a stick path names a file: it is not empty")]
    Empty,
    #[error("a stick path is relative to the stick's root, not absolute: {0}")]
    Absolute(String),
    #[error("a stick path has no `.` or `..` part: {0}")]
    Dot(String),
}

impl StickPath {
    /// `path` as a path on a stick.
    pub fn new(path: &str) -> Result<Self, StickPathError> {
        if path.starts_with('/') {
            return Err(StickPathError::Absolute(path.to_string()));
        }
        let mut parts = Vec::new();
        for part in path.split('/').filter(|part| !part.is_empty()) {
            if part == "." || part == ".." {
                return Err(StickPathError::Dot(path.to_string()));
            }
            parts.push(part);
        }
        if parts.is_empty() {
            return Err(StickPathError::Empty);
        }
        Ok(Self(parts.into_iter().collect()))
    }

    /// The path, relative to the stick's root.
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl FromStr for StickPath {
    type Err = StickPathError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl fmt::Display for StickPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_relative_path_of_names_is_a_stick_path() {
        let path = StickPath::new("PIONEER/rekordbox/export.pdb").unwrap();
        assert_eq!(path.as_path(), Path::new("PIONEER/rekordbox/export.pdb"));
        assert_eq!(path.to_string(), "PIONEER/rekordbox/export.pdb");
        assert_eq!("a.aiff".parse::<StickPath>(), StickPath::new("a.aiff"));
    }

    #[test]
    fn doubled_and_trailing_slashes_are_the_same_path() {
        assert_eq!(StickPath::new("Contents//a/"), StickPath::new("Contents/a"));
    }

    #[test]
    fn an_empty_path_names_nothing() {
        assert_eq!(StickPath::new(""), Err(StickPathError::Empty));
        assert_eq!(
            StickPath::new("//"),
            Err(StickPathError::Absolute("//".to_string()))
        );
    }

    #[test]
    fn an_absolute_path_is_refused() {
        assert_eq!(
            StickPath::new("/etc/passwd"),
            Err(StickPathError::Absolute("/etc/passwd".to_string()))
        );
        assert_eq!(
            StickPath::new("/"),
            Err(StickPathError::Absolute("/".to_string()))
        );
    }

    #[test]
    fn a_path_with_a_dot_part_is_refused() {
        for path in ["..", "../x", "Contents/../../etc/passwd", "./a", "a/./b"] {
            assert!(
                matches!(StickPath::new(path), Err(StickPathError::Dot(_))),
                "{path}"
            );
        }
    }
}

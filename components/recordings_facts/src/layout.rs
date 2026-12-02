//! Where the take store keeps its files (ADR-039 §5.2): the one definition of these paths.
//!
//! Path functions only: nothing here touches the filesystem. They live here, not in a role
//! crate, because the library side (play resolution) and the console's byte routes need the
//! same paths and neither may depend on the importer.

use crate::facts::StoredAs;
use music_primitives::CanonicalHash;
use std::path::PathBuf;

/// The take store under `root` (`/music/recordings` on a node).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeLayout {
    root: PathBuf,
}

impl TakeLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `<root>/takes`: the verified takes, content-addressed.
    pub fn takes(&self) -> PathBuf {
        self.root.join("takes")
    }

    /// `<root>/takes/<hex>.flac` or `.wav`: the take whose stored file hashes to `hash`.
    pub fn take(&self, hash: &CanonicalHash, stored: StoredAs) -> PathBuf {
        self.takes()
            .join(format!("{}.{}", hash.hex(), stored.extension()))
    }

    /// `<root>/staging`: copies and encodes in progress, on the same filesystem as `takes`
    /// so a rename into it is atomic.
    pub fn staging(&self) -> PathBuf {
        self.root.join("staging")
    }

    /// `<root>/cache`: derived renders, never facts.
    pub fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use music_primitives::ContentHash;
    use pretty_assertions::assert_eq;
    use std::path::Path;

    fn hash() -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", "ab".repeat(32)))).unwrap()
    }

    #[test]
    fn the_directories_are_under_the_root() {
        let layout = TakeLayout::new("/music/recordings");
        assert_eq!(layout.takes(), Path::new("/music/recordings/takes"));
        assert_eq!(layout.staging(), Path::new("/music/recordings/staging"));
        assert_eq!(layout.cache(), Path::new("/music/recordings/cache"));
    }

    #[test]
    fn a_take_is_named_by_the_hex_of_its_hash_and_its_form() {
        let layout = TakeLayout::new("/music/recordings");
        let hex = "ab".repeat(32);
        assert_eq!(
            layout.take(&hash(), StoredAs::Flac),
            Path::new(&format!("/music/recordings/takes/{hex}.flac"))
        );
        assert_eq!(
            layout.take(&hash(), StoredAs::Wav),
            Path::new(&format!("/music/recordings/takes/{hex}.wav"))
        );
    }
}

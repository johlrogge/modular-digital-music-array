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

    /// The store of a node whose music library is at `music_root` (`/music`): `recordings/`
    /// under it, where mdma-usb keeps it by default.
    pub fn under_music(music_root: impl AsRef<std::path::Path>) -> Self {
        Self::new(music_root.as_ref().join("recordings"))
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

    /// `<root>/covers`: the cover images of recordings, content-addressed. Not the library's
    /// `cover-art/`, which the library heals and prunes.
    pub fn covers(&self) -> PathBuf {
        self.root.join("covers")
    }

    /// `<root>/covers/<hex>.jpg` or `.png`: the cover image that hashes to `hash`.
    pub fn cover(&self, hash: &CanonicalHash, kind: CoverKind) -> PathBuf {
        self.covers()
            .join(format!("{}.{}", hash.hex(), kind.extension()))
    }

    /// Every place a cover that hashes to `hash` may be held, one per kind: a reader that only
    /// has the hash (the `recordings.cover` fact) looks at these.
    pub fn cover_paths(&self, hash: &CanonicalHash) -> [(CoverKind, PathBuf); 2] {
        [CoverKind::Jpeg, CoverKind::Png].map(|kind| (kind, self.cover(hash, kind)))
    }
}

/// The kinds of image a recording's cover may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoverKind {
    Jpeg,
    Png,
}

impl CoverKind {
    /// The most bytes a cover image may have, for whoever sends one and whoever takes it.
    pub const MAX_BYTES: usize = 20 * 1024 * 1024;

    /// The kind `bytes` say they are by their first bytes, if it is one a cover may be: only the
    /// signature is looked at, so a file that is cut short is still of its kind.
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF];
        const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        if bytes.starts_with(JPEG) {
            Some(CoverKind::Jpeg)
        } else if bytes.starts_with(PNG) {
            Some(CoverKind::Png)
        } else {
            None
        }
    }

    /// The file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            CoverKind::Jpeg => "jpg",
            CoverKind::Png => "png",
        }
    }

    /// The media type.
    pub fn media_type(self) -> &'static str {
        match self {
            CoverKind::Jpeg => "image/jpeg",
            CoverKind::Png => "image/png",
        }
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
        assert_eq!(layout.covers(), Path::new("/music/recordings/covers"));
    }

    #[test]
    fn the_store_of_a_node_is_recordings_under_its_music_library() {
        assert_eq!(
            TakeLayout::under_music("/music"),
            TakeLayout::new("/music/recordings")
        );
    }

    #[test]
    fn a_cover_is_named_by_the_hex_of_its_hash_and_its_kind() {
        let layout = TakeLayout::new("/music/recordings");
        let hex = "ab".repeat(32);
        assert_eq!(
            layout.cover(&hash(), CoverKind::Jpeg),
            Path::new(&format!("/music/recordings/covers/{hex}.jpg"))
        );
        assert_eq!(
            layout.cover(&hash(), CoverKind::Png),
            Path::new(&format!("/music/recordings/covers/{hex}.png"))
        );
        assert_ne!(
            layout.covers(),
            Path::new("/music/cover-art"),
            "apart from the library's own"
        );
    }

    #[test]
    fn a_hash_alone_has_one_place_per_kind_of_cover() {
        let layout = TakeLayout::new("/music/recordings");
        let hex = "ab".repeat(32);
        assert_eq!(
            layout.cover_paths(&hash()),
            [
                (
                    CoverKind::Jpeg,
                    Path::new(&format!("/music/recordings/covers/{hex}.jpg")).to_path_buf()
                ),
                (
                    CoverKind::Png,
                    Path::new(&format!("/music/recordings/covers/{hex}.png")).to_path_buf()
                ),
            ]
        );
    }

    #[test]
    fn the_kind_of_a_cover_is_its_signature_and_nothing_else_is_one() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
        assert_eq!(
            CoverKind::detect(&[0xFF, 0xD8, 0xFF, 0xE0, 0]),
            Some(CoverKind::Jpeg)
        );
        assert_eq!(CoverKind::detect(&png), Some(CoverKind::Png));
        assert_eq!(
            CoverKind::detect(&png[..4]),
            None,
            "a cut signature is none"
        );
        for other in [&b"GIF89a"[..], b"RIFF....WEBP", b"<svg", b"", &[0xFF, 0xD8]] {
            assert_eq!(CoverKind::detect(other), None, "{other:?}");
        }
        assert_eq!(CoverKind::Jpeg.extension(), "jpg");
        assert_eq!(CoverKind::Png.media_type(), "image/png");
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

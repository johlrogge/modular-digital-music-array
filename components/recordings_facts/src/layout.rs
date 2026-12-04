//! Where the take store keeps its files (ADR-039 §5.2): the one definition of these paths.
//!
//! Path functions only: nothing here touches the filesystem. They live here, not in a role
//! crate, because the library side (play resolution) and the console's byte routes need the
//! same paths and neither may depend on the importer.

use crate::facts::StoredAs;
use crate::render_key::{ExportKey, MasterKey};
use music_primitives::{CanonicalHash, RecordingId};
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

    /// `<cache>/<recording uuid>.master.<hex>.flac`: the FLAC master of a render of `recording`.
    /// The recording is in the name so that a new master finds the ones it supersedes
    /// ([`master_prefix`](Self::master_prefix)) and a purge finds all of them by the uuid.
    pub fn master(&self, recording: &RecordingId, key: &MasterKey) -> PathBuf {
        self.cache().join(Self::master_file_name(recording, key))
    }

    /// The name of a master in `cache/`.
    pub fn master_file_name(recording: &RecordingId, key: &MasterKey) -> String {
        format!("{}{}.flac", Self::master_prefix(recording), key.hex())
    }

    /// What the name of every master of `recording` starts with: `<recording uuid>.master.`.
    pub fn master_prefix(recording: &RecordingId) -> String {
        format!("{}master.", Self::export_prefix(recording))
    }

    /// Whether `name` is a master under the naming from before the masters were per recording:
    /// exactly `<64 lower-case hex>.flac`, nothing before the hex. Such a file is derived and
    /// re-renderable, and belongs to no recording the name can tell.
    pub fn is_legacy_master_name(name: &str) -> bool {
        name.strip_suffix(".flac").is_some_and(|hex| {
            hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
    }

    /// `<cache>/<recording uuid>.<hex>.<extension>`: an exported file of `recording`, in the
    /// format whose extension is given. The recording is in the name, so that a new export of it
    /// finds the files it supersedes ([`export_prefix`](Self::export_prefix)) without a record
    /// of its own; the console, which has the id and the key in its route, builds the same name.
    pub fn export(&self, recording: &RecordingId, key: &ExportKey, extension: &str) -> PathBuf {
        self.cache()
            .join(Self::export_file_name(recording, key, extension))
    }

    /// The exported file of `recording` that `key` names, in whichever format it was made: the
    /// key does not say the extension, and a console route has only the id and the key. Found by
    /// name in `cache/` (a hidden temporary file never matches), `None` if there is none.
    pub fn find_export(&self, recording: &RecordingId, key: &ExportKey) -> Option<PathBuf> {
        let stem = format!("{}{}.", Self::export_prefix(recording), key.hex());
        std::fs::read_dir(self.cache())
            .ok()?
            .flatten()
            .find_map(|entry| {
                let name = entry.file_name();
                let extension = name.to_str()?.strip_prefix(&stem)?;
                // One extension, of letters and digits: not a longer name that starts the same.
                let plain =
                    !extension.is_empty() && extension.bytes().all(|b| b.is_ascii_alphanumeric());
                (plain && entry.path().is_file()).then(|| entry.path())
            })
    }

    /// The name of an exported file in `cache/`.
    pub fn export_file_name(recording: &RecordingId, key: &ExportKey, extension: &str) -> String {
        format!(
            "{}{}.{extension}",
            Self::export_prefix(recording),
            key.hex()
        )
    }

    /// What the name of every exported file of `recording` starts with: `<recording uuid>.`.
    pub fn export_prefix(recording: &RecordingId) -> String {
        format!("{recording}.")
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
    fn a_render_is_named_by_its_key_in_the_cache() {
        let layout = TakeLayout::new("/music/recordings");
        let parts = crate::PartsKey::of(&[hash()]);
        let master = MasterKey::of(&parts, 0.0, 1);
        let export = ExportKey::of(&master, "flac-48000-24", &Default::default(), 1);
        let recording = RecordingId::new(uuid::Uuid::from_u128(7));
        let prefix = "00000000-0000-0000-0000-000000000007.";
        assert_eq!(
            layout.master(&recording, &master),
            Path::new(&format!(
                "/music/recordings/cache/{prefix}master.{}.flac",
                master.hex()
            ))
        );
        assert_eq!(
            TakeLayout::master_prefix(&recording),
            format!("{prefix}master.")
        );
        assert_eq!(
            layout.export(&recording, &export, "mp3"),
            Path::new(&format!(
                "/music/recordings/cache/{prefix}{}.mp3",
                export.hex()
            ))
        );
        assert_eq!(TakeLayout::export_prefix(&recording), prefix);
        assert_eq!(
            TakeLayout::export_file_name(&recording, &export, "flac"),
            format!("{prefix}{}.flac", export.hex())
        );
    }

    #[test]
    fn only_a_name_of_64_lower_case_hex_and_flac_is_a_legacy_master() {
        let hex = "ab".repeat(32);
        assert!(TakeLayout::is_legacy_master_name(&format!("{hex}.flac")));
        for name in [
            format!("{hex}.mp3"),
            format!("{hex}.flac.part"),
            format!(".{hex}.flac"),
            format!("x{hex}.flac"),
            format!("{}.flac", "AB".repeat(32)),
            format!("{}.flac", "ab".repeat(31)),
            format!("{hex}ab.flac"),
            format!("{}.{hex}.flac", "00000000-0000-0000-0000-000000000007"),
            format!("00000000-0000-0000-0000-000000000007.master.{hex}.flac"),
        ] {
            assert!(!TakeLayout::is_legacy_master_name(&name), "{name}");
        }
    }

    #[test]
    fn an_export_is_found_by_its_recording_and_key_whatever_its_extension() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        let recording = RecordingId::new(uuid::Uuid::from_u128(7));
        let other = RecordingId::new(uuid::Uuid::from_u128(8));
        let master = MasterKey::of(&crate::PartsKey::of(&[hash()]), 0.0, 1);
        let key = ExportKey::of(&master, "flac-48000-24", &Default::default(), 1);
        let other_key = ExportKey::of(&master, "mp3-48000-k320", &Default::default(), 1);
        // No cache yet, and nothing in it.
        assert_eq!(layout.find_export(&recording, &key), None);
        std::fs::create_dir_all(layout.cache()).unwrap();
        assert_eq!(layout.find_export(&recording, &key), None);

        for extension in ["flac", "wav", "aiff", "mp3"] {
            let path = layout.export(&recording, &key, extension);
            std::fs::write(&path, b"audio").unwrap();
            assert_eq!(layout.find_export(&recording, &key), Some(path.clone()));
            std::fs::remove_file(path).unwrap();
        }

        // Not another key's, not another recording's, not a temporary file, not a longer name.
        std::fs::write(layout.export(&recording, &other_key, "flac"), b"x").unwrap();
        std::fs::write(layout.export(&other, &key, "flac"), b"x").unwrap();
        std::fs::write(
            layout
                .cache()
                .join(format!(".{}.1-0.exporting.flac", key.hex())),
            b"x",
        )
        .unwrap();
        std::fs::write(
            layout.cache().join(format!(
                "{}{}.flac.part",
                TakeLayout::export_prefix(&recording),
                key.hex()
            )),
            b"x",
        )
        .unwrap();
        assert_eq!(layout.find_export(&recording, &key), None);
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

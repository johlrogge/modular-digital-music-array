//! Where MDMA put an exported file on a removable volume, and whether it is still the same file.
//!
//! A plain description, not a format of any one export: the CDJ stick records one per track, and a
//! plain USB sync can record the same. The library keeps it as a service fact about the source
//! track; this module only says what the fact holds and how to check it against the volume.

use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::fs::VolumeId;

/// The namespace of the service facts that say where MDMA put an exported file on a removable
/// volume. They are about the source track, hold nothing of any player's format, and fit any
/// export to a volume.
pub const PLACEMENT_NAMESPACE: &str = "media";

/// The fact of a [`Placement`]: the placement, and the volume's label for people (never for
/// telling volumes apart).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementFact {
    #[serde(flatten)]
    pub placement: Placement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_label: Option<String>,
}

impl PlacementFact {
    /// The service key of the placement on `volume`: `media.placed-<volume id>`. One per volume;
    /// the library's current value of it is the latest placement written.
    pub fn key(volume: &VolumeId) -> String {
        format!("{PLACEMENT_NAMESPACE}.placed-{volume}")
    }
}

/// A file MDMA wrote to a volume, as it was when the write was done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    /// Where it is, relative to the volume's root, with `/` between the parts.
    pub path: String,
    /// Its size in bytes.
    pub size: u64,
    /// Unix seconds when the write was finished. A file modified after that is not ours any more.
    pub written_at: u64,
    /// What the bytes were made with (format, rate, depth, embedded tags). A file made with other
    /// settings is another file.
    pub settings: String,
}

impl Placement {
    /// Whether the file at `path` under `root` is still the file that was written: it is there,
    /// of the recorded size, and not modified since the write. An unusable path (absolute, with
    /// `..`, or through a symbolic link) is never intact, so a placement cannot point out of the
    /// volume.
    ///
    /// The one check made here is metadata alone, which is why it lives with the type and not in
    /// [`crate::fs`]: it asks the file system nothing about the file system itself.
    ///
    /// The modification time of a FAT file is local time of the machine that mounted it, to two
    /// seconds; a stick read on a machine with another idea of the time zone looks modified and
    /// is written again, which is the safe way to be wrong.
    pub fn is_intact(&self, root: &Path) -> bool {
        let relative = Path::new(&self.path);
        let plain = relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        if !plain || self.path.is_empty() {
            return false;
        }
        // Every part of the path is looked at without following a link: the file itself, and
        // each directory above it.
        let mut at = root.to_path_buf();
        let mut last = None;
        for part in relative.components() {
            at.push(part);
            match at.symlink_metadata() {
                Ok(meta) if !meta.file_type().is_symlink() => last = Some(meta),
                _ => return false,
            }
        }
        let Some(meta) = last else {
            return false;
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_secs());
        meta.is_file() && meta.len() == self.size && modified.is_some_and(|m| m <= self.written_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::time::Duration;
    use tempfile::TempDir;

    const WRITTEN_AT: u64 = 1_800_000_000;

    fn placement(path: &str, size: u64) -> Placement {
        Placement {
            path: path.into(),
            size,
            written_at: WRITTEN_AT,
            settings: "aiff-44100-16".into(),
        }
    }

    /// A file of `size` bytes modified at `at` unix seconds.
    fn file(root: &Path, path: &str, size: usize, at: u64) {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, vec![0u8; size]).unwrap();
        File::options()
            .write(true)
            .open(&full)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(at))
            .unwrap();
    }

    #[test]
    fn a_file_of_the_size_not_modified_since_is_intact() {
        let root = TempDir::new().unwrap();
        file(root.path(), "Contents/a/one.aiff", 10, WRITTEN_AT - 5);
        assert!(placement("Contents/a/one.aiff", 10).is_intact(root.path()));
        // Modified in the very second the write finished is still ours.
        file(root.path(), "Contents/a/one.aiff", 10, WRITTEN_AT);
        assert!(placement("Contents/a/one.aiff", 10).is_intact(root.path()));
    }

    #[test]
    fn a_missing_file_is_not_intact() {
        let root = TempDir::new().unwrap();
        assert!(!placement("Contents/one.aiff", 10).is_intact(root.path()));
    }

    #[test]
    fn a_resized_file_is_not_intact() {
        let root = TempDir::new().unwrap();
        file(root.path(), "Contents/one.aiff", 11, WRITTEN_AT - 5);
        assert!(!placement("Contents/one.aiff", 10).is_intact(root.path()));
    }

    #[test]
    fn a_file_modified_after_the_write_is_not_intact() {
        let root = TempDir::new().unwrap();
        file(root.path(), "Contents/one.aiff", 10, WRITTEN_AT + 1);
        assert!(!placement("Contents/one.aiff", 10).is_intact(root.path()));
    }

    #[test]
    fn a_directory_is_no_file() {
        let root = TempDir::new().unwrap();
        fs::create_dir_all(root.path().join("Contents/dir.aiff")).unwrap();
        assert!(!placement("Contents/dir.aiff", 0).is_intact(root.path()));
    }

    #[test]
    fn a_path_that_leaves_the_volume_is_never_intact() {
        let root = TempDir::new().unwrap();
        file(root.path(), "inside/x.aiff", 1, 0);
        for path in ["../x.aiff", "/etc/passwd", "inside/../inside/x.aiff", ""] {
            assert!(!placement(path, 1).is_intact(root.path()), "{path}");
        }
    }

    #[test]
    fn a_path_through_a_symbolic_link_is_never_intact() {
        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        file(outside.path(), "real.aiff", 5, 0);
        fs::create_dir_all(root.path().join("Contents")).unwrap();
        // The file is a link, and so is a directory above it.
        std::os::unix::fs::symlink(
            outside.path().join("real.aiff"),
            root.path().join("Contents/link.aiff"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("Linked")).unwrap();
        assert!(!placement("Contents/link.aiff", 5).is_intact(root.path()));
        assert!(!placement("Linked/real.aiff", 5).is_intact(root.path()));
    }

    #[test]
    fn it_is_the_wire_form_of_the_fact() {
        let fact = PlacementFact {
            placement: placement("Contents/x.aiff", 3),
            volume_label: Some("MDMA_TEST".into()),
        };
        let value = serde_json::to_value(&fact).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "path": "Contents/x.aiff",
                "size": 3,
                "written_at": WRITTEN_AT,
                "settings": "aiff-44100-16",
                "volume_label": "MDMA_TEST",
            })
        );
        let back: PlacementFact = serde_json::from_value(value).unwrap();
        assert_eq!(back, fact);
        // Without a label, there is no field; a fact without one reads back.
        let bare = PlacementFact {
            volume_label: None,
            ..fact
        };
        let value = serde_json::to_value(&bare).unwrap();
        assert!(value.get("volume_label").is_none());
        assert_eq!(
            serde_json::from_value::<PlacementFact>(value).unwrap(),
            bare
        );
    }

    #[test]
    fn the_key_names_the_volume() {
        let volume = VolumeId::new("0123-4567").unwrap();
        assert_eq!(PlacementFact::key(&volume), "media.placed-0123-4567");
    }
}

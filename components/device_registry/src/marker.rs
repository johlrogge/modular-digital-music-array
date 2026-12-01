//! The marker a registered medium carries: `/.mdma/device.json` (ADR-039 §2.2).
//!
//! Reading: a marker that is missing, unreadable, too big, not JSON, of another version or
//! without a valid id is "no marker": the medium is offered for registration like any other.
//!
//! Writing is the one thing MDMA writes to a medium at registration, and it writes exactly this
//! file ([`write_marker`]): the privileged side builds the JSON from a typed id and nothing else
//! is ever written through it.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, FileType};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use thiserror::Error;
use usb_protocol::DeviceId;

/// The directory under a medium's root that holds the marker.
const MARKER_DIR: &str = ".mdma";

/// Where the marker is, under a medium's root.
pub const MARKER_PATH: &str = ".mdma/device.json";

/// The one version of the marker there is.
const VERSION: u32 = 1;

/// The most that is read: a marker is one line. A hostile medium cannot make the service read a
/// big file.
const MAX_MARKER_BYTES: u64 = 4096;

#[derive(Serialize, Deserialize)]
struct Marker {
    version: u32,
    device_id: DeviceId,
}

/// The id the medium mounted at `root` carries, if it carries a valid marker.
pub fn read_marker(root: &Path) -> Option<DeviceId> {
    let mut text = String::new();
    File::open(root.join(MARKER_PATH))
        .ok()?
        .take(MAX_MARKER_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    let marker: Marker = serde_json::from_str(&text).ok()?;
    (marker.version == VERSION).then_some(marker.device_id)
}

/// Why the marker was not written.
#[derive(Debug, Error)]
pub enum MarkerWriteError {
    /// Something other than what is expected stands in the way: a symlink, a file where the
    /// directory goes, a directory where the file goes. Nothing is written through it.
    #[error("{} is not {expected}; refusing to write through it", path.display())]
    Refused {
        path: PathBuf,
        expected: &'static str,
    },
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

/// `path` as it is on the medium, not followed if it is a link: `Ok(None)` if it is not there.
fn look_at(path: &Path) -> Result<Option<FileType>, MarkerWriteError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(MarkerWriteError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Write `/.mdma/device.json` under `root` (a medium mounted read-write), atomically: a
/// temporary file beside it, synced, renamed over it, the directory synced.
///
/// `.mdma` is made if it is missing (one `mkdir`, never `create_dir_all`). If `.mdma` or the
/// marker is a symlink, or the wrong kind of thing, nothing is written: the medium is somebody
/// else's and what is on it is not trusted.
pub fn write_marker(root: &Path, id: DeviceId) -> Result<(), MarkerWriteError> {
    let dir = root.join(MARKER_DIR);
    if look_at(&dir)?.is_none() {
        fs::create_dir(&dir).map_err(|source| MarkerWriteError::Io {
            path: dir.clone(),
            source,
        })?;
    }
    // Looked at again, after the mkdir: it is what is there now that counts.
    if !look_at(&dir)?.is_some_and(|kind| kind.is_dir()) {
        return Err(MarkerWriteError::Refused {
            path: dir,
            expected: "a real directory",
        });
    }
    let file = root.join(MARKER_PATH);
    if look_at(&file)?.is_some_and(|kind| !kind.is_file()) {
        return Err(MarkerWriteError::Refused {
            path: file,
            expected: "a regular file",
        });
    }
    let json = serde_json::to_vec(&Marker {
        version: VERSION,
        device_id: id,
    })
    .map_err(|e| MarkerWriteError::Io {
        path: file.clone(),
        source: io::Error::other(e),
    })?;
    private_file::write_file_atomic(&file, &json, 0o644)
        .map_err(|source| MarkerWriteError::Io { path: file, source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::fs;

    const ID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    fn medium_with(marker: Option<&str>) -> tempfile::TempDir {
        let medium = tempfile::tempdir().unwrap();
        if let Some(marker) = marker {
            fs::create_dir(medium.path().join(".mdma")).unwrap();
            fs::write(medium.path().join(MARKER_PATH), marker).unwrap();
        }
        medium
    }

    #[test]
    fn a_valid_marker_gives_its_device_id() {
        let medium = medium_with(Some(&format!(r#"{{"version":1,"device_id":"{ID}"}}"#)));
        assert_eq!(read_marker(medium.path()), Some(ID.parse().unwrap()));
    }

    #[test]
    fn a_medium_without_a_marker_has_none() {
        assert_eq!(read_marker(medium_with(None).path()), None);
        // `/.mdma` there, the marker not.
        let medium = medium_with(None);
        fs::create_dir(medium.path().join(".mdma")).unwrap();
        assert_eq!(read_marker(medium.path()), None);
    }

    #[test]
    fn a_marker_that_cannot_be_trusted_is_no_marker() {
        for bad in [
            "",
            "not json",
            "{}",
            r#"{"version":1}"#,
            r#"{"version":1,"device_id":"nope"}"#,
            r#"{"version":2,"device_id":"67e55044-10b1-426f-9247-bb680e5fe0c8"}"#,
            r#"{"device_id":"67e55044-10b1-426f-9247-bb680e5fe0c8"}"#,
        ] {
            assert_eq!(read_marker(medium_with(Some(bad)).path()), None, "{bad}");
        }
    }

    #[test]
    fn a_marker_that_is_a_directory_is_no_marker() {
        let medium = medium_with(None);
        fs::create_dir_all(medium.path().join(MARKER_PATH)).unwrap();
        assert_eq!(read_marker(medium.path()), None);
    }

    fn empty_medium() -> tempfile::TempDir {
        medium_with(None)
    }

    fn id() -> DeviceId {
        ID.parse().unwrap()
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_marker_is_written_in_the_documented_format_and_read_back() {
        let medium = empty_medium();
        write_marker(medium.path(), id()).unwrap();
        assert_eq!(
            fs::read_to_string(medium.path().join(MARKER_PATH)).unwrap(),
            format!(r#"{{"version":1,"device_id":"{ID}"}}"#)
        );
        assert_eq!(read_marker(medium.path()), Some(id()));
        // Exactly that file, nothing left beside it, nothing else on the medium.
        assert_eq!(names_in(medium.path()), [".mdma"]);
        assert_eq!(names_in(&medium.path().join(".mdma")), ["device.json"]);
    }

    #[test]
    fn an_existing_mdma_directory_is_used_and_what_is_in_it_is_left() {
        let medium = empty_medium();
        let dir = medium.path().join(".mdma");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("manifest.json"), "{}").unwrap();
        write_marker(medium.path(), id()).unwrap();
        assert_eq!(names_in(&dir), ["device.json", "manifest.json"]);
        assert_eq!(fs::read_to_string(dir.join("manifest.json")).unwrap(), "{}");
    }

    #[test]
    fn a_marker_that_cannot_be_trusted_is_replaced_whole() {
        let medium = medium_with(Some("garbage that is not a marker"));
        write_marker(medium.path(), id()).unwrap();
        assert_eq!(read_marker(medium.path()), Some(id()));
        assert_eq!(names_in(&medium.path().join(".mdma")), ["device.json"]);
    }

    #[test]
    fn a_symlinked_mdma_directory_is_refused_and_nothing_is_written_through_it() {
        let medium = empty_medium();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), medium.path().join(".mdma")).unwrap();
        let error = write_marker(medium.path(), id()).unwrap_err();
        assert!(matches!(error, MarkerWriteError::Refused { .. }), "{error}");
        assert!(error.to_string().contains("a real directory"), "{error}");
        assert_eq!(names_in(elsewhere.path()), Vec::<String>::new());
    }

    #[test]
    fn a_file_where_the_mdma_directory_goes_is_refused() {
        let medium = empty_medium();
        fs::write(medium.path().join(".mdma"), "in the way").unwrap();
        let error = write_marker(medium.path(), id()).unwrap_err();
        assert!(matches!(error, MarkerWriteError::Refused { .. }), "{error}");
        assert_eq!(
            fs::read_to_string(medium.path().join(".mdma")).unwrap(),
            "in the way"
        );
    }

    #[test]
    fn a_symlinked_marker_is_refused_and_its_target_untouched() {
        let medium = empty_medium();
        let victim = tempfile::tempdir().unwrap();
        let target = victim.path().join("target");
        fs::write(&target, "untouched").unwrap();
        fs::create_dir(medium.path().join(".mdma")).unwrap();
        std::os::unix::fs::symlink(&target, medium.path().join(MARKER_PATH)).unwrap();
        let error = write_marker(medium.path(), id()).unwrap_err();
        assert!(matches!(error, MarkerWriteError::Refused { .. }), "{error}");
        assert!(error.to_string().contains("a regular file"), "{error}");
        assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
    }

    #[test]
    fn a_directory_where_the_marker_goes_is_refused() {
        let medium = empty_medium();
        fs::create_dir_all(medium.path().join(MARKER_PATH)).unwrap();
        assert!(matches!(
            write_marker(medium.path(), id()),
            Err(MarkerWriteError::Refused { .. })
        ));
    }

    #[test]
    fn a_medium_that_cannot_be_written_says_where_it_failed() {
        // No `.mdma` can be made under a root that is not there.
        let medium = empty_medium();
        let gone = medium.path().join("gone");
        let error = write_marker(&gone, id()).unwrap_err();
        assert!(matches!(error, MarkerWriteError::Io { .. }), "{error}");
        assert!(error.to_string().contains("gone/.mdma"), "{error}");
    }

    #[test]
    fn the_marker_lives_under_the_marker_directory() {
        assert_eq!(MARKER_PATH, format!("{MARKER_DIR}/device.json"));
    }

    #[test]
    fn a_huge_marker_is_not_read_whole() {
        let padding = " ".repeat(10_000);
        let medium = medium_with(Some(&format!(
            r#"{{"version":1,"device_id":"{ID}"{padding}}}"#
        )));
        // Cut at the cap, the JSON is incomplete.
        assert_eq!(read_marker(medium.path()), None);
    }
}

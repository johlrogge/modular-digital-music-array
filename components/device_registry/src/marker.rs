//! The marker a registered medium carries: `/.mdma/device.json` (ADR-039 §2.2).
//!
//! Only reading, in this slice. A marker that is missing, unreadable, too big, not JSON, of
//! another version or without a valid id is "no marker": the medium is offered for
//! registration like any other, and nothing on it is ever repaired or rewritten.

use serde::Deserialize;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use usb_protocol::DeviceId;

/// Where the marker is, under a medium's root.
pub const MARKER_PATH: &str = ".mdma/device.json";

/// The one version of the marker there is.
const VERSION: u32 = 1;

/// The most that is read: a marker is one line. A hostile medium cannot make the service read a
/// big file.
const MAX_MARKER_BYTES: u64 = 4096;

#[derive(Deserialize)]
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

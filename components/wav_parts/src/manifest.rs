//! The session manifest: what a session recorded, readable after a crash.

use crate::error::WavPartsError;
use crate::format::{PartCap, PcmFormat};
use crate::writer::PartInfo;
use chrono::{DateTime, Utc};
use private_file::write_file_atomic;
use serde::{Deserialize, Serialize};
use std::io::{BufReader, Read, Write};
use std::path::Path;

/// Where a session is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Recording,
    Finished,
    /// Found, after a restart, still `Recording`: its last part was repaired.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionManifest {
    pub format: PcmFormat,
    pub cap: PartCap,
    pub parts: Vec<PartInfo>,
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
}

impl SessionManifest {
    pub fn read(path: &Path) -> Result<Self, WavPartsError> {
        Self::read_from(std::fs::File::open(path)?)
    }

    /// Read a manifest from any reader.
    pub fn read_from(reader: impl Read) -> Result<Self, WavPartsError> {
        Ok(serde_json::from_reader(BufReader::new(reader))?)
    }

    /// Replace the manifest at `path` atomically (mode 0644): a reader sees the old or the
    /// new, and the new one is durable when this returns. See `private_file`.
    pub fn write_atomic(&self, path: &Path) -> Result<(), WavPartsError> {
        let mut json = Vec::new();
        self.write_to(&mut json)?;
        write_file_atomic(path, &json, 0o644)?;
        Ok(())
    }

    /// Write the manifest, as `write_atomic` stores it, to any writer.
    pub fn write_to(&self, writer: impl Write) -> Result<(), WavPartsError> {
        Ok(serde_json::to_writer_pretty(writer, self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn manifest() -> SessionManifest {
        SessionManifest {
            format: PcmFormat::new(96_000, 2, 24).unwrap(),
            cap: PartCap::default(),
            parts: vec![PartInfo {
                name: "s_0001.wav".into(),
                start_frame: 0,
                frames: 10,
                data_bytes: 60,
            }],
            state: SessionState::Recording,
            started_at: Some("2026-12-04T10:00:00Z".parse().unwrap()),
        }
    }

    #[test]
    fn a_manifest_round_trips_through_bytes() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        manifest().write_to(&mut bytes).unwrap();
        bytes.set_position(0);
        assert_eq!(SessionManifest::read_from(bytes).unwrap(), manifest());
    }

    #[test]
    fn a_manifest_round_trips_through_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        manifest().write_atomic(&path).unwrap();
        assert_eq!(SessionManifest::read(&path).unwrap(), manifest());
        assert!(SessionManifest::read(&dir.path().join("missing.json")).is_err());
    }

    #[test]
    fn the_json_is_plain_and_the_state_is_a_word() {
        let json: serde_json::Value = serde_json::to_value(manifest()).unwrap();
        assert_eq!(json["state"], "recording");
        assert_eq!(json["cap"], 2_146_404_096u64);
        assert_eq!(json["format"]["bits"], 24);
        let mut no_start = manifest();
        no_start.started_at = None;
        no_start.state = SessionState::Interrupted;
        let json = serde_json::to_value(&no_start).unwrap();
        assert!(json.get("started_at").is_none());
        assert_eq!(json["state"], "interrupted");
        let back: SessionManifest = serde_json::from_value(json).unwrap();
        assert_eq!(back, no_start);
    }

    #[test]
    fn a_rewrite_replaces_the_manifest_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        manifest().write_atomic(&path).unwrap();
        let mut finished = manifest();
        finished.state = SessionState::Finished;
        finished.write_atomic(&path).unwrap();
        assert_eq!(SessionManifest::read(&path).unwrap(), finished);
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["manifest.json"]);
    }

    #[test]
    fn a_manifest_with_an_unsupported_format_is_refused() {
        let mut json = serde_json::to_value(manifest()).unwrap();
        json["format"]["bits"] = 20.into();
        assert!(serde_json::from_value::<SessionManifest>(json).is_err());
    }

    #[test]
    fn writing_into_a_missing_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nope").join("manifest.json");
        assert!(manifest().write_atomic(&path).is_err());
    }

    #[test]
    fn the_default_cap_is_what_the_recorder_profile_splits_at() {
        use recorder_import::RecorderProfile;
        assert_eq!(
            PartCap::default().data_bytes(),
            RecorderProfile::Dr40x.rules().split_data_size
        );
    }
}

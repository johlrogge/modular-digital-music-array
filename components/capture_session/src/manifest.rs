//! The manifest of a capture session: `wav_parts`' `SessionManifest` plus what only a live
//! capture knows (the device, why it ended, what was lost, whether the clock was the device's).

use capture_protocol::{CaptureError, ClockVerdict, InputName, StopReason};
use private_file::write_file_atomic;
use serde::{Deserialize, Serialize};
use std::path::Path;
use wav_parts::SessionManifest;

/// The file in a session's directory.
pub const MANIFEST_FILE: &str = "manifest.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureManifest {
    /// The format, the cap, the parts, the state and when it started.
    #[serde(flatten)]
    pub session: SessionManifest,
    pub device: InputName,
    /// Why the session ended; absent while it records, and for one that was interrupted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<StopReason>,
    #[serde(default)]
    pub dropped_frames: u64,
    /// The stream offset of the first dropped frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_drop_frame: Option<u64>,
    #[serde(default)]
    pub clips: u64,
    pub clock: ClockVerdict,
    /// The clock was not the device's at some time: the recording is not bit-exact.
    #[serde(default)]
    pub ever_not_exact: bool,
}

impl CaptureManifest {
    pub fn read(path: &Path) -> Result<Self, CaptureError> {
        serde_json::from_slice(&std::fs::read(path).map_err(CaptureError::failed)?)
            .map_err(CaptureError::failed)
    }

    /// Replace the manifest at `path` atomically and durably (see `private_file`).
    pub fn write(&self, path: &Path) -> Result<(), CaptureError> {
        let json = serde_json::to_vec_pretty(self).map_err(CaptureError::failed)?;
        write_file_atomic(path, &json, 0o644).map_err(CaptureError::failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use wav_parts::{PartCap, PartInfo, PcmFormat, SessionState};

    fn manifest() -> CaptureManifest {
        CaptureManifest {
            session: SessionManifest {
                format: PcmFormat::new(48_000, 2, 24).unwrap(),
                cap: PartCap::default(),
                parts: vec![PartInfo {
                    name: "s_0001.wav".into(),
                    start_frame: 0,
                    frames: 10,
                    data_bytes: 60,
                }],
                state: SessionState::Recording,
                started_at: Some("2026-12-05T10:00:00Z".parse().unwrap()),
            },
            device: "tascam".parse().unwrap(),
            end: None,
            dropped_frames: 0,
            first_drop_frame: None,
            clips: 0,
            clock: ClockVerdict::Unknown,
            ever_not_exact: false,
        }
    }

    #[test]
    fn the_session_manifest_is_flattened_into_the_capture_manifest() {
        let json = serde_json::to_value(manifest()).unwrap();
        // The keys of wav_parts' manifest sit beside the capture's own.
        assert_eq!(json["state"], "recording");
        assert_eq!(json["format"]["bits"], 24);
        assert_eq!(json["parts"][0]["name"], "s_0001.wav");
        assert_eq!(json["device"], "tascam");
        assert_eq!(json["clock"]["verdict"], "unknown");
        assert!(json.get("end").is_none());
        assert!(json.get("session").is_none());
    }

    #[test]
    fn a_manifest_round_trips_through_a_file_and_a_plain_session_manifest_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MANIFEST_FILE);
        let mut done = manifest();
        done.session.state = SessionState::Finished;
        done.end = Some(StopReason::DiskFull);
        done.dropped_frames = 3;
        done.first_drop_frame = Some(7);
        done.clock = ClockVerdict::NotBitExact {
            driver: "other".into(),
            graph_rate: 44_100,
        };
        done.ever_not_exact = true;
        done.write(&path).unwrap();
        assert_eq!(CaptureManifest::read(&path).unwrap(), done);
        // What wav_parts' tools read of it, the extra keys ignored.
        let plain = SessionManifest::read(&path).unwrap();
        assert_eq!(plain, done.session);
    }
}

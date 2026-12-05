//! Startup repair: a session whose manifest still says `recording` was cut off (a crash, a
//! power loss). Its parts are repaired, the stub of a part that never got its header is deleted,
//! the parts are listed again from what is in the directory, and the session is marked
//! interrupted. The parts are the truth; the manifest was written at the last checkpoint.

use crate::manifest::{CaptureManifest, MANIFEST_FILE};
use capture_protocol::CaptureError;
use std::fs::{self, File};
use std::path::Path;
use wav_parts::{repair, PartInfo, SessionState, WavPartsError};

/// What repairing one session did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repair {
    /// The session had ended in order: nothing was touched.
    NothingToDo,
    Repaired {
        /// Parts the session has now.
        parts: usize,
        frames: u64,
        /// Stubs of parts (cut off before their header) that were deleted.
        stubs_removed: usize,
        /// Bytes of partial frames that were cut off.
        truncated_bytes: u64,
    },
}

/// Repair the session in `dir` if its manifest says it was recording.
pub fn repair_session(dir: &Path) -> Result<Repair, CaptureError> {
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest = CaptureManifest::read(&manifest_path)?;
    if manifest.session.state != SessionState::Recording {
        return Ok(Repair::NothingToDo);
    }
    let session = dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| CaptureError::failed("a session directory without a name"))?;
    let prefix = format!("{session}_");
    let frame_bytes = manifest.session.format.frame_bytes();

    let mut names: Vec<String> = fs::read_dir(dir)
        .map_err(CaptureError::failed)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with(&prefix) && name.ends_with(".wav"))
        .collect();
    names.sort();

    let mut parts = Vec::new();
    let mut start_frame = 0;
    let (mut stubs_removed, mut truncated_bytes) = (0, 0);
    for name in names {
        match repair(&dir.join(&name)) {
            Ok(repaired) => {
                parts.push(PartInfo {
                    name,
                    start_frame,
                    frames: repaired.frames,
                    data_bytes: repaired.frames * frame_bytes,
                });
                start_frame += repaired.frames;
                truncated_bytes += repaired.truncated_bytes;
            }
            Err(WavPartsError::IncompleteHeader { .. }) => {
                fs::remove_file(dir.join(&name)).map_err(CaptureError::failed)?;
                stubs_removed += 1;
            }
            // Not ours: left where it is, and not a part of the session.
            Err(WavPartsError::NotAPart(_)) => {}
            Err(other) => return Err(CaptureError::failed(other)),
        }
    }
    if stubs_removed > 0 {
        // The deletions must survive too.
        File::open(dir)
            .and_then(|dir| dir.sync_all())
            .map_err(CaptureError::failed)?;
    }

    let (count, frames) = (parts.len(), start_frame);
    manifest.session.parts = parts;
    manifest.session.state = SessionState::Interrupted;
    manifest.end = None;
    manifest.write(&manifest_path)?;
    Ok(Repair::Repaired {
        parts: count,
        frames,
        stubs_removed,
        truncated_bytes,
    })
}

/// Repair every session directory of the spool, by name. A directory that cannot be repaired
/// is reported and left as it is; it does not stop the others. A spool that is not there has
/// nothing to repair.
pub fn repair_spool(spool: &Path) -> Vec<(String, Result<Repair, CaptureError>)> {
    let Ok(entries) = fs::read_dir(spool) else {
        return Vec::new();
    };
    let mut sessions: Vec<(String, std::path::PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect();
    sessions.sort();
    sessions
        .into_iter()
        .map(|(name, path)| (name, repair_session(&path)))
        .collect()
}

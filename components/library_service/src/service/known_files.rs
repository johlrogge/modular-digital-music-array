//! `KnownFiles`: which of a client's files the library already holds. The answer is
//! the projection's read (`library_projection::known_files`), so a client replica
//! answers alike; this only checks the batch size and holds the tracks lock.

use super::*;
use library_ipc_protocol::{FileIdentity, FileMatch, MAX_KNOWN_FILES};

impl LibraryService {
    pub(super) fn known_files(
        &self,
        files: &[FileIdentity],
    ) -> Result<Vec<FileMatch>, ProtocolError> {
        if files.is_empty() || files.len() > MAX_KNOWN_FILES {
            return Err(ProtocolError::InvalidRequest {
                message: format!(
                    "KnownFiles takes 1 to {MAX_KNOWN_FILES} files, got {}",
                    files.len()
                ),
            });
        }
        let tracks = self.tracks.lock().unwrap();
        Ok(library_projection::known_files(&tracks, files))
    }
}

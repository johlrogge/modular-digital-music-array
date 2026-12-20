//! The identity lane's ingest items (ADR-013 amendment 2026-12-07 §1): every stored ingest
//! queues one item for its track, ahead of the items of any backfill run.
//!
//! What the item computes is decided when it is taken, by the planner of the backfill
//! (`plan_ingested`): whatever the track still lacks, identity facts (PcmHash included) and
//! the spectrum. The marker, `staging/identity/<hex>`, is written before the ingest's facts
//! (`mark_identity_item`) and the item queued after them (`queue_identity_item`); the lane
//! removes the marker after the one attempt, whatever came of it, so a failing file never
//! loops. At startup the markers are queued again, and a marker whose track is gone (or
//! retired, or never written) is removed: a narrow exception to ADR-012's "never at
//! startup" that finishes queued ingest work, as the conversion sidecars do (ADR-037 §7).
//! No library-wide plan runs at startup.

use super::backfill::Task;
use super::conversion::is_sha256_hex;
use super::*;
use crate::ipc::IdentityPriority;

/// Where the markers live, under staging (the conversion sweep leaves directories alone).
const IDENTITY_DIR: &str = "identity";

impl LibraryService {
    fn identity_marker_dir(&self) -> PathBuf {
        self.staging_dir().join(IDENTITY_DIR)
    }

    fn identity_marker(&self, hash: &ContentHash) -> PathBuf {
        self.identity_marker_dir().join(hash.hex())
    }

    /// Write the marker of the item a track's ingest is about to queue. Before the ingest's
    /// facts, so that a crash after they are durable still leaves the item to the next
    /// start; a marker whose facts never landed is removed then (its track is not live).
    /// Never fails the ingest.
    pub(super) fn mark_identity_item(&self, hash: &ContentHash) {
        let marker = self.identity_marker(hash);
        let written = std::fs::create_dir_all(self.identity_marker_dir())
            .map_err(|e| e.to_string())
            .and_then(|()| {
                private_file::write_file_atomic(&marker, b"", 0o600).map_err(|e| e.to_string())
            });
        if let Err(e) = written {
            tracing::warn!(marker = %marker.display(), error = %e, "Could not write the marker of an ingest item; a restart would lose it");
        }
    }

    /// Queue the item of a track whose facts are durable (and whose marker is written).
    pub(super) fn queue_identity_item(&self, hash: &ContentHash) {
        self.identity_lane
            .enqueue_priority(Task::Ingested(hash.clone()));
        self.wake_identity_lane();
    }

    /// Handle `PrioritiseIdentity` (the waveform fast lane): queue the item an ingest would
    /// have queued for this track, on the same priority queue, with the same marker. One path:
    /// the item plans what the track lacks when it is taken. A track that lacks nothing is
    /// not queued, and neither is one whose item waits already (its marker is there, until
    /// the lane has worked it).
    ///
    /// `AlreadyQueued` is best-effort and takes no lock: a duplicate item (a request racing
    /// the lane's removal of the marker) is harmless, it plans empty. A stuck marker (facts
    /// durable, queue never reached) is left to the restart sweep; the answer still wakes the
    /// lane, which recovers a thread that died.
    pub(super) fn prioritise_identity(
        &self,
        hash: &ContentHash,
    ) -> Result<IdentityPriority, ProtocolError> {
        let full = {
            let tracks = self.tracks.lock().unwrap();
            let track = resolve_visible(&tracks, hash.as_str())
                .map_err(|u| unresolved_error(hash.as_str(), u))?;
            if track.is_retired() {
                return Err(ProtocolError::TrackNotFound {
                    hash: hash.as_str().to_owned(),
                });
            }
            track.content_hash.clone()
        };
        if !self.lacks_identity_work(&full) {
            return Ok(IdentityPriority::AlreadyComplete);
        }
        if self.identity_marker(&full).exists() {
            self.wake_identity_lane();
            return Ok(IdentityPriority::AlreadyQueued);
        }
        self.mark_identity_item(&full);
        self.queue_identity_item(&full);
        Ok(IdentityPriority::Queued)
    }

    /// The item ended, however it ended: its marker goes.
    pub(super) fn finish_ingest_item(&self, hash: &ContentHash) {
        self.remove_marker(&self.identity_marker(hash));
    }

    fn remove_marker(&self, marker: &Path) {
        match std::fs::remove_file(marker) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(marker = %marker.display(), error = %e, "Could not remove a marker of the identity lane")
            }
        }
    }

    /// Startup: queue the item of every marker whose track is live, and remove the others,
    /// with the temporary files of marker writes a crash cut short.
    pub(super) fn recover_identity_items(&self) {
        let dir = self.identity_marker_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let mut names: Vec<String> = Vec::new();
        for name in entries
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
        {
            if is_sha256_hex(&name) {
                names.push(name);
            } else if private_file::temp_target(&name).is_some_and(is_sha256_hex) {
                self.remove_marker(&dir.join(&name));
            }
        }
        names.sort();
        let live: HashSet<String> = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| !t.is_retired())
            .map(|t| hash_key(t.content_hash.as_str()))
            .collect();
        let mut queued = 0usize;
        for name in names {
            let hash = ContentHash::new(format!("sha256:{name}"));
            if live.contains(&name) {
                self.identity_lane.enqueue_priority(Task::Ingested(hash));
                queued += 1;
            } else {
                tracing::info!(track = %name, "Removing the marker of an ingest item whose track is not live");
                self.finish_ingest_item(&hash);
            }
        }
        if queued > 0 {
            tracing::info!(queued, "Ingest items queued again after a restart");
            self.wake_identity_lane();
        }
    }

    /// Make sure the lane's thread runs, so that the item just queued is worked (as far as
    /// the lane's [`LaneStart`](super::identity_lane::LaneStart) lets the service start it).
    fn wake_identity_lane(&self) {
        if let Err(e) = self.ensure_identity_lane_thread() {
            tracing::warn!(error = %e, "The identity lane's thread did not start");
        }
    }
}

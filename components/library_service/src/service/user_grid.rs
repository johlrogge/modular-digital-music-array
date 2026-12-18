//! `SetUserGrid`: the user's edit of a track's beat grid (ADR-059 §5). What is written is the
//! projection's decision (`IndexedTrackInfo::plan_user_grid`): the user's previous grids are
//! retracted and the new one asserted, here in one batch with one projection. A revert is the
//! retract alone, so the grid beneath (a rekordbox import's) shows again.

use super::*;
use crate::ipc::GridBy;
use library_projection::UserGridEdit;
use music_facts::BeatGrid;

impl LibraryService {
    /// Set `grid` as the user's grid of the track, or revert it (`grid` is `None`), if the grid
    /// shown now is the lattice `expect`. Answers the grid shown afterwards and who it is by.
    pub(super) fn set_user_grid(
        &self,
        hash: &ContentHash,
        grid: Option<BeatGrid>,
        expect: Option<BeatGrid>,
    ) -> Result<(Option<BeatGrid>, Option<GridBy>), ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        // The compare-and-set covers writers that go through this library's IPC loop (which is
        // single-threaded, so nothing of theirs lands between this plan and the batch); a
        // writer of the fact log behind its back is not covered.
        let UserGridEdit { retract, assert } =
            self.with_track(&full_hash, |t| t.plan_user_grid(grid, expect))??;
        let user = &self.sources.user_default;
        let with_source = |grid: BeatGrid| (MusicValue::BeatGrid(grid), user.clone());
        let retracts: Vec<_> = retract.into_iter().map(with_source).collect();
        let asserts: Vec<_> = assert.into_iter().map(with_source).collect();
        if !retracts.is_empty() || !asserts.is_empty() {
            self.write_batch_and_project_with(&self.acid_client, |batch| {
                if !retracts.is_empty() {
                    batch.retract_music_facts(&full_hash, &retracts)?;
                }
                if !asserts.is_empty() {
                    batch.write_music_facts(&full_hash, &asserts)?;
                }
                Ok::<(), acid_client::ClientError>(())
            })
            .map_err(acid_error)?;
        }
        self.with_track(&full_hash, |t| t.shown_grid())
    }

    fn with_track<R>(
        &self,
        hash: &ContentHash,
        read: impl FnOnce(&IndexedTrackInfo) -> R,
    ) -> Result<R, ProtocolError> {
        let tracks = self.tracks.lock().unwrap();
        tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .map(read)
            .ok_or_else(|| ProtocolError::TrackNotFound {
                hash: hash.as_str().to_owned(),
            })
    }
}

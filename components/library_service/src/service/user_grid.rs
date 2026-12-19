//! `SetUserGrid`: the user's edit of a track's beat grid (ADR-059 §5). What is written is the
//! projection's decision (`IndexedTrackInfo::plan_user_grid`): the new grid is asserted and the
//! user's previous grids retracted, as two ACID writes projected together (not atomic: a
//! crash between them leaves both grids live, and the next edit or undo cleans up). A revert is
//! the retract alone, so the grid beneath (a rekordbox import's) shows again.
//!
//! An undo or a redo (ADR-059 §6) writes the same way and then one `UserGridStep` mark, last,
//! so the history reads its cursor from the log. A write cut before the mark reads as an edit,
//! which fails safe.

use super::*;
use library_ipc_protocol::GridStep;
use library_projection::{IndexedTrackInfo, ShownGrid, UserGridEdit};
use music_facts::BeatGrid;

impl LibraryService {
    /// Set `grid` as the user's grid of the track, or revert it (`grid` is `None`), if the grid
    /// shown now is the lattice `expect`. Answers the grid shown afterwards and who it is by.
    pub(super) fn set_user_grid(
        &self,
        hash: &ContentHash,
        grid: Option<BeatGrid>,
        expect: Option<BeatGrid>,
    ) -> Result<ShownGrid, ProtocolError> {
        self.write_user_grid(hash, |t| t.plan_user_grid(grid, expect))
    }

    /// Undo or redo the user's last grid edit (ADR-059 §6): the projection reads the step out
    /// of the track's history, and it is written as any edit is.
    pub(super) fn step_user_grid(
        &self,
        hash: &ContentHash,
        step: GridStep,
        expect: Option<BeatGrid>,
    ) -> Result<ShownGrid, ProtocolError> {
        self.write_user_grid(hash, |t| t.plan_grid_step(step, expect))
    }

    /// Write what `plan` decides for the track (an edit, a revert or a history step), and answer
    /// the grid shown afterwards.
    fn write_user_grid(
        &self,
        hash: &ContentHash,
        plan: impl FnOnce(&IndexedTrackInfo) -> Result<UserGridEdit, ProtocolError>,
    ) -> Result<ShownGrid, ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        // The compare-and-set covers writers that go through this library's IPC loop (which is
        // single-threaded, so nothing of theirs lands between this plan and the batch); a
        // writer of the fact log behind its back is not covered.
        let edit = self.with_track(&full_hash, plan)??;
        if !edit.is_empty() {
            let UserGridEdit {
                retract,
                assert,
                step,
            } = edit;
            let user = &self.sources.user_default;
            let with_source = |grid: BeatGrid| (MusicValue::BeatGrid(grid), user.clone());
            let retracts: Vec<_> = retract.into_iter().map(with_source).collect();
            let asserts: Vec<_> = assert.into_iter().map(with_source).collect();
            // The mark of a step, after the grid facts (the plan names a step only when it
            // writes something).
            let marks: Vec<_> = step
                .map(|step| {
                    let at = chrono::Utc::now();
                    let mark = music_facts::GridStepMark { step, at };
                    (MusicValue::UserGridStep(mark), user.clone())
                })
                .into_iter()
                .collect();
            self.write_batch_and_project_with(&self.acid_client, |batch| {
                // The new grid first, so one edit is one state of the history (ADR-059 §6).
                if !asserts.is_empty() {
                    batch.write_music_facts(&full_hash, &asserts)?;
                }
                if !retracts.is_empty() {
                    batch.retract_music_facts(&full_hash, &retracts)?;
                }
                if !marks.is_empty() {
                    batch.write_music_facts(&full_hash, &marks)?;
                }
                Ok::<(), acid_client::ClientError>(())
            })
            .map_err(acid_error)?;
        }
        self.with_track(&full_hash, |t| t.shown_grid_and_cues())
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

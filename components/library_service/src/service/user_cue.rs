//! `EditUserCue`: the user's cues on a beat of the grid (ADR-059 §3): a hot cue, a memory cue, or
//! a delete. What is written is the projection's decision (`IndexedTrackInfo::plan_user_cue`),
//! written by the one `write_user_edit` (see `user_grid.rs`): two ACID writes projected together,
//! not atomic. A write cut between them leaves two live user cues in a hot slot; the newer one
//! shows, and the next set or delete retracts both, so it fails safe. Rekordbox's claim of a
//! slot is not touched: the projection shows the user's cue in its place.
//!
//! `AdoptCues` and `RevertCues` (#250 C4): the imported cues become the user's, or come back.
//! The projection decides (`plan_cue_adoption`, `plan_cue_revert`); each is one ACID batch, so
//! one state of the editor history.

use super::*;
use library_projection::ShownGrid;

impl LibraryService {
    /// Edit the user's cues on the beat nearest `position_ms`, if `seen` is the cues shown now.
    /// Answers the grid shown afterwards and the cues as they show.
    pub(super) fn edit_user_cue(
        &self,
        hash: &ContentHash,
        edit: library_ipc_protocol::CueEdit,
        position_ms: u32,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_user_cue(edit, position_ms, seen))
    }

    /// Make the cues that show the user's, if `seen` is the cues shown now. Answers what shows
    /// afterwards: the same cues, now the user's.
    pub(super) fn adopt_cues(
        &self,
        hash: &ContentHash,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_cue_adoption(seen, chrono::Utc::now()))
    }

    /// Go back to the imported cues, if `seen` is the cues shown now. Answers what shows
    /// afterwards.
    pub(super) fn revert_cues(
        &self,
        hash: &ContentHash,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_cue_revert(seen))
    }
}

//! `EditUserCue`: the user's cues on a beat of the grid (ADR-059 §3): a hot cue, a memory cue, or
//! a delete. What is written is the projection's decision (`IndexedTrackInfo::plan_user_cue`),
//! written by the one `write_user_edit` (see `user_grid.rs`): two ACID writes projected together,
//! not atomic. A write cut between them leaves two live user cues in a hot slot; the newer one
//! shows, and the next set or delete retracts both, so it fails safe. Rekordbox's claim of a
//! slot is not touched: the projection shows the user's cue in its place.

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
}

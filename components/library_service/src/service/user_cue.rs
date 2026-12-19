//! `SetUserCue`: the user's hot cue on a beat of the grid (ADR-059 §3). What is written is the
//! projection's decision (`IndexedTrackInfo::plan_user_cue`): the new `CueOnBeat` is asserted
//! and the user's other cues of the slot retracted by the one `write_user_edit` (see
//! `user_grid.rs`): two ACID writes projected together, not atomic. A write cut between them
//! leaves two live user cues in the slot; the newer one shows, and the next set retracts both,
//! so it fails safe. Rekordbox's claim of the slot is not touched: the projection shows the
//! user's cue in its place.

use super::*;
use library_projection::ShownGrid;

impl LibraryService {
    /// Set hot cue `slot` on the beat nearest `position_ms`, if the cue shown in that slot now
    /// is `expect`. Answers the grid shown afterwards and the cues as they show.
    pub(super) fn set_user_cue(
        &self,
        hash: &ContentHash,
        slot: music_facts::HotSlot,
        position_ms: u32,
        expect: Option<library_ipc_protocol::CueInfo>,
    ) -> Result<ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_user_cue(slot, position_ms, expect))
    }
}

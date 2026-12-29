//! The user's edits of a track: the grid (`SetUserGrid`, ADR-059 §5) and its history
//! (`StepUserGrid`, §6), and cues (`EditUserCue`, see `user_cue.rs`). What is written is the
//! projection's decision (`IndexedTrackInfo::plan_user_grid`, `plan_grid_step`, `plan_user_cue`):
//! a `UserEdit`, written by the one [`LibraryService::write_user_edit`].
//!
//! The new facts are asserted and the old ones retracted, as two ACID writes projected together
//! (not atomic: a crash between them leaves both live, and the next edit or undo cleans up). A
//! grid revert is the retract alone, so the grid beneath (a rekordbox import's) shows again.
//!
//! An undo or a redo writes the same way and then one `UserGridStep` mark, last, so the history
//! reads its cursor from the log. A write cut before the mark reads as an edit, which fails safe.

use super::*;
use library_ipc_protocol::GridStep;
use library_projection::{IndexedTrackInfo, ShownGrid, UserEdit};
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
        self.write_user_edit(hash, |t| t.plan_user_grid(grid, expect))
    }

    /// Undo or redo the user's last edit, grid or cue (ADR-059 §6, ADR-067 C3a): the projection
    /// reads the step out of the track's one editor history, and it is written as any edit is.
    pub(super) fn step_user_grid(
        &self,
        hash: &ContentHash,
        step: GridStep,
        expect: Option<BeatGrid>,
        seen: Vec<library_ipc_protocol::CueInfo>,
        sections: &library_ipc_protocol::PhraseStarts,
    ) -> Result<ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| {
            t.plan_grid_step(step, expect, seen, sections, chrono::Utc::now())
        })
    }

    /// Edit the user's phrase sections (#305): the projection's plan (`plan_section_tail`),
    /// written as any edit is.
    pub(super) fn edit_sections(
        &self,
        hash: &ContentHash,
        edit: library_ipc_protocol::SectionEdit,
        expect: Option<BeatGrid>,
        sections: &library_ipc_protocol::PhraseStarts,
    ) -> Result<ShownGrid, ProtocolError> {
        let library_ipc_protocol::SectionEdit::Tail { position_ms, bars } = edit;
        self.write_user_edit(hash, |t| {
            t.plan_section_tail(position_ms, bars, expect, sections)
        })
    }

    /// Write what `plan` decides for the track (a grid edit, a revert, a history step, or a hot
    /// cue, memory cue or delete), and answer the grid shown afterwards with the cues as they
    /// show. The asserts, the retracts and the mark are three ACID batches, each stamped once:
    /// the history reads one batch as one state (ADR-059 §6).
    pub(super) fn write_user_edit(
        &self,
        hash: &ContentHash,
        plan: impl FnOnce(&IndexedTrackInfo) -> Result<UserEdit, ProtocolError>,
    ) -> Result<ShownGrid, ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        // The compare-and-set covers writers that go through this library's IPC loop (which is
        // single-threaded, so nothing of theirs lands between this plan and the batch); a
        // writer of the fact log behind its back is not covered.
        let edit = self.with_track(&full_hash, plan)??;
        if !edit.is_empty() {
            let UserEdit {
                assert,
                retract,
                mark,
            } = edit;
            let user = &self.sources.user_default;
            let as_user = |values: Vec<MusicValue>| -> Vec<_> {
                values.into_iter().map(|v| (v, user.clone())).collect()
            };
            let (asserts, retracts, marks) = (
                as_user(assert),
                as_user(retract),
                as_user(mark.into_iter().collect()),
            );
            self.write_batch_and_project_with(&self.acid_client, |batch| {
                // The new facts first, so one edit is one state of the history (ADR-059 §6),
                // and the mark of a step last.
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

    pub(super) fn with_track<R>(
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

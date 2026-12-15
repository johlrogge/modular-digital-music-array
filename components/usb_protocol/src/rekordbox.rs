//! The rekordbox half of the import protocol (ADR-057): the plan of a stick, the pages of it a
//! client reads, and the summary the job status carries.
//!
//! These are transport types: they live here, with the requests that carry them. The selection,
//! playlist ids, kinds of fact, reasons and changes are the types of `rekordbox_import_report`,
//! shared with the import and its wording.
//!
//! The plan of a stick is large (every playlist, every track, every change), so the status holds
//! only a [`RekordboxPlanSummary`] and the rest is read in pages with
//! [`ImportRequest::PlanPage`](crate::ImportRequest::PlanPage), never cut off at a fixed number of
//! rows.
//!
//! # The plan's lifetime
//!
//! A plan is an immutable snapshot, named by its [`PlanId`](crate::PlanId): every page of it is
//! read from the same snapshot, so offsets stay valid however long the person reads. It lasts
//! until the node makes another plan (a page of the old one is then `Stale`) or the drive is
//! unplugged, ejected or the plan cancelled (`NoPlan`).
//!
//! The rows of a plan say what is true of the stick and the library, never what a selection
//! would do: the same pages serve every selection.
//!
//! The fixtures under `tests/fixtures/` hold one example of each shape as the node writes it;
//! readers of other languages (the console) test against the same files.

use chrono::NaiveDate;
pub use rekordbox_import_report::BucketKind;
use rekordbox_import_report::{
    Change, Kinds, MissingReason, PlaylistId, Section, SkipKind, TrackRef,
};
use serde::{Deserialize, Serialize};

/// What a job is a job of. The status says it, so that the early phases (mounting, scanning) are
/// worded for the right import; a status without it is a music import.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanKind {
    /// The music import of ADR-048.
    #[default]
    Music,
    /// The rekordbox stick import of ADR-057.
    Rekordbox,
}

impl PlanKind {
    /// The kind a status without one has: left out when written, so that the status of a music
    /// import is what it has always been.
    pub fn is_music(&self) -> bool {
        *self == PlanKind::Music
    }
}

/// The most rows an answer to `PlanPage` holds: a `limit` above it is clamped to it.
pub const MAX_PAGE: usize = 500;

/// The part of a rekordbox plan a page is of, and the order of its rows.
///
/// A section has one fixed order, so that pages do not overlap or skip: playlists and tracks in
/// the order of the stick, changes in the order the tracks are visited, buckets and unlisted audio
/// in the order of the stick's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanSection {
    /// Playlists, in collection order (folders from the top down).
    Playlists,
    /// The tracks of one playlist, in playlist order. An id the plan has no playlist for is
    /// refused (`UnknownPlaylist`).
    PlaylistTracks(PlaylistId),
    /// Tracks in no playlist.
    Orphaned,
    /// The facts an import would write, retract or keep, of one section of the report (the
    /// report's [`Section`]: every metadata field is one section, `metadata`; a change names
    /// its own field).
    Changes(Section),
    /// The tracks of one bucket.
    Bucket(BucketKind),
    /// Audio on the stick that the pdb does not list.
    UnlistedAudio,
}

/// One page of the `total` rows of a section: `items` holds the rows from the page's `offset`,
/// at most the `limit` asked for (clamped to [`MAX_PAGE`]). An `offset` at or past `total` is not
/// an error: `items` is empty and `total` is still the true count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    /// All rows of the section, not only these.
    pub total: usize,
    pub items: Vec<T>,
}

/// Which file of the library a track of the stick is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryMatch {
    /// The node has this very file.
    SameFile,
    /// Matched by metadata to another file.
    DifferentFile,
}

/// What is true of a track of the stick in relation to the library, whatever is selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TrackState {
    InLibrary {
        how: LibraryMatch,
    },
    /// The library lacks it: its audio is new.
    NotInLibrary,
    /// It does not resolve to a library track, and why (deleted or purged on the node, ambiguous,
    /// no file on the stick).
    Missing {
        reason: MissingReason,
    },
}

/// A track of the stick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackRow {
    pub track: TrackRef,
    #[serde(flatten)]
    pub state: TrackState,
}

/// A playlist of the stick, and what importing it would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistRow {
    /// Its folder path: the identity a selection names it by.
    pub id: PlaylistId,
    /// The MDMA playlist it becomes (the name sanitised for a playlist file).
    pub mdma_name: String,
    /// An MDMA playlist of that name exists and would be replaced.
    pub replaces: bool,
    /// Entries by their state: the playlist has the sum of them.
    pub in_library: usize,
    pub not_in_library: usize,
    pub missing: usize,
}

/// Audio on the stick that the pdb does not list: counted, not imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlistedAudioRow {
    pub path: String,
    pub bytes: u64,
}

/// A page of one section; the tag names the section, as the request did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "section", rename_all = "snake_case")]
pub enum PlanRows {
    Playlists(Page<PlaylistRow>),
    PlaylistTracks(Page<TrackRow>),
    Orphaned(Page<TrackRow>),
    Changes(Page<Change>),
    Bucket(Page<TrackRow>),
    UnlistedAudio(Page<UnlistedAudioRow>),
}

/// The tracks of the stick by how they relate to the library.
///
/// Built from the buckets themselves ([`BucketCounts::of`]), one tally per [`BucketKind`]. The
/// counts a version did not have read as zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BucketCounts {
    pub total: usize,
    pub same_file: usize,
    /// Matched by metadata only ([`BucketKind::SameTrack`]).
    pub different_file: usize,
    pub deleted: usize,
    pub purged: usize,
    /// New: their audio comes along ([`BucketKind::New`]).
    pub not_in_library: usize,
    pub same_audio: usize,
    /// Purged tracks whose own file is on the stick.
    pub restore: usize,
    pub ambiguous: usize,
    pub broken: usize,
    /// Buckets of a newer node.
    pub unknown: usize,
}

impl BucketCounts {
    /// The tally of `kinds`, one per track.
    pub fn of(kinds: impl IntoIterator<Item = BucketKind>) -> Self {
        let mut counts = Self::default();
        for kind in kinds {
            counts.total += 1;
            let slot = match kind {
                BucketKind::SameFile => &mut counts.same_file,
                BucketKind::SameAudio => &mut counts.same_audio,
                BucketKind::SameTrack => &mut counts.different_file,
                BucketKind::New => &mut counts.not_in_library,
                BucketKind::Restore => &mut counts.restore,
                BucketKind::Skipped(SkipKind::Deleted) => &mut counts.deleted,
                BucketKind::Skipped(SkipKind::Purged) => &mut counts.purged,
                BucketKind::Ambiguous => &mut counts.ambiguous,
                BucketKind::Broken => &mut counts.broken,
                BucketKind::Unknown => &mut counts.unknown,
            };
            *slot += 1;
        }
        counts
    }
}

/// How many changes there are of one section: what a page of [`PlanSection::Changes`] of it
/// totals. A list, so that a new section needs no change of the wire; a section with no changes
/// may be left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindCount {
    pub kind: Section,
    pub count: usize,
}

/// The plan of a stick in numbers: what the status of a `Planned` rekordbox job carries. The
/// stick's label is the status's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RekordboxPlanSummary {
    /// The day rekordbox exported the stick; none when the stick does not say.
    pub exported: Option<NaiveDate>,
    pub playlists: usize,
    pub orphaned: usize,
    pub buckets: BucketCounts,
    pub changes: Vec<KindCount>,
    /// The kinds a selection starts from: audio is on only when the stick has tracks the library
    /// lacks.
    pub default_kinds: Kinds,
    /// The audio the library lacks, in bytes.
    pub bytes_not_in_library: u64,
    /// Audio on the stick that the pdb does not list.
    pub unlisted_audio: usize,
    /// The node leaves single tracks out when a selection names them (`Selection::exclude`). An
    /// older node drops the field unread, so a client offers exclusions only when this is set.
    /// Written only when true; a summary without it reads as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takes_exclude: bool,
    /// The node skips the tracks that are probably in the library unread, and checks them too
    /// when a selection asks (`Selection::verify_probable`, ADR-057 amendment 2026-12-15). An
    /// older node drops the field unread, so a client offers the choice only when this is set.
    /// Written only when true; a summary without it reads as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takes_verify: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_tally_every_kind_once() {
        let kinds = [
            BucketKind::SameFile,
            BucketKind::SameFile,
            BucketKind::SameAudio,
            BucketKind::SameTrack,
            BucketKind::New,
            BucketKind::Restore,
            BucketKind::Skipped(SkipKind::Deleted),
            BucketKind::Skipped(SkipKind::Purged),
            BucketKind::Ambiguous,
            BucketKind::Broken,
            BucketKind::Unknown,
        ];
        assert_eq!(
            BucketCounts::of(kinds),
            BucketCounts {
                total: 11,
                same_file: 2,
                different_file: 1,
                deleted: 1,
                purged: 1,
                not_in_library: 1,
                same_audio: 1,
                restore: 1,
                ambiguous: 1,
                broken: 1,
                unknown: 1,
            }
        );
    }
}

//! Library projection: the pure fold from the fact log to the in-memory track index.
//!
//! This is the single implementation of the library's track projection (ADR-004,
//! ADR-011, ADR-021). The library service uses it online (bulk load, incremental
//! stream application); anything that needs the same view of a fact log offline can
//! build it here. No IPC, locks, filesystem or ACID client live in this component.
//!
//! ## Liveness
//! An entry exists only while it has live tracked provenance
//! ([`IndexedTrackInfo::is_live`]). A Retract that empties the provenance resets
//! the entry to pristine ([`apply_fact_to_track`]); the bulk fold ([`project`])
//! drops non-live entries, and so does [`retain_live`] after incremental application.
//!
//! ## Retirement
//! A merge asserts `Replaces(loser)` on the winner and then retracts the loser. A loser
//! that is live when the `Replaces` is asserted is marked retired
//! ([`IndexedTrackInfo::is_retired`]) until it empties, which is when the merge is
//! finished, or the `Replaces` is retracted. A loser that comes back later (a re-ingest
//! after the merge) was not live at the `Replaces`, so it is never marked. The rule
//! reads the log in stream order, never timestamps, so a clock that is wrong cannot
//! change it. Library writers skip retired tracks, and `mdma library dedup` finishes
//! their merges.
//!
//! ## Plays
//! Play events (start/stop) are history with identity, not tracked provenance. The
//! bulk fold leaves `last_started`/`last_stopped` unset; [`LineageLog`] folds them
//! separately, keeps every event seen (retired entities included) and credits a track
//! with the plays of every hash it transitively replaces (ADR-013, ADR-017). It is the
//! one fold of plays: the last times ([`LineageLog::apply_to`]) and the whole history
//! ([`PlayHistory`]) read the same resolved events. [`resolve_prefix`] is the one
//! resolution of a partial hash.
//!
//! ## Covers
//! A cover follows the same lineage (ADR-013, amendment 2026-11-17): a track without
//! a cover of its own shows the one the lineage member replaced last had live when it
//! was replaced ([`IndexedTrackInfo::effective_cover_art_path`]). The [`LineageLog`]
//! keeps what that needs, and [`LineageLog::apply_to`] sets it with the play times.
//! The same holds for a cover stated by the hash of its image (`CoverArt`, ADR-042,
//! [`IndexedTrackInfo::effective_cover`]); the legacy `CoverArtPath` stays as the
//! fallback for display.

pub mod dedup;
mod read;
pub mod recordings;

pub use read::{
    binned_row, binned_tracks, entity_facts, fact_values, format_fact_for_display, known_content,
    known_files, marked, playlist_refs, playlists_naming, referenced_covers, search, search_fields,
    sort_catalog, track_info, visible, AlbumCovers, ContentKeys,
};

use library_ipc_protocol::{CanonicalHash, EntryError, FactType, PlaylistEntry, ProtocolError};
use music_facts::{ContentHash, Mark, MarkFilter, MusicValue, StartReason, StopReason, StoredMark};
pub use music_facts::{FactTag, OpenMusicFact, UnknownKind};
use music_primitives::CoverHash;
use stainless_facts::{aggregate_facts, Attr, Fact, Operation, UnknownAttribute};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A fact of the music domain, as stored in the fact log.
pub type MusicFact = Fact<ContentHash, MusicValue, music_facts::FactSource>;

/// A single memory cue, hot cue, or loop point stored in the in-memory index.
///
/// Stores `kind` as the typed `CueKind` (not a display string) for query-consistency
/// and correct equality checks during retraction.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexedCue {
    pub position_ms: u32,
    pub kind: music_facts::CueKind,
    pub label: Option<String>,
    pub index: Option<u8>,
}

/// `cues` as the view shows them on the `shown` grid (ADR-059 §3): the one place cue
/// positions are resolved, over the live `(value, source)` assertions of a track, in order.
///
/// - **The claimant of a cue is its first asserter**: the source of the first live assertion
///   of that exact cue value. A later source asserting the same value does not take it over.
/// - **The claimant's grid** is the latest live grid asserted by that same source
///   (`FactSource::same_source`, so a new version of the source is the same claimant).
/// - The cue is shown by `BeatGrid::resolve_cue_ms` (beat index, offset kept, clamped at 0).
///   A cue whose claimant has no live grid, a cue with no live assertion, and a track with no
///   shown grid stay where they are.
///
/// One pass over `provenance` whatever the number of cues.
pub fn resolve_cues(
    cues: &[IndexedCue],
    provenance: &[(MusicValue, music_facts::FactSource)],
    shown: Option<&music_facts::BeatGrid>,
) -> Vec<IndexedCue> {
    resolve_claimed_cues(cues, provenance, shown)
        .into_iter()
        .map(|(cue, _)| cue)
        .collect()
}

/// [`resolve_cues`], each cue with its claimant: the source of the first live assertion of it
/// (none for a cue with no live assertion).
fn resolve_claimed_cues<'a>(
    cues: &[IndexedCue],
    provenance: &'a [(MusicValue, music_facts::FactSource)],
    shown: Option<&music_facts::BeatGrid>,
) -> Vec<(IndexedCue, Option<&'a music_facts::FactSource>)> {
    let mut grids: Vec<(&music_facts::FactSource, &music_facts::BeatGrid)> = Vec::new();
    let mut claimants: Vec<(IndexedCue, &music_facts::FactSource)> = Vec::new();
    for (value, source) in provenance {
        match value {
            MusicValue::BeatGrid(grid) => {
                match grids.iter_mut().find(|(s, _)| s.same_source(source)) {
                    Some(held) => held.1 = grid,
                    None => grids.push((source, grid)),
                }
            }
            other => {
                if let Some(cue) = IndexedCue::of(other) {
                    if !claimants.iter().any(|(c, _)| *c == cue) {
                        claimants.push((cue, source));
                    }
                }
            }
        }
    }
    cues.iter()
        .map(|cue| {
            let claimant = claimants
                .iter()
                .find(|(c, _)| c == cue)
                .map(|(_, source)| *source);
            let claimant_grid = claimant
                .and_then(|source| grids.iter().find(|(s, _)| s.same_source(source)))
                .map(|(_, grid)| *grid);
            let position_ms = match (claimant_grid, shown) {
                (Some(g), Some(shown)) => g.resolve_cue_ms(shown, cue.position_ms),
                _ => cue.position_ms,
            };
            (
                IndexedCue {
                    position_ms,
                    ..cue.clone()
                },
                claimant,
            )
        })
        .collect()
}

/// The cues as the view shows them (ADR-059 §3): `cues` resolved by [`resolve_cues`], and the
/// user's own (`CueOnBeat`) at their beat of the `shown` grid. A user cue in a hot slot is the
/// only one shown there, whoever else claims the slot (user wins by tier); memory cues and the
/// cues of other slots all show. With an adoption live (`CuesAdopted`, #250 C4) only the user's
/// cues show. The one place the shown cues are made.
pub fn show_cues(
    cues: &[IndexedCue],
    provenance: &[(MusicValue, music_facts::FactSource)],
    shown: Option<&music_facts::BeatGrid>,
) -> Vec<IndexedCue> {
    show_owned_cues(cues, provenance, shown)
        .into_iter()
        .map(|(cue, _)| cue)
        .collect()
}

/// Who a cue that shows is by: the user, or the source that claimed it (none for a cue with no
/// live assertion).
#[derive(Debug, Clone, Copy, PartialEq)]
enum ShownBy<'a> {
    User,
    Claimant(Option<&'a music_facts::FactSource>),
}

/// [`show_cues`], each cue with whose it is. In one order, by time and then by kind, slot and
/// label, so the same cues show the same way whoever claims them: an adoption, which makes the
/// same cues the user's, changes nothing that is shown or exported. The same cue claimed twice
/// (the user's `mm` on a beat where rekordbox has the same unlabelled memory cue) shows once, as
/// the user's.
fn show_owned_cues<'a>(
    cues: &[IndexedCue],
    provenance: &'a [(MusicValue, music_facts::FactSource)],
    shown: Option<&music_facts::BeatGrid>,
) -> Vec<(IndexedCue, ShownBy<'a>)> {
    let mut owned: Vec<(IndexedCue, ShownBy<'a>)> = if live_adoption(provenance).is_some() {
        Vec::new()
    } else {
        resolve_claimed_cues(cues, provenance, shown)
            .into_iter()
            .map(|(cue, claimant)| (cue, ShownBy::Claimant(claimant)))
            .collect()
    };
    if let Some(grid) = shown.and_then(|g| g.grid()) {
        let user = user_cues_on(provenance, &grid);
        owned.retain(|(c, _)| {
            hot_slot(c).is_none_or(|slot| !user.iter().any(|u| hot_slot(u) == Some(slot)))
        });
        owned.extend(user.into_iter().map(|cue| (cue, ShownBy::User)));
    }
    owned.sort_by(|(a, _), (b, _)| cue_order(a).cmp(&cue_order(b)));
    // Equal cues sort next to each other (the order covers every field of a cue).
    owned.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same && later.1 == ShownBy::User {
            kept.1 = ShownBy::User;
        }
        same
    });
    owned
}

/// The order cues show in: by time, then memory before hot before loops (shorter first), then by
/// slot and label.
fn cue_order(cue: &IndexedCue) -> (u32, u8, u32, Option<u8>, Option<&str>) {
    let (rank, length) = match cue.kind {
        music_facts::CueKind::Memory => (0, 0),
        music_facts::CueKind::Hot => (1, 0),
        music_facts::CueKind::Loop { length_ms } => (2, length_ms),
    };
    (
        cue.position_ms,
        rank,
        length,
        cue.index,
        cue.label.as_deref(),
    )
}

/// The user's live adoption markers among the assertions (#250 C4), oldest first, each once: the
/// one predicate of "the user's live `CuesAdopted`" (a marker of another source adopts nothing).
fn user_adoptions(
    provenance: &[(MusicValue, music_facts::FactSource)],
) -> Vec<music_facts::CuesAdoption> {
    unique(provenance.iter().filter_map(|(value, source)| match value {
        MusicValue::CuesAdopted(adoption) if library_ipc_protocol::is_user_source(source) => {
            Some(*adoption)
        }
        _ => None,
    }))
}

/// The adoption that is live (#250 C4): the user's latest `CuesAdopted`. While one is live only
/// the user's cues show.
fn live_adoption(
    provenance: &[(MusicValue, music_facts::FactSource)],
) -> Option<music_facts::CuesAdoption> {
    user_adoptions(provenance).pop()
}

/// The origin an adoption names for cues of `source`: none for a source that is not rekordbox's
/// (only rekordbox's cues are adopted, #250 C4).
fn cue_origin(source: &music_facts::FactSource) -> Option<music_facts::CueOrigin> {
    (library_ipc_protocol::GridBy::of(source) == library_ipc_protocol::GridBy::Rekordbox)
        .then_some(music_facts::CueOrigin::Rekordbox)
}

/// The user's `CueOnBeat` that keeps `cue` exactly where it shows on `grid` (#250 C4): on the
/// beat nearest it, with the offset from that beat, and a loop for the beats to the one nearest
/// its end (at least one) with the offset that keeps its exact end. A hot cue or loop keeps its
/// slot, a memory cue or loop has none, and the label goes with it. What an adoption writes.
///
/// A hot cue or loop of a slot another copy already holds (two rekordbox copies of the track that
/// claim one slot) is `slotless`: it is adopted as a memory cue or loop, as the CDJ export already
/// writes it (`pioneer_export`'s `map_cues`), since a user's slot holds one cue.
fn adopted_cue(grid: &music_primitives::BeatGrid, cue: &IndexedCue, slotless: bool) -> MusicValue {
    if slotless {
        let kind = match cue.kind {
            music_facts::CueKind::Hot => music_facts::CueKind::Memory,
            ref other => other.clone(),
        };
        let cue = IndexedCue {
            kind,
            index: None,
            ..cue.clone()
        };
        return adopted_cue(grid, &cue, false);
    }
    let beat = nearest_beat_index(grid, cue.position_ms);
    let at = i64::from(cue.position_ms);
    let offset = at.saturating_sub(grid.beat_ms(i64::from(beat)));
    let (kind, loop_beats, end_offset) = match cue.kind {
        music_facts::CueKind::Memory | music_facts::CueKind::Hot => (cue.kind.clone(), None, 0),
        music_facts::CueKind::Loop { length_ms } => {
            let end = at + i64::from(length_ms);
            let end_beat = nearest_beat_index(grid, u32::try_from(end).unwrap_or(u32::MAX));
            let beats = u16::try_from(i64::from(end_beat) - i64::from(beat))
                .unwrap_or(if end_beat < beat { 0 } else { u16::MAX });
            let beats = std::num::NonZeroU16::new(beats).unwrap_or(std::num::NonZeroU16::MIN);
            let end_offset = end
                .saturating_sub(grid.beat_ms(i64::from(beat) + i64::from(beats.get())))
                .saturating_sub(offset);
            let kind = if hot_slot(cue).is_some() {
                music_facts::CueKind::Hot
            } else {
                music_facts::CueKind::Memory
            };
            (kind, Some(beats), end_offset)
        }
    };
    let ms =
        |offset: i64| i32::try_from(offset).unwrap_or(if offset < 0 { i32::MIN } else { i32::MAX });
    MusicValue::CueOnBeat {
        beat,
        kind,
        label: cue.label.clone(),
        index: cue.index,
        loop_beats,
        offset_ms: ms(offset),
        loop_end_offset_ms: ms(end_offset),
    }
}

impl IndexedCue {
    /// The cue `value` states; none for a fact that is no cue.
    pub fn of(value: &MusicValue) -> Option<Self> {
        match value {
            MusicValue::MemoryCue {
                position_ms,
                kind,
                label,
                index,
            } => Some(Self {
                position_ms: *position_ms,
                kind: kind.clone(),
                label: label.clone(),
                index: *index,
            }),
            _ => None,
        }
    }
}

impl From<IndexedCue> for library_ipc_protocol::CueInfo {
    fn from(cue: IndexedCue) -> Self {
        Self {
            position_ms: cue.position_ms,
            kind: cue.kind,
            label: cue.label,
            index: cue.index,
        }
    }
}

/// The distinct cues of `source` among the live `(value, source)` assertions, oldest first, each
/// as it was claimed (raw). A source is the same by `FactSource::same_source`: the rule a retract
/// cancels by.
pub fn live_cues_of(
    provenance: &[(MusicValue, music_facts::FactSource)],
    source: &music_facts::FactSource,
) -> Vec<IndexedCue> {
    unique(
        provenance
            .iter()
            .filter(|(_, asserted_by)| asserted_by.same_source(source))
            .filter_map(|(value, _)| IndexedCue::of(value)),
    )
}

/// The distinct cues among the live `(value, source)` assertions, whoever asserted them, oldest
/// first, each as it was claimed (raw).
pub fn live_cues(provenance: &[(MusicValue, music_facts::FactSource)]) -> Vec<IndexedCue> {
    unique(
        provenance
            .iter()
            .filter_map(|(value, _)| IndexedCue::of(value)),
    )
}

/// `claimed` cues, each with where [`resolve_cues`] shows it: the one place a claim's shown form
/// is derived, over the live `(value, source)` assertions of the track.
pub fn claimed_with_shown(
    claimed: Vec<IndexedCue>,
    provenance: &[(MusicValue, music_facts::FactSource)],
    shown: Option<&music_facts::BeatGrid>,
) -> Vec<library_ipc_protocol::ClaimedCue> {
    resolve_cues(&claimed, provenance, shown)
        .into_iter()
        .zip(claimed)
        .map(|(shown, claimed)| library_ipc_protocol::ClaimedCue {
            claimed: claimed.into(),
            shown: shown.into(),
        })
        .collect()
}

/// What an edit leaves showing (the grid, who it is by, the cues as they show with it, whose
/// they are, and the user's phrase sections): the one `ShownNow`, which a refusal of a stale
/// write carries too.
pub use library_ipc_protocol::ShownNow;

/// The hot slot a cue of `kind` and `index` is in, if it is in one: the unit of the user's tier
/// (ADR-059 §3). A hot loop holds its slot as a hot cue does (#250): the user's is stored as
/// kind `Hot` with its `loop_beats`, an imported one (rekordbox's `Num`) is a `Loop` with an
/// index, and so is the user's once shown. A memory cue or loop is in none.
fn slot_of(kind: &music_facts::CueKind, index: Option<u8>) -> Option<music_facts::HotSlot> {
    match kind {
        music_facts::CueKind::Hot | music_facts::CueKind::Loop { .. } => {
            index.and_then(music_facts::HotSlot::new)
        }
        music_facts::CueKind::Memory => None,
    }
}

/// The lattice index of the beat of `grid` nearest `position_ms` and not before the track: what a
/// cue is written on (`music_primitives::BeatGrid::nearest_beat_on_track`).
fn nearest_beat_index(grid: &music_primitives::BeatGrid, position_ms: u32) -> i32 {
    let beat = grid.nearest_beat_on_track(u64::from(position_ms));
    i32::try_from(beat).unwrap_or(if beat < 0 { i32::MIN } else { i32::MAX })
}

/// [`slot_of`] a cue.
fn hot_slot(cue: &IndexedCue) -> Option<music_facts::HotSlot> {
    slot_of(&cue.kind, cue.index)
}

/// The user's cues among the live assertions, as `grid` (the shown one) shows them, oldest
/// first: a `CueOnBeat` of a user source is at that beat's time plus its `offset_ms`, clamped at
/// 0 ms. A hot slot holds one: a later assertion replaces an earlier one in the same slot.
///
/// A loop (`loop_beats`) is a `CueKind::Loop` as long as its beats are on `grid`, so it
/// follows them through every grid edit (#250). Its start is clamped at 0 ms like any cue's,
/// and its end stays on its end beat (moved by both offsets, so an adopted loop keeps its exact
/// end): the length runs from the clamped start to the end (none left when the whole loop lies
/// before the track). A hot loop keeps its slot as its index, a memory loop has none.
fn user_cues_on(
    provenance: &[(MusicValue, music_facts::FactSource)],
    grid: &music_primitives::BeatGrid,
) -> Vec<IndexedCue> {
    let ms = |beat: i64| grid.beat_ms(beat);
    let mut cues: Vec<IndexedCue> = Vec::new();
    for (value, source) in provenance {
        let MusicValue::CueOnBeat {
            beat,
            kind,
            label,
            index,
            loop_beats,
            offset_ms,
            loop_end_offset_ms,
        } = value
        else {
            continue;
        };
        if !library_ipc_protocol::is_user_source(source) {
            continue;
        }
        let start = i64::from(*beat);
        let offset = i64::from(*offset_ms);
        let at = ms(start).saturating_add(offset).max(0);
        let (kind, index) = match loop_beats {
            None => (kind.clone(), *index),
            Some(n) => {
                let end = ms(start + i64::from(n.get()))
                    .saturating_add(offset)
                    .saturating_add(i64::from(*loop_end_offset_ms));
                let length = end.saturating_sub(at);
                (
                    music_facts::CueKind::Loop {
                        length_ms: u32::try_from(length.max(0)).unwrap_or(u32::MAX),
                    },
                    slot_of(kind, *index).map(music_facts::HotSlot::get),
                )
            }
        };
        let cue = IndexedCue {
            position_ms: u32::try_from(at).unwrap_or(u32::MAX),
            kind,
            label: label.clone(),
            index,
        };
        if let Some(slot) = hot_slot(&cue) {
            cues.retain(|c| hot_slot(c) != Some(slot));
        }
        push_unique(&mut cues, cue);
    }
    cues
}

/// What a user's edit writes ([`IndexedTrackInfo::plan_user_grid`], [`plan_grid_step`], and
/// [`plan_user_cue`](IndexedTrackInfo::plan_user_cue)), all as the user's and in write order: the
/// facts to assert first, then the ones to retract (so one edit is one state of the history), and
/// `mark` last, named only when something was written (an undo or a redo marks its step,
/// ADR-059 §6). Both lists empty is a no-op. The one thing each library service writes by.
///
/// [`plan_grid_step`]: IndexedTrackInfo::plan_grid_step
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UserEdit {
    pub assert: Vec<MusicValue>,
    pub retract: Vec<MusicValue>,
    pub mark: Option<MusicValue>,
}

impl UserEdit {
    /// Whether the edit writes no fact (a mark follows a write, it is no write of its own).
    pub fn is_empty(&self) -> bool {
        self.assert.is_empty() && self.retract.is_empty()
    }
}

/// How the user's editor came to a state of the history: edited (a grid or a cue, or a revert)
/// by hand, or by a step of the history that the log marks (ADR-059 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMove {
    Edit,
    Step(music_facts::GridStep),
}

/// What the user's editing holds: the user's grid (`None` for "no user grid"), the user's
/// cues that show, each `CueOnBeat` as stored (what a retract names): a memory cue, and the
/// cue that shows in each hot slot (an older one the user's later cue hides is not held), and
/// the live adoption (#250 C4), which decides whether the imported cues show beside them, and
/// the user's phrase sections (#305). The cues are a set: their order says nothing.
#[derive(Debug, Clone, Default)]
pub struct UserEditor {
    pub grid: Option<music_facts::BeatGrid>,
    pub cues: Vec<MusicValue>,
    pub adopted: Option<music_facts::CuesAdoption>,
    pub sections: Option<music_facts::Sections>,
}

impl PartialEq for UserEditor {
    fn eq(&self, other: &Self) -> bool {
        self.grid == other.grid
            && self.adopted == other.adopted
            && self.sections == other.sections
            && self.cues.len() == other.cues.len()
            && self.cues.iter().all(|c| other.cues.contains(c))
    }
}

/// One state of the user's editor history: what the fold held after the facts of one write
/// that changed it (a user grid or a user cue), how it came to be, and the stamp of the batch
/// that made it. One ACID batch shares one stamp and stamps strictly increase across batches
/// (ADR-001 amendment (b)), so the stamp is the identity of a write: facts of one stamp are one
/// state, however many cues they retract (ADR-059 §6).
#[derive(Debug, Clone, PartialEq)]
pub struct EditorState {
    pub editor: UserEditor,
    pub by: EditMove,
    pub at: chrono::DateTime<chrono::Utc>,
}

/// The states an undo and a redo would write ([`IndexedTrackInfo::history_steps`]): `None`
/// when there is no step that way.
#[derive(Debug, Clone, PartialEq)]
pub struct HistorySteps {
    pub undo: Option<UserEditor>,
    pub redo: Option<UserEditor>,
}

/// The covers of one precedence tier: an image hash and/or a legacy path (at least one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverRef<'a> {
    pub hash: Option<&'a CoverHash>,
    pub path: Option<&'a Path>,
}

/// Track info stored in memory for search
#[derive(Clone)]
pub struct IndexedTrackInfo {
    pub content_hash: ContentHash,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub label: Option<String>,
    pub genre: Option<String>,
    pub styles: Vec<String>,
    pub duration_seconds: Option<u32>,
    /// The properties measured from the file (exact duration, ...); one group, folded
    /// by `take_audio_property` and `recompute_audio`.
    pub audio: library_ipc_protocol::AudioProperties,
    pub bpm: Option<f32>,
    pub key: Option<music_facts::Key>,
    pub year: Option<u32>,
    /// The `RecordingYear` fact (latest wins).
    pub recording_year: Option<u32>,
    /// The `Comment` fact (latest wins).
    pub comment: Option<String>,
    /// The `AlbumArtist` fact (latest wins).
    pub album_artist: Option<String>,
    /// The `Isrc` fact (latest wins).
    pub isrc: Option<String>,
    /// The `FullGenre` fact (latest wins).
    pub full_genre: Option<String>,
    pub source: Option<String>,
    pub blob_path: PathBuf,
    pub cover_art_path: Option<PathBuf>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub last_started: Option<chrono::DateTime<chrono::Utc>>,
    pub last_stopped: Option<chrono::DateTime<chrono::Utc>>,
    pub added_at: Option<chrono::DateTime<chrono::Utc>>,
    pub item_id: Option<String>,
    /// Set when a Deleted fact has been asserted (track is hidden).
    pub deleted_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Set when a Purged fact has been asserted: the audio was deleted for good (ADR-055).
    pub purged_at: Option<chrono::DateTime<chrono::Utc>>,
    /// DJ curation role (Opener, BuildUp, Peak, etc.) — typed for query-consistency.
    pub role: Option<music_facts::TrackRole>,
    /// Energy level 1–10
    pub energy: Option<music_facts::EnergyLevel>,
    /// Beat-grid anchor: the latest grid fact, method included
    pub beat_grid: Option<music_facts::BeatGrid>,
    /// Memory/hot cue and loop points stored as typed structs.
    pub memory_cues: Vec<IndexedCue>,
    /// The user's phrase sections (#305): the latest live `Sections` fact.
    pub sections: Option<music_facts::Sections>,
    /// The user's editor history (ADR-059 §6): what the user's editing held (grid and cues)
    /// after each fact that changed it, oldest first, each with how it came to be. The track
    /// starts with no user grid and no user cues, so the first state is the first edit.
    /// Consecutive states differ; an edit writes the new fact before retracting the old, so
    /// one edit is one state, and the mark of an undo or a redo, written after, relabels the
    /// state it made. [`IndexedTrackInfo::plan_grid_step`] reads undo and redo out of it.
    pub editor_states: Vec<EditorState>,
    /// Per-source provenance: ordered list of (value, source) assertions still live.
    ///
    /// Used to correctly handle retractions: Retract(value=V, source=S) removes every
    /// pair with an equal value and the same source as S (`FactSource::same_source`),
    /// then the scalar field is re-resolved from whatever remains.
    /// For multi-valued fields (StyleDescriptor, MemoryCue) each assertion contributes a separate entry.
    pub provenance: Vec<(MusicValue, music_facts::FactSource)>,
    /// Raw FilePath value stored during fact application.
    ///
    /// FilePath is excluded from provenance (so it is latest-wins, and a retract of the
    /// current value clears it) but the blob_path derivation needs the extension.  When content_hash is empty (aggregate_facts
    /// bulk path) the derivation is deferred; this field holds the path until the
    /// post-pass in [`project`] calls `derive_blob_path_if_needed`.
    pub raw_file_path: Option<PathBuf>,
    /// The entity key of the track whose `Replaces` fact retired this one while it was
    /// live: a merge began for it and has not retracted everything yet (an unfinished
    /// merge, or one a crash interrupted). Set when `Replaces(this)` is asserted on
    /// another entity while this entry is live; cleared when the entry empties (the
    /// liveness reset, so a re-ingested track starts clean) or when that `Replaces` is
    /// retracted (module docs, "Retirement").
    pub retired_by: Option<String>,
    /// The cover of the lineage member this track replaced last, as it was when it was
    /// replaced ([`IndexedTrackInfo::effective_cover_art_path`] falls back to it).
    /// Always computed, whether or not the track has a cover of its own, so it is
    /// there when that one is retracted. Derived, never a fact and never
    /// part of the fold of one entity: [`LineageLog::apply_to`] sets it from the cover
    /// assertions the log remembers along the `Replaces` lineage (ADR-013, amendment
    /// 2026-11-17). `cover_art_path` stays the file's own fact.
    pub inherited_cover_art_path: Option<PathBuf>,
    /// The track's own cover by the hash of its image (`CoverArt`, ADR-042). It is
    /// preferred over the legacy `cover_art_path`, which stays as the fallback.
    pub cover: Option<CoverHash>,
    /// The image hash of the same lineage member `inherited_cover_art_path` comes from:
    /// the two are always set together, from that one member.
    pub inherited_cover: Option<CoverHash>,
}

impl IndexedTrackInfo {
    /// The covers this track shows by itself: the one rule of precedence that the read
    /// side and the album covers use. Its own covers win over the ones inherited along its
    /// `Replaces` lineage; within the tier that wins, both the image hash and the legacy
    /// path are given (the hash is what is shown, the path the fallback). A track with
    /// neither shows its album's cover, which the caller adds ([`AlbumCovers`]).
    ///
    /// An heir whose own cover is a hash with no path of its own (the migration states the
    /// hash of the inherited cover as the heir's own, ADR-042 §5) keeps the legacy path of
    /// that same image: the inherited path is used when the inherited cover has no hash
    /// (the heir's hash was made from the file it names) or the same hash. Readers of the
    /// legacy path (old clients, the legacy `/cover/:track_hash` route) see no change.
    ///
    /// **Invariant:** this pairing is right only while the migration is the only writer of a
    /// `CoverArt` without a `CoverArtPath` of the same image. Any other writer of an own
    /// cover (#174, say) must write both or neither, or an heir may show the inherited path
    /// of another image next to its own hash.
    pub fn effective_covers(&self) -> Option<CoverRef<'_>> {
        let inherited_path = self.inherited_cover_art_path.as_deref();
        let mut shown = [
            (self.cover.as_ref(), self.cover_art_path.as_deref()),
            (self.inherited_cover.as_ref(), inherited_path),
        ]
        .into_iter()
        .find(|(hash, path)| hash.is_some() || path.is_some())
        .map(|(hash, path)| CoverRef { hash, path })?;
        if shown.path.is_none()
            && shown.hash.is_some()
            && (self.inherited_cover.is_none() || self.inherited_cover.as_ref() == shown.hash)
        {
            shown.path = inherited_path;
        }
        Some(shown)
    }

    /// The legacy cover path of [`effective_covers`](Self::effective_covers).
    pub fn effective_cover_art_path(&self) -> Option<&Path> {
        self.effective_covers()?.path
    }

    /// The cover hash of [`effective_covers`](Self::effective_covers).
    pub fn effective_cover(&self) -> Option<&CoverHash> {
        self.effective_covers()?.hash
    }

    /// Whether a `Replaces` fact has retired this track while it was live (see
    /// [`IndexedTrackInfo::retired_by`]). The one predicate library writers ask before
    /// adding a fact to a track.
    pub fn is_retired(&self) -> bool {
        self.retired_by.is_some()
    }

    /// An entry is live iff it holds at least one tracked assertion. Non-live
    /// entries (fully retracted, or orphan play events for unknown hashes) are
    /// dropped by every projection path so such a hash stops resolving (ADR-004).
    pub fn is_live(&self) -> bool {
        !self.provenance.is_empty()
    }

    /// Whether an assertion of `value` that a retract from `source` would cancel is
    /// live: an equal value from the same source (the retract rule, ADR-018).
    pub fn is_live_from(&self, value: &MusicValue, source: &music_facts::FactSource) -> bool {
        self.provenance
            .iter()
            .any(|(v, s)| retract_matches(v, s, value, source))
    }

    /// Whether any source has a live assertion of the same attribute (fact kind)
    /// as `value`, whatever its value. A writer that fills only what is missing
    /// asks this: a tag must never override what a user or another source states.
    pub fn has_live_attribute(&self, value: &MusicValue) -> bool {
        let kind = value.kind();
        self.provenance.iter().any(|(v, _)| v.kind() == kind)
    }

    /// Who the shown grid is by: the source of the live grid assertion the fold shows
    /// (the latest surviving one, ADR-059 §5). The one place grid authorship is read.
    pub fn beat_grid_by(&self) -> Option<library_ipc_protocol::GridBy> {
        self.latest_grid(|_| true).map(|(_, by)| by)
    }

    /// The latest live grid `by` asserted, as stored (method included): what an import's
    /// three-way rule takes as its base for `GridBy::Rekordbox`.
    pub fn latest_grid_by(
        &self,
        by: library_ipc_protocol::GridBy,
    ) -> Option<music_facts::BeatGrid> {
        self.latest_grid(|b| b == by).map(|(grid, _)| grid)
    }

    /// How finely the shown grid states its anchor and tempo (ADR-069): what a report or the
    /// console lists legacy-precision tracks by. `None` for no grid.
    pub fn beat_grid_precision(&self) -> Option<music_facts::GridPrecision> {
        self.beat_grid.map(|grid| grid.precision())
    }

    /// How finely rekordbox's own grid (the live one the rekordbox source asserted, beneath
    /// the user's edits) states its anchor and tempo. `None` when rekordbox has no live grid.
    pub fn rekordbox_grid_precision(&self) -> Option<music_facts::GridPrecision> {
        self.latest_grid_by(library_ipc_protocol::GridBy::Rekordbox)
            .map(|grid| grid.precision())
    }

    /// The latest live grid assertion whose author `keep`s, with its author.
    fn latest_grid(
        &self,
        keep: impl Fn(library_ipc_protocol::GridBy) -> bool,
    ) -> Option<(music_facts::BeatGrid, library_ipc_protocol::GridBy)> {
        self.provenance
            .iter()
            .rev()
            .find_map(|(v, source)| match v {
                MusicValue::BeatGrid(grid) => {
                    let by = library_ipc_protocol::GridBy::of(source);
                    keep(by).then_some((*grid, by))
                }
                _ => None,
            })
    }

    /// The cues as the view shows them (ADR-059 §3), by [`resolve_cues`]: every read of cues
    /// (the editor, the overview, the CDJ export, the import's comparison) goes through it.
    ///
    /// The user's cues (`CueOnBeat`) show at their beat of the shown grid, and a user cue in a
    /// hot slot is the only one shown there, whoever else claims the slot (user wins by tier,
    /// ADR-059 §3). Memory cues and the other sources' cues of other slots all show.
    pub fn resolved_cues(&self) -> Vec<IndexedCue> {
        show_cues(&self.memory_cues, &self.provenance, self.beat_grid.as_ref())
    }

    /// [`resolved_cues`](Self::resolved_cues) as the wire's `CueInfo`.
    pub fn shown_cues(&self) -> Vec<library_ipc_protocol::CueInfo> {
        self.resolved_cues().into_iter().map(Into::into).collect()
    }

    /// How many of the user's cues (`CueOnBeat`) show on the shown grid: the cues that follow
    /// its lattice indices, so every one moves when a grid with another index base replaces it
    /// (ADR-059 §3). None show without a grid.
    pub fn user_cues_on_beat(&self) -> usize {
        self.beat_grid
            .and_then(|g| g.grid())
            .map_or(0, |grid| user_cues_on(&self.provenance, &grid).len())
    }

    /// The distinct live grids `by` asserted, each as it is stored (method included, so a
    /// retract names it exactly), oldest first.
    pub fn live_grids_by(&self, by: library_ipc_protocol::GridBy) -> Vec<music_facts::BeatGrid> {
        let mut grids: Vec<music_facts::BeatGrid> = Vec::new();
        for (value, source) in &self.provenance {
            if let MusicValue::BeatGrid(grid) = value {
                if library_ipc_protocol::GridBy::of(source) == by && !grids.contains(grid) {
                    grids.push(*grid);
                }
            }
        }
        grids
    }

    /// The distinct live cues of `source` (`FactSource::same_source`: the rule a retract
    /// cancels by), each as it was claimed (raw, not on the beat grid: what a retract names),
    /// oldest first.
    pub fn live_cues_of(&self, source: &music_facts::FactSource) -> Vec<IndexedCue> {
        live_cues_of(&self.provenance, source)
    }

    /// The live cues of `source` ([`live_cues_of`](Self::live_cues_of)), each with where the
    /// view shows it ([`resolve_cues`]). An import restates the ones of the rekordbox source
    /// (ADR-059 §3).
    pub fn claimed_cues_of(
        &self,
        source: &music_facts::FactSource,
    ) -> Vec<library_ipc_protocol::ClaimedCue> {
        claimed_with_shown(
            self.live_cues_of(source),
            &self.provenance,
            self.beat_grid.as_ref(),
        )
    }

    /// The grid shown and who it is by, together.
    pub fn shown_grid(
        &self,
    ) -> (
        Option<music_facts::BeatGrid>,
        Option<library_ipc_protocol::GridBy>,
    ) {
        match self.beat_grid {
            Some(grid) => (Some(grid), self.beat_grid_by()),
            None => (None, None),
        }
    }

    /// [`shown_grid`](Self::shown_grid) with the cues as they show: what an edit's answer says.
    pub fn shown_grid_and_cues(&self) -> ShownNow {
        let (shown, by) = self.shown_grid();
        ShownNow {
            shown,
            by,
            cues: self.shown_cues(),
            cue_owner: Some(self.cue_owner()),
            sections: self.sections.clone(),
        }
    }

    /// Whose the cues that show are (#250 C4): the user's, adopted from a source while the
    /// user's `CuesAdopted` is live; else imported while any cue that shows is another source's;
    /// else the user's (none at all included). The one place it is read.
    pub fn cue_owner(&self) -> library_ipc_protocol::CueOwner {
        use library_ipc_protocol::CueOwner;
        if let Some(adoption) = live_adoption(&self.provenance) {
            return CueOwner::Yours {
                adopted: Some(adoption),
            };
        }
        let shown = show_owned_cues(&self.memory_cues, &self.provenance, self.beat_grid.as_ref());
        if shown.iter().any(|(_, by)| *by != ShownBy::User) {
            CueOwner::Imported
        } else {
            CueOwner::Yours { adopted: None }
        }
    }

    /// What an `AdoptCues` writes (#250 C4): every cue that shows and is not the user's, as the
    /// user's `CueOnBeat` that shows it exactly where it is ([`adopted_cue`]), and the marker
    /// that hides the others' cues from now on, all in one batch (one state of the editor
    /// history). `at` stamps the marker (the projection reads no clock), and `from` is the
    /// cues' claimant.
    ///
    /// A copy that equals a live cue of the user's is not written (the cue shows once already,
    /// as the user's). A second cue of one hot slot (two rekordbox copies of the track claim it)
    /// is adopted without its slot, as a memory cue or loop: the CDJ export writes it so already.
    ///
    /// Refused, with nothing written: `NoGrid` for a track with no grid (a cue sits on a beat of
    /// it), `CueChanged` when `seen` is not the cues shown now, `NothingToAdopt` when every cue
    /// that shows is the user's already (adopted before, or never imported), `NotRekordbox`
    /// when a cue to adopt is not claimed by rekordbox.
    pub fn plan_cue_adoption(
        &self,
        seen: Vec<library_ipc_protocol::CueInfo>,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<UserEdit, ProtocolError> {
        let grid = self.shown_lattice()?;
        self.expect_seen(&seen)?;
        let shown = show_owned_cues(&self.memory_cues, &self.provenance, self.beat_grid.as_ref());
        let mut slots: Vec<music_facts::HotSlot> = shown
            .iter()
            .filter(|(_, by)| *by == ShownBy::User)
            .filter_map(|(cue, _)| hot_slot(cue))
            .collect();
        let live = self.live_user_cues(|_, _, _| true);
        let mut origins: Vec<Option<music_facts::CueOrigin>> = Vec::new();
        let mut copies: Vec<MusicValue> = Vec::new();
        for (cue, by) in &shown {
            let ShownBy::Claimant(claimant) = by else {
                continue;
            };
            origins.push(claimant.and_then(cue_origin));
            let slotless = hot_slot(cue).is_some_and(|slot| slots.contains(&slot));
            slots.extend(hot_slot(cue));
            let copy = adopted_cue(&grid, cue, slotless);
            if !live.contains(&copy) {
                push_unique(&mut copies, copy);
            }
        }
        let from = match origins.split_first() {
            None => return Err(ProtocolError::NothingToAdopt),
            Some((first, rest)) if rest.iter().all(|o| o == first) => {
                first.ok_or(ProtocolError::NotRekordbox)?
            }
            Some(_) => return Err(ProtocolError::NotRekordbox),
        };
        let marker = MusicValue::CuesAdopted(music_facts::CuesAdoption { from, at });
        Ok(UserEdit {
            assert: std::iter::once(marker).chain(copies).collect(),
            ..UserEdit::default()
        })
    }

    /// What a `RevertCues` writes (#250 C4): the user's cues go back to what the editor held just
    /// before the adoption (the state of the history before the first one the live marker is
    /// in), and the marker goes, so the imported cues show again; the grid stays as it is. The
    /// adopted copies and every cue edit since go; a cue of the user's from before the adoption
    /// that was deleted since comes back. Written as any history step's cues are (asserts, then
    /// retracts), so it is one state of the history unless it must put a cue back as well.
    ///
    /// Refused, with nothing written: `CueChanged` when `seen` is not the cues shown now,
    /// `NotAdopted` when no adoption is live.
    pub fn plan_cue_revert(
        &self,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<UserEdit, ProtocolError> {
        self.expect_seen(&seen)?;
        let adoption = live_adoption(&self.provenance).ok_or(ProtocolError::NotAdopted)?;
        let first = self
            .editor_states
            .iter()
            .position(|s| s.editor.adopted == Some(adoption))
            .ok_or_else(|| ProtocolError::Internal {
                message: "the editor history holds no state of the live adoption".to_owned(),
            })?;
        let before = first.checked_sub(1).map_or_else(UserEditor::default, |i| {
            self.editor_states[i].editor.clone()
        });
        let mut edit = UserEdit::default();
        self.cue_write(&mut edit, &before.cues, None);
        Ok(edit)
    }

    /// Add to `edit` what leads the user's cues and adoption to `cues` and `adopted`, the cues of
    /// an editor state: the marker and the cues the state holds that are not live are asserted
    /// (the marker first), the live ones it does not hold retracted (a hidden older cue shows
    /// again once the one over it is retracted).
    fn cue_write(
        &self,
        edit: &mut UserEdit,
        cues: &[MusicValue],
        adopted: Option<music_facts::CuesAdoption>,
    ) {
        let live_adopted = user_adoptions(&self.provenance);
        edit.assert.extend(
            adopted
                .filter(|m| !live_adopted.contains(m))
                .map(MusicValue::CuesAdopted),
        );
        edit.retract.extend(
            live_adopted
                .into_iter()
                .filter(|m| adopted != Some(*m))
                .map(MusicValue::CuesAdopted),
        );
        let live = self.live_user_cues(|_, _, _| true);
        edit.assert
            .extend(cues.iter().filter(|c| !live.contains(c)).cloned());
        edit.retract
            .extend(live.into_iter().filter(|c| !cues.contains(c)));
    }

    /// What a `SetUserGrid` does to this track (ADR-059 §5): the one decision both library
    /// services write by. `grid` is the whole new grid, `None` to revert; `expect` the grid
    /// the editor saw, compared by lattice with the one shown now.
    ///
    /// An edit retracts every live user grid, as stored, and asserts the new one (as the
    /// user's, without a method); a revert is the retracts alone, so the grid beneath shows.
    /// Refused: `GridChanged` when `expect` is not what shows, `NoGrid` for a revert of a
    /// track with no grid, `NothingBeneath` for a revert that would leave it with none (every
    /// live grid is the user's: older grids were tagged User), `InvalidFact` for a grid of zero
    /// beats per bar. `expect` is compared as `BeatGrid::same_lattice` does (strict: the same
    /// beat 1; the import's bar-phase rule is looser, see `rekordbox_import::grid::same_grid`).
    pub fn plan_user_grid(
        &self,
        grid: Option<music_facts::BeatGrid>,
        expect: Option<music_facts::BeatGrid>,
    ) -> Result<UserEdit, ProtocolError> {
        if grid.is_some_and(|g| g.grid().is_none()) {
            return Err(ProtocolError::InvalidFact {
                reason: "a beat grid has at least one beat per bar".to_owned(),
            });
        }
        self.expect_shown(expect)?;
        self.grid_write(grid)
    }

    /// The write of a grid edit once it is checked ([`plan_user_grid`](Self::plan_user_grid)
    /// checks it against `expect`, a step against what it was computed from): the refusals of a
    /// revert, and the facts to assert and retract.
    fn grid_write(&self, grid: Option<music_facts::BeatGrid>) -> Result<UserEdit, ProtocolError> {
        if grid.is_none() {
            if self.beat_grid.is_none() {
                return Err(ProtocolError::NoGrid);
            }
            if self
                .latest_grid(|by| by != library_ipc_protocol::GridBy::User)
                .is_none()
            {
                return Err(ProtocolError::NothingBeneath);
            }
        }
        // The new grid is written before the old ones are retracted (so one edit is one state
        // of the history), and a grid that is already live is neither written nor retracted.
        let new = grid.map(|g| music_facts::BeatGrid { method: None, ..g });
        let live = self.live_grids_by(library_ipc_protocol::GridBy::User);
        Ok(UserEdit {
            assert: new
                .filter(|g| !live.contains(g))
                .map(MusicValue::BeatGrid)
                .into_iter()
                .collect(),
            retract: live
                .into_iter()
                .filter(|g| Some(*g) != new)
                .map(MusicValue::BeatGrid)
                .collect(),
            mark: None,
        })
    }

    /// The compare-and-set of every grid write: `expect` is the lattice that shows now, else
    /// `GridChanged` with what shows now.
    fn expect_shown(&self, expect: Option<music_facts::BeatGrid>) -> Result<(), ProtocolError> {
        if library_ipc_protocol::same_lattice(expect.as_ref(), self.beat_grid.as_ref()) {
            return Ok(());
        }
        Err(ProtocolError::GridChanged(self.shown_now()))
    }

    /// Where `u` and `U` lead from here (ADR-059 §6): the editor state an undo writes and the
    /// one a redo writes, each `None` when there is no step that way. A state with no user grid
    /// (`grid: None`) and no cues is the base a first edit is undone to.
    ///
    /// The fold of [`editor_states`](Self::editor_states), starting from that base,
    /// by what the log says each state was: an edit is a new state and clears what could be
    /// redone, a marked undo leaves the current state to redo, a marked redo takes the next
    /// one back. Nothing is inferred from the states themselves, so editing back to an earlier
    /// state is an edit; the cursor is in the facts, and a reload or another device reads the
    /// same one. A history written before the marks reads as edits.
    pub fn history_steps(&self) -> HistorySteps {
        let mut done: Vec<UserEditor> = vec![UserEditor::default()];
        let mut undone: Vec<UserEditor> = Vec::new();
        for EditorState { editor, by, .. } in &self.editor_states {
            match by {
                EditMove::Edit => {
                    done.push(editor.clone());
                    undone.clear();
                }
                EditMove::Step(music_facts::GridStep::Undo) => {
                    // A stray mark never pops the "nothing edited" base.
                    if done.len() >= 2 {
                        undone.extend(done.pop());
                    }
                }
                EditMove::Step(music_facts::GridStep::Redo) => {
                    undone.pop();
                    done.push(editor.clone());
                }
            }
        }
        HistorySteps {
            undo: done.len().checked_sub(2).map(|i| done[i].clone()),
            redo: undone.last().cloned(),
        }
    }

    /// What `u` (undo) or `U` (redo) writes (ADR-059 §6, ADR-067 C3a): the forward write that
    /// leads the user's editor to the state of [`history_steps`](Self::history_steps): the grid
    /// by the same rule as any grid edit, and the user's cues: the ones the state holds and are
    /// not live are asserted, the live ones it does not hold retracted (a hidden older cue
    /// shows again once the one over it is retracted).
    ///
    /// A write compares what it was computed from with what the node shows now, and a step is
    /// computed from both the grid and the cues: `expect` is the grid the client shows and
    /// `seen` the cues. Refused, in this order and with nothing written: `GridChanged`
    /// ([`expect_shown`](Self::expect_shown)), `CueChanged` ([`expect_seen`](Self::expect_seen)),
    /// `NothingToUndo`/`NothingToRedo` at an end of the history, and the refusals of a revert
    /// when the step leads back to "no user grid". `at` stamps the step's mark (the projection
    /// reads no clock).
    pub fn plan_grid_step(
        &self,
        step: music_facts::GridStep,
        expect: Option<music_facts::BeatGrid>,
        seen: Vec<library_ipc_protocol::CueInfo>,
        sections: Option<&music_facts::Sections>,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<UserEdit, ProtocolError> {
        self.expect_shown(expect)?;
        self.expect_seen(&seen)?;
        self.expect_sections(sections)?;
        let steps = self.history_steps();
        let (target, nothing) = match step {
            music_facts::GridStep::Undo => (steps.undo, ProtocolError::NothingToUndo),
            music_facts::GridStep::Redo => (steps.redo, ProtocolError::NothingToRedo),
        };
        let UserEditor {
            grid,
            cues,
            adopted,
            sections,
        } = target.ok_or(nothing)?;
        let mut edit = self.grid_write(grid)?;
        self.cue_write(&mut edit, &cues, adopted);
        self.sections_write(&mut edit, sections);
        // The step is marked only when it writes something: there is no state to mark otherwise.
        // `at` (the caller's clock) makes two steps of one kind two facts.
        let mark =
            (!edit.is_empty()).then_some(MusicValue::UserGridStep(music_facts::GridStepMark {
                step,
                at,
            }));
        Ok(UserEdit { mark, ..edit })
    }

    /// What an `EditUserCue` does to this track (ADR-059 §3): the one decision both library
    /// services write by. `edit` acts on the beat of the grid shown now that is nearest
    /// `position_ms` and not before the track
    /// (`music_primitives::BeatGrid::nearest_beat_on_track`): a cue is placed by audio time and
    /// snapped to the grid shown at the write.
    ///
    /// One compare-and-set: `seen`, the cues the client shows, must be the cues shown now (as a
    /// multiset of position, kind with a loop's length, index and label), else `CueChanged`
    /// with what shows.
    ///
    /// - `Hot(slot)` asserts the user's cue on that beat and retracts the user's other cues of
    ///   the slot; a cue that is already there writes nothing.
    /// - `Memory` asserts the user's memory cue on the beat; one already there writes nothing.
    /// - `Loop { slot, to_ms }` (#250) snaps `to_ms` to a beat too and sets a loop from the
    ///   earlier beat for the beats between them, as `Hot(slot)` sets a cue (a hot loop) or as
    ///   `Memory` does without a slot (a memory loop; one of the same length on the beat writes
    ///   nothing). `EmptyLoop` when both are one beat.
    /// - `Delete(target)` retracts the user's cues the target names, by what shows, and with each
    ///   hot cue the user's older cues of its slot; nothing of another source's (a claim the
    ///   user's cue hid shows again). `OnBeat`: every cue of theirs on the beat, hot or memory.
    ///   `Memory`: their memory cues and loops on the beat. `Hot(slot)`: their cue in the slot
    ///   wherever it is (`position_ms` only has to be checked against `seen`, as for every edit).
    ///   `NoCueHere` when there is none.
    ///
    /// Refused: `NoGrid` for a track with no grid (a cue sits on a beat of it), `InvalidFact` for
    /// a grid of zero beats per bar.
    pub fn plan_user_cue(
        &self,
        edit: library_ipc_protocol::CueEdit,
        position_ms: u32,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<UserEdit, ProtocolError> {
        let grid = self.shown_lattice()?;
        self.expect_seen(&seen)?;
        let beat = nearest_beat_index(&grid, position_ms);
        match edit {
            library_ipc_protocol::CueEdit::Hot(slot) => {
                Ok(self.set_user_cue(beat, Some(slot), None))
            }
            library_ipc_protocol::CueEdit::Memory => Ok(self.set_user_cue(beat, None, None)),
            library_ipc_protocol::CueEdit::Loop { slot, to_ms } => {
                let end = nearest_beat_index(&grid, to_ms);
                let beats =
                    u16::try_from(beat.abs_diff(end)).map_err(|_| ProtocolError::InvalidFact {
                        reason: format!("a loop is at most {} beats", u16::MAX),
                    })?;
                let beats = std::num::NonZeroU16::new(beats).ok_or(ProtocolError::EmptyLoop)?;
                Ok(self.set_user_cue(beat.min(end), slot, Some(beats)))
            }
            library_ipc_protocol::CueEdit::Delete(target) => {
                let live = self.live_user_cues(|b, _, _| b == beat);
                use library_ipc_protocol::DeleteTarget;
                // What is deleted is what shows: a hot cue only if it is its slot's shown cue
                // (a hidden older one is not), a memory cue as it is.
                let shows = |v: &MusicValue| self.user_cue_shows(v);
                let is_memory = |v: &MusicValue| {
                    matches!(
                        v,
                        MusicValue::CueOnBeat { kind, .. } if *kind != music_facts::CueKind::Hot
                    )
                };
                let on_beat: Vec<MusicValue> = match target {
                    DeleteTarget::OnBeat => live.into_iter().filter(shows).collect(),
                    DeleteTarget::Memory => live
                        .into_iter()
                        .filter(|v| is_memory(v) && shows(v))
                        .collect(),
                    // Wherever it is: the position is irrelevant.
                    DeleteTarget::Hot(slot) => self.shown_user_cue_in(slot).into_iter().collect(),
                };
                if on_beat.is_empty() {
                    return Err(ProtocolError::NoCueHere);
                }
                // A hot cue's slot is cleared of the user's older cues too (a set cut between
                // its write and its retract leaves one hidden), so none shows again.
                let mut retract = on_beat;
                for value in retract.clone() {
                    if let MusicValue::CueOnBeat { kind, index, .. } = &value {
                        if let Some(slot) = slot_of(kind, *index) {
                            for older in self.live_user_cues_in(slot) {
                                if !retract.contains(&older) {
                                    retract.push(older);
                                }
                            }
                        }
                    }
                }
                Ok(UserEdit {
                    retract,
                    ..UserEdit::default()
                })
            }
        }
    }

    /// What setting the user's cue on `beat` writes: in `slot` a hot cue (a hot loop with
    /// `loop_beats`), which is written before the user's other cues of the slot are retracted;
    /// without one a memory cue (or loop), beside any other. A cue that is already live is
    /// neither written nor retracted, and a memory cue of the same length already on the beat
    /// writes nothing.
    fn set_user_cue(
        &self,
        beat: i32,
        slot: Option<music_facts::HotSlot>,
        loop_beats: Option<std::num::NonZeroU16>,
    ) -> UserEdit {
        let new = MusicValue::CueOnBeat {
            beat,
            kind: if slot.is_some() {
                music_facts::CueKind::Hot
            } else {
                music_facts::CueKind::Memory
            },
            label: None,
            index: slot.map(music_facts::HotSlot::get),
            loop_beats,
            offset_ms: 0,
            loop_end_offset_ms: 0,
        };
        match slot {
            Some(slot) => {
                let in_slot = self.live_user_cues_in(slot);
                UserEdit {
                    assert: (!in_slot.contains(&new))
                        .then_some(new.clone())
                        .into_iter()
                        .collect(),
                    retract: in_slot.into_iter().filter(|v| *v != new).collect(),
                    mark: None,
                }
            }
            None => {
                let there = self
                    .live_user_cues(|b, kind, _| b == beat && *kind == music_facts::CueKind::Memory)
                    .iter()
                    .any(|v| {
                        matches!(
                            v,
                            MusicValue::CueOnBeat { loop_beats: l, offset_ms: 0, loop_end_offset_ms: 0, .. }
                                if *l == loop_beats
                        )
                    });
                UserEdit {
                    assert: (!there).then_some(new).into_iter().collect(),
                    ..UserEdit::default()
                }
            }
        }
    }

    /// The beat grid shown, as the lattice a cue is placed on: `NoGrid` for a track with none,
    /// `InvalidFact` for one of zero beats per bar.
    fn shown_lattice(&self) -> Result<music_primitives::BeatGrid, ProtocolError> {
        self.beat_grid
            .ok_or(ProtocolError::NoGrid)?
            .grid()
            .ok_or_else(|| ProtocolError::InvalidFact {
                reason: "a beat grid has at least one beat per bar".to_owned(),
            })
    }

    /// The compare-and-set of every write computed from the cues: `seen`, the cues the client
    /// shows, must be the cues shown now (as a multiset of position, kind, index and label; a
    /// loop's kind holds its length, so its end is compared too, #250), else `CueChanged` with
    /// what shows now.
    fn expect_seen(&self, seen: &[library_ipc_protocol::CueInfo]) -> Result<(), ProtocolError> {
        let mut shown = self.shown_cues();
        let same = seen.len() == shown.len()
            && seen.iter().all(|cue| {
                shown
                    .iter()
                    .position(|s| s == cue)
                    .map(|at| shown.swap_remove(at))
                    .is_some()
            });
        if same {
            return Ok(());
        }
        Err(self.cue_changed())
    }

    /// What shows now, as every refusal of a stale write says it (`GridChanged`, `CueChanged`,
    /// `SectionsChanged`).
    fn shown_now(&self) -> Box<ShownNow> {
        Box::new(self.shown_grid_and_cues())
    }

    /// The refusal of a cue edit made against cues that are not the ones shown: what shows now.
    fn cue_changed(&self) -> ProtocolError {
        ProtocolError::CueChanged(self.shown_now())
    }

    /// The compare-and-set of every write computed from the phrase sections (#305): `seen`, the
    /// sections the client shows (beats and kinds), must be the ones shown now, else
    /// `SectionsChanged` with what shows now.
    fn expect_sections(&self, seen: Option<&music_facts::Sections>) -> Result<(), ProtocolError> {
        if seen == self.sections.as_ref() {
            return Ok(());
        }
        Err(ProtocolError::SectionsChanged(self.shown_now()))
    }

    /// Where the user's phrases start (#305): the shown `Sections`' beats, none without one.
    pub fn phrase_starts(&self) -> music_primitives::PhraseStarts {
        music_facts::Sections::starts_of(self.sections.as_ref())
    }

    /// How the track is cut into phrases (#305): 16 bars and the user's starts. What every
    /// line of a phrase is drawn and jumped by.
    pub fn phrasing(&self) -> music_primitives::Phrasing {
        music_primitives::Phrasing::of_starts(self.phrase_starts())
    }

    /// The track's length in ms, by the one rule of it (`AudioProperties::length_ms`).
    // newtype: ms, as TrackInfo::length_ms answers
    pub fn length_ms(&self) -> Option<u64> {
        self.audio
            .length_ms(self.duration_seconds.map(music_facts::DurationSeconds::new))
    }

    /// The distinct `Sections` facts the user has live, as stored (what a retract names), oldest
    /// first: the last is the one that shows.
    fn live_user_sections(&self) -> Vec<music_facts::Sections> {
        let mut live: Vec<music_facts::Sections> = Vec::new();
        for (value, source) in &self.provenance {
            if let MusicValue::Sections(sections) = value {
                if library_ipc_protocol::is_user_source(source) && !live.contains(sections) {
                    live.push(sections.clone());
                }
            }
        }
        // The latest assertion shows, so it goes last.
        if let Some(shown) = &self.sections {
            if let Some(at) = live.iter().position(|s| s == shown) {
                let shown = live.remove(at);
                live.push(shown);
            }
        }
        live
    }

    /// Add to `edit` what leads the user's sections to `sections` (none: no sections), as
    /// `grid_write` does for a grid: the new one asserted unless it is live, the live ones it is
    /// not retracted.
    fn sections_write(&self, edit: &mut UserEdit, sections: Option<music_facts::Sections>) {
        let live = self.live_user_sections();
        edit.assert.extend(
            sections
                .iter()
                .filter(|s| !live.contains(s))
                .cloned()
                .map(MusicValue::Sections),
        );
        edit.retract.extend(
            live.into_iter()
                .filter(|s| sections.as_ref() != Some(s))
                .map(MusicValue::Sections),
        );
    }

    /// What an `EditSections` does (#305; Joakim, Ludwig 1854 and 1855), at the beat of the
    /// shown grid nearest `position_ms` and not before the track (the cursor), written whole as
    /// the user's sections (the old ones retracted), one state of the editor history:
    ///
    /// - `Place { kind }`: a phrase of `kind` starting on the first beat of the cursor's bar; a
    ///   start there already takes the kind (the same kind writes nothing).
    /// - `Remove`: the start of the cursor's phrase goes (`NoPhrase` before the first start).
    /// - `Tail { bars }`: the next start after the cursor moves by the bars
    ///   (`music_primitives::Phrasing::tail`: `NoNextStart`, `WouldCross`); it needs the
    ///   track's length (`NoLength`).
    ///
    /// Refused first, in this order and with nothing written: `NoGrid` (and `InvalidFact` for a
    /// grid of zero beats per bar), `GridChanged` when `expect` is not the grid shown,
    /// `SectionsChanged` when `seen` is not the sections shown (beats and kinds).
    pub fn plan_sections(
        &self,
        edit: library_ipc_protocol::SectionEdit,
        expect: Option<music_facts::BeatGrid>,
        seen: Option<&music_facts::Sections>,
    ) -> Result<UserEdit, ProtocolError> {
        use library_ipc_protocol::SectionEdit;
        let grid = self.shown_lattice()?;
        self.expect_shown(expect)?;
        self.expect_sections(seen)?;
        let cursor = |position_ms| i64::from(nearest_beat_index(&grid, position_ms));
        let new = match edit {
            SectionEdit::Place { position_ms, kind } => {
                // The cursor's bar, or its part in the track when the first bar starts before it
                // (the one rule of what is in the track, as `tail` keeps a start in it).
                let bar = grid
                    .bar_of(cursor(position_ms))
                    .max(grid.first_beat_in_track());
                let beat = i32::try_from(bar).map_err(|_| ProtocolError::InvalidFact {
                    reason: format!("beat {bar} is no lattice index"),
                })?;
                Some(music_facts::Sections::placed(
                    self.sections.as_ref(),
                    beat,
                    kind,
                ))
            }
            SectionEdit::Remove { position_ms } => {
                let start = self
                    .phrase_starts()
                    .phrase_at(cursor(position_ms))
                    .ok_or(ProtocolError::NoPhrase)?;
                self.sections
                    .as_ref()
                    .and_then(|sections| sections.removed(start))
            }
            SectionEdit::Tail { position_ms, bars } => {
                let duration = self.length_ms().ok_or(ProtocolError::NoLength)?;
                let phrase_move = self
                    .phrasing()
                    .tail(&grid, cursor(position_ms), bars, duration)
                    .map_err(|refusal| match refusal {
                        music_primitives::TailRefusal::WouldCross => ProtocolError::WouldCross,
                        music_primitives::TailRefusal::NoNextStart => ProtocolError::NoNextStart,
                    })?;
                self.sections
                    .as_ref()
                    .map(|sections| sections.moved(phrase_move))
            }
        };
        let mut edit = UserEdit::default();
        self.sections_write(&mut edit, new);
        Ok(edit)
    }

    /// The user's `CueOnBeat` that shows in hot slot `slot`, as stored: the latest assertion
    /// wins, the rule of `user_cues_on`.
    fn shown_user_cue_in(&self, slot: music_facts::HotSlot) -> Option<MusicValue> {
        self.provenance
            .iter()
            .rfind(|(v, source)| {
                matches!(v, MusicValue::CueOnBeat { kind, index, .. } if slot_of(kind, *index) == Some(slot))
                    && library_ipc_protocol::is_user_source(source)
            })
            .map(|(v, _)| v.clone())
    }

    /// The distinct `CueOnBeat` facts the user has live in hot slot `slot`, as stored (what a
    /// retract names), oldest first.
    fn live_user_cues_in(&self, slot: music_facts::HotSlot) -> Vec<MusicValue> {
        self.live_user_cues(|_, kind, index| slot_of(kind, index) == Some(slot))
    }

    /// The distinct `CueOnBeat` facts the user has live whose `(beat, kind, index)` `wanted`
    /// takes, as stored (what a retract names), oldest first.
    fn live_user_cues(
        &self,
        wanted: impl Fn(i32, &music_facts::CueKind, Option<u8>) -> bool,
    ) -> Vec<MusicValue> {
        let mut live: Vec<MusicValue> = Vec::new();
        for (value, source) in &self.provenance {
            if let MusicValue::CueOnBeat {
                beat, kind, index, ..
            } = value
            {
                if library_ipc_protocol::is_user_source(source)
                    && wanted(*beat, kind, *index)
                    && !live.contains(value)
                {
                    live.push(value.clone());
                }
            }
        }
        live
    }

    /// What the user's editing holds now ([`UserEditor`]): the user grid that shows (as
    /// `plan_user_grid` writes it: one that came with a method is the same state), the
    /// user's cues that show, and the live adoption.
    fn user_editor(&self) -> UserEditor {
        let grid = self
            .latest_grid(|by| by == library_ipc_protocol::GridBy::User)
            .map(|(grid, _)| music_facts::BeatGrid {
                method: None,
                ..grid
            });
        let cues = self
            .live_user_cues(|_, _, _| true)
            .into_iter()
            .filter(|v| self.user_cue_shows(v))
            .collect();
        UserEditor {
            grid,
            cues,
            adopted: live_adoption(&self.provenance),
            sections: self.live_user_sections().pop(),
        }
    }

    /// Whether a live user cue shows: a memory cue always, a hot cue only as its slot's shown
    /// cue (an older one in the slot is hidden under it).
    fn user_cue_shows(&self, cue: &MusicValue) -> bool {
        !matches!(
            cue,
            MusicValue::CueOnBeat { kind, index, .. }
                if slot_of(kind, *index)
                    .is_some_and(|slot| self.shown_user_cue_in(slot).as_ref() != Some(cue))
        )
    }

    /// Record what a grid or user cue fact (assert or retract) does to the user's editor
    /// history: if it changes what the user's editing holds, that is the next state, an edit.
    /// A cue a newer one hides in its slot is not held, so writing the new cue before
    /// retracting the old one is one state.
    ///
    /// **One batch is one state.** `at` is the fact's stamp, and the facts of one ACID batch
    /// share it (ADR-001 amendment (b)): a fact that changes the editor in the stamp of the
    /// state before it replaces that state instead of adding one, so a write that retracts
    /// several cues (a hot and a memory cue on a beat, a cue and its hidden mate) is one step
    /// of the history, and so is every write of an edit, an undo or a redo (the mark that
    /// follows relabels the state). A write is up to three batches (the asserts, the retracts,
    /// the mark): the asserts and the retracts change what shows at most once between them.
    /// A history from before the stamps were per batch has a stamp per fact, so it is read as
    /// before, state by state. One of the two places [`editor_states`](Self::editor_states)
    /// is written.
    fn note_editor_history(&mut self, value: &MusicValue, at: chrono::DateTime<chrono::Utc>) {
        if !matches!(
            value,
            MusicValue::BeatGrid(_)
                | MusicValue::CueOnBeat { .. }
                | MusicValue::CuesAdopted(_)
                | MusicValue::Sections(_)
        ) {
            return;
        }
        let now = self.user_editor();
        // The history starts from nothing held, so that is what an empty one last held.
        let held = |states: &[EditorState]| {
            states
                .last()
                .map_or_else(UserEditor::default, |s| s.editor.clone())
        };
        if held(&self.editor_states) == now {
            return;
        }
        // The same batch: this fact continues the state the batch made.
        if self.editor_states.last().is_some_and(|s| s.at == at) {
            self.editor_states.pop();
        }
        if held(&self.editor_states) != now {
            self.editor_states.push(EditorState {
                editor: now,
                by: EditMove::Edit,
                at,
            });
        }
    }

    /// Record an assert of the user's mark of a step: it relabels the state the step made
    /// (on an empty history, or marked again, it changes nothing). Only an assert counts: a
    /// merge retires a mark with the loser's other facts, and that is no step.
    fn note_editor_step(&mut self, value: &MusicValue, source: &music_facts::FactSource) {
        let MusicValue::UserGridStep(mark) = value else {
            return;
        };
        if library_ipc_protocol::GridBy::of(source) != library_ipc_protocol::GridBy::User {
            return;
        }
        if let Some(last) = self.editor_states.last_mut() {
            last.by = EditMove::Step(mark.step);
        }
    }

    pub fn new_empty(entity: String) -> Self {
        Self {
            content_hash: ContentHash::new(entity),
            title: None,
            artist: None,
            album: None,
            label: None,
            genre: None,
            styles: vec![],
            duration_seconds: None,
            audio: library_ipc_protocol::AudioProperties::default(),
            bpm: None,
            key: None,
            year: None,
            recording_year: None,
            comment: None,
            album_artist: None,
            isrc: None,
            full_genre: None,
            source: None,
            blob_path: PathBuf::new(),
            cover_art_path: None,
            track_number: None,
            disc_number: None,
            last_started: None,
            last_stopped: None,
            added_at: None,
            item_id: None,
            deleted_at: None,
            purged_at: None,
            role: None,
            energy: None,
            beat_grid: None,
            memory_cues: vec![],
            sections: None,
            editor_states: Vec::new(),
            provenance: Vec::new(),
            raw_file_path: None,
            retired_by: None,
            inherited_cover_art_path: None,
            cover: None,
            inherited_cover: None,
        }
    }
}

/// A track folded from the assertions that survive (`(value, source)` in log order), by
/// [`apply_fact_to_track`]: what a store that keeps only live assertions (a fake library) shows
/// of them, by the one fold (shown grid, its author, rekordbox's own grid).
pub fn fold_track(
    entity: &str,
    surviving: &[(MusicValue, music_facts::FactSource)],
) -> IndexedTrackInfo {
    let mut entry = IndexedTrackInfo::new_empty(entity.to_owned());
    for (value, source) in surviving {
        apply_fact_to_track(
            &mut entry,
            value,
            chrono::Utc::now(),
            Operation::Assert,
            source,
        );
    }
    entry
}

impl Default for IndexedTrackInfo {
    fn default() -> Self {
        // Default content_hash is a placeholder; aggregate_facts callers must set it
        // to the entity key after aggregation.
        Self::new_empty(String::new())
    }
}

/// Derive the blob storage path from a content hash and file path.
///
/// Returns `Some(PathBuf)` of the form `blobs/{prefix}/{hash_clean}.{ext}` when
/// `content_hash` (after stripping the `sha256:` prefix) has at least two characters
/// and `file_path` has a recognisable extension, otherwise `None`.
pub fn blob_path_for(content_hash: &str, file_path: &std::path::Path) -> Option<PathBuf> {
    let hash_clean = content_hash.strip_prefix("sha256:").unwrap_or(content_hash);
    if hash_clean.len() < 2 {
        return None;
    }
    let ext = file_path.extension()?.to_str()?;
    Some(PathBuf::from(format!(
        "blobs/{}/{}.{}",
        &hash_clean[..2],
        hash_clean,
        ext
    )))
}

impl IndexedTrackInfo {
    /// Every ItemId this track holds. A confirmed merge unions them, so anything that
    /// matches on an ItemId must use this set, never the last-wins scalar `item_id`
    /// (which is for display).
    pub fn item_ids(&self) -> impl Iterator<Item = &str> {
        self.provenance.iter().filter_map(|(v, _)| match v {
            MusicValue::ItemId(id) => Some(id.as_str()),
            _ => None,
        })
    }

    /// The file's format: the latest live `Format` fact (a file-derived fact, so the
    /// blob's own).
    pub fn format(&self) -> Option<music_facts::MusicFormat> {
        self.provenance.iter().rev().find_map(|(v, _)| match v {
            MusicValue::Format(f) => Some(*f),
            _ => None,
        })
    }

    /// Every source file (by ContentHash) this track's blob losslessly rebuilds
    /// (`EncodedFrom`, ADR-037). A merge unions them (ADR-013).
    pub fn encoded_from(&self) -> impl Iterator<Item = &ContentHash> {
        self.provenance.iter().filter_map(|(v, _)| match v {
            MusicValue::EncodedFrom(h) => Some(h),
            _ => None,
        })
    }

    /// THE rule for which AudioHash keys a track's spectrum file (ADR-054 §2): the latest live
    /// `AudioHash` fact of the track itself, as `FilePath` is latest-wins.
    ///
    /// `AudioHash` is a file-derived fact and a dedup merge never copies it (ADR-013,
    /// `CarryRule::Skip`), so a merged winner holds only the hash of its own file, the one that
    /// plays; a retired loser's hash is not on it. Several live hashes mean the file changed
    /// under one entity, and the latest describes the current one. Every reader (the console
    /// routes, the backfill) calls this and never picks a hash itself.
    pub fn audio_hash(&self) -> Option<&music_primitives::AudioHash> {
        self.provenance.iter().rev().find_map(|(v, _)| match v {
            MusicValue::AudioHash(h) => Some(h),
            _ => None,
        })
    }

    /// Every AudioHash this track holds, as the hash string (version prefix included).
    pub fn audio_hashes(&self) -> impl Iterator<Item = &str> {
        self.provenance.iter().filter_map(|(v, _)| match v {
            MusicValue::AudioHash(h) => Some(h.as_str()),
            _ => None,
        })
    }

    /// Every PcmHash this track holds, as the hash string (version prefix included).
    pub fn pcm_hashes(&self) -> impl Iterator<Item = &str> {
        self.provenance.iter().filter_map(|(v, _)| match v {
            MusicValue::PcmHash(h) => Some(h.as_str()),
            _ => None,
        })
    }

    /// Every PcmHash of a file the node exported from this track (`ExportedPcm`,
    /// ADR-057), as the hash string. A set: a merge unions them (ADR-013).
    pub fn exported_pcms(&self) -> impl Iterator<Item = &str> {
        self.provenance.iter().filter_map(|(v, _)| match v {
            MusicValue::ExportedPcm(h) => Some(h.as_str()),
            _ => None,
        })
    }

    /// Returns true if this track is hidden from default views.
    pub fn is_hidden(&self) -> bool {
        self.deleted_at.is_some() || self.purged_at.is_some()
    }

    /// Whether the track is in the bin (ADR-055): hidden by a `Deleted` fact and not a retired
    /// merge loser. A purged track is still in the bin (its facts stay); it is just empty.
    pub fn in_bin(&self) -> bool {
        self.deleted_at.is_some() && !self.is_retired()
    }

    /// What a `TrackRestore` of this track does (the one decision of the library and its stub):
    /// the `Deleted` time to retract, or why it is refused: purged (its audio is gone) or not in
    /// the bin at all.
    pub fn restore_plan(&self) -> Result<chrono::DateTime<chrono::Utc>, ProtocolError> {
        if self.is_purged() {
            return Err(ProtocolError::TrackPurged {
                hash: self.content_hash.as_str().to_owned(),
            });
        }
        match self.deleted_at {
            Some(at) if !self.is_retired() => Ok(at),
            _ => Err(ProtocolError::TrackNotBinned {
                hash: self.content_hash.as_str().to_owned(),
            }),
        }
    }

    /// Returns true if the track's audio was purged (ADR-055): the facts stay, the blob is gone.
    pub fn is_purged(&self) -> bool {
        self.purged_at.is_some()
    }

    /// Returns true if this track holds a live mark admitted by `filter`. Reads
    /// provenance, so a retracted mark no longer counts.
    pub fn has_mark(&self, filter: &MarkFilter) -> bool {
        match filter {
            MarkFilter::Only(mark) => self.live_marks(mark).next().is_some(),
            MarkFilter::Any => self
                .provenance
                .iter()
                .filter_map(|(v, _)| v.stored_mark())
                .any(|m| filter.admits(&m)),
        }
    }

    /// The live assertions of `mark` on this track, with their sources. The one
    /// predicate for "carries this mark live", shared by `write_mark` and `unmark`.
    pub fn live_marks<'a>(
        &'a self,
        mark: &'a Mark,
    ) -> impl Iterator<Item = &'a (MusicValue, music_facts::FactSource)> {
        self.provenance.iter().filter(move |(v, _)| mark.matches(v))
    }

    /// The marks this track holds live, each once: the default mark first, then the
    /// named ones by name. Legacy free-text scopes are not marks and are left out.
    pub fn marks(&self) -> Vec<Mark> {
        let mut marks: Vec<Mark> = self
            .provenance
            .iter()
            .filter_map(|(v, _)| match v.stored_mark()? {
                StoredMark::Mark(mark) => Some(mark),
                StoredMark::Legacy(_) => None,
            })
            .collect();
        marks.sort_unstable();
        marks.dedup();
        marks
    }

    /// The keys ([`hash_key`]) of the tracks a live `Replaces` fact of this track
    /// names: the one place that reads the lineage out of the fold.
    pub fn replaced_keys(&self) -> impl Iterator<Item = String> + '_ {
        self.provenance.iter().filter_map(|(v, _)| match v {
            MusicValue::Replaces(h) => Some(hash_key(h.as_str())),
            _ => None,
        })
    }

    /// Derive `blob_path` from `raw_file_path` and `content_hash` if blob_path
    /// is still empty.
    ///
    /// Called in the post-pass of [`project`] after `content_hash` has been set
    /// from the entity key.  The aggregate_facts bulk path initialises entries
    /// with an empty content_hash (via Default) so the derivation inside
    /// `apply_assert_scalar` is skipped; this method completes it once the real
    /// hash is available.
    pub fn derive_blob_path_if_needed(&mut self) {
        if !self.blob_path.as_os_str().is_empty() {
            return; // already derived (file/stream paths)
        }
        let p = match &self.raw_file_path {
            Some(p) => p.clone(),
            None => return,
        };
        if let Some(bp) = blob_path_for(self.content_hash.as_str(), &p) {
            self.blob_path = bp;
        }
    }
}

/// The order copies of one sound are listed in: the newest first (an unknown date is the
/// oldest), ties to the lowest hash. It is the tie-break of the duplicate winner
/// (ADR-013, after the ItemId preference in `dedup::build_group`) and the order of
/// `KnownFiles`.
pub fn newest_first(
    a: (&Option<chrono::DateTime<chrono::Utc>>, &ContentHash),
    b: (&Option<chrono::DateTime<chrono::Utc>>, &ContentHash),
) -> std::cmp::Ordering {
    b.0.cmp(a.0).then_with(|| a.1.as_str().cmp(b.1.as_str()))
}

/// The live head of the chain of `Replaces` that retired `track`: the winner, or the
/// winner's winner when that one is unfinished too; `track` itself when it is not
/// retired. `None` when the chain leaves the index or loops.
pub fn live_head<'a>(
    tracks: &'a [IndexedTrackInfo],
    track: &'a IndexedTrackInfo,
) -> Option<&'a IndexedTrackInfo> {
    let mut seen = vec![hash_key(track.content_hash.as_str())];
    let mut current = track;
    while let Some(winner) = current.retired_by.as_deref() {
        let key = hash_key(winner);
        if seen.contains(&key) {
            return None;
        }
        current = tracks
            .iter()
            .find(|t| hash_key(t.content_hash.as_str()) == key)?;
        seen.push(key);
    }
    Some(current)
}

/// Apply a single `MusicValue` fact (with its source) to a mutable `IndexedTrackInfo`.
///
/// ## Assert
/// Adds `(value, source)` to `entry.provenance`, then updates the corresponding
/// scalar field via `apply_assert_scalar`.
///
/// ## Retract
/// Removes every `(v, s)` pair from `entry.provenance` where `v == value` and `s` is
/// the same source as `source` (`FactSource::same_source`: tool and origin kind, not
/// version or payload), then re-resolves all scalar fields from the surviving
/// provenance. A retract of a value that is not live, or that only another source
/// asserted, has no effect (#96, ADR-018).
///
/// ## Liveness
/// An entry whose provenance is empty after a retraction is reset to a pristine
/// `new_empty` entry, clearing history-dependent state (AddedAt, FilePath,
/// blob_path, timestamps). Liveness is then purely `!provenance.is_empty()`
/// (`IndexedTrackInfo::is_live`), independent of how the facts were folded, so
/// bulk and incremental projections agree.
pub fn apply_fact_to_track(
    entry: &mut IndexedTrackInfo,
    value: &MusicValue,
    timestamp: chrono::DateTime<chrono::Utc>,
    operation: Operation,
    source: &music_facts::FactSource,
) {
    match operation {
        Operation::Assert => {
            // Store provenance for value-and-source-identity retraction (ADR-018)
            // (skip timestamp-only fields)
            if is_provenance_tracked(value) {
                entry.provenance.push((value.clone(), source.clone()));
            }
            apply_assert_scalar(entry, value, timestamp);
            entry.note_editor_history(value, timestamp);
            entry.note_editor_step(value, source);
        }
        Operation::Retract => {
            // Remove every assertion with an equal value and the same source.
            if is_provenance_tracked(value)
                && !remove_cancelled(&mut entry.provenance, value, source, |(v, s)| (v, s))
            {
                // No matching assertion in provenance — retraction has no effect.
                // This handles the #96 case: Retract(Bpm=120) when only Bpm=128
                // is asserted finds no match and leaves the field untouched.
                return;
            }

            // Re-resolve scalar fields from what remains in provenance.
            apply_retract_scalar(entry, value);
            entry.note_editor_history(value, timestamp);

            // Nothing live remains: forget everything, including untracked state.
            if entry.provenance.is_empty() {
                *entry = IndexedTrackInfo::new_empty(entry.content_hash.as_str().to_owned());
            }
        }
    }
}

/// The one retract-matching rule (ADR-018): remove from `live` every entry whose value
/// equals `value` and whose source is the same source as `source`
/// (`FactSource::same_source`). Returns whether anything was removed. `of` reads the
/// value and source out of an entry, so the in-memory provenance and the ACID replay
/// (`dedup::live_facts`) share it. It is generic in the value, so the fold of a
/// service's facts ([`recordings`]) retracts by the very same rule.
pub fn remove_cancelled<T, V: PartialEq>(
    live: &mut Vec<T>,
    value: &V,
    source: &music_facts::FactSource,
    of: impl Fn(&T) -> (&V, &music_facts::FactSource),
) -> bool {
    let before = live.len();
    live.retain(|e| {
        let (v, s) = of(e);
        !retract_matches(v, s, value, source)
    });
    live.len() != before
}

/// Whether a retract of `value` from `source` cancels the assertion `(v, s)`: an equal
/// value from the same source (`FactSource::same_source`). The one predicate behind
/// `remove_cancelled`, `distinct_retractions` and `IndexedTrackInfo::is_live_from`.
pub fn retract_matches<V: PartialEq>(
    v: &V,
    s: &music_facts::FactSource,
    value: &V,
    source: &music_facts::FactSource,
) -> bool {
    v == value && s.same_source(source)
}

/// One (value, source) per retract to write: assertions with an equal value and the
/// same source collapse into the first, since a single retract cancels them all.
/// The retract line carries the first assertion's source (version and payload);
/// that is fine because matching ignores both (`FactSource::same_source`).
///
/// Generic in the value, like `remove_cancelled`: open values (ADR-053) retract by the
/// same rule.
pub fn distinct_retractions<V: PartialEq>(
    live: impl IntoIterator<Item = (V, music_facts::FactSource)>,
) -> Vec<(V, music_facts::FactSource)> {
    let mut out: Vec<(V, music_facts::FactSource)> = Vec::new();
    for (value, source) in live {
        if !out
            .iter()
            .any(|(v, s)| retract_matches(v, s, &value, &source))
        {
            out.push((value, source));
        }
    }
    out
}

/// One live assertion of an entity, as replayed from a fact log.
pub struct LiveFact<V = MusicValue> {
    pub value: V,
    pub source: music_facts::FactSource,
    /// The timestamp of the assertion.
    pub timestamp: chrono::DateTime<chrono::Utc>,
}

/// The assertions in `lines` that no later retraction has cancelled, in stream order,
/// of every kind: a value this build knows, or an unknown one (ADR-053), a service kind
/// or a newer library kind, kept as the `{t, v}` JSON it was read as. Malformed output
/// and lines that are no fact are ignored. The one "what is live" replay (the node's
/// retire and dedup paths, the stub's retract check).
///
/// A retraction cancels every earlier assertion with an equal value and the same source
/// (`FactSource::same_source`), through the same [`remove_cancelled`] the in-memory
/// projection uses. That holds for provenance-tracked values only: in memory the
/// retracts of TrackStarted, TrackStopped and AddedAt are ignored, and a retract of
/// FilePath matches by value only, whereas this replay cancels them all by value and
/// source. An unknown value matches by its JSON value (`{"n":1}` is `{"n":1}` whatever
/// the key order; `1` is not `1.0`: writers emit canonical JSON).
pub fn live_open_facts<S: AsRef<str>>(
    lines: impl IntoIterator<Item = S>,
) -> Vec<LiveFact<music_facts::OpenMusicValue>> {
    replay_live(lines, None)
}

/// [`live_open_facts`] of the lines of one `entity` among the lines of a whole log.
pub fn live_open_facts_of<S: AsRef<str>>(
    entity: &str,
    lines: impl IntoIterator<Item = S>,
) -> Vec<LiveFact<music_facts::OpenMusicValue>> {
    replay_live(lines, Some(entity))
}

/// The service facts of `namespace` that are live in `lines` (the lines of one entity):
/// the latest live value of each key, in the order the values were written. Liveness
/// only, as [`live_open_facts`] has it; the library never reads into a value (ADR-035).
/// Both forms of a service kind count: the `Service` wrapper (the layer logs' shape) and
/// a dotted tag (the owned log's). They are different values, so a retract of one never
/// cancels the other; only the recordings layer holds the wrapper form.
pub fn current_service_facts<S: AsRef<str>>(
    namespace: &str,
    lines: impl IntoIterator<Item = S>,
) -> library_ipc_protocol::ServiceFactList {
    current_service_facts_in(namespace, replay_live(lines, None))
}

/// [`current_service_facts`] of the lines of one `entity` among the lines of a whole log.
pub fn current_service_facts_of<S: AsRef<str>>(
    entity: &str,
    namespace: &str,
    lines: impl IntoIterator<Item = S>,
) -> library_ipc_protocol::ServiceFactList {
    current_service_facts_in(namespace, replay_live(lines, Some(entity)))
}

fn current_service_facts_in(
    namespace: &str,
    live_facts: Vec<LiveFact<music_facts::OpenMusicValue>>,
) -> library_ipc_protocol::ServiceFactList {
    fold_service_facts(
        namespace,
        live_facts.iter().filter_map(|live| match &live.value {
            Attr::Unknown(unknown) => Some(unknown),
            Attr::Known(_) => None,
        }),
    )
}

/// The service facts of `namespace` among the live unknown (open) values `unknowns`, in the
/// order written: the latest value of each key. The one fold behind
/// [`current_service_facts`], and what a store that keeps only live values (a fake library)
/// folds its service facts by, as [`fold_track`] does for track facts.
pub fn fold_service_facts<'a>(
    namespace: &str,
    unknowns: impl IntoIterator<Item = &'a UnknownAttribute>,
) -> library_ipc_protocol::ServiceFactList {
    let mut current = library_ipc_protocol::ServiceFactList::new();
    for unknown in unknowns {
        let UnknownKind::Service(key) = FactTag::of_unknown(unknown) else {
            continue;
        };
        if key.namespace() != namespace {
            continue;
        }
        let payload = if FactTag::is_service_wrapper(unknown) {
            unknown.v.get("v").cloned().unwrap_or_default()
        } else {
            unknown.v.clone()
        };
        let Ok(value) = music_facts::OpaqueValue::new(payload) else {
            continue;
        };
        current.retain(|(k, _)| *k != key);
        current.push((key, value));
    }
    current
}

fn replay_live<S: AsRef<str>>(
    lines: impl IntoIterator<Item = S>,
    entity: Option<&str>,
) -> Vec<LiveFact<music_facts::OpenMusicValue>> {
    let mut live: Vec<LiveFact<music_facts::OpenMusicValue>> = Vec::new();
    for line in lines {
        let (key, value, source, timestamp, operation) = match try_parse_fact_line(line.as_ref()) {
            FactLine::Known(f) => (
                f.entity().as_str().to_owned(),
                Attr::Known(f.value().clone()),
                f.source().clone(),
                *f.timestamp(),
                f.operation(),
            ),
            FactLine::Unknown(f) => {
                if matches!(FactTag::of_unknown(f.value()), UnknownKind::Malformed(_)) {
                    continue;
                }
                (
                    f.entity().as_str().to_owned(),
                    Attr::Unknown(f.value().clone()),
                    f.source().clone(),
                    *f.timestamp(),
                    f.operation(),
                )
            }
            FactLine::Unparseable(_) => continue,
        };
        if entity.is_some_and(|wanted| wanted != key) {
            continue;
        }
        match operation {
            Operation::Assert => live.push(LiveFact {
                value,
                source,
                timestamp,
            }),
            Operation::Retract => {
                remove_cancelled(&mut live, &value, &source, |l| (&l.value, &l.source));
            }
        }
    }
    live
}

/// Whether `value` is a play event: a start or a stop of playback. Play events are
/// history with identity, so a merge leaves the loser's in the log (ADR-017 §3.9).
/// The one place to extend when the play tags change.
pub fn is_play_event(value: &MusicValue) -> bool {
    matches!(
        value,
        MusicValue::TrackStarted(_) | MusicValue::TrackStopped(_)
    )
}

/// Returns true for `MusicValue` variants whose (value, source) pairs are tracked
/// in `IndexedTrackInfo::provenance` for correct retraction semantics.
///
/// Timestamp-only values (TrackStarted, TrackStopped) use a separate most-recent-wins
/// strategy and are intentionally excluded — retractions for those are not emitted
/// in production and the timestamp logic is handled elsewhere.
///
/// `AddedAt` is excluded too: it has no provenance, so a retract of it (a merge
/// writes one) changes nothing in the projection. Projection is latest-wins
/// (`apply_assert_scalar`). `FilePath` is untracked as well, but a retract of the
/// current value clears it (`apply_retract_scalar`).
///
/// `UserGridStep` is an event too (ADR-059 §6): never retracted by an edit; a merge retires
/// it with the loser's other facts. It only marks the history.
pub fn is_provenance_tracked(value: &MusicValue) -> bool {
    !(is_play_event(value)
        || matches!(
            value,
            MusicValue::FilePath(_) | MusicValue::AddedAt(_) | MusicValue::UserGridStep(_)
        ))
}

/// Whether `v` is one of the facts folded into [`library_ipc_protocol::AudioProperties`].
/// The variant list lives here and in [`take_audio_property`] only.
fn is_audio_property(v: &MusicValue) -> bool {
    matches!(
        v,
        MusicValue::DurationMs(_)
            | MusicValue::Bitrate(_)
            | MusicValue::SampleRate(_)
            | MusicValue::FileSizeBytes(_)
            | MusicValue::BitDepth(_)
            | MusicValue::Channels(_)
    )
}

/// Take `v` into `audio` when it is one of its properties (latest assertion wins).
/// Returns whether it was.
fn take_audio_property(audio: &mut library_ipc_protocol::AudioProperties, v: &MusicValue) -> bool {
    match v {
        MusicValue::DurationMs(d) => audio.duration_ms = Some(*d),
        MusicValue::Bitrate(b) => audio.bitrate = Some(*b),
        MusicValue::SampleRate(s) => audio.sample_rate = Some(*s),
        MusicValue::FileSizeBytes(s) => audio.file_size = Some(*s),
        MusicValue::BitDepth(b) => audio.bit_depth = Some(*b),
        MusicValue::Channels(c) => audio.channels = Some(*c),
        _ => return false,
    }
    true
}

/// Rebuild every audio property from the assertions still live, the last of each
/// winning. What a retract needs.
fn recompute_audio(
    audio: &mut library_ipc_protocol::AudioProperties,
    provenance: &[(MusicValue, music_facts::FactSource)],
) {
    *audio = library_ipc_protocol::AudioProperties::default();
    for (value, _) in provenance {
        take_audio_property(audio, value);
    }
}

/// Apply an Assert fact to the scalar fields of `IndexedTrackInfo`.
fn apply_assert_scalar(
    entry: &mut IndexedTrackInfo,
    value: &MusicValue,
    timestamp: chrono::DateTime<chrono::Utc>,
) {
    match value {
        MusicValue::Title(v) => entry.title = Some(v.as_str().to_string()),
        MusicValue::Artist(v) => entry.artist = Some(v.as_str().to_string()),
        MusicValue::Album(v) => entry.album = Some(v.as_str().to_string()),
        MusicValue::Label(v) => entry.label = Some(v.clone()),
        MusicValue::MainGenre(v) => entry.genre = Some(v.clone()),
        MusicValue::StyleDescriptor(v) => push_unique(&mut entry.styles, v.clone()),
        MusicValue::DurationSeconds(v) => entry.duration_seconds = Some(v.value()),
        v if is_audio_property(v) => {
            take_audio_property(&mut entry.audio, v);
        }
        MusicValue::Bpm(v) => entry.bpm = Some(v.as_f32()),
        MusicValue::Key(v) => entry.key = Some(*v),
        MusicValue::Year(v) => entry.year = Some(v.value()),
        MusicValue::RecordingYear(v) => entry.recording_year = Some(v.value()),
        MusicValue::Comment(v) => entry.comment = Some(v.clone()),
        MusicValue::AlbumArtist(v) => entry.album_artist = Some(v.as_str().to_string()),
        MusicValue::Isrc(v) => entry.isrc = Some(v.to_string()),
        MusicValue::FullGenre(v) => entry.full_genre = Some(v.clone()),
        MusicValue::TrackNumber(v) => entry.track_number = Some(v.value()),
        MusicValue::DiscNumber(v) => entry.disc_number = Some(v.value()),
        MusicValue::Source(v) => entry.source = Some(v.clone()),
        MusicValue::TrackStarted(_) => {
            update_if_more_recent(&mut entry.last_started, timestamp);
        }
        MusicValue::TrackStopped(_) => {
            update_if_more_recent(&mut entry.last_stopped, timestamp);
        }
        MusicValue::FilePath(p) => {
            // Always stash the raw file path for deferred derivation.
            // When content_hash is already populated (file/stream paths) we can
            // derive blob_path immediately.  When it is empty (aggregate_facts
            // bulk path) the helper returns None and the post-pass in `project`
            // calls derive_blob_path_if_needed after content_hash is set.
            entry.raw_file_path = Some(p.clone());
            if let Some(bp) = blob_path_for(entry.content_hash.as_str(), p) {
                entry.blob_path = bp;
            }
        }
        MusicValue::Format(_) => {}
        MusicValue::CoverArtPath(p) => {
            entry.cover_art_path = Some(PathBuf::from(p));
        }
        MusicValue::CoverArt(h) => entry.cover = Some(h.clone()),
        // Latest AddedAt value wins (order-independent, so every projection path agrees).
        MusicValue::AddedAt(dt) => update_if_more_recent(&mut entry.added_at, *dt),
        MusicValue::ItemId(v) => entry.item_id = Some(v.clone()),
        MusicValue::Replaces(_) => {
            // Replaces is stored in provenance only; no scalar field needed.
            // The new track carries this fact; the old track's facts are retracted separately.
        }
        MusicValue::Deleted { timestamp } => {
            entry.deleted_at = Some(*timestamp);
        }
        MusicValue::Purged { timestamp } => {
            entry.purged_at = Some(*timestamp);
        }
        MusicValue::Role(v) => entry.role = Some(*v),
        MusicValue::Energy(v) => entry.energy = Some(*v),
        MusicValue::BeatGrid(grid) => {
            entry.beat_grid = Some(*grid);
        }
        MusicValue::Sections(sections) => entry.sections = Some(sections.clone()),
        MusicValue::MemoryCue { .. } => {
            if let Some(cue) = IndexedCue::of(value) {
                push_unique(&mut entry.memory_cues, cue);
            }
        }
        _ => {}
    }
}

/// `styles` and `memory_cues` behave as sets: the same value asserted by two sources
/// (or twice) is held once, in first-assertion order.
fn push_unique<T: PartialEq>(held: &mut Vec<T>, item: T) {
    if !held.contains(&item) {
        held.push(item);
    }
}

/// The distinct items, first occurrence kept: what a retract rebuilds a set from.
fn unique<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out = Vec::new();
    for item in items {
        push_unique(&mut out, item);
    }
    out
}

/// The field value held by the last (most recent) surviving assertion that `pick`
/// accepts: `pick` selects the variant and extracts the field in one step.
fn last_surviving_map<T>(
    provenance: &[(MusicValue, music_facts::FactSource)],
    pick: impl Fn(&MusicValue) -> Option<T>,
) -> Option<T> {
    provenance.iter().rev().find_map(|(v, _)| pick(v))
}

/// Re-resolve a single scalar field after removing a provenance entry.
///
/// For fields that map to a scalar `Option<T>`, we scan the remaining provenance
/// for the last (most recent) assertion of the same variant and re-set the scalar.
/// For multi-valued fields (`StyleDescriptor`) we rebuild the Vec from scratch.
///
/// Fields not tracked in provenance are left unchanged, except `FilePath`, which a
/// retract of the current value clears: `TrackStarted`/`TrackStopped` are history and
/// `AddedAt` is latest-wins.
fn apply_retract_scalar(entry: &mut IndexedTrackInfo, retracted: &MusicValue) {
    // One closure both selects the variant and extracts the field from the last
    // surviving assertion of it.
    match retracted {
        MusicValue::Title(_) => {
            entry.title = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Title(t) => Some(t.as_str().to_string()),
                _ => None,
            });
        }
        MusicValue::Artist(_) => {
            entry.artist = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Artist(a) => Some(a.as_str().to_string()),
                _ => None,
            });
        }
        MusicValue::Album(_) => {
            entry.album = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Album(a) => Some(a.as_str().to_string()),
                _ => None,
            });
        }
        MusicValue::Label(_) => {
            entry.label = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Label(l) => Some(l.clone()),
                _ => None,
            });
        }
        MusicValue::MainGenre(_) => {
            entry.genre = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::MainGenre(g) => Some(g.clone()),
                _ => None,
            });
        }
        MusicValue::StyleDescriptor(_) => {
            // Rebuild the styles set from surviving provenance
            entry.styles = unique(entry.provenance.iter().filter_map(|(v, _)| {
                if let MusicValue::StyleDescriptor(s) = v {
                    Some(s.clone())
                } else {
                    None
                }
            }));
        }
        MusicValue::DurationSeconds(_) => {
            entry.duration_seconds = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::DurationSeconds(d) => Some(d.value()),
                _ => None,
            });
        }
        v if is_audio_property(v) => recompute_audio(&mut entry.audio, &entry.provenance),
        MusicValue::Bpm(_) => {
            entry.bpm = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Bpm(b) => Some(b.as_f32()),
                _ => None,
            });
        }
        MusicValue::Key(_) => {
            entry.key = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Key(k) => Some(*k),
                _ => None,
            });
        }
        MusicValue::Year(_) => {
            entry.year = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Year(y) => Some(y.value()),
                _ => None,
            });
        }
        MusicValue::RecordingYear(_) => {
            entry.recording_year = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::RecordingYear(y) => Some(y.value()),
                _ => None,
            });
        }
        MusicValue::Comment(_) => {
            entry.comment = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Comment(c) => Some(c.clone()),
                _ => None,
            });
        }
        MusicValue::AlbumArtist(_) => {
            entry.album_artist = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::AlbumArtist(a) => Some(a.as_str().to_string()),
                _ => None,
            });
        }
        MusicValue::Isrc(_) => {
            entry.isrc = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Isrc(i) => Some(i.to_string()),
                _ => None,
            });
        }
        MusicValue::FullGenre(_) => {
            entry.full_genre = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::FullGenre(g) => Some(g.clone()),
                _ => None,
            });
        }
        MusicValue::TrackNumber(_) => {
            entry.track_number = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::TrackNumber(n) => Some(n.value()),
                _ => None,
            });
        }
        MusicValue::DiscNumber(_) => {
            entry.disc_number = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::DiscNumber(n) => Some(n.value()),
                _ => None,
            });
        }
        MusicValue::Source(_) => {
            entry.source = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Source(s) => Some(s.clone()),
                _ => None,
            });
        }
        MusicValue::CoverArtPath(_) => {
            entry.cover_art_path = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::CoverArtPath(p) => Some(PathBuf::from(p)),
                _ => None,
            });
        }
        MusicValue::CoverArt(_) => {
            entry.cover = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::CoverArt(h) => Some(h.clone()),
                _ => None,
            });
        }
        MusicValue::Format(_) => {}
        MusicValue::ItemId(_) => {
            entry.item_id = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::ItemId(id) => Some(id.clone()),
                _ => None,
            });
        }
        MusicValue::Replaces(_) => {
            // No scalar field for Replaces; provenance removal is sufficient.
        }
        MusicValue::Deleted { .. } => {
            entry.deleted_at = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Deleted { timestamp } => Some(*timestamp),
                _ => None,
            });
        }
        MusicValue::Purged { .. } => {
            entry.purged_at = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Purged { timestamp } => Some(*timestamp),
                _ => None,
            });
        }
        MusicValue::Role(_) => {
            entry.role = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Role(r) => Some(*r),
                _ => None,
            });
        }
        MusicValue::Energy(_) => {
            entry.energy = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Energy(e) => Some(*e),
                _ => None,
            });
        }
        MusicValue::BeatGrid(_) => {
            entry.beat_grid = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::BeatGrid(grid) => Some(*grid),
                _ => None,
            });
        }
        MusicValue::Sections(_) => {
            entry.sections = last_surviving_map(&entry.provenance, |v| match v {
                MusicValue::Sections(sections) => Some(sections.clone()),
                _ => None,
            });
        }
        MusicValue::MemoryCue { .. } => {
            // Rebuild the full memory_cues Vec from surviving provenance,
            // mirroring the StyleDescriptor retraction pattern.
            entry.memory_cues = unique(
                entry
                    .provenance
                    .iter()
                    .filter_map(|(v, _)| IndexedCue::of(v)),
            );
        }
        // A retract of the current path clears it (a merge retracts the loser's), so a
        // track that outlives its retract holds no file. A retract of another path
        // changes nothing. The retract's source is ignored: FilePath has no provenance
        // to match it against, an exception to the source rule of ADR-018.
        MusicValue::FilePath(p) if entry.raw_file_path.as_ref() == Some(p) => {
            entry.raw_file_path = None;
            entry.blob_path = PathBuf::new();
        }
        // AddedAt stays latest-wins: a retract leaves it (it has no provenance to fall
        // back to), and the entry resets when nothing else is live. Play events are
        // history, not state: their retracts are ignored.
        _ => {}
    }
}

/// Implement `FactAggregator` so `stainless_facts::aggregate_facts` can drive
/// the bulk fold ([`project`]).
impl stainless_facts::FactAggregator<ContentHash, MusicValue, music_facts::FactSource>
    for IndexedTrackInfo
{
    /// The fold sees the whole fact, so the bulk fold stamps what it folds as the incremental
    /// one does (`apply_fact`): the editor history reads one batch, one stamp, as one state
    /// (ADR-059 §6), so a reload and a live node agree on it. `assert` and `retract` below are
    /// the trait's required methods and say the same without a stamp.
    fn apply(&mut self, fact: &MusicFact) {
        // Play events are the lineage log's alone in the bulk fold (see `assert`).
        if is_play_event(fact.value()) {
            return;
        }
        apply_fact_to_track(
            self,
            fact.value(),
            *fact.timestamp(),
            fact.operation(),
            fact.source(),
        );
    }

    fn assert(&mut self, value: &MusicValue, source: &music_facts::FactSource) {
        // TrackStarted/TrackStopped carry their real timestamp on the Fact struct,
        // but the FactAggregator trait only receives the value and source — the
        // timestamp is not available here. We must not populate last_started /
        // last_stopped with a bootstrap wall-clock placeholder, because
        // `LineageLog` is the sole authoritative path for those fields in
        // the bulk fold. Skip them here entirely.
        if is_play_event(value) {
            return;
        }
        apply_fact_to_track(
            self,
            value,
            chrono::Utc::now(), // timestamp unused for all non-timestamp fields
            Operation::Assert,
            source,
        );
    }

    fn retract(&mut self, value: &MusicValue, source: &music_facts::FactSource) {
        // TrackStarted/TrackStopped retractions are not emitted in production;
        // and `LineageLog` handles these fields authoritatively.
        // Skip to keep parity with assert.
        if is_play_event(value) {
            return;
        }
        apply_fact_to_track(self, value, chrono::Utc::now(), Operation::Retract, source);
    }
}

/// Set `slot` to `ts` unless it already holds a more recent timestamp.
pub fn update_if_more_recent(
    slot: &mut Option<chrono::DateTime<chrono::Utc>>,
    ts: chrono::DateTime<chrono::Utc>,
) {
    if slot.is_none_or(|existing| ts > existing) {
        *slot = Some(ts);
    }
}

/// Normalised form of a content hash for comparisons: no `sha256:` prefix, lowercase.
pub fn hash_key(h: &str) -> String {
    h.strip_prefix("sha256:").unwrap_or(h).to_lowercase()
}

/// One line of a fact stream (ADR-053): a fact this build knows, a fact whose attribute
/// it does not, or a line that is not a fact at all.
#[derive(Debug)]
pub enum FactLine {
    /// A [`MusicValue`] this build knows; a legacy form is already rewritten.
    Known(MusicFact),
    /// A well-formed fact whose attribute this build cannot decode.
    /// [`FactTag::of_unknown`] on its value says who owns it.
    Unknown(UnknownFact),
    /// Not a fact: not JSON, not a five-part line, or an attribute without a tag.
    Unparseable(serde_json::Error),
}

/// A fact whose attribute this build cannot decode, kept as its `{t, v}` JSON.
pub type UnknownFact = Fact<ContentHash, UnknownAttribute, music_facts::FactSource>;

/// One line of a fact stream. A line this build cannot read as a fact is a fact it
/// does not see; callers count it ([`SkippedLines`]) and decide how loudly to say so.
pub fn try_parse_fact_line(line: &str) -> FactLine {
    match serde_json::from_str::<OpenMusicFact>(line) {
        Ok(fact) => {
            let (entity, attribute, at, source, operation) = fact.into_parts();
            match attribute {
                Attr::Known(value) => {
                    FactLine::Known(Fact::new(entity, value, at, source, operation))
                }
                Attr::Unknown(unknown) => {
                    FactLine::Unknown(Fact::new(entity, unknown, at, source, operation))
                }
            }
        }
        Err(e) => FactLine::Unparseable(e),
    }
}

/// One line of a fact stream, or `None` for a line that is not a fact this build knows.
pub fn parse_fact_line(line: &str) -> Option<MusicFact> {
    match try_parse_fact_line(line) {
        FactLine::Known(fact) => Some(fact),
        FactLine::Unknown(_) | FactLine::Unparseable(_) => None,
    }
}

/// How many lines of a fact log a fold did not read, and why (ADR-053 §4).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SkippedLines {
    /// Corrupt: not a fact at all, or a malformed service key (ADR-053 §3).
    pub unparseable: usize,
    /// Library vocabulary from a newer build; the reader should upgrade.
    pub newer_kinds: usize,
    /// Service-owned kinds, which are normal and not worth a note.
    pub service_kinds: usize,
}

impl SkippedLines {
    /// Count `line` if a fold would not read it.
    pub fn note(&mut self, line: &FactLine) {
        match line {
            FactLine::Known(_) => {}
            FactLine::Unparseable(_) => self.unparseable += 1,
            FactLine::Unknown(fact) => match FactTag::of_unknown(fact.value()) {
                UnknownKind::Service(_) => self.service_kinds += 1,
                UnknownKind::NewerLibrary(_) => self.newer_kinds += 1,
                UnknownKind::Malformed(_) => self.unparseable += 1,
            },
        }
    }
}

impl std::ops::AddAssign for SkippedLines {
    fn add_assign(&mut self, other: Self) {
        self.unparseable += other.unparseable;
        self.newer_kinds += other.newer_kinds;
        self.service_kinds += other.service_kinds;
    }
}

/// Every fact among `lines` this build knows, and why the others were skipped. The one
/// parse of a fact log: the bulk fold, the node and the clients all use it.
pub fn parse_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> (Vec<MusicFact>, SkippedLines) {
    let mut skipped = SkippedLines::default();
    let facts = lines
        .into_iter()
        .filter_map(|line| {
            let line = try_parse_fact_line(line);
            skipped.note(&line);
            match line {
                FactLine::Known(fact) => Some(fact),
                FactLine::Unknown(_) | FactLine::Unparseable(_) => None,
            }
        })
        .collect();
    (facts, skipped)
}

/// The result of the bulk fold over a fact log.
pub struct Projection {
    /// Live tracks only (see [`IndexedTrackInfo::is_live`]).
    pub tracks: Vec<IndexedTrackInfo>,
    /// fact_type -> set of values currently asserted (provenance-tracked values only).
    pub fact_index: HashMap<FactType, HashSet<String>>,
    /// Content hashes of tracks that already have a Format fact
    pub has_format: HashSet<String>,
    /// Lines that were not facts and were skipped ([`project_lines`]); 0 for [`project`].
    pub unparseable_lines: usize,
    /// Lines of library kinds a newer build wrote, skipped ([`project_lines`]); 0 for
    /// [`project`]. The reader should upgrade.
    pub newer_kinds: usize,
    /// Lines of service-owned kinds, skipped ([`project_lines`]); 0 for [`project`].
    pub service_kinds: usize,
    /// Every play event of the log, and the covers of the lineage. Tracks carry no play
    /// times and no inherited cover (the bulk fold leaves them unset); read them from
    /// here.
    pub lineage: LineageLog,
}

/// Bulk-fold facts into a [`Projection`].
///
/// Single fold via `aggregate_facts`, then non-live entities are dropped (exactly
/// as the incremental projection's sweep drops them, so a hard-retracted hash stops
/// resolving, ADR-004), then `content_hash` is fixed up from the entity key, the
/// blob path derived and the side-effect indexes built.
///
/// `last_started` / `last_stopped` are left unset; the play events are in
/// [`Projection::lineage`], and [`LineageLog::apply_to`] fills those in.
pub fn project(facts: Vec<MusicFact>) -> Projection {
    let lineage = LineageLog::from_facts(&facts);
    let marks = retirement_marks(&facts);
    let mut aggregated: HashMap<ContentHash, IndexedTrackInfo> = aggregate_facts(facts);

    aggregated.retain(|_, entry| entry.is_live());
    if !marks.is_empty() {
        for (entity, entry) in aggregated.iter_mut() {
            entry.retired_by = marks.get(&hash_key(entity.as_str())).cloned();
        }
    }

    let mut fact_index: HashMap<FactType, HashSet<String>> = HashMap::new();
    let mut has_format: HashSet<String> = HashSet::new();

    for (entity, entry) in &mut aggregated {
        entry.content_hash = entity.clone();

        // Re-derive blob_path now that content_hash is set.  During aggregation
        // the content_hash was empty (Default), so the FilePath arm in
        // apply_assert_scalar could not compute the path.
        entry.derive_blob_path_if_needed();

        for (value, _source) in &entry.provenance {
            fact_index
                .entry(FactType::new(value.display_name()))
                .or_default()
                .insert(value.to_string());
        }

        if entry
            .provenance
            .iter()
            .any(|(v, _)| matches!(v, MusicValue::Format(_)))
        {
            has_format.insert(entity.as_str().to_owned());
        }
    }

    Projection {
        tracks: aggregated.into_values().collect(),
        fact_index,
        has_format,
        unparseable_lines: 0,
        newer_kinds: 0,
        service_kinds: 0,
        lineage,
    }
}

/// Like [`project`], over raw JSONL fact lines. Lines this build does not read are
/// skipped and counted by why: [`Projection::unparseable_lines`] (corrupt),
/// [`Projection::newer_kinds`] and [`Projection::service_kinds`] (ADR-053).
pub fn project_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Projection {
    let (facts, skipped) = parse_lines(lines);
    Projection {
        unparseable_lines: skipped.unparseable,
        newer_kinds: skipped.newer_kinds,
        service_kinds: skipped.service_kinds,
        ..project(facts)
    }
}

/// Apply one fact incrementally to a projection held as its parts (the service holds
/// each under its own lock). `positions` maps an entity key to its index in `tracks`
/// and must be consistent with it.
///
/// A Retract never creates an entry: retracting an unknown (or already dropped)
/// entity is a no-op, otherwise replaying the retract lines of a removed entity
/// would resurrect it as an empty ghost (ADR-004). Entries are never removed here, so
/// positions stay valid; run [`retain_live`] once after all facts of a catch-up.
///
/// `fact_index` mirrors provenance (like the bulk fold): untracked values (FilePath,
/// AddedAt, play events) are never indexed.
pub fn apply_fact(
    tracks: &mut Vec<IndexedTrackInfo>,
    positions: &mut HashMap<String, usize>,
    fact_index: &mut HashMap<FactType, HashSet<String>>,
    fact: &MusicFact,
) {
    let entity = fact.entity().as_str();
    let is_retract = fact.operation() == Operation::Retract;

    let pos = if let Some(&pos) = positions.get(entity) {
        pos
    } else if is_retract {
        return;
    } else {
        let pos = tracks.len();
        tracks.push(IndexedTrackInfo::new_empty(entity.to_owned()));
        positions.insert(entity.to_owned(), pos);
        pos
    };

    let fact_type = FactType::new(fact.value().display_name());
    let value_str = fact.value().to_string();

    // Apply to track fields first (updates provenance)
    apply_fact_to_track(
        &mut tracks[pos],
        fact.value(),
        *fact.timestamp(),
        fact.operation(),
        fact.source(),
    );
    note_retirement(tracks, positions, pos, fact);

    if !is_provenance_tracked(fact.value()) {
        return;
    }
    match fact.operation() {
        Operation::Assert => {
            fact_index.entry(fact_type).or_default().insert(value_str);
        }
        Operation::Retract => {
            // Remove from fact_index only when no entity still asserts this
            // value (the current entry has already been updated above).
            let still_asserted = tracks
                .iter()
                .any(|t| t.provenance.iter().any(|(v, _)| v.to_string() == value_str));
            if !still_asserted {
                if let Some(set) = fact_index.get_mut(&fact_type) {
                    set.remove(&value_str);
                    if set.is_empty() {
                        fact_index.remove(&fact_type);
                    }
                }
            }
        }
    }
}

/// The retirement rule, incremental half (see [`retirement_marks`] for the bulk half):
/// a `Replaces(L)` asserted on the entry at `pos` retires `L` if `L` is live right now;
/// retracting it (so the entry no longer holds any `Replaces(L)`) lifts that. The entry
/// emptying clears the mark by itself, because the liveness reset rebuilds the entry.
///
/// A release hands the mark to another track that still holds a `Replaces` of the same
/// loser (the smallest entity key, so the bulk pass agrees) and clears it only when
/// there is none.
fn note_retirement(
    tracks: &mut [IndexedTrackInfo],
    positions: &HashMap<String, usize>,
    pos: usize,
    fact: &MusicFact,
) {
    let MusicValue::Replaces(replaced) = fact.value() else {
        return;
    };
    // Entity keys are written as `sha256:<hex>`; the value is read by its hash key.
    let key = hash_key(replaced.as_str());
    let Some(&lp) = positions
        .get(replaced.as_str())
        .or_else(|| positions.get(&format!("sha256:{key}")))
        .or_else(|| positions.get(&key))
    else {
        return;
    };
    if lp == pos {
        return;
    }
    let winner = fact.entity().as_str();
    match fact.operation() {
        Operation::Assert => {
            if tracks[lp].is_live() {
                tracks[lp].retired_by = Some(winner.to_owned());
            }
        }
        Operation::Retract => {
            if tracks[lp].retired_by.as_deref() != Some(winner) {
                return;
            }
            let other_holder = tracks
                .iter()
                .enumerate()
                .filter(|(i, t)| *i != lp && t.replaced_keys().any(|k| k == key))
                .map(|(_, t)| t.content_hash.as_str())
                .min()
                .map(str::to_owned);
            tracks[lp].retired_by = other_holder;
        }
    }
}

/// The retirement rule, bulk half: `loser hash key -> winner entity` for every entity
/// that a `Replaces` retired while live and that has not emptied or been released
/// since, read in stream order. `aggregate_facts` folds each entity alone, so the
/// cross-entity question "was the loser live when the `Replaces` came?" needs this
/// sequential pass (like [`LineageLog`]). It shadows the tracked provenance of the
/// entities a `Replaces` names or comes from, and nothing else. Everything is keyed by
/// [`hash_key`], like the incremental half.
fn retirement_marks(facts: &[MusicFact]) -> HashMap<String, String> {
    let mut involved: HashSet<String> = HashSet::new();
    for f in facts {
        if let MusicValue::Replaces(replaced) = f.value() {
            involved.insert(hash_key(f.entity().as_str()));
            involved.insert(hash_key(replaced.as_str()));
        }
    }
    let mut marks: HashMap<String, String> = HashMap::new();
    if involved.is_empty() {
        return marks;
    }

    type Live = Vec<(MusicValue, music_facts::FactSource)>;
    let holds = |live: &Live, key: &str| {
        live.iter()
            .any(|(v, _)| matches!(v, MusicValue::Replaces(h) if hash_key(h.as_str()) == key))
    };
    // hash key -> (entity key, tracked provenance)
    let mut shadow: HashMap<String, (&str, Live)> = HashMap::new();
    for f in facts {
        let entity = f.entity().as_str();
        let entity_key = hash_key(entity);
        if involved.contains(&entity_key) && is_provenance_tracked(f.value()) {
            let (_, live) = shadow
                .entry(entity_key.clone())
                .or_insert((entity, Vec::new()));
            match f.operation() {
                Operation::Assert => live.push((f.value().clone(), f.source().clone())),
                Operation::Retract => {
                    let removed = remove_cancelled(live, f.value(), f.source(), |(v, s)| (v, s));
                    if removed && live.is_empty() {
                        marks.remove(&entity_key);
                    }
                }
            }
        }
        let MusicValue::Replaces(replaced) = f.value() else {
            continue;
        };
        let loser = hash_key(replaced.as_str());
        if loser == entity_key {
            continue;
        }
        match f.operation() {
            Operation::Assert => {
                if shadow.get(&loser).is_some_and(|(_, live)| !live.is_empty()) {
                    marks.insert(loser, entity.to_owned());
                }
            }
            Operation::Retract => {
                if marks.get(&loser).is_none_or(|w| w != entity) {
                    continue;
                }
                let other_holder = shadow
                    .iter()
                    .filter(|(k, (_, live))| **k != loser && holds(live, &loser))
                    .map(|(_, (e, _))| *e)
                    .min();
                match other_holder {
                    Some(holder) => marks.insert(loser, holder.to_owned()),
                    None => marks.remove(&loser),
                };
            }
        }
    }
    marks
}

/// Drop every non-live entry (no tracked provenance): fully retracted entities and
/// orphan play events for unknown or retired hashes. Mirrors the bulk fold's
/// `retain(is_live)`.
///
/// Run once after *all* pages of a catch-up, never per line or per page, so an ingest
/// batch split across a page boundary is not dropped half-way.
pub fn retain_live(tracks: &mut Vec<IndexedTrackInfo>) {
    tracks.retain(IndexedTrackInfo::is_live);
}

/// One play event, as the fact log recorded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayEvent {
    Started {
        at: chrono::DateTime<chrono::Utc>,
        reason: StartReason,
    },
    Stopped {
        at: chrono::DateTime<chrono::Utc>,
        reason: StopReason,
    },
}

impl PlayEvent {
    /// The order events are read in: by time, and at one instant a start before a
    /// stop, so a stop and the start it closes never swap.
    fn order(&self) -> (chrono::DateTime<chrono::Utc>, u8) {
        match self {
            PlayEvent::Started { at, .. } => (*at, 0),
            PlayEvent::Stopped { at, .. } => (*at, 1),
        }
    }
}

/// A stop of playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub at: chrono::DateTime<chrono::Utc>,
    pub reason: StopReason,
}

/// One play of a track: a start and the stop that closed it, or a stop that no start
/// preceded (the legacy `Played`/`Skipped` facts are stop-only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    /// `stop` is `None` while the play is open, and for a play another start cut off.
    Started {
        at: chrono::DateTime<chrono::Utc>,
        reason: StartReason,
        stop: Option<Stop>,
    },
    StopOnly(Stop),
}

impl Play {
    /// When the play happened: its start, or for a stop-only play its stop.
    pub fn at(&self) -> chrono::DateTime<chrono::Utc> {
        match self {
            Play::Started { at, .. } => *at,
            Play::StopOnly(stop) => stop.at,
        }
    }
}

/// The plays of one track, oldest first. Pairing rule: a start opens a play and the
/// next stop closes it; a start while a play is open leaves the open one without a
/// stop; a stop with nothing open is a stop-only play.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayHistory {
    pub plays: Vec<Play>,
}

impl PlayHistory {
    /// Pair `events`, which must already be in [`PlayEvent::order`].
    fn from_events(events: impl IntoIterator<Item = PlayEvent>) -> Self {
        let mut plays = Vec::new();
        // The start of the play that is open, if any.
        let mut open: Option<(chrono::DateTime<chrono::Utc>, StartReason)> = None;
        for event in events {
            match event {
                PlayEvent::Started { at, reason } => {
                    if let Some((at, reason)) = open.replace((at, reason)) {
                        plays.push(Play::Started {
                            at,
                            reason,
                            stop: None,
                        });
                    }
                }
                PlayEvent::Stopped { at, reason } => {
                    let stop = Stop { at, reason };
                    plays.push(match open.take() {
                        Some((at, reason)) => Play::Started {
                            at,
                            reason,
                            stop: Some(stop),
                        },
                        None => Play::StopOnly(stop),
                    });
                }
            }
        }
        if let Some((at, reason)) = open {
            plays.push(Play::Started {
                at,
                reason,
                stop: None,
            });
        }
        Self { plays }
    }

    /// How many times the track was played.
    pub fn count(&self) -> usize {
        self.plays.len()
    }

    /// When the latest play happened ([`Play::at`]).
    pub fn last_played(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.plays.last().map(Play::at)
    }

    /// The latest start.
    pub fn last_started(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.plays
            .iter()
            .filter_map(|play| match play {
                Play::Started { at, .. } => Some(*at),
                Play::StopOnly(_) => None,
            })
            .max()
    }

    /// The latest stop.
    pub fn last_stopped(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.plays
            .iter()
            .filter_map(|play| match play {
                Play::Started { stop, .. } => stop.map(|s| s.at),
                Play::StopOnly(stop) => Some(stop.at),
            })
            .max()
    }
}

/// The play events seen in a fact log, per normalised entity key ([`hash_key`]).
///
/// Only assertions are plays. Retracts of plays (the legacy merge retracts, ADR-017
/// §6.7) are not plays and cancel nothing. Every event seen is remembered, whether or
/// not its entity is still live, so a merge or replace keeps its predecessors' history
/// (ADR-013, ADR-017): a track is credited with the plays of every hash it
/// transitively replaces, with their original timestamps. Events keyed by the short
/// hashes playback wrote (#86) resolve to the full hash. Playback wrote them until
/// ADR-026 (the CLI sent prefixes and playback recorded them verbatim), so the log
/// holds them from before that change, not only from some older playback. The lineage is
/// re-resolved on every read, so a `Replaces` asserted after the events were recorded
/// takes effect too.
///
/// This is the one fold of plays: [`apply_to`](Self::apply_to) (last started/stopped)
/// and [`history`](Self::history) (every play) read the same resolved events.
///
/// The log also remembers the cover art of each key, in stream order, because a cover
/// follows the lineage like the plays do (ADR-013, amendment 2026-11-17): the merge
/// retracts the loser's `CoverArtPath`, so the folded track no longer holds it. What
/// the log keeps is the cover each hash had live when it was replaced
/// ([`CoverEvent`]); a replacing track without a cover of its own inherits the one of
/// the lineage member retired last ([`apply_to`](Self::apply_to)). Order matters for
/// covers, so a log is appended to in stream order and [`merge`](Self::merge) appends
/// what was recorded later.
#[derive(Clone, Debug, Default)]
pub struct LineageLog {
    plays: HashMap<String, Vec<PlayEvent>>,
    covers: HashMap<String, Vec<CoverEvent>>,
}

/// What the lineage fold needs of a key's cover art, in stream order. `Retired` is
/// recorded under the replaced hash when a `Replaces` of it is asserted: both merge
/// paths write that before they retract the loser's facts, so a cover retracted
/// before it was the user's intent and the merge's own retracts come after it. The
/// values are `MusicValue::CoverArtPath`s and `MusicValue::CoverArt`s (both kinds of
/// cover, folded together), so the ADR-018 retract rule applies to them as it does to a
/// track's provenance.
#[derive(Clone, Debug)]
enum CoverEvent {
    Asserted {
        value: MusicValue,
        source: music_facts::FactSource,
    },
    Retracted {
        value: MusicValue,
        source: music_facts::FactSource,
    },
    Retired {
        at: chrono::DateTime<chrono::Utc>,
    },
}

/// The covers a key had live when it was last replaced: its legacy path and its image
/// hash, either of which may be absent (never both).
#[derive(Clone, Copy, Debug)]
struct RetiredCover<'a> {
    at: chrono::DateTime<chrono::Utc>,
    path: Option<&'a str>,
    hash: Option<&'a CoverHash>,
}

/// What a track inherits along its lineage: the covers of the ONE member replaced last.
#[derive(Clone, Debug, Default)]
struct InheritedCover {
    path: Option<PathBuf>,
    hash: Option<CoverHash>,
}

impl CoverEvent {
    /// When the key was last replaced and the covers it had live then, or `None` if it
    /// was never replaced or had no cover.
    ///
    /// The key is *open* until a `Retired` closes it, and the covers live at that moment
    /// are the snapshot (the last surviving assertion of each kind, which is what the
    /// entity fold shows too). While it is closed the merge's own retracts and the
    /// `Replaces` forward-inherited by later winners change nothing. A cover assertion
    /// of either kind after it reopens the key, as a re-ingested track starts clean:
    /// what was live, of both kinds, is dropped, the retracts count again, and the next
    /// `Retired` takes a fresh snapshot.
    fn cover_when_retired(events: &[CoverEvent]) -> Option<RetiredCover<'_>> {
        let mut live: Vec<(&MusicValue, &music_facts::FactSource)> = Vec::new();
        let mut snapshot = None;
        let mut open = true;
        for event in events {
            match event {
                CoverEvent::Asserted { value, source } => {
                    if !open {
                        open = true;
                        live.clear();
                    }
                    live.push((value, source));
                }
                CoverEvent::Retracted { value, source } if open => {
                    live.retain(|(v, s)| !retract_matches(*v, s, value, source));
                }
                CoverEvent::Retracted { .. } => {}
                CoverEvent::Retired { at } if open => {
                    let path = live.iter().rev().find_map(|(v, _)| match v {
                        MusicValue::CoverArtPath(p) => Some(p.as_str()),
                        _ => None,
                    });
                    let hash = live.iter().rev().find_map(|(v, _)| match v {
                        MusicValue::CoverArt(h) => Some(h),
                        _ => None,
                    });
                    snapshot = (path.is_some() || hash.is_some()).then_some(RetiredCover {
                        at: *at,
                        path,
                        hash,
                    });
                    open = false;
                }
                CoverEvent::Retired { .. } => {}
            }
        }
        snapshot
    }

    /// Whether the key was ever replaced, so that it is worth folding.
    fn is_retired(events: &[CoverEvent]) -> bool {
        events
            .iter()
            .any(|e| matches!(e, CoverEvent::Retired { .. }))
    }
}

impl LineageLog {
    /// Record `fact` if it is a play, a cover art assertion or retract, or a
    /// `Replaces` assertion. Only those create an entry for their key; other facts are
    /// ignored.
    pub fn record(&mut self, fact: &MusicFact) {
        let at = *fact.timestamp();
        let key = hash_key(fact.entity().as_str());
        let source = fact.source().clone();
        match (fact.operation(), fact.value()) {
            (Operation::Assert, MusicValue::TrackStarted(reason)) => {
                self.plays.entry(key).or_default().push(PlayEvent::Started {
                    at,
                    reason: *reason,
                })
            }
            (Operation::Assert, MusicValue::TrackStopped(reason)) => {
                self.plays.entry(key).or_default().push(PlayEvent::Stopped {
                    at,
                    reason: *reason,
                })
            }
            (
                Operation::Assert,
                value @ (MusicValue::CoverArtPath(_) | MusicValue::CoverArt(_)),
            ) => self
                .covers
                .entry(key)
                .or_default()
                .push(CoverEvent::Asserted {
                    value: value.clone(),
                    source,
                }),
            (
                Operation::Retract,
                value @ (MusicValue::CoverArtPath(_) | MusicValue::CoverArt(_)),
            ) => self
                .covers
                .entry(key)
                .or_default()
                .push(CoverEvent::Retracted {
                    value: value.clone(),
                    source,
                }),
            (Operation::Assert, MusicValue::Replaces(replaced)) => self
                .covers
                .entry(hash_key(replaced.as_str()))
                .or_default()
                .push(CoverEvent::Retired { at }),
            _ => {}
        }
    }

    /// The events of `facts`.
    pub fn from_facts<'a>(facts: impl IntoIterator<Item = &'a MusicFact>) -> Self {
        let mut log = Self::default();
        for fact in facts {
            log.record(fact);
        }
        log
    }

    /// Append the events of `later`, which were recorded after this log's.
    pub fn merge(&mut self, later: LineageLog) {
        for (key, mut events) in later.plays {
            self.plays.entry(key).or_default().append(&mut events);
        }
        for (key, mut events) in later.covers {
            self.covers.entry(key).or_default().append(&mut events);
        }
    }

    /// Set every track's `last_started` / `last_stopped` to the latest over its
    /// lineage: itself and every hash it transitively replaces. A time already set
    /// stays unless a later one is found. Also sets every track's
    /// `inherited_cover_art_path` and `inherited_cover` ([`ResolvedLineage::inherited_cover`]),
    /// always, so that they are there for a track whose own cover is retracted later.
    pub fn apply_to(&self, tracks: &mut [IndexedTrackInfo]) {
        let resolved = self.resolved(tracks);
        for track in tracks.iter_mut() {
            let inherited = resolved.inherited_cover(track);
            track.inherited_cover_art_path = inherited.path;
            track.inherited_cover = inherited.hash;
            for event in resolved.events_of(track) {
                match event {
                    PlayEvent::Started { at, .. } => {
                        update_if_more_recent(&mut track.last_started, at)
                    }
                    PlayEvent::Stopped { at, .. } => {
                        update_if_more_recent(&mut track.last_stopped, at)
                    }
                }
            }
        }
    }

    /// The play history of every track, aligned with `tracks`.
    pub fn histories(&self, tracks: &[IndexedTrackInfo]) -> Vec<PlayHistory> {
        let resolved = self.resolved(tracks);
        tracks.iter().map(|t| resolved.history(t)).collect()
    }

    /// The `n` latest plays over all tracks, newest first, each with the index of the
    /// track in `tracks` that holds it. A play two live tracks both inherit (an
    /// unfinished merge) is listed for each. Tracks that are hidden (binned or purged)
    /// have no plays here: `plays --recent` leaves them out, while the history of one
    /// track ([`histories`](Self::histories)) still shows a binned track's plays.
    pub fn recent(&self, tracks: &[IndexedTrackInfo], n: usize) -> Vec<(usize, Play)> {
        self.recent_page(tracks, None, n)
    }

    /// One page of [`recent`](Self::recent): the `n` first plays after the cursor `before`
    /// (all of them when `None`) in the order (time in milliseconds, newest first; then the
    /// track's content hash, ascending). The order is total over the entries a page can
    /// hold, so the cursor of the next page is the last entry of this one
    /// ([`library_ipc_protocol::RecentPlay::cursor`]) and no play is skipped or repeated,
    /// including two tracks that hold one play (an unfinished merge) at the same instant.
    /// (Two plays of one track in the same millisecond have one position: a page boundary
    /// between them drops the later one.)
    pub fn recent_page(
        &self,
        tracks: &[IndexedTrackInfo],
        before: Option<&library_ipc_protocol::PlayCursor>,
        n: usize,
    ) -> Vec<(usize, Play)> {
        use library_ipc_protocol::UnixMillis;
        use std::cmp::Reverse;
        let key = |i: usize, play: &Play| {
            (
                Reverse(UnixMillis::from(play.at())),
                tracks[i].content_hash.as_str().to_owned(),
            )
        };
        let mut plays: Vec<(usize, Play)> = self
            .histories(tracks)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !tracks[*i].is_hidden())
            .flat_map(|(i, history)| history.plays.into_iter().map(move |play| (i, play)))
            .filter(|(i, play)| {
                before.is_none_or(|c| {
                    let (at, hash) = key(*i, play);
                    (at, hash.as_str()) > (Reverse(c.at_ms), c.hash.as_str())
                })
            })
            .collect();
        plays.sort_by_cached_key(|(i, play)| key(*i, play));
        plays.truncate(n);
        plays
    }

    /// The answer to `RecentPlays` (ADR-017 §2.10): [`recent_page`](Self::recent_page) as
    /// the wire states it, with the track's full hash and the time in Unix milliseconds.
    /// The one place the library and its stub build it.
    pub fn recent_plays(
        &self,
        tracks: &[IndexedTrackInfo],
        limit: usize,
        before: Option<&library_ipc_protocol::PlayCursor>,
    ) -> Vec<library_ipc_protocol::RecentPlay> {
        self.recent_page(tracks, before, limit)
            .into_iter()
            .map(|(i, play)| library_ipc_protocol::RecentPlay {
                hash: tracks[i].content_hash.clone(),
                at_ms: play.at().into(),
            })
            .collect()
    }

    /// The lineage and short-key resolution for `tracks`, the one place either is
    /// decided. It costs a pass over `tracks`, so resolve once and ask it for each
    /// track ([`ResolvedLineage::history`]) rather than once per track.
    pub fn resolved(&self, tracks: &[IndexedTrackInfo]) -> ResolvedLineage<'_> {
        let replaces: HashMap<String, Vec<String>> = tracks
            .iter()
            .map(|t| {
                let replaced = t.replaced_keys().collect();
                (hash_key(t.content_hash.as_str()), replaced)
            })
            .collect();
        // A short key is resolved only when exactly one full key (live track, replaced
        // hash or full-length event key) starts with it.
        let prefix_counts = short_prefix_counts(
            replaces
                .keys()
                .chain(replaces.values().flatten())
                .chain(self.plays.keys())
                .map(String::as_str)
                .collect::<HashSet<_>>()
                .into_iter(),
        );
        // For each key that was replaced while it had a cover: when, and which covers.
        // Keys never replaced are not folded.
        let covers_when_retired = self
            .covers
            .iter()
            .filter(|(_, events)| CoverEvent::is_retired(events))
            .filter_map(|(key, events)| {
                Some((key.as_str(), CoverEvent::cover_when_retired(events)?))
            })
            .collect();
        ResolvedLineage {
            log: self,
            replaces,
            prefix_counts,
            covers_when_retired,
        }
    }
}

/// A [`LineageLog`] with the lineage and the short keys of a set of tracks resolved
/// ([`LineageLog::resolved`]). It owns the one walk of `Replaces`
/// ([`lineage`](Self::lineage)) that plays and covers both follow.
pub struct ResolvedLineage<'a> {
    log: &'a LineageLog,
    /// A live track's key -> the keys it replaces.
    replaces: HashMap<String, Vec<String>>,
    /// For every 8- and 12-character prefix, how many full keys start with it.
    prefix_counts: HashMap<String, usize>,
    /// A key -> when it was last replaced and the covers (path and hash) it had live then.
    covers_when_retired: HashMap<&'a str, RetiredCover<'a>>,
}

impl ResolvedLineage<'_> {
    /// The plays of `track`, over its lineage. `track` should be one of the tracks
    /// this was resolved for.
    pub fn history(&self, track: &IndexedTrackInfo) -> PlayHistory {
        PlayHistory::from_events(self.events_of(track))
    }

    /// `track`'s key followed by every hash it transitively replaces; a cycle ends
    /// the walk. The one walk of `Replaces`, for plays and covers.
    fn lineage(&self, track: &IndexedTrackInfo) -> Vec<String> {
        let key = hash_key(track.content_hash.as_str());
        let mut seen = vec![key.clone()];
        let mut queue = vec![key];
        while let Some(k) = queue.pop() {
            for replaced in self.replaces.get(&k).into_iter().flatten() {
                if !seen.contains(replaced) {
                    seen.push(replaced.clone());
                    queue.push(replaced.clone());
                }
            }
        }
        seen
    }

    /// The covers `track` inherits (its path and its hash, from ONE member): those the
    /// lineage member that was replaced last, among the members that had any cover, had
    /// live when it was replaced (never `track`'s own, which are its `cover_art_path` and
    /// `cover`). The member is chosen by when it was replaced, then by its key, never by a
    /// cover's value. Each member's covers are read before the merge's own retracts, so
    /// one retracted before stays gone; a member that came back after its merge and was
    /// replaced again is read afresh ([`CoverEvent::cover_when_retired`]). The merges
    /// write `Replaces` in the order the files were replaced, so the member retired last
    /// is the nearest ancestor, whatever the quality order that picked the winners.
    fn inherited_cover(&self, track: &IndexedTrackInfo) -> InheritedCover {
        self.lineage(track)
            .iter()
            .skip(1)
            .filter_map(|k| Some((self.covers_when_retired.get(k.as_str())?, k)))
            .max_by_key(|(cover, key)| (cover.at, *key))
            .map(|(cover, _)| InheritedCover {
                path: cover.path.map(PathBuf::from),
                hash: cover.hash.cloned(),
            })
            .unwrap_or_default()
    }

    /// The events that belong to `track`, in [`PlayEvent::order`]: those recorded
    /// under every key of its lineage. Each event key is read once, however many
    /// lineage members reach it.
    fn events_of(&self, track: &IndexedTrackInfo) -> Vec<PlayEvent> {
        let lineage = self.lineage(track);
        let keys: BTreeSet<&str> = lineage
            .iter()
            .flat_map(|key| self.event_keys(key))
            .collect();
        let mut events: Vec<PlayEvent> = keys
            .into_iter()
            .filter_map(|key| self.log.plays.get(key))
            .flatten()
            .copied()
            .collect();
        events.sort_by_key(PlayEvent::order);
        events
    }

    /// The keys events for `key` are recorded under: the full hash, and the 12- and
    /// 8-character short forms playback wrote until ADR-026 (#86; the lines stay in the
    /// log, so this reader workaround stays too). A short form counts only
    /// when `key` is the single full key it is a prefix of, the same rule
    /// [`resolve_prefix`] applies: an ambiguous short key belongs to nobody.
    fn event_keys<'k>(&self, key: &'k str) -> Vec<&'k str> {
        let shorts = if key.len() > SHORT_KEY_MAX {
            [key.get(..12), key.get(..8)]
        } else {
            [None, None]
        };
        std::iter::once(key)
            .chain(
                shorts
                    .into_iter()
                    .flatten()
                    .filter(|short| self.prefix_counts.get(*short) == Some(&1)),
            )
            .collect()
    }
}

/// The shortest key length that is a full hash, not one of the short forms.
const SHORT_KEY_MAX: usize = 12;

/// For every 8- and 12-character prefix, how many of `full_keys` start with it.
fn short_prefix_counts<'a>(full_keys: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for key in full_keys.filter(|k| k.len() > SHORT_KEY_MAX) {
        for prefix in [key.get(..8), key.get(..12)].into_iter().flatten() {
            *counts.entry(prefix.to_owned()).or_default() += 1;
        }
    }
    counts
}

/// A track record a partial hash can be resolved against. Implemented by the
/// library's [`IndexedTrackInfo`] and the BDD stub's own record, so both resolve
/// with the same [`resolve_prefix`].
pub trait HashedTrack {
    fn content_hash(&self) -> &str;
    fn title(&self) -> Option<&str>;
    fn is_hidden(&self) -> bool;

    /// Whether the track's audio was purged from the bin (ADR-055). A record that cannot be
    /// purged keeps the default.
    fn is_purged(&self) -> bool {
        false
    }
}

impl HashedTrack for IndexedTrackInfo {
    fn is_purged(&self) -> bool {
        IndexedTrackInfo::is_purged(self)
    }

    fn content_hash(&self) -> &str {
        self.content_hash.as_str()
    }

    fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    fn is_hidden(&self) -> bool {
        IndexedTrackInfo::is_hidden(self)
    }
}

/// Why a partial hash does not name one track ([`resolve_prefix`]).
pub enum Unresolved<'a, T> {
    /// No track's hash starts with it.
    NotFound,
    /// Different hashes start with it: every track that does.
    Ambiguous(Vec<&'a T>),
}

/// The refusal the library answers with when `partial` names no single track: the one
/// mapping from [`Unresolved`] to the protocol's error, for the service and for
/// anything reading a replica.
pub fn unresolved_error<T: HashedTrack>(
    partial: &str,
    unresolved: Unresolved<'_, T>,
) -> ProtocolError {
    match unresolved {
        Unresolved::NotFound => ProtocolError::TrackNotFound {
            hash: partial.to_owned(),
        },
        Unresolved::Ambiguous(found) => {
            ProtocolError::ambiguous_hash(partial, found.iter().map(|t| t.content_hash()))
        }
    }
}

/// What to tell the user when `partial` matches several `tracks`: how many, and the
/// first three.
pub fn ambiguity_message<T: HashedTrack>(partial: &str, tracks: &[&T]) -> String {
    let examples: Vec<_> = tracks
        .iter()
        .take(3)
        .map(|t| {
            let hash_str = t.content_hash();
            // Show 8 chars after "sha256:" prefix; fall back to full string for
            // legacy short hashes that lack the prefix.
            let short = hash_str.get(7..15).unwrap_or(hash_str);
            let name = t.title().unwrap_or("Unknown");
            format!("  {} ({})", short, name)
        })
        .collect();
    format!(
        "Ambiguous hash '{}' matches {} tracks:\n{}",
        partial,
        tracks.len(),
        examples.join("\n")
    )
}

/// A hash as the prefix matcher compares it: without `sha256:`, in lower case.
fn normalize_hash(hash: &str) -> String {
    hash.strip_prefix("sha256:").unwrap_or(hash).to_lowercase()
}

/// Resolve a partial hash to the track it names (like git short refs). Hidden tracks
/// resolve too; the one lookup behind the library service and anything reading a
/// replica. To resolve many hashes against one catalogue, index it once
/// ([`PrefixIndex`]); both find the same matches and apply the same rules ([`pick`]).
pub fn resolve_prefix<'a, T: HashedTrack>(
    tracks: &'a [T],
    partial: &str,
) -> Result<&'a T, Unresolved<'a, T>> {
    let partial = normalize_hash(partial);
    pick(
        tracks
            .iter()
            .filter(|t| normalize_hash(t.content_hash()).starts_with(&partial))
            .collect(),
    )
}

/// A catalogue indexed once for many prefix lookups: each track's normalized hash, sorted,
/// so the tracks a prefix starts form one range, found by binary search. A lookup finds
/// the same tracks as [`resolve_prefix`], in catalogue order, and applies the same rules.
pub struct PrefixIndex<'a, T> {
    tracks: &'a [T],
    /// The normalized hash of each track, and where the track is in `tracks`.
    sorted: Vec<(String, usize)>,
}

impl<'a, T: HashedTrack> PrefixIndex<'a, T> {
    pub fn new(tracks: &'a [T]) -> Self {
        let mut sorted: Vec<(String, usize)> = tracks
            .iter()
            .enumerate()
            .map(|(at, t)| (normalize_hash(t.content_hash()), at))
            .collect();
        sorted.sort_unstable();
        Self { tracks, sorted }
    }

    /// The tracks whose hash starts with `partial`, in catalogue order. Every string that
    /// starts with a prefix sorts after the strings below it and before any other above it,
    /// so the matches are one range of `sorted`.
    fn matches(&self, partial: &str) -> Vec<&'a T> {
        let partial = normalize_hash(partial);
        let start = self
            .sorted
            .partition_point(|(hash, _)| hash.as_str() < partial.as_str());
        let len = self.sorted[start..].partition_point(|(hash, _)| hash.starts_with(&partial));
        let mut at: Vec<usize> = self.sorted[start..start + len]
            .iter()
            .map(|(_, at)| *at)
            .collect();
        at.sort_unstable();
        at.into_iter().map(|at| &self.tracks[at]).collect()
    }

    /// [`resolve_prefix`] of `partial` against the indexed catalogue.
    pub fn resolve(&self, partial: &str) -> Result<&'a T, Unresolved<'a, T>> {
        pick(self.matches(partial))
    }
}

/// The track that `matches` (every track a prefix starts, in catalogue order) names: the
/// rules of [`resolve_prefix`], in one place.
fn pick<T: HashedTrack>(matches: Vec<&T>) -> Result<&T, Unresolved<'_, T>> {
    match matches.len() {
        0 => Err(Unresolved::NotFound),
        1 => Ok(matches[0]),
        _ => {
            // Multiple matches: check whether all share the exact same hash
            // value. If so, they are duplicate index entries for the same
            // content (e.g. legacy short hashes written more than once) and
            // resolving to the first one is correct.
            // Normalize by stripping "sha256:" prefix and lowercasing so that
            // a legacy short-hash entry ("9fb4105e") and a full-hash entry
            // ("sha256:9fb4105eXXX...") are recognised as the same content:
            // both normalize to the same prefix, so one starts_with the other.
            let normalized: Vec<String> = matches
                .iter()
                .map(|t| normalize_hash(t.content_hash()))
                .collect();
            // All entries represent the same content if every pair of
            // normalized hashes has one that is a prefix of the other
            // (i.e. short legacy hash vs full hash of the same file).
            let all_same = normalized.iter().all(|a| {
                normalized
                    .iter()
                    .all(|b| a.starts_with(b.as_str()) || b.starts_with(a.as_str()))
            });
            if all_same {
                // Prefer a visible entry over a hidden one, then the longest
                // (most complete) hash, so a full "sha256:..." hash wins over a
                // legacy 8-char hash.
                let best = matches
                    .iter()
                    .max_by_key(|t| (!t.is_hidden(), t.content_hash().len()))
                    .unwrap();
                return Ok(*best);
            }

            // Genuinely different hashes share a prefix: real ambiguity.
            Err(Unresolved::Ambiguous(matches))
        }
    }
}

/// Like [`resolve_prefix`], but a hidden (deleted/superseded) track is as absent as
/// an unknown one: the one rule behind `get_track` and playlist entry resolution.
/// When the index holds a hidden and a visible entry of one hash, the visible wins.
pub fn resolve_visible<'a, T: HashedTrack>(
    tracks: &'a [T],
    partial: &str,
) -> Result<&'a T, Unresolved<'a, T>> {
    match resolve_prefix(tracks, partial) {
        Ok(track) if track.is_hidden() => Err(Unresolved::NotFound),
        other => other,
    }
}

/// Resolve one playlist line's token to the entry it stands for.
///
/// Every token, short or full, resolves the same way, as `get_track` does
/// ([`resolve_visible`]): `Track` means the track exists and is visible; a full
/// hash that is absent or hidden is as unknown as a prefix.
pub fn resolve_entry<T: HashedTrack>(tracks: &[T], token: &str) -> PlaylistEntry {
    entry_of(resolve_entry_track(tracks, token))
}

fn entry_of<T>(resolved: Result<(CanonicalHash, &T), EntryError>) -> PlaylistEntry {
    match resolved {
        Ok((hash, _)) => PlaylistEntry::Track { hash },
        Err(error) => PlaylistEntry::Unresolved { error },
    }
}

/// The answer to `ResolveTracks`: each of `hashes` resolved as [`resolve_entry`] resolves it,
/// in the order asked, against the catalogue indexed once ([`PrefixIndex`]). One to [`MAX_RESOLVE_TRACKS`] hashes; any other count is refused, so the
/// library and its stub refuse the same batches.
///
/// [`MAX_RESOLVE_TRACKS`]: library_ipc_protocol::MAX_RESOLVE_TRACKS
pub fn resolve_tracks<T: HashedTrack>(
    tracks: &[T],
    hashes: &[ContentHash],
) -> Result<Vec<PlaylistEntry>, ProtocolError> {
    let max = library_ipc_protocol::MAX_RESOLVE_TRACKS;
    if hashes.is_empty() || hashes.len() > max {
        return Err(ProtocolError::InvalidRequest {
            message: format!(
                "ResolveTracks takes 1 to {max} hashes, got {}",
                hashes.len()
            ),
        });
    }
    // Indexed once, not scanned once per hash: a batch costs one pass over the catalogue.
    let index = PrefixIndex::new(tracks);
    Ok(hashes
        .iter()
        .map(|hash| entry_of(entry_track_of(index.resolve(hash.as_str()), hash.as_str())))
        .collect())
}

/// [`resolve_entry`] with the track it found: the token's full hash and the
/// track, or why the token names no single track with a full hash.
pub fn resolve_entry_track<'a, T: HashedTrack>(
    tracks: &'a [T],
    token: &str,
) -> Result<(CanonicalHash, &'a T), EntryError> {
    entry_track_of(resolve_prefix(tracks, token), token)
}

/// What [`resolve_entry_track`] makes of `token` from how it resolved as a prefix
/// ([`resolve_prefix`] or a [`PrefixIndex`]): the entry rules, in one place.
fn entry_track_of<'a, T: HashedTrack>(
    resolved: Result<&'a T, Unresolved<'a, T>>,
    token: &str,
) -> Result<(CanonicalHash, &'a T), EntryError> {
    // `resolve_visible`, except that a purged track is told apart from an unknown one.
    let resolved = match resolved {
        // the stored token, as every other refusal names it, not the full hash
        Ok(track) if track.is_purged() => {
            return Err(EntryError::Purged {
                hash: ContentHash::new(token),
            })
        }
        Ok(track) if track.is_hidden() => Err(Unresolved::NotFound),
        other => other,
    };
    match resolved {
        Err(Unresolved::NotFound) => Err(EntryError::Unknown {
            hash: ContentHash::new(token),
        }),
        Err(Unresolved::Ambiguous(found)) => {
            let mut candidates: Vec<ContentHash> = Vec::new();
            for track in found {
                let hash = ContentHash::new(track.content_hash());
                if !candidates.contains(&hash) {
                    candidates.push(hash);
                }
            }
            Err(EntryError::Ambiguous {
                hash: ContentHash::new(token),
                candidates,
            })
        }
        Ok(track) => CanonicalHash::try_from(ContentHash::new(track.content_hash()))
            .map(|hash| (hash, track))
            .map_err(|not_canonical| EntryError::NotCanonical {
                hash: ContentHash::new(token),
                found: not_canonical.0,
            }),
    }
}

/// `line`, a fact line, with its attribute replaced by `attribute` (a JSON `{t, v}`):
/// how the tests of this crate write a fact of a kind this build does not know.
#[cfg(test)]
pub(crate) fn with_attribute(line: &str, attribute: serde_json::Value) -> String {
    let mut parts: serde_json::Value = serde_json::from_str(line).unwrap();
    parts[1] = attribute;
    parts.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, TimeZone, Utc};
    use library_ipc_protocol::CueInfo;
    use music_facts::{FactSource, StartReason, StopReason, Title};
    use pretty_assertions::assert_eq;

    /// The track the alias of an original names: `known_content`, at its alias tier.
    fn track_encoded_from<'a>(
        tracks: &'a [IndexedTrackInfo],
        source: &ContentHash,
    ) -> Option<&'a IndexedTrackInfo> {
        known_content(tracks, source)
            .filter(|(_, tier)| *tier == library_ipc_protocol::MatchTier::EncodedFrom)
            .map(|(track, _)| track)
    }

    /// A day of January: the stamps of the plays tests read as "day-time" (`ts` panics past day
    /// 31, so the history tests stamp with [`last_stamp`] and seconds instead).
    fn ts(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, day, 12, 0, 0).unwrap()
    }

    fn src(tool: &str, version: &str) -> FactSource {
        FactSource::new(tool, version, "Unknown")
    }

    fn fact(
        entity: &str,
        value: MusicValue,
        at: u32,
        source: &FactSource,
        op: Operation,
    ) -> MusicFact {
        Fact::new(ContentHash::new(entity), value, ts(at), source.clone(), op)
    }

    fn assert_fact(entity: &str, value: MusicValue, at: u32, source: &FactSource) -> MusicFact {
        fact(entity, value, at, source, Operation::Assert)
    }

    fn retract_fact(entity: &str, value: MusicValue, at: u32, source: &FactSource) -> MusicFact {
        fact(entity, value, at, source, Operation::Retract)
    }

    fn title(t: &str) -> MusicValue {
        MusicValue::Title(Title::new(t))
    }

    fn encoded_from(hash: &str) -> MusicValue {
        MusicValue::EncodedFrom(ContentHash::new(hash))
    }

    fn encoded_from_of(track: &IndexedTrackInfo) -> Vec<&str> {
        track.encoded_from().map(ContentHash::as_str).collect()
    }

    // ---- The live replay ----------------------------------------------------------

    fn lines_of(facts: &[MusicFact]) -> Vec<String> {
        facts
            .iter()
            .map(|f| serde_json::to_string(f).unwrap())
            .collect()
    }

    #[test]
    fn the_live_replay_cancels_by_value_and_source_and_keeps_stream_order() {
        let (a, b) = (src("a", "1"), src("b", "1"));
        let lines = lines_of(&[
            assert_fact("h", title("One"), 1, &a),
            assert_fact("h", title("Two"), 2, &b),
            assert_fact("h", title("One"), 3, &b),
            retract_fact("h", title("One"), 4, &a),
        ]);
        let live = live_open_facts(&lines);
        let values: Vec<_> = live
            .iter()
            .map(|l| match &l.value {
                Attr::Known(MusicValue::Title(t)) => t.to_string(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(values, ["Two", "One"], "only a's One was cancelled");
        assert_eq!(live[0].timestamp, ts(2));
    }

    #[test]
    fn the_live_replay_of_an_entity_ignores_the_others_and_non_facts() {
        let a = src("a", "1");
        let mut lines = lines_of(&[
            assert_fact("h", title("Mine"), 1, &a),
            assert_fact("other", title("Theirs"), 2, &a),
            retract_fact("other", title("Mine"), 3, &a),
        ]);
        lines.push("not a fact".to_string());
        let live = live_open_facts_of("h", &lines);
        assert_eq!(
            live.len(),
            1,
            "the retract of another entity cancels nothing"
        );
    }

    // ---- EncodedFrom (ADR-037) ---------------------------------------------------

    #[test]
    fn encoded_from_is_multi_valued_and_a_retract_removes_only_its_own_value() {
        let s = src("ingest", "1.0.0");
        let facts = vec![
            assert_fact("sha256:flac", title("T"), 1, &s),
            assert_fact("sha256:flac", encoded_from("sha256:aiff1"), 2, &s),
            assert_fact("sha256:flac", encoded_from("sha256:aiff2"), 3, &s),
        ];
        let tracks = project(facts.clone()).tracks;
        assert_eq!(
            encoded_from_of(&tracks[0]),
            ["sha256:aiff1", "sha256:aiff2"]
        );

        let mut retracted = facts;
        retracted.push(retract_fact(
            "sha256:flac",
            encoded_from("sha256:aiff1"),
            4,
            &s,
        ));
        let tracks = project(retracted).tracks;
        assert_eq!(encoded_from_of(&tracks[0]), ["sha256:aiff2"]);
    }

    #[test]
    fn encoded_from_retract_by_another_source_changes_nothing() {
        let (ingest, other) = (src("ingest", "1.0.0"), src("other", "1.0.0"));
        let facts = vec![
            assert_fact("sha256:flac", encoded_from("sha256:aiff1"), 1, &ingest),
            retract_fact("sha256:flac", encoded_from("sha256:aiff1"), 2, &other),
        ];
        let tracks = project(facts).tracks;
        assert_eq!(encoded_from_of(&tracks[0]), ["sha256:aiff1"]);
    }

    #[test]
    fn encoded_from_incremental_fold_agrees_with_the_bulk_fold() {
        let s = src("ingest", "1.0.0");
        let facts = vec![
            assert_fact("sha256:flac", encoded_from("sha256:aiff1"), 1, &s),
            assert_fact("sha256:flac", encoded_from("sha256:aiff2"), 2, &s),
            retract_fact("sha256:flac", encoded_from("sha256:aiff1"), 3, &s),
        ];
        let mut entry = IndexedTrackInfo::new_empty("sha256:flac".to_owned());
        for f in &facts {
            apply_fact_to_track(
                &mut entry,
                f.value(),
                *f.timestamp(),
                f.operation(),
                f.source(),
            );
        }
        let bulk = project(facts).tracks;
        assert_eq!(encoded_from_of(&entry), encoded_from_of(&bulk[0]));
        assert_eq!(encoded_from_of(&entry), ["sha256:aiff2"]);
    }

    #[test]
    fn a_merge_winner_holding_the_losers_encoded_from_answers_for_both_sources() {
        // The merge carries the loser's EncodedFrom to the winner (union, ADR-013).
        let s = src("ingest", "1.0.0");
        let mut facts = merged("sha256:win", "sha256:lose", None);
        facts.extend([
            assert_fact("sha256:win", encoded_from("sha256:aiffW"), 5, &s),
            assert_fact("sha256:win", encoded_from("sha256:aiffL"), 6, &s),
        ]);
        let tracks = project(facts).tracks;
        assert_eq!(tracks.len(), 1);
        for source in ["sha256:aiffW", "sha256:aiffL"] {
            let alias = track_encoded_from(&tracks, &ContentHash::new(source));
            assert_eq!(
                alias.map(|t| t.content_hash.as_str()),
                Some("sha256:win"),
                "{source}"
            );
        }
    }

    #[test]
    fn track_encoded_from_finds_the_track_and_ignores_prefix_and_case() {
        let s = src("ingest", "1.0.0");
        let facts = vec![
            assert_fact("sha256:flac1", encoded_from("sha256:AB12"), 1, &s),
            assert_fact("sha256:flac2", encoded_from("sha256:cd34"), 1, &s),
        ];
        let tracks = project(facts).tracks;
        let found = |h: &str| {
            track_encoded_from(&tracks, &ContentHash::new(h)).map(|t| t.content_hash.to_string())
        };
        assert_eq!(found("sha256:ab12").as_deref(), Some("sha256:flac1"));
        assert_eq!(found("cd34").as_deref(), Some("sha256:flac2"));
        assert_eq!(found("sha256:ffff"), None);
    }

    #[test]
    fn track_encoded_from_still_answers_for_a_soft_deleted_track() {
        let s = src("ingest", "1.0.0");
        let facts = vec![
            assert_fact("sha256:flac", encoded_from("sha256:aiff"), 1, &s),
            assert_fact(
                "sha256:flac",
                MusicValue::Deleted { timestamp: ts(2) },
                2,
                &s,
            ),
        ];
        let tracks = project(facts).tracks;
        assert!(tracks[0].is_hidden());
        let found = track_encoded_from(&tracks, &ContentHash::new("sha256:aiff"));
        assert_eq!(found.map(|t| t.content_hash.as_str()), Some("sha256:flac"));
    }

    /// Through a merge (winner and loser), a soft delete and a retract, the aliases are
    /// the live tracks' own, and a retracted one is gone.
    #[test]
    fn aliases_follow_a_merge_a_soft_delete_and_a_retract() {
        let s = src("ingest", "1.0.0");
        let mut facts = merged("sha256:win", "sha256:lose", None);
        facts.extend([
            assert_fact("sha256:win", encoded_from("sha256:aiffW"), 5, &s),
            assert_fact("sha256:win", encoded_from("sha256:AIFFL"), 6, &s),
            assert_fact("sha256:gone", encoded_from("sha256:aiffG"), 7, &s),
            retract_fact("sha256:gone", encoded_from("sha256:aiffG"), 8, &s),
            assert_fact("sha256:hid", encoded_from("sha256:aiffH"), 9, &s),
            assert_fact(
                "sha256:hid",
                MusicValue::Deleted { timestamp: ts(10) },
                10,
                &s,
            ),
        ]);
        let tracks = project(facts).tracks;
        let found = |source: &str| {
            track_encoded_from(&tracks, &ContentHash::new(source))
                .map(|t| t.content_hash.to_string())
        };
        assert_eq!(found("sha256:aiffW").as_deref(), Some("sha256:win"));
        assert_eq!(found("aiffl").as_deref(), Some("sha256:win"));
        assert_eq!(found("sha256:aiffG"), None);
        assert_eq!(found("sha256:aiffH").as_deref(), Some("sha256:hid"));
        assert_eq!(found("sha256:unknown"), None);
    }

    #[test]
    fn track_encoded_from_forgets_a_fully_retracted_track() {
        let s = src("ingest", "1.0.0");
        let facts = vec![
            assert_fact("sha256:flac", encoded_from("sha256:aiff"), 1, &s),
            retract_fact("sha256:flac", encoded_from("sha256:aiff"), 2, &s),
        ];
        let tracks = project(facts).tracks;
        assert!(track_encoded_from(&tracks, &ContentHash::new("sha256:aiff")).is_none());
    }

    // ---- per-fact application --------------------------------------------------

    #[test]
    fn replaces_is_stored_in_provenance_without_hiding_the_track() {
        let mut entry = IndexedTrackInfo::new_empty("sha256:new".to_owned());
        let source = src("test", "1.0.0");
        apply_fact_to_track(
            &mut entry,
            &MusicValue::Replaces(ContentHash::new("sha256:old")),
            ts(1),
            Operation::Assert,
            &source,
        );
        assert!(entry
            .provenance
            .iter()
            .any(|(v, _)| matches!(v, MusicValue::Replaces(_))));
        assert!(!entry.is_hidden());
    }

    #[test]
    fn deleted_sets_and_retract_clears_deleted_at() {
        let mut entry = IndexedTrackInfo::new_empty("sha256:toDelete".to_owned());
        let source = src("test", "1.0.0");
        let deleted = MusicValue::Deleted { timestamp: ts(1) };
        apply_fact_to_track(&mut entry, &deleted, ts(1), Operation::Assert, &source);
        assert_eq!(entry.deleted_at, Some(ts(1)));
        assert!(entry.is_hidden());
        apply_fact_to_track(&mut entry, &deleted, ts(1), Operation::Retract, &source);
        assert!(!entry.is_hidden());
        assert_eq!(entry.deleted_at, None);
    }

    #[test]
    fn purged_sets_purged_at_hides_and_keeps_every_other_fact() {
        let mut entry = IndexedTrackInfo::new_empty("sha256:toPurge".to_owned());
        let source = src("test", "1.0.0");
        let energy = MusicValue::Energy(music_facts::EnergyLevel::new(7).unwrap());
        apply_fact_to_track(&mut entry, &energy, ts(1), Operation::Assert, &source);
        let purged = MusicValue::Purged { timestamp: ts(2) };
        apply_fact_to_track(&mut entry, &purged, ts(2), Operation::Assert, &source);
        assert_eq!(entry.purged_at, Some(ts(2)));
        assert!(entry.is_purged());
        assert!(entry.is_hidden(), "a purged track is never shown");
        assert_eq!(entry.energy.map(|e| e.value()), Some(7));
        apply_fact_to_track(&mut entry, &purged, ts(2), Operation::Retract, &source);
        assert_eq!(entry.purged_at, None);
        assert!(!entry.is_hidden());
    }

    #[test]
    fn retract_of_another_value_leaves_the_live_one() {
        let mut entry = IndexedTrackInfo::new_empty("sha256:a".to_owned());
        let source = src("test", "1.0.0");
        apply_fact_to_track(
            &mut entry,
            &title("Live"),
            ts(1),
            Operation::Assert,
            &source,
        );
        apply_fact_to_track(
            &mut entry,
            &title("Other"),
            ts(2),
            Operation::Retract,
            &source,
        );
        assert_eq!(entry.title.as_deref(), Some("Live"));
        assert!(entry.is_live());
    }

    #[test]
    fn retract_matches_by_source_identity_not_version() {
        let mut entry = IndexedTrackInfo::new_empty("sha256:a".to_owned());
        apply_fact_to_track(
            &mut entry,
            &title("T"),
            ts(1),
            Operation::Assert,
            &src("ingest", "1.0.0"),
        );
        // Another source cannot retract it.
        apply_fact_to_track(
            &mut entry,
            &title("T"),
            ts(2),
            Operation::Retract,
            &src("user", "1.0.0"),
        );
        assert!(entry.is_live());
        // The same source at another version can.
        apply_fact_to_track(
            &mut entry,
            &title("T"),
            ts(3),
            Operation::Retract,
            &src("ingest", "2.0.0"),
        );
        assert!(!entry.is_live());
        assert_eq!(entry.title, None);
    }

    #[test]
    fn distinct_retractions_collapse_same_value_and_source() {
        let a = (title("T"), src("ingest", "1.0.0"));
        let b = (title("T"), src("ingest", "2.0.0"));
        let c = (title("T"), src("user", "1.0.0"));
        assert_eq!(distinct_retractions([a, b, c]).len(), 2);
    }

    #[test]
    fn blob_path_needs_a_hash_and_an_extension() {
        let path = std::path::Path::new("a/b.flac");
        assert_eq!(
            blob_path_for("sha256:abcdef", path),
            Some(PathBuf::from("blobs/ab/abcdef.flac"))
        );
        assert_eq!(blob_path_for("", path), None);
        assert_eq!(
            blob_path_for("sha256:abcdef", std::path::Path::new("x")),
            None
        );
    }

    #[test]
    fn hash_key_strips_prefix_and_lowercases() {
        assert_eq!(hash_key("sha256:ABCdef"), "abcdef");
        assert_eq!(hash_key("ABC"), "abc");
    }

    #[test]
    fn parse_fact_line_rejects_non_facts() {
        assert!(parse_fact_line("not a fact").is_none());
        assert!(parse_fact_line("{}").is_none());
        let line =
            serde_json::to_string(&assert_fact("sha256:a", title("T"), 1, &src("t", "1"))).unwrap();
        assert!(parse_fact_line(&line).is_some());
    }

    // ---- bulk projection -------------------------------------------------------

    #[test]
    fn project_drops_non_live_and_derives_blob_path() {
        let s = src("ingest", "1.0.0");
        let projection = project(vec![
            assert_fact("sha256:aabbcc", title("Kept"), 1, &s),
            assert_fact(
                "sha256:aabbcc",
                MusicValue::FilePath(PathBuf::from("x/y.flac")),
                1,
                &s,
            ),
            assert_fact("sha256:gone", title("Gone"), 1, &s),
            retract_fact("sha256:gone", title("Gone"), 2, &s),
            assert_fact(
                "sha256:orphan",
                MusicValue::TrackStarted(StartReason::OnRequest),
                1,
                &s,
            ),
        ]);
        assert_eq!(projection.tracks.len(), 1);
        let t = &projection.tracks[0];
        assert_eq!(t.content_hash.as_str(), "sha256:aabbcc");
        assert_eq!(t.blob_path, PathBuf::from("blobs/aa/aabbcc.flac"));
        let title_type = FactType::new(MusicValue::Title(Title::new("x")).display_name());
        let titles = &projection.fact_index[&title_type];
        assert!(titles.contains(&title("Kept").to_string()));
        assert!(!titles.contains(&title("Gone").to_string()));
    }

    /// ADR-034: the user and a Rekordbox import both write energy, each under its own
    /// source. The shown energy is the last live one, whoever wrote it, and a clear that
    /// retracts every source leaves none.
    #[test]
    fn energy_shows_the_last_live_level_of_any_source_and_retracting_all_shows_none() {
        use music_facts::EnergyLevel;
        let ingest = src("ingest", "1.0.0");
        let user = FactSource::new("mdma", "1", "User");
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let level = |n| MusicValue::Energy(EnergyLevel::new(n).unwrap());
        let track = |facts: Vec<MusicFact>| {
            let mut all = vec![
                assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
                assert_fact(
                    "sha256:aabbcc",
                    MusicValue::FilePath(PathBuf::from("x/y.flac")),
                    1,
                    &ingest,
                ),
            ];
            all.extend(facts);
            project(all).tracks.remove(0)
        };
        let written = vec![
            assert_fact("sha256:aabbcc", level(8), 2, &rekordbox),
            assert_fact("sha256:aabbcc", level(6), 3, &user),
            assert_fact("sha256:aabbcc", level(4), 4, &rekordbox),
        ];
        assert_eq!(track(written.clone()).energy, EnergyLevel::new(4).ok());

        let mut cleared = written;
        for (at, (n, source)) in [(8, &rekordbox), (6, &user), (4, &rekordbox)]
            .into_iter()
            .enumerate()
        {
            cleared.push(retract_fact(
                "sha256:aabbcc",
                level(n),
                5 + at as u32,
                source,
            ));
        }
        assert_eq!(track(cleared).energy, None);
    }

    /// A re-import retracts the superseded rekordbox grid before asserting the
    /// corrected one: the corrected grid shows, and retracting it later does not
    /// resurrect the pre-fix grid.
    #[test]
    fn retracting_a_superseded_grid_keeps_it_from_resurfacing() {
        let ingest = src("ingest", "1.0.0");
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let grid = |first_beat_ms| grid_value(first_beat_ms, None);
        let track = |facts: Vec<MusicFact>| {
            let mut all = vec![
                assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
                assert_fact(
                    "sha256:aabbcc",
                    MusicValue::FilePath(PathBuf::from("x/y.flac")),
                    1,
                    &ingest,
                ),
            ];
            all.extend(facts);
            project(all).tracks.remove(0)
        };
        let reimported = vec![
            assert_fact("sha256:aabbcc", grid(1_000), 2, &rekordbox),
            retract_fact("sha256:aabbcc", grid(1_000), 3, &rekordbox),
            assert_fact("sha256:aabbcc", grid(2_500), 4, &rekordbox),
        ];
        assert_eq!(
            track(reimported.clone()).beat_grid.map(|g| g.first_beat_ms),
            Some(2_500)
        );

        let mut cleared = reimported;
        cleared.push(retract_fact("sha256:aabbcc", grid(2_500), 5, &rekordbox));
        assert_eq!(track(cleared).beat_grid, None);
    }

    /// ADR-069: a log of legacy and fine grid facts folds like any other: the latest survivor
    /// shows, a retract names the value exactly as stored, and the projection says how finely
    /// the shown grid and rekordbox's own are stated.
    #[test]
    fn a_mixed_log_of_legacy_and_fine_grids_folds_and_says_its_precision() {
        use music_facts::{BeatGrid, GridPrecision, NanoBpm};
        let ingest = src("ingest", "1.0.0");
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let user = FactSource::new("mdma", "1", "User");
        let track = |facts: Vec<MusicFact>| {
            let mut all = vec![
                assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
                assert_fact(
                    "sha256:aabbcc",
                    MusicValue::FilePath(PathBuf::from("x/y.flac")),
                    1,
                    &ingest,
                ),
            ];
            all.extend(facts);
            project(all).tracks.remove(0)
        };
        let legacy = grid_value(1_000, None);
        let fine = MusicValue::BeatGrid(BeatGrid {
            fine: Some(music_facts::FineLattice {
                first_beat_ns: 520_300_000,
                nano_bpm: NanoBpm::new(81_216_600_000).unwrap(),
            }),
            ..BeatGrid::new(520, music_facts::Bpm::try_from(8122).unwrap(), 4)
        });
        let nothing = track(vec![]);
        assert_eq!(nothing.beat_grid_precision(), None);
        assert_eq!(nothing.rekordbox_grid_precision(), None);

        let legacy_only = track(vec![assert_fact(
            "sha256:aabbcc",
            legacy.clone(),
            2,
            &rekordbox,
        )]);
        assert_eq!(
            legacy_only.beat_grid_precision(),
            Some(GridPrecision::Hundredths)
        );
        assert_eq!(
            legacy_only.rekordbox_grid_precision(),
            Some(GridPrecision::Hundredths)
        );

        // A fine grid supersedes the legacy one; a fine user edit shows over rekordbox's legacy.
        let upgraded = track(vec![
            assert_fact("sha256:aabbcc", legacy.clone(), 2, &rekordbox),
            retract_fact("sha256:aabbcc", legacy.clone(), 3, &rekordbox),
            assert_fact("sha256:aabbcc", fine.clone(), 4, &rekordbox),
        ]);
        assert_eq!(upgraded.beat_grid_precision(), Some(GridPrecision::Fine));
        assert_eq!(
            upgraded
                .beat_grid
                .and_then(|g| g.fine)
                .map(|f| f.first_beat_ns),
            Some(520_300_000)
        );

        let edited = track(vec![
            assert_fact("sha256:aabbcc", legacy, 2, &rekordbox),
            assert_fact("sha256:aabbcc", fine, 3, &user),
        ]);
        assert_eq!(edited.beat_grid_precision(), Some(GridPrecision::Fine));
        assert_eq!(
            edited.rekordbox_grid_precision(),
            Some(GridPrecision::Hundredths)
        );
    }

    /// The shown grid is the latest surviving one, and says who it is by; a revert (a
    /// retract of the user's grid) falls back to the rekordbox grid beneath it, which stays
    /// readable as the import's base while the user's shows.
    #[test]
    fn the_shown_grid_says_who_it_is_by_and_a_revert_falls_back() {
        use library_ipc_protocol::GridBy;
        let ingest = src("ingest", "1.0.0");
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let user = FactSource::new("mdma", "1", "User");
        let track = |facts: Vec<MusicFact>| {
            let mut all = vec![
                assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
                assert_fact(
                    "sha256:aabbcc",
                    MusicValue::FilePath(PathBuf::from("x/y.flac")),
                    1,
                    &ingest,
                ),
            ];
            all.extend(facts);
            project(all).tracks.remove(0)
        };
        let base = vec![assert_fact(
            "sha256:aabbcc",
            grid_value(1_000, None),
            2,
            &rekordbox,
        )];
        let rb = track(base.clone());
        assert_eq!(rb.beat_grid_by(), Some(GridBy::Rekordbox));

        let mut edited = base;
        edited.push(assert_fact(
            "sha256:aabbcc",
            grid_value(-40, None),
            3,
            &user,
        ));
        let edited_track = track(edited.clone());
        assert_eq!(edited_track.beat_grid.map(|g| g.first_beat_ms), Some(-40));
        assert_eq!(edited_track.beat_grid_by(), Some(GridBy::User));
        assert_eq!(
            edited_track.live_grids_by(GridBy::Rekordbox),
            vec![rb.beat_grid.unwrap()]
        );
        assert_eq!(edited_track.live_grids_by(GridBy::User).len(), 1);

        edited.push(retract_fact(
            "sha256:aabbcc",
            grid_value(-40, None),
            4,
            &user,
        ));
        let reverted = track(edited);
        assert_eq!(reverted.beat_grid.map(|g| g.first_beat_ms), Some(1_000));
        assert_eq!(reverted.beat_grid_by(), Some(GridBy::Rekordbox));
        assert!(reverted.live_grids_by(GridBy::User).is_empty());
    }

    /// The track after `grids` were asserted in order, each by `user` (true) or rekordbox.
    fn track_with_grids(grids: &[(i32, bool)]) -> IndexedTrackInfo {
        reloaded(&track_with_grids_log(grids))
    }

    /// The fact a plan writes for the user's grid at `first_beat_ms`.
    fn bg(first_beat_ms: i32) -> MusicValue {
        MusicValue::BeatGrid(plain_grid(first_beat_ms))
    }

    fn plain_grid(first_beat_ms: i32) -> music_facts::BeatGrid {
        music_facts::BeatGrid::new(first_beat_ms, music_facts::Bpm::from_u32(120).unwrap(), 4)
    }

    #[test]
    fn a_user_grid_plan_retracts_every_user_grid_and_asserts_without_a_method() {
        let track = track_with_grids(&[(100, false), (110, true), (120, true)]);
        let stick = music_facts::BeatGrid {
            method: Some(music_facts::GridMethod::RekordboxXml),
            ..plain_grid(130)
        };
        let plan = track
            .plan_user_grid(Some(stick), Some(plain_grid(120)))
            .unwrap();
        assert_eq!(plan.retract, vec![bg(110), bg(120)]);
        assert_eq!(plan.assert, vec![bg(130)], "the method is stripped");
    }

    #[test]
    fn a_user_grid_plan_is_refused_for_a_grid_that_changed() {
        let track = track_with_grids(&[(100, false)]);
        let refused = track.plan_user_grid(Some(plain_grid(5)), Some(plain_grid(99)));
        assert!(matches!(
            refused,
            Err(ProtocolError::GridChanged(now))
                if now.shown.is_some_and(|g| g.first_beat_ms == 100)
                    && now.by == Some(library_ipc_protocol::GridBy::Rekordbox)
        ));
        // Expecting no grid when there is one is as stale; so is the reverse.
        assert!(matches!(
            track.plan_user_grid(Some(plain_grid(5)), None),
            Err(ProtocolError::GridChanged(_))
        ));
        let bare = track_with_grids(&[]);
        assert!(matches!(
            bare.plan_user_grid(Some(plain_grid(5)), Some(plain_grid(5))),
            Err(ProtocolError::GridChanged(now)) if now.shown.is_none() && now.by.is_none()
        ));
    }

    #[test]
    fn a_grid_of_zero_beats_per_bar_is_not_a_grid_to_set() {
        let track = track_with_grids(&[(100, false)]);
        let none = music_facts::BeatGrid {
            beats_per_bar: 0,
            ..plain_grid(5)
        };
        assert!(matches!(
            track.plan_user_grid(Some(none), Some(plain_grid(100))),
            Err(ProtocolError::InvalidFact { .. })
        ));
    }

    #[test]
    fn the_shown_grid_and_its_author_come_together_or_not_at_all() {
        use library_ipc_protocol::GridBy;
        assert_eq!(track_with_grids(&[]).shown_grid(), (None, None));
        assert_eq!(track_with_grids(&[]).beat_grid_by(), None);
        let (grid, by) = track_with_grids(&[(100, false), (110, true)]).shown_grid();
        assert_eq!(
            (grid.map(|g| g.first_beat_ms), by),
            (Some(110), Some(GridBy::User))
        );
    }

    #[test]
    fn the_live_grids_of_an_author_are_distinct_and_the_track_info_carries_them() {
        use library_ipc_protocol::GridBy;
        // The same user grid asserted twice is one live grid; rekordbox's is its own base.
        let track = track_with_grids(&[(100, false), (110, true), (110, true)]);
        assert_eq!(track.live_grids_by(GridBy::User), vec![plain_grid(110)]);
        assert_eq!(track.latest_grid_by(GridBy::Other), None);
        let info = track_info(&track, &AlbumCovers::build(std::slice::from_ref(&track)));
        assert_eq!(info.beat_grid_by, Some(GridBy::User));
        assert_eq!(info.rekordbox_beat_grid.map(|g| g.first_beat_ms), Some(100));
        let bare = track_with_grids(&[]);
        let info = track_info(&bare, &AlbumCovers::build(std::slice::from_ref(&bare)));
        assert_eq!((info.beat_grid_by, info.rekordbox_beat_grid), (None, None));
    }

    #[test]
    fn a_user_grid_plan_for_a_track_with_no_grid_sets_one_and_refuses_a_revert() {
        let bare = track_with_grids(&[]);
        let plan = bare.plan_user_grid(Some(plain_grid(7)), None).unwrap();
        assert_eq!((plan.retract, plan.assert), (vec![], vec![bg(7)]));
        assert!(matches!(
            bare.plan_user_grid(None, None),
            Err(ProtocolError::NoGrid)
        ));
    }

    #[test]
    fn a_revert_is_the_retract_alone_and_is_refused_when_nothing_is_beneath() {
        let edited = track_with_grids(&[(100, false), (110, true)]);
        let plan = edited.plan_user_grid(None, Some(plain_grid(110))).unwrap();
        assert_eq!((plan.retract, plan.assert), (vec![bg(110)], vec![]));

        // Older grids were tagged User: reverting would leave the track with none.
        let only_user = track_with_grids(&[(100, true), (110, true)]);
        assert!(matches!(
            only_user.plan_user_grid(None, Some(plain_grid(110))),
            Err(ProtocolError::NothingBeneath)
        ));
        // Editing one is still fine: it replaces them.
        assert!(only_user
            .plan_user_grid(Some(plain_grid(5)), Some(plain_grid(110)))
            .is_ok());
    }

    /// The user's grid under a newer rekordbox one: the shown grid is rekordbox's, a revert
    /// still retracts the user's (so it cannot resurface), and the latest rekordbox grid is
    /// the import's base.
    #[test]
    fn a_user_grid_under_a_newer_rekordbox_grid_is_reverted_without_changing_what_shows() {
        use library_ipc_protocol::GridBy;
        let track = track_with_grids(&[(100, false), (110, true), (120, false)]);
        assert_eq!(track.beat_grid_by(), Some(GridBy::Rekordbox));
        assert_eq!(
            track
                .latest_grid_by(GridBy::Rekordbox)
                .map(|g| g.first_beat_ms),
            Some(120),
            "the latest, not the first"
        );
        let plan = track.plan_user_grid(None, Some(plain_grid(120))).unwrap();
        assert_eq!((plan.retract, plan.assert), (vec![bg(110)], vec![]));
    }

    // ---- Undo and redo of the user's grid (ADR-059 §6) ----------------------------

    /// A fact log of one track under rekordbox's grid (100 ms), as the node holds it.
    fn history_log() -> Vec<MusicFact> {
        track_with_grids_log(&[(100, false)])
    }

    fn track_with_grids_log(grids: &[(i32, bool)]) -> Vec<MusicFact> {
        let ingest = src("ingest", "1.0.0");
        let mut all = vec![
            assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
            assert_fact(
                "sha256:aabbcc",
                MusicValue::FilePath(PathBuf::from("x/y.flac")),
                1,
                &ingest,
            ),
        ];
        for (at, (ms, user)) in grids.iter().enumerate() {
            let source = FactSource::new("mdma", "1", if *user { "User" } else { "Rekordbox" });
            let method = (!user).then_some(music_facts::GridMethod::RekordboxStick);
            all.push(assert_fact(
                "sha256:aabbcc",
                grid_value(*ms, method),
                2 + at as u32,
                &source,
            ));
        }
        all
    }

    /// The track as a fresh projection of the log reads it: a reload, or another device.
    fn reloaded(log: &[MusicFact]) -> IndexedTrackInfo {
        project(log.to_vec()).tracks.remove(0)
    }

    /// The latest stamp of a log: what the next batch is stamped after, in seconds (the
    /// history tests' clock, which never runs out as days of a month do).
    fn last_stamp(log: &[MusicFact]) -> DateTime<Utc> {
        log.iter()
            .map(|f| *f.timestamp())
            .max()
            .expect("a log of the history tests has facts")
    }

    /// Append what a plan writes, in the order the library writes it: the asserts, the retracts
    /// and the mark are three batches, each stamped once and after the log (ADR-001 amendment
    /// (b)), as the library's ACID store stamps them.
    fn write_plan(log: &mut Vec<MusicFact>, plan: UserEdit) {
        let user = FactSource::new("mdma", "1", "User");
        let mut at = last_stamp(log);
        for (values, op) in [
            (plan.assert, Operation::Assert),
            (plan.retract, Operation::Retract),
            (plan.mark.into_iter().collect(), Operation::Assert),
        ] {
            if values.is_empty() {
                continue;
            }
            at += chrono::Duration::seconds(1);
            for value in values {
                log.push(Fact::new(
                    ContentHash::new("sha256:aabbcc"),
                    value,
                    at,
                    user.clone(),
                    op,
                ));
            }
        }
    }

    fn step_mark(step: library_ipc_protocol::GridStep, day: u32) -> MusicValue {
        MusicValue::UserGridStep(music_facts::GridStepMark { step, at: ts(day) })
    }

    fn edit_to(log: &mut Vec<MusicFact>, first_beat_ms: i32) {
        let track = reloaded(log);
        let plan = track
            .plan_user_grid(Some(plain_grid(first_beat_ms)), track.beat_grid)
            .unwrap();
        write_plan(log, plan);
    }

    fn step_log(
        log: &mut Vec<MusicFact>,
        step: library_ipc_protocol::GridStep,
    ) -> Result<(), ProtocolError> {
        let track = reloaded(log);
        // The mark's own time is the log's (a step of one kind is a fact of its own).
        let at = last_stamp(log) + chrono::Duration::seconds(1);
        let plan = track.plan_grid_step(
            step,
            track.beat_grid,
            track.shown_cues(),
            track.sections.as_ref(),
            at,
        )?;
        write_plan(log, plan);
        Ok(())
    }

    /// What a step plans for a client that shows what the track shows.
    fn plan_step(
        track: &IndexedTrackInfo,
        step: library_ipc_protocol::GridStep,
    ) -> Result<UserEdit, ProtocolError> {
        track.plan_grid_step(
            step,
            track.beat_grid,
            track.shown_cues(),
            track.sections.as_ref(),
            ts(20),
        )
    }

    fn shown_ms(log: &[MusicFact]) -> Option<i32> {
        reloaded(log).beat_grid.map(|g| g.first_beat_ms)
    }

    use library_ipc_protocol::GridStep::{Redo, Undo};

    #[test]
    fn the_user_grid_history_is_every_state_the_log_held() {
        let mut log = history_log();
        assert_eq!(state_grids(&reloaded(&log)), vec![]);
        edit_to(&mut log, 110);
        edit_to(&mut log, 120);
        edit_to(&mut log, 120);
        assert_eq!(
            state_grids(&reloaded(&log)),
            vec![Some(plain_grid(110)), Some(plain_grid(120))],
            "an edit is one state, and an edit that changes nothing writes none"
        );
        // A revert is a state too: no user grid.
        let track = reloaded(&log);
        write_plan(
            &mut log,
            track.plan_user_grid(None, track.beat_grid).unwrap(),
        );
        assert_eq!(state_grids(&reloaded(&log)).last(), Some(&None));
    }

    /// The grids of the states of a track's user grid history.
    fn state_grids(track: &IndexedTrackInfo) -> Vec<Option<music_facts::BeatGrid>> {
        track.editor_states.iter().map(|s| s.editor.grid).collect()
    }

    #[test]
    fn undoing_the_first_edit_brings_back_the_rekordbox_grid() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        assert_eq!(shown_ms(&log), Some(110));
        step_log(&mut log, Undo).unwrap();
        let track = reloaded(&log);
        assert_eq!(track.beat_grid.map(|g| g.first_beat_ms), Some(100));
        assert_eq!(
            track.beat_grid_by(),
            Some(library_ipc_protocol::GridBy::Rekordbox)
        );
        assert!(track
            .live_grids_by(library_ipc_protocol::GridBy::User)
            .is_empty());
    }

    #[test]
    fn undo_goes_back_as_many_edits_as_were_made_and_then_refuses() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        edit_to(&mut log, 120);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(110));
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(100));
        let before = log.len();
        assert!(matches!(
            step_log(&mut log, Undo),
            Err(ProtocolError::NothingToUndo)
        ));
        assert_eq!(log.len(), before, "a refusal writes nothing");
    }

    #[test]
    fn redo_goes_forward_again_as_far_as_was_undone() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        edit_to(&mut log, 120);
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
        step_log(&mut log, Undo).unwrap();
        step_log(&mut log, Undo).unwrap();
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_ms(&log), Some(110));
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_ms(&log), Some(120));
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
        // And it undoes again.
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(110));
    }

    #[test]
    fn a_new_edit_after_an_undo_clears_what_could_be_redone() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        edit_to(&mut log, 120);
        step_log(&mut log, Undo).unwrap();
        edit_to(&mut log, 130);
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
        step_log(&mut log, Undo).unwrap();
        assert_eq!(
            shown_ms(&log),
            Some(110),
            "the undone 120 is not in the way"
        );
    }

    #[test]
    fn a_revert_is_an_edit_that_undo_takes_back() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        edit_to(&mut log, 120);
        let track = reloaded(&log);
        write_plan(
            &mut log,
            track.plan_user_grid(None, track.beat_grid).unwrap(),
        );
        assert_eq!(shown_ms(&log), Some(100));
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(120));
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_ms(&log), Some(100));
    }

    /// The write of a revert of the only edit is the write of its undo, but the log tells them
    /// apart by the mark: a revert is an edit, so undo takes it back and there is no redo.
    #[test]
    fn a_revert_of_the_first_edit_is_an_edit_not_an_undo() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        let track = reloaded(&log);
        write_plan(
            &mut log,
            track.plan_user_grid(None, track.beat_grid).unwrap(),
        );
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(110));
    }

    /// One thing the user does to the grid: edit it to a first beat, revert, undo, redo.
    #[derive(Clone, Copy, Debug)]
    enum Op {
        Edit(i32),
        Revert,
        U,
        R,
    }
    use Op::{Edit, Revert, R, U};

    fn do_op(log: &mut Vec<MusicFact>, op: Op) {
        match op {
            Edit(ms) => edit_to(log, ms),
            Revert => {
                let track = reloaded(log);
                write_plan(log, track.plan_user_grid(None, track.beat_grid).unwrap());
            }
            U => step_log(log, Undo).unwrap(),
            R => step_log(log, Redo).unwrap(),
        }
    }

    /// The history cursor is read from the facts, not guessed from the grids: whatever the
    /// user did, the reloaded fold and the incrementally projected one say the same.
    #[rstest::rstest]
    // l l h u: the h writes what an undo would, but is an edit, so it is not mistaken for one
    #[case::edit_back_then_undo(&[Edit(110), Edit(111), Edit(112), Edit(111), U], 112, Some(Some(111)), Some(Some(111)))]
    #[case::edit_back_then_undo_twice(&[Edit(110), Edit(111), Edit(112), Edit(111), U, U], 111, Some(Some(110)), Some(Some(112)))]
    #[case::edit_back_undo_redo(&[Edit(110), Edit(111), Edit(112), Edit(111), U, R], 111, Some(Some(112)), None)]
    #[case::an_edit_after_an_undo_clears_redo(&[Edit(110), Edit(111), U, Edit(120)], 120, Some(Some(110)), None)]
    #[case::undo_of_the_only_edit(&[Edit(110), U], 100, None, Some(Some(110)))]
    #[case::revert_then_undo_restores(&[Edit(110), Revert, U], 110, Some(None), Some(None))]
    #[case::revert_undo_redo_is_none_again(&[Edit(110), Revert, U, R], 100, Some(Some(110)), None)]
    #[case::unmarked_a_b_a_undoes_to_b(&[Edit(110), Edit(111), Edit(110)], 110, Some(Some(111)), None)]
    #[case::unmarked_a_none_b_undoes_to_none(&[Edit(110), Revert, Edit(120)], 120, Some(None), None)]
    fn the_cursor_is_read_from_the_log(
        #[case] ops: &[Op],
        #[case] shown: i32,
        #[case] undo: Option<Option<i32>>,
        #[case] redo: Option<Option<i32>>,
    ) {
        let mut log = history_log();
        for op in ops {
            do_op(&mut log, *op);
        }
        let ms = |t: Option<Option<music_facts::BeatGrid>>| t.map(|g| g.map(|g| g.first_beat_ms));
        let fresh = reloaded(&log);
        let mut tracks = Vec::new();
        let mut positions = HashMap::new();
        let mut index = HashMap::new();
        for fact in &log {
            apply_fact(&mut tracks, &mut positions, &mut index, fact);
        }
        for track in [&fresh, &tracks[0]] {
            let steps = track.history_steps();
            assert_eq!(track.beat_grid.map(|g| g.first_beat_ms), Some(shown));
            let grids = |e: Option<UserEditor>| e.map(|e| e.grid);
            assert_eq!((ms(grids(steps.undo)), ms(grids(steps.redo))), (undo, redo));
        }
    }

    #[test]
    fn history_is_the_logs_so_a_fresh_fold_and_the_incremental_one_agree() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        edit_to(&mut log, 120);
        step_log(&mut log, Undo).unwrap();
        // The incremental fold, fact by fact, as the service applies them.
        let mut tracks = Vec::new();
        let mut positions = HashMap::new();
        let mut index = HashMap::new();
        for fact in &log {
            apply_fact(&mut tracks, &mut positions, &mut index, fact);
        }
        let fresh = reloaded(&log);
        assert_eq!(tracks[0].editor_states, fresh.editor_states);
        let step = Redo;
        assert_eq!(
            plan_step(&tracks[0], step).unwrap(),
            plan_step(&fresh, step).unwrap()
        );
    }

    #[test]
    fn a_step_names_the_grid_it_expects_and_is_refused_if_it_changed() {
        let mut log = history_log();
        edit_to(&mut log, 110);
        let track = reloaded(&log);
        for step in [Undo, Redo] {
            assert!(
                matches!(
                    track.plan_grid_step(step, Some(plain_grid(5)), track.shown_cues(), track.sections.as_ref(), ts(20)),
                    Err(ProtocolError::GridChanged(now))
                        if now.shown.is_some_and(|g| g.first_beat_ms == 110)
                ),
                "{step:?}"
            );
        }
    }

    #[test]
    fn a_track_nobody_edited_has_nothing_to_undo_or_redo() {
        let log = history_log();
        let track = reloaded(&log);
        assert!(matches!(
            plan_step(&track, Undo),
            Err(ProtocolError::NothingToUndo)
        ));
        assert!(matches!(
            plan_step(&track, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
    }

    #[test]
    fn undo_back_to_no_user_grid_is_refused_when_nothing_is_beneath() {
        // Only the user's grids exist (older imports were tagged User).
        let mut log = track_with_grids_log(&[(100, true)]);
        edit_to(&mut log, 110);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(100));
        assert!(matches!(
            step_log(&mut log, Undo),
            Err(ProtocolError::NothingBeneath)
        ));
    }

    /// An older import tagged User carries a method; the edits write grids without one. The
    /// history holds both as one state, so undo and redo do not toggle.
    #[test]
    fn a_user_grid_with_a_method_is_the_same_state_as_without_it() {
        let user = FactSource::new("mdma", "1", "User");
        let mut log = track_with_grids_log(&[]);
        log.push(assert_fact(
            "sha256:aabbcc",
            grid_value(100, Some(music_facts::GridMethod::RekordboxStick)),
            5,
            &user,
        ));
        edit_to(&mut log, 110);
        let states = state_grids(&reloaded(&log));
        assert_eq!(states, vec![Some(plain_grid(100)), Some(plain_grid(110))]);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(100));
        assert!(matches!(
            step_log(&mut log, Undo),
            Err(ProtocolError::NothingBeneath)
        ));
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_ms(&log), Some(110));
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
    }

    /// Edits written before the new-grid-first order (retract the old, then assert the new)
    /// leave a "no user grid" state between two edits: each state reads as an edit, so
    /// A, none, B, none, C undoes through the nones, the first of them a revert.
    #[test]
    fn edits_written_retract_first_each_read_as_an_edit() {
        let user = FactSource::new("mdma", "1", "User");
        let mut log = history_log();
        let mut previous: Option<i32> = None;
        for (at, ms) in [110, 120, 130].into_iter().enumerate() {
            let day = 10 + 2 * at as u32;
            if let Some(old) = previous {
                log.push(retract_fact(
                    "sha256:aabbcc",
                    grid_value(old, None),
                    day,
                    &user,
                ));
            }
            log.push(assert_fact(
                "sha256:aabbcc",
                grid_value(ms, None),
                day + 1,
                &user,
            ));
            previous = Some(ms);
        }
        let track = reloaded(&log);
        assert_eq!(
            state_grids(&track),
            vec![
                Some(plain_grid(110)),
                None,
                Some(plain_grid(120)),
                None,
                Some(plain_grid(130))
            ]
        );
        assert_eq!(
            track.history_steps(),
            HistorySteps {
                undo: Some(UserEditor::default()),
                redo: None
            }
        );
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(100), "the undo is a revert");
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_ms(&log), Some(120), "the older edits are in reach");
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_ms(&log), Some(100));
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_ms(&log), Some(130));
    }

    /// Facts written before the marks carry none: every state reads as an edit, with no
    /// guessing from the grids (A, A+1, A again undoes to A+1).
    #[test]
    fn a_history_without_marks_reads_as_edits() {
        let mut log = history_log();
        for ms in [110, 111, 110] {
            edit_to(&mut log, ms);
        }
        let track = reloaded(&log);
        assert!(track.editor_states.iter().all(|s| s.by == EditMove::Edit));
        assert_eq!(
            track.history_steps().undo.map(|e| e.grid),
            Some(Some(plain_grid(111)))
        );
    }

    /// A write cut between the grid facts of a step and its mark reads as an edit (the mark
    /// is written last: failing safe), and a mark with nothing before it, or a second one,
    /// changes nothing.
    #[test]
    fn a_step_cut_before_its_mark_reads_as_an_edit_and_a_stray_mark_is_inert() {
        let user = FactSource::new("mdma", "1", "User");
        let mut log = history_log();
        // A mark on an empty history.
        log.push(assert_fact("sha256:aabbcc", step_mark(Undo, 5), 5, &user));
        assert_eq!(reloaded(&log).editor_states, vec![]);
        edit_to(&mut log, 110);
        edit_to(&mut log, 111);
        let track = reloaded(&log);
        let plan = plan_step(&track, Undo).unwrap();
        let mut cut = log.clone();
        write_plan(
            &mut cut,
            UserEdit {
                mark: None,
                ..plan.clone()
            },
        );
        assert_eq!(shown_ms(&cut), Some(110));
        assert_eq!(
            reloaded(&cut).history_steps().undo.map(|e| e.grid),
            Some(Some(plain_grid(111))),
            "the cut step is an edit: its undo goes back to the grid it left"
        );
        assert_eq!(reloaded(&cut).history_steps().redo, None);
        // The mark twice: the same cursor as once.
        let mut once = log.clone();
        write_plan(&mut once, plan);
        let mut twice = once.clone();
        twice.push(assert_fact("sha256:aabbcc", step_mark(Undo, 9), 9, &user));
        assert_eq!(
            reloaded(&once).history_steps(),
            reloaded(&twice).history_steps()
        );
        assert_eq!(
            reloaded(&twice).history_steps().redo.map(|e| e.grid),
            Some(Some(plain_grid(111)))
        );
    }

    /// A retract of a mark (a merge retires the loser's marks with its other facts) does not
    /// relabel the history: only an assert of a mark does.
    #[test]
    fn a_retract_of_a_mark_leaves_the_history_as_it_was() {
        let user = FactSource::new("mdma", "1", "User");
        let mut log = history_log();
        edit_to(&mut log, 110);
        edit_to(&mut log, 111);
        step_log(&mut log, Undo).unwrap();
        edit_to(&mut log, 112);
        let before = reloaded(&log);
        let mark = log
            .iter()
            .find(|f| matches!(f.value(), MusicValue::UserGridStep(_)))
            .map(|f| f.value().clone())
            .unwrap();
        log.push(retract_fact("sha256:aabbcc", mark, 25, &user));
        let after = reloaded(&log);
        assert_eq!(after.editor_states, before.editor_states);
        assert_eq!(after.history_steps(), before.history_steps());
    }

    /// A stray undo mark relabels the first state, and never pops the "no user grid" base.
    #[test]
    fn a_stray_undo_mark_on_the_first_state_keeps_the_base() {
        let user = FactSource::new("mdma", "1", "User");
        let mut log = history_log();
        edit_to(&mut log, 110);
        log.push(assert_fact("sha256:aabbcc", step_mark(Undo, 26), 26, &user));
        let track = reloaded(&log);
        assert_eq!(
            track.editor_states[0].by,
            EditMove::Step(Undo),
            "the first state is relabelled"
        );
        assert_eq!(
            track.history_steps(),
            HistorySteps {
                undo: None,
                redo: None
            }
        );
    }

    /// A step's mark is the user's: the same mark from another source is not part of the history.
    #[test]
    fn a_mark_by_another_source_is_not_part_of_the_history() {
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let mut log = history_log();
        edit_to(&mut log, 110);
        log.push(assert_fact(
            "sha256:aabbcc",
            step_mark(Undo, 9),
            9,
            &rekordbox,
        ));
        assert!(reloaded(&log)
            .editor_states
            .iter()
            .all(|s| s.by == EditMove::Edit));
    }

    /// Whatever an import does to the grid, no state and no mark come of it between steps.
    #[test]
    fn rekordbox_grid_facts_between_steps_leave_the_cursor_where_it_was() {
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let mut log = history_log();
        edit_to(&mut log, 110);
        edit_to(&mut log, 111);
        step_log(&mut log, Undo).unwrap();
        let before = reloaded(&log);
        log.push(assert_fact(
            "sha256:aabbcc",
            grid_value(300, Some(music_facts::GridMethod::RekordboxStick)),
            21,
            &rekordbox,
        ));
        let after = reloaded(&log);
        assert_eq!(after.editor_states, before.editor_states);
        assert_eq!(after.history_steps(), before.history_steps());
    }

    /// A write that stopped between its assert and its retract leaves two user grids live: the
    /// new one shows and is one state; the next edit or undo leaves exactly one.
    #[test]
    fn a_half_done_write_shows_the_new_grid_and_the_next_write_cleans_up() {
        let user = FactSource::new("mdma", "1", "User");
        let mut log = history_log();
        edit_to(&mut log, 110);
        log.push(assert_fact(
            "sha256:aabbcc",
            grid_value(120, None),
            20,
            &user,
        ));
        let track = reloaded(&log);
        assert_eq!(track.beat_grid.map(|g| g.first_beat_ms), Some(120));
        assert_eq!(
            state_grids(&track),
            vec![Some(plain_grid(110)), Some(plain_grid(120))]
        );
        let live =
            |log: &[MusicFact]| reloaded(log).live_grids_by(library_ipc_protocol::GridBy::User);
        let mut edited = log.clone();
        edit_to(&mut edited, 130);
        assert_eq!(live(&edited), vec![plain_grid(130)]);
        let mut undone = log;
        step_log(&mut undone, Undo).unwrap();
        assert_eq!(live(&undone), vec![plain_grid(110)]);
        assert_eq!(shown_ms(&undone), Some(110));
    }

    /// A rekordbox import writes and retracts as the rekordbox source, which cannot cancel the
    /// user's grid (a different source), so it never adds a state to the history, not even for
    /// the very value the user holds.
    #[test]
    fn a_rekordbox_import_adds_no_state_to_the_users_history() {
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let mut log = history_log();
        edit_to(&mut log, 110);
        let before = reloaded(&log).editor_states;
        let stick = Some(music_facts::GridMethod::RekordboxStick);
        log.push(retract_fact(
            "sha256:aabbcc",
            grid_value(100, stick),
            20,
            &rekordbox,
        ));
        log.push(assert_fact(
            "sha256:aabbcc",
            grid_value(200, stick),
            21,
            &rekordbox,
        ));
        log.push(retract_fact(
            "sha256:aabbcc",
            grid_value(110, None),
            22,
            &rekordbox,
        ));
        let track = reloaded(&log);
        assert_eq!(track.editor_states, before);
        assert_eq!(
            track.live_grids_by(library_ipc_protocol::GridBy::User),
            vec![plain_grid(110)]
        );
    }

    /// A track whose rekordbox cues (at `cues` ms) sit under `grids`, oldest first, each
    /// rekordbox's or the user's (ADR-059 §3).
    fn track_with_cues(grids: &[(music_facts::BeatGrid, bool)], cues: &[u32]) -> IndexedTrackInfo {
        let ingest = src("ingest", "1.0.0");
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let mut all = vec![
            assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
            assert_fact(
                "sha256:aabbcc",
                MusicValue::FilePath(PathBuf::from("x/y.flac")),
                1,
                &ingest,
            ),
        ];
        for (at, ms) in cues.iter().enumerate() {
            all.push(assert_fact(
                "sha256:aabbcc",
                MusicValue::MemoryCue {
                    position_ms: *ms,
                    kind: music_facts::CueKind::Hot,
                    label: None,
                    index: Some(at as u8),
                },
                2,
                &rekordbox,
            ));
        }
        for (at, (grid, user)) in grids.iter().enumerate() {
            let source = if *user {
                FactSource::new("mdma", "1", "User")
            } else {
                rekordbox.clone()
            };
            all.push(assert_fact(
                "sha256:aabbcc",
                MusicValue::BeatGrid(*grid),
                10 + at as u32,
                &source,
            ));
        }
        project(all).tracks.remove(0)
    }

    fn shown_cue_ms(track: &IndexedTrackInfo) -> Vec<u32> {
        track_info(track, &AlbumCovers::build(std::slice::from_ref(track)))
            .memory_cues
            .iter()
            .map(|c| c.position_ms)
            .collect()
    }

    #[test]
    fn cues_are_exact_where_the_shown_grid_is_the_claimants() {
        let track = track_with_cues(&[(plain_grid(100), false)], &[1_070, 40, 1_100]);
        assert_eq!(shown_cue_ms(&track), vec![40, 1_070, 1_100]);
    }

    /// What an import restates: rekordbox's cues as claimed (raw, whatever the shown grid does
    /// to them) together with where they show, distinct; a cue of another source is not among
    /// them.
    #[test]
    fn the_track_info_carries_rekordboxs_cues_as_claimed_and_shown_and_no_one_elses() {
        let track = track_with_cues(
            &[(plain_grid(100), false), (plain_grid(130), true)],
            &[1_070, 2_000],
        );
        let info = track_info(&track, &AlbumCovers::build(std::slice::from_ref(&track)));
        assert_eq!(
            info.rekordbox_cues
                .iter()
                .map(|c| (c.claimed.position_ms, c.shown.position_ms))
                .collect::<Vec<_>>(),
            vec![(1_070, 1_100), (2_000, 2_030)],
            "raw as claimed, and as shown on the user's grid"
        );
        assert_eq!(shown_cue_ms(&track), vec![1_100, 2_030]);
        assert_eq!(
            track.live_cues_of(&library_ipc_protocol::user_fact_source("1")),
            vec![]
        );
        let bare = track_with_cues(&[], &[]);
        let info = track_info(&bare, &AlbumCovers::build(std::slice::from_ref(&bare)));
        assert!(info.rekordbox_cues.is_empty());
    }

    /// The claims an import restates are selected by the rule its retract cancels by: the same
    /// source (tool and origin), not just a rekordbox origin.
    #[test]
    fn a_cue_of_another_tool_with_the_rekordbox_origin_is_not_rekordboxs_claim() {
        let script = FactSource::new("script", "1", "Rekordbox");
        let track = project(vec![assert_fact(
            "sha256:aabbcc",
            MusicValue::MemoryCue {
                position_ms: 1_000,
                kind: music_facts::CueKind::Memory,
                label: None,
                index: None,
            },
            2,
            &script,
        )])
        .tracks
        .remove(0);
        let rekordbox = library_ipc_protocol::rekordbox_source("1");
        assert_eq!(track.live_cues_of(&rekordbox), vec![]);
        assert_eq!(track.claimed_cues_of(&rekordbox), vec![]);
        assert_eq!(track.live_cues_of(&script).len(), 1);
    }

    #[test]
    fn a_user_nudge_moves_every_cue_with_its_beat_and_keeps_its_offset() {
        let track = track_with_cues(
            &[(plain_grid(100), false), (plain_grid(130), true)],
            &[1_070, 1_100, 2_333],
        );
        assert_eq!(shown_cue_ms(&track), vec![1_100, 1_130, 2_363]);
        let back = track_with_cues(
            &[(plain_grid(100), false), (plain_grid(20), true)],
            &[1_070, 1_100],
        );
        assert_eq!(shown_cue_ms(&back), vec![990, 1_020]);
    }

    #[test]
    fn a_bar_or_phrase_start_does_not_move_a_cue() {
        let moved = music_facts::BeatGrid {
            beat_one: 3,
            ..plain_grid(100)
        };
        let track = track_with_cues(&[(plain_grid(100), false), (moved, true)], &[1_070]);
        assert_eq!(shown_cue_ms(&track), vec![1_070]);
    }

    #[test]
    fn a_cue_whose_claimant_has_no_grid_stays_where_it_is() {
        let track = track_with_cues(&[(plain_grid(130), true)], &[1_070]);
        assert_eq!(shown_cue_ms(&track), vec![1_070]);
        let bare = track_with_cues(&[], &[1_070]);
        assert_eq!(shown_cue_ms(&bare), vec![1_070]);
    }

    /// What an edit answers carries the cues as they show: after the edit, and in a refusal.
    #[test]
    fn a_grid_edits_answers_carry_the_cues_as_they_show() {
        let track = track_with_cues(
            &[(plain_grid(100), false), (plain_grid(130), true)],
            &[1_070],
        );
        let shown = track.shown_grid_and_cues();
        assert_eq!(shown.shown.map(|g| g.first_beat_ms), Some(130));
        assert_eq!(shown.cues[0].position_ms, 1_100);
        let Err(ProtocolError::GridChanged(now)) =
            track.plan_user_grid(Some(plain_grid(5)), Some(plain_grid(99)))
        else {
            panic!("a stale edit is refused");
        };
        assert_eq!(now.cues[0].position_ms, 1_100);
    }

    // ---- The user's hot cues (ADR-059 §3, ADR-067 C1) -----------------------------

    fn rekordbox() -> FactSource {
        FactSource::new("mdma", "1", "Rekordbox")
    }

    fn cue_info(position_ms: u32, kind: music_facts::CueKind, index: Option<u8>) -> CueInfo {
        CueInfo {
            position_ms,
            kind,
            label: None,
            index,
        }
    }

    fn hot(position_ms: u32, slot: u8) -> CueInfo {
        cue_info(position_ms, music_facts::CueKind::Hot, Some(slot))
    }

    /// A log of one track under rekordbox's grid (100 ms, 120 bpm: a beat is 500 ms) with
    /// rekordbox's hot cue A on beat 2 (1_100 ms).
    fn hot_cue_log() -> Vec<MusicFact> {
        let mut log = track_with_grids_log(&[(100, false)]);
        log.push(assert_fact(
            "sha256:aabbcc",
            hot_cue_at(1_100, 0),
            3,
            &rekordbox(),
        ));
        log
    }

    fn hot_cue_at(position_ms: u32, slot: u8) -> MusicValue {
        MusicValue::MemoryCue {
            position_ms,
            kind: music_facts::CueKind::Hot,
            label: None,
            index: Some(slot),
        }
    }

    fn shown_of(log: &[MusicFact]) -> Vec<CueInfo> {
        reloaded(log).shown_cues()
    }

    /// Set hot cue `slot` at `position_ms` the way the console does: seeing the cues shown.
    fn set_cue(log: &mut Vec<MusicFact>, slot: u8, position_ms: u32) -> Result<(), ProtocolError> {
        edit_cues(
            log,
            library_ipc_protocol::CueEdit::Hot(slot_of_n(slot)),
            position_ms,
        )
    }

    fn slot_of_n(n: u8) -> music_facts::HotSlot {
        music_facts::HotSlot::new(n).unwrap()
    }

    /// The scenario of the slice: a hot cue A set on a beat hides rekordbox's, follows its beat
    /// through grid edits and undo, and is still there after a reload.
    #[test]
    fn a_user_hot_cue_hides_rekordboxs_follows_its_beat_and_survives_a_reload() {
        let mut log = hot_cue_log();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0)]);
        set_cue(&mut log, 0, 3_100).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(3_100, 0)],
            "the user's A shows on its beat and rekordbox's A no longer shows"
        );
        edit_to(&mut log, 130);
        assert_eq!(
            shown_of(&log),
            vec![hot(3_130, 0)],
            "a nudge moves the cue with its beat"
        );
        step_log(&mut log, Undo).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(3_100, 0)],
            "and so does an undo of the grid"
        );
        let again = reloaded(&log);
        assert_eq!(again.shown_cues(), vec![hot(3_100, 0)]);
    }

    #[test]
    fn a_cue_sits_on_the_beat_nearest_the_position_and_follows_a_bar_start() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 1, 3_240).unwrap();
        assert_eq!(shown_of(&log).last(), Some(&hot(3_100, 1)));
        let track = reloaded(&log);
        let moved = music_facts::BeatGrid {
            beat_one: 3,
            ..plain_grid(100)
        };
        let plan = track.plan_user_grid(Some(moved), track.beat_grid).unwrap();
        write_plan(&mut log, plan);
        assert_eq!(
            shown_of(&log).last(),
            Some(&hot(3_100, 1)),
            "bar starts move no cue"
        );
    }

    #[test]
    fn setting_a_slot_replaces_the_users_cue_in_it_and_leaves_the_other_slots() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 1, 2_100).unwrap();
        set_cue(&mut log, 0, 3_100).unwrap();
        set_cue(&mut log, 0, 4_100).unwrap();
        let track = reloaded(&log);
        assert_eq!(track.shown_cues(), vec![hot(2_100, 1), hot(4_100, 0)]);
        let live: Vec<_> = track
            .provenance
            .iter()
            .filter(|(v, _)| matches!(v, MusicValue::CueOnBeat { .. }))
            .collect();
        assert_eq!(live.len(), 2, "the replaced cue is retracted, not kept");
    }

    #[test]
    fn the_users_cues_on_beats_are_counted_and_rekordboxs_are_not() {
        let mut log = hot_cue_log(); // one rekordbox hot cue, in ms
                                     // a cue on a beat that is not the user's (another source wrote it): not counted
        log.push(assert_fact(
            "sha256:aabbcc",
            MusicValue::CueOnBeat {
                beat: 4,
                kind: music_facts::CueKind::Memory,
                label: None,
                index: None,
                loop_beats: None,
                offset_ms: 0,
                loop_end_offset_ms: 0,
            },
            4,
            &rekordbox(),
        ));
        assert_eq!(reloaded(&log).user_cues_on_beat(), 0);
        set_cue(&mut log, 1, 2_100).unwrap();
        set_cue(&mut log, 2, 3_100).unwrap();
        let track = reloaded(&log);
        assert_eq!(track.user_cues_on_beat(), 2);
        let info = track_info(&track, &AlbumCovers::build(std::slice::from_ref(&track)));
        // measured, so known even when zero
        assert_eq!(info.user_cues_on_beat, Some(2));
    }

    #[test]
    fn setting_the_cue_that_is_already_there_writes_nothing() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        let track = reloaded(&log);
        let plan = track
            .plan_user_cue(hot_edit(0), 3_080, track.shown_cues())
            .unwrap();
        assert_eq!((plan.assert, plan.retract), (vec![], vec![]));
    }

    /// S6: the slot looked empty when the browser saw it, and the grid was nudged before the set
    /// arrived: the cue is placed on the nearest beat of the grid shown now.
    #[test]
    fn a_cue_set_after_the_grid_moved_lands_on_the_nearest_beat_of_the_grid_shown_now() {
        let mut log = history_log(); // rekordbox grid at 100 ms, 500 ms a beat, no cues
        assert_eq!(shown_of(&log), vec![]);
        edit_to(&mut log, 330); // the user's nudge: beats at 330, 830, 1 330, ...
        set_cue(&mut log, 2, 1_100).unwrap();
        // 1 100 ms is nearest to beat 2 of the grid now (1 330 ms), not to beat 2 of the old
        // one (1 100 ms): a cue is placed by audio time and snapped to the grid shown.
        assert_eq!(shown_of(&log), vec![hot(1_330, 2)]);
    }

    /// S2: a cue is never placed on a beat before the track: `ma` at 0 ms with beat 0 at 300 ms
    /// lands on beat 0 (not on beat -1, which the nearest beat to 0 ms would be).
    #[test]
    fn a_cue_at_the_start_lands_on_the_first_beat_of_the_track() {
        let mut log = track_with_grids_log(&[(300, false)]);
        set_cue(&mut log, 0, 0).unwrap();
        assert_eq!(shown_of(&log), vec![hot(300, 0)]);
        let track = reloaded(&log);
        assert!(track
            .provenance
            .iter()
            .any(|(v, _)| matches!(v, MusicValue::CueOnBeat { beat: 0, .. })));
    }

    #[test]
    fn memory_cues_and_other_slots_of_other_sources_all_show() {
        let mut log = hot_cue_log();
        log.push(assert_fact(
            "sha256:aabbcc",
            hot_cue_at(1_600, 1),
            4,
            &rekordbox(),
        ));
        log.push(assert_fact(
            "sha256:aabbcc",
            MusicValue::MemoryCue {
                position_ms: 600,
                kind: music_facts::CueKind::Memory,
                label: None,
                index: None,
            },
            5,
            &rekordbox(),
        ));
        set_cue(&mut log, 0, 3_100).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![
                cue_info(600, music_facts::CueKind::Memory, None),
                hot(1_600, 1),
                hot(3_100, 0)
            ]
        );
    }

    /// What a refused cue edit says shows now: the grid and the cues (the refusal is `CueChanged`).
    fn refused_as_changed(
        result: Result<UserEdit, ProtocolError>,
    ) -> (Option<music_facts::BeatGrid>, Vec<CueInfo>) {
        match result {
            Err(ProtocolError::CueChanged(now)) => (now.shown, now.cues),
            other => panic!("a stale view is refused, not {other:?}"),
        }
    }

    #[test]
    fn a_cue_set_against_a_stale_view_of_its_slot_is_refused_with_what_shows() {
        let track = reloaded(&hot_cue_log());
        for stale in [
            vec![],
            vec![hot(1_000, 0)],
            vec![cue_info(1_100, music_facts::CueKind::Hot, Some(1))],
            vec![hot(1_100, 0), hot(1_100, 0)],
        ] {
            let (shown, cues) = refused_as_changed(track.plan_user_cue(hot_edit(0), 3_100, stale));
            assert_eq!(shown.map(|g| g.first_beat_ms), Some(100));
            assert_eq!(cues, vec![hot(1_100, 0)]);
        }
        // The cues as shown pass, whichever slot is set and in any order.
        assert!(track
            .plan_user_cue(hot_edit(5), 3_100, track.shown_cues())
            .is_ok());
    }

    /// One compare-and-set for every edit: a grid moved under the browser is a changed cue
    /// (its cues show elsewhere now), whatever beat the edit is on.
    #[test]
    fn a_grid_moved_under_the_browser_is_a_changed_cue() {
        let mut log = hot_cue_log();
        let seen = shown_of(&log);
        edit_to(&mut log, 130);
        let track = reloaded(&log);
        for edit in [hot_edit(1), library_ipc_protocol::CueEdit::Memory, DELETE] {
            assert!(matches!(
                track.plan_user_cue(edit, 3_100, seen.clone()),
                Err(ProtocolError::CueChanged(_))
            ));
        }
    }

    /// `dd`: every cue of the user's on the beat.
    const DELETE: library_ipc_protocol::CueEdit =
        library_ipc_protocol::CueEdit::Delete(library_ipc_protocol::DeleteTarget::OnBeat);

    fn hot_edit(slot: u8) -> library_ipc_protocol::CueEdit {
        library_ipc_protocol::CueEdit::Hot(slot_of_n(slot))
    }

    #[test]
    fn a_cue_needs_a_grid_and_a_slot_from_a_to_h() {
        let bare = track_of(&[]);
        assert!(matches!(
            bare.plan_user_cue(hot_edit(0), 1_000, vec![]),
            Err(ProtocolError::NoGrid)
        ));
        let track = reloaded(&hot_cue_log());
        assert!(track
            .plan_user_cue(hot_edit(7), 1_000, track.shown_cues())
            .is_ok());
        // There is no slot past H to ask for: it does not parse (music_facts::HotSlot).
        assert!(music_facts::HotSlot::new(8).is_none());
    }

    fn user_cue_on_beat(
        beat: i32,
        kind: music_facts::CueKind,
        label: Option<&str>,
        index: Option<u8>,
    ) -> MusicValue {
        MusicValue::CueOnBeat {
            beat,
            kind,
            label: label.map(str::to_owned),
            index,
            loop_beats: None,
            offset_ms: 0,
            loop_end_offset_ms: 0,
        }
    }

    #[test]
    fn a_user_memory_cue_shows_with_its_label_on_its_beat_and_is_no_slot() {
        let mut log = hot_cue_log();
        let user = FactSource::new("mdma", "1", "User");
        // A memory cue carrying a hot index is still no slot's: it replaces nothing, and
        // neither does a second memory cue on another beat.
        for (at, value) in [
            user_cue_on_beat(2, music_facts::CueKind::Memory, Some("drop"), Some(0)),
            user_cue_on_beat(4, music_facts::CueKind::Memory, None, None),
        ]
        .into_iter()
        .enumerate()
        {
            log.push(assert_fact("sha256:aabbcc", value, 10 + at as u32, &user));
        }
        let shown = shown_of(&log);
        assert_eq!(
            shown,
            vec![
                CueInfo {
                    label: Some("drop".to_owned()),
                    ..cue_info(1_100, music_facts::CueKind::Memory, Some(0))
                },
                hot(1_100, 0),
                cue_info(2_100, music_facts::CueKind::Memory, None),
            ],
            "rekordbox's A stays: a user memory cue is not in its slot"
        );
        // Setting hot cue A afterwards retracts no memory cue.
        set_cue(&mut log, 0, 3_100).unwrap();
        assert_eq!(shown_of(&log).len(), 3);
    }

    #[test]
    fn a_cue_on_beat_of_another_source_is_no_cue_of_the_user() {
        let mut log = hot_cue_log();
        log.push(assert_fact(
            "sha256:aabbcc",
            user_cue_on_beat(4, music_facts::CueKind::Hot, None, Some(0)),
            10,
            &rekordbox(),
        ));
        let track = reloaded(&log);
        assert_eq!(track.shown_cues(), vec![hot(1_100, 0)]);
        let plan = track.plan_user_cue(hot_edit(0), 3_100, track.shown_cues());
        assert_eq!(
            plan.unwrap().retract,
            vec![],
            "another source's cue is not the user's to retract"
        );
    }

    #[test]
    fn a_user_cue_whose_beat_a_later_grid_edit_puts_before_the_track_shows_at_0() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 3, 500).unwrap(); // beat 1 of the grid at 100 ms (600 ms)
        edit_to(&mut log, -900); // beat 1 is now at -400 ms
        assert_eq!(shown_of(&log).first(), Some(&hot(0, 3)));
    }

    #[test]
    fn a_grid_without_beats_per_bar_shows_cues_as_claimed_and_takes_no_cue() {
        let mut log = hot_cue_log();
        let user = FactSource::new("mdma", "1", "User");
        let broken = music_facts::BeatGrid::new(100, music_facts::Bpm::from_u32(120).unwrap(), 0);
        log.push(assert_fact(
            "sha256:aabbcc",
            MusicValue::BeatGrid(broken),
            10,
            &user,
        ));
        log.push(assert_fact(
            "sha256:aabbcc",
            user_cue_on_beat(4, music_facts::CueKind::Hot, None, Some(0)),
            11,
            &user,
        ));
        let track = reloaded(&log);
        assert_eq!(track.shown_cues(), vec![hot(1_100, 0)]);
        assert!(matches!(
            track.plan_user_cue(hot_edit(0), 3_100, track.shown_cues()),
            Err(ProtocolError::InvalidFact { .. })
        ));
    }

    /// An import restates rekordbox's cues (ADR-059 §5): its claim stays in the log, and the
    /// user's cue is neither among the claims it restates nor hidden by the restatement.
    #[test]
    fn a_reimport_of_rekordboxs_cues_leaves_the_users_cue_showing() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        let rb = rekordbox();
        log.push(retract_fact("sha256:aabbcc", hot_cue_at(1_100, 0), 20, &rb));
        log.push(assert_fact("sha256:aabbcc", hot_cue_at(1_600, 0), 21, &rb));
        let track = reloaded(&log);
        assert_eq!(track.shown_cues(), vec![hot(3_100, 0)]);
        let claims: Vec<u32> = track
            .claimed_cues_of(&library_ipc_protocol::rekordbox_source("1"))
            .iter()
            .map(|c| c.claimed.position_ms)
            .collect();
        assert_eq!(claims, vec![1_600], "only rekordbox's own claims");
        assert_eq!(
            track.live_cues_of(&FactSource::new("mdma", "1", "User")),
            vec![]
        );
    }

    // ---- The user's memory cues and deleting cues (ADR-059 §3, ADR-067 C2) -------

    /// `mm` or `d` the way the console does: seeing the cues that show now.
    fn edit_cues(
        log: &mut Vec<MusicFact>,
        edit: library_ipc_protocol::CueEdit,
        position_ms: u32,
    ) -> Result<(), ProtocolError> {
        let track = reloaded(log);
        let seen = track.shown_cues();
        let plan = track.plan_user_cue(edit, position_ms, seen)?;
        write_plan(log, plan);
        Ok(())
    }

    fn memory(position_ms: u32) -> CueInfo {
        cue_info(position_ms, music_facts::CueKind::Memory, None)
    }

    #[test]
    fn a_memory_cue_sits_on_the_beat_nearest_the_cursor_and_a_second_one_writes_nothing() {
        use library_ipc_protocol::CueEdit::Memory;
        let mut log = hot_cue_log();
        edit_cues(&mut log, Memory, 3_240).unwrap();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0), memory(3_100)]);
        let track = reloaded(&log);
        let again = track
            .plan_user_cue(Memory, 3_000, track.shown_cues())
            .unwrap();
        assert_eq!((again.assert, again.retract), (vec![], vec![]));
        // It follows its beat when the grid moves, and never sits before the track.
        edit_to(&mut log, 130);
        assert_eq!(shown_of(&log).last(), Some(&memory(3_130)));
        let mut early = track_with_grids_log(&[(300, false)]);
        edit_cues(&mut early, Memory, 0).unwrap();
        assert_eq!(shown_of(&early), vec![memory(300)]);
    }

    #[test]
    fn a_memory_cue_does_not_replace_a_hot_cue_or_another_memory_cue() {
        use library_ipc_protocol::CueEdit::Memory;
        let mut log = hot_cue_log();
        set_cue(&mut log, 1, 3_100).unwrap();
        edit_cues(&mut log, Memory, 3_100).unwrap();
        edit_cues(&mut log, Memory, 2_100).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(1_100, 0), memory(2_100), memory(3_100), hot(3_100, 1)]
        );
    }

    #[test]
    fn delete_removes_the_users_cues_on_the_beat_and_nothing_else() {
        use library_ipc_protocol::CueEdit::Memory;
        let mut log = hot_cue_log(); // rekordbox's A on beat 2 (1 100 ms)
        set_cue(&mut log, 1, 1_100).unwrap();
        edit_cues(&mut log, Memory, 1_100).unwrap();
        set_cue(&mut log, 2, 3_100).unwrap();
        assert_eq!(shown_of(&log).len(), 4);
        edit_cues(&mut log, DELETE, 1_130).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(1_100, 0), hot(3_100, 2)],
            "rekordbox's cue and the user's other beats stay"
        );
        let live = reloaded(&log)
            .provenance
            .iter()
            .filter(|(v, _)| matches!(v, MusicValue::CueOnBeat { .. }))
            .count();
        assert_eq!(live, 1, "retracted, not hidden");
    }

    #[test]
    fn delete_on_a_beat_with_no_cue_of_the_users_is_refused_and_writes_nothing() {
        let log = hot_cue_log();
        let track = reloaded(&log);
        // Rekordbox's cue is on that beat: it is not the user's to delete.
        assert!(matches!(
            track.plan_user_cue(DELETE, 1_100, track.shown_cues()),
            Err(ProtocolError::NoCueHere)
        ));
    }

    #[test]
    fn a_cue_edit_against_a_stale_view_of_its_beat_is_refused_with_what_shows() {
        use library_ipc_protocol::CueEdit::Memory;
        let mut log = hot_cue_log();
        edit_cues(&mut log, Memory, 3_100).unwrap();
        let track = reloaded(&log);
        use library_ipc_protocol::DeleteTarget;
        // Every edit, every delete target: one compare-and-set.
        for edit in [
            Memory,
            DELETE,
            delete_of(DeleteTarget::Memory),
            delete_of(DeleteTarget::Hot(slot_of_n(0))),
        ] {
            // The browser saw nothing on that beat; another client set a cue there.
            let seen = vec![hot(1_100, 0)];
            let (shown, cues) = refused_as_changed(track.plan_user_cue(edit, 3_100, seen));
            assert_eq!(shown.map(|g| g.first_beat_ms), Some(100));
            assert_eq!(cues, vec![hot(1_100, 0), memory(3_100)]);
        }
        // The cues as shown pass, in any order.
        let mut fresh = track.shown_cues();
        fresh.reverse();
        assert!(track.plan_user_cue(DELETE, 3_100, fresh).is_ok());
    }

    // ---- The user's loops (#250) -----------------------------------------------------

    fn looped(position_ms: u32, length_ms: u32, index: Option<u8>) -> CueInfo {
        cue_info(position_ms, music_facts::CueKind::Loop { length_ms }, index)
    }

    /// `mm` or `ma`-`mh` on a selection: a loop to `to_ms`, in `slot` for a hot loop.
    fn loop_edit(slot: Option<u8>, to_ms: u32) -> library_ipc_protocol::CueEdit {
        library_ipc_protocol::CueEdit::Loop {
            slot: slot.map(slot_of_n),
            to_ms,
        }
    }

    /// The user's `CueOnBeat` facts that are live, as stored.
    fn live_on_beat(log: &[MusicFact]) -> Vec<MusicValue> {
        reloaded(log)
            .provenance
            .into_iter()
            .filter_map(|(v, _)| matches!(v, MusicValue::CueOnBeat { .. }).then_some(v))
            .collect()
    }

    fn beats(n: u16) -> Option<std::num::NonZeroU16> {
        std::num::NonZeroU16::new(n)
    }

    /// `mm` on a selection: a memory loop from its start beat for its beats, shown as a loop of
    /// the grid's milliseconds, either way round; the same loop again writes nothing.
    #[test]
    fn a_memory_loop_spans_its_beats_either_way_round_and_a_second_one_writes_nothing() {
        let mut log = hot_cue_log(); // a beat every 500 ms from 100 ms
        edit_cues(&mut log, loop_edit(None, 5_080), 3_120).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(1_100, 0), looped(3_100, 2_000, None)]
        );
        assert_eq!(
            live_on_beat(&log),
            vec![MusicValue::CueOnBeat {
                beat: 6,
                kind: music_facts::CueKind::Memory,
                label: None,
                index: None,
                loop_beats: beats(4),
                offset_ms: 0,
                loop_end_offset_ms: 0,
            }],
            "a memory loop is a memory cue with its length in beats"
        );
        let track = reloaded(&log);
        let again = track
            .plan_user_cue(loop_edit(None, 3_100), 5_100, track.shown_cues())
            .unwrap();
        assert_eq!((again.assert, again.retract), (vec![], vec![]));
        // A memory cue on its start beat is another cue, and so is a loop of another length.
        edit_cues(&mut log, library_ipc_protocol::CueEdit::Memory, 3_100).unwrap();
        edit_cues(&mut log, loop_edit(None, 4_100), 3_100).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![
                hot(1_100, 0),
                memory(3_100),
                looped(3_100, 1_000, None),
                looped(3_100, 2_000, None)
            ]
        );
    }

    /// `ma` on a selection: a hot loop holds its slot as a hot cue does: it hides rekordbox's A,
    /// and a hot cue set in A later replaces it.
    #[test]
    fn a_hot_loop_holds_its_slot() {
        let mut log = hot_cue_log(); // rekordbox's hot cue A at 1 100 ms
        edit_cues(&mut log, loop_edit(Some(0), 5_100), 3_100).unwrap();
        assert_eq!(shown_of(&log), vec![looped(3_100, 2_000, Some(0))]);
        assert_eq!(
            live_on_beat(&log),
            vec![MusicValue::CueOnBeat {
                beat: 6,
                kind: music_facts::CueKind::Hot,
                label: None,
                index: Some(0),
                loop_beats: beats(4),
                offset_ms: 0,
                loop_end_offset_ms: 0,
            }]
        );
        set_cue(&mut log, 0, 4_100).unwrap();
        assert_eq!(shown_of(&log), vec![hot(4_100, 0)]);
        assert_eq!(
            live_on_beat(&log).len(),
            1,
            "the loop is retracted with its slot"
        );
        // And a hot loop replaces a hot cue in its slot.
        edit_cues(&mut log, loop_edit(Some(0), 1_100), 2_100).unwrap();
        assert_eq!(shown_of(&log), vec![looped(1_100, 1_000, Some(0))]);
        assert_eq!(live_on_beat(&log).len(), 1);
    }

    /// Rekordbox's hot loops carry their pad (`Num`, choice 4): a user cue in that slot hides
    /// one, and a user hot loop hides rekordbox's hot cue; its memory loops hold no slot.
    #[test]
    fn an_imported_hot_loop_is_in_its_slot_and_a_memory_loop_in_none() {
        let mut log = hot_cue_log(); // rekordbox's hot cue A at 1 100 ms
        for (at, (position_ms, index)) in [(1_600, Some(1)), (2_100, None)].into_iter().enumerate()
        {
            log.push(assert_fact(
                "sha256:aabbcc",
                MusicValue::MemoryCue {
                    position_ms,
                    kind: music_facts::CueKind::Loop { length_ms: 1_000 },
                    label: None,
                    index,
                },
                4 + at as u32,
                &rekordbox(),
            ));
        }
        set_cue(&mut log, 1, 3_100).unwrap();
        edit_cues(&mut log, loop_edit(Some(0), 4_100), 3_100).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![
                looped(2_100, 1_000, None),
                hot(3_100, 1),
                looped(3_100, 1_000, Some(0))
            ]
        );
    }

    /// A selection of no beats is no loop: refused, nothing written.
    #[test]
    fn a_loop_of_no_beats_is_refused() {
        let log = hot_cue_log();
        let track = reloaded(&log);
        for slot in [None, Some(0)] {
            // 3 100 and 3 300 ms are both nearest beat 6.
            assert!(matches!(
                track.plan_user_cue(loop_edit(slot, 3_300), 3_100, track.shown_cues()),
                Err(ProtocolError::EmptyLoop)
            ));
        }
        // A stale view is refused first, as for every edit.
        assert!(matches!(
            track.plan_user_cue(loop_edit(None, 3_100), 3_100, vec![]),
            Err(ProtocolError::CueChanged(_))
        ));
    }

    /// A loop's length is a `u16` of beats: one beat more is refused, nothing written.
    #[test]
    fn a_loop_longer_than_u16_max_beats_is_refused() {
        let track = reloaded(&hot_cue_log()); // beat 0 at 100 ms, 500 ms a beat
        let beat_ms = |n: u32| 100 + n * 500;
        assert!(matches!(
            track.plan_user_cue(
                loop_edit(None, beat_ms(u32::from(u16::MAX) + 1)),
                100,
                track.shown_cues()
            ),
            Err(ProtocolError::InvalidFact { .. })
        ));
        let longest = track
            .plan_user_cue(
                loop_edit(None, beat_ms(u32::from(u16::MAX))),
                100,
                track.shown_cues(),
            )
            .unwrap();
        assert!(matches!(
            longest.assert.as_slice(),
            [MusicValue::CueOnBeat { loop_beats: Some(n), .. }] if n.get() == u16::MAX
        ));
    }

    /// A grid edit that puts a loop's start before the track clamps the start at 0 ms and keeps
    /// its end on its end beat; a loop wholly before the track has no length left.
    #[test]
    fn a_loop_whose_start_moves_before_the_track_keeps_its_end_beat() {
        let mut log = hot_cue_log();
        edit_cues(&mut log, loop_edit(None, 2_600), 600).unwrap(); // beats 1 to 5
        let mut early = log.clone();
        edit_to(&mut early, -900); // beat 1 at -400 ms, beat 5 at 1 600 ms
        assert_eq!(shown_of(&early).first(), Some(&looped(0, 1_600, None)));
        edit_to(&mut log, -2_900); // beat 5 at -400 ms too
                                   // Rekordbox's A is clamped at 0 ms as well, and a hot cue shows before a loop there.
        assert_eq!(shown_of(&log)[..2], [hot(0, 0), looped(0, 0, None)]);
    }

    /// A loop is on beats (ADR-067 §3): a nudge moves it whole, a tempo edit changes its
    /// milliseconds, and an undo takes both back.
    #[test]
    fn a_loop_follows_its_beats_through_grid_edits() {
        let mut log = hot_cue_log();
        edit_cues(&mut log, loop_edit(Some(2), 5_100), 3_100).unwrap();
        edit_to(&mut log, 130);
        assert_eq!(shown_of(&log).last(), Some(&looped(3_130, 2_000, Some(2))));
        let track = reloaded(&log);
        let faster = music_facts::BeatGrid::new(130, music_facts::Bpm::from_u32(240).unwrap(), 4);
        write_plan(
            &mut log,
            track.plan_user_grid(Some(faster), track.beat_grid).unwrap(),
        );
        // Beat 6 at 130 + 6 * 250 ms, four beats of 250 ms.
        assert_eq!(shown_of(&log).last(), Some(&looped(1_630, 1_000, Some(2))));
        step_log(&mut log, Undo).unwrap();
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_of(&log).last(), Some(&looped(3_100, 2_000, Some(2))));
    }

    /// `seen` compares a loop's end (its length): a browser showing a loop elsewhere, or of
    /// another length, is refused with what shows; the loop as shown passes.
    #[test]
    fn the_compare_includes_a_loops_end() {
        let mut log = hot_cue_log();
        log.push(assert_fact(
            "sha256:aabbcc",
            MusicValue::MemoryCue {
                position_ms: 600,
                kind: music_facts::CueKind::Loop { length_ms: 500 },
                label: None,
                index: None,
            },
            4,
            &rekordbox(),
        ));
        edit_cues(&mut log, loop_edit(None, 5_100), 3_100).unwrap();
        let track = reloaded(&log);
        let shown = track.shown_cues();
        let with_length = |at: u32, length_ms| {
            shown
                .iter()
                .map(|c| {
                    if c.position_ms == at {
                        looped(at, length_ms, None)
                    } else {
                        c.clone()
                    }
                })
                .collect::<Vec<_>>()
        };
        for stale in [
            with_length(600, 0),
            with_length(600, 501),
            with_length(3_100, 1_500),
        ] {
            let (_, cues) = refused_as_changed(track.plan_user_cue(DELETE, 3_100, stale));
            assert_eq!(cues, shown);
        }
        assert!(track.plan_user_cue(DELETE, 3_100, shown.clone()).is_ok());

        // A tempo edit under the browser changes the loop's end, not its start.
        let faster = music_facts::BeatGrid::new(100, music_facts::Bpm::from_u32(240).unwrap(), 4);
        let mut moved = log.clone();
        write_plan(
            &mut moved,
            track.plan_user_grid(Some(faster), track.beat_grid).unwrap(),
        );
        assert!(matches!(
            reloaded(&moved).plan_user_cue(library_ipc_protocol::CueEdit::Memory, 100, shown),
            Err(ProtocolError::CueChanged(_))
        ));
    }

    /// `dm` on a memory loop's start deletes it, `dA`-`dH` a hot loop wherever it is and `dd`
    /// either on its start beat; `u` puts each back.
    #[test]
    fn loops_are_deleted_as_cues_are_and_undo_puts_them_back() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = hot_cue_log();
        edit_cues(&mut log, loop_edit(None, 5_100), 3_100).unwrap();
        edit_cues(&mut log, loop_edit(Some(1), 4_100), 2_100).unwrap();
        let both = shown_of(&log);
        assert_eq!(both.len(), 3);

        edit_cues(&mut log, delete_of(DeleteTarget::Memory), 3_100).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(1_100, 0), looped(2_100, 2_000, Some(1))]
        );
        // `dm` takes no hot loop: it goes with its slot.
        assert!(matches!(
            edit_cues(&mut log, delete_of(DeleteTarget::Memory), 2_100),
            Err(ProtocolError::NoCueHere)
        ));
        edit_cues(&mut log, delete_of(DeleteTarget::Hot(slot_of_n(1))), 0).unwrap();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0)]);
        assert!(live_on_beat(&log).is_empty());

        step_log(&mut log, Undo).unwrap();
        step_log(&mut log, Undo).unwrap();
        let mut restored = shown_of(&log);
        let mut want = both.clone();
        restored.sort_by_key(|c| (c.position_ms, c.index));
        want.sort_by_key(|c| (c.position_ms, c.index));
        assert_eq!(restored, want);

        edit_cues(&mut log, DELETE, 2_100).unwrap();
        edit_cues(&mut log, DELETE, 3_100).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(1_100, 0)],
            "`dd` on their start beats"
        );
    }

    /// Deleting the user's hot cue shows the claim it hid again; and it clears the slot of the
    /// user's older cues too, so a set cut between its write and its retract cannot resurrect one.
    #[test]
    fn delete_shows_the_hidden_claim_again_and_leaves_no_older_cue_of_the_slot() {
        let mut log = hot_cue_log(); // rekordbox's A at 1 100
        set_cue(&mut log, 0, 3_100).unwrap();
        assert_eq!(shown_of(&log), vec![hot(3_100, 0)]);
        edit_cues(&mut log, DELETE, 3_100).unwrap();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0)], "rekordbox's A shows");

        // Two live user A cues, on beats 3 and 6 (a set cut before its retract).
        let mut cut = hot_cue_log();
        let user = FactSource::new("mdma", "1", "User");
        for (at, beat) in [(10, 3), (11, 6)] {
            cut.push(assert_fact(
                "sha256:aabbcc",
                user_cue_on_beat(beat, music_facts::CueKind::Hot, None, Some(0)),
                at,
                &user,
            ));
        }
        assert_eq!(shown_of(&cut), vec![hot(3_100, 0)]);
        edit_cues(&mut cut, DELETE, 3_100).unwrap();
        assert_eq!(shown_of(&cut), vec![hot(1_100, 0)], "no older A comes back");
        assert!(!reloaded(&cut)
            .provenance
            .iter()
            .any(|(v, _)| matches!(v, MusicValue::CueOnBeat { .. })));
    }

    /// What is on a beat is what shows: `d` on the beat of a hidden older cue deletes nothing.
    #[test]
    fn delete_on_the_beat_of_a_hidden_older_cue_is_refused_and_keeps_the_shown_one() {
        let mut log = hot_cue_log();
        let user = FactSource::new("mdma", "1", "User");
        for (at, beat) in [(10, 3), (11, 6)] {
            log.push(assert_fact(
                "sha256:aabbcc",
                user_cue_on_beat(beat, music_facts::CueKind::Hot, None, Some(0)),
                at,
                &user,
            ));
        }
        let track = reloaded(&log);
        assert_eq!(track.shown_cues(), vec![hot(3_100, 0)]);
        // Beat 3 is at 1 600 ms: the older A hides under the newer one.
        assert!(matches!(
            track.plan_user_cue(DELETE, 1_600, track.shown_cues()),
            Err(ProtocolError::NoCueHere)
        ));
        assert_eq!(shown_of(&log), vec![hot(3_100, 0)]);
    }

    fn delete_of(target: library_ipc_protocol::DeleteTarget) -> library_ipc_protocol::CueEdit {
        library_ipc_protocol::CueEdit::Delete(target)
    }

    /// `dm`: only the memory cue of the beat goes; a hot cue on the same beat stays.
    #[test]
    fn delete_memory_removes_the_memory_cue_of_the_beat_and_keeps_its_hot_cue() {
        use library_ipc_protocol::{CueEdit::Memory, DeleteTarget};
        let mut log = hot_cue_log();
        set_cue(&mut log, 1, 3_100).unwrap();
        edit_cues(&mut log, Memory, 3_100).unwrap();
        edit_cues(&mut log, Memory, 2_100).unwrap();
        edit_cues(&mut log, delete_of(DeleteTarget::Memory), 3_130).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(1_100, 0), memory(2_100), hot(3_100, 1)],
            "only the memory cue on that beat"
        );
    }

    #[test]
    fn delete_memory_with_no_memory_cue_on_the_beat_is_refused() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = hot_cue_log();
        set_cue(&mut log, 1, 3_100).unwrap();
        // The user's hot cue B and rekordbox's A are on beats, but no memory cue is.
        for at in [3_100, 1_100] {
            assert!(matches!(
                edit_cues(&mut log, delete_of(DeleteTarget::Memory), at),
                Err(ProtocolError::NoCueHere)
            ));
        }
    }

    /// `da`: the slot's shown cue goes wherever it is, and rekordbox's claim it hid shows again.
    #[test]
    fn delete_hot_removes_the_slots_cue_wherever_it_is_and_shows_rekordboxs_again() {
        use library_ipc_protocol::{CueEdit::Memory, DeleteTarget};
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        set_cue(&mut log, 1, 3_100).unwrap();
        edit_cues(&mut log, Memory, 3_100).unwrap();
        let slot_a = delete_of(DeleteTarget::Hot(slot_of_n(0)));
        // The position is irrelevant: the cursor is nowhere near beat 7.
        edit_cues(&mut log, slot_a, 0).unwrap();
        assert_eq!(
            shown_of(&log),
            vec![hot(1_100, 0), memory(3_100), hot(3_100, 1)]
        );
    }

    #[test]
    fn delete_hot_clears_the_slots_hidden_mates_too_in_one_state() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = hot_cue_log();
        let user = FactSource::new("mdma", "1", "User");
        for (at, beat) in [(10, 3), (11, 6)] {
            log.push(assert_fact(
                "sha256:aabbcc",
                user_cue_on_beat(beat, music_facts::CueKind::Hot, None, Some(0)),
                at,
                &user,
            ));
        }
        assert_eq!(reloaded(&log).editor_states.len(), 2);
        edit_cues(&mut log, delete_of(DeleteTarget::Hot(slot_of_n(0))), 0).unwrap();
        assert!(reloaded(&log).live_user_cues(|_, _, _| true).is_empty());
        assert_eq!(shown_of(&log), vec![hot(1_100, 0)]);
        assert_eq!(
            reloaded(&log).editor_states.len(),
            3,
            "two writes and the delete: the cue and its hidden mate go in one state"
        );
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_of(&log), vec![hot(3_100, 0)], "one u puts it back");
    }

    /// A slot the user has no cue in has nothing to delete: rekordbox's cue is not theirs.
    #[test]
    fn delete_hot_of_a_slot_the_user_has_no_cue_in_is_refused() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = hot_cue_log();
        for slot in [0, 5] {
            assert!(matches!(
                edit_cues(
                    &mut log,
                    delete_of(DeleteTarget::Hot(slot_of_n(slot))),
                    1_100
                ),
                Err(ProtocolError::NoCueHere)
            ));
        }
    }

    /// The same cue asserted by two writers of the user's (another tool version) is one cue: a
    /// delete names it once, and one `u` puts it back.
    #[test]
    fn a_cue_both_of_the_users_writers_hold_is_deleted_once() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = hot_cue_log();
        for (at, version) in [(10, "1"), (11, "2")] {
            log.push(assert_fact(
                "sha256:aabbcc",
                user_cue_on_beat(6, music_facts::CueKind::Hot, None, Some(1)),
                at,
                &FactSource::new("mdma", version, "User"),
            ));
        }
        let track = reloaded(&log);
        assert_eq!(track.live_user_cues(|_, _, _| true).len(), 1);
        for target in [DeleteTarget::OnBeat, DeleteTarget::Hot(slot_of_n(1))] {
            let plan = track
                .plan_user_cue(delete_of(target), 3_100, track.shown_cues())
                .unwrap();
            assert_eq!(plan.retract.len(), 1, "{target:?}");
        }
    }

    /// The raw cues of every source, distinct and oldest first (the import's comparison reads them).
    #[test]
    fn live_cues_are_the_distinct_raw_cues_of_every_source_oldest_first() {
        let mut log = hot_cue_log();
        let script = FactSource::new("script", "1", "Other");
        for (at, source) in [(10, &script), (11, &rekordbox())] {
            log.push(assert_fact(
                "sha256:aabbcc",
                hot_cue_at(1_100, 0),
                at,
                source,
            ));
        }
        log.push(assert_fact(
            "sha256:aabbcc",
            hot_cue_at(2_100, 1),
            12,
            &script,
        ));
        let track = reloaded(&log);
        let positions: Vec<u32> = live_cues(&track.provenance)
            .iter()
            .map(|c| c.position_ms)
            .collect();
        assert_eq!(positions, vec![1_100, 2_100]);
    }

    /// The editor's state is a grid and a set of cues: their order says nothing, their number and
    /// identity do.
    #[test]
    fn an_editor_state_equals_another_by_its_cues_as_a_set() {
        let cue = |beat| user_cue_on_beat(beat, music_facts::CueKind::Memory, None, None);
        let editor = |cues: Vec<MusicValue>| UserEditor {
            grid: None,
            cues,
            adopted: None,
            sections: None,
        };
        assert_eq!(editor(vec![cue(1), cue(2)]), editor(vec![cue(2), cue(1)]));
        assert_ne!(editor(vec![cue(1), cue(2)]), editor(vec![cue(1)]));
        assert_ne!(editor(vec![cue(1), cue(2)]), editor(vec![cue(1), cue(3)]));
        assert_ne!(
            editor(vec![cue(1)]),
            UserEditor {
                grid: Some(plain_grid(100)),
                cues: vec![cue(1)],
                adopted: None,
                sections: None,
            }
        );
    }

    /// `dm` takes a memory loop of the user's as it takes a memory cue.
    #[test]
    fn delete_memory_removes_a_memory_loop_too() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = hot_cue_log();
        let user = FactSource::new("mdma", "1", "User");
        for kind in [
            music_facts::CueKind::Loop { length_ms: 500 },
            music_facts::CueKind::Memory,
        ] {
            log.push(assert_fact(
                "sha256:aabbcc",
                user_cue_on_beat(6, kind, None, None),
                10,
                &user,
            ));
        }
        assert_eq!(shown_of(&log).len(), 3);
        edit_cues(&mut log, delete_of(DeleteTarget::Memory), 3_100).unwrap();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0)]);
    }

    #[test]
    fn a_cue_edit_needs_a_grid() {
        let bare = track_of(&[]);
        for edit in [library_ipc_protocol::CueEdit::Memory, DELETE] {
            assert!(matches!(
                bare.plan_user_cue(edit, 1_000, vec![]),
                Err(ProtocolError::NoGrid)
            ));
        }
    }

    #[test]
    fn a_reimport_of_rekordboxs_cues_leaves_the_users_memory_cue_showing() {
        use library_ipc_protocol::CueEdit::Memory;
        let mut log = hot_cue_log();
        edit_cues(&mut log, Memory, 3_100).unwrap();
        let rb = rekordbox();
        log.push(retract_fact("sha256:aabbcc", hot_cue_at(1_100, 0), 20, &rb));
        log.push(assert_fact("sha256:aabbcc", hot_cue_at(1_600, 0), 21, &rb));
        assert_eq!(shown_of(&log), vec![hot(1_600, 0), memory(3_100)]);
    }

    /// A track of exactly these assertions, in this order.
    fn track_of(facts: &[(MusicValue, &FactSource)]) -> IndexedTrackInfo {
        let ingest = src("ingest", "1.0.0");
        let mut all = vec![
            assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
            assert_fact(
                "sha256:aabbcc",
                MusicValue::FilePath(PathBuf::from("x/y.flac")),
                1,
                &ingest,
            ),
        ];
        for (at, (value, source)) in facts.iter().enumerate() {
            all.push(assert_fact(
                "sha256:aabbcc",
                value.clone(),
                2 + at as u32,
                source,
            ));
        }
        project(all).tracks.remove(0)
    }

    fn hot_cue(position_ms: u32) -> MusicValue {
        MusicValue::MemoryCue {
            position_ms,
            kind: music_facts::CueKind::Hot,
            label: None,
            index: Some(0),
        }
    }

    /// The claimant of a cue is its first asserter: a later source stating the same cue does
    /// not take it over (ADR-059 §3).
    #[test]
    fn the_first_asserter_of_a_cue_is_its_claimant() {
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let user = FactSource::new("mdma", "1", "User");
        let grids = [
            (MusicValue::BeatGrid(plain_grid(100)), &rekordbox),
            (MusicValue::BeatGrid(plain_grid(130)), &user),
        ];
        let by_rekordbox_first = track_of(&[
            grids[0].clone(),
            grids[1].clone(),
            (hot_cue(1_070), &rekordbox),
            (hot_cue(1_070), &user),
        ]);
        // rekordbox's cue, through rekordbox's grid onto the user's: moved with its beat.
        assert_eq!(shown_cue_ms(&by_rekordbox_first), vec![1_100]);
        let by_user_first = track_of(&[
            grids[0].clone(),
            grids[1].clone(),
            (hot_cue(1_070), &user),
            (hot_cue(1_070), &rekordbox),
        ]);
        // the user's cue is in the shown grid's own terms: it stays.
        assert_eq!(shown_cue_ms(&by_user_first), vec![1_070]);
    }

    /// The claimant's grid is the one its exact source asserted, not any grid of the same
    /// author kind: another tool's rekordbox-kind grid is not the claimant's.
    #[test]
    fn a_cue_resolves_through_the_grid_of_its_exact_source() {
        let ours = FactSource::new("mdma", "1", "Rekordbox");
        let other_tool = FactSource::new("other-tool", "1", "Rekordbox");
        let track = track_of(&[
            (hot_cue(1_070), &ours),
            (MusicValue::BeatGrid(plain_grid(100)), &ours),
            (MusicValue::BeatGrid(plain_grid(400)), &other_tool),
        ]);
        // shown is the latest grid (400); ours is 100: the cue moves 300 ms.
        assert_eq!(shown_cue_ms(&track), vec![1_370]);
        // A newer version of our source is still our source.
        let newer = FactSource::new("mdma", "2", "Rekordbox");
        let track = track_of(&[
            (hot_cue(1_070), &ours),
            (MusicValue::BeatGrid(plain_grid(100)), &ours),
            (MusicValue::BeatGrid(plain_grid(130)), &newer),
        ]);
        assert_eq!(
            shown_cue_ms(&track),
            vec![1_070],
            "its grid is replaced, so the same"
        );
    }

    #[test]
    fn a_cue_shifted_before_the_start_of_the_track_shows_at_zero() {
        let track = track_with_cues(&[(plain_grid(100), false), (plain_grid(-50), true)], &[100]);
        assert_eq!(shown_cue_ms(&track), vec![0]);
    }

    fn grid_value(first_beat_ms: i32, method: Option<music_facts::GridMethod>) -> MusicValue {
        MusicValue::BeatGrid(music_facts::BeatGrid {
            method,
            ..plain_grid(first_beat_ms)
        })
    }

    /// A retract names the whole value: the right grid with the wrong method (or none)
    /// cancels nothing and the grid stays.
    #[test]
    fn a_retract_with_the_wrong_method_leaves_the_grid() {
        use music_facts::GridMethod;
        let ingest = src("ingest", "1.0.0");
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let grid_of = |retract: Option<MusicValue>| {
            let mut all = vec![
                assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
                assert_fact(
                    "sha256:aabbcc",
                    MusicValue::FilePath(PathBuf::from("x/y.flac")),
                    1,
                    &ingest,
                ),
                assert_fact(
                    "sha256:aabbcc",
                    grid_value(1_000, Some(GridMethod::RekordboxStick)),
                    2,
                    &rekordbox,
                ),
            ];
            all.extend(retract.map(|v| retract_fact("sha256:aabbcc", v, 3, &rekordbox)));
            project(all).tracks.remove(0).beat_grid
        };
        assert!(grid_of(None).is_some());
        assert!(grid_of(Some(grid_value(1_000, None))).is_some());
        assert!(grid_of(Some(grid_value(1_000, Some(GridMethod::RekordboxXml)))).is_some());
        assert!(grid_of(Some(grid_value(1_000, Some(GridMethod::RekordboxStick)))).is_none());
    }

    #[test]
    fn the_fold_carries_the_method_of_the_latest_grid_and_a_retract_restores_the_earlier() {
        use music_facts::GridMethod;
        let ingest = src("ingest", "1.0.0");
        let rekordbox = FactSource::new("mdma", "1", "Rekordbox");
        let grid = grid_value;
        let method_of = |facts: Vec<MusicFact>| {
            let mut all = vec![
                assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
                assert_fact(
                    "sha256:aabbcc",
                    MusicValue::FilePath(PathBuf::from("x/y.flac")),
                    1,
                    &ingest,
                ),
            ];
            all.extend(facts);
            project(all).tracks.remove(0).beat_grid.map(|g| g.method)
        };
        let stick = grid(1_000, Some(GridMethod::RekordboxStick));
        let xml = grid(2_000, Some(GridMethod::RekordboxXml));
        let none = grid(3_000, None);
        assert_eq!(
            method_of(vec![assert_fact(
                "sha256:aabbcc",
                stick.clone(),
                2,
                &rekordbox
            )]),
            Some(Some(GridMethod::RekordboxStick))
        );
        assert_eq!(
            method_of(vec![
                assert_fact("sha256:aabbcc", stick.clone(), 2, &rekordbox),
                assert_fact("sha256:aabbcc", xml.clone(), 3, &rekordbox),
            ]),
            Some(Some(GridMethod::RekordboxXml))
        );
        assert_eq!(
            method_of(vec![assert_fact("sha256:aabbcc", none, 2, &rekordbox)]),
            Some(None)
        );
        // retracting the latest brings the earlier grid, with its method, back
        assert_eq!(
            method_of(vec![
                assert_fact("sha256:aabbcc", stick.clone(), 2, &rekordbox),
                assert_fact("sha256:aabbcc", xml.clone(), 3, &rekordbox),
                retract_fact("sha256:aabbcc", xml, 4, &rekordbox),
            ]),
            Some(Some(GridMethod::RekordboxStick))
        );
    }

    #[test]
    fn project_lines_skips_lines_that_are_not_facts() {
        let s = src("ingest", "1.0.0");
        let good = serde_json::to_string(&assert_fact("sha256:a1", title("T"), 1, &s)).unwrap();
        let projection = project_lines([good.as_str(), "garbage", "{}"]);
        assert_eq!(projection.tracks.len(), 1);
        assert_eq!(projection.unparseable_lines, 2);
        assert_eq!(project(Vec::new()).unparseable_lines, 0);
    }

    fn line_of(entity: &str, value: MusicValue, at: u32, source: &FactSource) -> String {
        serde_json::to_string(&assert_fact(entity, value, at, source)).unwrap()
    }

    /// ADR-053 §3-4: a dotted tag is a service kind. The fold ignores it, and it is
    /// counted apart from corrupt lines and from newer library kinds.
    #[test]
    fn a_dotted_service_line_is_ignored_by_the_fold_and_counted_as_a_service_kind() {
        let s = src("mdma-usb", "1.0.0");
        let own = line_of("sha256:a1", title("T"), 1, &s);
        let service = with_attribute(
            &own,
            serde_json::json!({"t": "recordings.take", "v": {"n": 1}}),
        );
        let projection = project_lines([own.as_str(), service.as_str()]);
        assert_eq!(projection.tracks.len(), 1);
        assert_eq!(projection.service_kinds, 1);
        assert_eq!(projection.newer_kinds, 0);
        assert_eq!(projection.unparseable_lines, 0);
    }

    /// ADR-053 §3-4: an undotted unknown tag is library vocabulary from a newer build.
    #[test]
    fn an_undotted_unknown_line_is_counted_as_a_newer_kind() {
        let s = src("ingest", "1.0.0");
        let own = line_of("sha256:a1", title("T"), 1, &s);
        let newer = with_attribute(&own, serde_json::json!({"t": "FileTag", "v": "x"}));
        let projection = project_lines([own.as_str(), newer.as_str()]);
        assert_eq!(projection.tracks.len(), 1);
        assert_eq!(projection.newer_kinds, 1);
        assert_eq!(projection.service_kinds, 0);
        assert_eq!(projection.unparseable_lines, 0);
    }

    /// A known tag whose payload this build cannot decode is a newer build's change of it.
    #[test]
    fn a_known_tag_whose_payload_does_not_decode_is_a_newer_kind() {
        let s = src("ingest", "1.0.0");
        let own = line_of("sha256:a1", title("T"), 1, &s);
        let newer = with_attribute(&own, serde_json::json!({"t": "Title", "v": {"parts": []}}));
        let projection = project_lines([newer.as_str()]);
        assert_eq!(projection.newer_kinds, 1);
        assert_eq!(projection.unparseable_lines, 0);
        assert!(matches!(try_parse_fact_line(&newer), FactLine::Unknown(_)));
    }

    /// ADR-053 §3: no library tag contains a dot, so a dotted tag that is no service
    /// key, and a `Service` wrapper with a bad key, are corrupt, not a newer kind.
    #[test]
    fn a_malformed_service_key_counts_as_unparseable_and_not_as_a_newer_kind() {
        let s = src("mdma-usb", "1.0.0");
        let own = line_of("sha256:a1", title("T"), 1, &s);
        let bad_dotted = with_attribute(&own, serde_json::json!({"t": "Not.A.Key", "v": 1}));
        let bad_wrapper = with_attribute(
            &own,
            serde_json::json!({"t": "Service", "v": {"k": "nodot", "v": 1}}),
        );
        let projection = project_lines([bad_dotted.as_str(), bad_wrapper.as_str()]);
        assert_eq!(projection.unparseable_lines, 2);
        assert_eq!(projection.newer_kinds, 0);
        assert_eq!(projection.service_kinds, 0);
    }

    /// A line that is not a fact at all is corrupt, whatever its attribute.
    #[test]
    fn a_malformed_line_is_unparseable_and_not_a_kind() {
        let s = src("ingest", "1.0.0");
        let own = line_of("sha256:a1", title("T"), 1, &s);
        let no_tag = with_attribute(&own, serde_json::json!({"v": 1}));
        let projection = project_lines(["garbage", "{}", no_tag.as_str()]);
        assert_eq!(projection.unparseable_lines, 3);
        assert_eq!(projection.newer_kinds, 0);
        assert_eq!(projection.service_kinds, 0);
        assert!(matches!(
            try_parse_fact_line("garbage"),
            FactLine::Unparseable(_)
        ));
    }

    /// The legacy rewrite lives in `MusicValue`'s decoding, so a legacy line is still a
    /// known value and is folded.
    #[test]
    fn a_legacy_played_line_is_still_rewritten_and_folded() {
        let s = src("playback", "1.0.0");
        let own = line_of("sha256:a1", title("T"), 1, &s);
        let legacy = with_attribute(
            &own,
            serde_json::json!({"t": "Played", "v": "2026-02-23T10:42:50Z"}),
        );
        match try_parse_fact_line(&legacy) {
            FactLine::Known(fact) => assert_eq!(
                fact.value(),
                &MusicValue::TrackStopped(StopReason::OnCompletion)
            ),
            other => panic!("a legacy line must stay known: {other:?}"),
        }
        let projection = project_lines([own.as_str(), legacy.as_str()]);
        assert_eq!(projection.newer_kinds, 0);
        assert_eq!(projection.unparseable_lines, 0);
        // The rewritten line is a play event of the track, in the resolved lineage.
        let histories = projection.lineage.histories(&projection.tracks);
        assert_eq!(histories.len(), 1);
        assert_eq!(histories[0].count(), 1);
        let mut tracks = projection.tracks;
        projection.lineage.apply_to(&mut tracks);
        assert_eq!(tracks[0].last_stopped, Some(ts(1)));
    }

    /// Unknown lines between the facts change nothing a fold reads.
    #[test]
    fn the_fold_is_the_same_with_or_without_interleaved_unknown_lines() {
        let s = src("ingest", "1.0.0");
        let base = [
            line_of("sha256:a1", title("One"), 1, &s),
            line_of("sha256:a2", title("Two"), 2, &s),
            line_of(
                "sha256:a1",
                MusicValue::Artist(music_facts::Artist::new("A")),
                3,
                &s,
            ),
            // a play, and a replacement: the lineage and the retirement are folds too
            line_of(
                "sha256:a1",
                MusicValue::TrackStarted(StartReason::OnRequest),
                4,
                &s,
            ),
            line_of(
                "sha256:a2",
                MusicValue::Replaces(ContentHash::new("sha256:a1")),
                5,
                &s,
            ),
        ];
        let service = with_attribute(&base[0], serde_json::json!({"t": "x.y", "v": [1]}));
        let newer = with_attribute(&base[1], serde_json::json!({"t": "Later", "v": null}));
        let junk = "not json".to_owned();
        let mixed = [
            service.clone(),
            base[0].clone(),
            newer.clone(),
            base[1].clone(),
            junk,
            base[2].clone(),
            service.clone(),
            base[3].clone(),
            newer.clone(),
            base[4].clone(),
            service,
            newer,
        ];

        // Everything a fold produces: the tracks (with their plays and retirements
        // applied, in a fixed order), the indexes and the play histories.
        let shape = |lines: &[String]| {
            let mut p = project_lines(lines.iter().map(String::as_str));
            p.tracks
                .sort_by(|a, b| a.content_hash.as_str().cmp(b.content_hash.as_str()));
            p.lineage.apply_to(&mut p.tracks);
            let tracks: Vec<_> = p
                .tracks
                .iter()
                .map(|t| {
                    (
                        t.content_hash.as_str().to_owned(),
                        t.provenance.clone(),
                        t.retired_by.clone(),
                        t.last_started,
                        t.last_stopped,
                    )
                })
                .collect();
            let plays: Vec<usize> = p
                .lineage
                .histories(&p.tracks)
                .iter()
                .map(PlayHistory::count)
                .collect();
            (tracks, plays, p.fact_index, p.has_format)
        };
        let (tracks, plays, _, _) = shape(&base);
        assert!(!tracks.is_empty());
        assert!(plays.iter().any(|n| *n > 0), "the fixture has a play");
        assert_eq!(shape(&mixed), shape(&base));
    }

    /// The owned fold reads the owned log only and cannot see the recordings layer. Should
    /// a `recording:` service fact ever reach it, it is a service kind this fold does not
    /// read: it is counted as one, and it makes no track (ADR-038 §4: no recording
    /// vocabulary in the owned fold).
    #[test]
    fn a_recording_service_fact_makes_no_track_in_the_owned_fold() {
        let s = src("mdma-usb", "1.0.0");
        let service = music_facts::ServiceValue::new(
            music_facts::ServiceKey::new("recordings.parts").unwrap(),
            music_facts::OpaqueValue::new(serde_json::json!(["sha256:aa"])).unwrap(),
        );
        let recording = music_facts::Subject::Recording(
            "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap(),
        );
        let line = serde_json::to_string(&Fact::new(
            ContentHash::new(recording.entity()),
            service,
            ts(1),
            s.clone(),
            Operation::Assert,
        ))
        .unwrap();
        assert!(line.contains(r#""t":"Service""#), "{line}");

        let own = serde_json::to_string(&assert_fact("sha256:a1", title("T"), 1, &s)).unwrap();
        let projection = project_lines([line.as_str(), own.as_str()]);
        assert_eq!(projection.unparseable_lines, 0);
        assert_eq!(projection.service_kinds, 1);
        assert_eq!(projection.tracks.len(), 1);
        assert_eq!(projection.tracks[0].content_hash.as_str(), "sha256:a1");
    }

    // ---- One editor history over grid and cues (ADR-059 §6, ADR-067 C3a) ----------

    /// The cues shown, by position (the order of the view is no part of what undo restores).
    fn shown_by_position(log: &[MusicFact]) -> Vec<CueInfo> {
        let mut cues = shown_of(log);
        cues.sort_by_key(|c| c.position_ms);
        cues
    }

    /// Hot cue A, a 1 ms nudge of the grid, a memory cue, then `d` on A: four edits of the
    /// user's editor, and the cues each of them left on show (by position).
    fn four_edits() -> (Vec<MusicFact>, Vec<Vec<CueInfo>>) {
        use library_ipc_protocol::CueEdit::Memory;
        let mut log = hot_cue_log(); // rekordbox's A on 1 100 ms
        let mut shown = vec![shown_by_position(&log)];
        set_cue(&mut log, 0, 3_100).unwrap();
        shown.push(shown_by_position(&log));
        edit_to(&mut log, 101);
        shown.push(shown_by_position(&log));
        edit_cues(&mut log, Memory, 2_101).unwrap();
        shown.push(shown_by_position(&log));
        edit_cues(&mut log, DELETE, 3_101).unwrap();
        shown.push(shown_by_position(&log));
        (log, shown)
    }

    #[test]
    fn undo_and_redo_walk_cue_edits_and_grid_edits_in_one_history() {
        let (mut log, shown) = four_edits();
        assert_eq!(
            shown[4],
            vec![hot(1_101, 0), memory(2_101)],
            "a deleted A shows rekordbox's again (on its beat of the nudged grid)"
        );
        for back in (0..4).rev() {
            step_log(&mut log, Undo).unwrap();
            assert_eq!(shown_by_position(&log), shown[back], "undo to state {back}");
            // A reload reads the same position from the log.
            let fresh = reloaded(&log);
            assert_eq!(fresh.shown_cues().len(), shown[back].len());
        }
        assert_eq!(shown_ms(&log), Some(100), "the nudge is undone");
        assert!(matches!(
            step_log(&mut log, Undo),
            Err(ProtocolError::NothingToUndo)
        ));
        for (forth, want) in shown.iter().enumerate().skip(1) {
            step_log(&mut log, Redo).unwrap();
            assert_eq!(&shown_by_position(&log), want, "redo to state {forth}");
        }
        assert_eq!(shown_ms(&log), Some(101));
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
    }

    #[test]
    fn the_undo_position_is_in_the_log_so_a_reload_and_the_incremental_fold_agree() {
        let (mut log, shown) = four_edits();
        step_log(&mut log, Undo).unwrap();
        step_log(&mut log, Undo).unwrap();
        let fresh = reloaded(&log);
        let mut tracks = Vec::new();
        let mut positions = HashMap::new();
        let mut index = HashMap::new();
        for fact in &log {
            apply_fact(&mut tracks, &mut positions, &mut index, fact);
        }
        assert_eq!(tracks[0].editor_states, fresh.editor_states);
        for step in [Undo, Redo] {
            assert_eq!(
                plan_step(&tracks[0], step).unwrap(),
                plan_step(&fresh, step).unwrap()
            );
        }
        // Two undos from the end stand after the nudge; one redo, from the reloaded fold,
        // sets the memory cue.
        assert_eq!(shown_by_position(&log), shown[2]);
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_by_position(&log), shown[3]);
    }

    #[test]
    fn an_edit_after_an_undo_clears_what_could_be_redone_for_cues_and_grid_alike() {
        // A cue edit after a cue undo.
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        step_log(&mut log, Undo).unwrap();
        set_cue(&mut log, 1, 2_100).unwrap();
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
        // A grid edit after a cue undo.
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        step_log(&mut log, Undo).unwrap();
        edit_to(&mut log, 130);
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
        // A cue edit after a grid undo.
        let mut log = hot_cue_log();
        edit_to(&mut log, 130);
        step_log(&mut log, Undo).unwrap();
        set_cue(&mut log, 0, 3_100).unwrap();
        assert!(matches!(
            step_log(&mut log, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
    }

    #[test]
    fn undoing_a_slot_move_puts_the_old_cue_back_and_redo_moves_it_again() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        set_cue(&mut log, 0, 4_100).unwrap();
        assert_eq!(shown_of(&log), vec![hot(4_100, 0)]);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_of(&log), vec![hot(3_100, 0)]);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0)], "rekordbox's A again");
        step_log(&mut log, Redo).unwrap();
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_of(&log), vec![hot(4_100, 0)]);
    }

    #[test]
    fn a_track_with_only_other_sources_cues_has_nothing_to_undo() {
        let track = reloaded(&hot_cue_log());
        assert!(matches!(
            plan_step(&track, Undo),
            Err(ProtocolError::NothingToUndo)
        ));
    }

    #[test]
    fn a_cue_undo_is_refused_when_the_grid_moved_under_the_browser() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        let track = reloaded(&log);
        assert!(matches!(
            track.plan_grid_step(
                Undo,
                Some(plain_grid(5)),
                track.shown_cues(),
                track.sections.as_ref(),
                ts(20)
            ),
            Err(ProtocolError::GridChanged(_))
        ));
    }

    /// A write compares what it was computed from with what the node shows (ADR-059 §6): a step
    /// is computed from the grid and the cues, so cues changed under an unchanged grid refuse
    /// it, with what shows and nothing written; a stale grid is refused first.
    #[test]
    fn a_step_is_refused_when_the_cues_changed_under_an_unchanged_grid() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        let track = reloaded(&log);
        let stale = vec![hot(1_100, 0)];
        for step in [Undo, Redo] {
            let refused = track.plan_grid_step(
                step,
                track.beat_grid,
                stale.clone(),
                track.sections.as_ref(),
                ts(20),
            );
            assert!(
                matches!(
                    &refused,
                    Err(ProtocolError::CueChanged(now))
                        if now.cues == vec![hot(3_100, 0)]
                            && now.shown.is_some_and(|g| g.first_beat_ms == 100)
                ),
                "{step:?}: {refused:?}"
            );
        }
        // Both wrong: the grid is the first refusal.
        assert!(matches!(
            track.plan_grid_step(
                Undo,
                Some(plain_grid(5)),
                stale,
                track.sections.as_ref(),
                ts(20)
            ),
            Err(ProtocolError::GridChanged(_))
        ));
        // Both right, but nothing to redo: the end of the history comes after the compare.
        assert!(matches!(
            plan_step(&track, Redo),
            Err(ProtocolError::NothingToRedo)
        ));
        // Cues that are the same as a multiset in another order are the same cues.
        set_cue(&mut log, 1, 2_100).unwrap();
        let track = reloaded(&log);
        let mut shown = track.shown_cues();
        shown.reverse();
        assert!(track
            .plan_grid_step(
                Undo,
                track.beat_grid,
                shown,
                track.sections.as_ref(),
                ts(20)
            )
            .is_ok());
    }

    /// One ACID batch is one stamp (ADR-001 amendment (b)), and one stamp is one state: a write
    /// that retracts several cues is one step of the history, not one per cue.
    #[test]
    fn a_delete_of_a_hot_and_a_memory_cue_on_one_beat_is_one_undo_step() {
        use library_ipc_protocol::CueEdit::Memory;
        let mut log = hot_cue_log();
        set_cue(&mut log, 1, 3_100).unwrap();
        edit_cues(&mut log, Memory, 3_100).unwrap();
        let both = shown_by_position(&log);
        assert_eq!(both.len(), 3, "rekordbox's A and the user's B and memory");
        edit_cues(&mut log, DELETE, 3_100).unwrap();
        let deleted = shown_by_position(&log);
        assert_eq!(deleted, vec![hot(1_100, 0)]);
        assert_eq!(reloaded(&log).editor_states.len(), 3, "one state per write");
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_by_position(&log), both, "one u restores both");
        step_log(&mut log, Redo).unwrap();
        assert_eq!(shown_by_position(&log), deleted, "one U deletes both");
        // The same position after a reload: the history is in the log.
        step_log(&mut log, Undo).unwrap();
        let again = reloaded(&log);
        assert_eq!(again.shown_cues().len(), 3);
        assert_eq!(again.editor_states.len(), 6, "set, memory, d, u, U, u");
    }

    /// A write cut between a cue and the retract of the one it hides leaves a hidden mate in the
    /// slot; a delete clears both in one batch, so it is one state.
    #[test]
    fn a_delete_that_clears_a_hidden_mate_of_the_slot_is_one_state() {
        let mut log = hot_cue_log();
        for beat in [2, 6] {
            let cue = user_cue_on_beat(beat, music_facts::CueKind::Hot, None, Some(1));
            write_plan(
                &mut log,
                UserEdit {
                    assert: vec![cue],
                    ..UserEdit::default()
                },
            );
        }
        assert_eq!(reloaded(&log).editor_states.len(), 2);
        assert_eq!(
            reloaded(&log).live_user_cues(|_, _, _| true).len(),
            2,
            "the older cue is live and hidden"
        );
        edit_cues(&mut log, DELETE, 3_100).unwrap();
        let track = reloaded(&log);
        assert!(track.live_user_cues(|_, _, _| true).is_empty());
        assert_eq!(track.editor_states.len(), 3);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_by_position(&log), vec![hot(1_100, 0), hot(3_100, 1)]);
    }

    /// Every write of the editor, an edit, an undo or a redo, grows the history by one state
    /// (the mark of a step relabels the state the step made): so one user action is one `u`.
    #[test]
    fn every_write_adds_exactly_one_state() {
        use library_ipc_protocol::{CueEdit::Memory, DeleteTarget};
        let mut log = hot_cue_log();
        let states = |log: &[MusicFact]| reloaded(log).editor_states.len();
        let mut expect = 0;
        let mut written = |log: &mut Vec<MusicFact>, write: &dyn Fn(&mut Vec<MusicFact>)| {
            write(log);
            expect += 1;
            assert_eq!(states(log), expect);
        };
        written(&mut log, &|l| set_cue(l, 0, 3_100).unwrap());
        written(&mut log, &|l| set_cue(l, 0, 4_100).unwrap());
        written(&mut log, &|l| edit_to(l, 101));
        written(&mut log, &|l| edit_cues(l, Memory, 4_101).unwrap());
        written(&mut log, &|l| edit_cues(l, Memory, 2_101).unwrap());
        written(&mut log, &|l| edit_cues(l, DELETE, 4_101).unwrap());
        written(&mut log, &|l| {
            edit_cues(l, delete_of(DeleteTarget::Memory), 2_101).unwrap()
        });
        written(&mut log, &|l| set_cue(l, 1, 3_101).unwrap());
        written(&mut log, &|l| {
            edit_cues(l, delete_of(DeleteTarget::Hot(slot_of_n(1))), 0).unwrap()
        });
        for step in [Undo, Undo, Undo, Redo] {
            let before = states(&log);
            step_log(&mut log, step).unwrap();
            assert_eq!(states(&log), before + 1, "{step:?} is one state");
            let last = reloaded(&log).editor_states.pop().unwrap();
            assert_eq!(last.by, EditMove::Step(step), "its mark relabels it");
        }
    }

    #[test]
    fn cue_edits_written_without_marks_read_as_edits() {
        let mut log = hot_cue_log();
        set_cue(&mut log, 0, 3_100).unwrap();
        set_cue(&mut log, 1, 2_100).unwrap();
        let track = reloaded(&log);
        assert!(track.editor_states.iter().all(|s| s.by == EditMove::Edit));
        assert_eq!(track.editor_states.len(), 2);
    }

    // ---- plays -----------------------------------------------------------------

    #[test]
    fn plays_survive_a_merge_through_the_replaces_lineage() {
        let ingest = src("ingest", "1.0.0");
        let play = src("playback", "1.0.0");
        let facts = vec![
            assert_fact("sha256:loser000000000", title("L"), 1, &ingest),
            assert_fact("sha256:winner00000000", title("W"), 2, &ingest),
            assert_fact(
                "sha256:loser000000000",
                MusicValue::TrackStarted(StartReason::OnRequest),
                3,
                &play,
            ),
            assert_fact(
                "sha256:loser000000000",
                MusicValue::TrackStopped(StopReason::OnSkip),
                4,
                &play,
            ),
            assert_fact(
                "sha256:winner00000000",
                MusicValue::Replaces(ContentHash::new("sha256:loser000000000")),
                5,
                &ingest,
            ),
            // The merge retires the loser's tracked facts; its plays stay in the log.
            retract_fact("sha256:loser000000000", title("L"), 6, &ingest),
        ];
        let mut projection = project(facts.clone());
        assert_eq!(projection.tracks.len(), 1);
        LineageLog::from_facts(&facts).apply_to(&mut projection.tracks);
        let winner = &projection.tracks[0];
        assert_eq!(winner.content_hash.as_str(), "sha256:winner00000000");
        assert_eq!(winner.last_started, Some(ts(3)));
        assert_eq!(winner.last_stopped, Some(ts(4)));
    }

    #[test]
    fn retracted_plays_are_not_plays_and_cancel_nothing() {
        let s = src("playback", "1.0.0");
        let started = MusicValue::TrackStarted(StartReason::OnRequest);
        let facts = vec![
            assert_fact("sha256:a1", title("T"), 1, &s),
            assert_fact("sha256:a1", started.clone(), 2, &s),
            retract_fact("sha256:a1", started, 3, &s),
        ];
        let mut tracks = project(facts.clone()).tracks;
        LineageLog::from_facts(&facts).apply_to(&mut tracks);
        assert_eq!(tracks[0].last_started, Some(ts(2)));
    }

    #[test]
    fn aggregator_assert_and_retract_fold_values_but_skip_play_events() {
        use stainless_facts::FactAggregator;
        let s = src("tool", "1.0.0");
        let mut track = IndexedTrackInfo::new_empty("sha256:a1".to_owned());
        let bpm = MusicValue::Bpm(music_facts::Bpm::from_f32(128.0).unwrap());

        track.assert(&title("T"), &s);
        track.assert(&bpm, &s);
        track.assert(&MusicValue::TrackStarted(StartReason::OnRequest), &s);
        assert_eq!(track.title.as_deref(), Some("T"));
        assert_eq!(track.bpm, Some(128.0));
        assert_eq!(
            track.last_started, None,
            "play events belong to the lineage log"
        );

        track.retract(&bpm, &s);
        track.retract(&MusicValue::TrackStarted(StartReason::OnRequest), &s);
        assert_eq!(track.bpm, None);
        assert_eq!(track.title.as_deref(), Some("T"));
        assert_eq!(track.last_started, None);
    }

    #[test]
    fn merge_keeps_the_latest_time_per_key() {
        let s = src("playback", "1.0.0");
        let started = MusicValue::TrackStarted(StartReason::OnRequest);
        let late_play = assert_fact("sha256:a1", started.clone(), 5, &s);
        let early_play = assert_fact("sha256:a1", started, 2, &s);
        let mut early = LineageLog::from_facts(&[late_play]);
        early.merge(LineageLog::from_facts(&[early_play]));
        let mut tracks = vec![IndexedTrackInfo::new_empty("sha256:a1".to_owned())];
        early.apply_to(&mut tracks);
        assert_eq!(tracks[0].last_started, Some(ts(5)));
    }

    // ---- covers along the lineage (ADR-013 amendment 2026-11-17) -----------------

    fn cover(path: &str) -> MusicValue {
        MusicValue::CoverArtPath(path.to_owned())
    }

    fn hash_of(byte: &str) -> CoverHash {
        format!("sha256:{}", byte.repeat(32)).parse().unwrap()
    }

    fn cover_hash(byte: &str) -> MusicValue {
        MusicValue::CoverArt(hash_of(byte))
    }

    /// The effective cover hash of `entity` after the whole `facts` log is folded.
    fn effective_cover_hash(facts: &[MusicFact], entity: &str) -> Option<CoverHash> {
        let mut projection = project(facts.to_vec());
        LineageLog::from_facts(facts).apply_to(&mut projection.tracks);
        projection
            .tracks
            .iter()
            .find(|t| t.content_hash.as_str() == entity)
            .and_then(|t| t.effective_cover().cloned())
    }

    #[test]
    fn the_fold_keeps_the_cover_hash_beside_the_legacy_path() {
        let s = ingest();
        let facts = vec![
            assert_fact("sha256:a1", title("A"), 1, &s),
            assert_fact("sha256:a1", cover("cover-art/a.jpg"), 2, &s),
            assert_fact("sha256:a1", cover_hash("aa"), 3, &s),
        ];
        let tracks = project(facts).tracks;
        assert_eq!(tracks[0].cover, Some(hash_of("aa")));
        assert_eq!(
            tracks[0].cover_art_path,
            Some(PathBuf::from("cover-art/a.jpg"))
        );
    }

    #[test]
    fn retracting_a_cover_hash_brings_back_the_earlier_one() {
        let s = ingest();
        let facts = vec![
            assert_fact("sha256:a1", title("A"), 1, &s),
            assert_fact("sha256:a1", cover_hash("aa"), 2, &s),
            assert_fact("sha256:a1", cover_hash("bb"), 3, &s),
            retract_fact("sha256:a1", cover_hash("bb"), 4, &s),
        ];
        assert_eq!(project(facts).tracks[0].cover, Some(hash_of("aa")));
    }

    /// Year, recording year, comment, album artist, ISRC and full genre are folded like
    /// the other scalars: the latest assertion shows, a retract of it restores the earlier
    /// one, and retracting the last leaves none.
    #[test]
    fn the_tag_scalars_show_the_latest_value_and_a_retract_clears_it() {
        use music_facts::{Artist, Isrc, Year};
        let s = ingest();
        let h = "sha256:a1";
        fn fold(
            facts: &[MusicFact],
            pick: impl Fn(&IndexedTrackInfo) -> Option<String>,
        ) -> Option<String> {
            let mut all = vec![assert_fact("sha256:a1", title("T"), 1, &ingest())];
            all.extend(facts.iter().cloned());
            pick(&project(all).tracks[0])
        }
        type Pick = fn(&IndexedTrackInfo) -> Option<String>;
        let cases: Vec<(MusicValue, MusicValue, Pick)> = vec![
            (
                MusicValue::Year(Year::new(2001)),
                MusicValue::Year(Year::new(2002)),
                |t| t.year.map(|y| y.to_string()),
            ),
            (
                MusicValue::RecordingYear(Year::new(1999)),
                MusicValue::RecordingYear(Year::new(2000)),
                |t| t.recording_year.map(|y| y.to_string()),
            ),
            (
                MusicValue::Comment("old".into()),
                MusicValue::Comment("new".into()),
                |t| t.comment.clone(),
            ),
            (
                MusicValue::AlbumArtist(Artist::new("Old")),
                MusicValue::AlbumArtist(Artist::new("New")),
                |t| t.album_artist.clone(),
            ),
            (
                MusicValue::Isrc(Isrc::new("AAA")),
                MusicValue::Isrc(Isrc::new("BBB")),
                |t| t.isrc.clone(),
            ),
            (
                MusicValue::FullGenre("Old Genre".into()),
                MusicValue::FullGenre("New Genre".into()),
                |t| t.full_genre.clone(),
            ),
        ];
        for (old, new, pick) in cases {
            let both = vec![
                assert_fact(h, old.clone(), 2, &s),
                assert_fact(h, new.clone(), 3, &s),
            ];
            assert_eq!(fold(&both, pick), Some(new.to_string()), "{old}");
            let mut retracted = both.clone();
            retracted.push(retract_fact(h, new.clone(), 4, &s));
            assert_eq!(fold(&retracted, pick), Some(old.to_string()), "{new}");
            retracted.push(retract_fact(h, old.clone(), 5, &s));
            assert_eq!(fold(&retracted, pick), None, "{old}");
        }
    }

    /// The current service facts of a namespace: the latest value of each key, a retracted
    /// one gone, other namespaces and typed facts left out.
    #[test]
    fn current_service_facts_are_the_latest_live_value_of_each_key() {
        use music_facts::{OpaqueValue, ServiceKey, ServiceValue};
        let s = src("rekordbox-import", "1.0.0");
        let line = |key: &str, value: serde_json::Value, at: u32, op: Operation| {
            let v = ServiceValue::new(
                ServiceKey::new(key).unwrap(),
                OpaqueValue::new(value).unwrap(),
            );
            serde_json::to_string(&Fact::new(
                ContentHash::new("sha256:a1"),
                v,
                ts(at),
                s.clone(),
                op,
            ))
            .unwrap()
        };
        let typed = serde_json::to_string(&assert_fact("sha256:a1", title("T"), 1, &s)).unwrap();
        let lines = vec![
            typed,
            line("rbx.rating", serde_json::json!(3), 2, Operation::Assert),
            line("rbx.color", serde_json::json!("red"), 3, Operation::Assert),
            line("rbx.rating", serde_json::json!(5), 4, Operation::Assert),
            line("other.thing", serde_json::json!(1), 5, Operation::Assert),
            line("rbx.color", serde_json::json!("red"), 6, Operation::Retract),
        ];
        let current = current_service_facts("rbx", &lines);
        let shown: Vec<(String, serde_json::Value)> = current
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.into_json()))
            .collect();
        assert_eq!(
            shown,
            vec![("rbx.rating".to_string(), serde_json::json!(5))]
        );
    }

    /// A retract of the latest value shows the earlier live one again, and another
    /// entity's lines in the same log are left out by `current_service_facts_of`.
    #[test]
    fn a_retracted_latest_service_value_shows_the_earlier_one() {
        use music_facts::{OpaqueValue, ServiceKey, ServiceValue};
        let s = src("rekordbox-import", "1.0.0");
        let line = |entity: &str, value: i64, at: u32, op: Operation| {
            let v = ServiceValue::new(
                ServiceKey::new("rbx.rating").unwrap(),
                OpaqueValue::new(serde_json::json!(value)).unwrap(),
            );
            serde_json::to_string(&Fact::new(
                ContentHash::new(entity),
                v,
                ts(at),
                s.clone(),
                op,
            ))
            .unwrap()
        };
        let lines = vec![
            line("sha256:a1", 3, 1, Operation::Assert),
            line("sha256:a1", 5, 2, Operation::Assert),
            line("sha256:b2", 9, 3, Operation::Assert),
            line("sha256:a1", 5, 4, Operation::Retract),
        ];
        let shown = |entity: &str| -> Vec<serde_json::Value> {
            current_service_facts_of(entity, "rbx", &lines)
                .into_iter()
                .map(|(_, v)| v.into_json())
                .collect()
        };
        assert_eq!(shown("sha256:a1"), vec![serde_json::json!(3)]);
        assert_eq!(shown("sha256:b2"), vec![serde_json::json!(9)]);
    }

    #[test]
    fn a_replacing_track_inherits_the_cover_hash_of_the_one_it_replaced() {
        let s = ingest();
        let mut facts = merged("sha256:new1", "sha256:old1", None);
        facts.insert(1, assert_fact("sha256:old1", cover_hash("aa"), 1, &s));
        facts.push(retract_fact("sha256:old1", cover_hash("aa"), 4, &s));
        assert_eq!(
            effective_cover_hash(&facts, "sha256:new1"),
            Some(hash_of("aa"))
        );
        // Its own fact stays its own.
        assert_eq!(project(facts).tracks[0].cover, None);
    }

    #[test]
    fn the_replacing_tracks_own_cover_hash_wins_over_the_inherited_one() {
        let s = ingest();
        let mut facts = merged("sha256:new1", "sha256:old1", None);
        facts.insert(1, assert_fact("sha256:old1", cover_hash("aa"), 1, &s));
        facts.push(retract_fact("sha256:old1", cover_hash("aa"), 4, &s));
        facts.push(assert_fact("sha256:new1", cover_hash("bb"), 5, &s));
        assert_eq!(
            effective_cover_hash(&facts, "sha256:new1"),
            Some(hash_of("bb"))
        );
    }

    /// The inherited path and hash of `entity` after the whole `facts` log is folded: both
    /// come from the one lineage member, never one from each.
    fn inherited_covers(facts: &[MusicFact], entity: &str) -> (Option<PathBuf>, Option<CoverHash>) {
        let mut projection = project(facts.to_vec());
        LineageLog::from_facts(facts).apply_to(&mut projection.tracks);
        let track = projection
            .tracks
            .iter()
            .find(|t| t.content_hash.as_str() == entity)
            .unwrap();
        (
            track.inherited_cover_art_path.clone(),
            track.inherited_cover.clone(),
        )
    }

    fn replaces_value(old: &str) -> MusicValue {
        MusicValue::Replaces(ContentHash::new(old))
    }

    #[test]
    fn a_later_path_only_member_beats_an_earlier_hash_member() {
        let s = ingest();
        let facts = vec![
            assert_fact("sha256:old1", title("O"), 1, &s),
            assert_fact("sha256:old1", cover_hash("aa"), 1, &s),
            assert_fact("sha256:mid1", title("M"), 2, &s),
            assert_fact("sha256:mid1", cover("cover-art/mid.jpg"), 2, &s),
            assert_fact("sha256:mid1", replaces_value("sha256:old1"), 3, &s),
            retract_fact("sha256:old1", title("O"), 4, &s),
            retract_fact("sha256:old1", cover_hash("aa"), 4, &s),
            assert_fact("sha256:new1", title("N"), 5, &s),
            assert_fact("sha256:new1", replaces_value("sha256:mid1"), 6, &s),
            assert_fact("sha256:new1", replaces_value("sha256:old1"), 6, &s),
            retract_fact("sha256:mid1", title("M"), 7, &s),
            retract_fact("sha256:mid1", cover("cover-art/mid.jpg"), 7, &s),
            retract_fact("sha256:mid1", replaces_value("sha256:old1"), 7, &s),
        ];
        assert_eq!(
            inherited_covers(&facts, "sha256:new1"),
            (Some(PathBuf::from("cover-art/mid.jpg")), None)
        );
        assert_eq!(effective_cover_hash(&facts, "sha256:new1"), None);
    }

    #[test]
    fn a_member_re_ingested_with_a_path_only_leaves_no_stale_hash() {
        let s = ingest();
        let facts = vec![
            assert_fact("sha256:old1", title("O"), 1, &s),
            assert_fact("sha256:old1", cover("cover-art/p1.jpg"), 1, &s),
            assert_fact("sha256:old1", cover_hash("aa"), 1, &s),
            assert_fact("sha256:new1", title("N"), 2, &s),
            assert_fact("sha256:new1", replaces_value("sha256:old1"), 3, &s),
            retract_fact("sha256:old1", title("O"), 4, &s),
            retract_fact("sha256:old1", cover("cover-art/p1.jpg"), 4, &s),
            retract_fact("sha256:old1", cover_hash("aa"), 4, &s),
            // The same file comes back with a path only, and is merged again.
            assert_fact("sha256:old1", title("O"), 5, &s),
            assert_fact("sha256:old1", cover("cover-art/re.jpg"), 5, &s),
            assert_fact("sha256:new2", title("N2"), 6, &s),
            assert_fact("sha256:new2", replaces_value("sha256:old1"), 7, &s),
            retract_fact("sha256:old1", title("O"), 8, &s),
            retract_fact("sha256:old1", cover("cover-art/re.jpg"), 8, &s),
        ];
        assert_eq!(
            inherited_covers(&facts, "sha256:new2"),
            (Some(PathBuf::from("cover-art/re.jpg")), None)
        );
    }

    #[test]
    fn members_replaced_at_the_same_moment_give_both_kinds_from_one_of_them() {
        let s = ingest();
        // By path `b` is the smaller, by hash `a` is: a value order would mix them.
        let facts = vec![
            assert_fact("sha256:a1", title("A"), 1, &s),
            assert_fact("sha256:a1", cover("cover-art/z.jpg"), 1, &s),
            assert_fact("sha256:a1", cover_hash("01"), 1, &s),
            assert_fact("sha256:b1", title("B"), 1, &s),
            assert_fact("sha256:b1", cover("cover-art/a.jpg"), 1, &s),
            assert_fact("sha256:b1", cover_hash("ff"), 1, &s),
            assert_fact("sha256:c1", title("C"), 2, &s),
            assert_fact("sha256:c1", replaces_value("sha256:a1"), 3, &s),
            assert_fact("sha256:c1", replaces_value("sha256:b1"), 3, &s),
            retract_fact("sha256:a1", title("A"), 4, &s),
            retract_fact("sha256:b1", title("B"), 4, &s),
        ];
        let (path, hash) = inherited_covers(&facts, "sha256:c1");
        // The member with the larger key is chosen, and gives its own path and hash.
        assert_eq!(path, Some(PathBuf::from("cover-art/a.jpg")));
        assert_eq!(hash, Some(hash_of("ff")));
    }

    #[test]
    fn a_legacy_only_lineage_still_shows_its_path_and_no_hash() {
        let facts = merged("sha256:new1", "sha256:old1", Some("cover-art/old.jpg"));
        assert_eq!(effective_cover_hash(&facts, "sha256:new1"), None);
        assert_eq!(
            effective_cover(&facts, "sha256:new1"),
            Some(PathBuf::from("cover-art/old.jpg"))
        );
    }

    /// The effective cover of `entity` after the whole `facts` log is folded.
    fn effective_cover(facts: &[MusicFact], entity: &str) -> Option<PathBuf> {
        let mut projection = project(facts.to_vec());
        LineageLog::from_facts(facts).apply_to(&mut projection.tracks);
        projection
            .tracks
            .iter()
            .find(|t| t.content_hash.as_str() == entity)
            .and_then(|t| t.effective_cover_art_path().map(Path::to_path_buf))
    }

    /// A finished merge: `winner` replaces `loser`, whose facts are retracted.
    fn merged(winner: &str, loser: &str, loser_cover: Option<&str>) -> Vec<MusicFact> {
        let s = ingest();
        let mut facts = vec![assert_fact(loser, title("L"), 1, &s)];
        facts.extend(loser_cover.map(|c| assert_fact(loser, cover(c), 1, &s)));
        facts.extend([
            assert_fact(winner, title("W"), 2, &s),
            assert_fact(winner, MusicValue::Replaces(ContentHash::new(loser)), 3, &s),
            retract_fact(loser, title("L"), 4, &s),
        ]);
        facts.extend(loser_cover.map(|c| retract_fact(loser, cover(c), 4, &s)));
        facts
    }

    #[test]
    fn a_replacing_track_without_a_cover_shows_the_cover_of_the_one_it_replaced() {
        let facts = merged("sha256:new1", "sha256:old1", Some("cover-art/old.jpg"));
        assert_eq!(
            effective_cover(&facts, "sha256:new1"),
            Some(PathBuf::from("cover-art/old.jpg"))
        );
        // The file's own fact stays the file's own.
        let tracks = project(facts).tracks;
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].cover_art_path, None);
    }

    #[test]
    fn a_chain_of_three_follows_the_replaces_up_to_the_oldest_cover() {
        let s = ingest();
        let mut facts = merged("sha256:b1", "sha256:a1", Some("cover-art/a.jpg"));
        // C replaces B, and carries the forward-inherited `Replaces(A)` (ADR-004).
        facts.extend([
            assert_fact("sha256:c1", title("C"), 5, &s),
            assert_fact(
                "sha256:c1",
                MusicValue::Replaces(ContentHash::new("sha256:b1")),
                6,
                &s,
            ),
            assert_fact(
                "sha256:c1",
                MusicValue::Replaces(ContentHash::new("sha256:a1")),
                6,
                &s,
            ),
            retract_fact("sha256:b1", title("W"), 7, &s),
            retract_fact(
                "sha256:b1",
                MusicValue::Replaces(ContentHash::new("sha256:a1")),
                7,
                &s,
            ),
        ]);
        assert_eq!(
            effective_cover(&facts, "sha256:c1"),
            Some(PathBuf::from("cover-art/a.jpg"))
        );
    }

    #[test]
    fn the_nearest_ancestor_with_a_cover_wins_in_a_chain_still_live() {
        let s = ingest();
        // A (cover a) <- B (cover b) <- C, all live, as an unfinished merge leaves them.
        let facts = vec![
            assert_fact("sha256:a1", title("A"), 1, &s),
            assert_fact("sha256:a1", cover("cover-art/a.jpg"), 1, &s),
            assert_fact("sha256:b1", title("B"), 2, &s),
            assert_fact("sha256:b1", cover("cover-art/b.jpg"), 2, &s),
            assert_fact(
                "sha256:b1",
                MusicValue::Replaces(ContentHash::new("sha256:a1")),
                3,
                &s,
            ),
            assert_fact("sha256:c1", title("C"), 4, &s),
            assert_fact(
                "sha256:c1",
                MusicValue::Replaces(ContentHash::new("sha256:b1")),
                5,
                &s,
            ),
            assert_fact(
                "sha256:c1",
                MusicValue::Replaces(ContentHash::new("sha256:a1")),
                5,
                &s,
            ),
        ];
        assert_eq!(
            effective_cover(&facts, "sha256:c1"),
            Some(PathBuf::from("cover-art/b.jpg"))
        );
    }

    #[test]
    fn the_replacing_tracks_own_cover_wins_over_the_ancestors() {
        let s = ingest();
        let mut facts = merged("sha256:new1", "sha256:old1", Some("cover-art/old.jpg"));
        facts.push(assert_fact(
            "sha256:new1",
            cover("cover-art/new.jpg"),
            5,
            &s,
        ));
        assert_eq!(
            effective_cover(&facts, "sha256:new1"),
            Some(PathBuf::from("cover-art/new.jpg"))
        );
    }

    #[test]
    fn the_effective_cover_does_not_depend_on_where_the_log_is_cut() {
        let facts = merged("sha256:new1", "sha256:old1", Some("cover-art/old.jpg"));
        // The order of the stream matters (a cover retracted before the `Replaces` is
        // gone, the merge's own retracts come after it), but a log recorded in pieces
        // and appended in order reads like the whole.
        for cut in 0..=facts.len() {
            let (early, late) = facts.split_at(cut);
            let mut log = LineageLog::from_facts(early);
            log.merge(LineageLog::from_facts(late));
            let mut tracks = project(facts.clone()).tracks;
            log.apply_to(&mut tracks);
            assert_eq!(
                tracks[0].effective_cover_art_path(),
                Some(Path::new("cover-art/old.jpg")),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn a_replaced_track_without_a_cover_gives_none() {
        let facts = merged("sha256:new1", "sha256:old1", None);
        assert_eq!(effective_cover(&facts, "sha256:new1"), None);
    }

    /// FLAC A (cover a) wins over MP3 B (cover b); b stays as A's fallback until the
    /// orphan cleanup sweeps it. Then C, with no cover, replaces A and the
    /// forward-inherited B. A was replaced last, so C shows a's file, and not b's, which
    /// is the one asserted later and is nobody's fallback now.
    fn quality_ordered_chain() -> Vec<MusicFact> {
        let s = ingest();
        vec![
            assert_fact("sha256:a1", title("A"), 1, &s),
            assert_fact("sha256:a1", cover("cover-art/a.jpg"), 1, &s),
            assert_fact("sha256:b1", title("B"), 2, &s),
            assert_fact("sha256:b1", cover("cover-art/b.jpg"), 2, &s),
            replaces("sha256:a1", "sha256:b1", 3),
            retract_fact("sha256:b1", title("B"), 4, &s),
            retract_fact("sha256:b1", cover("cover-art/b.jpg"), 4, &s),
            assert_fact("sha256:c1", title("C"), 5, &s),
            replaces("sha256:c1", "sha256:a1", 6),
            replaces("sha256:c1", "sha256:b1", 6),
            retract_fact("sha256:a1", title("A"), 7, &s),
            retract_fact("sha256:a1", cover("cover-art/a.jpg"), 7, &s),
            retract_fact(
                "sha256:a1",
                MusicValue::Replaces(ContentHash::new("sha256:b1")),
                7,
                &s,
            ),
        ]
    }

    #[test]
    fn the_nearest_ancestor_is_the_one_replaced_last_not_the_one_asserted_last() {
        assert_eq!(
            effective_cover(&quality_ordered_chain(), "sha256:c1"),
            Some(PathBuf::from("cover-art/a.jpg"))
        );
    }

    #[test]
    fn a_cover_retracted_before_the_merge_is_not_inherited() {
        let s = ingest();
        let mut facts = vec![
            assert_fact("sha256:old1", title("L"), 1, &s),
            assert_fact("sha256:old1", cover("cover-art/old.jpg"), 1, &s),
            // The user took the cover away before the merge.
            retract_fact("sha256:old1", cover("cover-art/old.jpg"), 2, &s),
        ];
        facts.extend([
            assert_fact("sha256:new1", title("W"), 3, &s),
            assert_fact(
                "sha256:new1",
                MusicValue::Replaces(ContentHash::new("sha256:old1")),
                4,
                &s,
            ),
            retract_fact("sha256:old1", title("L"), 5, &s),
        ]);
        assert_eq!(effective_cover(&facts, "sha256:new1"), None);
    }

    /// `old1` was merged into `new1`, then ingested again (with `again` as its cover) and
    /// is merged into `other1`.
    fn merged_again(again: Option<&str>) -> Vec<MusicFact> {
        let s = ingest();
        let mut facts = merged("sha256:new1", "sha256:old1", Some("cover-art/old.jpg"));
        facts.push(assert_fact("sha256:old1", title("L again"), 5, &s));
        facts.extend(again.map(|c| assert_fact("sha256:old1", cover(c), 5, &s)));
        facts.extend([
            assert_fact("sha256:other1", title("O"), 6, &s),
            replaces("sha256:other1", "sha256:old1", 7),
            retract_fact("sha256:old1", title("L again"), 8, &s),
        ]);
        facts.extend(again.map(|c| retract_fact("sha256:old1", cover(c), 8, &s)));
        facts
    }

    #[test]
    fn a_track_ingested_again_and_merged_again_gives_its_new_cover() {
        let facts = merged_again(Some("cover-art/again.jpg"));
        assert_eq!(
            effective_cover(&facts, "sha256:other1"),
            Some(PathBuf::from("cover-art/again.jpg"))
        );
    }

    #[test]
    fn a_cover_retracted_after_the_re_ingest_is_not_inherited_by_the_second_merge() {
        let s = ingest();
        let mut facts = merged("sha256:new1", "sha256:old1", Some("cover-art/old.jpg"));
        facts.extend([
            assert_fact("sha256:old1", title("L again"), 5, &s),
            assert_fact("sha256:old1", cover("cover-art/again.jpg"), 5, &s),
            retract_fact("sha256:old1", cover("cover-art/again.jpg"), 6, &s),
            assert_fact("sha256:other1", title("O"), 7, &s),
            replaces("sha256:other1", "sha256:old1", 8),
            retract_fact("sha256:old1", title("L again"), 9, &s),
        ]);
        assert_eq!(effective_cover(&facts, "sha256:other1"), None);
    }

    #[test]
    fn a_track_ingested_again_without_a_cover_keeps_the_snapshot_of_its_first_merge() {
        // Only a cover asserted after the merge reopens the key.
        assert_eq!(
            effective_cover(&merged_again(None), "sha256:other1"),
            Some(PathBuf::from("cover-art/old.jpg"))
        );
    }

    #[test]
    fn a_replaces_that_is_retracted_again_clears_the_inheritance() {
        let s = ingest();
        let mut facts = merged("sha256:new1", "sha256:old1", Some("cover-art/old.jpg"));
        // An unmerge: the winner lets go of the loser.
        facts.push(retract_fact(
            "sha256:new1",
            MusicValue::Replaces(ContentHash::new("sha256:old1")),
            5,
            &s,
        ));
        assert_eq!(effective_cover(&facts, "sha256:new1"), None);
    }

    // ---- play histories --------------------------------------------------------

    fn ingest() -> FactSource {
        src("ingest", "1.0.0")
    }

    /// A fact that makes `entity` a live track.
    fn live(entity: &str) -> MusicFact {
        assert_fact(entity, title("T"), 1, &ingest())
    }

    fn started(entity: &str, at: u32) -> MusicFact {
        let value = MusicValue::TrackStarted(StartReason::OnRequest);
        assert_fact(entity, value, at, &src("playback", "1.0.0"))
    }

    fn stopped(entity: &str, at: u32) -> MusicFact {
        let value = MusicValue::TrackStopped(StopReason::OnSkip);
        assert_fact(entity, value, at, &src("playback", "1.0.0"))
    }

    fn replaces(winner: &str, loser: &str, at: u32) -> MusicFact {
        let value = MusicValue::Replaces(ContentHash::new(loser));
        assert_fact(winner, value, at, &ingest())
    }

    /// The history of the live track `hash` in the projection of `facts`.
    fn history_of(facts: &[MusicFact], hash: &str) -> PlayHistory {
        let p = project(facts.to_vec());
        let track = p
            .tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash)
            .expect("the track is live");
        p.lineage.resolved(&p.tracks).history(track)
    }

    /// Each play as `start-stop` by day of the month; either side empty when missing.
    fn shape(history: &PlayHistory) -> Vec<String> {
        use chrono::Datelike;
        history
            .plays
            .iter()
            .map(|play| match play {
                Play::Started { at, stop, .. } => format!(
                    "{}-{}",
                    at.day(),
                    stop.map_or(String::new(), |s| s.at.day().to_string())
                ),
                Play::StopOnly(stop) => format!("-{}", stop.at.day()),
            })
            .collect()
    }

    #[test]
    fn a_losers_short_key_plays_show_on_the_winner_and_apply_to_agrees() {
        let winner = "sha256:aabbccdd11223344556677";
        let loser = "sha256:99887766aabbccddeeff00";
        let mut facts = vec![live(winner), live(loser)];
        // Older playback wrote the loser's plays under its 8-character key.
        for day in [2, 4, 6, 8] {
            facts.push(started("sha256:99887766", day));
            facts.push(stopped("sha256:99887766", day + 1));
        }
        facts.push(replaces(winner, loser, 20));
        facts.push(retract_fact(loser, title("T"), 21, &ingest()));

        let p = project(facts.clone());
        assert_eq!(p.tracks.len(), 1, "the loser is gone");
        let history = p.lineage.resolved(&p.tracks).history(&p.tracks[0]);
        assert_eq!(history.count(), 4);
        assert_eq!(shape(&history), ["2-3", "4-5", "6-7", "8-9"]);

        let mut tracks = p.tracks;
        LineageLog::from_facts(&facts).apply_to(&mut tracks);
        assert_eq!(tracks[0].last_started, Some(ts(8)));
        assert_eq!(tracks[0].last_stopped, Some(ts(9)));
        assert_eq!(tracks[0].last_started, history.last_started());
        assert_eq!(tracks[0].last_stopped, history.last_stopped());
    }

    #[test]
    fn twelve_character_keys_count_and_a_shared_short_key_credits_nobody() {
        let a = "sha256:aabbccdd0011223344";
        let b = "sha256:aabbccdd9988776655";
        let c = "sha256:eeff0011aabbccddee";
        let facts = vec![
            live(a),
            live(b),
            live(c),
            // a's 12-character key: only a starts with it.
            started("sha256:aabbccdd0011", 2),
            // The 8-character key a and b share: it belongs to nobody.
            started("sha256:aabbccdd", 3),
            // c's 8-character key, and its 12-character key.
            started("sha256:eeff0011", 4),
            started("sha256:eeff0011aabb", 5),
        ];
        assert_eq!(shape(&history_of(&facts, a)), ["2-"]);
        assert_eq!(shape(&history_of(&facts, b)), Vec::<String>::new());
        assert_eq!(shape(&history_of(&facts, c)), ["4-", "5-"]);
    }

    #[test]
    fn a_full_and_a_short_key_in_one_lineage_count_each_play_once() {
        let winner = "sha256:aabbccdd11223344556677";
        // The winner replaces the legacy short hash its own full hash starts with, so
        // the short key is reached twice: as the winner's 8-character key, and as a
        // member of its lineage.
        let facts = vec![
            live(winner),
            replaces(winner, "sha256:aabbccdd", 5),
            started("sha256:aabbccdd", 2),
            stopped("sha256:aabbccdd", 3),
            started(winner, 6),
            stopped(winner, 7),
        ];
        let history = history_of(&facts, winner);
        assert_eq!(history.count(), 2);
        assert_eq!(shape(&history), ["2-3", "6-7"]);
    }

    #[test]
    fn a_transitive_chain_credits_every_ancestor_and_no_descendant() {
        let (w, m, l) = (
            "sha256:aaaaaaaaaaaaaaaa",
            "sha256:bbbbbbbbbbbbbbbb",
            "sha256:cccccccccccccccc",
        );
        // An unfinished merge keeps M live, with its own `Replaces`.
        let facts = vec![
            live(w),
            live(m),
            replaces(w, m, 8),
            replaces(m, l, 9),
            started(l, 2),
            stopped(l, 3),
            started(m, 4),
            stopped(m, 5),
            started(w, 6),
            stopped(w, 7),
        ];
        assert_eq!(
            shape(&history_of(&facts, w)),
            ["2-3", "4-5", "6-7"],
            "W -> M -> L"
        );
        assert_eq!(shape(&history_of(&facts, m)), ["2-3", "4-5"]);
    }

    #[test]
    fn a_start_opens_a_play_and_the_next_stop_closes_it() {
        let w = "sha256:aaaaaaaaaaaaaaaa";
        // (events in log order, S<day> a start and T<day> a stop; the plays they pair into)
        let cases: [(&str, &[&str]); 8] = [
            ("S1 T2", &["1-2"]),
            ("S1 S2 T3", &["1-", "2-3"]),
            ("T1", &["-1"]),
            ("S1 T2 T3", &["1-2", "-3"]),
            ("S1", &["1-"]),
            ("T1 S2 T3", &["-1", "2-3"]),
            // A stop logged before a start of the same instant still closes it.
            ("T2 S2", &["2-2"]),
            // Events are paired in time order, not log order.
            ("T3 S1", &["1-3"]),
        ];
        for (script, expected) in cases {
            let mut facts = vec![live(w)];
            for word in script.split(' ') {
                let fact = match word.split_at(1) {
                    ("S", day) => started(w, day.parse().unwrap()),
                    (_, day) => stopped(w, day.parse().unwrap()),
                };
                facts.push(fact);
            }
            assert_eq!(shape(&history_of(&facts, w)), expected, "{script}");
        }
    }

    #[test]
    fn a_history_says_how_many_times_and_when() {
        let w = "sha256:aaaaaaaaaaaaaaaa";
        let facts = vec![
            live(w),
            started(w, 1),
            stopped(w, 2),
            started(w, 5),
            stopped(w, 9),
            stopped(w, 11),
        ];
        let history = history_of(&facts, w);
        assert_eq!(history.count(), 3, "a stop with no start is a play too");
        assert_eq!(history.last_started(), Some(ts(5)));
        assert_eq!(history.last_stopped(), Some(ts(11)));
        assert_eq!(history.last_played(), Some(ts(11)));

        let never = history_of(&[live(w)], w);
        assert_eq!(never.count(), 0);
        assert_eq!(never.last_played(), None);
        assert_eq!(never.last_started(), None);
        assert_eq!(never.last_stopped(), None);
    }

    #[test]
    fn retracted_plays_are_not_counted_twice_or_at_all() {
        let w = "sha256:aaaaaaaaaaaaaaaa";
        let play = src("playback", "1.0.0");
        let facts = vec![
            live(w),
            started(w, 2),
            retract_fact(
                w,
                MusicValue::TrackStarted(StartReason::OnRequest),
                3,
                &play,
            ),
            retract_fact(w, MusicValue::TrackStopped(StopReason::OnSkip), 4, &play),
        ];
        let history = history_of(&facts, w);
        assert_eq!(shape(&history), ["2-"], "the retracts are not plays");
        assert_eq!(history.last_stopped(), None);
    }

    #[test]
    fn recent_lists_the_newest_plays_first_with_inherited_ones() {
        let (a, b, l) = (
            "sha256:aaaaaaaaaaaaaaaa",
            "sha256:bbbbbbbbbbbbbbbb",
            "sha256:cccccccccccccccc",
        );
        // A replaces L, which is gone; L's play is A's.
        let facts = vec![
            live(a),
            live(b),
            replaces(a, l, 20),
            started(a, 2),
            stopped(a, 3),
            started(b, 4),
            started(l, 5),
            stopped(l, 6),
            started(a, 7),
        ];
        let p = project(facts);
        let recent = |n| {
            p.lineage
                .recent(&p.tracks, n)
                .into_iter()
                .map(|(i, play)| {
                    let hash = p.tracks[i].content_hash.as_str().to_owned();
                    let history = PlayHistory { plays: vec![play] };
                    (hash, shape(&history).remove(0))
                })
                .collect::<Vec<_>>()
        };
        let all = vec![
            (a.to_owned(), "7-".to_owned()),
            (a.to_owned(), "5-6".to_owned()),
            (b.to_owned(), "4-".to_owned()),
            (a.to_owned(), "2-3".to_owned()),
        ];
        assert_eq!(recent(10), all);
        assert_eq!(recent(3), all[..3], "n cuts the oldest");
        assert_eq!(recent(0), vec![]);
    }

    #[test]
    fn recent_plays_page_newest_first_by_the_cursor_of_the_last_entry() {
        let (a, b) = ("sha256:aaaaaaaaaaaaaaaa", "sha256:bbbbbbbbbbbbbbbb");
        let p = project(vec![
            live(a),
            live(b),
            started(a, 2),
            started(b, 4),
            started(a, 7),
            started(b, 9),
        ]);
        let page = |before: Option<&library_ipc_protocol::PlayCursor>, n| {
            p.lineage.recent_plays(&p.tracks, n, before)
        };
        let all = page(None, 10);
        assert_eq!(all.len(), 4);
        assert!(
            all.windows(2).all(|w| w[0].at_ms > w[1].at_ms),
            "newest first"
        );
        assert_eq!(page(None, 2), all[..2], "the first page is the newest");
        // The cursor is that of the last play shown: the next page starts after it.
        assert_eq!(
            page(Some(&all[1].cursor()), 2),
            all[2..],
            "the second page continues"
        );
        assert_eq!(
            [page(None, 3), page(Some(&all[2].cursor()), 3)].concat(),
            all,
            "the pages are the whole list"
        );
        assert!(
            page(Some(&all[3].cursor()), 2).is_empty(),
            "nothing is older than the oldest"
        );
    }

    /// Two live tracks that both inherit one play (an unfinished merge) hold it at the same
    /// instant: a page boundary between them loses neither and repeats neither.
    #[test]
    fn a_play_two_live_tracks_inherit_is_listed_once_for_each_across_pages() {
        let (a, b, l) = (
            "sha256:aaaaaaaaaaaaaaaa",
            "sha256:bbbbbbbbbbbbbbbb",
            "sha256:cccccccccccccccc",
        );
        let p = project(vec![
            live(a),
            live(b),
            replaces(a, l, 20),
            replaces(b, l, 21),
            started(l, 5),
            started(a, 2),
        ]);
        let whole = p.lineage.recent_plays(&p.tracks, 10, None);
        let listed: Vec<_> = whole.iter().map(|r| r.hash.as_str()).collect();
        assert_eq!(listed, [a, b, a], "the play at 5 for a and b, a's own at 2");
        let mut walked = Vec::new();
        let mut before = None;
        loop {
            let page = p.lineage.recent_plays(&p.tracks, 1, before.as_ref());
            let Some(last) = page.last() else { break };
            before = Some(last.cursor());
            walked.extend(page);
        }
        assert_eq!(walked, whole);
    }

    #[test]
    fn recent_page_leaves_out_hidden_tracks() {
        let (a, b) = ("sha256:aaaaaaaaaaaaaaaa", "sha256:bbbbbbbbbbbbbbbb");
        let mut p = project(vec![live(a), live(b), started(a, 2), started(b, 4)]);
        let hidden = p
            .tracks
            .iter()
            .position(|t| t.content_hash.as_str() == b)
            .unwrap();
        p.tracks[hidden].deleted_at = chrono::DateTime::from_timestamp(1_000, 0);
        let shown: Vec<_> = p
            .lineage
            .recent_page(&p.tracks, None, 10)
            .into_iter()
            .map(|(i, _)| p.tracks[i].content_hash.as_str().to_owned())
            .collect();
        assert_eq!(shown, vec![a.to_owned()]);
    }

    #[test]
    fn project_lines_records_the_same_plays_as_the_facts() {
        let w = "sha256:aaaaaaaaaaaaaaaa";
        let facts = vec![live(w), started(w, 2), stopped(w, 3), started(w, 4)];
        let lines: Vec<String> = facts
            .iter()
            .map(|f| serde_json::to_string(f).unwrap())
            .collect();
        let p = project_lines(lines.iter().map(String::as_str));
        let expected = LineageLog::from_facts(&facts).histories(&p.tracks);
        assert_eq!(p.lineage.histories(&p.tracks), expected);
        assert_eq!(expected[0].count(), 2, "the fixture has plays");
    }

    #[test]
    fn resolving_once_serves_every_track_like_histories_does() {
        let (a, b, l) = (
            "sha256:aaaaaaaaaaaaaaaa",
            "sha256:bbbbbbbbbbbbbbbb",
            "sha256:cccccccccccccccc",
        );
        let facts = vec![
            live(a),
            live(b),
            replaces(a, l, 20),
            started(a, 2),
            started(b, 4),
            started(l, 5),
            stopped(l, 6),
        ];
        let p = project(facts);
        let resolved = p.lineage.resolved(&p.tracks);

        let one_by_one: Vec<PlayHistory> = p.tracks.iter().map(|t| resolved.history(t)).collect();

        assert_eq!(one_by_one, p.lineage.histories(&p.tracks));
        let counts: Vec<usize> = one_by_one.iter().map(PlayHistory::count).collect();
        assert_eq!(counts.iter().sum::<usize>(), 3, "a has two plays, b one");
    }

    // ---- resolving a partial hash ----------------------------------------------

    fn entry(hash: &str, name: &str) -> IndexedTrackInfo {
        let mut t = IndexedTrackInfo::new_empty(hash.to_owned());
        t.title = Some(name.to_owned());
        t
    }

    /// The hash `partial` resolves to; panics when it does not resolve.
    fn resolved<'a>(tracks: &'a [IndexedTrackInfo], partial: &str) -> &'a str {
        match resolve_prefix(tracks, partial) {
            Ok(track) => track.content_hash.as_str(),
            Err(_) => panic!("{partial} should resolve"),
        }
    }

    #[test]
    fn a_partial_hash_resolves_to_the_one_track_it_starts() {
        let tracks = [
            entry("sha256:abcdef0011223344", "A"),
            entry("sha256:99", "B"),
        ];
        let full = "sha256:abcdef0011223344";
        assert_eq!(resolved(&tracks, "abcdef00"), full);
        assert_eq!(resolved(&tracks, "sha256:abcdef00"), full);
        assert_eq!(resolved(&tracks, "ABCDEF00"), full, "case does not matter");
        let missing = resolve_prefix(&tracks, "ffff");
        assert!(matches!(missing, Err(Unresolved::NotFound)));
    }

    #[test]
    fn duplicate_entries_of_one_hash_resolve_to_it() {
        let tracks = [entry("10e95ec1", "Track A"), entry("10e95ec1", "Track B")];
        assert_eq!(resolved(&tracks, "10e95ec1"), "10e95ec1");
    }

    #[test]
    fn a_legacy_short_hash_and_its_full_hash_resolve_to_the_full_one() {
        let full = "sha256:9fb4105eaabbccdd11223344556677889900aabb";
        let tracks = [entry("9fb4105e", "Unknown"), entry(full, "20 Minutes")];
        assert_eq!(resolved(&tracks, "9fb4105e"), full);
    }

    #[test]
    fn different_hashes_sharing_a_prefix_are_ambiguous() {
        let tracks = [
            entry("sha256:abcdef0011223344", "Track A"),
            entry("sha256:abcdef0099887766", "Track B"),
        ];
        let Err(Unresolved::Ambiguous(found)) = resolve_prefix(&tracks, "sha256:abcdef00") else {
            panic!("a real ambiguity must not resolve");
        };
        assert_eq!(found.len(), 2);
        assert_eq!(
            ambiguity_message("sha256:abcdef00", &found),
            "Ambiguous hash 'sha256:abcdef00' matches 2 tracks:\n  abcdef00 (Track A)\n  abcdef00 (Track B)"
        );
    }

    // ---- resolving a playlist entry ----------------------------------------------

    fn full_hash(tag: char) -> String {
        format!("sha256:{}", tag.to_string().repeat(64))
    }

    fn hash_entry(hash: &str) -> PlaylistEntry {
        PlaylistEntry::Track {
            hash: CanonicalHash::try_from(ContentHash::new(hash)).unwrap(),
        }
    }

    fn unresolved(error: EntryError) -> PlaylistEntry {
        PlaylistEntry::Unresolved { error }
    }

    #[test]
    fn resolve_entry_prefix_of_one_visible_track_is_its_full_hash() {
        let a = full_hash('a');
        let tracks = [entry(&a, "A"), entry(&full_hash('b'), "B")];
        assert_eq!(resolve_entry(&tracks, "aaaaaaaa"), hash_entry(&a));
        assert_eq!(resolve_entry(&tracks, "sha256:aaaa"), hash_entry(&a));
    }

    #[test]
    fn resolve_entry_full_hash_absent_from_index_is_unknown() {
        let tracks = [entry(&full_hash('b'), "B")];
        let absent = full_hash('a');
        assert_eq!(
            resolve_entry(&tracks, &absent),
            unresolved(EntryError::Unknown {
                hash: ContentHash::new(&absent)
            })
        );
    }

    #[test]
    fn resolve_entry_full_hash_of_hidden_track_is_unknown() {
        let hash = full_hash('a');
        let mut hidden = entry(&hash, "A");
        hidden.deleted_at = Some(chrono::Utc::now());
        assert_eq!(
            resolve_entry(&[hidden], &hash),
            unresolved(EntryError::Unknown {
                hash: ContentHash::new(&hash)
            })
        );
    }

    #[test]
    fn resolve_entry_treats_full_and_prefix_of_same_track_alike() {
        let a = full_hash('a');
        let visible = [entry(&a, "A")];
        assert_eq!(resolve_entry(&visible, &a), hash_entry(&a));
        assert_eq!(resolve_entry(&visible, "aaaa"), hash_entry(&a));
        let mut hidden = entry(&a, "A");
        hidden.deleted_at = Some(chrono::Utc::now());
        let hidden = [hidden];
        let full = resolve_entry(&hidden, &a);
        let prefix = resolve_entry(&hidden, "aaaa");
        assert!(matches!(full, PlaylistEntry::Unresolved { .. }));
        assert!(matches!(prefix, PlaylistEntry::Unresolved { .. }));
    }

    #[test]
    fn resolve_entry_unknown_prefix_is_unknown_naming_it() {
        let tracks = [entry(&full_hash('b'), "B")];
        assert_eq!(
            resolve_entry(&tracks, "ffff"),
            unresolved(EntryError::Unknown {
                hash: ContentHash::new("ffff")
            })
        );
    }

    #[test]
    fn resolve_entry_prefix_of_hidden_track_is_unknown() {
        let mut hidden = entry(&full_hash('a'), "A");
        hidden.deleted_at = Some(chrono::Utc::now());
        assert_eq!(
            resolve_entry(&[hidden], "aaaa"),
            unresolved(EntryError::Unknown {
                hash: ContentHash::new("aaaa")
            })
        );
    }

    #[test]
    fn resolve_entry_prefix_of_two_tracks_is_ambiguous_listing_both() {
        let (a, b) = (
            format!("sha256:ab{}", "1".repeat(62)),
            format!("sha256:ab{}", "2".repeat(62)),
        );
        let tracks = [entry(&a, "A"), entry(&b, "B")];
        assert_eq!(
            resolve_entry(&tracks, "ab"),
            unresolved(EntryError::Ambiguous {
                hash: ContentHash::new("ab"),
                candidates: vec![ContentHash::new(&a), ContentHash::new(&b)],
            })
        );
    }

    #[test]
    fn resolve_entry_ambiguous_candidates_are_distinct_in_index_order() {
        let (x, y) = (
            format!("sha256:ab{}", "1".repeat(62)),
            format!("sha256:ab{}", "2".repeat(62)),
        );
        let tracks = [entry(&x, "X"), entry(&x, "X again"), entry(&y, "Y")];
        assert_eq!(
            resolve_entry(&tracks, "ab"),
            unresolved(EntryError::Ambiguous {
                hash: ContentHash::new("ab"),
                candidates: vec![ContentHash::new(&x), ContentHash::new(&y)],
            })
        );
    }

    #[test]
    fn resolve_tracks_answers_each_hash_in_the_order_asked() {
        let tracks = [entry(&full_hash('a'), "a"), entry(&full_hash('b'), "b")];
        let asked: Vec<ContentHash> = ["bbbb", "dead", &full_hash('a'), "bbbb"]
            .into_iter()
            .map(ContentHash::new)
            .collect();
        let got = resolve_tracks(&tracks, &asked).unwrap();
        let expected: Vec<PlaylistEntry> = asked
            .iter()
            .map(|h| resolve_entry(&tracks, h.as_str()))
            .collect();
        assert_eq!(got, expected);
        assert!(matches!(got[0], PlaylistEntry::Track { .. }));
        assert!(matches!(got[1], PlaylistEntry::Unresolved { .. }));
    }

    /// A batch resolves through an index of the catalogue; every hash, at the edges of the
    /// ranges neighbours share too, resolves as a lookup of its own does.
    #[test]
    fn a_batch_resolves_prefixes_at_range_boundaries_as_single_lookups_do() {
        let mut hidden = entry(&full_hash('c'), "hidden c");
        hidden.deleted_at = Some(chrono::Utc::now());
        let mut purged = entry(&full_hash('e'), "purged e");
        purged.purged_at = Some(chrono::Utc::now());
        let tracks = vec![
            entry(&format!("sha256:ab{}", "0".repeat(62)), "ab0"),
            entry(&format!("sha256:ab{}", "f".repeat(62)), "abf"),
            entry(&format!("sha256:aa{}", "f".repeat(62)), "aaf"),
            entry(&format!("sha256:ac{}", "0".repeat(62)), "ac0"),
            entry(&format!("sha256:abf{}", "0".repeat(61)), "abf0"),
            hidden,
            entry(&full_hash('c'), "visible c"),
            entry(&format!("sha256:cc{}", "d".repeat(62)), "ccd"),
            purged,
            entry("9fb4105e", "legacy short"),
            entry(&format!("sha256:9fb4105e{}", "1".repeat(56)), "legacy full"),
            entry(&format!("sha256:{}", "A".repeat(64)), "upper case"),
        ];
        let asked: Vec<ContentHash> = [
            "a",
            "aa",
            "ab",
            "ab0",
            "abf",
            "abff",
            "abf0",
            "ac",
            "ad",
            "b",
            "",
            "c",
            "cc",
            "cccc",
            "ccd",
            "e",
            "9fb4",
            "9FB4105E",
            "sha256:ab",
            "sha256:",
            "f",
            "0",
        ]
        .into_iter()
        .map(ContentHash::new)
        .chain(
            tracks
                .iter()
                .map(|t| ContentHash::new(t.content_hash.as_str())),
        )
        .collect();
        let batch = resolve_tracks(&tracks, &asked).unwrap();
        for (hash, got) in asked.iter().zip(&batch) {
            assert_eq!(got, &resolve_entry(&tracks, hash.as_str()), "{hash:?}");
        }
    }

    /// A hash hidden and visible in the index, next to another track under one prefix: the
    /// candidates name each hash once, both from `GetTrack`'s error and from an entry.
    #[test]
    fn an_ambiguous_prefix_names_each_candidate_once() {
        let mut hidden = entry(&full_hash('c'), "hidden c");
        hidden.deleted_at = Some(chrono::Utc::now());
        let other = format!("sha256:cc{}", "d".repeat(62));
        let tracks = [
            hidden,
            entry(&full_hash('c'), "visible c"),
            entry(&other, "ccd"),
        ];
        let expected = vec![full_hash('c'), other.clone()];
        let Err(unresolved) = resolve_visible(&tracks, "cc") else {
            panic!("cc is ambiguous");
        };
        match unresolved_error("cc", unresolved) {
            ProtocolError::AmbiguousHash { candidates, .. } => assert_eq!(candidates, expected),
            other => panic!("expected AmbiguousHash, got {other:?}"),
        }
        match resolve_entry(&tracks, "cc") {
            PlaylistEntry::Unresolved {
                error: EntryError::Ambiguous { candidates, .. },
            } => assert_eq!(
                candidates,
                expected
                    .into_iter()
                    .map(ContentHash::new)
                    .collect::<Vec<_>>()
            ),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn resolve_tracks_refuses_an_empty_or_oversized_batch() {
        let tracks = [entry(&full_hash('a'), "a")];
        let max = library_ipc_protocol::MAX_RESOLVE_TRACKS;
        for n in [0, max + 1] {
            let asked = vec![ContentHash::new("aaaa"); n];
            assert!(
                matches!(
                    resolve_tracks(&tracks, &asked),
                    Err(ProtocolError::InvalidRequest { .. })
                ),
                "{n} hashes"
            );
        }
        assert_eq!(
            resolve_tracks(&tracks, &vec![ContentHash::new("aaaa"); max])
                .unwrap()
                .len(),
            max
        );
    }

    #[test]
    fn resolve_visible_prefers_the_visible_entry_of_an_identical_hash() {
        let hash = full_hash('a');
        let mut hidden = entry(&hash, "hidden");
        hidden.deleted_at = Some(chrono::Utc::now());
        let visible = entry(&hash, "visible");
        for tracks in [[hidden.clone(), visible.clone()], [visible, hidden]] {
            let Ok(track) = resolve_visible(&tracks, "aaaa") else {
                panic!("the visible entry must resolve");
            };
            assert_eq!(track.title.as_deref(), Some("visible"));
        }
    }

    #[test]
    fn resolve_visible_treats_a_hidden_track_as_not_found() {
        let mut hidden = entry(&full_hash('a'), "hidden");
        hidden.deleted_at = Some(chrono::Utc::now());
        assert!(matches!(
            resolve_visible(&[hidden], "aaaa"),
            Err(Unresolved::NotFound)
        ));
    }

    #[test]
    fn resolve_entry_prefix_of_legacy_short_and_full_of_one_track_is_the_full() {
        let full = format!("sha256:9fb4105e{}", "0".repeat(56));
        let tracks = [entry("9fb4105e", "Unknown"), entry(&full, "A")];
        assert_eq!(resolve_entry(&tracks, "9fb4"), hash_entry(&full));
    }

    #[test]
    fn resolve_entry_prefix_of_only_a_legacy_short_entity_is_not_canonical() {
        let tracks = [entry("9fb4105e", "Legacy")];
        assert_eq!(
            resolve_entry(&tracks, "9fb4"),
            unresolved(EntryError::NotCanonical {
                hash: ContentHash::new("9fb4"),
                found: ContentHash::new("9fb4105e"),
            })
        );
    }

    // ---- split-point property (ADR-014 §14) -------------------------------------

    /// A fixture log covering merges with `Replaces`, retracts by source identity (a
    /// different version of the asserting source), plays, multi-valued fields and a
    /// retract-to-empty followed by a re-assert. Split points fall between write
    /// batches; within a batch ingest writes FilePath first, and ACID never exposes half
    /// a batch.
    fn fixture() -> Vec<MusicFact> {
        let ingest1 = src("ingest", "1.0.0");
        let ingest2 = src("ingest", "2.0.0");
        let user = src("user", "1.0.0");
        let play = src("playback", "1.0.0");
        let (a, b, c, d) = (
            "sha256:aaaaaaaaaaaaaaaa",
            "sha256:bbbbbbbbbbbbbbbb",
            "sha256:cccccccccccccccc",
            "sha256:dddddddddddddddd",
        );
        let (e, f, g, h, i) = (
            "sha256:eeeeeeeeeeeeeeee",
            "sha256:ffffffffffffffff",
            "sha256:0000000000000000",
            "sha256:1111111111111111",
            "sha256:2222222222222222",
        );
        let (j, k, l) = (
            "sha256:3333333333333333",
            "sha256:4444444444444444",
            "sha256:5555555555555555",
        );
        let started = MusicValue::TrackStarted(StartReason::OnRequest);
        let stopped = MusicValue::TrackStopped(StopReason::OnSkip);
        let bpm = |v: f32| MusicValue::Bpm(music_facts::Bpm::from_f32(v).unwrap());
        vec![
            assert_fact(a, title("A"), 1, &ingest1),
            assert_fact(
                a,
                MusicValue::FilePath(PathBuf::from("a.flac")),
                1,
                &ingest1,
            ),
            assert_fact(a, MusicValue::AddedAt(ts(1)), 1, &ingest1),
            assert_fact(a, bpm(120.0), 1, &ingest1),
            assert_fact(
                a,
                MusicValue::StyleDescriptor("deep".to_owned()),
                1,
                &ingest1,
            ),
            assert_fact(a, MusicValue::StyleDescriptor("deep".to_owned()), 2, &user),
            assert_fact(a, started.clone(), 3, &play),
            assert_fact(b, title("B"), 2, &ingest1),
            assert_fact(b, MusicValue::FilePath(PathBuf::from("b.mp3")), 2, &ingest1),
            assert_fact(b, bpm(128.0), 2, &user),
            assert_fact(
                b,
                MusicValue::CoverArtPath("cover-art/b.jpg".into()),
                2,
                &ingest1,
            ),
            assert_fact(b, started.clone(), 4, &play),
            assert_fact(b, stopped.clone(), 5, &play),
            // Retract by source identity: ingest 2.0.0 cancels what ingest 1.0.0 wrote.
            retract_fact(a, bpm(120.0), 6, &ingest2),
            assert_fact(a, bpm(122.0), 6, &user),
            // The audio properties: a later assertion wins, and a retract of it falls
            // back to the one before.
            assert_fact(
                a,
                MusicValue::DurationMs(music_facts::DurationMs::new(1_000)),
                6,
                &ingest1,
            ),
            assert_fact(
                a,
                MusicValue::Bitrate(music_facts::Bitrate::new(1411)),
                6,
                &ingest1,
            ),
            assert_fact(
                a,
                MusicValue::SampleRate(music_facts::SampleRate::new(44100)),
                6,
                &ingest1,
            ),
            assert_fact(
                a,
                MusicValue::Bitrate(music_facts::Bitrate::new(320)),
                6,
                &ingest2,
            ),
            retract_fact(
                a,
                MusicValue::Bitrate(music_facts::Bitrate::new(320)),
                6,
                &ingest2,
            ),
            // Retract of a value another source asserted: no effect.
            retract_fact(b, bpm(128.0), 7, &ingest1),
            // Merge: A replaces B; B's tracked facts are retracted, its plays stay.
            assert_fact(a, MusicValue::Replaces(ContentHash::new(b)), 8, &ingest1),
            retract_fact(b, title("B"), 9, &ingest2),
            retract_fact(b, bpm(128.0), 9, &user),
            retract_fact(
                b,
                MusicValue::CoverArtPath("cover-art/b.jpg".into()),
                9,
                &ingest1,
            ),
            // Retracting an entity that is already gone.
            retract_fact(b, title("B"), 10, &ingest2),
            assert_fact(c, title("C"), 10, &ingest1),
            assert_fact(c, MusicValue::AddedAt(ts(10)), 10, &ingest1),
            assert_fact(c, started, 11, &play),
            // Retract to empty, then come back.
            retract_fact(c, title("C"), 12, &ingest1),
            assert_fact(c, title("C again"), 13, &ingest1),
            assert_fact(c, stopped, 14, &play),
            // Never live: a retract with no assertion, then a lone play.
            retract_fact(d, title("D"), 15, &ingest1),
            assert_fact(
                d,
                MusicValue::TrackStarted(StartReason::OnRequest),
                16,
                &play,
            ),
            // An unfinished merge, as an older release left it: F replaces E, and the
            // merge retracts E's title and path but misses its bpm, so E stays live.
            assert_fact(e, title("E"), 17, &ingest1),
            assert_fact(
                e,
                MusicValue::FilePath(PathBuf::from("e.flac")),
                17,
                &ingest1,
            ),
            assert_fact(e, bpm(100.0), 17, &user),
            assert_fact(f, title("F"), 18, &ingest1),
            assert_fact(f, MusicValue::Replaces(ContentHash::new(e)), 19, &ingest1),
            retract_fact(e, title("E"), 20, &ingest1),
            retract_fact(
                e,
                MusicValue::FilePath(PathBuf::from("e.flac")),
                20,
                &ingest1,
            ),
            // A finished merge whose loser is ingested again afterwards: G is not retired.
            assert_fact(g, title("G"), 17, &ingest1),
            assert_fact(f, MusicValue::Replaces(ContentHash::new(g)), 19, &ingest1),
            retract_fact(g, title("G"), 20, &ingest1),
            assert_fact(g, title("G again"), 21, &ingest1),
            // A `Replaces` that is retracted again releases its loser.
            assert_fact(h, title("H"), 22, &ingest1),
            assert_fact(i, title("I"), 22, &ingest1),
            assert_fact(i, MusicValue::Replaces(ContentHash::new(h)), 23, &ingest1),
            retract_fact(i, MusicValue::Replaces(ContentHash::new(h)), 24, &ingest1),
            // Two winners hold a `Replaces` of the live L; K's comes first, J's second.
            // J's is retracted again: L stays retired, by K, the one that still holds it.
            assert_fact(j, title("J"), 25, &ingest1),
            assert_fact(k, title("K"), 25, &ingest1),
            assert_fact(l, bpm(90.0), 25, &user),
            assert_fact(k, MusicValue::Replaces(ContentHash::new(l)), 26, &ingest1),
            assert_fact(j, MusicValue::Replaces(ContentHash::new(l)), 26, &ingest1),
            retract_fact(j, MusicValue::Replaces(ContentHash::new(l)), 27, &ingest1),
        ]
        .into_iter()
        .chain(cover_lineage_fixture())
        .collect()
    }

    /// Covers along `Replaces` (ADR-013, amendment 2026-11-17), as the merges leave the
    /// log: a quality-ordered chain where the winner's cover is older than the loser's
    /// and the next heir shows the one replaced last, and a cover the user retracted
    /// before the merge, which nobody inherits.
    fn cover_lineage_fixture() -> Vec<MusicFact> {
        let ingest1 = src("ingest", "1.0.0");
        let (qa, qb, qc) = (
            "sha256:7777777777777777",
            "sha256:8888888888888888",
            "sha256:9999999999999999",
        );
        let (qd, qe) = ("sha256:dadadadadadadada", "sha256:cececececececece");
        vec![
            assert_fact(qa, title("QA"), 10, &ingest1),
            assert_fact(qa, cover("cover-art/qa.jpg"), 10, &ingest1),
            assert_fact(qa, cover_hash("aa"), 10, &ingest1),
            assert_fact(qb, title("QB"), 11, &ingest1),
            assert_fact(qb, cover("cover-art/qb.jpg"), 11, &ingest1),
            assert_fact(qb, cover_hash("bb"), 11, &ingest1),
            assert_fact(qa, MusicValue::Replaces(ContentHash::new(qb)), 12, &ingest1),
            retract_fact(qb, title("QB"), 13, &ingest1),
            retract_fact(qb, cover("cover-art/qb.jpg"), 13, &ingest1),
            retract_fact(qb, cover_hash("bb"), 13, &ingest1),
            assert_fact(qc, title("QC"), 14, &ingest1),
            assert_fact(qc, MusicValue::Replaces(ContentHash::new(qa)), 15, &ingest1),
            assert_fact(qc, MusicValue::Replaces(ContentHash::new(qb)), 15, &ingest1),
            retract_fact(qa, title("QA"), 16, &ingest1),
            retract_fact(qa, cover("cover-art/qa.jpg"), 16, &ingest1),
            retract_fact(qa, cover_hash("aa"), 16, &ingest1),
            retract_fact(qa, MusicValue::Replaces(ContentHash::new(qb)), 16, &ingest1),
            // A cover retracted before the `Replaces`.
            assert_fact(qd, title("QD"), 17, &ingest1),
            assert_fact(qd, cover("cover-art/qd.jpg"), 17, &ingest1),
            assert_fact(qd, cover_hash("dd"), 17, &ingest1),
            retract_fact(qd, cover("cover-art/qd.jpg"), 18, &ingest1),
            retract_fact(qd, cover_hash("dd"), 18, &ingest1),
            assert_fact(qe, title("QE"), 19, &ingest1),
            assert_fact(qe, MusicValue::Replaces(ContentHash::new(qd)), 20, &ingest1),
            retract_fact(qd, title("QD"), 21, &ingest1),
        ]
    }

    fn sorted(mut tracks: Vec<IndexedTrackInfo>) -> Vec<IndexedTrackInfo> {
        tracks.sort_by(|x, y| x.content_hash.as_str().cmp(y.content_hash.as_str()));
        tracks
    }

    /// Every field of every track, rendered for comparison.
    fn render(tracks: &[IndexedTrackInfo]) -> Vec<String> {
        tracks
            .iter()
            .map(|t| {
                format!(
                    "{} title={:?} artist={:?} album={:?} label={:?} genre={:?} styles={:?} \
                     duration={:?} audio={:?} bpm={:?} key={:?} year={:?} source={:?} blob={:?} cover={:?} \
                     track={:?} disc={:?} started={:?} stopped={:?} added={:?} item={:?} \
                     deleted={:?} role={:?} energy={:?} grid={:?} cues={:?} raw={:?} \
                     retired_by={:?} inherited_cover={:?} cover_hash={:?} \
                     inherited_cover_hash={:?} prov={:?}",
                    t.content_hash.as_str(),
                    t.title,
                    t.artist,
                    t.album,
                    t.label,
                    t.genre,
                    t.styles,
                    t.duration_seconds,
                    t.audio,
                    t.bpm,
                    t.key,
                    t.year,
                    t.source,
                    t.blob_path,
                    t.cover_art_path,
                    t.track_number,
                    t.disc_number,
                    t.last_started,
                    t.last_stopped,
                    t.added_at,
                    t.item_id,
                    t.deleted_at,
                    t.role,
                    t.energy,
                    t.beat_grid,
                    t.memory_cues,
                    t.raw_file_path,
                    t.retired_by,
                    t.inherited_cover_art_path,
                    t.cover,
                    t.inherited_cover,
                    t.provenance
                        .iter()
                        .map(|(v, s)| format!("{v}|{:?}", s.identity()))
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    }

    /// Incrementally apply `facts` to `part`, then drop the entries that are not live.
    fn fold_incrementally(part: &mut Projection, facts: &[MusicFact]) {
        let mut positions: HashMap<String, usize> = part
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.content_hash.as_str().to_owned(), i))
            .collect();
        for f in facts {
            apply_fact(&mut part.tracks, &mut positions, &mut part.fact_index, f);
        }
        retain_live(&mut part.tracks);
    }

    /// The whole log folded in one go: its rendered tracks, its fact index and the
    /// play history of each track (in the order of the rendered tracks).
    struct Whole {
        rendered: Vec<String>,
        fact_index: HashMap<FactType, HashSet<String>>,
        histories: Vec<PlayHistory>,
    }

    fn whole_log(facts: &[MusicFact]) -> Whole {
        let mut whole = project(facts.to_vec());
        LineageLog::from_facts(facts).apply_to(&mut whole.tracks);
        let tracks = sorted(whole.tracks);
        Whole {
            rendered: render(&tracks),
            fact_index: whole.fact_index,
            histories: whole.lineage.histories(&tracks),
        }
    }

    fn assert_matches_whole(mut part: Projection, log: &LineageLog, expected: &Whole, label: &str) {
        log.apply_to(&mut part.tracks);
        let tracks = sorted(part.tracks);
        assert_eq!(
            log.histories(&tracks),
            expected.histories,
            "{label}: play histories"
        );
        assert_eq!(render(&tracks), expected.rendered, "{label}");
        assert_eq!(part.fact_index, expected.fact_index, "{label}: fact_index");
    }

    #[test]
    fn every_split_of_the_log_projects_the_same_tracks() {
        let facts = fixture();
        let expected = whole_log(&facts);
        assert!(!expected.rendered.is_empty());

        for k in 0..=facts.len() {
            let (prefix, suffix) = facts.split_at(k);

            // Bulk projection of the prefix, then incremental application of the suffix.
            let mut part = project(prefix.to_vec());
            let mut events = LineageLog::from_facts(prefix);
            fold_incrementally(&mut part, suffix);
            events.merge(LineageLog::from_facts(suffix));
            assert_matches_whole(part, &events, &expected, &format!("split {k}"));
        }
    }

    #[test]
    fn every_two_splits_with_a_sweep_between_project_the_same_tracks() {
        let facts = fixture();
        let expected = whole_log(&facts);

        for i in 0..=facts.len() {
            for j in i..=facts.len() {
                let (prefix, rest) = facts.split_at(i);
                let (mid, tail) = rest.split_at(j - i);

                // prefix bulk, then mid incrementally and swept, then tail incrementally.
                let mut part = project(prefix.to_vec());
                let mut events = LineageLog::from_facts(prefix);
                fold_incrementally(&mut part, mid);
                events.merge(LineageLog::from_facts(mid));
                fold_incrementally(&mut part, tail);
                events.merge(LineageLog::from_facts(tail));
                assert_matches_whole(part, &events, &expected, &format!("splits {i}/{j}"));
            }
        }
    }

    #[test]
    fn a_short_key_play_is_not_made_ambiguous_by_a_retired_non_play_entity() {
        let s = src("ingest", "1.0.0");
        let play = src("playback", "1.0.0");
        let facts = vec![
            assert_fact("sha256:aabbccdd11223344", title("Live"), 1, &s),
            // Retired, and it never had a play: it must not claim the short key.
            assert_fact("sha256:aabbccdd99887766", title("Retired"), 2, &s),
            retract_fact("sha256:aabbccdd99887766", title("Retired"), 3, &s),
            assert_fact(
                "sha256:aabbccdd",
                MusicValue::TrackStarted(StartReason::OnRequest),
                4,
                &play,
            ),
        ];
        let mut tracks = project(facts.clone()).tracks;
        assert_eq!(tracks.len(), 1);
        LineageLog::from_facts(&facts).apply_to(&mut tracks);
        assert_eq!(tracks[0].last_started, Some(ts(4)));
    }

    #[test]
    fn the_fixture_exercises_what_it_claims() {
        let facts = fixture();
        let mut p = project(facts.clone());
        LineageLog::from_facts(&facts).apply_to(&mut p.tracks);
        let tracks = sorted(p.tracks);
        let hashes: Vec<_> = tracks.iter().map(|t| t.content_hash.as_str()).collect();
        // B was merged away, D never live.
        assert_eq!(
            hashes,
            [
                "sha256:0000000000000000",
                "sha256:1111111111111111",
                "sha256:2222222222222222",
                "sha256:3333333333333333",
                "sha256:4444444444444444",
                "sha256:5555555555555555",
                "sha256:9999999999999999",
                "sha256:aaaaaaaaaaaaaaaa",
                "sha256:cccccccccccccccc",
                "sha256:cececececececece",
                "sha256:eeeeeeeeeeeeeeee",
                "sha256:ffffffffffffffff",
            ]
        );
        let by = |hash: &str| {
            tracks
                .iter()
                .find(|t| t.content_hash.as_str() == hash)
                .unwrap()
        };
        let a = by("sha256:aaaaaaaaaaaaaaaa");
        // Retract by source identity removed ingest's bpm; the user's survives.
        assert_eq!(a.bpm, Some(122.0));
        // A carries B's plays through the lineage, and its own.
        assert_eq!(a.last_started, Some(ts(4)));
        assert_eq!(a.last_stopped, Some(ts(5)));
        let history = p.lineage.resolved(&tracks).history(a);
        assert_eq!(shape(&history), ["3-", "4-5"]);
        assert_eq!(a.blob_path, PathBuf::from("blobs/aa/aaaaaaaaaaaaaaaa.flac"));
        // A has no cover of its own; B's, retracted by the merge, is the one it shows.
        assert_eq!(a.cover_art_path, None);
        assert_eq!(
            a.effective_cover_art_path(),
            Some(Path::new("cover-art/b.jpg"))
        );
        // The heir of the quality-ordered chain shows the cover of the one it replaced
        // last (qa's), not qb's, which was asserted later; a cover retracted before the
        // merge is not inherited.
        assert_eq!(
            by("sha256:9999999999999999").effective_cover_art_path(),
            Some(Path::new("cover-art/qa.jpg"))
        );
        assert_eq!(
            by("sha256:cececececececece").effective_cover_art_path(),
            None
        );
        // The hash covers follow the same lineage, apart from the paths.
        assert_eq!(
            by("sha256:9999999999999999").effective_cover(),
            Some(&hash_of("aa"))
        );
        assert_eq!(by("sha256:cececececececece").effective_cover(), None);
        // C was reset on retract-to-empty, then re-asserted.
        let c = by("sha256:cccccccccccccccc");
        assert_eq!(c.title.as_deref(), Some("C again"));
        assert_eq!(c.added_at, None);
    }

    #[test]
    fn a_loser_a_merge_did_not_finish_is_retired_and_nothing_else_is() {
        let facts = fixture();
        for (label, p) in [
            ("bulk", project(facts.clone()).tracks),
            ("incremental", {
                let mut p = project(Vec::new());
                fold_incrementally(&mut p, &facts);
                p.tracks
            }),
        ] {
            // (first hex digit of the loser, first hex digit of its winner)
            let digit = |h: &str| h.chars().nth("sha256:".len()).unwrap();
            let retired: Vec<(char, char)> = sorted(p.clone())
                .iter()
                .filter_map(|t| {
                    let winner = t.retired_by.as_deref()?;
                    Some((digit(t.content_hash.as_str()), digit(winner)))
                })
                .collect();
            // L (5) is retired by K (4): J's `Replaces` was retracted, K's still holds it.
            assert_eq!(retired, [('5', '4'), ('e', 'f')], "{label}");
            let ghost = p
                .iter()
                .find(|t| t.content_hash.as_str().contains("eeee"))
                .unwrap();
            assert!(ghost.is_retired() && ghost.is_live(), "{label}");
            // The retract of its path cleared the file, though the track outlives it.
            assert!(ghost.blob_path.as_os_str().is_empty(), "{label}");
            assert_eq!(ghost.raw_file_path, None, "{label}");
        }
    }

    #[test]
    fn a_file_path_retract_of_another_path_changes_nothing() {
        let s = src("ingest", "1.0.0");
        let path = |p: &str| MusicValue::FilePath(PathBuf::from(p));
        let facts = vec![
            assert_fact("sha256:aabbcc", title("T"), 1, &s),
            assert_fact("sha256:aabbcc", path("x.flac"), 1, &s),
            retract_fact("sha256:aabbcc", path("other.flac"), 2, &s),
        ];
        let t = project(facts).tracks.remove(0);
        assert_eq!(t.blob_path, PathBuf::from("blobs/aa/aabbcc.flac"));
    }

    // ------------------------------------------------------------------------------------------
    // #250 C4: rekordbox's cues become yours (adopt), and back (revert).
    // ------------------------------------------------------------------------------------------

    /// The grids the adoption is checked on: a whole-ms one, and one whose beats fall between
    /// milliseconds (127.33 BPM), so a beat's time is rounded and an exact cue needs its offset.
    fn adoption_grids() -> [music_facts::BeatGrid; 2] {
        [
            plain_grid(100),
            music_facts::BeatGrid::new(37, music_facts::Bpm::from_f32(127.33).unwrap(), 4),
        ]
    }

    /// A track as a rekordbox stick gives it: `grid`, and cues on and off its beats: a hot cue
    /// A on a beat, a labelled hot cue B 37 ms after one, a memory cue before one, a hot loop C
    /// of four beats and a memory loop that is no whole number of beats. Then a memory cue the
    /// user set by hand before any adoption.
    fn rekordbox_cues_log(grid: music_facts::BeatGrid) -> Vec<MusicFact> {
        let ingest = src("ingest", "1.0.0");
        let rekordbox = rekordbox();
        let mut log = vec![
            assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
            assert_fact(
                "sha256:aabbcc",
                MusicValue::FilePath(PathBuf::from("x/y.flac")),
                1,
                &ingest,
            ),
            assert_fact("sha256:aabbcc", MusicValue::BeatGrid(grid), 2, &rekordbox),
        ];
        let lattice = grid.grid().unwrap();
        let beat = |k: i64| u32::try_from(lattice.beat_ms(k)).unwrap();
        let cue = |position_ms, kind, label: Option<&str>, index| MusicValue::MemoryCue {
            position_ms,
            kind,
            label: label.map(str::to_owned),
            index,
        };
        use music_facts::CueKind::{Hot, Loop, Memory};
        for value in [
            cue(beat(2), Hot, None, Some(0)),
            cue(beat(3) + 37, Hot, Some("Drop"), Some(1)),
            cue(beat(5) - 120, Memory, Some("Intro"), None),
            cue(
                beat(6),
                Loop {
                    length_ms: beat(10) - beat(6),
                },
                None,
                Some(2),
            ),
            cue(beat(12) + 3, Loop { length_ms: 730 }, None, None),
        ] {
            log.push(assert_fact("sha256:aabbcc", value, 3, &rekordbox));
        }
        edit_cues(&mut log, library_ipc_protocol::CueEdit::Memory, beat(14)).unwrap();
        log
    }

    fn adoption_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 0).unwrap()
    }

    /// Adopt the cues the way the console does: seeing the cues shown.
    fn adopt(log: &mut Vec<MusicFact>) -> Result<(), ProtocolError> {
        let track = reloaded(log);
        let plan = track.plan_cue_adoption(track.shown_cues(), adoption_at())?;
        write_plan(log, plan);
        Ok(())
    }

    /// Revert an adoption the way the console does: seeing the cues shown.
    fn revert(log: &mut Vec<MusicFact>) -> Result<(), ProtocolError> {
        let track = reloaded(log);
        let plan = track.plan_cue_revert(track.shown_cues())?;
        write_plan(log, plan);
        Ok(())
    }

    fn adopted_from_rekordbox() -> library_ipc_protocol::CueOwner {
        library_ipc_protocol::CueOwner::Yours {
            adopted: Some(music_facts::CuesAdoption {
                from: music_facts::CueOrigin::Rekordbox,
                at: adoption_at(),
            }),
        }
    }

    /// Nothing moves: an adoption shows the very cues it was made from (to the ms, with their
    /// names, kinds, slots and loop ends, in the same order), now as the user's, and rekordbox's
    /// claims stay in the log as the record of where they came from.
    #[test]
    fn an_adoption_shows_the_same_cues_and_makes_them_yours() {
        for grid in adoption_grids() {
            let mut log = rekordbox_cues_log(grid);
            let before = reloaded(&log);
            assert_eq!(before.cue_owner(), library_ipc_protocol::CueOwner::Imported);
            adopt(&mut log).unwrap();
            let after = reloaded(&log);
            assert_eq!(after.shown_cues(), before.shown_cues(), "{grid:?}");
            assert_eq!(after.cue_owner(), adopted_from_rekordbox());
            assert_eq!(
                after.user_cues_on_beat(),
                6,
                "every cue that shows is the user's"
            );
            assert_eq!(
                after.live_cues_of(&rekordbox()),
                before.live_cues_of(&rekordbox()),
                "rekordbox's claims stay"
            );
            let info = read::track_info(&after, &AlbumCovers::default());
            assert_eq!(info.memory_cues, before.shown_cues());
            assert_eq!(info.cue_owner, Some(adopted_from_rekordbox()));
        }
    }

    /// The copies are on the nearest beats, with the offsets that keep them exact; one on its
    /// beat has none, and so is written as a cue set by hand is.
    #[test]
    fn an_adopted_cue_is_on_its_nearest_beat_with_its_offset() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        let track = reloaded(&log);
        let plan = track
            .plan_cue_adoption(track.shown_cues(), adoption_at())
            .unwrap();
        assert_eq!(
            plan.assert.first(),
            Some(&MusicValue::CuesAdopted(music_facts::CuesAdoption {
                from: music_facts::CueOrigin::Rekordbox,
                at: adoption_at(),
            })),
            "the marker, then the copies"
        );
        assert!(plan.retract.is_empty() && plan.mark.is_none());
        let beats = std::num::NonZeroU16::new;
        let on_beat = |beat, kind, label: Option<&str>, index, loop_beats, offset_ms, end| {
            MusicValue::CueOnBeat {
                beat,
                kind,
                label: label.map(str::to_owned),
                index,
                loop_beats,
                offset_ms,
                loop_end_offset_ms: end,
            }
        };
        use music_facts::CueKind::{Hot, Memory};
        assert_eq!(
            plan.assert[1..].to_vec(),
            vec![
                on_beat(2, Hot, None, Some(0), None, 0, 0),
                on_beat(3, Hot, Some("Drop"), Some(1), None, 37, 0),
                on_beat(5, Memory, Some("Intro"), None, None, -120, 0),
                on_beat(6, Hot, None, Some(2), beats(4), 0, 0),
                // 6 103 ms + 730 ms ends at 6 833 ms: its nearest beat is 13 (6 600 ms), one on.
                on_beat(12, Memory, None, None, beats(1), 3, 230),
            ]
        );
        write_plan(&mut log, plan);
        assert_eq!(
            reloaded(&log).editor_states.len(),
            2,
            "the user's mm, then the adoption"
        );
    }

    /// The cues follow their beats from now on: a nudge of the grid moves the adopted cues
    /// with it, as it moves every cue of the user's.
    #[test]
    fn adopted_cues_follow_their_beats_through_a_grid_edit() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        adopt(&mut log).unwrap();
        let before: Vec<u32> = shown_of(&log).iter().map(|c| c.position_ms).collect();
        edit_to(&mut log, 130);
        let after: Vec<u32> = shown_of(&log).iter().map(|c| c.position_ms).collect();
        assert_eq!(after, before.iter().map(|ms| ms + 30).collect::<Vec<_>>());
    }

    /// The bug of Gloria: after an adoption a deleted cue is gone, rekordbox's claim of it
    /// included, and stays gone through a reload.
    #[test]
    fn a_cue_deleted_after_the_adoption_stays_gone() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = rekordbox_cues_log(plain_grid(100));
        adopt(&mut log).unwrap();
        edit_cues(&mut log, delete_of(DeleteTarget::Hot(slot_of_n(1))), 0).unwrap();
        let track = reloaded(&log);
        assert!(
            !track.shown_cues().iter().any(|c| c.index == Some(1)),
            "{:?}",
            track.shown_cues()
        );
        assert_eq!(track.shown_cues().len(), 5);
        assert!(
            track
                .live_cues_of(&rekordbox())
                .iter()
                .any(|c| c.index == Some(1)),
            "rekordbox's B is still in the log, and does not show"
        );
        assert_eq!(track.cue_owner(), adopted_from_rekordbox());
    }

    /// "Back to rekordbox's cues": the revert drops the marker and every cue of the user's
    /// written in or after the adoption, so rekordbox's cues show again as they were, the cue the
    /// user set before the adoption stays, and the edits since are gone. One state, so `u`
    /// takes it back.
    #[test]
    fn a_revert_brings_rekordboxs_cues_back_and_drops_the_edits_since_the_adoption() {
        use library_ipc_protocol::DeleteTarget;
        let mut log = rekordbox_cues_log(plain_grid(100));
        let imported = shown_of(&log);
        adopt(&mut log).unwrap();
        edit_cues(&mut log, delete_of(DeleteTarget::Hot(slot_of_n(0))), 0).unwrap();
        edit_cues(&mut log, library_ipc_protocol::CueEdit::Memory, 8_100).unwrap();
        let edited = shown_of(&log);
        let states = reloaded(&log).editor_states.len();
        revert(&mut log).unwrap();
        let track = reloaded(&log);
        assert_eq!(track.shown_cues(), imported);
        assert_eq!(track.cue_owner(), library_ipc_protocol::CueOwner::Imported);
        assert_eq!(track.editor_states.len(), states + 1, "one state");
        assert!(matches!(
            track.plan_cue_revert(track.shown_cues()),
            Err(ProtocolError::NotAdopted)
        ),);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(shown_of(&log), edited, "u takes the revert back");
        assert_eq!(reloaded(&log).cue_owner(), adopted_from_rekordbox());
        revert(&mut log).unwrap();
        assert_eq!(shown_of(&log), imported, "and the revert reverts again");
    }

    /// The adoption is one state of the editor's history: `u` brings rekordbox's cues back and
    /// `U` makes them the user's again.
    #[test]
    fn undo_of_an_adoption_brings_rekordboxs_cues_back_and_redo_adopts_again() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        adopt(&mut log).unwrap();
        step_log(&mut log, Undo).unwrap();
        let track = reloaded(&log);
        assert_eq!(track.cue_owner(), library_ipc_protocol::CueOwner::Imported);
        assert_eq!(track.user_cues_on_beat(), 1, "the user's own mm stays");
        step_log(&mut log, Redo).unwrap();
        assert_eq!(reloaded(&log).cue_owner(), adopted_from_rekordbox());
        revert(&mut log).unwrap();
        assert_eq!(
            reloaded(&log).user_cues_on_beat(),
            1,
            "a redone adoption reverts too"
        );
    }

    /// Compare-and-set as for any cue write, and nothing to adopt or revert is a refusal: nothing
    /// is written either way.
    #[test]
    fn adopt_and_revert_refuse_stale_cues_and_what_there_is_not() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        let track = reloaded(&log);
        let stale = track.shown_cues()[1..].to_vec();
        assert!(matches!(
            track.plan_cue_adoption(stale.clone(), adoption_at()),
            Err(ProtocolError::CueChanged(now))
                if now.cue_owner == Some(library_ipc_protocol::CueOwner::Imported)
        ));
        assert!(matches!(
            track.plan_cue_revert(track.shown_cues()),
            Err(ProtocolError::NotAdopted)
        ),);
        adopt(&mut log).unwrap();
        let track = reloaded(&log);
        assert!(matches!(
            track.plan_cue_revert(stale),
            Err(ProtocolError::CueChanged(_))
        ));
        assert!(
            matches!(
                track.plan_cue_adoption(track.shown_cues(), adoption_at()),
                Err(ProtocolError::NothingToAdopt)
            ),
            "adopted cues are the user's already"
        );
    }

    /// A track whose cues are all the user's has nothing to adopt and says they are the user's;
    /// one with no grid has no beat to put a cue on.
    #[test]
    fn cues_that_are_all_yours_have_nothing_to_adopt_and_no_grid_takes_none() {
        let mut log = track_with_grids_log(&[(100, false)]);
        let track = reloaded(&log);
        let yours = library_ipc_protocol::CueOwner::Yours { adopted: None };
        assert_eq!(track.cue_owner(), yours, "no cues at all");
        edit_cues(&mut log, library_ipc_protocol::CueEdit::Memory, 600).unwrap();
        let track = reloaded(&log);
        assert_eq!(track.cue_owner(), yours);
        assert!(matches!(
            track.plan_cue_adoption(track.shown_cues(), adoption_at()),
            Err(ProtocolError::NothingToAdopt)
        ),);
        let ingest = src("ingest", "1.0.0");
        let gridless = vec![
            assert_fact("sha256:aabbcc", title("T"), 1, &ingest),
            assert_fact("sha256:aabbcc", hot_cue_at(1_100, 0), 2, &rekordbox()),
        ];
        let track = reloaded(&gridless);
        assert_eq!(track.cue_owner(), library_ipc_protocol::CueOwner::Imported);
        assert!(matches!(
            track.plan_cue_adoption(track.shown_cues(), adoption_at()),
            Err(ProtocolError::NoGrid)
        ),);
    }

    /// Push a rekordbox claim of `value` onto `log`, stamped after it.
    fn rekordbox_claims(log: &mut Vec<MusicFact>, value: MusicValue) {
        let at = last_stamp(log) + chrono::Duration::seconds(1);
        log.push(Fact::new(
            ContentHash::new("sha256:aabbcc"),
            value,
            at,
            rekordbox(),
            Operation::Assert,
        ));
    }

    fn rekordbox_memory_cue(position_ms: u32) -> MusicValue {
        MusicValue::MemoryCue {
            position_ms,
            kind: music_facts::CueKind::Memory,
            label: None,
            index: None,
        }
    }

    /// The user's `mm` and rekordbox's unlabelled memory cue on the same beat are one cue that
    /// shows once, as the user's. The adoption writes no copy of it, so a revert leaves the
    /// user's own cue alone: the cues are the same before the adoption, after it and after the
    /// revert.
    #[test]
    fn a_cue_equal_to_one_of_the_users_shows_once_and_survives_an_adoption_and_its_revert() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        rekordbox_claims(&mut log, rekordbox_memory_cue(7_100)); // the user's mm is on beat 14
        let before = shown_of(&log);
        assert_eq!(before.iter().filter(|c| c.position_ms == 7_100).count(), 1);
        assert_eq!(before.len(), 6);
        adopt(&mut log).unwrap();
        assert_eq!(shown_of(&log), before);
        revert(&mut log).unwrap();
        assert_eq!(shown_of(&log), before);
        assert_eq!(
            reloaded(&log).user_cues_on_beat(),
            1,
            "the user's own mm is still theirs"
        );
    }

    /// Two rekordbox copies of a track can claim one hot slot, and both show. A user's slot holds
    /// one cue, so the adoption keeps the earlier one in the slot and the later one as a memory
    /// cue, which is how the CDJ export writes it already: nothing moves.
    #[test]
    fn a_second_cue_of_one_hot_slot_is_adopted_as_a_memory_cue() {
        let mut log = track_with_grids_log(&[(100, false)]);
        rekordbox_claims(&mut log, hot_cue_at(1_100, 0));
        rekordbox_claims(&mut log, hot_cue_at(2_100, 0));
        assert_eq!(shown_of(&log), vec![hot(1_100, 0), hot(2_100, 0)]);
        adopt(&mut log).unwrap();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0), memory(2_100)]);
        revert(&mut log).unwrap();
        assert_eq!(shown_of(&log), vec![hot(1_100, 0), hot(2_100, 0)]);
    }

    /// A revert goes back to the editor state before the adoption, not to a place in the log: a
    /// cue the user set before the adoption and deleted after it comes back.
    #[test]
    fn a_revert_brings_back_a_cue_of_the_users_deleted_after_the_adoption() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        let imported = shown_of(&log);
        adopt(&mut log).unwrap();
        edit_cues(
            &mut log,
            delete_of(library_ipc_protocol::DeleteTarget::OnBeat),
            7_100,
        )
        .unwrap();
        assert_eq!(
            reloaded(&log).user_cues_on_beat(),
            5,
            "the user's mm is gone"
        );
        edit_to(&mut log, 130);
        revert(&mut log).unwrap();
        let track = reloaded(&log);
        assert_eq!(track.user_cues_on_beat(), 1, "and back");
        assert_eq!(
            track.beat_grid.map(|g| g.first_beat_ms),
            Some(130),
            "the grid stays as it is"
        );
        assert_eq!(
            track
                .shown_cues()
                .iter()
                .find(|c| c.kind == music_facts::CueKind::Memory && c.label.is_none()),
            Some(&memory(7_130)),
            "the user's mm follows its beat"
        );
        edit_to(&mut log, 100);
        assert_eq!(shown_of(&log), imported);
    }

    /// A cue of the user's from before the adoption, deleted after it and put back by `u`, is
    /// written again later in the log: it is still the state before the adoption, so a revert
    /// keeps it.
    #[test]
    fn a_revert_keeps_a_cue_of_the_users_deleted_and_undone_after_the_adoption() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        let imported = shown_of(&log);
        adopt(&mut log).unwrap();
        edit_cues(
            &mut log,
            delete_of(library_ipc_protocol::DeleteTarget::OnBeat),
            7_100,
        )
        .unwrap();
        step_log(&mut log, Undo).unwrap();
        assert_eq!(reloaded(&log).user_cues_on_beat(), 6);
        revert(&mut log).unwrap();
        assert_eq!(shown_of(&log), imported);
        assert_eq!(reloaded(&log).user_cues_on_beat(), 1);
    }

    /// Only rekordbox's cues are adopted, so the adoption says where they came from: a cue of
    /// another source (an older import, a script) among them refuses it, and nothing is written.
    #[test]
    fn an_adoption_of_cues_that_are_not_all_rekordboxs_is_refused() {
        for with_rekordbox in [false, true] {
            let mut log = track_with_grids_log(&[(100, false)]);
            if with_rekordbox {
                rekordbox_claims(&mut log, hot_cue_at(1_100, 0));
            }
            log.push(assert_fact(
                "sha256:aabbcc",
                rekordbox_memory_cue(2_100),
                20,
                &src("script", "1"),
            ));
            let track = reloaded(&log);
            assert_eq!(track.cue_owner(), library_ipc_protocol::CueOwner::Imported);
            assert!(matches!(
                track.plan_cue_adoption(track.shown_cues(), adoption_at()),
                Err(ProtocolError::NotRekordbox)
            ));
        }
    }

    /// A marker of another source than the user's adopts nothing: it is no adoption of theirs.
    #[test]
    fn only_the_users_marker_hides_the_imported_cues() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        let before = shown_of(&log);
        log.push(assert_fact(
            "sha256:aabbcc",
            MusicValue::CuesAdopted(music_facts::CuesAdoption {
                from: music_facts::CueOrigin::Rekordbox,
                at: adoption_at(),
            }),
            9,
            &rekordbox(),
        ));
        assert_eq!(shown_of(&log), before);
        assert_eq!(
            reloaded(&log).cue_owner(),
            library_ipc_protocol::CueOwner::Imported
        );
    }

    // ------------------------------------------------------------------------------------------
    // #305: your own phrases (place, remove, `>`/`<`), each one state of the editor history.
    // ------------------------------------------------------------------------------------------

    /// The history log (120 BPM, beat 0 at 100 ms: a bar every 4 beats, 2 000 ms) on a track
    /// 200 s long.
    fn sections_log() -> Vec<MusicFact> {
        let mut log = history_log();
        log.push(assert_fact(
            "sha256:aabbcc",
            MusicValue::DurationMs(music_facts::DurationMs::new(200_000)),
            1,
            &src("ingest", "1.0.0"),
        ));
        log
    }

    /// The ms of beat `k` on the history log's grid.
    fn at(k: u32) -> u32 {
        100 + 500 * k
    }

    fn starts_of(track: &IndexedTrackInfo) -> Vec<i32> {
        track.phrase_starts().iter().collect()
    }

    fn kinds_of(track: &IndexedTrackInfo) -> Vec<(i32, music_facts::SectionKind)> {
        track
            .sections
            .iter()
            .flat_map(|s| s.iter().map(|(beat, section)| (beat, section.kind)))
            .collect()
    }

    /// An edit of the sections the way the console does: naming the grid and the starts shown.
    fn sections_edit(
        log: &mut Vec<MusicFact>,
        edit: library_ipc_protocol::SectionEdit,
    ) -> Result<(), ProtocolError> {
        let track = reloaded(log);
        let plan = track.plan_sections(edit, track.beat_grid, track.sections.as_ref())?;
        write_plan(log, plan);
        Ok(())
    }

    fn place(
        log: &mut Vec<MusicFact>,
        position_ms: u32,
        kind: music_facts::SectionKind,
    ) -> Result<(), ProtocolError> {
        sections_edit(
            log,
            library_ipc_protocol::SectionEdit::Place { position_ms, kind },
        )
    }

    fn remove(log: &mut Vec<MusicFact>, position_ms: u32) -> Result<(), ProtocolError> {
        sections_edit(
            log,
            library_ipc_protocol::SectionEdit::Remove { position_ms },
        )
    }

    fn tail(log: &mut Vec<MusicFact>, position_ms: u32, bars: i32) -> Result<(), ProtocolError> {
        sections_edit(
            log,
            library_ipc_protocol::SectionEdit::Tail {
                position_ms,
                bars: std::num::NonZeroI32::new(bars).unwrap(),
            },
        )
    }

    use music_facts::SectionKind::{Breakdown, Drop, Intro};

    /// A start goes on the first beat of the cursor's bar, on any bar: before bar 1's first
    /// 16-bar guide too. Each place is one state of the history.
    #[test]
    fn a_start_is_placed_on_the_cursors_bar_any_bar() {
        let mut log = sections_log();
        // Beat 6 is in the bar from beat 4.
        place(&mut log, at(6), Drop).unwrap();
        // Beat 70 is in the bar from beat 68: not on a 16-bar guide.
        place(&mut log, at(70), Breakdown).unwrap();
        let track = reloaded(&log);
        assert_eq!(kinds_of(&track), vec![(4, Drop), (68, Breakdown)]);
        assert_eq!(track.editor_states.len(), 2);
        // The guides reset at each start: 4, 68, 132 and on.
        let grid = track.beat_grid.unwrap().grid().unwrap();
        assert_eq!(
            grid.phrases(200_000, &track.phrasing())[..4],
            [100, 2_100, 34_100, 66_100]
        );
        // The answer carries them.
        assert_eq!(
            track
                .shown_grid_and_cues()
                .starts()
                .iter()
                .collect::<Vec<_>>(),
            vec![4, 68]
        );
    }

    /// A partial first bar (bar 1 on lattice beat 3, so the bar before it starts at beat -1,
    /// before the track): a start placed there goes on the first beat in the track, beat 0, so
    /// it has its guide and an exact time.
    #[test]
    fn a_start_on_a_partial_first_bar_goes_on_the_tracks_first_beat() {
        let mut log = sections_log();
        let track = reloaded(&log);
        let late = music_facts::BeatGrid {
            beat_one: 3,
            ..plain_grid(100)
        };
        write_plan(
            &mut log,
            track.plan_user_grid(Some(late), track.beat_grid).unwrap(),
        );
        place(&mut log, 0, Intro).unwrap();
        let track = reloaded(&log);
        assert_eq!(kinds_of(&track), vec![(0, Intro)]);
        let grid = track.beat_grid.unwrap().grid().unwrap();
        assert_eq!(grid.phrases(200_000, &track.phrasing())[..2], [100, 32_100]);
    }

    #[test]
    fn placing_on_a_start_changes_its_kind_and_the_same_kind_writes_nothing() {
        let mut log = sections_log();
        place(&mut log, at(70), Drop).unwrap();
        place(&mut log, at(69), Breakdown).unwrap();
        let track = reloaded(&log);
        assert_eq!(kinds_of(&track), vec![(68, Breakdown)]);
        assert_eq!(track.live_user_sections().len(), 1);
        let again = track
            .plan_sections(
                library_ipc_protocol::SectionEdit::Place {
                    position_ms: at(71),
                    kind: Breakdown,
                },
                track.beat_grid,
                track.sections.as_ref(),
            )
            .unwrap();
        assert!(again.is_empty(), "{again:?}");
    }

    #[test]
    fn remove_takes_the_start_of_the_cursors_phrase() {
        let mut log = sections_log();
        place(&mut log, at(8), Intro).unwrap();
        place(&mut log, at(80), Drop).unwrap();
        // Beat 100 is in the phrase from 80.
        remove(&mut log, at(100)).unwrap();
        assert_eq!(kinds_of(&reloaded(&log)), vec![(8, Intro)]);
        remove(&mut log, at(9)).unwrap();
        let track = reloaded(&log);
        assert!(track.sections.is_none());
        // Before the first start the cursor is in no phrase of the user's.
        place(&mut log, at(80), Drop).unwrap();
        assert!(matches!(
            remove(&mut log, at(10)),
            Err(ProtocolError::NoPhrase)
        ));
    }

    #[test]
    fn tail_moves_the_next_start_and_its_refusals() {
        let mut log = sections_log();
        place(&mut log, at(40), Intro).unwrap();
        place(&mut log, at(80), Drop).unwrap();
        place(&mut log, at(160), Breakdown).unwrap();
        // From the phrase at 40, `4>` moves the start at 80 to 96, `2<` back to 88.
        tail(&mut log, at(50), 4).unwrap();
        assert_eq!(starts_of(&reloaded(&log)), vec![40, 96, 160]);
        tail(&mut log, at(50), -2).unwrap();
        let track = reloaded(&log);
        assert_eq!(
            kinds_of(&track),
            vec![(40, Intro), (88, Drop), (160, Breakdown)]
        );
        let bars = |n| std::num::NonZeroI32::new(n).unwrap();
        let try_tail = |position_ms, n| {
            track.plan_sections(
                library_ipc_protocol::SectionEdit::Tail {
                    position_ms,
                    bars: bars(n),
                },
                track.beat_grid,
                track.sections.as_ref(),
            )
        };
        // Onto the start after it, onto the start before it, out of the track.
        assert!(matches!(
            try_tail(at(50), 18),
            Err(ProtocolError::WouldCross)
        ));
        assert!(matches!(
            try_tail(at(50), -12),
            Err(ProtocolError::WouldCross)
        ));
        assert!(matches!(
            try_tail(at(100), 60),
            Err(ProtocolError::WouldCross)
        ));
        // No start after the last.
        assert!(matches!(
            try_tail(at(170), 1),
            Err(ProtocolError::NoNextStart)
        ));
        // Before the first start the next start is the first one.
        assert!(try_tail(at(10), -1).is_ok());
    }

    /// u/U walk the place, the push and the remove, one state each, with grid edits between.
    #[test]
    fn undo_and_redo_walk_place_push_and_remove() {
        let mut log = sections_log();
        place(&mut log, at(80), Drop).unwrap();
        tail(&mut log, at(10), 4).unwrap();
        edit_to(&mut log, 110);
        remove(&mut log, at(100)).unwrap();
        assert!(reloaded(&log).sections.is_none());
        step_log(&mut log, Undo).unwrap();
        assert_eq!(starts_of(&reloaded(&log)), vec![96]);
        step_log(&mut log, Undo).unwrap();
        assert_eq!(
            (starts_of(&reloaded(&log)), shown_ms(&log)),
            (vec![96], Some(100))
        );
        step_log(&mut log, Undo).unwrap();
        assert_eq!(starts_of(&reloaded(&log)), vec![80]);
        step_log(&mut log, Undo).unwrap();
        assert!(reloaded(&log).sections.is_none());
        assert!(matches!(
            step_log(&mut log, Undo),
            Err(ProtocolError::NothingToUndo)
        ));
        step_log(&mut log, Redo).unwrap();
        assert_eq!(kinds_of(&reloaded(&log)), vec![(80, Drop)]);
        step_log(&mut log, Redo).unwrap();
        assert_eq!(starts_of(&reloaded(&log)), vec![96]);
    }

    #[test]
    fn the_bulk_fold_and_the_incremental_one_agree_on_the_sections() {
        let mut log = sections_log();
        place(&mut log, at(80), Drop).unwrap();
        tail(&mut log, at(10), -2).unwrap();
        step_log(&mut log, Undo).unwrap();
        let mut tracks = Vec::new();
        let mut positions = HashMap::new();
        let mut index = HashMap::new();
        for fact in &log {
            apply_fact(&mut tracks, &mut positions, &mut index, fact);
        }
        let fresh = reloaded(&log);
        assert_eq!(starts_of(&fresh), vec![80]);
        assert_eq!(tracks[0].sections, fresh.sections);
        assert_eq!(tracks[0].editor_states, fresh.editor_states);
    }

    #[test]
    fn a_stale_grid_or_stale_starts_write_nothing() {
        let mut log = sections_log();
        place(&mut log, at(80), Drop).unwrap();
        let track = reloaded(&log);
        let push = library_ipc_protocol::SectionEdit::Tail {
            position_ms: at(10),
            bars: std::num::NonZeroI32::new(4).unwrap(),
        };
        assert!(matches!(
            track.plan_sections(push, Some(plain_grid(5)), track.sections.as_ref()),
            Err(ProtocolError::GridChanged(now)) if now.starts().iter().eq([80])
        ));
        let none: Option<&music_facts::Sections> = None;
        assert!(matches!(
            track.plan_sections(push, track.beat_grid, none),
            Err(ProtocolError::SectionsChanged(now)) if now.starts().iter().eq([80])
        ));
        // An undo is computed from the starts too.
        assert!(matches!(
            track.plan_grid_step(Undo, track.beat_grid, track.shown_cues(), none, ts(20)),
            Err(ProtocolError::SectionsChanged(_))
        ));
    }

    /// The compare-and-set is on beats and kinds: a client that shows the start at 80 as a Drop
    /// while it is a Breakdown now (another device changed it) is refused, nothing written.
    #[test]
    fn a_kind_changed_under_the_edit_is_sections_changed() {
        let mut log = sections_log();
        place(&mut log, at(80), Drop).unwrap();
        let seen = reloaded(&log).sections;
        place(&mut log, at(80), Breakdown).unwrap();
        let track = reloaded(&log);
        let push = library_ipc_protocol::SectionEdit::Tail {
            position_ms: at(10),
            bars: std::num::NonZeroI32::new(1).unwrap(),
        };
        assert!(matches!(
            track.plan_sections(push, track.beat_grid, seen.as_ref()),
            Err(ProtocolError::SectionsChanged(now))
                if now.sections == track.sections
        ));
        assert!(matches!(
            track.plan_grid_step(
                Undo,
                track.beat_grid,
                track.shown_cues(),
                seen.as_ref(),
                ts(20)
            ),
            Err(ProtocolError::SectionsChanged(_))
        ));
    }

    #[test]
    fn no_grid_and_unknown_length_are_refused_by_name() {
        let mut log = history_log();
        let track = reloaded(&log);
        assert_eq!(track.length_ms(), None);
        let push = library_ipc_protocol::SectionEdit::Tail {
            position_ms: at(10),
            bars: std::num::NonZeroI32::new(1).unwrap(),
        };
        let none: Option<&music_facts::Sections> = None;
        assert!(matches!(
            track.plan_sections(push, track.beat_grid, none),
            Err(ProtocolError::NoLength)
        ));
        // Placing needs no length.
        place(&mut log, at(80), Drop).unwrap();
        log.retain(|f| !matches!(f.value(), MusicValue::BeatGrid(_)));
        let track = reloaded(&log);
        assert!(matches!(
            track.plan_sections(push, None, track.sections.as_ref()),
            Err(ProtocolError::NoGrid)
        ));
    }

    /// Y (the cue revert) and a grid revert leave the starts (Joakim, 1849; #314 decides).
    #[test]
    fn a_cue_revert_and_a_grid_revert_leave_the_starts() {
        let mut log = rekordbox_cues_log(plain_grid(100));
        adopt(&mut log).unwrap();
        place(&mut log, at(80), Drop).unwrap();
        revert(&mut log).unwrap();
        assert_eq!(starts_of(&reloaded(&log)), vec![80]);
        edit_to(&mut log, 110);
        let track = reloaded(&log);
        write_plan(
            &mut log,
            track.plan_user_grid(None, track.beat_grid).unwrap(),
        );
        assert_eq!(shown_ms(&log), Some(100));
        assert_eq!(starts_of(&reloaded(&log)), vec![80]);
    }
}

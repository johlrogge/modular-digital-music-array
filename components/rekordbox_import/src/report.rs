//! The missing-tracks report of a rekordbox import (`mdma rekordbox import --report`).
//!
//! Built from the match results the import already has (nothing is matched
//! twice); this module only turns them into rows.
//!
//! The point of the report is completeness: nothing rekordbox has may silently fail
//! to reach MDMA. Every collection track is exactly one of matched, weak, shared,
//! ambiguous or unmatched ([`Summary`]); every playlist entry is either written or
//! a `# missing:` line for a stated cause ([`Entries`]).
//!
//! Format: TSV, one header row, one schema ([`Row`]).
//! - `unmatched`, `ambiguous`, `weak` and `shared` rows are per rekordbox track. A
//!   row with several candidates repeats once per candidate (the `candidate_*`
//!   columns), so no cell holds a nested list that would need its own escaping.
//!   `weak`: the library has the track but with another duration (a probable other
//!   version); it is still written to playlists. `shared`: several rekordbox tracks
//!   matched the same library track; one row per rekordbox track, the candidate
//!   being the shared library track.
//! - `variable-tempo` rows: a matched track with several TEMPO anchors that the first
//!   anchor's grid does not reproduce (another Bpm or Metro, not on one constant lattice's ms, ADR-069, off its
//!   beats, or a Battito that breaks the bar position); no grid is imported.
//! - `grid-conflict` rows: rekordbox tracks matching one library track have different
//!   grids; none is imported. One row per library track, listing every candidate.
//! - `skipped-playlist` rows: a playlist that is not imported at all (bad name).
//! - `playlist-name-collision` rows: several rekordbox playlists become one MDMA
//!   playlist, each replacing the last. The track columns are empty on playlist rows.
//!
//! A tab, CR or LF inside a field is replaced by a single space (TSV has no
//! quoting), so every row stays one line of exactly [`COLUMNS`] cells.

use library_ipc_client::{Bpm, ContentHash, PlaylistName, TrackInfo};
use music_facts::BeatGrid;
use music_primitives::{BEAT_TOLERANCE_NS, COPY_TOLERANCE_NS};
use playlist_import::SanitizedPlaylistName;
use rekordbox_import_report::{
    MissingEntry, MissingReason, NameCollision, SkipKind, SkippedPlaylist, TrackRef,
    UnresolvedEntries,
};
use rekordbox_xml::xml::{ConstantGrid, Deviation, DeviationCause, TempoKind};
use rekordbox_xml::{RekordboxPlaylist, RekordboxTrack};
use std::collections::{HashMap, HashSet};
use track_matcher::{AmbiguityReason, MatchResult, NoMatchReason};

/// `Artist - Title`, or the title alone when rekordbox has no artist.
pub fn who(track: &RekordboxTrack) -> String {
    if track.artist.trim().is_empty() {
        track.name.clone()
    } else {
        format!("{} - {}", track.artist, track.name)
    }
}

/// The track as the report names it.
pub fn track_ref(track: &RekordboxTrack) -> TrackRef {
    TrackRef {
        who: who(track),
        artist: Some(track.artist.clone()).filter(|artist| !artist.trim().is_empty()),
        title: track.name.clone(),
        rekordbox_id: track.track_id,
        location: location_path(track),
    }
}

/// What the matcher said about each collection track.
pub type Results<'a> = [(&'a RekordboxTrack, MatchResult)];

/// The tracks that go into playlists and get enriched: definitive and weak matches.
pub fn matched<'a>(results: &Results<'a>) -> Vec<(&'a RekordboxTrack, ContentHash)> {
    results
        .iter()
        .filter_map(|(track, result)| match result {
            MatchResult::Definitive(hash, _) | MatchResult::Weak { hash, .. } => {
                Some((*track, hash.clone()))
            }
            MatchResult::Ambiguous(..) | MatchResult::NoMatch(_) => None,
        })
        .collect()
}

/// How many collection tracks are in each class. A track is in exactly one, so
/// [`Summary::total`] is the collection size. A weak match that is also shared is
/// counted as shared (its report has both rows).
///
/// `variable_tempos` and `grid_conflicts` are annotations, not classes: a track with
/// a variable tempo is matched (or weak, or shared) like any other and is in one of
/// the classes above as well, so they are not part of [`Summary::total`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub matched: usize,
    pub weak: usize,
    /// Tracks that matched a library track another rekordbox track matched too.
    pub shared: usize,
    pub ambiguous: usize,
    pub unmatched: usize,
    /// The library tracks those `shared` tracks matched.
    pub shared_groups: usize,
    /// Library tracks whose rekordbox copies disagree on the grid; no grid is imported.
    pub grid_conflicts: usize,
    /// Library tracks with a variable-tempo copy (beats that no one constant lattice has, or
    /// several TEMPO anchors that the first anchor's grid does not reproduce); their grid is
    /// not imported. Counted in library tracks like the conflicts.
    pub variable_tempos: usize,
}

impl Summary {
    pub fn total(&self) -> usize {
        self.matched + self.weak + self.shared + self.ambiguous + self.unmatched
    }
}

/// The rekordbox tracks that matched each library track.
fn matched_by_hash<'r, 'a>(
    results: &'r Results<'a>,
) -> HashMap<&'r ContentHash, Vec<&'a RekordboxTrack>> {
    let mut groups: HashMap<&ContentHash, Vec<&RekordboxTrack>> = HashMap::new();
    for &(track, ref result) in results {
        if let MatchResult::Definitive(hash, _) | MatchResult::Weak { hash, .. } = result {
            groups.entry(hash).or_default().push(track);
        }
    }
    groups
}

/// The grid the import writes for a library track, decided once from every
/// rekordbox track that matched it.
#[derive(Debug, Clone, PartialEq)]
pub enum GridChoice<'a> {
    /// No usable grid: no TEMPO. MDMA's grid stays.
    Keep,
    /// Exactly one distinct grid among the copies. `legacy_downbeat_ms` is, for a stick whose
    /// first beat is not a downbeat, the downbeat a pre-V3 import stored for it
    /// (`LegacyStickRebuild`, ADR-059 §8), which an unchanged stick still equals.
    Write {
        grid: BeatGrid,
        legacy_downbeat_ms: Option<i32>,
        /// How far into the track the input's beats reach, in ms (its last beat): what a grid
        /// is compared over (ADR-069 §5).
        span_ms: i64,
        /// Which copy this is, and the copies within 2 ms of it that it stands for.
        copies: Copies,
    },
    /// Two or more distinct grids: none is written. The rekordbox tracks that
    /// have a grid, in collection order.
    Conflict(Vec<&'a RekordboxTrack>),
    /// At least one copy has a variable tempo that no single grid describes (the
    /// first anchor's grid would be a truncation): no grid is written, whatever the
    /// other copies say. The variable copies, in collection order.
    Variable(Vec<VariableCopy<'a>>),
}

impl<'a> GridChoice<'a> {
    /// The choice to use when the library already holds a grid that is a merged copy's and not
    /// the kept copy's: that copy is the survivor, so what is stored is not written over
    /// (ADR-069 §4). `base` is rekordbox's stored grid (what the last import wrote), `shown` the
    /// grid the library shows: the copy that matches `base` is preferred, then the one that
    /// matches `shown`, whatever order the copies came in. None when nothing needs to change.
    pub(crate) fn preferring(
        &self,
        base: Option<&BeatGrid>,
        shown: Option<&BeatGrid>,
        precision: crate::precision::Precision,
    ) -> Option<GridChoice<'a>> {
        let Self::Write {
            span_ms, copies, ..
        } = self
        else {
            return None;
        };
        let kept = copies.kept.as_ref()?;
        // The kept copy first, then the others (by track id).
        let held_by = |held: &BeatGrid| {
            let candidates = std::iter::once((None, kept)).chain(
                copies
                    .merged
                    .iter()
                    .enumerate()
                    .map(|(at, c)| (Some(at), c)),
            );
            let mut matching = candidates.filter(|(_, c)| {
                crate::grid::same_incoming(held, &c.grid, c.legacy_downbeat_ms, precision, *span_ms)
            });
            matching.next().map(|(at, _)| at)
        };
        // The first of base and shown that any copy matches decides.
        let at = [base, shown].into_iter().flatten().find_map(held_by)??;
        let mut merged = copies.merged.clone();
        let chosen = std::mem::replace(&mut merged[at], kept.clone());
        Some(Self::Write {
            grid: chosen.grid,
            legacy_downbeat_ms: chosen.legacy_downbeat_ms,
            span_ms: *span_ms,
            copies: Copies {
                kept: Some(chosen),
                merged,
                count: copies.count,
            },
        })
    }
}

/// One copy of a library track that has a grid: the grid it would write, with the notes the
/// report gives of it.
#[derive(Debug, Clone, PartialEq)]
pub struct CopyChoice {
    /// The rekordbox track id of the copy.
    pub track_id: u32,
    pub grid: BeatGrid,
    pub legacy_downbeat_ms: Option<i32>,
    /// Its fitted tempo differs from the stated one by more than [`TEMPO_NOTE_BPM`].
    pub tempo_note: Option<String>,
}

/// The copies of a library track that are one grid by [`COPY_TOLERANCE_NS`] but not the very
/// same beats (ADR-069 §4): the copy whose grid is written, and the others it stands for.
/// Empty (the default) for a single copy, or copies with the very same grid.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Copies {
    /// The copy written; none when there is one copy only.
    pub kept: Option<CopyChoice>,
    /// The other copies with a grid of their own, merged into it, by track id.
    pub merged: Vec<CopyChoice>,
    /// How many copies of the library track had a grid, all of them (copies with the very same
    /// grid count; they are not in `merged`).
    pub count: usize,
}

/// A fitted tempo this far from the stated one (BPM) is worth a note: the measured worst is
/// 0.076.
pub const TEMPO_NOTE_BPM: f64 = 0.1;

impl Copies {
    /// What the report row says of the choice: the copies merged and the one kept, and a tempo
    /// that differs from the stated one by more than [`TEMPO_NOTE_BPM`].
    pub fn note(&self) -> Option<String> {
        let kept = self.kept.as_ref()?;
        let merge = (!self.merged.is_empty()).then(|| {
            // What `COPY_TOLERANCE_NS` allows over one copy's own `BEAT_TOLERANCE_NS`, in ms.
            let ms = (COPY_TOLERANCE_NS - BEAT_TOLERANCE_NS) / 1_000_000;
            format!(
                "{} copies within {ms} ms, kept #{}",
                self.count, kept.track_id
            )
        });
        let notes: Vec<String> = merge.into_iter().chain(kept.tempo_note.clone()).collect();
        (!notes.is_empty()).then(|| notes.join("; "))
    }
}

/// A rekordbox track whose several TEMPO anchors are not one constant grid.
#[derive(Debug, Clone, PartialEq)]
pub struct VariableCopy<'a> {
    pub track: &'a RekordboxTrack,
    pub deviation: Deviation,
    /// The grid its first anchor alone would give: what an earlier import may have
    /// written to the library, and what must go if it is still there.
    pub first_anchor_grid: Option<BeatGrid>,
}

/// What one rekordbox track says about the grid.
enum TrackGrid<'a> {
    /// No TEMPO (or no BPM to build a grid from): no information.
    Nothing,
    /// One anchor, or several the first anchor's grid reproduces; or a stick's beats that one
    /// lattice reproduces.
    Grid(CopyGrid),
    Variable(VariableCopy<'a>),
}

/// The grid of one rekordbox copy: the fact it would write, and what two copies are compared by.
struct CopyGrid {
    fact: BeatGrid,
    legacy_downbeat_ms: Option<i32>,
    constant: ConstantGrid,
    /// The ms of its beats (a stick's, or an XML's anchors).
    times: Vec<i64>,
    /// The note of its fitted tempo against the stated one, if it has one.
    tempo_note: Option<String>,
}

impl CopyGrid {
    /// Whether two copies are the same grid: each lattice has the other's beats to within
    /// [`COPY_TOLERANCE_NS`] (a few nBPM apart, or the whole grid a ms later, is the same grid to
    /// a listener), and the bars are the same bars (rekordbox says nothing of phrases, so one's
    /// beat 1 is a bar start of the other, to within that). Not a comparison in fine units: two
    /// stick copies of one track whose beat lists differ by a ms or an nBPM do not disagree.
    fn same_as(&self, other: &Self) -> bool {
        let (a, b) = (&self.constant.lattice, &other.constant.lattice);
        a.reproduces_within(&other.times, COPY_TOLERANCE_NS)
            && b.reproduces_within(&self.times, COPY_TOLERANCE_NS)
            && a.same_bars_within(b, COPY_TOLERANCE_NS)
    }
}

fn first_anchor_grid(track: &RekordboxTrack) -> Option<BeatGrid> {
    let average_bpm = track.average_bpm.and_then(|b| Bpm::from_f32(b).ok());
    rekordbox_roundtrip::grid_from_tempo(&track.tempo.first_anchor()?, average_bpm)
}

fn track_grid(track: &RekordboxTrack) -> TrackGrid<'_> {
    match track.tempo.classify(track.average_bpm) {
        TempoKind::Absent => TrackGrid::Nothing,
        TempoKind::Constant(constant) => TrackGrid::Grid(CopyGrid {
            fact: rekordbox_roundtrip::grid_from_constant(&constant),
            legacy_downbeat_ms: rekordbox_roundtrip::legacy_stick_downbeat_ms(&constant),
            tempo_note: tempo_note(track, &constant),
            constant,
            times: track.tempo.beat_times_ms(),
        }),
        TempoKind::Variable(deviation) => TrackGrid::Variable(VariableCopy {
            track,
            deviation,
            first_anchor_grid: first_anchor_grid(track),
        }),
    }
}

/// The note of a grid whose tempo the beats decided and that is far from the stated one.
fn tempo_note(track: &RekordboxTrack, constant: &ConstantGrid) -> Option<String> {
    let stated = f64::from(track.tempo.first_anchor()?.bpm?);
    let fitted = constant.lattice.nano_bpm().get() as f64 / 1e9;
    ((fitted - stated).abs() > TEMPO_NOTE_BPM)
        .then(|| format!("tempo {fitted:.3} from the beats, stated {stated:.2}"))
}

pub(crate) fn variable_deviation(track: &RekordboxTrack) -> Option<Deviation> {
    match track.tempo.classify(track.average_bpm) {
        TempoKind::Variable(deviation) => Some(deviation),
        _ => None,
    }
}

/// Copies without a TEMPO are ignored. A variable-tempo copy means no grid. Otherwise one
/// distinct grid is used and several are a conflict.
pub fn choose_grid<'a>(copies: &[&'a RekordboxTrack]) -> GridChoice<'a> {
    let mut grids: Vec<(&'a RekordboxTrack, CopyGrid)> = Vec::new();
    let mut variable: Vec<VariableCopy<'a>> = Vec::new();
    for &t in copies {
        match track_grid(t) {
            TrackGrid::Nothing => {}
            TrackGrid::Grid(grid) => grids.push((t, grid)),
            TrackGrid::Variable(v) => variable.push(v),
        }
    }
    if !variable.is_empty() {
        return GridChoice::Variable(variable);
    }
    let mut distinct: Vec<&CopyGrid> = Vec::new();
    for (_, grid) in &grids {
        if !distinct.iter().any(|seen| seen.same_as(grid)) {
            distinct.push(grid);
        }
    }
    match distinct.as_slice() {
        [] => GridChoice::Keep,
        [_] => {
            // The copies are one grid: the one with the most beats is written (the most
            // evidence), else the lowest track id, so the choice is the same however the
            // copies are ordered. A stored grid that is another copy's is preferred to it
            // later, where the stored grid is known (`GridChoice::preferring`).
            let choice = |(track, grid): &(&RekordboxTrack, CopyGrid)| CopyChoice {
                track_id: track.track_id,
                grid: grid.fact,
                legacy_downbeat_ms: grid.legacy_downbeat_ms,
                tempo_note: grid.tempo_note.clone(),
            };
            let Some(kept) = grids
                .iter()
                .max_by_key(|(track, grid)| (grid.times.len(), std::cmp::Reverse(track.track_id)))
                .map(choice)
            else {
                return GridChoice::Keep;
            };
            let mut merged: Vec<CopyChoice> = grids
                .iter()
                .map(choice)
                .filter(|other| other.grid != kept.grid)
                .collect();
            merged.sort_by_key(|c| c.track_id);
            GridChoice::Write {
                grid: kept.grid,
                legacy_downbeat_ms: kept.legacy_downbeat_ms,
                span_ms: grids
                    .iter()
                    .flat_map(|(_, grid)| grid.times.iter().copied())
                    .max()
                    .unwrap_or(0),
                copies: Copies {
                    kept: Some(kept),
                    merged,
                    count: grids.len(),
                },
            }
        }
        _ => GridChoice::Conflict(grids.into_iter().map(|(t, _)| t).collect()),
    }
}

/// [`choose_grid`] for each library track the results matched, over the same
/// grouping as the `shared` rows.
pub fn grid_choices<'r, 'a>(results: &'r Results<'a>) -> HashMap<&'r ContentHash, GridChoice<'a>> {
    matched_by_hash(results)
        .into_iter()
        .map(|(hash, copies)| (hash, choose_grid(&copies)))
        .collect()
}

pub fn summarize(results: &Results<'_>) -> Summary {
    let groups = matched_by_hash(results);
    // Both grid counts are of library tracks, decided once from all their copies.
    let choices: Vec<GridChoice<'_>> = groups.values().map(|g| choose_grid(g)).collect();
    let mut summary = Summary {
        shared_groups: groups.values().filter(|g| g.len() >= 2).count(),
        grid_conflicts: choices
            .iter()
            .filter(|c| matches!(c, GridChoice::Conflict(_)))
            .count(),
        variable_tempos: choices
            .iter()
            .filter(|c| matches!(c, GridChoice::Variable(_)))
            .count(),
        ..Summary::default()
    };
    for (_, result) in results {
        match result {
            MatchResult::Definitive(hash, _) | MatchResult::Weak { hash, .. }
                if groups[hash].len() >= 2 =>
            {
                summary.shared += 1;
            }
            MatchResult::Definitive(..) => summary.matched += 1,
            MatchResult::Weak { .. } => summary.weak += 1,
            MatchResult::Ambiguous(..) => summary.ambiguous += 1,
            MatchResult::NoMatch(_) => summary.unmatched += 1,
        }
    }
    summary
}

/// A library track, as far as it is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub hash: ContentHash,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub duration_secs: Option<u32>,
    /// The library's (relative) blob path, when the projection has one.
    pub path: Option<String>,
    /// Why the details could not be fetched; shown in the row, never swallowed.
    pub lookup_error: Option<String>,
}

impl Candidate {
    /// Only the hash: the details were not asked for.
    pub fn bare(hash: ContentHash) -> Self {
        Self {
            hash,
            artist: None,
            title: None,
            duration_secs: None,
            path: None,
            lookup_error: None,
        }
    }

    pub fn failed(hash: ContentHash, error: String) -> Self {
        Self {
            lookup_error: Some(error),
            ..Self::bare(hash)
        }
    }

    pub fn from_track(track: &TrackInfo) -> Self {
        Self {
            hash: track.content_hash.clone(),
            artist: track.artist.clone(),
            title: track.title.clone(),
            duration_secs: track.duration.map(|d| d.value()),
            path: track.blob_path.clone(),
            lookup_error: None,
        }
    }

    pub fn lookup_failed(&self) -> bool {
        self.lookup_error.is_some()
    }
}

/// A rekordbox track the report lists, with why. The status is the variant.
pub enum Problem<'a> {
    Unmatched {
        track: &'a RekordboxTrack,
        reason: NoMatchReason,
    },
    Ambiguous {
        track: &'a RekordboxTrack,
        reason: AmbiguityReason,
        candidates: Vec<Candidate>,
    },
    Weak {
        track: &'a RekordboxTrack,
        library_secs: u32,
        candidate: Candidate,
    },
    Shared {
        track: &'a RekordboxTrack,
        /// How many rekordbox tracks matched this library track.
        sharers: usize,
        /// They all have the same `Location`: rekordbox's own duplicate entries of
        /// one file, which loses nothing.
        same_file: bool,
        candidate: Candidate,
    },
    /// Rekordbox tracks matching one library track disagree on the grid; none is
    /// imported. One row per library track, on its first copy with a grid.
    GridConflict {
        track: &'a RekordboxTrack,
        /// Every copy with a grid, in collection order.
        copies: Vec<&'a RekordboxTrack>,
        candidate: Candidate,
    },
    /// A matched track with several TEMPO anchors that the first anchor's grid does
    /// not reproduce: no single grid describes it, so none is imported (and
    /// rekordbox keeps its own on export).
    VariableTempo {
        track: &'a RekordboxTrack,
        deviation: Deviation,
    },
}

/// `TrackID 12 /music/a.aiff (Inizio 0.018 Battito 1 Bpm 128.00)`: the first anchor.
fn describe_grid_copy(track: &RekordboxTrack) -> String {
    let anchor = track.tempo.first_anchor();
    let bpm = anchor
        .as_ref()
        .and_then(|a| a.bpm)
        .or(track.average_bpm)
        .map_or_else(|| "?".to_string(), |b| format!("{b:.2}"));
    format!(
        "TrackID {} {} (Inizio {:.3} Battito {} Bpm {})",
        track.track_id,
        location_path(track),
        anchor.as_ref().map_or(0.0, |a| a.inizio_seconds),
        anchor.as_ref().map_or(1, |a| a.beat_in_bar()),
        bpm
    )
}

fn describe_variable_tempo(track: &RekordboxTrack, deviation: &Deviation) -> String {
    use rekordbox_xml::xml::GridEvidence;
    // An XML's anchors, or every beat of a stick: the one rule names the first that breaks it.
    let (count, what) = match &track.tempo {
        GridEvidence::Anchors(set) => (set.anchors().len(), "TEMPO anchors, anchor"),
        // A beat is named by its number in rekordbox's own list of beats.
        GridEvidence::Beats(beats) => (beats.len(), "beats, beat"),
    };
    let cause = match deviation.cause {
        DeviationCause::Bpm => "changes the Bpm",
        DeviationCause::Meter => "changes the Metro",
        DeviationCause::OffGrid => "is not on one constant beat grid",
        DeviationCause::BarPosition => "has a Battito that breaks the bar position",
    };
    // Only an off-grid beat has an offset: how far the best constant grid is from the worst.
    let offset = deviation.worst_offset_ms.map_or_else(String::new, |ms| {
        format!(" (worst offset {ms:.1} ms from the best constant grid)")
    });
    format!(
        "variable tempo: {count} {what} {} {cause}{offset}; grid not imported",
        deviation.anchor + 1,
    )
}

impl<'a> Problem<'a> {
    pub fn track(&self) -> &'a RekordboxTrack {
        match self {
            Self::Unmatched { track, .. }
            | Self::Ambiguous { track, .. }
            | Self::Weak { track, .. }
            | Self::Shared { track, .. }
            | Self::GridConflict { track, .. }
            | Self::VariableTempo { track, .. } => track,
        }
    }

    fn status(&self) -> &'static str {
        match self {
            Self::Unmatched { .. } => "unmatched",
            Self::Ambiguous { .. } => "ambiguous",
            Self::Weak { .. } => "weak",
            Self::Shared { .. } => "shared",
            Self::GridConflict { .. } => "grid-conflict",
            Self::VariableTempo { .. } => "variable-tempo",
        }
    }

    pub(crate) fn reason(&self) -> String {
        match self {
            Self::Unmatched { reason, .. } => reason.to_string(),
            Self::Ambiguous {
                reason, candidates, ..
            } => reason.describe(candidates.len()),
            Self::Weak {
                track,
                library_secs,
                ..
            } => format!(
                "duration off by {} s (library {} s, rekordbox {} s)",
                library_secs.abs_diff(track.total_time),
                library_secs,
                track.total_time
            ),
            Self::Shared {
                sharers, same_file, ..
            } => format!(
                "{sharers} rekordbox tracks matched this library track{}",
                if *same_file {
                    " (same file in rekordbox)"
                } else {
                    ""
                }
            ),
            Self::GridConflict { copies, .. } => format!(
                "{} rekordbox tracks of this library track have different grids; no grid \
                 imported: {}",
                copies.len(),
                copies
                    .iter()
                    .map(|t| describe_grid_copy(t))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::VariableTempo { track, deviation } => describe_variable_tempo(track, deviation),
        }
    }

    pub fn candidates(&self) -> &[Candidate] {
        match self {
            Self::Unmatched { .. } | Self::VariableTempo { .. } => &[],
            Self::Ambiguous { candidates, .. } => candidates,
            Self::Weak { candidate, .. }
            | Self::Shared { candidate, .. }
            | Self::GridConflict { candidate, .. } => std::slice::from_ref(candidate),
        }
    }
}

/// The report's track rows, from the match results. `describe` gives the details of
/// a library track (the CLI fetches them for a report only). Ordered by `TrackID`.
pub fn problems<'a>(
    results: &Results<'a>,
    mut describe: impl FnMut(&ContentHash) -> Candidate,
) -> Vec<Problem<'a>> {
    let mut out = Vec::new();
    for &(track, ref result) in results {
        match result {
            MatchResult::NoMatch(reason) => out.push(Problem::Unmatched {
                track,
                reason: *reason,
            }),
            MatchResult::Ambiguous(hashes, reason) => out.push(Problem::Ambiguous {
                track,
                reason: *reason,
                candidates: hashes.iter().map(&mut describe).collect(),
            }),
            MatchResult::Weak { hash, library_secs } => out.push(Problem::Weak {
                track,
                library_secs: *library_secs,
                candidate: describe(hash),
            }),
            MatchResult::Definitive(..) => {}
        }
    }

    // Many to one: every rekordbox track of a library track that two or more share.
    let groups = matched_by_hash(results);
    let grids = grid_choices(results);
    let mut described: HashMap<&ContentHash, Candidate> = HashMap::new();
    for &(track, ref result) in results {
        if let MatchResult::Definitive(hash, _) | MatchResult::Weak { hash, .. } = result {
            if let Some(deviation) = variable_deviation(track) {
                out.push(Problem::VariableTempo { track, deviation });
            }
            // One conflict row per library track, on its first copy with a grid.
            if let GridChoice::Conflict(copies) = &grids[hash] {
                if std::ptr::eq(copies[0], track) {
                    let candidate = described
                        .entry(hash)
                        .or_insert_with(|| describe(hash))
                        .clone();
                    out.push(Problem::GridConflict {
                        track,
                        copies: copies.clone(),
                        candidate,
                    });
                }
            }
            let sharing = &groups[hash];
            if sharing.len() >= 2 {
                let candidate = described
                    .entry(hash)
                    .or_insert_with(|| describe(hash))
                    .clone();
                out.push(Problem::Shared {
                    track,
                    sharers: sharing.len(),
                    same_file: sharing.iter().all(|t| t.location == sharing[0].location),
                    candidate,
                });
            }
        }
    }

    out.sort_by_key(|p| p.track().track_id);
    out
}

/// One entry of a playlist, classified once: everything about the entries of a playlist (the
/// counts, the dry run's plan, the report's tally and the lines that are written) is derived
/// from this list, so they cannot disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A library track (a definitive or weak match).
    Track(ContentHash),
    /// An entry that does not resolve: written as a `# missing:` line at its position.
    Missing { who: String, reason: MissingReason },
    /// An entry several library tracks match: written like `Missing`, and the line names the
    /// candidates, so the library can resolve it once they are merged.
    Ambiguous {
        who: String,
        candidates: Vec<ContentHash>,
    },
}

impl Entry {
    /// The entry of a track the person left out (`Selection::exclude`): a `# missing: … (excluded;
    /// …)` line in its place.
    pub fn excluded(who: String) -> Self {
        Self::Missing {
            who,
            reason: MissingReason::Excluded,
        }
    }

    pub fn is_missing(&self) -> bool {
        !matches!(self, Self::Track(_))
    }
}

/// Classifies the entries of the playlists (and of the whole collection) of one import.
pub struct Entries<'a> {
    by_id: HashMap<u32, (&'a RekordboxTrack, &'a MatchResult)>,
    left_out: HashMap<u32, (&'a RekordboxTrack, SkipKind)>,
    /// Every track the input has, in collection order: the results, then the left-out ones.
    order: Vec<u32>,
    /// Tracks the person left out (`Selection::exclude`).
    excluded: HashSet<u32>,
}

impl<'a> Entries<'a> {
    /// `results` are the matched tracks; `left_out` the tracks the input resolved to nothing
    /// (a stick's deleted and purged files), which playlists still name; `exclude` the tracks the
    /// person left out (`Selection::exclude`), each an excluded entry whatever it resolves to.
    pub fn new(
        results: &'a Results<'a>,
        left_out: &'a [(&'a RekordboxTrack, SkipKind)],
        exclude: &[u32],
    ) -> Self {
        let order = results
            .iter()
            .map(|(track, _)| track.track_id)
            .chain(left_out.iter().map(|(track, _)| track.track_id))
            .collect();
        Self {
            by_id: results
                .iter()
                .map(|(track, result)| (track.track_id, (*track, result)))
                .collect(),
            left_out: left_out
                .iter()
                .map(|(track, skip)| (track.track_id, (*track, *skip)))
                .collect(),
            order,
            excluded: exclude.iter().copied().collect(),
        }
    }

    /// The entry for the rekordbox track `id`. An excluded track is excluded first, whatever it
    /// resolves to; an id the input has no track for is absent, excluded or not.
    pub fn entry(&self, id: u32) -> Entry {
        let known = self
            .by_id
            .get(&id)
            .map(|(track, _)| *track)
            .or_else(|| self.left_out.get(&id).map(|(track, _)| *track));
        if let Some(track) = known.filter(|_| self.excluded.contains(&id)) {
            return Entry::excluded(who(track));
        }
        let (who, reason) = match self.by_id.get(&id) {
            Some((_, MatchResult::Definitive(hash, _) | MatchResult::Weak { hash, .. })) => {
                return Entry::Track(hash.clone());
            }
            Some((track, MatchResult::Ambiguous(hashes, _))) => {
                return Entry::Ambiguous {
                    who: who(track),
                    candidates: hashes.clone(),
                };
            }
            Some((track, MatchResult::NoMatch(_))) => (who(track), MissingReason::NotInLibrary),
            None => match self.left_out.get(&id) {
                Some((track, skip)) => (who(track), (*skip).into()),
                None => (format!("rekordbox track {id}"), MissingReason::Absent),
            },
        };
        Entry::Missing { who, reason }
    }

    /// The entries of `playlist`, in playlist order; a track listed twice is two entries.
    pub fn playlist(&self, playlist: &RekordboxPlaylist) -> Vec<Entry> {
        playlist
            .track_ids
            .iter()
            .map(|id| self.entry(*id))
            .collect()
    }

    /// One entry for each track of the collection, in collection order.
    pub fn collection(&self) -> Vec<Entry> {
        self.order.iter().map(|id| self.entry(*id)).collect()
    }
}

/// How many of `entries` are library tracks, and how many are `# missing:` lines.
pub fn counts(entries: &[Entry]) -> (usize, usize) {
    let missing = entries.iter().filter(|e| e.is_missing()).count();
    (entries.len() - missing, missing)
}

/// What the report says of the playlist `name` with `entries`; none when every entry resolves.
pub fn unresolved(name: &str, entries: &[Entry]) -> Option<UnresolvedEntries> {
    let missing: Vec<MissingEntry> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Missing { who, reason } => Some(MissingEntry {
                who: who.clone(),
                reason: reason.clone(),
            }),
            Entry::Ambiguous { who, .. } => Some(MissingEntry {
                who: who.clone(),
                reason: MissingReason::Ambiguous,
            }),
            Entry::Track(_) => None,
        })
        .collect();
    (!missing.is_empty()).then(|| UnresolvedEntries {
        playlist: name.to_string(),
        total: entries.len(),
        resolved: entries.len() - missing.len(),
        missing,
    })
}

/// What goes wrong with the names of the playlists: one that is not imported at all
/// (`skipped`), and several rekordbox playlists that become the same MDMA playlist
/// (`collisions`; rekordbox folders are flattened and names are sanitised, and each write
/// replaces the playlist before it, so only the last survives).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct NameIssues {
    pub skipped: Vec<SkippedPlaylist>,
    pub collisions: Vec<NameCollision>,
}

/// A rekordbox playlist as an `--all-playlists` import writes it.
pub struct PlannedPlaylist<'a> {
    pub source: &'a RekordboxPlaylist,
    pub target: SanitizedPlaylistName,
}

/// What an `--all-playlists` import does with the rekordbox playlists: the one
/// decision, used both to write them and to report what goes wrong.
pub struct PlaylistPlan<'a> {
    pub writes: Vec<PlannedPlaylist<'a>>,
    /// Playlists with no entry at all: nothing to write. A playlist whose entries are all
    /// unresolved is written, as `# missing:` lines.
    pub empty: Vec<&'a RekordboxPlaylist>,
    pub issues: NameIssues,
}

/// Plan the playlists at the `selected` indices of `playlists`, in that order: only they are
/// written, and only they can have a name problem. `import_target` is the `--playlist NAME`
/// the import writes as well: a rekordbox playlist that becomes the same name collides with
/// it.
pub fn plan_playlists<'a>(
    playlists: &'a [RekordboxPlaylist],
    selected: &[usize],
    import_target: Option<&PlaylistName>,
) -> PlaylistPlan<'a> {
    let mut plan = PlaylistPlan {
        writes: Vec::new(),
        empty: Vec::new(),
        issues: NameIssues::default(),
    };
    let mut by_name: Vec<(String, Vec<String>)> = Vec::new();
    if let Some(name) = import_target {
        by_name.push((
            name.as_str().to_string(),
            vec![format!("--playlist {}", name.as_str())],
        ));
    }
    for source in selected.iter().filter_map(|at| playlists.get(*at)) {
        // An entry that does not resolve is written as a `# missing:` line, so only a playlist
        // with no entry at all has nothing to write.
        if source.track_ids.is_empty() {
            plan.empty.push(source);
            continue;
        }
        match SanitizedPlaylistName::new(&source.name) {
            Err(reason) => plan.issues.skipped.push(SkippedPlaylist {
                playlist: source.name.clone(),
                reason: reason.to_string(),
            }),
            Ok(target) => {
                let name = target.name().as_str();
                match by_name.iter_mut().find(|entry| entry.0 == name) {
                    Some(entry) => entry.1.push(source.name.clone()),
                    None => by_name.push((name.to_string(), vec![source.name.clone()])),
                }
                plan.writes.push(PlannedPlaylist { source, target });
            }
        }
    }
    plan.issues.collisions = by_name
        .into_iter()
        .filter(|(_, raw)| raw.len() >= 2)
        .map(|(name, playlists)| NameCollision { name, playlists })
        .collect();
    plan
}

/// Everything the report lists.
pub struct Report<'a> {
    pub problems: Vec<Problem<'a>>,
    pub issues: NameIssues,
}

const COLUMNS: [&str; 14] = [
    "status",
    "reason",
    "playlist",
    "track_id",
    "artist",
    "title",
    "album",
    "duration_s",
    "location",
    "candidate_hash",
    "candidate_artist",
    "candidate_title",
    "candidate_duration_s",
    "candidate_path",
];

/// One line of the report. [`Row::to_cells`] returns a fixed-width array, so a column
/// added here that is not in the header, or the other way round, does not compile.
#[derive(Default)]
struct Row {
    status: String,
    reason: String,
    playlist: String,
    track_id: String,
    artist: String,
    title: String,
    album: String,
    duration_s: String,
    location: String,
    candidate_hash: String,
    candidate_artist: String,
    candidate_title: String,
    candidate_duration_s: String,
    candidate_path: String,
}

impl Row {
    fn of_track(status: &str, reason: String, t: &RekordboxTrack) -> Self {
        Self {
            status: status.to_string(),
            reason,
            track_id: t.track_id.to_string(),
            artist: t.artist.clone(),
            title: t.name.clone(),
            album: t.album.clone(),
            duration_s: t.total_time.to_string(),
            location: location_path(t),
            ..Self::default()
        }
    }

    fn of_playlist(status: &str, reason: String, playlist: &str) -> Self {
        Self {
            status: status.to_string(),
            reason,
            playlist: playlist.to_string(),
            ..Self::default()
        }
    }

    fn with_candidate(self, c: &Candidate) -> Self {
        Self {
            candidate_hash: c.hash.as_str().to_string(),
            candidate_artist: c.artist.clone().unwrap_or_default(),
            candidate_title: c.title.clone().unwrap_or_default(),
            candidate_duration_s: c.duration_secs.map(|d| d.to_string()).unwrap_or_default(),
            candidate_path: match &c.lookup_error {
                Some(error) => format!("<lookup failed: {error}>"),
                None => c.path.clone().unwrap_or_default(),
            },
            ..self
        }
    }

    /// In [`COLUMNS`] order, with tabs and line breaks made spaces.
    fn to_cells(&self) -> [String; 14] {
        let Self {
            status,
            reason,
            playlist,
            track_id,
            artist,
            title,
            album,
            duration_s,
            location,
            candidate_hash,
            candidate_artist,
            candidate_title,
            candidate_duration_s,
            candidate_path,
        } = self;
        [
            status,
            reason,
            playlist,
            track_id,
            artist,
            title,
            album,
            duration_s,
            location,
            candidate_hash,
            candidate_artist,
            candidate_title,
            candidate_duration_s,
            candidate_path,
        ]
        .map(|s| cell(s))
    }
}

/// `text` as one cell of a report file: no tab or line break in it.
fn cell(text: &str) -> String {
    text.replace(['\t', '\r', '\n'], " ")
}

/// How many rows of the grids-only re-read have `verdict`: the one count of them, for the console
/// and the report file alike ([`grid_report_tsv`] lists exactly these rows).
pub fn count_verdict(
    rows: &[rekordbox_import_report::GridRow],
    verdict: rekordbox_import_report::GridVerdict,
) -> usize {
    rows.iter().filter(|row| row.verdict == verdict).count()
}

/// The report file of the grids-only re-read, tab-separated, one row per track: the artist and
/// title, the case, the old and the new grid, the largest drift of a beat, whether a user's grid
/// exists, the cues on beats with the largest shift, and the beat base shift with the user's cues
/// on beats it would move (#250). The same data as the lines of
/// [`crate::words::render`], for a person to read through.
pub fn grid_report_tsv(rows: &[rekordbox_import_report::GridRow]) -> String {
    use crate::words::{beat_base_shift_words, grid_case_name, grid_view_words};
    let view = |view: &Option<rekordbox_import_report::GridView>| {
        view.as_ref().map(grid_view_words).unwrap_or_default()
    };
    let mut tsv = String::from(
        "artist\ttitle\tcase\told_grid\tnew_grid\tmax_drift_ms\tuser_grid\tcues_on_beat\tmax_cue_shift_ms\tbeat_base_shift\tuser_cues_on_beat\tnote\n",
    );
    for row in rows {
        let drift = row.drift_ms.map(|ms| ms.to_string()).unwrap_or_default();
        let shift = row
            .beat_base_shift
            .as_ref()
            .map(beat_base_shift_words)
            .unwrap_or_default();
        tsv.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{drift}\t{}\t{}\t{}\t{shift}\t{}\t{}\n",
            cell(row.track.artist.as_deref().unwrap_or_default()),
            cell(&row.track.title),
            grid_case_name(row.verdict),
            cell(&view(&row.old)),
            cell(&view(&row.new)),
            if row.user_grid { "yes" } else { "no" },
            row.cues_on_beat,
            row.cue_shift_ms,
            row.user_cues_on_beat
                .map_or_else(|| "unknown".to_string(), |n| n.to_string()),
            cell(row.note.as_deref().unwrap_or_default())
        ));
    }
    tsv
}

/// The decoded file path of a rekordbox `Location`; the raw value if it is not a
/// `file://` URI.
pub fn location_path(track: &RekordboxTrack) -> String {
    rekordbox_xml::parse_location(&track.location).unwrap_or_else(|| track.location.clone())
}

/// The report: header, then the tracks, then the playlist rows.
pub fn render_tsv(report: &Report) -> String {
    let mut rows: Vec<Row> = Vec::new();

    for p in &report.problems {
        let base = || Row::of_track(p.status(), p.reason(), p.track());
        match p.candidates() {
            [] => rows.push(base()),
            candidates => rows.extend(candidates.iter().map(|c| base().with_candidate(c))),
        }
    }
    for s in &report.issues.skipped {
        rows.push(Row::of_playlist(
            "skipped-playlist",
            format!("not imported: {}", s.reason),
            &s.playlist,
        ));
    }
    for c in &report.issues.collisions {
        rows.push(Row::of_playlist(
            "playlist-name-collision",
            format!(
                "{} rekordbox playlists become this MDMA playlist, each replacing the last: {}",
                c.playlists.len(),
                c.playlists.join(", ")
            ),
            &c.name,
        ));
    }

    let mut out = COLUMNS.join("\t");
    out.push('\n');
    for row in rows {
        out.push_str(&row.to_cells().join("\t"));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rekordbox_xml::xml::{TempoAnchor, TempoSet};
    use track_matcher::MatchConfidence;

    fn rb(id: u32, artist: &str, name: &str) -> RekordboxTrack {
        RekordboxTrack {
            track_id: id,
            artist: artist.to_string(),
            name: name.to_string(),
            album: "Album".to_string(),
            total_time: 300,
            location: "file://localhost/music/A%20B/track.flac".to_string(),
            ..RekordboxTrack::default()
        }
    }

    /// The track with a single TEMPO (4/4, 128 BPM) at `inizio` on beat `battito`.
    fn with_tempo(t: RekordboxTrack, inizio: f64, battito: u8) -> RekordboxTrack {
        RekordboxTrack {
            tempo: TempoSet::single(anchor_at(inizio, battito)).into(),
            ..t
        }
    }

    fn anchor_at(inizio: f64, battito: u8) -> TempoAnchor {
        TempoAnchor {
            inizio_seconds: inizio,
            bpm: Some(128.0),
            metro_numerator: std::num::NonZeroU8::new(4),
            battito: Some(battito),
        }
    }

    /// 128 BPM, 4/4: a beat is 468.75 ms, a bar 1.875 s. The second anchor sits 32
    /// bars (60 s) on, on the grid with bar position 1 when `drift_s` is 0.
    fn with_two_anchors(t: RekordboxTrack, drift_s: f64) -> RekordboxTrack {
        RekordboxTrack {
            tempo: TempoSet::new(vec![anchor_at(0.0, 1), anchor_at(60.0 + drift_s, 1)]).into(),
            ..t
        }
    }

    fn playlist(name: &str, ids: &[u32]) -> RekordboxPlaylist {
        RekordboxPlaylist {
            name: name.to_string(),
            path: vec![name.to_string()],
            track_ids: ids.to_vec(),
        }
    }

    fn hash(s: &str) -> ContentHash {
        ContentHash::new(s)
    }

    fn definitive(s: &str) -> MatchResult {
        MatchResult::Definitive(hash(s), MatchConfidence::ArtistTitleDuration)
    }

    fn unmatched() -> MatchResult {
        MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
    }

    fn bare(h: &ContentHash) -> Candidate {
        Candidate::bare(h.clone())
    }

    fn rows(tsv: &str) -> Vec<Vec<&str>> {
        tsv.lines().map(|l| l.split('\t').collect()).collect()
    }

    fn report<'a>(problems: Vec<Problem<'a>>) -> Report<'a> {
        Report {
            problems,
            issues: NameIssues::default(),
        }
    }

    /// A track the node has as a file is a definitive match like any other: it is counted
    /// as matched, goes into playlists, and is no report row.
    #[test]
    fn a_same_file_match_is_matched_in_every_summary() {
        let same_file = |s: &str| {
            MatchResult::Definitive(
                hash(s),
                MatchConfidence::SameFile(library_ipc_client::MatchTier::Content),
            )
        };
        let (a, b, c) = (rb(1, "A", "One"), rb(2, "A", "Two"), rb(3, "A", "Three"));
        let results = [
            (&a, same_file("h1")),
            (&b, same_file("h2")),
            (&c, unmatched()),
        ];
        let summary = summarize(&results);
        assert_eq!((summary.matched, summary.unmatched), (2, 1));
        assert_eq!(summary.total(), 3);
        assert_eq!(matched(&results).len(), 2);
        let rows = problems(&results, bare);
        assert_eq!(rows.len(), 1, "only the unmatched track is a row");
    }

    // ── rows ────────────────────────────────────────────────────────────────────

    #[test]
    fn unmatched_track_is_one_row_with_decoded_location() {
        let t = rb(7, "Artist", "Title");
        let results = [(&t, unmatched())];
        let tsv = render_tsv(&report(problems(&results, bare)));
        let r = rows(&tsv);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], COLUMNS);
        assert_eq!(
            r[1],
            [
                "unmatched",
                "no track with this artist+title",
                "",
                "7",
                "Artist",
                "Title",
                "Album",
                "300",
                "/music/A B/track.flac",
                "",
                "",
                "",
                "",
                ""
            ]
        );
    }

    #[test]
    fn ambiguous_track_repeats_its_row_per_candidate() {
        let t = rb(8, "A", "T");
        let results = [(
            &t,
            MatchResult::Ambiguous(
                vec![hash("sha256:aa"), hash("sha256:bb")],
                AmbiguityReason::WithinTolerance,
            ),
        )];
        let ps = problems(&results, |h| {
            if h.as_str() == "sha256:aa" {
                Candidate {
                    artist: Some("A".into()),
                    title: Some("T".into()),
                    duration_secs: Some(299),
                    path: Some("blobs/aa.flac".into()),
                    ..Candidate::bare(h.clone())
                }
            } else {
                Candidate::bare(h.clone())
            }
        });
        let tsv = render_tsv(&report(ps));
        let r = rows(&tsv);
        assert_eq!(r.len(), 3);
        assert_eq!(r[1][0], "ambiguous");
        assert_eq!(r[1][1], "2 candidates within 2 s duration tolerance");
        assert_eq!(r[1][3], "8");
        assert_eq!(r[1][9..], ["sha256:aa", "A", "T", "299", "blobs/aa.flac"]);
        assert_eq!(r[2][3], "8");
        assert_eq!(r[2][9..], ["sha256:bb", "", "", "", ""]);
    }

    #[test]
    fn weak_track_names_both_durations_and_the_library_track() {
        let t = rb(3, "A", "T"); // 300 s in rekordbox
        let results = [(
            &t,
            MatchResult::Weak {
                hash: hash("sha256:aa"),
                library_secs: 210,
            },
        )];
        let tsv = render_tsv(&report(problems(&results, bare)));
        let r = rows(&tsv);
        assert_eq!(r.len(), 2);
        assert_eq!(r[1][0], "weak");
        assert_eq!(
            r[1][1],
            "duration off by 90 s (library 210 s, rekordbox 300 s)"
        );
        assert_eq!(r[1][9], "sha256:aa");
    }

    #[test]
    fn tracks_sharing_a_library_track_each_get_a_shared_row() {
        let (a, b, c) = (rb(1, "a", "a"), rb(2, "a", "a"), rb(3, "c", "c"));
        let results = [
            (&a, definitive("sha256:one")),
            (&b, definitive("sha256:one")),
            (&c, definitive("sha256:two")),
        ];
        let ps = problems(&results, bare);
        let tsv = render_tsv(&report(ps));
        let r = rows(&tsv);
        assert_eq!(r.len(), 3, "{tsv}");
        for (row, id) in r[1..].iter().zip(["1", "2"]) {
            assert_eq!(row[0], "shared");
            assert_eq!(
                row[1],
                "2 rekordbox tracks matched this library track (same file in rekordbox)"
            );
            assert_eq!(row[3], id);
            assert_eq!(row[9], "sha256:one");
        }
    }

    #[test]
    fn a_weak_track_that_is_also_shared_has_both_rows() {
        let (a, b) = (rb(1, "a", "a"), rb(2, "a", "a"));
        let results = [
            (
                &a,
                MatchResult::Weak {
                    hash: hash("sha256:one"),
                    library_secs: 100,
                },
            ),
            (&b, definitive("sha256:one")),
        ];
        let statuses: Vec<_> = problems(&results, bare)
            .iter()
            .map(|p| p.status())
            .collect();
        assert_eq!(statuses, ["weak", "shared", "shared"]);
    }

    #[test]
    fn a_failed_candidate_lookup_is_marked_in_the_row() {
        let t = rb(1, "A", "T");
        let results = [(
            &t,
            MatchResult::Ambiguous(
                vec![hash("sha256:aa"), hash("sha256:bb")],
                AmbiguityReason::Isrc,
            ),
        )];
        let ps = problems(&results, |h| {
            Candidate::failed(h.clone(), "no\nroute".into())
        });
        assert!(ps
            .iter()
            .all(|p| p.candidates().iter().all(Candidate::lookup_failed)));
        let tsv = render_tsv(&report(ps));
        let r = rows(&tsv);
        assert_eq!(r[1][13], "<lookup failed: no route>");
        assert_eq!(r[1][9], "sha256:aa");
    }

    // ── escaping ────────────────────────────────────────────────────────────────

    #[test]
    fn tabs_and_newlines_in_fields_become_spaces() {
        let mut t = rb(9, "Art\tist", "Ti\ntle\r");
        t.album = "a\tb\nc".to_string();
        let results = [(&t, unmatched())];
        let tsv = render_tsv(&report(problems(&results, bare)));
        assert_eq!(tsv.lines().count(), 2);
        let r = rows(&tsv);
        assert!(r.iter().all(|row| row.len() == 14), "{r:?}");
        assert_eq!(r[1][4], "Art ist");
        assert_eq!(r[1][5], "Ti tle ");
        assert_eq!(r[1][6], "a b c");
    }

    #[test]
    fn candidate_fields_are_escaped_too() {
        let t = rb(1, "A", "T");
        let results = [(
            &t,
            MatchResult::Ambiguous(
                vec![hash("sha256:aa"), hash("sha256:bb")],
                AmbiguityReason::Isrc,
            ),
        )];
        let ps = problems(&results, |h| Candidate {
            artist: Some("x\ty".into()),
            title: Some("p\nq".into()),
            ..Candidate::bare(h.clone())
        });
        let tsv = render_tsv(&report(ps));
        let r = rows(&tsv);
        assert_eq!(r.len(), 3);
        assert!(r.iter().all(|row| row.len() == 14));
        assert_eq!(r[1][10], "x y");
        assert_eq!(r[1][11], "p q");
    }

    #[test]
    fn location_that_is_not_a_file_uri_is_kept_raw() {
        let mut t = rb(1, "A", "T");
        t.location = "http://example.com/x.mp3".to_string();
        assert_eq!(location_path(&t), "http://example.com/x.mp3");
    }

    // ── playlists ───────────────────────────────────────────────────────────────

    fn missing(who: &str, reason: MissingReason) -> Entry {
        Entry::Missing {
            who: who.into(),
            reason,
        }
    }

    #[test]
    fn every_playlist_entry_is_classified_once_by_cause() {
        let (a, b, c, d, e) = (
            rb(1, "a", "a"),
            rb(2, "b", "b"),
            rb(3, "c", "c"),
            rb(4, "d", "d"),
            rb(5, "e", "e"),
        );
        let results = [
            (&a, unmatched()),
            (
                &b,
                MatchResult::Ambiguous(vec![hash("x"), hash("y")], AmbiguityReason::Isrc),
            ),
            (&c, definitive("sha256:c")),
            (
                &e,
                MatchResult::Weak {
                    hash: hash("sha256:e"),
                    library_secs: 3,
                },
            ),
        ];
        let left_out = [(&d, SkipKind::Purged)];
        let entries = Entries::new(&results, &left_out, &[]);
        // 99 is no track of the source at all. Track 1 is listed twice: two entries.
        let set = playlist("set", &[1, 2, 3, 1, 99, 4, 5]);
        let classified = entries.playlist(&set);
        assert_eq!(
            classified,
            [
                missing("a - a", MissingReason::NotInLibrary),
                Entry::Ambiguous {
                    who: "b - b".into(),
                    candidates: vec![hash("x"), hash("y")],
                },
                Entry::Track(hash("sha256:c")),
                missing("a - a", MissingReason::NotInLibrary),
                missing("rekordbox track 99", MissingReason::Absent),
                missing("d - d", MissingReason::Purged),
                Entry::Track(hash("sha256:e")),
            ]
        );
        assert_eq!(counts(&classified), (2, 5));
        let tally = unresolved("set", &classified).expect("entries are missing");
        assert_eq!(
            (tally.total, tally.resolved, tally.missing.len()),
            (7, 2, 5),
            "resolved + missing is every entry"
        );
        assert_eq!(
            unresolved("clean", &entries.playlist(&playlist("clean", &[3]))),
            None
        );
        assert_eq!(entries.playlist(&playlist("empty", &[])), []);
    }

    #[test]
    fn the_collection_walks_the_results_then_the_left_out_tracks() {
        let (a, b, c) = (rb(1, "a", "a"), rb(2, "b", "b"), rb(3, "c", "c"));
        let results = [(&a, definitive("sha256:a")), (&b, unmatched())];
        let left_out = [(&c, SkipKind::Deleted)];
        assert_eq!(
            Entries::new(&results, &left_out, &[]).collection(),
            [
                Entry::Track(hash("sha256:a")),
                missing("b - b", MissingReason::NotInLibrary),
                missing("c - c", MissingReason::Deleted),
            ]
        );
    }

    #[test]
    fn invalid_names_are_skipped_and_same_names_collide() {
        let playlists = [
            playlist("///", &[1]),              // sanitizes to nothing: skipped
            playlist("My Set", &[1]),           // two folders' playlists ...
            playlist("My-Set", &[1]),           // ... and a differently spelled one
            playlist("Other", &[1]),            // fine
            playlist("Unmatched only", &[404]), // written, as a missing line
            playlist("???", &[404]),            // its name is invalid too: skipped
            playlist("Empty", &[]),             // no entry: nothing to write
            playlist("???!", &[]),              // same, and its name is invalid too
        ];
        let everything: Vec<usize> = (0..playlists.len()).collect();
        let plan = plan_playlists(&playlists, &everything, None);
        let issues = plan.issues;
        let written: Vec<_> = plan
            .writes
            .iter()
            .map(|w| w.target.name().as_str())
            .collect();
        assert_eq!(written, ["My-Set", "My-Set", "Other", "Unmatched-only"]);
        let empty: Vec<_> = plan.empty.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(empty, ["Empty", "???!"]);
        assert_eq!(
            issues.skipped,
            [
                SkippedPlaylist {
                    playlist: "///".into(),
                    reason: "name sanitizes to empty".into()
                },
                SkippedPlaylist {
                    playlist: "???".into(),
                    reason: "name sanitizes to empty".into()
                }
            ]
        );
        assert_eq!(
            issues.collisions,
            [NameCollision {
                name: "My-Set".into(),
                playlists: vec!["My Set".into(), "My-Set".into()]
            }]
        );

        let rep = Report {
            problems: vec![],
            issues,
        };
        let tsv = render_tsv(&rep);
        let r = rows(&tsv);
        assert_eq!(r.len(), 4);
        assert_eq!(r[1][0], "skipped-playlist");
        assert_eq!(r[1][1], "not imported: name sanitizes to empty");
        assert_eq!(r[1][2], "///");
        assert_eq!(r[2][2], "???");
        assert_eq!(r[3][0], "playlist-name-collision");
        assert_eq!(r[3][2], "My-Set");
        assert!(r[3][1].starts_with("2 rekordbox playlists become this MDMA playlist"));
        assert!(r[3][1].ends_with("My Set, My-Set"));
    }

    #[test]
    fn the_playlist_option_target_collides_with_a_rekordbox_playlist() {
        let playlists = [playlist("My Set", &[1]), playlist("Other", &[1])];
        let target = PlaylistName::new("My-Set").unwrap();
        let plan = plan_playlists(&playlists, &[0, 1], Some(&target));
        assert_eq!(
            plan.issues.collisions,
            [NameCollision {
                name: "My-Set".into(),
                playlists: vec!["--playlist My-Set".into(), "My Set".into()]
            }]
        );
        // Without it, nothing collides.
        assert!(plan.writes.len() == 2);
        assert!(plan_playlists(&playlists, &[0, 1], None)
            .issues
            .collisions
            .is_empty());
    }

    #[test]
    fn the_plan_covers_only_the_selected_playlists_in_selection_order() {
        let playlists = [
            playlist("///", &[1]),
            playlist("Same", &[1]),
            playlist("Same", &[1]),
            playlist("Last", &[1]),
            playlist("Empty", &[]),
        ];
        // The invalid name, the second "Same" (a collision) and "Empty" are not selected.
        let plan = plan_playlists(&playlists, &[3, 1], None);
        let written: Vec<_> = plan
            .writes
            .iter()
            .map(|w| w.target.name().as_str())
            .collect();
        assert_eq!(written, ["Last", "Same"]);
        assert!(plan.issues.skipped.is_empty());
        assert!(plan.issues.collisions.is_empty());
        assert!(plan.empty.is_empty());
        // An index that is no playlist is ignored.
        assert_eq!(plan_playlists(&playlists, &[9], None).writes.len(), 0);
    }

    #[test]
    fn sharing_the_same_location_is_called_out() {
        let (a, mut b) = (rb(1, "a", "a"), rb(2, "a", "a"));
        let results = [
            (&a, definitive("sha256:one")),
            (&b, definitive("sha256:one")),
        ];
        let same = problems(&results, bare);
        assert_eq!(
            same[0].reason(),
            "2 rekordbox tracks matched this library track (same file in rekordbox)"
        );
        b.location = "file://localhost/music/other.flac".to_string();
        let results = [
            (&a, definitive("sha256:one")),
            (&b, definitive("sha256:one")),
        ];
        let different = problems(&results, bare);
        assert_eq!(
            different[0].reason(),
            "2 rekordbox tracks matched this library track"
        );
    }

    // ── grids ───────────────────────────────────────────────────────────────────

    fn grid_at(ms: i32) -> BeatGrid {
        BeatGrid::new(ms, Bpm::from_f32(128.0).unwrap(), 4)
    }

    /// The choice of one grid with no legacy stick downbeat (and no reach: see [`spanless`]).
    fn write(grid: BeatGrid) -> GridChoice<'static> {
        GridChoice::Write {
            grid,
            legacy_downbeat_ms: None,
            span_ms: 0,
            copies: Copies::default(),
        }
    }

    /// `choice` without how far into the track its beats reach, nor which copy it is, which
    /// these tests do not state.
    fn spanless(choice: GridChoice<'_>) -> GridChoice<'_> {
        match choice {
            GridChoice::Write {
                grid,
                legacy_downbeat_ms,
                ..
            } => GridChoice::Write {
                grid,
                legacy_downbeat_ms,
                span_ms: 0,
                copies: Copies::default(),
            },
            other => other,
        }
    }

    /// Rekordbox carries no phrase phase: copies whose downbeats are a bar apart (1 875 ms at
    /// 128 BPM in 4/4) are the same bars, one grid, not a conflict.
    #[test]
    fn copies_whose_downbeats_are_a_bar_apart_are_not_a_conflict() {
        let (a, b) = (
            with_tempo(rb(1, "a", "a"), 0.018, 1),
            with_tempo(rb(2, "a", "a"), 1.893, 1),
        );
        assert_eq!(spanless(choose_grid(&[&a, &b])), write(grid_at(18)));
        // A beat off is another bar phase: a conflict.
        let c = with_tempo(rb(3, "a", "a"), 0.487, 1);
        assert!(matches!(choose_grid(&[&a, &c]), GridChoice::Conflict(_)));
    }

    #[test]
    fn a_grid_at_zero_beat_one_is_a_real_grid_and_not_reported() {
        // Rekordbox is the source of truth: 0.000, beat 1, 4/4 used to be skipped as
        // an old-export placeholder; it is a grid like any other.
        let t = with_tempo(rb(7, "A", "T"), 0.0, 1);
        let results = [(&t, definitive("sha256:one"))];
        assert!(problems(&results, bare).is_empty());
        assert_eq!(spanless(choose_grid(&[&t])), write(grid_at(0)));
    }

    #[test]
    fn a_real_grid_is_not_reported() {
        let t = with_tempo(rb(7, "A", "T"), 0.018, 1);
        let results = [(&t, definitive("sha256:one"))];
        assert!(problems(&results, bare).is_empty());
        assert_eq!(spanless(choose_grid(&[&t])), write(grid_at(18)));
    }

    #[test]
    fn a_copy_without_tempo_yields_to_the_copy_with_a_grid_whatever_the_order() {
        let real = with_tempo(rb(2, "a", "a"), 0.018, 1);
        let none = rb(3, "a", "a");
        assert_eq!(spanless(choose_grid(&[&none, &real])), write(grid_at(18)));
        assert_eq!(spanless(choose_grid(&[&real, &none])), write(grid_at(18)));
        assert_eq!(choose_grid(&[&none]), GridChoice::Keep);
    }

    #[test]
    fn a_grid_at_zero_and_another_grid_are_a_conflict() {
        let zero = with_tempo(rb(1, "a", "a"), 0.0, 1);
        let real = with_tempo(rb(2, "a", "a"), 0.018, 1);
        assert!(matches!(
            choose_grid(&[&zero, &real]),
            GridChoice::Conflict(_)
        ));
    }

    #[test]
    fn copies_with_the_same_real_grid_agree() {
        let (a, b) = (
            with_tempo(rb(1, "a", "a"), 0.018, 1),
            with_tempo(rb(2, "a", "a"), 0.018, 1),
        );
        assert_eq!(spanless(choose_grid(&[&a, &b])), write(grid_at(18)));
    }

    #[test]
    fn different_real_grids_are_a_conflict_with_one_row_listing_the_candidates() {
        let a = with_tempo(rb(1, "a", "a"), 0.018, 1);
        let no_tempo = rb(2, "a", "a");
        let b = with_tempo(rb(3, "a", "a"), 0.250, 1);
        let results = [
            (&a, definitive("sha256:one")),
            (&no_tempo, definitive("sha256:one")),
            (&b, definitive("sha256:one")),
        ];
        let GridChoice::Conflict(copies) = choose_grid(&[&a, &no_tempo, &b]) else {
            panic!("conflict expected");
        };
        let ids: Vec<u32> = copies.iter().map(|t| t.track_id).collect();
        assert_eq!(ids, [1, 3], "a copy without TEMPO is not a candidate");

        let ps = problems(&results, bare);
        let statuses: Vec<_> = ps
            .iter()
            .map(|p| (p.track().track_id, p.status()))
            .collect();
        assert_eq!(
            statuses,
            [
                (1, "grid-conflict"),
                (1, "shared"),
                (2, "shared"),
                (3, "shared")
            ]
        );
        let reason = ps[0].reason();
        assert!(
            reason.contains("TrackID 1 /music/A B/track.flac (Inizio 0.018 Battito 1 Bpm 128.00)")
        );
        assert!(
            reason.contains("TrackID 3 /music/A B/track.flac (Inizio 0.250 Battito 1 Bpm 128.00)")
        );
        assert_eq!(ps[0].candidates()[0].hash, hash("sha256:one"));
        assert_eq!(summarize(&results).grid_conflicts, 1);
    }

    #[test]
    fn a_multi_anchor_set_on_one_grid_imports_as_the_first_anchors_grid() {
        let t = with_two_anchors(rb(1, "a", "a"), 0.0);
        let results = [(&t, definitive("sha256:one"))];
        assert!(problems(&results, bare).is_empty());
        assert_eq!(spanless(choose_grid(&[&t])), write(grid_at(0)));
    }

    #[test]
    fn a_variable_tempo_writes_no_grid_and_has_a_row() {
        let t = with_two_anchors(rb(5, "a", "a"), 0.1);
        let results = [(&t, definitive("sha256:one"))];
        let GridChoice::Variable(copies) = choose_grid(&[&t]) else {
            panic!("variable expected");
        };
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].first_anchor_grid, Some(grid_at(0)));

        let ps = problems(&results, bare);
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].status(), "variable-tempo");
        let reason = ps[0].reason();
        assert!(reason.contains("2 TEMPO anchors"), "{reason}");
        assert!(
            reason.contains("anchor 2 is not on one constant beat grid"),
            "{reason}"
        );
        // An XML's anchors are 100 ms off the stated tempo's grid, which a lattice at another
        // tempo could have: no offset to name.
        assert!(!reason.contains("worst offset"), "{reason}");
        let summary = summarize(&results);
        assert_eq!(summary.variable_tempos, 1);
        assert_eq!(summary.total(), 1, "an annotation, not a class");
    }

    /// The beats of Understanding's real lattice (81.2166 BPM from 520 ms), `count` of them, as a
    /// stick lists them: bar positions from 1 and the stated 81.22.
    fn stick_beats(nano_bpm: u64, count: i64) -> Vec<rekordbox_xml::xml::StickBeat> {
        let lattice = music_primitives::BeatGrid::from_fine(
            520_000_000,
            music_primitives::NanoBpm::new(nano_bpm).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        );
        (0..count)
            .map(|n| rekordbox_xml::xml::StickBeat {
                time_ms: lattice.beat_ms(n) as u32,
                bar_position: (n % 4 + 1) as u8,
                tempo_centi: 8_122,
            })
            .collect()
    }

    fn stick_copy(id: u32, beats: Vec<rekordbox_xml::xml::StickBeat>) -> RekordboxTrack {
        RekordboxTrack {
            tempo: rekordbox_xml::xml::GridEvidence::Beats(beats),
            ..rb(id, "a", "a")
        }
    }

    /// The grid of a copy whose beats are those of `lattice`, `count` of them from beat 0.
    fn copy_of(lattice: music_primitives::BeatGrid, count: i64) -> CopyGrid {
        CopyGrid {
            fact: BeatGrid::from_lattice(&lattice),
            legacy_downbeat_ms: None,
            constant: ConstantGrid {
                lattice,
                exact: true,
                earlier_beat: None,
            },
            times: (0..count).map(|n| lattice.beat_ms(n)).collect(),
            tempo_note: None,
        }
    }

    /// Two copies of a track whose lattices differ by a few nBPM, yet each has every one of the
    /// other's beats on its very ms, are one grid: not a conflict (develop wrote one; a
    /// comparison in fine units would write none). 120 BPM from 100 ms has its beats on whole
    /// ms, so a few nBPM move none of 100 of them.
    #[test]
    fn copies_that_reproduce_each_others_beats_are_the_same_grid() {
        let lattice = |nano| {
            music_primitives::BeatGrid::from_fine(
                100_000_000,
                music_primitives::NanoBpm::new(nano).unwrap(),
                std::num::NonZeroU8::new(4).unwrap(),
            )
        };
        let (a, b) = (
            copy_of(lattice(120_000_000_000), 100),
            copy_of(lattice(120_000_000_010), 100),
        );
        assert_ne!(a.fact, b.fact, "different in fine units");
        assert!(a.same_as(&b) && b.same_as(&a));
        // A tempo whose beats land elsewhere (by the end, 3 ms) is another grid.
        let other = copy_of(lattice(120_100_000_000), 100);
        assert!(!a.same_as(&other) && !other.same_as(&a));
        // So are the same beats on other bars: beat 1 is not a bar start of the other.
        let moved = copy_of(lattice(120_000_000_000).with_beat_one(1), 100);
        assert!(!a.same_as(&moved));
    }

    /// Two XML copies of a track, one with a single anchor and one with two (the second 32 bars
    /// on), both on the same exact legacy lattice, are one grid, and it is the written legacy one.
    #[test]
    fn xml_copies_with_one_and_with_several_anchors_on_one_legacy_lattice_are_one_grid() {
        let one = with_tempo(rb(1, "a", "a"), 0.0, 1);
        let several = with_two_anchors(rb(2, "a", "a"), 0.0);
        let GridChoice::Write { grid, .. } = choose_grid(&[&one, &several]) else {
            panic!("one grid expected");
        };
        assert_eq!(grid, grid_at(0));
        assert_eq!(grid.precision(), music_facts::GridPrecision::Hundredths);
    }

    /// Two stick copies with the very same beats are one grid, whatever the fit.
    #[test]
    fn stick_copies_with_the_same_beats_are_one_grid() {
        let one = stick_copy(1, stick_beats(81_216_600_000, 100));
        let two = stick_copy(2, stick_beats(81_216_600_000, 100));
        let GridChoice::Write { .. } = choose_grid(&[&one, &two]) else {
            panic!("one grid expected");
        };
    }

    #[test]
    fn stick_copies_that_do_not_reproduce_each_other_conflict() {
        let one = stick_copy(1, stick_beats(81_216_600_000, 100));
        // The same track with its first beat 4 ms later (up to 2 ms is a merge, see `copies`).
        let mut later = stick_beats(81_216_600_000, 100);
        for beat in &mut later {
            beat.time_ms += 4;
        }
        let other = stick_copy(2, later);
        assert!(matches!(
            choose_grid(&[&one, &other]),
            GridChoice::Conflict(ref copies) if copies.len() == 2
        ));
    }

    /// The beats a stick lists for a real lattice at `nano` nBPM from `first_ns`, `count` of them,
    /// moved `shift_ms` later and `noise` (ns) off, at a stated `centi`, bar positions from 1.
    fn shifted_stick_beats(
        first_ns: i64,
        nano: u64,
        count: i64,
        shift_ms: u32,
        centi: u32,
    ) -> Vec<rekordbox_xml::xml::StickBeat> {
        let lattice = music_primitives::BeatGrid::from_fine(
            first_ns,
            music_primitives::NanoBpm::new(nano).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        );
        (0..count)
            .map(|n| rekordbox_xml::xml::StickBeat {
                time_ms: lattice.beat_ms(n) as u32 + shift_ms,
                bar_position: (n % 4 + 1) as u8,
                tempo_centi: centi,
            })
            .collect()
    }

    mod copies {
        use super::*;
        use pretty_assertions::assert_eq;
        use proptest::prelude::*;

        /// The real beat list of a copy on the stick (ms only, in order), read from its fixture.
        fn real(text: &str, centi: u32, id: u32, first_bar: usize) -> RekordboxTrack {
            stick_from_bar(
                text.split_whitespace().map(|ms| ms.parse().unwrap()),
                centi,
                id,
                first_bar,
            )
        }

        /// Sunburst's two real copies at 132 BPM: #451 (865 beats) and #876 (863 beats), one to
        /// two ms apart along the whole track.
        fn sunburst(id: u32) -> RekordboxTrack {
            let text = if id == 451 {
                include_str!("../../music_primitives/tests/fixtures/sunburst_451_beat_ms.txt")
            } else {
                include_str!("../../music_primitives/tests/fixtures/sunburst_876_beat_ms.txt")
            };
            real(text, 13_200, id, 1)
        }

        /// Something Blue's two real copies at 124 BPM: #369 (1153 beats, the first on bar
        /// position 2) and #880 (1152 beats, the first on bar position 1).
        fn something_blue(id: u32) -> RekordboxTrack {
            if id == 369 {
                let text = include_str!(
                    "../../music_primitives/tests/fixtures/something_blue_369_beat_ms.txt"
                );
                real(text, 12_400, id, 2)
            } else {
                let text = include_str!(
                    "../../music_primitives/tests/fixtures/something_blue_880_beat_ms.txt"
                );
                real(text, 12_400, id, 1)
            }
        }

        fn stick_of(beats: impl Iterator<Item = u32>, centi: u32, id: u32) -> RekordboxTrack {
            stick_from_bar(beats, centi, id, 1)
        }

        /// The beats of a stick whose first beat is on bar position `first_bar`.
        fn stick_from_bar(
            beats: impl Iterator<Item = u32>,
            centi: u32,
            id: u32,
            first_bar: usize,
        ) -> RekordboxTrack {
            stick_copy(
                id,
                beats
                    .enumerate()
                    .map(|(n, time_ms)| rekordbox_xml::xml::StickBeat {
                        time_ms,
                        bar_position: ((n + first_bar - 1) % 4 + 1) as u8,
                        tempo_centi: centi,
                    })
                    .collect(),
            )
        }

        /// How far each lattice is from the other copy's raw beats (the larger of the two, to
        /// 10 µs) on the real lists: the probe measured 2.18 ms for Sunburst and 2.23 ms for
        /// Something Blue. Both are over the old 1.75 ms and within `COPY_TOLERANCE_NS`.
        #[test]
        fn the_real_pairs_are_further_apart_than_1_75_ms_and_within_the_copy_tolerance() {
            for (name, a, b, probe_ns) in [
                ("Sunburst", sunburst(451), sunburst(876), 2_180_000),
                (
                    "Something Blue",
                    something_blue(369),
                    something_blue(880),
                    2_230_000,
                ),
            ] {
                let (TrackGrid::Grid(x), TrackGrid::Grid(y)) = (track_grid(&a), track_grid(&b))
                else {
                    panic!("grids expected");
                };
                let near = |t: i64| {
                    x.constant.lattice.reproduces_within(&y.times, t)
                        && y.constant.lattice.reproduces_within(&x.times, t)
                };
                let measured = (0..)
                    .map(|k| k * 10_000)
                    .find(|t| near(*t))
                    .expect("within the copy tolerance");
                assert!(
                    measured > BEAT_TOLERANCE_NS + 1_000_000,
                    "{name}: {measured} ns"
                );
                assert!(measured <= COPY_TOLERANCE_NS, "{name}: {measured} ns");
                assert!(
                    (measured - probe_ns).abs() <= 50_000,
                    "{name}: measured {measured} ns, the probe said {probe_ns} ns"
                );
            }
        }

        /// Sunburst's and Something Blue's copies, which the probe measured 2.18 and 2.23 ms
        /// apart, merge at 2.75 ms (and did not at 1.75): kept is the copy with more beats.
        #[test]
        fn sunburst_and_something_blue_merge_keeping_the_longer_list() {
            for (a, b, kept) in [
                (sunburst(451), sunburst(876), 451),
                // (#369's grid starts at its first downbeat, so it has 1150 beats to #880's 1152)
                (something_blue(369), something_blue(880), 880),
            ] {
                let note = written(&choose_grid(&[&a, &b]))
                    .expect("merged, not a conflict")
                    .1;
                assert_eq!(
                    note.as_deref(),
                    Some(format!("2 copies within 2 ms, kept #{kept}").as_str())
                );
            }
        }

        /// A grid stored from a fit (on the ms with a free tempo, as Obsidian; within the
        /// tolerance, as Depth and Mutual Core) and the same stick beats read again: the grid
        /// is the same, `Unchanged`, not a write and not an edit in rekordbox (no churn).
        #[test]
        fn the_same_stick_beats_fitted_again_leave_the_stored_grid_unchanged() {
            let precision = crate::precision::Precision::STICK;
            for (text, centi) in [
                (
                    include_str!("../../music_primitives/tests/fixtures/obsidian_beat_ms.txt"),
                    15_376,
                ),
                (
                    include_str!("../../music_primitives/tests/fixtures/mutual_core_beat_ms.txt"),
                    10_300,
                ),
                (
                    include_str!("../../music_primitives/tests/fixtures/depth_beat_ms.txt"),
                    12_800,
                ),
            ] {
                let beats = || text.split_whitespace().map(|ms| ms.parse::<u32>().unwrap());
                let first = stick_of(beats(), centi, 1);
                let again = stick_of(beats(), centi, 1);
                let (stored, _) = written(&choose_grid(&[&first])).expect("one grid");
                let choice = choose_grid(&[&again]);
                let action = crate::grid::plan_grid_action(
                    &mut std::collections::HashSet::new(),
                    &hash("sha256:one"),
                    &choice,
                    Some(&stored),
                    Some(&stored),
                    crate::grid::Reading::over_rekordbox(precision),
                );
                assert_eq!(action, crate::grid::GridAction::Unchanged, "{centi}");
            }
        }

        fn written(choice: &GridChoice<'_>) -> Option<(BeatGrid, Option<String>)> {
            match choice {
                GridChoice::Write { grid, copies, .. } => Some((*grid, copies.note())),
                _ => None,
            }
        }

        /// Copies one to two ms apart are one grid (the probe: the next-smallest real shifts are
        /// 10 ms or more). The copy kept is the one with the most beats, however they are
        /// ordered, and the row says so.
        #[test]
        fn sunburst_copies_one_to_two_ms_apart_are_merged_keeping_the_one_with_most_beats() {
            let (a, b) = (sunburst(451), sunburst(876));
            let one = choose_grid(&[&a, &b]);
            let other = choose_grid(&[&b, &a]);
            let (grid, note) = written(&one).expect("one grid, not a conflict");
            assert_eq!(note.as_deref(), Some("2 copies within 2 ms, kept #451"));
            assert_eq!(one, other, "the same whichever copy comes first");
            // The kept grid is #451's own.
            let GridChoice::Write { copies, .. } = &one else {
                unreachable!()
            };
            assert_eq!(copies.kept.as_ref().map(|c| c.track_id), Some(451));
            assert_eq!(
                copies.merged.iter().map(|c| c.track_id).collect::<Vec<_>>(),
                [876]
            );
            assert_eq!(copies.kept.as_ref().map(|c| c.grid), Some(grid));
        }

        /// A grid whose tempo the beats decided far (over 0.1 BPM) from the stated one says so on
        /// its row; one near it does not (the measured worst is 0.076).
        #[test]
        fn a_tempo_far_from_the_stated_one_is_noted() {
            let note = |nano, centi| {
                let copy = stick_copy(7, shifted_stick_beats(500_000_000, nano, 200, 0, centi));
                written(&choose_grid(&[&copy])).expect("one grid").1
            };
            assert_eq!(
                note(125_000_000_000, 12_000).as_deref(),
                Some("tempo 125.000 from the beats, stated 120.00")
            );
            assert_eq!(
                note(120_050_000_000, 12_000),
                None,
                "0.05 BPM is not worth a note"
            );
        }

        /// With the very same beats, the lowest track id is kept (and nothing is merged).
        #[test]
        fn copies_with_the_same_beats_keep_the_lowest_track_id_and_say_nothing() {
            let (a, b) = (
                sunburst(876),
                RekordboxTrack {
                    track_id: 10,
                    ..sunburst(876)
                },
            );
            let GridChoice::Write { copies, .. } = choose_grid(&[&b, &a]) else {
                panic!("one grid expected");
            };
            assert_eq!(copies.kept.as_ref().map(|c| c.track_id), Some(10));
            assert_eq!(copies.note(), None);
        }

        /// When the library holds the grid of the copy that has fewer beats, that copy is the
        /// survivor: what is stored is not written over.
        #[test]
        fn the_copy_the_library_already_holds_is_the_survivor() {
            let (a, b) = (sunburst(451), sunburst(876));
            let choice = choose_grid(&[&a, &b]);
            let GridChoice::Write { copies, .. } = &choice else {
                panic!("one grid expected");
            };
            let stored = copies.merged[0].grid;
            let precision = crate::precision::Precision::STICK;
            let preferred = choice
                .preferring(Some(&stored), None, precision)
                .expect("the other copy is the stored one");
            let (grid, note) = written(&preferred).unwrap();
            assert_eq!(grid, stored);
            assert_eq!(note.as_deref(), Some("2 copies within 2 ms, kept #876"));
            // Nothing to prefer when the stored grid is the kept copy's.
            let kept = copies.kept.as_ref().unwrap().grid;
            assert_eq!(choice.preferring(Some(&kept), None, precision), None);
        }

        /// The copy that matches rekordbox's stored grid (`base`) wins over the one that matches
        /// the shown grid, whichever order the copies came in.
        #[test]
        fn the_stored_rekordbox_grid_is_preferred_to_the_shown_one_whatever_the_order() {
            let (a, b, c) = (
                stick_of((0..300u32).map(|n| (n * 120_000 + 132) / 264), 13_200, 30),
                stick_of(
                    (0..300u32).map(|n| (n * 120_000 + 132) / 264 + 1),
                    13_200,
                    20,
                ),
                stick_of(
                    (0..300u32).map(|n| (n * 120_000 + 132) / 264 + 2),
                    13_200,
                    10,
                ),
            );
            let precision = crate::precision::Precision::STICK;
            fn grids<'a>(copies: &[&'a RekordboxTrack]) -> (GridChoice<'a>, Vec<CopyChoice>) {
                let choice = choose_grid(copies);
                let GridChoice::Write { copies, .. } = &choice else {
                    panic!("one grid expected: {choice:?}");
                };
                let mut all: Vec<_> = copies.kept.iter().chain(&copies.merged).cloned().collect();
                all.sort_by_key(|c| c.track_id);
                (choice.clone(), all)
            }
            let (first, all) = grids(&[&a, &b, &c]);
            let (second, _) = grids(&[&c, &a, &b]);
            let by_id = |id| all.iter().find(|c| c.track_id == id).unwrap().grid;
            // base matches #30, shown matches #10: #30's grid is the survivor.
            let (base, shown) = (by_id(30), by_id(10));
            for choice in [&first, &second] {
                let preferred = choice
                    .preferring(Some(&base), Some(&shown), precision)
                    .unwrap_or_else(|| choice.clone());
                assert_eq!(written(&preferred).unwrap().0, base);
            }
        }

        fn is_one_grid(
            a: Vec<rekordbox_xml::xml::StickBeat>,
            b: Vec<rekordbox_xml::xml::StickBeat>,
        ) -> bool {
            let (one, two) = (stick_copy(1, a), stick_copy(2, b));
            match choose_grid(&[&one, &two]) {
                GridChoice::Write { .. } => true,
                GridChoice::Conflict(_) => false,
                other => panic!("a grid or a conflict expected: {other:?}"),
            }
        }

        proptest! {
            /// Two copies of a track one ms apart over the whole grid (Ängarna) are one grid;
            /// 20 ms apart, or at half or double the tempo, are two.
            #[test]
            fn a_whole_grid_shifted_a_ms_is_the_same_grid_and_a_big_shift_is_not(
                first_ns in 0i64..3_000_000_000,
                centi in 9_000u32..=17_500,
                drift in -4_999_999i64..=4_999_999,
                count in 40i64..=600,
            ) {
                let nano = u64::from(centi) * 10_000_000;
                let nano = u64::try_from(i64::try_from(nano).unwrap() + drift).unwrap();
                let beats = |shift| shifted_stick_beats(first_ns, nano, count, shift, centi);
                prop_assert!(is_one_grid(beats(0), beats(0)));
                prop_assert!(is_one_grid(beats(0), beats(1)), "1 ms");
                prop_assert!(is_one_grid(beats(1), beats(0)), "1 ms, the other way");
                prop_assert!(is_one_grid(beats(0), beats(2)), "2 ms");
                prop_assert!(!is_one_grid(beats(0), beats(4)), "4 ms");
                prop_assert!(!is_one_grid(beats(0), beats(20)), "20 ms");
                // Half the tempo has every second beat of the other, and not the beats between.
                let half = shifted_stick_beats(first_ns, nano / 2, count, 0, centi / 2);
                prop_assert!(!is_one_grid(beats(0), half), "half the tempo");
                let double = shifted_stick_beats(first_ns, nano * 2, count, 0, centi * 2);
                prop_assert!(!is_one_grid(beats(0), double), "double the tempo");
            }
        }
    }

    /// A stick's deviation names the beat by its number in rekordbox's list (beats with no
    /// tempo count), and an off-grid beat is the only cause with an offset.
    #[test]
    fn a_stick_deviation_names_the_pqtz_beat_and_only_an_off_grid_one_has_an_offset() {
        let mut beats = stick_beats(81_216_600_000, 40);
        // A beat with no tempo at PQTZ index 3 leaves a gap that the grid and the bar check span.
        beats[3].tempo_centi = 0;
        let gap = stick_copy(1, beats.clone());
        assert!(matches!(choose_grid(&[&gap]), GridChoice::Write { .. }));

        beats[9].time_ms += 7;
        let off = stick_copy(2, beats.clone());
        let results = [(&off, definitive("sha256:one"))];
        let reason = problems(&results, bare)[0].reason();
        // (A lone outlier is as far from the best grid as the rest: which beat is named is a
        // tie, so only the cause and the offset are asserted.)
        assert!(reason.contains("40 beats, beat "), "{reason}");
        assert!(
            reason.contains("is not on one constant beat grid (worst offset"),
            "{reason}"
        );

        beats[9].time_ms -= 7;
        beats[20].tempo_centi = 9_000;
        let tempo = stick_copy(3, beats.clone());
        let results = [(&tempo, definitive("sha256:one"))];
        let reason = problems(&results, bare)[0].reason();
        assert!(reason.contains("beat 21 changes the Bpm; grid"), "{reason}");

        beats[20].tempo_centi = 8_122;
        beats[25].bar_position = 1;
        let bar = stick_copy(4, beats.clone());
        let results = [(&bar, definitive("sha256:one"))];
        let reason = problems(&results, bare)[0].reason();
        assert!(
            reason.contains("beat 26 has a Battito that breaks"),
            "{reason}"
        );
        assert!(!reason.contains("0.0 ms"), "{reason}");

        // A tempo the library cannot hold is a Bpm cause, not an off-grid one.
        for beat in &mut beats {
            beat.tempo_centi = 1_000;
        }
        let low = stick_copy(5, beats);
        let results = [(&low, definitive("sha256:one"))];
        let reason = problems(&results, bare)[0].reason();
        assert!(reason.contains("changes the Bpm"), "{reason}");
    }

    #[test]
    fn a_variable_copy_blocks_the_grid_of_the_other_copies() {
        let variable = with_two_anchors(rb(1, "a", "a"), 0.1);
        let real = with_tempo(rb(2, "a", "a"), 0.018, 1);
        let choice = choose_grid(&[&real, &variable]);
        assert!(
            matches!(choice, GridChoice::Variable(ref v) if v.len() == 1),
            "{choice:?}"
        );
    }

    #[test]
    fn no_problems_is_just_the_header() {
        assert_eq!(
            render_tsv(&report(vec![])),
            format!("{}\n", COLUMNS.join("\t"))
        );
    }

    // ── completeness ────────────────────────────────────────────────────────────

    /// The report exists so that nothing rekordbox has silently fails to reach MDMA:
    /// every collection track is in exactly one class and every playlist entry is
    /// written or dropped for a counted cause.
    #[test]
    fn every_track_and_every_playlist_entry_is_accounted_for() {
        let mut tracks: Vec<RekordboxTrack> = (1..=8).map(|i| rb(i, "a", "t")).collect();
        // Grids are annotations on top of the classes below. Both shared tracks have
        // the same grid: no conflict.
        for i in [2, 3] {
            tracks[i] = with_tempo(tracks[i].clone(), 0.018, 1);
        }
        let results = [
            (&tracks[0], definitive("sha256:one")), // matched
            (
                &tracks[1],
                MatchResult::Weak {
                    hash: hash("sha256:two"),
                    library_secs: 100,
                },
            ), // weak
            (&tracks[2], definitive("sha256:shared")), // shared ...
            (&tracks[3], definitive("sha256:shared")), // ... with this one
            (
                &tracks[4],
                MatchResult::Ambiguous(
                    vec![hash("x"), hash("y")],
                    AmbiguityReason::WithinTolerance,
                ),
            ),
            (&tracks[5], unmatched()),
            (
                &tracks[6],
                MatchResult::NoMatch(NoMatchReason::NoArtistOrTitle),
            ),
            (&tracks[7], definitive("sha256:eight")), // matched
        ];

        let summary = summarize(&results);
        assert_eq!(
            summary,
            Summary {
                matched: 2,
                weak: 1,
                shared: 2,
                ambiguous: 1,
                unmatched: 2,
                shared_groups: 1,
                grid_conflicts: 0,
                variable_tempos: 0
            }
        );
        assert_eq!(
            summary.total(),
            tracks.len(),
            "annotations are not classes: the partition still adds up"
        );
        assert_eq!(
            matched(&results).len(),
            5,
            "matched + weak + shared are written"
        );

        // Entry 404 has no <TRACK> in the collection.
        let playlists = [
            playlist("a", &[1, 2, 3, 4, 5, 6, 7, 8]),
            playlist("b", &[5, 5, 404, 1]),
            playlist("c", &[]),
        ];
        let all = Entries::new(&results, &[], &[]);
        let mut entries = 0;
        let mut accounted = 0;
        for p in &playlists {
            let classified = all.playlist(p);
            let (tracks, missing) = counts(&classified);
            assert_eq!(tracks + missing, p.track_ids.len(), "{}", p.name);
            entries += p.track_ids.len();
            accounted += tracks + missing;
        }
        assert_eq!(accounted, entries);
        let b = all.playlist(&playlists[1]);
        assert!(b.contains(&missing("rekordbox track 404", MissingReason::Absent)));
    }
}

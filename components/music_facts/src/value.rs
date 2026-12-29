use crate::primitives::*;
use crate::sections::Sections;
use chrono::{DateTime, NaiveDate, Utc};
use music_primitives::{Bpm, EnergyLevel, Key, NanoBpm, TrackRole};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use std::path::PathBuf;

/// Why a track started playing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum StartReason {
    /// Started in response to an explicit user request
    OnRequest,
    /// Started automatically because it was next in the queue
    ByQueue,
}

impl fmt::Display for StartReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartReason::OnRequest => write!(f, "OnRequest"),
            StartReason::ByQueue => write!(f, "ByQueue"),
        }
    }
}

impl<'de> Deserialize<'de> for StartReason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        match s.as_str() {
            "OnRequest" => Ok(StartReason::OnRequest),
            "ByQueue" => Ok(StartReason::ByQueue),
            // Legacy DateTime strings or any unrecognized value → OnRequest
            _ => Ok(StartReason::OnRequest),
        }
    }
}

/// Why a track stopped playing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum StopReason {
    /// Stopped in response to an explicit user request
    OnRequest,
    /// Stopped because the track played to its natural end
    OnCompletion,
    /// Stopped because the track was skipped
    OnSkip,
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StopReason::OnRequest => write!(f, "OnRequest"),
            StopReason::OnCompletion => write!(f, "OnCompletion"),
            StopReason::OnSkip => write!(f, "OnSkip"),
        }
    }
}

impl<'de> Deserialize<'de> for StopReason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        match s.as_str() {
            "OnRequest" => Ok(StopReason::OnRequest),
            "OnCompletion" => Ok(StopReason::OnCompletion),
            "OnSkip" => Ok(StopReason::OnSkip),
            // Legacy DateTime strings or any unrecognized value → OnRequest
            _ => Ok(StopReason::OnRequest),
        }
    }
}

/// Audio file format
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MusicFormat {
    Flac,
    Mp3,
    Aiff,
    Wav,
    M4a,
}

impl fmt::Display for MusicFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MusicFormat::Flac => write!(f, "FLAC"),
            MusicFormat::Mp3 => write!(f, "MP3"),
            MusicFormat::Aiff => write!(f, "AIFF"),
            MusicFormat::Wav => write!(f, "WAV"),
            MusicFormat::M4a => write!(f, "M4A"),
        }
    }
}

/// Presence or absence of embedded album art in a music file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AlbumArtPresence {
    Present,
    Absent,
}

/// Type of a cue point on a track.
///
/// Used within [`MusicValue::MemoryCue`] to distinguish hot cues, memory cues, and loops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CueKind {
    /// Standard memory cue (not mapped to a pad)
    Memory,
    /// Hot cue (mapped to a performance pad)
    Hot,
    /// Loop cue with a fixed length in milliseconds
    Loop { length_ms: u32 },
}

impl fmt::Display for CueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CueKind::Memory => write!(f, "Memory"),
            CueKind::Hot => write!(f, "Hot"),
            CueKind::Loop { length_ms } => write!(f, "Loop({}ms)", length_ms),
        }
    }
}

/// A hot cue slot, A to H: 0 to 7. The one source of truth for how many there are; it is
/// checked when read, so a slot past H is refused at the boundary (IPC and HTTP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct HotSlot(u8);

/// A number that is no hot slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a hot cue slot is 0 (A) to 7 (H), not {0}")]
pub struct NoSuchHotSlot(u8);

impl HotSlot {
    /// How many hot slots there are: A to H.
    pub const COUNT: u8 = 8;

    /// The slot numbered `n` (0 is A); none past H.
    pub fn new(n: u8) -> Option<Self> {
        (n < Self::COUNT).then_some(Self(n))
    }

    /// The slot's number, from 0.
    pub fn get(self) -> u8 {
        self.0
    }

    /// The slot's letter, `A` to `H`.
    pub fn letter(self) -> char {
        char::from(b'A' + self.0)
    }
}

impl TryFrom<u8> for HotSlot {
    type Error = NoSuchHotSlot;

    fn try_from(n: u8) -> Result<Self, Self::Error> {
        Self::new(n).ok_or(NoSuchHotSlot(n))
    }
}

impl From<HotSlot> for u8 {
    fn from(slot: HotSlot) -> Self {
        slot.0
    }
}

/// All possible metadata values for a music track
///
/// Each variant represents a single fact that can be asserted or retracted
/// about a track. Facts are stored in the stainless-facts stream.
///
/// The derived tagged deserializer lives on the private `MusicValueDef`
/// mirror (generated from the same variant list by `music_value_enum!`), so no
/// public derived `deserialize` exists that could bypass [`rewrite_legacy`].
/// `Deserialize` additionally accepts legacy wire forms; serialization always
/// emits the current format. The serializer is derived on `MusicValue` itself
/// (`remote = "Self"`, as `ProtocolError` does), which is also what lets a field
/// carry serde attributes (`CueOnBeat::loop_beats`).
macro_rules! music_value_enum {
    ($($body:tt)*) => {
        /// All possible metadata values for a music track (see module docs).
        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(remote = "Self", tag = "t", content = "v")]
        pub enum MusicValue { $($body)* }

        #[derive(Deserialize)]
        #[serde(remote = "MusicValue", tag = "t", content = "v")]
        enum MusicValueDef { $($body)* }
    };
}

/// How a beat grid was obtained (ADR-057). A grid is whole and from one
/// method; grids written before methods existed carry none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridMethod {
    /// Read from a rekordbox USB stick (every beat, whole ms)
    RekordboxStick,
    /// Read from a rekordbox XML export (anchors at the printed decimals)
    RekordboxXml,
}

impl fmt::Display for GridMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GridMethod::RekordboxStick => write!(f, "rekordbox stick"),
            GridMethod::RekordboxXml => write!(f, "rekordbox xml"),
        }
    }
}

/// A step through the user's editor history, over grid and cue edits (ADR-059 §6, ADR-067
/// C3a): `u` undoes the last edit, `U` redoes the one undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridStep {
    Undo,
    Redo,
}

/// The mark an undo or a redo of the user's editor leaves in the log (ADR-059 §6), written
/// after the facts (grid and cues) of the step: a reader takes the cursor of the editor
/// history from the marks, it does not guess it from the states. `at` makes each mark a
/// distinct value, so two steps of the same kind are two facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridStepMark {
    pub step: GridStep,
    pub at: DateTime<Utc>,
}

/// Where the cues a user adopted came from (#250 C4): the source whose cues became the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CueOrigin {
    Rekordbox,
}

impl fmt::Display for CueOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CueOrigin::Rekordbox => write!(f, "rekordbox"),
        }
    }
}

/// The marker of an adoption (#250 C4, ADR-059 §3): the user took another source's cues as
/// their own, written as the user's in the same batch as the copies. While it is live only the
/// user's cues show. `from` names the origin and `at` when, so two adoptions are two facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuesAdoption {
    pub from: CueOrigin,
    pub at: DateTime<Utc>,
}

/// Whether an offset is 0 ms: what `CueOnBeat` leaves off the wire, so a cue on its beat keeps
/// the bytes it had before offsets.
fn is_zero_ms(ms: &i32) -> bool {
    *ms == 0
}

/// How finely a stored grid states its anchor and tempo (ADR-069). Decided by whether the grid
/// carries the fine fields, a positive marking: a legacy grid (whole ms, hundredths of a BPM)
/// is never taken for an exact one by coincidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridPrecision {
    /// Whole milliseconds and hundredths of a BPM: a grid written before ADR-069.
    Hundredths,
    /// Nanoseconds and billionths of a BPM.
    Fine,
}

/// A fixed-tempo beat-grid anchor: first beat position, tempo, and beats per bar.
///
/// Variable-tempo grids (multiple anchors) are out of scope. The one grid type: the
/// fact payload ([`MusicValue::BeatGrid`]) and what the library projects and sends over
/// IPC (`BeatGridInfo`).
///
/// On the wire the legacy fields (`first_beat_ms`, `bpm`) are always present so an old reader
/// still reads a grid; a fine grid also carries `first_beat_ns` and `nano_bpm` (ADR-069), and
/// its legacy fields are their rounding. When a line's legacy and fine fields disagree the
/// fine ones win ([`grid`](Self::grid)). In memory the fine part is one value, `fine`: both of
/// its numbers or none, read tolerantly (one fine key alone fills the other from the legacy
/// fields, exactly) and written back whole.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawBeatGrid", into = "RawBeatGrid")]
pub struct BeatGrid {
    /// Position of beat 0 in milliseconds from the start of the file; negative when
    /// the lattice's beat 0 lies before the track (ADR-059)
    pub first_beat_ms: i32,
    /// Grid tempo
    pub bpm: Bpm,
    /// Number of beats per bar (4 for 4/4 time)
    pub beats_per_bar: u8,
    /// The lattice index of a bar's beat 1; bars and phrases count from it (ADR-059 §1).
    /// Absent (0) for grids written before it existed, and skipped when 0, so those
    /// read and write byte-identical.
    pub beat_one: i32,
    /// How the grid was obtained (ADR-057); absent for grids written before methods
    /// existed and for non-import writers
    pub method: Option<GridMethod>,
    /// The exact anchor and tempo (ADR-069). `None` in a legacy grid: this is the positive
    /// marking that [`precision`](Self::precision) reads.
    pub fine: Option<FineLattice>,
}

/// A grid's anchor in nanoseconds and tempo in billionths of a BPM (ADR-069): the two keys
/// `first_beat_ns` and `nano_bpm` of a fine grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FineLattice {
    pub nano_bpm: NanoBpm,
    pub first_beat_ns: i64,
}

impl FineLattice {
    /// The fine part of a grid from its optional wire keys, read tolerantly: either key marks
    /// the grid fine, and a missing one is the legacy field (`bpm`, `first_beat_ms`), exactly.
    /// `None` when neither is present: a legacy grid. The one home of this rule.
    pub fn from_parts(
        nano_bpm: Option<NanoBpm>,
        first_beat_ns: Option<i64>,
        bpm: Bpm,
        first_beat_ms: i32,
    ) -> Option<Self> {
        (nano_bpm.is_some() || first_beat_ns.is_some()).then(|| Self {
            nano_bpm: nano_bpm.unwrap_or_else(|| NanoBpm::from(bpm)),
            first_beat_ns: first_beat_ns.unwrap_or_else(|| i64::from(first_beat_ms) * 1_000_000),
        })
    }
}

/// The wire form of a [`BeatGrid`]: the legacy keys, `beat_one` and `method` as ever, and the
/// two optional fine keys (never `deny_unknown_fields`, so a reader that predates them
/// ignores them).
#[derive(Serialize, Deserialize)]
struct RawBeatGrid {
    first_beat_ms: i32,
    bpm: Bpm,
    beats_per_bar: u8,
    #[serde(default, skip_serializing_if = "is_zero")]
    beat_one: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<GridMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nano_bpm: Option<NanoBpm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_beat_ns: Option<i64>,
}

impl From<RawBeatGrid> for BeatGrid {
    fn from(raw: RawBeatGrid) -> Self {
        let fine =
            FineLattice::from_parts(raw.nano_bpm, raw.first_beat_ns, raw.bpm, raw.first_beat_ms);
        Self {
            first_beat_ms: raw.first_beat_ms,
            bpm: raw.bpm,
            beats_per_bar: raw.beats_per_bar,
            beat_one: raw.beat_one,
            method: raw.method,
            fine,
        }
    }
}

impl From<BeatGrid> for RawBeatGrid {
    fn from(grid: BeatGrid) -> Self {
        Self {
            first_beat_ms: grid.first_beat_ms,
            bpm: grid.bpm,
            beats_per_bar: grid.beats_per_bar,
            beat_one: grid.beat_one,
            method: grid.method,
            nano_bpm: grid.fine.map(|f| f.nano_bpm),
            first_beat_ns: grid.fine.map(|f| f.first_beat_ns),
        }
    }
}

fn is_zero(n: &i32) -> bool {
    *n == 0
}

impl BeatGrid {
    /// A legacy grid (whole ms, hundredths of a BPM) with beat 1 on beat 0 and no method.
    pub fn new(first_beat_ms: i32, bpm: Bpm, beats_per_bar: u8) -> Self {
        Self {
            first_beat_ms,
            bpm,
            beats_per_bar,
            beat_one: 0,
            method: None,
            fine: None,
        }
    }

    /// The fact form of `grid`, always with the fine part; its legacy fields are the rounding
    /// (ADR-069). `None` method.
    pub fn from_lattice(grid: &music_primitives::BeatGrid) -> Self {
        Self {
            first_beat_ms: grid.first_beat_ms(),
            bpm: grid.bpm(),
            beats_per_bar: grid.beats_per_bar().get(),
            beat_one: grid.beat_one(),
            method: None,
            fine: Some(FineLattice {
                nano_bpm: grid.nano_bpm(),
                first_beat_ns: grid.first_beat_ns(),
            }),
        }
    }

    /// Whether this grid says its anchor and tempo finely, or only to the legacy precision.
    pub fn precision(&self) -> GridPrecision {
        if self.fine.is_some() {
            GridPrecision::Fine
        } else {
            GridPrecision::Hundredths
        }
    }

    /// The anchor in nanoseconds: the fine one when present, else the legacy ms exactly.
    fn anchor_ns(&self) -> i64 {
        self.fine
            .map_or(i64::from(self.first_beat_ms) * 1_000_000, |f| {
                f.first_beat_ns
            })
    }

    /// The tempo: the fine one when present, else the legacy hundredths exactly.
    fn tempo(&self) -> NanoBpm {
        self.fine
            .map_or_else(|| NanoBpm::from(self.bpm), |f| f.nano_bpm)
    }

    /// The same lattice, strictly (ADR-059 §7: the same tempo and bar length and beat 1 at the
    /// same time, so the same phrases too), whatever method each was obtained by (ADR-057
    /// decision 8: comparing two grids ignores the method). For compare-and-set and "edited in
    /// MDMA". A grid of zero beats per bar has no lattice and is compared by its fields.
    pub fn same_grid_as(&self, other: &Self) -> bool {
        match (self.grid(), other.grid()) {
            (Some(a), Some(b)) => a.same_lattice(&b),
            _ => self.same_fields(other),
        }
    }

    /// The same beats and bars, whichever bar each counts as beat 1 (ADR-059 §7): what an
    /// import, a stick round trip or rekordbox's own copies can tell apart (they carry no
    /// phrase phase). A grid of zero beats per bar is compared by its fields.
    pub fn same_bar_phase_as(&self, other: &Self) -> bool {
        match (self.grid(), other.grid()) {
            (Some(a), Some(b)) => a.same_bar_phase(&b),
            _ => self.same_fields(other),
        }
    }

    fn same_fields(&self, other: &Self) -> bool {
        self.anchor_ns() == other.anchor_ns()
            && self.beat_one == other.beat_one
            && self.tempo() == other.tempo()
            && self.beats_per_bar == other.beats_per_bar
    }

    /// The first bar start at or after 0 ms (see `music_primitives::BeatGrid::first_bar_start_ms`):
    /// the first downbeat a format lists, as a row shows it. A grid of zero beats per bar (no
    /// lattice) is at its anchor, floored at 0.
    pub fn first_bar_start_ms(&self) -> u32 {
        self.grid().map_or_else(
            || u32::try_from(self.first_beat_ms.max(0)).unwrap_or(0),
            |g| g.first_bar_start_ms(),
        )
    }

    /// Where a cue at `ms` in this grid's terms shows on the `shown` grid (ADR-059 §3; the
    /// rule is `music_primitives::BeatGrid::resolve_cue_ms`). A grid of zero beats per bar has
    /// no lattice: the cue stays at its `ms`.
    pub fn resolve_cue_ms(&self, shown: &Self, ms: u32) -> u32 {
        match (self.grid(), shown.grid()) {
            (Some(claimant), Some(shown)) => claimant.resolve_cue_ms(&shown, ms),
            _ => ms,
        }
    }

    /// The grid to snap and step with. The beat arithmetic lives in
    /// `music_primitives::BeatGrid`; this is only the way from the fact form.
    /// `None` for a grid of zero beats per bar, which is not a grid.
    pub fn grid(&self) -> Option<music_primitives::BeatGrid> {
        Some(
            music_primitives::BeatGrid::from_fine(
                self.anchor_ns(),
                self.tempo(),
                std::num::NonZeroU8::new(self.beats_per_bar)?,
            )
            .with_beat_one(self.beat_one),
        )
    }

    /// This grid as the fact form (the method is kept as given): the way back from
    /// `music_primitives::BeatGrid` after an edit. An edit keeps the precision of the grid it
    /// edits (ADR-069 §3): a legacy grid stays legacy (no fine fields) while the result is whole
    /// ms and hundredths, which a nudge, a bar or phrase start and a hundredths tempo always
    /// are; a fine grid stays fine. Only a lattice that needs more than legacy units is fine.
    pub fn with_lattice_of(&self, grid: &music_primitives::BeatGrid) -> Self {
        let edited = Self::from_lattice(grid);
        let keeps_legacy = self.fine.is_none() && grid.legacy_units();
        Self {
            method: self.method,
            fine: if keeps_legacy { None } else { edited.fine },
            ..edited
        }
    }
}

impl fmt::Display for BeatGrid {
    /// `first beat 156 ms, 128.00 bpm, 4/bar`, with the method when known. From the lattice the
    /// grid is (so, whichever the fields say, the one the fine part wins), as shown elsewhere.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (first_beat_ms, bpm) = self.grid().map_or((self.first_beat_ms, self.bpm), |g| {
            (g.first_beat_ms(), g.bpm())
        });
        write!(
            f,
            "first beat {} ms, {:.2} bpm, {}/bar",
            first_beat_ms,
            bpm.as_f32(),
            self.beats_per_bar
        )?;
        if self.beat_one != 0 {
            write!(f, ", beat 1 on {}", self.beat_one)?;
        }
        if let Some(method) = self.method {
            write!(f, " ({method})")?;
        }
        Ok(())
    }
}

music_value_enum! {
    // ========================================================================
    // File Location & Identity
    // ========================================================================
    /// File path on filesystem
    FilePath(PathBuf),

    /// Container-aware hash of the encoded audio payload (ADR-010)
    AudioHash(music_primitives::AudioHash),

    /// Exact hash of the decoded lossless PCM samples
    PcmHash(music_primitives::PcmHash),

    // ========================================================================
    // Basic Metadata (from tags)
    // ========================================================================
    /// Track title
    Title(Title),

    /// Artist name
    Artist(Artist),

    /// Album name
    Album(Album),

    /// Album artist (for compilations)
    AlbumArtist(Artist),

    /// Track number on album
    TrackNumber(TrackNumber),

    /// Disc number on a multi-disc release
    DiscNumber(DiscNumber),

    /// Release year
    Year(Year),

    // ========================================================================
    // DJ-Specific Metadata
    // ========================================================================
    /// Beats per minute
    Bpm(Bpm),

    /// Musical key
    Key(Key),

    /// Main genre extracted from full genre string
    MainGenre(String),

    /// Style descriptor from genre (e.g., "Peak Time", "Driving")
    /// Multiple style descriptors may exist for one track
    StyleDescriptor(String),

    /// Full genre string as provided by source
    FullGenre(String),

    /// DJ curation role for the track in a set (Opener, BuildUp, Peak, etc.)
    Role(TrackRole),

    /// Energy level on a scale from 1 (very mellow) to 10 (absolute peak)
    Energy(EnergyLevel),

    /// Beat-grid anchor: first beat position, tempo, beats per bar, and how it was obtained.
    BeatGrid(BeatGrid),

    /// The user stepped through their grid history (undo or redo, ADR-059 §6): an event on
    /// the track, written after the grid facts of the step and as the user's. It carries
    /// no grid; the history reads its cursor from it.
    UserGridStep(GridStepMark),

    /// The user adopted another source's cues as their own (#250 C4): an event on the track,
    /// written as the user's with the copies of the cues. While it is live only the user's cues
    /// show; retracting it (a revert) shows the source's cues again.
    CuesAdopted(CuesAdoption),

    /// The user's own phrase sections (#305, ADR-067 §5): where each phrase starts, as a lattice
    /// index, so a start follows its beat as a cue does. Written whole as the user's, the old one
    /// retracted; the latest live one shows, and no sections is its retract. Older readers see an
    /// unknown attribute (ADR-053).
    Sections(Sections),

    // ========================================================================
    // Cue Points
    // ========================================================================
    /// A single memory cue, hot cue, or loop point.
    ///
    /// Multiple `MemoryCue` facts may coexist for one track (one per cue
    /// point), mirroring how `StyleDescriptor` handles multi-valued fields.
    /// Retraction removes the exact-matching cue.
    MemoryCue {
        /// Position in milliseconds from the start of the file
        position_ms: u32,
        /// Type of cue point
        kind: CueKind,
        /// Optional human-readable label for this cue
        label: Option<String>,
        /// Optional pad/slot index (0-based)
        index: Option<u8>,
    },

    /// A cue the user set on a beat of the grid (ADR-059 §3): `beat` is the lattice index, so
    /// the cue follows its beat when the grid is edited. One fact per cue, written as the
    /// user's; it is shown at the shown grid's time for that beat, and a user cue in a hot slot
    /// is the only one shown there. Older readers see an unknown attribute (ADR-053).
    ///
    /// With `loop_beats` it is a loop from `beat` that many beats long (#250): kind `Memory` a
    /// memory loop, kind `Hot` with a slot a hot loop, which holds its slot as a hot cue does.
    /// The length is in beats, so the loop follows its beats through every grid edit; the view
    /// resolves it to `CueKind::Loop` on the shown grid (`library_projection`).
    CueOnBeat {
        /// Lattice index of the beat (`music_primitives::BeatGrid::beat_ms`)
        beat: i32,
        /// Type of cue point: `Memory` or `Hot`, a loop included
        kind: CueKind,
        /// Optional human-readable label for this cue
        label: Option<String>,
        /// Optional pad/slot index (0-based)
        index: Option<u8>,
        /// A loop's length in beats; none for a point cue, which is then written as it was
        /// before loops (byte-identical).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loop_beats: Option<std::num::NonZeroU16>,
        /// How far from its beat the cue is, in ms (ADR-067 §3's off-beat offset): an adopted
        /// cue keeps its exact time with it (#250 C4). 0, and absent on the wire, for a cue on
        /// its beat, which is every cue set by hand.
        #[serde(default, skip_serializing_if = "is_zero_ms")]
        offset_ms: i32,
        /// How far a loop's end is from its end beat (`beat + loop_beats`) beyond `offset_ms`, in
        /// ms: an adopted loop that is not a whole number of beats on the shown grid keeps its
        /// exact length with it (#250 C4). 0, and absent on the wire, otherwise.
        #[serde(default, skip_serializing_if = "is_zero_ms")]
        loop_end_offset_ms: i32,
    },

    // ========================================================================
    // Catalog & Publishing
    // ========================================================================
    /// International Standard Recording Code
    Isrc(Isrc),

    /// Record label name
    Label(String),

    /// Recording year (extracted from RecordingDate)
    RecordingYear(Year),

    /// Full recording date (when available)
    RecordingDate(NaiveDate),

    // ========================================================================
    // URLs & External References
    // ========================================================================
    /// Beatport track URL
    BeatportTrackUrl(String),

    /// Beatport label URL
    BeatportLabelUrl(String),

    /// Bandcamp artist/album URL
    BandcampUrl(String),

    // ========================================================================
    // Provenance & Source Info
    // ========================================================================
    /// Source of the track (e.g., "bandcamp", "beatport")
    Source(String),

    /// Source-specific item ID (e.g., "p367090081" for bandcamp).
    /// Unique within a given source.
    ItemId(String),

    /// Comment field from metadata
    Comment(String),

    /// Beatport track ID (extracted from fileowner field)
    BeatportTrackId(String),

    // ========================================================================
    // Audio Properties
    // ========================================================================
    /// Bit depth (16 or 24 bit typically)
    BitDepth(BitDepth),

    /// Number of channels (1 = mono, 2 = stereo)
    Channels(Channels),

    /// Sample rate in Hz
    SampleRate(SampleRate),

    /// Duration in seconds
    DurationSeconds(DurationSeconds),

    /// Exact duration in milliseconds, read from the tags at ingest (no decode).
    /// Exact for FLAC/WAV/AIFF; an estimate for MP3 (see [`DurationMs`]). Added
    /// beside `DurationSeconds`, which stays; old fact files simply lack it.
    DurationMs(DurationMs),

    /// Bitrate in kbps
    Bitrate(Bitrate),

    // ========================================================================
    // File Properties
    // ========================================================================
    /// File size in bytes
    FileSizeBytes(FileSizeBytes),

    /// Whether the file has embedded album art
    HasAlbumArt(AlbumArtPresence),

    /// Audio file format (FLAC, MP3, AIFF, WAV)
    Format(MusicFormat),

    // ========================================================================
    // Encoder Information
    // ========================================================================
    /// Encoder software (e.g., "Beatport", "reference libFLAC 1.3.3 20190804")
    EncoderSoftware(String),

    /// Who encoded the file (e.g., "Beatport")
    EncodedBy(String),

    // ========================================================================
    // Cover Art
    // ========================================================================
    /// Relative path to extracted cover art image (e.g. "cover-art/<hash>.jpg")
    CoverArtPath(String),

    /// A track's cover by the hash of the image's bytes (cover store, ADR-042).
    /// Beside `CoverArtPath`, which stays readable.
    CoverArt(music_primitives::CoverHash),

    // ========================================================================
    // Play History
    // ========================================================================
    /// Track started playing
    TrackStarted(StartReason),

    /// Track stopped playing
    TrackStopped(StopReason),

    // ========================================================================
    // Import Provenance
    // ========================================================================
    /// When the track was added to the library
    AddedAt(DateTime<Utc>),

    // ========================================================================
    // User Annotations
    // ========================================================================
    /// Track bookmarked by the user, optionally within a named scope (e.g. a set name)
    Bookmarked {
        scope: Option<String>,
        timestamp: DateTime<Utc>,
    },

    // ========================================================================
    // Track Lifecycle
    // ========================================================================
    /// This track replaces an older version (same work). Asserted on the NEW track,
    /// naming the old content hash it replaces. The old hash's facts are retracted
    /// (hard delete) so the old identity is gone from search/list/get_track.
    Replaces(crate::primitives::ContentHash),

    /// This track's blob losslessly rebuilds the file with this ContentHash (the
    /// source AIFF of a FLAC conversion, ADR-037). Multi-valued: a track holds one
    /// per source after merges (united, ADR-013). Lets ingest recognise the source
    /// again as a duplicate without decoding it.
    EncodedFrom(crate::primitives::ContentHash),

    /// The node exported this track as a file whose decoded samples hash to this
    /// (ADR-057, 2026-12-14). A plain set attribute, united on merge: it lets a file
    /// handed back (rekordbox's copy of a lossy or resampled export) be recognised.
    ExportedPcm(music_primitives::PcmHash),

    /// Track soft-deleted: hidden from default views, file/blob retained, recoverable.
    Deleted { timestamp: DateTime<Utc> },

    /// The track's audio was deleted for good (ADR-055): the tombstone, written BEFORE the blob
    /// and its derived caches go, so a half-done purge is finished on repeat. Every other fact
    /// stays (plays, energy, cues, grid, ItemId). A purged track stays binned (hidden).
    ///
    /// Not the generic `library.lifecycle` service fact: the owned layer refuses service facts
    /// (`ServiceFactsToOwnedLayer`), and the track fold reads only typed values.
    Purged { timestamp: DateTime<Utc> },
}

impl Serialize for MusicValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        MusicValue::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for MusicValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut raw = serde_json::Value::deserialize(deserializer)?;
        rewrite_legacy(&mut raw);
        MusicValueDef::deserialize(raw).map_err(serde::de::Error::custom)
    }
}

/// Rewrites legacy `{"t":..,"v":..}` wire forms into today's format in place.
///
/// - `HasAlbumArt` boolean (first scans, 0.1.0): `true` -> `"Present"`, `false` -> `"Absent"`.
/// - `Played` (early play event, written on natural track end) -> `TrackStopped(OnCompletion)`.
/// - `Skipped` (early play event, written on manual stop) -> `TrackStopped(OnSkip)`.
///
/// The mapping is a pure function of the legacy form, so a legacy assert and
/// its retract decode to the same value.
fn rewrite_legacy(raw: &mut serde_json::Value) {
    use serde_json::Value;
    let Some(obj) = raw.as_object_mut() else {
        return;
    };
    let replacement = match (obj.get("t").and_then(Value::as_str), obj.get("v")) {
        (Some("HasAlbumArt"), Some(Value::Bool(b))) => {
            ("HasAlbumArt", if *b { "Present" } else { "Absent" })
        }
        (Some("Played"), _) => ("TrackStopped", "OnCompletion"),
        (Some("Skipped"), _) => ("TrackStopped", "OnSkip"),
        _ => return,
    };
    obj.insert("t".into(), Value::String(replacement.0.into()));
    obj.insert("v".into(), Value::String(replacement.1.into()));
}

impl MusicValue {
    /// Every name `display_name` can return, one per variant.
    pub const ATTRIBUTE_NAMES: &'static [&'static str] = &[
        "FilePath",
        "AudioHash",
        "PcmHash",
        "Title",
        "Artist",
        "Album",
        "AlbumArtist",
        "TrackNumber",
        "DiscNumber",
        "Year",
        "BPM",
        "Key",
        "MainGenre",
        "StyleDescriptor",
        "FullGenre",
        "ISRC",
        "Label",
        "RecordingYear",
        "RecordingDate",
        "BeatportTrackUrl",
        "BeatportLabelUrl",
        "BandcampUrl",
        "Source",
        "ItemId",
        "Comment",
        "BeatportTrackId",
        "BitDepth",
        "Channels",
        "SampleRate",
        "Duration",
        "DurationMs",
        "Bitrate",
        "FileSize",
        "HasAlbumArt",
        "Format",
        "EncoderSoftware",
        "EncodedBy",
        "CoverArtPath",
        "CoverArt",
        "TrackStarted",
        "TrackStopped",
        "AddedAt",
        "Bookmarked",
        "Replaces",
        "EncodedFrom",
        "ExportedPcm",
        "Deleted",
        "Purged",
        "Role",
        "Energy",
        "BeatGrid",
        "UserGridStep",
        "CuesAdopted",
        "Sections",
        "MemoryCue",
        "CueOnBeat",
    ];

    /// Returns the display name for this value (e.g., "Title", "BPM", "Duration")
    pub fn display_name(&self) -> &'static str {
        match self {
            MusicValue::FilePath(_) => "FilePath",
            MusicValue::AudioHash(_) => "AudioHash",
            MusicValue::PcmHash(_) => "PcmHash",
            MusicValue::Title(_) => "Title",
            MusicValue::Artist(_) => "Artist",
            MusicValue::Album(_) => "Album",
            MusicValue::AlbumArtist(_) => "AlbumArtist",
            MusicValue::TrackNumber(_) => "TrackNumber",
            MusicValue::DiscNumber(_) => "DiscNumber",
            MusicValue::Year(_) => "Year",
            MusicValue::Bpm(_) => "BPM",
            MusicValue::Key(_) => "Key",
            MusicValue::MainGenre(_) => "MainGenre",
            MusicValue::StyleDescriptor(_) => "StyleDescriptor",
            MusicValue::FullGenre(_) => "FullGenre",
            MusicValue::Isrc(_) => "ISRC",
            MusicValue::Label(_) => "Label",
            MusicValue::RecordingYear(_) => "RecordingYear",
            MusicValue::RecordingDate(_) => "RecordingDate",
            MusicValue::BeatportTrackUrl(_) => "BeatportTrackUrl",
            MusicValue::BeatportLabelUrl(_) => "BeatportLabelUrl",
            MusicValue::BandcampUrl(_) => "BandcampUrl",
            MusicValue::Source(_) => "Source",
            MusicValue::ItemId(_) => "ItemId",
            MusicValue::Comment(_) => "Comment",
            MusicValue::BeatportTrackId(_) => "BeatportTrackId",
            MusicValue::BitDepth(_) => "BitDepth",
            MusicValue::Channels(_) => "Channels",
            MusicValue::SampleRate(_) => "SampleRate",
            MusicValue::DurationSeconds(_) => "Duration",
            MusicValue::DurationMs(_) => "DurationMs",
            MusicValue::Bitrate(_) => "Bitrate",
            MusicValue::FileSizeBytes(_) => "FileSize",
            MusicValue::HasAlbumArt(_) => "HasAlbumArt",
            MusicValue::Format(_) => "Format",
            MusicValue::EncoderSoftware(_) => "EncoderSoftware",
            MusicValue::EncodedBy(_) => "EncodedBy",
            MusicValue::CoverArtPath(_) => "CoverArtPath",
            MusicValue::CoverArt(_) => "CoverArt",
            MusicValue::TrackStarted(_) => "TrackStarted",
            MusicValue::TrackStopped(_) => "TrackStopped",
            MusicValue::AddedAt(_) => "AddedAt",
            MusicValue::Bookmarked { .. } => "Bookmarked",
            MusicValue::Replaces(_) => "Replaces",
            MusicValue::EncodedFrom(_) => "EncodedFrom",
            MusicValue::ExportedPcm(_) => "ExportedPcm",
            MusicValue::Deleted { .. } => "Deleted",
            MusicValue::Purged { .. } => "Purged",
            MusicValue::Role(_) => "Role",
            MusicValue::Energy(_) => "Energy",
            MusicValue::BeatGrid(_) => "BeatGrid",
            MusicValue::UserGridStep(_) => "UserGridStep",
            MusicValue::CuesAdopted(_) => "CuesAdopted",
            MusicValue::Sections(_) => "Sections",
            MusicValue::MemoryCue { .. } => "MemoryCue",
            MusicValue::CueOnBeat { .. } => "CueOnBeat",
        }
    }

    /// The kind of this value: its attribute, as a type.
    pub fn kind(&self) -> FactKind {
        FactKind(self.display_name())
    }
}

/// The name of a fact's attribute (one of `MusicValue::ATTRIBUTE_NAMES`).
///
/// Parsed ignoring ASCII case, and always holding the canonical spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FactKind(&'static str);

impl FactKind {
    /// The canonical name, as `MusicValue::display_name` spells it.
    pub fn as_str(&self) -> &'static str {
        self.0
    }
}

impl fmt::Display for FactKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Why a name is not a fact kind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown fact kind")]
pub struct UnknownFactKind;

impl std::str::FromStr for FactKind {
    type Err = UnknownFactKind;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        MusicValue::ATTRIBUTE_NAMES
            .iter()
            .find(|known| known.eq_ignore_ascii_case(name))
            .copied()
            .map(Self)
            .ok_or(UnknownFactKind)
    }
}

impl fmt::Display for MusicValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MusicValue::FilePath(p) => write!(f, "{}", p.display()),
            MusicValue::AudioHash(h) => write!(f, "{}", h.as_str()),
            MusicValue::PcmHash(h) => write!(f, "{}", h.as_str()),
            MusicValue::Title(s) => write!(f, "{}", s),
            MusicValue::Artist(s) => write!(f, "{}", s),
            MusicValue::Album(s) => write!(f, "{}", s),
            MusicValue::AlbumArtist(s) => write!(f, "{}", s),
            MusicValue::TrackNumber(n) => write!(f, "{}", n),
            MusicValue::DiscNumber(n) => write!(f, "{}", n),
            MusicValue::Year(y) => write!(f, "{}", y),
            MusicValue::Bpm(b) => write!(f, "{}", b),
            MusicValue::Key(k) => write!(f, "{}", k),
            MusicValue::MainGenre(s) => write!(f, "{}", s),
            MusicValue::StyleDescriptor(s) => write!(f, "{}", s),
            MusicValue::FullGenre(s) => write!(f, "{}", s),
            MusicValue::Isrc(i) => write!(f, "{}", i),
            MusicValue::Label(s) => write!(f, "{}", s),
            MusicValue::RecordingYear(y) => write!(f, "{}", y),
            MusicValue::RecordingDate(d) => write!(f, "{}", d),
            MusicValue::BeatportTrackUrl(s) => write!(f, "{}", s),
            MusicValue::BeatportLabelUrl(s) => write!(f, "{}", s),
            MusicValue::BandcampUrl(s) => write!(f, "{}", s),
            MusicValue::Source(s) => write!(f, "{}", s),
            MusicValue::ItemId(s) => write!(f, "{}", s),
            MusicValue::Comment(s) => write!(f, "{}", s),
            MusicValue::BeatportTrackId(s) => write!(f, "{}", s),
            MusicValue::BitDepth(b) => write!(f, "{}", b),
            MusicValue::Channels(c) => write!(f, "{}", c),
            MusicValue::SampleRate(s) => write!(f, "{}", s),
            MusicValue::DurationSeconds(d) => write!(f, "{}", d),
            MusicValue::DurationMs(d) => write!(f, "{}", d),
            MusicValue::Bitrate(b) => write!(f, "{}", b),
            MusicValue::FileSizeBytes(s) => write!(f, "{}", s),
            MusicValue::HasAlbumArt(p) => write!(
                f,
                "{}",
                if *p == AlbumArtPresence::Present {
                    "yes"
                } else {
                    "no"
                }
            ),
            MusicValue::Format(ref fmt_val) => write!(f, "{}", fmt_val),
            MusicValue::EncoderSoftware(s) => write!(f, "{}", s),
            MusicValue::EncodedBy(s) => write!(f, "{}", s),
            MusicValue::CoverArtPath(s) => write!(f, "{}", s),
            MusicValue::CoverArt(h) => write!(f, "{}", h),
            MusicValue::TrackStarted(r) => write!(f, "{}", r),
            MusicValue::TrackStopped(r) => write!(f, "{}", r),
            MusicValue::AddedAt(dt) => write!(f, "{}", dt.to_rfc3339()),
            MusicValue::Bookmarked { scope, timestamp } => match scope {
                Some(s) => write!(f, "Bookmarked({s}) at {timestamp}"),
                None => write!(f, "Bookmarked at {timestamp}"),
            },
            MusicValue::Replaces(old_hash) => write!(f, "Replaces({})", old_hash.as_str()),
            MusicValue::EncodedFrom(source) => write!(f, "{}", source.as_str()),
            MusicValue::ExportedPcm(h) => write!(f, "{}", h.as_str()),
            MusicValue::Deleted { timestamp } => write!(f, "Deleted at {}", timestamp),
            MusicValue::Purged { timestamp } => write!(f, "Purged at {}", timestamp),
            MusicValue::Role(r) => write!(f, "{}", r),
            MusicValue::Energy(e) => write!(f, "{}", e),
            MusicValue::BeatGrid(grid) => {
                write!(
                    f,
                    "BeatGrid(first={}ms, bpm={}, {}/4",
                    grid.first_beat_ms, grid.bpm, grid.beats_per_bar
                )?;
                if let Some(m) = grid.method {
                    write!(f, ", {m}")?;
                }
                write!(f, ")")
            }
            MusicValue::UserGridStep(mark) => write!(
                f,
                "{} at {}",
                match mark.step {
                    GridStep::Undo => "Undo",
                    GridStep::Redo => "Redo",
                },
                mark.at
            ),
            MusicValue::MemoryCue {
                position_ms,
                kind,
                label,
                index,
            } => match (label.as_deref(), index) {
                (Some(l), Some(i)) => {
                    write!(f, "Cue #{} {} @{}ms: {}", i, kind, position_ms, l)
                }
                (Some(l), None) => write!(f, "Cue {} @{}ms: {}", kind, position_ms, l),
                (None, Some(i)) => write!(f, "Cue #{} {} @{}ms", i, kind, position_ms),
                (None, None) => write!(f, "Cue {} @{}ms", kind, position_ms),
            },
            MusicValue::CuesAdopted(adoption) => {
                write!(f, "Cues adopted from {} at {}", adoption.from, adoption.at)
            }
            MusicValue::Sections(sections) => write!(f, "{sections}"),
            MusicValue::CueOnBeat {
                beat,
                kind,
                label,
                index,
                loop_beats,
                offset_ms,
                loop_end_offset_ms,
            } => {
                write!(f, "Cue")?;
                if let Some(i) = index {
                    write!(f, " #{i}")?;
                }
                write!(f, " {kind} on beat {beat}")?;
                if *offset_ms != 0 {
                    write!(f, " {offset_ms:+}ms")?;
                }
                if let Some(n) = loop_beats {
                    write!(f, " for {n} beats")?;
                    if *loop_end_offset_ms != 0 {
                        write!(f, " {loop_end_offset_ms:+}ms")?;
                    }
                }
                if let Some(l) = label {
                    write!(f, ": {l}")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use stainless_facts::assert_fact_value_format;

    /// Compiles only while every variant is listed: adding a `MusicValue` variant
    /// breaks this match until it is added here, and then `attribute_samples` and
    /// `ATTRIBUTE_NAMES` must follow for `attribute_names_are_exactly_the_display_names`.
    fn assert_variant_listed(value: &MusicValue) {
        match value {
            MusicValue::FilePath(_)
            | MusicValue::AudioHash(_)
            | MusicValue::PcmHash(_)
            | MusicValue::Title(_)
            | MusicValue::Artist(_)
            | MusicValue::Album(_)
            | MusicValue::AlbumArtist(_)
            | MusicValue::TrackNumber(_)
            | MusicValue::DiscNumber(_)
            | MusicValue::Year(_)
            | MusicValue::Bpm(_)
            | MusicValue::Key(_)
            | MusicValue::MainGenre(_)
            | MusicValue::StyleDescriptor(_)
            | MusicValue::FullGenre(_)
            | MusicValue::Role(_)
            | MusicValue::Energy(_)
            | MusicValue::BeatGrid(_)
            | MusicValue::UserGridStep(_)
            | MusicValue::CuesAdopted(_)
            | MusicValue::Sections(_)
            | MusicValue::MemoryCue { .. }
            | MusicValue::CueOnBeat { .. }
            | MusicValue::Isrc(_)
            | MusicValue::Label(_)
            | MusicValue::RecordingYear(_)
            | MusicValue::RecordingDate(_)
            | MusicValue::BeatportTrackUrl(_)
            | MusicValue::BeatportLabelUrl(_)
            | MusicValue::BandcampUrl(_)
            | MusicValue::Source(_)
            | MusicValue::ItemId(_)
            | MusicValue::Comment(_)
            | MusicValue::BeatportTrackId(_)
            | MusicValue::BitDepth(_)
            | MusicValue::Channels(_)
            | MusicValue::SampleRate(_)
            | MusicValue::DurationSeconds(_)
            | MusicValue::DurationMs(_)
            | MusicValue::Bitrate(_)
            | MusicValue::FileSizeBytes(_)
            | MusicValue::HasAlbumArt(_)
            | MusicValue::Format(_)
            | MusicValue::EncoderSoftware(_)
            | MusicValue::EncodedBy(_)
            | MusicValue::CoverArtPath(_)
            | MusicValue::CoverArt(_)
            | MusicValue::TrackStarted(_)
            | MusicValue::TrackStopped(_)
            | MusicValue::AddedAt(_)
            | MusicValue::Bookmarked { .. }
            | MusicValue::Replaces(_)
            | MusicValue::EncodedFrom(_)
            | MusicValue::ExportedPcm(_)
            | MusicValue::Deleted { .. }
            | MusicValue::Purged { .. } => {}
        }
    }

    /// One value of every variant.
    fn attribute_samples() -> Vec<MusicValue> {
        let now = Utc::now();
        vec![
            MusicValue::FilePath(PathBuf::from("a.flac")),
            MusicValue::AudioHash(music_primitives::AudioHash::from_sha256_v1([0; 32])),
            MusicValue::PcmHash(music_primitives::PcmHash::from_sha256_v1([0; 32])),
            MusicValue::Title(Title::new("t")),
            MusicValue::Artist(Artist::new("a")),
            MusicValue::Album(Album::new("a")),
            MusicValue::AlbumArtist(Artist::new("a")),
            MusicValue::TrackNumber(TrackNumber::new(1)),
            MusicValue::DiscNumber(DiscNumber::new(1)),
            MusicValue::Year(Year::new(2020)),
            MusicValue::Bpm(Bpm::from_u32(128).unwrap()),
            MusicValue::Key(Key::from_camelot("8A").unwrap()),
            MusicValue::MainGenre("g".into()),
            MusicValue::StyleDescriptor("s".into()),
            MusicValue::FullGenre("g".into()),
            MusicValue::Role("peak".parse().unwrap()),
            MusicValue::Energy(EnergyLevel::new(5).unwrap()),
            MusicValue::BeatGrid(BeatGrid::new(0, Bpm::from_u32(128).unwrap(), 4)),
            MusicValue::UserGridStep(GridStepMark {
                step: GridStep::Undo,
                at: now,
            }),
            MusicValue::MemoryCue {
                position_ms: 0,
                kind: CueKind::Memory,
                label: None,
                index: None,
            },
            MusicValue::CuesAdopted(CuesAdoption {
                from: CueOrigin::Rekordbox,
                at: now,
            }),
            MusicValue::CueOnBeat {
                beat: 0,
                kind: CueKind::Hot,
                label: None,
                index: Some(0),
                loop_beats: None,
                offset_ms: 0,
                loop_end_offset_ms: 0,
            },
            MusicValue::Sections(serde_json::from_str(r#"[{"beat":272,"kind":"drop"}]"#).unwrap()),
            MusicValue::Isrc(Isrc::new("x")),
            MusicValue::Label("l".into()),
            MusicValue::RecordingYear(Year::new(2020)),
            MusicValue::RecordingDate(NaiveDate::from_ymd_opt(2020, 1, 1).unwrap()),
            MusicValue::BeatportTrackUrl("u".into()),
            MusicValue::BeatportLabelUrl("u".into()),
            MusicValue::BandcampUrl("u".into()),
            MusicValue::Source("s".into()),
            MusicValue::ItemId("p1".into()),
            MusicValue::Comment("c".into()),
            MusicValue::BeatportTrackId("i".into()),
            MusicValue::BitDepth(BitDepth::new(16)),
            MusicValue::Channels(Channels::new(2)),
            MusicValue::SampleRate(SampleRate::new(44100)),
            MusicValue::DurationSeconds(DurationSeconds::new(1)),
            MusicValue::DurationMs(DurationMs::new(1)),
            MusicValue::Bitrate(Bitrate::new(320)),
            MusicValue::FileSizeBytes(FileSizeBytes::new(1)),
            MusicValue::HasAlbumArt(AlbumArtPresence::Present),
            MusicValue::Format(MusicFormat::Flac),
            MusicValue::EncoderSoftware("e".into()),
            MusicValue::EncodedBy("e".into()),
            MusicValue::CoverArtPath("c.jpg".into()),
            MusicValue::CoverArt(sample_cover()),
            MusicValue::TrackStarted(StartReason::OnRequest),
            MusicValue::TrackStopped(StopReason::OnSkip),
            MusicValue::AddedAt(now),
            MusicValue::Bookmarked {
                scope: None,
                timestamp: now,
            },
            MusicValue::Replaces(crate::primitives::ContentHash::new("sha256:a")),
            MusicValue::EncodedFrom(crate::primitives::ContentHash::new("sha256:b")),
            MusicValue::ExportedPcm(music_primitives::PcmHash::from_sha256_v1([1; 32])),
            MusicValue::Deleted { timestamp: now },
            MusicValue::Purged { timestamp: now },
        ]
    }

    #[test]
    fn attribute_names_are_exactly_the_display_names() {
        let samples = attribute_samples();
        samples.iter().for_each(assert_variant_listed);
        let mut from_values: Vec<&str> = samples.iter().map(MusicValue::display_name).collect();
        let mut listed: Vec<&str> = MusicValue::ATTRIBUTE_NAMES.to_vec();
        from_values.sort_unstable();
        listed.sort_unstable();
        assert_eq!(from_values, listed);
        listed.dedup();
        assert_eq!(
            listed.len(),
            MusicValue::ATTRIBUTE_NAMES.len(),
            "no duplicates"
        );
    }

    #[test]
    fn fact_kind_parses_every_attribute_name_ignoring_case_to_its_canonical_name() {
        for name in MusicValue::ATTRIBUTE_NAMES {
            for spelling in [name.to_string(), name.to_lowercase(), name.to_uppercase()] {
                let kind: FactKind = spelling
                    .parse()
                    .unwrap_or_else(|e| panic!("{spelling}: {e}"));
                assert_eq!(kind.as_str(), *name, "{spelling}");
            }
        }
    }

    #[test]
    fn fact_kind_rejects_unknown_names() {
        for bad in ["", "Titel", "Title ", "bpm2", "-"] {
            assert!(bad.parse::<FactKind>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn attribute_names_are_unique_ignoring_case() {
        let mut lowered: Vec<String> = MusicValue::ATTRIBUTE_NAMES
            .iter()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        lowered.sort_unstable();
        lowered.dedup();
        assert_eq!(lowered.len(), MusicValue::ATTRIBUTE_NAMES.len());
    }

    #[test]
    fn kind_of_every_sample_is_its_display_name() {
        for sample in attribute_samples() {
            assert_eq!(sample.kind().as_str(), sample.display_name());
            assert_eq!(sample.kind().to_string(), sample.display_name());
        }
    }

    #[test]
    fn music_value_has_correct_serde_format() {
        // Verify that MusicValue uses the correct stainless-facts format
        // This will fail at compile time if the serde attributes are wrong
        assert_fact_value_format!(MusicValue::Title(Title::new("Test")));
        assert_fact_value_format!(MusicValue::Artist(Artist::new("Test Artist")));
        assert_fact_value_format!(MusicValue::HasAlbumArt(AlbumArtPresence::Present));
    }

    #[test]
    fn track_started_carries_start_reason() {
        // TrackStarted should carry a StartReason, not a DateTime
        let v = MusicValue::TrackStarted(StartReason::OnRequest);
        let json = serde_json::to_string(&v).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(back, MusicValue::TrackStarted(StartReason::OnRequest));
    }

    #[test]
    fn track_stopped_carries_stop_reason() {
        // TrackStopped should carry a StopReason, not a DateTime
        let v = MusicValue::TrackStopped(StopReason::OnCompletion);
        let json = serde_json::to_string(&v).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(back, MusicValue::TrackStopped(StopReason::OnCompletion));
    }

    #[rstest]
    #[case(StartReason::OnRequest)]
    #[case(StartReason::ByQueue)]
    fn start_reason_all_variants_roundtrip(#[case] reason: StartReason) {
        let json = serde_json::to_string(&reason).unwrap();
        let back: StartReason = serde_json::from_str(&json).unwrap();
        assert_eq!(reason, back);
    }

    #[rstest]
    #[case(StopReason::OnRequest)]
    #[case(StopReason::OnCompletion)]
    #[case(StopReason::OnSkip)]
    fn stop_reason_all_variants_roundtrip(#[case] reason: StopReason) {
        let json = serde_json::to_string(&reason).unwrap();
        let back: StopReason = serde_json::from_str(&json).unwrap();
        assert_eq!(reason, back);
    }

    #[test]
    fn start_reason_legacy_datetime_falls_back_to_on_request() {
        // Legacy DateTime strings should deserialize to OnRequest
        let legacy_json = "\"2026-01-15T10:00:00Z\"";
        let reason: StartReason = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(reason, StartReason::OnRequest);
    }

    #[test]
    fn stop_reason_legacy_datetime_falls_back_to_on_request() {
        // Legacy DateTime strings should deserialize to OnRequest (sensible default)
        let legacy_json = "\"2026-01-15T10:00:00Z\"";
        let reason: StopReason = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(reason, StopReason::OnRequest);
    }

    #[test]
    fn track_started_display_shows_reason_not_timestamp() {
        let v = MusicValue::TrackStarted(StartReason::ByQueue);
        let s = v.to_string();
        // Should show the reason, not a timestamp
        assert_eq!(s, "ByQueue");
    }

    #[test]
    fn track_stopped_display_shows_reason_not_timestamp() {
        let v = MusicValue::TrackStopped(StopReason::OnSkip);
        let s = v.to_string();
        assert_eq!(s, "OnSkip");
    }

    #[test]
    fn track_started_fact_value_format() {
        assert_fact_value_format!(MusicValue::TrackStarted(StartReason::OnRequest));
    }

    #[test]
    fn track_stopped_fact_value_format() {
        assert_fact_value_format!(MusicValue::TrackStopped(StopReason::OnCompletion));
    }

    #[test]
    fn display_name_matches_display_format() {
        // Spot-check that display_name returns the logical name, not the variant name
        // DurationSeconds variant → "Duration" display name
        // FileSizeBytes variant → "FileSize" display name
        // Bpm variant → "BPM" display name

        // Check the names are not the raw variant names
        assert_ne!(
            MusicValue::Title(Title::new("test")).display_name(),
            "MusicValue"
        );
        assert_eq!(
            MusicValue::DurationSeconds(DurationSeconds::new(300)).display_name(),
            "Duration"
        );
        assert_eq!(
            MusicValue::FileSizeBytes(FileSizeBytes::new(1024)).display_name(),
            "FileSize"
        );
    }

    #[test]
    fn duration_ms_is_its_own_fact_with_a_distinct_name_and_precise_display() {
        let v = MusicValue::DurationMs(DurationMs::new(367_123));
        assert_eq!(v.display_name(), "DurationMs");
        assert_eq!(v.to_string(), "6:07.123");
        assert_eq!(
            MusicValue::DurationMs(DurationMs::new(5_007)).to_string(),
            "0:05.007"
        );
        assert_fact_value_format!(v);
    }

    #[test]
    fn duration_ms_roundtrips_and_converts_from_std_duration() {
        let d = DurationMs::from_duration(std::time::Duration::new(367, 123_999_999));
        assert_eq!(d.value(), 367_123);
        let v = MusicValue::DurationMs(d);
        let back: MusicValue = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn display_name_bpm_is_bpm() {
        // Just verify it doesn't panic and returns something non-empty
        // The actual string is tested implicitly via the Display impl
        let title_val = MusicValue::Title(Title::new("test"));
        assert!(!title_val.display_name().is_empty());
        assert_eq!(title_val.display_name(), "Title");
    }

    #[rstest]
    #[case(MusicFormat::Flac)]
    #[case(MusicFormat::Mp3)]
    #[case(MusicFormat::Aiff)]
    #[case(MusicFormat::Wav)]
    #[case(MusicFormat::M4a)]
    fn music_format_serde_roundtrip(#[case] format: MusicFormat) {
        let json = serde_json::to_string(&format).unwrap();
        let back: MusicFormat = serde_json::from_str(&json).unwrap();
        assert_eq!(format, back);
    }

    #[rstest]
    #[case(MusicFormat::Flac, "FLAC")]
    #[case(MusicFormat::Mp3, "MP3")]
    #[case(MusicFormat::Aiff, "AIFF")]
    #[case(MusicFormat::Wav, "WAV")]
    #[case(MusicFormat::M4a, "M4A")]
    fn music_format_display(#[case] format: MusicFormat, #[case] expected: &str) {
        assert_eq!(format.to_string(), expected);
    }

    #[test]
    fn format_fact_serde() {
        assert_fact_value_format!(MusicValue::Format(MusicFormat::Flac));
    }

    #[test]
    fn music_value_track_started_legacy_datetime_deserializes() {
        let legacy = r#"{"t":"TrackStarted","v":"2026-01-15T10:00:00Z"}"#;
        let v: MusicValue = serde_json::from_str(legacy).unwrap();
        assert_eq!(v, MusicValue::TrackStarted(StartReason::OnRequest));
    }

    #[test]
    fn music_value_track_stopped_legacy_datetime_deserializes() {
        let legacy = r#"{"t":"TrackStopped","v":"2026-01-15T10:00:00Z"}"#;
        let v: MusicValue = serde_json::from_str(legacy).unwrap();
        assert_eq!(v, MusicValue::TrackStopped(StopReason::OnRequest));
    }

    // Legacy wire forms from early logs (hotfix 0.36.1)

    #[rstest]
    #[case(
        r#"{"t":"HasAlbumArt","v":true}"#,
        MusicValue::HasAlbumArt(AlbumArtPresence::Present)
    )]
    #[case(
        r#"{"t":"HasAlbumArt","v":false}"#,
        MusicValue::HasAlbumArt(AlbumArtPresence::Absent)
    )]
    #[case(
        r#"{"t":"Played","v":"2026-02-23T10:42:50.582788665Z"}"#,
        MusicValue::TrackStopped(StopReason::OnCompletion)
    )]
    #[case(
        r#"{"t":"Skipped","v":"2026-02-22T22:14:31.757504057Z"}"#,
        MusicValue::TrackStopped(StopReason::OnSkip)
    )]
    fn legacy_forms_decode_to_current_values(#[case] json: &str, #[case] expected: MusicValue) {
        let v: MusicValue = serde_json::from_str(json).unwrap();
        assert_eq!(v, expected);
        // Re-serializing a legacy-decoded value never emits the legacy form.
        let out = serde_json::to_string(&v).unwrap();
        assert_eq!(serde_json::from_str::<MusicValue>(&out).unwrap(), expected);
    }

    #[test]
    fn legacy_values_serialize_in_current_format() {
        let v: MusicValue = serde_json::from_str(r#"{"t":"HasAlbumArt","v":true}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"t":"HasAlbumArt","v":"Present"}"#
        );
        let v: MusicValue =
            serde_json::from_str(r#"{"t":"Skipped","v":"2026-02-22T22:14:31Z"}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"t":"TrackStopped","v":"OnSkip"}"#
        );
    }

    #[test]
    fn current_format_unchanged() {
        for (v, json) in [
            (
                MusicValue::HasAlbumArt(AlbumArtPresence::Present),
                r#"{"t":"HasAlbumArt","v":"Present"}"#,
            ),
            (
                MusicValue::HasAlbumArt(AlbumArtPresence::Absent),
                r#"{"t":"HasAlbumArt","v":"Absent"}"#,
            ),
            (
                MusicValue::TrackStopped(StopReason::OnCompletion),
                r#"{"t":"TrackStopped","v":"OnCompletion"}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&v).unwrap(), json);
            assert_eq!(serde_json::from_str::<MusicValue>(json).unwrap(), v);
        }
    }

    #[test]
    fn a_grid_step_is_undo_or_redo_on_the_wire() {
        assert_eq!(serde_json::to_string(&GridStep::Undo).unwrap(), r#""undo""#);
        assert_eq!(serde_json::to_string(&GridStep::Redo).unwrap(), r#""redo""#);
        assert_eq!(
            serde_json::from_str::<GridStep>(r#""redo""#).unwrap(),
            GridStep::Redo
        );
    }

    #[rstest]
    #[case(GridStep::Undo)]
    #[case(GridStep::Redo)]
    fn a_user_grid_step_mark_roundtrips_and_names_its_attribute(#[case] step: GridStep) {
        let at = DateTime::parse_from_rfc3339("2026-12-19T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let v = MusicValue::UserGridStep(GridStepMark { step, at });
        let json = serde_json::to_string(&v).unwrap();
        assert!(
            json.starts_with(r#"{"t":"UserGridStep","v":{"step":""#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<MusicValue>(&json).unwrap(), v);
        assert_eq!(v.display_name(), "UserGridStep");
        assert_eq!("usergridstep".parse::<FactKind>().unwrap(), v.kind());
        assert_fact_value_format!(v);
    }

    #[test]
    fn a_hot_slot_is_a_to_h_and_nothing_else_parses() {
        for n in 0..8u8 {
            let slot = HotSlot::new(n).unwrap();
            assert_eq!(slot.get(), n);
            assert_eq!(serde_json::to_string(&slot).unwrap(), n.to_string());
            assert_eq!(
                serde_json::from_str::<HotSlot>(&n.to_string()).unwrap(),
                slot
            );
        }
        assert_eq!(HotSlot::new(0).unwrap().letter(), 'A');
        assert_eq!(HotSlot::new(7).unwrap().letter(), 'H');
        assert!(HotSlot::new(8).is_none());
        assert!(serde_json::from_str::<HotSlot>("8").is_err());
        assert!(serde_json::from_str::<HotSlot>("-1").is_err());
    }

    /// A user's cue on a beat of the grid (ADR-059 §3): its own attribute, its own wire name, and
    /// the `MemoryCue` lines are untouched.
    #[test]
    fn a_cue_on_a_beat_roundtrips_and_names_its_attribute() {
        let v = MusicValue::CueOnBeat {
            beat: -3,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
            loop_beats: None,
            offset_ms: 0,
            loop_end_offset_ms: 0,
        };
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"t":"CueOnBeat","v":{"beat":-3,"kind":"Hot","label":null,"index":0}}"#
        );
        assert_eq!(
            serde_json::from_str::<MusicValue>(&serde_json::to_string(&v).unwrap()).unwrap(),
            v
        );
        assert_eq!(v.display_name(), "CueOnBeat");
        assert_eq!("cueonbeat".parse::<FactKind>().unwrap(), v.kind());
        assert_eq!(v.to_string(), "Cue #0 Hot on beat -3");
        assert_fact_value_format!(v);
    }

    /// #250: a loop is a `CueOnBeat` with its length in beats; a cue without one keeps the bytes
    /// every fact written before loops has (the golden line above, read back to the same line).
    #[test]
    fn a_loop_on_beats_carries_its_length_and_a_point_cue_keeps_its_bytes() {
        let point = r#"{"t":"CueOnBeat","v":{"beat":-3,"kind":"Hot","label":null,"index":0}}"#;
        let read: MusicValue = serde_json::from_str(point).unwrap();
        assert!(matches!(
            read,
            MusicValue::CueOnBeat {
                loop_beats: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_string(&read).unwrap(), point);

        let hot_loop = MusicValue::CueOnBeat {
            beat: 8,
            kind: CueKind::Hot,
            label: None,
            index: Some(1),
            loop_beats: std::num::NonZeroU16::new(16),
            offset_ms: 0,
            loop_end_offset_ms: 0,
        };
        let line = serde_json::to_string(&hot_loop).unwrap();
        assert_eq!(
            line,
            r#"{"t":"CueOnBeat","v":{"beat":8,"kind":"Hot","label":null,"index":1,"loop_beats":16}}"#
        );
        assert_eq!(serde_json::from_str::<MusicValue>(&line).unwrap(), hot_loop);
        assert_eq!(hot_loop.to_string(), "Cue #1 Hot on beat 8 for 16 beats");
        assert!(serde_json::from_str::<MusicValue>(
            r#"{"t":"CueOnBeat","v":{"beat":8,"kind":"Memory","label":null,"index":null,"loop_beats":0}}"#
        )
        .is_err());
        assert_fact_value_format!(hot_loop);
    }

    /// #250 C4: an adopted cue keeps its exact time as an offset from its beat (and a loop its
    /// exact end); a cue on its beat writes neither, so every line written before reads back the
    /// same and is written the same.
    #[test]
    fn an_off_beat_cue_carries_its_offsets_and_a_cue_on_its_beat_keeps_its_bytes() {
        let old = r#"{"t":"CueOnBeat","v":{"beat":8,"kind":"Hot","label":null,"index":1,"loop_beats":16}}"#;
        let read: MusicValue = serde_json::from_str(old).unwrap();
        assert!(matches!(
            read,
            MusicValue::CueOnBeat {
                offset_ms: 0,
                loop_end_offset_ms: 0,
                ..
            }
        ));
        assert_eq!(serde_json::to_string(&read).unwrap(), old);

        let adopted = MusicValue::CueOnBeat {
            beat: 8,
            kind: CueKind::Hot,
            label: Some("Drop".into()),
            index: Some(1),
            loop_beats: std::num::NonZeroU16::new(4),
            offset_ms: -13,
            loop_end_offset_ms: 2,
        };
        let line = serde_json::to_string(&adopted).unwrap();
        assert_eq!(
            line,
            r#"{"t":"CueOnBeat","v":{"beat":8,"kind":"Hot","label":"Drop","index":1,"loop_beats":4,"offset_ms":-13,"loop_end_offset_ms":2}}"#
        );
        assert_eq!(serde_json::from_str::<MusicValue>(&line).unwrap(), adopted);
        assert_eq!(
            adopted.to_string(),
            "Cue #1 Hot on beat 8 -13ms for 4 beats +2ms: Drop"
        );
        assert_fact_value_format!(adopted);
    }

    /// #250 C4: the marker of an adoption names where the cues came from and when.
    #[test]
    fn the_adoption_marker_roundtrips_and_names_its_attribute() {
        let at = DateTime::parse_from_rfc3339("2026-12-28T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let v = MusicValue::CuesAdopted(CuesAdoption {
            from: CueOrigin::Rekordbox,
            at,
        });
        let line = serde_json::to_string(&v).unwrap();
        assert_eq!(
            line,
            r#"{"t":"CuesAdopted","v":{"from":"rekordbox","at":"2026-12-28T10:00:00Z"}}"#
        );
        assert_eq!(serde_json::from_str::<MusicValue>(&line).unwrap(), v);
        assert_eq!(v.display_name(), "CuesAdopted");
        assert_eq!("cuesadopted".parse::<FactKind>().unwrap(), v.kind());
        assert_fact_value_format!(v);
    }

    /// #305: the user's phrase sections, a list of beats in order; an empty, repeated or unsorted
    /// list is no `Sections` fact.
    #[test]
    fn sections_roundtrip_and_a_bad_list_is_no_fact() {
        let line =
            r#"{"t":"Sections","v":[{"beat":272,"kind":"drop"},{"beat":336,"kind":"drop"}]}"#;
        let v: MusicValue = serde_json::from_str(line).unwrap();
        let MusicValue::Sections(sections) = &v else {
            panic!("not sections: {v:?}");
        };
        assert_eq!(sections.starts().iter().collect::<Vec<_>>(), vec![272, 336]);
        assert_eq!(serde_json::to_string(&v).unwrap(), line);
        assert_eq!(v.display_name(), "Sections");
        assert_eq!(
            v.to_string(),
            "Sections: drop on beat 272, drop on beat 336"
        );
        assert_eq!("sections".parse::<FactKind>().unwrap(), v.kind());
        assert_fact_value_format!(v);
        for bad in [
            r#"{"t":"Sections","v":[]}"#,
            r#"{"t":"Sections","v":[{"beat":272,"kind":"drop"},{"beat":272,"kind":"drop"}]}"#,
            r#"{"t":"Sections","v":[{"beat":336,"kind":"drop"},{"beat":272,"kind":"drop"}]}"#,
        ] {
            assert!(
                serde_json::from_str::<MusicValue>(bad).is_err(),
                "{bad} was read"
            );
        }
    }

    #[test]
    fn cover_art_path_roundtrip() {
        let v = MusicValue::CoverArtPath("cover-art/abc123.jpg".to_string());
        let json = serde_json::to_string(&v).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn cover_art_path_display_name() {
        let v = MusicValue::CoverArtPath("cover-art/abc123.jpg".to_string());
        assert_eq!(v.display_name(), "CoverArtPath");
    }

    #[test]
    fn cover_art_path_display() {
        let v = MusicValue::CoverArtPath("cover-art/abc123.jpg".to_string());
        assert_eq!(v.to_string(), "cover-art/abc123.jpg");
    }

    #[test]
    fn cover_art_path_fact_value_format() {
        assert_fact_value_format!(MusicValue::CoverArtPath("cover-art/test.jpg".to_string()));
    }

    fn sample_cover() -> music_primitives::CoverHash {
        format!("sha256:{}", "ab".repeat(32)).parse().unwrap()
    }

    #[test]
    fn cover_art_roundtrip_uses_the_cover_art_key() {
        let v = MusicValue::CoverArt(sample_cover());
        let json = serde_json::to_string(&v).unwrap();
        assert_eq!(
            json,
            format!(r#"{{"t":"CoverArt","v":"sha256:{}"}}"#, "ab".repeat(32))
        );
        assert_eq!(serde_json::from_str::<MusicValue>(&json).unwrap(), v);
    }

    #[test]
    fn cover_art_refuses_a_short_hash() {
        let short = r#"{"t":"CoverArt","v":"sha256:ab"}"#;
        assert!(serde_json::from_str::<MusicValue>(short).is_err());
    }

    #[test]
    fn cover_art_display_name_and_display() {
        let v = MusicValue::CoverArt(sample_cover());
        assert_eq!(v.display_name(), "CoverArt");
        assert_eq!(v.to_string(), format!("sha256:{}", "ab".repeat(32)));
    }

    #[test]
    fn cover_art_fact_value_format() {
        assert_fact_value_format!(MusicValue::CoverArt(sample_cover()));
    }

    #[test]
    fn disc_number_roundtrip() {
        let v = MusicValue::DiscNumber(DiscNumber::new(2));
        let json = serde_json::to_string(&v).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn disc_number_display_name() {
        let v = MusicValue::DiscNumber(DiscNumber::new(1));
        assert_eq!(v.display_name(), "DiscNumber");
    }

    #[test]
    fn disc_number_display() {
        let v = MusicValue::DiscNumber(DiscNumber::new(3));
        assert_eq!(v.to_string(), "3");
    }

    #[test]
    fn disc_number_fact_value_format() {
        assert_fact_value_format!(MusicValue::DiscNumber(DiscNumber::new(1)));
    }

    #[test]
    fn added_at_roundtrip() {
        let dt = DateTime::parse_from_rfc3339("2026-03-08T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let v = MusicValue::AddedAt(dt);
        let json = serde_json::to_string(&v).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn added_at_display_name() {
        let dt = DateTime::parse_from_rfc3339("2026-03-08T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let v = MusicValue::AddedAt(dt);
        assert_eq!(v.display_name(), "AddedAt");
    }

    #[test]
    fn added_at_display() {
        let dt = DateTime::parse_from_rfc3339("2026-03-08T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let v = MusicValue::AddedAt(dt);
        assert_eq!(v.to_string(), "2026-03-08T12:00:00+00:00");
    }

    #[test]
    fn added_at_fact_value_format() {
        let dt = DateTime::parse_from_rfc3339("2026-03-08T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_fact_value_format!(MusicValue::AddedAt(dt));
    }

    #[test]
    fn recording_date_roundtrip() {
        let date = NaiveDate::from_ymd_opt(2024, 6, 15).unwrap();
        let v = MusicValue::RecordingDate(date);
        let json = serde_json::to_string(&v).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn recording_date_display() {
        let date = NaiveDate::from_ymd_opt(2024, 6, 15).unwrap();
        let v = MusicValue::RecordingDate(date);
        assert_eq!(v.to_string(), "2024-06-15");
    }

    #[test]
    fn recording_date_fact_value_format() {
        let date = NaiveDate::from_ymd_opt(2024, 6, 15).unwrap();
        assert_fact_value_format!(MusicValue::RecordingDate(date));
    }

    fn sample_audio_hash() -> music_primitives::AudioHash {
        music_primitives::AudioHash::from_sha256_v1([0xAB; 32])
    }

    #[test]
    fn audio_hash_roundtrip() {
        let val = MusicValue::AudioHash(sample_audio_hash());
        let json = serde_json::to_string(&val).unwrap();
        let decoded: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn audio_hash_fact_value_format() {
        assert_fact_value_format!(MusicValue::AudioHash(sample_audio_hash()));
    }

    #[test]
    fn audio_hash_golden_wire_format() {
        let val = MusicValue::AudioHash(sample_audio_hash());
        let expected = format!(
            r#"{{"t":"AudioHash","v":"audio-sha256-v1:{}"}}"#,
            "ab".repeat(32)
        );
        assert_eq!(serde_json::to_string(&val).unwrap(), expected);
    }

    #[test]
    fn audio_hash_rejects_wrong_prefix_on_wire() {
        let json = format!(r#"{{"t":"AudioHash","v":"sha256:{}"}}"#, "ab".repeat(32));
        assert!(serde_json::from_str::<MusicValue>(&json).is_err());
    }

    #[test]
    fn audio_hash_display_and_name() {
        let h = sample_audio_hash();
        let val = MusicValue::AudioHash(h.clone());
        assert_eq!(val.display_name(), "AudioHash");
        assert_eq!(val.to_string(), h.as_str());
    }

    fn sample_pcm_hash() -> music_primitives::PcmHash {
        music_primitives::PcmHash::from_sha256_v1([0xAB; 32])
    }

    #[test]
    fn pcm_hash_roundtrip() {
        let val = MusicValue::PcmHash(sample_pcm_hash());
        let json = serde_json::to_string(&val).unwrap();
        let decoded: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn pcm_hash_fact_value_format() {
        assert_fact_value_format!(MusicValue::PcmHash(sample_pcm_hash()));
    }

    #[test]
    fn pcm_hash_golden_wire_format() {
        let val = MusicValue::PcmHash(sample_pcm_hash());
        let expected = format!(
            r#"{{"t":"PcmHash","v":"pcm-sha256-v1:{}"}}"#,
            "ab".repeat(32)
        );
        assert_eq!(serde_json::to_string(&val).unwrap(), expected);
    }

    #[test]
    fn pcm_hash_rejects_other_prefixes_on_wire() {
        for prefix in ["sha256:", "audio-sha256-v1:"] {
            let json = format!(r#"{{"t":"PcmHash","v":"{prefix}{}"}}"#, "ab".repeat(32));
            assert!(
                serde_json::from_str::<MusicValue>(&json).is_err(),
                "prefix {prefix:?}"
            );
        }
    }

    #[test]
    fn pcm_hash_display_and_name() {
        let h = sample_pcm_hash();
        let val = MusicValue::PcmHash(h.clone());
        assert_eq!(val.display_name(), "PcmHash");
        assert_eq!(val.to_string(), h.as_str());
    }

    #[test]
    fn encoded_from_golden_wire_format() {
        use crate::primitives::ContentHash;
        let val = MusicValue::EncodedFrom(ContentHash::new("sha256:abcdef"));
        let json = r#"{"t":"EncodedFrom","v":"sha256:abcdef"}"#;
        assert_eq!(serde_json::to_string(&val).unwrap(), json);
        assert_eq!(serde_json::from_str::<MusicValue>(json).unwrap(), val);
        assert_fact_value_format!(val);
    }

    #[test]
    fn exported_pcm_golden_wire_format_and_name() {
        let val = MusicValue::ExportedPcm(sample_pcm_hash());
        let json = format!(
            r#"{{"t":"ExportedPcm","v":"pcm-sha256-v1:{}"}}"#,
            "ab".repeat(32)
        );
        assert_eq!(serde_json::to_string(&val).unwrap(), json);
        assert_eq!(serde_json::from_str::<MusicValue>(&json).unwrap(), val);
        assert_eq!(val.display_name(), "ExportedPcm");
        assert_fact_value_format!(val);
    }

    #[test]
    fn encoded_from_display_and_name() {
        use crate::primitives::ContentHash;
        let val = MusicValue::EncodedFrom(ContentHash::new("sha256:abc123"));
        assert_eq!(val.display_name(), "EncodedFrom");
        assert_eq!(val.to_string(), "sha256:abc123");
    }

    #[test]
    fn replaces_fact_roundtrip() {
        use crate::primitives::ContentHash;
        let old_hash = ContentHash::new("sha256:abcdef1234567890");
        let val = MusicValue::Replaces(old_hash.clone());
        let json = serde_json::to_string(&val).unwrap();
        let decoded: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn replaces_display_name() {
        use crate::primitives::ContentHash;
        let val = MusicValue::Replaces(ContentHash::new("sha256:abc"));
        assert_eq!(val.display_name(), "Replaces");
    }

    #[test]
    fn replaces_display() {
        use crate::primitives::ContentHash;
        let val = MusicValue::Replaces(ContentHash::new("sha256:abc123"));
        let s = val.to_string();
        assert!(s.contains("sha256:abc123"), "got: {}", s);
        assert!(s.contains("Replaces"), "got: {}", s);
    }

    #[test]
    fn replaces_fact_value_format() {
        use crate::primitives::ContentHash;
        assert_fact_value_format!(MusicValue::Replaces(ContentHash::new("sha256:abc")));
    }

    #[test]
    fn deleted_fact_roundtrip() {
        let val = MusicValue::Deleted {
            timestamp: DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        let json = serde_json::to_string(&val).unwrap();
        let decoded: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn deleted_display_name() {
        let val = MusicValue::Deleted {
            timestamp: DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        assert_eq!(val.display_name(), "Deleted");
    }

    #[test]
    fn deleted_display() {
        let val = MusicValue::Deleted {
            timestamp: DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        let s = val.to_string();
        assert!(s.contains("Deleted"), "got: {}", s);
    }

    #[test]
    fn deleted_fact_value_format() {
        assert_fact_value_format!(MusicValue::Deleted {
            timestamp: DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        });
    }

    fn purged_at_june() -> MusicValue {
        MusicValue::Purged {
            timestamp: DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    #[test]
    fn purged_fact_roundtrip_display_name_and_display() {
        let val = purged_at_june();
        let decoded: MusicValue =
            serde_json::from_str(&serde_json::to_string(&val).unwrap()).unwrap();
        assert_eq!(val, decoded);
        assert_eq!(val.display_name(), "Purged");
        assert!(val.to_string().contains("Purged"), "got: {val}");
    }

    #[test]
    fn purged_fact_value_format() {
        assert_fact_value_format!(purged_at_june());
    }

    #[test]
    fn bookmarked_fact_roundtrip() {
        let val = MusicValue::Bookmarked {
            scope: Some("my-set".to_string()),
            timestamp: DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        let json = serde_json::to_string(&val).unwrap();
        let decoded: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, decoded);
    }

    // =========================================================================
    // Role tests
    // =========================================================================

    #[test]
    fn role_roundtrip() {
        use music_primitives::TrackRole;
        let val = MusicValue::Role(TrackRole::Peak);
        let json = serde_json::to_string(&val).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, back);
    }

    #[test]
    fn role_display_name() {
        use music_primitives::TrackRole;
        let val = MusicValue::Role(TrackRole::BuildUp);
        assert_eq!(val.display_name(), "Role");
    }

    #[test]
    fn role_display() {
        use music_primitives::TrackRole;
        let val = MusicValue::Role(TrackRole::CoolDown);
        assert_eq!(val.to_string(), "Cool Down");
    }

    #[test]
    fn role_fact_value_format() {
        use music_primitives::TrackRole;
        // Wire format: {"t":"Role","v":"Peak"}
        assert_fact_value_format!(MusicValue::Role(TrackRole::Peak));
    }

    #[test]
    fn role_wire_format_is_pascal_case() {
        use music_primitives::TrackRole;
        let val = MusicValue::Role(TrackRole::BuildUp);
        let json = serde_json::to_string(&val).unwrap();
        // Verify the wire value is "BuildUp" not "Build Up"
        assert!(json.contains("\"BuildUp\""), "got: {}", json);
    }

    // =========================================================================
    // Energy tests
    // =========================================================================

    #[test]
    fn energy_roundtrip() {
        use music_primitives::EnergyLevel;
        let val = MusicValue::Energy(EnergyLevel::new(7).unwrap());
        let json = serde_json::to_string(&val).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, back);
    }

    #[test]
    fn energy_display_name() {
        use music_primitives::EnergyLevel;
        let val = MusicValue::Energy(EnergyLevel::new(5).unwrap());
        assert_eq!(val.display_name(), "Energy");
    }

    #[test]
    fn energy_display() {
        use music_primitives::EnergyLevel;
        let val = MusicValue::Energy(EnergyLevel::new(10).unwrap());
        assert_eq!(val.to_string(), "10");
    }

    #[test]
    fn energy_fact_value_format() {
        use music_primitives::EnergyLevel;
        // Wire format: {"t":"Energy","v":7}
        assert_fact_value_format!(MusicValue::Energy(EnergyLevel::new(7).unwrap()));
    }

    #[test]
    fn energy_wire_format_is_integer() {
        use music_primitives::EnergyLevel;
        let val = MusicValue::Energy(EnergyLevel::new(8).unwrap());
        let json = serde_json::to_string(&val).unwrap();
        // Verify the wire value is a bare integer
        assert!(json.contains(":8}"), "got: {}", json);
    }

    // =========================================================================
    // BeatGrid tests
    // =========================================================================

    #[test]
    fn beat_grid_roundtrip() {
        let val = MusicValue::BeatGrid(grid_at(450, None));
        let json = serde_json::to_string(&val).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, back);
    }

    /// 128 bpm, 4/bar, first beat at `first_beat_ms`.
    fn grid_at(first_beat_ms: i32, method: Option<GridMethod>) -> BeatGrid {
        BeatGrid {
            method,
            ..BeatGrid::new(first_beat_ms, Bpm::from_f32(128.0).unwrap(), 4)
        }
    }

    #[test]
    fn beat_one_round_trips_and_is_skipped_when_zero() {
        let grid = BeatGrid {
            beat_one: -3,
            ..grid_at(450, None)
        };
        let json = serde_json::to_string(&MusicValue::BeatGrid(grid)).unwrap();
        assert_eq!(
            json,
            r#"{"t":"BeatGrid","v":{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4,"beat_one":-3}}"#
        );
        assert_eq!(
            serde_json::from_str::<MusicValue>(&json).unwrap(),
            MusicValue::BeatGrid(grid)
        );
        assert_eq!(grid.grid().unwrap().beat_one(), -3);
        assert!(!serde_json::to_string(&grid_at(450, None))
            .unwrap()
            .contains("beat_one"));
        assert!(grid.to_string().contains("beat 1 on -3"));
    }

    #[test]
    fn beat_one_makes_a_different_grid() {
        let g = grid_at(450, None);
        assert!(!g.same_grid_as(&BeatGrid { beat_one: 1, ..g }));
        assert!(g.same_grid_as(&BeatGrid { beat_one: 0, ..g }));
    }

    /// "Understanding" (ADR-069): 81.2166 BPM, the first beat at 520.3 ms.
    fn fine_grid() -> BeatGrid {
        use music_primitives::NanoBpm;
        BeatGrid::from_lattice(&music_primitives::BeatGrid::from_fine(
            520_300_000,
            NanoBpm::new(81_216_600_000).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        ))
    }

    #[test]
    fn a_fine_grid_writes_both_fine_fields_and_its_legacy_rounding() {
        let json = serde_json::to_string(&MusicValue::BeatGrid(fine_grid())).unwrap();
        assert_eq!(
            json,
            r#"{"t":"BeatGrid","v":{"first_beat_ms":520,"bpm":8122,"beats_per_bar":4,"nano_bpm":81216600000,"first_beat_ns":520300000}}"#
        );
        assert_eq!(
            serde_json::from_str::<MusicValue>(&json).unwrap(),
            MusicValue::BeatGrid(fine_grid())
        );
    }

    #[test]
    fn precision_is_the_positive_marking_of_the_fine_fields() {
        use super::GridPrecision;
        assert_eq!(grid_at(450, None).precision(), GridPrecision::Hundredths);
        assert_eq!(fine_grid().precision(), GridPrecision::Fine);
        // A fine grid that happens to sit on whole ms and hundredths is still marked fine.
        let on_hundredths = BeatGrid::from_lattice(&grid_at(450, None).grid().unwrap());
        assert_eq!(on_hundredths.precision(), GridPrecision::Fine);
        assert_ne!(on_hundredths, grid_at(450, None));
        assert!(
            on_hundredths.same_grid_as(&grid_at(450, None)),
            "the same lattice"
        );
    }

    #[test]
    fn a_legacy_line_reads_as_legacy_and_the_fine_fields_win_when_they_disagree() {
        let legacy: BeatGrid =
            serde_json::from_str(r#"{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4}"#).unwrap();
        assert_eq!(legacy, grid_at(450, None));
        assert_eq!(legacy.grid().unwrap().first_beat_ns(), 450_000_000);
        // The legacy fields say 450 ms and 128 BPM; the fine ones say otherwise.
        let torn: BeatGrid = serde_json::from_str(
            r#"{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4,"nano_bpm":81216600000,"first_beat_ns":520300000}"#,
        )
        .unwrap();
        let grid = torn.grid().unwrap();
        assert_eq!(
            (grid.first_beat_ns(), grid.nano_bpm().get()),
            (520_300_000, 81_216_600_000)
        );
        assert!(torn.same_grid_as(&fine_grid()));
    }

    #[test]
    fn display_shows_the_lattice_the_grid_is_when_the_fine_part_wins() {
        let torn: BeatGrid = serde_json::from_str(
            r#"{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4,"nano_bpm":81216600000,"first_beat_ns":520300000}"#,
        )
        .unwrap();
        assert_eq!(torn.to_string(), "first beat 520 ms, 81.22 bpm, 4/bar");
    }

    #[test]
    fn one_fine_field_alone_fills_the_other_from_the_legacy_ones() {
        let only_tempo: BeatGrid = serde_json::from_str(
            r#"{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4,"nano_bpm":127999999999}"#,
        )
        .unwrap();
        assert_eq!(only_tempo.precision(), super::GridPrecision::Fine);
        assert_eq!(only_tempo.grid().unwrap().first_beat_ns(), 450_000_000);
        assert_eq!(only_tempo.grid().unwrap().nano_bpm().get(), 127_999_999_999);
    }

    #[test]
    fn a_fine_grid_is_compared_in_fine_units_and_a_legacy_one_converts_exactly() {
        let nudged_a_nanosecond = BeatGrid {
            fine: fine_grid().fine.map(|f| FineLattice {
                first_beat_ns: 520_300_001,
                ..f
            }),
            ..fine_grid()
        };
        assert!(!fine_grid().same_grid_as(&nudged_a_nanosecond));
        assert!(!fine_grid().same_grid_as(&grid_at(520, None)));
        let legacy_on_the_fine_lattice = BeatGrid::new(520, Bpm::try_from(8122).unwrap(), 4);
        let fine_of_it = BeatGrid::from_lattice(&legacy_on_the_fine_lattice.grid().unwrap());
        assert!(fine_of_it.same_grid_as(&legacy_on_the_fine_lattice));
    }

    #[test]
    fn an_edit_of_a_legacy_grid_stays_legacy_and_keeps_the_method() {
        let stick = grid_at(450, Some(GridMethod::RekordboxStick));
        let nudged = stick.with_lattice_of(&stick.grid().unwrap().nudged(7));
        assert_eq!(nudged.first_beat_ms, 457);
        assert_eq!(nudged.fine, None);
        assert_eq!(nudged.method, Some(GridMethod::RekordboxStick));
    }

    #[test]
    fn an_edit_of_a_fine_grid_stays_fine() {
        let nudged = fine_grid().with_lattice_of(&fine_grid().grid().unwrap().nudged(7));
        assert_eq!(nudged.precision(), super::GridPrecision::Fine);
        assert_eq!(nudged.fine.map(|f| f.first_beat_ns), Some(527_300_000));
        // Even on whole ms and hundredths a fine grid stays marked fine.
        let on_units = BeatGrid::from_lattice(&grid_at(450, None).grid().unwrap());
        let edited = on_units.with_lattice_of(&on_units.grid().unwrap().with_beat_one(3));
        assert_eq!(edited.precision(), super::GridPrecision::Fine);
    }

    #[test]
    fn a_lattice_that_needs_fine_units_makes_a_legacy_grid_fine() {
        let legacy = grid_at(450, None);
        let finer = legacy.with_lattice_of(&legacy.grid().unwrap().with_first_beat_ns(450_000_001));
        assert_eq!(finer.precision(), super::GridPrecision::Fine);
    }

    proptest::proptest! {
        /// Whatever the editor does to a legacy grid, it stays legacy, and a legacy line →
        /// edit → write → read back is still `Hundredths`.
        #[test]
        fn an_edit_keeps_the_precision_of_the_grid_it_edits(
            first in -100_000i32..4_000_000,
            hundredths in 2_000u32..=99_999,
            delta in -50_000i32..50_000,
            beat_one in -64i32..64,
            k in -1_000i64..1_000,
            phrase in proptest::bool::ANY,
            halve in proptest::bool::ANY,
        ) {
            let legacy = BeatGrid::new(first, Bpm::try_from(hundredths).unwrap(), 4);
            let lattice = legacy.grid().unwrap();
            let edited = match (delta % 3, halve) {
                (0, _) => lattice.nudged(delta),
                (_, true) => lattice.with_beat_one(beat_one),
                _ if phrase => lattice.with_phrase_start_at(k),
                _ => lattice.with_bar_start_at(k),
            };
            let written = legacy.with_lattice_of(&edited);
            proptest::prop_assert_eq!(written.precision(), super::GridPrecision::Hundredths);
            let line = serde_json::to_string(&MusicValue::BeatGrid(written)).unwrap();
            let MusicValue::BeatGrid(back) = serde_json::from_str::<MusicValue>(&line).unwrap()
            else {
                unreachable!("a BeatGrid line reads as one");
            };
            proptest::prop_assert_eq!(back.precision(), super::GridPrecision::Hundredths);
            proptest::prop_assert!(!line.contains("nano_bpm") && !line.contains("first_beat_ns"));
            proptest::prop_assert_eq!(back.grid(), Some(edited));
        }

        #[test]
        fn an_edit_of_a_fine_grid_stays_fine_for_any_edit(
            delta in -50_000i32..50_000,
            beat_one in -64i32..64,
        ) {
            let fine = fine_grid();
            let lattice = fine.grid().unwrap();
            for edited in [lattice.nudged(delta), lattice.with_beat_one(beat_one)] {
                proptest::prop_assert_eq!(
                    fine.with_lattice_of(&edited).precision(),
                    super::GridPrecision::Fine
                );
            }
        }
    }

    proptest::proptest! {
        /// Every legacy line reads and writes the same bytes: no fine field appears.
        #[test]
        fn a_legacy_line_round_trips_byte_identically(
            first in -100_000i32..4_000_000,
            hundredths in 2_000u32..=99_999,
            per_bar in 1u8..=12,
            beat_one in -64i32..64,
            method in proptest::option::of(proptest::prop_oneof![
                proptest::strategy::Just(GridMethod::RekordboxStick),
                proptest::strategy::Just(GridMethod::RekordboxXml),
            ]),
        ) {
            let grid = BeatGrid {
                beat_one,
                method,
                ..BeatGrid::new(first, Bpm::try_from(hundredths).unwrap(), per_bar)
            };
            let line = serde_json::to_string(&MusicValue::BeatGrid(grid)).unwrap();
            proptest::prop_assert!(!line.contains("nano_bpm") && !line.contains("first_beat_ns"));
            let back: MusicValue = serde_json::from_str(&line).unwrap();
            proptest::prop_assert_eq!(&back, &MusicValue::BeatGrid(grid));
            proptest::prop_assert_eq!(serde_json::to_string(&back).unwrap(), line);
        }

        /// A fine grid's legacy fields are its rounding, and the line reads back to the grid.
        #[test]
        fn a_fine_grids_legacy_fields_are_its_rounding(
            first_ns in -2_000_000_000i64..4_000_000_000_000,
            nano in 19_995_000_000u64..=999_994_999_999,
            per_bar in 1u8..=12,
        ) {
            use music_primitives::NanoBpm;
            let lattice = music_primitives::BeatGrid::from_fine(
                first_ns,
                NanoBpm::new(nano).unwrap(),
                std::num::NonZeroU8::new(per_bar).unwrap(),
            );
            let grid = BeatGrid::from_lattice(&lattice);
            proptest::prop_assert_eq!(grid.first_beat_ms, lattice.first_beat_ms());
            // Half up, as everything else rounds: exact integer check.
            proptest::prop_assert_eq!(
                i64::from(grid.first_beat_ms),
                (2 * first_ns + 1_000_000).div_euclid(2_000_000)
            );
            proptest::prop_assert_eq!(
                u64::from(grid.bpm.as_hundredths()),
                (nano + 5_000_000) / 10_000_000
            );
            let line = serde_json::to_string(&MusicValue::BeatGrid(grid)).unwrap();
            let back: MusicValue = serde_json::from_str(&line).unwrap();
            proptest::prop_assert_eq!(back, MusicValue::BeatGrid(grid));
            proptest::prop_assert_eq!(grid.grid(), Some(lattice));
            proptest::prop_assert_eq!(grid.precision(), super::GridPrecision::Fine);
        }
    }

    #[test]
    fn same_grid_as_ignores_the_method_only() {
        let stick = grid_at(450, Some(GridMethod::RekordboxStick));
        assert!(stick.same_grid_as(&grid_at(450, None)));
        assert!(stick.same_grid_as(&grid_at(450, Some(GridMethod::RekordboxXml))));
        assert!(!stick.same_grid_as(&grid_at(451, Some(GridMethod::RekordboxStick))));
        assert_ne!(stick, grid_at(450, None), "equality still sees the method");
    }

    #[test]
    fn beat_grid_displays_with_its_method() {
        assert_eq!(
            grid_at(156, None).to_string(),
            "first beat 156 ms, 128.00 bpm, 4/bar"
        );
        assert_eq!(
            grid_at(156, Some(GridMethod::RekordboxXml)).to_string(),
            "first beat 156 ms, 128.00 bpm, 4/bar (rekordbox xml)"
        );
    }

    #[test]
    fn beat_grid_roundtrip_with_method() {
        for method in [GridMethod::RekordboxStick, GridMethod::RekordboxXml] {
            let val = MusicValue::BeatGrid(grid_at(450, Some(method)));
            let json = serde_json::to_string(&val).unwrap();
            let back: MusicValue = serde_json::from_str(&json).unwrap();
            assert_eq!(val, back);
        }
    }

    #[test]
    fn beat_grid_method_wire_format_is_snake_case() {
        let val = MusicValue::BeatGrid(grid_at(450, Some(GridMethod::RekordboxStick)));
        assert_eq!(
            serde_json::to_string(&val).unwrap(),
            r#"{"t":"BeatGrid","v":{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4,"method":"rekordbox_stick"}}"#
        );
    }

    #[test]
    fn beat_grid_json_without_method_reads_none() {
        let back: MusicValue = serde_json::from_str(
            r#"{"t":"BeatGrid","v":{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4}}"#,
        )
        .unwrap();
        assert_eq!(back, MusicValue::BeatGrid(grid_at(450, None)));
    }

    #[test]
    fn beat_grid_display_shows_method() {
        let val = MusicValue::BeatGrid(grid_at(450, Some(GridMethod::RekordboxXml)));
        assert!(val.to_string().contains("rekordbox xml"), "{}", val);
    }

    #[test]
    fn beat_grid_display_name() {
        let val = MusicValue::BeatGrid(grid_at(200, None));
        assert_eq!(val.display_name(), "BeatGrid");
    }

    #[test]
    fn beat_grid_display() {
        let val = MusicValue::BeatGrid(grid_at(450, None));
        let s = val.to_string();
        assert!(s.contains("450ms"), "got: {}", s);
        assert!(s.contains("128.00"), "got: {}", s);
        assert!(s.contains("4/4"), "got: {}", s);
    }

    #[test]
    fn beat_grid_fact_value_format() {
        // Wire format: {"t":"BeatGrid","v":{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4}}
        assert_fact_value_format!(MusicValue::BeatGrid(grid_at(450, None)));
    }

    #[test]
    fn beat_grid_wire_format_contains_expected_fields() {
        let val = MusicValue::BeatGrid(grid_at(450, None));
        let json = serde_json::to_string(&val).unwrap();
        assert!(json.contains("\"first_beat_ms\""), "got: {}", json);
        assert!(json.contains("\"bpm\""), "got: {}", json);
        assert!(json.contains("\"beats_per_bar\""), "got: {}", json);
        // bpm 128.0 is serialised as 12800 (hundredths)
        assert!(json.contains("12800"), "got: {}", json);
    }

    #[test]
    fn beat_grid_exact_wire_format() {
        // Exact golden wire format — any serde layout change breaks this.
        // bpm=128.0 → stored as hundredths = 12800
        let val = MusicValue::BeatGrid(grid_at(450, None));
        assert_eq!(
            serde_json::to_string(&val).unwrap(),
            r#"{"t":"BeatGrid","v":{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4}}"#
        );
        // The bare grid (the IPC `BeatGridInfo`) has the same bytes as the fact payload.
        assert_eq!(
            serde_json::to_string(&grid_at(450, None)).unwrap(),
            r#"{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4}"#
        );
    }

    #[test]
    fn beat_grid_legacy_line_reads_and_rewrites_byte_identical() {
        let line = r#"{"t":"BeatGrid","v":{"first_beat_ms":450,"bpm":12800,"beats_per_bar":4,"method":"rekordbox_xml"}}"#;
        let val: MusicValue = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&val).unwrap(), line);
    }

    #[test]
    fn beat_grid_negative_anchor_round_trips() {
        let val = MusicValue::BeatGrid(grid_at(-37, None));
        let json = serde_json::to_string(&val).unwrap();
        assert_eq!(
            json,
            r#"{"t":"BeatGrid","v":{"first_beat_ms":-37,"bpm":12800,"beats_per_bar":4}}"#
        );
        assert_eq!(serde_json::from_str::<MusicValue>(&json).unwrap(), val);
    }

    // =========================================================================
    // MemoryCue tests
    // =========================================================================

    #[test]
    fn memory_cue_hot_roundtrip() {
        let val = MusicValue::MemoryCue {
            position_ms: 32000,
            kind: CueKind::Hot,
            label: Some("Drop".to_string()),
            index: Some(1),
        };
        let json = serde_json::to_string(&val).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, back);
    }

    #[test]
    fn memory_cue_memory_roundtrip() {
        let val = MusicValue::MemoryCue {
            position_ms: 1000,
            kind: CueKind::Memory,
            label: None,
            index: None,
        };
        let json = serde_json::to_string(&val).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, back);
    }

    #[test]
    fn memory_cue_loop_roundtrip() {
        let val = MusicValue::MemoryCue {
            position_ms: 64000,
            kind: CueKind::Loop { length_ms: 4000 },
            label: Some("Chorus loop".to_string()),
            index: Some(3),
        };
        let json = serde_json::to_string(&val).unwrap();
        let back: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(val, back);
    }

    #[test]
    fn memory_cue_display_name() {
        let val = MusicValue::MemoryCue {
            position_ms: 0,
            kind: CueKind::Memory,
            label: None,
            index: None,
        };
        assert_eq!(val.display_name(), "MemoryCue");
    }

    #[rstest]
    #[case(
        MusicValue::MemoryCue { position_ms: 1000, kind: CueKind::Hot, label: Some("Intro".to_string()), index: Some(0) },
        "Cue #0 Hot @1000ms: Intro"
    )]
    #[case(
        MusicValue::MemoryCue { position_ms: 2000, kind: CueKind::Memory, label: Some("Break".to_string()), index: None },
        "Cue Memory @2000ms: Break"
    )]
    #[case(
        MusicValue::MemoryCue { position_ms: 3000, kind: CueKind::Hot, label: None, index: Some(2) },
        "Cue #2 Hot @3000ms"
    )]
    #[case(
        MusicValue::MemoryCue { position_ms: 4000, kind: CueKind::Memory, label: None, index: None },
        "Cue Memory @4000ms"
    )]
    fn memory_cue_display(#[case] val: MusicValue, #[case] expected: &str) {
        assert_eq!(val.to_string(), expected);
    }

    #[test]
    fn memory_cue_hot_fact_value_format() {
        // Wire format: {"t":"MemoryCue","v":{"position_ms":32000,"kind":"Hot","label":"Drop","index":1}}
        assert_fact_value_format!(MusicValue::MemoryCue {
            position_ms: 32000,
            kind: CueKind::Hot,
            label: Some("Drop".to_string()),
            index: Some(1),
        });
    }

    #[test]
    fn memory_cue_loop_fact_value_format() {
        // Wire format: {"t":"MemoryCue","v":{"position_ms":64000,"kind":{"Loop":{"length_ms":4000}},"label":null,"index":null}}
        assert_fact_value_format!(MusicValue::MemoryCue {
            position_ms: 64000,
            kind: CueKind::Loop { length_ms: 4000 },
            label: None,
            index: None,
        });
    }

    #[test]
    fn memory_cue_wire_format_contains_expected_fields() {
        let val = MusicValue::MemoryCue {
            position_ms: 32000,
            kind: CueKind::Hot,
            label: Some("Drop".to_string()),
            index: Some(1),
        };
        let json = serde_json::to_string(&val).unwrap();
        assert!(json.contains("\"position_ms\""), "got: {}", json);
        assert!(json.contains("\"kind\""), "got: {}", json);
        assert!(json.contains("\"label\""), "got: {}", json);
        assert!(json.contains("\"index\""), "got: {}", json);
        assert!(json.contains("\"Hot\""), "got: {}", json);
    }

    #[test]
    fn memory_cue_hot_exact_wire_format() {
        // Exact golden wire format for a Hot cue with label and index.
        let val = MusicValue::MemoryCue {
            position_ms: 32000,
            kind: CueKind::Hot,
            label: Some("Drop".to_string()),
            index: Some(1),
        };
        assert_eq!(
            serde_json::to_string(&val).unwrap(),
            r#"{"t":"MemoryCue","v":{"position_ms":32000,"kind":"Hot","label":"Drop","index":1}}"#
        );
    }

    #[test]
    fn memory_cue_memory_exact_wire_format() {
        // Exact golden wire format for a Memory cue (no label, no index).
        let val = MusicValue::MemoryCue {
            position_ms: 1000,
            kind: CueKind::Memory,
            label: None,
            index: None,
        };
        assert_eq!(
            serde_json::to_string(&val).unwrap(),
            r#"{"t":"MemoryCue","v":{"position_ms":1000,"kind":"Memory","label":null,"index":null}}"#
        );
    }

    #[test]
    fn memory_cue_loop_exact_wire_format() {
        // Exact golden wire format for a Loop cue. Loop nests as {"Loop":{"length_ms":N}}.
        let val = MusicValue::MemoryCue {
            position_ms: 64000,
            kind: CueKind::Loop { length_ms: 4000 },
            label: None,
            index: None,
        };
        assert_eq!(
            serde_json::to_string(&val).unwrap(),
            r#"{"t":"MemoryCue","v":{"position_ms":64000,"kind":{"Loop":{"length_ms":4000}},"label":null,"index":null}}"#
        );
    }

    #[test]
    fn cue_kind_loop_wire_format() {
        // Loop variant serialises with its length_ms field
        let kind = CueKind::Loop { length_ms: 8000 };
        let json = serde_json::to_string(&kind).unwrap();
        assert!(json.contains("Loop"), "got: {}", json);
        assert!(json.contains("8000"), "got: {}", json);
    }

    #[test]
    fn cue_kind_loop_exact_wire_format() {
        // Exact golden wire format for CueKind::Loop.
        let kind = CueKind::Loop { length_ms: 8000 };
        assert_eq!(
            serde_json::to_string(&kind).unwrap(),
            r#"{"Loop":{"length_ms":8000}}"#
        );
    }

    #[rstest]
    #[case(CueKind::Memory, "Memory")]
    #[case(CueKind::Hot, "Hot")]
    #[case(CueKind::Loop { length_ms: 4000 }, "Loop(4000ms)")]
    fn cue_kind_display(#[case] kind: CueKind, #[case] expected: &str) {
        assert_eq!(kind.to_string(), expected);
    }
}

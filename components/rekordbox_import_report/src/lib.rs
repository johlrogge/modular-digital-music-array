//! What a rekordbox import did, or with a dry run would do, as data (ADR-057 amendment
//! 2026-12-10, "the import reports data, not text").
//!
//! Only types, with serde and nothing else: the import (`rekordbox_import`) fills an
//! [`ImportReport`], one wording (`rekordbox_import::words`) turns it into the lines the CLI
//! prints, and a host that wants something else (the node's job status, a page of the
//! console) reads the same data.
//!
//! The report names rekordbox tracks by a [`TrackRef`] and library tracks by content hash; the
//! values a fact had and has are shown as text, because that is how every reader wants them.

use serde::{Deserialize, Serialize};

/// A rekordbox track, as the report names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackRef {
    /// `Artist - Title`, or the title alone when there is no artist.
    pub who: String,
    /// The artist, when the track has one. A report from before this field has none (and
    /// `who` says it).
    #[serde(default)]
    pub artist: Option<String>,
    /// The title. A report from before this field has it empty (and `who` says it).
    #[serde(default)]
    pub title: String,
    /// The track's id in the collection or on the stick.
    pub rekordbox_id: u32,
    /// The decoded path of its audio file.
    pub location: String,
}

/// What an import takes in (ADR-057 amendment 2026-12-10, "Selection"): which playlists, which
/// orphaned tracks, which single tracks are left out, and which optional kinds of fact. Tracks
/// are visited in selection order. The default is everything but audio, which a planner turns on
/// only when the stick has tracks the library lacks.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SelectionWire", into = "SelectionWire")]
pub struct Selection {
    pub playlists: PlaylistSelection,
    pub orphaned: Orphaned,
    /// What is imported: the optional kinds of an import, or only the beat grids.
    pub mode: Mode,
    /// Tracks left out by their rekordbox ids (ADR-057 amendment 2026-12-15): never visited, so
    /// no audio is copied and no fact written, whether orphan or in a playlist. A chosen playlist
    /// that lists one keeps its place as a `# missing: … (excluded; …)` line. Written only when
    /// there are some, so a selection without them is what it was.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<u32>,
    /// Check the tracks that are probably in the library too (ADR-057 amendment 2026-12-15): a
    /// track whose metadata matches one library track and whose file weighs what that track's
    /// audio would is skipped unread unless this is set; with it, its file is read and compared
    /// like any other. Written only when set, so a selection without it is what it was.
    pub verify_probable: bool,
}

impl Selection {
    /// Whether the track with this rekordbox id is left out.
    pub fn excludes(&self, rekordbox_id: u32) -> bool {
        self.exclude.contains(&rekordbox_id)
    }

    /// The kinds this selection applies: the import's own, none for a grids-only re-read.
    pub fn kinds(&self) -> Kinds {
        self.mode.kinds()
    }

    /// Change the import kinds with `edit`: a grids-only selection becomes an import of the
    /// default kinds first.
    pub fn edit_import_kinds(&mut self, edit: impl FnOnce(&mut Kinds)) {
        let mut kinds = match self.mode {
            Mode::Import(kinds) => kinds,
            Mode::GridsOnly => Kinds::default(),
        };
        edit(&mut kinds);
        self.mode = Mode::Import(kinds);
    }
}

/// What a selection imports (ADR-069 §7): the optional kinds of an import (BPM, key and beat grid
/// always), or only the beat grids of the tracks the library has, which reads no audio and
/// writes nothing else. One or the other, so a grids-only selection with cues, playlists or
/// energy on cannot be said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Import(Kinds),
    GridsOnly,
}

impl Default for Mode {
    fn default() -> Self {
        Self::Import(Kinds::default())
    }
}

impl Mode {
    /// The kinds applied: none of the optional ones for a grids-only re-read.
    pub fn kinds(&self) -> Kinds {
        match self {
            Self::Import(kinds) => *kinds,
            Self::GridsOnly => Kinds {
                playlists: false,
                cues: false,
                energy: false,
                metadata: false,
                audio: false,
            },
        }
    }

    pub fn is_grids_only(&self) -> bool {
        matches!(self, Self::GridsOnly)
    }

    /// Whether this mode imports `section`: the beat grid always; BPM and key as an import.
    pub fn includes(&self, section: Section) -> bool {
        match self {
            Self::Import(kinds) => kinds.includes(section),
            Self::GridsOnly => section == Section::BeatGrid,
        }
    }
}

/// A selection on the wire: the import's `kinds` as ever (an older node reads them), and `mode`
/// only to say `grids_only`. A selection without either is the import it was; one that says
/// `grids_only` is that, whatever kinds it carries.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct SelectionWire {
    playlists: PlaylistSelection,
    orphaned: Orphaned,
    #[serde(skip_serializing_if = "Option::is_none")]
    kinds: Option<Kinds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<GridsOnlyTag>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    exclude: Vec<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    verify_probable: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum GridsOnlyTag {
    GridsOnly,
}

impl Default for SelectionWire {
    fn default() -> Self {
        Selection::default().into()
    }
}

impl From<SelectionWire> for Selection {
    fn from(wire: SelectionWire) -> Self {
        Self {
            playlists: wire.playlists,
            orphaned: wire.orphaned,
            mode: match wire.mode {
                Some(GridsOnlyTag::GridsOnly) => Mode::GridsOnly,
                None => Mode::Import(wire.kinds.unwrap_or_default()),
            },
            exclude: wire.exclude,
            verify_probable: wire.verify_probable,
        }
    }
}

impl From<Selection> for SelectionWire {
    fn from(selection: Selection) -> Self {
        // A grids-only selection still says its kinds, every one off: a node that predates the
        // mode ignores `mode` and applies those (BPM, key and grid are always applied, but never
        // audio, cues, playlists, energy or metadata).
        let (kinds, mode) = match selection.mode {
            Mode::Import(kinds) => (Some(kinds), None),
            Mode::GridsOnly => (Some(Mode::GridsOnly.kinds()), Some(GridsOnlyTag::GridsOnly)),
        };
        Self {
            playlists: selection.playlists,
            orphaned: selection.orphaned,
            kinds,
            mode,
            exclude: selection.exclude,
            verify_probable: selection.verify_probable,
        }
    }
}

/// A playlist of a collection, by its path: the folder names from the top down to the
/// playlist, its own name last (`["Sets", "2026", "Warm"]`).
///
/// Rekordbox playlist names are not unique across folders, so a selection never names
/// playlists by name alone. The path is the identity the source-neutral model carries
/// (`rekordbox_xml::RekordboxPlaylist::path`), the same for a stick and for XML. A host that
/// takes names resolves them first (`rekordbox_import::resolve_playlist_names`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlaylistId(pub Vec<String>);

impl PlaylistId {
    /// The playlist at the top level called `name`, or the path `parts`.
    pub fn new<S: Into<String>>(parts: impl IntoIterator<Item = S>) -> Self {
        Self(parts.into_iter().map(Into::into).collect())
    }
}

impl std::fmt::Display for PlaylistId {
    /// `Sets/2026/Warm`
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("/"))
    }
}

/// Which playlists are imported, and in which order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistSelection {
    /// Every playlist; the ones in `first` (the "fast lane") come first, in that order, then
    /// the rest in collection order.
    All {
        #[serde(default)]
        first: Vec<PlaylistId>,
    },
    /// Only these playlists, in that order.
    Only(Vec<PlaylistId>),
}

impl Default for PlaylistSelection {
    fn default() -> Self {
        Self::All { first: Vec::new() }
    }
}

/// Which orphaned tracks (tracks in no playlist) are imported.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orphaned {
    #[default]
    All,
    None,
    /// Only the orphaned tracks with these rekordbox ids. An id that is not an orphan (it is in
    /// a playlist, or is no track of the collection) is ignored.
    Only(Vec<u32>),
}

/// The optional kinds of an import. BPM, key and beat grid are not optional on a stick:
/// rekordbox is the master for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kinds {
    pub playlists: bool,
    pub cues: bool,
    pub energy: bool,
    /// The tags and `rekordbox.*` facts of a track (ADR-057, ADR-063): written when they differ
    /// from the library's, in the stick's form. Never clears a value.
    pub metadata: bool,
    /// Whether the audio the library lacks comes along.
    pub audio: bool,
}

impl Kinds {
    /// Whether a selection of these kinds imports `section`. BPM, key and beat grid always.
    pub fn includes(&self, section: Section) -> bool {
        match section {
            Section::Bpm | Section::Key | Section::BeatGrid => true,
            Section::Cue => self.cues,
            Section::Energy => self.energy,
            Section::Metadata => self.metadata,
        }
    }
}

impl Default for Kinds {
    fn default() -> Self {
        Self {
            playlists: true,
            cues: true,
            energy: true,
            metadata: true,
            audio: false,
        }
    }
}

/// Everything an import did (or, with `dry_run`, would do).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub dry_run: bool,
    /// What the node said of each file of a stick; none for an XML import.
    pub buckets: Option<Buckets>,
    pub matches: MatchCounts,
    /// The tracks that did not match cleanly, or whose grids disagree.
    pub problems: Vec<Problem>,
    /// The `--report` file, when one was written.
    pub tsv: Option<TsvReport>,
    pub playlists: PlaylistReport,
    /// The tallies of `--enrich`; none without it.
    pub facts: Option<FactTallies>,
    /// Every fact the import wrote, retracted or kept, one entry each, in the order
    /// the matched tracks were visited.
    pub changes: Vec<Change>,
    /// Ratings that disagree with a local energy: MDMA's is kept.
    pub energy_conflicts: Vec<EnergyConflict>,
    pub warnings: Vec<Warning>,
    /// The grids-only re-read: one row per track (ADR-069 §7). Empty for every other import.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grid_rows: Vec<GridRow>,
}

/// What the grids-only re-read of a stick found of one track: the case, and what it is to the
/// grid the library holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridVerdict {
    /// The library's rekordbox grid is the stick's at legacy precision: the exact one replaces
    /// it (written).
    FinerPrecision,
    /// The library had no grid, and the stick's constant grid is written.
    New,
    /// The library already has the stick's grid.
    Unchanged,
    /// The stick's tempo is variable: no grid is written.
    NowVariable,
    /// No library track is definitively this one (or none whose file is probably it, for a
    /// track without a grid): nothing is written.
    NotIdentified,
    /// The stick has no grid for the track.
    NoGridOnStick,
    /// What the library holds of the track could not be read: a failure, nothing is written.
    Unread,
    /// The library's grid is not one this copy of the track produced (it was edited, or came from
    /// another copy or source): left as it is.
    Differs,
    /// Rekordbox copies of the library track disagree: left as it is.
    Conflict,
    /// The library's rekordbox grid is the stick's but for beat 1, a whole number of bars away:
    /// bar 1 is the bar rekordbox's first beat sits in (#250), and the grid is re-read (written).
    /// Its beats, and so the cues on them, stay.
    BarOne,
}

impl GridVerdict {
    /// Whether the re-read writes the stick's grid for a track in this case.
    pub fn writes(self) -> bool {
        matches!(self, Self::FinerPrecision | Self::New | Self::BarOne)
    }
}

/// A grid as a row of the grids-only report shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridView {
    /// The tempo with 4 decimals (`81.2166`).
    pub bpm: String,
    /// The first downbeat, in ms.
    pub first_downbeat_ms: i64,
    /// Whether the grid says its anchor and tempo finely (ADR-069 §3).
    pub fine: bool,
}

/// One row of the grids-only report: a track, the case, the old and the new grid, how far the
/// beats move, whether a user grid is left alone, and how far the cues on beats move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridRow {
    pub track: TrackRef,
    pub verdict: GridVerdict,
    /// The library's rekordbox grid.
    pub old: Option<GridView>,
    /// The stick's grid.
    pub new: Option<GridView>,
    /// The largest distance, in ms, between a beat of the old grid and the same beat of the new,
    /// over the track's duration; none without both grids.
    pub drift_ms: Option<i64>,
    /// The track has a grid of the user's, which is left as it is.
    pub user_grid: bool,
    /// The cues the library holds on beats (CueOnBeat) for the track.
    pub cues_on_beat: usize,
    /// The largest distance, in ms, a cue on a beat moves when the grid is replaced.
    pub cue_shift_ms: i64,
    /// How far the stick's beat numbering is from the shown grid's, when the import counts the
    /// two the same grid (bar phase, ADR-059 §7; #250, bar phase (a)). Measured for
    /// `FinerPrecision` and `Unchanged` rows alike, but only a `FinerPrecision` row is written:
    /// there every user cue on a beat (`CueOnBeat`) moves by it. An `Unchanged` row writes
    /// nothing, so nothing moves; its shift says the stick numbers the beats differently. None
    /// when the grids are not the same or one is missing; zero when the numbering agrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_base_shift: Option<BeatBaseShift>,
    /// The user's cues on beats (`CueOnBeat`) the library shows for the track: the ones a
    /// written beat base shift moves. None when unknown: the library (or a gateway between)
    /// predates the count, or the track could not be read. Never a guessed zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_cues_on_beat: Option<usize>,
    /// What else is worth knowing of the grid: copies of the track merged ("2 copies within
    /// 2 ms, kept #451"), a tempo the beats decided far from the stated one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A beat base shift of a grids-only row: the beats every lattice index moves, and the bar they
/// are counted in, so a reader can say whole bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeatBaseShift {
    /// Beats later (earlier when negative) a cue on a beat would show.
    pub beats: i64,
    /// The beats in a bar of the grid.
    pub beats_per_bar: u8,
}

/// How the files of a stick resolved.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Buckets {
    /// Tracks on the stick, matched or not, skipped or not.
    pub total: usize,
    /// The node has the file, by the tier that found it (the tier's name).
    pub same_file: Vec<SameFile>,
    /// Not the node's file, but matched by metadata to another file of the library.
    pub different_file: Vec<TrackRef>,
    /// Deleted or purged on the node: neither matched nor uploaded.
    pub skipped: Vec<Skipped>,
    /// New by hash and nothing in the library matched by metadata.
    pub not_in_library: usize,
}

/// What a plan can say of the audio of a selection before any file is read: from the stick's
/// listing, the hash cache and the library's metadata only (ADR-057, the identity ladder's L0).
/// An estimate: the reads that follow settle it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanEstimate {
    /// Tracks the library very likely has already.
    pub likely_in_library: usize,
    /// Tracks whose audio would come along, and their bytes on the stick.
    pub to_bring_in: usize,
    pub bytes: u64,
    /// Tracks several library tracks match: not copied.
    pub ambiguous: usize,
    /// Tracks with no file on the stick, or an empty one.
    pub broken: usize,
    /// Tracks the node deleted or purged: left out.
    pub skipped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SameFile {
    /// How the file was found, as the matcher names it (`same file (content)`).
    pub tier: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub track: TrackRef,
    pub why: SkipKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipKind {
    Deleted,
    /// Purged, or the file of a purged track (it would bring it back).
    Purged,
}

/// Where a track of a stick stands against the library: the one bucket list of the identity
/// ladder (ADR-057), as the plan pages and counts name it.
///
/// A name this version does not know, written by a newer one (a plain string or a kind that
/// carries data), reads as `Unknown`, so an older reader still reads the plan; this version
/// never writes it for a bucket it has. The old wire names `different_file` (now `same_track`)
/// and `not_in_library` (now `new`) still read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", from = "BucketKindWire")]
pub enum BucketKind {
    /// The node has the file (or the original it was converted from).
    SameFile,
    /// The node has the same audio under other bytes.
    SameAudio,
    /// New by every hash, but matched by metadata to a library track: applied, not copied.
    SameTrack,
    /// The library has nothing like it: its audio is new.
    New,
    /// Purged on the node, and the stick has the purged track's own file: copying restores it.
    Restore,
    /// Deleted or purged on the node: neither matched nor copied.
    Skipped(SkipKind),
    /// New by every hash, and several library tracks match by metadata: not copied.
    Ambiguous,
    /// No file on the stick, an empty or unreadable one, or one that is not its hash.
    Broken,
    /// A bucket of a newer version that this one does not know.
    Unknown,
}

/// What [`BucketKind`] reads: the buckets this version knows, or anything else.
#[derive(Deserialize)]
#[serde(untagged)]
enum BucketKindWire {
    Known(KnownBucket),
    Other(serde::de::IgnoredAny),
}

/// The buckets on the wire; the names are those of [`BucketKind`], with the old ones as aliases.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum KnownBucket {
    SameFile,
    SameAudio,
    #[serde(alias = "different_file")]
    SameTrack,
    #[serde(alias = "not_in_library")]
    New,
    Restore,
    Skipped(SkipKind),
    Ambiguous,
    Broken,
}

impl From<BucketKindWire> for BucketKind {
    fn from(wire: BucketKindWire) -> Self {
        match wire {
            BucketKindWire::Known(known) => match known {
                KnownBucket::SameFile => Self::SameFile,
                KnownBucket::SameAudio => Self::SameAudio,
                KnownBucket::SameTrack => Self::SameTrack,
                KnownBucket::New => Self::New,
                KnownBucket::Restore => Self::Restore,
                KnownBucket::Skipped(skip) => Self::Skipped(skip),
                KnownBucket::Ambiguous => Self::Ambiguous,
                KnownBucket::Broken => Self::Broken,
            },
            BucketKindWire::Other(_) => Self::Unknown,
        }
    }
}

/// How many collection tracks are in each class of the match.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchCounts {
    /// Definitive and weak matches: what is written to playlists and enriched.
    pub matched: usize,
    pub ambiguous: usize,
    pub unmatched: usize,
    pub weak: usize,
    pub shared: usize,
    pub variable_tempos: usize,
    pub grid_conflicts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Problem {
    Unmatched {
        track: TrackRef,
    },
    Ambiguous {
        track: TrackRef,
        /// The content hashes of the candidates.
        candidates: Vec<String>,
    },
    /// The library has the track, with another duration: a probable other version. It is
    /// still written to playlists.
    Weak {
        track: TrackRef,
        reason: String,
        library: String,
    },
    /// Several rekordbox tracks matched the same library track.
    Shared {
        track: TrackRef,
        reason: String,
        library: String,
    },
    /// Rekordbox copies of one library track disagree on the grid.
    GridConflict {
        track: TrackRef,
    },
    /// Several TEMPO anchors that the first anchor's grid does not reproduce: no grid is
    /// imported.
    VariableTempo {
        track: TrackRef,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsvReport {
    pub path: String,
    /// Candidates whose details could not be fetched for the file.
    pub lookup_failures: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistReport {
    /// The playlists written, or with a dry run, that would be.
    pub changes: Vec<PlaylistChange>,
    /// The count line of the playlists; none when no playlist was asked for.
    pub tally: Option<PlaylistTally>,
    /// Playlists with entries that do not resolve, which the playlist states as `# missing:`
    /// lines.
    pub unresolved: Vec<UnresolvedEntries>,
    /// Several rekordbox playlists that become one MDMA playlist.
    pub collisions: Vec<NameCollision>,
    /// Playlists not written, and why.
    pub skipped: Vec<SkippedPlaylist>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistChange {
    /// The MDMA playlist's name.
    pub name: String,
    /// The rekordbox playlist it comes from; none for `--playlist`.
    pub from: Option<String>,
    pub tracks: usize,
    /// It replaces a playlist of the same name. Known after a real write only: none for a
    /// dry run.
    pub replaces: Option<bool>,
    /// Entries written as `# missing:` comment lines, at their position. Reports from before
    /// the comment lines called this `dropped` (entries that did not make it): the same entries.
    #[serde(default, alias = "dropped")]
    pub missing: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistTally {
    pub written: usize,
    pub replaced: usize,
    pub skipped: usize,
    pub failed: usize,
}

/// Why a playlist entry does not resolve to a library track. The one reason enum: the line a
/// playlist carries and the lines of the report both word it (`rekordbox_import::words`).
///
/// The broken kinds (`Empty` and below) are the ones a file can be in: ADR-057 amendment
/// 2026-12-14. A reason this version does not know, written by a newer one (a plain string
/// or a kind that carries data), reads as `Unknown`, so an older reader still reads the
/// report. Writing it is by name; `Unknown` is never written by this version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", from = "MissingReasonWire")]
pub enum MissingReason {
    /// The library has no such track.
    NotInLibrary,
    /// Several library tracks match.
    Ambiguous,
    /// The source has no track for the entry (XML: not in the collection; stick: no file).
    Absent,
    /// Deleted on the node.
    Deleted,
    /// Purged on the node.
    Purged,
    /// The file is there but has no bytes.
    Empty,
    /// The file could not be read.
    Unreadable,
    /// The node refused the file; the kind is the node's own word for why.
    Refused(String),
    /// The file could not be converted.
    ConversionFailed,
    /// The file's bytes are not the hash it was sent as.
    HashMismatch,
    /// The person left the track out of the import (`Selection::exclude`).
    Excluded,
    /// A reason a newer version wrote that this one does not know.
    Unknown,
}

/// What [`MissingReason`] reads: the reasons this version knows, or anything else.
#[derive(Deserialize)]
#[serde(untagged)]
enum MissingReasonWire {
    Known(KnownReason),
    Other(serde::de::IgnoredAny),
}

/// The reasons on the wire; the names are those of [`MissingReason`].
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum KnownReason {
    NotInLibrary,
    Ambiguous,
    Absent,
    Deleted,
    Purged,
    Empty,
    Unreadable,
    Refused(String),
    ConversionFailed,
    HashMismatch,
    Excluded,
}

impl From<MissingReasonWire> for MissingReason {
    fn from(wire: MissingReasonWire) -> Self {
        match wire {
            MissingReasonWire::Known(known) => match known {
                KnownReason::NotInLibrary => Self::NotInLibrary,
                KnownReason::Ambiguous => Self::Ambiguous,
                KnownReason::Absent => Self::Absent,
                KnownReason::Deleted => Self::Deleted,
                KnownReason::Purged => Self::Purged,
                KnownReason::Empty => Self::Empty,
                KnownReason::Unreadable => Self::Unreadable,
                KnownReason::Refused(kind) => Self::Refused(kind),
                KnownReason::ConversionFailed => Self::ConversionFailed,
                KnownReason::HashMismatch => Self::HashMismatch,
                KnownReason::Excluded => Self::Excluded,
            },
            MissingReasonWire::Other(_) => Self::Unknown,
        }
    }
}

impl From<SkipKind> for MissingReason {
    fn from(skip: SkipKind) -> Self {
        match skip {
            SkipKind::Deleted => Self::Deleted,
            SkipKind::Purged => Self::Purged,
        }
    }
}

/// A playlist entry that does not resolve, as the report names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingEntry {
    /// `Artist - Title`, or `rekordbox track <id>` when the source has no row for the entry.
    pub who: String,
    pub reason: MissingReason,
}

/// The entries of one playlist that do not resolve. Every entry is a library track or one of
/// `missing`: `resolved + missing.len() == total`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedEntries {
    pub playlist: String,
    pub total: usize,
    pub resolved: usize,
    pub missing: Vec<MissingEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameCollision {
    pub name: String,
    pub playlists: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedPlaylist {
    pub playlist: String,
    pub reason: String,
}

/// What the import did for one kind of fact. Every fact it acts on lands in exactly one
/// of the five; a track with no such fact is in none.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactTally {
    /// Written (retracted, for a grid that was only the first anchor).
    pub applied: usize,
    /// Already what the library shows, or already written for another copy of the track.
    pub unchanged: usize,
    /// The rekordbox copies disagree: the library is left as it is.
    pub kept_local: usize,
    /// A grid edited in MDMA after the last import: MDMA's stays.
    pub kept_mdma_edit: usize,
    /// A value that does not parse, or that the library would not read or accept.
    pub failed: usize,
    /// A dry run could not tell whether a retract would find its fact (a grid stored without
    /// a method, which may be another source's): see [`ChangeAction::RetractIfImported`].
    pub unknown_source: usize,
    /// Of `unchanged`, the grids whose bar 1 is not rekordbox's and is left so, because the
    /// library numbers their beats from another beat 0 and a re-read would move the cues on
    /// them (#250, #304). Reports from before it have none.
    #[serde(default)]
    pub bar_one_late: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnergyTally {
    pub applied: usize,
    pub cleared: usize,
    pub kept_local: usize,
    pub unchanged: usize,
    pub failed: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactTallies {
    pub bpm: FactTally,
    pub key: FactTally,
    pub beat_grid: FactTally,
    pub cues: FactTally,
    pub energy: EnergyTally,
    /// Every metadata field (tags and `rekordbox.*` service facts) together: one count per
    /// field of a track. Reports from before the metadata kind have none.
    #[serde(default)]
    pub metadata: FactTally,
}

impl FactTallies {
    /// The tally of `section`; none for energy, which counts in an [`EnergyTally`].
    pub fn tally_mut(&mut self, section: Section) -> Option<&mut FactTally> {
        match section {
            Section::Bpm => Some(&mut self.bpm),
            Section::Key => Some(&mut self.key),
            Section::BeatGrid => Some(&mut self.beat_grid),
            Section::Cue => Some(&mut self.cues),
            Section::Metadata => Some(&mut self.metadata),
            Section::Energy => None,
        }
    }

    /// The facts written to the library by BPM, key, grid, cues and metadata: what the user
    /// sees change (energy has its own line).
    pub fn applied(&self) -> usize {
        self.bpm.applied
            + self.key.applied
            + self.beat_grid.applied
            + self.cues.applied
            + self.metadata.applied
    }
}

/// The part of an import a kind of fact belongs to: what a selection turns on ([`Kinds`]), what
/// is counted together ([`FactTallies`]) and what is paged together. Every metadata field is
/// one section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Bpm,
    Key,
    BeatGrid,
    Cue,
    Energy,
    Metadata,
}

/// A field of the metadata kind (ADR-057, ADR-063): the tags the library has a family for,
/// then the ones kept as `rekordbox.<name>` service facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetadataField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    TrackNumber,
    DiscNumber,
    Year,
    Genre,
    Label,
    Comment,
    Isrc,
    Composer,
    Remixer,
    OriginalArtist,
    Lyricist,
    MixName,
    Colour,
    Message,
    ReleaseDate,
    /// The rekordbox My Tags, as one sorted list (stick only).
    MyTags,
    /// A field of a newer node this build does not know: what an unknown kind reads as, so a
    /// report or a page of a newer node still reads. Written as `unknown`; never produced here.
    Unknown,
}

impl MetadataField {
    /// Every field an import compares, in report order.
    pub const ALL: [MetadataField; 20] = [
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::AlbumArtist,
        Self::TrackNumber,
        Self::DiscNumber,
        Self::Year,
        Self::Genre,
        Self::Label,
        Self::Comment,
        Self::Isrc,
        Self::Composer,
        Self::Remixer,
        Self::OriginalArtist,
        Self::Lyricist,
        Self::MixName,
        Self::Colour,
        Self::Message,
        Self::ReleaseDate,
        Self::MyTags,
    ];

    /// The field's name on the wire (`album_artist`).
    pub fn wire(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::AlbumArtist => "album_artist",
            Self::TrackNumber => "track_number",
            Self::DiscNumber => "disc_number",
            Self::Year => "year",
            Self::Genre => "genre",
            Self::Label => "label",
            Self::Comment => "comment",
            Self::Isrc => "isrc",
            Self::Composer => "composer",
            Self::Remixer => "remixer",
            Self::OriginalArtist => "original_artist",
            Self::Lyricist => "lyricist",
            Self::MixName => "mix_name",
            Self::Colour => "colour",
            Self::Message => "message",
            Self::ReleaseDate => "release_date",
            Self::MyTags => "my_tags",
            Self::Unknown => "unknown",
        }
    }

    /// The name of the field in a line of the report (`Album artist`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Artist => "Artist",
            Self::Album => "Album",
            Self::AlbumArtist => "Album artist",
            Self::TrackNumber => "Track number",
            Self::DiscNumber => "Disc number",
            Self::Year => "Year",
            Self::Genre => "Genre",
            Self::Label => "Label",
            Self::Comment => "Comment",
            Self::Isrc => "ISRC",
            Self::Composer => "Composer",
            Self::Remixer => "Remixer",
            Self::OriginalArtist => "Original artist",
            Self::Lyricist => "Lyricist",
            Self::MixName => "Mix name",
            Self::Colour => "Colour",
            Self::Message => "Message",
            Self::ReleaseDate => "Release date",
            Self::MyTags => "My Tags",
            Self::Unknown => "a newer field",
        }
    }
}

/// A kind of fact an import writes, retracts or keeps: the one kind type of the report.
///
/// On the wire it is one flat snake_case name (`"bpm"`, `"beat_grid"`, `"title"`), so a
/// metadata field reads like any other kind. A name this build does not know reads as
/// [`MetadataField::Unknown`]: a newer node's field never breaks an older reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FactKind {
    Bpm,
    Key,
    BeatGrid,
    Cue,
    Energy,
    Metadata(MetadataField),
}

impl FactKind {
    /// The section the kind is selected, counted and paged in.
    pub fn section(self) -> Section {
        match self {
            Self::Bpm => Section::Bpm,
            Self::Key => Section::Key,
            Self::BeatGrid => Section::BeatGrid,
            Self::Cue => Section::Cue,
            Self::Energy => Section::Energy,
            Self::Metadata(_) => Section::Metadata,
        }
    }

    /// The kind's name on the wire.
    pub fn wire(self) -> &'static str {
        match self {
            Self::Bpm => "bpm",
            Self::Key => "key",
            Self::BeatGrid => "beat_grid",
            Self::Cue => "cue",
            Self::Energy => "energy",
            Self::Metadata(field) => field.wire(),
        }
    }

    /// The kind named `wire`; an unknown name is a newer node's field.
    pub fn from_wire(wire: &str) -> Self {
        match wire {
            "bpm" => Self::Bpm,
            "key" => Self::Key,
            "beat_grid" => Self::BeatGrid,
            "cue" => Self::Cue,
            "energy" => Self::Energy,
            other => Self::Metadata(
                MetadataField::ALL
                    .into_iter()
                    .find(|field| field.wire() == other)
                    .unwrap_or(MetadataField::Unknown),
            ),
        }
    }

    /// The name of the kind in a line of the report.
    pub fn name(self) -> &'static str {
        match self {
            Self::Bpm => "BPM",
            Self::Key => "Key",
            Self::BeatGrid => "BeatGrid",
            Self::Cue => "MemoryCue",
            Self::Energy => "Energy",
            Self::Metadata(field) => field.name(),
        }
    }
}

impl Serialize for FactKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.wire())
    }
}

impl<'de> Deserialize<'de> for FactKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = std::borrow::Cow::<str>::deserialize(deserializer)?;
        Ok(Self::from_wire(&wire))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    /// Asserted (a dry run: would be).
    Write,
    /// Retracted: the old value goes and nothing replaces it.
    Retract,
    /// A dry run only: the value is retracted if a rekordbox import wrote it, and the import
    /// cannot tell (the stored grid has no method, so it may be another source's). The
    /// real run decides.
    RetractIfImported,
    /// MDMA's value stays, to be exported to rekordbox.
    KeptMdma,
    /// The rekordbox copies disagree: nothing is written.
    Conflict,
}

/// Why a grid is replaced, kept or retracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeWhy {
    /// The library had no grid.
    NoGrid,
    EditedInRekordbox,
    /// No earlier import is on record: rekordbox is the source of truth.
    SourceOfTruth,
    /// Edited in both since the last import: rekordbox's is taken.
    EditedInBoth,
    EditedInMdma,
    /// Variable tempo: the library's grid was only the first anchor.
    VariableTempo,
    /// The grid was the stick's at legacy precision: the exact grid replaces it (ADR-069). Not
    /// an edit in rekordbox.
    PrecisionUpgrade,
    /// The library's rekordbox grid differed only in beat 1, by whole bars: bar 1 is re-read as
    /// the bar rekordbox's first beat sits in (#250). Not an edit in rekordbox.
    BarOne,
    /// `copies` rekordbox tracks of one library track state different grids (or, for a
    /// metadata field, different values of it).
    CopiesDisagree {
        copies: usize,
    },
}

/// One fact the import writes, retracts or keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// A beat grid, with how it was obtained and why it is replaced, kept or retracted.
    Grid {
        track: TrackRef,
        /// The library track the fact is for.
        entity: String,
        action: ChangeAction,
        /// What the library had, as text; none when it had nothing.
        old: Option<String>,
        /// What rekordbox has, as text.
        new: Option<String>,
        /// How the input obtained the grid (`rekordbox xml`).
        via: Option<String>,
        why: ChangeWhy,
    },
    /// A plain value: any kind but a grid.
    Value {
        track: TrackRef,
        entity: String,
        kind: FactKind,
        action: ChangeAction,
        old: Option<String>,
        new: Option<String>,
        /// Why nothing is written, for a [`ChangeAction::Conflict`] of a metadata field
        /// ([`ChangeWhy::CopiesDisagree`]); none otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<ChangeWhy>,
    },
}

impl Change {
    pub fn track(&self) -> &TrackRef {
        match self {
            Self::Grid { track, .. } | Self::Value { track, .. } => track,
        }
    }

    pub fn action(&self) -> ChangeAction {
        match self {
            Self::Grid { action, .. } | Self::Value { action, .. } => *action,
        }
    }

    pub fn kind(&self) -> FactKind {
        match self {
            Self::Grid { .. } => FactKind::BeatGrid,
            Self::Value { kind, .. } => *kind,
        }
    }

    /// The library track the change is for.
    pub fn entity(&self) -> &str {
        match self {
            Self::Grid { entity, .. } | Self::Value { entity, .. } => entity,
        }
    }

    /// Is this a library track's cues left alone because the user adopted them (#250 C4): its
    /// cues, MDMA's kept? One per library track; what the count of them is made from.
    pub fn keeps_adopted_cues(&self) -> bool {
        self.kind() == FactKind::Cue && self.action() == ChangeAction::KeptMdma
    }
}

/// A rating that differs from a local energy that changed too: MDMA's is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnergyConflict {
    pub track: TrackRef,
    /// MDMA's energy, 1 to 10; none when the conflict is between rekordbox copies of one
    /// library track that rate it differently (then `ours_stars` is the first copy's).
    pub ours: Option<u8>,
    /// MDMA's energy as stars (`4★`).
    pub ours_stars: String,
    /// Rekordbox's rating as stars.
    pub theirs: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    /// The rekordbox track, when the warning is about one.
    pub track: Option<TrackRef>,
    pub kind: WarningKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WarningKind {
    /// Something a stick reader could not read or left out.
    StickRead {
        text: String,
    },
    /// A playlist name changed by sanitising.
    PlaylistNameChanged {
        note: String,
    },
    PlaylistWriteFailed {
        playlist: String,
        error: String,
    },
    FactWriteFailed {
        fact: FactKind,
        error: String,
    },
    /// A retract failed. `before_write`: it was the retract of the value a write supersedes,
    /// so the write was not made.
    FactRetractFailed {
        fact: FactKind,
        error: String,
        before_write: bool,
    },
    BpmUnusable {
        bpm: String,
        error: String,
    },
    KeyNotUnderstood {
        key: String,
    },
    EnergyReadFailed {
        error: String,
    },
    /// What the library has of a track now could not be read, so nothing of `section` that
    /// needs it was compared or written (for metadata: the `rekordbox.*` fields, or with the
    /// track itself unread, every field).
    FactReadFailed {
        section: Section,
        error: String,
    },
    EnergyWriteFailed {
        error: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn t(who: &str) -> TrackRef {
        TrackRef {
            who: who.into(),
            artist: None,
            title: who.into(),
            rekordbox_id: 7,
            location: "/music/a.mp3".into(),
        }
    }

    fn full_report() -> ImportReport {
        ImportReport {
            dry_run: true,
            buckets: Some(Buckets {
                total: 5,
                same_file: vec![SameFile {
                    tier: "same file (content)".into(),
                    count: 1,
                }],
                different_file: vec![t("Artist - Other")],
                skipped: vec![
                    Skipped {
                        track: t("Artist - Gone"),
                        why: SkipKind::Deleted,
                    },
                    Skipped {
                        track: t("Artist - Bin"),
                        why: SkipKind::Purged,
                    },
                ],
                not_in_library: 1,
            }),
            matches: MatchCounts {
                matched: 2,
                unmatched: 1,
                ..MatchCounts::default()
            },
            problems: vec![
                Problem::Unmatched { track: t("A - B") },
                Problem::Ambiguous {
                    track: t("C - D"),
                    candidates: vec!["sha256:aa".into()],
                },
                Problem::Weak {
                    track: t("W - X"),
                    reason: "duration off by 90 s".into(),
                    library: "sha256:bb".into(),
                },
                Problem::GridConflict { track: t("E - F") },
            ],
            tsv: Some(TsvReport {
                path: "report.tsv".into(),
                lookup_failures: 1,
            }),
            playlists: PlaylistReport {
                changes: vec![PlaylistChange {
                    name: "Warm-up".into(),
                    from: Some("Warm up".into()),
                    tracks: 3,
                    replaces: Some(true),
                    missing: 1,
                }],
                tally: Some(PlaylistTally {
                    written: 1,
                    replaced: 1,
                    skipped: 0,
                    failed: 0,
                }),
                unresolved: vec![UnresolvedEntries {
                    playlist: "Warm up".into(),
                    total: 4,
                    resolved: 3,
                    missing: vec![MissingEntry {
                        who: "A - B".into(),
                        reason: MissingReason::NotInLibrary,
                    }],
                }],
                collisions: vec![NameCollision {
                    name: "Warm-up".into(),
                    playlists: vec!["Warm up".into(), "Warm-up".into()],
                }],
                skipped: vec![SkippedPlaylist {
                    playlist: "///".into(),
                    reason: "name sanitizes to empty".into(),
                }],
            },
            facts: Some(FactTallies {
                bpm: FactTally {
                    applied: 1,
                    ..FactTally::default()
                },
                energy: EnergyTally {
                    cleared: 2,
                    ..EnergyTally::default()
                },
                ..FactTallies::default()
            }),
            changes: vec![
                Change::Grid {
                    track: t("A - B"),
                    entity: "sha256:aa".into(),
                    action: ChangeAction::Write,
                    old: Some("first beat 156 ms, 128.00 bpm, 4/bar".into()),
                    new: Some("first beat 0 ms, 128.00 bpm, 4/bar".into()),
                    via: Some("rekordbox xml".into()),
                    why: ChangeWhy::CopiesDisagree { copies: 2 },
                },
                Change::Value {
                    track: t("A - B"),
                    entity: "sha256:aa".into(),
                    kind: FactKind::Bpm,
                    action: ChangeAction::Write,
                    old: None,
                    new: Some("128".into()),
                    why: None,
                },
                Change::Value {
                    track: t("A - B"),
                    entity: "sha256:aa".into(),
                    kind: FactKind::Metadata(MetadataField::Artist),
                    action: ChangeAction::Conflict,
                    old: Some("A".into()),
                    new: None,
                    why: Some(ChangeWhy::CopiesDisagree { copies: 2 }),
                },
            ],
            energy_conflicts: vec![EnergyConflict {
                track: t("A - B"),
                ours: Some(7),
                ours_stars: "4★".into(),
                theirs: "2★".into(),
            }],
            warnings: vec![
                Warning {
                    track: Some(t("A - B")),
                    kind: WarningKind::KeyNotUnderstood { key: "H#".into() },
                },
                Warning {
                    track: None,
                    kind: WarningKind::StickRead {
                        text: "a track was left out".into(),
                    },
                },
            ],
            grid_rows: vec![GridRow {
                track: t("A - B"),
                verdict: GridVerdict::FinerPrecision,
                old: Some(GridView {
                    bpm: "81.2200".into(),
                    first_downbeat_ms: 520,
                    fine: false,
                }),
                new: Some(GridView {
                    bpm: "81.2166".into(),
                    first_downbeat_ms: 520,
                    fine: true,
                }),
                drift_ms: Some(11),
                user_grid: false,
                cues_on_beat: 2,
                cue_shift_ms: 3,
                beat_base_shift: Some(BeatBaseShift {
                    beats: -4,
                    beats_per_bar: 4,
                }),
                user_cues_on_beat: Some(1),
                note: None,
            }],
        }
    }

    #[test]
    fn a_report_survives_a_round_trip_through_json() {
        let report = full_report();
        let json = serde_json::to_string(&report).expect("serializes");
        let back: ImportReport = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, report);
    }

    /// Additive: a grid row from before the beat base shift decodes, with none.
    #[test]
    fn a_grid_row_from_before_the_beat_base_shift_still_decodes() {
        let old = r#"{"track":{"who":"A - B","rekordbox_id":1,"location":""},"verdict":"unchanged","old":null,"new":null,
            "drift_ms":null,"user_grid":false,"cues_on_beat":0,"cue_shift_ms":0}"#;
        let row: GridRow = serde_json::from_str(old).expect("decodes");
        assert_eq!((row.beat_base_shift, row.user_cues_on_beat), (None, None));
    }

    /// Additive: tallies from before the metadata kind decode, with no metadata counted.
    #[test]
    fn tallies_from_before_the_metadata_kind_still_decode() {
        let old = r#"{"bpm":{"applied":1,"unchanged":0,"kept_local":0,"kept_mdma_edit":0,"failed":0,"unknown_source":0},
            "key":{"applied":0,"unchanged":0,"kept_local":0,"kept_mdma_edit":0,"failed":0,"unknown_source":0},
            "beat_grid":{"applied":0,"unchanged":0,"kept_local":0,"kept_mdma_edit":0,"failed":0,"unknown_source":0},
            "cues":{"applied":0,"unchanged":0,"kept_local":0,"kept_mdma_edit":0,"failed":0,"unknown_source":0},
            "energy":{"applied":0,"cleared":0,"kept_local":0,"unchanged":0,"failed":0}}"#;
        let tallies: FactTallies = serde_json::from_str(old).expect("decodes");
        assert_eq!(tallies.metadata, FactTally::default());
        assert_eq!(tallies.applied(), 1);
    }

    /// A tally written while it counted the tracks that kept MDMA's cues (`kept_adopted`, now
    /// counted from the changes, #250 C4) still reads.
    #[test]
    fn a_tally_with_the_kept_adopted_count_still_decodes() {
        let old = r#"{"applied":0,"unchanged":0,"kept_local":0,"kept_mdma_edit":0,"failed":0,
            "unknown_source":0,"bar_one_late":0,"kept_adopted":2}"#;
        let tally: FactTally = serde_json::from_str(old).expect("decodes");
        assert_eq!(tally, FactTally::default());
    }

    #[test]
    fn every_kind_is_one_flat_snake_case_name_and_reads_back() {
        let kinds = [
            FactKind::Bpm,
            FactKind::Key,
            FactKind::BeatGrid,
            FactKind::Cue,
            FactKind::Energy,
        ]
        .into_iter()
        .chain(MetadataField::ALL.map(FactKind::Metadata));
        for kind in kinds {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.wire()));
            assert_eq!(serde_json::from_str::<FactKind>(&json).unwrap(), kind);
        }
        assert_eq!(
            serde_json::to_string(&FactKind::BeatGrid).unwrap(),
            "\"beat_grid\""
        );
        assert_eq!(
            serde_json::to_string(&FactKind::Metadata(MetadataField::OriginalArtist)).unwrap(),
            "\"original_artist\""
        );
    }

    /// A newer node's field reads as an unknown metadata field, in a change too.
    #[test]
    fn a_kind_this_build_does_not_know_reads_as_an_unknown_field() {
        assert_eq!(
            serde_json::from_str::<FactKind>("\"bpm_range\"").unwrap(),
            FactKind::Metadata(MetadataField::Unknown)
        );
        let change = r#"{"change":"value","track":{"who":"A","rekordbox_id":1,"location":"/a"},
            "entity":"sha256:aa","kind":"lyrics","action":"write","old":null,"new":"la"}"#;
        let change: Change = serde_json::from_str(change).expect("reads");
        assert_eq!(change.kind().section(), Section::Metadata);
    }

    #[test]
    fn every_metadata_field_is_in_the_metadata_section_and_the_rest_are_their_own() {
        for field in MetadataField::ALL {
            assert_eq!(FactKind::Metadata(field).section(), Section::Metadata);
        }
        assert_eq!(FactKind::BeatGrid.section(), Section::BeatGrid);
        assert_eq!(FactKind::Cue.section(), Section::Cue);
        assert_eq!(
            serde_json::to_string(&Section::BeatGrid).unwrap(),
            "\"beat_grid\""
        );
    }

    #[test]
    fn kinds_include_bpm_key_and_grid_always_and_the_rest_as_selected() {
        let none = Kinds {
            playlists: false,
            cues: false,
            energy: false,
            metadata: false,
            audio: false,
        };
        for section in [Section::Bpm, Section::Key, Section::BeatGrid] {
            assert!(none.includes(section));
        }
        for section in [Section::Cue, Section::Energy, Section::Metadata] {
            assert!(!none.includes(section));
            assert!(Kinds::default().includes(section));
        }
    }

    #[test]
    fn editing_the_import_kinds_of_a_grids_only_selection_makes_it_an_import() {
        let mut import = Selection::default();
        import.edit_import_kinds(|kinds| kinds.audio = true);
        assert!(import.kinds().audio && import.kinds().cues);
        let mut grids = Selection {
            mode: Mode::GridsOnly,
            ..Selection::default()
        };
        grids.edit_import_kinds(|kinds| kinds.audio = true);
        assert!(!grids.mode.is_grids_only());
        assert_eq!(
            grids.kinds(),
            Kinds {
                audio: true,
                ..Kinds::default()
            }
        );
    }

    /// The mode (ADR-069 §7) is one or the other: a grids-only selection carries no kinds, a
    /// selection without a mode is the import it was, and one that says `grids_only` is that
    /// whatever kinds it carries.
    #[test]
    fn a_selection_is_an_import_of_kinds_or_grids_only_and_never_both() {
        let grids = Selection {
            mode: Mode::GridsOnly,
            ..Selection::default()
        };
        let json = serde_json::to_value(&grids).unwrap();
        assert_eq!(json["mode"], serde_json::json!("grids_only"));
        // (every kind off, for a node that predates the mode and ignores it)
        assert_eq!(json["kinds"]["cues"], serde_json::json!(false), "{json}");
        assert_eq!(json["kinds"]["audio"], serde_json::json!(false), "{json}");
        let read = |json: &str| serde_json::from_str::<Selection>(json).unwrap();
        assert_eq!(read(&json.to_string()), grids);
        assert_eq!(read(r#"{"mode":"grids_only"}"#), grids);
        assert_eq!(
            read(r#"{"mode":"grids_only","kinds":{"cues":true,"audio":true}}"#),
            grids
        );
        assert!(!(grids.kinds().playlists || grids.kinds().cues || grids.kinds().audio));
        assert!(grids.mode.includes(Section::BeatGrid));
        for section in [Section::Bpm, Section::Key, Section::Cue, Section::Energy] {
            assert!(!grids.mode.includes(section), "{section:?}");
        }
        // an import says its kinds as ever (an older node reads them), and says no mode
        let import = serde_json::to_value(Selection::default()).unwrap();
        assert!(import.get("mode").is_none() && import["kinds"]["cues"] == true);
        assert_eq!(
            read(r#"{"kinds":{"audio":true}}"#).kinds(),
            Kinds {
                audio: true,
                ..Kinds::default()
            }
        );
        assert_eq!(read("{}"), Selection::default());
    }

    #[test]
    fn a_selection_survives_a_round_trip_through_json() {
        for selection in [
            Selection::default(),
            Selection {
                playlists: PlaylistSelection::All {
                    first: vec![PlaylistId::new(["Sets", "Warm"])],
                },
                orphaned: Orphaned::Only(vec![3, 9]),
                mode: Mode::Import(Kinds {
                    audio: true,
                    cues: false,
                    ..Kinds::default()
                }),
                exclude: vec![],
                verify_probable: false,
            },
            Selection {
                playlists: PlaylistSelection::Only(vec![
                    PlaylistId::new(["B"]),
                    PlaylistId::new(["Sets", "2026", "A"]),
                ]),
                orphaned: Orphaned::None,
                mode: Mode::default(),
                exclude: vec![12, 4],
                verify_probable: true,
            },
        ] {
            let json = serde_json::to_string(&selection).expect("serializes");
            let back: Selection = serde_json::from_str(&json).expect("deserializes");
            assert_eq!(back, selection, "{json}");
        }
    }

    #[test]
    fn exclude_is_written_only_when_some_tracks_are_left_out() {
        let none = serde_json::to_value(Selection::default()).unwrap();
        assert!(none.get("exclude").is_none(), "{none}");
        let some = Selection {
            exclude: vec![7, 3],
            ..Selection::default()
        };
        let json = serde_json::to_value(&some).unwrap();
        assert_eq!(json["exclude"], serde_json::json!([7, 3]));
        assert!(some.excludes(3) && some.excludes(7) && !some.excludes(4));
        // a selection from before exclusions reads as none left out
        let old = r#"{"playlists":{"all":{}},"orphaned":"all"}"#;
        assert!(serde_json::from_str::<Selection>(old)
            .unwrap()
            .exclude
            .is_empty());
    }

    #[test]
    fn verify_probable_is_written_only_when_set_and_absent_reads_as_off() {
        let off = serde_json::to_value(Selection::default()).unwrap();
        assert!(off.get("verify_probable").is_none(), "{off}");
        let on = serde_json::to_value(Selection {
            verify_probable: true,
            ..Selection::default()
        })
        .unwrap();
        assert_eq!(on["verify_probable"], serde_json::json!(true));
        let old = r#"{"playlists":{"all":{}},"orphaned":"all"}"#;
        assert!(
            !serde_json::from_str::<Selection>(old)
                .unwrap()
                .verify_probable
        );
    }

    #[test]
    fn the_default_selection_is_everything_but_audio() {
        let selection = Selection::default();
        assert_eq!(
            selection.playlists,
            PlaylistSelection::All { first: vec![] }
        );
        assert_eq!(selection.orphaned, Orphaned::All);
        assert_eq!(
            selection.kinds(),
            Kinds {
                playlists: true,
                cues: true,
                energy: true,
                metadata: true,
                audio: false,
            }
        );
        // An empty object reads as the default.
        assert_eq!(
            serde_json::from_str::<Selection>("{}").expect("reads"),
            selection
        );
    }

    #[test]
    fn a_playlist_change_without_missing_reads_as_none_missing() {
        let json = r#"{"name":"A","from":null,"tracks":1,"replaces":null,"dropped":0}"#;
        let change: PlaylistChange = serde_json::from_str(json).expect("reads");
        assert_eq!(change.missing, 0);
        // A report from before the comment lines called the same entries `dropped`.
        let old = r#"{"name":"A","from":null,"tracks":1,"replaces":null,"dropped":2}"#;
        assert_eq!(
            serde_json::from_str::<PlaylistChange>(old).unwrap().missing,
            2
        );
    }

    #[test]
    fn a_selection_names_playlists_by_a_transparent_id_and_all_needs_no_fast_lane() {
        assert_eq!(
            serde_json::to_string(&PlaylistSelection::Only(vec![PlaylistId::new([
                "Sets", "Warm"
            ])]))
            .unwrap(),
            r#"{"only":[["Sets","Warm"]]}"#
        );
        assert_eq!(PlaylistId::new(["Sets", "Warm"]).to_string(), "Sets/Warm");
        assert_eq!(
            serde_json::from_str::<PlaylistSelection>(r#"{"all":{}}"#).unwrap(),
            PlaylistSelection::default()
        );
    }

    fn round_trips<T>(value: &T)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(value).expect("serializes");
        let back: T = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(&back, value, "{json}");
    }

    #[test]
    fn every_section_has_a_snake_case_name_a_tally_and_a_selection_rule() {
        let sections = [
            (Section::Bpm, "bpm"),
            (Section::Key, "key"),
            (Section::BeatGrid, "beat_grid"),
            (Section::Cue, "cue"),
            (Section::Energy, "energy"),
            (Section::Metadata, "metadata"),
        ];
        let mut tallies = FactTallies::default();
        for (section, name) in sections {
            assert_eq!(
                serde_json::to_string(&section).unwrap(),
                format!("\"{name}\"")
            );
            round_trips(&section);
            match section {
                Section::Energy => assert!(tallies.tally_mut(section).is_none()),
                _ => tallies.tally_mut(section).expect("has a tally").applied += 1,
            }
        }
        assert_eq!(tallies.applied(), 5);
        assert_eq!(tallies.bpm.applied, 1);
        assert_eq!(tallies.key.applied, 1);
        assert_eq!(tallies.beat_grid.applied, 1);
        assert_eq!(tallies.cues.applied, 1);
        assert_eq!(tallies.metadata.applied, 1);
    }

    #[test]
    fn every_kind_has_its_section_and_report_name() {
        let kinds = [
            (FactKind::Bpm, Section::Bpm, "BPM"),
            (FactKind::Key, Section::Key, "Key"),
            (FactKind::BeatGrid, Section::BeatGrid, "BeatGrid"),
            (FactKind::Cue, Section::Cue, "MemoryCue"),
            (FactKind::Energy, Section::Energy, "Energy"),
            (
                FactKind::Metadata(MetadataField::Isrc),
                Section::Metadata,
                "ISRC",
            ),
        ];
        for (kind, section, name) in kinds {
            assert_eq!(kind.section(), section);
            assert_eq!(kind.name(), name);
            assert_eq!(FactKind::from_wire(kind.wire()), kind);
        }
    }

    #[test]
    fn every_metadata_field_has_a_distinct_wire_and_report_name() {
        let mut wires = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for field in MetadataField::ALL {
            assert!(wires.insert(field.wire()), "{field:?}");
            assert!(names.insert(field.name()), "{field:?}");
            assert_eq!(FactKind::from_wire(field.wire()), FactKind::Metadata(field));
        }
        assert_eq!(MetadataField::Unknown.wire(), "unknown");
        assert_eq!(MetadataField::Unknown.name(), "a newer field");
        assert_eq!(
            FactKind::from_wire("unknown"),
            FactKind::Metadata(MetadataField::Unknown)
        );
        assert_eq!(MetadataField::AlbumArtist.wire(), "album_artist");
        assert_eq!(MetadataField::AlbumArtist.name(), "Album artist");
    }

    #[test]
    fn a_kind_that_is_not_a_string_does_not_deserialize() {
        for json in ["1", "null", "true", "[]", "{}"] {
            assert!(serde_json::from_str::<FactKind>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn a_kind_from_a_newer_node_reads_as_an_unknown_field() {
        let expected = FactKind::Metadata(MetadataField::Unknown);
        assert_eq!(FactKind::from_wire("from_a_newer_node"), expected);
        assert_eq!(
            serde_json::from_str::<FactKind>(r#""from_a_newer_node""#).unwrap(),
            expected
        );
    }

    #[test]
    fn a_kind_with_an_escape_in_its_name_still_reads() {
        // An owned (not borrowed) string: the escape forces a copy.
        assert_eq!(
            serde_json::from_str::<FactKind>(r#""bpm""#).unwrap(),
            FactKind::Bpm
        );
    }

    #[test]
    fn a_value_change_writes_why_only_when_it_has_one() {
        let change = Change::Value {
            track: t("A"),
            entity: "sha256:aa".into(),
            kind: FactKind::Key,
            action: ChangeAction::Write,
            old: None,
            new: Some("8A".into()),
            why: None,
        };
        let json = serde_json::to_string(&change).unwrap();
        assert!(!json.contains("why"), "{json}");
        round_trips(&change);
        let change = Change::Value {
            track: t("A"),
            entity: "sha256:aa".into(),
            kind: FactKind::Key,
            action: ChangeAction::Write,
            old: None,
            new: Some("8A".into()),
            why: Some(ChangeWhy::CopiesDisagree { copies: 3 }),
        };
        let json = serde_json::to_string(&change).unwrap();
        assert!(json.contains(r#""why":{"kind":"copies_disagree","copies":3}"#));
        round_trips(&change);
    }

    #[test]
    fn a_change_names_its_track_action_and_kind() {
        let grid = Change::Grid {
            track: t("G"),
            entity: "sha256:aa".into(),
            action: ChangeAction::Retract,
            old: None,
            new: None,
            via: None,
            why: ChangeWhy::VariableTempo,
        };
        assert_eq!(grid.track().who, "G");
        assert_eq!(grid.action(), ChangeAction::Retract);
        assert_eq!(grid.kind(), FactKind::BeatGrid);
        let value = Change::Value {
            track: t("V"),
            entity: "sha256:aa".into(),
            kind: FactKind::Cue,
            action: ChangeAction::KeptMdma,
            old: None,
            new: None,
            why: None,
        };
        assert_eq!(value.track().who, "V");
        assert_eq!(value.action(), ChangeAction::KeptMdma);
        assert_eq!(value.kind(), FactKind::Cue);
    }

    #[test]
    fn every_action_and_reason_round_trips() {
        for action in [
            ChangeAction::Write,
            ChangeAction::Retract,
            ChangeAction::RetractIfImported,
            ChangeAction::KeptMdma,
            ChangeAction::Conflict,
        ] {
            round_trips(&action);
        }
        for why in [
            ChangeWhy::NoGrid,
            ChangeWhy::EditedInRekordbox,
            ChangeWhy::SourceOfTruth,
            ChangeWhy::EditedInBoth,
            ChangeWhy::EditedInMdma,
            ChangeWhy::VariableTempo,
            ChangeWhy::PrecisionUpgrade,
            ChangeWhy::BarOne,
            ChangeWhy::CopiesDisagree { copies: 2 },
        ] {
            round_trips(&why);
        }
        for reason in [
            MissingReason::NotInLibrary,
            MissingReason::Ambiguous,
            MissingReason::Absent,
            MissingReason::Deleted,
            MissingReason::Purged,
            MissingReason::Empty,
            MissingReason::Unreadable,
            MissingReason::Refused("too-large".into()),
            MissingReason::ConversionFailed,
            MissingReason::HashMismatch,
            MissingReason::Excluded,
        ] {
            round_trips(&reason);
        }
        // A reason a newer version adds reads as unknown, not as a failed report: a plain
        // kind, and one that carries data.
        for newer in [
            "\"teleported\"",
            r#"{"teleported":{"x":1}}"#,
            r#"{"teleported":"far"}"#,
        ] {
            assert_eq!(
                serde_json::from_str::<MissingReason>(newer).unwrap(),
                MissingReason::Unknown,
                "{newer}"
            );
        }
        // And inside a report entry.
        let entry: MissingEntry =
            serde_json::from_str(r#"{"who":"A - T","reason":{"teleported":[1,2]}}"#).unwrap();
        assert_eq!(entry.reason, MissingReason::Unknown);
        assert_eq!(
            MissingReason::from(SkipKind::Deleted),
            MissingReason::Deleted
        );
        assert_eq!(MissingReason::from(SkipKind::Purged), MissingReason::Purged);
        round_trips(&SkipKind::Deleted);
        round_trips(&SkipKind::Purged);
        for orphaned in [Orphaned::All, Orphaned::None, Orphaned::Only(vec![1])] {
            round_trips(&orphaned);
        }
    }

    #[test]
    fn every_problem_and_warning_round_trips() {
        let problems = [
            Problem::Unmatched { track: t("A") },
            Problem::Ambiguous {
                track: t("A"),
                candidates: vec!["sha256:aa".into()],
            },
            Problem::Weak {
                track: t("A"),
                reason: "r".into(),
                library: "sha256:aa".into(),
            },
            Problem::Shared {
                track: t("A"),
                reason: "r".into(),
                library: "sha256:aa".into(),
            },
            Problem::GridConflict { track: t("A") },
            Problem::VariableTempo {
                track: t("A"),
                reason: "r".into(),
            },
        ];
        for problem in &problems {
            round_trips(problem);
        }
        let kinds = [
            WarningKind::StickRead { text: "x".into() },
            WarningKind::PlaylistNameChanged { note: "x".into() },
            WarningKind::PlaylistWriteFailed {
                playlist: "p".into(),
                error: "e".into(),
            },
            WarningKind::FactWriteFailed {
                fact: FactKind::Metadata(MetadataField::Title),
                error: "e".into(),
            },
            WarningKind::FactRetractFailed {
                fact: FactKind::Bpm,
                error: "e".into(),
                before_write: true,
            },
            WarningKind::BpmUnusable {
                bpm: "0".into(),
                error: "e".into(),
            },
            WarningKind::KeyNotUnderstood { key: "H#".into() },
            WarningKind::EnergyReadFailed { error: "e".into() },
            WarningKind::FactReadFailed {
                section: Section::Metadata,
                error: "e".into(),
            },
            WarningKind::EnergyWriteFailed { error: "e".into() },
        ];
        for kind in kinds {
            round_trips(&Warning {
                track: Some(t("A")),
                kind,
            });
        }
    }

    #[test]
    fn an_estimate_round_trips_and_reads_missing_fields_as_zero() {
        let estimate = PlanEstimate {
            likely_in_library: 3,
            to_bring_in: 2,
            bytes: 9,
            ambiguous: 1,
            broken: 1,
            skipped: 2,
        };
        round_trips(&estimate);
        assert_eq!(
            serde_json::from_str::<PlanEstimate>("{}").unwrap(),
            PlanEstimate::default()
        );
    }

    #[test]
    fn every_bucket_kind_round_trips_and_old_and_newer_names_read() {
        for kind in [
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
        ] {
            round_trips(&kind);
        }
        let read = |json: &str| serde_json::from_str::<BucketKind>(json).unwrap();
        assert_eq!(read("\"different_file\""), BucketKind::SameTrack);
        assert_eq!(read("\"not_in_library\""), BucketKind::New);
        assert_eq!(
            serde_json::to_string(&BucketKind::SameTrack).unwrap(),
            "\"same_track\""
        );
        for newer in [
            "\"teleported\"",
            r#"{"teleported":{"x":1}}"#,
            r#"{"skipped":"teleported"}"#,
        ] {
            assert_eq!(read(newer), BucketKind::Unknown, "{newer}");
        }
    }

    #[test]
    fn an_empty_report_round_trips_too() {
        let report = ImportReport::default();
        let json = serde_json::to_string(&report).expect("serializes");
        assert_eq!(
            serde_json::from_str::<ImportReport>(&json).expect("deserializes"),
            report
        );
    }
}

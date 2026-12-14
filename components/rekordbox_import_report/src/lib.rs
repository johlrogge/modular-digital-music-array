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
/// orphaned tracks, and which optional kinds of fact. Tracks are visited in selection order.
/// The default is everything but audio, which a planner turns on only when the stick has
/// tracks the library lacks.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Selection {
    pub playlists: PlaylistSelection,
    pub orphaned: Orphaned,
    pub kinds: Kinds,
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
    /// Applied from slice S3; until then it is carried and nothing reads it.
    pub metadata: bool,
    /// Whether the audio the library lacks comes along.
    pub audio: bool,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
}

impl FactTallies {
    /// The facts written to the library by BPM, key, grid and cues: what the user sees
    /// change (energy has its own line).
    pub fn applied(&self) -> usize {
        self.bpm.applied + self.key.applied + self.beat_grid.applied + self.cues.applied
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactKind {
    Bpm,
    Key,
    BeatGrid,
    Cue,
    Energy,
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
    /// `copies` rekordbox tracks have different grids.
    CopiesDisagree {
        copies: usize,
    },
}

/// The kinds of fact that are a plain value (a grid is a [`Change::Grid`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    Bpm,
    Key,
    Cue,
    Energy,
}

impl From<ValueKind> for FactKind {
    fn from(kind: ValueKind) -> Self {
        match kind {
            ValueKind::Bpm => Self::Bpm,
            ValueKind::Key => Self::Key,
            ValueKind::Cue => Self::Cue,
            ValueKind::Energy => Self::Energy,
        }
    }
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
    Value {
        track: TrackRef,
        entity: String,
        kind: ValueKind,
        action: ChangeAction,
        old: Option<String>,
        new: Option<String>,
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
            Self::Value { kind, .. } => (*kind).into(),
        }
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
                    kind: ValueKind::Bpm,
                    action: ChangeAction::Write,
                    old: None,
                    new: Some("128".into()),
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
        }
    }

    #[test]
    fn a_report_survives_a_round_trip_through_json() {
        let report = full_report();
        let json = serde_json::to_string(&report).expect("serializes");
        let back: ImportReport = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, report);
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
                kinds: Kinds {
                    audio: true,
                    cues: false,
                    ..Kinds::default()
                },
            },
            Selection {
                playlists: PlaylistSelection::Only(vec![
                    PlaylistId::new(["B"]),
                    PlaylistId::new(["Sets", "2026", "A"]),
                ]),
                orphaned: Orphaned::None,
                kinds: Kinds::default(),
            },
        ] {
            let json = serde_json::to_string(&selection).expect("serializes");
            let back: Selection = serde_json::from_str(&json).expect("deserializes");
            assert_eq!(back, selection, "{json}");
        }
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
            selection.kinds,
            Kinds {
                playlists: true,
                cues: true,
                energy: true,
                metadata: true,
                audio: false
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

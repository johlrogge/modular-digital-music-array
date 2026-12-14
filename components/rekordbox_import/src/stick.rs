//! The stick input of the rekordbox import (ADR-057, release 1): a rekordbox USB stick read
//! as the same collection model the XML import applies.
//!
//! The stages are: detect (a folder holding `PIONEER/rekordbox/export.pdb`), read
//! (`pioneer_import`, through a [`StickSource`]), identify (hash the audio the pdb lists, ask
//! the node's `KnownFiles`) and resolve (a file the node has is a definitive match; one it
//! deleted or purged is skipped; a new one goes through the metadata ladder). Identify, the
//! only stage that hashes and asks the node, is the host's; it hands over what the node said of
//! each file as upload-plan outcomes ([`states_of`]). Resolve is pure, with the ladder passed
//! in.
//!
//! The stick is only ever read through `stick-files`: read-only, and confined to the stick.

use std::collections::HashMap;
use std::io;
use std::path::Path;

use library_ipc_client::{ContentHash, MatchTier};
use library_scan::{Outcome, Planned};
use pioneer_import::{read_stick, ReadError, SourcePath, StickCollection, StickSource, StickTrack};
use rekordbox_import_report::{Buckets, SameFile, SkipKind, Skipped, Warning, WarningKind};
use rekordbox_xml::RekordboxTrack;
use stick_files::{StickFiles, StickPath};
use track_matcher::{MatchConfidence, MatchResult};

use crate::report::track_ref;
use crate::ImportError;

/// Where a stick keeps its database, below its root.
pub const EXPORT_PDB: &str = "PIONEER/rekordbox/export.pdb";

// ---------------------------------------------------------------------------------------------
// Read

/// `pdb_path` (as the pdb names it, rooted at the stick: `/Contents/A/b.aiff`) as a path on
/// the stick; none for a path that is empty or leaves the stick (`..`).
pub fn stick_path(pdb_path: &str) -> Option<StickPath> {
    StickPath::new(pdb_path.trim_start_matches('/')).ok()
}

/// The stick `stick`, read through `stick-files` ([`read_collection`] over [`Files`]).
pub fn read_stick_files(stick: &StickFiles) -> Result<StickCollection, ImportError> {
    read_collection(Files(stick), stick.root())
}

/// A stick's files as the reader asks for them: read through `stick-files`, so only ever
/// read-only and confined to the stick. A file that is not there is none.
struct Files<'a>(&'a StickFiles);

impl StickSource for Files<'_> {
    fn read(&self, path: &SourcePath) -> io::Result<Option<Vec<u8>>> {
        let on_stick = stick_path(path.as_str()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{}: not a path on the stick", path.as_str()),
            )
        })?;
        match self.0.read(&on_stick) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// The stick at `root` whose files `source` reads. What could not be read is in the
/// collection's `warnings`, for the host to hand to the import ([`stick_warnings`]). Each
/// track's `location` is its audio file on the stick, as the report names it. A missing or
/// unreadable `export.pdb` is a read error naming it; one that does not decode, a stick error.
pub fn read_collection(
    source: impl StickSource,
    root: &Path,
) -> Result<StickCollection, ImportError> {
    let path = root.join(EXPORT_PDB);
    let mut collection = read_stick(source).map_err(|error| match error {
        ReadError::Missing => ImportError::Read {
            path,
            error: io::ErrorKind::NotFound.into(),
        },
        ReadError::Io(error) => ImportError::Read { path, error },
        error => ImportError::Stick { path, error },
    })?;
    locate_tracks(&mut collection, root);
    Ok(collection)
}

/// The warnings of a stick read, as the report states them (`Resolution::with_warnings_of`).
pub fn stick_warnings(collection: &StickCollection) -> Vec<Warning> {
    collection
        .warnings
        .iter()
        .map(|warning| Warning {
            track: None,
            kind: WarningKind::StickRead {
                text: warning.to_string(),
            },
        })
        .collect()
}

/// Each track's `location`: its audio file on the stick at `root`, as a `file://` URI (the
/// form the XML import's `Location` has).
fn locate_tracks(collection: &mut StickCollection, root: &Path) {
    for stick_track in &mut collection.tracks {
        if let Some(path) = stick_path(&stick_track.audio_path) {
            stick_track.track.location =
                rekordbox_xml::path_to_file_uri(&root.join(path.as_path()));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Identify

/// Why a file the node knows is left out of the import: deleted on the node (it is in the
/// bin), or purged (the audio is gone, or this file stands behind a purged track). The one
/// reason type of the report.
pub type Skip = SkipKind;

/// What the node says about one audio file of the stick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    /// The node has it (found by `tier`) as the track `entity`: a definitive match.
    Live {
        tier: MatchTier,
        entity: ContentHash,
    },
    /// The node had it and it is gone: skipped and reported.
    Skipped(Skip),
    /// This very file's track is purged on the node: sending the file would bring it back
    /// (the audio step's business). Skipped, and reported as purged, until that step exists.
    Restore { entity: ContentHash },
    /// The node has nothing like it: the metadata ladder decides.
    New,
}

impl FileState {
    /// What an upload plan's outcome for a file means for the import; none for a file that
    /// was not read (and for a twin, which [`states_of`] settles).
    fn of(outcome: &Outcome) -> Option<Self> {
        match outcome {
            Outcome::Have { converted, entity } => Some(Self::Live {
                tier: if *converted {
                    MatchTier::EncodedFrom
                } else {
                    MatchTier::Content
                },
                entity: entity.clone(),
            }),
            Outcome::Retagged { by, entity } => Some(Self::Live {
                tier: *by,
                entity: entity.clone(),
            }),
            Outcome::Deleted { .. } => Some(Self::Skipped(Skip::Deleted)),
            Outcome::Purged { .. } => Some(Self::Skipped(Skip::Purged)),
            Outcome::Restore { entity, .. } => Some(Self::Restore {
                entity: entity.clone(),
            }),
            Outcome::New { .. } => Some(Self::New),
            // (a tier of a newer node has no state here yet: the file is left unidentified)
            Outcome::SameAsEarlier { .. }
            | Outcome::KnownByNewer { .. }
            | Outcome::Unreadable(_)
            | Outcome::Cancelled => None,
        }
    }
}

/// The state of each planned file by its name (the file's stick path). A twin (the same bytes
/// as an earlier file) has the state of that file.
pub fn states_of(planned: &[Planned]) -> HashMap<String, FileState> {
    let mut states = HashMap::new();
    for Planned { file, outcome } in planned {
        let state = match outcome {
            Outcome::SameAsEarlier { first } => states.get(first).cloned(),
            other => FileState::of(other),
        };
        if let Some(state) = state {
            states.insert(file.name.clone(), state);
        }
    }
    states
}

// ---------------------------------------------------------------------------------------------
// Resolve

/// The tracks of a stick, each matched to a library track or left out, and why.
#[derive(Debug)]
pub struct Resolution<'a> {
    /// What `apply_import` takes: the tracks that matched, and those that did not (but not the
    /// skipped ones: they are neither matched nor unmatched).
    pub results: Vec<(&'a RekordboxTrack, MatchResult)>,
    /// The tier of each track the node has as a file.
    same_file: Vec<MatchTier>,
    /// New by hash, matched by metadata: the same track as another file of the library.
    different_file: Vec<&'a RekordboxTrack>,
    /// Deleted or purged on the node.
    skipped: Vec<(&'a RekordboxTrack, Skip)>,
    /// New by hash, and nothing in the library matched by metadata.
    unmatched: usize,
    /// What the stick reader could not read or left out, as warnings of the report.
    warnings: Vec<Warning>,
}

/// Match each track of a stick: by its file when the node knows it, otherwise by
/// `by_metadata` (the ADR-047 ladder). A track whose file has no state (it could not be
/// hashed) goes to the ladder too.
pub fn resolve<'a>(
    tracks: &'a [StickTrack],
    states: &HashMap<String, FileState>,
    mut by_metadata: impl FnMut(&RekordboxTrack) -> MatchResult,
) -> Resolution<'a> {
    let mut resolution = Resolution {
        results: Vec::with_capacity(tracks.len()),
        same_file: Vec::new(),
        different_file: Vec::new(),
        skipped: Vec::new(),
        unmatched: 0,
        warnings: Vec::new(),
    };
    for stick_track in tracks {
        let track = &stick_track.track;
        let state = states.get(&stick_track.audio_path);
        match state {
            Some(FileState::Live { tier, entity }) => {
                resolution.same_file.push(*tier);
                resolution.results.push((
                    track,
                    MatchResult::Definitive(entity.clone(), MatchConfidence::SameFile(*tier)),
                ));
            }
            Some(FileState::Skipped(skip)) => resolution.skipped.push((track, *skip)),
            // Reported as purged; the audio step will tell it apart (it can bring it back).
            Some(FileState::Restore { .. }) => resolution.skipped.push((track, Skip::Purged)),
            Some(FileState::New) | None => {
                let result = by_metadata(track);
                if matches!(state, Some(FileState::New)) {
                    match &result {
                        MatchResult::Definitive(..) => resolution.different_file.push(track),
                        MatchResult::NoMatch(_) => resolution.unmatched += 1,
                        MatchResult::Weak { .. } | MatchResult::Ambiguous(..) => {}
                    }
                }
                resolution.results.push((track, result));
            }
        }
    }
    resolution
}

impl Resolution<'_> {
    /// The same resolution, carrying the warnings of the read of `collection`: they lead the
    /// report of the import.
    pub fn with_warnings_of(mut self, collection: &StickCollection) -> Self {
        self.warnings = stick_warnings(collection);
        self
    }

    /// The tracks left out because the node deleted or purged their file.
    pub fn skipped(&self) -> &[(&RekordboxTrack, Skip)] {
        &self.skipped
    }

    /// The warnings of the read of the stick, if any were handed over.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// What the resolution decided, as data (`words::bucket_summary` and
    /// `words::bucket_detail` say it).
    pub fn buckets(&self) -> Buckets {
        Buckets {
            total: self.results.len() + self.skipped.len(),
            same_file: [
                MatchTier::Content,
                MatchTier::EncodedFrom,
                MatchTier::Audio,
                MatchTier::Pcm,
                MatchTier::Exported,
            ]
            .into_iter()
            .filter_map(|tier| {
                let count = self.same_file.iter().filter(|t| **t == tier).count();
                (count > 0).then(|| SameFile {
                    tier: MatchConfidence::SameFile(tier).to_string(),
                    count,
                })
            })
            .collect(),
            different_file: self.different_file.iter().map(|t| track_ref(t)).collect(),
            skipped: self
                .skipped
                .iter()
                .map(|(track, skip)| Skipped {
                    track: track_ref(track),
                    why: *skip,
                })
                .collect(),
            not_in_library: self.unmatched,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tests

/// A stick of `tracks`, built in memory and read back as if mounted at `/mnt/stick`.
#[cfg(test)]
pub(crate) fn stick_of(tracks: Vec<cdj_media::export::NewTrack>) -> StickCollection {
    use cdj_media::export::{ExportBuilder, ExportDate};

    let mut builder = ExportBuilder::new(ExportDate::new(2026, 12, 10).unwrap());
    for track in tracks {
        builder.add_track(track).unwrap();
    }
    read_collection(builder.build().unwrap(), Path::new("/mnt/stick")).expect("reads")
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_scan::test_support::hashes;
    use library_scan::HashFailure;
    use library_scan::ScanFile;
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;
    use track_matcher::NoMatchReason;

    fn entity(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    fn file(name: &str) -> ScanFile {
        ScanFile {
            path: PathBuf::from(name),
            name: name.to_string(),
            size: 1,
            mtime_ns: None,
            dev: 0,
            ino: 0,
        }
    }

    fn planned(name: &str, outcome: Outcome) -> Planned {
        Planned {
            file: file(name),
            outcome,
        }
    }

    // ---- the outcome of a file ----------------------------------------------------------

    #[test]
    fn a_file_the_node_has_is_live_by_the_tier_that_found_it() {
        let live = |tier| {
            Some(FileState::Live {
                tier,
                entity: entity('a'),
            })
        };
        let have = |converted| Outcome::Have {
            converted,
            entity: entity('a'),
        };
        let retagged = |by| Outcome::Retagged {
            by,
            entity: entity('a'),
        };
        assert_eq!(FileState::of(&have(false)), live(MatchTier::Content));
        assert_eq!(FileState::of(&have(true)), live(MatchTier::EncodedFrom));
        assert_eq!(
            FileState::of(&retagged(MatchTier::Audio)),
            live(MatchTier::Audio)
        );
        assert_eq!(
            FileState::of(&retagged(MatchTier::Pcm)),
            live(MatchTier::Pcm)
        );
    }

    #[test]
    fn deleted_and_purged_files_are_skipped_and_new_ones_are_new() {
        let skipped = |skip| Some(FileState::Skipped(skip));
        assert_eq!(
            FileState::of(&Outcome::Deleted {
                entity: entity('a')
            }),
            skipped(Skip::Deleted)
        );
        assert_eq!(
            FileState::of(&Outcome::Purged {
                entity: entity('a')
            }),
            skipped(Skip::Purged)
        );
        // the track's own file, purged: sending it would restore it; it stays a state of its
        // own for the audio step, and is skipped like a purged one until then
        assert_eq!(
            FileState::of(&Outcome::Restore {
                entity: entity('a'),
                hashes: hashes(1)
            }),
            Some(FileState::Restore {
                entity: entity('a')
            })
        );
        assert_eq!(
            FileState::of(&Outcome::New { hashes: hashes(1) }),
            Some(FileState::New)
        );
    }

    #[test]
    fn a_file_that_was_not_read_has_no_state_and_a_twin_has_its_firsts() {
        let failure = HashFailure {
            kind: std::io::ErrorKind::NotFound,
            reason: "gone".to_string(),
        };
        let states = states_of(&[
            planned("/Contents/a.aiff", Outcome::New { hashes: hashes(1) }),
            planned(
                "/Contents/b.aiff",
                Outcome::SameAsEarlier {
                    first: "/Contents/a.aiff".to_string(),
                },
            ),
            planned("/Contents/c.aiff", Outcome::Unreadable(failure)),
            planned("/Contents/d.aiff", Outcome::Cancelled),
        ]);
        assert_eq!(
            states,
            HashMap::from([
                ("/Contents/a.aiff".to_string(), FileState::New),
                ("/Contents/b.aiff".to_string(), FileState::New),
            ])
        );
    }

    // ---- resolving the tracks -----------------------------------------------------------

    fn new_track(title: &str) -> cdj_media::export::NewTrack {
        cdj_media::export::NewTrack {
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            file_name: format!("{title}.aiff"),
            sample_rate: 44_100,
            frames: 44_100 * 240,
            sample_depth: 16,
            file_size: 1_000,
            ..Default::default()
        }
    }

    fn path_of(title: &str) -> String {
        format!("/Contents/Artist/Album/{title}.aiff")
    }

    #[test]
    fn every_bucket_is_decided_by_the_file_first_and_the_ladder_for_new() {
        let stick = stick_of(
            ["Same", "Other", "Gone", "Bin", "Back", "Fresh", "Lost"]
                .map(new_track)
                .to_vec(),
        );
        let state = |title: &str, state| (path_of(title), state);
        let states = HashMap::from([
            state(
                "Same",
                FileState::Live {
                    tier: MatchTier::Content,
                    entity: entity('a'),
                },
            ),
            state("Other", FileState::New),
            state("Gone", FileState::Skipped(Skip::Deleted)),
            state("Bin", FileState::Skipped(Skip::Purged)),
            state(
                "Back",
                FileState::Restore {
                    entity: entity('c'),
                },
            ),
            state("Fresh", FileState::New),
            state("Lost", FileState::New),
        ]);
        // The ladder is asked for new files only: a hi-res twin of "Other" is in the library.
        let mut asked = Vec::new();
        let resolution = resolve(&stick.tracks, &states, |track| {
            asked.push(track.name.clone());
            match track.name.as_str() {
                "Other" => {
                    MatchResult::Definitive(entity('b'), MatchConfidence::ArtistTitleDuration)
                }
                _ => MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle),
            }
        });
        assert_eq!(asked, ["Other", "Fresh", "Lost"]);

        let by_title: HashMap<_, _> = resolution
            .results
            .iter()
            .map(|(t, r)| (t.name.as_str(), r.clone()))
            .collect();
        assert_eq!(
            by_title["Same"],
            MatchResult::Definitive(entity('a'), MatchConfidence::SameFile(MatchTier::Content))
        );
        assert!(matches!(
            by_title["Other"],
            MatchResult::Definitive(_, MatchConfidence::ArtistTitleDuration)
        ));
        assert!(matches!(by_title["Fresh"], MatchResult::NoMatch(_)));
        // skipped: neither matched nor unmatched
        assert!(["Gone", "Bin", "Back"]
            .iter()
            .all(|title| !by_title.contains_key(title)));
        assert_eq!(resolution.results.len(), 4);

        assert_eq!(
            crate::words::bucket_summary(&resolution.buckets()),
            [
                "Stick: 7 tracks",
                "  1 same file (content)",
                "  1 matched by metadata (different file)",
                "  1 skipped (deleted on the node; not matched, not uploaded)",
                "  2 skipped (purged on the node; not matched, not uploaded)",
            ]
        );
        assert_eq!(
            crate::words::bucket_detail(&resolution.buckets()),
            [
                "",
                "Matched by metadata (different file):",
                "  Artist - Other",
                "",
                "Skipped (deleted on the node):",
                "  Artist - Gone",
                "",
                "Skipped (purged on the node):",
                "  Artist - Bin",
                "  Artist - Back",
                "",
                "2 tracks are not in the library; their audio is not imported yet",
            ]
        );
    }

    #[test]
    fn a_file_with_no_state_goes_through_the_ladder_without_being_called_a_different_file() {
        let stick = stick_of(vec![new_track("Unread")]);
        let resolution = resolve(&stick.tracks, &HashMap::new(), |_| {
            MatchResult::Definitive(entity('b'), MatchConfidence::ArtistTitleOnly)
        });
        assert_eq!(resolution.results.len(), 1);
        assert_eq!(
            crate::words::bucket_summary(&resolution.buckets()),
            ["Stick: 1 tracks"],
            "not hashed, so not known to be another file"
        );
    }

    // ---- the directory rule -------------------------------------------------------------

    #[test]
    fn a_stick_path_never_leaves_the_stick() {
        assert_eq!(
            stick_path("/Contents/a.aiff"),
            Some(StickPath::new("Contents/a.aiff").unwrap())
        );
        assert_eq!(stick_path("/Contents/../../etc/passwd"), None);
        assert_eq!(stick_path(""), None);
        assert_eq!(stick_path("/"), None);
    }

    // ---- reading a stick -----------------------------------------------------------------

    #[test]
    fn a_stick_read_through_its_files_is_the_stick_read_in_memory() {
        use cdj_media::anlz::{CueSpan, HotCueSlot};
        use cdj_media::encoding::{Bpm, Millis};
        use cdj_media::export::{ExportBuilder, ExportDate, Grid, MyTagName, NewTrack};

        let mut builder = ExportBuilder::new(ExportDate::new(2026, 12, 10).unwrap());
        // The grid and the cues are in the analysis files (ANLZ), the My Tags in
        // exportExt.pdb: all read beside export.pdb.
        builder
            .add_track(NewTrack {
                grid: Grid::Constant {
                    first_beat: Millis::new(500),
                    tempo: Bpm::from_centi(12_800),
                },
                hot_cues: vec![(HotCueSlot::A, CueSpan::Point(Millis::new(1_234)))],
                my_tags: vec![MyTagName {
                    category: "Mood".to_string(),
                    name: "Dark".to_string(),
                }],
                ..new_track("One")
            })
            .unwrap();
        builder.add_track(new_track("Two")).unwrap();
        let export = builder.build().unwrap();
        let files = StickFiles::with_files(
            export
                .files()
                .map(|(path, bytes)| (stick_path(path.as_str()).unwrap(), bytes.to_vec())),
        )
        .unwrap();

        let read = read_stick_files(&files).unwrap();
        assert_eq!(read.tracks.len(), 2);
        assert!(read.warnings.is_empty(), "{:?}", read.warnings);
        assert!(
            !read.tracks[0].track.tempo.anchors().is_empty(),
            "the grid is read"
        );
        assert_eq!(
            read.tracks[0].track.my_tags.len(),
            1,
            "the My Tags are read"
        );
        assert_eq!(read, read_collection(&export, files.root()).unwrap());
    }

    #[test]
    fn an_undecodable_pdb_is_a_stick_error_naming_the_pdb() {
        let pdb = cdj_media::layout::export_pdb_path();
        let files = std::collections::BTreeMap::from([(pdb, vec![1, 2, 3])]);
        match read_collection(&files, Path::new("/stick")) {
            Err(ImportError::Stick { path, .. }) => {
                assert_eq!(path, Path::new("/stick").join(EXPORT_PDB));
            }
            other => panic!("expected a stick error, got {other:?}"),
        }
    }

    #[test]
    fn a_stick_without_a_pdb_is_a_read_error_naming_the_pdb() {
        let files = StickFiles::with_files([(StickPath::new("Contents/a.aiff").unwrap(), vec![1])])
            .unwrap();
        match read_stick_files(&files) {
            Err(ImportError::Read { path, error }) => {
                assert_eq!(path, files.root().join(EXPORT_PDB));
                assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected a read error, got {other:?}"),
        }
    }
}

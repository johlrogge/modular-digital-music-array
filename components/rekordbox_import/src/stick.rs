//! The stick input of the rekordbox import (ADR-057, release 1): a rekordbox USB stick read
//! as the same collection model the XML import applies.
//!
//! The stages are: detect (a folder holding `PIONEER/rekordbox/export.pdb`), read
//! (`pioneer_import`, from bytes), identify (hash the audio the pdb lists, ask the node's
//! `KnownFiles`) and resolve (a file the node has is a definitive match; one it deleted or
//! purged is skipped; a new one goes through the metadata ladder). Identify, the only stage
//! that hashes and asks the node, is the host's; it hands over what the node said of each
//! file as upload-plan outcomes, which [`states_of`] turns into buckets with the one classifier
//! ([`crate::ladder::classify`]). Resolve is pure, with the ladder passed in.
//!
//! The stick is only ever read through `stick-files`: read-only, and confined to the stick.

use std::collections::HashMap;
use std::path::Path;

use library_ipc_client::{ContentHash, MatchTier};
use library_scan::{Outcome, Planned};

use crate::ladder::{classify, Bucket, L0Facts};
use pioneer_import::{read_stick, StickCollection, StickTrack};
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

/// The stick `stick`, read: its `export.pdb` and the analysis files it names, through
/// `stick-files` ([`read_collection`] over the stick's files).
pub fn read_stick_files(stick: &StickFiles) -> Result<StickCollection, ImportError> {
    let pdb_path = stick_path(EXPORT_PDB).expect("EXPORT_PDB is a stick path");
    let pdb = stick.read(&pdb_path).map_err(|error| ImportError::Read {
        path: stick.root().join(EXPORT_PDB),
        error,
    })?;
    read_collection(&pdb, stick.root(), |path| stick.read(path).ok())
}

/// The stick at `root` whose `export.pdb` is `pdb`, read; `read` gives the bytes of another
/// file on the stick (the analysis files), none when it cannot. What could not be read is in
/// the collection's `warnings`, for the host to hand to the import ([`stick_warnings`]). Each
/// track's `location` is its audio file on the stick, as the report names it.
pub fn read_collection(
    pdb: &[u8],
    root: &Path,
    read: impl Fn(&StickPath) -> Option<Vec<u8>>,
) -> Result<StickCollection, ImportError> {
    let mut collection =
        read_stick(pdb, |path| read(&stick_path(path)?)).map_err(|error| ImportError::Stick {
            path: root.join(EXPORT_PDB),
            error,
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

/// The bucket of each planned file by its name (the file's stick path), by the one classifier
/// ([`classify`]); `l0` gives what is known of a file before it was read. A twin (the same
/// bytes as an earlier file) has the bucket of that file; a file whose hashing was cancelled
/// has none.
pub fn states_of(planned: &[Planned], l0: impl Fn(&str) -> L0Facts) -> HashMap<String, Bucket> {
    let mut states = HashMap::new();
    for Planned { file, outcome } in planned {
        let bucket = match outcome {
            Outcome::SameAsEarlier { first } => states.get(first).cloned(),
            other => classify(&l0(&file.name), Some(other)),
        };
        if let Some(bucket) = bucket {
            states.insert(file.name.clone(), bucket);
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
    states: &HashMap<String, Bucket>,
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
        let found = |tier: MatchTier, entity: &ContentHash, resolution: &mut Resolution<'a>| {
            resolution.same_file.push(tier);
            resolution.results.push((
                track,
                MatchResult::Definitive(entity.clone(), MatchConfidence::SameFile(tier)),
            ));
        };
        match state {
            Some(Bucket::SameFile { converted, entity }) => {
                let tier = if *converted {
                    MatchTier::EncodedFrom
                } else {
                    MatchTier::Content
                };
                found(tier, entity, &mut resolution);
            }
            Some(Bucket::SameAudio { tier, entity }) => {
                found(tier.match_tier(), entity, &mut resolution);
            }
            Some(Bucket::Skipped(skip)) => resolution.skipped.push((track, *skip)),
            // Reported as purged; copying the audio is the copy set's business (it brings it
            // back), not the matching's.
            Some(Bucket::Restore { .. }) => resolution.skipped.push((track, Skip::Purged)),
            Some(Bucket::New { .. } | Bucket::SameTrack { .. } | Bucket::Ambiguous { .. })
            | Some(Bucket::Broken(_))
            | None => {
                let result = by_metadata(track);
                if matches!(
                    state,
                    Some(Bucket::New { .. } | Bucket::SameTrack { .. } | Bucket::Ambiguous { .. })
                ) {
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

/// The files of the stick `export`, by stick path.
#[cfg(test)]
fn files_of(export: &cdj_media::export::Export) -> std::collections::BTreeMap<StickPath, Vec<u8>> {
    export
        .files()
        .map(|(path, bytes)| {
            (
                stick_path(path.as_str()).expect("a stick path"),
                bytes.to_vec(),
            )
        })
        .collect()
}

/// A stick of `tracks`, built in memory and read back as if mounted at `/mnt/stick`.
#[cfg(test)]
pub(crate) fn stick_of(tracks: Vec<cdj_media::export::NewTrack>) -> StickCollection {
    use cdj_media::export::{ExportBuilder, ExportDate};

    let mut builder = ExportBuilder::new(ExportDate::new(2026, 12, 10).unwrap());
    for track in tracks {
        builder.add_track(track).unwrap();
    }
    let files = files_of(&builder.build().unwrap());
    let pdb = &files[&stick_path(EXPORT_PDB).unwrap()];
    read_collection(pdb, Path::new("/mnt/stick"), |path| {
        files.get(path).cloned()
    })
    .expect("reads")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ladder::Stat;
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

    fn l0() -> L0Facts {
        L0Facts {
            stat: Stat::Present { bytes: 1 },
            meta: MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle),
            size_candidates: vec![],
        }
    }

    #[test]
    fn an_unread_file_is_broken_a_cancelled_one_has_no_bucket_and_a_twin_has_its_firsts() {
        let failure = HashFailure {
            kind: std::io::ErrorKind::NotFound,
            reason: "gone".to_string(),
        };
        let states = states_of(
            &[
                planned("/Contents/a.aiff", Outcome::New { hashes: hashes(1) }),
                planned(
                    "/Contents/b.aiff",
                    Outcome::SameAsEarlier {
                        first: "/Contents/a.aiff".to_string(),
                    },
                ),
                planned("/Contents/c.aiff", Outcome::Unreadable(failure)),
                planned("/Contents/d.aiff", Outcome::Cancelled),
            ],
            |_| l0(),
        );
        let new = Bucket::New { hashes: hashes(1) };
        assert_eq!(
            states,
            HashMap::from([
                ("/Contents/a.aiff".to_string(), new.clone()),
                ("/Contents/b.aiff".to_string(), new),
                (
                    "/Contents/c.aiff".to_string(),
                    Bucket::Broken(rekordbox_import_report::MissingReason::Unreadable)
                ),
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
        let new = || Bucket::New { hashes: hashes(1) };
        let states = HashMap::from([
            state(
                "Same",
                Bucket::SameFile {
                    converted: false,
                    entity: entity('a'),
                },
            ),
            state("Other", new()),
            state("Gone", Bucket::Skipped(Skip::Deleted)),
            state("Bin", Bucket::Skipped(Skip::Purged)),
            state(
                "Back",
                Bucket::Restore {
                    entity: entity('c'),
                    hashes: hashes(2),
                },
            ),
            state("Fresh", new()),
            state("Lost", new()),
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
    fn a_stick_read_by_stick_path_is_the_stick_read_from_its_bytes() {
        use cdj_media::anlz::{CueSpan, HotCueSlot};
        use cdj_media::encoding::{Bpm, Millis};
        use cdj_media::export::{ExportBuilder, ExportDate, Grid, NewTrack};
        use cdj_media::layout::{export_pdb_path, StickPath as CdjPath};

        let mut builder = ExportBuilder::new(ExportDate::new(2026, 12, 10).unwrap());
        // The grid and the cues are in the analysis files (ANLZ), read beside the pdb.
        builder
            .add_track(NewTrack {
                grid: Grid::Constant {
                    first_beat: Millis::new(500),
                    tempo: Bpm::from_centi(12_800),
                },
                hot_cues: vec![(HotCueSlot::A, CueSpan::Point(Millis::new(1_234)))],
                ..new_track("One")
            })
            .unwrap();
        builder.add_track(new_track("Two")).unwrap();
        let export = builder.build().unwrap();
        let root = Path::new("/stick");

        let pdb = export.file(&export_pdb_path()).unwrap();
        let mut expected = read_stick(pdb, |path| {
            export.file(&CdjPath::parse(path).ok()?).map(<[u8]>::to_vec)
        })
        .unwrap();
        locate_tracks(&mut expected, root);

        let files = files_of(&export);
        let read = read_collection(pdb, root, |path| files.get(path).cloned()).unwrap();
        assert_eq!(read.tracks.len(), 2);
        assert!(read.warnings.is_empty(), "{:?}", read.warnings);
        assert!(
            !read.tracks[0].track.tempo.anchors().is_empty(),
            "the grid is read"
        );
        assert_eq!(read, expected);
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

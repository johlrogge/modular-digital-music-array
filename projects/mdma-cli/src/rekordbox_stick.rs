//! The stick input of `mdma rekordbox import` (ADR-057, release 1): a rekordbox USB stick read
//! as the same collection model the XML import applies.
//!
//! The stages are: detect (a folder holding `PIONEER/rekordbox/export.pdb`), read
//! (`pioneer_import`, from bytes), identify (hash the audio the pdb lists, ask the node's
//! `KnownFiles`) and resolve (a file the node has is a definitive match; one it deleted or
//! purged is skipped; a new one goes through the metadata ladder). Identify is the only
//! stage that hashes and asks the node; resolve is pure, with the ladder passed in.
//!
//! The stick is only ever opened read-only: files are opened with `File::open` and read, and
//! the hash cache is the OS cache's, never a file on the stick.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::{ContentHash, MatchTier};
use library_scan::{scan_single_file, Outcome, Planned, ScanFile};
use mdma_client::LibraryBackend;
use pioneer_import::{read_stick, StickCollection, StickTrack};
use rekordbox_xml::RekordboxTrack;
use track_matcher::{MatchConfidence, MatchResult};

use crate::rekordbox_report::who;
use crate::upload_plan::{plan_files, require_known_files};

/// Where a stick keeps its database, below its root.
pub(crate) const EXPORT_PDB: &str = "PIONEER/rekordbox/export.pdb";

// ---------------------------------------------------------------------------------------------
// Detect

/// What the import path names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImportSource {
    /// A rekordbox XML file.
    Xml(PathBuf),
    /// The root of a rekordbox USB stick.
    Stick(PathBuf),
}

impl ImportSource {
    /// A file is an XML import; a folder with `PIONEER/rekordbox/export.pdb` is a stick; any
    /// other folder is refused (more likely a mistake than an XML import).
    pub(crate) fn of(path: &Path) -> Result<Self, String> {
        if path.is_file() {
            Ok(Self::Xml(path.to_path_buf()))
        } else if path.is_dir() {
            let pdb = path.join(EXPORT_PDB);
            if pdb.is_file() {
                Ok(Self::Stick(path.to_path_buf()))
            } else {
                Err(format!(
                    "not a rekordbox stick: {} not found (an XML import takes the .xml file)",
                    pdb.display()
                ))
            }
        } else if path.exists() {
            Err("not a file or a folder".to_string())
        } else {
            Err("file does not exist".to_string())
        }
    }
}

/// A rekordbox XML file, or the root folder of a rekordbox USB stick (the one holding PIONEER/)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "PATH", complete = files)]
pub(crate) struct ImportPath(pub ImportSource);

impl FromStr for ImportPath {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ImportSource::of(Path::new(s)).map(Self)
    }
}

// ---------------------------------------------------------------------------------------------
// Read

/// `stick_path` (as the pdb names it, `/Contents/A/b.aiff`) as a path relative to the stick's
/// root; none for a path that is empty or leaves the stick (`..`).
fn relative(stick_path: &str) -> Option<&Path> {
    let relative = Path::new(stick_path.trim_start_matches('/'));
    let inside = relative.components().next().is_some()
        && relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    inside.then_some(relative)
}

/// Whether `resolved` (a canonical path) is on the stick whose canonical root is `root`.
fn confined(root: &Path, resolved: &Path) -> bool {
    resolved.starts_with(root)
}

/// A stick's root, canonical: every file read from the stick is found through it and must
/// still be below it once links are followed, so a link on the stick cannot lead the import
/// to read a file elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StickRoot(PathBuf);

impl StickRoot {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let root = path
            .canonicalize()
            .map_err(|e| eyre!("cannot read {}: {e}", path.display()))?;
        Ok(Self(root))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// The file at `stick_path`, canonical; none when it is not there or is outside the stick.
    fn file(&self, stick_path: &str) -> Option<PathBuf> {
        let real = self.0.join(relative(stick_path)?).canonicalize().ok()?;
        confined(&self.0, &real).then_some(real)
    }

    /// The bytes of the file at `stick_path`, opened read-only.
    fn read(&self, stick_path: &str) -> std::io::Result<Vec<u8>> {
        let path = self
            .file(stick_path)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        let mut bytes = Vec::new();
        File::open(path)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// The stick at `root`, read; what could not be read is warned about on `err`. Each track's
/// `location` is its audio file on the stick, as the report names it.
pub(crate) fn read_stick_root(root: &StickRoot, err: &mut dyn Write) -> Result<StickCollection> {
    let pdb = root.read(EXPORT_PDB).map_err(|e| {
        eyre!(
            "cannot read {}: {e}",
            root.path().join(EXPORT_PDB).display()
        )
    })?;
    let mut collection = read_stick(&pdb, |path| root.read(path).ok())
        .map_err(|e| eyre!("{}: {e}", root.path().join(EXPORT_PDB).display()))?;
    for warning in &collection.warnings {
        writeln!(err, "warning: {warning}")?;
    }
    locate_tracks(&mut collection, root.path());
    Ok(collection)
}

/// Each track's `location`: its audio file on the stick at `root`, as a `file://` URI (the
/// form the XML import's `Location` has).
fn locate_tracks(collection: &mut StickCollection, root: &Path) {
    for stick_track in &mut collection.tracks {
        if let Some(relative) = relative(&stick_track.audio_path) {
            stick_track.track.location = rekordbox_xml::path_to_file_uri(&root.join(relative));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Identify

/// Why a file the node knows is left out of the import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Skip {
    /// Deleted on the node (it is in the bin).
    Deleted,
    /// Purged on the node: the audio is gone (or this file stands behind a purged track).
    Purged,
}

impl Skip {
    fn describe(self) -> &'static str {
        match self {
            Self::Deleted => "deleted on the node",
            Self::Purged => "purged on the node",
        }
    }
}

/// What the node says about one audio file of the stick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileState {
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
            Outcome::SameAsEarlier { .. } | Outcome::Unreadable(_) | Outcome::Cancelled => None,
        }
    }
}

/// The state of each planned file by its name (the file's stick path). A twin (the same bytes
/// as an earlier file) has the state of that file.
pub(crate) fn states_of(planned: &[Planned]) -> HashMap<String, FileState> {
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

/// What the node says about each audio file the stick's tracks name, by stick path.
///
/// The files are hashed through the shared scan (the OS hash cache, never a file on the
/// stick) and the node is asked through `KnownFiles`, as `mdma upload` does. A file that
/// cannot be read is warned about on `err` and has no state: its track goes through the
/// metadata ladder.
pub(crate) fn identify(
    library: &LibraryBackend,
    root: &StickRoot,
    tracks: &[StickTrack],
    cache_file: Option<PathBuf>,
    err: &mut dyn Write,
) -> Result<HashMap<String, FileState>> {
    // An old node fails now, not after the hashing.
    require_known_files(library)?;

    let mut seen = HashSet::new();
    let mut files: Vec<ScanFile> = Vec::new();
    for track in tracks {
        let stick_path = &track.audio_path;
        if !seen.insert(stick_path) {
            continue;
        }
        match scanned(root, stick_path) {
            Ok(mut file) => {
                // Called by its stick path: unique, and what the plan is keyed by.
                file.name = stick_path.clone();
                files.push(file);
            }
            Err(reason) => writeln!(err, "warning: {stick_path}: {reason}; not hashed")?,
        }
    }
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let planned = plan_files(library, files, cache_file, None)?;
    for planned in &planned {
        if let Outcome::Unreadable(failure) = &planned.outcome {
            writeln!(
                err,
                "warning: {}: {}; not hashed",
                planned.file.name, failure.reason
            )?;
        }
    }
    Ok(states_of(&planned))
}

/// The audio file at `stick_path` below `root`, as the walk of an upload would find it.
fn scanned(root: &StickRoot, stick_path: &str) -> Result<ScanFile, String> {
    let path = root
        .file(stick_path)
        .filter(|path| path.is_file())
        .ok_or_else(|| "the file is not on the stick".to_string())?;
    let scan = scan_single_file(&path).map_err(|e| e.to_string())?;
    let left_out = scan
        .unsupported
        .into_iter()
        .chain(scan.unreadable)
        .next()
        .map(|(_, reason)| reason);
    scan.files
        .into_iter()
        .next()
        .ok_or_else(|| left_out.unwrap_or_else(|| "the file is left out".to_string()))
}

// ---------------------------------------------------------------------------------------------
// Resolve

/// The tracks of a stick, each matched to a library track or left out, and why.
#[derive(Debug)]
pub(crate) struct Resolution<'a> {
    /// What `apply_import` takes: the tracks that matched, and those that did not (but not the
    /// skipped ones: they are neither matched nor unmatched).
    pub(crate) results: Vec<(&'a RekordboxTrack, MatchResult)>,
    /// The tier of each track the node has as a file.
    same_file: Vec<MatchTier>,
    /// New by hash, matched by metadata: the same track as another file of the library.
    different_file: Vec<&'a RekordboxTrack>,
    /// Deleted or purged on the node.
    skipped: Vec<(&'a RekordboxTrack, Skip)>,
    /// New by hash, and nothing in the library matched by metadata.
    unmatched: usize,
}

/// Match each track of a stick: by its file when the node knows it, otherwise by
/// `by_metadata` (the ADR-047 ladder). A track whose file has no state (it could not be
/// hashed) goes to the ladder too.
pub(crate) fn resolve<'a>(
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
    /// What the resolution decided, for stdout.
    pub(crate) fn summary_lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "Stick: {} tracks",
            self.results.len() + self.skipped.len()
        )];
        for tier in [
            MatchTier::Content,
            MatchTier::EncodedFrom,
            MatchTier::Audio,
            MatchTier::Pcm,
        ] {
            let count = self.same_file.iter().filter(|t| **t == tier).count();
            if count > 0 {
                lines.push(format!("  {count} {}", MatchConfidence::SameFile(tier)));
            }
        }
        if !self.different_file.is_empty() {
            lines.push(format!("  {} {DIFFERENT_FILE}", self.different_file.len()));
        }
        for skip in [Skip::Deleted, Skip::Purged] {
            let count = self.skipped.iter().filter(|(_, s)| *s == skip).count();
            if count > 0 {
                lines.push(format!(
                    "  {count} skipped ({}; not matched, not uploaded)",
                    skip.describe()
                ));
            }
        }
        lines
    }

    /// The tracks that are skipped or matched to another file, one per line, and how many
    /// are not in the library at all, for stderr.
    pub(crate) fn detail_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if !self.different_file.is_empty() {
            lines.push(String::new());
            lines.push(format!("{}:", capitalised(DIFFERENT_FILE)));
            lines.extend(self.different_file.iter().map(|t| format!("  {}", who(t))));
        }
        for skip in [Skip::Deleted, Skip::Purged] {
            let skipped: Vec<_> = self.skipped.iter().filter(|(_, s)| *s == skip).collect();
            if !skipped.is_empty() {
                lines.push(String::new());
                lines.push(format!("Skipped ({}):", skip.describe()));
                lines.extend(skipped.iter().map(|(t, _)| format!("  {}", who(t))));
            }
        }
        if self.unmatched > 0 {
            lines.push(String::new());
            lines.push(format!(
                "{} tracks are not in the library; their audio is not imported yet",
                self.unmatched
            ));
        }
        lines
    }
}

/// How a track found by its metadata, under a file the node does not have, is reported.
const DIFFERENT_FILE: &str = "matched by metadata (different file)";

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Tests

/// A stick of `tracks`, built in memory and read back as if mounted at `/mnt/stick`.
#[cfg(test)]
pub(crate) fn stick_of(tracks: Vec<cdj_media::export::NewTrack>) -> StickCollection {
    use cdj_media::export::{ExportBuilder, ExportDate};
    use cdj_media::layout::{export_pdb_path, StickPath};

    let mut builder = ExportBuilder::new(ExportDate::new(2026, 12, 10).unwrap());
    for track in tracks {
        builder.add_track(track).unwrap();
    }
    let export = builder.build().unwrap();
    let pdb = export.file(&export_pdb_path()).expect("export.pdb");
    let mut collection = read_stick(pdb, |path| {
        let path = StickPath::parse(path).ok()?;
        export.file(&path).map(<[u8]>::to_vec)
    })
    .expect("reads");
    locate_tracks(&mut collection, Path::new("/mnt/stick"));
    collection
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_scan::test_support::hashes;
    use library_scan::HashFailure;
    use pretty_assertions::assert_eq;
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
            resolution.summary_lines(),
            [
                "Stick: 7 tracks",
                "  1 same file (content)",
                "  1 matched by metadata (different file)",
                "  1 skipped (deleted on the node; not matched, not uploaded)",
                "  2 skipped (purged on the node; not matched, not uploaded)",
            ]
        );
        assert_eq!(
            resolution.detail_lines(),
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
            resolution.summary_lines(),
            ["Stick: 1 tracks"],
            "not hashed, so not known to be another file"
        );
    }

    // ---- the directory rule -------------------------------------------------------------

    #[test]
    fn a_stick_root_is_a_stick_a_file_is_xml_and_other_folders_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let stick = dir.path().join("stick");
        std::fs::create_dir_all(stick.join("PIONEER/rekordbox")).unwrap();
        std::fs::write(stick.join(EXPORT_PDB), b"pdb").unwrap();
        let xml = dir.path().join("rekordbox.xml");
        std::fs::write(&xml, b"<DJ_PLAYLISTS/>").unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();

        assert_eq!(ImportSource::of(&stick), Ok(ImportSource::Stick(stick)));
        assert_eq!(ImportSource::of(&xml), Ok(ImportSource::Xml(xml)));
        assert_eq!(
            ImportSource::of(&empty),
            Err(format!(
                "not a rekordbox stick: {}/PIONEER/rekordbox/export.pdb not found \
                 (an XML import takes the .xml file)",
                empty.display()
            ))
        );
        assert_eq!(
            "/definitely/not/here.xml".parse::<ImportPath>(),
            Err("file does not exist".to_string())
        );
    }

    #[test]
    fn a_stick_path_never_leaves_the_stick() {
        assert_eq!(
            relative("/Contents/a.aiff"),
            Some(Path::new("Contents/a.aiff"))
        );
        assert_eq!(relative("/Contents/../../etc/passwd"), None);
        assert_eq!(relative(""), None);
        assert_eq!(relative("/"), None);
        assert!(confined(
            Path::new("/mnt/stick"),
            Path::new("/mnt/stick/a.aiff")
        ));
        assert!(!confined(
            Path::new("/mnt/stick"),
            Path::new("/mnt/stick2/a.aiff")
        ));
        assert!(!confined(Path::new("/mnt/stick"), Path::new("/etc/passwd")));
    }

    /// A link on the stick that leads out of it is not followed: not for the audio, and not
    /// for the analysis files.
    #[test]
    fn a_link_that_leads_out_of_the_stick_is_not_read() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.aiff"), b"secret").unwrap();
        let stick = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(stick.path().join("Contents")).unwrap();
        std::fs::write(stick.path().join("Contents/real.aiff"), b"audio").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.aiff"),
            stick.path().join("Contents/link.aiff"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), stick.path().join("Contents/dir")).unwrap();

        let root = StickRoot::open(stick.path()).unwrap();
        assert_eq!(root.read("/Contents/real.aiff").unwrap(), b"audio");
        assert!(root.file("/Contents/link.aiff").is_none());
        assert!(root.read("/Contents/link.aiff").is_err());
        assert!(root.read("/Contents/dir/secret.aiff").is_err());
        assert!(root.file("/Contents/missing.aiff").is_none());
    }
}

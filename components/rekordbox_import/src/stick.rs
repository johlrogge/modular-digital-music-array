//! The stick input of the rekordbox import (ADR-057, release 1): a rekordbox USB stick read
//! as the same collection model the XML import applies.
//!
//! The stages are: detect (a folder holding `PIONEER/rekordbox/export.pdb`), read
//! (`pioneer_import`, from bytes), identify (hash the audio the pdb lists, ask the node's
//! `KnownFiles`) and resolve (a file the node has is a definitive match; one it deleted or
//! purged is skipped; a new one goes through the metadata ladder). Identify, the only stage
//! that hashes and asks the node, is the host's; it hands over what the node said of each
//! file as upload-plan outcomes ([`states_of`]). Resolve is pure, with the ladder passed in.
//!
//! The stick is only ever opened read-only: files are opened with `File::open` and read.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use library_ipc_client::{ContentHash, MatchTier};
use library_scan::{Outcome, Planned};
use pioneer_import::{read_stick, StickCollection, StickTrack};
use rekordbox_xml::RekordboxTrack;
use track_matcher::{MatchConfidence, MatchResult};

use crate::report::who;
use crate::ImportError;

/// Where a stick keeps its database, below its root.
pub const EXPORT_PDB: &str = "PIONEER/rekordbox/export.pdb";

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
pub struct StickRoot(PathBuf);

impl StickRoot {
    pub fn open(path: &Path) -> Result<Self, ImportError> {
        let root = path.canonicalize().map_err(|error| ImportError::Read {
            path: path.to_path_buf(),
            error,
        })?;
        Ok(Self(root))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The file at `stick_path`, canonical; none when it is not there or is outside the stick.
    pub fn file(&self, stick_path: &str) -> Option<PathBuf> {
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
pub fn read_stick_root(
    root: &StickRoot,
    err: &mut dyn Write,
) -> Result<StickCollection, ImportError> {
    let pdb = root.read(EXPORT_PDB).map_err(|error| ImportError::Read {
        path: root.path().join(EXPORT_PDB),
        error,
    })?;
    let mut collection =
        read_stick(&pdb, |path| root.read(path).ok()).map_err(|error| ImportError::Stick {
            path: root.path().join(EXPORT_PDB),
            error,
        })?;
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
pub enum Skip {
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
            Outcome::SameAsEarlier { .. } | Outcome::Unreadable(_) | Outcome::Cancelled => None,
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
    pub fn summary_lines(&self) -> Vec<String> {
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
    pub fn detail_lines(&self) -> Vec<String> {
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
    use library_scan::ScanFile;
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

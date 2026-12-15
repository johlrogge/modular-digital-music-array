//! The identity ladder of the stick import (ADR-057, amendments 2026-12-14): which bucket each
//! selected stick track is in, and from that which audio comes along. Pure: the host reads the
//! stick, hashes and asks the node; what it learned is passed in. This is the crate's one
//! classifier: [`classify`] over the upload plan's [`Outcome`], and nothing else decides.
//!
//! - L0 (free): the stat of the file, the metadata ladder over the library and the file size
//!   against the library's blobs ([`L0Facts`]); the hash cache's answer, as an [`Outcome`].
//! - L1 (one read): the file's hashes. A FLAC's PcmHash is a full decode, so the host asks for
//!   it only when [`wants_flac_pcm`] says an L0 candidate makes it worth it.
//! - L2: the node's `KnownFiles` answer per file, planned as an [`Outcome`] (`library_scan`
//!   owns the rules, the restore rule included).
//! - L3: a file that is new by every hash is decided by the L0 metadata result.
//!
//! A track the library has is never in [`copy_set`].

use audio_format::AudioFormat;
use library_ipc_client::{ContentHash, MatchTier};
use library_scan::{Hashes, Outcome};
use rekordbox_import_report::{
    BucketKind, MissingReason, PlanEstimate, Selection, SkipKind, TrackRef,
};
use rekordbox_xml::RekordboxPlaylist;
use std::collections::{HashMap, HashSet};
use track_matcher::MatchResult;

use crate::selection::visit_order;

/// How far a pdb's file size may be from a library blob's and still make it a candidate.
pub const SIZE_TOLERANCE: u64 = 1024;

/// What a stat of the audio file on the stick says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stat {
    Present {
        bytes: u64,
    },
    Absent,
    Empty,
    /// The file is there, but it could not be read, not even its size (a permission, a file
    /// the scan leaves out): what its outcome says decides it.
    Unknown,
}

impl Stat {
    /// `size` is the file's size when it exists.
    pub fn of(size: Option<u64>) -> Self {
        match size {
            None => Self::Absent,
            Some(0) => Self::Empty,
            Some(bytes) => Self::Present { bytes },
        }
    }
}

/// Everything known of a track before its file is read (the hash cache's answer is the
/// `Outcome` handed to [`classify`] beside it).
#[derive(Debug, Clone, PartialEq)]
pub struct L0Facts {
    pub stat: Stat,
    /// The metadata ladder (ADR-047) over the library's tracks.
    pub meta: MatchResult,
    /// Library tracks whose blob size is within [`SIZE_TOLERANCE`] of the pdb's file size.
    pub size_candidates: Vec<ContentHash>,
}

impl L0Facts {
    /// What a host that has not consulted the library by metadata knows: a file new by every
    /// hash stays [`Bucket::New`] here, and the metadata ladder is asked after (`stick::resolve`).
    pub fn unprobed(stat: Stat) -> Self {
        Self {
            stat,
            meta: MatchResult::NoMatch(track_matcher::NoMatchReason::NoArtistOrTitle),
            size_candidates: Vec::new(),
        }
    }

    /// Whether L0 found a library track this file could be: a metadata match of any strength,
    /// or a blob of about the same size.
    pub fn has_candidate(&self) -> bool {
        !matches!(self.meta, MatchResult::NoMatch(_)) || !self.size_candidates.is_empty()
    }
}

/// The library tracks (hash, blob size) whose size is within [`SIZE_TOLERANCE`] of `pdb_size`.
pub fn size_candidates(
    pdb_size: u64,
    library: impl IntoIterator<Item = (ContentHash, u64)>,
) -> Vec<ContentHash> {
    library
        .into_iter()
        .filter(|(_, size)| size.abs_diff(pdb_size) <= SIZE_TOLERANCE)
        .map(|(hash, _)| hash)
        .collect()
}

/// L1b: whether the host should decode the file for its PcmHash, `hashes` being the L1 read.
/// Only a FLAC (AIFF and WAV have theirs from the read), only when the read gave none, and only
/// when L0 found a candidate: a decode is the one expensive step.
pub fn wants_flac_pcm(l0: &L0Facts, hashes: &Hashes, format: AudioFormat) -> bool {
    format == AudioFormat::Flac
        && matches!(l0.stat, Stat::Present { .. })
        && hashes.pcm.is_none()
        && l0.has_candidate()
}

/// How the node recognised the same audio under other bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioTier {
    Audio,
    Pcm,
    /// The audio of an MDMA export of the track.
    Exported,
    /// A tier of a newer node this build has no word for: the track is known all the same.
    Newer,
}

impl AudioTier {
    /// The domain tier a match is worded with; a newer node's is worded as audio.
    pub fn match_tier(self) -> MatchTier {
        match self {
            Self::Audio | Self::Newer => MatchTier::Audio,
            Self::Pcm => MatchTier::Pcm,
            Self::Exported => MatchTier::Exported,
        }
    }
}

/// Where a stick track ends up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bucket {
    /// The node has the file (`converted`: the original it was converted from).
    SameFile {
        converted: bool,
        entity: ContentHash,
    },
    /// The node has the same audio under other bytes.
    SameAudio {
        tier: AudioTier,
        entity: ContentHash,
    },
    /// New by every hash, and the metadata definitely matches a library track: not copied,
    /// applied, reported "matched by metadata (different file)".
    SameTrack { entity: ContentHash },
    /// The library has nothing like it: copied.
    New { hashes: Hashes },
    /// Purged, but the file's own bytes are the purged track's: copied, which restores it.
    Restore { entity: ContentHash, hashes: Hashes },
    /// Deleted or purged on the node, and stays so.
    Skipped(SkipKind),
    /// No file, an empty one, one that could not be read, or bytes that are not their hash.
    Broken(MissingReason),
    /// New by every hash, and several library tracks match by metadata: not copied, reported
    /// as `# missing … (ambiguous)` with its candidates.
    Ambiguous { candidates: Vec<ContentHash> },
}

impl Bucket {
    /// Whether the file's audio is copied to the node.
    pub fn copies(&self) -> bool {
        matches!(self, Self::New { .. } | Self::Restore { .. })
    }

    /// The hashes of the file a copy would send.
    pub fn hashes(&self) -> Option<&Hashes> {
        match self {
            Self::New { hashes } | Self::Restore { hashes, .. } => Some(hashes),
            _ => None,
        }
    }

    /// The bucket as the plan names it.
    pub fn kind(&self) -> BucketKind {
        match self {
            Self::SameFile { .. } => BucketKind::SameFile,
            Self::SameAudio { .. } => BucketKind::SameAudio,
            Self::SameTrack { .. } => BucketKind::SameTrack,
            Self::New { .. } => BucketKind::New,
            Self::Restore { .. } => BucketKind::Restore,
            Self::Skipped(skip) => BucketKind::Skipped(*skip),
            Self::Broken(_) => BucketKind::Broken,
            Self::Ambiguous { .. } => BucketKind::Ambiguous,
        }
    }

    /// Why the track does not resolve to a library track *now*, for a playlist's `# missing`
    /// line. None for a track that does. A track that is copied resolves after the ingest, and
    /// the playlist is written then; until then it is missing as new (or as restorable).
    pub fn missing_reason(&self) -> Option<MissingReason> {
        match self {
            Self::SameFile { .. } | Self::SameAudio { .. } | Self::SameTrack { .. } => None,
            Self::New { .. } => Some(MissingReason::NotInLibrary),
            Self::Restore { .. } => Some(MissingReason::Purged),
            Self::Skipped(skip) => Some((*skip).into()),
            Self::Broken(reason) => Some(reason.clone()),
            Self::Ambiguous { .. } => Some(MissingReason::Ambiguous),
        }
    }
}

/// What the metadata ladder says of a file new by every hash (L3). A weak match (probably
/// another version) is new: its audio comes along.
enum ByMetadata {
    Track(ContentHash),
    Ambiguous(Vec<ContentHash>),
    New,
}

fn by_metadata(meta: &MatchResult) -> ByMetadata {
    match meta {
        MatchResult::Definitive(entity, _) => ByMetadata::Track(entity.clone()),
        MatchResult::Ambiguous(candidates, _) => ByMetadata::Ambiguous(candidates.clone()),
        MatchResult::Weak { .. } | MatchResult::NoMatch(_) => ByMetadata::New,
    }
}

/// The bucket of one track from L0 and the upload plan's outcome for its file.
///
/// None when the file has no bucket of its own: no outcome (not asked yet), a cancelled
/// hashing, or a twin (`SameAsEarlier`), which has the bucket of the file it repeats (the
/// caller looks it up, see `stick::states_of`).
pub fn classify(l0: &L0Facts, outcome: Option<&Outcome>) -> Option<Bucket> {
    match l0.stat {
        Stat::Absent => return Some(Bucket::Broken(MissingReason::Absent)),
        Stat::Empty => return Some(Bucket::Broken(MissingReason::Empty)),
        Stat::Present { .. } | Stat::Unknown => {}
    }
    Some(match outcome? {
        Outcome::New { hashes } => match by_metadata(&l0.meta) {
            ByMetadata::Track(entity) => Bucket::SameTrack { entity },
            ByMetadata::Ambiguous(candidates) => Bucket::Ambiguous { candidates },
            ByMetadata::New => Bucket::New {
                hashes: hashes.clone(),
            },
        },
        Outcome::Have { converted, entity } => Bucket::SameFile {
            converted: *converted,
            entity: entity.clone(),
        },
        Outcome::Retagged { by, entity } => match by {
            MatchTier::Audio => same_audio(AudioTier::Audio, entity),
            MatchTier::Pcm => same_audio(AudioTier::Pcm, entity),
            MatchTier::Exported => same_audio(AudioTier::Exported, entity),
            // (a retag is by an audio tier; the file tiers are `Have`)
            MatchTier::Content | MatchTier::EncodedFrom => Bucket::SameFile {
                converted: *by == MatchTier::EncodedFrom,
                entity: entity.clone(),
            },
        },
        Outcome::KnownByNewer { entity } => same_audio(AudioTier::Newer, entity),
        Outcome::Deleted { .. } => Bucket::Skipped(SkipKind::Deleted),
        Outcome::Purged { .. } => Bucket::Skipped(SkipKind::Purged),
        Outcome::Restore { entity, hashes } => Bucket::Restore {
            entity: entity.clone(),
            hashes: hashes.clone(),
        },
        Outcome::Unreadable(_) => Bucket::Broken(MissingReason::Unreadable),
        Outcome::SameAsEarlier { .. } | Outcome::Cancelled => return None,
    })
}

fn same_audio(tier: AudioTier, entity: &ContentHash) -> Bucket {
    Bucket::SameAudio {
        tier,
        entity: entity.clone(),
    }
}

/// A stick track and its bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judged {
    pub track: TrackRef,
    pub bucket: Bucket,
}

/// The tracks whose audio is copied: the chosen playlists' tracks and the orphans the selection
/// keeps, in selection order, when the audio kind is on, and only those in a copying bucket. A
/// track the library has is in none. Two tracks that are one file (the same content hash) are
/// copied once, at the first.
///
/// `judged` must be in collection order: orphans are visited in the order given.
pub fn copy_set(
    selection: &Selection,
    playlists: &[RekordboxPlaylist],
    judged: &[Judged],
) -> Vec<TrackRef> {
    if !selection.kinds.audio {
        return Vec::new();
    }
    let by_id: HashMap<u32, &Judged> = judged.iter().map(|j| (j.track.rekordbox_id, j)).collect();
    let mut sent: HashSet<&ContentHash> = HashSet::new();
    visit_order(
        selection,
        playlists,
        judged.iter().map(|j| j.track.rekordbox_id),
    )
    .into_iter()
    .filter_map(|id| by_id.get(&id))
    .filter(|j| j.bucket.copies())
    .filter(|j| j.bucket.hashes().is_some_and(|h| sent.insert(&h.content)))
    .map(|j| j.track.clone())
    .collect()
}

/// A stick track as the instant estimate sees it.
#[derive(Debug, Clone)]
pub struct Probe {
    pub track: TrackRef,
    pub l0: L0Facts,
    /// What the hash cache and the library's facts already say of the file, as an outcome.
    pub cached: Option<Outcome>,
}

/// The bucket one track is estimated to be in, from L0 and the cache only, and why it does not
/// resolve to a library track now (none when it does; see [`Bucket::missing_reason`]). A track
/// with nothing read or cached is judged by its metadata alone: a definitive match is the same
/// track, several are ambiguous, anything else is new.
pub fn estimate_of(probe: &Probe) -> (BucketKind, Option<MissingReason>) {
    match classify(&probe.l0, probe.cached.as_ref()) {
        Some(bucket) => (bucket.kind(), bucket.missing_reason()),
        None => match by_metadata(&probe.l0.meta) {
            ByMetadata::Track(_) => (BucketKind::SameTrack, None),
            ByMetadata::Ambiguous(_) => (BucketKind::Ambiguous, Some(MissingReason::Ambiguous)),
            ByMetadata::New => (BucketKind::New, Some(MissingReason::NotInLibrary)),
        },
    }
}

/// The estimate for the tracks `selection` chooses, from L0 and the cache only (no file is
/// read, the node is not asked). Tracks that name one file count once (by location).
/// `probes` are in collection order.
pub fn plan_estimate(
    selection: &Selection,
    playlists: &[RekordboxPlaylist],
    probes: &[Probe],
) -> PlanEstimate {
    let by_id: HashMap<u32, &Probe> = probes.iter().map(|p| (p.track.rekordbox_id, p)).collect();
    let mut estimate = PlanEstimate::default();
    let mut seen: HashSet<&str> = HashSet::new();
    let chosen = visit_order(
        selection,
        playlists,
        probes.iter().map(|p| p.track.rekordbox_id),
    );
    for probe in chosen.iter().filter_map(|id| by_id.get(id)) {
        if !seen.insert(&probe.track.location) {
            continue;
        }
        match estimate_of(probe).0 {
            BucketKind::SameFile | BucketKind::SameAudio | BucketKind::SameTrack => {
                estimate.likely_in_library += 1;
            }
            BucketKind::New | BucketKind::Restore => {
                estimate.to_bring_in += 1;
                if let Stat::Present { bytes } = probe.l0.stat {
                    estimate.bytes += bytes;
                }
            }
            BucketKind::Ambiguous => estimate.ambiguous += 1,
            BucketKind::Broken => estimate.broken += 1,
            BucketKind::Skipped(_) => estimate.skipped += 1,
            BucketKind::Unknown => {}
        }
    }
    estimate
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_scan::test_support::hashes;
    use library_scan::HashFailure;
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::{Kinds, Orphaned, PlaylistId, PlaylistSelection};
    use track_matcher::{AmbiguityReason, MatchConfidence, NoMatchReason};

    fn entity(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    fn no_match() -> MatchResult {
        MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
    }

    fn l0(meta: MatchResult) -> L0Facts {
        L0Facts {
            stat: Stat::Present { bytes: 1_000 },
            meta,
            size_candidates: vec![],
        }
    }

    fn definitive() -> MatchResult {
        MatchResult::Definitive(entity('m'), MatchConfidence::ArtistTitleDuration)
    }

    fn weak() -> MatchResult {
        MatchResult::Weak {
            hash: entity('w'),
            library_secs: 90,
        }
    }

    fn have(converted: bool) -> Outcome {
        Outcome::Have {
            converted,
            entity: entity('a'),
        }
    }

    fn retagged(by: MatchTier) -> Outcome {
        Outcome::Retagged {
            by,
            entity: entity('a'),
        }
    }

    fn new() -> Outcome {
        Outcome::New { hashes: hashes(1) }
    }

    #[test]
    fn every_outcome_has_its_bucket_and_the_metadata_decides_only_for_new_files() {
        let a = entity('a');
        let plain = l0(no_match());
        let ambiguous = l0(MatchResult::Ambiguous(
            vec![entity('x'), entity('y')],
            AmbiguityReason::WithinTolerance,
        ));
        let table = [
            // same file, whatever the metadata says
            (
                l0(definitive()),
                have(false),
                Bucket::SameFile {
                    converted: false,
                    entity: a.clone(),
                },
            ),
            (
                plain.clone(),
                have(true),
                Bucket::SameFile {
                    converted: true,
                    entity: a.clone(),
                },
            ),
            // same audio
            (
                plain.clone(),
                retagged(MatchTier::Audio),
                same_audio(AudioTier::Audio, &a),
            ),
            (
                plain.clone(),
                retagged(MatchTier::Pcm),
                same_audio(AudioTier::Pcm, &a),
            ),
            (
                plain.clone(),
                retagged(MatchTier::Exported),
                same_audio(AudioTier::Exported, &a),
            ),
            // a tier of a newer node: a known track, not copied, not unknown
            (
                plain.clone(),
                Outcome::KnownByNewer { entity: a.clone() },
                same_audio(AudioTier::Newer, &a),
            ),
            // new by every hash: the metadata decides
            (
                l0(definitive()),
                new(),
                Bucket::SameTrack {
                    entity: entity('m'),
                },
            ),
            (plain.clone(), new(), Bucket::New { hashes: hashes(1) }),
            (l0(weak()), new(), Bucket::New { hashes: hashes(1) }),
            (
                ambiguous,
                new(),
                Bucket::Ambiguous {
                    candidates: vec![entity('x'), entity('y')],
                },
            ),
            // skipped, and restored by the file's own bytes (library_scan decides which)
            (
                l0(definitive()),
                Outcome::Deleted { entity: a.clone() },
                Bucket::Skipped(SkipKind::Deleted),
            ),
            (
                plain.clone(),
                Outcome::Purged { entity: a.clone() },
                Bucket::Skipped(SkipKind::Purged),
            ),
            (
                plain.clone(),
                Outcome::Restore {
                    entity: a.clone(),
                    hashes: hashes(2),
                },
                Bucket::Restore {
                    entity: a,
                    hashes: hashes(2),
                },
            ),
            (
                plain.clone(),
                Outcome::Unreadable(HashFailure {
                    kind: std::io::ErrorKind::NotFound,
                    reason: "gone".into(),
                }),
                Bucket::Broken(MissingReason::Unreadable),
            ),
        ];
        for (facts, outcome, want) in table {
            assert_eq!(classify(&facts, Some(&outcome)), Some(want), "{outcome:?}");
        }
    }

    #[test]
    fn a_twin_a_cancelled_file_and_an_unasked_one_have_no_bucket_of_their_own() {
        let facts = l0(no_match());
        for outcome in [
            Some(Outcome::SameAsEarlier { first: "a".into() }),
            Some(Outcome::Cancelled),
            None,
        ] {
            assert_eq!(classify(&facts, outcome.as_ref()), None, "{outcome:?}");
        }
    }

    #[test]
    fn a_broken_file_is_broken_before_anything_else() {
        for (stat, reason) in [
            (Stat::Absent, MissingReason::Absent),
            (Stat::Empty, MissingReason::Empty),
        ] {
            let facts = L0Facts {
                stat,
                ..l0(no_match())
            };
            for outcome in [Some(have(false)), None] {
                assert_eq!(
                    classify(&facts, outcome.as_ref()),
                    Some(Bucket::Broken(reason.clone()))
                );
            }
        }
        // a file that is there and cannot be read is decided by its outcome: unreadable, broken
        let unknown = L0Facts::unprobed(Stat::Unknown);
        assert_eq!(
            classify(
                &unknown,
                Some(&Outcome::Unreadable(library_scan::HashFailure {
                    kind: std::io::ErrorKind::PermissionDenied,
                    reason: "permission denied".into(),
                }))
            ),
            Some(Bucket::Broken(MissingReason::Unreadable))
        );
        assert_eq!(Stat::of(None), Stat::Absent);
        assert_eq!(Stat::of(Some(0)), Stat::Empty);
        assert_eq!(Stat::of(Some(5)), Stat::Present { bytes: 5 });
    }

    #[test]
    fn a_bucket_names_its_kind_whether_it_copies_and_why_it_is_missing() {
        let e = entity('a');
        let cases = [
            (
                Bucket::New { hashes: hashes(1) },
                BucketKind::New,
                true,
                Some(MissingReason::NotInLibrary),
            ),
            (
                Bucket::Restore {
                    entity: e.clone(),
                    hashes: hashes(1),
                },
                BucketKind::Restore,
                true,
                Some(MissingReason::Purged),
            ),
            (
                Bucket::SameFile {
                    converted: false,
                    entity: e.clone(),
                },
                BucketKind::SameFile,
                false,
                None,
            ),
            (
                same_audio(AudioTier::Newer, &e),
                BucketKind::SameAudio,
                false,
                None,
            ),
            (
                Bucket::SameTrack { entity: e },
                BucketKind::SameTrack,
                false,
                None,
            ),
            (
                Bucket::Skipped(SkipKind::Purged),
                BucketKind::Skipped(SkipKind::Purged),
                false,
                Some(MissingReason::Purged),
            ),
            (
                Bucket::Skipped(SkipKind::Deleted),
                BucketKind::Skipped(SkipKind::Deleted),
                false,
                Some(MissingReason::Deleted),
            ),
            (
                Bucket::Ambiguous { candidates: vec![] },
                BucketKind::Ambiguous,
                false,
                Some(MissingReason::Ambiguous),
            ),
            (
                Bucket::Broken(MissingReason::HashMismatch),
                BucketKind::Broken,
                false,
                Some(MissingReason::HashMismatch),
            ),
        ];
        for (bucket, kind, copies, reason) in cases {
            assert_eq!(bucket.kind(), kind, "{bucket:?}");
            assert_eq!(bucket.copies(), copies, "{bucket:?}");
            assert_eq!(bucket.missing_reason(), reason, "{bucket:?}");
        }
    }

    // ---- L1b: the FLAC decode ----------------------------------------------------------

    #[test]
    fn only_a_flac_with_a_candidate_is_decoded() {
        let without_pcm = Hashes {
            pcm: None,
            ..hashes(1)
        };
        let by_metadata = l0(weak());
        let by_size = L0Facts {
            size_candidates: vec![entity('s')],
            ..l0(no_match())
        };
        assert!(wants_flac_pcm(
            &by_metadata,
            &without_pcm,
            AudioFormat::Flac
        ));
        assert!(wants_flac_pcm(&by_size, &without_pcm, AudioFormat::Flac));
        assert!(
            !wants_flac_pcm(&l0(no_match()), &without_pcm, AudioFormat::Flac),
            "no candidate: no decode"
        );
        assert!(
            !wants_flac_pcm(&by_size, &hashes(1), AudioFormat::Flac),
            "already has it"
        );
        for format in [
            AudioFormat::Aiff,
            AudioFormat::Wav,
            AudioFormat::Mp3,
            AudioFormat::M4a,
        ] {
            assert!(
                !wants_flac_pcm(&by_size, &without_pcm, format),
                "{format:?}"
            );
        }
        let absent = L0Facts {
            stat: Stat::Absent,
            ..by_size
        };
        assert!(!wants_flac_pcm(&absent, &without_pcm, AudioFormat::Flac));
    }

    #[test]
    fn a_size_within_a_kibibyte_is_a_candidate() {
        let library = [
            (entity('a'), 10_000),
            (entity('b'), 10_000 + 1_024),
            (entity('c'), 10_000 - 1_024),
            (entity('d'), 10_000 + 1_025),
            (entity('e'), 5),
        ];
        assert_eq!(
            size_candidates(10_000, library),
            [entity('a'), entity('b'), entity('c')]
        );
    }

    // ---- the copy set -------------------------------------------------------------------

    fn track(id: u32) -> TrackRef {
        TrackRef {
            who: format!("T{id}"),
            artist: None,
            title: format!("T{id}"),
            rekordbox_id: id,
            location: format!("/Contents/{id}.aiff"),
        }
    }

    fn playlist(name: &str, ids: &[u32]) -> RekordboxPlaylist {
        RekordboxPlaylist {
            name: name.to_string(),
            path: vec![name.to_string()],
            track_ids: ids.to_vec(),
        }
    }

    fn selection(playlists: PlaylistSelection, orphaned: Orphaned, audio: bool) -> Selection {
        Selection {
            playlists,
            orphaned,
            kinds: Kinds {
                audio,
                ..Kinds::default()
            },
            ..Selection::default()
        }
    }

    fn judged() -> Vec<Judged> {
        let j = |id, bucket| Judged {
            track: track(id),
            bucket,
        };
        let restore = || Bucket::Restore {
            entity: entity('r'),
            hashes: hashes(5),
        };
        vec![
            j(1, Bucket::New { hashes: hashes(1) }),
            j(
                2,
                Bucket::SameTrack {
                    entity: entity('m'),
                },
            ), // chosen, but the library has it
            j(3, Bucket::New { hashes: hashes(3) }), // in an unchosen playlist
            j(4, Bucket::New { hashes: hashes(4) }), // an orphan
            j(5, restore()),                         // an orphan
            j(
                6,
                Bucket::SameFile {
                    converted: false,
                    entity: entity('a'),
                },
            ),
            j(7, Bucket::Skipped(SkipKind::Deleted)),
        ]
    }

    fn lists() -> Vec<RekordboxPlaylist> {
        vec![playlist("A", &[1, 2, 6, 7]), playlist("B", &[3])]
    }

    fn ids(copied: Vec<TrackRef>) -> Vec<u32> {
        copied.into_iter().map(|t| t.rekordbox_id).collect()
    }

    #[test]
    fn orphans_follow_their_choice_and_only_chosen_playlists_bring_audio() {
        let only_a = || PlaylistSelection::Only(vec![PlaylistId::new(["A"])]);
        let copied = |orphaned| {
            ids(copy_set(
                &selection(only_a(), orphaned, true),
                &lists(),
                &judged(),
            ))
        };
        assert_eq!(copied(Orphaned::None), [1]);
        assert_eq!(copied(Orphaned::All), [1, 4, 5]);
        assert_eq!(copied(Orphaned::Only(vec![5, 3])), [1, 5]);
    }

    #[test]
    fn nothing_is_copied_without_the_audio_kind_and_a_library_track_never_is() {
        let all = PlaylistSelection::All { first: vec![] };
        assert!(copy_set(
            &selection(all.clone(), Orphaned::All, false),
            &lists(),
            &judged()
        )
        .is_empty());
        let copied = ids(copy_set(
            &selection(all, Orphaned::All, true),
            &lists(),
            &judged(),
        ));
        assert_eq!(copied, [1, 3, 4, 5]);
        for library_track in [2, 6, 7] {
            assert!(!copied.contains(&library_track));
        }
    }

    #[test]
    fn two_tracks_that_are_one_file_are_copied_once() {
        let mut twins = judged();
        twins[3].bucket = Bucket::New { hashes: hashes(1) }; // 4 is the bytes of 1
        let all = PlaylistSelection::All { first: vec![] };
        let copied = ids(copy_set(
            &selection(all, Orphaned::All, true),
            &lists(),
            &twins,
        ));
        assert_eq!(copied, [1, 3, 5]);
    }

    // ---- the estimate -------------------------------------------------------------------

    #[test]
    fn the_estimate_tallies_the_buckets_from_l0_and_the_cache_alone() {
        let present = |bytes| Stat::Present { bytes };
        let probe = |id, stat, meta, cached| Probe {
            track: track(id),
            l0: L0Facts {
                stat,
                meta,
                size_candidates: vec![],
            },
            cached,
        };
        let probes = [
            probe(1, present(100), no_match(), Some(have(false))), // cache hit: in the library
            probe(2, present(100), no_match(), Some(new())),       // cache says new
            probe(3, present(200), definitive(), None),            // metadata
            probe(4, present(300), no_match(), None),              // to bring in
            probe(
                5,
                present(400),
                MatchResult::Ambiguous(vec![entity('x')], AmbiguityReason::Isrc),
                None,
            ),
            probe(6, Stat::Absent, no_match(), None),
            probe(7, Stat::Empty, no_match(), None),
            probe(8, present(500), no_match(), None), // in no chosen playlist
            probe(
                9,
                present(50),
                no_match(),
                Some(Outcome::Deleted {
                    entity: entity('d'),
                }),
            ),
            // the same file as track 4: counted once
            Probe {
                track: TrackRef {
                    location: track(4).location,
                    ..track(10)
                },
                l0: l0(no_match()),
                cached: None,
            },
        ];
        let lists = [playlist("A", &[1, 2, 3, 4, 5, 6, 7, 9, 10])];
        let selection = selection(
            PlaylistSelection::Only(vec![PlaylistId::new(["A"])]),
            Orphaned::None,
            true,
        );
        assert_eq!(
            plan_estimate(&selection, &lists, &probes),
            PlanEstimate {
                likely_in_library: 2,
                to_bring_in: 2,
                bytes: 400,
                ambiguous: 1,
                broken: 2,
                skipped: 1,
            }
        );
    }
}

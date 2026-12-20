//! The identity ladder of the stick import (ADR-057, amendments 2026-12-14): which bucket each
//! selected stick track is in, and from that which audio comes along. Pure: the host reads the
//! stick, hashes and asks the node; what it learned is passed in. This is the crate's one
//! classifier: [`classify`] over the upload plan's [`Outcome`], and nothing else decides.
//!
//! - L0 (free): the stat of the file, the metadata ladder over the library and the file size
//!   against the library's blobs ([`L0Facts`]); the hash cache's answer, as an [`Outcome`].
//! - L1 (one read): the file's hashes (a FLAC's PcmHash, a full decode, is not computed). A
//!   file the metadata and its size say is probably a library track is not read at all
//!   ([`probably_the_same`], ADR-066).
//! - L2: the node's `KnownFiles` answer per file, planned as an [`Outcome`] (`library_scan`
//!   owns the rules, the restore rule included).
//! - L3: a file that is new by every hash is decided by the L0 metadata result.
//!
//! A track the library has is never in [`copy_set`].

use audio_format::AudioFormat;
use library_ipc_client::{ContentHash, MatchTier, TrackInfo};
use library_scan::{Hashes, Outcome};
use rekordbox_import_report::{
    BucketKind, MissingReason, PlanEstimate, Selection, SkipKind, TrackRef,
};
use rekordbox_xml::RekordboxPlaylist;
use std::collections::{HashMap, HashSet};
use track_matcher::{MatchConfidence, MatchResult};

use crate::pcm_header::PcmHeader;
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

/// The fixed part of the slack a FLAC on the stick may have against the library track and still
/// be probably the same file ([`probably_the_same`]): what rekordbox (or an export) adds of its
/// own to a whole file, tags with artwork above all.
pub const PROBABLE_SLACK_BYTES: u64 = 1 << 20;
/// The part of that slack that grows with the file: 1 % of the expected size.
pub const PROBABLE_SLACK_PERCENT: u64 = 1;
/// The slack of a lossy file (MP3, M4A), whose tags are taken off before it is compared
/// ([`crate::tag_size`]): at most 64 KiB, and at most 0.5 % of its expected audio. Its audio is
/// expected to weigh the library's bitrate over the library's length, which a 128 kbit/s and a
/// 160 kbit/s encoding of the same length are far apart on (25 %).
pub const LOSSY_SLACK_BYTES: u64 = 64 << 10;
/// 0.5 %, in thousandths.
pub const LOSSY_SLACK_PER_MILLE: u64 = 5;

/// How far apart, in milliseconds, the length of an AIFF or WAV on the stick and the library
/// track's may be and still be probably the same audio ([`probably_the_same`]): a conversion
/// keeps the length, give or take the padding of a codec.
pub const PCM_LENGTH_TOLERANCE_MS: u64 = 20;

/// A stick file as the probable tier sees it, measured without reading its audio, by what its
/// format lets be compared (the host measures it once, by the file's format):
///
/// - FLAC: the bytes of the whole file.
/// - MP3 and M4A: the bytes of the audio when its tags could be told apart
///   ([`crate::tag_size`]), with the format they are of (the library's bitrate is compared only
///   against its own file of that format).
/// - AIFF and WAV: what the file's own header says ([`crate::pcm_header`]), when it could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measured {
    Whole(u64),
    Lossy {
        format: AudioFormat,
        audio: Option<u64>,
    },
    Pcm(Option<PcmHeader>),
}

/// What the metadata ladder found when it was not one library track by more than artist and
/// title ([`Miss::NotDefinitive`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Found {
    #[error("several library tracks match")]
    Ambiguous,
    #[error("only a weak match, probably another version")]
    Weak,
    #[error("no library track matches")]
    Nothing,
}

/// A fact the library keeps of a track, and may lack ([`Miss::LibraryCannotSay`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LibraryFact {
    #[error("file size")]
    FileSize,
    #[error("bitrate")]
    Bitrate,
    #[error("length")]
    Length,
    #[error("channels")]
    Channels,
}

/// How a number of channels is said.
fn channels_said(channels: &u16) -> String {
    match channels {
        1 => "mono".to_string(),
        2 => "stereo".to_string(),
        n => format!("{n} channels"),
    }
}

/// How the format of the library's own file is said.
fn format_said(format: &Option<AudioFormat>) -> &'static str {
    format.as_ref().map_or("not known", AudioFormat::extension)
}

/// Why a stick file is not probably a library track: why it is read. Said in plain words in the
/// debug log, one line per file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Miss {
    #[error("the metadata does not match one library track definitely: {0}")]
    NotDefinitive(Found),
    #[error("only the artist and the title match")]
    ArtistTitleOnly,
    #[error("the file is not in a format that is compared")]
    UnknownFormat,
    #[error("the file cannot be opened: {0}")]
    Unopenable(std::io::ErrorKind),
    #[error("the library would not give the track: {0}")]
    LibraryUnavailable(String),
    #[error("the library cannot say the track's {0}")]
    LibraryCannotSay(LibraryFact),
    #[error(
        "the stick's file is {}, the library's own is {}: their bitrates say nothing of each other",
        .stick.extension(),
        format_said(.library)
    )]
    OtherFormatInLibrary {
        stick: AudioFormat,
        library: Option<AudioFormat>,
    },
    #[error("the header of the file cannot be read")]
    HeaderUnreadable,
    #[error("the tags of the file cannot be told from its audio")]
    AudioSizeUnknown,
    #[error(
        "{} on the stick, {} in the library",
        channels_said(.stick),
        channels_said(.library)
    )]
    ChannelsDiffer { stick: u16, library: u16 },
    #[error("{stick_ms} ms long on the stick, {library_ms} ms in the library")]
    LengthOff { stick_ms: u64, library_ms: u64 },
    #[error("{actual} bytes, where {expected} (give or take {slack}) were expected")]
    SizeOff {
        expected: u64,
        actual: u64,
        slack: u64,
    },
}

/// What a stick file would weigh, and how far off it may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expected {
    pub bytes: u64,
    pub slack: u64,
}

impl Expected {
    fn holds(self, actual: u64) -> Result<(), Miss> {
        if actual.abs_diff(self.bytes) <= self.slack {
            return Ok(());
        }
        Err(Miss::SizeOff {
            expected: self.bytes,
            actual,
            slack: self.slack,
        })
    }
}

/// A FLAC is expected to be the library's own file, the whole of it, with 1 MiB + 1 %.
fn flac_expected(library: &TrackInfo) -> Result<Expected, Miss> {
    let bytes = library
        .audio
        .file_size
        .ok_or(Miss::LibraryCannotSay(LibraryFact::FileSize))?
        .bytes();
    Ok(Expected {
        bytes,
        slack: PROBABLE_SLACK_BYTES + bytes * PROBABLE_SLACK_PERCENT / 100,
    })
}

/// An MP3 or M4A is expected to hold the library's bitrate over its length, in its audio without
/// its tags, with min(64 KiB, 0.5 %); only when the library's own file is of the same format (by
/// its blob's extension), since a bitrate says nothing across codecs.
fn lossy_expected(format: AudioFormat, library: &TrackInfo) -> Result<Expected, Miss> {
    let library_format = library_format(library);
    if library_format != Some(format) {
        return Err(Miss::OtherFormatInLibrary {
            stick: format,
            library: library_format,
        });
    }
    let kbps = library
        .audio
        .bitrate
        .map(|bitrate| u64::from(bitrate.value()))
        .filter(|kbps| *kbps > 0)
        .ok_or(Miss::LibraryCannotSay(LibraryFact::Bitrate))?;
    let length_ms = library
        .length_ms()
        .filter(|ms| *ms > 0)
        .ok_or(Miss::LibraryCannotSay(LibraryFact::Length))?;
    // kbit/s × ms / 8 = bytes
    let bytes = kbps * length_ms / 8;
    Ok(Expected {
        bytes,
        slack: LOSSY_SLACK_BYTES.min(bytes * LOSSY_SLACK_PER_MILLE / 1000),
    })
}

/// A PCM file is compared by what a conversion keeps: its channels, and its length (its frames
/// over its own sample rate, from its header) within [`PCM_LENGTH_TOLERANCE_MS`] of the library's.
fn same_pcm(header: Option<PcmHeader>, library: &TrackInfo) -> Result<(), Miss> {
    let channels = library
        .audio
        .channels
        .ok_or(Miss::LibraryCannotSay(LibraryFact::Channels))?;
    let library_ms = library
        .length_ms()
        .ok_or(Miss::LibraryCannotSay(LibraryFact::Length))?;
    let header = header.ok_or(Miss::HeaderUnreadable)?;
    let library_channels = u16::from(channels.value());
    if header.channels() != library_channels {
        return Err(Miss::ChannelsDiffer {
            stick: header.channels(),
            library: library_channels,
        });
    }
    let stick_ms = header.length_ms();
    if stick_ms.abs_diff(library_ms) > PCM_LENGTH_TOLERANCE_MS {
        return Err(Miss::LengthOff {
            stick_ms,
            library_ms,
        });
    }
    Ok(())
}

/// The format of the library's own file, by its blob's extension; none when it does not say.
fn library_format(library: &TrackInfo) -> Option<AudioFormat> {
    let blob = library.blob_path.as_deref()?;
    std::path::Path::new(blob)
        .extension()
        .and_then(|ext| ext.to_str())
        .and_then(AudioFormat::from_extension)
}

/// The library track the metadata names, when it is exactly one by more than artist and title (a
/// duration, an ISRC); or why the file is not probably it.
pub fn definitive_entity(meta: &MatchResult) -> Result<ContentHash, Miss> {
    match meta {
        MatchResult::Definitive(_, MatchConfidence::ArtistTitleOnly) => Err(Miss::ArtistTitleOnly),
        MatchResult::Definitive(entity, _) => Ok(entity.clone()),
        MatchResult::Ambiguous(..) => Err(Miss::NotDefinitive(Found::Ambiguous)),
        MatchResult::Weak { .. } => Err(Miss::NotDefinitive(Found::Weak)),
        MatchResult::NoMatch(_) => Err(Miss::NotDefinitive(Found::Nothing)),
    }
}

/// Whether a stick file `measured` is probably the library track `library` without
/// reading its audio, or why it is not ([`Miss`]):
///
/// - AIFF and WAV: the channels are the library's, and the length (the file's frames over its
///   own sample rate) is within [`PCM_LENGTH_TOLERANCE_MS`] of the library's, either way.
/// - FLAC: the whole file weighs the library's own, within 1 MiB + 1 %.
/// - MP3 and M4A: the audio without its tags weighs the library's bitrate over its length,
///   within min(64 KiB, 0.5 %).
///
/// A library that cannot say what the file would be, or a file whose header or tags could not be
/// told, never makes it probable: it is read.
pub fn probably_the_same(measured: Measured, library: &TrackInfo) -> Result<(), Miss> {
    match measured {
        Measured::Pcm(header) => same_pcm(header, library),
        Measured::Whole(bytes) => flac_expected(library)?.holds(bytes),
        Measured::Lossy { format, audio } => {
            let expected = lossy_expected(format, library)?;
            expected.holds(audio.ok_or(Miss::AudioSizeUnknown)?)
        }
    }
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
    /// Not read at all: the metadata definitely matches one library track and the file is what
    /// that track's audio would be ([`probably_the_same`]). Applied like `SameTrack`, nothing
    /// read or copied (ADR-057 amendment 2026-12-15); a selection that asks to check these
    /// (`verify_probable`) reads them instead.
    Probable { entity: ContentHash },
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
            // (the plan's word for a track matched by metadata; the job counts its own tier)
            Self::SameTrack { .. } | Self::Probable { .. } => BucketKind::SameTrack,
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
            Self::SameFile { .. }
            | Self::SameAudio { .. }
            | Self::SameTrack { .. }
            | Self::Probable { .. } => None,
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
    if !selection.kinds().audio {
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

    /// A library track of `seconds`: 44.1 kHz, 16 bit, stereo, `kbps`, its file `file_size`.
    fn library_track(seconds: u64, kbps: u32, file_size: u64) -> TrackInfo {
        use library_ipc_client::{BitDepth, Bitrate, Channels, DurationMs, SampleRate};
        let mut info = TrackInfo::new(entity('m'));
        info.audio.duration_ms = Some(DurationMs::new(seconds * 1000));
        info.audio.sample_rate = Some(SampleRate::new(44_100));
        info.audio.bit_depth = Some(BitDepth::new(16));
        info.audio.channels = Some(Channels::new(2));
        info.audio.bitrate = Some(Bitrate::new(kbps));
        info.audio.file_size = Some(storage_primitives::ByteSize::new(file_size));
        info.blob_path = Some("ab/abcd.mp3".into());
        info
    }

    fn whole(file: u64) -> Measured {
        Measured::Whole(file)
    }

    /// An MP3 or M4A whose audio, tags taken off, is `audio` bytes.
    fn lossy(format: AudioFormat, audio: u64) -> Measured {
        Measured::Lossy {
            format,
            audio: Some(audio),
        }
    }

    /// A stick file whose header says `pcm` (`None`: it could not be read).
    fn pcm(pcm: Option<PcmHeader>) -> Measured {
        Measured::Pcm(pcm)
    }

    fn header(channels: u16, sample_rate: u32, frames: u64) -> PcmHeader {
        PcmHeader::new(channels, sample_rate, frames).unwrap()
    }

    /// The stick file `bytes` of an AIFF, measured as the host does.
    fn aiff(bytes: Vec<u8>) -> Measured {
        let size = bytes.len() as u64;
        let header = crate::pcm_header::aiff_header(size, &mut std::io::Cursor::new(bytes));
        assert!(header.is_some(), "the AIFF of the test has a header");
        pcm(header)
    }

    /// A library track of 100 ms: 44.1 kHz, 16 bit, stereo.
    fn library_of_100_ms() -> TrackInfo {
        let mut library = library_track(0, 1411, 10_000_000);
        library.audio.duration_ms = Some(library_ipc_client::DurationMs::new(100));
        library
    }

    #[test]
    fn a_pcm_file_is_compared_by_what_a_conversion_keeps_not_by_its_bit_depth_rate_or_chunks() {
        use audio_fixtures::testkit::AiffBuilder;
        let library = library_of_100_ms();
        let same = |builder: AiffBuilder| probably_the_same(aiff(builder.build()), &library);
        let hundred_ms = AiffBuilder::new().frames(4_410);
        assert_eq!(same(hundred_ms.clone()), Ok(()));
        // a 24-bit copy of a 16-bit track
        assert_eq!(same(hundred_ms.clone().bits(24)), Ok(()));
        // 5 MB of artwork around the samples
        assert_eq!(
            same(hundred_ms.clone().id3(vec![0; 5_000_000])),
            Ok(()),
            "artwork"
        );
        // another sample rate, as long
        assert_eq!(same(AiffBuilder::new().rate(48_000).frames(4_800)), Ok(()));
        assert_eq!(
            same(AiffBuilder::new().rate(96_000).bits(24).frames(9_600)),
            Ok(())
        );
        // another length: another track
        assert_eq!(
            same(AiffBuilder::new().frames(88_200)),
            Err(Miss::LengthOff {
                stick_ms: 2_000,
                library_ms: 100
            })
        );
        // a WAV is compared the same way
        let wav = pcm(Some(header(2, 48_000, 4_800)));
        assert_eq!(probably_the_same(wav, &library), Ok(()));
    }

    #[test]
    fn the_length_may_be_20_ms_off_either_way_and_no_more() {
        let mut library = library_track(0, 1411, 10_000_000);
        library.audio.duration_ms = Some(library_ipc_client::DurationMs::new(360_000));
        // (a rate of 1 kHz: a frame is a millisecond)
        let at = |ms| {
            let stick = pcm(Some(header(2, 1_000, ms)));
            probably_the_same(stick, &library)
        };
        assert_eq!(at(360_000 + 19), Ok(()));
        assert_eq!(at(360_000 - 19), Ok(()));
        assert_eq!(at(360_000 + PCM_LENGTH_TOLERANCE_MS), Ok(()));
        assert_eq!(
            at(360_000 + 21),
            Err(Miss::LengthOff {
                stick_ms: 360_021,
                library_ms: 360_000
            })
        );
        assert_eq!(
            at(360_000 - 21),
            Err(Miss::LengthOff {
                stick_ms: 359_979,
                library_ms: 360_000
            })
        );
    }

    #[test]
    fn a_mono_file_is_not_a_stereo_track() {
        let library = library_of_100_ms();
        let mono = pcm(Some(header(1, 1_000, 100)));
        assert_eq!(
            probably_the_same(mono, &library),
            Err(Miss::ChannelsDiffer {
                stick: 1,
                library: 2
            })
        );
    }

    #[test]
    fn a_pcm_file_is_never_probable_when_the_library_or_the_file_cannot_say() {
        let stick = pcm(Some(header(2, 1_000, 100)));
        let mut library = library_of_100_ms();
        assert_eq!(probably_the_same(stick, &library), Ok(()));
        // an unreadable header
        assert_eq!(
            probably_the_same(pcm(None), &library),
            Err(Miss::HeaderUnreadable)
        );
        library.audio.channels = None;
        assert_eq!(
            probably_the_same(stick, &library),
            Err(Miss::LibraryCannotSay(LibraryFact::Channels))
        );
        let mut library = library_of_100_ms();
        library.audio.duration_ms = None;
        assert_eq!(
            probably_the_same(stick, &library),
            Err(Miss::LibraryCannotSay(LibraryFact::Length))
        );
    }

    #[test]
    fn a_flac_is_probable_within_a_mebibyte_and_one_percent_of_the_library_file() {
        let library = library_track(360, 1411, 40_000_000);
        let slack = (1 << 20) + 400_000;
        let flac = |bytes| probably_the_same(whole(bytes), &library);
        assert_eq!(flac(40_000_000 + 700_000), Ok(()));
        assert_eq!(flac(40_000_000 + slack), Ok(()));
        assert_eq!(flac(40_000_000 - slack), Ok(()));
        assert_eq!(
            flac(40_000_000 + slack + 1),
            Err(Miss::SizeOff {
                expected: 40_000_000,
                actual: 40_000_000 + slack + 1,
                slack
            })
        );
    }

    #[test]
    fn a_128k_mp3_of_a_160k_track_of_the_same_length_is_not_probable_however_tagged() {
        // five minutes at 160 kbit/s: 6 000 000 bytes of audio
        let library = library_track(300, 160, 6_200_000);
        let slack = 30_000; // 0.5 % (under 64 KiB)
        let mp3 = |audio| probably_the_same(lossy(AudioFormat::Mp3, audio), &library);
        // the same encoding with 500 kB of artwork in its ID3 tag: its audio is the same
        assert_eq!(mp3(6_000_000), Ok(()));
        assert_eq!(mp3(6_000_000 + slack), Ok(()));
        assert_eq!(
            mp3(6_000_000 + slack + 1),
            Err(Miss::SizeOff {
                expected: 6_000_000,
                actual: 6_000_000 + slack + 1,
                slack
            })
        );
        // a 128 kbit/s encoding of the same five minutes: 4 800 000 bytes of audio
        assert!(mp3(4_800_000).is_err());
        // tags that could not be told from the audio: read, not guessed
        let untold = Measured::Lossy {
            format: AudioFormat::Mp3,
            audio: None,
        };
        assert_eq!(
            probably_the_same(untold, &library),
            Err(Miss::AudioSizeUnknown)
        );
    }

    #[test]
    fn a_lossy_file_is_probable_only_against_a_library_file_of_its_own_format() {
        // the same bitrate and length as an M4A in the library: another codec, so read
        let mut library = library_track(300, 160, 6_200_000);
        library.blob_path = Some("ab/abcd.m4a".into());
        let mp3 = lossy(AudioFormat::Mp3, 6_000_000);
        let m4a = lossy(AudioFormat::M4a, 6_000_000);
        assert_eq!(
            probably_the_same(mp3, &library),
            Err(Miss::OtherFormatInLibrary {
                stick: AudioFormat::Mp3,
                library: Some(AudioFormat::M4a)
            })
        );
        assert_eq!(probably_the_same(m4a, &library), Ok(()));
        // a library that does not say its format: read
        library.blob_path = None;
        assert_eq!(
            probably_the_same(m4a, &library),
            Err(Miss::OtherFormatInLibrary {
                stick: AudioFormat::M4a,
                library: None
            })
        );
    }

    #[test]
    fn a_long_lossy_file_is_allowed_64_kib_at_most() {
        // 2 hours at 320 kbit/s: 288 MB, of which 0.5 % would be 1.44 MB
        let mut library = library_track(7_200, 320, 290_000_000);
        library.blob_path = Some("ab/abcd.m4a".into());
        let expected = 320 * 7_200_000 / 8;
        let slack = 64 << 10;
        let m4a = |audio| probably_the_same(lossy(AudioFormat::M4a, audio), &library);
        assert_eq!(
            m4a(expected + slack + 1),
            Err(Miss::SizeOff {
                expected,
                actual: expected + slack + 1,
                slack
            })
        );
        assert_eq!(m4a(expected + slack), Ok(()));
    }

    #[test]
    fn a_library_that_cannot_say_what_the_file_weighs_never_makes_it_probable() {
        let mut library = library_track(360, 1411, 10_000_000);
        let stick = lossy(AudioFormat::Mp3, 63_495_000);
        library.audio.bitrate = None;
        assert_eq!(
            probably_the_same(stick, &library),
            Err(Miss::LibraryCannotSay(LibraryFact::Bitrate))
        );
        // a bitrate or a length of zero is what is missing, said as that
        library.audio.bitrate = Some(library_ipc_client::Bitrate::new(0));
        assert_eq!(
            probably_the_same(stick, &library),
            Err(Miss::LibraryCannotSay(LibraryFact::Bitrate))
        );
        library.audio.bitrate = Some(library_ipc_client::Bitrate::new(1411));
        library.audio.duration_ms = Some(library_ipc_client::DurationMs::new(0));
        assert_eq!(
            probably_the_same(stick, &library),
            Err(Miss::LibraryCannotSay(LibraryFact::Length))
        );
        library.audio.file_size = None;
        assert_eq!(
            probably_the_same(whole(10_000_000), &library),
            Err(Miss::LibraryCannotSay(LibraryFact::FileSize))
        );
    }

    #[test]
    fn the_metadata_is_definitive_by_more_than_artist_and_title_or_says_what_it_found() {
        assert_eq!(definitive_entity(&definitive()), Ok(entity('m')));
        let title_only = MatchResult::Definitive(entity('m'), MatchConfidence::ArtistTitleOnly);
        assert_eq!(definitive_entity(&title_only), Err(Miss::ArtistTitleOnly));
        let ambiguous = MatchResult::Ambiguous(vec![entity('x')], AmbiguityReason::Isrc);
        let not_definitive = |found| Err(Miss::NotDefinitive(found));
        assert_eq!(
            definitive_entity(&ambiguous),
            not_definitive(Found::Ambiguous)
        );
        assert_eq!(definitive_entity(&weak()), not_definitive(Found::Weak));
        assert_eq!(
            definitive_entity(&no_match()),
            not_definitive(Found::Nothing)
        );
    }

    #[test]
    fn a_miss_says_in_plain_words_why_the_file_is_read() {
        let said = |miss: Miss| miss.to_string();
        let channels = |stick, library| said(Miss::ChannelsDiffer { stick, library });
        assert_eq!(channels(1, 2), "mono on the stick, stereo in the library");
        assert_eq!(
            channels(6, 1),
            "6 channels on the stick, mono in the library"
        );
        assert_eq!(
            said(Miss::LengthOff {
                stick_ms: 5,
                library_ms: 90
            }),
            "5 ms long on the stick, 90 ms in the library"
        );
        assert_eq!(
            said(Miss::LibraryCannotSay(LibraryFact::Length)),
            "the library cannot say the track's length"
        );
        assert_eq!(
            said(Miss::HeaderUnreadable),
            "the header of the file cannot be read"
        );
        assert_eq!(
            said(Miss::NotDefinitive(Found::Weak)),
            "the metadata does not match one library track definitely: only a weak match, \
             probably another version"
        );
        assert_eq!(
            said(Miss::Unopenable(std::io::ErrorKind::PermissionDenied)),
            "the file cannot be opened: permission denied"
        );
        assert!(said(Miss::OtherFormatInLibrary {
            stick: AudioFormat::Mp3,
            library: None
        })
        .starts_with("the stick's file is mp3, the library's own is not known"));
    }

    #[test]
    fn a_probable_track_is_applied_like_the_same_track_and_never_copied() {
        let probable = Bucket::Probable {
            entity: entity('m'),
        };
        assert_eq!(probable.kind(), BucketKind::SameTrack);
        assert_eq!(probable.missing_reason(), None);
        assert!(!probable.copies());
        assert_eq!(probable.hashes(), None);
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
            mode: rekordbox_import_report::Mode::Import(Kinds {
                audio,
                ..Kinds::default()
            }),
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

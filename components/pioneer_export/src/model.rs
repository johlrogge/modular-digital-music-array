//! What goes into a stick and what comes out of building one.

use std::fmt;

use library_ipc_protocol::{ContentHash, TrackInfo};
use storage_primitives::Placement;

/// A track to put on the stick: what the node projects of it, plus the tags the caller decides
/// from the track's facts (the same ones for every export, so the stick and the rekordbox export
/// agree on a track's genre, label, year and comment).
#[derive(Debug, Clone)]
pub struct StickTrack {
    pub info: TrackInfo,
    pub year: Option<u16>,
    pub comment: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    /// The track's cover as the node serves it (PNG or JPEG), when it has one and the caller
    /// fetched it. The pipeline turns it into the stick's artwork.
    pub cover: Option<Vec<u8>>,
    /// What the library remembers of an earlier export of this track to the stick being written
    /// (the caller looks it up for this stick's volume). The pipeline keeps the file there when
    /// it is still the same, by its metadata alone, and writes the track otherwise.
    pub placed: Option<Placement>,
}

impl StickTrack {
    pub fn hash(&self) -> &ContentHash {
        &self.info.content_hash
    }

    /// `Artist - Title`, for messages.
    pub fn display_name(&self) -> String {
        let artist = self.info.artist.as_deref().unwrap_or("Unknown Artist");
        let title = self.info.title.as_deref().unwrap_or("Unknown");
        format!("{artist} - {title}")
    }
}

/// A playlist to write at the root of the stick; its tracks in order.
#[derive(Debug, Clone)]
pub struct StickPlaylist {
    pub name: String,
    pub tracks: Vec<StickTrack>,
}

/// A calendar day: the date added of a track the library has no date for, and, as the export
/// builder's date, the analysis date of all. cdj-media reads no clock, so the caller gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Day {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

/// Why a track is not on the stick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// The written file's rate is not 44.1 or 48 kHz; the transcoder never upsamples.
    UnsupportedRate(u32),
    /// The written file's depth is not 16 or 24 bits.
    UnsupportedDepth(u8),
    /// 4 GiB or more.
    TooLarge(u64),
    /// The written file is no plain AIFF.
    BadAudio(String),
    /// cdj-media refused the track.
    Refused(String),
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedRate(rate) => {
                write!(
                    f,
                    "sample rate {rate} Hz (the players take 44100 and 48000)"
                )
            }
            Self::UnsupportedDepth(bits) => {
                write!(f, "{bits}-bit audio (the players take 16 and 24)")
            }
            Self::TooLarge(bytes) => write!(f, "the file is {bytes} bytes, 4 GiB or more"),
            Self::BadAudio(why) => write!(f, "{why}"),
            Self::Refused(why) => write!(f, "refused by the export writer: {why}"),
        }
    }
}

/// A track left off the stick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub hash: ContentHash,
    pub name: String,
    pub reason: SkipReason,
}

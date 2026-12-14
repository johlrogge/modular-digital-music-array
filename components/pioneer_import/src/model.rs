//! What [`read_stick`](crate::read_stick) returns.

use rekordbox_xml::xml::{RekordboxPlaylist, RekordboxTrack};

/// Everything read from a stick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StickCollection {
    /// The tracks, in `export.pdb` id order.
    pub tracks: Vec<StickTrack>,
    /// The playlists, flattened to their leaves as the XML parser flattens folders: a
    /// folder is not a playlist, and a playlist's name is its own, not its path. In tree
    /// order. `track_ids` are the stick's track ids, [`RekordboxTrack::track_id`].
    pub playlists: Vec<RekordboxPlaylist>,
    /// What could not be read or was left out, for the user. Never an error.
    pub warnings: Vec<StickWarning>,
}

/// Something the reader could not read or left out. The track is meant by its stick id
/// ([`RekordboxTrack::track_id`](rekordbox_xml::xml::RekordboxTrack::track_id)).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StickWarning {
    /// The track names no analysis file, and no analysis file names it.
    NoAnalysisPath { track_id: u32 },
    /// The analysis file is not on the stick.
    MissingAnalysis { track_id: u32, path: String },
    /// The analysis file could not be read: it does not decode, it belongs to another track,
    /// its path is no stick path, or the stick failed to read it.
    UnreadableAnalysis {
        track_id: u32,
        path: String,
        error: String,
    },
    /// The rating is not 0 to 5 stars; the track counts as unrated.
    Rating { track_id: u32, rating: u8 },
    /// A hot cue slot beyond H (8 slots), which the model has no `Num` for; the cue is left out.
    CueSlot { track_id: u32, slot: u32 },
    /// A cue that is neither a point nor a loop is left out.
    UnknownCueSpan { track_id: u32 },
    /// Beats with a tempo of 0 are left out of the grid.
    ZeroTempo { track_id: u32, beats: usize },
    /// A playlist entry names a track that is not on the stick. `playlist` is the playlist's
    /// path, its folders and its own name joined by `/`.
    PlaylistEntry { playlist: String, track_id: u32 },
    /// A playlist or folder the tree does not reach from its root: in a cycle, or inside a
    /// playlist.
    UnreachablePlaylist { playlist_id: u32, name: String },
    /// Anything else the stick reader found wrong with the stick (cdj-media's `Issue`), in its
    /// own words.
    Stick { text: String },
}

impl std::fmt::Display for StickWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAnalysisPath { track_id } => {
                write!(f, "track {track_id}: names no analysis file")
            }
            Self::MissingAnalysis { track_id, path } => {
                write!(f, "track {track_id}: analysis file {path} is missing")
            }
            Self::UnreadableAnalysis {
                track_id,
                path,
                error,
            } => write!(f, "track {track_id}: analysis file {path}: {error}"),
            Self::Rating { track_id, rating } => write!(
                f,
                "track {track_id}: rating {rating} is not 0 to 5 stars; counted as unrated"
            ),
            Self::CueSlot { track_id, slot } => write!(
                f,
                "track {track_id}: a cue in hot cue slot {slot} is left out (A to H only)"
            ),
            Self::UnknownCueSpan { track_id } => {
                write!(
                    f,
                    "track {track_id}: a cue that is no point or loop is left out"
                )
            }
            Self::ZeroTempo { track_id, beats } => write!(
                f,
                "track {track_id}: {beats} beats with a tempo of 0 are left out of the grid"
            ),
            Self::PlaylistEntry { playlist, track_id } => {
                write!(
                    f,
                    "playlist {playlist}: track {track_id} is not on the stick"
                )
            }
            Self::UnreachablePlaylist { playlist_id, name } => write!(
                f,
                "playlist {playlist_id} ({name}) is not reachable from the root and is left out"
            ),
            Self::Stick { text } => f.write_str(text),
        }
    }
}

/// One track of a stick.
#[derive(Clone, Debug, PartialEq)]
pub struct StickTrack {
    /// The source-neutral rekordbox model of the track: text, key (`tonality`, as the stick
    /// names it), rating (stars × 51), tempo (`average_bpm`), length (`total_time`), the
    /// beat grid as `tempo` anchors and the cues as `position_marks`. `track_id` is the
    /// stick's id; `location` is empty, the file is at [`audio_path`](Self::audio_path).
    pub track: RekordboxTrack,
    /// The audio file's path on the stick, e.g. `/Contents/Artist/Album/Track.aiff`; empty
    /// when the stick's path is empty or no stick path (a [`StickWarning::Stick`] says so).
    pub audio_path: String,
}

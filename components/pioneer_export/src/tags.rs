//! The tags of a track on a stick, and where they come from.
//!
//! Two steps, each in one place so every export agrees and the stick import can compare in
//! the stick's own form (ADR-057): [`export_tags`] decides year, label, comment and genre from
//! what the node projects of a track (the single fold, never raw fact history), and
//! [`stick_tags`] maps a [`StickTrack`] to the tags the stick holds.

use library_ipc_protocol::TrackInfo;

use crate::model::StickTrack;

/// The tags every export of a track (rekordbox XML, CDJ stick) decides from what the node
/// projects, in one place so the exports agree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportTags {
    /// `Year`, else `RecordingYear`; a year that is no `u16` is none.
    pub year: Option<u16>,
    pub label: Option<String>,
    pub comment: Option<String>,
    /// `MainGenre`, else `FullGenre`.
    pub genre: Option<String>,
}

/// The tags of `track` for export, from what the node projects: `Year` else
/// `RecordingYear`; `MainGenre` else `FullGenre`.
pub fn export_tags(track: &TrackInfo) -> ExportTags {
    ExportTags {
        year: track
            .year
            .or(track.recording_year)
            .and_then(|y| u16::try_from(y).ok()),
        label: track.label.clone(),
        comment: track.comment.clone(),
        genre: track.genre.clone().or_else(|| track.full_genre.clone()),
    }
}

impl StickTrack {
    /// `info` with the tags [`export_tags`] decides for it, and no cover.
    pub fn tagged(info: TrackInfo) -> Self {
        let tags = export_tags(&info);
        Self {
            year: tags.year,
            comment: tags.comment.filter(|c| !c.is_empty()),
            genre: tags.genre,
            label: tags.label,
            cover: None,
            placed: None,
            info,
        }
    }
}

/// The tags of a track as the stick holds them: what the export writes, and what the stick
/// import reads back. Empty text and 0 are "none".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StickTags {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub label: String,
    pub comment: String,
    pub isrc: String,
    pub year: u16,
    pub track_number: u32,
    pub disc_number: u16,
}

/// The tags `source` has on a stick. The one mapping the export writes (`map_track`).
pub fn stick_tags(source: &StickTrack) -> StickTags {
    let info = &source.info;
    StickTags {
        title: info.title.clone().unwrap_or_default(),
        artist: info.artist.clone().unwrap_or_default(),
        album: info.album.clone().unwrap_or_default(),
        album_artist: info.album_artist.clone().unwrap_or_default(),
        genre: source.genre.clone().unwrap_or_default(),
        label: source.label.clone().unwrap_or_default(),
        comment: source.comment.clone().unwrap_or_default(),
        isrc: info.isrc.clone().unwrap_or_default(),
        year: source.year.unwrap_or(0),
        track_number: info.track_number.unwrap_or(0),
        disc_number: info
            .disc_number
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_protocol::ContentHash;

    fn track() -> TrackInfo {
        TrackInfo::new(ContentHash::new("abcd1234"))
    }

    #[test]
    fn export_tags_take_the_projected_fields_in_the_rekordbox_order() {
        let mut track = track();
        track.recording_year = Some(2003);
        track.full_genre = Some("Detroit Techno".into());
        track.label = Some("L".into());
        track.comment = Some("nice".into());
        let tags = export_tags(&track);
        assert_eq!(tags.year, Some(2003));
        assert_eq!(tags.genre.as_deref(), Some("Detroit Techno"));
        assert_eq!(tags.label.as_deref(), Some("L"));
        assert_eq!(tags.comment.as_deref(), Some("nice"));
        // MainGenre beats FullGenre, Year beats RecordingYear.
        track.genre = Some("Techno".into());
        track.year = Some(2021);
        let tags = export_tags(&track);
        assert_eq!(tags.genre.as_deref(), Some("Techno"));
        assert_eq!(tags.year, Some(2021));
    }

    #[test]
    fn export_tags_of_a_bare_track_are_empty_and_read_years() {
        let mut track = track();
        let tags = export_tags(&track);
        assert_eq!(tags, ExportTags::default());
        track.year = Some(2025);
        assert_eq!(export_tags(&track).year, Some(2025));
        track.year = Some(1_000_000);
        assert_eq!(export_tags(&track).year, None);
    }

    /// The tags are the node's current fold (the projection's, see its tests for a changed
    /// Year and a retracted Comment), never raw fact history: the export writes exactly what
    /// the track says now, and no comment when it has none.
    #[test]
    fn export_tags_write_the_current_year_and_no_retracted_comment() {
        let mut track = track();
        track.year = Some(2020);
        track.recording_year = Some(2001);
        track.comment = None;
        let tags = export_tags(&track);
        assert_eq!(tags.year, Some(2020));
        assert_eq!(tags.comment, None);
    }

    #[test]
    fn stick_tags_carry_album_artist_and_isrc_from_the_projection() {
        let mut info = track();
        info.album_artist = Some("Various".into());
        info.isrc = Some("GBAYE0000001".into());
        let tags = stick_tags(&StickTrack::tagged(info));
        assert_eq!(tags.album_artist, "Various");
        assert_eq!(tags.isrc, "GBAYE0000001");
    }
}

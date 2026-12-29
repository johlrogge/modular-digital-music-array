//! A stick, read through cdj-media's [`Stick`] (ADR-024), as the rekordbox model.
//!
//! cdj-media answers in music terms: the tracks with their text, My Tags and audio file, the
//! playlist tree, each track's grid and cues, and what is wrong with the stick. This module
//! only maps those answers to the source-neutral model and words what it leaves out.

use std::collections::BTreeSet;
use std::error::Error as _;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

use cdj_media::anlz::{CueSpan, HotCueSlot};
use cdj_media::pdb::TrackId;
use cdj_media::stick::{
    HotCue, Issue, MemoryCue, PlaylistKind, PlaylistNode as StickNode, Stick, StickDate,
    StickSource, TrackInfo,
};
use cdj_media::{DecodeError, ReadErrorKind};
use rekordbox_xml::xml::{
    flatten_playlists, GridEvidence, PlaylistNode, PositionMark, RATING_PER_STAR,
};
use rekordbox_xml::{ext_to_kind, Cues, MyTag, RekordboxTrack};

use crate::grid::stick_beats;
use crate::model::{StickCollection, StickTrack, StickWarning};

/// The hot cue slots the model has a `Num` for: A to H, `Num` 0 to 7.
const HOT_CUE_SLOTS: std::ops::RangeInclusive<u32> = 1..=8;

/// Why a stick can not be read at all: its `export.pdb` is missing, can not be read, or does
/// not decode.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The stick has no `export.pdb`.
    #[error("export.pdb is missing")]
    Missing,
    /// The source failed to read `export.pdb`.
    #[error("export.pdb: {0}")]
    Io(#[source] io::Error),
    /// `export.pdb` does not decode.
    #[error("export.pdb: {0}")]
    Pdb(#[source] DecodeError),
}

impl From<cdj_media::ReadError> for ReadError {
    fn from(error: cdj_media::ReadError) -> Self {
        let cdj_media::ReadError { kind, .. } = error;
        match kind {
            ReadErrorKind::Missing => Self::Missing,
            ReadErrorKind::Io(error) => Self::Io(error),
            ReadErrorKind::Decode(error) => Self::Pdb(error),
            // (opening reads no other path; a newer kind is still a failure to read it)
            other => Self::Io(io::Error::other(other)),
        }
    }
}

/// Reads the stick `source` holds: `export.pdb`, `exportExt.pdb` (the My Tags) and the
/// analysis files of its tracks.
///
/// What is wrong with the stick, a missing or undecodable analysis file included, is a
/// warning of the result and never an error; a track keeps its text without grid and cues.
/// Only an `export.pdb` that is missing or does not decode is an error.
pub fn read_stick(source: impl StickSource) -> Result<StickCollection, ReadError> {
    let stick = Stick::open(source)?;
    let mut warnings = Vec::new();
    let tracks: Vec<StickTrack> = stick
        .tracks()
        .map(|info| read_track(&stick, info, &mut warnings))
        .collect();
    let on_stick: BTreeSet<u32> = tracks.iter().map(|t| t.track.track_id).collect();
    let roots = stick
        .playlists()
        .into_iter()
        .filter_map(|node| tree_node(node, &on_stick))
        .collect();
    let playlists = flatten_playlists(roots);
    warnings.extend(stick.issues().iter().map(issue_warning));
    Ok(StickCollection {
        tracks,
        playlists,
        warnings,
    })
}

/// The model of one track: every field the stick states, and its grid and cues.
fn read_track(
    stick: &Stick<impl StickSource>,
    info: TrackInfo,
    warnings: &mut Vec<StickWarning>,
) -> StickTrack {
    let track_id = info.id.get();
    let rating = if info.rating > 5 {
        warnings.push(StickWarning::Rating {
            track_id,
            rating: info.rating,
        });
        0
    } else {
        u32::from(info.rating) * RATING_PER_STAR
    };
    let (tempo, cues) = analysis(stick, info.id, warnings);
    let audio_path = info
        .audio
        .path
        .as_ref()
        .map(|path| path.as_str().to_owned())
        .unwrap_or_default();
    let ext = Path::new(&audio_path)
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_lowercase();
    let positive = |n: u32| Some(n).filter(|&n| n > 0);

    StickTrack {
        track: RekordboxTrack {
            track_id,
            name: info.title.unwrap_or_default(),
            artist: info.artist.unwrap_or_default(),
            album: info.album.unwrap_or_default(),
            genre: info.genre.unwrap_or_default(),
            kind: ext_to_kind(&ext).to_owned(),
            size: u64::from(info.audio.file_size),
            total_time: u32::from(info.duration_secs),
            average_bpm: info.tempo.map(|bpm| bpm.centi() as f32 / 100.0),
            tonality: info.key,
            track_number: info.track_number,
            disc_number: info.disc_number.map(u32::from),
            year: info.year.map(|year| year.to_string()),
            label: info.label,
            comment: info.comment,
            date_added: date_added(info.date_added, track_id, warnings),
            bitrate: positive(info.audio.bitrate),
            sample_rate: positive(info.audio.sample_rate),
            location: String::new(),
            album_artist: info.album_artist,
            composer: info.composer,
            remixer: info.remixer,
            original_artist: info.original_artist,
            mix_name: info.mix_name,
            isrc: info.isrc,
            colour: info.color.map(|c| c.name).filter(|name| !name.is_empty()),
            lyricist: info.lyricist,
            release_date: info.release_date,
            message: info.message,
            play_count: positive(u32::from(info.play_count)),
            rating,
            tempo,
            cues,
            my_tags: info
                .my_tags
                .into_iter()
                .map(|tag| MyTag {
                    category: tag.category,
                    name: tag.name,
                })
                .collect(),
        },
        audio_path,
    }
}

/// The grid and cues of track `id`; an empty grid and [`Cues::Unread`], with a warning, when it
/// has no analysis file or the file can not be read.
fn analysis(
    stick: &Stick<impl StickSource>,
    id: TrackId,
    warnings: &mut Vec<StickWarning>,
) -> (GridEvidence, Cues) {
    let track_id = id.get();
    let unread = (GridEvidence::default(), Cues::Unread);
    let found = match stick.analysis(id) {
        Ok(Some(found)) => found,
        Ok(None) => {
            warnings.push(StickWarning::NoAnalysisPath { track_id });
            return unread;
        }
        Err(cdj_media::ReadError { path, kind, .. }) => {
            warnings.push(match kind {
                ReadErrorKind::Missing => StickWarning::MissingAnalysis { track_id, path },
                kind => StickWarning::UnreadableAnalysis {
                    track_id,
                    path,
                    error: error_text(&kind),
                },
            });
            return unread;
        }
    };
    let tempo = stick_beats(&found.beat_grid);
    let skipped = tempo.beats_without_tempo();
    if skipped > 0 {
        warnings.push(StickWarning::ZeroTempo {
            track_id,
            beats: skipped,
        });
    }
    let mut marks = hot_marks(&found.hot_cues, track_id, warnings);
    marks.extend(memory_marks(&found.memory_cues, track_id, warnings));
    (tempo, Cues::Stated(marks))
}

/// What went wrong, with its cause: `does not decode: <where and why>`.
fn error_text(kind: &ReadErrorKind) -> String {
    match kind.source() {
        Some(cause) => format!("{kind}: {cause}"),
        None => kind.to_string(),
    }
}

/// Hot cues as `<POSITION_MARK>`s: slot A to H as `Num` 0 to 7. A cue in a slot past H is
/// left out, with a warning.
fn hot_marks(
    cues: &[HotCue],
    track_id: u32,
    warnings: &mut Vec<StickWarning>,
) -> Vec<PositionMark> {
    cues.iter()
        .filter_map(|cue| {
            let num = hot_num(cue.slot, track_id, warnings)?;
            mark(num, &cue.span, track_id, warnings)
        })
        .collect()
}

/// Memory cues as `<POSITION_MARK>`s, `Num` -1.
fn memory_marks(
    cues: &[MemoryCue],
    track_id: u32,
    warnings: &mut Vec<StickWarning>,
) -> Vec<PositionMark> {
    cues.iter()
        .filter_map(|cue| mark(-1, &cue.span, track_id, warnings))
        .collect()
}

/// The `Num` of hot cue slot `slot`; none, with a warning, past H.
fn hot_num(slot: HotCueSlot, track_id: u32, warnings: &mut Vec<StickWarning>) -> Option<i32> {
    let slot = slot.to_u32();
    if HOT_CUE_SLOTS.contains(&slot) {
        Some((slot - 1) as i32)
    } else {
        warnings.push(StickWarning::CueSlot { track_id, slot });
        None
    }
}

/// A cue as a `<POSITION_MARK>`: a point as type 0, a loop as type 4 with an end, no name.
/// A cue that is neither is left out, with a warning.
fn mark(
    num: i32,
    span: &CueSpan,
    track_id: u32,
    warnings: &mut Vec<StickWarning>,
) -> Option<PositionMark> {
    let seconds = |ms: u32| f64::from(ms) / 1000.0;
    let (mark_type, start, end) = match span {
        CueSpan::Point(at) => (0, at.get(), None),
        CueSpan::Loop { start, end } => (4, start.get(), Some(end.get())),
        _ => {
            warnings.push(StickWarning::UnknownCueSpan { track_id });
            return None;
        }
    };
    Some(PositionMark {
        name: String::new(),
        mark_type,
        start_seconds: seconds(start),
        end_seconds: end.map(seconds),
        num,
    })
}

/// A node of the stick's playlist tree as the model's. A playlist entry naming a track that is
/// not on the stick is left out; cdj-media words it as an [`Issue`].
fn tree_node(node: StickNode, on_stick: &BTreeSet<u32>) -> Option<PlaylistNode> {
    let StickNode { name, kind, .. } = node;
    match kind {
        PlaylistKind::Folder(children) => {
            let children = children
                .into_iter()
                .filter_map(|child| tree_node(child, on_stick))
                .collect();
            Some(PlaylistNode::named_folder(name, children))
        }
        PlaylistKind::Playlist(entries) => {
            let track_ids = entries
                .into_iter()
                .map(|id| id.get())
                .filter(|id| on_stick.contains(id))
                .collect();
            Some(PlaylistNode::playlist(name, track_ids))
        }
        // (a kind of node a newer cdj-media knows holds no playlist of today's model)
        _ => None,
    }
}

/// What the stick reader found wrong, as a warning in cdj-media's own words: a playlist entry
/// of a missing track ([`Issue::MissingPlaylistTrack`]) and a playlist shown at the top level
/// ([`Issue::PlaylistMoved`]) included.
fn issue_warning(issue: &Issue) -> StickWarning {
    StickWarning::Stick {
        text: issue.to_string(),
    }
}

/// The `date_added` of a track as the model's `YYYY-MM-DD` text; none, with a warning, when the
/// stick holds text that is no date.
fn date_added(
    date: Option<StickDate>,
    track_id: u32,
    warnings: &mut Vec<StickWarning>,
) -> Option<String> {
    match date? {
        StickDate::Date(date) => Some(date.to_string()),
        StickDate::Text(text) => {
            warnings.push(StickWarning::DateAdded { track_id, text });
            None
        }
        // (a form of date a newer cdj-media knows is none of today's: said as it is shown)
        other => {
            warnings.push(StickWarning::DateAdded {
                track_id,
                text: other.to_string(),
            });
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdj_media::anlz::{AnlzFile, Beat, BeatGrid, ConstantGrid};
    use cdj_media::encoding::{BeatInBar, Bpm, Millis};
    use cdj_media::export::{Export, ExportBuilder, ExportDate, Grid, MyTagName, NewTrack};
    use cdj_media::layout::{export_pdb_path, StickPath};
    use music_facts::MusicValue;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use rekordbox_roundtrip::{cues_from_position_marks, grid_from_constant, Stars};
    use rekordbox_xml::xml::TempoKind;
    use rstest::rstest;
    use std::collections::BTreeMap;

    fn builder() -> ExportBuilder {
        ExportBuilder::new(ExportDate::new(2026, 12, 10).unwrap())
    }

    /// A four minute track at 44.1 kHz.
    fn track(title: &str) -> NewTrack {
        NewTrack {
            title: title.to_owned(),
            artist: "Artist".to_owned(),
            album: "Album".to_owned(),
            file_name: format!("{title}.aiff"),
            sample_rate: 44_100,
            frames: 44_100 * 240,
            sample_depth: 16,
            file_size: 1_000,
            ..NewTrack::default()
        }
    }

    fn read(export: &Export) -> StickCollection {
        read_stick(export).expect("reads")
    }

    /// The files of `export`, by path: a stick built by hand from them.
    fn files_of(export: &Export) -> BTreeMap<StickPath, Vec<u8>> {
        export
            .files()
            .map(|(path, bytes)| (path.clone(), bytes.to_vec()))
            .collect()
    }

    /// The path of the one analysis file (`.DAT`) of `files`.
    fn dat_path(files: &BTreeMap<StickPath, Vec<u8>>) -> StickPath {
        let mut dats = files.keys().filter(|p| p.as_str().ends_with(".DAT"));
        let path = dats.next().expect("a .DAT").clone();
        assert_eq!(dats.next(), None, "one .DAT");
        path
    }

    fn read_one(new: NewTrack) -> StickTrack {
        let mut b = builder();
        b.add_track(new).unwrap();
        let mut stick = read(&b.build().unwrap());
        assert_eq!(stick.warnings, []);
        assert_eq!(stick.tracks.len(), 1);
        stick.tracks.remove(0)
    }

    #[test]
    fn text_key_length_and_path_are_mapped() {
        let t = read_one(NewTrack {
            genre: "Techno".to_owned(),
            label: "Fabric".to_owned(),
            comment: "nice".to_owned(),
            key: "8A".to_owned(),
            tempo: Some(Bpm::from_centi(12_805)),
            year: 2024,
            track_number: 3,
            ..track("One")
        });
        assert_eq!(t.audio_path, "/Contents/Artist/Album/One.aiff");
        assert_eq!(t.track.track_id, 1);
        assert_eq!(
            (
                t.track.name.as_str(),
                t.track.artist.as_str(),
                t.track.album.as_str(),
                t.track.genre.as_str()
            ),
            ("One", "Artist", "Album", "Techno")
        );
        assert_eq!(t.track.label.as_deref(), Some("Fabric"));
        assert_eq!(t.track.comment.as_deref(), Some("nice"));
        assert_eq!(t.track.tonality.as_deref(), Some("8A"));
        assert_eq!(t.track.total_time, 240);
        assert_eq!(t.track.track_number, Some(3));
        assert_eq!(t.track.year.as_deref(), Some("2024"));
        assert_eq!(t.track.kind, "AIFF File");
        // Without a grid the row's tempo is all there is.
        assert_eq!(t.track.average_bpm, Some(128.05));
        assert!(t.track.tempo.is_empty());
        assert_eq!(
            t.track.cues,
            Cues::Stated(vec![]),
            "an analysis file read with no cues states none"
        );
    }

    /// Each of these is written on its own, then read back alone: no other field fills it.
    #[rstest]
    #[case::album_artist(NewTrack { album_artist: "AA".to_owned(), ..track("F") }, |t: RekordboxTrack| t.album_artist, "AA")]
    #[case::composer(NewTrack { composer: "Comp".to_owned(), ..track("F") }, |t: RekordboxTrack| t.composer, "Comp")]
    #[case::remixer(NewTrack { remixer: "Rem".to_owned(), ..track("F") }, |t: RekordboxTrack| t.remixer, "Rem")]
    #[case::original_artist(NewTrack { original_artist: "Orig".to_owned(), ..track("F") }, |t: RekordboxTrack| t.original_artist, "Orig")]
    #[case::mix_name(NewTrack { mix_name: "Dub Mix".to_owned(), ..track("F") }, |t: RekordboxTrack| t.mix_name, "Dub Mix")]
    #[case::isrc(NewTrack { isrc: "USRC17607839".to_owned(), ..track("F") }, |t: RekordboxTrack| t.isrc, "USRC17607839")]
    #[case::lyricist(NewTrack { lyricist: "Lyr".to_owned(), ..track("F") }, |t: RekordboxTrack| t.lyricist, "Lyr")]
    #[case::release_date(NewTrack { release_date: "2020-05-06".to_owned(), ..track("F") }, |t: RekordboxTrack| t.release_date, "2020-05-06")]
    #[case::colour(NewTrack { color: cdj_media::pdb::ColorId::new(1), ..track("F") }, |t: RekordboxTrack| t.colour, "Pink")]
    fn a_text_field_the_stick_holds_is_read_back(
        #[case] new: NewTrack,
        #[case] field: fn(RekordboxTrack) -> Option<String>,
        #[case] expected: &str,
    ) {
        assert_eq!(field(read_one(new).track).as_deref(), Some(expected));
    }

    #[test]
    fn the_play_count_is_read_back() {
        let t = read_one(NewTrack {
            play_count: 12,
            ..track("Played")
        });
        assert_eq!(t.track.play_count, Some(12));
    }

    #[test]
    fn the_message_and_the_date_added_are_read_back() {
        let t = read_one(NewTrack {
            message: "warm-up only".to_owned(),
            date_added: ExportDate::new(2024, 3, 9),
            ..track("Dated")
        });
        assert_eq!(t.track.message.as_deref(), Some("warm-up only"));
        assert_eq!(t.track.date_added.as_deref(), Some("2024-03-09"));
    }

    #[test]
    fn my_tags_are_read_back_in_rekordbox_order() {
        let tag = |category: &str, name: &str| MyTagName {
            category: category.to_owned(),
            name: name.to_owned(),
        };
        let t = read_one(NewTrack {
            my_tags: vec![
                tag("Mood", "Dark"),
                tag("Genre", "Techno"),
                tag("Mood", "Deep"),
            ],
            ..track("Tagged")
        });
        let tags: Vec<(&str, &str)> = t
            .track
            .my_tags
            .iter()
            .map(|t| (t.category.as_str(), t.name.as_str()))
            .collect();
        // By category (in the order the export first names them), then by tag within it.
        assert_eq!(
            tags,
            [("Mood", "Dark"), ("Mood", "Deep"), ("Genre", "Techno")]
        );
        assert!(read_one(track("Untagged")).track.my_tags.is_empty());
    }

    #[test]
    fn fields_the_stick_leaves_empty_are_none() {
        let t = read_one(track("Bare")).track;
        assert_eq!(
            (
                t.album_artist,
                t.composer,
                t.remixer,
                t.original_artist,
                t.mix_name,
                t.isrc,
                t.colour,
                t.message,
                t.play_count,
                t.lyricist,
                t.release_date
            ),
            (None, None, None, None, None, None, None, None, None, None, None)
        );
    }

    #[test]
    fn the_kind_comes_from_the_file_names_extension() {
        let mut b = builder();
        b.add_track(NewTrack {
            artist: "A.B".to_owned(),
            file_name: "Song.WAV".to_owned(),
            ..track("Dots")
        })
        .unwrap();
        let stick = read(&b.build().unwrap());
        assert_eq!(stick.tracks[0].track.kind, "WAV File");
    }

    #[test]
    fn no_key_no_label_no_tempo_are_none() {
        let t = read_one(track("Bare"));
        assert_eq!(
            (t.track.tonality, t.track.label, t.track.comment),
            (None, None, None)
        );
        assert_eq!(t.track.average_bpm, None);
    }

    #[rstest]
    fn rating_is_stars_times_51_and_stays_one_conversion(#[values(0u8, 1, 2, 3, 4, 5)] stars: u8) {
        let t = read_one(NewTrack {
            rating: stars,
            ..track("Rated")
        });
        assert_eq!(t.track.rating, u32::from(stars) * 51);
        assert_eq!(Stars::from_rating(t.track.rating).value(), stars);
    }

    #[test]
    fn a_rating_above_five_is_unrated_with_a_warning() {
        let mut b = builder();
        b.add_track(NewTrack {
            rating: 9,
            ..track("Odd")
        })
        .unwrap();
        let stick = read(&b.build().unwrap());
        assert_eq!(stick.tracks[0].track.rating, 0);
        assert_eq!(
            stick.warnings,
            [StickWarning::Rating {
                track_id: 1,
                rating: 9
            }]
        );
    }

    #[test]
    fn a_variable_grid_keeps_its_hundredths_and_milliseconds() {
        let beat = |bar, centi, ms| Beat::new(bar, Bpm::from_centi(centi), Millis::new(ms));
        let t = read_one(NewTrack {
            grid: Grid::Beats(BeatGrid::new(vec![
                beat(BeatInBar::One, 12_805, 1),
                beat(BeatInBar::Two, 12_805, 470),
                beat(BeatInBar::Three, 13_333, 938),
                beat(BeatInBar::Four, 13_333, 1_389),
            ])),
            ..track("Grid")
        });
        // Every beat as the stick lists it: hundredths, whole ms and bar position.
        let GridEvidence::Beats(beats) = &t.track.tempo else {
            panic!("a stick's grid is its beats");
        };
        let listed: Vec<_> = beats
            .iter()
            .map(|b| (b.time_ms, b.tempo_centi, b.bar_position))
            .collect();
        assert_eq!(
            listed,
            [
                (1, 12_805, 1),
                (470, 12_805, 2),
                (938, 13_333, 3),
                (1_389, 13_333, 4)
            ]
        );
        match t.track.tempo.classify(t.track.average_bpm) {
            rekordbox_xml::xml::TempoKind::Variable(d) => {
                assert_eq!(
                    (d.anchor, d.cause),
                    (2, rekordbox_xml::xml::DeviationCause::Bpm)
                );
            }
            other => panic!("variable expected, got {other:?}"),
        }
        assert_eq!(t.track.average_bpm, Some(128.05));
    }

    #[test]
    fn beats_with_no_tempo_give_one_warning_for_the_track() {
        let beat = |bar, centi, ms| Beat::new(bar, Bpm::from_centi(centi), Millis::new(ms));
        let mut b = builder();
        b.add_track(NewTrack {
            grid: Grid::Beats(BeatGrid::new(vec![
                beat(BeatInBar::One, 0, 0),
                beat(BeatInBar::Two, 0, 500),
                beat(BeatInBar::Three, 12_000, 1_000),
                beat(BeatInBar::Four, 12_000, 1_500),
            ])),
            ..track("Zero")
        })
        .unwrap();
        let stick = read(&b.build().unwrap());
        assert_eq!(
            stick.warnings,
            [StickWarning::ZeroTempo {
                track_id: 1,
                beats: 2
            }]
        );
        // The beats with no tempo are listed too; the grid leaves them out.
        assert_eq!(stick.tracks[0].track.tempo.beats_without_tempo(), 2);
        assert!(matches!(
            stick.tracks[0].track.tempo.classify(None),
            rekordbox_xml::xml::TempoKind::Constant(_)
        ));
    }

    #[test]
    fn cues_keep_their_milliseconds() {
        let ms = Millis::new;
        let t = read_one(NewTrack {
            hot_cues: vec![
                (HotCueSlot::A, CueSpan::Point(ms(1_234))),
                (
                    HotCueSlot::C,
                    CueSpan::Loop {
                        start: ms(5_000),
                        end: ms(9_001),
                    },
                ),
            ],
            memory_cues: vec![
                CueSpan::Point(ms(777)),
                CueSpan::Loop {
                    start: ms(1_000),
                    end: ms(3_001),
                },
            ],
            ..track("Cues")
        });
        let marks: Vec<_> = t
            .track
            .cues
            .marks()
            .iter()
            .map(|m| {
                (
                    m.mark_type,
                    m.num,
                    m.start_seconds,
                    m.end_seconds,
                    m.name.as_str(),
                )
            })
            .collect();
        assert_eq!(
            marks,
            [
                (0, 0, 1.234, None, ""),
                (4, 2, 5.0, Some(9.001), ""),
                (0, -1, 0.777, None, ""),
                (4, -1, 1.0, Some(3.001), ""),
            ]
        );
        // The existing conversion gets the same milliseconds back.
        let positions: Vec<_> = cues_from_position_marks(t.track.cues.marks())
            .iter()
            .map(|f| match f {
                MusicValue::MemoryCue { position_ms, .. } => *position_ms,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(positions, [1_234, 5_000, 777, 1_000]);
    }

    #[rstest]
    #[case::a(HotCueSlot::A, Some(0))]
    #[case::c(HotCueSlot::C, Some(2))]
    #[case::b(HotCueSlot::B, Some(1))]
    #[case::d(HotCueSlot::D, Some(3))]
    #[case::e(HotCueSlot::E, Some(4))]
    #[case::f(HotCueSlot::F, Some(5))]
    #[case::g(HotCueSlot::G, Some(6))]
    #[case::h(HotCueSlot::H, Some(7))]
    #[case::past_h(HotCueSlot::Other(9), None)]
    #[case::far_past_h(HotCueSlot::Other(1_000), None)]
    fn hot_cue_slots_past_h_are_left_out_with_a_warning(
        #[case] slot: HotCueSlot,
        #[case] num: Option<i32>,
    ) {
        let cues = [HotCue::new(slot, CueSpan::Point(Millis::new(5)))];
        let mut warnings = Vec::new();
        let marks = hot_marks(&cues, 7, &mut warnings);
        match num {
            Some(num) => {
                assert_eq!(marks.iter().map(|m| m.num).collect::<Vec<_>>(), [num]);
                assert_eq!(warnings, []);
            }
            None => {
                assert_eq!(marks, []);
                assert_eq!(
                    warnings,
                    [StickWarning::CueSlot {
                        track_id: 7,
                        slot: slot.to_u32()
                    }]
                );
            }
        }
    }

    #[test]
    fn playlists_are_flattened_to_leaf_names() {
        let mut b = builder();
        let one = b.add_track(track("One")).unwrap();
        let two = b.add_track(track("Two")).unwrap();
        let folder = b.add_folder("Folder", None).unwrap();
        let inner = b.add_playlist("Inner", Some(folder)).unwrap();
        let top = b.add_playlist("Top", None).unwrap();
        b.add_playlist("Empty", Some(folder)).unwrap();
        b.add_to_playlist(inner, two).unwrap();
        b.add_to_playlist(inner, one).unwrap();
        b.add_to_playlist(top, one).unwrap();
        let stick = read(&b.build().unwrap());
        assert_eq!(stick.warnings, []);
        let lists: Vec<_> = stick
            .playlists
            .iter()
            .map(|p| (p.name.as_str(), p.track_ids.clone()))
            .collect();
        assert_eq!(
            lists,
            [("Inner", vec![2, 1]), ("Empty", vec![]), ("Top", vec![1])]
        );
    }

    #[test]
    fn a_playlist_path_is_its_folders_from_the_top_then_its_own_name() {
        let mut b = builder();
        let sets = b.add_folder("Sets", None).unwrap();
        let year = b.add_folder("2026", Some(sets)).unwrap();
        b.add_playlist("Warm", Some(year)).unwrap();
        b.add_playlist("Warm", Some(sets)).unwrap();
        b.add_playlist("Warm", None).unwrap();
        let stick = read(&b.build().unwrap());
        let paths: Vec<Vec<&str>> = stick
            .playlists
            .iter()
            .map(|p| p.path.iter().map(String::as_str).collect())
            .collect();
        assert_eq!(
            paths,
            [
                vec!["Sets", "2026", "Warm"],
                vec!["Sets", "Warm"],
                vec!["Warm"]
            ]
        );
    }

    #[test]
    fn a_date_added_that_is_text_is_left_out_with_a_warning() {
        let mut warnings = Vec::new();
        let text = |s: &str| Some(StickDate::Text(s.to_owned()));
        let date = Some(StickDate::Date(ExportDate::new(2024, 3, 9).unwrap()));
        assert_eq!(
            date_added(date, 4, &mut warnings).as_deref(),
            Some("2024-03-09")
        );
        assert_eq!(date_added(None, 4, &mut warnings), None);
        assert_eq!(warnings, []);
        assert_eq!(date_added(text("last spring"), 4, &mut warnings), None);
        assert_eq!(
            warnings,
            [StickWarning::DateAdded {
                track_id: 4,
                text: "last spring".to_owned()
            }]
        );
    }

    #[test]
    fn a_playlist_entry_of_a_track_not_on_the_stick_is_left_out() {
        use cdj_media::pdb::PlaylistId;
        let id = |n| PlaylistId::new(n).unwrap();
        let track = |n| TrackId::new(n).unwrap();
        let tree = StickNode::folder(
            id(1),
            "Sets",
            vec![StickNode::playlist(
                id(2),
                "Warm",
                vec![track(1), track(9), track(2)],
            )],
        );
        let node = tree_node(tree, &BTreeSet::from([1, 2]));
        let lists: Vec<_> = flatten_playlists(node.into_iter().collect())
            .into_iter()
            .map(|p| (p.path.join("/"), p.track_ids))
            .collect();
        assert_eq!(lists, [("Sets/Warm".to_owned(), vec![1, 2])]);
    }

    #[test]
    fn a_missing_analysis_file_keeps_the_track_with_a_warning() {
        let mut b = builder();
        b.add_track(NewTrack {
            grid: Grid::Constant {
                first_beat: Millis::new(0),
                tempo: Bpm::from_centi(12_000),
            },
            hot_cues: vec![(HotCueSlot::A, CueSpan::Point(Millis::new(1)))],
            ..track("Lost")
        })
        .unwrap();
        let mut files = files_of(&b.build().unwrap());
        let dat = dat_path(&files);
        files.remove(&dat);
        let stick = read_stick(&files).unwrap();
        assert_eq!(stick.tracks.len(), 1);
        let t = &stick.tracks[0].track;
        assert!(t.tempo.is_empty());
        assert_eq!(
            t.cues,
            Cues::Unread,
            "no cues read is not rekordbox stating none"
        );
        assert_eq!(t.name, "Lost");
        assert_eq!(
            stick.warnings,
            [StickWarning::MissingAnalysis {
                track_id: 1,
                path: dat.as_str().to_owned()
            }]
        );
    }

    #[test]
    fn an_undecodable_analysis_file_keeps_the_track_with_a_warning() {
        let mut b = builder();
        b.add_track(track("Broken")).unwrap();
        let mut files = files_of(&b.build().unwrap());
        let dat = dat_path(&files);
        files.insert(dat.clone(), vec![1, 2, 3]);
        let stick = read_stick(&files).unwrap();
        assert_eq!(stick.tracks.len(), 1);
        assert_eq!(stick.tracks[0].track.cues, Cues::Unread);
        let cause = AnlzFile::from_bytes(&[1, 2, 3]).unwrap_err();
        assert_eq!(
            stick.warnings,
            [StickWarning::UnreadableAnalysis {
                track_id: 1,
                path: dat.as_str().to_owned(),
                error: format!("does not decode: {cause}")
            }]
        );
    }

    #[test]
    fn an_undecodable_pdb_is_an_error() {
        let files = BTreeMap::from([(export_pdb_path(), vec![1, 2, 3])]);
        assert!(matches!(read_stick(&files), Err(ReadError::Pdb(_))));
    }

    #[test]
    fn a_stick_without_a_pdb_is_an_error() {
        let files = BTreeMap::<StickPath, Vec<u8>>::new();
        assert!(matches!(read_stick(&files), Err(ReadError::Missing)));
    }

    /// A source that fails every read.
    struct Failing;

    impl StickSource for Failing {
        fn read(&self, _: &StickPath) -> io::Result<Option<Vec<u8>>> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        }
    }

    #[test]
    fn a_pdb_the_source_fails_to_read_is_an_io_error() {
        match read_stick(Failing) {
            Err(ReadError::Io(error)) => {
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied)
            }
            other => panic!("expected an I/O error, got {other:?}"),
        }
    }

    #[test]
    fn a_first_beat_on_beat_two_is_left_out_and_the_first_downbeat_is_the_anchor() {
        // 128 BPM: 468.75 ms a beat, rounded to whole ms; the first beat is beat 2.
        let beat = |bar, ms| Beat::new(bar, Bpm::from_centi(12_800), Millis::new(ms));
        let t = read_one(NewTrack {
            grid: Grid::Beats(BeatGrid::new(vec![
                beat(BeatInBar::Two, 250),
                beat(BeatInBar::Three, 719),
                beat(BeatInBar::Four, 1_188),
                beat(BeatInBar::One, 1_656),
            ])),
            ..track("Two")
        });
        // The stick's own first downbeat, at the millisecond it gives it: what the XML would
        // say of a first beat on the downbeat. The beat before it is remembered, not in the grid,
        // and bar 1 is the bar it sits in (#250): a bar before the downbeat.
        let TempoKind::Constant(constant) = t.track.tempo.classify(None) else {
            panic!("constant expected");
        };
        let grid = grid_from_constant(&constant);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (1_656, -4));
        assert_eq!(constant.earlier_beat.map(|e| e.battito), Some(2));
    }

    /// Gloria (#250, Ludwig 1696): rekordbox's first beat at 461 ms on bar position 2, 130 BPM.
    /// Through the whole reader, bar 1 starts about 0 ms, so the first phrase line is there;
    /// beat 0 stays the first downbeat (1 846 ms).
    #[test]
    fn gloria_has_bar_one_at_about_zero() {
        let beat_ms = 60_000.0 / 130.0;
        let places = [
            BeatInBar::One,
            BeatInBar::Two,
            BeatInBar::Three,
            BeatInBar::Four,
        ];
        let beats = (0..400u32)
            .map(|n| {
                Beat::new(
                    places[((n + 1) % 4) as usize],
                    Bpm::from_centi(13_000),
                    Millis::new((461.0 + f64::from(n) * beat_ms).round() as u32),
                )
            })
            .collect();
        let t = read_one(NewTrack {
            grid: Grid::Beats(BeatGrid::new(beats)),
            ..track("Gloria")
        });
        let TempoKind::Constant(constant) = t.track.tempo.classify(None) else {
            panic!("constant expected");
        };
        let grid = grid_from_constant(&constant);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (1_846, -4));
        let lattice = grid.grid().expect("a lattice");
        assert!(lattice.beat_one_ms().abs() <= 1, "{grid}");
        let phrases = lattice.phrases(180_000, music_primitives::BarsPerPhrase::DEFAULT);
        assert!(phrases[0] <= 1, "{phrases:?}");
    }

    fn constant(first_beat: u32, centi: u32, seconds: u32) -> NewTrack {
        NewTrack {
            frames: u64::from(seconds) * 44_100,
            grid: Grid::Constant {
                first_beat: Millis::new(first_beat),
                tempo: Bpm::from_centi(centi),
            },
            ..track("Constant")
        }
    }

    /// A grid whose beat 0 lies before the track is exported as a constant grid from its first
    /// bar start after 0 ms (ADR-059 §8): the PQTZ has the beats back to 0 ms with their place
    /// in the bar. The reader anchors at the first downbeat, at the ms the stick gives it.
    #[test]
    fn a_constant_grid_from_a_later_bar_start_is_anchored_at_its_first_downbeat() {
        // 120 BPM from the bar start at 1 900 ms: the bar before it starts at -100 ms, so the
        // stick's first downbeat is 1 900 ms; the beats from 400 ms before it are not described.
        // Bar 1 is the bar of the first beat the stick lists (#250): the one from -100 ms.
        let t = read_one(constant(1_900, 12_000, 5));
        let TempoKind::Constant(constant) = t.track.tempo.classify(None) else {
            panic!("constant expected");
        };
        let grid = grid_from_constant(&constant);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (1_900, -4));
        assert_eq!(constant.lattice.beat_one_ms(), -100);
    }

    proptest! {
        /// Through the whole reader, a constant grid from its first downbeat on is one lattice
        /// that has every beat of the stick on its very millisecond (ADR-069).
        #[test]
        fn a_constant_grid_is_reproduced_to_the_millisecond(
            first in 0u32..10_000,
            centi in 6_000u32..=20_000,
            seconds in 11u32..60,
        ) {
            let t = read_one(constant(first, centi, seconds));
            let source = ConstantGrid::new(
                Millis::new(first),
                Bpm::from_centi(centi),
                Millis::new(seconds * 1_000),
            )
            .unwrap();
            let TempoKind::Constant(constant) = t.track.tempo.classify(None) else {
                return Err(TestCaseError::fail("constant expected"));
            };
            // The beats from the first downbeat on, numbered from it.
            let all = BeatGrid::constant_tempo(&source);
            let from_downbeat = all
                .beats()
                .iter()
                .skip_while(|b| b.bar_position().number() != 1);
            for (n, beat) in from_downbeat.enumerate() {
                prop_assert_eq!(
                    constant.lattice.beat_ms(n as i64),
                    i64::from(beat.time().get())
                );
            }
        }

        /// A constant grid whose first beat is a downbeat gives the BeatGrid fact of the
        /// lattice at its stated tempo and whole-ms anchor, with the fine fields (ADR-069).
        #[test]
        fn a_constant_grid_gives_the_beat_grid_fact_at_its_stated_tempo(
            first in 0u32..300,
            centi in 6_000u32..=20_000,
        ) {
            let t = read_one(constant(first, centi, 30));
            let TempoKind::Constant(constant) = t.track.tempo.classify(None) else {
                return Err(TestCaseError::fail("constant expected"));
            };
            // The anchor is the stick's whole ms, or a sub-ms one when its beats (rounded
            // from the exact lattice) need it: always within a ms of it.
            let fact = grid_from_constant(&constant);
            prop_assert_eq!(fact.precision(), music_facts::GridPrecision::Fine);
            prop_assert_eq!(fact.bpm.as_hundredths(), centi);
            prop_assert_eq!(fact.first_beat_ms, first as i32);
            prop_assert_eq!(fact.beat_one, 0);
            prop_assert_eq!(fact.beats_per_bar, 4);
        }
    }

    /// Reads a real PIONEER folder: `MDMA_RB_STICK` is the stick's root. Reads files only.
    /// Prints what the reader makes of it, to measure a stick: what `GridEvidence::classify`
    /// says of each track.
    #[test]
    #[ignore = "reads a real stick: set MDMA_RB_STICK to its root"]
    fn reads_a_real_stick() {
        let root = std::path::PathBuf::from(
            std::env::var("MDMA_RB_STICK").expect("MDMA_RB_STICK is the stick's root"),
        );
        let stick = read_stick(cdj_media::stick::DirectorySource::new(root)).expect("reads");
        println!(
            "{} tracks, {} playlists, {} warnings",
            stick.tracks.len(),
            stick.playlists.len(),
            stick.warnings.len()
        );
        for warning in &stick.warnings {
            println!("warning: {warning}");
        }
        let mut kinds = BTreeMap::<String, usize>::new();
        for t in &stick.tracks {
            let kind = match t.track.tempo.classify(t.track.average_bpm) {
                rekordbox_xml::xml::TempoKind::Variable(d) => format!("Variable({:?})", d.cause),
                rekordbox_xml::xml::TempoKind::Constant(_) => "Constant".to_string(),
                other => format!("{other:?}"),
            };
            *kinds.entry(kind).or_default() += 1;
        }
        println!("classify (kind: tracks): {kinds:?}");
        assert!(!stick.tracks.is_empty());
    }
}

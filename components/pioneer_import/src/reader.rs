//! `export.pdb` and ANLZ bytes to the rekordbox model.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;

use cdj_media::anlz::{AnlzFile, CueList, CueSpan};
use cdj_media::pdb::model::Track;
use cdj_media::pdb::{Database, Pdb};
use rekordbox_xml::xml::{
    flatten_playlists, PlaylistNode, PositionMark, TempoSet, RATING_PER_STAR,
};
use rekordbox_xml::{ext_to_kind, RekordboxPlaylist, RekordboxTrack};

use crate::grid::tempo_set;
use crate::model::{StickCollection, StickTrack, StickWarning};

/// The hot cue slots the model has a `Num` for: A to H, `Num` 0 to 7.
const HOT_CUE_SLOTS: std::ops::RangeInclusive<u32> = 1..=8;

/// Why a stick can not be read at all.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// `export.pdb` does not decode.
    #[error("export.pdb: {0}")]
    Pdb(#[from] cdj_media::DecodeError),
}

/// Reads a stick from the bytes of its `export.pdb` and `anlz`, which gives the bytes of the
/// analysis file at a stick path (as the pdb names it, `/PIONEER/USBANLZ/.../ANLZ0000.DAT`),
/// or `None` when there is none.
///
/// A missing or undecodable analysis file keeps the track, without grid and cues, and adds a
/// warning to the result. Only an `export.pdb` that does not decode is an error.
pub fn read_stick(
    pdb: &[u8],
    anlz: impl Fn(&str) -> Option<Vec<u8>>,
) -> Result<StickCollection, ReadError> {
    let db = Database::from_pdb(&Pdb::from_bytes(pdb)?)?;
    let mut warnings = Vec::new();
    let tracks = db
        .tracks()
        .map(|track| read_track(&db, track, &anlz, &mut warnings))
        .collect();
    let nodes = playlist_nodes(&db, &mut warnings);
    let playlists = build_playlists(&nodes, &mut warnings);
    Ok(StickCollection {
        tracks,
        playlists,
        warnings,
    })
}

fn read_track(
    db: &Database,
    track: &Track,
    anlz: &impl Fn(&str) -> Option<Vec<u8>>,
    warnings: &mut Vec<StickWarning>,
) -> StickTrack {
    let track_id = track.id().get();
    let name = |name: Option<&str>| name.unwrap_or_default().to_owned();
    let non_empty = |text: &str| Some(text.to_owned()).filter(|t| !t.is_empty());
    let rating = if track.rating() > 5 {
        warnings.push(StickWarning::Rating {
            track_id,
            rating: track.rating(),
        });
        0
    } else {
        u32::from(track.rating()) * RATING_PER_STAR
    };
    let centi = track.tempo().centi();
    let (tempo, position_marks) = analysis(track, anlz, warnings);
    let ext = Path::new(track.filename())
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_lowercase();
    let positive = |n: u32| Some(n).filter(|&n| n > 0);

    StickTrack {
        track: RekordboxTrack {
            track_id,
            name: track.title().to_owned(),
            artist: name(db.artist_of(track).map(|a| a.name())),
            album: name(db.album_of(track).map(|a| a.name())),
            genre: name(db.genre_of(track).map(|g| g.name())),
            kind: ext_to_kind(&ext).to_owned(),
            size: u64::from(track.file_size()),
            total_time: u32::from(track.duration()),
            average_bpm: (centi > 0).then(|| centi as f32 / 100.0),
            tonality: db.key_of(track).and_then(|k| non_empty(k.name())),
            track_number: positive(track.track_number()),
            disc_number: positive(u32::from(track.disc_number())),
            year: positive(u32::from(track.year())).map(|y| y.to_string()),
            label: db.label_of(track).and_then(|l| non_empty(l.name())),
            comment: non_empty(track.comment()),
            date_added: track.date_added().map(str::to_owned),
            bitrate: positive(track.bitrate()),
            sample_rate: positive(track.sample_rate()),
            location: String::new(),
            album_artist: db
                .album_of(track)
                .and_then(|album| db.album_artist_of(album))
                .and_then(|a| non_empty(a.name())),
            composer: db.composer_of(track).and_then(|a| non_empty(a.name())),
            remixer: db.remixer_of(track).and_then(|a| non_empty(a.name())),
            original_artist: db
                .original_artist_of(track)
                .and_then(|a| non_empty(a.name())),
            mix_name: non_empty(track.mix_name()),
            isrc: track.isrc().and_then(non_empty),
            colour: db.color_of(track).and_then(|c| non_empty(c.name())),
            lyricist: non_empty(track.lyricist()),
            release_date: track.release_date().map(str::to_owned),
            message: non_empty(track.message()),
            play_count: positive(u32::from(track.play_count())),
            rating,
            tempo,
            position_marks,
        },
        audio_path: track.file_path().to_owned(),
    }
}

/// The grid and cues of the track's `.DAT`; empty, with a warning, when there is none or it
/// does not decode.
fn analysis(
    track: &Track,
    anlz: &impl Fn(&str) -> Option<Vec<u8>>,
    warnings: &mut Vec<StickWarning>,
) -> (TempoSet, Vec<PositionMark>) {
    let track_id = track.id().get();
    let path = track.analysis_path();
    if path.is_empty() {
        warnings.push(StickWarning::NoAnalysisPath { track_id });
        return Default::default();
    }
    let Some(bytes) = anlz(path) else {
        warnings.push(StickWarning::MissingAnalysis {
            track_id,
            path: path.to_owned(),
        });
        return Default::default();
    };
    let file = match AnlzFile::from_bytes(&bytes) {
        Ok(file) => file,
        Err(error) => {
            warnings.push(StickWarning::UndecodableAnalysis {
                track_id,
                path: path.to_owned(),
                error: error.to_string(),
            });
            return Default::default();
        }
    };
    let tempo = file.beat_grid().map_or_else(TempoSet::default, |grid| {
        let (set, skipped) = tempo_set(grid.beats());
        if skipped > 0 {
            warnings.push(StickWarning::ZeroTempo {
                track_id,
                beats: skipped,
            });
        }
        set
    });
    let mut marks = position_marks(file.hot_cues(), track_id, warnings);
    marks.extend(position_marks(file.memory_cues(), track_id, warnings));
    (tempo, marks)
}

/// A cue list as `<POSITION_MARK>`s: hot slot to `Num` 0 to 7, memory to -1, a loop to type 4
/// with an end, no name. A cue in a slot past H, or that is neither a point nor a loop, is
/// left out, with a warning.
fn position_marks(
    list: Option<&CueList>,
    track_id: u32,
    warnings: &mut Vec<StickWarning>,
) -> Vec<PositionMark> {
    let seconds = |ms: u32| f64::from(ms) / 1000.0;
    let mut marks = Vec::new();
    for cue in list.into_iter().flat_map(CueList::cues) {
        let num = match cue.hot_cue().map(|slot| slot.to_u32()) {
            None => -1,
            Some(slot) if HOT_CUE_SLOTS.contains(&slot) => (slot - 1) as i32,
            Some(slot) => {
                warnings.push(StickWarning::CueSlot { track_id, slot });
                continue;
            }
        };
        let (mark_type, start, end) = match cue.span() {
            CueSpan::Point(at) => (0, at.get(), None),
            CueSpan::Loop { start, end } => (4, start.get(), Some(end.get())),
            _ => {
                warnings.push(StickWarning::UnknownCueSpan { track_id });
                continue;
            }
        };
        marks.push(PositionMark {
            name: String::new(),
            mark_type,
            start_seconds: seconds(start),
            end_seconds: end.map(seconds),
            num,
        });
    }
    marks
}

/// A playlist or folder of the pdb's tree, as the tree builder needs it.
#[derive(Clone, Debug)]
struct Node {
    id: u32,
    parent: Option<u32>,
    sort_order: u32,
    is_folder: bool,
    name: String,
    /// A playlist's tracks that are on the stick.
    track_ids: Vec<u32>,
}

/// The playlists and folders of the pdb, in id order. A playlist entry whose track is not on
/// the stick is left out, with a warning.
fn playlist_nodes(db: &Database, warnings: &mut Vec<StickWarning>) -> Vec<Node> {
    db.playlists()
        .map(|p| {
            let mut track_ids = Vec::new();
            for track in db.playlist_tracks(p.id()) {
                if db.track(track).is_some() {
                    track_ids.push(track.get());
                } else {
                    warnings.push(StickWarning::PlaylistEntry {
                        playlist: p.name().to_owned(),
                        track_id: track.get(),
                    });
                }
            }
            Node {
                id: p.id().get(),
                parent: p.parent_id().map(|parent| parent.get()),
                sort_order: p.sort_order(),
                is_folder: p.is_folder(),
                name: p.name().to_owned(),
                track_ids,
            }
        })
        .collect()
}

/// The playlists of the tree, flattened as the XML parser flattens its own
/// ([`flatten_playlists`]): children in sort order, then id. A node whose parent the file does
/// not have counts as at the root. A playlist or folder that is not reached from a root, in a
/// cycle or inside a playlist (which holds tracks, not other playlists), is left out, with a
/// warning.
fn build_playlists(nodes: &[Node], warnings: &mut Vec<StickWarning>) -> Vec<RekordboxPlaylist> {
    let ids: BTreeSet<u32> = nodes.iter().map(|n| n.id).collect();
    let mut seen = BTreeSet::new();
    let roots = sorted(
        nodes
            .iter()
            .filter(|n| n.parent.is_none_or(|parent| !ids.contains(&parent)))
            .collect(),
    )
    .into_iter()
    .filter_map(|node| tree_node(nodes, node, &mut seen))
    .collect();
    for node in nodes.iter().filter(|n| !seen.contains(&n.id)) {
        warnings.push(StickWarning::UnreachablePlaylist {
            playlist_id: node.id,
            name: node.name.clone(),
        });
    }
    flatten_playlists(roots)
}

/// `node` with, for a folder, what is inside it. `None` when `node` was reached before, which
/// the tree builder never does for a node it reaches from a root.
fn tree_node(nodes: &[Node], node: &Node, seen: &mut BTreeSet<u32>) -> Option<PlaylistNode> {
    if !seen.insert(node.id) {
        return None;
    }
    if !node.is_folder {
        return Some(PlaylistNode::playlist(
            node.name.clone(),
            node.track_ids.clone(),
        ));
    }
    let inside = sorted(nodes.iter().filter(|n| n.parent == Some(node.id)).collect());
    let children = inside
        .into_iter()
        .filter_map(|child| tree_node(nodes, child, seen))
        .collect();
    Some(PlaylistNode::named_folder(node.name.clone(), children))
}

fn sorted(mut nodes: Vec<&Node>) -> Vec<&Node> {
    nodes.sort_by_key(|n| (n.sort_order, n.id));
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdj_media::anlz::{Beat, BeatGrid, ConstantGrid, HotCueSlot};
    use cdj_media::encoding::{BeatInBar, Bpm, Millis};
    use cdj_media::export::{Export, ExportBuilder, ExportDate, Grid, NewTrack};
    use cdj_media::layout::{export_pdb_path, StickPath};
    use music_facts::MusicValue;
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use rekordbox_roundtrip::{cues_from_position_marks, grid_from_tempo, Stars};
    use rekordbox_xml::xml::TempoAnchor;
    use rstest::rstest;
    use std::cell::RefCell;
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

    fn lookup(export: &Export) -> impl Fn(&str) -> Option<Vec<u8>> + '_ {
        |path| {
            let path = StickPath::parse(path).ok()?;
            export.file(&path).map(<[u8]>::to_vec)
        }
    }

    fn read(export: &Export) -> StickCollection {
        let pdb = export.file(&export_pdb_path()).expect("export.pdb");
        read_stick(pdb, lookup(export)).expect("reads")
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
        assert!(t.track.tempo.is_empty() && t.track.position_marks.is_empty());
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
                beat(BeatInBar::Two, 12_805, 1),
                beat(BeatInBar::Three, 12_805, 470),
                beat(BeatInBar::Four, 13_333, 938),
                beat(BeatInBar::One, 13_333, 1_389),
            ])),
            ..track("Grid")
        });
        let anchors: Vec<_> = t
            .track
            .tempo
            .anchors()
            .iter()
            .map(|a| {
                let bpm = music_facts::Bpm::from_f32(a.bpm.unwrap()).unwrap();
                (a.inizio_seconds, bpm.as_hundredths(), a.beat_in_bar())
            })
            .collect();
        assert_eq!(anchors, [(0.001, 12_805, 2), (0.938, 13_333, 4)]);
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
        assert_eq!(stick.tracks[0].track.tempo.anchors().len(), 1);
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
            .position_marks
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
        let positions: Vec<_> = cues_from_position_marks(&t.track.position_marks)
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
    #[case::d(HotCueSlot::Other(4), Some(3))]
    #[case::h(HotCueSlot::Other(8), Some(7))]
    #[case::past_h(HotCueSlot::Other(9), None)]
    #[case::far_past_h(HotCueSlot::Other(1_000), None)]
    fn hot_cue_slots_past_h_are_left_out_with_a_warning(
        #[case] slot: HotCueSlot,
        #[case] num: Option<i32>,
    ) {
        let list = CueList::hot([(slot, CueSpan::Point(Millis::new(5)))]);
        let mut warnings = Vec::new();
        let marks = position_marks(Some(&list), 7, &mut warnings);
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

    fn node(id: u32, parent: Option<u32>, is_folder: bool) -> Node {
        Node {
            id,
            parent,
            sort_order: id,
            is_folder,
            name: format!("n{id}"),
            track_ids: vec![id],
        }
    }

    #[test]
    fn playlists_the_tree_does_not_reach_are_warned_about() {
        // 1 is a folder at the root; 2 a playlist in it; 3 is inside the playlist 2; 4 and 5
        // are folders in a cycle; 6 is at the root, as its parent 99 is not in the file.
        let nodes = [
            node(1, None, true),
            node(2, Some(1), false),
            node(3, Some(2), false),
            node(4, Some(5), true),
            node(5, Some(4), true),
            node(6, Some(99), false),
        ];
        let mut warnings = Vec::new();
        let lists: Vec<_> = build_playlists(&nodes, &mut warnings)
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(lists, ["n2", "n6"]);
        let unreachable = |playlist_id: u32| StickWarning::UnreachablePlaylist {
            playlist_id,
            name: format!("n{playlist_id}"),
        };
        assert_eq!(warnings, [unreachable(3), unreachable(4), unreachable(5)]);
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
        let export = b.build().unwrap();
        let pdb = export.file(&export_pdb_path()).unwrap();
        let asked = RefCell::new(None);
        let stick = read_stick(pdb, |path| {
            *asked.borrow_mut() = Some(path.to_owned());
            None
        })
        .unwrap();
        assert_eq!(stick.tracks.len(), 1);
        let t = &stick.tracks[0].track;
        assert!(t.tempo.is_empty() && t.position_marks.is_empty());
        assert_eq!(t.name, "Lost");
        assert_eq!(
            stick.warnings,
            [StickWarning::MissingAnalysis {
                track_id: 1,
                path: asked.into_inner().expect("the reader asked for the file")
            }]
        );
    }

    #[test]
    fn an_undecodable_analysis_file_keeps_the_track_with_a_warning() {
        let mut b = builder();
        b.add_track(track("Broken")).unwrap();
        let export = b.build().unwrap();
        let pdb = export.file(&export_pdb_path()).unwrap();
        let asked = RefCell::new(None);
        let stick = read_stick(pdb, |path| {
            *asked.borrow_mut() = Some(path.to_owned());
            Some(vec![1, 2, 3])
        })
        .unwrap();
        assert_eq!(stick.tracks.len(), 1);
        let error = AnlzFile::from_bytes(&[1, 2, 3]).unwrap_err().to_string();
        assert_eq!(
            stick.warnings,
            [StickWarning::UndecodableAnalysis {
                track_id: 1,
                path: asked.into_inner().expect("the reader asked for the file"),
                error
            }]
        );
    }

    #[test]
    fn an_undecodable_pdb_is_an_error() {
        assert!(read_stick(&[1, 2, 3], |_| None).is_err());
    }

    #[test]
    fn a_first_beat_on_beat_two_rebuilds_the_downbeat_the_xml_import_finds() {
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
        // What the XML would say of the same first beat.
        let xml_anchor = TempoAnchor {
            inizio_seconds: 0.25,
            bpm: Some(128.0),
            metro_numerator: std::num::NonZeroU8::new(4),
            battito: Some(2),
        };
        assert_eq!(t.track.tempo.anchors(), std::slice::from_ref(&xml_anchor));
        let Some(music_facts::BeatGrid { first_beat_ms, .. }) = grid_from_tempo(&xml_anchor, None)
        else {
            panic!("a grid");
        };
        // The stick's own first downbeat is at 1656 ms.
        assert!(first_beat_ms.abs_diff(1_656) <= 1, "{first_beat_ms}");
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

    proptest! {
        /// Through the whole reader, every beat of a constant grid is rebuilt within 1 ms.
        #[test]
        fn a_constant_grid_is_rebuilt_within_a_millisecond(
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
            let anchors = t.track.tempo.anchors();
            for beat in BeatGrid::constant_tempo(&source).beats() {
                let at = f64::from(beat.time().get());
                let anchor = anchors
                    .iter()
                    .rev()
                    .find(|a| (a.inizio_seconds * 1000.0).round() <= at)
                    .unwrap();
                let start = (anchor.inizio_seconds * 1000.0).round();
                let hundredths = (anchor.bpm.unwrap() * 100.0).round();
                let beat_ms = 6_000_000.0 / f64::from(hundredths);
                let on = ((at - start) / beat_ms).round();
                prop_assert!((start + on * beat_ms - at).abs() <= 1.0);
            }
        }

        /// A constant grid whose first beat is a downbeat gives the BeatGrid fact that
        /// `grid_from_tempo` makes of a constant `<TEMPO>`, exactly.
        #[test]
        fn a_constant_grid_gives_the_same_beat_grid_fact(
            first in 0u32..300,
            centi in 6_000u32..=20_000,
        ) {
            let t = read_one(constant(first, centi, 30));
            prop_assert_eq!(t.track.tempo.anchors().len(), 1);
            let bpm = music_facts::Bpm::from_f32(centi as f32 / 100.0).unwrap();
            let fact = grid_from_tempo(t.track.tempo.first().unwrap(), None);
            prop_assert_eq!(
                fact,
                Some(music_facts::BeatGrid { first_beat_ms: first, bpm, beats_per_bar: 4, method: None })
            );
        }
    }

    /// Reads a real PIONEER folder: `MDMA_RB_STICK` is the stick's root. Reads files only.
    /// Prints what the reader makes of it, to measure a stick: how many anchors a track needs
    /// and what `TempoSet::classify` says of each.
    #[test]
    #[ignore = "reads a real stick: set MDMA_RB_STICK to its root"]
    fn reads_a_real_stick() {
        let root = std::path::PathBuf::from(
            std::env::var("MDMA_RB_STICK").expect("MDMA_RB_STICK is the stick's root"),
        );
        let pdb = std::fs::read(root.join("PIONEER/rekordbox/export.pdb")).expect("export.pdb");
        let stick = read_stick(&pdb, |path| {
            std::fs::read(root.join(path.trim_start_matches('/'))).ok()
        })
        .expect("reads");
        println!(
            "{} tracks, {} playlists, {} warnings",
            stick.tracks.len(),
            stick.playlists.len(),
            stick.warnings.len()
        );
        for warning in &stick.warnings {
            println!("warning: {warning}");
        }
        let mut anchor_counts = BTreeMap::<usize, usize>::new();
        let mut kinds = BTreeMap::<String, usize>::new();
        for t in &stick.tracks {
            *anchor_counts
                .entry(t.track.tempo.anchors().len())
                .or_default() += 1;
            let kind = match t.track.tempo.classify(t.track.average_bpm) {
                rekordbox_xml::xml::TempoKind::Variable(d) => format!("Variable({:?})", d.cause),
                other => format!("{other:?}"),
            };
            *kinds.entry(kind).or_default() += 1;
        }
        println!("anchors per track (anchors: tracks): {anchor_counts:?}");
        println!("classify (kind: tracks): {kinds:?}");
        assert!(!stick.tracks.is_empty());
    }
}

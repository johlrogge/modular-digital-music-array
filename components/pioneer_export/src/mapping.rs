//! MDMA's track to cdj-media's `NewTrack` (ADR-045 item 3). Pure: the written file's audio
//! properties come in as an [`AiffAudio`].

use cdj_media::anlz::{Beat, BeatGrid, CueSpan, HotCueSlot};
use cdj_media::encoding::{BeatInBar, Bpm, Millis};
use cdj_media::export::{AudioFormat, ExportDate, Grid, NewTrack, Waveform};
use library_ipc_protocol::{BeatGridInfo, CueInfo, CueKind};
use rekordbox_roundtrip::Stars;

use crate::aiff_pcm::AiffAudio;
use crate::key::{key_text, KeyNotation};
use crate::model::{Day, SkipReason, StickTrack};
use crate::tags::stick_tags;

/// What the mapping had to leave out or change, for the report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MappingNotes {
    /// Hot cues that became memory cues: index 3 and up, no index, or a slot taken twice.
    pub hot_to_memory: usize,
    /// Cues at or past the end of the audio, or loops that end up empty.
    pub dropped_cues: usize,
    /// A beat grid that is not 4/4, so the track has none.
    pub grid_dropped: bool,
    /// A BPM but no grid: the track's tempo is the library's BPM alone.
    pub tempo_only: bool,
}

/// A track ready for `ExportBuilder::add_track`.
#[derive(Debug, Clone)]
pub struct Mapped {
    pub track: NewTrack,
    pub notes: MappingNotes,
}

/// The `NewTrack` of `source` as written to `audio`.
///
/// Tags are passed raw: cdj-media sanitises file and directory names; tags are stored as
/// given. The audio fields come from the written file, never from the source. `map_track`
/// gives `Flat`; the pipeline replaces it with the analysed envelope (B2), and sets the
/// artwork from the cover (B3).
pub fn map_track(
    source: &StickTrack,
    audio: &AiffAudio,
    today: Day,
    notation: KeyNotation,
) -> Result<Mapped, SkipReason> {
    let info = &source.info;
    let file_size =
        u32::try_from(audio.file_size).map_err(|_| SkipReason::TooLarge(audio.file_size))?;
    let duration_ms = u32::try_from(audio.duration_ms())
        .map_err(|_| SkipReason::Refused("the track is too long".into()))?;
    let (grid, grid_dropped) = map_grid(info.beat_grid.as_ref(), duration_ms);
    let cues = map_cues(&info.memory_cues, duration_ms);
    let tags = stick_tags(source);
    let name = if tags.title.is_empty() {
        "Unknown"
    } else {
        &tags.title
    };
    let file_name = format!("{name}.aiff");
    let track = NewTrack {
        title: tags.title,
        artist: tags.artist,
        album: tags.album,
        album_artist: tags.album_artist,
        isrc: tags.isrc,
        genre: tags.genre,
        label: tags.label,
        key: info
            .key
            .as_ref()
            .map(|key| key_text(key, notation))
            .unwrap_or_default(),
        comment: tags.comment,
        year: tags.year,
        track_number: tags.track_number,
        disc_number: tags.disc_number,
        rating: Stars::from_energy(info.energy).value(),
        file_name,
        format: AudioFormat::Aiff,
        file_size,
        frames: audio.frames,
        sample_rate: audio.sample_rate,
        sample_depth: u16::from(audio.depth),
        bitrate: audio.bitrate_kbps(),
        grid,
        // The library's BPM; cdj-media uses it as the row's BPM without a grid, and a grid's
        // own tempo wins. A library `Bpm` is never 0 (20.00 to 999.99), which cdj-media refuses.
        tempo: info.bpm.map(|bpm| Bpm::from_centi(bpm.as_hundredths())),
        hot_cues: cues.hot,
        memory_cues: cues.memory,
        waveform: Waveform::Flat,
        artwork: None,
        date_added: Some(date_added(info.added.as_deref(), today)),
        analysis_date: None,
        // MDMA keeps no message or My Tags of its own to write yet.
        message: String::new(),
        my_tags: Vec::new(),
        ..NewTrack::default()
    };
    let tempo_only = track.grid == Grid::None && track.tempo.is_some();
    Ok(Mapped {
        track,
        notes: MappingNotes {
            tempo_only,
            hot_to_memory: cues.hot_to_memory,
            dropped_cues: cues.dropped,
            grid_dropped,
        },
    })
}

/// The date added: the day of the library's `added` timestamp, else today.
fn date_added(added: Option<&str>, today: Day) -> ExportDate {
    let parsed = added.and_then(|text| {
        let mut parts = text.get(..10)?.split('-');
        let year = parts.next()?.parse().ok()?;
        let month = parts.next()?.parse().ok()?;
        let day = parts.next()?.parse().ok()?;
        ExportDate::new(year, month, day)
    });
    parsed.unwrap_or_else(|| export_date(today))
}

/// cdj-media's date of `day`; 2000-01-01 (cdj-media's own example default) when it is no date.
pub(crate) fn export_date(day: Day) -> ExportDate {
    ExportDate::new(day.year, day.month, day.day)
        .unwrap_or_else(|| ExportDate::new(2000, 1, 1).expect("a valid date"))
}

/// The beats of a 4/4 grid fact; none otherwise (a wrong grid is worse than none). The bool
/// says a grid was dropped for not being 4/4.
///
/// The beats are those rekordbox's own PQTZ lists (ADR-059 §8, #308): from the first beat a
/// format can list, at or after 0 ms, each at the lattice's whole ms with its place in the bar,
/// until the end of the track (`BeatGrid::listed_beats`). A constant grid from a whole-ms
/// downbeat would be rounded twice, and count a beat a fraction of a ms before 0 onto 0 ms.
///
/// A track too short for any beat gets the constant grid from its first bar start instead,
/// which cdj-media expands to no beats too: cdj-media 0.5.0 takes the row's tempo from a beat
/// list's first beat, so an empty list would give the row tempo 0, and the constant grid keeps
/// the grid's tempo on the row.
fn map_grid(grid: Option<&BeatGridInfo>, duration_ms: u32) -> (Grid, bool) {
    let lattice = match grid.map(BeatGridInfo::grid) {
        None => return (Grid::None, false),
        Some(Some(lattice)) if lattice.beats_per_bar().get() == 4 => lattice,
        Some(_) => return (Grid::None, true),
    };
    let tempo = Bpm::from_centi(lattice.bpm().as_hundredths());
    let beats: Vec<Beat> = lattice
        .listed_beats(duration_ms)
        .map(|(place, ms)| {
            let place = BeatInBar::new(u16::from(place)).expect("a place in a 4/4 bar is 1 to 4");
            Beat::new(place, tempo, Millis::new(ms))
        })
        .collect();
    if beats.is_empty() {
        let first_beat = Millis::new(lattice.first_bar_start_ms());
        return (Grid::Constant { first_beat, tempo }, false);
    }
    (Grid::Beats(BeatGrid::new(beats)), false)
}

#[derive(Debug, Default)]
struct MappedCues {
    hot: Vec<(HotCueSlot, CueSpan)>,
    memory: Vec<CueSpan>,
    hot_to_memory: usize,
    dropped: usize,
}

/// Hot cues 0 to 2 go to slots A to C; hot cues from 3 up become memory cues (cdj-media 0.5.0
/// cannot write the PCO2 section D to H need: johlrogge/cdj-media#12); loops become loops; a
/// cue at or past the end is dropped.
fn map_cues(cues: &[CueInfo], duration_ms: u32) -> MappedCues {
    let mut out = MappedCues::default();
    for cue in cues {
        let start = cue.position_ms;
        if start >= duration_ms {
            out.dropped += 1;
            continue;
        }
        match &cue.kind {
            CueKind::Memory => out.memory.push(CueSpan::Point(Millis::new(start))),
            CueKind::Hot => {
                let slot = cue.index.and_then(hot_slot);
                match slot {
                    Some(slot) if !out.hot.iter().any(|(taken, _)| *taken == slot) => {
                        out.hot.push((slot, CueSpan::Point(Millis::new(start))));
                    }
                    _ => {
                        out.hot_to_memory += 1;
                        out.memory.push(CueSpan::Point(Millis::new(start)));
                    }
                }
            }
            CueKind::Loop { length_ms } => {
                // Every loop is written as a memory loop, a hot loop (one with an index, #250)
                // too: cdj-media 0.5.0 writes no hot loops (johlrogge/cdj-media#12). Its pad is
                // lost on the stick until it does.
                // A loop that runs past the end ends at the end.
                let end = start.saturating_add(*length_ms).min(duration_ms);
                if end > start {
                    out.memory.push(CueSpan::Loop {
                        start: Millis::new(start),
                        end: Millis::new(end),
                    });
                } else {
                    out.dropped += 1;
                }
            }
        }
    }
    out
}

fn hot_slot(index: u8) -> Option<HotCueSlot> {
    match index {
        0 => Some(HotCueSlot::A),
        1 => Some(HotCueSlot::B),
        2 => Some(HotCueSlot::C),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Day;
    use library_ipc_protocol::{Bpm as MdmaBpm, ContentHash, EnergyLevel, Key, TrackInfo};
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    const TODAY: Day = Day {
        year: 2026,
        month: 12,
        day: 7,
    };

    fn audio() -> AiffAudio {
        AiffAudio {
            channels: 2,
            frames: 441_000,
            sample_rate: 44_100,
            depth: 24,
            file_size: 100,
        }
    }

    fn stick_track(info: TrackInfo) -> StickTrack {
        StickTrack {
            cover: None,
            placed: None,
            info,
            year: None,
            comment: None,
            genre: None,
            label: None,
        }
    }

    fn info() -> TrackInfo {
        TrackInfo::new(ContentHash::new("abcd1234"))
    }

    fn cue(position_ms: u32, kind: CueKind, index: Option<u8>) -> CueInfo {
        CueInfo {
            position_ms,
            kind,
            label: Some("a label".into()),
            index,
        }
    }

    fn grid(first_beat_ms: i32, bpm: f32, beats_per_bar: u8) -> BeatGridInfo {
        BeatGridInfo::new(
            first_beat_ms,
            MdmaBpm::from_f32(bpm).unwrap(),
            beats_per_bar,
        )
    }

    fn point(ms: u32) -> CueSpan {
        CueSpan::Point(Millis::new(ms))
    }

    #[test]
    fn tags_are_passed_raw_and_the_audio_fields_come_from_the_written_file() {
        let mut info = info();
        info.title = Some("T: 1/2 \"x\"".into());
        info.artist = Some("A".into());
        info.album = Some("Al".into());
        info.track_number = Some(3);
        info.disc_number = Some(2);
        info.key = Some("Abm".parse().unwrap());
        info.added = Some("2026-05-02T10:11:12Z".into());
        let source = StickTrack {
            cover: None,
            placed: None,
            info,
            year: Some(2025),
            comment: Some("C".into()),
            genre: Some("Techno".into()),
            label: Some("L".into()),
        };
        let mapped = map_track(&source, &audio(), TODAY, KeyNotation::Standard).unwrap();
        let want = NewTrack {
            title: "T: 1/2 \"x\"".into(),
            artist: "A".into(),
            album: "Al".into(),
            genre: "Techno".into(),
            label: "L".into(),
            key: "Abm".into(),
            comment: "C".into(),
            year: 2025,
            track_number: 3,
            disc_number: 2,
            rating: 0,
            file_name: "T: 1/2 \"x\".aiff".into(),
            format: AudioFormat::Aiff,
            file_size: 100,
            frames: 441_000,
            sample_rate: 44_100,
            sample_depth: 24,
            bitrate: 2116,
            waveform: Waveform::Flat,
            artwork: None,
            date_added: ExportDate::new(2026, 5, 2),
            ..NewTrack::default()
        };
        assert_eq!(mapped.track, want);
        assert_eq!(mapped.notes, MappingNotes::default());
    }

    #[test]
    fn album_artist_and_isrc_reach_the_row() {
        let mut info = info();
        info.album_artist = Some("Various".into());
        info.isrc = Some("USRC17607839".into());
        let mapped =
            map_track(&stick_track(info), &audio(), TODAY, KeyNotation::default()).unwrap();
        assert_eq!(mapped.track.album_artist, "Various");
        assert_eq!(mapped.track.isrc, "USRC17607839");
    }

    #[test]
    fn a_track_with_nothing_known_maps_to_empty_tags_and_todays_date() {
        let mapped = map_track(
            &stick_track(info()),
            &audio(),
            TODAY,
            KeyNotation::default(),
        )
        .unwrap();
        let track = mapped.track;
        assert_eq!(
            (track.title.as_str(), track.key.as_str(), track.year),
            ("", "", 0)
        );
        assert_eq!(track.file_name, "Unknown.aiff");
        assert_eq!(track.date_added, ExportDate::new(2026, 12, 7));
        assert_eq!(track.grid, Grid::None);
    }

    #[rstest]
    #[case(None, 0)]
    #[case(Some(1), 1)]
    #[case(Some(2), 1)]
    #[case(Some(3), 2)]
    #[case(Some(7), 4)]
    #[case(Some(10), 5)]
    fn the_rating_is_the_stars_of_the_energy(#[case] energy: Option<u8>, #[case] stars: u8) {
        let mut info = info();
        info.energy = energy.map(|e| EnergyLevel::new(e).unwrap());
        let mapped = map_track(
            &stick_track(info.clone()),
            &audio(),
            TODAY,
            KeyNotation::default(),
        )
        .unwrap();
        assert_eq!(mapped.track.rating, stars);
        assert_eq!(
            mapped.track.rating,
            Stars::from_energy(info.energy).value(),
            "the same function as the rekordbox export"
        );
    }

    /// The beats `map_grid` lists for `grid` in a track of `duration_ms`, as (place, ms), and
    /// their one tempo in hundredths.
    fn listed(grid: &BeatGridInfo, duration_ms: u32) -> (Vec<(u16, u32)>, Vec<u32>) {
        let (got, dropped) = map_grid(Some(grid), duration_ms);
        assert!(!dropped);
        let Grid::Beats(beats) = got else {
            panic!("a 4/4 grid lists its beats: {got:?}");
        };
        let mut tempos: Vec<u32> = beats.beats().iter().map(|b| b.tempo().centi()).collect();
        tempos.dedup();
        let beats = beats
            .beats()
            .iter()
            .map(|b| (b.bar_position().number(), b.time().get()))
            .collect();
        (beats, tempos)
    }

    #[test]
    fn a_4_4_grid_lists_its_beats_at_hundredths_of_a_bpm() {
        // 123.46 BPM: 485.98… ms a beat, each rounded from the lattice.
        let (beats, tempos) = listed(&grid(241, 123.456, 4), 1_500);
        assert_eq!(beats, [(1, 241), (2, 727), (3, 1_213)]);
        assert_eq!(tempos, [12_346]);
    }

    /// No beat in the track: the constant grid from the first bar start, so the row keeps the
    /// grid's tempo (cdj-media gives an empty beat list the tempo 0).
    #[test]
    fn a_track_too_short_for_a_beat_gets_the_constant_grid() {
        assert_eq!(
            map_grid(Some(&grid(200, 126.0, 4)), 100),
            (
                Grid::Constant {
                    first_beat: Millis::new(200),
                    tempo: Bpm::from_centi(12_600),
                },
                false
            )
        );
    }

    #[test]
    fn a_negative_anchor_lists_its_beats_from_the_first_at_or_after_zero() {
        // 120 BPM: beats at -100, 400, ...; the bar starts are -100, 1 900.
        let (beats, _) = listed(&grid(-100, 120.0, 4), 2_000);
        assert_eq!(beats, [(2, 400), (3, 900), (4, 1_400), (1, 1_900)]);
    }

    #[test]
    fn the_places_in_the_bar_count_from_beat_one() {
        // 120 BPM, beat 0 at 100 ms, 500 ms a beat; beat 1 on beat 3 (1 600 ms).
        let on_three = BeatGridInfo {
            beat_one: 3,
            ..grid(100, 120.0, 4)
        };
        let (beats, _) = listed(&on_three, 2_000);
        assert_eq!(beats, [(2, 100), (3, 600), (4, 1_100), (1, 1_600)]);
        // Beat 1 a beat before beat 0.
        let before = BeatGridInfo {
            beat_one: -1,
            ..grid(100, 120.0, 4)
        };
        assert_eq!(listed(&before, 2_000).0, beats);
        // A grid whose beat 1 is its beat 0 starts on it.
        let (beats, _) = listed(&grid(100, 120.0, 4), 1_000);
        assert_eq!(beats, [(1, 100), (2, 600)]);
    }

    /// #308: Gloria's grid (beat 0 on the first downbeat at 1 845.6 ms, 130 BPM, bar 1 at
    /// -0.54 ms) lists rekordbox's beats, from 461 ms on beat 2; none at 0 ms.
    #[test]
    fn a_bar_one_a_fraction_of_a_ms_before_the_track_is_not_listed_at_zero() {
        let lattice = library_ipc_protocol::BeatGrid::from_fine(
            1_845_600_000,
            library_ipc_protocol::NanoBpm::from(MdmaBpm::from_f32(130.0).unwrap()),
            std::num::NonZeroU8::new(4).unwrap(),
        )
        .with_beat_one(-4);
        let (beats, tempos) = listed(&BeatGridInfo::from_lattice(&lattice), 2_400);
        assert_eq!(
            beats,
            [(2, 461), (3, 923), (4, 1_384), (1, 1_846), (2, 2_307)]
        );
        assert_eq!(tempos, [13_000]);
    }

    /// The bytes of a legacy grid (whole ms, hundredths of a BPM) whose anchor is its first bar
    /// start in the track, the common case, are what the constant grid from that bar start gave
    /// before #308: the same beats, places and tempo.
    #[test]
    fn a_legacy_grid_anchored_on_its_first_bar_lists_what_the_constant_grid_did() {
        use cdj_media::anlz::ConstantGrid;
        for centi in [6_000, 12_000, 12_346, 12_800, 13_000, 17_499, 20_000] {
            let bar_ms = 4 * 6_000_000 / centi;
            for anchor in (0..i32::try_from(bar_ms).unwrap()).step_by(7) {
                let fact = BeatGridInfo::new(anchor, MdmaBpm::try_from(centi).unwrap(), 4);
                assert_eq!(fact.first_bar_start_ms(), anchor.unsigned_abs());
                let duration = 30_000;
                let (got, _) = map_grid(Some(&fact), duration);
                let constant = ConstantGrid::new(
                    Millis::new(anchor.unsigned_abs()),
                    Bpm::from_centi(centi),
                    Millis::new(duration),
                )
                .unwrap();
                assert_eq!(
                    got,
                    Grid::Beats(BeatGrid::constant_tempo(&constant)),
                    "{anchor} ms at {centi}"
                );
            }
        }
    }

    #[test]
    fn the_library_bpm_is_the_tempo_even_without_a_grid() {
        let mut info = info();
        info.bpm = Some(MdmaBpm::from_f32(127.5).unwrap());
        let mapped =
            map_track(&stick_track(info), &audio(), TODAY, KeyNotation::default()).unwrap();
        assert_eq!(mapped.track.grid, Grid::None);
        assert_eq!(mapped.track.tempo, Some(Bpm::from_centi(12_750)));
        assert!(mapped.notes.tempo_only);
    }

    #[test]
    fn a_track_without_a_bpm_has_no_tempo() {
        let mapped = map_track(
            &stick_track(info()),
            &audio(),
            TODAY,
            KeyNotation::default(),
        )
        .unwrap();
        assert_eq!(mapped.track.tempo, None);
        assert!(!mapped.notes.tempo_only);
    }

    #[test]
    fn no_grid_and_a_grid_that_is_not_4_4_both_give_none_but_only_the_latter_is_noted() {
        assert_eq!(map_grid(None, 1_000), (Grid::None, false));
        assert_eq!(
            map_grid(Some(&grid(0, 120.0, 3)), 1_000),
            (Grid::None, true)
        );
        let mut info = info();
        info.beat_grid = Some(grid(0, 120.0, 6));
        let mapped =
            map_track(&stick_track(info), &audio(), TODAY, KeyNotation::default()).unwrap();
        assert_eq!(mapped.track.grid, Grid::None);
        assert!(mapped.notes.grid_dropped);
    }

    #[test]
    fn hot_cues_0_to_2_are_a_to_c_and_the_rest_are_memory_cues() {
        let cues = [
            cue(1000, CueKind::Hot, Some(2)),
            cue(2000, CueKind::Hot, Some(0)),
            cue(3000, CueKind::Hot, Some(3)),
            cue(4000, CueKind::Memory, None),
            cue(5000, CueKind::Hot, Some(1)),
            cue(6000, CueKind::Hot, None),
            cue(7000, CueKind::Hot, Some(0)),
        ];
        let got = map_cues(&cues, 10_000);
        assert_eq!(
            got.hot,
            [
                (HotCueSlot::C, point(1000)),
                (HotCueSlot::A, point(2000)),
                (HotCueSlot::B, point(5000)),
            ]
        );
        // Hot 3, the memory cue, the hot cue without a slot and the second A, in order.
        assert_eq!(
            got.memory,
            [point(3000), point(4000), point(6000), point(7000)]
        );
        assert_eq!(got.hot_to_memory, 3);
        assert_eq!(got.dropped, 0);
    }

    #[test]
    fn loops_become_loops_and_are_cut_at_the_end() {
        let cues = [
            cue(1000, CueKind::Loop { length_ms: 500 }, None),
            cue(9_900, CueKind::Loop { length_ms: 500 }, None),
            cue(2000, CueKind::Loop { length_ms: 0 }, None),
        ];
        let got = map_cues(&cues, 10_000);
        assert_eq!(
            got.memory,
            [
                CueSpan::Loop {
                    start: Millis::new(1000),
                    end: Millis::new(1500)
                },
                CueSpan::Loop {
                    start: Millis::new(9_900),
                    end: Millis::new(10_000)
                },
            ]
        );
        assert_eq!(got.dropped, 1, "an empty loop is dropped");
    }

    /// #250: a hot loop goes to the stick as a memory loop until cdj-media writes hot loops
    /// (johlrogge/cdj-media#12), and it takes no hot slot from a hot cue.
    #[test]
    fn a_hot_loop_is_exported_as_a_memory_loop() {
        let cues = [
            cue(1000, CueKind::Loop { length_ms: 2000 }, Some(0)),
            cue(4000, CueKind::Hot, Some(0)),
        ];
        let got = map_cues(&cues, 10_000);
        assert_eq!(
            got.memory,
            [CueSpan::Loop {
                start: Millis::new(1000),
                end: Millis::new(3000)
            }]
        );
        assert_eq!(got.hot, [(HotCueSlot::A, point(4000))]);
        assert_eq!((got.hot_to_memory, got.dropped), (0, 0));
    }

    #[test]
    fn cues_at_or_past_the_end_are_dropped_and_counted() {
        let cues = [
            cue(9_999, CueKind::Memory, None),
            cue(10_000, CueKind::Memory, None),
            cue(20_000, CueKind::Hot, Some(0)),
            cue(10_001, CueKind::Loop { length_ms: 10 }, None),
        ];
        let got = map_cues(&cues, 10_000);
        assert_eq!(got.memory, [point(9_999)]);
        assert!(got.hot.is_empty());
        assert_eq!(got.dropped, 3);
    }

    #[test]
    fn a_file_of_4_gib_or_more_is_skipped() {
        let big = AiffAudio {
            file_size: 1 << 32,
            ..audio()
        };
        let err = map_track(&stick_track(info()), &big, TODAY, KeyNotation::default()).unwrap_err();
        assert_eq!(err, SkipReason::TooLarge(1 << 32));
    }

    #[test]
    fn the_key_is_spelled_by_the_key_module() {
        let mut info = info();
        info.key = Some(Key::from_camelot("8A").unwrap());
        for (notation, want) in [
            (KeyNotation::Standard, "Am"),
            (KeyNotation::Camelot, "8A"),
            (KeyNotation::OpenKey, "1m"),
        ] {
            let mapped = map_track(&stick_track(info.clone()), &audio(), TODAY, notation).unwrap();
            assert_eq!(mapped.track.key, want, "{notation}");
        }
    }
}

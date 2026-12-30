//! The timeline of one track for the workbench's previewing row: its cues and its bar and phrase lines.
//!
//! The lines come from `music_primitives::BeatGrid` (through `BeatGridInfo::grid`), the one
//! home of beat arithmetic; the browser only draws what it is given.

use super::{lib, reply_response, track_path_failed};
use crate::AppState;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Json, Response},
};
use library_ipc_client::{
    ContentHash, CueInfo, CueKind, CueOwner, GridBy, GridMethod, Phrasing, SectionKind, Sections,
    TrackInfo,
};
use serde::Serialize;
use std::num::NonZeroU32;
use std::sync::Arc;

/// What kind of cue it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiCueKind {
    Memory,
    Hot,
    Loop,
}

/// One cue: where it is, what kind, and its label and pad index when it has them (hot cues and
/// hot loops; pads count from 0). A loop says where it ends (`end_ms`, absent for a point cue):
/// with an index it is a hot loop, without one a memory loop (#250).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiCue {
    pub at_ms: u32,
    pub kind: ApiCueKind,
    pub label: Option<String>,
    pub index: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u32>,
}

impl From<&CueInfo> for ApiCue {
    fn from(cue: &CueInfo) -> Self {
        let (kind, end_ms) = match cue.kind {
            CueKind::Memory => (ApiCueKind::Memory, None),
            CueKind::Hot => (ApiCueKind::Hot, None),
            CueKind::Loop { length_ms } => (
                ApiCueKind::Loop,
                Some(cue.position_ms.saturating_add(length_ms)),
            ),
        };
        Self {
            at_ms: cue.position_ms,
            kind,
            label: cue.label.clone(),
            index: cue.index,
            end_ms,
        }
    }
}

/// Where a beat grid came from, as the library's `GridMethod` says; a grid without a method is an older import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiGridSource {
    RekordboxStick,
    RekordboxXml,
    Unknown,
}

impl From<Option<GridMethod>> for ApiGridSource {
    fn from(method: Option<GridMethod>) -> Self {
        match method {
            Some(GridMethod::RekordboxStick) => Self::RekordboxStick,
            Some(GridMethod::RekordboxXml) => Self::RekordboxXml,
            None => Self::Unknown,
        }
    }
}

/// The beat grid with its lines worked out: `beats_ms` (every beat, for the editor's zoomed view),
/// `bars_ms` (every downbeat within the track, for the keyboard's bar jumps) and `phrases_ms` (every
/// phrase start, by the one rule of `music_primitives::Phrasing`: 16 bars from beat 1 and from each
/// of the user's own starts, #305; what the overview draws and the phrase jumps use). Beats, bars,
/// the metronome and the exports stay on the lattice. The overview
/// never shows beats or bars. `first_beat_ms` is beat 0 and is negative when it lies before the
/// track (ADR-059); the lines are only those inside the track. `by` says who the grid is by
/// (`"user"`, `"rekordbox"` or `"other"`; null from a node that does not say).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiGrid {
    pub bpm: f32,
    /// The tempo exactly, in hundredths of a BPM: what an edit's `expect` sends back (no floats
    /// in the model, ADR-059 §2); `bpm` is for display.
    pub bpm_hundredths: u32,
    pub beats_per_bar: u8,
    /// The grid's anchor, as stored (beat 0; signed, may lie before the track). It is what an edit's
    /// `expect` sends back.
    pub first_beat_ms: i32,
    /// The exact tempo, in billionths of a BPM, and the exact anchor, in nanoseconds
    /// (ADR-069): what an edit's `expect` sends back so a fine grid compares exactly.
    pub nano_bpm: u64,
    pub first_beat_ns: i64,
    /// The lattice index of beat 1 (what an edit's `expect` sends back with the anchor).
    pub beat_one: i32,
    /// Where beat 1 (the downbeat bar 1 starts on) is: the time of lattice index `beat_one`. May be
    /// negative; the editor's beat-1 marker only shows it inside the track.
    pub beat_one_ms: i32,
    /// The musical beat number of `beats_ms[0]` counted from beat 1: 0 when it is beat 1, negative
    /// when beats precede it, positive when beat 1 lies before the track. Null only when there are
    /// no lines. The browser counts bar.beat from it, so it works for any anchor.
    pub first_beat_number: Option<i64>,
    /// Who the grid is by.
    pub by: Option<GridBy>,
    /// How the grid was obtained.
    pub source: ApiGridSource,
    pub beats_ms: Vec<u64>,
    pub bars_ms: Vec<u64>,
    pub phrases_ms: Vec<u64>,
}

impl ApiGrid {
    /// The grid the track shows, with its lines worked out; none for no grid.
    pub fn of(t: &TrackInfo) -> Option<Self> {
        Self::of_grid(
            t.beat_grid.as_ref()?,
            t.beat_grid_by,
            t.length_ms(),
            &Phrasing::of_starts(Sections::starts_of(t.sections.as_ref())),
        )
    }

    /// `info` as the timeline gives a grid, its lines worked out within a track of `duration_ms`
    /// (none known: no lines), the phrase lines by `phrasing`; none for a grid of zero beats per
    /// bar.
    pub fn of_grid(
        info: &library_ipc_client::BeatGridInfo,
        by: Option<GridBy>,
        duration_ms: Option<u64>,
        phrasing: &Phrasing,
    ) -> Option<Self> {
        let grid = info.grid()?;
        let beats_ms: Vec<u64> = duration_ms
            .map(|d| grid.lines(d, NonZeroU32::MIN))
            .unwrap_or_default();
        // Counted from beat 1 (ADR-059 §1).
        let first_beat_number = beats_ms
            .first()
            .map(|&at| grid.nearest_beat_number(at) - i64::from(grid.beat_one()));
        let beat_one_ms = grid.beat_one_ms();
        Some(Self {
            bpm: grid.bpm().as_f32(),
            bpm_hundredths: grid.bpm().as_hundredths(),
            beats_per_bar: grid.beats_per_bar().get(),
            first_beat_ms: grid.first_beat_ms(),
            nano_bpm: grid.nano_bpm().get(),
            first_beat_ns: grid.first_beat_ns(),
            beat_one: grid.beat_one(),
            beat_one_ms: i32::try_from(beat_one_ms).unwrap_or(if beat_one_ms < 0 {
                i32::MIN
            } else {
                i32::MAX
            }),
            first_beat_number,
            by,
            source: info.method.into(),
            beats_ms,
            bars_ms: duration_ms.map(|d| grid.bars(d)).unwrap_or_default(),
            phrases_ms: duration_ms
                .map(|d| grid.phrases(d, phrasing))
                .unwrap_or_default(),
        })
    }
}

/// One of the user's phrases (#305): the lattice index it starts on (what an edit's `sections`
/// sends back), where that is on the grid shown (clamped at 0 ms), and its type.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiSection {
    // newtype: a lattice index, as the wire's beat_one
    pub beat: i32,
    /// Signed, as `first_beat_ms` is: a start before the track (a nudge moved it there) shows
    /// before 0; one in the track where its guide is (`BeatGrid::position_ms`).
    // newtype: ms on the wire, as every at_ms of the timeline
    pub at_ms: i64,
    pub kind: SectionKind,
}

impl ApiSection {
    /// `sections` on the grid `info` (none without a usable grid): the one mapping the timeline
    /// and every edit's reply share.
    pub fn of_sections(
        sections: Option<&Sections>,
        info: Option<&library_ipc_client::BeatGridInfo>,
    ) -> Vec<Self> {
        let (Some(sections), Some(grid)) = (sections, info.and_then(|g| g.grid())) else {
            return Vec::new();
        };
        sections
            .iter()
            .map(|(beat, section)| Self {
                beat,
                at_ms: grid.position_ms(i64::from(beat)),
                kind: section.kind,
            })
            .collect()
    }
}

/// The body of `GET /api/tracks/{hash}/timeline`. `grid` is null for a track with no beat grid;
/// `duration_ms` is null when the library does not know how long the track is (then there are no
/// bar or phrase lines either). `cue_owner` says whose the cues are (#250 C4): `{"by":
/// "imported"}`, `{"by": "user"}` or `{"by": "user", "from": "rekordbox", "at_ms": ...}`; null
/// from a library that predates it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiTimeline {
    pub duration_ms: Option<u64>,
    pub cues: Vec<ApiCue>,
    pub grid: Option<ApiGrid>,
    pub cue_owner: Option<CueOwner>,
    /// The user's phrases (#305), `[{beat, at_ms, kind}]`; empty when there are none.
    pub sections: Vec<ApiSection>,
}

impl ApiCue {
    /// `cues` as the library shows them (resolved onto the shown grid, ADR-059 §3): the one
    /// mapping the timeline and a grid edit's reply share.
    pub fn of_cues(cues: &[CueInfo]) -> Vec<Self> {
        cues.iter().map(Self::from).collect()
    }
}

impl From<&TrackInfo> for ApiTimeline {
    fn from(t: &TrackInfo) -> Self {
        Self {
            duration_ms: t.length_ms(),
            cues: ApiCue::of_cues(&t.memory_cues),
            grid: ApiGrid::of(t),
            cue_owner: t.cue_owner,
            sections: ApiSection::of_sections(t.sections.as_ref(), t.beat_grid.as_ref()),
        }
    }
}

/// `GET /api/tracks/{hash}/timeline`: `{duration_ms, cues: [{at_ms, kind, label, index}], grid:
/// null | {bpm, bpm_hundredths, beats_per_bar, first_beat_ms, beat_one, beat_one_ms, first_beat_number, by, source, beats_ms, bars_ms, phrases_ms}}`. A library failure answers by
/// [`super::track_path_failed`] (a hash the library does not know is a 404).
pub async fn timeline(State(state): State<Arc<AppState>>, Path(hash): Path<String>) -> Response {
    match lib(&state, move |backend| {
        backend
            .get_track(&ContentHash::new(hash))
            .map(|track| ApiTimeline::from(&track))
    })
    .await
    {
        Ok(Ok(timeline)) => Json(timeline).into_response(),
        Ok(Err(error)) => reply_response(track_path_failed(&error)),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        bare_track, body_json, library_ok, send_get, test_app_with, track_not_found, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{BeatGridInfo, Bpm, DurationMs, DurationSeconds};
    use serde_json::json;

    /// A 5 s track at 120 BPM in 4/4 with the first beat at 100 ms: a beat every 500 ms, a bar
    /// every 2000 ms. Cues in storage order, not time order.
    fn gridded() -> TrackInfo {
        let mut t = bare_track("sha256:aa");
        t.duration = Some(DurationSeconds::new(5));
        t.beat_grid = Some(BeatGridInfo::new(100, Bpm::from_u32(120).unwrap(), 4));
        t.beat_grid_by = Some(GridBy::Rekordbox);
        t.cue_owner = Some(CueOwner::Imported);
        t.memory_cues = vec![
            CueInfo {
                position_ms: 3000,
                kind: CueKind::Hot,
                label: Some("Drop".into()),
                index: Some(0),
            },
            CueInfo {
                position_ms: 1000,
                kind: CueKind::Memory,
                label: None,
                index: None,
            },
            CueInfo {
                position_ms: 1100,
                kind: CueKind::Loop { length_ms: 2000 },
                label: None,
                index: Some(1),
            },
            CueInfo {
                position_ms: 600,
                kind: CueKind::Loop { length_ms: 500 },
                label: None,
                index: None,
            },
        ];
        t
    }

    fn serving(track: TrackInfo) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } if hash.as_str() == "sha256:aa" => {
                library_ok(LibraryResponse::Track(Box::new(track.clone())))
            }
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => track_not_found(hash.as_str()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    #[tokio::test]
    async fn timeline_has_the_cues_and_the_bars_of_the_grid() {
        let gw = serving(gridded());
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/tracks/sha256:aa/timeline",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "duration_ms": 5000,
                "cues": [
                    {"at_ms": 3000, "kind": "hot", "label": "Drop", "index": 0},
                    {"at_ms": 1000, "kind": "memory", "label": null, "index": null},
                    // A loop says where it ends: a hot loop with its pad, a memory loop without.
                    {"at_ms": 1100, "kind": "loop", "label": null, "index": 1, "end_ms": 3100},
                    {"at_ms": 600, "kind": "loop", "label": null, "index": null, "end_ms": 1100},
                ],
                // Whose the cues are (#250 C4), as the library says.
                "cue_owner": {"by": "imported"},
                "grid": {
                    "bpm": 120.0,
                    "bpm_hundredths": 12000,
                    "beats_per_bar": 4,
                    "first_beat_ms": 100,
                    "nano_bpm": 120_000_000_000_u64,
                    "first_beat_ns": 100_000_000,
                    "beat_one": 0,
                    "beat_one_ms": 100,
                    "first_beat_number": 0,
                    "by": "rekordbox",
                    "source": "unknown",
                    "beats_ms": [100, 600, 1100, 1600, 2100, 2600, 3100, 3600, 4100, 4600],
                    "bars_ms": [100, 2100, 4100],
                    "phrases_ms": [100],
                },
                // The user's phrase starts (#305): none here.
                "sections": [],
            })
        );
    }

    #[test]
    fn the_grid_says_where_beat_one_is_and_where_it_came_from() {
        let grid = ApiTimeline::from(&gridded()).grid.unwrap();
        assert_eq!(grid.beat_one_ms, 100);
        assert_eq!(grid.bpm, 120.0);
        assert_eq!(grid.source, ApiGridSource::Unknown); // no method: an older import
        for (method, source) in [
            (GridMethod::RekordboxStick, "rekordbox_stick"),
            (GridMethod::RekordboxXml, "rekordbox_xml"),
        ] {
            let mut t = gridded();
            t.beat_grid.as_mut().unwrap().method = Some(method);
            let body = serde_json::to_value(ApiTimeline::from(&t)).unwrap();
            assert_eq!(body["grid"]["source"], source);
        }
    }

    #[test]
    fn the_first_line_is_numbered_from_beat_one() {
        let number = |anchor: i32| {
            let mut t = gridded();
            t.beat_grid.as_mut().unwrap().first_beat_ms = anchor;
            ApiTimeline::from(&t).grid.unwrap().first_beat_number
        };
        // Beats every 500 ms: anchored at the first line there is nothing before it.
        assert_eq!(number(100), Some(0));
        // Beat 1 at 1600 ms: lines at 100, 600, 1100 come three beats before it.
        assert_eq!(number(1600), Some(-3));
        // A negative anchor: beat 1 at -400 is outside, the first line (100) is one beat after it.
        assert_eq!(number(-400), Some(1));
        // Nudged 5 ms earlier: the first line (495) is one beat after the anchor.
        assert_eq!(number(-5), Some(1));
    }

    #[test]
    fn bars_phrases_and_numbers_count_from_beat_one() {
        let mut t = gridded();
        t.duration = Some(DurationSeconds::new(70));
        // Beat 3 (1600 ms) is beat 1: bars every 4 beats from it, phrases every 64.
        t.beat_grid.as_mut().unwrap().beat_one = 3;
        let grid = ApiTimeline::from(&t).grid.unwrap();
        assert_eq!(grid.beat_one, 3);
        assert_eq!(grid.beat_one_ms, 1600);
        assert_eq!(grid.first_beat_ms, 100);
        assert_eq!(grid.bars_ms[..3], [1600, 3600, 5600]);
        assert_eq!(grid.phrases_ms, vec![1600, 33_600, 65_600]);
        // The first line (100 ms, beat 0) is three beats before beat 1.
        assert_eq!(grid.first_beat_number, Some(-3));
    }

    /// #250, Gloria: the grid the stick import gives (beat 0 on the first downbeat, 1 846 ms;
    /// bar 1 four beats before it, the bar rekordbox's first beat at 461 ms sits in). Beat 1 is
    /// at about 0 ms, and so are the first bar and phrase lines; cues on beats 0, 64 and 128
    /// counted from 0 ms are on phrase lines.
    #[test]
    fn gloria_has_its_first_phrase_line_at_zero() {
        let lattice = music_primitives::BeatGrid::from_fine(
            1_845_615_385,
            music_primitives::NanoBpm::new(130_000_000_000).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        )
        .with_beat_one(-4);
        let mut t = gridded();
        t.duration = Some(DurationSeconds::new(185));
        t.beat_grid = Some(BeatGridInfo::from_lattice(&lattice));
        let grid = ApiTimeline::from(&t).grid.unwrap();
        assert_eq!((grid.first_beat_ms, grid.beat_one), (1_846, -4));
        assert!(grid.beat_one_ms.abs() <= 1, "{}", grid.beat_one_ms);
        assert_eq!(grid.bars_ms[..2], [0, 1_846]);
        assert_eq!(grid.phrases_ms[..3], [0, 29_538, 59_076]);
        assert_eq!(grid.beats_ms[..2], [0, 461]);
        assert_eq!(grid.first_beat_number, Some(0));
    }

    /// #305: the timeline carries the user's phrases on the grid with their types, and its
    /// phrase guides reset at each start (Gloria-like, a Drop at beat 272: guides at 125 538 and
    /// 155 077 ms, and bar 1's at 118 154 stays); beats and bars stay on the lattice.
    #[test]
    fn the_phrase_guides_follow_the_users_starts() {
        let mut t = gridded();
        t.duration = Some(DurationSeconds::new(185));
        t.beat_grid = Some(BeatGridInfo::new(0, Bpm::from_u32(130).unwrap(), 4));
        t.sections = Some(serde_json::from_str(r#"[{"beat":272,"kind":"drop"}]"#).unwrap());
        let timeline = ApiTimeline::from(&t);
        assert_eq!(
            timeline.sections,
            vec![ApiSection {
                beat: 272,
                at_ms: 125_538,
                kind: SectionKind::Drop,
            }]
        );
        let grid = timeline.grid.unwrap();
        assert_eq!(
            grid.phrases_ms,
            vec![0, 29_538, 59_077, 88_615, 118_154, 125_538, 155_077, 184_615]
        );
        assert!(grid.bars_ms.contains(&118_154));
        let body = serde_json::to_value(ApiTimeline::from(&t)).unwrap();
        assert_eq!(
            body["sections"],
            json!([{"beat": 272, "at_ms": 125_538, "kind": "drop"}])
        );
    }

    /// #305: a start shows where its guide does: one within the tolerance before 0 ms at 0, as
    /// Gloria's bar 1 does; one before the track (a nudge moved it there) signed, as
    /// `first_beat_ms` is, never clamped.
    #[test]
    fn a_starts_time_is_its_guides_and_signed_before_the_track() {
        let mut t = gridded();
        t.duration = Some(DurationSeconds::new(185));
        let gloria = music_primitives::BeatGrid::from_fine(
            -540_000,
            music_primitives::NanoBpm::new(130_000_000_000).unwrap(),
            std::num::NonZeroU8::new(4).unwrap(),
        );
        t.beat_grid = Some(BeatGridInfo::from_lattice(&gloria));
        t.sections = Some(
            serde_json::from_str(r#"[{"beat":-1,"kind":"intro"},{"beat":0,"kind":"drop"}]"#)
                .unwrap(),
        );
        let body = serde_json::to_value(ApiTimeline::from(&t)).unwrap();
        assert_eq!(
            body["sections"],
            json!([
                {"beat": -1, "at_ms": -462, "kind": "intro"},
                {"beat": 0, "at_ms": 0, "kind": "drop"},
            ])
        );
        assert_eq!(body["grid"]["phrases_ms"][0], 0);
    }

    #[test]
    fn a_negative_anchor_is_carried_signed_and_the_lines_stay_inside_the_track() {
        let mut t = gridded();
        t.beat_grid.as_mut().unwrap().first_beat_ms = -5;
        let grid = ApiTimeline::from(&t).grid.unwrap();
        assert_eq!(grid.first_beat_ms, -5);
        assert_eq!(grid.beat_one_ms, -5);
        assert_eq!(grid.beats_ms[..3], [495, 995, 1495]);
    }

    #[test]
    fn there_is_no_first_line_number_without_lines() {
        let mut t = gridded();
        t.duration = None;
        assert_eq!(ApiTimeline::from(&t).grid.unwrap().first_beat_number, None);
    }

    #[tokio::test]
    async fn timeline_without_a_beat_grid_has_a_null_grid() {
        let mut t = gridded();
        t.beat_grid = None;
        let gw = serving(t);
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/tracks/sha256:aa/timeline",
            None,
        )
        .await;
        assert!(body_json(res).await["grid"].is_null());
    }

    #[tokio::test]
    async fn timeline_of_an_unknown_hash_is_404() {
        let gw = serving(gridded());
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/tracks/sha256:nope/timeline",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_track_of_unknown_length_has_no_lines() {
        let mut t = gridded();
        t.duration = None;
        let timeline = ApiTimeline::from(&t);
        assert_eq!(timeline.duration_ms, None);
        let grid = timeline.grid.unwrap();
        assert_eq!(grid.beats_ms, Vec::<u64>::new());
        assert_eq!(grid.bars_ms, Vec::<u64>::new());
        assert_eq!(grid.phrases_ms, Vec::<u64>::new());
    }

    #[test]
    fn beat_lines_are_every_beat_from_the_anchor() {
        // 500 ms per beat at 120 BPM, the first at 100 ms, within the 5 s track.
        let grid = ApiTimeline::from(&gridded()).grid.unwrap();
        assert_eq!(
            grid.beats_ms,
            vec![100, 600, 1100, 1600, 2100, 2600, 3100, 3600, 4100, 4600]
        );
    }

    #[test]
    fn phrase_lines_are_every_sixteen_bars_from_the_anchor() {
        // 32 000 ms per 16-bar phrase at 120 BPM in 4/4.
        let mut t = gridded();
        t.duration = Some(DurationSeconds::new(70));
        assert_eq!(
            ApiTimeline::from(&t).grid.unwrap().phrases_ms,
            vec![100, 32_100, 64_100]
        );
    }

    #[test]
    fn the_exact_duration_wins_over_whole_seconds_and_clips_the_bars() {
        // 5 s by the seconds fact, but 4.05 s exactly: the bar at 4100 ms is
        // past the end.
        let mut t = gridded();
        t.audio.duration_ms = Some(DurationMs::new(4_050));
        let timeline = ApiTimeline::from(&t);
        assert_eq!(timeline.duration_ms, Some(4_050));
        assert_eq!(timeline.grid.unwrap().bars_ms, vec![100, 2100]);
    }

    #[test]
    fn the_exact_duration_alone_is_enough() {
        let mut t = gridded();
        t.duration = None;
        t.audio.duration_ms = Some(DurationMs::new(5_000));
        let timeline = ApiTimeline::from(&t);
        assert_eq!(timeline.duration_ms, Some(5_000));
        assert_eq!(timeline.grid.unwrap().bars_ms, vec![100, 2100, 4100]);
    }

    #[test]
    fn without_the_exact_duration_the_seconds_are_used() {
        let t = gridded();
        assert_eq!(t.audio.duration_ms, None);
        assert_eq!(ApiTimeline::from(&t).duration_ms, Some(5_000));
    }

    #[test]
    fn a_grid_of_zero_beats_per_bar_is_no_grid() {
        let mut t = gridded();
        t.beat_grid.as_mut().unwrap().beats_per_bar = 0;
        assert_eq!(ApiTimeline::from(&t).grid, None);
    }
}

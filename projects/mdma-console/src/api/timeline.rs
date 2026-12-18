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
use library_ipc_client::{BarsPerPhrase, ContentHash, CueInfo, CueKind, GridMethod, TrackInfo};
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

/// One cue: where it is, what kind, and its label and pad index when it has them (hot cues; pads
/// count from 0).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiCue {
    pub at_ms: u32,
    pub kind: ApiCueKind,
    pub label: Option<String>,
    pub index: Option<u8>,
}

impl From<&CueInfo> for ApiCue {
    fn from(cue: &CueInfo) -> Self {
        Self {
            at_ms: cue.position_ms,
            kind: match cue.kind {
                CueKind::Memory => ApiCueKind::Memory,
                CueKind::Hot => ApiCueKind::Hot,
                CueKind::Loop { .. } => ApiCueKind::Loop,
            },
            label: cue.label.clone(),
            index: cue.index,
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
/// default-sized phrase start, what the overview draws and the phrase jumps use). The overview
/// never shows beats or bars.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiGrid {
    pub bpm: f32,
    pub beats_per_bar: u8,
    /// The grid's anchor, as stored. The editor reads `beat_one_ms` and `beat_one_index` instead; the two are
    /// the same position today.
    pub first_beat_ms: u32,
    /// Where beat 1 (the downbeat bar 1 starts on) is: today the anchor, `first_beat_ms`.
    pub beat_one_ms: u32,
    /// Which entry of `beats_ms` is beat 1; null when it is not among them (no known duration, or it lies past
    /// the end). Entries before it are the beats before bar 1, counted back by the browser.
    pub beat_one_index: Option<usize>,
    /// How the grid was obtained.
    pub source: ApiGridSource,
    pub beats_ms: Vec<u64>,
    pub bars_ms: Vec<u64>,
    pub phrases_ms: Vec<u64>,
}

/// The body of `GET /api/tracks/{hash}/timeline`. `grid` is null for a track with no beat grid;
/// `duration_ms` is null when the library does not know how long the track is (then there are no
/// bar or phrase lines either).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiTimeline {
    pub duration_ms: Option<u64>,
    pub cues: Vec<ApiCue>,
    pub grid: Option<ApiGrid>,
}

impl From<&TrackInfo> for ApiTimeline {
    fn from(t: &TrackInfo) -> Self {
        let duration_ms = t.length_ms();
        let grid = t
            .beat_grid
            .as_ref()
            .and_then(|info| info.grid().map(|grid| (info, grid)))
            .map(|(info, grid)| {
                let beats_ms = duration_ms
                    .map(|d| grid.lines(d, NonZeroU32::MIN))
                    .unwrap_or_default();
                let beat_one_ms = grid.first_beat_ms();
                ApiGrid {
                    bpm: grid.bpm().as_f32(),
                    beats_per_bar: grid.beats_per_bar().get(),
                    first_beat_ms: beat_one_ms,
                    beat_one_ms,
                    beat_one_index: beats_ms.iter().position(|&b| b == u64::from(beat_one_ms)),
                    source: info.method.into(),
                    beats_ms,
                    bars_ms: duration_ms.map(|d| grid.bars(d)).unwrap_or_default(),
                    phrases_ms: duration_ms
                        .map(|d| grid.phrases(d, BarsPerPhrase::DEFAULT))
                        .unwrap_or_default(),
                }
            });
        Self {
            duration_ms,
            cues: t.memory_cues.iter().map(ApiCue::from).collect(),
            grid,
        }
    }
}

/// `GET /api/tracks/{hash}/timeline`: `{duration_ms, cues: [{at_ms, kind, label, index}], grid:
/// null | {bpm, beats_per_bar, first_beat_ms, beat_one_ms, beat_one_index, source, beats_ms, bars_ms, phrases_ms}}`. A library failure answers by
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
        t.beat_grid = Some(BeatGridInfo {
            first_beat_ms: 100,
            bpm: Bpm::from_u32(120).unwrap(),
            beats_per_bar: 4,
            method: None,
        });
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
                ],
                "grid": {
                    "bpm": 120.0,
                    "beats_per_bar": 4,
                    "first_beat_ms": 100,
                    "beat_one_ms": 100,
                    "beat_one_index": 0,
                    "source": "unknown",
                    "beats_ms": [100, 600, 1100, 1600, 2100, 2600, 3100, 3600, 4100, 4600],
                    "bars_ms": [100, 2100, 4100],
                    "phrases_ms": [100],
                },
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
    fn beat_one_is_located_among_the_beats_by_index() {
        // Beats every 500 ms from 100: beat 1 at 1600 ms is the fourth entry (a beat at 100, 600, 1100 before it).
        let mut t = gridded();
        t.beat_grid.as_mut().unwrap().first_beat_ms = 1600;
        let grid = ApiTimeline::from(&t).grid.unwrap();
        assert_eq!(grid.beats_ms[..4], [100, 600, 1100, 1600]);
        assert_eq!(grid.beat_one_index, Some(3));
        // Anchored at the first beat there is nothing before it.
        assert_eq!(
            ApiTimeline::from(&gridded()).grid.unwrap().beat_one_index,
            Some(0)
        );
    }

    #[test]
    fn beat_one_has_no_index_without_beats() {
        let mut t = gridded();
        t.duration = None;
        assert_eq!(ApiTimeline::from(&t).grid.unwrap().beat_one_index, None);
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

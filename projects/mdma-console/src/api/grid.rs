//! The user's edit of a track's beat grid (ADR-059 §4, §5): shift it in milliseconds and keep
//! it, or revert to the grid beneath. The node does the maths (`music_primitives::BeatGrid::
//! nudged`) and the library writes the whole new grid as the user's claim; the browser only
//! says what it saw (`expect`) and what it wants.

use super::timeline::{ApiCue, ApiGrid};
use super::{lib, library_failed, reply_response, track_path_failed, Reply};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Json,
};
use library_ipc_client::{
    same_lattice, BeatGridInfo, Bpm, ClientError, ContentHash, CueInfo, CueKind, GridBy, GridStep,
    HotSlot, ProtocolError, TrackInfo,
};
use mdma_client::{LibraryBackend, UserGrid};
use serde::Deserialize;
use std::sync::Arc;

/// The grid the browser saw: what identifies its lattice, in the timeline's shape (`bpm_hundredths`
/// as `GET /api/tracks/{hash}/timeline` gives it; the other fields it carries are ignored). Absent
/// or null: the browser saw no grid.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ExpectedGrid {
    first_beat_ms: i32,
    bpm_hundredths: u32,
    beats_per_bar: u8,
    /// The lattice index of beat 1; absent is 0 (a browser that predates it).
    #[serde(default)]
    beat_one: i32,
}

impl ExpectedGrid {
    fn info(self) -> Result<BeatGridInfo, String> {
        let bpm = Bpm::try_from(self.bpm_hundredths).map_err(|e| {
            format!(
                "expect.bpm_hundredths {} is not a usable tempo: {e}",
                self.bpm_hundredths
            )
        })?;
        Ok(BeatGridInfo {
            first_beat_ms: self.first_beat_ms,
            bpm,
            beats_per_bar: self.beats_per_bar,
            beat_one: self.beat_one,
            method: None,
        })
    }
}

/// The body of `POST /api/tracks/{hash}/grid`.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum GridEdit {
    /// Shift the grid `ms` milliseconds later (earlier when negative) and keep it as the user's.
    Nudge {
        ms: i32,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Bar start here: the beat nearest `at_ms` becomes a bar's beat 1, moving beat 1 at most
    /// half a bar (no beat moves).
    Bar {
        at_ms: u64,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Phrase start here: the beat nearest `at_ms` becomes beat 1 (no beat moves).
    Phrase {
        at_ms: u64,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Shift the grid half a beat later (`dir` 1) or earlier (`dir` -1): the node works out
    /// the milliseconds, the browser does no beat maths.
    #[serde(rename = "half_beat")]
    HalfBeat {
        dir: i32,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Drop the user's grid: the grid beneath shows again.
    Revert {
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Undo the last grid edit: the node reads the user's previous grid from its history
    /// (ADR-059 §6) and writes it forward.
    Undo {
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Redo the edit undone last.
    Redo {
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
}

/// What an edit does to the grid shown (a revert does nothing to it).
#[derive(Debug, Clone, Copy)]
enum Shift {
    Nudge(i32),
    HalfBeat(i32),
    Bar(u64),
    Phrase(u64),
}

/// `POST /api/tracks/{hash}/grid` with `{"op": "nudge", "ms": 1, "expect": <grid|null>}`,
/// `{"op": "bar", "at_ms": 1234, "expect": ...}` (bar start here), `{"op": "phrase", "at_ms":
/// 1234, "expect": ...}` (phrase start here), `{"op": "half_beat", "dir": 1 | -1, "expect": ...}`
/// (half a beat later or earlier), `{"op": "revert", "expect": <grid|null>}` or `{"op": "undo"}` /
/// `{"op": "redo"}` (with `expect`; the node reads its own history, ADR-059 §6), `expect` being the
/// grid as the timeline gave it.
///
/// Replies:
/// - 200 `{grid, cues}`: the grid the track shows now, as the timeline gives it (with `by`); null
///   when the track has none; and the cues as they show with it, as the timeline gives them (they
///   follow their beats; the library's answer carries them);
/// - 409 `{error, reason: "grid_changed", grid, cues}`: the grid is not the one `expect` names (it
///   changed meanwhile); `grid` and `cues` are what shows now and nothing was written;
/// - 422 `{error, reason: "no_grid"}`: there is no grid to nudge or revert;
/// - 422 `{error, reason: "nothing_beneath"}`: a revert that would leave the track with no grid
///   (every grid it has is the user's);
/// - 422 `{error, reason: "nothing_to_undo"}` or `"nothing_to_redo"`: an end of the grid history;
/// - 422 for a body that is not one of the four edits (or an `expect` with no usable tempo);
/// - 404 for a track the library does not know; otherwise the library failure's status.
pub async fn grid(
    State(state): State<Arc<AppState>>,
    Path(hash): Path<String>,
    Json(edit): Json<GridEdit>,
) -> Response {
    let hash = ContentHash::new(hash);
    match lib(&state, move |backend| edit_grid(backend, &hash, &edit)).await {
        Ok(reply) => reply_response(reply),
        Err(response) => response,
    }
}

/// The cue the browser saw in the slot it sets: where it showed and its label (the slot is the
/// request's, and it is a hot cue). Absent or null: the slot showed none.
#[derive(Debug, Deserialize)]
pub struct ExpectedCue {
    at_ms: u32,
    #[serde(default)]
    label: Option<String>,
}

/// The body of `POST /api/tracks/{hash}/cue`.
#[derive(Debug, Deserialize)]
pub struct CueSet {
    /// Hot cue 0 (A) to 7 (H); a slot past H does not parse (422).
    slot: HotSlot,
    /// Where the cursor is; the node finds the beat nearest to it.
    at_ms: u32,
    #[serde(default)]
    expect: Option<ExpectedCue>,
}

/// `POST /api/tracks/{hash}/cue` with `{"slot": 0, "at_ms": 3100, "expect": {"at_ms": 1100,
/// "label": null} | null}` (`ma`: hot cue A on the beat nearest the cursor, ADR-059 §3, expecting
/// the cue the browser saw in that slot).
///
/// Replies as the grid edit does: 200 `{grid, cues}` (what shows now); 409 `{error, reason:
/// "cue_changed", grid, cues}` when the cue shown in the slot is not the one `expect` names
/// (nothing was written); 422 `{error, reason: "no_grid"}` for a track with no grid; 404 for a
/// track the library does not know; otherwise the library failure's status.
pub async fn cue(
    State(state): State<Arc<AppState>>,
    Path(hash): Path<String>,
    Json(set): Json<CueSet>,
) -> Response {
    let hash = ContentHash::new(hash);
    match lib(&state, move |backend| set_cue(backend, &hash, set)).await {
        Ok(reply) => reply_response(reply),
        Err(response) => response,
    }
}

fn set_cue(backend: &LibraryBackend, hash: &ContentHash, set: CueSet) -> Reply {
    let track = match backend.get_track(hash) {
        Ok(track) => track,
        Err(e) => return track_path_failed(&e),
    };
    let expect = set.expect.map(|e| CueInfo {
        position_ms: e.at_ms,
        kind: CueKind::Hot,
        label: e.label,
        index: Some(set.slot.get()),
    });
    grid_reply(
        &track,
        backend.set_user_cue(hash, set.slot, set.at_ms, expect.as_ref()),
    )
}

/// What the node is asked to write for an edit.
#[derive(Debug, Clone, Copy)]
enum Write {
    /// The grid shifted, computed here from the grid shown.
    Shift(Shift),
    /// Drop the user's grid.
    Revert,
    /// Undo or redo: the node reads its own history (ADR-059 §6).
    Step(GridStep),
}

fn edit_grid(backend: &LibraryBackend, hash: &ContentHash, edit: &GridEdit) -> Reply {
    let (expect, write) = match edit {
        GridEdit::Nudge { ms, expect } => (expect, Write::Shift(Shift::Nudge(*ms))),
        GridEdit::HalfBeat { dir, .. } if !matches!(dir, -1 | 1) => {
            return super::error_reply(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("half_beat dir is 1 (later) or -1 (earlier), not {dir}"),
            )
        }
        GridEdit::HalfBeat { dir, expect } => (expect, Write::Shift(Shift::HalfBeat(*dir))),
        GridEdit::Bar { at_ms, expect } => (expect, Write::Shift(Shift::Bar(*at_ms))),
        GridEdit::Phrase { at_ms, expect } => (expect, Write::Shift(Shift::Phrase(*at_ms))),
        GridEdit::Revert { expect } => (expect, Write::Revert),
        GridEdit::Undo { expect } => (expect, Write::Step(GridStep::Undo)),
        GridEdit::Redo { expect } => (expect, Write::Step(GridStep::Redo)),
    };
    let expect = match expect.map(ExpectedGrid::info).transpose() {
        Ok(expect) => expect,
        Err(message) => return super::error_reply(StatusCode::UNPROCESSABLE_ENTITY, message),
    };
    let track = match backend.get_track(hash) {
        Ok(track) => track,
        Err(e) => return track_path_failed(&e),
    };
    let shown = track.beat_grid;
    let (new, expect) = match write {
        // The node decides what an undo or a redo writes, against the grid the browser saw.
        Write::Step(step) => {
            return grid_reply(&track, backend.step_user_grid(hash, step, expect.as_ref()));
        }
        Write::Revert => (None, expect),
        Write::Shift(shift) => {
            // A grid with no beats per bar is not a grid to shift.
            let Some((shown, grid)) = shown.and_then(|s| Some((s, s.grid()?))) else {
                return refused(&track, &ClientError::Protocol(ProtocolError::NoGrid));
            };
            // The base is the grid the browser saw, which must still be the one shown.
            if !same_lattice(expect.as_ref(), Some(&shown)) {
                let changed = ProtocolError::GridChanged {
                    shown: Some(shown),
                    by: track.beat_grid_by,
                    cues: track.memory_cues.clone(),
                };
                return refused(&track, &ClientError::Protocol(changed));
            }
            // The beat under the position is the node's to find: the same snap everywhere.
            let edited = match shift {
                Shift::Nudge(ms) => grid.nudged(ms),
                Shift::HalfBeat(dir) => grid.nudged(dir * grid.half_beat_ms()),
                Shift::Bar(at_ms) => grid.with_bar_start_at(grid.nearest_beat_number(at_ms)),
                Shift::Phrase(at_ms) => grid.with_phrase_start_at(grid.nearest_beat_number(at_ms)),
            };
            // An edit names the grid it was computed from, so a write between the read and
            // this one is refused by the library.
            (Some(shown.with_lattice_of(&edited)), Some(shown))
        }
    };
    grid_reply(
        &track,
        backend.set_user_grid(hash, new.as_ref(), expect.as_ref()),
    )
}

/// The reply to a grid write: what the library says now shows, with the lines of the track as
/// it was read, and the cues as the library shows them with that grid (they follow their
/// beats, ADR-059 §3); a refusal as [`refused`] says it.
fn grid_reply(track: &TrackInfo, written: Result<UserGrid, ClientError>) -> Reply {
    match written {
        Ok(UserGrid { shown, by, cues }) => (
            StatusCode::OK,
            serde_json::json!({
                "grid": shown.as_ref().and_then(|g| ApiGrid::of_grid(g, by, track.length_ms())),
                "cues": ApiCue::of_cues(&cues),
            }),
        ),
        Err(e) => refused(track, &e),
    }
}

/// The reply for a failed edit: the typed grid refusals say why and, for a changed grid, what
/// shows now and by whom; any other failure is the library failure's.
fn refused(track: &TrackInfo, error: &ClientError) -> Reply {
    let with_reason = |reason: &str, grid: Option<serde_json::Value>| {
        let (status, mut body) = library_failed(error);
        body["reason"] = reason.into();
        if let Some(grid) = grid {
            body["grid"] = grid;
        }
        (status, body)
    };
    // A write refused because what the browser saw is not what shows: the reason, and what
    // shows now (the grid, and the cues as they show with it).
    let changed =
        |reason: &str, shown: &Option<BeatGridInfo>, by: &Option<GridBy>, cues: &[CueInfo]| {
            let grid = shown
                .as_ref()
                .and_then(|g| ApiGrid::of_grid(g, *by, track.length_ms()));
            let (status, mut body) = with_reason(reason, Some(serde_json::json!(grid)));
            body["cues"] = serde_json::json!(ApiCue::of_cues(cues));
            (status, body)
        };
    match error {
        ClientError::Protocol(ProtocolError::GridChanged { shown, by, cues }) => {
            changed("grid_changed", shown, by, cues)
        }
        ClientError::Protocol(ProtocolError::CueChanged { shown, by, cues }) => {
            changed("cue_changed", shown, by, cues)
        }
        ClientError::Protocol(ProtocolError::NoGrid) => with_reason("no_grid", None),
        ClientError::Protocol(ProtocolError::NothingBeneath) => {
            with_reason("nothing_beneath", None)
        }
        ClientError::Protocol(ProtocolError::NothingToUndo) => with_reason("nothing_to_undo", None),
        ClientError::Protocol(ProtocolError::NothingToRedo) => with_reason("nothing_to_redo", None),
        _ => track_path_failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        bare_track, body_json, library_ok, send_post_json, test_app_with, FakeGateway,
    };
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{CueInfo, CueKind, DurationSeconds, GridBy, TrackInfo};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn grid_at(first_beat_ms: i32) -> BeatGridInfo {
        BeatGridInfo::new(first_beat_ms, Bpm::from_u32(120).unwrap(), 4)
    }

    fn track_with(grid: Option<BeatGridInfo>, by: Option<GridBy>) -> TrackInfo {
        let mut t = bare_track("sha256:aa");
        t.duration = Some(DurationSeconds::new(5));
        t.beat_grid = grid;
        t.beat_grid_by = by;
        t.memory_cues = vec![CueInfo {
            position_ms: 1200,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
        }];
        t
    }

    /// The expected-grid JSON the browser sends back: the timeline's shape.
    fn seen(first_beat_ms: i32) -> serde_json::Value {
        json!({"first_beat_ms": first_beat_ms, "bpm_hundredths": 12000, "beats_per_bar": 4})
    }

    /// A library holding one track, `sha256:aa`, with `shown` as its grid; `set` answers every
    /// `SetUserGrid` (and is told what was sent).
    fn library(
        shown: Option<BeatGridInfo>,
        set: LibraryResponse,
    ) -> (FakeGateway, Arc<Mutex<Vec<LibraryRequest>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&sent);
        let gw = FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } if hash.as_str() == "sha256:aa" => library_ok(LibraryResponse::Track(Box::new(
                track_with(shown, Some(GridBy::User)),
            ))),
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => library_ok(LibraryResponse::Error(ProtocolError::TrackNotFound {
                hash: hash.as_str().to_owned(),
            })),
            GatewayRequest::Library {
                request:
                    request @ (LibraryRequest::SetUserGrid { .. }
                    | LibraryRequest::StepUserGrid { .. }
                    | LibraryRequest::SetUserCue { .. }),
            } => {
                record.lock().unwrap().push(request.clone());
                library_ok(set.clone())
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        (gw, sent)
    }

    fn set_ok() -> LibraryResponse {
        LibraryResponse::UserGridSet {
            shown: None,
            by: None,
            cues: vec![],
        }
    }

    /// The cue as the library shows it once the grid moved: not where the track was read.
    fn moved_cue() -> CueInfo {
        CueInfo {
            position_ms: 1250,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
        }
    }

    /// The library's answer to a write: this grid shows now, by this author, with the cue
    /// moved along.
    fn set_shown(first_beat_ms: i32, by: GridBy) -> LibraryResponse {
        LibraryResponse::UserGridSet {
            shown: Some(grid_at(first_beat_ms)),
            by: Some(by),
            cues: vec![moved_cue()],
        }
    }

    async fn post(gw: &FakeGateway, hash: &str, body: serde_json::Value) -> Response {
        let path = format!("/api/tracks/{hash}/grid");
        send_post_json(test_app_with(gw.addr()), &path, &body).await
    }

    async fn post_cue(gw: &FakeGateway, body: serde_json::Value) -> Response {
        send_post_json(test_app_with(gw.addr()), "/api/tracks/sha256:aa/cue", &body).await
    }

    fn user_cue_set() -> LibraryResponse {
        LibraryResponse::UserGridSet {
            shown: Some(grid_at(100)),
            by: Some(GridBy::Rekordbox),
            cues: vec![CueInfo {
                position_ms: 3100,
                kind: CueKind::Hot,
                label: None,
                index: Some(0),
            }],
        }
    }

    /// `ma`: the browser says the slot, where the cursor is and the cue it saw in that slot; the
    /// node finds the beat and answers the grid and the cues as they show, like a grid edit.
    #[tokio::test]
    async fn a_cue_is_set_expecting_the_cue_the_browser_saw_in_the_slot() {
        let (gw, sent) = library(Some(grid_at(100)), user_cue_set());
        let res = post_cue(
            &gw,
            json!({"slot": 0, "at_ms": 3100, "expect": {"at_ms": 1200, "label": "Drop"}}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert_eq!(body["cues"][0]["at_ms"], 3100);
        assert_eq!(body["cues"][0]["index"], 0);
        let sent = sent.lock().unwrap();
        let [LibraryRequest::SetUserCue {
            slot,
            position_ms,
            expect,
            ..
        }] = sent.as_slice()
        else {
            panic!("one SetUserCue, got {sent:?}");
        };
        assert_eq!((slot.get(), *position_ms), (0, 3100));
        assert_eq!(
            *expect,
            Some(CueInfo {
                position_ms: 1200,
                kind: CueKind::Hot,
                label: Some("Drop".to_owned()),
                index: Some(0),
            })
        );
    }

    #[tokio::test]
    async fn an_empty_slot_is_expected_as_none() {
        let (gw, sent) = library(Some(grid_at(100)), user_cue_set());
        for body in [
            json!({"slot": 3, "at_ms": 3100, "expect": null}),
            json!({"slot": 3, "at_ms": 3100}),
        ] {
            assert_eq!(post_cue(&gw, body).await.status(), StatusCode::OK);
        }
        let sent = sent.lock().unwrap();
        assert!(sent.iter().all(|r| matches!(
            r,
            LibraryRequest::SetUserCue { slot, expect: None, .. } if slot.get() == 3
        )));
        assert_eq!(sent.len(), 2);
    }

    /// There is no slot past H: the body does not parse (422), and nothing reaches the node.
    #[tokio::test]
    async fn a_slot_past_h_is_a_422_and_reaches_no_one() {
        let (gw, sent) = library(Some(grid_at(100)), user_cue_set());
        for slot in [json!(8), json!(-1), json!("A"), json!(256)] {
            let res = post_cue(&gw, json!({"slot": slot, "at_ms": 3100})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{slot}");
        }
        assert!(sent.lock().unwrap().is_empty());
    }

    /// A cue that changed under the edit is a 409 with what shows now, never a 200.
    #[tokio::test]
    async fn a_changed_cue_is_a_409_with_what_shows_now() {
        let changed = LibraryResponse::Error(ProtocolError::CueChanged {
            shown: Some(grid_at(100)),
            by: Some(GridBy::User),
            cues: vec![moved_cue()],
        });
        let (gw, _) = library(Some(grid_at(100)), changed);
        let res = post_cue(&gw, json!({"slot": 0, "at_ms": 3100})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "cue_changed");
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert_eq!(body["cues"][0]["at_ms"], 1250);
        assert!(body["error"].is_string());
    }

    #[tokio::test]
    async fn a_cue_on_a_track_without_a_grid_is_a_422() {
        let (gw, _) = library(None, LibraryResponse::Error(ProtocolError::NoGrid));
        let res = post_cue(&gw, json!({"slot": 0, "at_ms": 3100})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_grid");
    }

    #[tokio::test]
    async fn a_nudge_sends_the_shifted_grid_expecting_the_one_shown() {
        let (gw, sent) = library(Some(grid_at(100)), set_shown(-150, GridBy::User));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": -250, "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        // The grid the library says shows now, as the timeline gives it: its lines inside the
        // 5 s track, `by` included.
        assert_eq!(body["grid"]["first_beat_ms"], -150);
        assert_eq!(body["grid"]["by"], "user");
        assert_eq!(body["grid"]["bpm_hundredths"], 12000);
        assert_eq!(body["grid"]["beats_ms"][0], 350);
        // The cues follow their beats (ADR-059 §3): the library's answer carries them as they
        // show with the new grid (not where the track was read), as the timeline gives them.
        assert_eq!(body["cues"][0]["at_ms"], 1250);
        assert_eq!(body["cues"][0]["kind"], "hot");
        // One read of the track, before the write; none after it.
        assert_eq!(
            gw.requests()
                .iter()
                .filter(|r| matches!(
                    r,
                    GatewayRequest::Library {
                        request: LibraryRequest::GetTrack { .. }
                    }
                ))
                .count(),
            1
        );
        let sent = sent.lock().unwrap();
        let [LibraryRequest::SetUserGrid { grid, expect, .. }] = sent.as_slice() else {
            panic!("one SetUserGrid, got {sent:?}");
        };
        // Beat 0 now lies before the track: a negative anchor is a grid.
        assert_eq!(grid.map(|g| g.first_beat_ms), Some(-150));
        assert_eq!(expect.map(|g| g.first_beat_ms), Some(100));
    }

    /// The grid the library was asked to write, and the one it was told to expect.
    fn written(sent: &Arc<Mutex<Vec<LibraryRequest>>>) -> (BeatGridInfo, Option<BeatGridInfo>) {
        let sent = sent.lock().unwrap();
        let [LibraryRequest::SetUserGrid {
            grid: Some(grid),
            expect,
            ..
        }] = sent.as_slice()
        else {
            panic!("one SetUserGrid with a grid, got {sent:?}");
        };
        (*grid, *expect)
    }

    #[tokio::test]
    async fn half_a_beat_is_the_nodes_to_compute_either_way() {
        // 120 BPM: a beat is 500 ms, half is 250. The browser sends only the direction.
        for (dir, first) in [(1, 350), (-1, -150)] {
            let (gw, sent) = library(Some(grid_at(100)), set_shown(first, GridBy::User));
            let res = post(
                &gw,
                "sha256:aa",
                json!({"op": "half_beat", "dir": dir, "expect": seen(100)}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::OK, "{dir}");
            let (grid, expect) = written(&sent);
            assert_eq!(grid.first_beat_ms, first, "{dir}");
            assert_eq!(expect, Some(grid_at(100)));
        }
    }

    #[tokio::test]
    async fn half_a_beat_needs_a_direction_and_a_grid() {
        let (gw, sent) = library(Some(grid_at(100)), set_ok());
        for dir in [0, 2, -3] {
            let res = post(
                &gw,
                "sha256:aa",
                json!({"op": "half_beat", "dir": dir, "expect": seen(100)}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{dir}");
        }
        let (bare, none_sent) = library(None, set_ok());
        let res = post(
            &bare,
            "sha256:aa",
            json!({"op": "half_beat", "dir": 1, "expect": null}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_grid");
        assert!(sent.lock().unwrap().is_empty() && none_sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refused_edit_carries_the_cues_as_they_show_now() {
        let (gw, _) = library(Some(grid_at(100)), set_ok());
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": seen(99)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["cues"][0]["at_ms"], 1200);
    }

    #[tokio::test]
    async fn a_bar_start_snaps_to_the_beat_and_moves_beat_one_at_most_half_a_bar() {
        // Beats every 500 ms from 100: 1 620 ms is nearest beat 3 (1 600 ms), a beat before
        // the bar start at beat 4, so beat 1 moves back one beat; no beat moves.
        let (gw, sent) = library(Some(grid_at(100)), set_shown(100, GridBy::User));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "bar", "at_ms": 1620, "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let (grid, expect) = written(&sent);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (100, -1));
        assert_eq!(expect, Some(grid_at(100)));
    }

    #[tokio::test]
    async fn a_phrase_start_makes_the_beat_under_the_cursor_beat_one() {
        let (gw, sent) = library(Some(grid_at(100)), set_shown(100, GridBy::User));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "phrase", "at_ms": 1620, "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let (grid, _) = written(&sent);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (100, 3));
        assert_eq!(grid.bpm, grid_at(100).bpm);
    }

    #[tokio::test]
    async fn an_edit_expects_beat_one_too_and_a_nudge_keeps_it() {
        let shown = BeatGridInfo {
            beat_one: 3,
            ..grid_at(100)
        };
        let (gw, sent) = library(Some(shown), set_shown(100, GridBy::User));
        // Beat 1 was not where the browser saw it.
        let stale = json!({"op": "phrase", "at_ms": 0, "expect": seen(100)});
        let res = post(&gw, "sha256:aa", stale).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["grid"]["beat_one"], 3);
        assert!(sent.lock().unwrap().is_empty());
        let mut saw = seen(100);
        saw["beat_one"] = json!(3);
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 5, "expect": saw}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let (grid, _) = written(&sent);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (105, 3));
    }

    #[tokio::test]
    async fn a_bar_or_phrase_edit_of_a_changed_or_missing_grid_is_refused_and_writes_nothing() {
        let (gw, sent) = library(Some(grid_at(100)), set_ok());
        for op in ["bar", "phrase"] {
            let res = post(
                &gw,
                "sha256:aa",
                json!({"op": op, "at_ms": 600, "expect": seen(99)}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{op}");
            assert_eq!(body_json(res).await["reason"], "grid_changed");
            // No position is no edit.
            let res = post(&gw, "sha256:aa", json!({"op": op, "expect": seen(100)})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{op}");
        }
        let (gw2, sent2) = library(None, set_ok());
        for op in ["bar", "phrase"] {
            let res = post(
                &gw2,
                "sha256:aa",
                json!({"op": op, "at_ms": 600, "expect": null}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{op}");
            assert_eq!(body_json(res).await["reason"], "no_grid");
        }
        assert!(sent.lock().unwrap().is_empty() && sent2.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_revert_sends_no_grid_and_names_what_the_browser_saw() {
        let (gw, sent) = library(Some(grid_at(100)), set_shown(40, GridBy::Rekordbox));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "revert", "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["grid"]["first_beat_ms"], 40);
        assert_eq!(body["grid"]["by"], "rekordbox");
        let sent = sent.lock().unwrap();
        let [LibraryRequest::SetUserGrid {
            grid: None,
            expect: Some(e),
            ..
        }] = sent.as_slice()
        else {
            panic!("a revert, got {sent:?}");
        };
        assert_eq!(e.first_beat_ms, 100);
    }

    #[tokio::test]
    async fn a_nudge_of_a_grid_that_changed_is_409_with_the_grid_shown_and_writes_nothing() {
        let (gw, sent) = library(Some(grid_at(100)), set_ok());
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": seen(99)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "grid_changed");
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert!(sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_librarys_refusal_of_a_stale_revert_is_409_with_the_grid_shown() {
        let changed = LibraryResponse::Error(ProtocolError::GridChanged {
            shown: Some(grid_at(100)),
            by: Some(GridBy::Rekordbox),
            cues: vec![moved_cue()],
        });
        let (gw, _) = library(Some(grid_at(100)), changed);
        let res = post(&gw, "sha256:aa", json!({"op": "revert", "expect": seen(7)})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "grid_changed");
        assert_eq!(body["grid"]["by"], "rekordbox", "by comes from the refusal");
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert_eq!(
            body["cues"][0]["at_ms"], 1250,
            "the cues come from the refusal"
        );
    }

    #[tokio::test]
    async fn a_nudge_with_no_grid_is_422_no_grid() {
        let (gw, sent) = library(None, set_ok());
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": null}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_grid");
        assert!(sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_revert_the_library_refuses_as_no_grid_is_422() {
        let refused = LibraryResponse::Error(ProtocolError::NoGrid);
        let (gw, _) = library(None, refused);
        let res = post(&gw, "sha256:aa", json!({"op": "revert", "expect": null})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_grid");
    }

    #[tokio::test]
    async fn a_revert_that_would_leave_no_grid_is_422_nothing_beneath() {
        let refused = LibraryResponse::Error(ProtocolError::NothingBeneath);
        let (gw, _) = library(Some(grid_at(100)), refused);
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "revert", "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "nothing_beneath");
    }

    #[tokio::test]
    async fn undo_and_redo_ask_the_node_for_the_step_naming_the_grid_seen() {
        for (op, step) in [("undo", GridStep::Undo), ("redo", GridStep::Redo)] {
            let (gw, sent) = library(Some(grid_at(100)), set_shown(40, GridBy::Rekordbox));
            let res = post(&gw, "sha256:aa", json!({"op": op, "expect": seen(100)})).await;
            assert_eq!(res.status(), StatusCode::OK, "{op}");
            let body = body_json(res).await;
            // What the node says shows now, with its cues, as for any edit.
            assert_eq!(body["grid"]["first_beat_ms"], 40, "{op}");
            assert_eq!(body["grid"]["by"], "rekordbox", "{op}");
            assert_eq!(body["cues"][0]["at_ms"], 1250, "{op}");
            let sent = sent.lock().unwrap();
            let [LibraryRequest::StepUserGrid {
                step: sent_step,
                expect: Some(e),
                ..
            }] = sent.as_slice()
            else {
                panic!("one StepUserGrid, got {sent:?}");
            };
            assert_eq!((*sent_step, e.first_beat_ms), (step, 100), "{op}");
        }
    }

    #[tokio::test]
    async fn the_ends_of_the_history_are_422_with_their_reason() {
        for (op, error, reason) in [
            ("undo", ProtocolError::NothingToUndo, "nothing_to_undo"),
            ("redo", ProtocolError::NothingToRedo, "nothing_to_redo"),
        ] {
            let (gw, _) = library(Some(grid_at(100)), LibraryResponse::Error(error));
            let res = post(&gw, "sha256:aa", json!({"op": op, "expect": seen(100)})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{op}");
            assert_eq!(body_json(res).await["reason"], reason, "{op}");
        }
    }

    #[tokio::test]
    async fn an_undo_of_a_grid_that_changed_is_409_with_the_grid_shown() {
        let changed = LibraryResponse::Error(ProtocolError::GridChanged {
            shown: Some(grid_at(100)),
            by: Some(GridBy::User),
            cues: vec![moved_cue()],
        });
        let (gw, _) = library(Some(grid_at(100)), changed);
        let res = post(&gw, "sha256:aa", json!({"op": "undo", "expect": seen(7)})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "grid_changed");
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert_eq!(body["cues"][0]["at_ms"], 1250);
    }

    #[tokio::test]
    async fn an_unknown_track_is_404() {
        let (gw, _) = library(Some(grid_at(100)), set_ok());
        let res = post(
            &gw,
            "sha256:nope",
            json!({"op": "revert", "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_body_that_is_not_an_edit_is_422_and_writes_nothing() {
        let (gw, sent) = library(Some(grid_at(100)), set_ok());
        for body in [
            json!({"op": "shrug"}),
            json!({"op": "nudge"}),
            json!({"op": "nudge", "ms": "a lot"}),
            json!({"op": "nudge", "ms": 1, "expect": {"first_beat_ms": 1}}),
        ] {
            let res = post(&gw, "sha256:aa", body.clone()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        // A tempo that is no tempo is as bad a body.
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "revert", "expect": {"first_beat_ms": 1, "bpm_hundredths": 0, "beats_per_bar": 4}}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(sent.lock().unwrap().is_empty());
    }
}

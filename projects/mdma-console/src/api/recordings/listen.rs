//! Listening to a recording in the browser, without exporting it first.
//!
//! - `GET /api/recordings/:id/listen`: the parts to play, in order, with their durations;
//! - `GET /api/recordings/:id/parts/:n`: part `n` (0-based) as the take store holds it, served
//!   with `Range` so the player can seek.
//!
//! The source is the recording's own verified takes (FLAC, or WAV for a take kept as it was), read
//! from the shared `/music/recordings/takes` as the console's user, like the renders. Nothing is
//! transcoded or stitched: a take is content-addressed, so its hash is its strong `ETag`.

use super::parse_recording_id;
use crate::api::{fail, json_or_failure, lib};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use library_ipc_client::{NotPlayable, PartInfo, RecordingId, RecordingInfo};
use recordings_facts::TakeLayout;
use serde::Serialize;
use std::sync::Arc;

/// One part of the answer of `listen`.
#[derive(Debug, Serialize)]
struct ListenPart {
    /// Where the browser gets it: `/api/recordings/<id>/parts/<n>`.
    url: String,
    /// How long the library says it is (always known: `RecordingInfo::playable`).
    duration_ms: u64,
}

/// What `listen` answers: the parts in order, and their sum.
#[derive(Debug, Serialize)]
struct ListenAnswer {
    parts: Vec<ListenPart>,
    duration_ms: u64,
}

/// The recording `id` as the library has it, or the response that says why not.
#[allow(clippy::result_large_err)]
async fn recording_info(state: &Arc<AppState>, id: RecordingId) -> Result<RecordingInfo, Response> {
    match lib(state, move |library| library.get_recording(&id)).await {
        Ok(Ok(info)) => Ok(info),
        Ok(Err(e)) => Err(json_or_failure::<(), _>(Ok(Err(e)))),
        Err(response) => Err(response),
    }
}

/// Whether the audio of `info` is still on the node (`RecordingState::holds_audio`), or the
/// response that says it is not, in the words of [`NotPlayable::Gone`].
#[allow(clippy::result_large_err)]
fn audio_is_kept(info: &RecordingInfo) -> Result<(), Response> {
    if info.state.holds_audio() {
        Ok(())
    } else {
        Err(not_playable(NotPlayable::Gone))
    }
}

/// The 404 that says why a recording cannot be heard.
fn not_playable(why: NotPlayable) -> Response {
    fail(StatusCode::NOT_FOUND, why.to_string())
}

/// `GET /api/recordings/:id/listen`: the parts to play in order.
///
/// - 400: not a recording id;
/// - 404: no such recording, or one that cannot be heard (`RecordingInfo::playable`: no parts, a
///   part whose take is not stored or whose length is unknown, or the audio was purged). Playing
///   only some parts would mislead, so one missing part is no listening at all.
pub async fn listen(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let recording = match parse_recording_id(&id) {
        Ok(recording) => recording,
        Err(response) => return response,
    };
    let info = match recording_info(&state, recording).await {
        Ok(info) => info,
        Err(response) => return response,
    };
    let plan = match info.playable() {
        Ok(plan) => plan,
        Err(why) => return not_playable(why),
    };
    let parts: Vec<ListenPart> = plan
        .parts
        .iter()
        .enumerate()
        .map(|(n, part)| ListenPart {
            url: format!("/api/recordings/{recording}/parts/{n}"),
            duration_ms: part.duration_ms,
        })
        .collect();
    let duration_ms = parts.iter().map(|p| p.duration_ms).sum();
    Json(ListenAnswer { parts, duration_ms }).into_response()
}

/// The name of the take file of `part`, for the download name: what it was on the recorder.
fn part_name(part: &PartInfo, extension: &str) -> String {
    part.original_name
        .clone()
        .unwrap_or_else(|| format!("part.{extension}"))
}

/// `GET /api/recordings/:id/parts/:n`: part `n` of the recording, with `Range` and a strong `ETag`
/// (the take's hash, which names its bytes).
///
/// - 400: not a recording id, or `n` is not a number;
/// - 404: no such recording or part, the take is not stored or its file is gone, or the audio was
///   purged.
pub async fn part(
    State(state): State<Arc<AppState>>,
    Path((id, n)): Path<(String, usize)>,
    headers: HeaderMap,
) -> Response {
    let recording = match parse_recording_id(&id) {
        Ok(recording) => recording,
        Err(response) => return response,
    };
    let info = match recording_info(&state, recording).await {
        Ok(info) => info,
        Err(response) => return response,
    };
    if let Err(response) = audio_is_kept(&info) {
        return response;
    }
    let Some(part) = info.parts.get(n) else {
        return fail(StatusCode::NOT_FOUND, "no such part".to_string());
    };
    let Some(stored) = part.stored else {
        return fail(
            StatusCode::NOT_FOUND,
            "the audio of that part is not on the node".to_string(),
        );
    };
    // The path is made from the take's hash alone: nothing of the request but the index reaches it.
    let file = TakeLayout::under_music(&state.music_root).take(&part.take, stored);
    if tokio::fs::metadata(&file).await.is_err() {
        return fail(
            StatusCode::NOT_FOUND,
            "the audio of that part is not on the node".to_string(),
        );
    }
    let extension = stored.extension();
    let etag = format!("\"{}\"", part.take.hex());
    crate::serve_file_download(
        &file,
        audio_transcoder::content_type_for_ext(extension),
        &part_name(part, extension),
        Some(&etag),
        &headers,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::super::test_data::{node, recording, recording_id};
    use crate::test_support::{body_json, send_get, test_state_in};
    use axum::http::{Request, StatusCode};
    use library_ipc_client::{CanonicalHash, ContentHash, ProtocolError};
    use pretty_assertions::assert_eq;
    use recordings_facts::{StoredAs, TakeLayout};
    use recordings_protocol::RecordingsResponse;
    use tower::ServiceExt;

    const BODY: &[u8] = b"fLaC0123456789abcdefghij";

    fn hash(byte: &str) -> String {
        format!("sha256:{}", byte.repeat(32))
    }

    fn take_hash(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(hash(byte))).unwrap()
    }

    fn app(gw: &crate::test_support::FakeGateway, music: &std::path::Path) -> axum::Router {
        crate::app(test_state_in(gw.addr(), music.to_path_buf()))
    }

    /// A node whose library has recording 7 with `extra` and whose music dir holds `BODY` as the
    /// take `ab..` (stored as flac) and `cd..` (stored as wav, the second part).
    fn setup(extra: serde_json::Value) -> (tempfile::TempDir, crate::test_support::FakeGateway) {
        let music = tempfile::tempdir().unwrap();
        let layout = TakeLayout::under_music(music.path());
        std::fs::create_dir_all(layout.takes()).unwrap();
        for (byte, stored) in [("ab", StoredAs::Flac), ("cd", StoredAs::Wav)] {
            std::fs::write(layout.take(&take_hash(byte), stored), BODY).unwrap();
        }
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(7),
            },
            Ok(recording(7, extra)),
        );
        (music, gw)
    }

    fn two_parts() -> serde_json::Value {
        serde_json::json!({
            "parts": [
                {"take": hash("ab"), "original_name": "a.wav", "duration_ms": 1000, "stored": "flac"},
                {"take": hash("cd"), "original_name": "b.wav", "duration_ms": 2500, "stored": "wav"},
            ],
            "duration_ms": 3500,
        })
    }

    fn listen_path() -> String {
        format!("/api/recordings/{}/listen", recording_id(7))
    }

    fn part_path(n: &str) -> String {
        format!("/api/recordings/{}/parts/{n}", recording_id(7))
    }

    async fn get_with(
        app: axum::Router,
        path: &str,
        headers: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut request = Request::get(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        app.oneshot(request.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn listen_names_each_part_in_order_with_its_duration_and_the_sum() {
        let (music, gw) = setup(two_parts());
        let res = send_get(app(&gw, music.path()), &listen_path(), None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        let id = recording_id(7);
        assert_eq!(
            body,
            serde_json::json!({
                "parts": [
                    {"url": format!("/api/recordings/{id}/parts/0"), "duration_ms": 1000},
                    {"url": format!("/api/recordings/{id}/parts/1"), "duration_ms": 2500},
                ],
                "duration_ms": 3500,
            })
        );
    }

    /// A part of unknown length cannot be joined into one clock, so the recording is not heard at
    /// all, here as on the node (`RecordingInfo::playable`, the one rule).
    #[tokio::test]
    async fn a_recording_with_a_part_of_unknown_length_is_not_listenable() {
        let (music, gw) = setup(serde_json::json!({
            "parts": [
                {"take": hash("ab"), "duration_ms": 1000, "stored": "flac"},
                {"take": hash("cd"), "duration_ms": null, "stored": "wav"},
            ],
        }));
        let res = send_get(app(&gw, music.path()), &listen_path(), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            body_json(res).await["error"],
            "the length of a part of that recording is not known"
        );
    }

    #[tokio::test]
    async fn a_part_is_served_whole_with_its_stored_type_and_the_take_hash_as_etag() {
        let (music, gw) = setup(two_parts());
        let first = send_get(app(&gw, music.path()), &part_path("0"), None).await;
        assert_eq!(first.headers()["content-type"], "audio/flac");
        let res = send_get(app(&gw, music.path()), &part_path("1"), None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "audio/wav");
        assert_eq!(
            res.headers()["etag"],
            format!("\"{}\"", "cd".repeat(32)).as_str()
        );
        assert_eq!(res.headers()["accept-ranges"], "bytes");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[..], BODY);
    }

    #[tokio::test]
    async fn a_range_on_a_part_is_a_206_with_content_range() {
        let (music, gw) = setup(two_parts());
        let res = get_with(
            app(&gw, music.path()),
            &part_path("0"),
            &[("range", "bytes=4-9")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            res.headers()["content-range"],
            format!("bytes 4-9/{}", BODY.len()).as_str()
        );
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[..], &BODY[4..10]);
    }

    #[tokio::test]
    async fn an_if_range_that_is_not_the_etag_gets_the_whole_part() {
        let (music, gw) = setup(two_parts());
        let res = get_with(
            app(&gw, music.path()),
            &part_path("0"),
            &[("range", "bytes=4-9"), ("if-range", "\"another\"")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_part_that_is_not_there_is_a_404() {
        let (music, gw) = setup(two_parts());
        for n in ["2", "99"] {
            let res = send_get(app(&gw, music.path()), &part_path(n), None).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{n}");
        }
        // The take's file is gone from the store.
        let layout = TakeLayout::under_music(music.path());
        std::fs::remove_file(layout.take(&take_hash("cd"), StoredAs::Wav)).unwrap();
        let res = send_get(app(&gw, music.path()), &part_path("1"), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn an_unknown_recording_is_a_404() {
        let music = tempfile::tempdir().unwrap();
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(7),
            },
            Err(ProtocolError::RecordingNotFound {
                id: recording_id(7),
            }),
        );
        for path in [listen_path(), part_path("0")] {
            let res = send_get(app(&gw, music.path()), &path, None).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn a_binned_recording_can_be_heard_and_a_purged_one_cannot() {
        let mut extra = two_parts();
        extra["state"] = "binned".into();
        let (music, gw) = setup(extra);
        for path in [listen_path(), part_path("0")] {
            let res = send_get(app(&gw, music.path()), &path, None).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
        }
        let mut extra = two_parts();
        extra["state"] = "purged".into();
        let (music, gw) = setup(extra);
        for path in [listen_path(), part_path("0")] {
            let res = send_get(app(&gw, music.path()), &path, None).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn a_recording_with_a_part_that_is_not_stored_is_not_listenable() {
        let (music, gw) = setup(serde_json::json!({
            "parts": [{"take": hash("ab"), "duration_ms": 1000}],
        }));
        let res = send_get(app(&gw, music.path()), &listen_path(), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let res = send_get(app(&gw, music.path()), &part_path("0"), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let (music, gw) = setup(serde_json::json!({"parts": []}));
        let res = send_get(app(&gw, music.path()), &listen_path(), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn an_id_or_index_that_is_not_one_is_a_400_and_no_path_reaches_the_disk() {
        let (music, gw) = setup(two_parts());
        let id = recording_id(7);
        for path in [
            "/api/recordings/not-an-id/listen".to_string(),
            "/api/recordings/not-an-id/parts/0".to_string(),
            part_path("x"),
            part_path("-1"),
            part_path("..%2F..%2Fetc%2Fpasswd"),
            format!("/api/recordings/{id}/parts/0%2F..%2F1"),
        ] {
            let res = send_get(app(&gw, music.path()), &path, None).await;
            assert!(
                res.status() == StatusCode::BAD_REQUEST || res.status() == StatusCode::NOT_FOUND,
                "{path}: {}",
                res.status()
            );
            assert_ne!(res.status(), StatusCode::OK, "{path}");
        }
        let res = send_get(app(&gw, music.path()), &part_path("x"), None).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }
}

//! `PUT /api/recordings/covers`: the cover image of a recording (ADR-039, slice E4).
//!
//! The body is the image. It is accepted when its first bytes say JPEG or PNG and it is at most
//! [`COVER_MAX_BYTES`], and is written to `<recordings>/covers/<sha256>.<ext>` (the path is
//! `recordings_facts::TakeLayout::cover`), by a temporary file in the same directory and a rename,
//! so a reader never sees half an image and the same bytes land on the same file. The answer is the
//! hash; the client then states it as the recording's `recordings.cover` fact (a `SetMetadata` to
//! the node's recordings source), which is not done here: the console only serves bytes.
//!
//! The directory is made when it is missing. The console and mdma-usb both run as `mdma`, so the
//! files are readable by the service that will render with them without a shared group.

use super::{error_reply, fail, gw, lib, reply_response, respond};
use crate::AppState;
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use gateway_client::{SourceRequest, SourceResponse};
use library_ipc_client::{CanonicalHash, RecordingId};
use recordings_facts::{download_file_name, CoverKind, ExportKey, TakeLayout};
use recordings_protocol::{RecordingsRequest, RecordingsResponse, RenderStatus};
use source_protocol::Capability;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

/// The most bytes a cover may have.
pub const COVER_MAX_BYTES: usize = CoverKind::MAX_BYTES;

/// Why a cover was not stored.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoverError {
    #[error("a cover may be at most 20 MB")]
    TooLarge,
    #[error("a cover must be a JPEG or a PNG image")]
    NotAnImage,
    #[error("cannot store the cover: {0}")]
    Io(String),
}

impl CoverError {
    fn status(&self) -> StatusCode {
        match self {
            CoverError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            CoverError::NotAnImage => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            CoverError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

/// A cover that is held under `covers/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCover {
    pub hash: CanonicalHash,
    pub kind: CoverKind,
    /// Whether this call wrote the file: false when the same image was held already.
    pub created: bool,
}

/// Hold `bytes` in the covers directory of `layout` (made when it is missing), if they are a
/// cover. A refused cover leaves nothing behind, not even the directory.
pub fn store_cover(layout: &TakeLayout, bytes: &[u8]) -> Result<StoredCover, CoverError> {
    if bytes.len() > COVER_MAX_BYTES {
        return Err(CoverError::TooLarge);
    }
    let kind = CoverKind::detect(bytes).ok_or(CoverError::NotAnImage)?;
    let hash = audio_hash::content_hash_reader(bytes)
        .map_err(|e| CoverError::Io(format!("cannot hash the cover: {e}")))?;
    let covers = layout.covers();
    let dest = layout.cover(&hash, kind);
    let covers = covers.as_path();
    let io = |e: std::io::Error| CoverError::Io(format!("{}: {e}", covers.display()));

    // The name is the hash of the content: a file under it holds these bytes already.
    if dest.is_file() {
        return Ok(StoredCover {
            hash,
            kind,
            created: false,
        });
    }
    std::fs::create_dir_all(covers).map_err(io)?;
    // Written whole beside its place and renamed into it, so no reader sees part of an image
    // (a temporary file that is never renamed is removed when it is dropped).
    let mut temporary = tempfile::NamedTempFile::new_in(covers).map_err(io)?;
    temporary.write_all(bytes).map_err(io)?;
    // A temporary file is private to its owner; a cover is for every service to read.
    std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o644))
        .map_err(io)?;
    temporary.persist(&dest).map_err(|e| io(e.error))?;
    Ok(StoredCover {
        hash,
        kind,
        created: true,
    })
}

/// `PUT /api/recordings/covers`: hold the image in the body, answer its hash.
pub async fn put_cover(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let layout = TakeLayout::under_music(&state.music_root);
    let stored = tokio::task::spawn_blocking(move || store_cover(&layout, &body)).await;
    let reply = match stored {
        Ok(Ok(stored)) => {
            let status = if stored.created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (
                status,
                serde_json::json!({
                    "hash": stored.hash.as_str(),
                    "kind": stored.kind.media_type(),
                    "created": stored.created,
                }),
            )
        }
        Ok(Err(e)) => error_reply(e.status(), e.to_string()),
        Err(e) => error_reply(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    respond(Ok(reply))
}

/// The render of `recording` that is running now, if the node's recordings source says one is.
/// `None` when none runs, when it is of another recording, and when the source cannot be asked:
/// a file that is not there is then simply not there.
async fn running_render(state: &Arc<AppState>, recording: RecordingId) -> Option<RenderStatus> {
    let name = super::sources::source_with(state, Capability::Recordings).await?;
    let request = SourceRequest::Recordings(RecordingsRequest::GetRenderStatus);
    let answer = gw(state, move |client| client.source_request(&name, &request))
        .await
        .ok()?
        .ok()?;
    let SourceResponse::Recordings(RecordingsResponse::RenderStatus { status }) = answer else {
        return None;
    };
    matches!(&status, RenderStatus::Running(progress) if progress.recording == recording)
        .then_some(status)
}

/// The name of `file` itself: what a download is called when nothing friendlier is known.
fn own_name(file: &std::path::Path) -> String {
    file.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("recording")
        .to_string()
}

/// What the download of `file` is called: named after the recording's artist and title (or its
/// date), as the library has them; the file's own name when the library cannot say.
async fn download_name(
    state: &Arc<AppState>,
    recording: RecordingId,
    file: &std::path::Path,
) -> String {
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    match lib(state, move |library| library.get_recording(&recording)).await {
        Ok(Ok(info)) => download_file_name(&info.metadata, info.recorded.as_ref(), extension),
        _ => own_name(file),
    }
}

/// The strong `ETag` of the export file `key` names: the key, and the modification time (in
/// nanoseconds) and length of the file that is served. The key names what was asked for, not the
/// bytes: a render of the same key made again (after an ffmpeg upgrade, say) may differ, and a
/// resumed download must never splice two such files together.
fn export_etag(key: &ExportKey, file: &std::fs::Metadata) -> String {
    let nanos = file
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    format!("\"{}-{nanos}-{}\"", key.hex(), file.len())
}

/// `GET /api/recordings/:id/renders/:key`: the file of a finished render (ADR-039 §9.1), by the
/// key its status gave. Served from the file with `Range`, and an `ETag` that says which bytes
/// ([`export_etag`]) for `If-Range`. The friendly name of the download is looked up in the
/// library only for a request without `Range`: a resumed download keeps the name it began with.
///
/// - 400: the id or the key is not one;
/// - 409 `{error, status}`: there is no file yet, and the render of this recording is running;
/// - 404: there is no file, and none is being made (it was superseded by a newer export of the
///   recording, or never made): ask for the render again, which is found if nothing changed.
pub async fn download_render(
    State(state): State<Arc<AppState>>,
    Path((id, key)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Ok(recording) = id.parse::<RecordingId>() else {
        return fail(
            StatusCode::BAD_REQUEST,
            format!("{id:?} is not a recording id"),
        );
    };
    let Some(key) = ExportKey::from_hex(&key) else {
        return fail(
            StatusCode::BAD_REQUEST,
            format!("{key:?} is not a render key (64 lowercase hex digits)"),
        );
    };
    let layout = TakeLayout::under_music(&state.music_root);
    let found = {
        let key = key.clone();
        tokio::task::spawn_blocking(move || layout.find_export(&recording, &key)).await
    };
    let file = match found {
        Ok(Some(file)) => file,
        Ok(None) => {
            return match running_render(&state, recording).await {
                Some(status) => reply_response((
                    StatusCode::CONFLICT,
                    serde_json::json!({
                        "error": "the export is still being made; try again when it has finished",
                        "status": status,
                    }),
                )),
                None => fail(StatusCode::NOT_FOUND, "no such export".to_string()),
            };
        }
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let content_type = audio_transcoder::content_type_for_ext(extension);
    let Ok(metadata) = tokio::fs::metadata(&file).await else {
        // Gone since it was found: superseded just now.
        return fail(StatusCode::NOT_FOUND, "no such export".to_string());
    };
    let etag = export_etag(&key, &metadata);
    let name = if headers.contains_key(axum::http::header::RANGE) {
        own_name(&file)
    } else {
        download_name(&state, recording, &file).await
    };
    crate::serve_file_download(&file, content_type, &name, Some(&etag), &headers).await
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use crate::test_support::{body_json, send_get, test_app_in, test_state_in, FakeGateway};
    use gateway_client::{
        GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse, SourceEntry, SourceName,
        SourceRequest, SourceResponse,
    };
    use pretty_assertions::assert_eq;
    use recordings_protocol::{
        ExportFormat, Normalize, RecordingsRequest, RecordingsResponse, RenderPhase,
        RenderProgress, RenderStatus,
    };
    use source_protocol::{Capability, SourceDescription, DESCRIBE_PROTO};
    use tower::ServiceExt;

    const BODY: &[u8] = b"fLaC0123456789abcdefghij";

    fn recording_id(n: u128) -> RecordingId {
        format!("00000000-0000-4000-8000-{n:012x}").parse().unwrap()
    }

    fn key() -> ExportKey {
        ExportKey::from_hex(&"ab".repeat(32)).unwrap()
    }

    fn route(id: RecordingId, key_hex: &str) -> String {
        format!("/api/recordings/{id}/renders/{key_hex}")
    }

    /// A node whose cache holds `BODY` as the flac export `key()` of `recording_id(7)`.
    fn music_with_export() -> tempfile::TempDir {
        let music = tempfile::tempdir().unwrap();
        let layout = TakeLayout::under_music(music.path());
        std::fs::create_dir_all(layout.cache()).unwrap();
        std::fs::write(layout.export(&recording_id(7), &key(), "flac"), BODY).unwrap();
        music
    }

    fn usb_description() -> SourceDescription {
        SourceDescription {
            name: SourceName::new("usb").unwrap(),
            version: "1".to_string(),
            proto: DESCRIBE_PROTO,
            capabilities: [Capability::Recordings].into(),
            writes: Default::default(),
            config: None,
        }
    }

    fn recording_json(metadata: serde_json::Value) -> library_ipc_client::RecordingInfo {
        serde_json::from_value(serde_json::json!({
            "id": recording_id(7),
            "recorded": {"Date": "2026-03-14"},
            "origin": null,
            "parts": [],
            "duration_ms": null,
            "continuation_missing": false,
            "metadata": metadata,
        }))
        .unwrap()
    }

    fn running(recording: RecordingId) -> RenderStatus {
        RenderStatus::Running(RenderProgress {
            recording,
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            phase: RenderPhase::Mastering,
            frames_done: 10,
            frames_total: 100,
            started_at: "2026-12-03T10:00:00Z".parse().unwrap(),
        })
    }

    /// A gateway with a recordings source that answers `GetRenderStatus` with `status`, and a
    /// library that knows `recording` (when given).
    fn gateway(
        status: RenderStatus,
        recording: Option<library_ipc_client::RecordingInfo>,
    ) -> FakeGateway {
        FakeGateway::start(move |request| match request {
            GatewayRequest::DescribeSources => {
                GatewayResponse::source_entries(vec![SourceEntry::Described(usb_description())])
            }
            GatewayRequest::Source { name, request } => {
                let request: SourceRequest = serde_json::from_value(request.clone()).unwrap();
                assert!(
                    matches!(
                        request,
                        SourceRequest::Recordings(RecordingsRequest::GetRenderStatus)
                    ),
                    "{request:?}"
                );
                GatewayResponse::source(
                    name.clone(),
                    &SourceResponse::Recordings(RecordingsResponse::RenderStatus {
                        status: status.clone(),
                    }),
                )
            }
            GatewayRequest::Library {
                request: LibraryRequest::GetRecording { .. },
            } => match &recording {
                Some(recording) => GatewayResponse::Library {
                    response: LibraryResponse::Recording {
                        recording: recording.clone(),
                    },
                },
                None => GatewayResponse::Library {
                    response: LibraryResponse::Error(
                        library_ipc_client::ProtocolError::RecordingNotFound {
                            id: recording_id(7),
                        },
                    ),
                },
            },
            other => panic!("unexpected {other:?}"),
        })
    }

    fn app_with(gw: &FakeGateway, music: &std::path::Path) -> axum::Router {
        crate::app(test_state_in(gw.addr(), music.to_path_buf()))
    }

    /// GET the export `key()` of `recording` on a node with no gateway.
    async fn get_export(
        music: &std::path::Path,
        recording: RecordingId,
    ) -> axum::response::Response {
        send_get(test_app_in(music), &route(recording, key().hex()), None).await
    }

    async fn get_with(
        app: axum::Router,
        path: &str,
        headers: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut request = axum::http::Request::get(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        app.oneshot(request.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn bytes(res: axum::response::Response) -> Vec<u8> {
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn a_finished_export_is_served_with_its_type_etag_and_a_name_from_the_file() {
        let music = music_with_export();
        // No library to ask: the file's own name stands in for a friendly one.
        let res = get_export(music.path(), recording_id(7)).await;
        assert_eq!(res.status(), StatusCode::OK);
        let headers = res.headers().clone();
        assert_eq!(headers["content-type"], "audio/flac");
        // The key, the modification time in nanoseconds and the length: which bytes, not only
        // which render.
        let etag = headers["etag"].to_str().unwrap();
        let parts: Vec<&str> = etag.trim_matches('"').split('-').collect();
        assert_eq!(parts.len(), 3, "{etag}");
        assert_eq!(parts[0], key().hex());
        assert!(parts[1].parse::<u128>().unwrap() > 0, "{etag}");
        assert_eq!(parts[2], BODY.len().to_string());
        assert_eq!(headers["content-length"], BODY.len().to_string().as_str());
        let name = TakeLayout::export_file_name(&recording_id(7), &key(), "flac");
        assert!(
            headers["content-disposition"]
                .to_str()
                .unwrap()
                .contains(&format!("filename=\"{name}\"")),
            "{headers:?}"
        );
        assert_eq!(bytes(res).await, BODY);
    }

    #[tokio::test]
    async fn the_extension_of_the_file_decides_the_content_type() {
        let music = tempfile::tempdir().unwrap();
        let layout = TakeLayout::under_music(music.path());
        std::fs::create_dir_all(layout.cache()).unwrap();
        for (ext, content_type) in [
            ("mp3", "audio/mpeg"),
            ("wav", "audio/wav"),
            ("aiff", "audio/aiff"),
        ] {
            std::fs::write(layout.export(&recording_id(7), &key(), ext), BODY).unwrap();
            let res = get_export(music.path(), recording_id(7)).await;
            assert_eq!(res.headers()["content-type"], content_type, "{ext}");
            std::fs::remove_file(layout.export(&recording_id(7), &key(), ext)).unwrap();
        }
    }

    #[tokio::test]
    async fn the_download_is_never_gzipped() {
        let music = music_with_export();
        let res = send_get(
            test_app_in(music.path()),
            &route(recording_id(7), key().hex()),
            Some("gzip"),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers().get("content-encoding").is_none());
        assert_eq!(bytes(res).await, BODY);
    }

    #[tokio::test]
    async fn a_range_with_the_matching_if_range_is_a_206_and_a_stale_one_the_whole_file() {
        let music = music_with_export();
        let path = route(recording_id(7), key().hex());
        let whole = get_export(music.path(), recording_id(7)).await;
        let etag = whole.headers()["etag"].to_str().unwrap().to_string();

        let res = get_with(
            test_app_in(music.path()),
            &path,
            &[("range", "bytes=4-9"), ("if-range", &etag)],
        )
        .await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            res.headers()["content-range"],
            format!("bytes 4-9/{}", BODY.len()).as_str()
        );
        assert_eq!(res.headers()["etag"], etag.as_str());
        assert_eq!(bytes(res).await, &BODY[4..10]);

        let res = get_with(
            test_app_in(music.path()),
            &path,
            &[("range", "bytes=4-9"), ("if-range", "\"another\"")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(bytes(res).await, BODY);
    }

    #[tokio::test]
    async fn a_render_made_again_under_the_same_key_is_another_etag_and_a_resume_gets_it_whole() {
        let music = music_with_export();
        let path = route(recording_id(7), key().hex());
        let first = get_export(music.path(), recording_id(7)).await;
        let old_etag = first.headers()["etag"].to_str().unwrap().to_string();

        // The same key, rendered again with another ffmpeg: other bytes, a later time.
        let layout = TakeLayout::under_music(music.path());
        let file = layout.export(&recording_id(7), &key(), "flac");
        let again = b"fLaC a different render of the same key, which is longer";
        std::fs::write(&file, again).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000_000))
            .unwrap();

        let res = get_with(
            test_app_in(music.path()),
            &path,
            &[("range", "bytes=4-9"), ("if-range", &old_etag)],
        )
        .await;
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "the old bytes are not resumed"
        );
        assert_ne!(res.headers()["etag"], old_etag.as_str());
        assert_eq!(bytes(res).await, again);
    }

    #[tokio::test]
    async fn a_range_request_does_not_ask_the_library_for_a_name() {
        let music = music_with_export();
        let gw = gateway(
            RenderStatus::Idle,
            Some(recording_json(serde_json::json!({"title": "Friday night"}))),
        );
        let app = app_with(&gw, music.path());
        let asked_library = |gw: &FakeGateway| {
            gw.requests()
                .iter()
                .any(|request| matches!(request, GatewayRequest::Library { .. }))
        };
        let path = route(recording_id(7), key().hex());
        let res = get_with(app, &path, &[("range", "bytes=0-3")]).await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert!(!asked_library(&gw), "{:?}", gw.requests());
        // The file's own name stands in; a plain request asks.
        let name = TakeLayout::export_file_name(&recording_id(7), &key(), "flac");
        assert!(res.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .contains(&name));
        let app = app_with(&gw, music.path());
        let res = send_get(app, &path, None).await;
        assert!(res.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .contains("Friday night.flac"));
        assert!(asked_library(&gw));
    }

    #[tokio::test]
    async fn an_id_or_key_that_is_not_one_is_a_400() {
        let music = music_with_export();
        let good_id = recording_id(7).to_string();
        for path in [
            format!("/api/recordings/{good_id}/renders/not-a-key"),
            format!("/api/recordings/{good_id}/renders/{}", "AB".repeat(32)),
            format!("/api/recordings/{good_id}/renders/{}", "ab".repeat(31)),
            format!("/api/recordings/not-an-id/renders/{}", key().hex()),
        ] {
            let res = send_get(test_app_in(music.path()), &path, None).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{path}");
            assert!(body_json(res).await["error"].is_string(), "{path}");
        }
    }

    #[tokio::test]
    async fn no_file_and_no_render_is_a_404() {
        let music = tempfile::tempdir().unwrap();
        for status in [RenderStatus::Idle, running(recording_id(8))] {
            // A render of another recording is no reason to wait for this one.
            let gw = gateway(status, None);
            let res = send_get_on(&gw, music.path(), &route(recording_id(7), key().hex())).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
            assert!(body_json(res).await["error"].is_string());
        }
        // Another recording's file is not this one's.
        let music = music_with_export();
        let res = get_export(music.path(), recording_id(9)).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    async fn send_get_on(
        gw: &FakeGateway,
        music: &std::path::Path,
        path: &str,
    ) -> axum::response::Response {
        send_get(app_with(gw, music), path, None).await
    }

    #[tokio::test]
    async fn while_a_render_of_that_recording_runs_the_answer_is_409_with_its_status() {
        let music = tempfile::tempdir().unwrap();
        let gw = gateway(running(recording_id(7)), None);
        let res = send_get_on(&gw, music.path(), &route(recording_id(7), key().hex())).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert!(body["error"].is_string());
        assert_eq!(body["status"]["state"], "running");
        assert_eq!(body["status"]["phase"], "mastering");
        assert_eq!(body["status"]["frames_done"], 10);
        assert_eq!(body["status"]["frames_total"], 100);
    }

    #[tokio::test]
    async fn a_file_that_is_there_is_served_without_asking_the_render_job() {
        let music = music_with_export();
        let gw = gateway(running(recording_id(7)), None);
        let res = send_get_on(&gw, music.path(), &route(recording_id(7), key().hex())).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(gw.source_requests().is_empty());
    }

    #[tokio::test]
    async fn the_download_is_named_after_the_artist_and_title_non_ascii_included() {
        let music = music_with_export();
        let gw = gateway(
            RenderStatus::Idle,
            Some(recording_json(serde_json::json!({
                "title": "Jóga – live",
                "artist": "Björk",
            }))),
        );
        let res = send_get_on(&gw, music.path(), &route(recording_id(7), key().hex())).await;
        assert_eq!(res.status(), StatusCode::OK);
        let disposition = res.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(
            disposition,
            "attachment; filename=\"Bj_rk - J_ga _ live.flac\"; filename*=UTF-8''Bj%C3%B6rk%20-%20J%C3%B3ga%20%E2%80%93%20live.flac"
        );
    }

    #[tokio::test]
    async fn an_untitled_recording_is_named_after_its_date() {
        let music = music_with_export();
        let gw = gateway(
            RenderStatus::Idle,
            Some(recording_json(serde_json::json!({}))),
        );
        let res = send_get_on(&gw, music.path(), &route(recording_id(7), key().hex())).await;
        assert!(
            res.headers()["content-disposition"]
                .to_str()
                .unwrap()
                .starts_with("attachment; filename=\"recording-2026-03-14.flac\""),
            "{:?}",
            res.headers()
        );
    }

    #[tokio::test]
    async fn a_library_that_does_not_know_the_recording_leaves_the_file_name() {
        let music = music_with_export();
        let gw = gateway(RenderStatus::Idle, None);
        let res = send_get_on(&gw, music.path(), &route(recording_id(7), key().hex())).await;
        assert_eq!(res.status(), StatusCode::OK);
        let name = TakeLayout::export_file_name(&recording_id(7), &key(), "flac");
        assert!(res.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .contains(&name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{body_json, send_put_bytes, test_app_in};
    use pretty_assertions::assert_eq;
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

    fn jpeg(extra: usize) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
        bytes.extend(std::iter::repeat_n(7, extra));
        bytes
    }

    fn png() -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(b"rest of the image");
        bytes
    }

    fn sha256_hash(bytes: &[u8]) -> CanonicalHash {
        audio_hash::content_hash_reader(bytes).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_jpeg_is_held_under_its_hash_and_a_png_under_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());

        let image = jpeg(100);
        let stored = store_cover(&layout, &image).unwrap();
        assert_eq!(stored.hash, sha256_hash(&image));
        assert_eq!(stored.kind, CoverKind::Jpeg);
        assert!(stored.created);
        let path = layout.cover(&stored.hash, CoverKind::Jpeg);
        assert_eq!(std::fs::read(&path).unwrap(), image);

        let image = png();
        let stored = store_cover(&layout, &image).unwrap();
        assert_eq!(stored.kind, CoverKind::Png);
        assert_eq!(
            std::fs::read(layout.cover(&sha256_hash(&image), CoverKind::Png)).unwrap(),
            image
        );
        // Nothing but the two covers: no temporary file is left.
        assert_eq!(names(&layout.covers()).len(), 2);
    }

    #[test]
    fn what_is_not_a_jpeg_or_png_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        for bytes in [
            b"GIF89a...".to_vec(),
            b"<svg></svg>".to_vec(),
            b"RIFF....WEBPVP8 ".to_vec(),
            vec![],
            vec![0xFF, 0xD8],
        ] {
            assert_eq!(
                store_cover(&layout, &bytes),
                Err(CoverError::NotAnImage),
                "{bytes:?}"
            );
        }
        assert_eq!(names(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_cover_over_the_cap_is_refused_and_one_at_the_cap_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        let at_cap = jpeg(COVER_MAX_BYTES - 4);
        assert_eq!(at_cap.len(), COVER_MAX_BYTES);
        assert!(store_cover(&layout, &at_cap).is_ok());
        let over = jpeg(COVER_MAX_BYTES - 3);
        assert_eq!(store_cover(&layout, &over), Err(CoverError::TooLarge));
        assert_eq!(names(&layout.covers()).len(), 1);
    }

    #[test]
    fn the_same_bytes_give_the_same_hash_and_the_file_is_not_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        let image = jpeg(64);
        let first = store_cover(&layout, &image).unwrap();
        assert!(first.created);
        let path = layout.cover(&first.hash, CoverKind::Jpeg);

        // An old modification time: a rewrite would change it.
        let long_ago = UNIX_EPOCH + Duration::from_secs(1_000_000);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();

        let second = store_cover(&layout, &image).unwrap();
        assert_eq!(second.hash, first.hash);
        assert!(!second.created);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            long_ago
        );
        assert_eq!(names(&layout.covers()).len(), 1);
    }

    #[test]
    fn a_stored_cover_is_readable_by_others() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        let stored = store_cover(&layout, &png()).unwrap();
        let path = layout.cover(&stored.hash, CoverKind::Png);
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
    }

    #[test]
    fn a_missing_directory_is_made_and_a_refused_cover_does_not_make_it() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path().join("recordings"));
        assert_eq!(store_cover(&layout, b"GIF89a"), Err(CoverError::NotAnImage));
        assert!(!layout.covers().exists());
        assert!(store_cover(&layout, &png()).unwrap().created);
        assert_eq!(names(&layout.covers()).len(), 1);
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_an_error_naming_it_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the store's directory should go.
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let layout = TakeLayout::new(blocked);
        let Err(CoverError::Io(message)) = store_cover(&layout, &png()) else {
            panic!("expected an Io error");
        };
        assert!(message.contains("blocked"), "{message}");
    }

    #[tokio::test]
    async fn the_route_makes_the_directory_stores_the_image_and_answers_its_hash() {
        let music = tempfile::tempdir().unwrap();
        let image = png();
        let res = send_put_bytes(
            test_app_in(music.path()),
            "/api/recordings/covers",
            image.clone(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CREATED);
        let hash = sha256_hash(&image);
        assert_eq!(
            body_json(res).await,
            serde_json::json!({
                "hash": hash.as_str(),
                "kind": "image/png",
                "created": true,
            })
        );
        let layout = TakeLayout::under_music(music.path());
        assert_eq!(
            std::fs::read(layout.cover(&hash, CoverKind::Png)).unwrap(),
            image
        );
        // The library's own cover-art is not touched.
        assert!(!music.path().join("cover-art").exists());

        // Again: the same hash, and 200 as nothing was written.
        let res = send_put_bytes(test_app_in(music.path()), "/api/recordings/covers", image).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["created"], serde_json::json!(false));
    }

    #[tokio::test]
    async fn the_route_refuses_a_non_image_with_415_and_an_oversize_body_with_413() {
        let music = tempfile::tempdir().unwrap();
        let res = send_put_bytes(
            test_app_in(music.path()),
            "/api/recordings/covers",
            b"GIF89a".to_vec(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(
            body_json(res).await,
            serde_json::json!({"error": "a cover must be a JPEG or a PNG image"})
        );

        let res = send_put_bytes(
            test_app_in(music.path()),
            "/api/recordings/covers",
            jpeg(COVER_MAX_BYTES),
        )
        .await;
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let layout = TakeLayout::under_music(music.path());
        assert!(
            !layout.covers().exists() || names(&layout.covers()).is_empty(),
            "nothing was written for either"
        );
    }

    #[tokio::test]
    async fn only_put_is_allowed() {
        let music = tempfile::tempdir().unwrap();
        let res = crate::test_support::send_get(
            test_app_in(music.path()),
            "/api/recordings/covers",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
}

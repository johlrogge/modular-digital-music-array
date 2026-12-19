//! Starting an export of a recording and following it (ADR-039 §9): the same render job that
//! `mdma recordings export` starts on the node, asked through the console.
//!
//! - `POST /api/recordings/:id/export` `{preset, normalize?}`: starts the render the preset names
//!   (one of `GET /api/recordings/presets`) at `normalize` (`none`, `peak`, `peak:<dBFS>`, as the
//!   CLI's `--normalize` reads it; absent: the preset's own level, as the CLI's defaults make it)
//!   and answers 202 with the [`ExportStatus`] of the job;
//! - `GET /api/recordings/:id/export`: how the node's render job goes, if it is of this recording.
//!   The node has one job slot and keeps the status of the last render until the next starts, so
//!   there is no key to ask by until a render has finished: the status is the key. Once it has
//!   finished it names `download_url`, the file's route ([`super::download_render`]).
//!
//! The console keeps nothing between requests, so `eta_seconds` is always `null`: a time left
//! needs a watcher that has seen the frame count at two moments (the CLI keeps a `PhaseEta`), and
//! a page that polls can compute it from the percents it has seen.
//!
//! Refusals are `{error, reason, ...}` by `refusal_reply`:
//! - 409 `reason: "job_running"`: an import, a render or a purge holds the node's one job slot;
//! - 404: no such recording (a purged or binned one is not found either), or, for the status, no
//!   render of this recording (`reason: "no_render"`);
//! - 422: an unknown preset (`reason: "unknown_preset"`), a level that is not one
//!   (`reason: "invalid_normalize"`), or a recording that cannot be rendered
//!   in that format (no parts, a part not stored as FLAC, a cover the format cannot carry, too
//!   large); 502: the node's machine failed, or a cover the recording names is not held; 503: the
//!   library, the node's recordings source, or its gateway, cannot be reached (the statuses are
//!   `api::refusal_status` of the kind `source_protocol` gives the error).

use super::{ask_recordings, parse_recording_id, render_answer};
use crate::api::{lib, refusal_reply, refusal_status, reply_response};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use library_ipc_client::RecordingId;
use recordings_protocol::{RecordingsRequest, RenderError, RenderStatus, RENDER_TIMEOUT};
use recordings_view::{parse_normalize, preset, presets, RenderView};
use serde::{Deserialize, Serialize};
use source_protocol::{RecordingsResponse, SourceResponse};
use std::sync::Arc;

/// The body of `POST /api/recordings/:id/export`: the key of one of the presets.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportBody {
    preset: String,
    /// The level, as `mdma recordings export --normalize` writes it (`none`, `peak`,
    /// `peak:-0.5`); absent: the preset's own.
    #[serde(default)]
    normalize: Option<String>,
}

/// The render as the console shows it, and where to follow it and fetch its file.
#[derive(Debug, Serialize)]
struct ExportStatus {
    #[serde(flatten)]
    render: RenderView,
    /// Which preset the render is of: the node's job slot is shared, so a page checks that this is
    /// the export it asked for. `null` for a render only the CLI asks for, and for a status that
    /// does not say what it was asked for.
    preset: Option<&'static str>,
    /// The level the render is of, as the export body writes it (`none`, `peak:-1`): with the
    /// preset, what a page compares to what it asked for. `null` when the status does not say.
    normalize: Option<String>,
    /// `GET` this to see how the render goes.
    status_url: String,
    /// The file's route, once the render has finished.
    download_url: Option<String>,
}

fn status_url(id: RecordingId) -> String {
    format!("/api/recordings/{id}/export")
}

/// The status of a refused render: the shared contract's (`api::refusal_status` of the kind
/// `source_protocol` classifies the error as). A job that holds the slot is 409, a recording the
/// library does not list 404, one that cannot be rendered as asked 422, the library 503 (try
/// again), a cover the node should hold but does not and the node's machine 502.
fn render_status(error: &RenderError) -> StatusCode {
    SourceResponse::Recordings(RecordingsResponse::RenderRefused {
        error: error.clone(),
    })
    .refusal()
    .map_or(StatusCode::BAD_GATEWAY, |refusal| {
        refusal_status(refusal.kind)
    })
}

/// Whether the refusal is another job holding the node's one slot.
fn holds_slot(error: &RenderError) -> bool {
    matches!(
        error,
        RenderError::AlreadyRunning | RenderError::ImportRunning | RenderError::BinBusy
    )
}

/// The reply for a refused render. Whichever job holds the slot, the reason is `job_running`, as
/// for the bin's refusals, so one table of reasons serves both; the sentence says which job.
fn refused(error: &RenderError) -> Response {
    let (status, mut body) = refusal_reply(render_status(error), error);
    if holds_slot(error) {
        body["reason"] = serde_json::Value::String("job_running".to_string());
    }
    reply_response((status, body))
}

/// The status as [`ExportStatus`]: a finished render is named after the recording as the library
/// has it now (the file's own extension; no name when the library cannot say).
async fn export_status(
    state: &Arc<AppState>,
    id: RecordingId,
    status: &RenderStatus,
) -> ExportStatus {
    let recording = match status {
        RenderStatus::Finished(_) => lib(state, move |library| library.get_recording(&id))
            .await
            .ok()
            .and_then(Result::ok),
        _ => None,
    };
    let asked = status.asked();
    ExportStatus {
        render: RenderView::new(status, recording.as_ref(), None),
        preset: asked.and_then(|ask| recordings_view::preset_for(&ask.format)),
        normalize: asked.map(|ask| recordings_view::normalize_wire(&ask.normalize)),
        status_url: status_url(id),
        download_url: match status {
            RenderStatus::Finished(done) => {
                Some(format!("/api/recordings/{id}/renders/{}", done.key.hex()))
            }
            _ => None,
        },
    }
}

/// `POST /api/recordings/:id/export`: start the render the preset names; 202 with its status.
pub async fn start(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<ExportBody>,
) -> Response {
    let id = match parse_recording_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let Some(wanted) = preset(&body.preset) else {
        let keys: Vec<&str> = presets().iter().map(|preset| preset.key).collect();
        return reply_response((
            StatusCode::UNPROCESSABLE_ENTITY,
            serde_json::json!({
                "error": format!(
                    "{:?} is not an export preset; choose one of {}",
                    body.preset,
                    keys.join(", ")
                ),
                "reason": "unknown_preset",
                "preset": body.preset,
            }),
        ));
    };
    let normalize = match body.normalize.as_deref() {
        None => wanted.normalize,
        Some(text) => match parse_normalize(text) {
            Ok(normalize) => normalize,
            Err(reason) => {
                return reply_response((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    serde_json::json!({
                        "error": format!("{text:?} is not an export level: {reason}"),
                        "reason": "invalid_normalize",
                        "normalize": text,
                    }),
                ));
            }
        },
    };
    let request = RecordingsRequest::StartRender {
        recording: id,
        format: wanted.format,
        normalize,
    };
    match ask_recordings(&state, Some(RENDER_TIMEOUT), request, render_answer).await {
        Ok(Ok(status)) => (
            StatusCode::ACCEPTED,
            Json(export_status(&state, id, &status).await),
        )
            .into_response(),
        Ok(Err(error)) => refused(&error),
        Err(response) => response,
    }
}

/// `GET /api/recordings/:id/export`: how the node's render job goes, when it is of this
/// recording; 404 (`no_render`) when there is none, or it is of another recording.
pub async fn status(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let id = match parse_recording_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match ask_recordings(
        &state,
        None,
        RecordingsRequest::GetRenderStatus,
        render_answer,
    )
    .await
    {
        Ok(Ok(status)) => {
            // A render that failed before it made progress does not say whose it was: ours, then.
            let ours = !matches!(status, RenderStatus::Idle)
                && status.asked().is_none_or(|ask| ask.recording == id);
            if !ours {
                return reply_response((
                    StatusCode::NOT_FOUND,
                    serde_json::json!({
                        "error": "the node has no render of this recording to show",
                        "reason": "no_render",
                    }),
                ));
            }
            Json(export_status(&state, id, &status).await).into_response()
        }
        Ok(Err(error)) => refused(&error),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_data::{node, recording, recording_id, usb};
    use crate::test_support::{
        body_json, send_get, send_json, test_app, test_app_with, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::SourceRequest;
    use library_ipc_client::ProtocolError;
    use pretty_assertions::assert_eq;
    use recordings_protocol::{
        ExportFormat, ExportKey, Gain, Normalize, RecordingsRequest, RecordingsResponse,
        RenderDone, RenderError, RenderPhase, RenderProgress, RenderStatus,
    };
    use serde_json::json;
    use storage_primitives::ByteSize;

    fn path() -> String {
        format!("/api/recordings/{}/export", recording_id(1))
    }

    fn progress(phase: RenderPhase, done: u64, total: u64) -> RenderProgress {
        RenderProgress {
            recording: recording_id(1),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            phase,
            frames_done: done,
            frames_total: total,
            started_at: "2026-12-03T10:00:00Z".parse().unwrap(),
        }
    }

    fn key() -> ExportKey {
        ExportKey::from_hex(&"07".repeat(32)).unwrap()
    }

    fn done() -> RenderDone {
        RenderDone {
            recording: recording_id(1),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            key: key(),
            file_name: "file.flac".to_string(),
            bytes: ByteSize::new(1_400_000_000),
            gain: Gain::UNITY,
            sample_peak: Some(0.9),
            clamped: 0,
            cached: false,
        }
    }

    fn status_answer(status: RenderStatus) -> RecordingsResponse {
        RecordingsResponse::RenderStatus { status }
    }

    fn refusal(error: RenderError) -> RecordingsResponse {
        RecordingsResponse::RenderRefused { error }
    }

    fn library() -> Result<library_ipc_client::RecordingInfo, ProtocolError> {
        Ok(recording(
            1,
            json!({"metadata": {"title": "Friday night", "artist": "DJ Roger"}}),
        ))
    }

    async fn start(gw: &FakeGateway, body: serde_json::Value) -> axum::response::Response {
        send_json(test_app_with(gw.addr()), "POST", &path(), Some(&body)).await
    }

    async fn status(gw: &FakeGateway) -> axum::response::Response {
        send_get(test_app_with(gw.addr()), &path(), None).await
    }

    fn asked(gw: &FakeGateway) -> Vec<RecordingsRequest> {
        gw.source_requests()
            .into_iter()
            .map(|(name, request)| {
                assert_eq!(name, usb());
                match request {
                    SourceRequest::Recordings(request) => request,
                    other => panic!("{other:?}"),
                }
            })
            .collect()
    }

    #[test]
    fn starting_a_render_waits_the_render_timeout_not_the_transport_default() {
        assert!(recordings_protocol::RENDER_TIMEOUT > std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn the_preset_starts_the_render_the_cli_starts_and_the_answer_is_202_with_its_status() {
        let gw = node(
            status_answer(RenderStatus::Running(progress(
                RenderPhase::Mastering,
                41,
                100,
            ))),
            library(),
        );
        let res = start(&gw, json!({"preset": "share"})).await;
        assert_eq!(res.status(), StatusCode::ACCEPTED);
        assert_eq!(
            body_json(res).await,
            json!({
                "state": "running",
                "phase": "mastering",
                "percent": 41,
                "eta_seconds": null,
                "text": "mastering 41%",
                "finished": null,
                "failed": null,
                "download_name": null,
                "preset": "share",
                "normalize": "peak:-1",
                "status_url": format!("/api/recordings/{}/export", recording_id(1)),
                "download_url": null,
            })
        );
        let share = recordings_view::preset("share").unwrap();
        assert_eq!(
            asked(&gw),
            vec![RecordingsRequest::StartRender {
                recording: recording_id(1),
                format: share.format,
                normalize: share.normalize,
            }]
        );
        // The share export is the CLI's default: a FLAC, raise peak to -1 dBFS.
        assert_eq!(share.format, ExportFormat::RECORDING_DEFAULT);
        assert_eq!(share.normalize, Normalize::default());
    }

    #[tokio::test]
    async fn every_preset_starts_its_own_format_and_normalization() {
        for wanted in recordings_view::presets() {
            let gw = node(status_answer(RenderStatus::Idle), library());
            let res = start(&gw, json!({"preset": wanted.key})).await;
            assert_eq!(res.status(), StatusCode::ACCEPTED, "{}", wanted.key);
            assert_eq!(
                asked(&gw),
                vec![RecordingsRequest::StartRender {
                    recording: recording_id(1),
                    format: wanted.format,
                    normalize: wanted.normalize,
                }],
                "{}",
                wanted.key
            );
        }
    }

    #[tokio::test]
    async fn a_render_that_was_found_not_made_is_finished_at_once_with_its_download() {
        let gw = node(status_answer(RenderStatus::Finished(done())), library());
        let res = start(&gw, json!({"preset": "share"})).await;
        assert_eq!(res.status(), StatusCode::ACCEPTED);
        let body = body_json(res).await;
        assert_eq!(body["state"], "finished");
        assert_eq!(
            body["download_url"],
            format!(
                "/api/recordings/{}/renders/{}",
                recording_id(1),
                "07".repeat(32)
            )
        );
    }

    #[tokio::test]
    async fn an_unknown_preset_is_422_and_nothing_is_started() {
        let gw = node(status_answer(RenderStatus::Idle), library());
        let res = start(&gw, json!({"preset": "loud"})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "unknown_preset");
        assert_eq!(body["preset"], "loud");
        assert!(body["error"].as_str().unwrap().contains("share, cdj, mp3"));
        assert_eq!(asked(&gw), vec![]);
    }

    #[tokio::test]
    async fn a_job_that_holds_the_slot_is_409_with_the_reason_job_running() {
        for error in [
            RenderError::AlreadyRunning,
            RenderError::ImportRunning,
            RenderError::BinBusy,
        ] {
            let gw = node(refusal(error.clone()), library());
            let res = start(&gw, json!({"preset": "share"})).await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{error:?}");
            assert_eq!(
                body_json(res).await,
                json!({"error": error.to_string(), "reason": "job_running"}),
                "{error:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_recording_the_node_does_not_list_is_404_with_its_reason() {
        let gw = node(
            refusal(RenderError::RecordingNotFound {
                id: recording_id(1),
            }),
            library(),
        );
        let res = start(&gw, json!({"preset": "share"})).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            body_json(res).await,
            json!({
                "error": format!("no recording has the id {}", recording_id(1)),
                "reason": "recording_not_found",
                "id": recording_id(1).to_string(),
            })
        );
    }

    #[tokio::test]
    async fn the_other_refusals_have_their_own_statuses() {
        let table = [
            (RenderError::NoParts, StatusCode::UNPROCESSABLE_ENTITY),
            (
                RenderError::PartNotReady {
                    take: library_ipc_client::CanonicalHash::from_sha256([1; 32]),
                    reason: "it is held as a WAV".into(),
                },
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                RenderError::CoverUnsupported {
                    format: "wav".into(),
                },
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                RenderError::Library {
                    message: "down".into(),
                },
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                RenderError::Environment {
                    message: "no ffmpeg".into(),
                },
                StatusCode::BAD_GATEWAY,
            ),
            (
                RenderError::TooLarge {
                    format: "wav".into(),
                    size: storage_primitives::ByteSize::new(5_000_000_000),
                },
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                RenderError::Unrenderable {
                    message: "the parts differ in format".into(),
                },
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                RenderError::CoverNotFound {
                    hash: cover_store::CoverHash::from(
                        audio_hash::content_hash_reader(&b"cover"[..]).unwrap(),
                    ),
                },
                StatusCode::BAD_GATEWAY,
            ),
        ];
        for (error, expected) in table {
            let gw = node(refusal(error.clone()), library());
            let res = start(&gw, json!({"preset": "mp3"})).await;
            assert_eq!(res.status(), expected, "{error:?}");
            assert!(body_json(res).await["reason"].is_string(), "{error:?}");
        }
    }

    #[tokio::test]
    async fn the_tag_of_part_not_ready_is_the_reason_not_its_own_reason_field() {
        let error = RenderError::PartNotReady {
            take: library_ipc_client::CanonicalHash::from_sha256([1; 32]),
            reason: "it is held as a WAV".into(),
        };
        let gw = node(refusal(error.clone()), library());
        let res = start(&gw, json!({"preset": "share"})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = body_json(res).await;
        // The variant's field of that name is overwritten; its text is in the sentence.
        assert_eq!(body["reason"], "part_not_ready");
        assert_eq!(body["error"], error.to_string());
        assert!(body["error"]
            .as_str()
            .unwrap()
            .contains("it is held as a WAV"));
    }

    #[tokio::test]
    async fn the_status_says_which_preset_and_level_it_is_of_and_no_preset_for_a_custom_format() {
        let mp3 = recordings_view::preset("mp3").unwrap();
        let cdj = recordings_view::preset("cdj").unwrap();
        for (format, normalize, wanted) in [
            (mp3.format, mp3.normalize, json!("mp3")),
            (cdj.format, cdj.normalize, json!("cdj")),
            // The same recording in a format no preset asks for.
            (
                ExportFormat::Wav(audio_transcoder::PcmQuality::MASTER),
                Normalize::default(),
                json!(null),
            ),
            // A preset at a level of its own is still that preset.
            (mp3.format, Normalize::None, json!("mp3")),
            (mp3.format, Normalize::peak(-0.5).unwrap(), json!("mp3")),
        ] {
            let mut running = progress(RenderPhase::Mastering, 1, 100);
            running.format = format;
            running.normalize = normalize;
            let gw = node(status_answer(RenderStatus::Running(running)), library());
            let body = body_json(status(&gw).await).await;
            assert_eq!(body["preset"], wanted, "{format:?} {normalize:?}");
            let level = json!(recordings_view::normalize_wire(&normalize));
            assert_eq!(body["normalize"], level, "{format:?} {normalize:?}");

            let mut finished = done();
            finished.format = format;
            finished.normalize = normalize;
            let gw = node(status_answer(RenderStatus::Finished(finished)), library());
            let body = body_json(status(&gw).await).await;
            assert_eq!(body["preset"], wanted, "{format:?} {normalize:?}");
            assert_eq!(body["normalize"], level, "{format:?} {normalize:?}");
        }
    }

    #[tokio::test]
    async fn a_level_next_to_the_preset_is_the_level_the_render_is_asked_for() {
        let share = recordings_view::preset("share").unwrap();
        for (text, expected) in [
            ("none", Normalize::None),
            ("peak", Normalize::default()),
            ("peak:-0.5", Normalize::peak(-0.5).unwrap()),
        ] {
            let gw = node(status_answer(RenderStatus::Idle), library());
            let res = start(&gw, json!({"preset": "share", "normalize": text})).await;
            assert_eq!(res.status(), StatusCode::ACCEPTED, "{text}");
            assert_eq!(
                asked(&gw),
                vec![RecordingsRequest::StartRender {
                    recording: recording_id(1),
                    format: share.format,
                    normalize: expected,
                }],
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn a_level_that_is_not_one_is_422_and_nothing_is_started() {
        for text in ["loud", "peak:0", "peak:-97", ""] {
            let gw = node(status_answer(RenderStatus::Idle), library());
            let res = start(&gw, json!({"preset": "share", "normalize": text})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{text}");
            let body = body_json(res).await;
            assert_eq!(body["reason"], "invalid_normalize", "{text}");
            assert_eq!(body["normalize"], text, "{text}");
            assert!(body["error"].is_string(), "{text}");
            assert_eq!(asked(&gw), vec![], "{text}");
        }
    }

    #[tokio::test]
    async fn an_id_that_is_not_one_is_a_400_and_a_body_that_is_not_a_preset_is_422() {
        let gw = node(status_answer(RenderStatus::Idle), library());
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/recordings/not-an-id/export",
            Some(&json!({"preset": "share"})),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let res = start(&gw, json!({"format": "flac"})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(asked(&gw), vec![]);
    }

    #[tokio::test]
    async fn a_gateway_that_cannot_be_reached_is_503() {
        let res = send_json(
            test_app(),
            "POST",
            &path(),
            Some(&json!({"preset": "share"})),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_json(res).await["error"].is_string());
        let res = send_get(test_app(), &path(), None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn an_answer_that_is_not_a_render_status_is_502() {
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(1),
            },
            library(),
        );
        let res = start(&gw, json!({"preset": "share"})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let res = status(&gw).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn the_status_maps_each_phase_of_a_running_render() {
        let table = [
            (
                RenderPhase::Preparing,
                0,
                0,
                json!({"phase": "preparing", "percent": null, "text": "preparing"}),
            ),
            (
                RenderPhase::Measuring,
                5,
                100,
                json!({"phase": "measuring", "percent": 5, "text": "measuring 5%"}),
            ),
            (
                RenderPhase::Mastering,
                100,
                100,
                json!({"phase": "mastering", "percent": 100, "text": "mastering 100%"}),
            ),
            (
                RenderPhase::Transcoding,
                0,
                100,
                json!({"phase": "transcoding", "percent": null, "text": "transcoding"}),
            ),
        ];
        for (phase, frames_done, frames_total, wanted) in table {
            let gw = node(
                status_answer(RenderStatus::Running(progress(
                    phase,
                    frames_done,
                    frames_total,
                ))),
                library(),
            );
            let res = status(&gw).await;
            assert_eq!(res.status(), StatusCode::OK, "{phase:?}");
            let body = body_json(res).await;
            assert_eq!(body["state"], "running");
            for field in ["phase", "percent", "text"] {
                assert_eq!(body[field], wanted[field], "{phase:?} {field}");
            }
            assert_eq!(body["eta_seconds"], json!(null));
            assert_eq!(body["download_url"], json!(null));
            assert_eq!(asked(&gw), vec![RecordingsRequest::GetRenderStatus]);
        }
    }

    #[tokio::test]
    async fn a_finished_render_names_its_download_and_its_file() {
        let gw = node(status_answer(RenderStatus::Finished(done())), library());
        let res = status(&gw).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["state"], "finished");
        assert_eq!(body["download_name"], "DJ Roger - Friday night.flac");
        assert!(body["finished"].as_str().unwrap().contains("1.4 GB"));
        assert_eq!(body["failed"], json!(null));
        assert_eq!(
            body["download_url"],
            format!(
                "/api/recordings/{}/renders/{}",
                recording_id(1),
                "07".repeat(32)
            )
        );
    }

    #[tokio::test]
    async fn a_finished_render_is_downloadable_even_when_the_library_cannot_name_it() {
        let gw = node(
            status_answer(RenderStatus::Finished(done())),
            Err(ProtocolError::RecordingNotFound {
                id: recording_id(1),
            }),
        );
        let body = body_json(status(&gw).await).await;
        assert_eq!(body["state"], "finished");
        assert_eq!(body["download_name"], json!(null));
        assert!(body["download_url"].is_string());
    }

    #[tokio::test]
    async fn a_failed_or_stopped_render_says_so_without_a_download() {
        let failed = RenderStatus::Failed {
            error: RenderError::NoParts,
            progress: Some(progress(RenderPhase::Mastering, 10, 100)),
        };
        let gw = node(status_answer(failed), library());
        let body = body_json(status(&gw).await).await;
        assert_eq!(body["state"], "failed");
        assert_eq!(body["failed"], RenderError::NoParts.to_string());
        assert_eq!(body["phase"], "mastering");
        assert_eq!(body["download_url"], json!(null));

        // Failed before it made progress: it does not say whose it was, and it is shown.
        let early = RenderStatus::Failed {
            error: RenderError::Environment {
                message: "no ffmpeg".into(),
            },
            progress: None,
        };
        let gw = node(status_answer(early), library());
        let body = body_json(status(&gw).await).await;
        assert_eq!(body["state"], "failed");
        assert_eq!(body["failed"], "no ffmpeg");

        let stopped = RenderStatus::Stopped(progress(RenderPhase::Transcoding, 0, 100));
        let gw = node(status_answer(stopped), library());
        let body = body_json(status(&gw).await).await;
        assert_eq!(body["state"], "stopped");
        assert_eq!(body["download_url"], json!(null));
    }

    #[tokio::test]
    async fn no_render_or_a_render_of_another_recording_is_404_no_render() {
        let mut other = progress(RenderPhase::Mastering, 1, 100);
        other.recording = recording_id(2);
        let mut other_done = done();
        other_done.recording = recording_id(2);
        for answer in [
            RenderStatus::Idle,
            RenderStatus::Running(other),
            RenderStatus::Finished(other_done),
        ] {
            let gw = node(status_answer(answer), library());
            let res = status(&gw).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
            assert_eq!(body_json(res).await["reason"], "no_render");
        }
    }

    #[tokio::test]
    async fn a_status_for_an_id_that_is_not_one_is_a_400() {
        let gw = node(status_answer(RenderStatus::Idle), library());
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/recordings/not-an-id/export",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(asked(&gw), vec![]);
    }
}

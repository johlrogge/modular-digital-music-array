//! Recording a live input from the console (#177, ADR-044 S4): the node's capture source, asked
//! through the gateway.
//!
//! - `GET /api/capture/inputs`: the inputs the node can record, as the source lists them
//!   (`[{name, description, channels, offered: {rates, formats}}]`);
//! - `GET /api/capture`: how the capture goes, as [`CaptureReply`];
//! - `POST /api/capture/start` `{device?, rate?, bits?}`: start a session; 200 with the status;
//! - `POST /api/capture/stop`: end it; 200 with the status, which is idle, and `last`: the lines
//!   of the session that ended.
//!
//! The words come from `recordings_view` (ADR-040), as the CLI's do.
//!
//! Refusals are `{error, reason, ...}` by `refusal_reply`, the reason being the source's own tag:
//! - 409: `already_recording`, `not_recording`, and `sink_at_other_rate` (the node's playback
//!   holds the device at another rate: stop it, then record);
//! - 422: a value the node cannot use: `no_such_input`, `several_inputs`, `unsupported_format`,
//!   and `no_input` (nothing to record from);
//! - 507: `not_enough_space`, the node's storage (what the client can do is free space);
//! - 502: `failed`, the source could not record, and an answer that is not the one asked for;
//! - 503: no capture source (the plugin is not installed or not running), or no gateway.

use super::sources::{ask_source, source_with};
use super::{gw, gw_with, refusal_reply, reply_response};
use crate::AppState;
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use capture_protocol::{
    CaptureError, CaptureRequest, CaptureResponse, CaptureStatus, InputInfo, InputName, SampleBits,
    SessionSummary,
};
use gateway_client::{SourceRequest, SourceResponse};
use recordings_view::{session_lines, CaptureView};
use serde::{Deserialize, Serialize};
use source_protocol::Capability;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

/// How long a start or a stop may take: a start waits a second for the stream to run, a stop
/// writes what the writer holds first.
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(15);

/// What the console says when the node has no capture source.
const NO_SOURCE: &str = "the capture plugin isn't installed or running";

/// The capture as the console sends it: the view, and for a session that has just ended the
/// lines that say how it went (`null` otherwise).
#[derive(Debug, Serialize)]
pub struct CaptureReply {
    #[serde(flatten)]
    view: CaptureView,
    last: Option<Vec<String>>,
}

impl CaptureReply {
    fn of(status: &CaptureStatus) -> Self {
        Self {
            view: CaptureView::new(status),
            last: None,
        }
    }

    fn stopped(summary: SessionSummary) -> Self {
        let last = session_lines(&summary);
        Self {
            view: CaptureView::new(&CaptureStatus::Idle {
                last: Some(summary),
            }),
            last: Some(last),
        }
    }
}

/// The body of `POST /api/capture/start`: what to record, each as the node has it by default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartBody {
    #[serde(default)]
    device: Option<InputName>,
    #[serde(default)]
    rate: Option<NonZeroU32>,
    #[serde(default)]
    bits: Option<SampleBits>,
}

/// The status of a refusal: a session already there, or none to stop, and a device that playback
/// holds at another rate are 409 (the node's state, which changes); a value the node cannot use
/// is 422; a full disk is 507 (the node's storage; the sentence says how much is free); the
/// source's own failure is 502.
fn refusal_status(error: &CaptureError) -> StatusCode {
    match error {
        CaptureError::AlreadyRecording
        | CaptureError::NotRecording
        | CaptureError::SinkAtOtherRate { .. } => StatusCode::CONFLICT,
        CaptureError::NoInput
        | CaptureError::SeveralInputs { .. }
        | CaptureError::NoSuchInput { .. }
        | CaptureError::UnsupportedFormat { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        CaptureError::NotEnoughSpace { .. } => StatusCode::INSUFFICIENT_STORAGE,
        CaptureError::Failed { .. } => StatusCode::BAD_GATEWAY,
    }
}

/// The reply for a refusal: `{error, reason, ...}`, the reason being the source's tag (`kind`).
fn refused(error: &CaptureError) -> Response {
    let (status, mut body) = refusal_reply(refusal_status(error), error);
    if let Some(kind) = body.as_object_mut().and_then(|body| body.remove("kind")) {
        body["reason"] = kind;
    }
    reply_response((status, body))
}

/// Ask the node's capture source one `request` and read its answer with `read`. `timeout` is how
/// long the answer may take (`None`: the transport's default). The response that says why not: 503
/// for a node without a capture source or a gateway that cannot be reached, the source's refusal
/// as [`refused`] says it, the failures as `ask_source` turns them (502 for an answer `read` does
/// not know).
#[allow(clippy::result_large_err)]
async fn ask_capture<T: Send + 'static>(
    state: &Arc<AppState>,
    timeout: Option<Duration>,
    request: CaptureRequest,
    read: fn(CaptureResponse) -> Option<T>,
) -> Result<T, Response> {
    // `source_with` cannot say why it found none: a gateway that cannot be reached is its own 503.
    gw(state, |_| ()).await?;
    let Some(source) = source_with(state, Capability::Capture).await else {
        // The `reason` lets the page tell a node without the plugin from one without a gateway.
        return Err(reply_response((
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({"error": NO_SOURCE, "reason": "no_capture_source"}),
        )));
    };
    let request = SourceRequest::Capture(request);
    let ask = move |client: &gateway_client::GatewayClient| {
        ask_source(client, &source, &request, |answer| match answer {
            SourceResponse::Capture(CaptureResponse::Error { error }) => Some(Err(error)),
            SourceResponse::Capture(answer) => read(answer).map(Ok),
            _ => None,
        })
    };
    let answer = match timeout {
        Some(timeout) => gw_with(state, timeout, ask).await?,
        None => gw(state, ask).await?,
    };
    match answer {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(refused(&error)),
        Err(reply) => Err(reply_response(reply)),
    }
}

fn as_status(answer: CaptureResponse) -> Option<CaptureStatus> {
    match answer {
        CaptureResponse::Status { status } => Some(status),
        _ => None,
    }
}

fn as_stopped(answer: CaptureResponse) -> Option<SessionSummary> {
    match answer {
        CaptureResponse::Stopped { summary } => Some(summary),
        _ => None,
    }
}

fn as_inputs(answer: CaptureResponse) -> Option<Vec<InputInfo>> {
    match answer {
        CaptureResponse::Inputs { inputs } => Some(inputs),
        _ => None,
    }
}

/// `GET /api/capture/inputs`: the inputs the node can record.
pub async fn inputs(State(state): State<Arc<AppState>>) -> Response {
    match ask_capture(&state, None, CaptureRequest::Inputs, as_inputs).await {
        Ok(inputs) => Json(inputs).into_response(),
        Err(response) => response,
    }
}

/// `GET /api/capture`: how the capture goes.
pub async fn status(State(state): State<Arc<AppState>>) -> Response {
    match ask_capture(&state, None, CaptureRequest::Status, as_status).await {
        Ok(status) => Json(CaptureReply::of(&status)).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/capture/start {device?, rate?, bits?}`: start a session; 200 with the status.
pub async fn start(State(state): State<Arc<AppState>>, Json(body): Json<StartBody>) -> Response {
    let request = CaptureRequest::Start {
        device: body.device,
        rate: body.rate,
        bits: body.bits,
    };
    match ask_capture(&state, Some(SESSION_TIMEOUT), request, as_status).await {
        Ok(status) => Json(CaptureReply::of(&status)).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/capture/stop`: end the session; 200 with the idle status and the lines of the
/// session that ended.
pub async fn stop(State(state): State<Arc<AppState>>) -> Response {
    match ask_capture(
        &state,
        Some(SESSION_TIMEOUT),
        CaptureRequest::Stop,
        as_stopped,
    )
    .await
    {
        Ok(summary) => Json(CaptureReply::stopped(summary)).into_response(),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        body_json, send_get, send_json, test_app, test_app_with, FakeGateway,
    };
    use capture_protocol::{
        ClockVerdict, Offered, RecordingProgress, SampleFormat, SessionId, StopReason, StreamFormat,
    };
    use gateway_client::{GatewayRequest, GatewayResponse, SourceEntry, SourceName};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use source_protocol::{SourceDescription, DESCRIBE_PROTO};
    use storage_primitives::ByteSize;

    fn capture_name() -> SourceName {
        SourceName::new("capture").unwrap()
    }

    fn description() -> SourceDescription {
        SourceDescription {
            name: capture_name(),
            version: "1".to_string(),
            proto: DESCRIBE_PROTO,
            capabilities: [Capability::Capture].into(),
            writes: Default::default(),
            config: None,
        }
    }

    /// A node whose capture source answers every request with `answer`.
    fn node(answer: CaptureResponse) -> FakeGateway {
        FakeGateway::start(move |request| match request {
            GatewayRequest::DescribeSources => {
                GatewayResponse::source_entries(vec![SourceEntry::Described(description())])
            }
            GatewayRequest::Source { name, .. } => {
                GatewayResponse::source(name.clone(), &SourceResponse::Capture(answer.clone()))
            }
            other => panic!("unexpected {other:?}"),
        })
    }

    fn asked(gw: &FakeGateway) -> Vec<CaptureRequest> {
        gw.source_requests()
            .into_iter()
            .map(|(name, request)| {
                assert_eq!(name, capture_name());
                match request {
                    SourceRequest::Capture(request) => request,
                    other => panic!("{other:?}"),
                }
            })
            .collect()
    }

    fn format() -> StreamFormat {
        StreamFormat {
            rate: NonZeroU32::new(48_000).unwrap(),
            channels: 2,
            bits: SampleBits::B24,
        }
    }

    fn input_name(text: &str) -> InputName {
        text.parse().unwrap()
    }

    fn recording() -> CaptureStatus {
        CaptureStatus::Recording(RecordingProgress {
            session: SessionId::new("s1").unwrap(),
            device: input_name("tascam"),
            format: format(),
            frames: 71 * 48_000,
            part: 1,
            parts: 1,
            free: ByteSize::new(5_000_000_000),
            dropped_frames: 0,
            peaks: vec![0.5, 0.0],
            clips: 2,
            clock: ClockVerdict::BitExact {
                driver: "tascam".into(),
            },
        })
    }

    fn summary() -> SessionSummary {
        SessionSummary {
            session: SessionId::new("s1").unwrap(),
            device: input_name("tascam"),
            format: format(),
            frames: 71 * 48_000,
            parts: 1,
            dropped_frames: 0,
            clips: 2,
            end: StopReason::Requested,
            ever_not_exact: false,
        }
    }

    fn status_answer(status: CaptureStatus) -> CaptureResponse {
        CaptureResponse::Status { status }
    }

    fn refusal(error: CaptureError) -> CaptureResponse {
        CaptureResponse::Error { error }
    }

    async fn post(
        gw: &FakeGateway,
        path: &str,
        body: serde_json::Value,
    ) -> axum::response::Response {
        send_json(test_app_with(gw.addr()), "POST", path, Some(&body)).await
    }

    async fn get(gw: &FakeGateway, path: &str) -> axum::response::Response {
        send_get(test_app_with(gw.addr()), path, None).await
    }

    #[test]
    fn a_start_or_stop_waits_longer_than_the_transport_default() {
        assert!(SESSION_TIMEOUT > Duration::from_secs(5));
    }

    #[tokio::test]
    async fn the_status_of_a_recording_is_the_view_the_cli_words() {
        let gw = node(status_answer(recording()));
        let res = get(&gw, "/api/capture").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["state"], "recording");
        assert_eq!(body["elapsed_seconds"], 71);
        assert_eq!(body["peaks_dbfs"], json!([-6.0, null]));
        assert_eq!(body["clips"], 2);
        assert_eq!(body["bit_exact"], true);
        assert_eq!(body["last"], json!(null));
        assert_eq!(
            body["lines"][0],
            "Recording s1 from tascam (48000 Hz, 24-bit, 2 channels)"
        );
        assert_eq!(asked(&gw), vec![CaptureRequest::Status]);
    }

    #[tokio::test]
    async fn the_status_of_an_idle_node_is_idle() {
        let gw = node(status_answer(CaptureStatus::Idle { last: None }));
        let body = body_json(get(&gw, "/api/capture").await).await;
        assert_eq!(body["state"], "idle");
        assert_eq!(body["lines"], json!(["Not recording"]));
        assert_eq!(body["last"], json!(null));
    }

    #[tokio::test]
    async fn the_inputs_are_what_the_source_lists() {
        let inputs = vec![InputInfo {
            name: input_name("alsa_input.tascam"),
            description: "Tascam DR-40X".into(),
            channels: 2,
            offered: Offered {
                rates: vec![44_100, 48_000],
                formats: vec![SampleFormat::S24Le, SampleFormat::F32Le],
            },
        }];
        let gw = node(CaptureResponse::Inputs {
            inputs: inputs.clone(),
        });
        let res = get(&gw, "/api/capture/inputs").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!([{
                "name": "alsa_input.tascam",
                "description": "Tascam DR-40X",
                "channels": 2,
                "offered": {"rates": [44100, 48000], "formats": ["s24le", "f32le"]},
            }])
        );
        assert_eq!(asked(&gw), vec![CaptureRequest::Inputs]);
    }

    #[tokio::test]
    async fn a_start_without_options_asks_for_the_defaults() {
        let gw = node(status_answer(recording()));
        let res = post(&gw, "/api/capture/start", json!({})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["state"], "recording");
        assert_eq!(
            asked(&gw),
            vec![CaptureRequest::Start {
                device: None,
                rate: None,
                bits: None
            }]
        );
    }

    #[tokio::test]
    async fn a_start_passes_the_device_the_rate_and_the_depth() {
        let gw = node(status_answer(recording()));
        let res = post(
            &gw,
            "/api/capture/start",
            json!({"device": "alsa_input.tascam", "rate": 96000, "bits": 24}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            asked(&gw),
            vec![CaptureRequest::Start {
                device: Some(input_name("alsa_input.tascam")),
                rate: NonZeroU32::new(96_000),
                bits: Some(SampleBits::B24),
            }]
        );
    }

    #[tokio::test]
    async fn a_start_with_a_value_that_is_not_one_is_422_and_nothing_is_asked() {
        let gw = node(status_answer(recording()));
        for body in [
            json!({"rate": 0}),
            json!({"bits": 20}),
            json!({"device": ""}),
            json!({"format": "wav"}),
        ] {
            let res = post(&gw, "/api/capture/start", body.clone()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        assert_eq!(asked(&gw), vec![]);
    }

    #[tokio::test]
    async fn a_stop_answers_idle_with_the_lines_of_the_session_that_ended() {
        let gw = node(CaptureResponse::Stopped { summary: summary() });
        let res = post(&gw, "/api/capture/stop", json!({})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["state"], "idle");
        assert_eq!(
            body["last"],
            json!([
                "Session s1 from tascam: 1m11s of 48000 Hz, 24-bit, 2 channels in 1 part, stopped as asked",
                "  dropped frames: 0",
                "  clips: 2",
                "  bit-exact: yes",
            ])
        );
        assert_eq!(asked(&gw), vec![CaptureRequest::Stop]);
    }

    #[tokio::test]
    async fn every_refusal_has_its_status_and_its_reason() {
        let table = [
            (CaptureError::AlreadyRecording, 409, "already_recording"),
            (CaptureError::NotRecording, 409, "not_recording"),
            (
                CaptureError::SinkAtOtherRate {
                    sink: "alsa_output.dac".into(),
                    sink_rate: 44_100,
                    rate: 48_000,
                },
                409,
                "sink_at_other_rate",
            ),
            (CaptureError::NoInput, 422, "no_input"),
            (
                CaptureError::SeveralInputs {
                    names: vec![input_name("a"), input_name("b")],
                },
                422,
                "several_inputs",
            ),
            (
                CaptureError::NoSuchInput {
                    name: input_name("x"),
                },
                422,
                "no_such_input",
            ),
            (
                CaptureError::UnsupportedFormat {
                    message: "no 16-bit".into(),
                },
                422,
                "unsupported_format",
            ),
            (
                CaptureError::NotEnoughSpace {
                    free: ByteSize::new(1),
                    needed: ByteSize::new(2),
                },
                507,
                "not_enough_space",
            ),
            (
                CaptureError::Failed {
                    message: "pipewire is gone".into(),
                },
                502,
                "failed",
            ),
        ];
        for (error, status, reason) in table {
            let gw = node(refusal(error.clone()));
            let res = post(&gw, "/api/capture/start", json!({})).await;
            assert_eq!(res.status().as_u16(), status, "{reason}");
            let body = body_json(res).await;
            assert_eq!(body["reason"], reason);
            assert_eq!(body["error"], error.to_string());
        }
    }

    #[tokio::test]
    async fn a_refusal_of_a_stop_or_a_status_is_answered_the_same_way() {
        let gw = node(refusal(CaptureError::NotRecording));
        let res = post(&gw, "/api/capture/stop", json!({})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["reason"], "not_recording");
        let gw = node(refusal(CaptureError::failed("boom")));
        let res = get(&gw, "/api/capture").await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let res = get(&gw, "/api/capture/inputs").await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn a_node_without_a_capture_source_is_503_with_the_sentence_on_every_route() {
        let gw = FakeGateway::start(|request| match request {
            GatewayRequest::DescribeSources => GatewayResponse::source_entries(vec![]),
            other => panic!("unexpected {other:?}"),
        });
        for (method, path) in [
            ("GET", "/api/capture"),
            ("GET", "/api/capture/inputs"),
            ("POST", "/api/capture/start"),
            ("POST", "/api/capture/stop"),
        ] {
            let body = json!({});
            let res = send_json(test_app_with(gw.addr()), method, path, Some(&body)).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
            assert_eq!(
                body_json(res).await,
                json!({
                    "error": "the capture plugin isn't installed or running",
                    "reason": "no_capture_source",
                }),
                "{path}"
            );
        }
        assert_eq!(asked(&gw), vec![]);
    }

    #[tokio::test]
    async fn a_gateway_that_cannot_be_reached_is_503_without_the_plugin_reason() {
        let res = send_get(test_app(), "/api/capture", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = body_json(res).await;
        assert!(body["error"].is_string());
        assert!(body.get("reason").is_none());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_the_one_asked_for_is_502() {
        let gw = node(CaptureResponse::Inputs { inputs: vec![] });
        for (method, path) in [
            ("GET", "/api/capture"),
            ("POST", "/api/capture/start"),
            ("POST", "/api/capture/stop"),
        ] {
            let res = send_json(test_app_with(gw.addr()), method, path, Some(&json!({}))).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{path}");
        }
        let gw = node(status_answer(CaptureStatus::Idle { last: None }));
        let res = get(&gw, "/api/capture/inputs").await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }
}

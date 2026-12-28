//! The recordings view's routes (ADR-039): reads (`list`), the file of a finished render
//! (`render`), listening to the takes (`listen`), the writes that state facts about a recording (`metadata`, `cover`), and the bin
//! (`binning`).

mod binning;
mod cover;
mod export;
mod list;
mod listen;
mod metadata;
mod render;
#[cfg(test)]
pub(crate) mod test_data;

pub use binning::{bin_recording, empty as empty_bin, import_status, purge, restore};
pub use cover::{put_cover, put_recording_cover, COVER_MAX_BYTES};
pub use export::{start as start_export, status as export_status};
pub use list::{bin, list, pending, presets};
pub use listen::{listen, part};
pub use metadata::patch;
pub use render::download_render;

use super::sources::{ask_source, source_with};
use super::{fail, gw, gw_with, json_or_failure, lib, reply_response};
use crate::AppState;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use gateway_client::{SourceRequest, SourceResponse};
use library_ipc_client::RecordingId;
pub(crate) use list::ApiRecording;
use recordings_protocol::{RecordingsRequest, RecordingsResponse, RenderError, RenderStatus};
use serde::Serialize;
use source_protocol::Capability;
use std::sync::Arc;
use std::time::Duration;

/// Ask the node's recordings source one `request` and read its answer with `read`.
///
/// `timeout` is how long the answer may take (stated to the gateway as the request's budget, #182);
/// `None` waits the transport's default. The response that says why not when there is no answer:
/// 503 for a node without a recordings source or a gateway that cannot be reached, and the
/// source and gateway failures as `ask_source` turns them (502 for an answer `read` does not know).
#[allow(clippy::result_large_err)]
async fn ask_recordings<T: Send + 'static>(
    state: &Arc<AppState>,
    timeout: Option<Duration>,
    request: RecordingsRequest,
    read: fn(SourceResponse) -> Option<T>,
) -> Result<T, Response> {
    let Some(source) = source_with(state, Capability::Recordings).await else {
        return Err(fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "the node's recordings source cannot be reached".to_string(),
        ));
    };
    let request = SourceRequest::Recordings(request);
    let ask =
        move |client: &gateway_client::GatewayClient| ask_source(client, &source, &request, read);
    let answer = match timeout {
        Some(timeout) => gw_with(state, timeout, ask).await?,
        None => gw(state, ask).await?,
    };
    answer.map_err(reply_response)
}

/// The status in the source's answer, or the refusal; `None` for any other answer.
fn render_answer(answer: SourceResponse) -> Option<Result<RenderStatus, RenderError>> {
    match answer {
        SourceResponse::Recordings(RecordingsResponse::RenderStatus { status }) => Some(Ok(status)),
        SourceResponse::Recordings(RecordingsResponse::RenderRefused { error }) => Some(Err(error)),
        _ => None,
    }
}

/// The recording `id` as the library has it now, as the row the console sends it, made into the
/// answer `answer` gives (the row itself, for most routes) with `status`. The one way a write
/// answers with the recording it changed.
async fn row_answer<T: Serialize + Send + 'static>(
    state: &Arc<AppState>,
    id: RecordingId,
    status: StatusCode,
    answer: impl FnOnce(ApiRecording) -> T,
) -> Response {
    let found = lib(state, move |library| library.get_recording(&id))
        .await
        .map(|found| found.map(|info| answer(ApiRecording::from(&info))));
    match found {
        Ok(Ok(body)) => (status, Json(body)).into_response(),
        other => json_or_failure(other),
    }
}

/// The recording `id` as the row the console sends it: 200 with the row.
async fn row_response(state: &Arc<AppState>, id: RecordingId) -> Response {
    row_answer(state, id, StatusCode::OK, |row| row).await
}

/// The recording a path names, or the 400 response for an id that is not one.
#[allow(clippy::result_large_err)]
fn parse_recording_id(id: &str) -> Result<RecordingId, Response> {
    id.parse::<RecordingId>().map_err(|_| {
        fail(
            StatusCode::BAD_REQUEST,
            format!("{id:?} is not a recording id"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::test_data::{node, recording, recording_id};
    use super::*;
    use crate::test_support::{body_json, test_state, FakeGateway};
    use gateway_client::GatewayResponse;

    fn is_status(answer: SourceResponse) -> Option<RecordingsResponse> {
        match answer {
            SourceResponse::Recordings(answer @ RecordingsResponse::RenderStatus { .. }) => {
                Some(answer)
            }
            _ => None,
        }
    }

    #[tokio::test]
    async fn a_node_without_a_recordings_source_is_503_with_the_sentence() {
        let gw = FakeGateway::start(|request| match request {
            gateway_client::GatewayRequest::DescribeSources => {
                GatewayResponse::source_entries(vec![])
            }
            other => panic!("unexpected {other:?}"),
        });
        let state = test_state(gw.addr());
        let response = ask_recordings(&state, None, RecordingsRequest::GetRenderStatus, is_status)
            .await
            .unwrap_err();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(response).await["error"],
            "the node's recordings source cannot be reached"
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_not_the_one_read_is_502() {
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(1),
            },
            Ok(recording(1, serde_json::json!({}))),
        );
        let state = test_state(gw.addr());
        for timeout in [None, Some(Duration::from_secs(30))] {
            let response = ask_recordings(
                &state,
                timeout,
                RecordingsRequest::GetRenderStatus,
                is_status,
            )
            .await
            .unwrap_err();
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{timeout:?}");
        }
    }

    #[tokio::test]
    async fn the_answer_read_is_returned() {
        let gw = node(
            RecordingsResponse::RenderStatus {
                status: RenderStatus::Idle,
            },
            Ok(recording(1, serde_json::json!({}))),
        );
        let state = test_state(gw.addr());
        let answer = ask_recordings(&state, None, RecordingsRequest::GetRenderStatus, is_status)
            .await
            .unwrap();
        assert_eq!(
            answer,
            RecordingsResponse::RenderStatus {
                status: RenderStatus::Idle
            }
        );
    }
}

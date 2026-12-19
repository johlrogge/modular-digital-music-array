//! The recordings view's reads: the list, the bin, the export presets, and the row a recording is
//! sent as (also the answer of the writes).

use crate::api::library::cover_url_for;
use crate::api::{json_or_failure, lib};
use crate::AppState;
use axum::{
    extract::State,
    response::{IntoResponse, Json, Response},
};
use library_ipc_client::{ClientError, RecordingInfo};
use mdma_client::LibraryBackend;
use recordings_view::RecordingRow;
use std::sync::Arc;

/// A recording as the console sends it: the shared row, and where the browser gets its cover.
#[derive(Debug, serde::Serialize)]
pub(super) struct ApiRecording {
    #[serde(flatten)]
    row: RecordingRow,
    /// `/covers/<hex>` when the recording states a cover, else null.
    cover_url: Option<String>,
}

impl From<&RecordingInfo> for ApiRecording {
    fn from(recording: &RecordingInfo) -> Self {
        let row = RecordingRow::new(recording);
        let cover_url = row.cover.as_ref().map(cover_url_for);
        Self { row, cover_url }
    }
}

/// The recordings `list` gives, as rows; a failed library call is answered by its classifier.
async fn rows(
    state: &Arc<AppState>,
    list: fn(&LibraryBackend) -> Result<Vec<RecordingInfo>, ClientError>,
) -> Response {
    json_or_failure(lib(state, list).await.map(|listed| {
        listed.map(|recordings| {
            recordings
                .iter()
                .map(ApiRecording::from)
                .collect::<Vec<_>>()
        })
    }))
}

/// `GET /api/recordings`: the active recordings, newest recorded first, as an array of rows.
pub async fn list(State(state): State<Arc<AppState>>) -> Response {
    rows(&state, LibraryBackend::list_recordings).await
}

/// `GET /api/recordings/bin`: the binned and purged recordings, as an array of rows (`state`
/// says which).
pub async fn bin(State(state): State<Arc<AppState>>) -> Response {
    rows(&state, LibraryBackend::list_binned_recordings).await
}

/// `GET /api/recordings/presets`: the exports on offer, `{presets, levels}`: the presets with the
/// default first, and the levels to export them at.
pub async fn presets() -> Response {
    Json(recordings_view::export_options()).into_response()
}

#[cfg(test)]
mod tests {
    use super::super::test_data::recording;
    use crate::test_support::{
        body_json, library_ok, send_get, test_app, test_app_with, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, LibraryRequest, LibraryResponse};
    use library_ipc_client::RecordingInfo;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn cover_hex() -> String {
        "cd".repeat(32)
    }

    /// A gateway whose library answers the list `expected` asks for with `recordings`.
    fn gateway(expected: LibraryRequest, recordings: Vec<RecordingInfo>) -> FakeGateway {
        FakeGateway::start(move |request| match request {
            GatewayRequest::Library { request }
                if std::mem::discriminant(request) == std::mem::discriminant(&expected) =>
            {
                library_ok(LibraryResponse::Recordings {
                    recordings: recordings.clone(),
                })
            }
            other => panic!("unexpected {other:?}"),
        })
    }

    #[tokio::test]
    async fn the_list_is_the_active_recordings_as_rows() {
        let gw = gateway(
            LibraryRequest::ListRecordings,
            vec![recording(
                1,
                json!({"metadata": {"title": "Friday night", "artist": "DJ Roger"}}),
            )],
        );
        let res = send_get(test_app_with(gw.addr()), "/api/recordings", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!([{
                "id": "00000000-0000-4000-8000-000000000001",
                "short_id": "00000000",
                "title": "Friday night",
                "artist": "DJ Roger",
                "genre": null,
                "description": null,
                "recorded": "2026-03-14 (recorder clock)",
                "length": "1h02m",
                "parts": [{
                    "name": "260314_0099.wav",
                    "duration": "1:02:06",
                    "format": "FLAC",
                    "size": "1.4 GB",
                }],
                "device": "DR-40X",
                "cut_short": false,
                "state": "active",
                "cover_url": null,
            }])
        );
    }

    #[tokio::test]
    async fn a_cover_is_a_url_into_the_cover_store_and_no_cover_is_null() {
        let with = json!({"metadata": {"cover": format!("sha256:{}", cover_hex())}});
        let gw = gateway(
            LibraryRequest::ListRecordings,
            vec![recording(1, with), recording(2, json!({}))],
        );
        let res = send_get(test_app_with(gw.addr()), "/api/recordings", None).await;
        let body = body_json(res).await;
        assert_eq!(body[0]["cover_url"], format!("/covers/{}", cover_hex()));
        assert!(body[0].get("cover").is_none(), "{body}");
        assert_eq!(body[1]["cover_url"], json!(null));
    }

    #[tokio::test]
    async fn no_recordings_is_an_empty_list() {
        for (path, request) in [
            ("/api/recordings", LibraryRequest::ListRecordings),
            ("/api/recordings/bin", LibraryRequest::ListBinnedRecordings),
        ] {
            let gw = gateway(request, vec![]);
            let res = send_get(test_app_with(gw.addr()), path, None).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert_eq!(body_json(res).await, json!([]), "{path}");
        }
    }

    #[tokio::test]
    async fn the_bin_lists_binned_and_purged_recordings_with_their_state() {
        let gw = gateway(
            LibraryRequest::ListBinnedRecordings,
            vec![
                recording(1, json!({"state": "binned"})),
                recording(2, json!({"state": "purged"})),
            ],
        );
        let res = send_get(test_app_with(gw.addr()), "/api/recordings/bin", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body[0]["state"], "binned");
        assert_eq!(body[1]["state"], "purged");
        assert_eq!(body[1]["short_id"], "00000000");
        assert_eq!(body.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn the_presets_are_the_exports_on_offer_default_first() {
        let res = send_get(test_app(), "/api/recordings/presets", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        let keys: Vec<&str> = body["presets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, ["share", "cdj", "mp3"]);
        assert_eq!(body["presets"][0]["label"], "Share (FLAC, 48 kHz, 24-bit)");
        assert_eq!(
            body["presets"][0],
            json!({
                "key": "share",
                "label": "Share (FLAC, 48 kHz, 24-bit)",
                "format": {"flac": {"rate": {"limit": 48000}, "depth": {"max": 24}}},
                "normalize": "peak:-1",
            })
        );
        // The levels to export at, with the one a preset names among them and "as recorded" last.
        let levels = body["levels"].as_array().unwrap();
        assert!(levels.contains(&json!({"value": "peak:-1", "label": "Raise peak to -1 dBFS"})));
        assert_eq!(
            levels.last().unwrap(),
            &json!({"value": "none", "label": "As recorded"})
        );
    }

    #[tokio::test]
    async fn a_library_that_cannot_be_reached_is_a_503_and_one_that_answers_oddly_a_502() {
        for path in ["/api/recordings", "/api/recordings/bin"] {
            let res = send_get(test_app(), path, None).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
            assert!(body_json(res).await["error"].is_string(), "{path}");

            let gw = FakeGateway::start(|_| library_ok(LibraryResponse::PlaylistDeleted));
            let res = send_get(test_app_with(gw.addr()), path, None).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{path}");
            assert!(body_json(res).await["error"].is_string(), "{path}");
        }
    }
}

//! The node's settings that the library keeps, for Settings > Add music (ADR-074). The console
//! decides nothing: it forwards the request and answers with what the library keeps.
//!
//! - `GET /api/settings/ingest`: 200 `{"lossless_storage": "as_uploaded" | "flac"}`;
//! - `PUT /api/settings/ingest` with that body: 200 with what the library keeps now; a body
//!   that names no known choice is refused by the extractor (the library is not asked);
//! - a library that cannot read or keep the settings, or an old node that does not know the
//!   request: 502; no gateway: 503.
//!
//! Never an error with a success status.

use super::{json_or_failure, lib};
use crate::AppState;
use axum::{
    extract::State,
    response::{Json, Response},
};
use library_ipc_client::IngestSettings;
use std::sync::Arc;

/// `GET /api/settings/ingest`.
pub async fn get_ingest(State(state): State<Arc<AppState>>) -> Response {
    json_or_failure(lib(&state, |library| library.ingest_settings()).await)
}

/// `PUT /api/settings/ingest`.
pub async fn put_ingest(
    State(state): State<Arc<AppState>>,
    Json(settings): Json<IngestSettings>,
) -> Response {
    json_or_failure(lib(&state, move |library| library.set_ingest_settings(settings)).await)
}

#[cfg(test)]
mod tests {
    use crate::test_support::{
        body_json, library_ok, send_json, test_app, test_app_with, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{IngestSettings, ProtocolError};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// A library that keeps the ingest settings, as the real one does, starting as uploaded.
    fn keeping() -> FakeGateway {
        let kept = Arc::new(Mutex::new(IngestSettings::default()));
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetIngestSettings,
            } => library_ok(LibraryResponse::IngestSettings(*kept.lock().unwrap())),
            GatewayRequest::Library {
                request: LibraryRequest::SetIngestSettings { settings },
            } => {
                *kept.lock().unwrap() = *settings;
                library_ok(LibraryResponse::IngestSettings(*settings))
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    #[tokio::test]
    async fn the_choice_is_read_and_written_through_the_library() {
        let gw = keeping();
        let read = send_json(
            test_app_with(gw.addr()),
            "GET",
            "/api/settings/ingest",
            None,
        )
        .await;
        assert_eq!(read.status(), StatusCode::OK);
        assert_eq!(
            body_json(read).await,
            json!({"lossless_storage": "as_uploaded"})
        );

        let flac = json!({"lossless_storage": "flac"});
        let written = send_json(
            test_app_with(gw.addr()),
            "PUT",
            "/api/settings/ingest",
            Some(&flac),
        )
        .await;
        assert_eq!(written.status(), StatusCode::OK);
        assert_eq!(body_json(written).await, flac);

        let again = send_json(
            test_app_with(gw.addr()),
            "GET",
            "/api/settings/ingest",
            None,
        )
        .await;
        assert_eq!(body_json(again).await, flac);
    }

    #[tokio::test]
    async fn an_unknown_choice_is_refused_without_asking_the_library() {
        let gw = keeping();
        let res = send_json(
            test_app_with(gw.addr()),
            "PUT",
            "/api/settings/ingest",
            Some(&json!({"lossless_storage": "mp3"})),
        )
        .await;
        assert!(res.status().is_client_error(), "{}", res.status());
        let read = send_json(
            test_app_with(gw.addr()),
            "GET",
            "/api/settings/ingest",
            None,
        )
        .await;
        assert_eq!(
            body_json(read).await,
            json!({"lossless_storage": "as_uploaded"})
        );
    }

    /// A settings file the library cannot read is its error, never a setting.
    #[tokio::test]
    async fn settings_the_library_cannot_read_are_a_502_with_its_words() {
        let gw = FakeGateway::start(|_| {
            library_ok(LibraryResponse::Error(ProtocolError::Internal {
                message: "the ingest settings /metadata/settings/ingest.json are not valid".into(),
            }))
        });
        let res = send_json(
            test_app_with(gw.addr()),
            "GET",
            "/api/settings/ingest",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let body = body_json(res).await;
        assert!(
            body["error"].as_str().unwrap().contains("ingest settings"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn no_gateway_is_a_503() {
        let res = send_json(test_app(), "GET", "/api/settings/ingest", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

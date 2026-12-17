//! The waveform fast lane: ask the node to compute one track's spectrum now, ahead of any running
//! backfill (ADR-054 §2). The console decides nothing: it forwards the track's hash and answers
//! with what the library answered.
//!
//! `POST /api/tracks/{hash}/waveform`:
//! - 202 `{status: "queued"}`: the track's item is queued (now, or earlier and not worked yet);
//!   poll the track's spectrum;
//! - 200 `{status: "complete"}`: nothing more will be computed for this track and nothing was
//!   queued; read the track's `spectrum_url`, which may still be null (a track without a blob);
//! - 404: no such track;
//! - 422 (ambiguous or non-canonical hash), 502 (an old node that does not know the request),
//!   503 (no gateway or library) and the other refusals as everywhere else
//!   (`library_failure_status`).
//!
//! Never an error with a success status.

use super::{lib, reply_response, track_path_failed, Reply};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
};
use library_ipc_client::{ContentHash, IdentityPriority};
use serde_json::json;
use std::sync::Arc;

/// The reply to the library's answer.
fn answered(priority: IdentityPriority) -> Reply {
    match priority {
        IdentityPriority::Queued | IdentityPriority::AlreadyQueued => {
            (StatusCode::ACCEPTED, json!({"status": "queued"}))
        }
        IdentityPriority::AlreadyComplete => (StatusCode::OK, json!({"status": "complete"})),
    }
}

/// `POST /api/tracks/{hash}/waveform`: see the module doc.
pub async fn prioritise(State(state): State<Arc<AppState>>, Path(hash): Path<String>) -> Response {
    match lib(&state, move |backend| {
        backend.prioritise_identity(&ContentHash::new(hash))
    })
    .await
    {
        Ok(Ok(priority)) => reply_response(answered(priority)),
        Ok(Err(error)) => reply_response(track_path_failed(&error)),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::{
        body_json, library_ok, send_json, test_app, test_app_with, track_not_found, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{IdentityPriority, ProtocolError};
    use serde_json::json;

    const PATH: &str = "/api/tracks/sha256:aa/waveform";

    /// A library that knows `sha256:aa` and answers its request with `answer`.
    fn library(answer: IdentityPriority) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::PrioritiseIdentity { hash },
            } if hash.as_str() == "sha256:aa" => {
                library_ok(LibraryResponse::IdentityPrioritised(answer))
            }
            GatewayRequest::Library {
                request: LibraryRequest::PrioritiseIdentity { hash },
            } => track_not_found(hash.as_str()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    async fn post(gw: &FakeGateway, path: &str) -> axum::response::Response {
        send_json(test_app_with(gw.addr()), "POST", path, Some(&json!({}))).await
    }

    #[tokio::test]
    async fn a_queued_item_is_202_and_forwards_the_hash() {
        for answer in [IdentityPriority::Queued, IdentityPriority::AlreadyQueued] {
            let gw = library(answer);
            let res = post(&gw, PATH).await;
            assert_eq!(res.status(), StatusCode::ACCEPTED, "{answer:?}");
            assert_eq!(body_json(res).await, json!({"status": "queued"}));
            assert!(matches!(
                &gw.requests()[..],
                [GatewayRequest::Library {
                    request: LibraryRequest::PrioritiseIdentity { hash }
                }] if hash.as_str() == "sha256:aa"
            ));
        }
    }

    #[tokio::test]
    async fn a_complete_track_is_200_saying_it_is_there() {
        let gw = library(IdentityPriority::AlreadyComplete);
        let res = post(&gw, PATH).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!({"status": "complete"}));
    }

    #[tokio::test]
    async fn an_unknown_track_is_404_with_an_error() {
        let gw = library(IdentityPriority::Queued);
        let res = post(&gw, "/api/tracks/sha256:nope/waveform").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(body_json(res).await["error"].is_string());
    }

    #[tokio::test]
    async fn other_refusals_follow_the_library_policy() {
        let refusals = [
            (
                ProtocolError::AmbiguousHash {
                    hash: "sha256:aa".into(),
                    candidates: vec!["sha256:aa1".into(), "sha256:aa2".into()],
                },
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                ProtocolError::Internal {
                    message: "lane gone".into(),
                },
                StatusCode::BAD_GATEWAY,
            ),
            // A library that predates the request refuses it as unparseable.
            (
                ProtocolError::InvalidRequest {
                    message: "unknown variant `PrioritiseIdentity`".into(),
                },
                StatusCode::BAD_GATEWAY,
            ),
        ];
        for (refusal, status) in refusals {
            let gw =
                FakeGateway::start(move |_| library_ok(LibraryResponse::Error(refusal.clone())));
            let res = post(&gw, PATH).await;
            assert_eq!(res.status(), status);
            assert!(body_json(res).await["error"].is_string());
        }
    }

    #[tokio::test]
    async fn without_a_gateway_it_is_503() {
        let res = send_json(test_app(), "POST", PATH, Some(&json!({}))).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

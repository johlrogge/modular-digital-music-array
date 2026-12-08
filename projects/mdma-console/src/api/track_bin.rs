//! The track bin for the new web UI (ADR-055): bin a track, list the bin, restore, purge one,
//! empty. The console decides nothing: it checks that a path names a full hash, forwards the
//! request, and answers with what the library answered.
//!
//! - 200: listed (`[{hash, artist, title, binned_at, bytes, playlist_refs}]`, newest first),
//!   binned (`{binned}`), restored (`{restored}`), purged (`{freed, deleted, kept_shared}`),
//!   emptied (`{tracks, freed, deleted, kept_shared}`);
//! - 404: no such track;
//! - 409: the track is not in the bin, its audio was purged (no restore), or the bin is busy
//!   (with `Retry-After`, `reason: "busy"`);
//! - 422: a hash in the path that is not a full hash (the library is not asked);
//! - 500: a purge that stopped, with `message` and what it `done` (a repeat finishes it);
//! - 502: an answer that is not the one asked for, or an old node that does not know the
//!   request;
//! - 503: no gateway.
//!
//! Never an error with a success status.

use super::{error_reply, library_failed, Reply};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use gateway_client::{LibraryRequest, LibraryResponse};
use library_ipc_client::{BinTotals, CanonicalHash, ClientError, ContentHash, ProtocolError};
use serde_json::json;
use std::sync::Arc;

/// Seconds a client is told to wait when the bin is busy.
const RETRY_AFTER_SECONDS: &str = "2";

/// The full hash of a path, or the 422 reply for one that cannot be a hash (the library is not
/// asked).
fn full_hash(text: &str) -> Result<ContentHash, Reply> {
    let hash = ContentHash::new(text);
    CanonicalHash::try_from(hash.clone())
        .map(|_| hash)
        .map_err(|_| {
            error_reply(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("{text} is not a full track hash (sha256:... with 64 hex digits)"),
            )
        })
}

fn totals_json(totals: &BinTotals) -> serde_json::Value {
    json!({
        "freed": totals.freed.bytes(),
        "deleted": totals.deleted,
        "kept_shared": totals.kept_shared,
    })
}

/// A refusal of the bin as its reply: the status table of ADR-055. Anything else the library
/// refused is classified as everywhere else.
fn bin_failed(error: &ClientError) -> Reply {
    let ClientError::Protocol(refusal) = error else {
        return library_failed(error);
    };
    // The one policy of every route (`library_failure_status`), except that here an unknown
    // hash is a 404 (the path named it), and each bin refusal says its reason.
    let (mut status, mut body) = library_failed(error);
    let reason = match refusal {
        ProtocolError::TrackNotFound { .. } => {
            status = StatusCode::NOT_FOUND;
            None
        }
        ProtocolError::TrackNotBinned { .. } => Some("not_binned"),
        ProtocolError::TrackPurged { .. } => Some("purged"),
        ProtocolError::BinBusy => Some("busy"),
        ProtocolError::TrackPurgeFailed { done, message, .. } => {
            body["message"] = json!(message);
            body["done"] = totals_json(done);
            Some("purge_failed")
        }
        _ => None,
    };
    if let Some(reason) = reason {
        body["reason"] = json!(reason);
    }
    (status, body)
}

/// Send `request` and answer as `interpret` reads the library's answer; a refusal by
/// [`bin_failed`]. Any other answer is a 502.
fn written(
    client: &gateway_client::GatewayClient,
    request: &LibraryRequest,
    interpret: fn(LibraryResponse) -> Option<Reply>,
) -> Reply {
    match super::library(client, request) {
        Ok(response) => interpret(response)
            .unwrap_or_else(|| library_failed(&super::unexpected_library_response())),
        Err(e) => bin_failed(&e),
    }
}

/// A reply as a response, with `Retry-After` on a busy bin.
fn respond(reply: Result<Reply, Response>) -> Response {
    match reply {
        Ok((status, body)) => {
            let busy = body["reason"] == "busy";
            let mut response = (status, Json(body)).into_response();
            if busy {
                response.headers_mut().insert(
                    header::RETRY_AFTER,
                    HeaderValue::from_static(RETRY_AFTER_SECONDS),
                );
            }
            response
        }
        Err(response) => response,
    }
}

async fn send(
    state: &Arc<AppState>,
    request: LibraryRequest,
    interpret: fn(LibraryResponse) -> Option<Reply>,
) -> Response {
    respond(super::gw(state, move |client| written(client, &request, interpret)).await)
}

fn listed(response: LibraryResponse) -> Option<Reply> {
    match response {
        LibraryResponse::BinnedTracks(rows) => Some((
            StatusCode::OK,
            serde_json::to_value(rows).expect("rows have a JSON form"),
        )),
        _ => None,
    }
}

fn binned(response: LibraryResponse) -> Option<Reply> {
    matches!(response, LibraryResponse::TrackDeleted)
        .then(|| (StatusCode::OK, json!({"binned": true})))
}

fn restored(response: LibraryResponse) -> Option<Reply> {
    matches!(response, LibraryResponse::TrackRestored)
        .then(|| (StatusCode::OK, json!({"restored": true})))
}

fn purged(response: LibraryResponse) -> Option<Reply> {
    match response {
        LibraryResponse::TrackPurged { totals } => Some((StatusCode::OK, totals_json(&totals))),
        _ => None,
    }
}

fn emptied(response: LibraryResponse) -> Option<Reply> {
    match response {
        LibraryResponse::TrackBinEmptied { tracks, totals } => {
            let mut body = totals_json(&totals);
            body["tracks"] = json!(tracks);
            Some((StatusCode::OK, body))
        }
        _ => None,
    }
}

/// `GET /api/bin/tracks`: the binned tracks, newest first.
pub async fn list(State(state): State<Arc<AppState>>) -> Response {
    send(&state, LibraryRequest::TrackBinList, listed).await
}

/// `DELETE /api/tracks/{hash}`: move a track to the bin.
pub async fn bin(State(state): State<Arc<AppState>>, Path(hash): Path<String>) -> Response {
    match full_hash(&hash) {
        Ok(hash) => send(&state, LibraryRequest::TrackDelete { hash }, binned).await,
        Err(reply) => respond(Ok(reply)),
    }
}

/// `POST /api/bin/tracks/{hash}/restore`: take a track out of the bin. A purged track is 409:
/// its audio is gone.
pub async fn restore(State(state): State<Arc<AppState>>, Path(hash): Path<String>) -> Response {
    match full_hash(&hash) {
        Ok(hash) => send(&state, LibraryRequest::TrackRestore { hash }, restored).await,
        Err(reply) => respond(Ok(reply)),
    }
}

/// `DELETE /api/bin/tracks/{hash}`: delete one binned track's audio for good; every fact stays.
pub async fn purge(State(state): State<Arc<AppState>>, Path(hash): Path<String>) -> Response {
    match full_hash(&hash) {
        Ok(hash) => send(&state, LibraryRequest::TrackPurge { hash }, purged).await,
        Err(reply) => respond(Ok(reply)),
    }
}

/// `DELETE /api/bin/tracks`: purge every binned track.
pub async fn empty(State(state): State<Arc<AppState>>) -> Response {
    send(&state, LibraryRequest::TrackBinEmpty, emptied).await
}

#[cfg(test)]
mod tests {
    use crate::test_support::{
        body_json, library_ok, send_json, test_app, test_app_with, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{BinTotals, BinnedTrack, ContentHash, ProtocolError};
    use serde_json::{json, Value};
    use storage_primitives::ByteSize;

    fn hash() -> String {
        format!("sha256:{}", "ab".repeat(32))
    }

    fn totals() -> BinTotals {
        BinTotals {
            freed: ByteSize::new(2_000),
            deleted: 2,
            kept_shared: 1,
        }
    }

    /// A library that answers every track bin request with `answer`.
    fn gateway(answer: LibraryResponse) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request:
                    LibraryRequest::TrackBinList
                    | LibraryRequest::TrackPurge { .. }
                    | LibraryRequest::TrackBinEmpty
                    | LibraryRequest::TrackDelete { .. }
                    | LibraryRequest::TrackRestore { .. },
            } => library_ok(answer.clone()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    /// One call of each track bin route: method, path and body.
    fn calls() -> Vec<(&'static str, String, Option<Value>)> {
        let h = hash();
        vec![
            ("GET", "/api/bin/tracks".into(), None),
            (
                "POST",
                format!("/api/bin/tracks/{h}/restore"),
                Some(json!({})),
            ),
            ("DELETE", format!("/api/bin/tracks/{h}"), None),
            ("DELETE", "/api/bin/tracks".into(), None),
            ("DELETE", format!("/api/tracks/{h}"), None),
        ]
    }

    async fn call_status(
        gw: &FakeGateway,
        call: &(&'static str, String, Option<Value>),
    ) -> StatusCode {
        send_json(test_app_with(gw.addr()), call.0, &call.1, call.2.as_ref())
            .await
            .status()
    }

    #[tokio::test]
    async fn the_list_is_the_librarys_rows_in_its_order() {
        let gw = gateway(LibraryResponse::BinnedTracks(vec![BinnedTrack {
            hash: ContentHash::new(hash()),
            artist: Some("A".into()),
            title: None,
            binned_at: "2026-12-08T10:00:00+00:00".into(),
            bytes: 42,
            playlist_refs: 3,
        }]));
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/bin/tracks", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!([{
                "hash": hash(), "artist": "A", "title": null,
                "binned_at": "2026-12-08T10:00:00+00:00", "bytes": 42, "playlist_refs": 3
            }])
        );
    }

    #[tokio::test]
    async fn every_success_is_200_and_forwards_the_request() {
        let h = hash();
        let answers = [
            (
                &calls()[2],
                LibraryResponse::TrackPurged { totals: totals() },
            ),
            (
                &calls()[3],
                LibraryResponse::TrackBinEmptied {
                    tracks: 4,
                    totals: totals(),
                },
            ),
            (&calls()[4], LibraryResponse::TrackDeleted),
            (&calls()[1], LibraryResponse::TrackRestored),
        ];
        let expected = [
            json!({"freed": 2000, "deleted": 2, "kept_shared": 1}),
            json!({"tracks": 4, "freed": 2000, "deleted": 2, "kept_shared": 1}),
            json!({"binned": true}),
            json!({"restored": true}),
        ];
        for ((call, answer), body) in answers.into_iter().zip(expected) {
            let gw = gateway(answer);
            let res = send_json(test_app_with(gw.addr()), call.0, &call.1, call.2.as_ref()).await;
            assert_eq!(res.status(), StatusCode::OK, "{}", call.1);
            assert_eq!(body_json(res).await, body, "{}", call.1);
            match &gw.requests()[..] {
                [GatewayRequest::Library { request }] => {
                    if let LibraryRequest::TrackPurge { hash }
                    | LibraryRequest::TrackDelete { hash }
                    | LibraryRequest::TrackRestore { hash } = request
                    {
                        assert_eq!(hash.as_str(), h);
                    }
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn the_status_table_for_refusals() {
        let refusals = [
            (
                ProtocolError::TrackNotFound { hash: hash() },
                StatusCode::NOT_FOUND,
            ),
            (
                ProtocolError::TrackNotBinned { hash: hash() },
                StatusCode::CONFLICT,
            ),
            (
                ProtocolError::TrackPurged { hash: hash() },
                StatusCode::CONFLICT,
            ),
            (ProtocolError::BinBusy, StatusCode::CONFLICT),
            (
                ProtocolError::TrackPurgeFailed {
                    hash: hash(),
                    done: totals(),
                    message: "disk".into(),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                ProtocolError::Internal {
                    message: "old node".into(),
                },
                StatusCode::BAD_GATEWAY,
            ),
        ];
        for (refusal, status) in refusals {
            let gw = gateway(LibraryResponse::Error(refusal.clone()));
            for call in &calls() {
                assert_eq!(
                    call_status(&gw, call).await,
                    status,
                    "{refusal:?} {}",
                    call.1
                );
            }
        }
    }

    #[tokio::test]
    async fn busy_is_409_with_retry_after_and_a_reason() {
        let gw = gateway(LibraryResponse::Error(ProtocolError::BinBusy));
        let res = send_json(test_app_with(gw.addr()), "DELETE", "/api/bin/tracks", None).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert!(res.headers().contains_key("retry-after"));
        let body = body_json(res).await;
        assert_eq!(body["reason"], "busy");
        assert!(body["error"].is_string());
    }

    #[tokio::test]
    async fn a_failed_purge_says_what_it_did_and_why_it_stopped() {
        let gw = gateway(LibraryResponse::Error(ProtocolError::TrackPurgeFailed {
            hash: hash(),
            done: totals(),
            message: "disk".into(),
        }));
        let res = send_json(test_app_with(gw.addr()), "DELETE", "/api/bin/tracks", None).await;
        assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = body_json(res).await;
        assert_eq!(body["message"], "disk");
        assert_eq!(body["done"]["deleted"], 2);
    }

    #[tokio::test]
    async fn a_path_that_is_not_a_full_hash_is_422_and_the_library_is_not_asked() {
        let gw = gateway(LibraryResponse::TrackDeleted);
        for (method, path, body) in [
            ("DELETE", "/api/tracks/abc", None),
            ("DELETE", "/api/bin/tracks/sha256:abc", None),
            ("POST", "/api/bin/tracks/zz/restore", Some(json!({}))),
        ] {
            let res = send_json(test_app_with(gw.addr()), method, path, body.as_ref()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{path}");
            assert!(body_json(res).await["error"].is_string());
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_the_one_asked_for_is_502() {
        let gw = gateway(LibraryResponse::Pong);
        for call in &calls() {
            assert_eq!(
                call_status(&gw, call).await,
                StatusCode::BAD_GATEWAY,
                "{}",
                call.1
            );
        }
    }

    #[tokio::test]
    async fn without_a_gateway_every_track_bin_route_is_503() {
        for call in &calls() {
            let res = send_json(test_app(), call.0, &call.1, call.2.as_ref()).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{}", call.1);
        }
    }
}

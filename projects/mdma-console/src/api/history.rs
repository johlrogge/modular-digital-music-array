//! Recently played for the new web UI (ADR-017 §2.10):
//! `GET /api/history?limit=50&before=<ms>&before_hash=<hash>`.
//! The console counts nothing: it asks the library for a page of the plays its one fold lists
//! (`RecentPlays`) and answers with it.
//!
//! - 200: `{plays: [{hash, at_ms}], next}`, newest first. `next` is `{at_ms, hash}` of the last play
//!   shown, which the following page sends back as `before` and `before_hash`; `null` when nothing
//!   older is left;
//! - 400: a `limit` of 0 or above `MAX_LIMIT`, or only one of `before` and `before_hash` (the
//!   library is not asked);
//! - 503: no gateway; every library failure is classified by `library_failure_status`.

use super::{fail, gw, json_or_failure, library, unexpected_library_response};
use crate::AppState;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::Response,
};
use gateway_client::{LibraryRequest, LibraryResponse};
use library_ipc_client::{ContentHash, PlayCursor, RecentPlay, UnixMillis};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Plays in a page when the request names no `limit`.
pub const DEFAULT_LIMIT: usize = 50;
/// The most plays one page may hold.
pub const MAX_LIMIT: usize = 200;

#[derive(Debug, Deserialize)]
pub struct HistoryParams {
    limit: Option<usize>,
    /// With `before_hash`: the cursor, the last play of the page before (`next`).
    before: Option<UnixMillis>,
    before_hash: Option<String>,
}

/// `GET /api/history`.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HistoryParams>,
) -> Response {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return fail(
            StatusCode::BAD_REQUEST,
            format!("limit must be 1 to {MAX_LIMIT}"),
        );
    }
    let before = match (params.before, params.before_hash) {
        (None, None) => None,
        (Some(at_ms), Some(hash)) => Some(PlayCursor {
            at_ms,
            hash: ContentHash::new(hash),
        }),
        _ => {
            return fail(
                StatusCode::BAD_REQUEST,
                "before and before_hash go together".to_string(),
            )
        }
    };
    // One more than the page, to know whether an older play is left.
    let request = LibraryRequest::RecentPlays {
        limit: limit + 1,
        before,
    };
    json_or_failure(
        gw(&state, move |client| match library(client, &request)? {
            LibraryResponse::RecentPlays(plays) => Ok(page(plays, limit)),
            _ => Err(unexpected_library_response()),
        })
        .await,
    )
}

/// The page of `limit` plays of `plays` (which hold one more when an older play is left).
fn page(mut plays: Vec<RecentPlay>, limit: usize) -> Page {
    let more = plays.len() > limit;
    plays.truncate(limit);
    let next = plays.last().filter(|_| more).map(RecentPlay::cursor);
    Page { plays, next }
}

/// The body: the plays as the library states them, and the cursor of the page after them.
#[derive(Debug, Serialize)]
struct Page {
    plays: Vec<RecentPlay>,
    next: Option<PlayCursor>,
}

#[cfg(test)]
mod tests {
    use crate::test_support::{
        body_json, library_ok, send_json, test_app, test_app_with, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{ContentHash, ProtocolError, RecentPlay, UnixMillis};
    use serde_json::json;

    fn play(hash: &str, at_ms: i64) -> RecentPlay {
        RecentPlay {
            hash: ContentHash::new(hash),
            at_ms: UnixMillis::new(at_ms),
        }
    }

    fn history_gateway(answer: LibraryResponse) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::RecentPlays { .. },
            } => library_ok(answer.clone()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    #[tokio::test]
    async fn a_full_page_names_the_cursor_of_the_next_and_asks_for_one_more() {
        let gw = history_gateway(LibraryResponse::RecentPlays(vec![
            play("sha256:b", 300),
            play("sha256:a", 200),
            play("sha256:c", 100),
        ]));
        let res = send_json(
            test_app_with(gw.addr()),
            "GET",
            "/api/history?limit=2&before=400&before_hash=sha256:z",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "plays": [
                    {"hash": "sha256:b", "at_ms": 300},
                    {"hash": "sha256:a", "at_ms": 200},
                ],
                "next": {"hash": "sha256:a", "at_ms": 200},
            })
        );
        match &gw.requests()[..] {
            [GatewayRequest::Library {
                request: LibraryRequest::RecentPlays { limit, before },
            }] => {
                assert_eq!(*limit, 3);
                let cursor = before.as_ref().expect("the cursor is forwarded");
                assert_eq!(cursor.at_ms, UnixMillis::new(400));
                assert_eq!(cursor.hash.as_str(), "sha256:z");
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn the_last_page_has_no_cursor_and_the_default_limit_is_fifty() {
        let gw = history_gateway(LibraryResponse::RecentPlays(vec![play("sha256:a", 5)]));
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/history", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({"plays": [{"hash": "sha256:a", "at_ms": 5}], "next": null})
        );
        match &gw.requests()[..] {
            [GatewayRequest::Library {
                request: LibraryRequest::RecentPlays { limit, before },
            }] => assert_eq!((*limit, before.is_none()), (51, true)),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_bad_limit_or_half_a_cursor_is_400_and_the_library_is_not_asked() {
        let gw = history_gateway(LibraryResponse::RecentPlays(vec![]));
        for path in [
            "/api/history?limit=0",
            "/api/history?limit=201",
            "/api/history?before=5",
            "/api/history?before_hash=sha256:a",
        ] {
            let res = send_json(test_app_with(gw.addr()), "GET", path, None).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{path}");
            assert!(body_json(res).await["error"].is_string());
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_library_that_predates_it_is_502_not_an_empty_history() {
        let gw = history_gateway(LibraryResponse::Error(ProtocolError::InvalidRequest {
            message: "unknown variant `RecentPlays`".to_string(),
        }));
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/history", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(body_json(res).await["error"].is_string());
    }

    #[tokio::test]
    async fn another_answer_is_502_and_no_gateway_is_503() {
        let gw = history_gateway(LibraryResponse::Pong);
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/history", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let res = send_json(test_app(), "GET", "/api/history", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

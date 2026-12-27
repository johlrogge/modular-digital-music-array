//! Writes on the inbox for the Add music page: ingest or delete one file, and ingest them all. The
//! console decides nothing: it parses the path, forwards the request through the gateway, and
//! answers with what the library answered.
//!
//! - 200: `{path, success, pending, message, hash}` for one file (`pending`: a new file queued
//!   for the library's background worker, accepted and not stored yet, whatever its format; the
//!   inbox listing follows it), or a list of those for ingest-all (a refused file is
//!   `success: false` there);
//! - 400: a path that cannot be an inbox path; the library is not asked;
//! - 422: the library refused the file, `{error}` with its message;
//! - 503: no gateway; every other failure is classified by `library_failure_status`.

use super::{error_reply, fail, lib, library_failed, respond, Reply};
use crate::AppState;
use axum::{
    extract::State,
    http::StatusCode,
    response::{Json, Response},
};
use library_ipc_client::{ClientError, InboxPath, IngestResult};
use mdma_client::LibraryBackend;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Deserialize)]
pub struct PathBody {
    path: String,
}

/// One file's outcome.
#[derive(Debug, Serialize)]
struct IngestResultJson {
    path: String,
    success: bool,
    /// A new file queued for the background worker (ADR-037): accepted, not stored yet.
    /// `success` is true for it too (the page's summary counts it as ingested).
    pending: bool,
    message: String,
    hash: Option<String>,
}

impl IngestResultJson {
    fn new(path: &InboxPath, result: IngestResult) -> Self {
        let path = path.to_string();
        match result {
            IngestResult::Success { hash, message, .. } => Self {
                path,
                success: true,
                pending: false,
                message,
                hash: hash.map(|h| h.as_str().to_owned()),
            },
            IngestResult::Pending { message } => Self {
                path,
                success: true,
                pending: true,
                message,
                hash: None,
            },
            IngestResult::Failure { message } => Self {
                path,
                success: false,
                pending: false,
                message,
                hash: None,
            },
        }
    }
}

/// The inbox path from a request body, or the 400 response for one that cannot be (the library is
/// not asked).
#[allow(clippy::result_large_err)]
fn inbox_path(raw: &str) -> Result<InboxPath, Response> {
    InboxPath::new(raw).map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))
}

/// How the library answered a write on `path`: a file it refused is a 422 with its message as
/// `{error}`; any other failure is classified by `library_failed`.
fn one_file(result: Result<IngestResult, ClientError>, path: &InboxPath) -> Reply {
    match result {
        Ok(IngestResult::Failure { message }) => {
            error_reply(StatusCode::UNPROCESSABLE_ENTITY, message)
        }
        Ok(result) => (
            StatusCode::OK,
            serde_json::to_value(IngestResultJson::new(path, result)).unwrap_or_default(),
        ),
        Err(e) => library_failed(&e),
    }
}

/// Run `write` on the path of `body` against the library, or answer 400 for a path that cannot be
/// one.
async fn write_one(
    state: &Arc<AppState>,
    body: PathBody,
    write: fn(&LibraryBackend, &InboxPath) -> Result<IngestResult, ClientError>,
) -> Response {
    let path = match inbox_path(&body.path) {
        Ok(path) => path,
        Err(response) => return response,
    };
    respond(lib(state, move |backend| one_file(write(backend, &path), &path)).await)
}

/// `POST /api/inbox/delete {path}`: delete one file from the inbox without ingesting it.
pub async fn delete(State(state): State<Arc<AppState>>, Json(body): Json<PathBody>) -> Response {
    write_one(&state, body, LibraryBackend::delete_inbox_file).await
}

/// `POST /api/inbox/ingest {path}`: ingest one file from the inbox. Like ingest-all, the console
/// states no source, writer or facts: the library states the tags itself.
pub async fn ingest(State(state): State<Arc<AppState>>, Json(body): Json<PathBody>) -> Response {
    write_one(&state, body, LibraryBackend::ingest_file).await
}

/// `POST /ingest-all`: ingest every file in the inbox, one outcome per file.
pub async fn ingest_all(State(state): State<Arc<AppState>>) -> Response {
    respond(
        lib(&state, |backend| match backend.ingest_all() {
            Ok(items) => {
                let body: Vec<_> = items
                    .into_iter()
                    .map(|item| IngestResultJson::new(&item.path, item.result))
                    .collect();
                (
                    StatusCode::OK,
                    serde_json::to_value(body).unwrap_or_default(),
                )
            }
            Err(e) => library_failed(&e),
        })
        .await,
    )
}

#[cfg(test)]
mod tests {
    use crate::test_support::{
        body_json, library_ok, send_json, test_app, test_app_with, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{ContentHash, InboxPath, IngestAllItem, IngestResult, ProtocolError};
    use serde_json::{json, Value};

    /// A library that answers every inbox write with `answer`.
    fn inbox_gateway(answer: LibraryResponse) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request:
                    LibraryRequest::DeleteInboxFile { .. }
                    | LibraryRequest::IngestFile { .. }
                    | LibraryRequest::IngestAll,
            } => library_ok(answer.clone()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    fn path(name: &str) -> InboxPath {
        InboxPath::new(name).unwrap()
    }

    fn success(message: &str) -> IngestResult {
        IngestResult::Success {
            hash: Some(ContentHash::new("sha256:abc")),
            message: message.into(),
            warnings: Vec::new(),
        }
    }

    fn body(name: &str) -> Value {
        json!({ "path": name })
    }

    #[tokio::test]
    async fn deleting_sends_delete_inbox_file_and_is_200() {
        let gw = inbox_gateway(LibraryResponse::IngestResult(IngestResult::Success {
            hash: None,
            message: "Deleted: a.mp3".into(),
            warnings: Vec::new(),
        }));
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/inbox/delete",
            Some(&body("a.mp3")),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({"path": "a.mp3", "success": true, "pending": false,
                   "message": "Deleted: a.mp3", "hash": null})
        );
        match &gw.requests()[..] {
            [GatewayRequest::Library {
                request: LibraryRequest::DeleteInboxFile { path: got },
            }] => assert_eq!(*got, path("a.mp3")),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn ingesting_sends_ingest_file_with_no_source_writer_or_facts() {
        let gw = inbox_gateway(LibraryResponse::IngestResult(success("Ingested")));
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/inbox/ingest",
            Some(&body("a.flac")),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({"path": "a.flac", "success": true, "pending": false,
                   "message": "Ingested", "hash": "sha256:abc"})
        );
        match &gw.requests()[..] {
            [GatewayRequest::Library {
                request:
                    LibraryRequest::IngestFile {
                        path: got,
                        source: None,
                        writer: None,
                        facts,
                    },
            }] => {
                assert_eq!(*got, path("a.flac"));
                assert!(facts.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_nested_path_is_forwarded_whole_and_answered_by_its_relative_path() {
        let nested = "Artist/Album/01 Track.flac";
        let gw = inbox_gateway(LibraryResponse::IngestResult(success("Ingested")));
        for route in ["/api/inbox/delete", "/api/inbox/ingest"] {
            let res = send_json(test_app_with(gw.addr()), "POST", route, Some(&body(nested))).await;
            assert_eq!(res.status(), StatusCode::OK, "{route}");
            assert_eq!(body_json(res).await["path"], json!(nested), "{route}");
        }
        match &gw.requests()[..] {
            [GatewayRequest::Library {
                request: LibraryRequest::DeleteInboxFile { path: deleted },
            }, GatewayRequest::Library {
                request: LibraryRequest::IngestFile { path: ingested, .. },
            }] => {
                assert_eq!(*deleted, path(nested));
                assert_eq!(*ingested, path(nested));
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_file_queued_for_conversion_is_200_pending() {
        let gw = inbox_gateway(LibraryResponse::IngestResult(IngestResult::Pending {
            message: "Converting".into(),
        }));
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/inbox/ingest",
            Some(&body("a.aiff")),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert_eq!(json["success"], json!(true));
        assert_eq!(json["pending"], json!(true));
    }

    #[tokio::test]
    async fn a_refusal_passes_the_librarys_message_through_as_422_error() {
        let gw = inbox_gateway(LibraryResponse::IngestResult(IngestResult::Failure {
            message: "Cannot delete a.aiff while it is waiting to be converted".into(),
        }));
        for route in ["/api/inbox/delete", "/api/inbox/ingest"] {
            let res = send_json(
                test_app_with(gw.addr()),
                "POST",
                route,
                Some(&body("a.aiff")),
            )
            .await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{route}");
            assert_eq!(
                body_json(res).await,
                json!({"error": "Cannot delete a.aiff while it is waiting to be converted"})
            );
        }
    }

    #[tokio::test]
    async fn an_invalid_path_is_400_and_the_library_is_not_asked() {
        let gw = inbox_gateway(LibraryResponse::IngestResult(success("x")));
        for route in ["/api/inbox/delete", "/api/inbox/ingest"] {
            for bad in [
                "",
                "/etc/passwd",
                "../x.mp3",
                "a/../b.mp3",
                "a//b.mp3",
                ".hidden/x.mp3",
                "a/._x.mp3",
            ] {
                let res =
                    send_json(test_app_with(gw.addr()), "POST", route, Some(&body(bad))).await;
                assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{route} {bad:?}");
                assert!(body_json(res).await["error"].is_string());
            }
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_library_error_is_classified() {
        let gw = inbox_gateway(LibraryResponse::Error(ProtocolError::Internal {
            message: "boom".into(),
        }));
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/inbox/delete",
            Some(&body("a.mp3")),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(body_json(res).await["error"].is_string());
    }

    /// A full disk lasts until someone acts (502, the library's words); a library the gateway
    /// cannot reach is "not now" (503): the page tells only the second to try again.
    #[tokio::test]
    async fn a_full_disk_is_502_and_an_unreachable_library_is_503_on_every_inbox_write() {
        let full = inbox_gateway(LibraryResponse::Error(ProtocolError::Internal {
            message: "disk full".into(),
        }));
        let down = FakeGateway::start(|_| {
            GatewayResponse::service_unreachable("library", "recv failed: Timed out")
        });
        for (route, body) in [
            ("/api/inbox/delete", Some(body("a.mp3"))),
            ("/api/inbox/ingest", Some(body("a.mp3"))),
            ("/ingest-all", None),
        ] {
            let res = send_json(test_app_with(full.addr()), "POST", route, body.as_ref()).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{route}");
            let said = body_json(res).await["error"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            assert!(said.contains("disk full"), "{route}: {said}");
            let res = send_json(test_app_with(down.addr()), "POST", route, body.as_ref()).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{route}");
            let said = body_json(res).await["error"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            assert!(
                said.contains("library service unreachable"),
                "{route}: {said}"
            );
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_not_an_ingest_result_is_502() {
        let gw = inbox_gateway(LibraryResponse::Pong);
        for (route, body) in [
            ("/api/inbox/delete", Some(body("a.mp3"))),
            ("/api/inbox/ingest", Some(body("a.mp3"))),
            ("/ingest-all", None),
        ] {
            let res = send_json(test_app_with(gw.addr()), "POST", route, body.as_ref()).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{route}");
        }
    }

    #[tokio::test]
    async fn ingest_all_goes_through_the_gateway_with_one_outcome_per_file() {
        let gw = inbox_gateway(LibraryResponse::IngestAllResult(vec![
            IngestAllItem {
                path: path("a.flac"),
                result: success("Ingested"),
            },
            IngestAllItem {
                path: path("b.aiff"),
                result: IngestResult::Pending {
                    message: "Converting".into(),
                },
            },
            IngestAllItem {
                path: path("c.mp3"),
                result: IngestResult::Failure {
                    message: "bad".into(),
                },
            },
        ]));
        let res = send_json(test_app_with(gw.addr()), "POST", "/ingest-all", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!([
                {"path": "a.flac", "success": true, "pending": false,
                 "message": "Ingested", "hash": "sha256:abc"},
                {"path": "b.aiff", "success": true, "pending": true,
                 "message": "Converting", "hash": null},
                {"path": "c.mp3", "success": false, "pending": false,
                 "message": "bad", "hash": null},
            ])
        );
        match &gw.requests()[..] {
            [GatewayRequest::Library {
                request: LibraryRequest::IngestAll,
            }] => {}
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn without_a_gateway_every_inbox_write_is_503() {
        for (route, body) in [
            ("/api/inbox/delete", Some(body("a.mp3"))),
            ("/api/inbox/ingest", Some(body("a.mp3"))),
            ("/ingest-all", None),
        ] {
            let res = send_json(test_app(), "POST", route, body.as_ref()).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{route}");
        }
    }
}

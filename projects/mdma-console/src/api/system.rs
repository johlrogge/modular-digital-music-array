//! Node-level reads for the settings pages. `GET /api/inbox` lists the files waiting in the inbox
//! (the same queue the library reports), as paths relative to the inbox. `GET /api/packages`
//! lists the installed packages and the updates the last check found.

use super::{gw, json_or_failure, library, unexpected_library_response};
use crate::types::PackageName;
use crate::{AppState, PackageView};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use gateway_client::{LibraryRequest, LibraryResponse};
use library_ipc_client::{ConversionState, InboxConversion, InboxPath};
use serde::Serialize;
use std::sync::Arc;

/// An inbox file and where the conversion worker has it (ADR-037).
#[derive(Debug, Serialize)]
pub struct InboxFileView {
    path: String,
    /// `idle` (the worker does not hold it), `queued`, `converting`, `retrying` or `failed`.
    state: &'static str,
    /// Of a `retrying` file: the failures so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    attempt: Option<u32>,
    /// Of a `retrying` or `failed` file: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// A recent conversion that ended in the library, and what it went on without.
#[derive(Debug, Serialize)]
pub struct InboxDoneView {
    path: String,
    /// The track it is in the library.
    hash: String,
    warnings: Vec<String>,
    /// The library had the file already: nothing new was stored, the inbox copy was removed.
    already_in_library: bool,
}

/// What `GET /api/inbox` answers.
#[derive(Debug, Serialize)]
pub struct InboxView {
    files: Vec<InboxFileView>,
    /// Newest first.
    done: Vec<InboxDoneView>,
    /// What an upload takes (`.flac`, `.aiff`, ..., `.zip`), for the file input's
    /// `accept`: derived from the ingest policy, so the page cannot drift from it.
    accept: Vec<String>,
    /// The most bytes one uploaded file may have: the page refuses a larger one before it sends
    /// a byte (a browser sees a refusal sent while it is still sending as a reset connection).
    max_bytes: u64,
}

/// The files waiting in the inbox with the state the worker reports for each, and the
/// outcomes it remembers.
fn inbox_view(
    paths: Vec<InboxPath>,
    conversions: Vec<InboxConversion>,
    max_bytes: u64,
) -> InboxView {
    let files = paths
        .into_iter()
        .map(|path| {
            let held = conversions
                .iter()
                .find(|c| c.path == path && !matches!(c.state, ConversionState::Done { .. }));
            let (state, attempt, error) = match held.map(|c| &c.state) {
                Some(ConversionState::Queued) => ("queued", None, None),
                Some(ConversionState::Converting) => ("converting", None, None),
                Some(ConversionState::Retrying {
                    attempt,
                    last_error,
                }) => ("retrying", Some(*attempt), Some(last_error.clone())),
                Some(ConversionState::Failed { message }) => {
                    ("failed", None, Some(message.clone()))
                }
                Some(ConversionState::Unknown) => ("unknown", None, None),
                Some(ConversionState::Done { .. }) | None => ("idle", None, None),
            };
            InboxFileView {
                path: path.into(),
                state,
                attempt,
                error,
            }
        })
        .collect();
    let done = conversions
        .into_iter()
        .filter_map(|c| match c.state {
            ConversionState::Done {
                hash,
                warnings,
                already_in_library,
            } => Some(InboxDoneView {
                path: c.path.into(),
                hash: hash.to_string(),
                warnings: warnings.iter().map(|w| w.to_string()).collect(),
                already_in_library,
            }),
            _ => None,
        })
        .collect();
    InboxView {
        files,
        done,
        accept: inbox_utils::upload_accept(),
        max_bytes,
    }
}

/// `GET /api/inbox`: the files waiting in the inbox, as the library lists them, each with its
/// conversion state, and the conversions that ended recently. A library that cannot report
/// conversions (an older one) reports none: the list is still the list.
pub async fn inbox(State(state): State<Arc<AppState>>) -> Response {
    let max_bytes = state.upload_max_bytes;
    json_or_failure(
        gw(&state, move |client| {
            let paths = match library(client, &LibraryRequest::GetInboxQueue)? {
                LibraryResponse::InboxQueue(paths) => paths,
                _ => return Err(unexpected_library_response()),
            };
            let conversions = match library(client, &LibraryRequest::GetStatus) {
                Ok(LibraryResponse::Status(status)) => status.conversions,
                _ => Vec::new(),
            };
            Ok(inbox_view(paths, conversions, max_bytes))
        })
        .await,
    )
}

/// `GET /api/packages`: the installed MDMA packages, each with the version an update would bring
/// (`update_version`, null when it is current). The installed list is read afresh; when that fails
/// the last one read is used. Updates are those the last check found.
pub async fn packages(State(state): State<Arc<AppState>>) -> Response {
    match crate::packages::list_installed().await {
        Ok(pkgs) => *state.packages.lock().await = pkgs,
        Err(e) => tracing::warn!(error = %e, "Failed to list packages"),
    }
    Json(package_views(&state).await).into_response()
}

/// `GET /api/update-status`: how the last update-all or plugin install stands, `{job: {kind:
/// update} | {kind: install, package}, state: running|ok|failed, code, log_tail}`, or null when
/// none has run. Read from the helper's files, without sudo.
pub async fn update_status() -> Response {
    Json(crate::packages::last_update().await).into_response()
}

/// `GET /api/plugins`: the optional plugins the synced repository index offers that are not
/// installed, `[{name, version, description}]`. It never syncs: the list is as fresh as the last
/// "Check for updates". A failure is a 500 `{"error": ...}`, never an empty list.
pub async fn plugins() -> Response {
    match crate::packages::list_plugins().await {
        Ok(list) => Json(list).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "Failed to list plugins");
            super::package_failure(&e)
        }
    }
}

/// `POST /api/plugins/:name/install`: start installing the optional plugin `name` and answer 202
/// at once; the client follows it through `/api/update-status`, as for an update. A name that is
/// not a valid package name is a 400; whether it is a plugin the helper decides itself, from the
/// repository index, and refuses with its reason (a 422 carrying what it said).
pub async fn install_plugin(Path(name): Path<String>) -> Response {
    let name = match PackageName::new(&name) {
        Ok(name) => name,
        Err(e) => return super::fail(StatusCode::BAD_REQUEST, e.to_string()),
    };
    match crate::packages::install_plugin(&name).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => {
            tracing::error!(plugin = %name, error = %e, "Failed to start the plugin install");
            super::package_failure(&e)
        }
    }
}

/// The cached installed packages, each with the update the last check found for it.
async fn package_views(state: &AppState) -> Vec<PackageView> {
    let installed = state.packages.lock().await;
    let updates = state.updates.lock().await;
    installed
        .iter()
        .map(|pkg| PackageView::from_installed(pkg, &updates))
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::test_support::{
        body_json, library_ok, send_json, test_app, test_app_with, FakeGateway,
    };
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{
        ContentHash, ConversionState, InboxConversion, InboxPath, IngestWarning, ProtocolError,
        ServiceStatus,
    };
    use serde_json::json;

    fn inbox_gateway(answer: LibraryResponse) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetInboxQueue,
            } => library_ok(answer.clone()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    /// A gateway that answers the queue and the status (with `conversions`).
    fn inbox_gateway_with_status(
        paths: Vec<InboxPath>,
        conversions: Vec<InboxConversion>,
    ) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetInboxQueue,
            } => library_ok(LibraryResponse::InboxQueue(paths.clone())),
            GatewayRequest::Library {
                request: LibraryRequest::GetStatus,
            } => library_ok(LibraryResponse::Status(ServiceStatus {
                version: "1".into(),
                tracks_indexed: 0,
                facts_count: 0,
                inbox_queue_size: paths.len(),
                uptime_seconds: 0,
                unparseable_lines: 0,
                newer_kinds: 0,
                conversions: conversions.clone(),
            })),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    fn held(name: &str, state: ConversionState) -> InboxConversion {
        InboxConversion {
            path: InboxPath::new(name).unwrap(),
            state,
        }
    }

    /// A node that cannot report conversions: every file is idle, nothing is done.
    #[tokio::test]
    async fn the_inbox_is_the_librarys_queue_with_every_file_idle() {
        let gw = inbox_gateway(LibraryResponse::InboxQueue(vec![
            InboxPath::new("a.flac").unwrap(),
            InboxPath::new("sub/b.mp3").unwrap(),
        ]));
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "files": [
                    {"path": "a.flac", "state": "idle"},
                    {"path": "sub/b.mp3", "state": "idle"},
                ],
                "done": [],
                "accept": inbox_utils::upload_accept(),
                "max_bytes": inbox_utils::UPLOAD_MAX_BYTES,
            })
        );
    }

    /// A file in a subfolder is matched with its conversion by its relative path.
    #[tokio::test]
    async fn a_nested_file_carries_the_state_of_its_own_path() {
        let gw = inbox_gateway_with_status(
            ["A/01.aiff", "B/01.aiff"]
                .map(|n| InboxPath::new(n).unwrap())
                .to_vec(),
            vec![held("B/01.aiff", ConversionState::Queued)],
        );
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        let body = body_json(res).await;
        assert_eq!(
            body["files"],
            json!([
                {"path": "A/01.aiff", "state": "idle"},
                {"path": "B/01.aiff", "state": "queued"},
            ])
        );
    }

    /// The upload's file input takes what ingest takes, AIFF in both spellings
    /// included, and ZIP archives.
    #[tokio::test]
    async fn the_inbox_says_which_extensions_an_upload_takes() {
        let gw = inbox_gateway(LibraryResponse::InboxQueue(vec![]));
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        let body = body_json(res).await;
        let accept: Vec<&str> = body["accept"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for ext in [".flac", ".mp3", ".wav", ".m4a", ".aiff", ".aif", ".zip"] {
            assert!(accept.contains(&ext), "{ext} missing from {accept:?}");
        }
    }

    #[tokio::test]
    async fn each_file_carries_the_state_the_worker_reports_and_the_recent_outcomes_follow() {
        let gw = inbox_gateway_with_status(
            ["a.aiff", "b.aiff", "c.aiff", "d.aiff", "e.flac"]
                .map(|n| InboxPath::new(n).unwrap())
                .to_vec(),
            vec![
                held("a.aiff", ConversionState::Converting),
                held("b.aiff", ConversionState::Queued),
                held(
                    "c.aiff",
                    ConversionState::Retrying {
                        attempt: 2,
                        last_error: "no flac".into(),
                    },
                ),
                held(
                    "d.aiff",
                    ConversionState::Failed {
                        message: "gave up".into(),
                    },
                ),
                held(
                    "f.aiff",
                    ConversionState::Done {
                        hash: ContentHash::new("sha256:abc"),
                        warnings: vec![IngestWarning::StoredAsAiff { reason: "r".into() }],
                        already_in_library: false,
                    },
                ),
                held(
                    "g.aiff",
                    ConversionState::Done {
                        hash: ContentHash::new("sha256:def"),
                        warnings: Vec::new(),
                        already_in_library: true,
                    },
                ),
            ],
        );
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "files": [
                    {"path": "a.aiff", "state": "converting"},
                    {"path": "b.aiff", "state": "queued"},
                    {"path": "c.aiff", "state": "retrying", "attempt": 2, "error": "no flac"},
                    {"path": "d.aiff", "state": "failed", "error": "gave up"},
                    {"path": "e.flac", "state": "idle"},
                ],
                "done": [
                    {"path": "f.aiff", "hash": "sha256:abc",
                     "warnings": ["not converted to FLAC, kept in its original format (r)"],
                     "already_in_library": false},
                    {"path": "g.aiff", "hash": "sha256:def", "warnings": [],
                     "already_in_library": true},
                ],
                "accept": inbox_utils::upload_accept(),
                "max_bytes": inbox_utils::UPLOAD_MAX_BYTES,
            })
        );
    }

    /// A finished conversion of a name is not the state of a file of that name that
    /// has arrived in the inbox since.
    #[tokio::test]
    async fn a_finished_outcome_does_not_mark_a_new_file_of_the_same_name() {
        let gw = inbox_gateway_with_status(
            vec![InboxPath::new("a.aiff").unwrap()],
            vec![held(
                "a.aiff",
                ConversionState::Done {
                    hash: ContentHash::new("sha256:abc"),
                    warnings: Vec::new(),
                    already_in_library: false,
                },
            )],
        );
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        let body = body_json(res).await;
        assert_eq!(body["files"], json!([{"path": "a.aiff", "state": "idle"}]));
        assert_eq!(body["done"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_empty_inbox_is_an_empty_list() {
        let gw = inbox_gateway(LibraryResponse::InboxQueue(vec![]));
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["files"], json!([]));
        assert_eq!(body["done"], json!([]));
    }

    #[tokio::test]
    async fn an_answer_that_is_not_the_queue_is_502() {
        let gw = inbox_gateway(LibraryResponse::Pong);
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn a_library_failure_is_classified() {
        let gw = inbox_gateway(LibraryResponse::Error(ProtocolError::Internal {
            message: "boom".into(),
        }));
        let res = send_json(test_app_with(gw.addr()), "GET", "/api/inbox", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(body_json(res).await["error"].is_string());
    }

    /// Only a valid package name gets as far as the helper; the helper itself then decides
    /// whether it is a plugin. (These never reach it: the answer is the console's own.)
    #[tokio::test]
    async fn installing_a_plugin_with_an_invalid_name_is_a_400() {
        for name in ["vim", "mdma-A", "mdma-", "mdma-a%3Bid", "mdma-a%2Fb"] {
            let path = format!("/api/plugins/{name}/install");
            let res = send_json(test_app(), "POST", &path, None).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{name}");
            let said = body_json(res).await["error"].as_str().unwrap().to_string();
            assert!(said.contains("not an MDMA package name"), "{said}");
        }
    }

    #[test]
    fn a_refusal_is_a_422_with_its_reason_and_other_failures_are_500() {
        use crate::packages::PackageError;
        let refused = PackageError::Refused("mdma-x is not in the MDMA repository".into());
        assert_eq!(
            crate::api::package_status(&refused),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        for other in [
            PackageError::UpdateRunning,
            PackageError::CommandFailed("boom".into()),
        ] {
            assert_eq!(
                crate::api::package_status(&other),
                StatusCode::INTERNAL_SERVER_ERROR
            );
        }
    }

    #[tokio::test]
    async fn a_refusal_reaches_the_client_as_a_422_with_the_helpers_words() {
        let res = crate::api::package_failure(&crate::packages::PackageError::Refused(
            "mdma-x is not in the MDMA repository".into(),
        ));
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body_json(res).await["error"],
            "mdma-x is not in the MDMA repository"
        );
    }

    #[tokio::test]
    async fn without_a_gateway_it_is_503() {
        let res = send_json(test_app(), "GET", "/api/inbox", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    async fn state_with(
        packages: Vec<(&str, &str)>,
        updates: Vec<(&str, &str, &str)>,
    ) -> std::sync::Arc<crate::AppState> {
        let state = crate::test_support::test_state("ipc:///nonexistent/gateway.sock");
        *state.packages.lock().await = packages
            .into_iter()
            .map(|(name, version)| crate::packages::InstalledPackage {
                name: crate::types::PackageName::new(name).unwrap(),
                version: version.into(),
                optional: false,
            })
            .collect();
        *state.updates.lock().await = updates
            .into_iter()
            .map(|(name, current, new)| crate::packages::AvailableUpdate {
                name: crate::types::PackageName::new(name).unwrap(),
                current_version: current.into(),
                new_version: new.into(),
            })
            .collect();
        state
    }

    #[tokio::test]
    async fn packages_list_name_version_and_the_update_when_there_is_one() {
        let state = state_with(
            vec![("mdma-console", "0.41.0_1"), ("mdma-library", "0.41.0_1")],
            vec![("mdma-console", "0.41.0_1", "0.42.0_1")],
        )
        .await;
        assert_eq!(
            serde_json::to_value(super::package_views(&state).await).unwrap(),
            json!([
                {"name": "mdma-console", "version": "0.41.0_1", "update_version": "0.42.0_1", "optional": false},
                {"name": "mdma-library", "version": "0.41.0_1", "update_version": null, "optional": false},
            ])
        );
    }

    #[tokio::test]
    async fn an_update_that_was_installed_since_is_no_longer_pending() {
        let state = state_with(
            vec![("mdma-console", "2"), ("mdma-library", "1")],
            vec![("mdma-console", "1", "2"), ("mdma-library", "1", "2")],
        )
        .await;
        assert_eq!(
            serde_json::to_value(super::package_views(&state).await).unwrap(),
            json!([
                {"name": "mdma-console", "version": "2", "update_version": null, "optional": false},
                {"name": "mdma-library", "version": "1", "update_version": "2", "optional": false},
            ])
        );
    }

    #[tokio::test]
    async fn no_packages_is_an_empty_list() {
        let state = state_with(vec![], vec![]).await;
        assert_eq!(
            serde_json::to_value(super::package_views(&state).await).unwrap(),
            json!([])
        );
    }
}

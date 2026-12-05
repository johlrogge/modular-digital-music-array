//! The recordings' bin (ADR-039 §11): `mdma recordings delete | restore | purge | empty` for the
//! console. Each is one request to the node's recordings source, which writes the facts and does
//! the deleting; the console decides nothing.
//!
//! - `DELETE /api/recordings/:id`: move the recording to the bin. 200 with the updated row (its
//!   `state` is `binned`; binning one that is binned already succeeds). Like a playlist's delete
//!   it needs no confirmation: the restore is the undo;
//! - `POST /api/recordings/:id/restore`: bring it back. 200 with the row and `restoring: false`;
//!   for a purged recording whose card is attached the node starts a job that copies its audio
//!   back, and the answer is 202 with the row (still purged), `restoring: true`, `import_url`
//!   (where to follow the job) and `import` (how the job stood when the restore answered, an
//!   [`ImportView`]). On the 200 those two are null. The card not being attached is 409
//!   `purged_needs_card` with `device_name`;
//! - `GET /api/recordings/import`: how that job goes, as an [`ImportView`] (`state`: `idle`,
//!   `running`, `finished`, `stopped`, `failed`, with the words the CLI says, less the commands to
//!   run: `text` while it runs, `finished`, `stopped`, `failed`). It is not the playlist-import job of
//!   `/api/sources/:name/import`. The console keeps nothing between requests, so `eta_seconds` is
//!   null: a page that wants a time left computes it from the percents it has seen;
//! - `DELETE /api/recordings/bin/:id?confirm=true`: delete the audio of one recording in the bin
//!   for good. 200 `{id, freed, takes_deleted, takes_kept_shared}` (`freed` in bytes);
//! - `DELETE /api/recordings/bin?confirm=true`: the same for everything in the bin. 200
//!   `{recordings, freed, takes_deleted, takes_kept_shared}`.
//!
//! The two irreversible routes mirror the CLI's `--yes`: without `confirm=true` in the query the
//! answer is 422 `confirmation_required` and the source is not asked. (The playlist bin has no such
//! check; recordings are not text a person can type again.) The confirmation is in the query
//! because a `DELETE` has no body to speak of.
//!
//! Refusals are `{error, reason, ...}` by [`refusal_reply`], with the status of [`bin_status`]:
//! 404 `not_found` and `not_binned`; 409 only for `job_running` and `purged_needs_card`; 500
//! `purge_failed` (run it again: it finishes what was left) and `unknown`; 502 `library`; 503: the
//! node's recordings source, or its gateway, cannot be reached; 400: the id is not a recording id.

use super::list::ApiRecording;
use super::{ask_recordings, parse_recording_id, row_answer, row_response};
use crate::api::{refusal_reply, reply_response};
use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use gateway_client::SourceResponse;
use library_ipc_client::RecordingId;
use recordings_protocol::{
    BinError, ImportStatus, PurgeTotals, RecordingsRequest, RecordingsResponse, BIN_TIMEOUT,
    PURGE_TIMEOUT,
};
use recordings_view::{Eta, ImportView};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

/// The status of a refused bin request. Only a job that holds the node's one slot and a card that
/// is not attached are conflicts (a state the user can change and try again); a recording that is
/// not there, or not in the bin, is 404; a purge that stopped on a file, or a refusal this console
/// does not know, is the node's failure (500); the library the source could not use is 502.
fn bin_status(error: &BinError) -> StatusCode {
    match error {
        BinError::NotFound { .. } | BinError::NotBinned { .. } => StatusCode::NOT_FOUND,
        BinError::JobRunning | BinError::PurgedNeedsCard { .. } => StatusCode::CONFLICT,
        BinError::PurgeFailed { .. } | BinError::Unknown => StatusCode::INTERNAL_SERVER_ERROR,
        BinError::Library { .. } => StatusCode::BAD_GATEWAY,
    }
}

/// The reply for a refused bin request.
fn refused(error: &BinError) -> Response {
    reply_response(refusal_reply(bin_status(error), error))
}

/// What a source's answer to a bin request came to: `None` for an answer that is not one of those
/// the request is answered with.
type Read<T> = fn(SourceResponse) -> Option<Result<T, BinError>>;

/// Ask the recordings source `request` and read its answer with `read`; a refusal is the response.
#[allow(clippy::result_large_err)]
async fn ask_bin<T: Send + 'static>(
    state: &Arc<AppState>,
    timeout: Duration,
    request: RecordingsRequest,
    read: Read<T>,
) -> Result<T, Response> {
    ask_recordings(state, Some(timeout), request, read)
        .await?
        .map_err(|error| refused(&error))
}

fn binned(answer: SourceResponse) -> Option<Result<(), BinError>> {
    match answer {
        SourceResponse::Recordings(RecordingsResponse::Binned { .. }) => Some(Ok(())),
        SourceResponse::Recordings(RecordingsResponse::BinRefused { error }) => Some(Err(error)),
        _ => None,
    }
}

/// How a restore went at the node.
enum Restoration {
    /// The recording is out of the bin.
    Back,
    /// Its audio is being copied back from its card by a job on the node, which stood so when the
    /// restore was answered.
    Job(Box<ImportStatus>),
}

fn restored(answer: SourceResponse) -> Option<Result<Restoration, BinError>> {
    match answer {
        SourceResponse::Recordings(RecordingsResponse::Restored { .. }) => {
            Some(Ok(Restoration::Back))
        }
        SourceResponse::Recordings(RecordingsResponse::ImportStatus { status }) => {
            Some(Ok(Restoration::Job(Box::new(status))))
        }
        SourceResponse::Recordings(RecordingsResponse::BinRefused { error }) => Some(Err(error)),
        _ => None,
    }
}

fn purged(answer: SourceResponse) -> Option<Result<PurgeTotals, BinError>> {
    match answer {
        SourceResponse::Recordings(RecordingsResponse::Purged { totals, .. }) => Some(Ok(totals)),
        SourceResponse::Recordings(RecordingsResponse::BinRefused { error }) => Some(Err(error)),
        _ => None,
    }
}

fn emptied(answer: SourceResponse) -> Option<Result<(usize, PurgeTotals), BinError>> {
    match answer {
        SourceResponse::Recordings(RecordingsResponse::BinEmptied { recordings, totals }) => {
            Some(Ok((recordings, totals)))
        }
        SourceResponse::Recordings(RecordingsResponse::BinRefused { error }) => Some(Err(error)),
        _ => None,
    }
}

/// The query of the irreversible routes: `?confirm=true` says the user means it.
#[derive(Debug, Deserialize)]
pub struct Confirm {
    #[serde(default)]
    confirm: bool,
}

/// The 422 for an irreversible request that was not confirmed; `what` is what would go.
fn unconfirmed(confirm: &Confirm, what: &str) -> Option<Response> {
    if confirm.confirm {
        return None;
    }
    Some(reply_response((
        StatusCode::UNPROCESSABLE_ENTITY,
        serde_json::json!({
            "error": format!(
                "this permanently deletes {what}. It can't be undone; repeat the request with \
                 ?confirm=true to do it"
            ),
            "reason": "confirmation_required",
        }),
    )))
}

/// Where the page follows the copy-back of a restore.
const IMPORT_URL: &str = "/api/recordings/import";

/// The answer of a restore: the recording as the library has it now, and whether its audio is
/// still being copied back (then where to follow it, and how it stood when the restore answered).
#[derive(Debug, Serialize)]
struct RestoreAnswer {
    #[serde(flatten)]
    row: ApiRecording,
    restoring: bool,
    import_url: Option<&'static str>,
    import: Option<ImportView>,
}

/// The node's import status as the page shows it. The console keeps nothing between requests, so
/// it has seen no looks to tell a speed or a time left from.
fn import_view(status: &ImportStatus) -> ImportView {
    ImportView::new(status, &Eta::default())
}

/// The answer of a purge: which recording, and what it freed.
#[derive(Debug, Serialize)]
struct PurgeAnswer {
    id: RecordingId,
    #[serde(flatten)]
    totals: PurgeTotals,
    /// What it freed in the CLI's words (ADR-040), so the page does not count bytes itself.
    freed_text: String,
}

/// The answer of an empty: how many recordings were purged, and what it freed.
#[derive(Debug, Serialize)]
struct EmptyAnswer {
    recordings: usize,
    #[serde(flatten)]
    totals: PurgeTotals,
    /// What it freed in the CLI's words (ADR-040).
    freed_text: String,
}

/// `DELETE /api/recordings/:id`: move the recording to the bin; 200 with its row.
pub async fn bin_recording(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let id = match parse_recording_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match ask_bin(&state, BIN_TIMEOUT, RecordingsRequest::Bin { id }, binned).await {
        Ok(()) => row_response(&state, id).await,
        Err(response) => response,
    }
}

/// `POST /api/recordings/:id/restore`: bring the recording back; 200 with its row, or 202 when its
/// audio is being copied back from its card.
pub async fn restore(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let id = match parse_recording_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match ask_bin(
        &state,
        BIN_TIMEOUT,
        RecordingsRequest::Restore { id },
        restored,
    )
    .await
    {
        Ok(Restoration::Back) => {
            row_answer(&state, id, StatusCode::OK, |row| RestoreAnswer {
                row,
                restoring: false,
                import_url: None,
                import: None,
            })
            .await
        }
        Ok(Restoration::Job(status)) => {
            row_answer(&state, id, StatusCode::ACCEPTED, |row| RestoreAnswer {
                row,
                restoring: true,
                import_url: Some(IMPORT_URL),
                import: Some(import_view(&status)),
            })
            .await
        }
        Err(response) => response,
    }
}

/// The status in the source's answer; `None` for any other answer.
fn import_answer(answer: SourceResponse) -> Option<ImportStatus> {
    match answer {
        SourceResponse::Recordings(RecordingsResponse::ImportStatus { status }) => Some(status),
        _ => None,
    }
}

/// `GET /api/recordings/import`: how the node's import job goes, the job a restore of a purged
/// recording starts (and an import of a card, which the CLI starts). The node has one job slot and
/// keeps the status of the last job until the next starts. The status as an [`ImportView`], whose
/// `state` is `idle`, `running`, `finished`, `stopped` or `failed`.
pub async fn import_status(State(state): State<Arc<AppState>>) -> Response {
    match ask_recordings(
        &state,
        None,
        RecordingsRequest::GetImportStatus,
        import_answer,
    )
    .await
    {
        Ok(status) => Json(import_view(&status)).into_response(),
        Err(response) => response,
    }
}

/// `DELETE /api/recordings/bin/:id?confirm=true`: delete the audio of one recording in the bin for
/// good.
pub async fn purge(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(confirm): Query<Confirm>,
) -> Response {
    let id = match parse_recording_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    if let Some(response) = unconfirmed(&confirm, "the audio of this recording") {
        return response;
    }
    match ask_bin(
        &state,
        PURGE_TIMEOUT,
        RecordingsRequest::Purge { id },
        purged,
    )
    .await
    {
        Ok(totals) => Json(PurgeAnswer {
            id,
            freed_text: recordings_view::freed_text(&totals),
            totals,
        })
        .into_response(),
        Err(response) => response,
    }
}

/// `DELETE /api/recordings/bin?confirm=true`: delete the audio of every recording in the bin for
/// good.
pub async fn empty(State(state): State<Arc<AppState>>, Query(confirm): Query<Confirm>) -> Response {
    if let Some(response) = unconfirmed(&confirm, "the audio of every recording in the bin") {
        return response;
    }
    match ask_bin(&state, PURGE_TIMEOUT, RecordingsRequest::EmptyBin, emptied).await {
        Ok((recordings, totals)) => Json(EmptyAnswer {
            recordings,
            freed_text: recordings_view::freed_text(&totals),
            totals,
        })
        .into_response(),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_data::{node, recording, recording_id, usb};
    use super::import_view;
    use crate::test_support::{body_json, send_json, test_app, test_app_with, FakeGateway};
    use axum::http::StatusCode;
    use gateway_client::{GatewayRequest, ReplyBudget, SourceRequest};
    use library_ipc_client::ProtocolError;
    use pretty_assertions::assert_eq;
    use recordings_protocol::{
        BinError, ImportStatus, PurgeTotals, RecordingsRequest, RecordingsResponse, BIN_TIMEOUT,
        PURGE_TIMEOUT,
    };
    use serde_json::{json, Value};
    use storage_primitives::ByteSize;

    fn id() -> String {
        recording_id(1).to_string()
    }

    fn totals() -> PurgeTotals {
        PurgeTotals {
            freed: ByteSize::new(1_400_000_000),
            takes_deleted: 2,
            takes_kept_shared: 1,
        }
    }

    fn refusal(error: BinError) -> RecordingsResponse {
        RecordingsResponse::BinRefused { error }
    }

    /// The library answers `GetRecording` with the recording in `state`.
    fn library(state: &str) -> Result<library_ipc_client::RecordingInfo, ProtocolError> {
        Ok(recording(
            1,
            json!({"metadata": {"title": "Friday night"}, "state": state}),
        ))
    }

    /// One call of each route: method, path (the irreversible ones confirmed).
    fn calls() -> Vec<(&'static str, String)> {
        vec![
            ("DELETE", format!("/api/recordings/{}", id())),
            ("POST", format!("/api/recordings/{}/restore", id())),
            (
                "DELETE",
                format!("/api/recordings/bin/{}?confirm=true", id()),
            ),
            ("DELETE", "/api/recordings/bin?confirm=true".to_string()),
        ]
    }

    async fn call(gw: &FakeGateway, method: &str, path: &str) -> axum::response::Response {
        send_json(test_app_with(gw.addr()), method, path, None).await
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

    /// The reply budgets stated to the gateway with the source requests.
    fn budgets(gw: &FakeGateway) -> Vec<Option<ReplyBudget>> {
        gw.requests()
            .into_iter()
            .filter_map(|r| match r {
                GatewayRequest::Source { reply_within, .. } => Some(reply_within),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn delete_bins_the_recording_and_answers_its_row_within_the_bin_budget() {
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(1),
            },
            library("binned"),
        );
        let res = call(&gw, "DELETE", &format!("/api/recordings/{}", id())).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["id"], id());
        assert_eq!(body["state"], "binned");
        assert_eq!(body["title"], "Friday night");
        assert_eq!(
            asked(&gw),
            vec![RecordingsRequest::Bin {
                id: recording_id(1)
            }]
        );
        assert_eq!(budgets(&gw), vec![Some(ReplyBudget::new(BIN_TIMEOUT))]);
    }

    #[tokio::test]
    async fn restore_of_a_binned_recording_is_200_with_its_row_and_not_restoring() {
        let gw = node(
            RecordingsResponse::Restored {
                id: recording_id(1),
            },
            library("active"),
        );
        let res = call(&gw, "POST", &format!("/api/recordings/{}/restore", id())).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["id"], id());
        assert_eq!(body["state"], "active");
        assert_eq!(body["restoring"], false);
        assert_eq!(
            asked(&gw),
            vec![RecordingsRequest::Restore {
                id: recording_id(1)
            }]
        );
        assert_eq!(budgets(&gw), vec![Some(ReplyBudget::new(BIN_TIMEOUT))]);
    }

    fn device() -> recordings_protocol::DeviceId {
        "5b1ce000-0000-4000-8000-000020261201".parse().unwrap()
    }

    fn running(done: usize) -> ImportStatus {
        ImportStatus::Running(recordings_protocol::ImportProgress {
            device: device(),
            device_name: "DR-40X".into(),
            takes_new: 3,
            takes_known: 0,
            takes_done: done,
            bytes_total: ByteSize::new(3_000_000),
            bytes_done: ByteSize::new(1_000_000 * done as u64),
            current: None,
            finishing: None,
            failed: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            last_done: None,
            selection: None,
            skipped: vec![],
            restoring: Some(recording_id(1)),
        })
    }

    fn finished() -> ImportStatus {
        ImportStatus::Finished(recordings_protocol::ImportSummary {
            device: device(),
            device_name: "DR-40X".into(),
            takes_done: 3,
            takes_known: 0,
            bytes_done: ByteSize::new(3_000_000),
            failed: vec![],
            conflicts: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            finished_at: "2026-12-02T10:30:00Z".parse().unwrap(),
            last_done: None,
            selection: None,
            skipped: vec![],
            restoring: Some(recording_id(1)),
        })
    }

    fn failed() -> ImportStatus {
        ImportStatus::Failed {
            error: recordings_protocol::ImportError::RestorePartsMissing {
                recording: recording_id(1),
                missing: vec!["260314_0099.wav".into()],
            },
            progress: None,
        }
    }

    fn status_answer(status: ImportStatus) -> RecordingsResponse {
        RecordingsResponse::ImportStatus { status }
    }

    #[tokio::test]
    async fn restore_of_a_purged_recording_with_its_card_is_202_with_where_to_follow_it() {
        let gw = node(status_answer(running(1)), library("purged"));
        let res = call(&gw, "POST", &format!("/api/recordings/{}/restore", id())).await;
        assert_eq!(res.status(), StatusCode::ACCEPTED);
        let body = body_json(res).await;
        assert_eq!(body["id"], id());
        assert_eq!(body["state"], "purged");
        assert_eq!(body["restoring"], true);
        assert_eq!(body["import_url"], "/api/recordings/import");
        // The status the restore answered with, as the CLI words it.
        assert_eq!(
            body["import"],
            serde_json::to_value(import_view(&running(1))).unwrap()
        );
        assert_eq!(body["import"]["state"], "running");
        assert_eq!(body["import"]["restoring"], true);
        assert_eq!(body["import"]["takes_done"], 1);
        assert_eq!(body["import"]["takes_total"], 3);
        assert_eq!(body["import"]["percent"], 33);
        assert_eq!(budgets(&gw), vec![Some(ReplyBudget::new(BIN_TIMEOUT))]);
    }

    #[tokio::test]
    async fn the_200_of_a_restore_has_no_import_to_follow() {
        let gw = node(
            RecordingsResponse::Restored {
                id: recording_id(1),
            },
            library("active"),
        );
        let res = call(&gw, "POST", &format!("/api/recordings/{}/restore", id())).await;
        let body = body_json(res).await;
        assert_eq!(body["import_url"], json!(null));
        assert_eq!(body["import"], json!(null));
    }

    #[tokio::test]
    async fn the_import_status_is_the_view_whether_running_finished_or_failed() {
        for (status, state) in [
            (running(2), "running"),
            (finished(), "finished"),
            (failed(), "failed"),
            (ImportStatus::Idle, "idle"),
        ] {
            let gw = node(status_answer(status.clone()), library("purged"));
            let res = call(&gw, "GET", "/api/recordings/import").await;
            assert_eq!(res.status(), StatusCode::OK, "{state}");
            let body = body_json(res).await;
            assert_eq!(
                body,
                serde_json::to_value(import_view(&status)).unwrap(),
                "{state}"
            );
            assert_eq!(body["state"], state);
            assert_eq!(asked(&gw), vec![RecordingsRequest::GetImportStatus]);
        }
    }

    #[tokio::test]
    async fn the_import_view_says_what_the_cli_says_of_how_the_job_ended() {
        let gw = node(status_answer(finished()), library("purged"));
        let body = body_json(call(&gw, "GET", "/api/recordings/import").await).await;
        // No title is known to the console: the start of the recording's id stands for it.
        assert_eq!(
            body["finished"],
            format!("Restored {} (3 takes copied)", &id()[..8])
        );
        assert_eq!(body["restoring"], true);
        assert_eq!(body["eta_seconds"], json!(null));
        let gw = node(status_answer(failed()), library("purged"));
        let body = body_json(call(&gw, "GET", "/api/recordings/import").await).await;
        let why = body["failed"].as_str().unwrap();
        assert!(why.contains("260314_0099.wav"), "{why}");
    }

    #[tokio::test]
    async fn the_import_status_is_503_without_a_gateway_and_502_for_another_answer() {
        let res = send_json(test_app(), "GET", "/api/recordings/import", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(1),
            },
            library("binned"),
        );
        let res = call(&gw, "GET", "/api/recordings/import").await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn purge_answers_what_was_freed_within_the_purge_budget() {
        let gw = node(
            RecordingsResponse::Purged {
                id: recording_id(1),
                totals: totals(),
            },
            library("purged"),
        );
        let res = call(
            &gw,
            "DELETE",
            &format!("/api/recordings/bin/{}?confirm=true", id()),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "id": id(),
                "freed": 1_400_000_000u64,
                "takes_deleted": 2,
                "takes_kept_shared": 1,
                "freed_text": "freed 1.4 GB: 2 takes; 1 kept because other recordings use them",
            })
        );
        assert_eq!(
            asked(&gw),
            vec![RecordingsRequest::Purge {
                id: recording_id(1)
            }]
        );
        assert_eq!(budgets(&gw), vec![Some(ReplyBudget::new(PURGE_TIMEOUT))]);
    }

    #[tokio::test]
    async fn empty_answers_how_many_were_purged_within_the_purge_budget() {
        let gw = node(
            RecordingsResponse::BinEmptied {
                recordings: 3,
                totals: totals(),
            },
            library("purged"),
        );
        let res = call(&gw, "DELETE", "/api/recordings/bin?confirm=true").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "recordings": 3,
                "freed": 1_400_000_000u64,
                "takes_deleted": 2,
                "takes_kept_shared": 1,
                "freed_text": "freed 1.4 GB: 2 takes; 1 kept because other recordings use them",
            })
        );
        assert_eq!(asked(&gw), vec![RecordingsRequest::EmptyBin]);
        assert_eq!(budgets(&gw), vec![Some(ReplyBudget::new(PURGE_TIMEOUT))]);
    }

    #[test]
    fn the_purge_budget_is_stated_and_longer_than_the_bin_budget_and_the_transports() {
        assert!(PURGE_TIMEOUT > BIN_TIMEOUT);
        assert!(BIN_TIMEOUT > std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn each_refusal_has_its_status_and_reason_on_every_route() {
        let table: Vec<(BinError, StatusCode, &str)> = vec![
            (
                BinError::NotFound {
                    id: recording_id(1),
                },
                StatusCode::NOT_FOUND,
                "not_found",
            ),
            (
                BinError::NotBinned {
                    id: recording_id(1),
                },
                StatusCode::NOT_FOUND,
                "not_binned",
            ),
            (BinError::JobRunning, StatusCode::CONFLICT, "job_running"),
            (
                BinError::PurgedNeedsCard {
                    id: recording_id(1),
                    device_name: Some("DR-40X".into()),
                },
                StatusCode::CONFLICT,
                "purged_needs_card",
            ),
            (
                BinError::PurgeFailed {
                    recording: recording_id(1),
                    done: 0,
                    message: "permission denied".into(),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
                "purge_failed",
            ),
            (
                BinError::Unknown,
                StatusCode::INTERNAL_SERVER_ERROR,
                "unknown",
            ),
            (
                BinError::Library {
                    message: "down".into(),
                },
                StatusCode::BAD_GATEWAY,
                "library",
            ),
        ];
        for (error, status, reason) in table {
            let gw = node(refusal(error.clone()), library("binned"));
            for (method, path) in calls() {
                let res = call(&gw, method, &path).await;
                assert_eq!(res.status(), status, "{error:?} {path}");
                let body = body_json(res).await;
                assert_eq!(body["reason"], reason, "{error:?} {path}");
                assert_eq!(body["error"], error.to_string(), "{error:?} {path}");
            }
        }
    }

    #[tokio::test]
    async fn a_card_that_is_not_attached_names_the_device() {
        let gw = node(
            refusal(BinError::PurgedNeedsCard {
                id: recording_id(1),
                device_name: Some("DR-40X".into()),
            }),
            library("purged"),
        );
        let res = call(&gw, "POST", &format!("/api/recordings/{}/restore", id())).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_json(res).await,
            json!({
                "error": format!(
                    "the audio of the recording {} was purged; attach DR-40X and run restore again",
                    id()
                ),
                "reason": "purged_needs_card",
                "id": id(),
                "device_name": "DR-40X",
            })
        );
    }

    #[tokio::test]
    async fn purge_failed_keeps_its_fields_beside_the_reason() {
        let gw = node(
            refusal(BinError::PurgeFailed {
                recording: recording_id(1),
                done: 2,
                message: "permission denied".into(),
            }),
            library("binned"),
        );
        let res = call(&gw, "DELETE", "/api/recordings/bin?confirm=true").await;
        let body = body_json(res).await;
        assert_eq!(body["reason"], "purge_failed");
        assert_eq!(body["recording"], id());
        assert_eq!(body["done"], 2);
        assert_eq!(body["message"], "permission denied");
    }

    #[tokio::test]
    async fn purge_and_empty_without_confirmation_are_422_and_the_source_is_not_asked() {
        let gw = node(
            RecordingsResponse::BinEmptied {
                recordings: 1,
                totals: totals(),
            },
            library("binned"),
        );
        for path in [
            format!("/api/recordings/bin/{}", id()),
            format!("/api/recordings/bin/{}?confirm=false", id()),
            format!("/api/recordings/bin/{}?other=true", id()),
            "/api/recordings/bin".to_string(),
            "/api/recordings/bin?confirm=false".to_string(),
        ] {
            let res = call(&gw, "DELETE", &path).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{path}");
            let body: Value = body_json(res).await;
            assert_eq!(body["reason"], "confirmation_required", "{path}");
            assert!(
                body["error"].as_str().unwrap().contains("can't be undone"),
                "{path}"
            );
        }
        assert!(gw.requests().is_empty(), "nothing was asked of anyone");
    }

    #[tokio::test]
    async fn an_id_that_is_not_one_is_400_and_nothing_is_asked() {
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(1),
            },
            library("binned"),
        );
        for (method, path) in [
            ("DELETE", "/api/recordings/not-an-id"),
            ("POST", "/api/recordings/not-an-id/restore"),
            ("DELETE", "/api/recordings/bin/not-an-id?confirm=true"),
        ] {
            let res = call(&gw, method, path).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{path}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_the_one_asked_for_is_502() {
        let gw = node(
            RecordingsResponse::RenderStatus {
                status: recordings_protocol::RenderStatus::Idle,
            },
            library("binned"),
        );
        for (method, path) in calls() {
            let res = call(&gw, method, &path).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{path}");
        }
    }

    #[tokio::test]
    async fn a_gateway_that_cannot_be_reached_is_503_on_every_route() {
        for (method, path) in calls() {
            let res = send_json(test_app(), method, &path, None).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
            assert!(body_json(res).await["error"].is_string(), "{path}");
        }
    }
}

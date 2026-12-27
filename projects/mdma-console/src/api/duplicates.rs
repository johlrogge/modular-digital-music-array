//! Library > Manage > Find duplicates (ADR-013): the library's duplicate scan, and merging from
//! it. The console decides nothing: it asks `DedupScan { apply: false }` (which never merges) and
//! turns the answer into the page's view model (ADR-040): marks as their names, as `ApiTrack` has
//! them, the format and the reasons as people read them (the protocol's one wording,
//! `describe()`, shared with the CLI), and the unfinished merges as a count. A merge is the
//! library's `DedupMerge` (the copy a person chose to keep, the others merged into it) or
//! `DedupScan { apply: true }` (every safe group, and the unfinished merges).
//!
//! `GET /api/library/duplicates`:
//! - 200: `{groups: [{winner, automatic, reasons_text, members: [...]}], unfinished}`, groups in the
//!   library's order (automatic ones first), members winner first;
//! - 502: a refusal the library states (`library_failure_status`), or an answer that is not a
//!   scan (an old node);
//! - 503: no gateway, or the library cannot be reached.
//!
//! `POST /api/library/duplicates/merge {winner, losers}` and `POST .../merge-automatic`:
//! - 200: `{merged, finished, blobs_archived, errors}`: something was merged, or nothing failed
//!   (`errors` then says what is left, e.g. a file that could not be archived);
//! - 422: a merge with nothing to merge or of a copy into itself (`reason`: `no_losers`,
//!   `into_itself`), an unknown or ambiguous hash;
//! - 409: copies that are not (or no longer) one duplicate group (`reason`: `no_duplicates`,
//!   `not_a_duplicate`, or a newer node's kind), a purged copy to keep, a copy holding a fact
//!   from a newer mdma;
//! - 502: nothing was merged and the library says why (`errors`), or another refusal;
//! - 503: no gateway, or the library cannot be reached; 504: the console gave up waiting.
//!
//! Never an error with a success status.

use super::{forward, forward_with, Reply};
use crate::AppState;
use axum::{
    extract::{Json, State},
    http::StatusCode,
    response::Response,
};
use gateway_client::{LibraryRequest, LibraryResponse};
use library_ipc_client::{
    ContentHash, DedupApplyReport, DedupDisposition, DedupGroup, DedupMember, DedupScanReport,
    DedupUsage,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

/// How long a merge may take before the console gives up waiting. The gateway waits at most
/// 10 s for any library answer (`SERVICE_RECV_TIMEOUT` in mdma-gateway) and needs up to 5 s more
/// to hand it on, so this lets the gateway's answer decide instead of the 5 s a client waits by
/// default. Merging every safe group of a large library can take longer: the gateway then
/// answers an error (a 502 here) while the library goes on merging; looking again shows what is
/// left.
const MERGE_TIMEOUT: Duration = Duration::from_secs(20);

/// What a copy is used for: the library's counts, marks by name.
#[derive(Debug, Serialize)]
struct ApiDuplicateUsage {
    plays: usize,
    marks: Vec<String>,
    playlists: usize,
}

impl From<&DedupUsage> for ApiDuplicateUsage {
    fn from(u: &DedupUsage) -> Self {
        Self {
            plays: u.plays,
            marks: u.marks.iter().map(ToString::to_string).collect(),
            playlists: u.playlists,
        }
    }
}

/// One copy of a duplicate group.
#[derive(Debug, Serialize)]
struct ApiDuplicateMember {
    hash: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    /// RFC 3339.
    added: Option<String>,
    /// The purchase (source item id).
    item_id: Option<String>,
    deleted: bool,
    /// "FLAC", "MP3", ...
    format: Option<String>,
    bitrate_kbps: Option<u32>,
    sample_rate_hz: Option<u32>,
    file_size_bytes: Option<u64>,
    /// `null` when the node does not say (one that predates it).
    usage: Option<ApiDuplicateUsage>,
    /// Starts as kept on the page (the library's say; `false` from a node that predates it).
    preselected: bool,
}

impl From<&DedupMember> for ApiDuplicateMember {
    fn from(m: &DedupMember) -> Self {
        Self {
            hash: m.hash.as_str().to_owned(),
            title: m.title.clone(),
            artist: m.artist.clone(),
            album: m.album.clone(),
            added: m.added.clone(),
            item_id: m.item_id.clone(),
            deleted: m.deleted,
            format: m.format.as_ref().map(ToString::to_string),
            bitrate_kbps: m.audio.bitrate.map(|b| b.value()),
            sample_rate_hz: m.audio.sample_rate.map(|r| r.value()),
            file_size_bytes: m.audio.file_size.map(|s| s.bytes()),
            usage: m.usage.as_ref().map(ApiDuplicateUsage::from),
            preselected: m.preselected,
        }
    }
}

/// One duplicate group: `automatic` when a merge needs no confirmation, else why not, in words.
#[derive(Debug, Serialize)]
struct ApiDuplicateGroup {
    winner: String,
    automatic: bool,
    reasons_text: Vec<String>,
    members: Vec<ApiDuplicateMember>,
}

impl From<&DedupGroup> for ApiDuplicateGroup {
    fn from(g: &DedupGroup) -> Self {
        let reasons: Vec<String> = match &g.disposition {
            DedupDisposition::Automatic => Vec::new(),
            DedupDisposition::NeedsConfirmation { reasons } => {
                reasons.iter().map(|r| r.describe().into_owned()).collect()
            }
        };
        Self {
            winner: g.winner.as_str().to_owned(),
            automatic: g.is_automatic(),
            reasons_text: reasons,
            members: g.members.iter().map(ApiDuplicateMember::from).collect(),
        }
    }
}

/// The page's answer.
#[derive(Debug, Serialize)]
struct ApiDuplicates {
    groups: Vec<ApiDuplicateGroup>,
    /// Merges a crash or failure left half done; `mdma library dedup --apply` finishes them.
    unfinished: usize,
}

fn view(report: &DedupScanReport) -> serde_json::Value {
    serde_json::to_value(ApiDuplicates {
        groups: report.groups.iter().map(ApiDuplicateGroup::from).collect(),
        unfinished: report.unfinished.len(),
    })
    .expect("the duplicates view has a JSON form")
}

fn scanned(response: LibraryResponse) -> Option<Reply> {
    match response {
        LibraryResponse::DedupScan(report) => Some((StatusCode::OK, view(&report))),
        _ => None,
    }
}

/// `GET /api/library/duplicates`: the duplicate groups, without merging anything.
pub async fn list(State(state): State<Arc<AppState>>) -> Response {
    forward(&state, LibraryRequest::DedupScan { apply: false }, scanned).await
}

/// What a merge did: the library's report.
#[derive(Debug, Serialize)]
struct ApiMerged<'a> {
    /// Copies merged away.
    merged: usize,
    /// Earlier merges that a crash or failure had left half done, finished now.
    finished: usize,
    /// Files moved to the archive.
    blobs_archived: usize,
    /// What failed, one sentence each.
    errors: &'a [String],
}

/// The reply for a merge's report: 200 when something was merged or nothing failed, otherwise
/// 502 with the library's errors (a merge that did nothing and failed is never a 200).
fn merge_reply(report: &DedupApplyReport) -> Reply {
    let view = ApiMerged {
        merged: report.merged,
        finished: report.finished,
        blobs_archived: report.blobs_archived,
        errors: &report.errors,
    };
    let mut body = serde_json::to_value(view).expect("a merge report has a JSON form");
    if report.merged + report.finished == 0 && !report.errors.is_empty() {
        body["error"] = format!("nothing was merged: {}", report.errors.join("; ")).into();
        return (StatusCode::BAD_GATEWAY, body);
    }
    (StatusCode::OK, body)
}

fn merged(response: LibraryResponse) -> Option<Reply> {
    match response {
        LibraryResponse::DedupMerged(report) => Some(merge_reply(&report)),
        _ => None,
    }
}

fn applied(response: LibraryResponse) -> Option<Reply> {
    match response {
        LibraryResponse::DedupScan(DedupScanReport {
            applied: Some(report),
            ..
        }) => Some(merge_reply(&report)),
        _ => None,
    }
}

/// The copy to keep and the copies to merge into it, as the page sends them.
#[derive(Debug, Deserialize)]
pub struct MergeBody {
    winner: String,
    losers: Vec<String>,
}

impl MergeBody {
    /// The library's request: the hashes as given (the library resolves short ones, and refuses
    /// what does not fit, so the rules live in one place).
    fn request(self) -> LibraryRequest {
        LibraryRequest::DedupMerge {
            winner: ContentHash::new(self.winner),
            losers: self.losers.into_iter().map(ContentHash::new).collect(),
        }
    }
}

/// `POST /api/library/duplicates/merge`: merge the `losers` into `winner` (a person chose them).
pub async fn merge(State(state): State<Arc<AppState>>, Json(body): Json<MergeBody>) -> Response {
    forward_with(&state, MERGE_TIMEOUT, body.request(), merged).await
}

/// `POST /api/library/duplicates/merge-automatic`: merge every safe group (one purchase, nothing
/// deleted) and finish the unfinished merges, as `mdma library dedup --apply` does.
pub async fn merge_automatic(State(state): State<Arc<AppState>>) -> Response {
    forward_with(
        &state,
        MERGE_TIMEOUT,
        LibraryRequest::DedupScan { apply: true },
        applied,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        body_json, library_ok, send_json, test_app, test_app_with, FakeGateway,
    };
    use gateway_client::{GatewayRequest, GatewayResponse};
    use library_ipc_client::{ClientError, ProtocolError};
    use pretty_assertions::assert_eq;
    use serde_json::Value;

    /// The library's scan answer, shared with library_ipc_protocol's round-trip test.
    const SCAN: &str =
        include_str!("../../../../components/library_ipc_protocol/tests/fixtures/dedup_scan.json");
    /// The page's view of it: what the browser's tests read (tests-js/duplicatesLogic.test.js).
    const VIEW: &str = include_str!("../../tests-js/fixtures/duplicates.json");
    /// The library's merge request and answers, shared with library_ipc_protocol's round trip.
    const MERGE: &str =
        include_str!("../../../../components/library_ipc_protocol/tests/fixtures/dedup_merge.json");
    /// The page's side of them: what the browser sends and reads.
    const MERGE_VIEW: &str = include_str!("../../tests-js/fixtures/duplicates_merge.json");

    fn merge_fixture() -> (Value, Value) {
        (
            serde_json::from_str(MERGE).unwrap(),
            serde_json::from_str(MERGE_VIEW).unwrap(),
        )
    }

    fn response(v: &Value) -> LibraryResponse {
        serde_json::from_value(v.clone()).unwrap()
    }

    /// A gateway that answers every library request with `answer`.
    fn answering(answer: LibraryResponse) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library { .. } => library_ok(answer.clone()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    async fn post(gw: &FakeGateway, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let res = send_json(test_app_with(gw.addr()), "POST", path, body.as_ref()).await;
        let status = res.status();
        (status, body_json(res).await)
    }

    #[tokio::test]
    async fn the_page_s_merge_request_is_the_library_s_and_its_answer_the_page_s_view() {
        let (lib, page) = merge_fixture();
        let gw = answering(response(&lib["merged"]));
        let (status, body) = post(
            &gw,
            "/api/library/duplicates/merge",
            Some(page["request"].clone()),
        )
        .await;
        assert_eq!((status, body), (StatusCode::OK, page["merged"].clone()));
        let [GatewayRequest::Library { request }] = &gw.requests()[..] else {
            panic!("one library request expected");
        };
        assert_eq!(serde_json::to_value(request).unwrap(), lib["request"]);
    }

    #[tokio::test]
    async fn merging_every_safe_group_applies_the_scan_and_answers_what_it_did() {
        let (lib, page) = merge_fixture();
        let gw = answering(response(&lib["applied"]));
        let (status, body) = post(&gw, "/api/library/duplicates/merge-automatic", None).await;
        assert_eq!((status, body), (StatusCode::OK, page["applied"].clone()));
        assert!(matches!(
            &gw.requests()[..],
            [GatewayRequest::Library {
                request: LibraryRequest::DedupScan { apply: true }
            }]
        ));
    }

    /// Each typed refusal has its status and says its reason: never a 200.
    #[tokio::test]
    async fn a_refused_merge_says_why_with_its_status() {
        let (lib, page) = merge_fixture();
        let refusals = lib["refused"].as_array().unwrap();
        let expected = page["refused"].as_array().unwrap();
        assert_eq!(refusals.len(), expected.len());
        for (refusal, want) in refusals.iter().zip(expected) {
            let gw = answering(response(refusal));
            let (status, body) = post(
                &gw,
                "/api/library/duplicates/merge",
                Some(page["request"].clone()),
            )
            .await;
            assert_eq!(status.as_u16() as u64, want["status"].as_u64().unwrap());
            assert_eq!(body, want["body"]);
        }
    }

    #[tokio::test]
    async fn a_merge_that_did_nothing_and_failed_is_a_502_with_the_library_s_errors() {
        let (lib, page) = merge_fixture();
        let gw = answering(response(&lib["failed"]));
        let (status, body) = post(
            &gw,
            "/api/library/duplicates/merge",
            Some(page["request"].clone()),
        )
        .await;
        assert_eq!(
            status.as_u16() as u64,
            page["failed"]["status"].as_u64().unwrap()
        );
        assert_eq!(body, page["failed"]["body"]);
    }

    #[test]
    fn a_merge_that_merged_something_is_a_200_even_with_errors_left() {
        let report = DedupApplyReport {
            merged: 1,
            errors: vec!["failed to archive blobs/x".into()],
            ..Default::default()
        };
        let (status, body) = merge_reply(&report);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["errors"][0], "failed to archive blobs/x");
        assert!(body.get("error").is_none());
    }

    #[tokio::test]
    async fn a_purged_copy_and_a_fact_from_a_newer_mdma_are_conflicts() {
        for refusal in [
            ProtocolError::TrackPurged { hash: "a".into() },
            ProtocolError::FactKindTooNew {
                hash: "a".into(),
                kind: "FileTag".into(),
            },
        ] {
            let gw = answering(LibraryResponse::Error(refusal));
            let (status, body) = post(
                &gw,
                "/api/library/duplicates/merge",
                Some(serde_json::json!({"winner": "a", "losers": ["b"]})),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert!(body["error"].is_string());
        }
    }

    #[tokio::test]
    async fn a_merge_without_a_gateway_is_503() {
        for path in [
            "/api/library/duplicates/merge",
            "/api/library/duplicates/merge-automatic",
        ] {
            let body = serde_json::json!({"winner": "a", "losers": ["b"]});
            let res = send_json(test_app(), "POST", path, Some(&body)).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_not_a_merge_is_502() {
        for path in [
            "/api/library/duplicates/merge",
            "/api/library/duplicates/merge-automatic",
        ] {
            let gw = answering(LibraryResponse::Pong);
            let body = serde_json::json!({"winner": "a", "losers": ["b"]});
            let (status, _) = post(&gw, path, Some(body)).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{path}");
        }
    }

    fn report() -> DedupScanReport {
        serde_json::from_str(SCAN).unwrap()
    }

    fn gateway(answer: LibraryResponse) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::DedupScan { apply: false },
            } => library_ok(answer.clone()),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    async fn get(gw: &FakeGateway) -> (StatusCode, Value) {
        let res = send_json(
            test_app_with(gw.addr()),
            "GET",
            "/api/library/duplicates",
            None,
        )
        .await;
        let status = res.status();
        (status, body_json(res).await)
    }

    #[test]
    fn the_view_of_the_fixture_scan_is_the_fixture_the_browser_reads() {
        let expected: Value = serde_json::from_str(VIEW).unwrap();
        assert_eq!(view(&report()), expected);
    }

    /// A format or a reason a newer node knows is shown by its name (ADR-053).
    #[test]
    fn a_format_and_a_reason_this_build_does_not_know_are_shown_by_name() {
        let mut report = report();
        report.groups[1].members[0].format =
            Some(library_ipc_client::FileFormat::Other("Opus".into()));
        report.groups[1].disposition = DedupDisposition::NeedsConfirmation {
            reasons: vec![library_ipc_client::OpenConfirmationReason::Other(
                "different_masters".into(),
            )],
        };
        let view = view(&report);
        assert_eq!(view["groups"][1]["members"][0]["format"], "Opus");
        assert_eq!(
            view["groups"][1]["reasons_text"],
            serde_json::json!(["different masters"])
        );
    }

    #[tokio::test]
    async fn the_page_reads_the_scan_without_merging() {
        let gw = gateway(LibraryResponse::DedupScan(report()));
        let (status, body) = get(&gw).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, view(&report()));
        // only the read-only scan was asked
        assert!(matches!(
            &gw.requests()[..],
            [GatewayRequest::Library {
                request: LibraryRequest::DedupScan { apply: false }
            }]
        ));
    }

    #[tokio::test]
    async fn a_refusal_is_never_a_200() {
        let refusal = ProtocolError::Internal {
            message: "acid down".into(),
        };
        let gw = gateway(LibraryResponse::Error(refusal.clone()));
        let (status, body) = get(&gw).await;
        assert_eq!(
            status,
            super::super::library_failure_status(&ClientError::Protocol(refusal))
        );
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(body["error"].is_string());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_a_scan_is_502() {
        let gw = gateway(LibraryResponse::Pong);
        let (status, body) = get(&gw).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(body["error"].is_string());
    }

    #[tokio::test]
    async fn without_a_gateway_it_is_503() {
        let res = send_json(test_app(), "GET", "/api/library/duplicates", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

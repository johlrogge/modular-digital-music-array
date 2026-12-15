//! Library > Manage > Find duplicates (ADR-013): the library's duplicate scan, read only. The
//! console decides nothing: it asks `DedupScan { apply: false }` (which never merges) and turns
//! the answer into the page's view model (ADR-040): marks as their names, as `ApiTrack` has
//! them, the format and the reasons as people read them (the protocol's one wording,
//! `describe()`, shared with the CLI), and the unfinished merges as a count.
//!
//! - 200: `{groups: [{winner, automatic, reasons_text, members: [...]}], unfinished}`, groups in the
//!   library's order (automatic ones first), members winner first;
//! - 502: a refusal the library states (`library_failure_status`), or an answer that is not a
//!   scan (an old node);
//! - 503: no gateway, or the library cannot be reached.
//!
//! Never an error with a success status.

use super::{forward, Reply};
use crate::AppState;
use axum::{extract::State, http::StatusCode, response::Response};
use gateway_client::{LibraryRequest, LibraryResponse};
use library_ipc_client::{DedupDisposition, DedupGroup, DedupMember, DedupScanReport, DedupUsage};
use serde::Serialize;
use std::sync::Arc;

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

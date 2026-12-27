//! `POST /api/source-request`: the one generic forwarder for console extensions (ADR-049 §7.1).
//!
//! The body is `{"request": <SourceRequest>, "wait_ms"?: <number>}`. The steps, each of which
//! refuses with the error contract (`{error, kind, detail, retry_after_secs?}`, never a 200):
//!
//! 1. the body must be `Content-Type: application/json` (415; the CSRF guard, because a
//!    cross-origin JSON POST needs a preflight and the console answers no CORS), not from another
//!    site (403 `cross_site`: `Sec-Fetch-Site: cross-site`, or an `Origin` that is not the
//!    `Host`), at most [`BODY_LIMIT`] bytes (413), and a typed `SourceRequest` (422);
//! 2. the kind's capability must be required by an installed, non-broken extension, and never be
//!    `Config` (403 `not_allowed`);
//! 3. one source must have the capability, the `source_with` rule (503 `no_source`, `Retry-After`);
//! 4. the request goes to it as a `GatewayRequest::Source`, waiting `wait_ms` (at most
//!    [`MAX_WAIT_MS`]; the transport's default when absent, and when 0);
//! 5. the source's success is a 200 with its `SourceResponse`; its refusal
//!    (`SourceResponse::refusal`) is answered by [`refusal_response`]; a failed transport is
//!    answered by [`transport_failure`] with `source_request_failure_status`'s status, except
//!    that a source that vanished since step 3 is the no-source answer (503).
//!
//! Only `GatewayRequest::Source` is ever built here, never an admin request.

use super::refusal::{error_response, error_response_with_status, refusal_response};
use super::source_request_failure_status;
use super::sources::{capability_for, source_with};
use crate::extensions::allowed_capabilities;
use crate::AppState;
use axum::{
    body::Bytes,
    extract::{rejection::BytesRejection, State},
    http::{header::CONTENT_TYPE, HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use gateway_client::{SourceRequest, SourceRequestError};
use serde::Deserialize;
use serde_json::json;
use source_protocol::{Capability, RefusalKind};
use std::sync::Arc;
use std::time::Duration;

/// The most a request body may be.
pub const BODY_LIMIT: usize = 64 * 1024;

/// The most a request may ask the gateway to wait for the source, in milliseconds.
pub const MAX_WAIT_MS: u64 = 30_000;

#[derive(Debug, Deserialize)]
struct Envelope {
    request: SourceRequest,
    #[serde(default)]
    wait_ms: Option<u64>,
}

/// Whether the body says it is `application/json` (parameters such as a charset are fine).
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("application/json"))
}

/// The body, or the refusal that says why not.
#[allow(clippy::result_large_err)]
fn read_body(body: Result<Bytes, BytesRejection>) -> Result<Bytes, Response> {
    body.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            error_response(
                RefusalKind::TooLarge,
                format!("the request is larger than {BODY_LIMIT} bytes"),
                json!({"reason": "too_large", "limit": BODY_LIMIT}),
                None,
            )
        } else {
            error_response(
                RefusalKind::Invalid,
                format!("the request could not be read: {}", rejection.body_text()),
                json!({"reason": "bad_request"}),
                None,
            )
        }
    })
}

/// 403 for a request no installed extension may make.
fn not_allowed(request: &SourceRequest, capability: Option<Capability>) -> Response {
    let kind = request.kind();
    let named = serde_json::to_value(kind).unwrap_or_default();
    let message = match capability {
        Some(Capability::Config) => {
            "configuration has its own route and is not open to extensions".to_string()
        }
        Some(capability) => format!(
            "no installed extension requires the capability {}",
            capability.as_str()
        ),
        None => "this request belongs to no capability an extension can require".to_string(),
    };
    error_response(
        RefusalKind::Forbidden,
        message,
        json!({"reason": "not_allowed", "request": named, "capability": capability}),
        None,
    )
}

/// The kind of a source request that failed in transit: the gateway's
/// ([`super::transport_kind`]), except that a source that was there when it was looked up and has
/// gone since is the no-source answer (503 `unavailable`), not a 404.
fn transport_kind(error: &SourceRequestError) -> RefusalKind {
    match error {
        SourceRequestError::NotInstalled(_) => RefusalKind::Unavailable,
        SourceRequestError::Client(e) => super::transport_kind(e),
    }
}

/// The refusal for a source request that failed in transit: its kind, with the status of
/// `source_request_failure_status` (504 for a console that gave up waiting, which no kind says).
fn transport_failure(error: &SourceRequestError, capability: Capability) -> Response {
    let kind = transport_kind(error);
    match error {
        SourceRequestError::NotInstalled(_) => error_response(
            kind,
            error.to_string(),
            json!({"reason": "no_source", "capability": capability}),
            None,
        ),
        SourceRequestError::Client(_) => error_response_with_status(
            source_request_failure_status(error),
            kind,
            error.to_string(),
            json!({"reason": "gateway"}),
            None,
        ),
    }
}

/// Whether the request comes from another site's page: the browser says so (`Sec-Fetch-Site`), or
/// names an `Origin` that is not this host.
fn is_cross_site(headers: &HeaderMap) -> bool {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    if text("sec-fetch-site") == Some("cross-site") {
        return true;
    }
    match headers.get("origin") {
        None => false,
        Some(origin) => {
            let origin = origin.to_str().ok();
            let host = text("host");
            let authority = origin
                .and_then(|o| o.split_once("://"))
                .map(|(_, rest)| rest);
            authority.is_none() || authority != host
        }
    }
}

/// 503 for a gateway that cannot be reached.
fn gateway_unreachable() -> Response {
    error_response(
        RefusalKind::Unavailable,
        "the gateway is not available",
        json!({"reason": "gateway"}),
        None,
    )
}

/// `POST /api/source-request`.
pub async fn forward(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    if !is_json(&headers) {
        return error_response_with_status(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            RefusalKind::Invalid,
            "send the request as application/json",
            json!({"reason": "media_type"}),
            None,
        );
    }
    if is_cross_site(&headers) {
        return error_response(
            RefusalKind::Forbidden,
            "requests from another site are not accepted",
            json!({"reason": "cross_site"}),
            None,
        );
    }
    let bytes = match read_body(body) {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let Envelope { request, wait_ms } = match serde_json::from_slice(&bytes) {
        Ok(envelope) => envelope,
        Err(e) => {
            return error_response(
                RefusalKind::Invalid,
                format!("not a source request: {e}"),
                json!({"reason": "bad_request"}),
                None,
            )
        }
    };

    let capability = capability_for(request.kind());
    let allowed = allowed_capabilities(&state.extensions.snapshot());
    let capability = match capability {
        Some(capability) if allowed.contains(&capability) => capability,
        other => return not_allowed(&request, other),
    };

    let Some(source) = source_with(&state, capability).await else {
        return error_response(
            RefusalKind::Unavailable,
            "no source can do that now",
            json!({"reason": "no_source", "capability": capability}),
            None,
        );
    };

    // 0 is no wait stated, not a wait of nothing.
    let wait = wait_ms
        .filter(|ms| *ms > 0)
        .map(|ms| Duration::from_millis(ms.min(MAX_WAIT_MS)));
    let asked = {
        let (state, source) = (Arc::clone(&state), source.clone());
        tokio::task::spawn_blocking(move || {
            let client = match wait {
                Some(wait) => state.gateway_client_with_timeout(wait),
                None => state.gateway_client(),
            };
            client.map(|client| client.source_request(&source, &request))
        })
        .await
    };
    match asked {
        Ok(Some(Ok(answer))) => match answer.refusal() {
            Some(refusal) => refusal_response(&refusal),
            None => Json(answer).into_response(),
        },
        Ok(Some(Err(e))) => transport_failure(&e, capability),
        Ok(None) => gateway_unreachable(),
        Err(e) => error_response_with_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            RefusalKind::Failed,
            e.to_string(),
            json!({"reason": "internal"}),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{body_json, described_with, test_app_extensions, FakeGateway};
    use axum::{body::Body, http::Request, Router};
    use gateway_client::{GatewayRequest, GatewayResponse, SourceEntry, SourceResponse};
    use pretty_assertions::assert_eq;
    use recordings_protocol::{MetadataError, RecordingsResponse};
    use serde_json::Value;
    use source_protocol::{DevicesRequest, SourceError};
    use std::path::Path as FsPath;
    use tower::ServiceExt;

    const MODULE: &str = "export function init(host) { return {}; }\n";

    /// An installed extension requiring `requires`, and the directory it is in.
    fn extensions(requires: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("mdma-usb");
        std::fs::create_dir(&dir).unwrap();
        let manifest = json!({"host_api": 1, "requires": requires, "module": "main.js"});
        std::fs::write(dir.join("extension.json"), manifest.to_string()).unwrap();
        std::fs::write(dir.join("main.js"), MODULE).unwrap();
        root
    }

    fn devices() -> SourceRequest {
        SourceRequest::Devices(DevicesRequest::ListDevices)
    }

    fn envelope(request: &SourceRequest) -> Value {
        json!({ "request": request })
    }

    async fn post(
        app: Router,
        content_type: Option<&str>,
        body: impl Into<Body>,
    ) -> axum::response::Response {
        let mut request = Request::builder().method("POST").uri("/api/source-request");
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        app.oneshot(request.body(body.into()).unwrap())
            .await
            .unwrap()
    }

    async fn post_json(app: Router, json: &Value) -> axum::response::Response {
        post(
            app,
            Some("application/json"),
            serde_json::to_vec(json).unwrap(),
        )
        .await
    }

    fn retry_after(res: &axum::response::Response) -> Option<String> {
        res.headers()
            .get("retry-after")
            .map(|v| v.to_str().unwrap().to_string())
    }

    /// The gateway with one source that has `capabilities` and answers every request with `answer`.
    fn gateway(capabilities: &[Capability], answer: SourceResponse) -> FakeGateway {
        crate::test_support::sources_gateway(vec![described_with("usb", capabilities)], move |_| {
            answer.clone()
        })
    }

    fn forwarded(gw: &FakeGateway) -> usize {
        gw.requests()
            .iter()
            .filter(|r| matches!(r, GatewayRequest::Source { .. }))
            .count()
    }

    // ---- the edge ----

    #[tokio::test]
    async fn a_body_that_is_not_json_is_415_and_nothing_is_forwarded() {
        let root = extensions(&["devices"]);
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        let body = serde_json::to_vec(&envelope(&devices())).unwrap();
        for content_type in [None, Some("text/plain"), Some("multipart/form-data")] {
            let res = post(
                test_app_extensions(gw.addr(), root.path()),
                content_type,
                body.clone(),
            )
            .await;
            assert_eq!(
                res.status(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{content_type:?}"
            );
            let body = body_json(res).await;
            assert_eq!(body["kind"], "invalid");
            assert_eq!(body["detail"], json!({"reason": "media_type"}));
            assert!(body["error"].as_str().unwrap().contains("application/json"));
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_json_content_type_may_carry_parameters() {
        let root = extensions(&["devices"]);
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        let res = post(
            test_app_extensions(gw.addr(), root.path()),
            Some("Application/JSON; charset=utf-8"),
            serde_json::to_vec(&envelope(&devices())).unwrap(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_body_over_64_kib_is_413_and_nothing_is_forwarded() {
        let root = extensions(&["devices"]);
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        let res = post(
            test_app_extensions(gw.addr(), root.path()),
            Some("application/json"),
            vec![b' '; BODY_LIMIT + 1],
        )
        .await;
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body = body_json(res).await;
        assert_eq!(body["kind"], "too_large");
        assert_eq!(
            body["detail"],
            json!({"reason": "too_large", "limit": BODY_LIMIT})
        );
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_source_request_is_422_and_nothing_is_forwarded() {
        let root = extensions(&["devices"]);
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        for body in [
            json!({}),
            json!({"request": {"type": "no_such_request"}}),
            json!({"request": {"type": "devices"}}),
            json!({"request": {"type": "ping"}, "wait_ms": -1}),
            json!({"request": {"type": "ping"}, "wait_ms": "soon"}),
            json!([1, 2]),
        ] {
            let res = post_json(test_app_extensions(gw.addr(), root.path()), &body).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            let answer = body_json(res).await;
            assert_eq!(answer["kind"], "invalid", "{body}");
            assert_eq!(answer["detail"], json!({"reason": "bad_request"}), "{body}");
        }
        let res = post(
            test_app_extensions(gw.addr(), root.path()),
            Some("application/json"),
            "not json at all",
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_capability_no_extension_requires_is_403_not_allowed() {
        // The extension requires import, the request is a devices one.
        let root = extensions(&["import"]);
        let gw = gateway(
            &[Capability::Devices, Capability::Import],
            SourceResponse::Pong,
        );
        let res = post_json(
            test_app_extensions(gw.addr(), root.path()),
            &envelope(&devices()),
        )
        .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(retry_after(&res), None);
        let body = body_json(res).await;
        assert_eq!(body["kind"], "forbidden");
        assert_eq!(
            body["detail"],
            json!({"reason": "not_allowed", "request": "devices", "capability": "devices"})
        );
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn without_any_extension_nothing_is_allowed() {
        let root = tempfile::tempdir().unwrap();
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        let res = post_json(
            test_app_extensions(gw.addr(), root.path()),
            &envelope(&devices()),
        )
        .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn config_and_core_requests_are_403_whatever_the_extensions_require() {
        let root = extensions(&["devices", "import", "capture", "recordings"]);
        let gw = gateway(&[Capability::Config], SourceResponse::Pong);
        for (request, request_name, capability) in [
            (SourceRequest::GetConfig, "get_config", json!("config")),
            (
                SourceRequest::SetConfig {
                    values: Default::default(),
                },
                "set_config",
                json!("config"),
            ),
            (SourceRequest::Ping, "ping", Value::Null),
            (SourceRequest::Describe, "describe", Value::Null),
        ] {
            let res = post_json(
                test_app_extensions(gw.addr(), root.path()),
                &envelope(&request),
            )
            .await;
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{request_name}");
            let body = body_json(res).await;
            assert_eq!(body["kind"], "forbidden");
            assert_eq!(
                body["detail"],
                json!({"reason": "not_allowed", "request": request_name, "capability": capability})
            );
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn an_extension_that_requires_config_is_broken_and_allows_nothing() {
        let root = extensions(&["config"]);
        let gw = gateway(&[Capability::Config], SourceResponse::Pong);
        let res = post_json(
            test_app_extensions(gw.addr(), root.path()),
            &envelope(&SourceRequest::GetConfig),
        )
        .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn no_source_for_the_capability_is_503_with_retry_after_5() {
        let root = extensions(&["devices"]);
        for entries in [
            vec![],
            vec![described_with("usb", &[Capability::Import])],
            // Two sources have it: not one.
            vec![
                described_with("a", &[Capability::Devices]),
                described_with("b", &[Capability::Devices]),
            ],
        ] {
            let gw = crate::test_support::sources_gateway(entries, |_| SourceResponse::Pong);
            let res = post_json(
                test_app_extensions(gw.addr(), root.path()),
                &envelope(&devices()),
            )
            .await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(retry_after(&res).as_deref(), Some("5"));
            let body = body_json(res).await;
            assert_eq!(body["kind"], "unavailable");
            assert_eq!(body["retry_after_secs"], 5);
            assert_eq!(
                body["detail"],
                json!({"reason": "no_source", "capability": "devices"})
            );
            assert_eq!(forwarded(&gw), 0);
        }
    }

    #[tokio::test]
    async fn an_unreachable_gateway_is_503_no_source() {
        let root = extensions(&["devices"]);
        let res = post_json(
            test_app_extensions("ipc:///nonexistent/gw.sock", root.path()),
            &envelope(&devices()),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry_after(&res).as_deref(), Some("5"));
        assert_eq!(body_json(res).await["kind"], "unavailable");
    }

    // ---- the answer ----

    #[tokio::test]
    async fn a_success_is_200_with_the_source_response_and_goes_to_the_source() {
        let root = extensions(&["devices"]);
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        let res = post_json(
            test_app_extensions(gw.addr(), root.path()),
            &envelope(&devices()),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            serde_json::to_value(SourceResponse::Pong).unwrap()
        );
        match &gw.source_requests()[..] {
            [(name, SourceRequest::Devices(DevicesRequest::ListDevices))] => {
                assert_eq!(name.as_str(), "usb")
            }
            other => panic!("{other:?}"),
        }
    }

    /// What the gateway was told to wait for the one source request it got.
    fn budget(gw: &FakeGateway) -> Option<Duration> {
        let mut sources = gw.requests().into_iter().filter_map(|r| match r {
            GatewayRequest::Source { reply_within, .. } => Some(reply_within),
            _ => None,
        });
        let one = sources.next().expect("a source request");
        assert!(sources.next().is_none());
        one.map(|b| b.duration())
    }

    #[tokio::test]
    async fn wait_ms_is_the_budget_capped_at_30_seconds() {
        let root = extensions(&["devices"]);
        for (given, want) in [
            (None, None),
            // Nothing stated, not a wait of nothing.
            (Some(0), None),
            (Some(1500), Some(Duration::from_millis(1500))),
            (Some(30_000), Some(Duration::from_secs(30))),
            (Some(600_000), Some(Duration::from_secs(30))),
            (Some(u64::MAX), Some(Duration::from_secs(30))),
        ] {
            let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
            let mut body = envelope(&devices());
            if let Some(ms) = given {
                body["wait_ms"] = json!(ms);
            }
            let res = post_json(test_app_extensions(gw.addr(), root.path()), &body).await;
            assert_eq!(res.status(), StatusCode::OK, "{given:?}");
            assert_eq!(budget(&gw), want, "{given:?}");
        }
    }

    /// Every kind a source can state: its answer, and what the console makes of it.
    #[tokio::test]
    async fn every_refusal_kind_has_its_status_headers_and_body() {
        let root = extensions(&["devices"]);
        let capture_full = source_protocol::CaptureError::NotEnoughSpace {
            free: storage_primitives::ByteSize::new(1),
            needed: storage_primitives::ByteSize::new(2),
        };
        let table: Vec<(SourceResponse, u16, &str, Option<&str>)> = vec![
            (
                SourceResponse::Error(SourceError::InvalidRequest {
                    message: "bad".into(),
                }),
                422,
                "invalid",
                None,
            ),
            (
                SourceResponse::Error(SourceError::ItemNotFound {
                    identifier: "x".into(),
                }),
                404,
                "not_found",
                None,
            ),
            (
                SourceResponse::Error(SourceError::PlaylistNotLinked {
                    name: library_ipc_client::PlaylistName::new("friday").unwrap(),
                }),
                409,
                "conflict",
                None,
            ),
            // Busy says Retry-After only when the refusal gives a time, and these give none.
            (
                SourceResponse::Error(SourceError::SyncInProgress { job_id: 3 }),
                409,
                "busy",
                None,
            ),
            (
                SourceResponse::Recordings(RecordingsResponse::MetadataRefused {
                    error: MetadataError::Library {
                        message: "down".into(),
                    },
                }),
                503,
                "unavailable",
                Some("5"),
            ),
            (
                SourceResponse::Capture(source_protocol::CaptureResponse::Error {
                    error: capture_full,
                }),
                507,
                "no_space",
                None,
            ),
            (
                SourceResponse::Error(SourceError::NotAuthenticated {
                    message: "log in".into(),
                }),
                401,
                "unauthenticated",
                None,
            ),
            (
                SourceResponse::Error(SourceError::RateLimited {
                    retry_after_secs: 60,
                }),
                429,
                "rate_limited",
                Some("60"),
            ),
            (
                SourceResponse::Error(SourceError::Internal {
                    message: "boom".into(),
                }),
                502,
                "failed",
                None,
            ),
        ];
        for (answer, status, kind, retry) in table {
            let want = answer.refusal().expect("a refusal");
            let gw = gateway(&[Capability::Devices], answer);
            let res = post_json(
                test_app_extensions(gw.addr(), root.path()),
                &envelope(&devices()),
            )
            .await;
            assert_eq!(res.status().as_u16(), status, "{kind}");
            assert_eq!(retry_after(&res).as_deref(), retry, "{kind}");
            let body = body_json(res).await;
            assert_eq!(body["kind"], kind);
            assert_eq!(body["error"], json!(want.message), "{kind}");
            assert_eq!(body["detail"], want.detail, "{kind}");
            assert_eq!(
                body.get("retry_after_secs").and_then(Value::as_u64),
                retry.map(|r| r.parse().unwrap()),
                "{kind}"
            );
            assert_eq!(forwarded(&gw), 1);
        }
    }

    // ---- failures in transit ----

    fn failing(answer: GatewayResponse, unreadable: bool) -> FakeGateway {
        let entries: Vec<SourceEntry> = vec![described_with("usb", &[Capability::Devices])];
        FakeGateway::start_unreadable_when(
            move |r| unreadable && matches!(r, GatewayRequest::Source { .. }),
            move |r| match r {
                GatewayRequest::DescribeSources => GatewayResponse::source_entries(entries.clone()),
                _ => answer.clone(),
            },
        )
    }

    #[tokio::test]
    async fn transport_failures_keep_their_statuses_in_the_error_shape() {
        let root = extensions(&["devices"]);
        let cases = [
            // The gateway answers with an error: 502.
            (
                failing(
                    GatewayResponse::Error {
                        message: "boom".into(),
                    },
                    false,
                ),
                502,
                "failed",
                None,
            ),
            // The source vanished since it was described: the no-source answer, with no name.
            (
                failing(
                    GatewayResponse::SourceNotInstalled {
                        name: crate::test_support::source_name("usb"),
                    },
                    false,
                ),
                503,
                "unavailable",
                Some("5"),
            ),
            // An answer that cannot be read: a lasting fault, 502.
            (
                failing(
                    GatewayResponse::Error {
                        message: String::new(),
                    },
                    true,
                ),
                502,
                "failed",
                None,
            ),
            // A source the gateway cannot reach for now: 503, which says when to ask again.
            (
                failing(
                    GatewayResponse::service_unreachable(
                        "source 'devices'",
                        "recv failed: Timed out",
                    ),
                    false,
                ),
                503,
                "unavailable",
                Some("5"),
            ),
        ];
        for (gw, status, kind, retry) in cases {
            let res = post_json(
                test_app_extensions(gw.addr(), root.path()),
                &envelope(&devices()),
            )
            .await;
            assert_eq!(res.status().as_u16(), status, "{kind}");
            assert_eq!(retry_after(&res).as_deref(), retry, "{kind}");
            let body = body_json(res).await;
            assert_eq!(body["kind"], kind);
            assert!(
                body["error"].as_str().is_some_and(|e| !e.is_empty()),
                "{kind}"
            );
            assert!(body["detail"].is_object(), "{kind}");
        }
    }

    #[tokio::test]
    async fn a_source_that_vanished_names_the_capability_not_the_source() {
        let root = extensions(&["devices"]);
        let gw = failing(
            GatewayResponse::SourceNotInstalled {
                name: crate::test_support::source_name("usb"),
            },
            false,
        );
        let res = post_json(
            test_app_extensions(gw.addr(), root.path()),
            &envelope(&devices()),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(res).await["detail"],
            json!({"reason": "no_source", "capability": "devices"})
        );
    }

    /// Every way the gateway can fail in transit has the kind of its cause and the status
    /// `source_request_failure_status` gives it; can't answer for now says when to ask again
    /// (`Retry-After: 5`). Only a vanished source differs (404 there, 503 here).
    #[tokio::test]
    async fn a_transport_failure_has_the_kind_and_the_status_of_its_cause() {
        use gateway_client::ClientError as E;
        let timed_out = |cause| nng_transport::ConnectionError::Dial {
            address: "tcp://node:5555".into(),
            cause,
        };
        let cases = [
            (
                E::Service("gateway said no".into()),
                502,
                RefusalKind::Failed,
            ),
            (
                gateway_client::gateway_error(
                    "source 'devices' service unreachable: recv failed: Timed out".into(),
                ),
                503,
                RefusalKind::Unavailable,
            ),
            (
                E::Refused("service said no".into()),
                409,
                RefusalKind::Conflict,
            ),
            (
                E::Connection(nng_transport::ConnectionError::Nng(nng::Error::TimedOut)),
                504,
                RefusalKind::Unavailable,
            ),
            (
                E::Connection(timed_out(nng::Error::TimedOut)),
                504,
                RefusalKind::Unavailable,
            ),
            (E::Nng(nng::Error::TimedOut), 504, RefusalKind::Unavailable),
            (E::Nng(nng::Error::Closed), 503, RefusalKind::Unavailable),
            (
                E::Serialization(serde_json::from_str::<u8>("x").unwrap_err()),
                502,
                RefusalKind::Failed,
            ),
        ];
        for (error, status, kind) in cases {
            let error = SourceRequestError::Client(error);
            assert_eq!(
                source_request_failure_status(&error).as_u16(),
                status,
                "{error}"
            );
            assert_eq!(transport_kind(&error), kind, "{error}");
            let response = transport_failure(&error, Capability::Devices);
            assert_eq!(response.status().as_u16(), status, "{error}");
            let retry_after = response
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .map(|v| v.to_str().unwrap().to_string());
            let expected = (kind == RefusalKind::Unavailable).then(|| "5".to_string());
            assert_eq!(retry_after, expected, "{error}");
            assert_eq!(body_json(response).await["kind"], json!(kind), "{error}");
        }
        let vanished = SourceRequestError::NotInstalled(crate::test_support::source_name("usb"));
        assert_eq!(
            transport_failure(&vanished, Capability::Devices).status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    // ---- cross-site ----

    async fn post_with_headers(
        gw: &FakeGateway,
        root: &FsPath,
        headers: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/source-request")
            .header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = serde_json::to_vec(&envelope(&devices())).unwrap();
        test_app_extensions(gw.addr(), root)
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_request_from_another_site_is_403_cross_site_and_nothing_is_forwarded() {
        let root = extensions(&["devices"]);
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        for headers in [
            vec![("sec-fetch-site", "cross-site")],
            vec![("host", "mdma.local"), ("origin", "http://evil.example")],
            vec![("host", "mdma.local"), ("origin", "http://mdma.local:8080")],
            vec![("host", "mdma.local"), ("origin", "null")],
            vec![("origin", "http://mdma.local")],
        ] {
            let res = post_with_headers(&gw, root.path(), &headers).await;
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{headers:?}");
            let body = body_json(res).await;
            assert_eq!(body["kind"], "forbidden");
            assert_eq!(body["detail"], json!({"reason": "cross_site"}));
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_request_from_this_host_is_accepted() {
        let root = extensions(&["devices"]);
        let gw = gateway(&[Capability::Devices], SourceResponse::Pong);
        for headers in [
            vec![],
            vec![("sec-fetch-site", "same-origin")],
            vec![("host", "mdma.local"), ("origin", "http://mdma.local")],
            vec![
                ("host", "mdma.local:3000"),
                ("origin", "http://mdma.local:3000"),
                ("sec-fetch-site", "same-origin"),
            ],
        ] {
            let res = post_with_headers(&gw, root.path(), &headers).await;
            assert_eq!(res.status(), StatusCode::OK, "{headers:?}");
        }
    }

    // ---- a failed job is a status ----

    #[tokio::test]
    async fn a_job_status_that_says_failed_is_a_200_with_that_payload() {
        use source_protocol::{CheckJobStatus, CheckPhase};
        let root = extensions(&["purchases"]);
        let status = SourceResponse::CheckStatus(Some(CheckJobStatus {
            job_id: 4,
            total: 3,
            phase: CheckPhase::Failed {
                message: "boom".into(),
            },
            results: vec![],
        }));
        let gw = gateway(&[Capability::Purchases], status.clone());
        let res = post_json(
            test_app_extensions(gw.addr(), root.path()),
            &envelope(&SourceRequest::GetCheckStatus),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, serde_json::to_value(&status).unwrap());
    }
}

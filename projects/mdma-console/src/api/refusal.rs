//! The one error contract of the console's API (ADR-049 §7.2): a refusal has a kind
//! (`source_protocol::RefusalKind`), the kind has a status, and the body says
//! `{error, kind, detail, retry_after_secs?}`. Errors are never a 200.

use axum::{
    http::{header::RETRY_AFTER, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use source_protocol::{Refusal, RefusalKind};
use std::time::Duration;

/// What `Retry-After` says for an unavailable answer that gives no time.
const DEFAULT_RETRY_AFTER_SECS: u64 = 5;

/// The status of a kind of refusal. `failed` is 502, not 500: the console is a gateway in front
/// of the source, and 500 stays for the console's own bugs.
pub fn refusal_status(kind: RefusalKind) -> StatusCode {
    match kind {
        RefusalKind::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
        RefusalKind::NotFound => StatusCode::NOT_FOUND,
        RefusalKind::Conflict | RefusalKind::Busy => StatusCode::CONFLICT,
        RefusalKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        RefusalKind::Forbidden => StatusCode::FORBIDDEN,
        RefusalKind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        RefusalKind::NoSpace => StatusCode::INSUFFICIENT_STORAGE,
        RefusalKind::Unauthenticated => StatusCode::UNAUTHORIZED,
        RefusalKind::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        RefusalKind::Failed | RefusalKind::Unknown => StatusCode::BAD_GATEWAY,
    }
}

/// The seconds `Retry-After` says, if it is sent: unavailable always (the given time, else 5),
/// busy and rate limited when the refusal gives a time, no other kind. A fraction rounds up, so
/// a client never asks sooner than the source said.
pub fn retry_after_secs(kind: RefusalKind, given: Option<Duration>) -> Option<u64> {
    let given = given.map(|d| d.as_secs() + u64::from(d.subsec_nanos() > 0));
    match kind {
        RefusalKind::Unavailable => Some(given.unwrap_or(DEFAULT_RETRY_AFTER_SECS)),
        RefusalKind::Busy | RefusalKind::RateLimited => given,
        RefusalKind::Invalid
        | RefusalKind::NotFound
        | RefusalKind::Conflict
        | RefusalKind::Forbidden
        | RefusalKind::TooLarge
        | RefusalKind::NoSpace
        | RefusalKind::Unauthenticated
        | RefusalKind::Failed
        | RefusalKind::Unknown => None,
    }
}

/// The body, exactly: `{error, kind, detail, retry_after_secs?}`. `detail` is always an object
/// (`{}` when there is nothing to say).
pub fn error_body(
    kind: RefusalKind,
    message: impl Into<String>,
    detail: serde_json::Value,
    retry_after_secs: Option<u64>,
) -> serde_json::Value {
    let detail = if detail.is_object() {
        detail
    } else {
        serde_json::json!({})
    };
    let mut body = serde_json::json!({
        "error": message.into(),
        "kind": kind,
        "detail": detail,
    });
    if let Some(secs) = retry_after_secs {
        body["retry_after_secs"] = secs.into();
    }
    body
}

/// A refusal as a response: the status of its kind, the body, and `Retry-After` when there is one.
pub fn error_response(
    kind: RefusalKind,
    message: impl Into<String>,
    detail: serde_json::Value,
    retry_after: Option<Duration>,
) -> Response {
    error_response_with_status(refusal_status(kind), kind, message, detail, retry_after)
}

/// [`error_response`] with a status other than the kind's: for the answers whose status is the
/// protocol's (415 for a body that is not JSON, the status of a failed gateway call).
pub fn error_response_with_status(
    status: StatusCode,
    kind: RefusalKind,
    message: impl Into<String>,
    detail: serde_json::Value,
    retry_after: Option<Duration>,
) -> Response {
    let secs = retry_after_secs(kind, retry_after);
    let body = error_body(kind, message, detail, secs);
    let mut response = (status, Json(body)).into_response();
    if let Some(secs) = secs {
        response
            .headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from(secs));
    }
    response
}

/// A refusal a source stated, as a response.
pub fn refusal_response(refusal: &Refusal) -> Response {
    error_response(
        refusal.kind,
        refusal.message.clone(),
        refusal.detail.clone(),
        refusal.retry_after,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use source_protocol::SourceError;

    #[test]
    fn every_kind_has_its_status() {
        use RefusalKind::*;
        let table = [
            (Invalid, 422),
            (NotFound, 404),
            (Conflict, 409),
            (Busy, 409),
            (Unavailable, 503),
            (Forbidden, 403),
            (TooLarge, 413),
            (NoSpace, 507),
            (Unauthenticated, 401),
            (RateLimited, 429),
            (Failed, 502),
            (Unknown, 502),
        ];
        for (kind, status) in table {
            assert_eq!(refusal_status(kind).as_u16(), status, "{kind:?}");
        }
    }

    #[test]
    fn retry_after_is_given_or_defaulted_by_kind() {
        use RefusalKind::*;
        let given = Some(Duration::from_secs(60));
        // Unavailable always says, 5 seconds when the refusal does not.
        assert_eq!(retry_after_secs(Unavailable, None), Some(5));
        assert_eq!(retry_after_secs(Unavailable, given), Some(60));
        // Busy and rate limited say only what the refusal gave... a rate limit always has one.
        assert_eq!(retry_after_secs(Busy, None), None);
        assert_eq!(retry_after_secs(Busy, given), Some(60));
        assert_eq!(retry_after_secs(RateLimited, given), Some(60));
        // Nothing else has one, even when given.
        assert_eq!(retry_after_secs(Failed, given), None);
        assert_eq!(retry_after_secs(NotFound, given), None);
        // A fraction rounds up: never ask sooner than the source said.
        assert_eq!(
            retry_after_secs(RateLimited, Some(Duration::from_millis(1500))),
            Some(2)
        );
    }

    #[test]
    fn the_body_is_exactly_error_kind_detail_and_retry_after() {
        let body = error_body(
            RefusalKind::Busy,
            "cannot eject sda1 now",
            json!({"kind": "busy", "device": "sda1"}),
            Some(5),
        );
        assert_eq!(
            body,
            json!({
                "error": "cannot eject sda1 now",
                "kind": "busy",
                "detail": {"kind": "busy", "device": "sda1"},
                "retry_after_secs": 5
            })
        );
        let body = error_body(RefusalKind::NotFound, "gone", json!(null), None);
        assert_eq!(
            body,
            json!({"error": "gone", "kind": "not_found", "detail": {}})
        );
    }

    async fn read(response: Response) -> (StatusCode, Option<String>, serde_json::Value) {
        let status = response.status();
        let header = response
            .headers()
            .get(RETRY_AFTER)
            .map(|v| v.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, header, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn a_rate_limit_answers_429_with_the_header_and_the_field() {
        let refusal = SourceError::RateLimited {
            retry_after_secs: 60,
        }
        .refusal();
        let (status, header, body) = read(refusal_response(&refusal)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(header.as_deref(), Some("60"));
        assert_eq!(body["retry_after_secs"], json!(60));
        assert_eq!(body["kind"], json!("rate_limited"));
        assert_eq!(body["error"], json!(refusal.message));
        assert_eq!(body["detail"], refusal.detail);
    }

    #[tokio::test]
    async fn an_unavailable_answer_says_retry_after_5_and_a_failure_says_nothing() {
        let (status, header, body) = read(error_response(
            RefusalKind::Unavailable,
            "no source",
            json!({"reason": "no_source"}),
            None,
        ))
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(header.as_deref(), Some("5"));
        assert_eq!(body["retry_after_secs"], json!(5));

        let (status, header, body) = read(error_response(
            RefusalKind::Failed,
            "broke",
            json!({}),
            None,
        ))
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(header, None);
        assert!(body.get("retry_after_secs").is_none());
    }
}

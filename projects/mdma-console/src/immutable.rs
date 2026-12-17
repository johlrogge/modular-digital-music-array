//! The cache header of an answer whose URL names its content for good: a cover by the hash of
//! its image (ADR-042), a spectrum by the hash of its audio (ADR-054). One definition for both.

use axum::http::{header, HeaderValue};
use axum::response::Response;

/// How long such an answer may be cached: for good.
pub const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

/// `res` with the immutable cache header.
pub fn immutable(mut res: Response) -> Response {
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(IMMUTABLE_CACHE),
    );
    res
}

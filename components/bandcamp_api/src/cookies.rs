//! Cookie handling for Bandcamp authentication
//!
//! Supports two formats:
//! - JSON format (Cookie Quick Manager extension)
//! - Netscape/txt format (Get cookies.txt extension)

use crate::error::BandcampError;
use reqwest::cookie::Jar;
use serde::Deserialize;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

/// Cookies without which Bandcamp does not treat the session as logged in.
/// The one definition: validation and expiry both use it.
const REQUIRED_COOKIES: &[&str] = &["identity"];

/// Cookie data from JSON format (Cookie Quick Manager)
// Fields beyond name/value/domain are present in the cookie file format but
// not needed for building the request jar — allow dead_code to keep serde working.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct JsonCookie {
    name: String,
    value: String,
    domain: String,
    path: Option<String>,
    #[serde(default)]
    secure: bool,
    #[serde(rename = "httpOnly", default)]
    http_only: bool,
    /// Unix seconds, possibly fractional. Absent for a session cookie.
    #[serde(rename = "expirationDate", default)]
    expiration_date: Option<f64>,
}

/// Shared cookie jar produced by [`load_cookies`] and consumed by `BandcampClient`.
pub type CookieJar = Arc<Jar>;

/// Why a cookie file is not usable.
#[derive(Debug, Error)]
pub enum CookieError {
    #[error("cookies are empty")]
    Empty,
    #[error("cookies are not UTF-8 text")]
    NotUtf8,
    /// The text does not hold usable cookies. The error never quotes the
    /// content, so it is safe to log and to send over the wire.
    #[error("invalid cookie file: {0}")]
    Invalid(BandcampError),
}

impl From<CookieError> for BandcampError {
    fn from(e: CookieError) -> Self {
        match e {
            CookieError::Invalid(e) => e,
            other => BandcampError::InvalidCookieFormat(other.to_string()),
        }
    }
}

/// A cookie file that is usable: non-empty UTF-8 text that parses and holds
/// cookies. The one definition of "valid cookies": loading the jar, saving the
/// file and reporting it as set all go through it.
#[derive(Clone, PartialEq, Eq)]
pub struct ValidCookies {
    bytes: Vec<u8>,
    cookies: Vec<(String, String, String)>,
}

/// Written by hand: the cookie values are credentials and must never reach a log.
impl std::fmt::Debug for ValidCookies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ValidCookies(<{} cookies, {} bytes>)",
            self.cookies.len(),
            self.bytes.len()
        )
    }
}

impl ValidCookies {
    /// Check `bytes` as a cookie file (either supported format).
    pub fn parse(bytes: &[u8]) -> Result<Self, CookieError> {
        let text = std::str::from_utf8(bytes).map_err(|_| CookieError::NotUtf8)?;
        if text.trim().is_empty() {
            return Err(CookieError::Empty);
        }
        let cookies = parse_cookies(text)
            .and_then(|cookies| validate_cookies(&cookies).map(|()| cookies))
            .map_err(|e| CookieError::Invalid(without_content(e)))?;
        Ok(Self {
            bytes: bytes.to_vec(),
            cookies,
        })
    }

    /// The file as it was given, to be saved.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// serde_json errors can quote what they could not parse, which here is
/// cookie values: keep only where the error is.
fn without_content(e: BandcampError) -> BandcampError {
    match e {
        BandcampError::Json(e) => BandcampError::InvalidCookieFormat(format!(
            "not valid JSON at line {} column {}",
            e.line(),
            e.column()
        )),
        other => other,
    }
}

/// Load cookies from a file (auto-detects format)
pub fn load_cookies(path: &Path) -> Result<CookieJar, BandcampError> {
    let content = std::fs::read(path).map_err(|_| BandcampError::CookieFileNotFound {
        path: path.display().to_string(),
    })?;

    let cookies = ValidCookies::parse(&content)?;
    Ok(Arc::new(build_cookie_jar(&cookies)))
}

/// Parse cookies from string content (auto-detects format)
pub fn parse_cookies(content: &str) -> Result<Vec<(String, String, String)>, BandcampError> {
    let content = content.trim();

    // Try JSON format first
    if content.starts_with('[') || content.starts_with('{') {
        parse_json_cookies(content)
    } else {
        parse_netscape_cookies(content)
    }
}

/// Parse JSON format cookies (Cookie Quick Manager)
fn parse_json_cookies(content: &str) -> Result<Vec<(String, String, String)>, BandcampError> {
    // Could be array or object with cookies array
    let cookies: Vec<JsonCookie> = if content.starts_with('[') {
        serde_json::from_str(content)?
    } else {
        // Try to find cookies in nested structure
        let obj: serde_json::Value = serde_json::from_str(content)?;
        if let Some(arr) = obj.get("cookies").and_then(|v| v.as_array()) {
            serde_json::from_value(serde_json::Value::Array(arr.clone()))?
        } else {
            return Err(BandcampError::InvalidCookieFormat(
                "Expected array or object with 'cookies' field".to_string(),
            ));
        }
    };

    let mut result = Vec::new();
    for c in cookies {
        if !c.domain.contains("bandcamp.com") {
            continue;
        }
        // `expirationDate` is in seconds and may be fractional; a session
        // cookie has none.
        let expiry = c.expiration_date.map_or(0, |secs| secs as i64);
        if is_live(&c.name, expiry)? {
            result.push((c.name, c.value, c.domain));
        }
    }

    Ok(result)
}

/// The expiry rule of both formats. `expiry_secs` is Unix seconds, 0 or less
/// for a cookie that does not expire. Returns whether to keep the cookie. An
/// expired required cookie is an error, since nothing works without it; any
/// other expired cookie is skipped.
fn is_live(name: &str, expiry_secs: i64) -> Result<bool, BandcampError> {
    if expiry_secs <= 0 {
        return Ok(true);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    if expiry_secs >= now {
        return Ok(true);
    }
    if REQUIRED_COOKIES.contains(&name) {
        return Err(BandcampError::CookiesExpired {
            cookie: name.to_string(),
            expired_ago_secs: (now - expiry_secs) as u64,
        });
    }
    // The file is re-read on every request, so the same expired cookie is
    // seen again and again: warn the first time, then stay quiet.
    if note_expired(name, expiry_secs) {
        tracing::warn!("Cookie '{}' expired, skipping", name);
    } else {
        tracing::debug!("Cookie '{}' expired, skipping", name);
    }
    Ok(false)
}

/// Records an expired cookie (by name and expiry, so a re-uploaded file with
/// a different expiry counts as new). True if newly noted.
fn note_expired(name: &str, expiry_secs: i64) -> bool {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashSet<(String, i64)>>> = OnceLock::new();
    SEEN.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert((name.to_string(), expiry_secs))
}

/// Parse Netscape/txt format cookies (Get cookies.txt)
fn parse_netscape_cookies(content: &str) -> Result<Vec<(String, String, String)>, BandcampError> {
    let mut cookies = Vec::new();

    for line in content.lines() {
        let line = line.trim();

        // Skip comments and empty lines
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // Netscape format: domain, flag, path, secure, expiry, name, value
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 7 {
            let domain = parts[0].trim_start_matches('.');
            let name = parts[5];
            let value = parts[6];

            if domain.contains("bandcamp.com") {
                let expiry: i64 = parts[4].parse().unwrap_or(0);
                if !is_live(name, expiry)? {
                    continue;
                }

                cookies.push((name.to_string(), value.to_string(), domain.to_string()));
            }
        }
    }

    if cookies.is_empty() {
        return Err(BandcampError::InvalidCookieFormat(
            "No Bandcamp cookies found in Netscape format".to_string(),
        ));
    }

    Ok(cookies)
}

/// Build a reqwest cookie jar from parsed cookies
fn build_cookie_jar(cookies: &ValidCookies) -> Jar {
    let jar = Jar::default();
    let base_url: url::Url = "https://bandcamp.com".parse().unwrap();

    for (name, value, domain) in &cookies.cookies {
        // Build cookie string
        let cookie_str = format!(
            "{}={}; Domain={}; Path=/",
            name,
            value,
            if domain.starts_with('.') {
                domain.as_str()
            } else {
                domain
            }
        );

        jar.add_cookie_str(&cookie_str, &base_url);
    }

    jar
}

/// Check that required cookies are present
fn validate_cookies(cookies: &[(String, String, String)]) -> Result<(), BandcampError> {
    let cookie_names: Vec<&str> = cookies.iter().map(|(name, _, _)| name.as_str()).collect();

    if cookies.is_empty() {
        return Err(BandcampError::InvalidCookieFormat(
            "No cookies found".to_string(),
        ));
    }

    for required in REQUIRED_COOKIES {
        if !cookie_names.contains(required) {
            return Err(BandcampError::MissingCookie {
                name: (*required).to_string(),
            });
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn an_expired_cookie_is_reported_once_per_name_and_expiry() {
        // The set is process-wide: these cookie names must stay unique to this test.
        assert!(note_expired("dedupe_test_cookie", 1_000));
        assert!(!note_expired("dedupe_test_cookie", 1_000));
        assert!(note_expired("dedupe_test_cookie", 2_000));
        assert!(note_expired("dedupe_other_cookie", 1_000));
    }

    #[test]
    fn parse_json_array_format() {
        let json = r#"[
            {"name": "identity", "value": "abc123", "domain": ".bandcamp.com"},
            {"name": "js_id", "value": "xyz789", "domain": ".bandcamp.com"}
        ]"#;

        let cookies = parse_cookies(json).unwrap();
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0].0, "identity");
    }

    #[test]
    fn parse_netscape_format() {
        // Use a far-future expiry (year 2040) so cookies aren't considered expired
        let txt = r#"# Netscape HTTP Cookie File
.bandcamp.com	TRUE	/	TRUE	2208988800	identity	abc123
.bandcamp.com	TRUE	/	TRUE	2208988800	client_id	xyz789
"#;

        let cookies = parse_cookies(txt).unwrap();
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0].0, "identity");
    }

    #[test]
    fn expired_identity_cookie_returns_error() {
        // Expiry in the past (year 2009)
        let txt = r#"# Netscape HTTP Cookie File
.bandcamp.com	TRUE	/	TRUE	1234567890	identity	abc123
"#;

        let result = parse_cookies(txt);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("expired"),
            "Expected expiry error, got: {}",
            err
        );
    }

    #[test]
    fn expired_non_identity_cookie_is_skipped() {
        let txt = r#"# Netscape HTTP Cookie File
.bandcamp.com	TRUE	/	TRUE	2208988800	identity	abc123
.bandcamp.com	TRUE	/	TRUE	1234567890	other_cookie	xyz789
"#;

        let cookies = parse_cookies(txt).unwrap();
        // Only identity should remain, other_cookie was expired and skipped
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].0, "identity");
    }

    const GOOD: &str = r#"[{"name":"identity","value":"abc123","domain":".bandcamp.com"}]"#;

    #[test]
    fn valid_cookies_accepts_a_usable_file_and_keeps_its_bytes() {
        let valid = ValidCookies::parse(GOOD.as_bytes()).unwrap();
        assert_eq!(valid.as_bytes(), GOOD.as_bytes());
    }

    #[test]
    fn valid_cookies_rejects_what_load_cookies_would_reject() {
        let other_domain = r#"[{"name":"identity","value":"x","domain":".example.com"}]"#;
        let kind = |bytes: &[u8]| match ValidCookies::parse(bytes).unwrap_err() {
            CookieError::Empty => "empty",
            CookieError::NotUtf8 => "not utf-8",
            CookieError::Invalid(_) => "invalid",
        };
        assert_eq!(kind(b""), "empty");
        assert_eq!(kind(b"  \n "), "empty");
        assert_eq!(kind(&[0xff, 0xfe]), "not utf-8");
        assert_eq!(kind(b"[]"), "invalid");
        assert_eq!(kind(other_domain.as_bytes()), "invalid");
        assert_eq!(kind(NO_IDENTITY.as_bytes()), "invalid");
    }

    /// A bandcamp.com export with cookies, but not the one that logs in.
    const NO_IDENTITY: &str = r#"[{"name":"js_id","value":"v","domain":".bandcamp.com"}]"#;

    #[test]
    fn missing_identity_is_a_missing_cookie_error_with_a_hint() {
        let err = parse_cookies(NO_IDENTITY)
            .and_then(|c| validate_cookies(&c))
            .unwrap_err();
        assert!(
            matches!(&err, BandcampError::MissingCookie { name } if name == "identity"),
            "got {err:?}"
        );
        let shown = BandcampError::from(ValidCookies::parse(NO_IDENTITY.as_bytes()).unwrap_err())
            .to_string();
        assert!(shown.contains("log in to bandcamp.com"), "{shown}");
    }

    #[test]
    fn load_cookies_and_valid_cookies_agree() {
        let dir = std::env::temp_dir().join(format!("bandcamp-cookies-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for content in [GOOD, NO_IDENTITY, "[]", "not json", ""] {
            let path = dir.join("cookies.json");
            std::fs::write(&path, content).unwrap();
            assert_eq!(
                load_cookies(&path).is_ok(),
                ValidCookies::parse(content.as_bytes()).is_ok(),
                "{content:?}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_json_error_does_not_quote_the_content() {
        // serde_json says: invalid type: string "s3cr3t-value", expected a boolean
        let err = ValidCookies::parse(
            br#"[{"name":"identity","value":"v","domain":".bandcamp.com","secure":"s3cr3t-value"}]"#,
        )
        .unwrap_err()
        .to_string();
        assert!(!err.contains("s3cr3t"), "leaked: {err}");
        assert!(err.contains("line"), "{err}");
    }

    #[test]
    fn debug_of_valid_cookies_never_shows_a_value() {
        let valid = ValidCookies::parse(
            br#"[{"name":"identity","value":"s3cr3t-value","domain":".bandcamp.com"}]"#,
        )
        .unwrap();
        let shown = format!("{valid:?}");
        assert!(!shown.contains("s3cr3t"), "leaked: {shown}");
        assert!(shown.contains("1 cookies"), "{shown}");
    }

    fn json_cookie(name: &str, expiration: &str) -> String {
        format!(
            r#"[{{"name":"{name}","value":"v","domain":".bandcamp.com","expirationDate":{expiration}}},
                {{"name":"other","value":"v","domain":".bandcamp.com"}}]"#
        )
    }

    #[test]
    fn json_expired_identity_is_rejected_like_netscape() {
        let err = parse_cookies(&json_cookie("identity", "1234567890.5")).unwrap_err();
        assert!(
            matches!(err, BandcampError::CookiesExpired { .. }),
            "got {err:?}"
        );
        assert!(ValidCookies::parse(json_cookie("identity", "1234567890").as_bytes()).is_err());
    }

    #[test]
    fn json_expired_other_cookie_is_skipped() {
        let cookies = parse_cookies(&json_cookie("extra", "1234567890")).unwrap();
        let names: Vec<_> = cookies.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(names, vec!["other"]);
    }

    #[test]
    fn json_future_fractional_expiry_and_session_cookies_are_kept() {
        let cookies = parse_cookies(&json_cookie("identity", "2208988800.123")).unwrap();
        assert_eq!(cookies.len(), 2);
        // Session cookie: no expirationDate at all.
        assert!(ValidCookies::parse(GOOD.as_bytes()).is_ok());
    }
}

//! IPC Protocol types for the ACID (Append-Only Content-Indexed Database) service.
//!
//! Pure types with no network dependencies. Shared between:
//! - mdma-acid (server)
//! - acid-ipc-client (used by services that write/read facts)

use serde::{Deserialize, Serialize};
use thiserror::Error;

mod fact_clock;
pub use fact_clock::{line_stamp, next_stamp, system_clock, Clock, Stamped};
mod follow;
pub use follow::{follow, FollowError, FollowReport, LogPosition, LogSink};

// ============================================================================
// JSONL line helpers
// ============================================================================

/// Return true if the JSONL line belongs to `entity`.
///
/// Facts are stored in array format `[entity, ...]`. Parse just the first element.
pub fn is_entity_match(line: &str, entity: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    v.get(0)
        .and_then(|e| e.as_str())
        .map(|e| e == entity)
        .unwrap_or(false)
}

// ============================================================================
// Cursor helpers
// ============================================================================

/// Encode a line offset as an opaque cursor token.
///
/// Internal format is `"line:<n>"` but callers must treat this as opaque.
pub fn cursor_from_offset(offset: usize) -> String {
    format!("line:{offset}")
}

/// Decode a line offset from an opaque cursor token.
///
/// Returns `None` if the cursor is unrecognised or malformed.
pub fn offset_from_cursor(cursor: &str) -> Option<usize> {
    cursor.strip_prefix("line:")?.parse().ok()
}

/// Identifies a line of the log by position and content digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinePin {
    /// 0-based line number.
    pub line: usize,
    /// Lowercase hex SHA-256 of the line's bytes, without the newline.
    pub sha256: String,
}

/// Lowercase hex SHA-256 of a line's bytes (no newline).
pub fn line_digest(line: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    Sha256::digest(line.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

// ============================================================================
// Log names (ADR-038 §1)
// ============================================================================

/// Why a string is not a [`LogName`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid log name {name:?}: must be 1 to 64 bytes of [a-z0-9-]")]
pub struct LogNameError {
    name: String,
}

/// The name of one fact log, parsed: `[a-z0-9-]{1,64}`, so it can be a directory
/// name and never escapes `layers/`.
///
/// The owned log is `library` and is the default. It is left out when a
/// request or event is serialised, so every existing client and line is
/// unchanged; an absent name reads as `library`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LogName(String);

const LIBRARY_LOG: &str = "library";

/// The longest log name, in bytes.
pub const MAX_LOG_NAME_BYTES: usize = 64;

impl LogName {
    pub fn new(name: &str) -> Result<Self, LogNameError> {
        let valid = !name.is_empty()
            && name.len() <= MAX_LOG_NAME_BYTES
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid {
            Ok(Self(name.to_string()))
        } else {
            Err(LogNameError {
                name: name.to_string(),
            })
        }
    }

    /// The owned log.
    pub fn library() -> Self {
        Self(LIBRARY_LOG.to_string())
    }

    pub fn is_library(&self) -> bool {
        self.0 == LIBRARY_LOG
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for LogName {
    fn default() -> Self {
        Self::library()
    }
}

impl std::fmt::Display for LogName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::str::FromStr for LogName {
    type Err = LogNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl TryFrom<String> for LogName {
    type Error = LogNameError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::new(&s)
    }
}

impl From<LogName> for String {
    fn from(name: LogName) -> String {
        name.0
    }
}

// ============================================================================
// Fact Entry
// ============================================================================

/// A single fact entry with pre-serialized JSON values.
///
/// ACID is domain-agnostic — it accepts arbitrary JSON strings.
/// The caller is responsible for serializing `value` and `source` to JSON
/// before placing them in this struct.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactEntry {
    pub value_json: String,
    pub source_json: String,
}

// ============================================================================
// Request Types
// ============================================================================

/// Requests that can be sent to the ACID service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AcidRequest {
    /// Ping to check if service is alive.
    Ping,

    /// Write a batch of facts for an entity.
    ///
    /// `log` names the log written to; absent means the owned `library` log.
    WriteFacts {
        #[serde(default, skip_serializing_if = "LogName::is_library")]
        log: LogName,
        entity: String,
        facts: Vec<FactEntry>,
    },

    /// Read a chunk of the append-only stream starting after the given cursor.
    ///
    /// `cursor: None` means "start from the beginning".
    /// Pass the `cursor` from the previous `StreamChunk` to page forward.
    ///
    /// `expect` pins the last line the client already has (the line just before
    /// `cursor`). If the log no longer has that line, the service answers
    /// `StreamDiverged` instead of returning lines.
    ///
    /// `log` names the log read; absent means the owned `library` log. Cursors
    /// and pins belong to one log and never cross to another.
    ReadStream {
        #[serde(default, skip_serializing_if = "LogName::is_library")]
        log: LogName,
        cursor: Option<String>,
        limit: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect: Option<LinePin>,
    },

    /// Retract a batch of facts for an entity.
    ///
    /// Appends retraction records to the log. Semantically the inverse of
    /// `WriteFacts` (Assert); uses `Operation::Retract` in the stored fact.
    RetractFacts {
        #[serde(default, skip_serializing_if = "LogName::is_library")]
        log: LogName,
        entity: String,
        facts: Vec<FactEntry>,
    },

    /// Read all stored facts for a single entity of one log.
    ReadEntity {
        #[serde(default, skip_serializing_if = "LogName::is_library")]
        log: LogName,
        entity: String,
    },
}

// ============================================================================
// Response Types
// ============================================================================

/// A chunk of stream data returned by `ReadStream`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamChunk {
    /// The log the lines are of. Absent on the wire means the owned log, so a
    /// reply from an ACID that predates named logs reads as owned; a caller that
    /// asked for another log refuses it (see [`ReadError::WrongLog`]).
    #[serde(default, skip_serializing_if = "LogName::is_library")]
    pub log: LogName,
    pub lines: Vec<String>,
    /// Opaque cursor pointing past the last returned line.
    /// Pass this back in the next `ReadStream` request to continue paging.
    pub cursor: String,
    /// Identity of the fact log. Changes when the log is replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// Number of lines currently in the log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<usize>,
}

/// All facts for a single entity, returned by `ReadEntity`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityFacts {
    /// The log the lines are of (absent means the owned log, as for `StreamChunk`).
    #[serde(default, skip_serializing_if = "LogName::is_library")]
    pub log: LogName,
    pub lines: Vec<String>,
}

/// Responses from the ACID service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AcidResponse {
    /// Pong response to Ping.
    Pong,

    /// Confirmation that facts were written successfully.
    WriteOk { facts_written: usize },

    /// Confirmation that facts were retracted successfully.
    RetractOk { facts_retracted: usize },

    /// A chunk of stream lines.
    StreamChunk(StreamChunk),

    /// All facts for a requested entity.
    EntityFacts(EntityFacts),

    /// The pinned line is missing or differs: the log was rewritten or replaced.
    /// The client must resynchronise from the start. `log` is the log it is
    /// about (absent means the owned log).
    StreamDiverged {
        #[serde(default, skip_serializing_if = "LogName::is_library")]
        log: LogName,
        epoch: String,
        total_lines: usize,
    },

    /// A write named a log that does not exist: it has no directory. ACID never
    /// creates the directory of a log (ADR-038 §1.2), and a write creates no
    /// log by naming one.
    UnknownLog { log: LogName },

    /// A read named a log that does not exist. Distinct from an empty log.
    LogAbsent { log: LogName },

    /// Error response.
    Error { message: String },
}

// ============================================================================
// Pinned reads
// ============================================================================

/// Outcome of a pinned stream read.
///
/// `Chunk` always carries the log identity, so a caller can only ever append
/// lines that came with an epoch. Lines from an unversioned node are never
/// exposed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinnedRead {
    Chunk {
        lines: Vec<String>,
        cursor: String,
        epoch: String,
        total_lines: usize,
    },
    /// The pinned line is gone: the log was rewritten or replaced.
    Diverged { epoch: String, total_lines: usize },
    /// The node sent no epoch (an old node that ignores pins). Its lines cannot
    /// be verified and must not be appended.
    Unversioned,
}

/// Why the answer to a read is not the log's lines.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReadError {
    /// The service refused, or answered with something else than a read.
    #[error("{0}")]
    Service(String),
    /// The log asked for has no directory (ADR-038 §1.2).
    #[error("log {0} does not exist")]
    LogAbsent(LogName),
    /// The reply is of another log than the one asked for. An ACID or gateway
    /// that predates named logs drops the name, so its answer is the owned
    /// log's; taking it for the requested log's would be silently wrong.
    #[error(
        "asked for log {requested} but the reply is of log {echoed}: \
         the node or gateway does not know named logs"
    )]
    WrongLog { requested: LogName, echoed: LogName },
}

/// `Ok` when a reply of log `echoed` answers a request for `requested`.
pub fn check_echo(requested: &LogName, echoed: &LogName) -> Result<(), ReadError> {
    if requested == echoed {
        Ok(())
    } else {
        Err(ReadError::WrongLog {
            requested: requested.clone(),
            echoed: echoed.clone(),
        })
    }
}

/// Interpret the answer to a pinned `ReadStream` of `log`, however it was
/// carried (direct IPC or through the gateway). The reply must be of `log`.
pub fn classify_read(response: AcidResponse, log: &LogName) -> Result<PinnedRead, ReadError> {
    match response {
        AcidResponse::StreamChunk(StreamChunk {
            log: echoed,
            lines,
            cursor,
            epoch,
            total_lines,
        }) => {
            check_echo(log, &echoed)?;
            match (epoch, total_lines) {
                (Some(epoch), Some(total_lines)) => Ok(PinnedRead::Chunk {
                    lines,
                    cursor,
                    epoch,
                    total_lines,
                }),
                _ => Ok(PinnedRead::Unversioned),
            }
        }
        AcidResponse::StreamDiverged {
            log: echoed,
            epoch,
            total_lines,
        } => {
            check_echo(log, &echoed)?;
            Ok(PinnedRead::Diverged { epoch, total_lines })
        }
        AcidResponse::Error { message } => Err(ReadError::Service(message)),
        AcidResponse::LogAbsent { log } => Err(ReadError::LogAbsent(log)),
        other => Err(ReadError::Service(format!(
            "unexpected response: {:?}",
            other
        ))),
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    // ---- cursor helpers -----------------------------------------------------

    #[test]
    fn cursor_roundtrip() {
        let cursor = cursor_from_offset(42);
        assert_eq!(cursor, "line:42");
        assert_eq!(offset_from_cursor(&cursor), Some(42));
    }

    #[test]
    fn cursor_from_zero() {
        let cursor = cursor_from_offset(0);
        assert_eq!(offset_from_cursor(&cursor), Some(0));
    }

    #[test]
    fn offset_from_invalid_cursor_returns_none() {
        assert_eq!(offset_from_cursor("timestamp:1234"), None);
        assert_eq!(offset_from_cursor("line:notanumber"), None);
        assert_eq!(offset_from_cursor("garbage"), None);
    }

    // ---- FactEntry ----------------------------------------------------------

    #[test]
    fn fact_entry_roundtrip() {
        let entry = FactEntry {
            value_json: r#"{"bpm":128}"#.to_string(),
            source_json: r#"{"source":"analyser"}"#.to_string(),
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: FactEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.value_json, entry.value_json);
        assert_eq!(parsed.source_json, entry.source_json);
    }

    // ---- AcidRequest --------------------------------------------------------

    #[test]
    fn acid_request_ping_roundtrip() {
        let req = AcidRequest::Ping;
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"type\":\"Ping\""), "json was: {json}");
        let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, AcidRequest::Ping));
    }

    #[test]
    fn acid_request_write_facts_roundtrip() {
        let req = AcidRequest::WriteFacts {
            log: LogName::library(),
            entity: "track:sha256:abc123".to_string(),
            facts: vec![FactEntry {
                value_json: r#""techno""#.to_string(),
                source_json: r#"{"source":"tagger"}"#.to_string(),
            }],
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"type\":\"WriteFacts\""), "json was: {json}");
        let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidRequest::WriteFacts { entity, facts, .. } => {
                assert_eq!(entity, "track:sha256:abc123");
                assert_eq!(facts.len(), 1);
                assert_eq!(facts[0].value_json, r#""techno""#);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn acid_request_read_stream_with_none_cursor() {
        let req = AcidRequest::ReadStream {
            log: LogName::library(),
            cursor: None,
            limit: 100,
            expect: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"type\":\"ReadStream\""), "json was: {json}");
        assert!(!json.contains("expect"), "json was: {json}");
        let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidRequest::ReadStream { cursor, limit, .. } => {
                assert_eq!(cursor, None);
                assert_eq!(limit, 100);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn acid_request_read_stream_with_cursor() {
        let req = AcidRequest::ReadStream {
            log: LogName::library(),
            cursor: Some("line:42".to_string()),
            limit: 10,
            expect: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidRequest::ReadStream { cursor, limit, .. } => {
                assert_eq!(cursor.as_deref(), Some("line:42"));
                assert_eq!(limit, 10);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn old_style_read_stream_without_expect_parses() {
        let json = r#"{"type":"ReadStream","cursor":"line:3","limit":5}"#;
        let parsed: AcidRequest = serde_json::from_str(json).unwrap();
        match parsed {
            AcidRequest::ReadStream { expect, limit, .. } => {
                assert_eq!(expect, None);
                assert_eq!(limit, 5);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn read_stream_with_expect_roundtrip() {
        let req = AcidRequest::ReadStream {
            log: LogName::library(),
            cursor: Some("line:3".to_string()),
            limit: 5,
            expect: Some(LinePin {
                line: 2,
                sha256: line_digest("x"),
            }),
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidRequest::ReadStream { expect, .. } => {
                assert_eq!(expect.unwrap().line, 2);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn old_style_stream_chunk_without_epoch_parses() {
        let json = r#"{"type":"StreamChunk","lines":["a"],"cursor":"line:1"}"#;
        let parsed: AcidResponse = serde_json::from_str(json).unwrap();
        match parsed {
            AcidResponse::StreamChunk(c) => {
                assert_eq!(c.epoch, None);
                assert_eq!(c.total_lines, None);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn stream_diverged_roundtrip() {
        let resp = AcidResponse::StreamDiverged {
            log: LogName::library(),
            epoch: "abc".to_string(),
            total_lines: 9,
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"StreamDiverged\""), "json: {json}");
        let parsed: AcidResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            AcidResponse::StreamDiverged { total_lines: 9, .. }
        ));
    }

    #[test]
    fn classify_read_separates_versioned_chunks_divergence_and_old_nodes() {
        let chunk = |epoch: Option<&str>, total: Option<usize>| {
            AcidResponse::StreamChunk(StreamChunk {
                log: LogName::library(),
                lines: vec!["a".into()],
                cursor: "line:1".into(),
                epoch: epoch.map(String::from),
                total_lines: total,
            })
        };
        let classify_read = |r| classify_read(r, &LogName::library());
        assert_eq!(
            classify_read(chunk(Some("e"), Some(1))),
            Ok(PinnedRead::Chunk {
                lines: vec!["a".into()],
                cursor: "line:1".into(),
                epoch: "e".into(),
                total_lines: 1
            })
        );
        assert_eq!(
            classify_read(chunk(None, None)),
            Ok(PinnedRead::Unversioned)
        );
        assert_eq!(
            classify_read(chunk(Some("e"), None)),
            Ok(PinnedRead::Unversioned)
        );
        assert_eq!(
            classify_read(AcidResponse::StreamDiverged {
                log: LogName::library(),
                epoch: "e".into(),
                total_lines: 4
            }),
            Ok(PinnedRead::Diverged {
                epoch: "e".into(),
                total_lines: 4
            })
        );
        assert_eq!(
            classify_read(AcidResponse::Error {
                message: "boom".into()
            }),
            Err(ReadError::Service("boom".to_string()))
        );
        assert!(classify_read(AcidResponse::Pong)
            .unwrap_err()
            .to_string()
            .starts_with("unexpected response"));
    }

    fn recordings() -> LogName {
        LogName::new("recordings").unwrap()
    }

    /// A reply of the log asked for is accepted, for a named log as for the owned one.
    #[test]
    fn classify_read_accepts_a_reply_that_echoes_the_requested_log() {
        let reply = AcidResponse::StreamChunk(StreamChunk {
            log: recordings(),
            lines: vec!["a".into()],
            cursor: "line:1".into(),
            epoch: Some("e".into()),
            total_lines: Some(1),
        });
        assert!(matches!(
            classify_read(reply, &recordings()),
            Ok(PinnedRead::Chunk { .. })
        ));
    }

    /// An ACID or gateway that predates named logs answers a request for
    /// recordings with the owned log's lines and no `log`. That must fail, not
    /// hand owned facts to a caller that asked for recordings.
    #[test]
    fn classify_read_refuses_an_old_style_reply_with_no_log_for_a_named_log() {
        let old: AcidResponse = serde_json::from_str(
            r#"{"type":"StreamChunk","lines":["owned"],"cursor":"line:1","epoch":"e","total_lines":1}"#,
        )
        .unwrap();
        assert_eq!(
            classify_read(old, &recordings()),
            Err(ReadError::WrongLog {
                requested: recordings(),
                echoed: LogName::library()
            })
        );
        let old_diverged: AcidResponse =
            serde_json::from_str(r#"{"type":"StreamDiverged","epoch":"e","total_lines":1}"#)
                .unwrap();
        assert!(matches!(
            classify_read(old_diverged, &recordings()),
            Err(ReadError::WrongLog { .. })
        ));
    }

    /// The same check runs for the owned log: a reply of another log is refused.
    #[test]
    fn classify_read_refuses_a_reply_of_another_log_for_the_owned_log() {
        let reply = AcidResponse::StreamChunk(StreamChunk {
            log: recordings(),
            lines: vec![],
            cursor: "line:0".into(),
            epoch: Some("e".into()),
            total_lines: Some(0),
        });
        assert!(matches!(
            classify_read(reply, &LogName::library()),
            Err(ReadError::WrongLog { .. })
        ));
    }

    #[test]
    fn replies_name_a_non_owned_log_and_leave_the_owned_one_out() {
        let owned = StreamChunk {
            log: LogName::library(),
            lines: vec![],
            cursor: "line:0".into(),
            epoch: None,
            total_lines: None,
        };
        assert!(!serde_json::to_string(&owned).unwrap().contains("log"));
        let named = StreamChunk {
            log: recordings(),
            ..owned
        };
        assert!(serde_json::to_string(&named)
            .unwrap()
            .contains(r#""log":"recordings""#));
    }

    #[test]
    fn line_digest_is_lowercase_hex_sha256() {
        assert_eq!(
            line_digest("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    // ---- AcidResponse -------------------------------------------------------

    #[test]
    fn acid_response_pong_roundtrip() {
        let resp = AcidResponse::Pong;
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"Pong\""), "json was: {json}");
        let parsed: AcidResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, AcidResponse::Pong));
    }

    #[test]
    fn acid_response_write_ok_roundtrip() {
        let resp = AcidResponse::WriteOk { facts_written: 7 };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"WriteOk\""), "json was: {json}");
        let parsed: AcidResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidResponse::WriteOk { facts_written } => assert_eq!(facts_written, 7),
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn acid_response_stream_chunk_roundtrip() {
        let chunk = StreamChunk {
            log: LogName::library(),
            lines: vec!["line1".to_string(), "line2".to_string()],
            cursor: "line:2".to_string(),
            epoch: None,
            total_lines: None,
        };
        let resp = AcidResponse::StreamChunk(chunk);
        let json = serde_json::to_string(&resp).unwrap();
        assert!(
            json.contains("\"type\":\"StreamChunk\""),
            "json was: {json}"
        );
        let parsed: AcidResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidResponse::StreamChunk(c) => {
                assert_eq!(c.lines, vec!["line1", "line2"]);
                assert_eq!(c.cursor, "line:2");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn acid_request_retract_facts_roundtrip() {
        let req = AcidRequest::RetractFacts {
            log: LogName::library(),
            entity: "track:sha256:abc123".to_string(),
            facts: vec![FactEntry {
                value_json: r#""techno""#.to_string(),
                source_json: r#"{"source":"tagger"}"#.to_string(),
            }],
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(
            json.contains("\"type\":\"RetractFacts\""),
            "json was: {json}"
        );
        let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidRequest::RetractFacts { entity, facts, .. } => {
                assert_eq!(entity, "track:sha256:abc123");
                assert_eq!(facts.len(), 1);
                assert_eq!(facts[0].value_json, r#""techno""#);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn acid_request_read_entity_roundtrip() {
        let req = AcidRequest::ReadEntity {
            log: LogName::library(),
            entity: "track:sha256:abc123".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"type\":\"ReadEntity\""), "json was: {json}");
        let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidRequest::ReadEntity { entity, .. } => {
                assert_eq!(entity, "track:sha256:abc123");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    // ---- LogName ------------------------------------------------------------

    #[test]
    fn log_name_accepts_lowercase_digits_and_dashes() {
        for ok in ["library", "recordings", "explore-2", "a"] {
            assert_eq!(LogName::new(ok).unwrap().as_str(), ok);
        }
    }

    #[test]
    fn log_name_rejects_what_could_leave_the_layers_directory() {
        for bad in ["", "..", "a/b", "Upper", "under_score", "dot.ted", "a b"] {
            assert!(LogName::new(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn log_name_is_capped_at_64_bytes() {
        assert!(LogName::new(&"a".repeat(MAX_LOG_NAME_BYTES)).is_ok());
        assert!(LogName::new(&"a".repeat(MAX_LOG_NAME_BYTES + 1)).is_err());
    }

    #[test]
    fn log_name_default_is_library() {
        assert!(LogName::default().is_library());
        assert!(!LogName::new("recordings").unwrap().is_library());
    }

    #[test]
    fn invalid_log_name_on_the_wire_is_an_error_not_a_default() {
        let json = r#"{"type":"ReadEntity","log":"../x","entity":"e"}"#;
        assert!(serde_json::from_str::<AcidRequest>(json).is_err());
    }

    /// Old clients send no `log` and mean the owned log; the owned log is not
    /// written on the wire, so every existing line is unchanged.
    #[test]
    fn absent_log_means_library_and_library_is_not_serialised() {
        let old = r#"{"type":"WriteFacts","entity":"e","facts":[]}"#;
        match serde_json::from_str::<AcidRequest>(old).unwrap() {
            AcidRequest::WriteFacts { log, .. } => assert!(log.is_library()),
            other => panic!("unexpected variant: {other:?}"),
        }
        let owned = AcidRequest::WriteFacts {
            log: LogName::library(),
            entity: "e".into(),
            facts: vec![],
        };
        assert_eq!(
            serde_json::to_string(&owned).unwrap(),
            r#"{"type":"WriteFacts","entity":"e","facts":[]}"#
        );
    }

    #[test]
    fn named_log_roundtrips_on_every_request() {
        let log = LogName::new("recordings").unwrap();
        let requests = vec![
            AcidRequest::WriteFacts {
                log: log.clone(),
                entity: "e".into(),
                facts: vec![],
            },
            AcidRequest::RetractFacts {
                log: log.clone(),
                entity: "e".into(),
                facts: vec![],
            },
            AcidRequest::ReadEntity {
                log: log.clone(),
                entity: "e".into(),
            },
            AcidRequest::ReadStream {
                log: log.clone(),
                cursor: None,
                limit: 1,
                expect: None,
            },
        ];
        for request in requests {
            let json = serde_json::to_string(&request).unwrap();
            assert!(json.contains(r#""log":"recordings""#), "json was: {json}");
            let parsed: AcidRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
        }
    }

    #[test]
    fn acid_response_retract_ok_roundtrip() {
        let resp = AcidResponse::RetractOk { facts_retracted: 3 };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"RetractOk\""), "json was: {json}");
        let parsed: AcidResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidResponse::RetractOk { facts_retracted } => assert_eq!(facts_retracted, 3),
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn acid_response_entity_facts_roundtrip() {
        let resp = AcidResponse::EntityFacts(EntityFacts {
            log: LogName::library(),
            lines: vec!["line1".to_string(), "line2".to_string()],
        });
        let json = serde_json::to_string(&resp).unwrap();
        assert!(
            json.contains("\"type\":\"EntityFacts\""),
            "json was: {json}"
        );
        let parsed: AcidResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidResponse::EntityFacts(ef) => {
                assert_eq!(ef.lines, vec!["line1", "line2"]);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn acid_response_error_roundtrip() {
        let resp = AcidResponse::Error {
            message: "something went wrong".to_string(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"Error\""), "json was: {json}");
        let parsed: AcidResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            AcidResponse::Error { message } => {
                assert_eq!(message, "something went wrong");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }
}

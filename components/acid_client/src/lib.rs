//! ACID Client
//!
//! NNG client for connecting to the ACID fact store service.

pub use acid_protocol::{
    follow, line_digest, AcidRequest, AcidResponse, EntityFacts, FactEntry, FollowError,
    FollowReport, LinePin, LogName, LogPosition, LogSink, PinnedRead, ReadError, StreamChunk,
};
pub use nng_transport::NngClientError as ClientError;

use acid_protocol::check_echo;
use nng_transport::ReqSlot;
use std::time::Duration;
use thiserror::Error;

/// Why a log has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// A write named a log with no directory.
    Unknown,
    /// A read named a log with no directory.
    Absent,
}

/// Why an operation on a named log failed.
#[derive(Debug, Error)]
pub enum LogError {
    /// The log does not exist: it has no directory (ADR-038 §1.2). The caller
    /// decides what that means for it (an optional layer is not installed).
    #[error("log {log} does not exist ({kind:?})")]
    Missing { log: LogName, kind: Missing },

    /// The reply is of another log than the one asked for: an ACID or gateway
    /// that predates named logs dropped the name, and its answer is the owned
    /// log's.
    #[error(
        "asked for log {requested} but the reply is of log {echoed}: \
         the node or gateway does not know named logs"
    )]
    WrongLog { requested: LogName, echoed: LogName },

    #[error(transparent)]
    Client(#[from] ClientError),
}

impl From<LogError> for ClientError {
    fn from(e: LogError) -> Self {
        match e {
            LogError::Client(e) => e,
            other => ClientError::Service(other.to_string()),
        }
    }
}

impl From<ReadError> for LogError {
    fn from(e: ReadError) -> Self {
        match e {
            ReadError::Service(message) => LogError::Client(ClientError::Service(message)),
            ReadError::LogAbsent(log) => LogError::Missing {
                log,
                kind: Missing::Absent,
            },
            ReadError::WrongLog { requested, echoed } => LogError::WrongLog { requested, echoed },
        }
    }
}

/// The answer an operation did not expect: a missing log, or the service's own
/// message, or a description of the answer.
fn unexpected(response: AcidResponse) -> LogError {
    match response {
        AcidResponse::UnknownLog { log } => LogError::Missing {
            log,
            kind: Missing::Unknown,
        },
        AcidResponse::LogAbsent { log } => LogError::Missing {
            log,
            kind: Missing::Absent,
        },
        AcidResponse::Error { message } => LogError::Client(ClientError::Service(message)),
        other => LogError::Client(ClientError::Service(format!(
            "unexpected response: {:?}",
            other
        ))),
    }
}

/// The lines of an `EntityFacts` reply to a read of `log`; a reply of another
/// log is refused.
fn entity_lines(response: AcidResponse, log: &LogName) -> Result<Vec<String>, LogError> {
    match response {
        AcidResponse::EntityFacts(ef) => {
            check_echo(log, &ef.log)?;
            Ok(ef.lines)
        }
        other => Err(unexpected(other)),
    }
}

/// The chunk of a `StreamChunk` reply to a read of `log`; a reply of another
/// log is refused.
fn stream_chunk(response: AcidResponse, log: &LogName) -> Result<StreamChunk, LogError> {
    match response {
        AcidResponse::StreamChunk(chunk) => {
            check_echo(log, &chunk.log)?;
            Ok(chunk)
        }
        other => Err(unexpected(other)),
    }
}

/// How long a request may wait to be sent: to find a connection to ACID.
/// Short, so a dead socket is replaced and the request retried once quickly.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(1);

/// How long ACID may take to answer.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest a request can take: a send that fails, the retry's send wait and
/// the reply wait. What a caller that retries must budget for one attempt.
pub const REQUEST_WORST_CASE: Duration =
    SEND_TIMEOUT.saturating_mul(2).saturating_add(REPLY_TIMEOUT);

pub struct AcidClient {
    slot: ReqSlot,
}

impl AcidClient {
    /// A client of the ACID at `address`, which need not be up yet: the dial is
    /// in the background (acid writes are fire-and-forget and must not block
    /// startup), and the slot replaces the socket after a connection failure, so
    /// an ACID that restarts is found again (ADR-030).
    pub fn connect(address: &str) -> Result<Self, ClientError> {
        let slot = ReqSlot::new(address, SEND_TIMEOUT, REPLY_TIMEOUT);
        slot.connect()?;
        Ok(Self { slot })
    }

    fn request(&self, request: &AcidRequest) -> Result<AcidResponse, ClientError> {
        self.slot.request_response(request)
    }

    /// The operations on the log `name`. A log has its own epoch, lock and
    /// cursors; nothing written through one view shows in another.
    pub fn log(&self, name: &LogName) -> LogClient<'_> {
        LogClient {
            client: self,
            log: name.clone(),
        }
    }

    /// The owned log (`library`), which every operation of the client itself
    /// works on.
    fn owned(&self) -> LogClient<'_> {
        self.log(&LogName::library())
    }

    pub fn ping(&self) -> Result<(), ClientError> {
        match self.request(&AcidRequest::Ping)? {
            AcidResponse::Pong => Ok(()),
            other => Err(unexpected(other).into()),
        }
    }

    pub fn write_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, ClientError> {
        Ok(self.owned().write_facts(entity, facts)?)
    }

    pub fn read_stream(
        &self,
        cursor: Option<String>,
        limit: usize,
    ) -> Result<StreamChunk, ClientError> {
        Ok(self.owned().read_stream(cursor, limit)?)
    }

    /// Read a chunk, pinning the last line the caller already has.
    ///
    /// Returns `PinnedRead::Diverged` if the log no longer contains `expect`
    /// (it was rewritten or replaced); the caller must then resynchronise.
    pub fn read_stream_pinned(
        &self,
        cursor: Option<String>,
        limit: usize,
        expect: Option<LinePin>,
    ) -> Result<PinnedRead, ClientError> {
        Ok(self.owned().read_stream_pinned(cursor, limit, expect)?)
    }

    /// Retract a batch of facts for `entity`. Returns the number of retractions appended.
    pub fn retract_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, ClientError> {
        Ok(self.owned().retract_facts(entity, facts)?)
    }

    /// Read all stored facts for a single entity. Returns JSONL lines.
    pub fn read_entity(&self, entity: &str) -> Result<Vec<String>, ClientError> {
        Ok(self.owned().read_entity(entity)?)
    }
}

/// [`AcidClient`] operations on one named log.
pub struct LogClient<'a> {
    client: &'a AcidClient,
    log: LogName,
}

impl LogClient<'_> {
    pub fn write_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, LogError> {
        let req = AcidRequest::WriteFacts {
            log: self.log.clone(),
            entity: entity.to_string(),
            facts: facts.to_vec(),
        };
        match self.client.request(&req)? {
            AcidResponse::WriteOk { facts_written } => Ok(facts_written),
            other => Err(unexpected(other)),
        }
    }

    pub fn read_stream(
        &self,
        cursor: Option<String>,
        limit: usize,
    ) -> Result<StreamChunk, LogError> {
        let req = AcidRequest::ReadStream {
            log: self.log.clone(),
            cursor,
            limit,
            expect: None,
        };
        stream_chunk(self.client.request(&req)?, &self.log)
    }

    /// See [`AcidClient::read_stream_pinned`].
    pub fn read_stream_pinned(
        &self,
        cursor: Option<String>,
        limit: usize,
        expect: Option<LinePin>,
    ) -> Result<PinnedRead, LogError> {
        let req = AcidRequest::ReadStream {
            log: self.log.clone(),
            cursor,
            limit,
            expect,
        };
        Ok(acid_protocol::classify_read(
            self.client.request(&req)?,
            &self.log,
        )?)
    }

    /// Retract a batch of facts for `entity`. Returns the number of retractions appended.
    pub fn retract_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, LogError> {
        let req = AcidRequest::RetractFacts {
            log: self.log.clone(),
            entity: entity.to_string(),
            facts: facts.to_vec(),
        };
        match self.client.request(&req)? {
            AcidResponse::RetractOk { facts_retracted } => Ok(facts_retracted),
            other => Err(unexpected(other)),
        }
    }

    /// Read all stored facts for a single entity. Returns JSONL lines.
    pub fn read_entity(&self, entity: &str) -> Result<Vec<String>, LogError> {
        let req = AcidRequest::ReadEntity {
            log: self.log.clone(),
            entity: entity.to_string(),
        };
        entity_lines(self.client.request(&req)?, &self.log)
    }
}

// Music-domain helpers behind feature flag
#[cfg(feature = "music")]
mod music {
    use super::*;
    use music_facts::{ContentHash, FactSource, MusicValue};
    use serde::Serialize;

    impl AcidClient {
        /// Write music facts through ACID, serializing MusicValue and FactSource to JSON strings.
        pub fn write_music_facts(
            &self,
            hash: &ContentHash,
            facts: &[(MusicValue, FactSource)],
        ) -> Result<usize, ClientError> {
            Ok(self.owned().write_music_facts(hash, facts)?)
        }

        /// Retract music facts through ACID, serializing MusicValue and FactSource to JSON strings.
        pub fn retract_music_facts(
            &self,
            hash: &ContentHash,
            facts: &[(MusicValue, FactSource)],
        ) -> Result<usize, ClientError> {
            Ok(self.owned().retract_music_facts(hash, facts)?)
        }
    }

    impl LogClient<'_> {
        /// Write music facts through ACID, serializing MusicValue and FactSource to JSON strings.
        pub fn write_music_facts(
            &self,
            hash: &ContentHash,
            facts: &[(MusicValue, FactSource)],
        ) -> Result<usize, LogError> {
            self.write_values(hash.as_str(), facts)
        }

        /// Retract music facts through ACID, serializing MusicValue and FactSource to JSON strings.
        pub fn retract_music_facts(
            &self,
            hash: &ContentHash,
            facts: &[(MusicValue, FactSource)],
        ) -> Result<usize, LogError> {
            self.retract_values(hash.as_str(), facts)
        }

        /// Write `facts` of `entity` in one ACID batch (one `WriteFacts` request: all of
        /// them or none). The one write of every kind of value, each serialized as its
        /// JSON: a `MusicValue`, an `OpenMusicValue` (ADR-053: an unknown one is
        /// re-emitted as the JSON it was read as, a known one has the bytes it always
        /// had) or a `ServiceValue`, which is written as given and never read.
        pub fn write_values<V: Serialize>(
            &self,
            entity: &str,
            facts: &[(V, FactSource)],
        ) -> Result<usize, LogError> {
            self.write_facts(entity, &fact_entries(facts)?)
        }

        /// Retract `facts` of `entity` (see [`write_values`](Self::write_values)). The
        /// retract carries the same JSON as the assertion; ACID stores it opaquely and
        /// readers match a retract to its assertion by that JSON value and the source.
        pub fn retract_values<V: Serialize>(
            &self,
            entity: &str,
            facts: &[(V, FactSource)],
        ) -> Result<usize, LogError> {
            self.retract_facts(entity, &fact_entries(facts)?)
        }
    }

    /// The ACID entries of a batch: each value and source as JSON strings.
    fn fact_entries<V: Serialize>(
        facts: &[(V, FactSource)],
    ) -> Result<Vec<FactEntry>, ClientError> {
        facts
            .iter()
            .map(|(value, source)| {
                Ok(FactEntry {
                    value_json: serde_json::to_string(value)?,
                    source_json: serde_json::to_string(source)?,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fact_store::LogStore;
    use pretty_assertions::assert_eq;

    fn service_message(e: LogError) -> String {
        match e {
            LogError::Client(ClientError::Service(m)) => m,
            other => panic!("expected a service error, got {other:?}"),
        }
    }

    #[test]
    fn an_error_reply_is_the_services_own_message() {
        let e = unexpected(AcidResponse::Error {
            message: "disk full".into(),
        });
        assert_eq!(service_message(e), "disk full");
    }

    #[test]
    fn a_reply_of_the_wrong_kind_is_described_as_unexpected() {
        let message = service_message(unexpected(AcidResponse::Pong));
        assert!(message.starts_with("unexpected response:"), "{message}");
    }

    #[test]
    fn a_read_error_of_the_service_stays_the_services_message() {
        let e = LogError::from(ReadError::Service("refused".into()));
        assert_eq!(service_message(e), "refused");
    }

    #[test]
    fn a_missing_log_reaches_a_plain_client_as_a_service_error() {
        let log = LogName::new("recordings").unwrap();
        let e = ClientError::from(LogError::Missing {
            log,
            kind: Missing::Absent,
        });
        match e {
            ClientError::Service(m) => assert!(m.contains("recordings"), "{m}"),
            other => panic!("expected a service error, got {other:?}"),
        }
    }

    /// Verify that ClientError::Service variant is constructable and displays correctly.
    #[test]
    fn client_error_service_display() {
        let err = ClientError::Service("something failed".to_string());
        assert!(err.to_string().contains("something failed"));
    }

    /// Verify that ClientError::Serialization wraps serde_json::Error via From.
    #[test]
    fn client_error_serialization_from_serde() {
        let bad_json = b"not valid json {{{";
        let serde_err = serde_json::from_slice::<AcidRequest>(bad_json).unwrap_err();
        let client_err = ClientError::from(serde_err);
        assert!(client_err.to_string().starts_with("serialization error:"));
    }

    /// Verify that protocol types are re-exported from this crate.
    #[test]
    fn reexported_types_are_usable() {
        let entry = FactEntry {
            value_json: r#"{"bpm":128}"#.to_string(),
            source_json: r#"{"source":"analyser"}"#.to_string(),
        };
        let req = AcidRequest::WriteFacts {
            log: LogName::library(),
            entity: "track:abc".to_string(),
            facts: vec![entry],
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("WriteFacts"));

        let chunk = StreamChunk {
            log: LogName::library(),
            lines: vec!["line".to_string()],
            cursor: "line:1".to_string(),
            epoch: None,
            total_lines: None,
        };
        assert_eq!(chunk.cursor, "line:1");
    }

    // ---- Integration tests (spin up real in-process ACID server) ---------------

    /// An in-process ACID server over its own fact store. The sockets are inproc
    /// (ADR-056) and the memory fact store keeps nothing on disk; the file store
    /// (production-profile run) keeps its logs in a directory that removes itself.
    struct AcidGuard {
        _handle: acid_service::ServerHandle,
    }

    fn spawn_acid() -> (AcidGuard, String) {
        // Own store per server: a shared one would mix facts across parallel tests.
        let store = LogStore::temporary().expect("acid fact store");
        let (handle, addr) = spawn_acid_over(store);
        (AcidGuard { _handle: handle }, addr)
    }

    fn spawn_acid_over(store: LogStore) -> (acid_service::ServerHandle, String) {
        let addr = nng_transport::unique_inproc("acid-facts");
        let events_addr = nng_transport::unique_inproc("acid-events");

        let rep = nng::Socket::new(nng::Protocol::Rep0).expect("rep socket");
        rep.listen(&addr).expect("rep listen");
        let pub_sock = nng::Socket::new(nng::Protocol::Pub0).expect("pub socket");
        pub_sock.listen(&events_addr).expect("pub listen");

        let handle =
            acid_service::start_with_store(rep, pub_sock, store).expect("start acid service");
        // inproc listens synchronously: no wait is needed before a client dials.
        (handle, addr)
    }

    // ---- pinned reads -----------------------------------------------------------

    fn classify_read(response: AcidResponse) -> Result<PinnedRead, ReadError> {
        acid_protocol::classify_read(response, &LogName::library())
    }

    fn chunk(epoch: Option<&str>, total: Option<usize>) -> AcidResponse {
        AcidResponse::StreamChunk(StreamChunk {
            log: LogName::library(),
            lines: vec!["a".to_string()],
            cursor: "line:1".to_string(),
            epoch: epoch.map(str::to_string),
            total_lines: total,
        })
    }

    #[test]
    fn classify_versioned_chunk() {
        match classify_read(chunk(Some("e"), Some(7))).unwrap() {
            PinnedRead::Chunk {
                lines,
                cursor,
                epoch,
                total_lines,
            } => {
                assert_eq!(lines, vec!["a"]);
                assert_eq!(cursor, "line:1");
                assert_eq!(epoch, "e");
                assert_eq!(total_lines, 7);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn classify_chunk_without_epoch_is_unversioned() {
        assert!(matches!(
            classify_read(chunk(None, Some(1))).unwrap(),
            PinnedRead::Unversioned
        ));
        assert!(matches!(
            classify_read(chunk(Some("e"), None)).unwrap(),
            PinnedRead::Unversioned
        ));
    }

    #[test]
    fn classify_diverged() {
        let resp = AcidResponse::StreamDiverged {
            log: LogName::library(),
            epoch: "e".to_string(),
            total_lines: 3,
        };
        match classify_read(resp).unwrap() {
            PinnedRead::Diverged { epoch, total_lines } => {
                assert_eq!(epoch, "e");
                assert_eq!(total_lines, 3);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn classify_error_is_err() {
        let resp = AcidResponse::Error {
            message: "boom".to_string(),
        };
        assert!(classify_read(resp).is_err());
    }

    fn one_fact(v: &str) -> Vec<FactEntry> {
        vec![FactEntry {
            value_json: format!("\"{v}\""),
            source_json: r#""s""#.to_string(),
        }]
    }

    #[test]
    fn pinned_read_succeeds_and_wrong_digest_diverges() {
        let (_guard, addr) = spawn_acid();
        let client = AcidClient::connect(&addr).unwrap();
        client.write_facts("entity:a", &one_fact("1")).unwrap();
        client.write_facts("entity:b", &one_fact("2")).unwrap();
        client.write_facts("entity:c", &one_fact("3")).unwrap();

        let first = client.read_stream(None, 1).unwrap();
        let pin = LinePin {
            line: 0,
            sha256: line_digest(&first.lines[0]),
        };
        match client
            .read_stream_pinned(Some(first.cursor.clone()), 10, Some(pin))
            .unwrap()
        {
            PinnedRead::Chunk {
                lines,
                total_lines,
                epoch,
                ..
            } => {
                assert_eq!(lines.len(), 2);
                assert_eq!(total_lines, 3);
                assert!(!epoch.is_empty());
            }
            other => panic!("unexpected: {other:?}"),
        }

        let bad = LinePin {
            line: 0,
            sha256: line_digest("not the line"),
        };
        assert!(matches!(
            client
                .read_stream_pinned(Some(first.cursor), 10, Some(bad))
                .unwrap(),
            PinnedRead::Diverged { total_lines: 3, .. }
        ));
    }

    #[test]
    fn epoch_survives_restart_over_the_same_store() {
        let store = LogStore::temporary().unwrap();
        let epoch_of = |guard_addr: &str| {
            let client = AcidClient::connect(guard_addr).unwrap();
            client.write_facts("entity:x", &one_fact("1")).unwrap();
            let first = client.read_stream(None, 1).unwrap();
            let pin = LinePin {
                line: 0,
                sha256: line_digest(&first.lines[0]),
            };
            match client
                .read_stream_pinned(Some(first.cursor), 10, Some(pin))
                .unwrap()
            {
                PinnedRead::Chunk { epoch, .. } => epoch,
                other => panic!("unexpected: {other:?}"),
            }
        };
        let (h1, addr1) = spawn_acid_over(store.clone());
        let e1 = epoch_of(&addr1);
        drop(h1);
        let (_h2, addr2) = spawn_acid_over(store);
        let e2 = epoch_of(&addr2);
        assert_eq!(e1, e2);
    }

    // ---- named logs over the wire -------------------------------------------

    fn recordings() -> LogName {
        LogName::new("recordings").unwrap()
    }

    #[test]
    fn named_log_is_separate_from_the_owned_log_through_the_wire() {
        let store = LogStore::temporary().unwrap();
        store.create_log(&recordings()).unwrap();
        let (_handle, addr) = spawn_acid_over(store);
        let client = AcidClient::connect(&addr).unwrap();

        client.write_facts("owned:1", &one_fact("o")).unwrap();
        let rec = client.log(&recordings());
        rec.write_facts("recording:1", &one_fact("r")).unwrap();
        rec.write_facts("recording:2", &one_fact("r")).unwrap();

        let owned = client.read_stream(None, 100).unwrap();
        assert_eq!(owned.lines.len(), 1);
        assert!(owned.lines[0].contains("owned:1"));

        let recorded = rec.read_stream(None, 100).unwrap();
        assert_eq!(recorded.lines.len(), 2);
        assert!(recorded.lines.iter().all(|l| l.contains("recording:")));
        assert_ne!(owned.epoch, recorded.epoch);
        assert_eq!(owned.total_lines, Some(1));
        assert_eq!(recorded.total_lines, Some(2));
        assert!(client.read_entity("recording:1").unwrap().is_empty());
        assert_eq!(rec.read_entity("recording:1").unwrap().len(), 1);
    }

    #[test]
    fn a_log_without_a_directory_is_refused_by_name() {
        let (_guard, addr) = spawn_acid();
        let client = AcidClient::connect(&addr).unwrap();
        let rec = client.log(&recordings());

        assert!(matches!(
            rec.write_facts("recording:1", &one_fact("r")),
            Err(LogError::Missing { log, kind: Missing::Unknown }) if log == recordings()
        ));
        assert!(matches!(
            rec.retract_facts("recording:1", &one_fact("r")),
            Err(LogError::Missing {
                kind: Missing::Unknown,
                ..
            })
        ));
        assert!(matches!(
            rec.read_stream(None, 10),
            Err(LogError::Missing {
                kind: Missing::Absent,
                ..
            })
        ));
        assert!(matches!(
            rec.read_entity("recording:1"),
            Err(LogError::Missing {
                kind: Missing::Absent,
                ..
            })
        ));
        // Nothing leaked into the owned log.
        assert!(client.read_stream(None, 10).unwrap().lines.is_empty());
    }

    /// What an ACID or gateway that predates named logs answers to a read of
    /// recordings: the owned log's lines, with no `log`.
    fn old_style(json: &str) -> AcidResponse {
        serde_json::from_str(json).unwrap()
    }

    /// Hand a caller that asked for recordings the owned facts: must fail instead.
    #[test]
    fn an_old_style_stream_reply_is_refused_for_a_named_log() {
        let reply = old_style(
            r#"{"type":"StreamChunk","lines":["owned"],"cursor":"line:1","epoch":"e","total_lines":1}"#,
        );
        assert!(matches!(
            stream_chunk(reply, &recordings()),
            Err(LogError::WrongLog { requested, echoed })
                if requested == recordings() && echoed.is_library()
        ));
    }

    #[test]
    fn an_old_style_entity_reply_is_refused_for_a_named_log() {
        let reply = old_style(r#"{"type":"EntityFacts","lines":["owned"]}"#);
        assert!(matches!(
            entity_lines(reply, &recordings()),
            Err(LogError::WrongLog { .. })
        ));
    }

    /// An old reply is exactly what the owned log expects, so old nodes keep working.
    #[test]
    fn an_old_style_reply_is_accepted_for_the_owned_log() {
        let reply = old_style(r#"{"type":"EntityFacts","lines":["owned"]}"#);
        assert_eq!(
            entity_lines(reply, &LogName::library()).unwrap(),
            vec!["owned"]
        );
    }

    #[test]
    fn a_pinned_read_refuses_an_old_style_reply_for_a_named_log() {
        let reply = old_style(r#"{"type":"StreamDiverged","epoch":"e","total_lines":1}"#);
        assert!(matches!(
            acid_protocol::classify_read(reply, &recordings()),
            Err(ReadError::WrongLog { .. })
        ));
    }

    #[test]
    fn retract_facts_returns_count() {
        let (_handle, addr) = spawn_acid();
        let client = AcidClient::connect(&addr).unwrap();

        let facts = vec![FactEntry {
            value_json: r#"{"genre":"techno"}"#.to_string(),
            source_json: r#"{"source":"tagger"}"#.to_string(),
        }];

        let count = client.retract_facts("entity:retract-test", &facts).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn read_entity_returns_only_matching_entity() {
        let (_handle, addr) = spawn_acid();
        let client = AcidClient::connect(&addr).unwrap();

        let alpha_fact = vec![FactEntry {
            value_json: r#"{"key":"Am"}"#.to_string(),
            source_json: r#"{"source":"analyser"}"#.to_string(),
        }];
        let beta_fact = vec![FactEntry {
            value_json: r#"{"key":"Cm"}"#.to_string(),
            source_json: r#"{"source":"analyser"}"#.to_string(),
        }];

        client.write_facts("entity:alpha", &alpha_fact).unwrap();
        client.write_facts("entity:beta", &beta_fact).unwrap();

        let lines = client.read_entity("entity:alpha").unwrap();
        assert_eq!(lines.len(), 1, "expected only alpha's fact");
        assert!(
            lines[0].contains("entity:alpha"),
            "line should reference entity:alpha"
        );
    }

    #[test]
    fn retract_facts_appear_in_stream_with_retract_operation() {
        let (_handle, addr) = spawn_acid();
        let client = AcidClient::connect(&addr).unwrap();

        let facts = vec![FactEntry {
            value_json: r#""bad-tag""#.to_string(),
            source_json: r#"{"source":"test"}"#.to_string(),
        }];

        client
            .retract_facts("entity:retract-stream", &facts)
            .unwrap();

        let chunk = client.read_stream(None, 100).unwrap();
        assert_eq!(chunk.lines.len(), 1);
        assert!(
            chunk.lines[0].contains("Retract"),
            "stream line should contain Retract, got: {}",
            chunk.lines[0]
        );
    }

    /// A stand-in ACID that answers every request with `Pong` until closed.
    fn spawn_pong(addr: &str) -> (nng::Socket, std::thread::JoinHandle<()>) {
        let socket = nng::Socket::new(nng::Protocol::Rep0).expect("rep socket");
        socket.listen(addr).expect("rep listen");
        let served = socket.clone();
        let thread = std::thread::spawn(move || {
            let pong = serde_json::to_vec(&AcidResponse::Pong).unwrap();
            while served.recv().is_ok() {
                if served.send(pong.as_slice()).is_err() {
                    break;
                }
            }
        });
        (socket, thread)
    }

    #[test]
    fn the_client_starts_before_acid_and_finds_a_restarted_acid() {
        let addr = nng_transport::unique_inproc("restart");
        let client = AcidClient::connect(&addr).expect("connect needs no acid");

        let (first, first_thread) = spawn_pong(&addr);
        client.ping().expect("acid came up after the client");
        first.close();
        first_thread.join().unwrap();

        let (second, second_thread) = spawn_pong(&addr);
        client.ping().expect("the client finds the restarted acid");
        second.close();
        second_thread.join().unwrap();
    }

    #[test]
    fn the_worst_case_of_a_request_is_two_sends_and_a_reply() {
        assert_eq!(REQUEST_WORST_CASE, SEND_TIMEOUT * 2 + REPLY_TIMEOUT);
    }

    #[test]
    fn a_request_while_acid_is_down_is_unreachable() {
        let addr = nng_transport::unique_inproc("down");
        let client = AcidClient::connect(&addr).unwrap();
        let error = client.ping().expect_err("nobody listens");
        assert!(error.is_unreachable(), "{error}");
    }
}

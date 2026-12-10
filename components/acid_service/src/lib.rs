//! ACID service — append-only fact store backed by the `fact-store` interface.
//! The active implementation is selected via `[workspace.dependencies]`:
//! - Root workspace: `fact_store_memory` (dev/test default)
//! - Production builds: `fact_store_file` via `profiles/production.profile`
//!
//! One process serves every named log (ADR-038 §1). Each log has its own
//! storage, epoch, line count and cursor space, and (with the file backend) its
//! own writer lock, which is per file.
//!
//! Which logs exist, and the epoch of each, belong to `fact-store` (ADR-056 /
//! ADR-001 amendment): the owned log is `library`, any other log exists only when
//! the installer made it, and ACID never creates one. This crate does no file I/O.

use acid_protocol::{
    cursor_from_offset, line_digest, offset_from_cursor, AcidRequest, AcidResponse, EntityFacts,
    FactEntry, LinePin, LogName, StreamChunk,
};
use event_protocol::{acid_event_to_topic_message, AcidEvent};
use fact_store::{FactStorage, LogStore};
use nng::options::{Options, RecvTimeout, SendTimeout};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("NNG error: {0}")]
    Nng(#[from] nng::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("storage error: {0}")]
    Storage(#[from] fact_store::StorageError),
}

/// Handle returned by `start()`. The server thread runs until this is dropped.
pub struct ServerHandle {
    _shutdown: Arc<()>,
}

/// What an append does to the entity's facts.
#[derive(Clone, Copy)]
enum Op {
    Assert,
    Retract,
}

impl Op {
    fn reply(self, count: usize) -> AcidResponse {
        match self {
            Op::Assert => AcidResponse::WriteOk {
                facts_written: count,
            },
            Op::Retract => AcidResponse::RetractOk {
                facts_retracted: count,
            },
        }
    }

    fn event(self, log: &LogName, entity: &str, count: usize, cursor: String) -> AcidEvent {
        let (log, entity) = (log.clone(), entity.to_string());
        match self {
            Op::Assert => AcidEvent::FactsAsserted {
                log,
                entity,
                count,
                cursor,
            },
            Op::Retract => AcidEvent::FactsRetracted {
                log,
                entity,
                count,
                cursor,
            },
        }
    }
}

/// One fact log: its name, storage, identity and length.
struct Log {
    name: LogName,
    storage: FactStorage,
    /// Identity of the log (from the fact store). Stable across restarts, changes
    /// only if the log is replaced.
    epoch: String,
    /// Number of lines in the log.
    line_count: usize,
}

impl Log {
    /// Serve the log `name` held by `storage`.
    fn open(name: LogName, storage: FactStorage) -> Self {
        tracing::info!("ACID backend: {}", storage.backend_name());
        let epoch = storage.epoch().to_string();
        tracing::info!(log = %name, "ACID epoch: {epoch}");
        let line_count = storage.line_count();
        Self {
            name,
            storage,
            epoch,
            line_count,
        }
    }

    /// Append `facts` of `entity` to the log, as assertions or retractions.
    fn append(
        &mut self,
        op: Op,
        entity: &str,
        facts: &[FactEntry],
    ) -> Result<usize, fact_store::StorageError> {
        let count = match op {
            Op::Assert => self.storage.write_facts(entity, facts)?,
            Op::Retract => self.storage.retract_facts(entity, facts)?,
        };
        self.line_count += count;
        Ok(count)
    }

    fn with_identity(&self, mut chunk: StreamChunk) -> AcidResponse {
        chunk.log = self.name.clone();
        chunk.epoch = Some(self.epoch.clone());
        chunk.total_lines = Some(self.line_count);
        AcidResponse::StreamChunk(chunk)
    }

    fn read_stream(
        &self,
        cursor: Option<&str>,
        limit: usize,
        expect: Option<&LinePin>,
    ) -> AcidResponse {
        let after_line = cursor.and_then(offset_from_cursor).unwrap_or(0);
        let read_error = |e: fact_store::StorageError| {
            tracing::error!(error = %e, "Failed to read stream");
            AcidResponse::Error {
                message: e.to_string(),
            }
        };
        let Some(pin) = expect else {
            return match self.storage.read_stream(after_line, limit) {
                Ok(chunk) => self.with_identity(chunk),
                Err(e) => read_error(e),
            };
        };
        if after_line.checked_sub(1) != Some(pin.line) {
            return AcidResponse::Error {
                message: format!(
                    "expect.line {} does not match the line before cursor line:{after_line}",
                    pin.line
                ),
            };
        }
        let mut chunk = match self.storage.read_stream(pin.line, limit.saturating_add(1)) {
            Ok(chunk) => chunk,
            Err(e) => return read_error(e),
        };
        let pinned_line_matches = chunk
            .lines
            .first()
            .is_some_and(|l| line_digest(l) == pin.sha256);
        if !pinned_line_matches {
            return AcidResponse::StreamDiverged {
                log: self.name.clone(),
                epoch: self.epoch.clone(),
                total_lines: self.line_count,
            };
        }
        chunk.lines.remove(0);
        chunk.lines.truncate(limit);
        chunk.cursor = cursor_from_offset(after_line + chunk.lines.len());
        self.with_identity(chunk)
    }
}

/// Every log this process serves.
///
/// The fact store says which logs exist. The owned log is opened at start. Any
/// other log is opened on first use, and only when it already exists: ACID never
/// creates a log (that is the installer's job, ADR-038 §1.2).
struct Logs {
    store: LogStore,
    open: HashMap<LogName, Log>,
}

impl Logs {
    fn new(store: LogStore) -> Result<Self, ServiceError> {
        let owned = LogName::library();
        let storage = store.open_owned()?;
        let open = HashMap::from([(owned.clone(), Log::open(owned, storage))]);
        Ok(Self { store, open })
    }

    /// The log `name`, or `None` when it does not exist.
    fn get(&mut self, name: &LogName) -> Result<Option<&mut Log>, ServiceError> {
        if !self.open.contains_key(name) {
            let Some(storage) = self.store.open_log(name)? else {
                return Ok(None);
            };
            self.open
                .insert(name.clone(), Log::open(name.clone(), storage));
        }
        Ok(self.open.get_mut(name))
    }

    /// The log `name`, or the response to send when it cannot be had: `absent`
    /// says what a missing log is called for this kind of request.
    fn lookup(
        &mut self,
        name: &LogName,
        absent: fn(LogName) -> AcidResponse,
    ) -> Result<&mut Log, AcidResponse> {
        match self.get(name) {
            Ok(Some(log)) => Ok(log),
            Ok(None) => Err(absent(name.clone())),
            Err(e) => {
                tracing::error!(error = %e, log = %name, "Failed to open log");
                Err(AcidResponse::Error {
                    message: e.to_string(),
                })
            }
        }
    }
}

fn unknown_log(log: LogName) -> AcidResponse {
    AcidResponse::UnknownLog { log }
}

fn log_absent(log: LogName) -> AcidResponse {
    AcidResponse::LogAbsent { log }
}

/// Start the ACID NNG server in a background thread.
///
/// The caller is responsible for creating and binding the sockets before calling
/// this function. `acid_service` owns the socket timeout settings for correct
/// shutdown and flow control.
///
/// - `rep`: bound NNG Rep0 socket (e.g. listening on `"ipc:///run/mdma/acid.sock"`)
/// - `pub_sock`: bound NNG Pub0 socket (e.g. listening on `"ipc:///run/mdma/acid-events.sock"`)
/// - `metadata_dir`: where the fact store keeps its logs (the file store: the owned
///   log in it, others under `layers/`; the memory store ignores it)
pub fn start(
    rep: nng::Socket,
    pub_sock: nng::Socket,
    metadata_dir: &Path,
) -> Result<ServerHandle, ServiceError> {
    start_with_store(rep, pub_sock, LogStore::new(metadata_dir)?)
}

/// `start` over a fact store the caller built: a test makes the logs it needs
/// exist (`LogStore::create_log`) or seeds one (`LogStore::seed_log`) before
/// handing the store over.
pub fn start_with_store(
    rep: nng::Socket,
    pub_sock: nng::Socket,
    store: LogStore,
) -> Result<ServerHandle, ServiceError> {
    // acid_service owns these socket settings for correct shutdown and flow control
    rep.set_opt::<RecvTimeout>(Some(Duration::from_secs(1)))?;
    rep.set_opt::<SendTimeout>(Some(Duration::from_secs(5)))?;

    let mut logs = Logs::new(store)?;

    let shutdown = Arc::new(());
    let shutdown_clone = Arc::clone(&shutdown);

    thread::spawn(move || {
        let _shutdown_signal = shutdown_clone;
        loop {
            let msg = match rep.recv() {
                Ok(m) => m,
                Err(nng::Error::TimedOut) => {
                    if Arc::strong_count(&_shutdown_signal) == 1 {
                        break;
                    }
                    continue;
                }
                Err(_) => break,
            };
            let request: AcidRequest = match serde_json::from_slice(&msg) {
                Ok(r) => r,
                Err(e) => {
                    let response = AcidResponse::Error {
                        message: format!("deserialization error: {e}"),
                    };
                    if let Ok(data) = serde_json::to_vec(&response) {
                        let _ = rep.send(nng::Message::from(&data[..]));
                    }
                    continue;
                }
            };

            let (response, event) = handle_request(&request, &mut logs);
            if let Some(event) = event {
                publish_acid_event(&pub_sock, event);
            }

            if let Ok(data) = serde_json::to_vec(&response) {
                let _ = rep.send(nng::Message::from(&data[..]));
            }
        }
    });

    Ok(ServerHandle {
        _shutdown: shutdown,
    })
}

/// Append facts to `log` and answer with the count, and the event that calls for.
fn append(
    logs: &mut Logs,
    op: Op,
    log: &LogName,
    entity: &str,
    facts: &[FactEntry],
) -> (AcidResponse, Option<AcidEvent>) {
    let target = match logs.lookup(log, unknown_log) {
        Ok(target) => target,
        Err(response) => return (response, None),
    };
    match target.append(op, entity, facts) {
        Ok(count) => {
            let cursor = cursor_from_offset(target.line_count);
            (op.reply(count), Some(op.event(log, entity, count, cursor)))
        }
        Err(e) => {
            tracing::error!(error = %e, "Failed to append facts");
            (
                AcidResponse::Error {
                    message: e.to_string(),
                },
                None,
            )
        }
    }
}

/// Answer one request, and say which event (if any) the answer calls for.
fn handle_request(request: &AcidRequest, logs: &mut Logs) -> (AcidResponse, Option<AcidEvent>) {
    match request {
        AcidRequest::Ping => (AcidResponse::Pong, None),

        AcidRequest::WriteFacts { log, entity, facts } => {
            append(logs, Op::Assert, log, entity, facts)
        }

        AcidRequest::RetractFacts { log, entity, facts } => {
            append(logs, Op::Retract, log, entity, facts)
        }

        AcidRequest::ReadStream {
            log,
            cursor,
            limit,
            expect,
        } => match logs.lookup(log, log_absent) {
            Ok(source) => (
                source.read_stream(cursor.as_deref(), *limit, expect.as_ref()),
                None,
            ),
            Err(response) => (response, None),
        },

        AcidRequest::ReadEntity { log, entity } => {
            let response = match logs.lookup(log, log_absent) {
                Ok(source) => match source.storage.read_entity(entity) {
                    Ok(lines) => AcidResponse::EntityFacts(EntityFacts {
                        log: source.name.clone(),
                        lines,
                    }),
                    Err(e) => {
                        tracing::error!(error = %e, "Failed to read entity");
                        AcidResponse::Error {
                            message: e.to_string(),
                        }
                    }
                },
                Err(response) => response,
            };
            (response, None)
        }
    }
}

fn publish_acid_event(pub_sock: &nng::Socket, event: AcidEvent) {
    let bytes = acid_event_to_topic_message(&event);
    if let Err((_, e)) = pub_sock.send(nng::Message::from(&bytes[..])) {
        tracing::warn!(error = %e, "Failed to publish ACID event");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(v: &str) -> FactEntry {
        FactEntry {
            value_json: format!("\"{v}\""),
            source_json: r#""s""#.to_string(),
        }
    }

    fn write_n(log: &mut Log, n: usize) {
        for i in 0..n {
            log.append(
                Op::Assert,
                &format!("entity:{i}"),
                &[fact(&format!("v{i}"))],
            )
            .unwrap();
        }
    }

    /// The owned log, and the store that holds it (which must outlive the log: a
    /// temporary store owns its storage).
    fn open_log() -> (LogStore, Log) {
        let store = LogStore::temporary().unwrap();
        let storage = store.open_log(&LogName::library()).unwrap().unwrap();
        (store, Log::open(LogName::library(), storage))
    }

    fn read(
        log: &Log,
        cursor: Option<&str>,
        limit: usize,
        expect: Option<LinePin>,
    ) -> AcidResponse {
        log.read_stream(cursor, limit, expect.as_ref())
    }

    fn pin_of(log: &Log, line: usize) -> LinePin {
        let AcidResponse::StreamChunk(c) = read(log, None, 1000, None) else {
            panic!("expected chunk");
        };
        LinePin {
            line,
            sha256: line_digest(&c.lines[line]),
        }
    }

    // Epochs, and which logs exist, are the fact store's: its contract tests state them.

    // ---- pinned reads (one log) ----------------------------------------------

    #[test]
    fn unpinned_read_carries_epoch_and_total() {
        let (_store, mut log) = open_log();
        write_n(&mut log, 3);
        let AcidResponse::StreamChunk(c) = read(&log, None, 2, None) else {
            panic!("expected chunk");
        };
        assert_eq!(c.lines.len(), 2);
        assert_eq!(c.cursor, "line:2");
        assert_eq!(c.epoch.as_deref(), Some(log.epoch.as_str()));
        assert_eq!(c.total_lines, Some(3));
    }

    #[test]
    fn correct_pin_returns_following_lines() {
        let (_store, mut log) = open_log();
        write_n(&mut log, 5);
        let pin = pin_of(&log, 1);
        let AcidResponse::StreamChunk(c) = read(&log, Some("line:2"), 2, Some(pin)) else {
            panic!("expected chunk");
        };
        assert_eq!(c.lines.len(), 2);
        assert!(c.lines[0].contains("entity:2"));
        assert!(c.lines[1].contains("entity:3"));
        assert_eq!(c.cursor, "line:4");
        assert_eq!(c.total_lines, Some(5));
    }

    #[test]
    fn correct_pin_at_end_returns_empty_chunk() {
        let (_store, mut log) = open_log();
        write_n(&mut log, 2);
        let pin = pin_of(&log, 1);
        let AcidResponse::StreamChunk(c) = read(&log, Some("line:2"), 10, Some(pin)) else {
            panic!("expected chunk");
        };
        assert!(c.lines.is_empty());
        assert_eq!(c.cursor, "line:2");
    }

    #[test]
    fn wrong_digest_is_diverged() {
        let (_store, mut log) = open_log();
        write_n(&mut log, 3);
        let pin = LinePin {
            line: 1,
            sha256: line_digest("something else"),
        };
        match read(&log, Some("line:2"), 10, Some(pin)) {
            AcidResponse::StreamDiverged {
                epoch, total_lines, ..
            } => {
                assert_eq!(epoch, log.epoch);
                assert_eq!(total_lines, 3);
            }
            other => panic!("expected StreamDiverged, got {other:?}"),
        }
    }

    #[test]
    fn pin_past_end_is_diverged() {
        let (_store, mut log) = open_log();
        write_n(&mut log, 2);
        let pin = LinePin {
            line: 5,
            sha256: line_digest("gone"),
        };
        assert!(matches!(
            read(&log, Some("line:6"), 10, Some(pin)),
            AcidResponse::StreamDiverged { total_lines: 2, .. }
        ));
    }

    #[test]
    fn pin_not_matching_cursor_is_error() {
        let (_store, mut log) = open_log();
        write_n(&mut log, 3);
        let pin = pin_of(&log, 0);
        assert!(matches!(
            read(&log, Some("line:2"), 10, Some(pin)),
            AcidResponse::Error { .. }
        ));
    }

    // ---- named logs (ADR-038 §1) ---------------------------------------------

    fn recordings() -> LogName {
        LogName::new("recordings").unwrap()
    }

    /// A store whose `recordings` log exists, as the mdma-usb INSTALL leaves it.
    fn store_with_recordings() -> LogStore {
        let store = LogStore::temporary().unwrap();
        store.create_log(&recordings()).unwrap();
        store
    }

    fn write_to(logs: &mut Logs, log: &LogName, entity: &str, v: &str) -> AcidResponse {
        handle_request(
            &AcidRequest::WriteFacts {
                log: log.clone(),
                entity: entity.to_string(),
                facts: vec![fact(v)],
            },
            logs,
        )
        .0
    }

    fn stream_of(logs: &mut Logs, log: &LogName) -> AcidResponse {
        handle_request(
            &AcidRequest::ReadStream {
                log: log.clone(),
                cursor: None,
                limit: 1000,
                expect: None,
            },
            logs,
        )
        .0
    }

    fn chunk_of(response: AcidResponse) -> StreamChunk {
        match response {
            AcidResponse::StreamChunk(c) => c,
            other => panic!("expected a chunk, got {other:?}"),
        }
    }

    #[test]
    fn writing_to_recordings_leaves_the_owned_log_untouched() {
        let mut logs = Logs::new(store_with_recordings()).unwrap();
        let library = LogName::library();
        for i in 0..3 {
            let reply = write_to(&mut logs, &library, &format!("owned:{i}"), "o");
            assert!(matches!(reply, AcidResponse::WriteOk { .. }));
        }
        let stream_before = chunk_of(stream_of(&mut logs, &library));

        for i in 0..4 {
            let reply = write_to(&mut logs, &recordings(), &format!("recording:{i}"), "r");
            assert!(matches!(reply, AcidResponse::WriteOk { facts_written: 1 }));
        }
        let retract = handle_request(
            &AcidRequest::RetractFacts {
                log: recordings(),
                entity: "recording:0".to_string(),
                facts: vec![fact("r")],
            },
            &mut logs,
        )
        .0;
        assert!(matches!(retract, AcidResponse::RetractOk { .. }));

        // Its stream, epoch and length are unchanged. (That the files of the file
        // store are separate and byte-identical is `fact_store_file`'s test.)
        let stream_after = chunk_of(stream_of(&mut logs, &library));
        assert_eq!(stream_after.lines, stream_before.lines);
        assert_eq!(stream_after.cursor, stream_before.cursor);
        assert_eq!(stream_after.epoch, stream_before.epoch);
        assert_eq!(stream_after.total_lines, Some(3));
        assert!(stream_after.lines.iter().all(|l| l.contains("owned:")));
    }

    #[test]
    fn each_log_returns_only_its_own_facts() {
        let mut logs = Logs::new(store_with_recordings()).unwrap();
        write_to(&mut logs, &LogName::library(), "owned:1", "o");
        write_to(&mut logs, &recordings(), "recording:1", "r");

        let owned = chunk_of(stream_of(&mut logs, &LogName::library()));
        assert_eq!(owned.lines.len(), 1);
        assert!(owned.lines[0].contains("owned:1"));

        let rec = chunk_of(stream_of(&mut logs, &recordings()));
        assert_eq!(rec.log, recordings(), "the reply names its log");
        assert_eq!(owned.log, LogName::library());
        assert_eq!(rec.lines.len(), 1);
        assert!(rec.lines[0].contains("recording:1"));

        // The same entity read through ReadEntity stays in its log.
        let read_entity = |logs: &mut Logs, log: &LogName, entity: &str| match handle_request(
            &AcidRequest::ReadEntity {
                log: log.clone(),
                entity: entity.to_string(),
            },
            logs,
        )
        .0
        {
            AcidResponse::EntityFacts(ef) => ef.lines,
            other => panic!("expected entity facts, got {other:?}"),
        };
        assert!(read_entity(&mut logs, &LogName::library(), "recording:1").is_empty());
        assert_eq!(
            read_entity(&mut logs, &recordings(), "recording:1").len(),
            1
        );
        assert!(read_entity(&mut logs, &recordings(), "owned:1").is_empty());
    }

    #[test]
    fn epochs_are_independent_and_stable_per_log() {
        let store = store_with_recordings();
        let mut logs = Logs::new(store.clone()).unwrap();
        let owned_epoch = chunk_of(stream_of(&mut logs, &LogName::library()))
            .epoch
            .unwrap();
        let rec_epoch = chunk_of(stream_of(&mut logs, &recordings())).epoch.unwrap();
        assert_ne!(owned_epoch, rec_epoch);

        // Writing to one log changes neither epoch.
        write_to(&mut logs, &recordings(), "recording:1", "r");
        write_to(&mut logs, &LogName::library(), "owned:1", "o");
        assert_eq!(
            chunk_of(stream_of(&mut logs, &LogName::library())).epoch,
            Some(owned_epoch.clone())
        );
        assert_eq!(
            chunk_of(stream_of(&mut logs, &recordings())).epoch,
            Some(rec_epoch.clone())
        );

        // A restart over the same store keeps both.
        drop(logs);
        let mut logs = Logs::new(store).unwrap();
        assert_eq!(
            chunk_of(stream_of(&mut logs, &LogName::library())).epoch,
            Some(owned_epoch)
        );
        assert_eq!(
            chunk_of(stream_of(&mut logs, &recordings())).epoch,
            Some(rec_epoch)
        );
    }

    #[test]
    fn cursors_and_totals_belong_to_one_log() {
        let mut logs = Logs::new(store_with_recordings()).unwrap();
        for i in 0..5 {
            write_to(&mut logs, &recordings(), &format!("recording:{i}"), "r");
        }
        write_to(&mut logs, &LogName::library(), "owned:0", "o");
        assert_eq!(
            chunk_of(stream_of(&mut logs, &LogName::library())).total_lines,
            Some(1)
        );
        assert_eq!(
            chunk_of(stream_of(&mut logs, &recordings())).total_lines,
            Some(5)
        );
    }

    #[test]
    fn a_write_event_names_its_log_and_cursor() {
        let mut logs = Logs::new(store_with_recordings()).unwrap();
        write_to(&mut logs, &LogName::library(), "owned:0", "o");
        let (_, event) = handle_request(
            &AcidRequest::WriteFacts {
                log: recordings(),
                entity: "recording:0".to_string(),
                facts: vec![fact("r")],
            },
            &mut logs,
        );
        assert_eq!(
            event,
            Some(AcidEvent::FactsAsserted {
                log: recordings(),
                entity: "recording:0".to_string(),
                count: 1,
                cursor: "line:1".to_string(),
            })
        );
    }

    #[test]
    fn a_log_without_a_directory_is_unknown_to_writes_and_absent_to_reads() {
        let store = LogStore::temporary().unwrap();
        let mut logs = Logs::new(store.clone()).unwrap();
        assert!(matches!(
            write_to(&mut logs, &recordings(), "recording:0", "r"),
            AcidResponse::UnknownLog { log } if log == recordings()
        ));
        assert!(matches!(
            stream_of(&mut logs, &recordings()),
            AcidResponse::LogAbsent { log } if log == recordings()
        ));
        // Naming a log creates nothing.
        assert!(!store.log_exists(&recordings()));
    }

    /// An existing log is an empty log, not an absent one.
    #[test]
    fn an_existing_log_is_an_empty_log() {
        let mut logs = Logs::new(store_with_recordings()).unwrap();
        let chunk = chunk_of(stream_of(&mut logs, &recordings()));
        assert!(chunk.lines.is_empty());
        assert_eq!(chunk.total_lines, Some(0));
    }

    /// The service started over a store serves the owned log it holds, with that
    /// log's epoch (`start_with_store`; `start` is the same over `LogStore::new`).
    #[test]
    fn a_service_started_over_a_store_serves_the_epoch_of_the_store() {
        let store = LogStore::temporary().unwrap();
        let epoch = store
            .open_log(&LogName::library())
            .unwrap()
            .unwrap()
            .epoch()
            .to_string();
        let addr = nng_transport::unique_inproc("acid-service-test");
        let rep = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        rep.listen(&addr).unwrap();
        let pub_sock = nng::Socket::new(nng::Protocol::Pub0).unwrap();
        pub_sock
            .listen(&nng_transport::unique_inproc("acid-service-test-events"))
            .unwrap();
        let _handle = start_with_store(rep, pub_sock, store).unwrap();

        let req = nng::Socket::new(nng::Protocol::Req0).unwrap();
        req.dial(&addr).unwrap();
        let request = AcidRequest::ReadStream {
            log: LogName::library(),
            cursor: None,
            limit: 10,
            expect: None,
        };
        let bytes = serde_json::to_vec(&request).unwrap();
        req.send(nng::Message::from(&bytes[..])).unwrap();
        let reply: AcidResponse = serde_json::from_slice(&req.recv().unwrap()).unwrap();
        assert_eq!(chunk_of(reply).epoch, Some(epoch));
    }
}

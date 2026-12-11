//! In-memory FactStorage for ACID server.
use acid_protocol::{
    cursor_from_offset, is_entity_match, line_stamp, next_stamp, system_clock, Clock, FactEntry,
    LogName, StreamChunk,
};
use stainless_facts::{Fact, Operation};
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
#[cfg(any(test, feature = "test-support"))]
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// The logs of one ACID process, in memory: which exist, and each one's facts
/// and epoch. Nothing is read from or written to disk.
///
/// A store is cheap to clone; clones are the same store (they share the logs), so
/// "restarting" a service over a clone sees the same epochs and facts, as a restart
/// over the same directory does for the file implementation.
///
/// The epochs of this store are not for production identity: they live only as long
/// as the process (a restart gets new ones), so a node must run the file store.
#[derive(Clone)]
pub struct LogStore {
    owned: Arc<Inner>,
    named: Arc<Mutex<HashMap<LogName, Arc<Inner>>>>,
    /// The fact clock of every log of the store.
    clock: Clock,
}

impl LogStore {
    /// A store holding the owned log (`library`), empty. `root` is accepted for API
    /// compatibility with the file-backed implementation and is ignored.
    pub fn new(_root: &Path) -> Result<Self, StorageError> {
        Ok(Self {
            owned: Inner::empty(),
            named: Arc::new(Mutex::new(HashMap::new())),
            clock: system_clock(),
        })
    }

    /// A store for tests (`test-support`): the same as `new`, with nothing to clean up.
    #[cfg(any(test, feature = "test-support"))]
    pub fn temporary() -> Result<Self, StorageError> {
        Self::new(Path::new(""))
    }

    /// `temporary`, with the fact clock of its logs injected, so a test decides
    /// what time it is. A batch reads the clock once.
    #[cfg(any(test, feature = "test-support"))]
    pub fn temporary_with_clock(clock: Clock) -> Result<Self, StorageError> {
        let mut store = Self::new(Path::new(""))?;
        store.clock = clock;
        Ok(store)
    }

    /// Make the log `name` exist. Only a test (`test-support`) or the installer
    /// makes a log; production code cannot, so ACID never creates one (ADR-038
    /// §1.2). Creating a log that exists changes nothing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_log(&self, name: &LogName) -> Result<(), StorageError> {
        if !name.is_library() {
            self.named
                .lock()
                .unwrap()
                .entry(name.clone())
                .or_insert_with(Inner::empty);
        }
        Ok(())
    }

    /// Put the lines of the file `path` (a `facts.jsonl`) at the end of the existing
    /// log `name`; returns how many. A test seeds a log from a fixture this way,
    /// before handing the store to a service.
    ///
    /// The lines are pushed as they are, so the file must have the format
    /// `write_facts` produces. A log that does not exist, or a file that is not
    /// there, is an error.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_log(&self, name: &LogName, path: &Path) -> Result<usize, StorageError> {
        let log = self.find(name).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, format!("no such log: {name}"))
        })?;
        let reader = BufReader::new(std::fs::File::open(path)?);
        let seeded = reader.lines().collect::<Result<Vec<String>, _>>()?;
        let count = seeded.len();
        log.lines.lock().unwrap().extend(seeded);
        Ok(count)
    }

    /// The log `name` if it exists.
    fn find(&self, name: &LogName) -> Option<Arc<Inner>> {
        if name.is_library() {
            Some(Arc::clone(&self.owned))
        } else {
            self.named.lock().unwrap().get(name).cloned()
        }
    }

    fn storage(&self, inner: Arc<Inner>) -> FactStorage {
        FactStorage {
            inner,
            clock: Arc::clone(&self.clock),
        }
    }

    /// Whether the log `name` exists. The owned log always does.
    pub fn log_exists(&self, name: &LogName) -> bool {
        self.find(name).is_some()
    }

    /// The owned log (`library`), which every store has.
    pub fn open_owned(&self) -> Result<FactStorage, StorageError> {
        Ok(self.storage(Arc::clone(&self.owned)))
    }

    /// The log `name`, or `None` when it does not exist. Every open of a log is the
    /// same log: the same facts and the same epoch.
    pub fn open_log(&self, name: &LogName) -> Result<Option<FactStorage>, StorageError> {
        Ok(self.find(name).map(|inner| self.storage(inner)))
    }
}

/// A random 128-bit id as 32 hex digits, from the standard library's per-instance
/// random hasher keys (no disk, no `/dev/urandom`).
fn new_epoch() -> String {
    let half = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", half(), half())
}

struct Inner {
    lines: Mutex<Vec<String>>,
    /// Identity of the log: created with it, never changes.
    epoch: String,
}

impl Inner {
    fn empty() -> Arc<Self> {
        Arc::new(Self {
            lines: Mutex::new(Vec::new()),
            epoch: new_epoch(),
        })
    }
}

/// In-memory storage of one log for the ACID service. Thread-safe; every open of
/// a log is the same log.
pub struct FactStorage {
    inner: Arc<Inner>,
    /// Where "now" comes from (ADR-001 amendment 2026-12-11 (b)).
    clock: Clock,
}

impl FactStorage {
    /// Identity of the log: 32 hex digits, created once with the log. In memory it
    /// lasts only as long as the process, so it is not for production identity.
    pub fn epoch(&self) -> &str {
        &self.inner.epoch
    }

    /// Append facts for `entity`. Returns the count of facts written. The whole
    /// batch is checked before any of it is stored.
    pub fn write_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, StorageError> {
        self.append(entity, facts, Operation::Assert)
    }

    /// Append retraction facts for `entity`. Returns the count of retractions
    /// written. The whole batch is checked before any of it is stored.
    pub fn retract_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, StorageError> {
        self.append(entity, facts, Operation::Retract)
    }

    fn append(
        &self,
        entity: &str,
        facts: &[FactEntry],
        operation: Operation,
    ) -> Result<usize, StorageError> {
        // The whole batch is checked before the clock is read or anything stored.
        let parsed: Vec<(serde_json::Value, serde_json::Value)> = facts
            .iter()
            .map(|fact| {
                Ok((
                    serde_json::from_str(&fact.value_json)?,
                    serde_json::from_str(&fact.source_json)?,
                ))
            })
            .collect::<Result<_, serde_json::Error>>()?;
        // The lines stay locked while the batch is stamped and stored (the same
        // rule as the file store: ADR-001 amendment 2026-12-11 (b)): a batch is
        // stamped after the log's last (non-blank) line.
        let mut lines = self.inner.lines.lock().unwrap();
        let last = lines
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty())
            .and_then(|line| line_stamp(line));
        let stamped = next_stamp(last, (self.clock)());
        if let Some(behind) = stamped.behind {
            tracing::warn!(
                behind_seconds = behind.num_seconds(),
                "the clock is behind the log, stamping after the log's newest fact"
            );
        }
        let new_lines = parsed
            .into_iter()
            .map(|(value, source)| {
                let fact_struct: Fact<String, serde_json::Value, serde_json::Value> =
                    Fact::new(entity.to_string(), value, stamped.at, source, operation);
                serde_json::to_string(&fact_struct)
            })
            .collect::<Result<Vec<String>, serde_json::Error>>()?;
        let count = new_lines.len();
        lines.extend(new_lines);
        Ok(count)
    }

    /// Read all stored facts for a single entity. Returns matching JSONL lines.
    pub fn read_entity(&self, entity: &str) -> Result<Vec<String>, StorageError> {
        let lines = self.inner.lines.lock().unwrap();
        let matches = lines
            .iter()
            .filter(|line| is_entity_match(line, entity))
            .cloned()
            .collect();
        Ok(matches)
    }

    /// Read a paginated chunk. `after_line` is a 0-based offset; `limit` is max lines.
    pub fn read_stream(
        &self,
        after_line: usize,
        limit: usize,
    ) -> Result<StreamChunk, StorageError> {
        let lines = self.inner.lines.lock().unwrap();
        let chunk_lines: Vec<String> = lines.iter().skip(after_line).take(limit).cloned().collect();
        let new_offset = after_line + chunk_lines.len();
        Ok(StreamChunk {
            // The store does not know its name; the service stamps the reply.
            log: LogName::library(),
            lines: chunk_lines,
            cursor: cursor_from_offset(new_offset),
            epoch: None,
            total_lines: None,
        })
    }

    /// Return the total number of stored lines (for cursor initialisation).
    pub fn line_count(&self) -> usize {
        self.inner.lines.lock().unwrap().len()
    }

    /// Returns the name of this storage backend for logging purposes.
    pub fn backend_name(&self) -> &'static str {
        "memory"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acid_protocol::offset_from_cursor;

    fact_store_contract::fact_store_contract_tests!();

    fn storage() -> FactStorage {
        let store = LogStore::temporary().unwrap();
        store.open_log(&LogName::library()).unwrap().unwrap()
    }

    #[test]
    fn a_clone_of_a_store_is_the_same_store() {
        let store = LogStore::temporary().unwrap();
        let clone = store.clone();
        clone
            .create_log(&LogName::new("recordings").unwrap())
            .unwrap();
        assert!(store.log_exists(&LogName::new("recordings").unwrap()));
        let owned = LogName::library();
        let epoch = store.open_log(&owned).unwrap().unwrap().epoch().to_string();
        assert_eq!(clone.open_log(&owned).unwrap().unwrap().epoch(), epoch);
    }

    #[test]
    fn backend_name_returns_memory() {
        let storage = storage();
        assert_eq!(storage.backend_name(), "memory");
    }

    #[test]
    fn new_creates_empty_storage() {
        let storage = storage();
        assert_eq!(storage.line_count(), 0);
    }

    #[test]
    fn write_and_read_roundtrip() {
        let storage = storage();

        let facts = vec![FactEntry {
            value_json: r#"{"Title":"Test"}"#.to_string(),
            source_json: r#"{"name":"test"}"#.to_string(),
        }];

        let written = storage.write_facts("entity:1", &facts).unwrap();
        assert_eq!(written, 1);

        let chunk = storage.read_stream(0, 100).unwrap();
        assert_eq!(chunk.lines.len(), 1);
        assert!(chunk.lines[0].contains("entity:1"));
    }

    #[test]
    fn read_stream_pagination() {
        let storage = storage();

        for i in 0..5 {
            let facts = vec![FactEntry {
                value_json: format!("\"fact_{}\"", i),
                source_json: r#""test""#.to_string(),
            }];
            storage
                .write_facts(&format!("entity:{}", i), &facts)
                .unwrap();
        }

        let chunk1 = storage.read_stream(0, 2).unwrap();
        assert_eq!(chunk1.lines.len(), 2);

        let offset1 = offset_from_cursor(&chunk1.cursor).unwrap();
        let chunk2 = storage.read_stream(offset1, 2).unwrap();
        assert_eq!(chunk2.lines.len(), 2);

        let offset2 = offset_from_cursor(&chunk2.cursor).unwrap();
        let chunk3 = storage.read_stream(offset2, 2).unwrap();
        assert_eq!(chunk3.lines.len(), 1);

        let offset3 = offset_from_cursor(&chunk3.cursor).unwrap();
        let chunk4 = storage.read_stream(offset3, 2).unwrap();
        assert_eq!(chunk4.lines.len(), 0);
    }

    #[test]
    fn line_count_reflects_writes() {
        let storage = storage();

        let facts = vec![
            FactEntry {
                value_json: r#""fact1""#.to_string(),
                source_json: r#""src""#.to_string(),
            },
            FactEntry {
                value_json: r#""fact2""#.to_string(),
                source_json: r#""src""#.to_string(),
            },
        ];

        storage.write_facts("entity:1", &facts).unwrap();
        assert_eq!(storage.line_count(), 2);
    }

    #[test]
    fn write_facts_returns_error_on_bad_value_json() {
        let storage = storage();
        let facts = vec![FactEntry {
            value_json: "not valid json{{".to_string(),
            source_json: r#""src""#.to_string(),
        }];
        let result = storage.write_facts("entity:1", &facts);
        assert!(result.is_err(), "expected error on bad value_json, got Ok");
    }

    #[test]
    fn write_facts_returns_error_on_bad_source_json() {
        let storage = storage();
        let facts = vec![FactEntry {
            value_json: r#""val""#.to_string(),
            source_json: "not valid json{{".to_string(),
        }];
        let result = storage.write_facts("entity:1", &facts);
        assert!(result.is_err(), "expected error on bad source_json, got Ok");
    }

    #[test]
    fn seed_log_loads_lines_into_the_log() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("facts.jsonl");
        let mut f = std::fs::File::create(&path).unwrap();
        for i in 0..100 {
            writeln!(
                f,
                r#"["entity:{}","val","2024-01-01T00:00:00Z","src","Assert"]"#,
                i
            )
            .unwrap();
        }
        drop(f);

        let store = LogStore::temporary().unwrap();
        let seeded = store.seed_log(&LogName::library(), &path).unwrap();
        assert_eq!(seeded, 100);
        let storage = store.open_owned().unwrap();
        assert_eq!(storage.line_count(), 100);
        // Seeding appends: a second seed puts the lines after the first.
        store.seed_log(&LogName::library(), &path).unwrap();
        assert_eq!(storage.line_count(), 200);
    }

    #[test]
    fn seed_log_refuses_a_missing_file_and_a_missing_log() {
        let store = LogStore::temporary().unwrap();
        let missing = Path::new("/nonexistent/facts_xyz.jsonl");
        assert!(store.seed_log(&LogName::library(), missing).is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("facts.jsonl");
        std::fs::write(&path, "[\"e\"]\n").unwrap();
        let recordings = LogName::new("recordings").unwrap();
        assert!(store.seed_log(&recordings, &path).is_err());
        assert!(!store.log_exists(&recordings));
    }

    #[test]
    fn the_owned_log_opens_without_an_option() {
        let store = LogStore::temporary().unwrap();
        let owned = store.open_owned().unwrap();
        let opened = store.open_log(&LogName::library()).unwrap().unwrap();
        assert_eq!(owned.epoch(), opened.epoch());
    }

    #[test]
    fn retract_facts_appends_retract_operation() {
        let storage = storage();

        let facts = vec![FactEntry {
            value_json: r#"{"bpm": 128}"#.to_string(),
            source_json: r#"{"source": "test"}"#.to_string(),
        }];

        let count = storage.retract_facts("entity:alpha", &facts).unwrap();
        assert_eq!(count, 1);
        assert_eq!(storage.line_count(), 1);

        let chunk = storage.read_stream(0, 100).unwrap();
        assert_eq!(chunk.lines.len(), 1);
        assert!(
            chunk.lines[0].contains("Retract"),
            "expected Retract in line, got: {}",
            chunk.lines[0]
        );
    }

    #[test]
    fn read_entity_returns_matching_lines() {
        let storage = storage();

        storage
            .write_facts(
                "entity:alpha",
                &[FactEntry {
                    value_json: r#""v1""#.to_string(),
                    source_json: r#""s""#.to_string(),
                }],
            )
            .unwrap();
        storage
            .write_facts(
                "entity:beta",
                &[FactEntry {
                    value_json: r#""v2""#.to_string(),
                    source_json: r#""s""#.to_string(),
                }],
            )
            .unwrap();
        storage
            .write_facts(
                "entity:alpha",
                &[FactEntry {
                    value_json: r#""v3""#.to_string(),
                    source_json: r#""s""#.to_string(),
                }],
            )
            .unwrap();

        let lines = storage.read_entity("entity:alpha").unwrap();
        assert_eq!(lines.len(), 2, "expected 2 lines for entity:alpha");
        for line in &lines {
            assert!(
                line.contains("entity:alpha"),
                "line should contain entity:alpha, got: {line}"
            );
        }
    }

    #[test]
    fn read_entity_mixed_entities_filtered_correctly() {
        let storage = storage();

        for i in 0..5 {
            storage
                .write_facts(
                    &format!("entity:{i}"),
                    &[FactEntry {
                        value_json: format!("\"fact_{i}\""),
                        source_json: r#""src""#.to_string(),
                    }],
                )
                .unwrap();
        }

        let lines = storage.read_entity("entity:3").unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("entity:3"));
    }

    #[test]
    fn read_entity_empty_storage_returns_empty() {
        let storage = storage();
        let lines = storage.read_entity("entity:none").unwrap();
        assert!(lines.is_empty());
    }

    /// Verify that the memory backend serializes facts in array (tuple) format,
    /// matching the output of `fact_store_file` via `FactStreamWriter`.
    ///
    /// Expected format: `["entity","<timestamp>",<value_obj>,<source_obj>,"Assert"]`
    /// Wrong format (old):
    ///   `{"entity":"...","value":{...},"timestamp":"...","source":{...},"operation":"Assert"}`
    #[test]
    fn write_facts_produces_array_format() {
        let storage = storage();
        let facts = vec![FactEntry {
            value_json: r#"{"t":"Test Track"}"#.to_string(),
            source_json: r#"{"name":"analyser"}"#.to_string(),
        }];

        storage.write_facts("sha256:deadbeef", &facts).unwrap();

        let chunk = storage.read_stream(0, 10).unwrap();
        assert_eq!(chunk.lines.len(), 1);

        let line = &chunk.lines[0];

        // The line must be a JSON array — if it is an object this is the old broken format
        let first_char = line.trim_start().chars().next().unwrap_or(' ');
        assert_eq!(
            first_char, '[',
            "memory backend must produce array-format fact lines (matching fact_store_file), \
             but got: {line}"
        );

        // It must contain the entity string
        assert!(
            line.contains("sha256:deadbeef"),
            "serialized line must contain the entity, got: {line}"
        );
    }
}

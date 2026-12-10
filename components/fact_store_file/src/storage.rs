//! File-backed FactStorage for the ACID service (production).
use acid_protocol::{cursor_from_offset, is_entity_match, FactEntry, LogName, StreamChunk};
use chrono::Utc;
use stainless_facts::{Fact, FactStreamWriter, Operation};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;
use thiserror::Error;

/// Directory under the root that holds the non-owned logs.
const LAYERS_DIR: &str = "layers";

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("fact write error: {0}")]
    FactWrite(#[from] stainless_facts::WriteError),
}

/// The logs of one ACID process, on disk (identical files and layout to what ACID
/// itself wrote before log identity moved here: no migration). The owned log (`library`) lives in the
/// root itself; any other log lives in `root/layers/<name>/`. Each log is a
/// `facts.jsonl` and a `facts.epoch` in its directory.
#[derive(Clone)]
pub struct LogStore {
    root: PathBuf,
    /// Keeps the directory of a `temporary` store alive, and removes it with the
    /// last clone.
    #[cfg(any(test, feature = "test-support"))]
    _temporary: Option<Arc<tempfile::TempDir>>,
}

impl LogStore {
    /// A store over `root`, which is created if it is not there.
    pub fn new(root: &Path) -> Result<Self, StorageError> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_path_buf(),
            #[cfg(any(test, feature = "test-support"))]
            _temporary: None,
        })
    }

    /// A store for tests (`test-support`): in a fresh directory that is removed
    /// when the last clone of the store is dropped.
    #[cfg(any(test, feature = "test-support"))]
    pub fn temporary() -> Result<Self, StorageError> {
        let dir = Arc::new(tempfile::tempdir()?);
        Ok(Self {
            root: dir.path().to_path_buf(),
            _temporary: Some(dir),
        })
    }

    /// The directory a log's files live in: the root for the owned log,
    /// `layers/<name>/` under it for any other.
    fn log_dir(&self, name: &LogName) -> PathBuf {
        if name.is_library() {
            self.root.clone()
        } else {
            self.root.join(LAYERS_DIR).join(name.as_str())
        }
    }

    /// Make the log `name` exist. Only a test (`test-support`) or the installer
    /// makes a log (it makes the directory); production code cannot, so ACID never
    /// creates one (ADR-038 §1.2). Creating a log that exists changes nothing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_log(&self, name: &LogName) -> Result<(), StorageError> {
        Ok(std::fs::create_dir_all(self.log_dir(name))?)
    }

    /// Append the lines of the file `path` (a `facts.jsonl`) to the end of the
    /// existing log `name`'s `facts.jsonl`; returns how many lines. A test seeds a
    /// log from a fixture this way, before handing the store to a service.
    ///
    /// The bytes are appended as they are, so the file must have the format
    /// `write_facts` produces. A log that does not exist, or a file that is not
    /// there, is an error.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_log(&self, name: &LogName, path: &Path) -> Result<usize, StorageError> {
        use std::io::Write;
        let dir = self.log_dir(name);
        if !dir.is_dir() {
            return Err(
                io::Error::new(io::ErrorKind::NotFound, format!("no such log: {name}")).into(),
            );
        }
        let mut bytes = std::fs::read(path)?;
        if bytes.last().is_some_and(|b| *b != b'\n') {
            bytes.push(b'\n');
        }
        let count = bytes.iter().filter(|b| **b == b'\n').count();
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("facts.jsonl"))?
            .write_all(&bytes)?;
        Ok(count)
    }

    /// The owned log (`library`): the root itself, which every store has.
    pub fn open_owned(&self) -> Result<FactStorage, StorageError> {
        let epoch = load_or_create_epoch(&self.root)?;
        Ok(FactStorage {
            metadata_dir: self.root.clone(),
            epoch,
        })
    }

    /// Whether the log `name` exists: its directory does. The owned log always does.
    pub fn log_exists(&self, name: &LogName) -> bool {
        self.log_dir(name).is_dir()
    }

    /// The log `name`, or `None` when it does not exist. Reads the log's epoch, or
    /// creates it the first time the log is opened.
    pub fn open_log(&self, name: &LogName) -> Result<Option<FactStorage>, StorageError> {
        let dir = self.log_dir(name);
        if !dir.is_dir() {
            return Ok(None);
        }
        let epoch = load_or_create_epoch(&dir)?;
        Ok(Some(FactStorage {
            metadata_dir: dir,
            epoch,
        }))
    }
}

/// Read `dir/facts.epoch`, or create it with a random 128-bit hex id.
///
/// The epoch identifies the fact log: it is stable across restarts and changes
/// only if the file is removed (the log was replaced).
fn load_or_create_epoch(dir: &Path) -> io::Result<String> {
    let path = dir.join("facts.epoch");
    match std::fs::read_to_string(&path) {
        Ok(s) if !s.trim().is_empty() => return Ok(s.trim().to_string()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let epoch: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join("facts.epoch.tmp");
    std::fs::write(&tmp, &epoch)?;
    std::fs::rename(&tmp, &path)?;
    Ok(epoch)
}

/// File-backed storage of one log for the ACID service. Writes JSONL to
/// `<log dir>/facts.jsonl`.
pub struct FactStorage {
    metadata_dir: PathBuf,
    epoch: String,
}

impl FactStorage {
    /// Identity of the log: read from its epoch file, created with it.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn write_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, StorageError> {
        let facts_path = self.metadata_dir.join("facts.jsonl");
        let now = Utc::now();
        let fact_structs: Vec<Fact<String, serde_json::Value, serde_json::Value>> = facts
            .iter()
            .map(|entry| {
                let value: serde_json::Value = serde_json::from_str(&entry.value_json)?;
                let source: serde_json::Value = serde_json::from_str(&entry.source_json)?;
                Ok(Fact::new(
                    entity.to_string(),
                    value,
                    now,
                    source,
                    Operation::Assert,
                ))
            })
            .collect::<Result<_, serde_json::Error>>()?;
        let count = fact_structs.len();
        let mut writer = FactStreamWriter::open(&facts_path)?;
        writer.write_batch(&fact_structs)?;
        Ok(count)
    }

    pub fn read_stream(
        &self,
        after_line: usize,
        limit: usize,
    ) -> Result<StreamChunk, StorageError> {
        let facts_path = self.metadata_dir.join("facts.jsonl");
        if !facts_path.exists() {
            return Ok(StreamChunk {
                // The store does not know its name; the service stamps the reply.
                log: LogName::library(),
                lines: vec![],
                cursor: cursor_from_offset(after_line),
                epoch: None,
                total_lines: None,
            });
        }
        let file = std::fs::File::open(&facts_path)?;
        let reader = BufReader::new(file);
        let lines: Vec<String> = reader
            .lines()
            .skip(after_line)
            .take(limit)
            .collect::<Result<_, _>>()?;
        let next_offset = after_line + lines.len();
        Ok(StreamChunk {
            log: LogName::library(),
            lines,
            cursor: cursor_from_offset(next_offset),
            epoch: None,
            total_lines: None,
        })
    }

    /// Append retraction facts for `entity`. Returns the count of retractions written.
    pub fn retract_facts(
        &self,
        entity: &str,
        facts: &[FactEntry],
    ) -> Result<usize, StorageError> {
        let facts_path = self.metadata_dir.join("facts.jsonl");
        let now = Utc::now();
        let fact_structs: Vec<Fact<String, serde_json::Value, serde_json::Value>> = facts
            .iter()
            .map(|entry| {
                let value: serde_json::Value = serde_json::from_str(&entry.value_json)?;
                let source: serde_json::Value = serde_json::from_str(&entry.source_json)?;
                Ok(Fact::new(
                    entity.to_string(),
                    value,
                    now,
                    source,
                    Operation::Retract,
                ))
            })
            .collect::<Result<_, serde_json::Error>>()?;
        let count = fact_structs.len();
        let mut writer = FactStreamWriter::open(&facts_path)?;
        writer.write_batch(&fact_structs)?;
        Ok(count)
    }

    /// Read all stored facts for a single entity. Returns matching JSONL lines.
    pub fn read_entity(&self, entity: &str) -> Result<Vec<String>, StorageError> {
        let facts_path = self.metadata_dir.join("facts.jsonl");
        if !facts_path.exists() {
            return Ok(vec![]);
        }
        let file = std::fs::File::open(&facts_path)?;
        let reader = BufReader::new(file);
        let mut matches = Vec::new();
        for line_result in reader.lines() {
            let line = line_result?;
            if is_entity_match(&line, entity) {
                matches.push(line);
            }
        }
        Ok(matches)
    }

    pub fn line_count(&self) -> usize {
        let facts_path = self.metadata_dir.join("facts.jsonl");
        if !facts_path.exists() {
            return 0;
        }
        match std::fs::File::open(&facts_path) {
            Ok(file) => BufReader::new(file).lines().count(),
            Err(_) => 0,
        }
    }

    /// Returns the name of this storage backend for logging purposes.
    pub fn backend_name(&self) -> &'static str {
        "file"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fact_store_contract::fact_store_contract_tests!();

    fn temp_dir() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    /// The owned log of a store over `dir`.
    fn storage_in(dir: &Path) -> FactStorage {
        let store = LogStore::new(dir).unwrap();
        store.open_log(&LogName::library()).unwrap().unwrap()
    }

    fn recordings() -> LogName {
        LogName::new("recordings").unwrap()
    }

    // ---- on-disk compatibility with what ACID wrote itself (no migration) ------

    /// A node's owned log, written before log identity moved here, opens as it was:
    /// its epoch is read from `facts.epoch` (trimmed), nothing is rewritten.
    #[test]
    fn an_existing_owned_log_opens_unchanged() {
        use std::io::Write;
        let dir = temp_dir();
        let path = dir.path().join("facts.jsonl");
        let mut f = std::fs::File::create(&path).unwrap();
        for i in 0..3 {
            writeln!(
                f,
                r#"["entity:{i}","2024-01-01T00:00:00Z","val","src","Assert"]"#
            )
            .unwrap();
        }
        drop(f);
        std::fs::write(dir.path().join("facts.epoch"), "feedface\n").unwrap();
        let log_before = std::fs::read(&path).unwrap();

        let storage = storage_in(dir.path());
        assert_eq!(storage.epoch(), "feedface");
        assert_eq!(storage.line_count(), 3);
        assert_eq!(storage.read_stream(0, 10).unwrap().lines.len(), 3);
        assert_eq!(std::fs::read(&path).unwrap(), log_before);
        assert_eq!(
            std::fs::read(dir.path().join("facts.epoch")).unwrap(),
            b"feedface\n"
        );
        assert!(!dir.path().join(LAYERS_DIR).exists());
    }

    /// The epoch file ACID has always written: `<dir>/facts.epoch`, 32 lower-case
    /// hex digits and no newline, written through `facts.epoch.tmp` which is renamed
    /// away.
    #[test]
    fn the_owned_epoch_is_written_where_and_as_acid_always_wrote_it() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        let written = std::fs::read(dir.path().join("facts.epoch")).unwrap();
        assert_eq!(written, storage.epoch().as_bytes());
        assert_eq!(written.len(), 32);
        assert!(written.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert!(!dir.path().join("facts.epoch.tmp").exists());
        assert!(!dir.path().join(LAYERS_DIR).exists());
    }

    /// Another log lives in `layers/<name>/`, with its own files; the owned log's
    /// files are untouched by it.
    #[test]
    fn a_named_log_lives_under_layers_with_its_own_files() {
        let dir = temp_dir();
        let store = LogStore::new(dir.path()).unwrap();
        let owned = store.open_log(&LogName::library()).unwrap().unwrap();
        owned.write_facts("owned:1", &[fact("o")]).unwrap();
        let owned_files = (
            std::fs::read(dir.path().join("facts.jsonl")).unwrap(),
            std::fs::read(dir.path().join("facts.epoch")).unwrap(),
        );

        let layer = dir.path().join(LAYERS_DIR).join("recordings");
        assert!(!layer.exists(), "opening a log creates no directory");
        store.create_log(&recordings()).unwrap();
        assert!(layer.is_dir());
        let named = store.open_log(&recordings()).unwrap().unwrap();
        named.write_facts("recording:1", &[fact("r")]).unwrap();
        named.retract_facts("recording:1", &[fact("r")]).unwrap();

        let recorded = std::fs::read_to_string(layer.join("facts.jsonl")).unwrap();
        assert_eq!(recorded.lines().count(), 2);
        assert!(recorded.lines().all(|l| l.contains("recording:")));
        assert_eq!(
            std::fs::read(layer.join("facts.epoch")).unwrap(),
            named.epoch().as_bytes()
        );
        assert_eq!(
            std::fs::read(dir.path().join("facts.jsonl")).unwrap(),
            owned_files.0
        );
        assert_eq!(
            std::fs::read(dir.path().join("facts.epoch")).unwrap(),
            owned_files.1
        );
    }

    /// A log directory made by the installer (and nothing else) is an empty log.
    #[test]
    fn a_directory_made_by_the_installer_is_an_empty_log() {
        let dir = temp_dir();
        std::fs::create_dir_all(dir.path().join(LAYERS_DIR).join("recordings")).unwrap();
        let store = LogStore::new(dir.path()).unwrap();
        assert!(store.log_exists(&recordings()));
        let log = store.open_log(&recordings()).unwrap().unwrap();
        assert_eq!(log.line_count(), 0);
    }

    /// A restart (a new store over the same root) keeps every epoch and every fact.
    #[test]
    fn a_new_store_over_the_same_root_keeps_epochs_and_facts() {
        let dir = temp_dir();
        let first = LogStore::new(dir.path()).unwrap();
        first.create_log(&recordings()).unwrap();
        let owned = first.open_log(&LogName::library()).unwrap().unwrap();
        let named = first.open_log(&recordings()).unwrap().unwrap();
        owned.write_facts("owned:1", &[fact("o")]).unwrap();
        let epochs = (owned.epoch().to_string(), named.epoch().to_string());

        let second = LogStore::new(dir.path()).unwrap();
        let owned = second.open_log(&LogName::library()).unwrap().unwrap();
        let named = second.open_log(&recordings()).unwrap().unwrap();
        assert_eq!(owned.epoch(), epochs.0);
        assert_eq!(named.epoch(), epochs.1);
        assert_eq!(owned.line_count(), 1);
    }

    /// Removing the epoch file replaces the log's identity.
    #[test]
    fn removing_the_epoch_file_gives_the_log_a_new_identity() {
        let dir = temp_dir();
        let old = storage_in(dir.path()).epoch().to_string();
        std::fs::remove_file(dir.path().join("facts.epoch")).unwrap();
        assert_ne!(storage_in(dir.path()).epoch(), old);
    }

    /// A temporary store removes its directory with the last clone.
    #[test]
    fn a_temporary_store_removes_its_directory_when_dropped() {
        let store = LogStore::temporary().unwrap();
        let clone = store.clone();
        let root = store.root.clone();
        assert!(root.is_dir());
        drop(store);
        assert!(root.is_dir());
        drop(clone);
        assert!(!root.exists());
    }

    fn fact(v: &str) -> FactEntry {
        FactEntry {
            value_json: format!("\"{v}\""),
            source_json: r#""s""#.to_string(),
        }
    }

    #[test]
    fn backend_name_returns_file() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        assert_eq!(storage.backend_name(), "file");
    }

    #[test]
    fn new_creates_metadata_dir() {
        let base = temp_dir();
        let meta = base.path().join("metadata");
        let storage = storage_in(&meta);
        assert!(meta.exists());
        assert_eq!(storage.line_count(), 0);
    }

    #[test]
    fn write_and_read_roundtrip() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());

        let facts = vec![FactEntry {
            value_json: r#"{"bpm": 128}"#.to_string(),
            source_json: r#"{"source": "test"}"#.to_string(),
        }];

        let written = storage.write_facts("track:test", &facts).unwrap();
        assert_eq!(written, 1);

        let chunk = storage.read_stream(0, 100).unwrap();
        assert_eq!(chunk.lines.len(), 1);
    }

    #[test]
    fn read_stream_missing_file_returns_empty() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());

        let chunk = storage.read_stream(0, 10).unwrap();
        assert!(chunk.lines.is_empty());
        assert_eq!(acid_protocol::offset_from_cursor(&chunk.cursor), Some(0));
    }

    #[test]
    fn read_stream_with_offset() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());

        for i in 0..3 {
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

        let chunk = storage.read_stream(1, 10).unwrap();
        assert_eq!(chunk.lines.len(), 2);
    }

    #[test]
    fn seed_log_appends_the_fixture_to_the_logs_facts_file() {
        let dir = temp_dir();
        let fixture = dir.path().join("fixture.jsonl");
        std::fs::write(&fixture, "[\"a\"]\n[\"b\"]").unwrap();
        let root = temp_dir();
        let store = LogStore::new(root.path()).unwrap();
        store.create_log(&recordings()).unwrap();

        assert_eq!(store.seed_log(&recordings(), &fixture).unwrap(), 2);
        assert_eq!(store.seed_log(&recordings(), &fixture).unwrap(), 2);
        let log = store.open_log(&recordings()).unwrap().unwrap();
        assert_eq!(log.line_count(), 4);
        let written = root.path().join(LAYERS_DIR).join("recordings/facts.jsonl");
        assert_eq!(
            std::fs::read_to_string(written).unwrap(),
            "[\"a\"]\n[\"b\"]\n[\"a\"]\n[\"b\"]\n"
        );
        assert!(!root.path().join("facts.jsonl").exists());
    }

    #[test]
    fn seed_log_refuses_a_missing_file_and_a_missing_log() {
        let root = temp_dir();
        let store = LogStore::new(root.path()).unwrap();
        let missing = root.path().join("nonexistent.jsonl");
        assert!(store.seed_log(&LogName::library(), &missing).is_err());
        let fixture = root.path().join("fixture.jsonl");
        std::fs::write(&fixture, "[\"a\"]\n").unwrap();
        assert!(store.seed_log(&recordings(), &fixture).is_err());
        assert!(!store.log_exists(&recordings()));
    }

    #[test]
    fn the_owned_log_opens_without_an_option() {
        let root = temp_dir();
        let store = LogStore::new(root.path()).unwrap();
        let owned = store.open_owned().unwrap();
        let opened = store.open_log(&LogName::library()).unwrap().unwrap();
        assert_eq!(owned.epoch(), opened.epoch());
    }

    #[test]
    fn retract_facts_appends_retract_operation() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());

        let facts = vec![FactEntry {
            value_json: r#"{"bpm": 128}"#.to_string(),
            source_json: r#"{"source": "test"}"#.to_string(),
        }];

        let count = storage.retract_facts("track:test", &facts).unwrap();
        assert_eq!(count, 1);
        assert_eq!(storage.line_count(), 1);

        // The stored line must carry "Retract" operation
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
        let dir = temp_dir();
        let storage = storage_in(dir.path());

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
        let dir = temp_dir();
        let storage = storage_in(dir.path());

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
    fn read_entity_missing_file_returns_empty() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        let lines = storage.read_entity("entity:none").unwrap();
        assert!(lines.is_empty());
    }

    #[test]
    fn line_count_reflects_writes() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());

        assert_eq!(storage.line_count(), 0);

        storage
            .write_facts(
                "entity:1",
                &[
                    FactEntry {
                        value_json: r#""v1""#.to_string(),
                        source_json: r#""s""#.to_string(),
                    },
                    FactEntry {
                        value_json: r#""v2""#.to_string(),
                        source_json: r#""s""#.to_string(),
                    },
                ],
            )
            .unwrap();

        assert_eq!(storage.line_count(), 2);
    }
}

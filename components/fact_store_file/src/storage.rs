//! File-backed FactStorage for the ACID service (production).
use acid_protocol::{
    cursor_from_offset, is_entity_match, line_stamp, next_stamp, system_clock, Clock, FactEntry,
    LogName, StreamChunk,
};
use chrono::{DateTime, Utc};
use stainless_facts::index::EntityIndex;
use stainless_facts::{
    Fact, FactStreamWriter, IndexError, Opened, Operation, ReadError, Saved, StreamPosition,
    Unusable, Update,
};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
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
    #[error("entity index error: {0}")]
    Index(#[from] IndexError),
    #[error("log read error: {0}")]
    Read(#[from] ReadError),
    #[error("entity index of {path} still disagrees with the log for {entity} after a rebuild")]
    IndexInconsistent { entity: String, path: PathBuf },
}

/// The logs of one ACID process, on disk (identical files and layout to what ACID
/// itself wrote before log identity moved here: no migration). The owned log (`library`) lives in the
/// root itself; any other log lives in `root/layers/<name>/`. Each log is a
/// `facts.jsonl` and a `facts.epoch` in its directory.
#[derive(Clone)]
pub struct LogStore {
    root: PathBuf,
    /// The fact clock of every log of the store.
    clock: Clock,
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
            clock: system_clock(),
            #[cfg(any(test, feature = "test-support"))]
            _temporary: None,
        })
    }

    /// A store for tests (`test-support`): in a fresh directory that is removed
    /// when the last clone of the store is dropped.
    #[cfg(any(test, feature = "test-support"))]
    pub fn temporary() -> Result<Self, StorageError> {
        Self::temporary_with_clock(system_clock())
    }

    /// `temporary`, with the fact clock of its logs injected, so a test decides
    /// what time it is. A batch reads the clock once.
    #[cfg(any(test, feature = "test-support"))]
    pub fn temporary_with_clock(clock: Clock) -> Result<Self, StorageError> {
        let dir = Arc::new(tempfile::tempdir()?);
        Ok(Self {
            root: dir.path().to_path_buf(),
            clock,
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
        Ok(FactStorage::new(
            self.root.clone(),
            epoch,
            Arc::clone(&self.clock),
        )?)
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
        Ok(Some(FactStorage::new(dir, epoch, Arc::clone(&self.clock))?))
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
    /// The entity index of this log (sidecar `facts.jsonl.entities`, ADR-001
    /// amendment 2026-12-11): ACID's private, disposable cache. Loaded or built
    /// on the first `read_entity`, brought up to date on every one.
    entities: Mutex<Option<EntityIndex<String>>>,
    /// Where "now" comes from (ADR-001 amendment 2026-12-11 (b)).
    clock: Clock,
    /// The stamp of the log's last complete line (`None` for a log without one),
    /// read when the log is opened and advanced by every batch. Locked across a
    /// batch's write, so stamps reach the log in order.
    ///
    /// A future `replace_log` must reset this together with `entities`: both are
    /// caches of the file's content.
    floor: Mutex<Option<DateTime<Utc>>>,
}

impl FactStorage {
    fn new(metadata_dir: PathBuf, epoch: String, clock: Clock) -> io::Result<Self> {
        let floor = last_line_stamp(&metadata_dir.join("facts.jsonl"))?;
        Ok(Self {
            metadata_dir,
            epoch,
            entities: Mutex::new(None),
            clock,
            floor: Mutex::new(floor),
        })
    }

    /// Identity of the log: read from its epoch file, created with it.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn write_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, StorageError> {
        self.append(entity, facts, Operation::Assert)
    }

    /// Append one batch: the whole batch is checked before the clock is read or
    /// anything is written, and it shares one stamp, `max(now, last + 1 ns)`, where
    /// `last` is the stamp of the log's last complete line (ADR-001 amendment
    /// 2026-12-11 (b)). That stamp is read when the log is opened and kept under
    /// the lock, which is held across the write so batches reach the log in stamp
    /// order.
    fn append(
        &self,
        entity: &str,
        facts: &[FactEntry],
        operation: Operation,
    ) -> Result<usize, StorageError> {
        let facts_path = self.metadata_dir.join("facts.jsonl");
        let parsed: Vec<(serde_json::Value, serde_json::Value)> = facts
            .iter()
            .map(|entry| {
                Ok((
                    serde_json::from_str(&entry.value_json)?,
                    serde_json::from_str(&entry.source_json)?,
                ))
            })
            .collect::<Result<_, serde_json::Error>>()?;
        let mut floor = self.floor.lock().unwrap_or_else(PoisonError::into_inner);
        let stamped = next_stamp(*floor, (self.clock)());
        // Advanced before the write: a write that fails part way may have left
        // lines with this stamp, and the next batch must come after them.
        *floor = Some(stamped.at);
        if let Some(behind) = stamped.behind {
            tracing::warn!(
                path = %facts_path.display(),
                behind_seconds = behind.num_seconds(),
                "the clock is behind the log (unset or stepped back?), stamping after the log's newest fact"
            );
        }
        let fact_structs: Vec<Fact<String, serde_json::Value, serde_json::Value>> = parsed
            .into_iter()
            .map(|(value, source)| {
                Fact::new(entity.to_string(), value, stamped.at, source, operation)
            })
            .collect();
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
    pub fn retract_facts(&self, entity: &str, facts: &[FactEntry]) -> Result<usize, StorageError> {
        self.append(entity, facts, Operation::Retract)
    }

    /// Read all stored facts for a single entity. Returns matching JSONL lines,
    /// raw, in log order.
    ///
    /// One path: the entity index is brought up to date (loaded or built the
    /// first time; a stale one is rebuilt by stainless), then the entity's lines
    /// are read at its positions. A line that is not the entity's means the index
    /// is stale in a way `update` cannot see; it is rebuilt once and the read
    /// retried, and a second disagreement is an error. I/O errors fail the call.
    ///
    /// Lines the index does not cover (stainless semantics): blank lines, a torn
    /// tail without its newline, and lines that are not a five-element array.
    pub fn read_entity(&self, entity: &str) -> Result<Vec<String>, StorageError> {
        let facts_path = self.metadata_dir.join("facts.jsonl");
        let sidecar = EntityIndex::<String>::sidecar_path(&facts_path);
        let lock = self.entities.lock();
        let mut guard = lock.unwrap_or_else(PoisonError::into_inner);
        let index = match guard.take() {
            Some(mut index) => {
                // Appends are not saved: the sidecar stays a valid prefix and is
                // extended again on the next load. Only a rebuild is worth a write.
                if let Update::Rebuilt { reason, .. } = index.update(&facts_path)? {
                    tracing::warn!(
                        path = %facts_path.display(),
                        ?reason,
                        "entity index was stale and was rebuilt"
                    );
                    index.save(&sidecar)?;
                }
                index
            }
            None => {
                let (index, opened) = EntityIndex::<String>::open_or_build(&facts_path)?;
                let save = match opened {
                    Opened::Updated { save, .. } => save,
                    Opened::Built { reason, save, .. } => {
                        match &reason {
                            Unusable::Missing => tracing::info!(
                                path = %facts_path.display(),
                                "no entity index sidecar, built one"
                            ),
                            Unusable::Unreadable(e) => tracing::warn!(
                                path = %facts_path.display(),
                                reason = %e,
                                "entity index sidecar unusable, rebuilt it"
                            ),
                            _ => tracing::warn!(
                                path = %facts_path.display(),
                                "entity index sidecar unusable, rebuilt it"
                            ),
                        }
                        save
                    }
                    _ => Saved::NotNeeded,
                };
                if let Saved::Failed(e) = save {
                    return Err(e.into());
                }
                index
            }
        };
        let index = guard.insert(index);
        if let Some(lines) = read_indexed(&facts_path, index, entity)? {
            return Ok(lines);
        }
        tracing::warn!(
            path = %facts_path.display(),
            entity,
            "entity index disagrees with the log, rebuilding it"
        );
        *index = EntityIndex::build(&facts_path)?;
        index.save(&sidecar)?;
        let lines = read_indexed(&facts_path, index, entity)?;
        lines.ok_or_else(|| StorageError::IndexInconsistent {
            entity: entity.to_string(),
            path: facts_path.clone(),
        })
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

/// The stamp of the log's last complete, non-blank line: `None` for a missing log,
/// an empty one, or a last line without a stamp. A torn tail (no newline yet) is
/// not a line, as for the readers. The file is read backwards in growing chunks
/// until the start of that line, so a line of any length is found, and only the
/// end of the log is read, never the whole of it.
fn last_line_stamp(path: &Path) -> io::Result<Option<DateTime<Utc>>> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let stamp_of = |line: &[u8]| std::str::from_utf8(line).ok().and_then(line_stamp);
    let mut start = file.metadata()?.len();
    let mut chunk = 8 * 1024;
    // The bytes from `start` to the end of the file.
    let mut tail: Vec<u8> = Vec::new();
    loop {
        let from = start.saturating_sub(chunk);
        let mut head = vec![0u8; usize::try_from(start - from).map_err(io::Error::other)?];
        file.seek(SeekFrom::Start(from))?;
        file.read_exact(&mut head)?;
        head.extend_from_slice(&tail);
        tail = head;
        start = from;
        match tail.iter().rposition(|b| *b == b'\n') {
            Some(end) => {
                let complete = tail[..=end].trim_ascii_end();
                match complete.iter().rposition(|b| *b == b'\n') {
                    Some(before) => return Ok(stamp_of(&complete[before + 1..])),
                    None if start == 0 => return Ok(stamp_of(complete)),
                    None => {}
                }
            }
            None if start == 0 => return Ok(None),
            None => {}
        }
        chunk = chunk.saturating_mul(2);
    }
}

/// The raw lines at `entity`'s positions in the index, or `None` when one of them
/// is not that entity's line (the index is stale). The file is opened once, and
/// only if there is a position to read.
fn read_indexed(
    path: &Path,
    index: &EntityIndex<String>,
    entity: &str,
) -> Result<Option<Vec<String>>, StorageError> {
    let positions = index.positions(entity);
    if positions.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut reader = BufReader::new(std::fs::File::open(path)?);
    let mut buf = Vec::new();
    let mut lines = Vec::with_capacity(positions.len());
    for at in positions {
        if !read_line_at(&mut reader, byte_offset(at)?, &mut buf)? {
            return Ok(None);
        }
        let line = std::str::from_utf8(&buf)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
            .trim_end_matches(['\n', '\r']);
        if !is_entity_match(line, entity) {
            return Ok(None);
        }
        lines.push(line.to_string());
    }
    Ok(Some(lines))
}

/// The byte offset of a position. stainless keeps `offset()` crate-private, but
/// documents that a position serializes as a plain integer.
fn byte_offset(at: &StreamPosition) -> io::Result<u64> {
    serde_json::to_value(at)
        .ok()
        .and_then(|v| v.as_u64())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stream position is not a number",
            )
        })
}

/// Read the line starting at `offset` into `buf` (with its newline). Returns
/// whether `offset` is the start of a complete, non-blank line: after a `'\n'`
/// (or at 0), with a `'\n'` ending it. Mirrors stainless's `read_line_at`.
fn read_line_at<R: BufRead + Seek>(
    reader: &mut R,
    offset: u64,
    buf: &mut Vec<u8>,
) -> io::Result<bool> {
    buf.clear();
    if offset == 0 {
        reader.seek(SeekFrom::Start(0))?;
    } else {
        // Past the end this reads nothing; in the middle of a line it reads the
        // rest of that line.
        reader.seek(SeekFrom::Start(offset - 1))?;
        reader.read_until(b'\n', buf)?;
        if buf.as_slice() != b"\n" {
            return Ok(false);
        }
        buf.clear();
    }
    reader.read_until(b'\n', buf)?;
    Ok(buf.last() == Some(&b'\n') && !buf.trim_ascii().is_empty())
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
                r#"["entity:{i}","val","2024-01-01T00:00:00Z","src","Assert"]"#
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
        assert!(written
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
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

    // ---- the entity index sidecar (ADR-001 amendment 2026-12-11) ---------------

    const SIDECAR: &str = "facts.jsonl.entities";

    fn line(entity: &str, v: &str) -> String {
        format!(r#"["{entity}","{v}","2024-01-01T00:00:00Z","s","Assert"]"#)
    }

    /// The scan `read_entity` used to be.
    fn scan(dir: &Path, entity: &str) -> Vec<String> {
        let file = std::fs::File::open(dir.join("facts.jsonl")).unwrap();
        BufReader::new(file)
            .lines()
            .map(Result::unwrap)
            .filter(|l| is_entity_match(l, entity))
            .collect()
    }

    fn append_raw(dir: &Path, bytes: &str) {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("facts.jsonl"))
            .unwrap()
            .write_all(bytes.as_bytes())
            .unwrap();
    }

    #[test]
    fn read_entity_keeps_its_index_in_a_sidecar_for_every_log() {
        let dir = temp_dir();
        let store = LogStore::new(dir.path()).unwrap();
        store.create_log(&recordings()).unwrap();
        let owned = store.open_owned().unwrap();
        let named = store.open_log(&recordings()).unwrap().unwrap();
        owned.write_facts("owned:1", &[fact("o")]).unwrap();
        named.write_facts("recording:1", &[fact("r")]).unwrap();
        assert!(!dir.path().join(SIDECAR).exists());

        assert_eq!(owned.read_entity("owned:1").unwrap().len(), 1);
        assert_eq!(named.read_entity("recording:1").unwrap().len(), 1);
        assert!(dir.path().join(SIDECAR).is_file());
        assert!(dir
            .path()
            .join(LAYERS_DIR)
            .join("recordings")
            .join(SIDECAR)
            .is_file());
    }

    #[test]
    fn a_deleted_sidecar_is_rebuilt_with_the_same_answer() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        for i in 0..4 {
            storage
                .write_facts(&format!("e:{}", i % 2), &[fact("v")])
                .unwrap();
        }
        let before = storage.read_entity("e:1").unwrap();
        std::fs::remove_file(dir.path().join(SIDECAR)).unwrap();

        // The same process keeps its index in memory; a restart builds anew.
        assert_eq!(storage.read_entity("e:1").unwrap(), before);
        let restarted = storage_in(dir.path());
        assert_eq!(restarted.read_entity("e:1").unwrap(), before);
        assert!(dir.path().join(SIDECAR).is_file());
        assert_eq!(before, scan(dir.path(), "e:1"));
    }

    #[test]
    fn a_sidecar_of_a_replaced_log_is_rebuilt() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        for i in 0..5 {
            storage
                .write_facts(&format!("e:{}", i % 2), &[fact("old")])
                .unwrap();
        }
        assert_eq!(storage.read_entity("e:0").unwrap().len(), 3);

        // Another log, with other lines in other places, in the same file name.
        let replacement = format!(
            "{}\n{}\n{}\n",
            line("e:0", "new"),
            line("e:9", "new"),
            line("e:1", "new")
        );
        std::fs::write(dir.path().join("facts.jsonl"), &replacement).unwrap();

        // A restarted process, with the old sidecar on disk.
        let restarted = storage_in(dir.path());
        for e in ["e:0", "e:1", "e:9"] {
            assert_eq!(
                restarted.read_entity(e).unwrap(),
                scan(dir.path(), e),
                "{e}"
            );
        }
        // The one that read before the replacement.
        for e in ["e:0", "e:1", "e:9"] {
            assert_eq!(storage.read_entity(e).unwrap(), scan(dir.path(), e), "{e}");
        }
    }

    #[test]
    fn a_sidecar_of_a_truncated_log_is_rebuilt() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        for _ in 0..4 {
            storage.write_facts("e:1", &[fact("v")]).unwrap();
        }
        assert_eq!(storage.read_entity("e:1").unwrap().len(), 4);

        let path = dir.path().join("facts.jsonl");
        let text = std::fs::read_to_string(&path).unwrap();
        let kept: String = text.split_inclusive('\n').take(2).collect();
        std::fs::write(&path, kept).unwrap();

        assert_eq!(storage.read_entity("e:1").unwrap().len(), 2);
        assert_eq!(storage_in(dir.path()).read_entity("e:1").unwrap().len(), 2);
        std::fs::write(&path, "").unwrap();
        assert!(storage.read_entity("e:1").unwrap().is_empty());
        std::fs::remove_file(&path).unwrap();
        assert!(storage.read_entity("e:1").unwrap().is_empty());
    }

    #[test]
    fn a_corrupt_sidecar_is_rebuilt() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        storage.write_facts("e:1", &[fact("v")]).unwrap();
        assert_eq!(storage.read_entity("e:1").unwrap().len(), 1);
        std::fs::write(dir.path().join(SIDECAR), "{ torn").unwrap();
        assert_eq!(storage_in(dir.path()).read_entity("e:1").unwrap().len(), 1);
    }

    #[test]
    fn a_line_rewritten_in_place_is_noticed_and_the_index_rebuilt() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        let log = [
            line("e:1", "a"),
            line("e:2", "b"),
            line("e:1", "c"),
            line("e:2", "d"),
        ];
        std::fs::write(dir.path().join("facts.jsonl"), log.join("\n") + "\n").unwrap();
        assert_eq!(storage.read_entity("e:1").unwrap().len(), 2);

        // Same length, so the index cannot tell by size; the first line changes owner.
        let mut changed = log.clone();
        changed[0] = line("e:2", "a");
        std::fs::write(dir.path().join("facts.jsonl"), changed.join("\n") + "\n").unwrap();
        for e in ["e:1", "e:2"] {
            assert_eq!(storage.read_entity(e).unwrap(), scan(dir.path(), e), "{e}");
        }
        assert_eq!(storage.read_entity("e:1").unwrap().len(), 1);
    }

    /// A position that now points at a blank line is stale: the read must not
    /// slide on to the next line (which here is another line of the same entity).
    #[test]
    fn a_position_at_a_blank_line_is_stale_and_not_read_from_the_next_line() {
        let dir = temp_dir();
        let path = dir.path().join("facts.jsonl");
        let first = line("e:1", "first");
        let second = line("e:1", "second");
        std::fs::write(&path, format!("{first}\n{second}\n")).unwrap();
        let index = EntityIndex::<String>::build(&path).unwrap();
        assert_eq!(
            read_indexed(&path, &index, "e:1").unwrap(),
            Some(vec![first.clone(), second.clone()])
        );

        let blanked = " ".repeat(first.len());
        std::fs::write(&path, format!("{blanked}\n{second}\n")).unwrap();
        assert_eq!(read_indexed(&path, &index, "e:1").unwrap(), None);
        // Through the service the answer is the one line there is.
        let storage = storage_in(dir.path());
        assert_eq!(storage.read_entity("e:1").unwrap(), vec![second]);
    }

    #[test]
    fn crlf_lines_are_returned_without_the_carriage_return_like_the_scan() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        append_raw(
            dir.path(),
            &format!("{}\r\n{}\n", line("e:1", "a"), line("e:1", "b")),
        );
        let lines = storage.read_entity("e:1").unwrap();
        assert_eq!(lines, scan(dir.path(), "e:1"));
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn blank_lines_do_not_change_what_read_entity_answers() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        storage.write_facts("e:1", &[fact("a")]).unwrap();
        append_raw(dir.path(), "\n   \n\n");
        storage.write_facts("e:2", &[fact("b")]).unwrap();
        storage.write_facts("e:1", &[fact("c")]).unwrap();
        for e in ["e:1", "e:2"] {
            assert_eq!(storage.read_entity(e).unwrap(), scan(dir.path(), e));
            assert_eq!(
                storage_in(dir.path()).read_entity(e).unwrap(),
                scan(dir.path(), e)
            );
        }
        assert_eq!(storage.read_entity("e:1").unwrap().len(), 2);
    }

    /// The one difference from the scan: a torn tail (no newline yet) is not
    /// served until its newline is written (stainless's line definition, ADR-001
    /// amendment decision 3). The scan returned it as soon as it parsed.
    #[test]
    fn a_torn_tail_is_served_once_its_newline_is_written() {
        let dir = temp_dir();
        let storage = storage_in(dir.path());
        storage.write_facts("e:1", &[fact("a")]).unwrap();
        append_raw(dir.path(), &line("e:1", "torn"));
        assert_eq!(storage.read_entity("e:1").unwrap().len(), 1);

        append_raw(dir.path(), "\n");
        let lines = storage.read_entity("e:1").unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines, scan(dir.path(), "e:1"));
    }

    /// Timing, on a copy of a real log (the original is only read). Set
    /// `MDMA_BENCH_LOG` to the log's path; without it the test prints "skipped":
    /// `MDMA_BENCH_LOG=<path> cargo test -p fact-store-file --release -- --ignored --nocapture read_entity_timing`
    #[test]
    #[ignore = "timing on a real log; set MDMA_BENCH_LOG"]
    fn read_entity_timing_on_a_real_log() {
        use std::collections::HashMap;
        use std::time::Instant;

        let Some(source) = std::env::var_os("MDMA_BENCH_LOG") else {
            println!("skipped: MDMA_BENCH_LOG is not set");
            return;
        };
        let bench = temp_dir();
        std::fs::copy(source, bench.path().join("facts.jsonl")).unwrap();
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;

        // Entities in first-appearance order, with their line counts.
        let text = std::fs::read_to_string(bench.path().join("facts.jsonl")).unwrap();
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut entities: Vec<String> = Vec::new();
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(entity) = v.get(0).and_then(|e| e.as_str()) else {
                continue;
            };
            let count = counts.entry(entity.to_string()).or_insert(0);
            if *count == 0 {
                entities.push(entity.to_string());
            }
            *count += 1;
        }
        let step = (entities.len() / 100).max(1);
        let sample: Vec<&String> = entities.iter().step_by(step).take(100).collect();
        println!("{} entities, sampling {}", entities.len(), sample.len());

        let t = Instant::now();
        let old: Vec<Vec<String>> = sample.iter().map(|e| scan(bench.path(), e)).collect();
        let scan_ms = ms(t) / sample.len() as f64;

        let storage = storage_in(bench.path());
        let t = Instant::now();
        let first = storage.read_entity(sample[0]).unwrap();
        println!("first read (builds the sidecar): {:.1} ms", ms(t));
        assert_eq!(first, old[0]);
        let t = Instant::now();
        let new: Vec<Vec<String>> = sample
            .iter()
            .map(|e| storage.read_entity(e).unwrap())
            .collect();
        let index_ms = ms(t) / sample.len() as f64;
        assert_eq!(new, old);
        println!("scan: {scan_ms:.2} ms/entity, index: {index_ms:.3} ms/entity");

        let t = Instant::now();
        let restarted = storage_in(bench.path());
        restarted.read_entity(sample[0]).unwrap();
        println!("first read after restart (loads sidecar): {:.1} ms", ms(t));

        // The entity with the most lines.
        let (busiest, lines) = counts.iter().max_by_key(|(_, n)| **n).unwrap();
        let t = Instant::now();
        let by_scan = scan(bench.path(), busiest);
        let busiest_scan_ms = ms(t);
        let t = Instant::now();
        let by_index = storage.read_entity(busiest).unwrap();
        let busiest_index_ms = ms(t);
        assert_eq!(by_index, by_scan);
        println!(
            "busiest entity {busiest} ({lines} lines): scan {busiest_scan_ms:.2} ms, \
             index {busiest_index_ms:.3} ms"
        );

        // One write followed by a read of the same entity, on the warm index.
        let t = Instant::now();
        storage.write_facts(busiest, &[fact("timing")]).unwrap();
        let after = storage.read_entity(busiest).unwrap();
        println!(
            "write then read of {busiest}: {:.3} ms ({} lines)",
            ms(t),
            after.len()
        );
        assert_eq!(after, scan(bench.path(), busiest));
    }

    // ---- the fact clock on an existing log ---------------------------------------

    fn clock_at(secs: i64) -> Clock {
        let at = DateTime::from_timestamp(secs, 0).unwrap();
        Arc::new(move || at)
    }

    fn stamps_in(dir: &Path) -> Vec<DateTime<Utc>> {
        std::fs::read_to_string(dir.join("facts.jsonl"))
            .unwrap()
            .lines()
            .map(|l| acid_protocol::line_stamp(l).unwrap())
            .collect()
    }

    fn storage_with_clock(dir: &Path, clock: Clock) -> FactStorage {
        FactStorage::new(
            dir.to_path_buf(),
            load_or_create_epoch(dir).unwrap(),
            clock,
        )
        .unwrap()
    }

    const Y2026: &str = r#"["e:1","a","2026-03-06T10:00:00Z","s","Assert"]"#;
    const Y1970: &str = r#"["e:1","b","1970-01-01T00:09:50Z","s","Assert"]"#;

    /// The prod log: a 1970 line (written before the Pi's clock was set) after a
    /// 2026 line. Reading is unaffected. The last line sets the floor, so a write
    /// continues after the 1970 line (the legacy limitation: the 2026 stamp above
    /// it is not looked for).
    #[test]
    fn a_log_with_a_backwards_line_still_reads_and_continues_after_its_last_line() {
        let dir = temp_dir();
        std::fs::write(dir.path().join("facts.jsonl"), format!("{Y2026}\n{Y1970}\n")).unwrap();

        let storage = storage_with_clock(dir.path(), clock_at(0));
        assert_eq!(storage.read_entity("e:1").unwrap().len(), 2);
        storage.write_facts("e:2", &[fact("c")]).unwrap();

        let stamps = stamps_in(dir.path());
        assert_eq!(stamps.len(), 3);
        assert_eq!(
            stamps[2],
            acid_protocol::line_stamp(Y1970).unwrap() + chrono::Duration::nanoseconds(1)
        );
    }

    /// The floor is the last line however long it is: no window to fall outside of.
    #[test]
    fn a_last_line_over_64_kib_still_sets_the_floor() {
        let dir = temp_dir();
        let long = format!(
            r#"["e:1","{}","2030-01-01T00:00:00Z","s","Assert"]"#,
            "x".repeat(100 * 1024)
        );
        std::fs::write(
            dir.path().join("facts.jsonl"),
            format!("{Y1970}\n{Y1970}\n{long}\n"),
        )
        .unwrap();
        let storage = storage_with_clock(dir.path(), clock_at(0));
        storage.write_facts("e:2", &[fact("c")]).unwrap();
        let last = *stamps_in(dir.path()).last().unwrap();
        assert_eq!(
            last,
            acid_protocol::line_stamp(&long).unwrap() + chrono::Duration::nanoseconds(1)
        );
    }

    #[test]
    fn a_missing_log_a_blank_tail_or_a_torn_tail_has_no_floor_beyond_the_last_complete_line() {
        let dir = temp_dir();
        let path = dir.path().join("facts.jsonl");
        assert_eq!(last_line_stamp(&path).unwrap(), None);
        std::fs::write(&path, "").unwrap();
        assert_eq!(last_line_stamp(&path).unwrap(), None);
        // A torn tail is not a line: the floor is the line before it.
        std::fs::write(&path, format!("{Y2026}\n{}", &Y1970[..20])).unwrap();
        assert_eq!(last_line_stamp(&path).unwrap(), line_stamp(Y2026));
        // Blank lines after the last line do not hide it, CRLF included.
        std::fs::write(&path, format!("{Y1970}\r\n\r\n  \n")).unwrap();
        assert_eq!(last_line_stamp(&path).unwrap(), line_stamp(Y1970));
        // A single line, with no line before it.
        std::fs::write(&path, format!("{Y1970}\n")).unwrap();
        assert_eq!(last_line_stamp(&path).unwrap(), line_stamp(Y1970));
        // A last line without a stamp.
        std::fs::write(&path, format!("{Y2026}\nnot a fact\n")).unwrap();
        assert_eq!(last_line_stamp(&path).unwrap(), None);
    }

    /// What `write_facts` writes at `t + 1 ns` reads back as exactly that stamp
    /// (the nanosecond survives serialization).
    #[test]
    fn a_stamp_one_nanosecond_after_another_survives_the_line() {
        let t = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let at = t + chrono::Duration::nanoseconds(1);
        let fact: Fact<String, serde_json::Value, serde_json::Value> = Fact::new(
            "e:1".to_string(),
            serde_json::json!("v"),
            at,
            serde_json::json!("s"),
            Operation::Assert,
        );
        let line = serde_json::to_string(&fact).unwrap();
        assert_eq!(line_stamp(&line), Some(at));
        assert_ne!(line_stamp(&line), Some(t));
    }

    /// A restart over a log written "in the future" continues after it.
    #[test]
    fn a_restart_continues_after_the_last_line_of_the_log() {
        let dir = temp_dir();
        let first = storage_with_clock(dir.path(), clock_at(2_000_000_000));
        first.write_facts("e:1", &[fact("a")]).unwrap();
        let second = storage_with_clock(dir.path(), clock_at(1_000));
        second.write_facts("e:1", &[fact("b")]).unwrap();
        second.write_facts("e:1", &[fact("c")]).unwrap();
        let stamps = stamps_in(dir.path());
        assert!(stamps.windows(2).all(|w| w[0] < w[1]), "{stamps:?}");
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

//! In-memory library service stub for BDD tests.
//!
//! Reads facts from a `facts.jsonl` file on construction and indexes them in
//! memory. Implements the same IPC handler loop as the real service but without
//! ACID, ingestion, or file-system side effects.

use crate::ipc::{
    bookmark_scope_mark, parse_request, BinId, BinTotals, ContentHash, FactType, IpcServer,
    LayerName, LibraryRequest, LibraryResponse, Mark, MarkWrite, OrphanInfo, OrphanReason,
    PlaylistName, PlaylistVersion, ProtocolError, ServiceStatus, ServiceValue, Subject, TrackInfo,
    TrackQuery, Unmark,
};
use library_projection::recordings::RecordingsProjection;
use library_projection::{
    apply_fact, distinct_retractions, entity_facts, fact_values, live_open_facts_of, marked,
    project, resolve_prefix, resolve_visible, retain_live, retract_matches, search, track_info,
    unresolved_error, visible, AlbumCovers, IndexedTrackInfo, LineageLog,
};
use music_facts::{FactSource, MusicValue};
use stainless_facts::{Fact, Operation};
use std::collections::hash_map::{Entry, OccupiedEntry};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use storage_primitives::ByteSize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("IPC error: {0}")]
    Ipc(#[from] crate::ipc::IpcError),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// A version string was empty.
#[derive(Debug, Error)]
#[error("a release version must not be empty")]
pub struct EmptyReleaseVersion;

/// The release version of the binary hosting the service (ADR-020); same type as the
/// real `library_service::ReleaseVersion`, so a caller compiles unchanged against either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseVersion(String);

impl ReleaseVersion {
    pub fn new(version: &str) -> Result<Self, EmptyReleaseVersion> {
        if version.trim().is_empty() {
            return Err(EmptyReleaseVersion);
        }
        Ok(Self(version.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The stub keeps the owned library only, so every other layer is absent, as it is on
/// a node that lacks the package. Answering from the owned index would put a layer's
/// facts in it.
fn unsupported_layer(layer: LayerName) -> ProtocolError {
    ProtocolError::LayerAbsent { layer }
}

/// The value of a fact write into `layer`, by the library's write rule: `admit_open_fact`,
/// and no `Service` wrapper in the owned log (its service kinds are dotted tags).
fn admitted(
    layer: LayerName,
    fact: music_facts::OpenMusicValue,
) -> Result<music_facts::OpenMusicValue, ProtocolError> {
    library_ipc_protocol::admit_open_fact(&fact)?;
    match &fact {
        music_facts::OpenMusicValue::Unknown(unknown)
            if layer.is_library() && music_facts::FactTag::is_service_wrapper(unknown) =>
        {
            Err(ProtocolError::ServiceFactsToOwnedLayer)
        }
        _ => Ok(fact),
    }
}

/// One raw fact line of a layer log, as the fact store writes it.
fn fact_line<V: serde::Serialize>(
    entity: &str,
    value: V,
    source: FactSource,
    operation: Operation,
) -> String {
    let fact = Fact::new(
        ContentHash::new(entity),
        value,
        chrono::Utc::now(),
        source,
        operation,
    );
    serde_json::to_string(&fact).expect("a fact has a JSON form")
}

/// Append an assertion of `fact` about `entity` to the raw `log`.
fn assert_in(
    log: &Mutex<Vec<String>>,
    entity: &str,
    fact: music_facts::OpenMusicValue,
    source: FactSource,
) -> LibraryResponse {
    log.lock()
        .unwrap()
        .push(fact_line(entity, fact, source, Operation::Assert));
    LibraryResponse::FactWritten
}

/// Append a retraction of `fact` about `entity` to the raw `log`: `NothingToRetract`
/// unless the log holds a live assertion of an equal value from the same source.
fn retract_in(
    log: &Mutex<Vec<String>>,
    entity: &str,
    fact: music_facts::OpenMusicValue,
    source: FactSource,
) -> LibraryResponse {
    let mut log = log.lock().unwrap();
    let live = live_open_facts_of(entity, log.iter());
    if !live
        .iter()
        .any(|l| retract_matches(&l.value, &l.source, &fact, &source))
    {
        return LibraryResponse::NothingToRetract;
    }
    log.push(fact_line(entity, fact, source, Operation::Retract));
    LibraryResponse::FactRetracted
}

/// What `playlists_lock` guards.
#[derive(Default)]
struct Playlists {
    /// Playlist name -> content (everything but append).
    live: HashMap<String, String>,
    /// The playlist bin (ADR-033): id -> the stored content, as the real service
    /// keeps `playlists/.bin/<id>.plist`. Read by neither list nor search.
    bin: Vec<(BinId, String)>,
}

/// In-memory library service (stub for BDD tests).
///
/// It holds the projection's own track index and answers through the projection's
/// read side, so it cannot disagree with the real service about what a fact means
/// or how a list is ordered (ADR-030 §1).
pub struct LibraryService {
    tracks: Mutex<Vec<IndexedTrackInfo>>,
    /// The plays and covers of the lineage, recorded as every fact is projected and
    /// applied to the tracks before every catalog read, as the real service does.
    ///
    /// Lock order: `tracks` -> `lineage`.
    lineage: Mutex<LineageLog>,
    fact_index: Mutex<HashMap<FactType, HashSet<String>>>,
    /// The stamp of the last batch projected (the stamps of the facts it started with count):
    /// the next batch is stamped after it, as the ACID store stamps (ADR-001 amendment (b)).
    /// Lock order: after `tracks`.
    last_stamp: Mutex<Option<chrono::DateTime<chrono::Utc>>>,
    /// The playlists and the bin. This mutex is the stub's `playlists_lock`: held
    /// by every playlist reader and writer, the bin's included, so the bin needs
    /// no lock order of its own.
    ///
    /// Lock order: `playlists` -> `tracks`, as in the real service.
    playlists: Mutex<Playlists>,
    /// Every `WriteFact` received, with the source it stated, in order.
    written: Mutex<Vec<(ContentHash, MusicValue, Option<FactSource>)>>,
    /// The recordings layer's log as raw fact lines, in order, whatever wrote them
    /// (`WriteFact`, `RetractFact`, `WriteSubjectFacts`): what the real layer's log holds,
    /// and what a fold of that layer reads. Kept apart from the owned index.
    recordings_log: Mutex<Vec<String>>,
    /// The service kinds (dotted tags) written to the owned log, as raw fact lines in
    /// order. The typed index holds known values only, as in the real service.
    owned_service_log: Mutex<Vec<String>>,
    /// The tracks whose stored file (the stub has no disk: the size its `FileSizeBytes` fact
    /// gives) a purge has deleted. Lock order: after `tracks`.
    freed_files: Mutex<HashSet<String>>,
    /// The node's ingest settings (ADR-074), in memory: the real service keeps them in a file.
    ingest_settings: Mutex<crate::ipc::IngestSettings>,
    tracks_count: usize,
    facts_count: usize,
    /// Release version the host binary passed at construction; reported by `GetStatus`.
    version: ReleaseVersion,
    start_time: Instant,
}

impl LibraryService {
    /// The names of all playlists, sorted (as the real service lists them).
    fn playlist_names(&self) -> Vec<PlaylistName> {
        let mut names: Vec<PlaylistName> = self
            .playlists
            .lock()
            .unwrap()
            .live
            .keys()
            .filter_map(|n| PlaylistName::new(n).ok())
            .collect();
        names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        names
    }

    /// `WriteSubjectFacts` as the real service answers it: the same refusals, and the
    /// batch appended to the in-memory log of the recordings layer, the one
    /// non-owned layer the stub keeps. Any other layer is absent.
    fn write_subject_facts(
        &self,
        layer: LayerName,
        subject: Subject,
        facts: Vec<ServiceValue>,
        source: FactSource,
    ) -> LibraryResponse {
        if layer.is_library() {
            return LibraryResponse::Error(ProtocolError::ServiceFactsToOwnedLayer);
        }
        if subject.is_recording() && layer != LayerName::Recordings {
            return LibraryResponse::Error(ProtocolError::RecordingOutsideRecordings { layer });
        }
        if layer != LayerName::Recordings {
            return LibraryResponse::Error(unsupported_layer(layer));
        }
        let entity = subject.entity();
        let count = facts.len();
        let mut log = self.recordings_log.lock().unwrap();
        for fact in facts {
            log.push(fact_line(&entity, fact, source.clone(), Operation::Assert));
        }
        LibraryResponse::FactsWritten { count }
    }

    /// The recordings layer's log folded by the projection's own `RecordingsProjection`, the
    /// fold the real service answers from: the stub cannot disagree with it about a recording.
    fn recordings_projection(&self) -> RecordingsProjection {
        let log = self.recordings_log.lock().unwrap();
        RecordingsProjection::project(log.iter().map(String::as_str))
    }

    /// A `WriteFact` to a non-owned layer: the key as given, appended to the layer's log
    /// (no track need exist), as the real service does.
    fn layer_write_fact(
        &self,
        layer: LayerName,
        hash: &ContentHash,
        fact: music_facts::OpenMusicValue,
        source: Option<FactSource>,
    ) -> LibraryResponse {
        if layer != LayerName::Recordings {
            return LibraryResponse::Error(unsupported_layer(layer));
        }
        let source = source.unwrap_or_else(|| self.user_source());
        assert_in(&self.recordings_log, hash.as_str(), fact, source)
    }

    /// A `RetractFact` in a non-owned layer: `NothingToRetract` unless the layer's log
    /// holds a live assertion of an equal value from the same source.
    fn layer_retract_fact(
        &self,
        layer: LayerName,
        hash: &ContentHash,
        fact: music_facts::OpenMusicValue,
        source: Option<FactSource>,
    ) -> LibraryResponse {
        if layer != LayerName::Recordings {
            return LibraryResponse::Error(unsupported_layer(layer));
        }
        let source = source.unwrap_or_else(|| self.user_source());
        retract_in(&self.recordings_log, hash.as_str(), fact, source)
    }

    /// A `GetFacts` of a non-owned layer: read from the layer's log by the key as given,
    /// through the projection's own `entity_facts`; no facts is `TrackNotFound`.
    fn layer_get_facts(&self, layer: LayerName, hash: &ContentHash) -> LibraryResponse {
        if layer != LayerName::Recordings {
            return LibraryResponse::Error(unsupported_layer(layer));
        }
        let log = self.recordings_log.lock().unwrap();
        let facts = entity_facts(log.iter().map(String::as_str), hash);
        if facts.is_empty() {
            LibraryResponse::Error(ProtocolError::TrackNotFound {
                hash: hash.as_str().to_owned(),
            })
        } else {
            LibraryResponse::Facts {
                hash: hash.clone(),
                facts,
            }
        }
    }

    /// A `GetServiceFacts`: the live service facts of `namespace` from the raw log of the
    /// layer (the owned one's service kinds, or the recordings layer's), through the
    /// projection's own `current_service_facts`. One path for every layer; only the log
    /// and the key differ, as in the real service.
    fn get_service_facts(
        &self,
        layer: LayerName,
        hash: &ContentHash,
        namespace: &str,
    ) -> LibraryResponse {
        let (key, log) = if layer.is_library() {
            match self.resolve_hash(hash) {
                Ok(full) => (full, &self.owned_service_log),
                Err(e) => return LibraryResponse::Error(e),
            }
        } else if layer == LayerName::Recordings {
            (hash.clone(), &self.recordings_log)
        } else {
            return LibraryResponse::Error(unsupported_layer(layer));
        };
        let log = log.lock().unwrap();
        let facts =
            library_projection::current_service_facts_of(key.as_str(), namespace, log.iter());
        LibraryResponse::ServiceFacts { hash: key, facts }
    }

    /// The service facts written about `subject` in the recordings layer, in order,
    /// each with the source that stated it.
    pub fn recordings_service_facts(&self, subject: &Subject) -> Vec<(ServiceValue, FactSource)> {
        let entity = subject.entity();
        self.recordings_log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|line| {
                serde_json::from_str::<Fact<ContentHash, ServiceValue, FactSource>>(line).ok()
            })
            .filter(|f| f.entity().as_str() == entity && f.operation() == Operation::Assert)
            .map(|f| (f.value().clone(), f.source().clone()))
            .collect()
    }

    /// The source the last `WriteFact` of `fact` for `hash` stated: `None` when no
    /// such write was received, `Some(None)` when it stated no source.
    pub fn written_source(
        &self,
        hash: &ContentHash,
        fact: &MusicValue,
    ) -> Option<Option<FactSource>> {
        self.written
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(h, f, _)| h == hash && f == fact)
            .map(|(_, _, source)| source.clone())
    }

    /// Create a new stub library service.
    ///
    /// Reads `facts.jsonl` from `metadata_dir` and builds an in-memory index.
    /// `_acid_socket` is accepted for API compatibility but ignored.
    ///
    /// Returns an `Arc`, like the real `library_service::LibraryService`, so a caller
    /// compiles unchanged against either.
    pub fn new(
        music_dir: PathBuf,
        metadata_dir: PathBuf,
        acid_socket: &str,
        version: ReleaseVersion,
    ) -> Result<Arc<Self>, ServiceError> {
        Self::build(music_dir, metadata_dir, acid_socket, version).map(Arc::new)
    }

    /// Same as [`new`](Self::new); the events socket is accepted for API
    /// compatibility with the real service and ignored.
    pub fn new_with_events(
        music_dir: PathBuf,
        metadata_dir: PathBuf,
        acid_socket: &str,
        _acid_events_socket: &str,
        version: ReleaseVersion,
    ) -> Result<Arc<Self>, ServiceError> {
        Self::new(music_dir, metadata_dir, acid_socket, version)
    }

    /// A stub for tests that need only the facts in `metadata_dir`: no music dir, no
    /// ACID, a fixed `0.0.0-stub` release version.
    pub fn from_metadata_dir(metadata_dir: PathBuf) -> Arc<Self> {
        Self::new(
            PathBuf::from("/nonexistent"),
            metadata_dir,
            "ipc:///dev/null",
            ReleaseVersion::new("0.0.0-stub").expect("non-empty"),
        )
        .expect("stub from metadata dir")
    }

    /// Number of indexed tracks (same accessor as the real service).
    pub fn tracks_count(&self) -> usize {
        self.tracks_count
    }

    /// Number of facts read at startup (same accessor as the real service).
    pub fn facts_count(&self) -> usize {
        self.facts_count
    }

    fn build(
        _music_dir: PathBuf,
        metadata_dir: PathBuf,
        _acid_socket: &str,
        version: ReleaseVersion,
    ) -> Result<Self, ServiceError> {
        use stainless_facts::FactStreamReader;

        let facts_path = metadata_dir.join("facts.jsonl");

        let mut facts = Vec::new();
        let mut facts_count = 0usize;

        if facts_path.exists() {
            // An unreadable file gives an empty service rather than an error.
            let reader: Vec<_> =
                match FactStreamReader::<ContentHash, MusicValue, FactSource>::open(&facts_path) {
                    Ok(reader) => reader.collect(),
                    Err(e) => {
                        tracing::warn!("Stub: failed to open facts file: {:?}", e);
                        Vec::new()
                    }
                };
            for fact_result in reader {
                facts_count += 1;
                match fact_result {
                    Ok(fact) => facts.push(fact),
                    Err(e) => tracing::warn!("Stub: failed to parse fact: {:?}", e),
                }
            }
        }

        // The real service's startup fold, then its plays.
        let last_stamp = facts.iter().map(|f| *f.timestamp()).max();
        let mut projection = project(facts);
        projection.lineage.apply_to(&mut projection.tracks);

        Ok(Self {
            last_stamp: Mutex::new(last_stamp),
            tracks_count: projection.tracks.len(),
            tracks: Mutex::new(projection.tracks),
            lineage: Mutex::new(projection.lineage),
            fact_index: Mutex::new(projection.fact_index),
            playlists: Mutex::new(Playlists::default()),
            written: Mutex::new(Vec::new()),
            recordings_log: Mutex::new(Vec::new()),
            owned_service_log: Mutex::new(Vec::new()),
            freed_files: Mutex::new(HashSet::new()),
            ingest_settings: Mutex::new(crate::ipc::IngestSettings::default()),
            facts_count,
            version,
            start_time: Instant::now(),
        })
    }

    /// Handle a single IPC request and return the response.
    pub fn handle_request(&self, request: LibraryRequest) -> LibraryResponse {
        match request {
            LibraryRequest::Ping => LibraryResponse::Pong,

            LibraryRequest::GetStatus => {
                let status = ServiceStatus {
                    version: self.version.as_str().to_string(),
                    tracks_indexed: self.tracks_count,
                    facts_count: self.facts_count,
                    inbox_queue_size: 0,
                    uptime_seconds: self.start_time.elapsed().as_secs(),
                    unparseable_lines: 0,
                    newer_kinds: 0,
                    conversions: Vec::new(),
                };
                LibraryResponse::Status(status)
            }

            LibraryRequest::ListTracks { limit } => LibraryResponse::Tracks(
                self.with_catalog(|tracks, covers| visible(tracks, covers, limit)),
            ),

            LibraryRequest::ListMarked { filter } => LibraryResponse::Tracks(
                self.with_catalog(|tracks, covers| marked(tracks, covers, &filter)),
            ),

            LibraryRequest::RecentPlays { limit, before } => {
                LibraryResponse::RecentPlays(self.with_lineage(|tracks, lineage| {
                    lineage.recent_plays(tracks, limit, before.as_ref())
                }))
            }

            LibraryRequest::GetTrack { hash } => match self.get_track(&hash) {
                Ok(track) => LibraryResponse::Track(Box::new(track)),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::GetFacts { hash, layer } if !layer.is_library() => {
                self.layer_get_facts(layer, &hash)
            }

            LibraryRequest::GetFacts { hash, .. } => match self.resolve_hash(&hash) {
                Ok(full_hash) => LibraryResponse::Facts {
                    hash: full_hash,
                    facts: vec![],
                },
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::GetServiceFacts {
                hash,
                namespace,
                layer,
            } => self.get_service_facts(layer, &hash, &namespace),

            LibraryRequest::Search { query } => {
                let results = self.search_tracks(&query);
                LibraryResponse::SearchResults(results)
            }

            LibraryRequest::GetFactValues { fact_type } => {
                let values = fact_values(&self.fact_index.lock().unwrap(), &fact_type);
                LibraryResponse::FactValues(values)
            }

            LibraryRequest::HasFact { fact_type, value } => {
                let fact_index = self.fact_index.lock().unwrap();
                let exists = fact_index
                    .get(&fact_type)
                    .is_some_and(|values| values.contains(&value));
                LibraryResponse::FactExists {
                    fact_type,
                    value,
                    exists,
                }
            }

            LibraryRequest::HasFacts { fact_type, values } => {
                let fact_index = self.fact_index.lock().unwrap();
                let existing = match fact_index.get(&fact_type) {
                    Some(indexed) => values.into_iter().filter(|v| indexed.contains(v)).collect(),
                    None => vec![],
                };
                LibraryResponse::FactsExist {
                    fact_type,
                    existing,
                }
            }

            // Playlists are kept in memory. List, get, new and replace mirror the
            // real service (list is sorted; replace creates a missing playlist).
            LibraryRequest::PlaylistList => LibraryResponse::PlaylistNames(self.playlist_names()),

            LibraryRequest::PlaylistSearch { query } => {
                let matcher = library_search::StringMatcher::new(&query);
                let mut names = self.playlist_names();
                names.retain(|n| matcher.matches(n.as_str()));
                LibraryResponse::PlaylistNames(names)
            }

            LibraryRequest::PlaylistGet { name } => self.with_playlist(&name, |entry, _| {
                LibraryResponse::PlaylistContent(entry.get().clone())
            }),

            // The catalogue `GetTrack` reads, so a batch answers as the lookups one by one.
            LibraryRequest::ResolveTracks { hashes } => self.with_catalog(|tracks, _| {
                match library_projection::resolve_tracks(tracks, &hashes) {
                    Ok(entries) => LibraryResponse::TracksResolved(entries),
                    Err(e) => LibraryResponse::Error(e),
                }
            }),

            LibraryRequest::PlaylistEntries { name } => {
                self.with_playlist(&name, |entry, tracks| {
                    LibraryResponse::PlaylistEntries(playlist_edit::entries(entry.get(), tracks))
                })
            }

            LibraryRequest::PlaylistSnapshot { name } => {
                self.with_playlist(&name, |entry, tracks| {
                    LibraryResponse::PlaylistSnapshot(playlist_edit::snapshot(entry.get(), tracks))
                })
            }

            LibraryRequest::PlaylistEdit { name, version, ops } => {
                self.with_playlist(&name, |entry, tracks| {
                    let covers = AlbumCovers::build(tracks);
                    match playlist_edit::plan_edit(entry.get(), &version, &ops, tracks, |t| {
                        track_info(t, &covers)
                    }) {
                        Ok(planned) => commit(entry, planned),
                        Err(e) => LibraryResponse::Error(e),
                    }
                })
            }

            LibraryRequest::PlaylistRevert {
                name,
                version,
                content: to,
            } => self.with_playlist(&name, |entry, tracks| {
                let planned = playlist_edit::plan_revert(entry.get(), &version, &to, tracks);
                commit(entry, planned)
            }),

            // Delete bins too (ADR-033 §3), and answers as it always did.
            LibraryRequest::PlaylistDelete { name, version } => {
                self.bin_at_version(&name, &version, |_| LibraryResponse::PlaylistDeleted)
            }

            LibraryRequest::PlaylistBin { name, version } => {
                self.bin_at_version(&name, &version, |id| LibraryResponse::PlaylistBinned { id })
            }

            LibraryRequest::PlaylistRestore { id, as_name } => {
                let mut guard = self.playlists.lock().unwrap();
                let playlists = &mut *guard;
                let Some(at) = playlists.bin.iter().position(|(held, _)| *held == id) else {
                    return bin_entry_not_found(&id);
                };
                let target = playlist_edit::restore_target(&id, as_name);
                if playlists.live.contains_key(target.as_str()) {
                    return LibraryResponse::Error(ProtocolError::PlaylistAlreadyExists {
                        name: target.to_string(),
                    });
                }
                let (_, content) = playlists.bin.remove(at);
                playlists.live.insert(target.as_str().to_string(), content);
                LibraryResponse::PlaylistRestored { name: target }
            }

            LibraryRequest::BinList => {
                let mut entries: Vec<_> = self
                    .playlists
                    .lock()
                    .unwrap()
                    .bin
                    .iter()
                    .map(|(id, content)| playlist_edit::bin_entry(id.clone(), content))
                    .collect();
                playlist_edit::sort_newest_first(&mut entries);
                LibraryResponse::BinEntries(entries)
            }

            LibraryRequest::BinPurge { id } => {
                let mut playlists = self.playlists.lock().unwrap();
                match playlists.bin.iter().position(|(held, _)| *held == id) {
                    Some(at) => {
                        playlists.bin.remove(at);
                        LibraryResponse::Pong
                    }
                    None => bin_entry_not_found(&id),
                }
            }

            LibraryRequest::BinEmpty => {
                self.playlists.lock().unwrap().bin.clear();
                LibraryResponse::Pong
            }

            LibraryRequest::PlaylistRemove { name } => {
                self.with_playlist_and_bin(&name, |entry, bin, _| {
                    match bin_playlist(bin, entry, &name) {
                        Ok(_) => LibraryResponse::Pong,
                        Err(e) => LibraryResponse::Error(e),
                    }
                })
            }

            LibraryRequest::PlaylistAppend { name, content } => {
                self.with_playlist(&name, |mut entry, _| {
                    let new_content = playlist_edit::appended(entry.get(), &content);
                    *entry.get_mut() = new_content.clone();
                    LibraryResponse::PlaylistContent(new_content)
                })
            }

            LibraryRequest::PlaylistRename { from, to } => {
                let mut playlists = self.playlists.lock().unwrap();
                let live = &mut playlists.live;
                if !live.contains_key(from.as_str()) {
                    return not_found(&from);
                }
                if live.contains_key(to.as_str()) {
                    return LibraryResponse::Error(ProtocolError::PlaylistAlreadyExists {
                        name: to.to_string(),
                    });
                }
                if let Some(content) = live.remove(from.as_str()) {
                    live.insert(to.as_str().to_string(), content);
                }
                LibraryResponse::Pong
            }

            LibraryRequest::PlaylistNew { name, content } => {
                let mut playlists = self.playlists.lock().unwrap();
                if playlists.live.contains_key(name.as_str()) {
                    LibraryResponse::Error(ProtocolError::PlaylistAlreadyExists {
                        name: name.to_string(),
                    })
                } else {
                    playlists
                        .live
                        .insert(name.as_str().to_string(), content.clone());
                    LibraryResponse::PlaylistContent(content)
                }
            }

            LibraryRequest::PlaylistReplace { name, content } => {
                self.playlists
                    .lock()
                    .unwrap()
                    .live
                    .insert(name.as_str().to_string(), content.clone());
                LibraryResponse::PlaylistContent(content)
            }

            // The stub holds no files, so every file is new (and a batch the real service
            // refuses is refused).
            LibraryRequest::KnownFiles { files } => {
                if files.is_empty() || files.len() > library_ipc_protocol::MAX_KNOWN_FILES {
                    LibraryResponse::Error(ProtocolError::InvalidRequest {
                        message: format!(
                            "KnownFiles takes 1 to {} files, got {}",
                            library_ipc_protocol::MAX_KNOWN_FILES,
                            files.len()
                        ),
                    })
                } else {
                    // The projection's own read, as the real service answers it.
                    let tracks = self.tracks.lock().unwrap();
                    LibraryResponse::KnownFilesResult(library_projection::known_files(
                        &tracks, &files,
                    ))
                }
            }

            // Stub no-ops for inbox/ingestion operations
            LibraryRequest::GetInboxQueue => LibraryResponse::InboxQueue(vec![]),

            LibraryRequest::IngestFile { .. }
            | LibraryRequest::DeleteInboxFile { .. }
            | LibraryRequest::IngestAll
            | LibraryRequest::IdentityBackfill(_)
            | LibraryRequest::PrioritiseIdentity { .. }
            | LibraryRequest::ReindexCovers => LibraryResponse::Error(ProtocolError::Internal {
                message: "ingestion not supported in stub".to_string(),
            }),

            // The stub ingests nothing, but keeps the setting as the real service does.
            LibraryRequest::GetIngestSettings => {
                LibraryResponse::IngestSettings(*self.ingest_settings.lock().unwrap())
            }
            LibraryRequest::SetIngestSettings { settings } => {
                *self.ingest_settings.lock().unwrap() = settings;
                LibraryResponse::IngestSettings(settings)
            }

            // The stub never runs a backfill, so there is nothing to report or cancel.
            LibraryRequest::GetIdentityBackfillStatus | LibraryRequest::CancelIdentityBackfill => {
                LibraryResponse::IdentityBackfillStatus(
                    library_ipc_protocol::IdentityBackfillStatus::Idle,
                )
            }

            // Server-side alias of WriteMark for old clients. They can't decode new
            // error variants, so a bad scope is an `Internal` error.
            LibraryRequest::WriteBookmark { hash, scope } => {
                match bookmark_scope_mark(scope.as_deref())
                    .and_then(|mark| self.write_mark(&hash, &mark))
                {
                    Ok(_) => LibraryResponse::BookmarkWritten,
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::WriteMark { hash, mark } => match self.write_mark(&hash, &mark) {
                Ok(outcome) => LibraryResponse::MarkWritten(outcome),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::UnmarkTrack { hash, mark } => match self.unmark(&hash, &mark) {
                Ok(outcome) => LibraryResponse::TrackUnmarked(outcome),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::SetUserGrid { hash, grid, expect } => {
                match self.set_user_grid(&hash, grid, expect) {
                    Ok(shown) => shown.into(),
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::EditUserCue {
                hash,
                edit,
                position_ms,
                seen,
            } => match self.edit_user_cue(&hash, edit, position_ms, seen) {
                Ok(shown) => shown.into(),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::StepUserGrid {
                hash,
                step,
                expect,
                seen,
                sections,
            } => match self.step_user_grid(&hash, step, expect, seen, &sections) {
                Ok(shown) => shown.into(),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::EditSections {
                hash,
                edit,
                expect,
                sections,
            } => match self.edit_sections(&hash, edit, expect, &sections) {
                Ok(shown) => shown.into(),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::AdoptCues { hash, seen } => match self.adopt_cues(&hash, seen) {
                Ok(shown) => shown.into(),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::RevertCues { hash, seen } => match self.revert_cues(&hash, seen) {
                Ok(shown) => shown.into(),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::WriteSubjectFacts {
                layer,
                subject,
                facts,
                source,
            } => self.write_subject_facts(layer, subject, facts, source),

            LibraryRequest::ListRecordings => LibraryResponse::Recordings {
                recordings: self.recordings_projection().recordings(),
            },

            LibraryRequest::ListBinnedRecordings => LibraryResponse::Recordings {
                recordings: self.recordings_projection().binned_recordings(),
            },

            LibraryRequest::GetRecording { id } => {
                match self.recordings_projection().recording(&id) {
                    Some(recording) => LibraryResponse::Recording { recording },
                    None => LibraryResponse::Error(ProtocolError::RecordingNotFound { id }),
                }
            }

            LibraryRequest::ListTakes { device } => LibraryResponse::Takes {
                takes: self.recordings_projection().takes(device.as_ref()),
            },

            LibraryRequest::WriteFact {
                hash,
                fact,
                source,
                layer,
            } if !layer.is_library() => match admitted(layer, fact) {
                Ok(fact) => self.layer_write_fact(layer, &hash, fact, source),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::RetractFact {
                hash,
                fact,
                source,
                layer,
            } if !layer.is_library() => match admitted(layer, fact) {
                Ok(fact) => self.layer_retract_fact(layer, &hash, fact, source),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::WriteFact {
                hash, fact, source, ..
            } => {
                let fact = match admitted(LayerName::Library, fact) {
                    Ok(fact) => fact,
                    Err(e) => return LibraryResponse::Error(e),
                };
                // Like the real service, a write names a track that exists.
                let entity = match self.resolve_hash(&hash) {
                    Ok(h) => h,
                    Err(e) => return LibraryResponse::Error(e),
                };
                let fact = match fact {
                    music_facts::OpenMusicValue::Known(value) => value,
                    // A service kind is kept as the raw line it is, not projected.
                    service => {
                        let source = source.unwrap_or_else(|| self.user_source());
                        return assert_in(
                            &self.owned_service_log,
                            entity.as_str(),
                            service,
                            source,
                        );
                    }
                };
                self.written
                    .lock()
                    .unwrap()
                    .push((hash, fact.clone(), source.clone()));
                let source = source.unwrap_or_else(|| self.user_source());
                self.project(&entity, fact, source, Operation::Assert);
                tracing::debug!(hash = %entity.as_str(), "Stub: WriteFact stored");
                LibraryResponse::FactWritten
            }

            LibraryRequest::RetractFact {
                hash, fact, source, ..
            } => {
                let fact = match admitted(LayerName::Library, fact) {
                    Ok(fact) => fact,
                    Err(e) => return LibraryResponse::Error(e),
                };
                let full_hash = match self.resolve_hash(&hash) {
                    Ok(h) => h,
                    Err(e) => return LibraryResponse::Error(e),
                };
                let source = source.unwrap_or_else(|| self.user_source());
                let fact = match fact {
                    music_facts::OpenMusicValue::Known(value) => value,
                    service => {
                        return retract_in(
                            &self.owned_service_log,
                            full_hash.as_str(),
                            service,
                            source,
                        );
                    }
                };
                let live = self
                    .tracks
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|t| t.content_hash == full_hash && t.is_live_from(&fact, &source));
                if !live {
                    return LibraryResponse::NothingToRetract;
                }
                self.project(&full_hash, fact, source, Operation::Retract);
                LibraryResponse::FactRetracted
            }

            LibraryRequest::RetractSourceFacts { .. } => LibraryResponse::SourceFactsRetracted,

            LibraryRequest::GetAlbumTitleByItemId { .. } => {
                LibraryResponse::AlbumTitleByItemId(None)
            }

            LibraryRequest::GetTrackCountForItemId { .. } => {
                // Stub: always returns 0 (no real facts file scanning)
                LibraryResponse::TrackCountForItemId(0)
            }

            // Track lifecycle — stub implementations
            // Like the real service: assert `Deleted`, and retract the current one.
            LibraryRequest::TrackDelete { hash } => match self.resolve_hash(&hash) {
                Ok(full_hash) => {
                    // Idempotent, as in the real service: a track already in the bin is left alone.
                    let binned = self
                        .tracks
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|t| t.content_hash == full_hash && t.in_bin());
                    if !binned {
                        let fact = MusicValue::Deleted {
                            timestamp: chrono::Utc::now(),
                        };
                        self.project(&full_hash, fact, self.user_source(), Operation::Assert);
                    }
                    LibraryResponse::TrackDeleted
                }
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::TrackBinList => self.track_bin_list(),
            LibraryRequest::TrackPurge { hash } => match self.purge_track(&hash) {
                Ok(purged) => LibraryResponse::TrackPurged { totals: purged.0 },
                Err(e) => LibraryResponse::Error(e),
            },
            LibraryRequest::TrackBinEmpty => self.track_bin_empty(),

            LibraryRequest::TrackRestore { hash } => {
                let full_hash = match self.resolve_hash(&hash) {
                    Ok(h) => h,
                    Err(e) => return LibraryResponse::Error(e),
                };
                // the projection's one decision, as in the real service
                let plan = {
                    let tracks = self.tracks.lock().unwrap();
                    tracks
                        .iter()
                        .find(|t| t.content_hash == full_hash)
                        .map(|t| t.restore_plan())
                };
                let timestamp = match plan {
                    Some(Ok(ts)) => ts,
                    Some(Err(e)) => return LibraryResponse::Error(e),
                    None => {
                        return LibraryResponse::Error(ProtocolError::TrackNotFound {
                            hash: full_hash.as_str().to_owned(),
                        })
                    }
                };
                let fact = MusicValue::Deleted { timestamp };
                self.project(&full_hash, fact, self.user_source(), Operation::Retract);
                LibraryResponse::TrackRestored
            }

            LibraryRequest::TrackReplace { .. } => {
                LibraryResponse::Error(ProtocolError::Internal {
                    message: "TrackReplace not supported in stub".to_string(),
                })
            }

            // The stub holds no identity facts, so a scan finds no duplicates (and
            // `apply` has nothing to do); merging is unsupported like replace.
            LibraryRequest::DedupScan { apply } => {
                LibraryResponse::DedupScan(library_ipc_protocol::DedupScanReport {
                    groups: vec![],
                    applied: apply.then(library_ipc_protocol::DedupApplyReport::default),
                    unfinished: vec![],
                })
            }

            LibraryRequest::DedupMerge { .. } => LibraryResponse::Error(ProtocolError::Internal {
                message: "DedupMerge not supported in stub".to_string(),
            }),

            // The stub archives nothing: the listing is empty and emptying is a no-op.
            LibraryRequest::ArchiveList => {
                LibraryResponse::ArchiveListing(library_ipc_protocol::ArchiveListing::default())
            }

            LibraryRequest::ArchiveEmpty { .. } => {
                LibraryResponse::ArchiveEmptied(library_ipc_protocol::ArchiveEmptyReport::default())
            }

            // The stub holds no cover store, so a sweep finds nothing.
            LibraryRequest::CoverSweep { apply } => {
                LibraryResponse::CoverSweep(library_ipc_protocol::CoverSweepReport {
                    applied: apply,
                    outcome: library_ipc_protocol::CoverSweepOutcome::Swept(Default::default()),
                })
            }

            LibraryRequest::TrackOrphans => {
                let tracks = self.tracks.lock().unwrap();
                let orphans: Vec<OrphanInfo> = tracks
                    .iter()
                    .filter(|t| t.is_hidden())
                    .map(|t| {
                        let reason = if let Some(dt) = t.deleted_at {
                            OrphanReason::Deleted {
                                timestamp: dt.to_rfc3339(),
                            }
                        } else {
                            OrphanReason::Deleted {
                                timestamp: "unknown".to_string(),
                            }
                        };
                        OrphanInfo {
                            content_hash: t.content_hash.clone(),
                            artist: t.artist.clone(),
                            title: t.title.clone(),
                            reason,
                        }
                    })
                    .collect();
                LibraryResponse::OrphansList(orphans)
            }
        }
    }

    /// The size of the stored file of `track` as the stub keeps it: the track's
    /// `FileSizeBytes` fact, until a purge has deleted the (virtual) file. A track with no
    /// such fact has no file.
    fn stored_bytes(&self, track: &IndexedTrackInfo) -> u64 {
        if self
            .freed_files
            .lock()
            .unwrap()
            .contains(track.content_hash.as_str())
        {
            return 0;
        }
        track
            .provenance
            .iter()
            .rev()
            .find_map(|(v, _)| match v {
                MusicValue::FileSizeBytes(size) => Some(size.bytes()),
                _ => None,
            })
            .unwrap_or(0)
    }

    /// `TrackBinList`, from the projection's own `binned_tracks`, as the real service does.
    fn track_bin_list(&self) -> LibraryResponse {
        let texts: Vec<String> = {
            let playlists = self.playlists.lock().unwrap();
            playlists.live.values().cloned().collect()
        };
        let tracks = self.tracks.lock().unwrap();
        let rows = library_projection::binned_tracks(&tracks)
            .into_iter()
            .map(|track| {
                let refs = library_projection::playlist_refs(
                    &tracks,
                    texts.iter().map(String::as_str),
                    &track.content_hash,
                );
                library_projection::binned_row(track, self.stored_bytes(track), refs)
            })
            .collect();
        LibraryResponse::BinnedTracks(rows)
    }

    /// Purge one binned track like the real service: tombstone first, then the (virtual)
    /// file. Answers the totals and whether anything was done.
    fn purge_track(&self, hash: &ContentHash) -> Result<(BinTotals, bool), ProtocolError> {
        let full = self.resolve_hash(hash)?;
        let (binned, purged, bytes) = {
            let tracks = self.tracks.lock().unwrap();
            let track = tracks
                .iter()
                .find(|t| t.content_hash == full)
                .expect("resolved above");
            (track.in_bin(), track.is_purged(), self.stored_bytes(track))
        };
        if !binned {
            return Err(ProtocolError::TrackNotBinned {
                hash: full.as_str().to_owned(),
            });
        }
        if !purged {
            let fact = MusicValue::Purged {
                timestamp: chrono::Utc::now(),
            };
            self.project(&full, fact, self.user_source(), Operation::Assert);
        }
        let mut totals = BinTotals::none();
        if bytes > 0 {
            self.freed_files
                .lock()
                .unwrap()
                .insert(full.as_str().to_owned());
            totals.freed = ByteSize::new(bytes);
            totals.deleted = 1;
        }
        Ok((totals, !purged || bytes > 0))
    }

    /// `TrackBinEmpty`: every binned track, and every half-done purge.
    fn track_bin_empty(&self) -> LibraryResponse {
        let hashes: Vec<ContentHash> = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.in_bin())
            .map(|t| t.content_hash.clone())
            .collect();
        let mut tracks = 0;
        let mut totals = BinTotals::none();
        for hash in hashes {
            match self.purge_track(&hash) {
                Ok((done, worked)) => {
                    totals.add(done);
                    tracks += usize::from(worked);
                }
                Err(e) => return LibraryResponse::Error(e),
            }
        }
        LibraryResponse::TrackBinEmptied { tracks, totals }
    }

    /// What the stub's own writes state as their source when they state none: the
    /// user, like the real service's `user_default`.
    fn user_source(&self) -> FactSource {
        FactSource::new("mdma", self.version.as_str(), "User")
    }

    /// Run a read over the track index and its album covers, which the projection's
    /// read side needs (rebuilt per read: the stub is small). The lineage is applied
    /// first, as the node does before every such read (ADR-030 §1.3), so a `Replaces`
    /// or a cover written after startup takes effect.
    fn with_catalog<R>(&self, read: impl FnOnce(&[IndexedTrackInfo], &AlbumCovers) -> R) -> R {
        let mut tracks = self.tracks.lock().unwrap();
        self.lineage.lock().unwrap().apply_to(&mut tracks);
        read(&tracks, &AlbumCovers::build(&tracks))
    }

    /// Run a read over the track index and the lineage, taking the locks in their order
    /// (`tracks` -> `lineage`), as the real service does. Plays are read from the lineage
    /// itself, so there is nothing to apply first.
    fn with_lineage<R>(&self, read: impl FnOnce(&[IndexedTrackInfo], &LineageLog) -> R) -> R {
        let tracks = self.tracks.lock().unwrap();
        let lineage = self.lineage.lock().unwrap();
        read(&tracks, &lineage)
    }

    /// Project a write: build the fact and apply it with the projection's own
    /// `apply_fact`, as the real service projects what it wrote.
    fn project(
        &self,
        entity: &ContentHash,
        value: MusicValue,
        source: FactSource,
        operation: Operation,
    ) {
        self.project_batch(entity, vec![(value, source, operation)]);
    }

    /// Project one batch of facts of an entity, all stamped once, after the last stamp, as the
    /// ACID store stamps a batch (ADR-001 amendment (b)): the history of the user's editor
    /// reads one batch as one state.
    fn project_batch(&self, entity: &ContentHash, batch: Vec<(MusicValue, FactSource, Operation)>) {
        let mut tracks = self.tracks.lock().unwrap();
        let at = {
            let mut last = self.last_stamp.lock().unwrap();
            let at = acid_protocol::next_stamp(*last, chrono::Utc::now()).at;
            *last = Some(at);
            at
        };
        for (value, source, operation) in batch {
            let fact = Fact::new(entity.clone(), value, at, source, operation);
            self.lineage.lock().unwrap().record(&fact);
            let mut positions: HashMap<String, usize> = tracks
                .iter()
                .enumerate()
                .map(|(i, t)| (t.content_hash.as_str().to_owned(), i))
                .collect();
            apply_fact(
                &mut tracks,
                &mut positions,
                &mut self.fact_index.lock().unwrap(),
                &fact,
            );
        }
        // The real service's sweep after a catch-up: what no assertion holds is gone.
        retain_live(&mut tracks);
    }

    /// Apply `mark` to a track unless the track already carries it live; then
    /// nothing is written and the original time is kept.
    fn write_mark(&self, hash: &ContentHash, mark: &Mark) -> Result<MarkWrite, ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        let already_live = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.content_hash == full_hash)
            .is_some_and(|t| t.live_marks(mark).next().is_some());
        if already_live {
            return Ok(MarkWrite::AlreadyLive);
        }
        self.project(
            &full_hash,
            mark.fact_value(chrono::Utc::now()),
            self.user_source(),
            Operation::Assert,
        );
        Ok(MarkWrite::Written)
    }

    /// Retract every live assertion of `mark` on a track: one retract per (value,
    /// source identity), like the real service. `count` is the number of retracts.
    fn unmark(&self, hash: &ContentHash, mark: &Mark) -> Result<Unmark, ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        let live = {
            let tracks = self.tracks.lock().unwrap();
            let track = tracks
                .iter()
                .find(|t| t.content_hash == full_hash)
                .ok_or_else(|| ProtocolError::TrackNotFound {
                    hash: hash.as_str().to_owned(),
                })?;
            distinct_retractions(track.live_marks(mark).cloned())
        };
        let Some(count) = NonZeroUsize::new(live.len()) else {
            return Ok(Unmark::NotLive);
        };
        for (value, source) in live {
            self.project(&full_hash, value, source, Operation::Retract);
        }
        Ok(Unmark::Retracted { count })
    }

    /// The user's grid edit: the projection's plan (`plan_user_grid`), written as the real
    /// service writes it (assert the new grid, then retract the user's old ones).
    fn set_user_grid(
        &self,
        hash: &ContentHash,
        grid: Option<music_facts::BeatGrid>,
        expect: Option<music_facts::BeatGrid>,
    ) -> Result<library_projection::ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_user_grid(grid, expect))
    }

    /// An undo or redo of the user's grid (ADR-059 §6): the projection's plan
    /// (`plan_grid_step`), written like any edit.
    fn step_user_grid(
        &self,
        hash: &ContentHash,
        step: library_ipc_protocol::GridStep,
        expect: Option<music_facts::BeatGrid>,
        seen: Vec<library_ipc_protocol::CueInfo>,
        sections: &library_ipc_protocol::PhraseStarts,
    ) -> Result<library_projection::ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| {
            t.plan_grid_step(step, expect, seen, sections, chrono::Utc::now())
        })
    }

    /// The user's edit of their phrase sections (#305): the projection's plan
    /// (`plan_section_tail`), written like any edit.
    fn edit_sections(
        &self,
        hash: &ContentHash,
        edit: library_ipc_protocol::SectionEdit,
        expect: Option<music_facts::BeatGrid>,
        sections: &library_ipc_protocol::PhraseStarts,
    ) -> Result<library_projection::ShownGrid, ProtocolError> {
        let library_ipc_protocol::SectionEdit::Tail { position_ms, bars } = edit;
        self.write_user_edit(hash, |t| {
            t.plan_section_tail(position_ms, bars, expect, sections)
        })
    }

    /// The user's cue edit (a hot or memory cue, or a delete) on a beat: the projection's plan
    /// (`plan_user_cue`), written like any edit.
    fn edit_user_cue(
        &self,
        hash: &ContentHash,
        edit: library_ipc_protocol::CueEdit,
        position_ms: u32,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<library_projection::ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_user_cue(edit, position_ms, seen))
    }

    /// The user's adoption of the cues that show (#250 C4): the projection's plan
    /// (`plan_cue_adoption`), written like any edit.
    fn adopt_cues(
        &self,
        hash: &ContentHash,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<library_projection::ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_cue_adoption(seen, chrono::Utc::now()))
    }

    /// The revert of an adoption (#250 C4): the projection's plan (`plan_cue_revert`), written
    /// like any edit.
    fn revert_cues(
        &self,
        hash: &ContentHash,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> Result<library_projection::ShownGrid, ProtocolError> {
        self.write_user_edit(hash, |t| t.plan_cue_revert(seen))
    }

    /// Write what `plan` decides, as the real service writes it: the facts asserted, then the
    /// ones retracted, then the mark of a step (ADR-059 §6); and answer what shows after.
    fn write_user_edit(
        &self,
        hash: &ContentHash,
        plan: impl FnOnce(&IndexedTrackInfo) -> Result<library_projection::UserEdit, ProtocolError>,
    ) -> Result<library_projection::ShownGrid, ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        let library_projection::UserEdit {
            assert,
            retract,
            mark,
        } = self.with_track(&full_hash, plan)??;
        // Three batches, as the real service writes them: each is stamped once.
        for (values, op) in [
            (assert, Operation::Assert),
            (retract, Operation::Retract),
            (mark.into_iter().collect::<Vec<_>>(), Operation::Assert),
        ] {
            if !values.is_empty() {
                let batch = values
                    .into_iter()
                    .map(|v| (v, self.user_source(), op))
                    .collect();
                self.project_batch(&full_hash, batch);
            }
        }
        self.with_track(&full_hash, |t| t.shown_grid_and_cues())
    }

    fn with_track<R>(
        &self,
        hash: &ContentHash,
        read: impl FnOnce(&IndexedTrackInfo) -> R,
    ) -> Result<R, ProtocolError> {
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.content_hash == *hash)
            .map(read)
            .ok_or_else(|| ProtocolError::TrackNotFound {
                hash: hash.as_str().to_owned(),
            })
    }

    /// Resolve a partial hash to a full hash (the real service's `resolve_prefix`).
    fn resolve_hash(&self, partial: &ContentHash) -> Result<ContentHash, ProtocolError> {
        let tracks = self.tracks.lock().unwrap();
        resolve_prefix(&tracks, partial.as_str())
            .map(|track| track.content_hash.clone())
            .map_err(|unresolved| unresolved_error(partial.as_str(), unresolved))
    }

    /// Look up a track by content hash (supports partial hashes).
    /// Returns TrackNotFound for hidden (deleted/superseded) tracks.
    fn get_track(&self, hash: &ContentHash) -> Result<TrackInfo, ProtocolError> {
        self.with_catalog(|tracks, covers| {
            resolve_visible(tracks, hash.as_str())
                .map(|track| track_info(track, covers))
                .map_err(|unresolved| unresolved_error(hash.as_str(), unresolved))
        })
    }

    /// Search tracks against a `TrackQuery` (hidden tracks excluded).
    fn search_tracks(&self, query: &TrackQuery) -> Vec<TrackInfo> {
        self.with_catalog(|tracks, covers| search(tracks, covers, query))
    }
}

/// Run the IPC server loop, handling requests until the socket closes.
///
/// This is a free function in `pub mod service` so the harness can call
/// `library_service::service::run_ipc_server(...)` identically to the real crate.
pub fn run_ipc_server(svc: Arc<LibraryService>, address: &str) -> Result<(), ServiceError> {
    serve(svc, &IpcServer::bind(address)?);
    Ok(())
}

/// Bind `address`, then serve it on a thread of its own.
///
/// The socket is listening when this returns, so a client that dials after it
/// finds the listener: tests need no sleep to wait for the bind, and a bind
/// failure is reported here instead of vanishing on the thread.
pub fn spawn_ipc_server(
    svc: Arc<LibraryService>,
    address: &str,
) -> Result<std::thread::JoinHandle<()>, ServiceError> {
    let server = IpcServer::bind(address)?;
    Ok(std::thread::spawn(move || {
        serve(svc, &server);
    }))
}

/// Serve requests on an already bound `server` until the socket closes.
fn serve(svc: Arc<LibraryService>, server: &IpcServer) {
    loop {
        match server.recv_raw() {
            Ok(msg) => {
                let response = match parse_request(&msg) {
                    Ok(request) => svc.handle_request(request),
                    Err(e) => {
                        tracing::warn!(error = %e, "Stub: rejected unparsable request");
                        LibraryResponse::Error(e)
                    }
                };
                if let Err(e) = server.send(&response) {
                    tracing::error!(error = %e, "Stub: failed to send response");
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "Stub: recv error, shutting down");
                break;
            }
        }
    }
}

/// The stub has no ACID stream to follow; present so callers of the real
/// `library_service::service::spawn_fact_subscriber` compile unchanged.
pub fn spawn_fact_subscriber(_service: Arc<LibraryService>) {}

fn not_found(name: &PlaylistName) -> LibraryResponse {
    LibraryResponse::Error(ProtocolError::PlaylistNotFound {
        name: name.to_string(),
    })
}

fn bin_entry_not_found(id: &BinId) -> LibraryResponse {
    LibraryResponse::Error(ProtocolError::BinEntryNotFound { id: id.to_string() })
}

/// Store what `planned` says to write, and answer its outcome.
fn commit(
    entry: OccupiedEntry<'_, String, String>,
    planned: playlist_edit::Planned,
) -> LibraryResponse {
    let (write, outcome) = planned.into_parts();
    if let Some(bytes) = write {
        *entry.into_mut() = bytes;
    }
    LibraryResponse::PlaylistEdited(outcome)
}

/// Move the playlist of `entry` into `bin` and answer its id.
fn bin_playlist(
    bin: &mut Vec<(BinId, String)>,
    entry: OccupiedEntry<'_, String, String>,
    name: &PlaylistName,
) -> Result<BinId, ProtocolError> {
    let id = playlist_edit::fresh_bin_id(name, std::time::SystemTime::now(), |id| {
        bin.iter().any(|(held, _)| held == id)
    })
    .map_err(playlist_edit::bin_id_error)?;
    bin.push((id.clone(), entry.remove()));
    Ok(id)
}

impl LibraryService {
    /// Move playlist `name` to the bin if it is still at `version` and answer
    /// `done` with its id; a stale `version` answers `PlaylistDeleteConflict`.
    fn bin_at_version(
        &self,
        name: &PlaylistName,
        version: &PlaylistVersion,
        done: impl FnOnce(BinId) -> LibraryResponse,
    ) -> LibraryResponse {
        self.with_playlist_and_bin(name, |entry, bin, tracks| match playlist_edit::plan_delete(
            entry.get(),
            version,
            tracks,
        ) {
            Ok(()) => match bin_playlist(bin, entry, name) {
                Ok(id) => done(id),
                Err(e) => LibraryResponse::Error(e),
            },
            Err(current) => LibraryResponse::PlaylistDeleteConflict { current },
        })
    }

    /// Run `f` on the entry of playlist `name` (read, change or remove it) and on
    /// the tracks, under the playlists lock and then the tracks lock (the lock
    /// order). A missing playlist is `PlaylistNotFound`.
    fn with_playlist(
        &self,
        name: &PlaylistName,
        f: impl FnOnce(OccupiedEntry<'_, String, String>, &[IndexedTrackInfo]) -> LibraryResponse,
    ) -> LibraryResponse {
        self.with_playlist_and_bin(name, |entry, _, tracks| f(entry, tracks))
    }

    /// `with_playlist`, for `f` that also moves playlists in or out of the bin.
    fn with_playlist_and_bin(
        &self,
        name: &PlaylistName,
        f: impl FnOnce(
            OccupiedEntry<'_, String, String>,
            &mut Vec<(BinId, String)>,
            &[IndexedTrackInfo],
        ) -> LibraryResponse,
    ) -> LibraryResponse {
        let mut guard = self.playlists.lock().unwrap();
        let playlists = &mut *guard;
        let Entry::Occupied(entry) = playlists.live.entry(name.as_str().to_string()) else {
            return not_found(name);
        };
        let tracks = self.tracks.lock().unwrap();
        f(entry, &mut playlists.bin, &tracks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{
        CanonicalHash, EntryError, MarkFilter, PlayCursor, PlaylistEntry, RecentPlay, UnixMillis,
    };

    fn empty_service() -> Arc<LibraryService> {
        LibraryService::from_metadata_dir(PathBuf::from("/nonexistent"))
    }

    /// Send `payload` on `req` and decode the reply (2s timeout).
    fn exchange(req: &nng::Socket, payload: &[u8]) -> LibraryResponse {
        req.send(nng::Message::from(payload))
            .map_err(|(_, e)| e)
            .expect("send");
        let reply = req.recv().expect("a reply within the timeout");
        serde_json::from_slice(&reply).expect("reply is a LibraryResponse")
    }

    #[test]
    fn the_ingest_settings_default_to_as_uploaded_and_keep_what_is_set() {
        use crate::ipc::{IngestSettings, LosslessStorage};
        let svc = empty_service();
        let read =
            |svc: &LibraryService| match svc.handle_request(LibraryRequest::GetIngestSettings) {
                LibraryResponse::IngestSettings(s) => s.lossless_storage,
                other => panic!("{other:?}"),
            };
        assert_eq!(read(&svc), LosslessStorage::AsUploaded);
        let settings = IngestSettings {
            lossless_storage: LosslessStorage::Flac,
        };
        assert!(matches!(
            svc.handle_request(LibraryRequest::SetIngestSettings { settings }),
            LibraryResponse::IngestSettings(kept) if kept == settings
        ));
        assert_eq!(read(&svc), LosslessStorage::Flac);
    }

    #[test]
    fn known_files_answers_new_for_each_file_and_refuses_a_batch_the_real_service_would() {
        use library_ipc_protocol::{FileIdentity, FileMatch, MAX_KNOWN_FILES};
        let svc = empty_service();
        let files = |n: usize| -> Vec<FileIdentity> {
            (0..n)
                .map(|i| FileIdentity {
                    content: ContentHash::new(format!("sha256:{i}")),
                    audio: None,
                    pcm: None,
                })
                .collect()
        };
        match svc.handle_request(LibraryRequest::KnownFiles { files: files(3) }) {
            LibraryResponse::KnownFilesResult(m) => assert_eq!(m, vec![FileMatch::New; 3]),
            other => panic!("expected an answer, got {other:?}"),
        }
        for n in [0, MAX_KNOWN_FILES + 1] {
            match svc.handle_request(LibraryRequest::KnownFiles { files: files(n) }) {
                LibraryResponse::Error(ProtocolError::InvalidRequest { message }) => {
                    assert!(message.contains("1 to 1000 files"), "{message}")
                }
                other => panic!("expected a refusal for {n}, got {other:?}"),
            }
        }
    }

    #[test]
    fn unparsable_request_gets_an_error_reply_and_the_server_keeps_serving() {
        use nng::options::{Options, RecvTimeout};
        let address = nng_transport::unique_inproc("stub-invalid-request");
        let svc = empty_service();
        spawn_ipc_server(svc, &address).expect("bind the stub server");

        let req = nng::Socket::new(nng::Protocol::Req0).expect("req socket");
        req.set_opt::<RecvTimeout>(Some(std::time::Duration::from_secs(2)))
            .expect("timeout");
        req.dial(&address).expect("dial the bound stub server");

        match exchange(&req, b"not json") {
            LibraryResponse::Error(ProtocolError::InvalidRequest { .. }) => {}
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
        match exchange(&req, br#"{"type":"Ping"}"#) {
            LibraryResponse::Pong => {}
            other => panic!("expected Pong after garbage, got {other:?}"),
        }
    }

    fn name(s: &str) -> PlaylistName {
        PlaylistName::new(s).expect("valid name")
    }

    fn list(svc: &LibraryService) -> Vec<String> {
        match svc.handle_request(LibraryRequest::PlaylistList) {
            LibraryResponse::PlaylistNames(names) => {
                names.iter().map(|n| n.as_str().to_string()).collect()
            }
            other => panic!("expected PlaylistNames, got {other:?}"),
        }
    }

    fn search_playlists(svc: &LibraryService, text: &str) -> Vec<String> {
        let query = library_search::parse_string_query(text);
        match svc.handle_request(LibraryRequest::PlaylistSearch { query }) {
            LibraryResponse::PlaylistNames(names) => {
                names.iter().map(|n| n.as_str().to_string()).collect()
            }
            other => panic!("expected PlaylistNames, got {other:?}"),
        }
    }

    #[test]
    fn playlist_search_uses_the_library_text_rules() {
        let svc = empty_service();
        for n in ["Carbon-Based-Lifeforms", "warmup"] {
            svc.handle_request(LibraryRequest::PlaylistNew {
                name: name(n),
                content: String::new(),
            });
        }
        // Upper case is an initialism; lower case is a plain "contains".
        assert_eq!(search_playlists(&svc, "CBL"), ["Carbon-Based-Lifeforms"]);
        assert!(search_playlists(&svc, "cbl").is_empty());
        assert_eq!(search_playlists(&svc, "warm"), ["warmup"]);
    }

    fn service_with_tracks(hashes: &[&str]) -> Arc<LibraryService> {
        let svc = empty_service();
        svc.tracks.lock().unwrap().extend(
            hashes
                .iter()
                .map(|h| IndexedTrackInfo::new_empty((*h).to_owned())),
        );
        svc
    }

    /// The content hashes of a `Tracks` response, sorted.
    fn sorted_hashes(resp: LibraryResponse) -> Vec<String> {
        match resp {
            LibraryResponse::Tracks(tracks) => {
                let mut hashes: Vec<String> = tracks
                    .iter()
                    .map(|t| t.content_hash.as_str().to_owned())
                    .collect();
                hashes.sort();
                hashes
            }
            other => panic!("expected Tracks, got {other:?}"),
        }
    }

    /// A service of tracks `hashes` whose lineage holds a start of each `(hash, second)`.
    fn service_with_plays(hashes: &[&str], plays: &[(&str, i64)]) -> Arc<LibraryService> {
        let svc = service_with_tracks(hashes);
        for (hash, second) in plays {
            let fact = Fact::new(
                ContentHash::new(*hash),
                MusicValue::TrackStarted(music_facts::StartReason::OnRequest),
                chrono::DateTime::from_timestamp(*second, 0).unwrap(),
                FactSource::new("playback", "1.0.0", "Unknown"),
                Operation::Assert,
            );
            svc.lineage.lock().unwrap().record(&fact);
        }
        svc
    }

    fn recent_page(
        svc: &LibraryService,
        limit: usize,
        before: Option<PlayCursor>,
    ) -> Vec<RecentPlay> {
        match svc.handle_request(LibraryRequest::RecentPlays { limit, before }) {
            LibraryResponse::RecentPlays(plays) => plays,
            other => panic!("expected RecentPlays, got {other:?}"),
        }
    }

    /// The hash and second of each play of a page.
    fn shown(plays: &[RecentPlay]) -> Vec<(String, i64)> {
        plays
            .iter()
            .map(|p| (p.hash.as_str().to_owned(), p.at_ms.get() / 1000))
            .collect()
    }

    fn recent_plays(
        svc: &LibraryService,
        limit: usize,
        before: Option<PlayCursor>,
    ) -> Vec<(String, i64)> {
        shown(&recent_page(svc, limit, before))
    }

    fn cursor(hash: &str, second: i64) -> PlayCursor {
        PlayCursor {
            at_ms: UnixMillis::new(second * 1000),
            hash: ContentHash::new(hash),
        }
    }

    #[test]
    fn recent_plays_are_newest_first_and_page_by_the_cursor() {
        let svc = service_with_plays(
            &["sha256:aaaa", "sha256:bbbb"],
            &[
                ("sha256:aaaa", 100),
                ("sha256:bbbb", 200),
                ("sha256:aaaa", 300),
                ("sha256:bbbb", 400),
            ],
        );
        let pair = |h: &str, s| (h.to_owned(), s);
        assert_eq!(
            recent_plays(&svc, 10, None),
            [
                pair("sha256:bbbb", 400),
                pair("sha256:aaaa", 300),
                pair("sha256:bbbb", 200),
                pair("sha256:aaaa", 100)
            ]
        );
        assert_eq!(
            recent_plays(&svc, 2, None).len(),
            2,
            "limit cuts the oldest"
        );
        assert_eq!(
            recent_plays(&svc, 2, Some(cursor("sha256:aaaa", 300))),
            [pair("sha256:bbbb", 200), pair("sha256:aaaa", 100)],
            "the cursor's own play is not repeated"
        );
        assert!(recent_plays(&svc, 2, Some(cursor("sha256:aaaa", 100))).is_empty());
        assert!(recent_plays(&svc, 0, None).is_empty());
    }

    #[test]
    fn plays_at_one_instant_are_ordered_by_hash_and_none_is_lost_between_pages() {
        let svc = service_with_plays(
            &["sha256:aaaa", "sha256:bbbb", "sha256:cccc"],
            &[
                ("sha256:cccc", 300),
                ("sha256:aaaa", 300),
                ("sha256:bbbb", 300),
                ("sha256:aaaa", 100),
            ],
        );
        let whole = recent_plays(&svc, 10, None);
        let pair = |h: &str, s| (h.to_owned(), s);
        assert_eq!(
            whole,
            [
                pair("sha256:aaaa", 300),
                pair("sha256:bbbb", 300),
                pair("sha256:cccc", 300),
                pair("sha256:aaaa", 100)
            ]
        );
        let mut walked = Vec::new();
        let mut before = None;
        loop {
            let page = recent_page(&svc, 1, before);
            let Some(last) = page.last() else { break };
            before = Some(last.cursor());
            walked.extend(shown(&page));
        }
        assert_eq!(walked, whole);
    }

    #[test]
    fn recent_plays_leave_out_a_binned_track() {
        let svc = service_with_plays(
            &["sha256:aaaa", "sha256:bbbb"],
            &[("sha256:aaaa", 100), ("sha256:bbbb", 200)],
        );
        // Binned: what a `Deleted` fact does to the track (the fixture's tracks hold no facts,
        // which the stub's own `TrackDelete` sweep would drop together with them).
        for t in svc.tracks.lock().unwrap().iter_mut() {
            if t.content_hash.as_str() == "sha256:bbbb" {
                t.deleted_at = Some(chrono::Utc::now());
            }
        }
        assert_eq!(
            recent_plays(&svc, 10, None),
            [("sha256:aaaa".to_owned(), 100)]
        );
    }

    fn marked_any(svc: &LibraryService) -> Vec<String> {
        marked(svc, MarkFilter::Any)
    }

    #[test]
    fn a_prefix_of_two_tracks_is_an_ambiguous_hash_not_an_internal_error() {
        let a = format!("sha256:ab{}", "0".repeat(62));
        let b = format!("sha256:ab{}", "1".repeat(62));
        let svc = service_with_tracks(&[a.as_str(), b.as_str()]);
        let partial = ContentHash::new("sha256:ab");
        for result in [
            svc.resolve_hash(&partial).map(|_| ()),
            svc.get_track(&partial).map(|_| ()),
        ] {
            match result {
                Err(ProtocolError::AmbiguousHash { hash, candidates }) => {
                    assert_eq!(hash, "sha256:ab");
                    assert_eq!(candidates.len(), 2);
                    assert!(candidates.contains(&a) && candidates.contains(&b));
                }
                other => panic!("expected AmbiguousHash, got {other:?}"),
            }
        }
    }

    #[test]
    fn search_by_key_finds_projected_track() {
        let svc = service_with_tracks(&["sha256:aaaa", "sha256:bbbb", "sha256:cccc"]);
        for (i, key) in ["A Minor", "C Major", "E Minor"].iter().enumerate() {
            let mut tracks = svc.tracks.lock().unwrap();
            library_projection::apply_fact_to_track(
                &mut tracks[i],
                &MusicValue::Key(key.parse().expect("valid key")),
                chrono::Utc::now(),
                Operation::Assert,
                &FactSource::new("test", "1.0.0", "Unknown"),
            );
        }
        let search = |key: &str| {
            let query = TrackQuery {
                key: Some(key.parse().expect("valid key query")),
                ..Default::default()
            };
            match svc.handle_request(LibraryRequest::Search { query }) {
                LibraryResponse::SearchResults(tracks) => {
                    let mut hashes: Vec<String> = tracks
                        .iter()
                        .map(|t| t.content_hash.as_str().to_owned())
                        .collect();
                    hashes.sort();
                    hashes
                }
                other => panic!("expected SearchResults, got {other:?}"),
            }
        };
        assert_eq!(search("8A"), vec!["sha256:aaaa"]);
        // 8B is a mode switch away (one step); 9A is one step clockwise.
        assert_eq!(search("8A-1"), vec!["sha256:aaaa", "sha256:bbbb"]);
        assert_eq!(
            search("8A+-1"),
            vec!["sha256:aaaa", "sha256:bbbb", "sha256:cccc"]
        );
        assert!(search("1A").is_empty());
    }

    #[test]
    fn every_track_list_is_in_catalog_order() {
        use stainless_facts::Operation::Assert;
        let artist = |a: &str| MusicValue::Artist(music_facts::Artist::new(a));
        let svc = service_from_facts(
            "catalog-order",
            &[
                ("sha256:c", artist("B"), Assert),
                ("sha256:b", artist("a"), Assert),
                ("sha256:a", artist("a"), Assert),
                (
                    "sha256:d",
                    MusicValue::ItemId("untagged".to_owned()),
                    Assert,
                ),
            ],
        );
        let in_order = |resp: LibraryResponse| match resp {
            LibraryResponse::Tracks(tracks) | LibraryResponse::SearchResults(tracks) => tracks
                .iter()
                .map(|t| t.content_hash.as_str().to_owned())
                .collect::<Vec<_>>(),
            other => panic!("expected tracks, got {other:?}"),
        };
        let expected = strs(&["sha256:a", "sha256:b", "sha256:c", "sha256:d"]);
        assert_eq!(
            in_order(svc.handle_request(LibraryRequest::ListTracks { limit: None })),
            expected,
            "artist ignoring case, then hash; a missing artist last"
        );
        assert_eq!(
            in_order(svc.handle_request(LibraryRequest::Search {
                query: TrackQuery::default()
            })),
            expected
        );
    }

    fn listed(svc: &LibraryService) -> Vec<String> {
        sorted_hashes(svc.handle_request(LibraryRequest::ListTracks { limit: None }))
    }

    #[test]
    fn write_fact_to_an_unknown_hash_is_track_not_found_and_makes_no_entity() {
        let svc = service_with_mark_track(&[]);
        let resp = svc.handle_request(LibraryRequest::WriteFact {
            hash: ContentHash::new("sha256:nobody"),
            fact: MusicValue::ItemId("p1".to_string()).into(),
            source: None,
            layer: LayerName::Library,
        });
        assert_track_not_found(resp);
        assert_eq!(listed(&svc), strs(&[MARK_TRACK]));
        assert!(svc
            .written_source(
                &ContentHash::new("sha256:nobody"),
                &MusicValue::ItemId("p1".to_string())
            )
            .is_none());
    }

    fn assert_layer_absent(resp: LibraryResponse, expected: LayerName) {
        match resp {
            LibraryResponse::Error(ProtocolError::LayerAbsent { layer }) => {
                assert_eq!(layer, expected)
            }
            other => panic!("expected LayerAbsent, got {other:?}"),
        }
    }

    #[test]
    fn a_write_to_the_explore_layer_is_refused_and_changes_nothing() {
        let svc = service_with_mark_track(&[]);
        let fact = MusicValue::ItemId("p1".to_string());
        let hash = ContentHash::new(MARK_TRACK);
        let resp = svc.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: fact.clone().into(),
            source: None,
            layer: LayerName::Explore,
        });
        assert_layer_absent(resp, LayerName::Explore);
        assert!(svc.written_source(&hash, &fact).is_none());
    }

    fn open(json: &str) -> music_facts::OpenMusicValue {
        serde_json::from_str(json).unwrap()
    }

    fn fact_request(hash: &str, json: &str, layer: LayerName, retract: bool) -> LibraryRequest {
        let (hash, fact, source) = (
            ContentHash::new(hash),
            open(json),
            Some(FactSource::new("test", "1.0.0", "Unknown")),
        );
        if retract {
            LibraryRequest::RetractFact {
                hash,
                fact,
                source,
                layer,
            }
        } else {
            LibraryRequest::WriteFact {
                hash,
                fact,
                source,
                layer,
            }
        }
    }

    /// As in the real service, the write rule comes before the hash is looked at.
    #[test]
    fn a_bad_kind_is_refused_as_a_bad_kind_for_an_unknown_hash() {
        let svc = service_with_mark_track(&[]);
        for retract in [false, true] {
            let undotted = svc.handle_request(fact_request(
                "sha256:nobody",
                r#"{"t":"FileTag","v":1}"#,
                LayerName::Library,
                retract,
            ));
            assert!(
                matches!(
                    undotted,
                    LibraryResponse::Error(ProtocolError::UnknownFactKind { .. })
                ),
                "{undotted:?}"
            );
            let malformed = svc.handle_request(fact_request(
                "sha256:nobody",
                r#"{"t":"a.b.c.","v":1}"#,
                LayerName::Library,
                retract,
            ));
            assert!(
                matches!(
                    malformed,
                    LibraryResponse::Error(ProtocolError::InvalidFact { .. })
                ),
                "{malformed:?}"
            );
        }
        // And no Service wrapper in the owned log.
        let wrapped = svc.handle_request(fact_request(
            MARK_TRACK,
            r#"{"t":"Service","v":{"k":"recordings.parts","v":[1]}}"#,
            LayerName::Library,
            false,
        ));
        assert!(
            matches!(
                wrapped,
                LibraryResponse::Error(ProtocolError::ServiceFactsToOwnedLayer)
            ),
            "{wrapped:?}"
        );
    }

    /// A layer log keeps raw lines, so it keeps a service kind like the real service:
    /// written, read back by its tag, retracted by its JSON value.
    #[test]
    fn the_recordings_layer_stores_and_retracts_a_service_kind() {
        let svc = service_with_mark_track(&[]);
        let take = ContentHash::new("sha256:a_recorded_take_with_a_service_fact");
        let fact = r#"{"t":"recordings.take","v":{"n":1}}"#;
        let wrote = svc.handle_request(fact_request(
            take.as_str(),
            fact,
            LayerName::Recordings,
            false,
        ));
        assert!(matches!(wrote, LibraryResponse::FactWritten), "{wrote:?}");
        match layer_facts(&svc, &take) {
            LibraryResponse::Facts { facts, .. } => {
                assert_eq!(
                    facts,
                    vec![("recordings.take".to_string(), r#"{"n":1}"#.to_string())]
                )
            }
            other => panic!("expected Facts, got {other:?}"),
        }
        let gone = svc.handle_request(fact_request(
            take.as_str(),
            fact,
            LayerName::Recordings,
            true,
        ));
        assert!(matches!(gone, LibraryResponse::FactRetracted), "{gone:?}");
        let again = svc.handle_request(fact_request(
            take.as_str(),
            fact,
            LayerName::Recordings,
            true,
        ));
        assert!(
            matches!(again, LibraryResponse::NothingToRetract),
            "{again:?}"
        );
        // The owned log keeps a dotted service kind too, as a raw line, and no track is made.
        let owned = svc.handle_request(fact_request(MARK_TRACK, fact, LayerName::Library, false));
        assert!(matches!(owned, LibraryResponse::FactWritten), "{owned:?}");
        assert_eq!(listed(&svc), strs(&[MARK_TRACK]));
    }

    /// `GetServiceFacts` on the owned layer: a dotted service kind written to a library
    /// track comes back as its latest value, and a retracted one is dropped.
    #[test]
    fn get_service_facts_answers_the_dotted_kinds_of_the_owned_layer() {
        let svc = service_with_mark_track(&[]);
        let write = |json: &str, retract: bool| {
            svc.handle_request(fact_request(MARK_TRACK, json, LayerName::Library, retract))
        };
        for json in [
            r#"{"t":"rekordbox.composer","v":"A"}"#,
            r#"{"t":"rekordbox.remixer","v":"R"}"#,
            r#"{"t":"rekordbox.composer","v":"B"}"#,
        ] {
            let wrote = write(json, false);
            assert!(matches!(wrote, LibraryResponse::FactWritten), "{wrote:?}");
        }
        let gone = write(r#"{"t":"rekordbox.remixer","v":"R"}"#, true);
        assert!(matches!(gone, LibraryResponse::FactRetracted), "{gone:?}");

        let facts = match svc.handle_request(LibraryRequest::GetServiceFacts {
            hash: ContentHash::new(MARK_TRACK),
            namespace: "rekordbox".to_string(),
            layer: LayerName::Library,
        }) {
            LibraryResponse::ServiceFacts { facts, .. } => facts,
            other => panic!("expected ServiceFacts, got {other:?}"),
        };
        let shown: Vec<(String, serde_json::Value)> = facts
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.into_json()))
            .collect();
        assert_eq!(
            shown,
            vec![("rekordbox.composer".to_string(), serde_json::json!("B"))]
        );
    }

    /// `GetServiceFacts` answers the live value of each key of the namespace: the latest
    /// one, none for a retracted one, and none from another namespace.
    #[test]
    fn get_service_facts_gives_the_latest_live_value_of_each_key() {
        let svc = service_with_mark_track(&[]);
        let take = ContentHash::new("sha256:a_take_with_service_facts");
        for json in [
            r#"{"t":"rbx.rating","v":3}"#,
            r#"{"t":"rbx.color","v":"red"}"#,
            r#"{"t":"rbx.rating","v":5}"#,
            r#"{"t":"other.thing","v":1}"#,
        ] {
            let wrote = svc.handle_request(fact_request(
                take.as_str(),
                json,
                LayerName::Recordings,
                false,
            ));
            assert!(matches!(wrote, LibraryResponse::FactWritten), "{wrote:?}");
        }
        let gone = svc.handle_request(fact_request(
            take.as_str(),
            r#"{"t":"rbx.color","v":"red"}"#,
            LayerName::Recordings,
            true,
        ));
        assert!(matches!(gone, LibraryResponse::FactRetracted), "{gone:?}");

        let facts = match svc.handle_request(LibraryRequest::GetServiceFacts {
            hash: take.clone(),
            namespace: "rbx".to_string(),
            layer: LayerName::Recordings,
        }) {
            LibraryResponse::ServiceFacts { facts, .. } => facts,
            other => panic!("expected ServiceFacts, got {other:?}"),
        };
        let shown: Vec<(String, serde_json::Value)> = facts
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.into_json()))
            .collect();
        assert_eq!(
            shown,
            vec![("rbx.rating".to_string(), serde_json::json!(5))]
        );
    }

    fn layer_title(layer: LayerName, hash: &ContentHash) -> LibraryRequest {
        LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::Title(music_facts::Title::new("T")).into(),
            source: Some(FactSource::new("test", "1.0.0", "Unknown")),
            layer,
        }
    }

    fn layer_facts(svc: &LibraryService, hash: &ContentHash) -> LibraryResponse {
        svc.handle_request(LibraryRequest::GetFacts {
            hash: hash.clone(),
            layer: LayerName::Recordings,
        })
    }

    /// The recordings layer answers all four requests from one log, as the real service
    /// does: a write needs no track, a read is by the key as given, a retract cancels only
    /// a live assertion, and the owned index never sees any of it.
    #[test]
    fn the_recordings_layer_answers_write_retract_and_read_from_its_own_log() {
        let svc = service_with_mark_track(&[]);
        let take = ContentHash::new("sha256:a_recorded_take");
        assert!(matches!(
            layer_facts(&svc, &take),
            LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
        ));

        let wrote = svc.handle_request(layer_title(LayerName::Recordings, &take));
        assert!(matches!(wrote, LibraryResponse::FactWritten), "{wrote:?}");
        match layer_facts(&svc, &take) {
            LibraryResponse::Facts { hash, facts } => {
                assert_eq!(hash, take);
                assert!(facts.iter().any(|(k, _)| k == "Title"), "{facts:?}");
            }
            other => panic!("expected Facts, got {other:?}"),
        }
        assert_eq!(listed(&svc), strs(&[MARK_TRACK]), "no track was made");

        let retract = |source: FactSource| {
            svc.handle_request(LibraryRequest::RetractFact {
                hash: take.clone(),
                fact: MusicValue::Title(music_facts::Title::new("T")).into(),
                source: Some(source),
                layer: LayerName::Recordings,
            })
        };
        let other = retract(FactSource::new("other", "1.0.0", "Unknown"));
        assert!(
            matches!(other, LibraryResponse::NothingToRetract),
            "{other:?}"
        );
        let mine = retract(FactSource::new("test", "2.0.0", "Unknown"));
        assert!(matches!(mine, LibraryResponse::FactRetracted), "{mine:?}");
        let again = retract(FactSource::new("test", "1.0.0", "Unknown"));
        assert!(
            matches!(again, LibraryResponse::NothingToRetract),
            "{again:?}"
        );
    }

    /// An owned track's own facts are not in the recordings log.
    #[test]
    fn a_read_of_the_recordings_layer_does_not_answer_from_the_owned_index() {
        let svc = service_with_mark_track(&[]);
        let resp = layer_facts(&svc, &ContentHash::new(MARK_TRACK));
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
            ),
            "{resp:?}"
        );
    }

    /// A service fact and a music fact of one layer share the log, as raw lines.
    #[test]
    fn subject_facts_and_music_facts_share_the_recordings_log() {
        let svc = service_with_mark_track(&[]);
        let take = ContentHash::new(format!("sha256:{}", "ab".repeat(32)));
        svc.handle_request(layer_title(LayerName::Recordings, &take));
        let subject = Subject::parse_entity(take.as_str()).unwrap();
        svc.handle_request(subject_request(LayerName::Recordings, subject.clone()));
        assert_eq!(svc.recordings_log.lock().unwrap().len(), 2);
        assert_eq!(svc.recordings_service_facts(&subject).len(), 1);
    }

    fn subject_request(layer: LayerName, subject: Subject) -> LibraryRequest {
        LibraryRequest::WriteSubjectFacts {
            layer,
            subject,
            facts: vec![ServiceValue::new(
                music_facts::ServiceKey::new("recordings.parts").unwrap(),
                music_facts::OpaqueValue::new(serde_json::json!(["sha256:aa"])).unwrap(),
            )],
            source: FactSource::new("mdma-usb", "1.0.0", "Import"),
        }
    }

    #[test]
    fn write_subject_facts_is_kept_in_the_recordings_log_and_not_in_the_owned_index() {
        let svc = service_with_mark_track(&[]);
        let recording = Subject::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap());
        let resp = svc.handle_request(subject_request(LayerName::Recordings, recording.clone()));
        assert!(
            matches!(resp, LibraryResponse::FactsWritten { count: 1 }),
            "{resp:?}"
        );
        let stored = svc.recordings_service_facts(&recording);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].0.key.as_str(), "recordings.parts");
        assert_eq!(stored[0].1, FactSource::new("mdma-usb", "1.0.0", "Import"));
        assert_eq!(listed(&svc), strs(&[MARK_TRACK]), "no track was made");
    }

    #[test]
    fn write_subject_facts_is_refused_as_the_real_service_refuses_it() {
        let svc = service_with_mark_track(&[]);
        let recording = Subject::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap());
        let owned = svc.handle_request(subject_request(LayerName::Library, recording.clone()));
        assert!(
            matches!(
                owned,
                LibraryResponse::Error(ProtocolError::ServiceFactsToOwnedLayer)
            ),
            "{owned:?}"
        );
        let elsewhere = svc.handle_request(subject_request(LayerName::Explore, recording.clone()));
        assert!(
            matches!(
                elsewhere,
                LibraryResponse::Error(ProtocolError::RecordingOutsideRecordings {
                    layer: LayerName::Explore
                })
            ),
            "{elsewhere:?}"
        );
        let take = Subject::parse_entity(&format!("sha256:{}", "ab".repeat(32))).unwrap();
        assert_layer_absent(
            svc.handle_request(subject_request(LayerName::Explore, take)),
            LayerName::Explore,
        );
        assert!(svc.recordings_service_facts(&recording).is_empty());
    }

    /// The recordings answers: the stub folds its raw log with the real projection.
    mod recordings {
        use super::*;
        use chrono::NaiveDateTime;
        use music_primitives::PcmHash;
        use recordings_facts::{
            ImportRecord, RecordedReading, RecorderTime, RecordingParts, RecordingsFact,
            SourceDevice, StoredAs, TakeFormat, TakeInfo,
        };

        fn recording() -> library_ipc_protocol::RecordingId {
            "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
        }

        fn device() -> SourceDevice {
            serde_json::from_str("\"5b1ce000-0000-4000-8000-000020261201\"").unwrap()
        }

        fn take_hash() -> library_ipc_protocol::CanonicalHash {
            library_ipc_protocol::CanonicalHash::try_from(ContentHash::new(format!(
                "sha256:{}",
                "ab".repeat(32)
            )))
            .unwrap()
        }

        fn write(svc: &LibraryService, subject: Subject, fact: impl RecordingsFact) {
            let resp = svc.handle_request(LibraryRequest::WriteSubjectFacts {
                layer: LayerName::Recordings,
                subject,
                facts: vec![fact.encode().unwrap()],
                source: FactSource::new("mdma-usb", "1.0.0", "Import"),
            });
            assert!(
                matches!(resp, LibraryResponse::FactsWritten { count: 1 }),
                "{resp:?}"
            );
        }

        fn write_a_recording(svc: &LibraryService) {
            let reading = RecorderTime::new(
                NaiveDateTime::parse_from_str("2026-03-14 23:11:37", "%Y-%m-%d %H:%M:%S").unwrap(),
            );
            write(
                svc,
                take_hash().into(),
                TakeInfo {
                    stored: StoredAs::Flac,
                    stored_bytes: 1_400_000_000,
                    encoded_from: None,
                    pcm_hash: Some(PcmHash::from_sha256_v1([7; 32])),
                    format: Some(TakeFormat {
                        channels: 2,
                        sample_rate: 96_000,
                        bits_per_sample: 24,
                    }),
                    frames: Some(96_000 * 62),
                    refusal: None,
                },
            );
            write(
                svc,
                take_hash().into(),
                ImportRecord {
                    device: device(),
                    original_name: "260314_0099.wav".to_string(),
                    file_len: 100,
                    data_size: 56,
                    modified: reading,
                    edited: false,
                    head_sha256: "aa".repeat(32),
                    tail_sha256: "bb".repeat(32),
                    imported_at: chrono::DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
                },
            );
            write(svc, recording().into(), RecordingParts(vec![take_hash()]));
            write(svc, recording().into(), RecordedReading::At(reading));
        }

        #[test]
        fn a_recording_written_is_listed_got_and_its_take_found_by_device() {
            let svc = service_with_mark_track(&[]);
            match svc.handle_request(LibraryRequest::ListRecordings) {
                LibraryResponse::Recordings { recordings } => assert!(recordings.is_empty()),
                other => panic!("expected Recordings, got {other:?}"),
            }

            write_a_recording(&svc);

            match svc.handle_request(LibraryRequest::ListRecordings) {
                LibraryResponse::Recordings { recordings } => {
                    assert_eq!(recordings.len(), 1);
                    assert_eq!(recordings[0].id, recording());
                    assert_eq!(recordings[0].duration_ms, Some(62_000));
                    assert_eq!(
                        recordings[0].parts[0].original_name.as_deref(),
                        Some("260314_0099.wav")
                    );
                }
                other => panic!("expected Recordings, got {other:?}"),
            }
            match svc.handle_request(LibraryRequest::GetRecording { id: recording() }) {
                LibraryResponse::Recording { recording: found } => {
                    assert_eq!(found.id, recording())
                }
                other => panic!("expected Recording, got {other:?}"),
            }
            let takes = |device| match svc.handle_request(LibraryRequest::ListTakes { device }) {
                LibraryResponse::Takes { takes } => takes,
                other => panic!("expected Takes, got {other:?}"),
            };
            let mine = takes(Some(device()));
            assert_eq!(mine.len(), 1);
            assert_eq!(mine[0].take, take_hash());
            assert_eq!(mine[0].recordings, vec![recording()]);
            assert_eq!(takes(None).len(), 1);
            let other_device =
                serde_json::from_str("\"5b1ce000-0000-4000-8000-000000000002\"").unwrap();
            assert!(takes(Some(other_device)).is_empty());
        }

        #[test]
        fn an_unknown_recording_is_not_found() {
            let svc = service_with_mark_track(&[]);
            write_a_recording(&svc);
            let other: library_ipc_protocol::RecordingId =
                "00000000-0000-4000-8000-000000000009".parse().unwrap();
            let resp = svc.handle_request(LibraryRequest::GetRecording { id: other });
            assert!(
                matches!(
                    resp,
                    LibraryResponse::Error(ProtocolError::RecordingNotFound { id }) if id == other
                ),
                "{resp:?}"
            );
        }
    }

    #[test]
    fn a_retract_in_the_explore_layer_is_refused_and_keeps_the_owned_fact() {
        let svc = service_with_mark_track(&[]);
        let resp = svc.handle_request(LibraryRequest::RetractFact {
            hash: ContentHash::new(MARK_TRACK),
            fact: MusicValue::Title(music_facts::Title::new("T")).into(),
            source: Some(FactSource::new("test", "1.0.0", "Unknown")),
            layer: LayerName::Explore,
        });
        assert_layer_absent(resp, LayerName::Explore);
        assert_eq!(
            listed(&svc),
            strs(&[MARK_TRACK]),
            "the owned track is untouched"
        );
    }

    #[test]
    fn a_read_of_the_explore_layer_is_refused_not_answered_from_the_owned_index() {
        let svc = service_with_mark_track(&[]);
        let resp = svc.handle_request(LibraryRequest::GetFacts {
            hash: ContentHash::new(MARK_TRACK),
            layer: LayerName::Explore,
        });
        assert_layer_absent(resp, LayerName::Explore);
        let owned = svc.handle_request(LibraryRequest::GetFacts {
            hash: ContentHash::new(MARK_TRACK),
            layer: LayerName::Library,
        });
        assert!(matches!(owned, LibraryResponse::Facts { .. }), "{owned:?}");
    }

    #[test]
    fn a_retract_that_empties_an_entity_drops_it_from_the_list() {
        let svc = service_with_mark_track(&[]);
        let resp = svc.handle_request(LibraryRequest::RetractFact {
            hash: ContentHash::new(MARK_TRACK),
            fact: MusicValue::Title(music_facts::Title::new("T")).into(),
            source: Some(FactSource::new("test", "1.0.0", "Unknown")),
            layer: LayerName::Library,
        });
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");
        assert!(listed(&svc).is_empty());
    }

    #[test]
    fn delete_hides_a_track_and_restore_brings_it_back() {
        let svc = service_with_mark_track(&[]);
        let hash = ContentHash::new(MARK_TRACK);
        let resp = svc.handle_request(LibraryRequest::TrackDelete { hash: hash.clone() });
        assert!(matches!(resp, LibraryResponse::TrackDeleted), "{resp:?}");
        assert!(listed(&svc).is_empty());

        let resp = svc.handle_request(LibraryRequest::TrackRestore { hash: hash.clone() });
        assert!(matches!(resp, LibraryResponse::TrackRestored), "{resp:?}");
        assert_eq!(listed(&svc), strs(&[MARK_TRACK]));

        let resp = svc.handle_request(LibraryRequest::TrackRestore { hash });
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::TrackNotBinned { .. })
            ),
            "{resp:?}"
        );
    }

    #[test]
    fn write_bookmark_makes_list_marked_return_the_track() {
        let svc = service_with_tracks(&["sha256:aaaa", "sha256:bbbb"]);
        assert!(marked_any(&svc).is_empty());
        let resp = svc.handle_request(LibraryRequest::WriteBookmark {
            hash: ContentHash::new("aaaa"),
            scope: Some("my-set".to_string()),
        });
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        assert_eq!(marked_any(&svc), vec!["sha256:aaaa".to_string()]);
    }

    #[test]
    fn write_bookmark_rejects_an_unknown_track_like_the_real_service() {
        let svc = service_with_tracks(&["sha256:aaaa"]);
        let resp = svc.handle_request(LibraryRequest::WriteBookmark {
            hash: ContentHash::new("ffff"),
            scope: None,
        });
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
            ),
            "{resp:?}"
        );
        assert!(marked_any(&svc).is_empty());
    }

    fn marked(svc: &LibraryService, filter: MarkFilter) -> Vec<String> {
        sorted_hashes(svc.handle_request(LibraryRequest::ListMarked { filter }))
    }

    fn named_mark(s: &str) -> music_facts::Mark {
        music_facts::Mark::Named(music_facts::MarkName::parse(s).unwrap())
    }

    /// One track per mark kind: default, named (stored as "Banger"), legacy
    /// (empty scope), plus a hidden and a retracted mark that must never show.
    fn service_with_one_track_per_mark() -> Arc<LibraryService> {
        use stainless_facts::Operation::{Assert, Retract};
        let ts = chrono::DateTime::from_timestamp(1_767_225_600, 0).unwrap();
        let mark = |scope: Option<&str>| MusicValue::Bookmarked {
            scope: scope.map(str::to_owned),
            timestamp: ts,
        };
        let svc = service_from_facts(
            "marks",
            &[
                ("sha256:markdefault01", mark(None), Assert),
                ("sha256:marknamed01", mark(Some("Banger")), Assert),
                ("sha256:marklegacy01", mark(Some("")), Assert),
                ("sha256:markhidden01", mark(None), Assert),
                ("sha256:markretracted01", mark(Some("banger")), Assert),
                ("sha256:markretracted01", mark(Some("banger")), Retract),
            ],
        );
        let resp = svc.handle_request(LibraryRequest::TrackDelete {
            hash: ContentHash::new("sha256:markhidden01"),
        });
        assert!(matches!(resp, LibraryResponse::TrackDeleted), "{resp:?}");
        svc
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn list_marked_any_lists_default_named_and_legacy_marks() {
        let svc = service_with_one_track_per_mark();
        assert_eq!(
            marked(&svc, MarkFilter::Any),
            strs(&[
                "sha256:markdefault01",
                "sha256:marklegacy01",
                "sha256:marknamed01"
            ])
        );
    }

    #[test]
    fn list_marked_only_default_excludes_named_and_legacy_marks() {
        let svc = service_with_one_track_per_mark();
        assert_eq!(
            marked(&svc, MarkFilter::Only(music_facts::Mark::Default)),
            strs(&["sha256:markdefault01"])
        );
    }

    #[test]
    fn list_marked_only_named_matches_a_differently_cased_stored_scope() {
        let svc = service_with_one_track_per_mark();
        assert_eq!(
            marked(&svc, MarkFilter::Only(named_mark("banger"))),
            strs(&["sha256:marknamed01"])
        );
    }

    #[test]
    fn list_marked_excludes_hidden_and_retracted_marks() {
        let svc = service_with_one_track_per_mark();
        let any = marked(&svc, MarkFilter::Any);
        assert!(!any.contains(&"sha256:markhidden01".to_owned()));
        assert!(!any.contains(&"sha256:markretracted01".to_owned()));
    }

    const MARK_TRACK: &str = "sha256:writemark01";

    /// A stub holding one track, `MARK_TRACK`, plus `extra` marks loaded as facts.
    fn service_with_mark_track(extra: &[MusicValue]) -> Arc<LibraryService> {
        use stainless_facts::Operation::Assert;
        let mut facts = vec![(
            MARK_TRACK,
            MusicValue::Title(music_facts::Title::new("T")),
            Assert,
        )];
        facts.extend(extra.iter().map(|v| (MARK_TRACK, v.clone(), Assert)));
        service_from_facts("write-mark", &facts)
    }

    const TRACK_A: &str = "sha256:marktrackA01";
    const TRACK_B: &str = "sha256:marktrackB01";

    /// A stub holding two titled tracks, `TRACK_A` and `TRACK_B`.
    fn service_with_two_tracks() -> Arc<LibraryService> {
        use stainless_facts::Operation::Assert;
        let title = |h| (h, MusicValue::Title(music_facts::Title::new("T")), Assert);
        service_from_facts("two-tracks", &[title(TRACK_A), title(TRACK_B)])
    }

    /// A `Bookmarked` value with a fixed timestamp, as a loaded fact would carry.
    fn stored_bookmark(scope: &str, secs: i64) -> MusicValue {
        MusicValue::Bookmarked {
            scope: Some(scope.to_owned()),
            timestamp: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
        }
    }

    fn assert_track_not_found(resp: LibraryResponse) {
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
            ),
            "{resp:?}"
        );
    }

    // ---- the user's grid edit (ADR-059 §5) ---------------------------------------

    const GRID_TRACK: &str = "sha256:usergrid01";

    fn grid_at(first_beat_ms: i32) -> music_facts::BeatGrid {
        music_facts::BeatGrid::new(first_beat_ms, music_facts::Bpm::from_u32(120).unwrap(), 4)
    }

    /// A stub holding `GRID_TRACK`, with a grid at 100 ms from a source that is not the user's
    /// (as an import's, or an older writer's) when `loaded`.
    fn service_with_grid_track(loaded: bool) -> Arc<LibraryService> {
        use stainless_facts::Operation::Assert;
        let mut facts = vec![(
            GRID_TRACK,
            MusicValue::Title(music_facts::Title::new("T")),
            Assert,
        )];
        if loaded {
            facts.push((GRID_TRACK, MusicValue::BeatGrid(grid_at(100)), Assert));
        }
        service_from_facts("user-grid", &facts)
    }

    fn set_user_grid(
        svc: &LibraryService,
        hash: &str,
        grid: Option<music_facts::BeatGrid>,
        expect: Option<music_facts::BeatGrid>,
    ) -> LibraryResponse {
        svc.handle_request(LibraryRequest::SetUserGrid {
            hash: ContentHash::new(hash),
            grid,
            expect,
        })
    }

    /// What the answer says shows now: the anchor and who it is by.
    fn shown_by(resp: LibraryResponse) -> (Option<i32>, Option<library_ipc_protocol::GridBy>) {
        match resp {
            LibraryResponse::UserGridSet { shown, by, .. } => (shown.map(|g| g.first_beat_ms), by),
            other => panic!("expected UserGridSet, got {other:?}"),
        }
    }

    #[test]
    fn a_user_grid_shows_over_the_loaded_one_and_a_revert_falls_back_to_it() {
        use library_ipc_protocol::GridBy;
        let svc = service_with_grid_track(true);
        let set = set_user_grid(&svc, GRID_TRACK, Some(grid_at(-20)), Some(grid_at(100)));
        assert_eq!(shown_by(set), (Some(-20), Some(GridBy::User)));
        // A second edit replaces the first: one revert undoes both.
        let again = set_user_grid(&svc, GRID_TRACK, Some(grid_at(-30)), Some(grid_at(-20)));
        assert_eq!(shown_by(again), (Some(-30), Some(GridBy::User)));
        let revert = set_user_grid(&svc, GRID_TRACK, None, Some(grid_at(-30)));
        assert_eq!(shown_by(revert), (Some(100), Some(GridBy::Other)));
        // Reverting what is not the user's changes nothing.
        let nothing = set_user_grid(&svc, GRID_TRACK, None, Some(grid_at(100)));
        assert_eq!(shown_by(nothing), (Some(100), Some(GridBy::Other)));
    }

    /// The stub plans and writes a user cue as the real service does: it replaces the user's
    /// cue in the slot, follows its beat through a grid edit, and a stale view is refused.
    #[test]
    fn a_user_cue_is_planned_by_the_projection_and_follows_its_beat() {
        let svc = service_with_grid_track(true);
        let hot = |position_ms, slot| library_ipc_protocol::CueInfo {
            position_ms,
            kind: music_facts::CueKind::Hot,
            label: None,
            index: Some(slot),
        };
        let edit = |edit, position_ms, seen| {
            svc.handle_request(LibraryRequest::EditUserCue {
                hash: ContentHash::new(GRID_TRACK),
                edit,
                position_ms,
                seen,
            })
        };
        let set = |position_ms, seen| {
            edit(
                library_ipc_protocol::CueEdit::Hot(music_facts::HotSlot::new(0).unwrap()),
                position_ms,
                seen,
            )
        };
        let cues = |resp| match resp {
            LibraryResponse::UserGridSet { cues, .. } => cues,
            other => panic!("expected UserGridSet, got {other:?}"),
        };
        // 120 bpm from 100 ms: beat 6 is at 3 100 ms, beat 8 at 4 100 ms.
        assert_eq!(cues(set(3_100, vec![])), vec![hot(3_100, 0)]);
        assert_eq!(cues(set(4_100, vec![hot(3_100, 0)])), vec![hot(4_100, 0)]);
        assert!(matches!(
            set(5_100, vec![]),
            LibraryResponse::Error(ProtocolError::CueChanged { .. })
        ));
        // A memory cue and a delete go the same way.
        let memory = library_ipc_protocol::CueInfo {
            position_ms: 2_100,
            kind: music_facts::CueKind::Memory,
            label: None,
            index: None,
        };
        let mem = library_ipc_protocol::CueEdit::Memory;
        let del = library_ipc_protocol::CueEdit::Delete(library_ipc_protocol::DeleteTarget::OnBeat);
        assert_eq!(
            cues(edit(mem, 2_100, vec![hot(4_100, 0)])),
            vec![memory.clone(), hot(4_100, 0)]
        );
        assert_eq!(
            cues(edit(del, 4_100, vec![hot(4_100, 0), memory.clone()])),
            vec![memory.clone()]
        );
        assert!(matches!(
            edit(del, 4_100, vec![]),
            LibraryResponse::Error(ProtocolError::CueChanged { .. })
        ));
        // Put the hot cue back, and delete the memory cue: the hot cue alone follows its beat.
        assert_eq!(cues(set(4_100, vec![memory.clone()])).len(), 2);
        let both = vec![memory.clone(), hot(4_100, 0)];
        assert_eq!(cues(edit(del, 2_100, both)), vec![hot(4_100, 0)]);
        let nudged = set_user_grid(&svc, GRID_TRACK, Some(grid_at(130)), Some(grid_at(100)));
        match nudged {
            LibraryResponse::UserGridSet { cues, .. } => assert_eq!(cues, vec![hot(4_130, 0)]),
            other => panic!("{other:?}"),
        }
    }

    /// #250 C4 through the stub as through the node: an adoption shows the same cues as the
    /// user's, and a revert shows the imported ones again; each refuses what is not there.
    #[test]
    fn an_adoption_and_its_revert_are_planned_by_the_projection() {
        let imported = library_ipc_protocol::CueInfo {
            position_ms: 1_137,
            kind: music_facts::CueKind::Hot,
            label: Some("Drop".into()),
            index: Some(1),
        };
        let cue = MusicValue::MemoryCue {
            position_ms: 1_137,
            kind: music_facts::CueKind::Hot,
            label: Some("Drop".into()),
            index: Some(1),
        };
        let hash = || ContentHash::new(GRID_TRACK);
        let claim = |svc: &LibraryService, source| {
            let wrote = svc.handle_request(LibraryRequest::WriteFact {
                hash: hash(),
                fact: cue.clone().into(),
                source: Some(source),
                layer: library_ipc_protocol::LayerName::Library,
            });
            assert!(matches!(wrote, LibraryResponse::FactWritten), "{wrote:?}");
        };
        // A cue that is not rekordbox's is not adopted: the adoption could not say from where.
        let svc = service_with_grid_track(true);
        claim(&svc, FactSource::new("script", "1", "Unknown"));
        assert!(matches!(
            svc.handle_request(LibraryRequest::AdoptCues {
                hash: hash(),
                seen: vec![imported.clone()],
            }),
            LibraryResponse::Error(ProtocolError::NotRekordbox)
        ));
        let svc = service_with_grid_track(true);
        claim(&svc, library_ipc_protocol::rekordbox_source("1"));
        let answer = |resp| match resp {
            LibraryResponse::UserGridSet {
                cues, cue_owner, ..
            } => (cues, cue_owner),
            other => panic!("expected UserGridSet, got {other:?}"),
        };
        let (cues, owner) = answer(svc.handle_request(LibraryRequest::AdoptCues {
            hash: hash(),
            seen: vec![imported.clone()],
        }));
        assert_eq!(cues, vec![imported.clone()]);
        assert!(matches!(
            owner,
            Some(library_ipc_protocol::CueOwner::Yours { adopted: Some(_) })
        ));
        assert!(matches!(
            svc.handle_request(LibraryRequest::AdoptCues {
                hash: hash(),
                seen: vec![imported.clone()],
            }),
            LibraryResponse::Error(ProtocolError::NothingToAdopt)
        ));
        assert!(matches!(
            svc.handle_request(LibraryRequest::RevertCues {
                hash: hash(),
                seen: vec![],
            }),
            LibraryResponse::Error(ProtocolError::CueChanged { .. })
        ));
        let (cues, owner) = answer(svc.handle_request(LibraryRequest::RevertCues {
            hash: hash(),
            seen: vec![imported.clone()],
        }));
        assert_eq!(cues, vec![imported.clone()]);
        assert_eq!(owner, Some(library_ipc_protocol::CueOwner::Imported));
        assert!(matches!(
            svc.handle_request(LibraryRequest::RevertCues {
                hash: hash(),
                seen: vec![imported],
            }),
            LibraryResponse::Error(ProtocolError::NotAdopted)
        ));
    }

    #[test]
    fn an_edit_of_a_grid_that_changed_is_refused_and_writes_nothing() {
        let svc = service_with_grid_track(true);
        let stale = set_user_grid(&svc, GRID_TRACK, Some(grid_at(5)), Some(grid_at(99)));
        assert!(matches!(
            stale,
            LibraryResponse::Error(ProtocolError::GridChanged { shown: Some(g), .. })
                if g.first_beat_ms == 100
        ));
        let track = svc.get_track(&ContentHash::new(GRID_TRACK)).unwrap();
        assert_eq!(track.beat_grid.map(|g| g.first_beat_ms), Some(100));
    }

    #[test]
    fn a_revert_is_refused_without_a_grid_or_with_nothing_beneath() {
        let bare = service_with_grid_track(false);
        assert!(matches!(
            set_user_grid(&bare, GRID_TRACK, None, None),
            LibraryResponse::Error(ProtocolError::NoGrid)
        ));
        // Only the user's own grid: reverting would leave none.
        let set = set_user_grid(&bare, GRID_TRACK, Some(grid_at(7)), None);
        assert!(
            matches!(set, LibraryResponse::UserGridSet { .. }),
            "{set:?}"
        );
        assert!(matches!(
            set_user_grid(&bare, GRID_TRACK, None, Some(grid_at(7))),
            LibraryResponse::Error(ProtocolError::NothingBeneath)
        ));
    }

    fn step_user_grid(
        svc: &LibraryService,
        step: library_ipc_protocol::GridStep,
        expect: Option<music_facts::BeatGrid>,
    ) -> LibraryResponse {
        // The client shows the cues the node shows.
        let seen = svc
            .with_track(&ContentHash::new(GRID_TRACK), |t| t.shown_cues())
            .unwrap();
        step_user_grid_seeing(svc, step, expect, seen)
    }

    fn step_user_grid_seeing(
        svc: &LibraryService,
        step: library_ipc_protocol::GridStep,
        expect: Option<music_facts::BeatGrid>,
        seen: Vec<library_ipc_protocol::CueInfo>,
    ) -> LibraryResponse {
        svc.handle_request(LibraryRequest::StepUserGrid {
            hash: ContentHash::new(GRID_TRACK),
            step,
            expect,
            seen,
            sections: Default::default(),
        })
    }

    /// The same walk the real service makes (ADR-059 §6): undo and redo over the edits, a
    /// first edit's undo a revert, a new edit ending the redo.
    #[test]
    fn undo_and_redo_walk_the_users_grid_edits_as_the_real_service_does() {
        use library_ipc_protocol::GridBy;
        use library_ipc_protocol::GridStep::{Redo, Undo};
        let svc = service_with_grid_track(true);
        set_user_grid(&svc, GRID_TRACK, Some(grid_at(101)), Some(grid_at(100)));
        set_user_grid(&svc, GRID_TRACK, Some(grid_at(102)), Some(grid_at(101)));

        let undone = step_user_grid(&svc, Undo, Some(grid_at(102)));
        assert_eq!(shown_by(undone), (Some(101), Some(GridBy::User)));
        let undone = step_user_grid(&svc, Undo, Some(grid_at(101)));
        assert_eq!(shown_by(undone), (Some(100), Some(GridBy::Other)));
        assert!(matches!(
            step_user_grid(&svc, Undo, Some(grid_at(100))),
            LibraryResponse::Error(ProtocolError::NothingToUndo)
        ));
        let redone = step_user_grid(&svc, Redo, Some(grid_at(100)));
        assert_eq!(shown_by(redone), (Some(101), Some(GridBy::User)));
        assert!(matches!(
            step_user_grid(&svc, Redo, Some(grid_at(5))),
            LibraryResponse::Error(ProtocolError::GridChanged { .. })
        ));
        set_user_grid(&svc, GRID_TRACK, Some(grid_at(110)), Some(grid_at(101)));
        assert!(matches!(
            step_user_grid(&svc, Redo, Some(grid_at(110))),
            LibraryResponse::Error(ProtocolError::NothingToRedo)
        ));
    }

    /// Parity with the real service on `l l h u u U` (an edit back to the previous grid is an
    /// edit, not an undo): the stub marks its steps as the real service does.
    #[test]
    fn editing_back_then_undoing_and_redoing_matches_the_real_service() {
        use library_ipc_protocol::GridBy;
        use library_ipc_protocol::GridStep::{Redo, Undo};
        let svc = service_with_grid_track(true);
        for (to, from) in [(110, 100), (111, 110), (112, 111), (111, 112)] {
            set_user_grid(&svc, GRID_TRACK, Some(grid_at(to)), Some(grid_at(from)));
        }
        let user = |ms| (Some(ms), Some(GridBy::User));
        assert_eq!(
            shown_by(step_user_grid(&svc, Undo, Some(grid_at(111)))),
            user(112)
        );
        assert_eq!(
            shown_by(step_user_grid(&svc, Undo, Some(grid_at(112)))),
            user(111)
        );
        assert_eq!(
            shown_by(step_user_grid(&svc, Redo, Some(grid_at(111)))),
            user(112)
        );
        // The marks are in the log the stub folds: one per step, the user's.
        let tracks = svc.tracks.lock().unwrap();
        let track = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == GRID_TRACK)
            .unwrap();
        let steps: Vec<_> = track
            .editor_states
            .iter()
            .filter_map(|s| match s.by {
                library_projection::EditMove::Step(step) => Some(step),
                library_projection::EditMove::Edit => None,
            })
            .collect();
        assert_eq!(steps, vec![Undo, Undo, Redo]);
    }

    /// Parity with the real service (ADR-067 C3a): `u` and `U` walk cue edits and grid edits in
    /// one history, a hot cue, a nudge, a memory cue and a delete undone in reverse order.
    #[test]
    fn undo_and_redo_walk_cue_edits_and_grid_edits_in_one_history() {
        use library_ipc_protocol::GridStep::{Redo, Undo};
        let svc = service_with_grid_track(true);
        let cue_edit = |edit, position_ms, seen| {
            svc.handle_request(LibraryRequest::EditUserCue {
                hash: ContentHash::new(GRID_TRACK),
                edit,
                position_ms,
                seen,
            })
        };
        let cues = |resp: LibraryResponse| match resp {
            LibraryResponse::UserGridSet { mut cues, .. } => {
                cues.sort_by_key(|c| c.position_ms);
                cues.iter().map(|c| c.position_ms).collect::<Vec<_>>()
            }
            other => panic!("expected UserGridSet, got {other:?}"),
        };
        let slot_a = library_ipc_protocol::CueEdit::Hot(music_facts::HotSlot::new(0).unwrap());
        let a = library_ipc_protocol::CueInfo {
            position_ms: 3_100,
            kind: music_facts::CueKind::Hot,
            label: None,
            index: Some(0),
        };
        let moved_a = library_ipc_protocol::CueInfo {
            position_ms: 3_101,
            ..a.clone()
        };
        let memory = library_ipc_protocol::CueInfo {
            position_ms: 2_101,
            kind: music_facts::CueKind::Memory,
            label: None,
            index: None,
        };
        assert_eq!(cues(cue_edit(slot_a, 3_100, vec![])), vec![3_100]);
        set_user_grid(&svc, GRID_TRACK, Some(grid_at(101)), Some(grid_at(100)));
        let mem = library_ipc_protocol::CueEdit::Memory;
        cue_edit(mem, 2_101, vec![moved_a.clone()]);
        let del = library_ipc_protocol::CueEdit::Delete(library_ipc_protocol::DeleteTarget::OnBeat);
        assert_eq!(
            cues(cue_edit(del, 3_101, vec![memory.clone(), moved_a])),
            vec![2_101]
        );
        // Undo, as the client says it sees the grid: the nudge is the third step back.
        let walk = [
            (101, vec![2_101, 3_101]),
            (101, vec![3_101]),
            (101, vec![3_100]),
            (100, vec![]),
        ];
        for (seen, want) in walk {
            assert_eq!(cues(step_user_grid(&svc, Undo, Some(grid_at(seen)))), want);
        }
        assert!(matches!(
            step_user_grid(&svc, Undo, Some(grid_at(100))),
            LibraryResponse::Error(ProtocolError::NothingToUndo)
        ));
        assert_eq!(
            cues(step_user_grid(&svc, Redo, Some(grid_at(100)))),
            vec![3_100]
        );
    }

    #[test]
    fn a_grid_edit_of_an_unknown_track_is_not_found() {
        let svc = service_with_grid_track(true);
        assert_track_not_found(set_user_grid(&svc, "sha256:nope", Some(grid_at(1)), None));
    }

    fn write_mark(svc: &LibraryService, hash: &str, mark: &Mark) -> LibraryResponse {
        svc.handle_request(LibraryRequest::WriteMark {
            hash: ContentHash::new(hash),
            mark: mark.clone(),
        })
    }

    fn assert_mark_written(resp: LibraryResponse, expected: MarkWrite) {
        match resp {
            LibraryResponse::MarkWritten(outcome) => assert_eq!(outcome, expected),
            other => panic!("expected MarkWritten({expected:?}), got {other:?}"),
        }
    }

    /// The live bookmark values of `MARK_TRACK`.
    fn live_bookmarks(svc: &LibraryService) -> Vec<MusicValue> {
        let tracks = svc.tracks.lock().unwrap();
        tracks
            .iter()
            .find(|t| t.content_hash.as_str() == MARK_TRACK)
            .expect("the mark track")
            .provenance
            .iter()
            .filter(|(v, _)| matches!(v, MusicValue::Bookmarked { .. }))
            .map(|(v, _)| v.clone())
            .collect()
    }

    #[test]
    fn write_mark_lists_the_track_under_that_mark() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, "writemark01", &banger), MarkWrite::Written);
        assert_eq!(marked(&svc, MarkFilter::Only(banger)), strs(&[MARK_TRACK]));
        assert!(marked(&svc, MarkFilter::Only(Mark::Default)).is_empty());
    }

    #[test]
    fn write_mark_is_per_track() {
        let svc = service_with_two_tracks();
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, TRACK_A, &banger), MarkWrite::Written);
        assert_mark_written(write_mark(&svc, TRACK_B, &banger), MarkWrite::Written);
    }

    #[test]
    fn write_mark_twice_is_already_live_and_changes_nothing() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        let before = live_bookmarks(&svc);
        assert_eq!(before.len(), 1);

        assert_mark_written(
            write_mark(&svc, MARK_TRACK, &banger),
            MarkWrite::AlreadyLive,
        );
        assert_eq!(live_bookmarks(&svc), before);
    }

    #[test]
    fn write_mark_is_already_live_for_a_differently_cased_stored_mark() {
        let svc = service_with_mark_track(&[stored_bookmark("Banger", 1_767_225_600)]);
        let before = live_bookmarks(&svc);
        assert_eq!(before.len(), 1);

        assert_mark_written(
            write_mark(&svc, MARK_TRACK, &named_mark("banger")),
            MarkWrite::AlreadyLive,
        );
        assert_eq!(live_bookmarks(&svc), before);
    }

    #[test]
    fn retract_that_removes_nothing_answers_nothing_to_retract() {
        let svc = service_with_mark_track(&[]);
        let resp = svc.handle_request(LibraryRequest::RetractFact {
            hash: ContentHash::new(MARK_TRACK),
            fact: MusicValue::Source("nothing".to_string()).into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(
            matches!(resp, LibraryResponse::NothingToRetract),
            "{resp:?}"
        );
    }

    #[test]
    fn write_mark_writes_again_after_the_mark_was_retracted() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        let fact = live_bookmarks(&svc).remove(0);
        let resp = svc.handle_request(LibraryRequest::RetractFact {
            hash: ContentHash::new(MARK_TRACK),
            fact: fact.into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");
        assert!(live_bookmarks(&svc).is_empty());

        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        assert_eq!(live_bookmarks(&svc).len(), 1);
    }

    #[test]
    fn two_marks_coexist_on_one_track() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        assert_mark_written(
            write_mark(&svc, MARK_TRACK, &named_mark("opener")),
            MarkWrite::Written,
        );
        assert_mark_written(
            write_mark(&svc, MARK_TRACK, &Mark::Default),
            MarkWrite::Written,
        );
        assert_eq!(live_bookmarks(&svc).len(), 3);
        for mark in [banger, named_mark("opener"), music_facts::Mark::Default] {
            assert_eq!(marked(&svc, MarkFilter::Only(mark)), strs(&[MARK_TRACK]));
        }
    }

    #[test]
    fn write_mark_rejects_an_unknown_track() {
        let svc = service_with_mark_track(&[]);
        assert_track_not_found(write_mark(&svc, "ffff", &music_facts::Mark::Default));
        assert!(live_bookmarks(&svc).is_empty());
    }

    fn unmark(svc: &LibraryService, hash: &str, mark: &Mark) -> LibraryResponse {
        svc.handle_request(LibraryRequest::UnmarkTrack {
            hash: ContentHash::new(hash),
            mark: mark.clone(),
        })
    }

    fn assert_unmarked(resp: LibraryResponse, expected: Unmark) {
        match resp {
            LibraryResponse::TrackUnmarked(outcome) => assert_eq!(outcome, expected),
            other => panic!("expected TrackUnmarked({expected:?}), got {other:?}"),
        }
    }

    fn retracted(count: usize) -> Unmark {
        Unmark::Retracted {
            count: std::num::NonZeroUsize::new(count).unwrap(),
        }
    }

    #[test]
    fn unmark_removes_the_track_from_that_mark() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        assert_unmarked(unmark(&svc, MARK_TRACK, &banger), retracted(1));
        assert!(marked(&svc, MarkFilter::Only(banger)).is_empty());
        assert!(live_bookmarks(&svc).is_empty());
    }

    #[test]
    fn unmark_keeps_the_other_marks() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        for mark in [&banger, &named_mark("opener"), &Mark::Default] {
            assert_mark_written(write_mark(&svc, MARK_TRACK, mark), MarkWrite::Written);
        }
        assert_unmarked(unmark(&svc, MARK_TRACK, &banger), retracted(1));
        assert_eq!(live_bookmarks(&svc).len(), 2);
        assert_unmarked(unmark(&svc, MARK_TRACK, &Mark::Default), retracted(1));
        assert_eq!(
            marked(&svc, MarkFilter::Only(named_mark("opener"))),
            strs(&[MARK_TRACK])
        );
        assert_eq!(live_bookmarks(&svc).len(), 1);
    }

    #[test]
    fn unmark_twice_is_not_live() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        assert_unmarked(unmark(&svc, MARK_TRACK, &banger), retracted(1));
        assert_unmarked(unmark(&svc, MARK_TRACK, &banger), Unmark::NotLive);
    }

    #[test]
    fn unmark_removes_a_differently_cased_stored_mark() {
        let svc = service_with_mark_track(&[stored_bookmark("Banger", 1_767_225_600)]);
        assert_unmarked(
            unmark(&svc, MARK_TRACK, &named_mark("banger")),
            retracted(1),
        );
        assert!(live_bookmarks(&svc).is_empty());
    }

    #[test]
    fn unmark_removes_every_live_entry_of_the_mark() {
        // Two loaded assertions stand in for a merge carry: one retract per value.
        let svc = service_with_mark_track(&[
            stored_bookmark("banger", 1_767_225_600),
            stored_bookmark("banger", 1_767_312_000),
        ]);
        assert_eq!(live_bookmarks(&svc).len(), 2);
        assert_unmarked(
            unmark(&svc, MARK_TRACK, &named_mark("banger")),
            retracted(2),
        );
        assert!(live_bookmarks(&svc).is_empty());
    }

    #[test]
    fn unmark_is_per_track() {
        let svc = service_with_two_tracks();
        let banger = named_mark("banger");
        for hash in [TRACK_A, TRACK_B] {
            assert_mark_written(write_mark(&svc, hash, &banger), MarkWrite::Written);
        }
        assert_unmarked(unmark(&svc, TRACK_A, &banger), retracted(1));
        assert_eq!(marked(&svc, MarkFilter::Only(banger)), strs(&[TRACK_B]));
    }

    #[test]
    fn unmark_rejects_an_unknown_track() {
        let svc = service_with_mark_track(&[]);
        assert_track_not_found(unmark(&svc, "ffff", &Mark::Default));
    }

    #[test]
    fn write_mark_writes_again_after_unmark() {
        let svc = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        assert_unmarked(unmark(&svc, MARK_TRACK, &banger), retracted(1));
        assert_mark_written(write_mark(&svc, MARK_TRACK, &banger), MarkWrite::Written);
        assert_eq!(live_bookmarks(&svc).len(), 1);
    }

    fn write_bookmark(svc: &LibraryService, scope: Option<&str>) -> LibraryResponse {
        svc.handle_request(LibraryRequest::WriteBookmark {
            hash: ContentHash::new(MARK_TRACK),
            scope: scope.map(str::to_owned),
        })
    }

    #[test]
    fn write_bookmark_with_a_scope_stores_the_normalised_mark() {
        let svc = service_with_mark_track(&[]);
        let resp = write_bookmark(&svc, Some("Friday"));
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        let stored: Vec<_> = live_bookmarks(&svc)
            .into_iter()
            .filter_map(|v| match v {
                MusicValue::Bookmarked { scope, .. } => Some(scope),
                _ => None,
            })
            .collect();
        assert_eq!(stored, vec![Some("friday".to_owned())]);
    }

    #[test]
    fn write_bookmark_without_a_scope_stores_the_default_mark() {
        let svc = service_with_mark_track(&[]);
        let resp = write_bookmark(&svc, None);
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        assert_eq!(
            marked(&svc, MarkFilter::Only(music_facts::Mark::Default)),
            strs(&[MARK_TRACK])
        );
    }

    #[test]
    fn write_bookmark_twice_still_answers_bookmark_written() {
        let svc = service_with_mark_track(&[]);
        let first = write_bookmark(&svc, Some("friday"));
        assert!(
            matches!(first, LibraryResponse::BookmarkWritten),
            "{first:?}"
        );
        let resp = write_bookmark(&svc, Some("friday"));
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        assert_eq!(live_bookmarks(&svc).len(), 1);
    }

    #[test]
    fn write_bookmark_with_an_empty_scope_is_an_internal_error() {
        let svc = service_with_mark_track(&[]);
        match write_bookmark(&svc, Some("")) {
            LibraryResponse::Error(ProtocolError::Internal { message }) => {
                assert!(message.contains("empty"), "{message}");
            }
            other => panic!("expected Internal, got {other:?}"),
        }
        assert!(live_bookmarks(&svc).is_empty());
    }

    #[test]
    fn list_marked_excludes_hidden_tracks_marked_via_write_bookmark() {
        let svc = service_with_tracks(&["sha256:aaaa"]);
        let resp = svc.handle_request(LibraryRequest::WriteBookmark {
            hash: ContentHash::new("aaaa"),
            scope: None,
        });
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        svc.handle_request(LibraryRequest::TrackDelete {
            hash: ContentHash::new("sha256:aaaa"),
        });
        assert!(marked_any(&svc).is_empty());
    }

    /// Build a stub from a facts.jsonl holding `facts` (`(hash, value, op)`),
    /// in a fresh temp dir that is removed afterwards.
    fn service_from_facts(
        test: &str,
        facts: &[(&str, MusicValue, stainless_facts::Operation)],
    ) -> Arc<LibraryService> {
        use stainless_facts::{Fact, FactStreamWriter};

        // Unique per call (tests sharing a `test` name run in parallel), removed on
        // drop, also when this panics.
        let tmp = tempfile::Builder::new()
            .prefix(&format!("mdma-stub-{test}-"))
            .tempdir()
            .unwrap();
        let dir = tmp.path().to_path_buf();
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let ts = chrono::Utc::now();
        let batch: Vec<Fact<ContentHash, MusicValue, FactSource>> = facts
            .iter()
            .map(|(hash, v, op)| {
                Fact::new(ContentHash::new(*hash), v.clone(), ts, source.clone(), *op)
            })
            .collect();
        FactStreamWriter::open(dir.join("facts.jsonl"))
            .unwrap()
            .write_batch(&batch)
            .unwrap();
        LibraryService::from_metadata_dir(dir)
    }

    fn a_bookmark() -> MusicValue {
        MusicValue::Bookmarked {
            scope: None,
            timestamp: chrono::DateTime::from_timestamp(1_767_225_600, 0).unwrap(),
        }
    }

    #[test]
    fn a_loaded_bookmark_fact_marks_the_track() {
        use stainless_facts::Operation;
        let svc = service_from_facts(
            "bookmark-assert",
            &[("sha256:aaaa", a_bookmark(), Operation::Assert)],
        );
        assert_eq!(marked_any(&svc), vec!["sha256:aaaa".to_string()]);
    }

    #[test]
    fn a_loaded_bookmark_retract_unmarks_the_track() {
        use stainless_facts::Operation;
        let svc = service_from_facts(
            "bookmark-retract",
            &[
                (
                    "sha256:aaaa",
                    MusicValue::Title(music_facts::Title::new("Kept")),
                    Operation::Assert,
                ),
                ("sha256:aaaa", a_bookmark(), Operation::Assert),
                ("sha256:aaaa", a_bookmark(), Operation::Retract),
            ],
        );
        assert!(marked_any(&svc).is_empty());
    }

    #[test]
    fn archive_is_empty_and_emptying_it_is_a_no_op() {
        let svc = empty_service();
        match svc.handle_request(LibraryRequest::ArchiveList) {
            LibraryResponse::ArchiveListing(l) => {
                assert!(l.entries.is_empty());
                assert_eq!(l.total_bytes, 0);
            }
            other => panic!("expected ArchiveListing, got {other:?}"),
        }
        match svc.handle_request(LibraryRequest::ArchiveEmpty { up_to: None }) {
            LibraryResponse::ArchiveEmptied(r) => {
                assert_eq!((r.files_deleted, r.bytes_freed), (0, 0));
                assert!(r.errors.is_empty());
            }
            other => panic!("expected ArchiveEmptied, got {other:?}"),
        }
    }

    #[test]
    fn playlist_list_is_empty_without_playlists() {
        assert!(list(&empty_service()).is_empty());
    }

    #[test]
    fn playlist_list_returns_stored_playlists_sorted() {
        let svc = empty_service();
        for n in ["zeta", "alpha"] {
            svc.handle_request(LibraryRequest::PlaylistNew {
                name: name(n),
                content: String::new(),
            });
        }
        assert_eq!(list(&svc), vec!["alpha".to_string(), "zeta".to_string()]);
    }

    // The PlaylistEntries contract, as the real service's tests state it.

    fn full_hash(prefix: &str, fill: char) -> String {
        format!(
            "sha256:{prefix}{}",
            fill.to_string().repeat(64 - prefix.len())
        )
    }

    fn track_entry(hash: &str) -> PlaylistEntry {
        PlaylistEntry::Track {
            hash: CanonicalHash::try_from(ContentHash::new(hash)).unwrap(),
        }
    }

    /// A stub holding tracks `aaaa..` and two sharing the prefix `ab`, with the
    /// playlist `set` holding `content`.
    fn service_with_playlist(content: &str) -> Arc<LibraryService> {
        let svc = service_with_tracks(&[
            &full_hash("aaaa", 'a'),
            &full_hash("ab", '1'),
            &full_hash("ab", '2'),
        ]);
        svc.handle_request(LibraryRequest::PlaylistNew {
            name: name("set"),
            content: content.to_string(),
        });
        svc
    }

    fn playlist_entries(svc: &LibraryService, playlist: &str) -> LibraryResponse {
        svc.handle_request(LibraryRequest::PlaylistEntries {
            name: name(playlist),
        })
    }

    fn entries_of(resp: LibraryResponse) -> Vec<PlaylistEntry> {
        match resp {
            LibraryResponse::PlaylistEntries(entries) => entries,
            other => panic!("expected PlaylistEntries, got {other:?}"),
        }
    }

    /// The stub answers `ResolveTracks` with the projection's resolver, as the real service does.
    #[test]
    fn resolve_tracks_answers_each_hash_in_order() {
        let a = full_hash("aaaa", 'a');
        let svc = service_with_playlist("");
        let asked: Vec<ContentHash> = ["ab", "aaaa", "ffffffff"]
            .into_iter()
            .map(ContentHash::new)
            .collect();
        match svc.handle_request(LibraryRequest::ResolveTracks {
            hashes: asked.clone(),
        }) {
            LibraryResponse::TracksResolved(entries) => {
                assert_eq!(entries[1], track_entry(&a));
                assert!(matches!(
                    &entries[0],
                    PlaylistEntry::Unresolved {
                        error: EntryError::Ambiguous { .. }
                    }
                ));
                assert!(matches!(
                    &entries[2],
                    PlaylistEntry::Unresolved {
                        error: EntryError::Unknown { .. }
                    }
                ));
                assert_eq!(entries.len(), asked.len());
            }
            other => panic!("expected TracksResolved, got {other:?}"),
        }
        let refused = svc.handle_request(LibraryRequest::ResolveTracks { hashes: vec![] });
        assert!(
            matches!(
                refused,
                LibraryResponse::Error(ProtocolError::InvalidRequest { .. })
            ),
            "{refused:?}"
        );
    }

    #[test]
    fn playlist_entries_keep_order_and_duplicates_of_mixed_short_and_full_lines() {
        let a = full_hash("aaaa", 'a');
        let b1 = full_hash("ab", '1');
        let content =
            format!("# a set\naaaaaaaa  Artist - Title  [3:00]\n\n{b1}\nsha256:aaaa\n{a}\n");
        let svc = service_with_playlist(&content);
        assert_eq!(
            entries_of(playlist_entries(&svc, "set")),
            vec![
                track_entry(&a),
                track_entry(&b1),
                track_entry(&a),
                track_entry(&a),
            ]
        );
    }

    #[test]
    fn playlist_entries_report_unresolved_entries_in_place() {
        let a = full_hash("aaaa", 'a');
        let svc = service_with_playlist("ffffffff\naaaaaaaa\nab\n");
        assert_eq!(
            entries_of(playlist_entries(&svc, "set")),
            vec![
                PlaylistEntry::Unresolved {
                    error: EntryError::Unknown {
                        hash: ContentHash::new("ffffffff")
                    }
                },
                track_entry(&a),
                PlaylistEntry::Unresolved {
                    error: EntryError::Ambiguous {
                        hash: ContentHash::new("ab"),
                        candidates: vec![
                            ContentHash::new(full_hash("ab", '1')),
                            ContentHash::new(full_hash("ab", '2')),
                        ],
                    }
                },
            ]
        );
    }

    #[test]
    fn playlist_entries_leave_the_file_byte_identical() {
        let content =
            "# a set\r\naaaaaaaa  Artist - Title\n\nffffffff\n  ab\t x\nno newline at end";
        let svc = service_with_playlist(content);
        let _ = playlist_entries(&svc, "set");
        let resp = svc.handle_request(LibraryRequest::PlaylistGet { name: name("set") });
        assert!(matches!(resp, LibraryResponse::PlaylistContent(c) if c == content));
    }

    #[test]
    fn playlist_entries_of_missing_playlist_is_playlist_not_found() {
        let svc = service_with_playlist("");
        let resp = playlist_entries(&svc, "nope");
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::PlaylistNotFound { .. })
            ),
            "{resp:?}"
        );
    }

    // The ADR-027 contract, stated once in `playlist_edit::contract`.

    fn contract_setup(content: &str) -> playlist_edit::contract::Handler {
        let svc = service_with_playlist(content);
        Box::new(move |request| svc.handle_request(request))
    }

    playlist_edit::playlist_contract_tests!(contract_setup);

    // The ADR-055 track bin contract, stated once in `playlist_edit::track_bin_contract`.

    fn track_bin_setup() -> playlist_edit::contract::Handler {
        use playlist_edit::track_bin_contract::{one, two, BLOB_BYTES};
        let svc = empty_service();
        for (hash, title) in [(one(), "One"), (two(), "Two")] {
            let facts = [
                MusicValue::Artist(music_facts::Artist::new("Artist")),
                MusicValue::Title(music_facts::Title::new(title)),
                MusicValue::FileSizeBytes(storage_primitives::ByteSize::new(BLOB_BYTES)),
            ];
            for fact in facts {
                svc.project(&hash, fact, svc.user_source(), Operation::Assert);
            }
        }
        Box::new(move |request| svc.handle_request(request))
    }

    playlist_edit::track_bin_contract_tests!(track_bin_setup);

    #[test]
    fn playlist_replace_creates_a_missing_playlist_like_the_real_service() {
        let svc = empty_service();
        let resp = svc.handle_request(LibraryRequest::PlaylistReplace {
            name: name("fresh"),
            content: "x\n".to_string(),
        });
        assert!(matches!(resp, LibraryResponse::PlaylistContent(_)));
        assert_eq!(list(&svc), vec!["fresh".to_string()]);
    }
}

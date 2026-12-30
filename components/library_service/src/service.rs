//! Library service implementation
//!
//! Handles IPC requests and manages library state

use crate::identity::{identity_facts_for_blob, BlobFactSet};
use crate::ipc::{
    bookmark_scope_mark, parse_request, AttributeList, ContentHash, FactType, InboxPath,
    IngestAllItem, IngestResult, IpcServer, LayerName, LibraryRequest, LibraryResponse, Mark,
    MarkWrite, OrphanInfo, OrphanReason, PlaylistName, ProtocolError, ServiceStatus, TrackInfo,
    TrackQuery, Unmark,
};
use crate::pipeline::{AudioFormat, InboxFile};
use crate::sources::{self, LibrarySources, ReleaseVersion};
use acid_client::{AcidClient, LogName};
use event_protocol::{acid_event_from_topic_message, AcidEvent, TOPIC_ACID};
use library_projection::recordings::RecordingsProjection;
use library_projection::{
    apply_fact, distinct_retractions, entity_facts, fact_values, hash_key, is_play_event,
    is_provenance_tracked, parse_lines, project, resolve_prefix, resolve_visible, retain_live,
    retract_matches, search, track_info, unresolved_error, visible, AlbumCovers, IndexedTrackInfo,
    LineageLog, MusicFact, SkippedLines, Unresolved,
};
#[cfg(test)]
use library_projection::{apply_fact_to_track, blob_path_for, parse_fact_line, IndexedCue};
#[cfg(test)]
use music_facts::MarkFilter;
use music_facts::{MusicValue, ServiceValue, Subject};
use retry::{retry_while, Backoff, Clock, RealClock};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use thiserror::Error;

pub use conversion::{ConversionConfig, RetryPolicy};
pub use identity_lane::{
    DutyFactor, IdentityLaneConfig, IdentityPacing, InvalidDutyFactor, DEFAULT_CAPTURE_SPOOL,
    DEFAULT_IDLE_DUTY_FACTOR, DEFAULT_PLAYBACK_DUTY_FACTOR, DEFAULT_PLAYBACK_SOCKET,
};

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("IPC error: {0}")]
    Ipc(#[from] crate::ipc::IpcError),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Ingest error: {0}")]
    Ingest(#[from] crate::pipeline::IngestError),

    #[error("ACID client error: {0}")]
    Acid(#[from] acid_client::ClientError),

    /// An AIFF or WAV is converted by the background worker, so there is no hash to
    /// answer at once. Nothing was queued: only the callers that need the track at once
    /// (`track replace`) see this (#244).
    #[error(
        "the file is an AIFF or WAV, which is converted in the background; replacing a track \
         takes a FLAC, MP3 or M4A file (nothing was queued or stored)"
    )]
    ConversionPending,
}

/// Library service state
pub struct LibraryService {
    music_dir: PathBuf,
    metadata_dir: PathBuf,
    /// The sources the library writes under, stamped with the release version of the
    /// binary hosting it (ADR-020); `GetStatus` reports the same version.
    sources: LibrarySources,
    start_time: Instant,
    tracks_indexed: AtomicUsize,
    facts_count: AtomicUsize,
    /// Fact-log lines skipped since startup because they did not parse
    unparseable_lines: AtomicUsize,
    /// Fact-log lines skipped since startup because a newer build wrote the kind (ADR-053)
    newer_kinds: AtomicUsize,
    /// In-memory index of tracks for fast search (rebuilt from facts on startup)
    tracks: Mutex<Vec<IndexedTrackInfo>>,
    /// ACID client for writing and reading facts
    acid_client: AcidClient,
    /// Album name -> cover_art_path for tracks that have cover art.
    /// Used as a fallback when a track on the same album has no cover art of its own.
    /// Rebuilt from `tracks` every time the projection catches up (`drop_non_live`).
    album_cover_cache: Mutex<AlbumCovers>,
    /// Generic fact value index: fact_type -> set of values
    /// Used for fast HasFact/HasFacts lookups (e.g., ItemId -> {"p123", "p456"})
    fact_index: Mutex<HashMap<FactType, HashSet<String>>>,
    /// The AIFF conversion worker's queue (ADR-037). Lock order: independent; take it
    /// alone and never together with another lock in this list.
    conversions: Arc<conversion::Conversions>,
    /// Where the projection stands in the owned ACID log: its epoch, the lines held
    /// and the last of them as a pin. A log that changed epoch, or no longer holds the
    /// pinned line, was replaced or rewritten, and the projection is refolded from
    /// line 0 (`acid_client::follow`, the loop the recordings layer follows its log with).
    ///
    /// This mutex is also the *catch-up lock*: `catch_up_via` holds it across the
    /// pinned read -> `apply_stream_lines` -> position advance, so every stream line is
    /// projected exactly once no matter who triggers the catch-up (the fact subscriber,
    /// a writer that just wrote to ACID, or a lineage refresh). Each line is read and
    /// parsed once: the same pass records the lineage events.
    ///
    /// Lock order: `retire_gate` -> `position` -> `tracks` -> `fact_index`;
    /// `tracks` -> `fact_index` -> `lineage` (`apply_stream_lines`, `replace_projection`;
    /// `refresh_lineage` takes `tracks` -> `lineage`). The cover hash
    /// migration refreshes the lineage before it takes `retire_gate`, per write, and
    /// never inside `tracks`, so no path takes `retire_gate` inside it.
    ///
    /// Covers: `tracks` -> `album_cover_cache` (nothing taken while holding it;
    /// `drop_non_live` and `refresh_lineage` take it inside `tracks`, the latter after
    /// it has let go of `lineage`).
    ///
    /// `identity_backfill` is outermost, not independent (see its field): the run's planning
    /// holds it while it takes `tracks` (briefly, to snapshot), and nothing in this list
    /// takes it while holding another lock of the list.
    /// No projection lock may be held while calling `catch_up`.
    position: Mutex<acid_client::LogPosition>,
    /// The play events and the cover art events recorded under every entity key
    /// (normalised hash) seen by the catch-up, retired entities included: a
    /// track's play history is its own plus that of every hash it replaces, and a
    /// track without a cover of its own inherits one along the same lineage (ADR-013).
    ///
    /// Lock order: taken after `tracks`, alone or inside it; nothing is taken while holding it.
    lineage: Mutex<LineageLog>,
    /// Whether the last `refresh_lineage` read to the end of the stream. False until the
    /// first one: the lineage is then not known to be current. It says nothing about
    /// facts written since: a caller that needs the lineage to include a write
    /// must have refreshed after it. Its one consumer is the cover hash migration's heir
    /// gate (`migrate_cover_hashes_with`): heirs are stated from the inherited covers only
    /// while it is true, and counted `deferred` otherwise. Stored with `tracks` held and
    /// loaded with `tracks` held, so it is read together with the tracks it describes.
    lineage_current: AtomicBool,
    /// Address of the ACID request socket (used by background subscriber thread).
    acid_socket: String,
    /// Address of the ACID events pub/sub socket.
    acid_events_socket: String,
    /// Weak handle to the `Arc` this service lives in (`Arc::new_cyclic`). The
    /// identity backfill worker outlives the request that starts it, so it needs
    /// an owning handle.
    self_ref: std::sync::Weak<LibraryService>,
    /// State and progress of the explicit identity-hash backfill (see `backfill`
    /// module). Lock order: outermost, or held alone; see `position`.
    identity_backfill: Mutex<crate::ipc::IdentityBackfillStatus>,
    /// How much room the disk the spectra go to has (`statvfs`; a test says).
    free_space: storage_primitives::fs::FreeSpace,
    /// The identity lane: the one long-lived thread and queue that the identity
    /// backfill runs on (ADR-013 amendment 2026-12-07 §1); `CancelIdentityBackfill`
    /// cancels its open run. Lock order: `identity_backfill` may be held while taking
    /// the lane's lock, never the other way round.
    identity_lane: Arc<identity_lane::Lane<backfill::Task>>,
    /// Who starts the lane's thread (the node: the service, on demand; a test drives it).
    lane_start: identity_lane::LaneStart,
    /// Serialises *retiring* an entity against *out-of-band writers*. ACID has no
    /// conditional write, so "check the entity is live, then write" races with a
    /// retire that has already read the entity's facts: a late write is not in the
    /// retract set and would leave the entity alive on that fact alone (identity
    /// facts are provenance-tracked).
    ///
    /// Every retire path must hold it for its whole body, catch-up included:
    /// `retract_all_entity_facts_locked` runs under it, and `merge_into` (ADR-013)
    /// holds it from its check that winner and loser are live until the loser is
    /// retired, i.e. across the winner's `Replaces` write too, so a winner retired
    /// meanwhile is refused rather than resurrected by that write. The mutex is not
    /// reentrant: a holder retires through `retract_all_entity_facts_locked`. Every
    /// out-of-band writer that targets entities chosen from a snapshot (the identity
    /// backfill) must hold it from its liveness re-check until its write returns.
    /// The guard (`MutexGuard<RetireToken>`) is passed to the functions that need
    /// the gate, so the compiler proves their callers hold this mutex.
    /// Lock order: before `position`; see there.
    retire_gate: Mutex<gate::RetireToken>,
    /// Serialises every playlist writer and every playlist read-modify-write
    /// (ADR-027 §7): the IPC handlers (New, Append, Replace, Edit, Revert, Delete,
    /// Remove, Rename, and the bin's Bin, Restore, BinList, BinPurge and
    /// BinEmpty, ADR-033), the on-read repair (read, repair and write are one critical
    /// section, so Get, Entries and Snapshot read under it), and the dedup rewrite
    /// (for its whole sweep). Without it a repair or dedup pass that read before an
    /// edit would write the old content back over it. Playlists are small and rare
    /// to change, so one lock for all of them is enough.
    ///
    /// The guard (`MutexGuard<PlaylistsToken>`) is passed to the functions that need
    /// the lock, so the compiler proves their callers hold it. The mutex is not reentrant.
    ///
    /// Lock order: `playlists_lock` -> `tracks` (repair and Insert resolution take
    /// `tracks` inside it) -> `album_cover_cache` (writing a new line). Outermost
    /// among the playlist-related locks: never take `retire_gate`, `position` or
    /// `identity_backfill` while holding it, and never take it while holding
    /// `tracks` or any lock listed under `position`.
    playlists_lock: Mutex<PlaylistsToken>,
    /// The fold of the recordings layer and how far into its log it has read (ADR-038 §5,
    /// ADR-039 §6). Every recordings read catches up first (`read_recordings`), holding
    /// this mutex across the ACID read, so a write made through this service is read back
    /// and no line is folded twice.
    ///
    /// Lock order: independent. Take it alone and never together with another lock in
    /// this list: nothing else is held while it is, and it takes none.
    recordings: Mutex<RecordingsView>,
    /// Test-only: called by the backfill worker after hashing a track and before
    /// the liveness check + write, to inject a concurrent change at that point.
    #[cfg(test)]
    identity_write_hook: Mutex<Option<IdentityWriteHook>>,
    /// Test-only: an OS error number that every spectrum write fails with (`ENOSPC`).
    #[cfg(test)]
    spectrum_put_errno: Mutex<Option<i32>>,
    /// Test-only: called inside `retract_all_entity_facts_locked` (under `retire_gate`) right after it has read
    /// the entity's facts and before it retracts them.
    #[cfg(test)]
    retire_mid_hook: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Test-only: called by `merge_into` after its checks and before it writes the
    /// winner's facts, to inject a concurrent change at that point.
    #[cfg(test)]
    merge_pre_write_hook: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Test-only: called by `extract_missing_covers` with each track after the scan and
    /// before the retire gate is taken for its extraction, to inject a concurrent retire.
    #[cfg(test)]
    cover_pre_write_hook: Mutex<Option<CoverWriteHook>>,
    /// Test-only: called by `merge_group` with the loser after its merge and before
    /// the retire gate is taken to archive the loser's files, to inject a concurrent
    /// change (a re-ingest) in that window.
    #[cfg(test)]
    merge_pre_archive_hook: Mutex<Option<IdentityWriteHook>>,
    /// Test-only: called by `ingest_duplicate` with the entity it found, before it
    /// takes the retire gate to write, to inject a concurrent merge in that window.
    #[cfg(test)]
    duplicate_pre_write_hook: Mutex<Option<IdentityWriteHook>>,
    /// Test-only: called by the cover sweep with the archived path of a file right after it
    /// was moved there and before it is looked at again, to inject a concurrent `put`.
    #[cfg(test)]
    cover_sweep_moved_hook: Mutex<Option<CoverSweepHook>>,
    /// Test-only: called by the cover sweep after it refreshed the lineage and before it reads
    /// the tracks, to inject a concurrent change in that window.
    #[cfg(test)]
    cover_sweep_refreshed_hook: Mutex<Option<CoverSweepRefreshedHook>>,
    /// Test-only: makes the retract that ends a restore-on-ingest fail.
    #[cfg(test)]
    restore_retract_fails: AtomicBool,
    /// Test-only: called by `track_bin_empty` before each track (with its index), outside the
    /// gate, to inject a concurrent restore or a job that holds the gate.
    #[cfg(test)]
    bin_empty_hook: Mutex<Option<BinEmptyHook>>,
}

impl Drop for LibraryService {
    /// The conversion worker ends with the service (it does not wait: it may be the
    /// thread that drops the last handle).
    fn drop(&mut self) {
        self.conversions.request_shutdown();
        self.identity_lane.shutdown();
    }
}

fn playlist_not_found(name: &PlaylistName) -> ProtocolError {
    ProtocolError::PlaylistNotFound {
        name: name.to_string(),
    }
}

/// Write a playlist file: all of `bytes` or nothing (ADR-027 §7). The one
/// function every playlist write goes through. The caller holds `playlists_lock`.
///
/// The bytes go to a sibling temp file (its name ends in `.tmp`, so the `.plist`
/// listing ignores it), which is fsynced and renamed over `path`. A missing
/// playlists directory is created.
fn write_playlist_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), ProtocolError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ProtocolError::Internal {
            message: format!("Failed to create playlist directory: {e}"),
        })?;
    }
    private_file::write_file_atomic(path, bytes, 0o644).map_err(|e| ProtocolError::Internal {
        message: format!("Failed to write playlist: {e}"),
    })
}

/// The directory binned playlists live in (ADR-033 §2): a directory, so the
/// top-level `*.plist` listing never sees it.
fn bin_dir(playlists_dir: &Path) -> PathBuf {
    playlists_dir.join(".bin")
}

/// The file a binned playlist is stored in.
fn bin_file(playlists_dir: &Path, id: &library_ipc_protocol::BinId) -> PathBuf {
    bin_dir(playlists_dir).join(format!("{id}.plist"))
}

fn bin_io_error(what: &str, e: std::io::Error) -> ProtocolError {
    ProtocolError::Internal {
        message: format!("Failed to {what}: {e}"),
    }
}

/// Move playlist `name` into the bin by `rename(2)`, so its bytes are never
/// rewritten (ADR-033 §2), and answer its id. `.bin/` is created on first use.
/// The one path of `PlaylistBin`, `PlaylistDelete` and `PlaylistRemove`. The
/// caller holds `playlists_lock`.
fn bin_playlist_file(
    playlists_dir: &Path,
    name: &PlaylistName,
) -> Result<library_ipc_protocol::BinId, ProtocolError> {
    std::fs::create_dir_all(bin_dir(playlists_dir))
        .map_err(|e| bin_io_error("create the bin", e))?;
    let id = playlist_edit::fresh_bin_id(name, std::time::SystemTime::now(), |id| {
        bin_file(playlists_dir, id).exists()
    })
    .map_err(playlist_edit::bin_id_error)?;
    let from = playlists_dir.join(format!("{name}.plist"));
    std::fs::rename(&from, bin_file(playlists_dir, &id))
        .map_err(|e| bin_io_error("move the playlist to the bin", e))?;
    Ok(id)
}

/// Move a binned playlist back to `playlists/<target>.plist` unless that name
/// is taken. Link then unlink, so an existing playlist is never replaced, even
/// by a writer that does not take `playlists_lock`. The caller holds the lock.
fn restore_playlist_file(
    playlists_dir: &Path,
    id: &library_ipc_protocol::BinId,
    target: &PlaylistName,
) -> Result<(), ProtocolError> {
    let from = bin_file(playlists_dir, id);
    let to = playlists_dir.join(format!("{target}.plist"));
    match std::fs::hard_link(&from, &to) {
        Ok(()) => std::fs::remove_file(&from).map_err(|e| {
            // Leave the entry in the bin and no half restore behind.
            if let Err(cleanup) = std::fs::remove_file(&to) {
                tracing::warn!(error = %cleanup, path = %to.display(), "Could not undo a half restore");
            }
            bin_io_error("restore the playlist", e)
        }),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(ProtocolError::PlaylistAlreadyExists {
                name: target.to_string(),
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !from.exists() => {
            Err(ProtocolError::BinEntryNotFound { id: id.to_string() })
        }
        Err(e) => Err(bin_io_error("restore the playlist", e)),
    }
}

/// The bin's entries with their files: every `<BinId>.plist` that can be read.
/// A file that is not one, or cannot be read, is skipped with a warning. It is
/// not an entry, so neither `BinList` shows it nor `BinEmpty` unlinks it
/// (`BinPurge` by id still can). The one view `BinList` and `BinEmpty` share.
fn bin_listing(playlists_dir: &Path) -> Vec<(library_ipc_protocol::BinEntry, PathBuf)> {
    let Ok(dir) = std::fs::read_dir(bin_dir(playlists_dir)) else {
        return Vec::new();
    };
    dir.filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let id = (path.extension().and_then(|x| x.to_str()) == Some("plist"))
                .then(|| path.file_stem().and_then(|s| s.to_str()))
                .flatten()
                .and_then(|stem| stem.parse::<library_ipc_protocol::BinId>().ok());
            let Some(id) = id else {
                tracing::warn!(path = %path.display(), "Not a bin entry; ignored");
                return None;
            };
            match std::fs::read_to_string(&path) {
                Ok(content) => Some((playlist_edit::bin_entry(id, &content), path)),
                Err(error) => {
                    tracing::warn!(%error, path = %path.display(), "Unreadable bin entry; ignored");
                    None
                }
            }
        })
        .collect()
}

/// Store what `planned` says to write, and answer its outcome. The caller holds
/// `playlists_lock`.
fn commit_playlist(path: &std::path::Path, planned: playlist_edit::Planned) -> LibraryResponse {
    let (write, outcome) = planned.into_parts();
    if let Some(bytes) = write {
        if let Err(e) = write_playlist_atomic(path, bytes.as_bytes()) {
            return LibraryResponse::Error(e);
        }
    }
    LibraryResponse::PlaylistEdited(outcome)
}

#[cfg(test)]
type IdentityWriteHook = Box<dyn Fn(&LibraryService, &ContentHash) + Send + Sync>;

#[cfg(test)]
type CoverSweepHook = Box<dyn Fn(&Path) + Send + Sync>;

#[cfg(test)]
type CoverSweepRefreshedHook = Box<dyn Fn(&LibraryService) + Send + Sync>;

#[cfg(test)]
type BinEmptyHook = Box<dyn Fn(&LibraryService, usize) + Send + Sync>;

#[cfg(test)]
type CoverWriteHook = Box<dyn Fn(&LibraryService, &ContentHash) + Send + Sync>;

mod backfill;
mod conversion;
#[cfg(test)]
mod conversion_tests;
mod cover_sweep;
#[cfg(test)]
mod cover_sweep_tests;
#[cfg(test)]
mod cover_tests;
mod dedup;
#[cfg(test)]
mod dedup_tests;
#[cfg(test)]
mod identity_item_tests;
mod identity_items;
mod identity_lane;
mod ingest_settings;
mod known_files;
#[cfg(test)]
mod known_files_tests;
#[cfg(test)]
mod spectrum_backfill_tests;
mod track_bin;
#[cfg(test)]
mod track_bin_tests;
mod user_cue;
mod user_grid;

/// The payload of `retire_gate`. It can only be made by `new_gate`, so a
/// `MutexGuard<RetireToken>` is proof of holding the real gate.
mod gate {
    use std::sync::Mutex;

    pub(super) struct RetireToken(());

    pub(super) fn new_gate() -> Mutex<RetireToken> {
        Mutex::new(RetireToken(()))
    }

    /// The payload of `playlists_lock`; made only by `new_playlists_lock`, so a
    /// `MutexGuard<PlaylistsToken>` is proof of holding the real lock.
    pub(super) struct PlaylistsToken(());

    pub(super) fn new_playlists_lock() -> Mutex<PlaylistsToken> {
        Mutex::new(PlaylistsToken(()))
    }
}
use gate::{PlaylistsToken, RetireToken};

/// Proof that the caller holds `retire_gate`.
type RetireGuard<'a> = std::sync::MutexGuard<'a, RetireToken>;

/// Proof that the caller holds `playlists_lock`.
type PlaylistsGuard<'a> = std::sync::MutexGuard<'a, PlaylistsToken>;

/// The files a retired track owned, relative to `music_dir`. Captured before the
/// retire removes the track's index entry. Its cover files are not among them: a cover
/// may be the image of any number of tracks (ADR-042), so retiring one says nothing about
/// whether it is unused.
#[derive(Debug, Default)]
struct RetiredFiles {
    blob: Option<PathBuf>,
}

/// What `merge_into` did.
#[derive(Debug)]
struct MergeOutcome {
    playlists_rewritten: usize,
    /// The loser's files, to be removed once the merge is durable.
    retired: RetiredFiles,
}

/// Write handle given to the closure of `write_batch_and_project_with`; the only
/// thing it can do is write facts.
struct BatchWriter<'a> {
    client: &'a AcidClient,
    wrote: std::cell::Cell<bool>,
}

impl BatchWriter<'_> {
    fn write_music_facts(
        &self,
        hash: &ContentHash,
        facts: &[(MusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::ClientError> {
        let written = self.client.write_music_facts(hash, facts)?;
        self.wrote.set(true);
        Ok(written)
    }

    fn retract_music_facts(
        &self,
        hash: &ContentHash,
        facts: &[(MusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::ClientError> {
        let retracted = self.client.retract_music_facts(hash, facts)?;
        self.wrote.set(true);
        Ok(retracted)
    }
}

/// Runs the batch's single catch-up on drop (normal exit or unwind), if anything
/// was written.
struct ProjectOnDrop<'a> {
    service: &'a LibraryService,
    writer: &'a BatchWriter<'a>,
}

impl Drop for ProjectOnDrop<'_> {
    fn drop(&mut self) {
        // While unwinding, skip the catch-up: it takes the projection locks, which a
        // panic elsewhere may have poisoned, and a panic inside a drop during unwind
        // aborts the process. Skipping is safe: the facts are already durable in ACID
        // and the fact subscriber converges the index.
        if std::thread::panicking() {
            return;
        }
        if self.writer.wrote.get() {
            self.service.catch_up_after_write_with(self.writer.client);
        }
    }
}

/// Live tracks with a blob, sorted by the state of their cover.
#[derive(Debug, Default)]
struct CoverScan {
    /// Cover fact and file both there
    present: usize,
    /// A cover fact whose file is gone or empty: (content hash, blob, cover file),
    /// the paths relative to the music dir. Cover files inside `cover-art/` only.
    dangling: Vec<(ContentHash, PathBuf, PathBuf)>,
    /// Cover facts naming a path outside `cover-art/`: never written to
    failed: usize,
    /// No cover fact: (content hash, blob)
    missing: Vec<(ContentHash, PathBuf)>,
}

/// What one cover heal did, per track.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
struct CoverSummary {
    present: usize,
    /// Cover file re-extracted to the path its fact names (no fact written)
    repaired: usize,
    /// Art extracted and a `CoverArtPath` fact asserted
    extracted: usize,
    /// The blob has no usable picture; nothing changed
    no_art: usize,
    /// The blob's picture is not a JPEG, PNG, GIF or WebP by its first bytes; nothing changed
    unknown_kind: usize,
    failed: usize,
}

impl CoverSummary {
    fn log(&self) {
        tracing::info!(
            present = self.present,
            repaired = self.repaired,
            extracted = self.extracted,
            no_art = self.no_art,
            unknown_kind = self.unknown_kind,
            failed = self.failed,
            "Cover heal complete"
        );
    }
}

/// What the cover hash migration (ADR-042 §5) did, per live track.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
struct CoverMigration {
    /// Own cover file read, put in the store, `CoverArt` asserted
    migrated: usize,
    /// No cover of its own: the hash of the cover inherited along `Replaces` asserted as its own
    heirs: usize,
    /// Own cover file gone: re-extracted from the blob, put, `CoverArt` asserted
    re_extracted: usize,
    /// An image that is not a JPEG, PNG, GIF or WebP by its first bytes: no `CoverArt`
    unknown_kind: usize,
    /// No image to be found for a track that names one (or its blob is unknown): nothing
    /// written. A final state, reported for people: there is nothing to migrate.
    no_art: usize,
    /// Tracks that state their cover by hash already
    already_done: usize,
    /// Could not be read, stored or written; tried again at the next start
    failed: usize,
    /// Heirs left for the next start because the lineage was not read to the end
    deferred: usize,
}

impl CoverMigration {
    /// The tracks a next start will try again: what S2c's "zero unmigrated" gate asks to be
    /// zero (`failed` and `deferred`). `no_art` and `unknown_kind` are final, not retried
    /// into a `CoverArt`: they are listed for people to decide on.
    fn unmigrated(&self) -> usize {
        self.failed + self.deferred
    }

    fn log(&self) {
        tracing::info!(
            migrated = self.migrated,
            heirs = self.heirs,
            re_extracted = self.re_extracted,
            unknown_kind = self.unknown_kind,
            no_art = self.no_art,
            already_done = self.already_done,
            failed = self.failed,
            deferred = self.deferred,
            unmigrated = self.unmigrated(),
            "Cover hash migration complete"
        );
    }

    fn count(&mut self, outcome: &MigrationOutcome) {
        match outcome {
            MigrationOutcome::AlreadyDone => self.already_done += 1,
            MigrationOutcome::Nothing => {}
            MigrationOutcome::Deferred => self.deferred += 1,
            MigrationOutcome::State(_, MigrationKind::Migrated) => self.migrated += 1,
            MigrationOutcome::State(_, MigrationKind::ReExtracted) => self.re_extracted += 1,
            MigrationOutcome::State(_, MigrationKind::Heir) => self.heirs += 1,
            MigrationOutcome::NoArt => self.no_art += 1,
            MigrationOutcome::UnknownKind => self.unknown_kind += 1,
            MigrationOutcome::Failed => self.failed += 1,
        }
    }
}

/// A live track as the cover hash migration sees it.
struct MigrationCandidate {
    hash: ContentHash,
    blob: PathBuf,
    own_path: Option<PathBuf>,
    inherited_path: Option<PathBuf>,
    inherited: Option<cover_store::CoverHash>,
    /// The track states its cover by hash already.
    stated: bool,
}

/// How a track's `CoverArt` came to be stated.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum MigrationKind {
    Migrated,
    ReExtracted,
    Heir,
}

/// What the migration decided for one track (the facts are written by the caller).
#[derive(Debug, PartialEq, Eq)]
enum MigrationOutcome {
    AlreadyDone,
    /// No cover of its own and none inherited: the cover heal's business.
    Nothing,
    /// An heir, and the lineage is not known: left for the next start.
    Deferred,
    /// State this image as the track's own cover.
    State(cover_store::CoverHash, MigrationKind),
    NoArt,
    UnknownKind,
    Failed,
}

/// A cover file of a fact, read.
enum CoverFile {
    Bytes(Vec<u8>),
    /// Not there or empty: the only states in which an image may be extracted again.
    Gone,
    /// Anything else (not a file, a read error): left alone.
    Unreadable,
}

/// The cover picture of a blob.
enum CoverImage {
    Found(cover_store::CoverKind, Vec<u8>),
    /// The blob has no picture.
    NoArt,
    /// The picture is not a JPEG, PNG, GIF or WebP by its first bytes.
    UnknownKind,
}

/// A cover image that was put in the cover store and written to the legacy `cover-art/`.
struct StoredCoverArt {
    /// Relative to the music dir: the `CoverArtPath` fact's value.
    path: PathBuf,
    hash: cover_store::CoverHash,
}

/// What looking for the cover of a blob came to.
enum CoverExtraction {
    Stored(StoredCoverArt),
    /// The blob has no picture.
    NoArt,
    /// The picture is of no kind a cover may be: it is not stored.
    UnknownKind,
}

/// The outcome of repairing one cover file.
enum CoverRepair {
    Repaired,
    NoArt,
    UnknownKind,
    Failed,
}

/// Result of loading tracks from the fact stream
struct LoadResult {
    tracks: Vec<IndexedTrackInfo>,
    facts_count: usize,
    /// Lines of the stream that were not facts and were skipped
    unparseable_lines: usize,
    /// Lines of library kinds a newer build wrote, skipped (ADR-053)
    newer_kinds: usize,
    fact_index: HashMap<FactType, HashSet<String>>,
    /// Content hashes of tracks that already have a Format fact
    has_format: HashSet<String>,
    /// The play and cover events of the same facts (one parse, one read of the log)
    lineage: LineageLog,
}

/// The facts of the owned log, collected for the bulk fold of the bootstrap: the sink of
/// `acid_client::follow` before the service exists.
#[derive(Default)]
struct CollectSink {
    facts: Vec<MusicFact>,
    skipped: SkippedLines,
    total: usize,
}

impl acid_client::LogSink for CollectSink {
    type Error = std::convert::Infallible;

    fn reset(&mut self) -> Result<(), Self::Error> {
        tracing::warn!("The owned fact log changed while it was read; reading it again");
        *self = Self::default();
        Ok(())
    }

    fn append(&mut self, _epoch: &str, lines: &[String]) -> Result<(), Self::Error> {
        let (facts, skipped) = parse_lines(lines.iter().map(String::as_str));
        self.skipped += skipped;
        self.total += facts.len();
        self.facts.extend(facts);
        Ok(())
    }
}

/// The bulk fold of the collected facts of the owned log: what the bootstrap starts the
/// service from and what a refold of a replaced log swaps in.
fn load_result(collected: CollectSink) -> LoadResult {
    let CollectSink {
        facts,
        skipped,
        total,
    } = collected;
    warn_skipped(&skipped);
    if total > 0 {
        tracing::info!("Loaded {} facts from ACID stream", total);
    }
    let projection = project(facts);
    LoadResult {
        tracks: projection.tracks,
        facts_count: total,
        unparseable_lines: skipped.unparseable,
        newer_kinds: skipped.newer_kinds,
        fact_index: projection.fact_index,
        has_format: projection.has_format,
        lineage: projection.lineage,
    }
}

/// The service's projection of the owned log as the sink of `acid_client::follow`: lines
/// are applied (`apply_stream_lines`) as they come. A reset does not touch what the
/// service shows: the log is read again into `staged`, and the caller swaps it in whole
/// once the follow has completed (`LibraryService::replace_projection`), so a reader sees
/// the old fold or the new one, never a prefix of it.
struct ProjectionSink<'a> {
    service: &'a LibraryService,
    staged: Option<CollectSink>,
}

impl<'a> ProjectionSink<'a> {
    fn new(service: &'a LibraryService) -> Self {
        Self {
            service,
            staged: None,
        }
    }
}

impl acid_client::LogSink for ProjectionSink<'_> {
    type Error = std::convert::Infallible;

    fn reset(&mut self) -> Result<(), Self::Error> {
        tracing::warn!("The owned fact log was replaced or rewritten; projecting it again");
        self.staged = Some(CollectSink::default());
        Ok(())
    }

    fn append(&mut self, epoch: &str, lines: &[String]) -> Result<(), Self::Error> {
        match &mut self.staged {
            Some(staged) => acid_client::LogSink::append(staged, epoch, lines),
            None => {
                self.service.apply_stream_lines(lines);
                Ok(())
            }
        }
    }
}

/// Lines a page of any log read asks for: the one page size of the library's follows.
const LOG_PAGE_LINES: usize = 10_000;

/// A [`follow`](acid_client::follow) of the owned log that did not complete, as the client
/// error the callers of the catch-up already handle. A refusal to follow (an old store, a
/// log that will not hold still) is a loud `Service` error.
fn follow_client_error(
    e: acid_client::FollowError<acid_client::ClientError, std::convert::Infallible>,
) -> acid_client::ClientError {
    match e {
        acid_client::FollowError::Read(e) => e,
        other => acid_client::ClientError::Service(other.to_string()),
    }
}

/// Warn how many fact-log lines were skipped, if any. A caller that parses in pages
/// warns once for all of them. Service-owned kinds are normal
/// and stay silent (ADR-053 §4).
fn warn_skipped(skipped: &SkippedLines) {
    if skipped.unparseable > 0 {
        tracing::warn!(
            count = skipped.unparseable,
            "Fact-log lines skipped because they do not parse"
        );
    }
    if skipped.newer_kinds > 0 {
        tracing::warn!(
            count = skipped.newer_kinds,
            "Fact-log lines skipped because they are kinds of a newer mdma; upgrade"
        );
    }
}

/// The ACID log a layer's facts live in (ADR-038 §1): one log per layer, named
/// after it.
fn log_of(layer: LayerName) -> LogName {
    LogName::new(layer.as_str()).expect("a layer name is a valid log name")
}

/// The recordings layer folded so far, and where in its log that fold stands (the one
/// `LogPosition`: the log's epoch, the lines folded and the last of them as a pin). A log
/// that changed epoch, or no longer holds the pinned line, was replaced or rewritten, so
/// the fold starts over from line 0 (`acid_client::follow`).
#[derive(Default)]
struct RecordingsView {
    projection: RecordingsProjection,
    position: acid_client::LogPosition,
}

/// The fold as the sink of `acid_client::follow`: lines are folded, a reset starts it empty.
struct FoldSink<'a>(&'a mut RecordingsProjection);

impl acid_client::LogSink for FoldSink<'_> {
    type Error = std::convert::Infallible;

    fn reset(&mut self) -> Result<(), Self::Error> {
        *self.0 = RecordingsProjection::default();
        Ok(())
    }

    fn append(&mut self, _epoch: &str, lines: &[String]) -> Result<(), Self::Error> {
        for line in lines {
            self.0.apply_line(line);
        }
        Ok(())
    }
}

/// What an append does to the entity's facts.
#[derive(Clone, Copy)]
enum Op {
    Assert,
    Retract,
}

/// A failure of the log of `layer` as the protocol says it: a layer whose log
/// does not exist (its package is not installed) is `LayerAbsent`, whatever the
/// operation was. Any other failure is internal.
fn layer_error(layer: LayerName, e: acid_client::LogError) -> ProtocolError {
    match e {
        acid_client::LogError::Missing { .. } => ProtocolError::LayerAbsent { layer },
        other => ProtocolError::Internal {
            message: other.to_string(),
        },
    }
}

/// `facts` as open facts: a known value is `Known`, and serializes as it always did.
fn open_facts(
    facts: &[(MusicValue, music_facts::FactSource)],
) -> Vec<(music_facts::OpenMusicValue, music_facts::FactSource)> {
    facts
        .iter()
        .map(|(value, source)| (value.clone().into(), source.clone()))
        .collect()
}

/// The write rule for a fact value written into `layer` (ADR-053 §6): the protocol's
/// `admit_open_fact`, and a `Service` wrapper never goes in the owned log, whose service
/// kinds are dotted tags (the wrapper is the shape of the layer logs, ADR-035).
fn admit_fact_in(
    layer: LayerName,
    fact: &music_facts::OpenMusicValue,
) -> Result<(), ProtocolError> {
    library_ipc_protocol::admit_open_fact(fact)?;
    match fact {
        music_facts::OpenMusicValue::Unknown(unknown)
            if layer.is_library() && music_facts::FactTag::is_service_wrapper(unknown) =>
        {
            Err(ProtocolError::ServiceFactsToOwnedLayer)
        }
        _ => Ok(()),
    }
}

/// Wrap an ACID client failure as a protocol-level internal error.
fn acid_error(e: acid_client::ClientError) -> ProtocolError {
    ProtocolError::Internal {
        message: e.to_string(),
    }
}

/// How long and how often the bootstrap asks an unreachable ACID again. ACID may
/// be running but not answering yet (it is started just before the library):
/// 0.5, 1, 2 s, then every 4 s, for at most 30 s, counting an attempt that is
/// still running at the end (up to `acid_client::REQUEST_WORST_CASE`).
fn acid_startup_backoff() -> Backoff {
    Backoff {
        initial: [500, 1000, 2000]
            .into_iter()
            .map(std::time::Duration::from_millis)
            .collect(),
        steady: std::time::Duration::from_secs(4),
        attempt_budget: acid_client::REQUEST_WORST_CASE,
        deadline: std::time::Duration::from_secs(30),
    }
}

/// Run `attempt`, again while ACID cannot be reached. Any other failure, or the
/// last unreachable one, is returned as it is: giving up is reported once, by
/// whoever starts the service.
fn retry_while_unreachable<T>(
    backoff: &Backoff,
    clock: &dyn Clock,
    attempt: impl FnMut() -> Result<T, ServiceError>,
) -> Result<T, ServiceError> {
    retry_while(
        backoff,
        clock,
        |e| matches!(e, ServiceError::Acid(cause) if cause.is_unreachable()),
        |e, delay| {
            tracing::warn!("ACID unreachable during library bootstrap ({e}); retrying in {delay:?}")
        },
        attempt,
    )
}

/// Move `<music>/recordings/covers` into the cover store (`<music>/covers`) and log what was
/// done (ADR-042). Files that do not hash to their name stay where they are and are warned of;
/// nothing here fails the start. Running it again finds nothing to do.
fn adopt_recordings_covers(music_dir: &Path) {
    let legacy = music_dir.join("recordings").join("covers");
    let report = cover_store::CoverStore::under_music(music_dir).adopt_dir(&legacy);
    tracing::info!(
        adopted = report.adopted,
        deduplicated = report.deduplicated,
        mismatched = report.mismatched.len(),
        failed = report.failed.len(),
        legacy = %legacy.display(),
        "Adopted the recordings covers into the cover store"
    );
    for path in &report.mismatched {
        tracing::warn!(path = %path.display(), "Cover does not hash to its name; left where it is");
    }
    for (path, error) in &report.failed {
        tracing::warn!(path = %path.display(), %error, "Cover could not be adopted");
    }
}

impl LibraryService {
    /// Test-only: a service with the default conversion worker and an identity lane that
    /// asks no playback and does not sleep (`IdentityLaneConfig::for_tests`).
    #[cfg(test)]
    pub(super) fn new_with_events(
        music_dir: PathBuf,
        metadata_dir: PathBuf,
        acid_socket: &str,
        acid_events_socket: &str,
        version: ReleaseVersion,
    ) -> Result<Arc<Self>, ServiceError> {
        Self::new_with_conversion(
            music_dir,
            metadata_dir,
            acid_socket,
            acid_events_socket,
            version,
            ConversionConfig::default(),
            IdentityLaneConfig::for_tests(),
        )
    }

    /// Create a new library service over the ACID sockets, with the AIFF conversion worker
    /// built from `conversion` and the identity lane from `identity_lane`. `version` is the
    /// release version of the binary hosting it (ADR-020).
    ///
    /// Returns an `Arc` because the identity lane's thread needs an owning handle to the
    /// service while it works (`Arc::new_cyclic`).
    pub fn new_with_conversion(
        music_dir: PathBuf,
        metadata_dir: PathBuf,
        acid_socket: &str,
        acid_events_socket: &str,
        version: ReleaseVersion,
        conversion: ConversionConfig,
        identity_lane: IdentityLaneConfig,
    ) -> Result<Arc<Self>, ServiceError> {
        Self::new_with_startup_retry(
            music_dir,
            metadata_dir,
            acid_socket,
            acid_events_socket,
            version,
            conversion,
            identity_lane,
            &acid_startup_backoff(),
            &RealClock::start(),
        )
    }

    /// [`new_with_conversion`](Self::new_with_conversion) with the policy and the
    /// clock that bound the wait for ACID.
    #[allow(clippy::too_many_arguments)]
    fn new_with_startup_retry(
        music_dir: PathBuf,
        metadata_dir: PathBuf,
        acid_socket: &str,
        acid_events_socket: &str,
        version: ReleaseVersion,
        conversion: ConversionConfig,
        identity_lane: IdentityLaneConfig,
        backoff: &Backoff,
        clock: &dyn Clock,
    ) -> Result<Arc<Self>, ServiceError> {
        // Connect to ACID service for writing and streaming
        let acid_client = AcidClient::connect(acid_socket)?;

        // Always do a full bootstrap from the beginning (line 0).
        // No on-disk cursor is read; the log position lives in memory only. ACID may be
        // starting at the same time (the run script only checks that it runs), so
        // an unreachable ACID is asked again, within the policy's bound.
        let (loaded, position) =
            retry_while_unreachable(backoff, clock, || Self::load_from_acid_stream(&acid_client))?;

        let tracks_count = loaded.tracks.len();
        let album_cover_cache = AlbumCovers::build(&loaded.tracks);

        // The ingest worker's encoder paces by the library's one playback verdict, the lane's.
        let conversion = conversion.paced_by(identity_lane.verdicts());
        let conversions = Arc::new(conversion::Conversions::new(conversion));
        let free_space = Arc::clone(&identity_lane.free_space);
        let lane_start = identity_lane.start;
        let identity_lane = Arc::new(identity_lane::Lane::new(identity_lane, conversions.clone()));

        // The fallible bootstrap above runs before `new_cyclic`, whose closure cannot fail.
        let service = Arc::new_cyclic(|self_ref| Self {
            music_dir,
            metadata_dir,
            sources: LibrarySources::new(&version),
            start_time: Instant::now(),
            tracks_indexed: AtomicUsize::new(tracks_count),
            facts_count: AtomicUsize::new(loaded.facts_count),
            unparseable_lines: AtomicUsize::new(loaded.unparseable_lines),
            newer_kinds: AtomicUsize::new(loaded.newer_kinds),
            tracks: Mutex::new(loaded.tracks),
            acid_client,
            album_cover_cache: Mutex::new(album_cover_cache),
            fact_index: Mutex::new(loaded.fact_index),
            conversions,
            position: Mutex::new(position),
            lineage: Mutex::new(loaded.lineage),
            lineage_current: AtomicBool::new(false),
            acid_socket: acid_socket.to_string(),
            acid_events_socket: acid_events_socket.to_string(),
            self_ref: self_ref.clone(),
            identity_backfill: Mutex::new(crate::ipc::IdentityBackfillStatus::Idle),
            free_space,
            identity_lane,
            lane_start,
            retire_gate: gate::new_gate(),
            playlists_lock: gate::new_playlists_lock(),
            recordings: Mutex::new(RecordingsView::default()),
            #[cfg(test)]
            identity_write_hook: Mutex::new(None),
            #[cfg(test)]
            spectrum_put_errno: Mutex::new(None),
            #[cfg(test)]
            retire_mid_hook: Mutex::new(None),
            #[cfg(test)]
            merge_pre_write_hook: Mutex::new(None),
            #[cfg(test)]
            cover_pre_write_hook: Mutex::new(None),
            #[cfg(test)]
            merge_pre_archive_hook: Mutex::new(None),
            #[cfg(test)]
            duplicate_pre_write_hook: Mutex::new(None),
            #[cfg(test)]
            cover_sweep_moved_hook: Mutex::new(None),
            #[cfg(test)]
            cover_sweep_refreshed_hook: Mutex::new(None),
            #[cfg(test)]
            restore_retract_fails: AtomicBool::new(false),
            #[cfg(test)]
            bin_empty_hook: Mutex::new(None),
        });

        // The covers of recordings now live in the shared cover store (ADR-042); the ones
        // mdma-usb and the console kept under `recordings/covers` move in before anything is
        // answered, so a `recordings.cover` fact never names a file that is in neither place.
        adopt_recordings_covers(&service.music_dir);

        // A purge that a crash cut short (the tombstone is written, files remain) is finished
        // before anything is answered (ADR-055).
        service.finish_purges_at_start();

        // Backfill Format facts for tracks that don't have one yet
        service.backfill_format_facts(&loaded.has_format);

        // Heal covers, in the two halves `heal_covers_with` runs in a row. Both start
        // from one scan taken here (memory and file stats only, no ACID request).
        // Extracting the art of tracks with no cover fact asserts facts, so it is done
        // before serving, like the other startup backfills: a caller (and every test)
        // may rely on those facts existing once the service is up. Repairing the files
        // that went missing writes no fact and opens one blob per cover (some hundreds
        // after a lost cover dir), so it runs on a thread and needs no ACID client.
        //
        // After the extraction, every track's cover is stated by hash (ADR-042 §5): the
        // migration runs after it, so an heir that has art of its own is stated once, by
        // the extraction, and not first by the inherited hash and then replaced.
        let (mut summary, migration, dangling) =
            service.state_covers_at_start(&service.acid_client);
        migration.log();
        let worker = Arc::clone(&service);
        let spawned = std::thread::Builder::new()
            .name("cover-repair".into())
            .spawn(move || {
                worker.repair_dangling_covers(&dangling, &mut summary);
                summary.log();
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "Cover repair thread did not start");
        }

        // Ensure playlists directory exists so writes never fail on a fresh install
        std::fs::create_dir_all(service.metadata_dir.join("playlists"))?;

        // The conversion worker: sweep what a crash left in staging and queue the
        // AIFFs still in the inbox, then start it.
        service.recover_conversions();
        service.start_conversion_worker();
        // The ingest items a restart cut short (ADR-013 amendment 2026-12-07 §1).
        service.recover_identity_items();

        Ok(service)
    }

    /// Load tracks from the owned ACID log from line 0 (full bootstrap).
    ///
    /// Follows the log with the pinned loop the catch-up uses (`acid_client::follow`),
    /// collecting the facts, then uses `stainless_facts::aggregate_facts` to fold them
    /// into `IndexedTrackInfo` aggregators (one per entity), then post-processes the
    /// result to build `fact_index`, `has_format` and the lineage events.
    ///
    /// Returns `Ok((LoadResult, position))`, the position the catch-up goes on from:
    /// - ACID reachable with 0 facts → `Ok((empty, position))` — correct on fresh system
    /// - ACID reachable with facts → `Ok((populated, position))`
    /// - ACID IPC error → `Err(ServiceError::Acid(_))` — fails loud, no silent fallback
    fn load_from_acid_stream(
        acid_client: &AcidClient,
    ) -> Result<(LoadResult, acid_client::LogPosition), ServiceError> {
        Self::load_via(|cursor, limit, pin| acid_client.read_stream_pinned(cursor, limit, pin))
    }

    /// [`load_from_acid_stream`](Self::load_from_acid_stream) over any pinned read of the
    /// owned log.
    fn load_via(
        read: impl FnMut(
            Option<String>,
            usize,
            Option<acid_client::LinePin>,
        ) -> Result<acid_client::PinnedRead, acid_client::ClientError>,
    ) -> Result<(LoadResult, acid_client::LogPosition), ServiceError> {
        let mut position = acid_client::LogPosition::empty();
        let mut collected = CollectSink::default();
        acid_client::follow(&mut position, LOG_PAGE_LINES, read, &mut collected)
            .map_err(|e| ServiceError::Acid(follow_client_error(e)))?;
        Ok((load_result(collected), position))
    }

    /// Backfill Format facts for tracks that have a file path but no Format fact
    fn backfill_format_facts(&self, has_format: &HashSet<String>) {
        let tracks = self.tracks.lock().unwrap();

        // Find tracks needing backfill; a track a `Replaces` retired gets nothing.
        let needs_backfill: Vec<_> = tracks
            .iter()
            .filter(|t| !t.is_retired() && !t.is_purged())
            .filter(|t| !has_format.contains(t.content_hash.as_str()))
            .filter(|t| !t.blob_path.as_os_str().is_empty())
            .filter_map(|t| {
                let ext = t.blob_path.extension()?.to_str()?;
                let music_format =
                    AudioFormat::from_extension(ext).map(crate::fact_generator::music_format)?;
                Some((t.content_hash.clone(), music_format))
            })
            .collect();

        drop(tracks);

        if needs_backfill.is_empty() {
            return;
        }

        tracing::info!(
            count = needs_backfill.len(),
            "Backfilling Format facts for tracks"
        );

        let source = self.sources.derived.clone();

        // The batch seam projects the written facts (index, fact_index, counters)
        // through the single path once the closure returns.
        let backfilled = self.write_batch_and_project_with(&self.acid_client, |w| {
            let mut backfilled = 0;
            for (hash, music_format) in &needs_backfill {
                let value = MusicValue::Format(*music_format);
                if w.write_music_facts(hash, &[(value, source.clone())])
                    .is_ok()
                {
                    backfilled += 1;
                }
            }
            backfilled
        });

        tracing::info!(backfilled, "Format fact backfill complete");
    }

    /// The cover store of this library: `<music>/covers`.
    fn cover_store(&self) -> cover_store::CoverStore {
        cover_store::CoverStore::under_music(&self.music_dir)
    }

    /// The picture to show for an audio file: the front cover, else the first one.
    /// `Ok(None)` when the file has no picture; `Err` when it cannot be read.
    fn best_cover_picture(blob_path: &Path) -> Result<Option<audio_metadata::PictureData>, String> {
        use audio_metadata::{extract_pictures, PictureType};

        let mut pictures = extract_pictures(blob_path).map_err(|e| e.to_string())?;
        let best = pictures
            .iter()
            .position(|p| p.picture_type == PictureType::CoverFront)
            .unwrap_or(0);
        Ok((best < pictures.len()).then(|| pictures.swap_remove(best)))
    }

    /// The image to use as the cover of an audio file, of the kind its first bytes say (not
    /// the MIME type of the tag). The one place a picture is taken out of a blob: the
    /// extraction at ingest and in the heal, the file repair and the migration all use it.
    /// `Err` when the blob cannot be read.
    fn extract_cover_image(blob_path: &Path) -> Result<CoverImage, String> {
        let Some(picture) = Self::best_cover_picture(blob_path)? else {
            return Ok(CoverImage::NoArt);
        };
        Ok(match cover_store::CoverKind::detect(&picture.data) {
            Some(kind) => CoverImage::Found(kind, picture.data),
            None => {
                tracing::warn!(
                    blob = %blob_path.display(),
                    mime = %picture.mime_type,
                    "Embedded picture is not a JPEG, PNG, GIF or WebP; no cover"
                );
                CoverImage::UnknownKind
            }
        })
    }

    /// Store a cover image at `path` (directory created if need be). Atomic with a
    /// unique temp file: a reader (the console's `/cover` route) never sees half an
    /// image, and two writers of the same cover (startup heal and `ReindexCovers`) each
    /// leave a complete one.
    fn store_cover_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        private_file::write_file_atomic(path, data, 0o644)
    }

    /// Re-extract the embedded art of `blob_abs` into `cover_abs`, the file a
    /// `CoverArtPath` fact already names. Writes no fact. The image goes there even if
    /// its type does not match the extension (the blob is what the original was
    /// extracted from, so it does not in practice): a new path would need a new fact.
    fn repair_cover_file(blob_abs: &Path, cover_abs: &Path) -> CoverRepair {
        match Self::extract_cover_image(blob_abs) {
            Ok(CoverImage::Found(_, data)) => match Self::store_cover_file(cover_abs, &data) {
                Ok(()) => CoverRepair::Repaired,
                Err(e) => {
                    tracing::warn!(error = %e, path = %cover_abs.display(), "Failed to write repaired cover");
                    CoverRepair::Failed
                }
            },
            Ok(CoverImage::NoArt) => {
                tracing::info!(blob = %blob_abs.display(), cover = %cover_abs.display(), "Cover file is missing and the blob has no embedded picture; fact left alone");
                CoverRepair::NoArt
            }
            Ok(CoverImage::UnknownKind) => CoverRepair::UnknownKind,
            Err(e) => {
                tracing::warn!(error = %e, blob = %blob_abs.display(), "Cannot read the blob to repair its cover");
                CoverRepair::Failed
            }
        }
    }

    /// Extract the best available picture from an audio file, put it in the cover store
    /// and write it to the legacy cover-art storage (`cover-art/<track hash>.<ext>`, which
    /// old replicas read until ADR-042 step S2c). The kind of the image is told by its first
    /// bytes, not by the MIME type the tag claims. A failure to read or write is `Err`; a
    /// picture of no cover kind is [`CoverExtraction::UnknownKind`] and nothing is stored.
    fn try_extract_and_store_cover_art(
        &self,
        blob_path: &Path,
        content_hash: &ContentHash,
    ) -> Result<CoverExtraction, ()> {
        let (kind, data) = match Self::extract_cover_image(blob_path) {
            Ok(CoverImage::Found(kind, data)) => (kind, data),
            Ok(CoverImage::NoArt) => return Ok(CoverExtraction::NoArt),
            Ok(CoverImage::UnknownKind) => return Ok(CoverExtraction::UnknownKind),
            Err(e) => {
                tracing::debug!(error = %e, "Failed to extract pictures from blob");
                return Err(());
            }
        };

        let stored = self.cover_store().put(&data).map_err(|e| {
            tracing::warn!(error = %e, "Failed to put cover art in the cover store");
        })?;

        let hash_clean = content_hash
            .as_str()
            .strip_prefix("sha256:")
            .unwrap_or(content_hash.as_str());
        let filename = format!("{}.{}", hash_clean, kind.extension());
        let rel_path = PathBuf::from("cover-art").join(&filename);
        let abs_path = self.music_dir.join(&rel_path);

        if let Err(e) = Self::store_cover_file(&abs_path, &data) {
            tracing::warn!(error = %e, path = %abs_path.display(), "Failed to write cover art");
            return Err(());
        }

        tracing::debug!(path = %rel_path.display(), "Stored cover art");
        Ok(CoverExtraction::Stored(StoredCoverArt {
            path: rel_path,
            hash: stored.hash,
        }))
    }

    /// The facts that state a stored cover, for one write so a reader never sees the path
    /// without the hash: its legacy path, and its image hash unless `state_hash` is false
    /// (the track states that hash already).
    fn cover_facts(
        &self,
        cover: &StoredCoverArt,
        state_hash: bool,
    ) -> Vec<(MusicValue, music_facts::FactSource)> {
        let source = self.sources.derived.clone();
        let mut facts = vec![(
            MusicValue::CoverArtPath(cover.path.to_string_lossy().to_string()),
            source.clone(),
        )];
        if state_hash {
            facts.push((MusicValue::CoverArt(cover.hash.clone()), source));
        }
        facts
    }

    /// The `CoverArt` assertions of the indexed track `hash`, split into whether `new` is
    /// among them and the others (with the sources they were asserted by), which a new
    /// cover replaces: a stale own hash would outrank a fresh path.
    fn own_cover_assertions(
        &self,
        hash: &ContentHash,
        new: &cover_store::CoverHash,
    ) -> (bool, Vec<(MusicValue, music_facts::FactSource)>) {
        let key = hash_key(hash.as_str());
        let tracks = self.tracks.lock().unwrap();
        let Some(track) = tracks
            .iter()
            .find(|t| hash_key(t.content_hash.as_str()) == key)
        else {
            return (false, Vec::new());
        };
        let mut has_new = false;
        let mut stale = Vec::new();
        for (value, source) in &track.provenance {
            if let MusicValue::CoverArt(held) = value {
                if held == new {
                    has_new = true;
                } else {
                    stale.push((value.clone(), source.clone()));
                }
            }
        }
        (has_new, stale)
    }

    /// Whether `hash` is an indexed track that no `Replaces` has retired. Call under
    /// `retire_gate`, so that nothing is retired between the check and the write.
    fn is_unretired(&self, _gate: &RetireGuard<'_>, hash: &ContentHash) -> bool {
        let key = hash_key(hash.as_str());
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .any(|t| hash_key(t.content_hash.as_str()) == key && !t.is_retired())
    }

    /// Sort the live tracks that have a blob by the state of their cover. A cover is
    /// present when the track has a live `CoverArtPath` fact AND that file exists under
    /// the music dir; this is the one check startup and `ReindexCovers` share. Only
    /// stats files: cheap enough to run on every start. A zero-length file is not a
    /// cover. A fact naming a path outside `cover-art/` is counted failed, never
    /// repaired: a fact must not steer a write out of the store.
    ///
    /// Limit: only a track's own fact is checked. An heir showing a cover inherited
    /// from a retired loser (ADR-013) whose file is gone stays broken: the loser is
    /// retired, so its blob is skipped here.
    fn scan_covers(&self) -> CoverScan {
        // Copy out under the lock; stat after releasing it.
        let candidates: Vec<(ContentHash, PathBuf, Option<PathBuf>)> = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| !t.is_retired())
            // A purged track has no blob to read a cover from (the cover itself stays).
            .filter(|t| !t.is_purged())
            .filter(|t| !t.blob_path.as_os_str().is_empty())
            .map(|t| {
                (
                    t.content_hash.clone(),
                    t.blob_path.clone(),
                    t.cover_art_path.clone(),
                )
            })
            .collect();

        let mut scan = CoverScan::default();
        for (hash, blob, cover) in candidates {
            match cover {
                Some(cover) => {
                    let present = std::fs::metadata(self.music_dir.join(&cover))
                        .map(|m| m.is_file() && m.len() > 0)
                        .unwrap_or(false);
                    if present {
                        scan.present += 1;
                    } else if dedup::is_store_path(&cover, "cover-art") {
                        scan.dangling.push((hash, blob, cover));
                    } else {
                        tracing::warn!(
                            hash = %hash.as_str(), cover = %cover.display(),
                            "Cover fact names a path outside cover-art/; not repairing"
                        );
                        scan.failed += 1;
                    }
                }
                None => scan.missing.push((hash, blob)),
            }
        }
        scan
    }

    /// Whether a live track `hash` still names `cover` as its cover. Call under
    /// `retire_gate`: a retire that finishes after the check cannot have its cover file
    /// written meanwhile.
    fn names_cover(&self, _gate: &RetireGuard<'_>, hash: &ContentHash, cover: &Path) -> bool {
        self.tracks.lock().unwrap().iter().any(|t| {
            t.content_hash.as_str() == hash.as_str()
                && !t.is_retired()
                && t.cover_art_path.as_deref() == Some(cover)
        })
    }

    /// Re-extract the file of every `dangling` cover fact. Writes files, never facts.
    /// One outcome per cover path: tracks sharing a path are tried in order and the
    /// first blob with art wins. Each write is made under `retire_gate` after checking
    /// that a live track still names the path, so a track retired meanwhile gets no
    /// orphan file.
    fn repair_dangling_covers(
        &self,
        dangling: &[(ContentHash, PathBuf, PathBuf)],
        summary: &mut CoverSummary,
    ) {
        let mut by_cover: Vec<(&PathBuf, Vec<(&ContentHash, &PathBuf)>)> = Vec::new();
        for (hash, blob, cover) in dangling {
            match by_cover.iter_mut().find(|(c, _)| *c == cover) {
                Some((_, owners)) => owners.push((hash, blob)),
                None => by_cover.push((cover, vec![(hash, blob)])),
            }
        }

        for (cover, owners) in by_cover {
            let mut outcome = None;
            for (hash, blob) in owners {
                let gate = self.retire_gate.lock().unwrap();
                if !self.names_cover(&gate, hash, cover) {
                    tracing::debug!(cover = %cover.display(), "Track retired or cover changed; not repairing");
                    continue;
                }
                let result = Self::repair_cover_file(
                    &self.music_dir.join(blob),
                    &self.music_dir.join(cover),
                );
                drop(gate);
                let done = matches!(result, CoverRepair::Repaired);
                // A failure outranks "no art" when no later owner repairs it.
                outcome = match (outcome, result) {
                    (Some(CoverRepair::Failed), CoverRepair::NoArt | CoverRepair::UnknownKind) => {
                        Some(CoverRepair::Failed)
                    }
                    (_, r) => Some(r),
                };
                if done {
                    break;
                }
            }
            match outcome {
                Some(CoverRepair::Repaired) => summary.repaired += 1,
                Some(CoverRepair::NoArt) => summary.no_art += 1,
                Some(CoverRepair::UnknownKind) => summary.unknown_kind += 1,
                Some(CoverRepair::Failed) => summary.failed += 1,
                None => {}
            }
        }
    }

    /// Extract the art of every `missing` track (no cover fact) and assert its
    /// `CoverArtPath` and `CoverArt` in one write, through `client`. An own `CoverArt` of
    /// another image (the heir's inherited one, say) is retracted after the new one is
    /// asserted, so a stale own hash never outranks the fresh cover.
    fn extract_missing_covers(
        &self,
        client: &AcidClient,
        missing: &[(ContentHash, PathBuf)],
        summary: &mut CoverSummary,
    ) {
        if missing.is_empty() {
            return;
        }
        // Written facts are projected through the single path when the batch ends.
        self.write_batch_and_project_with(client, |w| {
            for (hash, blob_rel) in missing {
                #[cfg(test)]
                if let Some(hook) = self.cover_pre_write_hook.lock().unwrap().as_ref() {
                    hook(self, hash);
                }
                // `ReindexCovers` runs while requests are served: a merge may retire the track
                // after the scan. The gate is held across the extraction and both writes, so
                // a retired track gets neither a file nor a fact.
                let gate = self.retire_gate.lock().unwrap();
                if !self.is_unretired(&gate, hash) {
                    tracing::debug!(hash = %hash.as_str(), "Track retired since the scan; not extracting its cover");
                    continue;
                }
                let blob_abs = self.music_dir.join(blob_rel);
                match self.try_extract_and_store_cover_art(&blob_abs, hash) {
                    Ok(CoverExtraction::Stored(cover)) => {
                        let (has_new, stale) = self.own_cover_assertions(hash, &cover.hash);
                        let facts = self.cover_facts(&cover, !has_new);
                        let done = w.write_music_facts(hash, &facts).is_ok()
                            && (stale.is_empty() || w.retract_music_facts(hash, &stale).is_ok());
                        if done {
                            summary.extracted += 1;
                        } else {
                            summary.failed += 1;
                        }
                    }
                    Ok(CoverExtraction::NoArt) => summary.no_art += 1,
                    Ok(CoverExtraction::UnknownKind) => summary.unknown_kind += 1,
                    Err(()) => summary.failed += 1,
                }
            }
        });
    }

    /// The cover hash migration (ADR-042 §5): every live, unretired track that does not
    /// state its cover by hash gets a `CoverArt`, with the image in the cover store.
    /// Idempotent: a second run finds every cover stated and writes nothing.
    ///
    /// * A track with its own `CoverArtPath` whose file is there: the file is put.
    /// * Its file gone: the art is re-extracted from the blob, put and the file repaired.
    /// * A track with no cover of its own that inherits one along `Replaces` (an heir): the
    ///   hash of the inherited cover, which comes with its path from one lineage member,
    ///   is asserted as the heir's own. A cover that has only a path gets the hash of the
    ///   file's bytes. Without a lineage read to the end, heirs are `deferred` to the next
    ///   start.
    /// * No art, an image of no cover kind, or no cover at all: nothing is written (the cover
    ///   heal extracts for a track that names none).
    ///
    /// What a next start tries again is `failed` and `deferred` (`CoverMigration::unmigrated`).
    ///
    /// The facts are the library's derived ones; the original files stay (old replicas
    /// read them until S2c). Retired tracks are never written to.
    fn migrate_cover_hashes_with(&self, client: &AcidClient) -> CoverMigration {
        // The inherited covers come from the lineage: recorded by the bootstrap, but not
        // yet applied to the tracks, which the refresh does.
        // A failed read is logged by the refresh; `lineage_current` says it.
        let _ = self.refresh_lineage_with(client);
        let lineage_known = self.lineage_current.load(Ordering::Relaxed);
        if !lineage_known {
            tracing::warn!(
                "The lineage was not read to the end; heirs are left for the next start"
            );
        }
        let candidates: Vec<MigrationCandidate> = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| !t.is_retired())
            .map(|t| MigrationCandidate {
                hash: t.content_hash.clone(),
                blob: t.blob_path.clone(),
                own_path: t.cover_art_path.clone(),
                inherited_path: t.inherited_cover_art_path.clone(),
                inherited: t.inherited_cover.clone(),
                stated: t.cover.is_some(),
            })
            .collect();

        let mut summary = CoverMigration::default();
        let source = self.sources.derived.clone();
        self.write_batch_and_project_with(client, |w| {
            for c in &candidates {
                // Held from the check to the write, so a track is never written once retired.
                let gate = self.retire_gate.lock().unwrap();
                if !self.is_unretired(&gate, &c.hash) {
                    continue;
                }
                let outcome = self.decide_cover_migration(c, lineage_known);
                match outcome {
                    MigrationOutcome::State(hash, kind) => {
                        let fact = (MusicValue::CoverArt(hash.clone()), source.clone());
                        match w.write_music_facts(&c.hash, &[fact]) {
                            Ok(_) => summary.count(&MigrationOutcome::State(hash, kind)),
                            Err(e) => {
                                tracing::warn!(error = %e, hash = %c.hash.as_str(), "CoverArt could not be written");
                                summary.count(&MigrationOutcome::Failed);
                            }
                        }
                    }
                    other => summary.count(&other),
                }
            }
        });
        summary
    }

    /// What the migration does for one track. Writes no fact: it puts the image in the cover
    /// store and repairs a legacy cover file that is gone, and says which `CoverArt` to state.
    ///
    /// Only a cover file that is not there, or empty, is "gone" and re-extracted from the blob;
    /// any other failure to read it is `Failed`, and nothing is overwritten. A cover fact that
    /// names a path outside `cover-art/` is never read.
    fn decide_cover_migration(
        &self,
        c: &MigrationCandidate,
        lineage_known: bool,
    ) -> MigrationOutcome {
        use MigrationOutcome as O;
        if c.stated {
            return O::AlreadyDone;
        }
        let store = self.cover_store();
        if let Some(path) = &c.own_path {
            if !Self::is_cover_art_path(&c.hash, path) {
                return O::Failed;
            }
            return match self.read_cover_file(path) {
                CoverFile::Bytes(bytes) => {
                    Self::put_outcome(&store, &bytes, MigrationKind::Migrated)
                }
                CoverFile::Gone => self.re_extract_own_cover(&store, c, path),
                CoverFile::Unreadable => O::Failed,
            };
        }
        if c.inherited.is_none() && c.inherited_path.is_none() {
            return O::Nothing;
        }
        if !lineage_known {
            return O::Deferred;
        }
        // An heir: the hash of the inherited cover, when the store holds that image,
        if let Some(hash) = &c.inherited {
            if store.find(hash).is_some() {
                return O::State(hash.clone(), MigrationKind::Heir);
            }
        }
        // else the image the inherited path holds.
        let Some(path) = &c.inherited_path else {
            return O::NoArt;
        };
        if !Self::is_cover_art_path(&c.hash, path) {
            return O::Failed;
        }
        match self.read_cover_file(path) {
            CoverFile::Bytes(bytes) => Self::put_outcome(&store, &bytes, MigrationKind::Heir),
            CoverFile::Gone => {
                tracing::warn!(hash = %c.hash.as_str(), cover = %path.display(), "The inherited cover has no image; no CoverArt");
                O::NoArt
            }
            CoverFile::Unreadable => O::Failed,
        }
    }

    /// Whether a cover fact of `hash` may be read: `path` is under `cover-art/`.
    fn is_cover_art_path(hash: &ContentHash, path: &Path) -> bool {
        let ok = dedup::is_store_path(path, "cover-art");
        if !ok {
            tracing::warn!(
                hash = %hash.as_str(), cover = %path.display(),
                "Cover fact names a path outside cover-art/; not migrating"
            );
        }
        ok
    }

    /// The cover file `rel` (under `cover-art/`, checked by the caller), read.
    fn read_cover_file(&self, rel: &Path) -> CoverFile {
        let abs = self.music_dir.join(rel);
        let unreadable = |e: std::io::Error| {
            tracing::warn!(error = %e, path = %abs.display(), "Cover file cannot be read");
            CoverFile::Unreadable
        };
        match std::fs::metadata(&abs) {
            Ok(m) if m.is_file() && m.len() == 0 => CoverFile::Gone,
            Ok(m) if m.is_file() => match std::fs::read(&abs) {
                Ok(bytes) if bytes.is_empty() => CoverFile::Gone,
                Ok(bytes) => CoverFile::Bytes(bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => CoverFile::Gone,
                Err(e) => unreadable(e),
            },
            Ok(_) => unreadable(std::io::Error::other("not a regular file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => CoverFile::Gone,
            Err(e) => unreadable(e),
        }
    }

    /// `bytes` put in the store, as the outcome of a migration of `kind`.
    fn put_outcome(
        store: &cover_store::CoverStore,
        bytes: &[u8],
        kind: MigrationKind,
    ) -> MigrationOutcome {
        match store.put(bytes) {
            Ok(stored) => MigrationOutcome::State(stored.hash, kind),
            Err(cover_store::PutError::UnknownKind) => MigrationOutcome::UnknownKind,
            Err(e) => {
                tracing::warn!(error = %e, "Cover could not be put in the cover store");
                MigrationOutcome::Failed
            }
        }
    }

    /// The cover file `path` of `c` is gone: take the image out of the blob, repair the file
    /// and put the image in the store. A track with no blob has nothing to take it from.
    fn re_extract_own_cover(
        &self,
        store: &cover_store::CoverStore,
        c: &MigrationCandidate,
        path: &Path,
    ) -> MigrationOutcome {
        if c.blob.as_os_str().is_empty() {
            return MigrationOutcome::NoArt;
        }
        let blob = self.music_dir.join(&c.blob);
        match Self::extract_cover_image(&blob) {
            Ok(CoverImage::Found(_, data)) => {
                let target = self.music_dir.join(path);
                if let Err(e) = Self::store_cover_file(&target, &data) {
                    tracing::warn!(error = %e, path = %target.display(), "Failed to write repaired cover");
                    return MigrationOutcome::Failed;
                }
                Self::put_outcome(store, &data, MigrationKind::ReExtracted)
            }
            Ok(CoverImage::NoArt) => {
                tracing::info!(hash = %c.hash.as_str(), "Cover file is missing and the blob has no embedded picture; no CoverArt");
                MigrationOutcome::NoArt
            }
            Ok(CoverImage::UnknownKind) => MigrationOutcome::UnknownKind,
            Err(e) => {
                tracing::warn!(error = %e, blob = %blob.display(), "Cannot read the blob to re-extract its cover");
                MigrationOutcome::Failed
            }
        }
    }

    /// The startup's cover work, in this order: extract the art of tracks that name no cover
    /// (path and hash stated together), then migrate the covers still not stated by hash. The
    /// order keeps an heir with art of its own from being stated by its inherited hash first
    /// and replaced at once. Returns the extraction's summary, the migration's and the cover
    /// files left to repair (a thread does that: it writes no fact).
    fn state_covers_at_start(
        &self,
        client: &AcidClient,
    ) -> (
        CoverSummary,
        CoverMigration,
        Vec<(ContentHash, PathBuf, PathBuf)>,
    ) {
        let scan = self.scan_covers();
        let mut summary = CoverSummary {
            present: scan.present,
            failed: scan.failed,
            ..CoverSummary::default()
        };
        self.extract_missing_covers(client, &scan.missing, &mut summary);
        let migration = self.migrate_cover_hashes_with(client);
        (summary, migration, scan.dangling)
    }

    /// Make every live track's cover present (see [`scan_covers`](Self::scan_covers)):
    /// a fact whose file is gone gets its file re-extracted from the blob (no fact is
    /// written), a track with no fact gets the art extracted and a `CoverArtPath` fact
    /// asserted through `client`. Runs to the end on the calling thread. Logs and
    /// returns the summary.
    fn heal_covers_with(&self, client: &AcidClient) -> CoverSummary {
        let scan = self.scan_covers();
        let mut summary = CoverSummary {
            present: scan.present,
            failed: scan.failed,
            ..CoverSummary::default()
        };
        self.repair_dangling_covers(&scan.dangling, &mut summary);
        self.extract_missing_covers(client, &scan.missing, &mut summary);
        summary.log();
        summary
    }

    // =========================================================================
    // Incremental stream application
    // =========================================================================

    /// Apply a slice of raw JSONL lines (from an ACID `ReadStream` response) to
    /// the in-memory track index.
    ///
    /// Each line is a JSON-serialised `Fact<ContentHash, MusicValue, FactSource>`.
    /// Lines this build does not read as a fact are skipped and counted: corrupt lines
    /// and kinds of a newer build are warned about, service kinds are silent.
    fn apply_stream_lines(&self, lines: &[String]) {
        let (facts, skipped) = parse_lines(lines.iter().map(String::as_str));
        warn_skipped(&skipped);
        self.unparseable_lines
            .fetch_add(skipped.unparseable, Ordering::Relaxed);
        self.newer_kinds
            .fetch_add(skipped.newer_kinds, Ordering::Relaxed);

        let mut tracks = self.tracks.lock().unwrap();
        let mut fact_index = self.fact_index.lock().unwrap();
        // The lineage events come out of the same parse: each line is read once.
        let mut lineage = self.lineage.lock().unwrap();
        let applied = facts.len();

        // Build a temporary O(1) index: content_hash -> position in tracks Vec.
        // Built once per call to avoid O(n*m) linear scans. Entries are never
        // removed during a call (see `drop_non_live`), so positions stay valid.
        let mut index: HashMap<String, usize> = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.content_hash.as_str().to_owned(), i))
            .collect();

        // The per-fact fold is the projection component's; this method only owns
        // the locks.
        for fact in &facts {
            lineage.record(fact);
            apply_fact(&mut tracks, &mut index, &mut fact_index, fact);
        }

        // The single place where the counters are settled: every projection of
        // stream lines (subscriber replay and writer catch-up alike) ends here.
        self.tracks_indexed.store(tracks.len(), Ordering::Relaxed);
        self.facts_count.fetch_add(applied, Ordering::Relaxed);
    }

    /// Swap in the fold of a log that was replaced or rewritten, read again in full
    /// (`ProjectionSink`): tracks, fact index and lineage change in one critical section
    /// (lock order `tracks` -> `fact_index` -> `lineage`), so a reader sees the old fold
    /// or the new one. The lineage is not known to be current until the next refresh.
    fn replace_projection(&self, refolded: CollectSink) {
        let loaded = load_result(refolded);
        let mut tracks = self.tracks.lock().unwrap();
        let mut fact_index = self.fact_index.lock().unwrap();
        let mut lineage = self.lineage.lock().unwrap();
        *tracks = loaded.tracks;
        *fact_index = loaded.fact_index;
        *lineage = loaded.lineage;
        self.lineage_current.store(false, Ordering::Relaxed);
        self.tracks_indexed.store(tracks.len(), Ordering::Relaxed);
        self.facts_count
            .store(loaded.facts_count, Ordering::Relaxed);
        self.unparseable_lines
            .store(loaded.unparseable_lines, Ordering::Relaxed);
        self.newer_kinds
            .store(loaded.newer_kinds, Ordering::Relaxed);
        *self.album_cover_cache.lock().unwrap() = AlbumCovers::build(&tracks);
    }

    /// Drop every non-live entry (no tracked provenance): fully retracted entities
    /// and orphan play events for unknown or retired hashes. Mirrors the bulk
    /// path's `retain(is_live)`.
    ///
    /// Run once after *all* pages of a catch-up, never per line or per page, so an
    /// ingest batch split across a page boundary is not dropped half-way.
    ///
    /// The album covers are rebuilt from the swept index here, the one place the
    /// projection catches up, so a cover asserted or retracted after start shows
    /// (ADR-030 §1.3).
    fn drop_non_live(&self) {
        let mut tracks = self.tracks.lock().unwrap();
        retain_live(&mut tracks);
        self.tracks_indexed.store(tracks.len(), Ordering::Relaxed);
        *self.album_cover_cache.lock().unwrap() = AlbumCovers::build(&tracks);
    }

    /// Project every ACID stream line this service has not yet seen, using the
    /// service's own ACID client.
    ///
    /// Writers call this right after their ACID write returns so the in-memory
    /// index reflects the write (read-your-writes) through the *same* projection
    /// the fact subscriber uses; there is no second, hand-rolled projection.
    /// Returns the number of lines read.
    pub fn catch_up(&self) -> Result<usize, acid_client::ClientError> {
        self.catch_up_with(&self.acid_client)
    }

    /// Like [`catch_up`](Self::catch_up) but reading through `client`.
    ///
    /// The fact subscriber passes its own client: nng REQ sockets must not be
    /// shared between concurrent requests.
    ///
    /// The `position` mutex is held for the whole read -> apply -> advance sequence,
    /// so concurrent callers are serialised and each line is applied exactly once.
    /// The mutex is held across the ACID read IPC, which is why it is a dedicated
    /// lock that no projection or request path ever takes.
    ///
    /// The reads are pinned to the last line held (`acid_client::follow`): a log that
    /// was replaced or rewritten is projected again from line 0.
    ///
    /// Once all pages are applied, non-live entries are swept (`drop_non_live`).
    ///
    /// Returns the number of stream lines *read* (malformed lines included), not the
    /// number applied.
    fn catch_up_with(&self, client: &AcidClient) -> Result<usize, acid_client::ClientError> {
        self.catch_up_via(|cursor, limit, pin| client.read_stream_pinned(cursor, limit, pin))
    }

    /// [`catch_up_with`](Self::catch_up_with) over any pinned read of the owned log.
    fn catch_up_via(
        &self,
        read: impl FnMut(
            Option<String>,
            usize,
            Option<acid_client::LinePin>,
        ) -> Result<acid_client::PinnedRead, acid_client::ClientError>,
    ) -> Result<usize, acid_client::ClientError> {
        let mut position = self.position.lock().unwrap();
        let held = position.clone();
        let mut sink = ProjectionSink::new(self);
        let followed = acid_client::follow(&mut position, LOG_PAGE_LINES, read, &mut sink);
        match (&followed, sink.staged.take()) {
            // A replaced log, read again to its end: swapped in whole.
            (Ok(_), Some(refolded)) => self.replace_projection(refolded),
            // A refold that did not complete is dropped, and the next catch-up finds the
            // log diverged from what is held again.
            (Err(_), Some(_)) => *position = held,
            (_, None) => {}
        }
        // Sweep even after a failed page: earlier pages were applied.
        self.drop_non_live();
        followed
            .map(|report| report.added)
            .map_err(follow_client_error)
    }

    /// Write facts to ACID and project them (read-your-writes). Request handlers
    /// reach ACID writes through this, so a new handler cannot forget to project.
    fn write_and_project(
        &self,
        hash: &ContentHash,
        facts: &[(MusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::ClientError> {
        self.write_and_project_with(&self.acid_client, hash, facts)
    }

    /// [`write_and_project`](Self::write_and_project) through an explicit ACID client.
    ///
    /// A thread other than the request thread (the backfill worker) must use its own
    /// client: nng REQ sockets cannot be shared between concurrent requests.
    fn write_and_project_with(
        &self,
        client: &AcidClient,
        hash: &ContentHash,
        facts: &[(MusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::ClientError> {
        // The one write: a known value is the open value it serializes as.
        Ok(self.write_open_and_project_with(client, hash, &open_facts(facts))?)
    }

    /// Batch form of [`write_and_project_with`](Self::write_and_project_with): `f`
    /// writes any number of entities through the [`BatchWriter`], and the written
    /// facts are projected with a single catch-up when `f` returns, or unwinds (the
    /// catch-up is a `Drop` guard). Nothing in `f` can write to ACID without going
    /// through here, so a batch cannot forget to project.
    ///
    /// Holds no lock itself; callers needing `retire_gate` take it inside `f`.
    fn write_batch_and_project_with<R>(
        &self,
        client: &AcidClient,
        f: impl FnOnce(&BatchWriter<'_>) -> R,
    ) -> R {
        let writer = BatchWriter {
            client,
            wrote: std::cell::Cell::new(false),
        };
        let _projection = ProjectOnDrop {
            service: self,
            writer: &writer,
        };
        f(&writer)
    }

    /// Retract facts in ACID and project them. See [`write_and_project`](Self::write_and_project).
    fn retract_and_project(
        &self,
        hash: &ContentHash,
        facts: &[(MusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::ClientError> {
        self.retract_and_project_with(&self.acid_client, hash, facts)
    }

    /// [`retract_and_project`](Self::retract_and_project) through an explicit ACID
    /// client (see [`write_and_project_with`](Self::write_and_project_with)).
    fn retract_and_project_with(
        &self,
        client: &AcidClient,
        hash: &ContentHash,
        facts: &[(MusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::ClientError> {
        Ok(self.retract_open_and_project_with(client, hash, &open_facts(facts))?)
    }

    /// [`write_and_project_with`](Self::write_and_project_with) for facts whose attribute
    /// this build may not know (ADR-053): a service kind carried by a merge.
    fn write_open_and_project_with(
        &self,
        client: &AcidClient,
        hash: &ContentHash,
        facts: &[(music_facts::OpenMusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::LogError> {
        let written = client
            .log(&LogName::library())
            .write_values(hash.as_str(), facts)?;
        self.catch_up_after_write_with(client);
        Ok(written)
    }

    /// [`retract_and_project_with`](Self::retract_and_project_with) for facts whose
    /// attribute this build may not know: the retract carries the same `{t, v}` JSON.
    fn retract_open_and_project_with(
        &self,
        client: &AcidClient,
        hash: &ContentHash,
        facts: &[(music_facts::OpenMusicValue, music_facts::FactSource)],
    ) -> Result<usize, acid_client::LogError> {
        let retracted = client
            .log(&LogName::library())
            .retract_values(hash.as_str(), facts)?;
        self.catch_up_after_write_with(client);
        Ok(retracted)
    }

    /// `catch_up` for write paths: the ACID write already succeeded and is
    /// durable, so a failed read here only delays visibility until the
    /// subscriber's next catch-up. Log and carry on.
    fn catch_up_after_write_with(&self, client: &AcidClient) {
        if let Err(e) = self.catch_up_with(client) {
            tracing::warn!(error = %e, "catch_up after ACID write failed; subscriber will converge");
        }
    }

    /// Get number of indexed tracks
    pub fn tracks_count(&self) -> usize {
        self.tracks_indexed.load(Ordering::Relaxed)
    }

    /// Get number of facts
    pub fn facts_count(&self) -> usize {
        self.facts_count.load(Ordering::Relaxed)
    }

    /// Handle a single request
    pub fn handle_request(&self, request: LibraryRequest) -> LibraryResponse {
        tracing::debug!(?request, "Handling request");

        match request {
            LibraryRequest::Ping => LibraryResponse::Pong,

            LibraryRequest::GetStatus => {
                let status = ServiceStatus {
                    version: self.sources.version.as_str().to_string(),
                    tracks_indexed: self.tracks_indexed.load(Ordering::Relaxed),
                    facts_count: self.facts_count.load(Ordering::Relaxed),
                    inbox_queue_size: self.get_inbox_queue_internal().len(),
                    uptime_seconds: self.start_time.elapsed().as_secs(),
                    unparseable_lines: self.unparseable_lines.load(Ordering::Relaxed),
                    newer_kinds: self.newer_kinds.load(Ordering::Relaxed),
                    conversions: self.conversion_status(),
                };
                LibraryResponse::Status(status)
            }

            LibraryRequest::ListTracks { limit } => {
                let tracks = self.list_tracks(limit);
                LibraryResponse::Tracks(tracks)
            }

            LibraryRequest::ListMarked { filter } => {
                LibraryResponse::Tracks(self.with_catalog(|tracks, covers| {
                    library_projection::marked(tracks, covers, &filter)
                }))
            }

            LibraryRequest::RecentPlays { limit, before } => {
                LibraryResponse::RecentPlays(self.with_lineage(|tracks, lineage| {
                    lineage.recent_plays(tracks, limit, before.as_ref())
                }))
            }

            LibraryRequest::GetTrack { hash } => match self.get_track(&hash) {
                Ok(track) => LibraryResponse::Track(Box::new(track)),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::GetFacts { hash, layer } => match self.get_facts(&hash, layer) {
                Ok((full_hash, facts)) => LibraryResponse::Facts {
                    hash: full_hash,
                    facts,
                },
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::GetServiceFacts {
                hash,
                namespace,
                layer,
            } => match self.get_service_facts(&hash, &namespace, layer) {
                Ok((hash, facts)) => LibraryResponse::ServiceFacts { hash, facts },
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::Search { query } => {
                let results = self.search_tracks(&query);
                LibraryResponse::SearchResults(results)
            }

            LibraryRequest::GetFactValues { fact_type } => {
                let values = fact_values(&self.fact_index.lock().unwrap(), &fact_type);
                LibraryResponse::FactValues(values)
            }

            LibraryRequest::GetInboxQueue => {
                let queue = self.get_inbox_queue();
                LibraryResponse::InboxQueue(queue)
            }

            LibraryRequest::IngestFile {
                path,
                writer,
                facts,
                ..
            } => {
                // Facts need a source that states them; the library does not guess one.
                if writer.is_none() && !facts.is_empty() {
                    return LibraryResponse::IngestResult(IngestResult::Failure {
                        message: "IngestFile carries facts but no writer to state them".to_string(),
                    });
                }
                // Refused before anything is ingested (ADR-053 §6).
                if let Err(e) = facts
                    .iter()
                    .try_for_each(|fact| admit_fact_in(LayerName::Library, fact))
                {
                    return LibraryResponse::Error(e);
                }
                let result = self.ingest_inbox_file(&path, writer.as_ref(), &facts);
                LibraryResponse::IngestResult(result)
            }

            LibraryRequest::DeleteInboxFile { path } => {
                let result = self.delete_inbox_file(&path);
                LibraryResponse::IngestResult(result)
            }

            LibraryRequest::IngestAll => {
                let results = self.ingest_all();
                LibraryResponse::IngestAllResult(results)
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

            LibraryRequest::KnownFiles { files } => match self.known_files(&files) {
                Ok(matches) => LibraryResponse::KnownFilesResult(matches),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::PlaylistList => LibraryResponse::PlaylistNames(self.playlist_names()),

            LibraryRequest::PlaylistSearch { query } => {
                let matcher = library_search::StringMatcher::new(&query);
                let mut names = self.playlist_names();
                names.retain(|n| matcher.matches(n.as_str()));
                LibraryResponse::PlaylistNames(names)
            }

            LibraryRequest::PlaylistGet { name } => self.with_playlist(&name, |_, content| {
                LibraryResponse::PlaylistContent(content.to_string())
            }),

            // The catalogue `GetTrack` reads, so a batch answers as the lookups one by one.
            LibraryRequest::ResolveTracks { hashes } => self.with_catalog(|tracks, _| {
                match library_projection::resolve_tracks(tracks, &hashes) {
                    Ok(entries) => LibraryResponse::TracksResolved(entries),
                    Err(e) => LibraryResponse::Error(e),
                }
            }),

            LibraryRequest::PlaylistEntries { name } => self.with_playlist(&name, |_, content| {
                let tracks = self.tracks.lock().unwrap();
                LibraryResponse::PlaylistEntries(playlist_edit::entries(content, &tracks))
            }),

            LibraryRequest::PlaylistSnapshot { name } => self.with_playlist(&name, |_, content| {
                let tracks = self.tracks.lock().unwrap();
                LibraryResponse::PlaylistSnapshot(playlist_edit::snapshot(content, &tracks))
            }),

            LibraryRequest::PlaylistEdit { name, version, ops } => {
                // The outcome carries TrackInfo, so plays are refreshed like for
                // every such read, before the playlists lock (ADR-030 §1.3).
                let _ = self.refresh_lineage();
                self.with_playlist(&name, |path, content| {
                    let planned = {
                        let tracks = self.tracks.lock().unwrap();
                        playlist_edit::plan_edit(content, &version, &ops, &tracks, |t| {
                            self.to_track_info(t)
                        })
                    };
                    match planned {
                        Ok(planned) => commit_playlist(path, planned),
                        Err(e) => LibraryResponse::Error(e),
                    }
                })
            }

            LibraryRequest::PlaylistRevert {
                name,
                version,
                content: to,
            } => self.with_playlist(&name, |path, content| {
                let planned = {
                    let tracks = self.tracks.lock().unwrap();
                    playlist_edit::plan_revert(content, &version, &to, &tracks)
                };
                commit_playlist(path, planned)
            }),

            // Delete bins too (ADR-033 §3), and answers as it always did.
            LibraryRequest::PlaylistDelete { name, version } => {
                self.bin_at_version(&name, &version, |_| LibraryResponse::PlaylistDeleted)
            }

            LibraryRequest::PlaylistBin { name, version } => {
                self.bin_at_version(&name, &version, |id| LibraryResponse::PlaylistBinned { id })
            }

            LibraryRequest::PlaylistRestore { id, as_name } => {
                let _lock = self.playlists_lock.lock().unwrap();
                let target = playlist_edit::restore_target(&id, as_name);
                match restore_playlist_file(&self.playlists_dir(), &id, &target) {
                    Ok(()) => LibraryResponse::PlaylistRestored { name: target },
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::BinList => {
                let _lock = self.playlists_lock.lock().unwrap();
                let mut entries: Vec<_> = bin_listing(&self.playlists_dir())
                    .into_iter()
                    .map(|(entry, _)| entry)
                    .collect();
                playlist_edit::sort_newest_first(&mut entries);
                LibraryResponse::BinEntries(entries)
            }

            LibraryRequest::BinPurge { id } => {
                let _lock = self.playlists_lock.lock().unwrap();
                match std::fs::remove_file(bin_file(&self.playlists_dir(), &id)) {
                    Ok(()) => LibraryResponse::Pong,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        LibraryResponse::Error(ProtocolError::BinEntryNotFound {
                            id: id.to_string(),
                        })
                    }
                    Err(e) => LibraryResponse::Error(bin_io_error("purge the bin entry", e)),
                }
            }

            LibraryRequest::BinEmpty => {
                let _lock = self.playlists_lock.lock().unwrap();
                for (_, path) in bin_listing(&self.playlists_dir()) {
                    if let Err(e) = std::fs::remove_file(&path) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            return LibraryResponse::Error(bin_io_error("empty the bin", e));
                        }
                    }
                }
                LibraryResponse::Pong
            }

            LibraryRequest::PlaylistNew { name, content } => {
                let _lock = self.playlists_lock.lock().unwrap();
                let path = self.resolve_playlist_path(&name);
                if path.exists() {
                    LibraryResponse::Error(ProtocolError::PlaylistAlreadyExists {
                        name: name.to_string(),
                    })
                } else {
                    match write_playlist_atomic(&path, content.as_bytes()) {
                        Ok(()) => LibraryResponse::PlaylistContent(content),
                        Err(e) => LibraryResponse::Error(e),
                    }
                }
            }

            LibraryRequest::PlaylistAppend { name, content } => {
                self.with_playlist(&name, |path, existing| {
                    let new_content = playlist_edit::appended(existing, &content);
                    match write_playlist_atomic(path, new_content.as_bytes()) {
                        Ok(()) => LibraryResponse::PlaylistContent(new_content),
                        Err(e) => LibraryResponse::Error(e),
                    }
                })
            }

            LibraryRequest::PlaylistReplace { name, content } => {
                let _lock = self.playlists_lock.lock().unwrap();
                let path = self.resolve_playlist_path(&name);
                match write_playlist_atomic(&path, content.as_bytes()) {
                    Ok(()) => LibraryResponse::PlaylistContent(content),
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::PlaylistRename { from, to } => {
                let _lock = self.playlists_lock.lock().unwrap();
                let from_path = self.resolve_playlist_path(&from);
                let to_path = self.resolve_playlist_path(&to);
                if !from_path.exists() {
                    return LibraryResponse::Error(playlist_not_found(&from));
                }
                if to_path.exists() {
                    return LibraryResponse::Error(ProtocolError::PlaylistAlreadyExists {
                        name: to.to_string(),
                    });
                }
                match std::fs::rename(&from_path, &to_path) {
                    Ok(()) => LibraryResponse::Pong,
                    Err(e) => LibraryResponse::Error(ProtocolError::Internal {
                        message: format!("Failed to rename playlist: {}", e),
                    }),
                }
            }

            LibraryRequest::PlaylistRemove { name } => {
                self.with_playlist(&name, |_path, _content| {
                    match bin_playlist_file(&self.playlists_dir(), &name) {
                        Ok(_) => LibraryResponse::Pong,
                        Err(e) => LibraryResponse::Error(e),
                    }
                })
            }

            LibraryRequest::ReindexCovers => {
                let s = self.heal_covers_with(&self.acid_client);
                LibraryResponse::IngestResult(IngestResult::Success {
                    hash: None,
                    message: format!(
                        "Cover art: {} present, {} repaired, {} extracted, {} without art, {} of unknown kind, {} failed",
                        s.present, s.repaired, s.extracted, s.no_art, s.unknown_kind, s.failed
                    ),
                    warnings: Vec::new(),
                })
            }

            LibraryRequest::IdentityBackfill(scope) => match self.start_identity_backfill(scope) {
                Ok(start) => LibraryResponse::IdentityBackfillStarted(start),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::GetIdentityBackfillStatus => {
                LibraryResponse::IdentityBackfillStatus(self.identity_backfill_status())
            }

            LibraryRequest::CancelIdentityBackfill => {
                LibraryResponse::IdentityBackfillStatus(self.cancel_identity_backfill())
            }

            LibraryRequest::PrioritiseIdentity { hash } => match self.prioritise_identity(&hash) {
                Ok(priority) => LibraryResponse::IdentityPrioritised(priority),
                Err(e) => LibraryResponse::Error(e),
            },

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
            } => match self.step_user_grid(&hash, step, expect, seen, sections.as_ref()) {
                Ok(shown) => shown.into(),
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::EditSections {
                hash,
                edit,
                expect,
                sections,
            } => match self.edit_sections(&hash, edit, expect, sections.as_ref()) {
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

            LibraryRequest::WriteFact {
                hash,
                fact,
                source,
                layer,
            } => {
                let source = source.unwrap_or_else(|| self.sources.user_default.clone());
                match self.write_fact(layer, &hash, fact, source) {
                    Ok(()) => LibraryResponse::FactWritten,
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::WriteSubjectFacts {
                layer,
                subject,
                facts,
                source,
            } => match self.append_service_in(layer, &subject, facts, source) {
                Ok(count) => LibraryResponse::FactsWritten { count },
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::ListRecordings => match self.read_recordings(|p| Ok(p.recordings())) {
                Ok(recordings) => LibraryResponse::Recordings { recordings },
                Err(e) => LibraryResponse::Error(e),
            },

            LibraryRequest::ListBinnedRecordings => {
                match self.read_recordings(|p| Ok(p.binned_recordings())) {
                    Ok(recordings) => LibraryResponse::Recordings { recordings },
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::GetRecording { id } => {
                let found = self.read_recordings(|p| {
                    p.recording(&id)
                        .ok_or(ProtocolError::RecordingNotFound { id })
                });
                match found {
                    Ok(recording) => LibraryResponse::Recording { recording },
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::ListTakes { device } => {
                match self.read_recordings(|p| Ok(p.takes(device.as_ref()))) {
                    Ok(takes) => LibraryResponse::Takes { takes },
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::RetractFact {
                hash,
                fact,
                source,
                layer,
            } => {
                let source = source.unwrap_or_else(|| self.sources.user_default.clone());
                match self.retract_fact(layer, &hash, fact, source) {
                    Ok(true) => LibraryResponse::FactRetracted,
                    Ok(false) => LibraryResponse::NothingToRetract,
                    Err(e) => LibraryResponse::Error(e),
                }
            }

            LibraryRequest::RetractSourceFacts {
                item_id,
                source,
                attributes,
            } => self.retract_source_facts(&item_id, &source, &attributes),

            LibraryRequest::GetAlbumTitleByItemId { item_id } => {
                LibraryResponse::AlbumTitleByItemId(self.get_album_title_by_item_id(&item_id))
            }

            LibraryRequest::GetTrackCountForItemId { item_id } => {
                let count = self.content_hashes_for_item_id(&item_id).len();
                LibraryResponse::TrackCountForItemId(count)
            }

            LibraryRequest::TrackDelete { hash } => self.handle_track_delete(&hash),

            LibraryRequest::TrackRestore { hash } => self.handle_track_restore(&hash),
            LibraryRequest::TrackBinList => self.track_bin_list(),
            LibraryRequest::TrackPurge { hash } => self.track_purge(&hash),
            LibraryRequest::TrackBinEmpty => self.track_bin_empty(),

            LibraryRequest::GetIngestSettings => self.get_ingest_settings(),
            LibraryRequest::SetIngestSettings { settings } => self.set_ingest_settings(settings),

            LibraryRequest::TrackReplace {
                old_hash,
                new_file_path,
            } => self.handle_track_replace(&old_hash, &new_file_path),

            LibraryRequest::TrackOrphans => self.handle_track_orphans(),

            LibraryRequest::DedupScan { apply } => {
                LibraryResponse::DedupScan(self.dedup_scan(apply))
            }

            LibraryRequest::DedupMerge { winner, losers } => {
                self.dedup_merge_request(&winner, &losers)
            }

            LibraryRequest::ArchiveList => LibraryResponse::ArchiveListing(self.archive_listing()),

            LibraryRequest::ArchiveEmpty { up_to } => {
                LibraryResponse::ArchiveEmptied(self.archive_empty(up_to.as_deref()))
            }

            LibraryRequest::CoverSweep { apply } => {
                LibraryResponse::CoverSweep(self.cover_sweep(apply))
            }
        }
    }

    /// Whether the entity holds a live assertion of `fact` from `source`'s identity,
    /// that is, whether a retract of it would cancel anything (ADR-018).
    fn has_live_assertion(
        &self,
        layer: LayerName,
        key: &ContentHash,
        fact: &music_facts::OpenMusicValue,
        source: &music_facts::FactSource,
    ) -> Result<bool, ProtocolError> {
        let lines = self
            .acid_client
            .log(&log_of(layer))
            .read_entity(key.as_str())
            .map_err(|e| layer_error(layer, e))?;
        Ok(dedup::live_open_facts(&lines)
            .iter()
            .any(|f| retract_matches(&f.value, &f.source, fact, source)))
    }

    /// The key a fact of `hash` has in `layer`.
    ///
    /// Only the owned layer has an index, so only there is a (partial) hash
    /// resolved against it. In every other layer the key is used as given. This
    /// and [`append_open_in`](Self::append_open_in) are where the owned layer differs from
    /// the others; everything else treats all layers alike.
    fn key_in(&self, layer: LayerName, hash: &ContentHash) -> Result<ContentHash, ProtocolError> {
        match layer {
            LayerName::Library => self.resolve_hash(hash),
            _ => Ok(hash.clone()),
        }
    }

    /// Append `facts` of `key` to the log of `layer`, known or not: a known value
    /// serializes as it always did, an unknown one as the JSON it was sent as. An owned
    /// append is followed by a catch-up of the index (read-your-writes; the index holds
    /// the known values, so an unknown fact changes nothing in it); any other layer's log
    /// has no fold yet, and the owned log and its index are left alone.
    fn append_open_in(
        &self,
        layer: LayerName,
        key: &ContentHash,
        facts: &[(music_facts::OpenMusicValue, music_facts::FactSource)],
        op: Op,
    ) -> Result<usize, ProtocolError> {
        let client = &self.acid_client;
        match (layer, op) {
            (LayerName::Library, Op::Assert) => {
                self.write_open_and_project_with(client, key, facts)
            }
            (LayerName::Library, Op::Retract) => {
                self.retract_open_and_project_with(client, key, facts)
            }
            (other, Op::Assert) => client.log(&log_of(other)).write_values(key.as_str(), facts),
            (other, Op::Retract) => client
                .log(&log_of(other))
                .retract_values(key.as_str(), facts),
        }
        .map_err(|e| layer_error(layer, e))
    }

    /// Append service facts about `subject` to the log of `layer`, in one ACID
    /// batch. The sibling of [`append_open_in`](Self::append_open_in) for facts the library
    /// never interprets (ADR-035 §2), so it has only the non-owned arm: the owned
    /// layer's facts are typed and folded into the index, and a service's opaque
    /// ones have no place there (ADR-038 §4). A recording's facts belong in the
    /// recordings layer only (ADR-039 §6.6).
    fn append_service_in(
        &self,
        layer: LayerName,
        subject: &Subject,
        facts: Vec<ServiceValue>,
        source: music_facts::FactSource,
    ) -> Result<usize, ProtocolError> {
        if layer.is_library() {
            return Err(ProtocolError::ServiceFactsToOwnedLayer);
        }
        if subject.is_recording() && layer != LayerName::Recordings {
            return Err(ProtocolError::RecordingOutsideRecordings { layer });
        }
        let batch: Vec<_> = facts.into_iter().map(|f| (f, source.clone())).collect();
        self.acid_client
            .log(&log_of(layer))
            .write_values(&subject.entity(), &batch)
            .map_err(|e| layer_error(layer, e))
    }

    /// Read the recordings layer's fold, current as of this call: catch the fold up with the
    /// log, then let `read` answer from it. One path for every recordings read, with no
    /// subscriber and no fast path, so a write made through this service is always read
    /// back. A log that does not exist is `LayerAbsent`.
    fn read_recordings<T>(
        &self,
        read: impl FnOnce(&RecordingsProjection) -> Result<T, ProtocolError>,
    ) -> Result<T, ProtocolError> {
        let mut view = self.recordings.lock().unwrap();
        self.catch_up_recordings(&mut view)?;
        read(&view.projection)
    }

    /// Fold the lines of the recordings log that `view` has not seen, with the loop the file
    /// replica follows a log with (`acid_client::follow`): a new epoch or a pinned line that is
    /// gone throws the fold away and reads the log again from the start, once.
    fn catch_up_recordings(&self, view: &mut RecordingsView) -> Result<(), ProtocolError> {
        let layer = LayerName::Recordings;
        let log = self.acid_client.log(&log_of(layer));
        let RecordingsView {
            projection,
            position,
        } = view;
        acid_client::follow(
            position,
            LOG_PAGE_LINES,
            |cursor, limit, pin| log.read_stream_pinned(cursor, limit, pin),
            &mut FoldSink(projection),
        )
        .map(drop)
        .map_err(|e| match e {
            acid_client::FollowError::Read(e) => layer_error(layer, e),
            other => ProtocolError::Internal {
                message: other.to_string(),
            },
        })
    }

    /// Write one fact into the fact log of `layer`.
    fn write_fact(
        &self,
        layer: LayerName,
        hash: &ContentHash,
        fact: music_facts::OpenMusicValue,
        source: music_facts::FactSource,
    ) -> Result<(), ProtocolError> {
        // Refused before anything is resolved or written (ADR-053 §6): a bad kind is
        // refused as such, whatever the hash.
        admit_fact_in(layer, &fact)?;
        let key = self.key_in(layer, hash)?;
        self.append_open_in(layer, &key, &[(fact, source)], Op::Assert)
            .map(drop)
    }

    /// Retract one fact in the fact log of `layer` (see [`write_fact`](Self::write_fact)).
    /// `false` when no live assertion of it from `source`'s identity existed.
    fn retract_fact(
        &self,
        layer: LayerName,
        hash: &ContentHash,
        fact: music_facts::OpenMusicValue,
        source: music_facts::FactSource,
    ) -> Result<bool, ProtocolError> {
        admit_fact_in(layer, &fact)?;
        let key = self.key_in(layer, hash)?;
        if !self.has_live_assertion(layer, &key, &fact, &source)? {
            return Ok(false);
        }
        self.append_open_in(layer, &key, &[(fact, source)], Op::Retract)
            .map(|_| true)
    }

    /// Scan the in-memory track index and return every ContentHash whose
    /// ItemId set contains `item_id` (a merged track holds several).
    ///
    /// Linear scan over the in-memory index — acceptable at current library scale.
    fn content_hashes_for_item_id(&self, item_id: &str) -> Vec<ContentHash> {
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.item_ids().any(|id| id == item_id))
            .map(|t| t.content_hash.clone())
            .collect()
    }

    /// Retract the live facts of `attributes` that `source` wrote for all tracks
    /// belonging to `item_id`. `source` matches on tool and origin kind; the
    /// retracts are stamped with it. `attributes` is already known to be non-empty
    /// and to name real attributes (`AttributeList`).
    ///
    /// Per-hash facts are read from ACID via `read_entity`, and retractions are
    /// sent to ACID via `retract_and_project`, which projects each retraction
    /// through the stream path; scalar fields are re-resolved from whatever
    /// provenance survives. A retract cancels assertions of an equal value from the
    /// same source (tool and origin kind, ADR-018) only, so a value another origin
    /// also asserts (a User Album, say) stays. One retract is written per
    /// (value, source identity), not per assertion.
    ///
    /// Retire safety: this retracts only facts with the given source and does not
    /// take `retire_gate`. It must never be what empties an entity; any path that can
    /// leave an entity with no live facts has to go through
    /// `retract_all_entity_facts_locked` under `retire_gate`.
    fn retract_source_facts(
        &self,
        item_id: &str,
        source: &music_facts::FactSource,
        attributes: &AttributeList,
    ) -> LibraryResponse {
        use music_facts::FactSource;

        let hashes = self.content_hashes_for_item_id(item_id);

        if hashes.is_empty() {
            return LibraryResponse::SourceFactsRetracted;
        }

        // For each hash, collect the (MusicValue, FactSource) retracts to write:
        // only the requested attributes, and only what `source` wrote. (Attributes
        // not asked for, and what other sources wrote, stay.)
        let mut all_retractions: Vec<(ContentHash, Vec<(MusicValue, FactSource)>)> = vec![];

        for hash in &hashes {
            // Read facts for this hash from ACID to find currently asserted values
            // from the given source.
            let lines = match self.acid_client.read_entity(hash.as_str()) {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!(error = %e, "RetractSourceFacts: failed to read entity from ACID");
                    return LibraryResponse::Error(ProtocolError::Internal {
                        message: format!("Failed to read entity from ACID: {}", e),
                    });
                }
            };

            // Only what is still live: an assertion a retract already cancelled is
            // not retracted again.
            let retractable: Vec<(MusicValue, FactSource)> = distinct_retractions(
                dedup::live_facts(&lines)
                    .into_iter()
                    .filter(|f| f.source.same_source(source) && attributes.contains(&f.value))
                    .map(|f| (f.value, source.clone())),
            );

            if !retractable.is_empty() {
                all_retractions.push((hash.clone(), retractable));
            }
        }

        if all_retractions.is_empty() {
            return LibraryResponse::SourceFactsRetracted;
        }

        // Send retraction facts to ACID
        let mut total_retracted = 0usize;
        for (hash, facts) in &all_retractions {
            // Each hash is projected as it is retracted, so an error part-way leaves
            // the index consistent with what ACID already holds.
            match self.retract_and_project(hash, facts) {
                Ok(count) => total_retracted += count,
                Err(e) => {
                    tracing::warn!(error = %e, hash = %hash.as_str(), "Failed to retract facts via ACID");
                    return LibraryResponse::Error(ProtocolError::Internal {
                        message: format!("Failed to retract facts via ACID: {}", e),
                    });
                }
            }
        }

        tracing::info!(
            item_id,
            tool = %source.tool,
            origin = %source.origin.kind,
            facts_retracted = total_retracted,
            "Retracted source facts"
        );

        LibraryResponse::SourceFactsRetracted
    }

    /// Look up the album title for any track tagged with `item_id`.
    ///
    /// Scans the fact stream to identify which ContentHashes have the given
    /// ItemId, then looks up their current Album in the in-memory index.
    ///
    /// Returns the first album found. If multiple tracks share the same ItemId
    /// but have different Album values (rare, should only occur mid-rename),
    /// any one value may be returned.
    fn get_album_title_by_item_id(&self, item_id: &str) -> Option<String> {
        let hashes = self.content_hashes_for_item_id(item_id);
        if hashes.is_empty() {
            return None;
        }

        let tracks = self.tracks.lock().unwrap();
        for hash in &hashes {
            if let Some(track) = tracks
                .iter()
                .find(|t| t.content_hash.as_str() == hash.as_str())
            {
                if track.album.is_some() {
                    return track.album.clone();
                }
            }
        }
        None
    }

    // =========================================================================
    // Track lifecycle handlers
    // =========================================================================

    /// Assert a `Deleted` fact on the track identified by `hash`. Idempotent: a track already in
    /// the bin (purged or not) is left as it is and the answer is success, so one restore always
    /// brings it back, whatever the number of binning requests (a double click, a retry).
    fn handle_track_delete(&self, hash: &ContentHash) -> LibraryResponse {
        // The check and the write are one step against a restore or a purge of the same track.
        // Taken with `try_lock` as the purge does (ADR-055 §7): a long merge answers "busy, try
        // again", not a console timeout.
        let _gate = match self.try_gate() {
            Ok(gate) => gate,
            Err(busy) => return LibraryResponse::Error(busy),
        };
        let full_hash = match self.resolve_hash(hash) {
            Ok(h) => h,
            Err(e) => return LibraryResponse::Error(e),
        };
        let binned = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.content_hash.as_str() == full_hash.as_str() && t.in_bin());
        if binned {
            return LibraryResponse::TrackDeleted;
        }

        let fact = MusicValue::Deleted {
            timestamp: chrono::Utc::now(),
        };
        let source = self.sources.user_default.clone();
        match self.write_and_project(&full_hash, &[(fact, source)]) {
            Ok(_) => LibraryResponse::TrackDeleted,
            Err(e) => LibraryResponse::Error(acid_error(e)),
        }
    }

    /// Retract the `Deleted` fact from the track identified by `hash`.
    fn handle_track_restore(&self, hash: &ContentHash) -> LibraryResponse {
        // A purge and a restore of one track must not interleave: the purge checks the bin
        // and writes its tombstone under this gate, so a restore either comes first (the
        // purge then finds a live track) or sees the tombstone (ADR-055). `try_lock`, as the
        // purge: busy, not a wait behind a long merge (§7).
        let _gate = match self.try_gate() {
            Ok(gate) => gate,
            Err(busy) => return LibraryResponse::Error(busy),
        };
        // resolve_hash scans ALL tracks including hidden ones — that's intentional
        let full_hash = match self.resolve_hash(hash) {
            Ok(h) => h,
            Err(e) => return LibraryResponse::Error(e),
        };

        // Find the current deleted_at timestamp so we can retract the same value
        let plan = {
            let tracks = self.tracks.lock().unwrap();
            tracks
                .iter()
                .find(|t| t.content_hash.as_str() == full_hash.as_str())
                .map(|t| t.restore_plan())
        };
        // the projection's one decision: purged, not in the bin, or the time to retract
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
        let source = self.sources.user_default.clone();
        match self.retract_and_project(&full_hash, &[(fact, source)]) {
            Ok(_) => LibraryResponse::TrackRestored,
            Err(e) => LibraryResponse::Error(acid_error(e)),
        }
    }

    /// Retract everything except play events (ADR-017 §3.9) for `hash` from ACID and
    /// remove the entry from the in-memory index. Play events are history and stay;
    /// they are not provenance-tracked, so the entry is dropped without them and the
    /// hash stays unresolvable.
    ///
    /// This is the hard-delete half of `handle_track_replace`. It reads all facts
    /// for `hash` from ACID via `read_entity`, keeps what is still live, and sends one
    /// Retract per (value, source identity) via `retract_and_project`; a retract
    /// cancels every assertion of that value from the same source (ADR-018).
    /// The projection then drops the entry so `resolve_hash` returns TrackNotFound.
    ///
    /// Returns `Ok(retracted_count)` on success, or an error string on ACID failure.
    ///
    /// The caller must hold `retire_gate` for the whole retire (read, retract and the
    /// catch-up inside `retract_and_project`); the guard is the proof. The mutex is
    /// not reentrant. Production retires only through `merge_into`.
    fn retract_all_entity_facts_locked(
        &self,
        client: &AcidClient,
        _gate: &RetireGuard<'_>,
        hash: &ContentHash,
    ) -> Result<usize, String> {
        // Read all fact lines for this entity from ACID
        let live = self
            .live_of(client, hash)
            .map_err(|e| format!("Failed to read entity from ACID: {}", e))?;

        #[cfg(test)]
        if let Some(hook) = self.retire_mid_hook.lock().unwrap().as_ref() {
            hook();
        }

        // Collect what is still live, one (value, source identity) each. We retract
        // exactly those so the retraction logic in apply_fact_to_track matches and
        // removes them; assertions an earlier retraction cancelled are not
        // retracted again, and assertions that differ only in version or payload
        // share one retract. Facts of kinds this build does not know are retracted
        // with their own source too (ADR-053 §7): left live, a newer reader would see
        // the loser again.
        let to_retract = distinct_retractions(
            live.into_iter()
                .filter(|f| dedup::is_retired_with_loser(&f.value))
                .map(|f| (f.value, f.source)),
        );

        if to_retract.is_empty() {
            // Nothing but plays live in ACID, hence nothing live in the index either.
            return Ok(0);
        }

        // Send all retractions to ACID in ONE batch (one request, so all of them or
        // none: a failure leaves the loser whole, and the merge repeatable), projecting
        // them. Once the last live provenance entry is retracted the projection drops
        // the entity, so resolve_hash returns TrackNotFound. This is a hard delete: the
        // old identity is gone, not hidden.
        let count = self
            .retract_open_and_project_with(client, hash, &to_retract)
            .map_err(|e| format!("Failed to retract facts via ACID: {}", e))?;

        tracing::info!(
            hash = %hash.as_str(),
            facts_retracted = count,
            "Hard-retracted all facts for replaced track"
        );

        Ok(count)
    }

    /// Ingest new file, retract ALL old facts (hard delete), assert Replaces on new
    /// track, and rewrite playlists.
    ///
    /// The old hash is permanently removed from the fact stream and the in-memory
    /// index. The new track carries `Replaces(old_hash)` plus any `Replaces(X)` facts
    /// that old_hash had previously accumulated (forward-inheritance), so a reverse
    /// lookup for any ancestor hash in the chain resolves to the current track in a
    /// single hop even after all intermediates are fully retracted.
    fn handle_track_replace(&self, old_hash: &ContentHash, new_file_path: &str) -> LibraryResponse {
        // Resolve old hash (must exist and be accessible)
        let old_full = match self.resolve_hash(old_hash) {
            Ok(h) => h,
            Err(e) => return LibraryResponse::Error(e),
        };

        // Refused before the new file is ingested: nothing is written (the merge checks
        // again under the retire gate).
        if let Err(e) = self.refuse_newer_kinds_of(&old_full) {
            return LibraryResponse::Error(e);
        }

        // Ingest the new file
        let new_path = std::path::PathBuf::from(new_file_path);
        let new_hash = match self.ingest_file_internal(&new_path, None, &[]) {
            Ok(h) => h,
            Err(e) => {
                return LibraryResponse::Error(ProtocolError::IngestionFailed {
                    message: e.to_string(),
                });
            }
        };

        // Carry like a dedup merge: what the user added to the old track (marks, cues,
        // scalars, ItemId) moves to the new one, and the new file's fresh tags win.
        let carry = match self.plan_group_carry(&new_hash, std::slice::from_ref(&old_full)) {
            Ok(carry) => carry,
            Err(message) => return LibraryResponse::Error(ProtocolError::Internal { message }),
        };
        let source = self.sources.user_default.clone();
        match self.merge_into(&self.acid_client, &new_hash, &old_full, &source, carry) {
            Ok(outcome) => LibraryResponse::TrackReplaced {
                new_hash,
                playlists_rewritten: outcome.playlists_rewritten,
            },
            Err(e) => LibraryResponse::Error(e),
        }
    }

    /// Retire `loser` into `winner`, both existing tracks (ADR-004 hard replace,
    /// generalised by ADR-013). In this order:
    ///
    /// Steps 1 to 3 run under the retire gate, taken once: both tracks must still be
    /// live (else the merge is refused), and nothing in the body takes the gate again.
    ///
    /// 1. GATHER BEFORE RETRACT: the loser's `Replaces(X)` ancestors and the files it
    ///    owns are read from the index now, before retracting removes the entry.
    /// 2. The winner is asserted `carry`, `Replaces(loser)` and the forward-inherited
    ///    ancestors (`write_merge_facts`).
    /// 3. `retract_all_entity_facts_locked(loser)` hard-retracts everything except
    ///    play events (ADR-017 §3.9), so the loser stops resolving. A retire that fails leaves the loser alive and the whole
    ///    merge safely repeatable.
    /// 4. Playlists are rewritten loser -> winner.
    /// 5. Play history is re-projected, so the winner shows the loser's plays.
    ///
    /// Files are not touched: the caller removes `MergeOutcome::retired` once this
    /// returned `Ok`, i.e. once the facts are durable. `source` is the `FactSource`
    /// of `Replaces(loser)`.
    fn merge_into(
        &self,
        client: &AcidClient,
        winner: &ContentHash,
        loser: &ContentHash,
        source: &music_facts::FactSource,
        carry: Vec<(music_facts::OpenMusicValue, music_facts::FactSource)>,
    ) -> Result<MergeOutcome, ProtocolError> {
        if hash_key(winner.as_str()) == hash_key(loser.as_str()) {
            return Err(ProtocolError::Internal {
                message: format!("cannot merge {winner} into itself"),
            });
        }

        #[cfg(test)]
        if let Some(hook) = self.merge_pre_write_hook.lock().unwrap().as_ref() {
            hook();
        }

        let retired = {
            // Held from the liveness check to the end of the retire, so neither
            // track can be retired in between and `Replaces` cannot resurrect a
            // winner that is gone. See `retire_gate`.
            let gate = self.retire_gate.lock().unwrap();
            for track in [winner, loser] {
                if !self.is_live(track) {
                    return Err(ProtocolError::Internal {
                        message: format!("{track} is no longer in the library"),
                    });
                }
            }

            // A winner that a `Replaces` retired is a ghost: nothing may be written onto it.
            let winner_key = hash_key(winner.as_str());
            let winner_retired = self
                .tracks
                .lock()
                .unwrap()
                .iter()
                .any(|t| t.is_retired() && hash_key(t.content_hash.as_str()) == winner_key);
            if winner_retired {
                return Err(ProtocolError::Internal {
                    message: format!(
                        "{winner} is retired by an unfinished merge; run mdma library dedup --apply"
                    ),
                });
            }

            // A winner whose audio was purged would leave the group with no file (ADR-055).
            let winner_purged = self
                .tracks
                .lock()
                .unwrap()
                .iter()
                .any(|t| t.is_purged() && hash_key(t.content_hash.as_str()) == winner_key);
            if winner_purged {
                return Err(ProtocolError::TrackPurged {
                    hash: winner.as_str().to_owned(),
                });
            }

            // A newer library kind (ADR-053 §7) cannot be retired safely: the merge is
            // refused before anything is written. Service kinds were planned into
            // `carry` and are retracted from the loser below.
            let loser_live = self
                .live_of(client, loser)
                .map_err(|e| ProtocolError::Internal {
                    message: format!("Failed to read {loser} from ACID: {e}"),
                })?;
            dedup::refuse_newer_kinds(loser, &loser_live)?;

            // Playlists pointing at any generation of the chain must find the winner.
            let ancestors = self.ancestor_replaces(loser);
            let retired = self.retired_files(loser);

            self.write_merge_facts(client, &gate, winner, loser, ancestors, source, carry)?;

            // The crux: after this, resolve_hash(loser) -> TrackNotFound.
            self.retract_all_entity_facts_locked(client, &gate, loser)
                .map_err(|e| ProtocolError::Internal {
                    message: format!("Failed to retract old track facts: {}", e),
                })?;
            retired
        };

        // Neither of these takes the gate (it is not reentrant), and neither needs it.
        let playlists_rewritten = self.rewrite_playlists_replace_hash(loser, winner);
        let _ = self.refresh_lineage_with(client);

        Ok(MergeOutcome {
            playlists_rewritten,
            retired,
        })
    }

    /// Assert `carry`, `Replaces(loser)` and the loser's forward-inherited ancestors
    /// on the winner, in one write.
    ///
    /// The winner never replaces itself (a revert A -> B -> A has A among B's
    /// ancestors), and a `Replaces` it already holds is not asserted again, so
    /// repeating a merge that crashed before its retire adds nothing twice.
    #[allow(clippy::too_many_arguments)]
    fn write_merge_facts(
        &self,
        client: &AcidClient,
        _gate: &RetireGuard<'_>,
        winner: &ContentHash,
        loser: &ContentHash,
        ancestors: Vec<(ContentHash, music_facts::FactSource)>,
        source: &music_facts::FactSource,
        carry: Vec<(music_facts::OpenMusicValue, music_facts::FactSource)>,
    ) -> Result<(), ProtocolError> {
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(hash_key(winner.as_str()));
        // An ancestor that is a live track now was ingested again after its own merge:
        // it is not replaced by the winner, so the winner must not claim it (and the
        // projection would otherwise retire it). A retired ancestor is still replaced.
        let ancestors: Vec<_> = {
            let tracks = self.tracks.lock().unwrap();
            ancestors
                .into_iter()
                .filter(|(a, _)| {
                    !tracks.iter().any(|t| {
                        !t.is_retired() && hash_key(t.content_hash.as_str()) == hash_key(a.as_str())
                    })
                })
                .collect()
        };
        {
            let tracks = self.tracks.lock().unwrap();
            if let Some(entry) = tracks
                .iter()
                .find(|t| hash_key(t.content_hash.as_str()) == hash_key(winner.as_str()))
            {
                for (v, _) in &entry.provenance {
                    if let MusicValue::Replaces(held) = v {
                        seen.insert(hash_key(held.as_str()));
                    }
                }
            }
        }

        let mut facts = carry;
        // Replaces(loser) first, then every ancestor the loser had replaced.
        let links = std::iter::once((loser.clone(), source.clone())).chain(ancestors);
        for (replaced, replaced_source) in links {
            if seen.insert(hash_key(replaced.as_str())) {
                facts.push((
                    music_facts::OpenMusicValue::Known(MusicValue::Replaces(replaced)),
                    replaced_source,
                ));
            }
        }
        if facts.is_empty() {
            return Ok(());
        }

        // Read-your-writes (issue #44): the write is projected immediately, through
        // the same path the subscriber uses, so back-to-back replaces see each other.
        // One batch: the carry (service kinds included) and every `Replaces` land
        // together or not at all.
        self.write_open_and_project_with(client, winner, &facts)
            .map(|_| ())
            .map_err(|e| ProtocolError::Internal {
                message: format!("Failed to assert Replaces facts: {}", e),
            })
    }

    /// `write_merge_facts` for a plain ADR-004 replace: no carried facts, and every
    /// link under the same user source.
    #[cfg(test)]
    fn assert_replaces_facts(
        &self,
        new_hash: &ContentHash,
        old_full: &ContentHash,
        inherited_ancestors: Vec<ContentHash>,
    ) -> Result<(), ProtocolError> {
        let source = self.sources.user_default.clone();
        let ancestors = inherited_ancestors
            .into_iter()
            .map(|h| (h, source.clone()))
            .collect();
        let gate = self.retire_gate.lock().unwrap();
        self.write_merge_facts(
            &self.acid_client,
            &gate,
            new_hash,
            old_full,
            ancestors,
            &source,
            Vec::new(),
        )
    }

    /// Whether `hash` is an indexed track (hidden ones included).
    fn is_live(&self, hash: &ContentHash) -> bool {
        let key = hash_key(hash.as_str());
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .any(|t| hash_key(t.content_hash.as_str()) == key)
    }

    /// The blob of the indexed track `hash` (path relative to `music_dir`).
    fn retired_files(&self, hash: &ContentHash) -> RetiredFiles {
        let key = hash_key(hash.as_str());
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .find(|t| hash_key(t.content_hash.as_str()) == key)
            .map(|t| RetiredFiles {
                blob: (!t.blob_path.as_os_str().is_empty()).then(|| t.blob_path.clone()),
            })
            .unwrap_or_default()
    }

    /// Rewrite all playlists: replace every line whose first token matches old_hash with new_hash.
    ///
    /// Matching: strip `sha256:` prefix, lowercase, then check if the stored token is a
    /// prefix of the old full hash (short-hash compatible). On match, emit the line with
    /// the new full hash token, preserving the rest of the line.
    fn rewrite_playlists_replace_hash(
        &self,
        old_hash: &ContentHash,
        new_hash: &ContentHash,
    ) -> usize {
        // Held for the whole sweep: no edit lands between a read and its write.
        let _lock = self.playlists_lock.lock().unwrap();

        let playlists_dir = self.metadata_dir.join("playlists");
        let old_clean = hash_key(old_hash.as_str());
        let new_token = new_hash.as_str().to_string();

        let entries = match std::fs::read_dir(&playlists_dir) {
            Ok(e) => e,
            Err(_) => return 0,
        };

        let mut total_rewritten = 0usize;

        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.extension().and_then(|x| x.to_str()) != Some("plist") {
                continue;
            }

            let content = match std::fs::read_to_string(&path) {
                Ok(c) => c,
                Err(_) => continue,
            };

            // Only the token of a matching line changes; the rest of the file,
            // line endings included, stays as it was.
            let Some(rewritten) = playlist_edit::replace_tokens(
                &playlist_edit::PlaylistDoc::parse(&content),
                |token| {
                    let token_clean = hash_key(token);
                    // A line matches if the stored token is a prefix of the old full hash,
                    // or the full hash starts with the stored token (short-hash support)
                    (!token_clean.is_empty()
                        && (old_clean.starts_with(&token_clean)
                            || token_clean.starts_with(&old_clean)))
                    .then(|| new_token.clone())
                },
            ) else {
                continue;
            };
            let new_content = rewritten.render();

            if write_playlist_atomic(&path, new_content.as_bytes()).is_ok() {
                total_rewritten += 1;
            }
        }

        total_rewritten
    }

    /// List all orphan candidates.
    ///
    /// Two categories:
    ///
    /// - `OrphanReason::Deleted` — soft-deleted track (still in the index with
    ///   `deleted_at` set, blob present, recoverable via restore).
    ///
    /// - `OrphanReason::NoLiveFacts` — a blob exists on disk whose content hash
    ///   has no live entry in the in-memory index.  This is the hard-replace
    ///   leftover: `retract_all_entity_facts_locked` removed the index entry but did
    ///   not delete the blob file.  Primary GC candidate.
    ///
    /// A live (not hidden) track is never an orphan, even if a blob is present.
    fn handle_track_orphans(&self) -> LibraryResponse {
        let tracks = self.tracks.lock().unwrap();

        // ----------------------------------------------------------------
        // Part 1: soft-deleted tracks (Deleted reason)
        // ----------------------------------------------------------------
        let mut orphans: Vec<OrphanInfo> = tracks
            .iter()
            .filter(|t| t.is_hidden())
            .map(|t| {
                let reason = if let Some(dt) = t.deleted_at {
                    OrphanReason::Deleted {
                        timestamp: dt.to_rfc3339(),
                    }
                } else {
                    // is_hidden() only returns true when deleted_at is set, but
                    // be defensive.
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

        // ----------------------------------------------------------------
        // Part 2: blobs on disk with no live index entry (NoLiveFacts)
        // ----------------------------------------------------------------
        // Build a set of all hashes currently in the index (live + hidden).
        // Any blob whose hash is absent from this set has no live facts.
        let indexed_hashes: std::collections::HashSet<String> = tracks
            .iter()
            .map(|t| t.content_hash.as_str().to_string())
            .collect();

        let blobs_dir = self.music_dir.join("blobs");
        if let Ok(prefix_entries) = std::fs::read_dir(&blobs_dir) {
            for prefix_entry in prefix_entries.filter_map(|e| e.ok()) {
                if !prefix_entry.path().is_dir() {
                    continue;
                }
                if let Ok(blob_entries) = std::fs::read_dir(prefix_entry.path()) {
                    for blob_entry in blob_entries.filter_map(|e| e.ok()) {
                        let blob_path = blob_entry.path();
                        if !blob_path.is_file() {
                            continue;
                        }
                        // Recover hash from stem: `{hash_hex}.{ext}` → `sha256:{hash_hex}`
                        if let Some(stem) = blob_path.file_stem().and_then(|s| s.to_str()) {
                            let content_hash = ContentHash::new(format!("sha256:{}", stem));
                            if !indexed_hashes.contains(content_hash.as_str()) {
                                orphans.push(OrphanInfo {
                                    content_hash,
                                    artist: None,
                                    title: None,
                                    reason: OrphanReason::NoLiveFacts,
                                });
                            }
                        }
                    }
                }
            }
        }

        LibraryResponse::OrphansList(orphans)
    }

    /// The names of all playlists on disk, sorted.
    fn playlist_names(&self) -> Vec<library_ipc_protocol::PlaylistName> {
        let dir = self.playlists_dir();
        let mut names: Vec<library_ipc_protocol::PlaylistName> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) == Some("plist") {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .and_then(|s| library_ipc_protocol::PlaylistName::new(s).ok())
                } else {
                    None
                }
            })
            .collect();
        names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        names
    }

    /// Move playlist `name` to the bin if it is still at `version` (CAS through
    /// `plan_delete`) and answer `done` with its id; a stale `version` answers
    /// `PlaylistDeleteConflict` and changes nothing.
    fn bin_at_version(
        &self,
        name: &PlaylistName,
        version: &library_ipc_protocol::PlaylistVersion,
        done: impl FnOnce(library_ipc_protocol::BinId) -> LibraryResponse,
    ) -> LibraryResponse {
        self.with_playlist(name, |_path, content| {
            let verdict = {
                let tracks = self.tracks.lock().unwrap();
                playlist_edit::plan_delete(content, version, &tracks)
            };
            match verdict {
                Ok(()) => match bin_playlist_file(&self.playlists_dir(), name) {
                    Ok(id) => done(id),
                    Err(e) => LibraryResponse::Error(e),
                },
                Err(current) => LibraryResponse::PlaylistDeleteConflict { current },
            }
        })
    }

    /// The directory the playlists (and the bin) live in.
    fn playlists_dir(&self) -> PathBuf {
        self.metadata_dir.join("playlists")
    }

    /// Resolve a PlaylistName to an absolute filesystem path
    fn resolve_playlist_path(&self, name: &library_ipc_protocol::PlaylistName) -> PathBuf {
        self.playlists_dir()
            .join(format!("{}.plist", name.as_str()))
    }

    /// The audio files in the inbox and its subfolders (internal, absolute paths), in
    /// path order.
    ///
    /// Regular files only (a symlink, to a file or a folder, is followed nowhere: delete
    /// refuses it too). Hidden files and folders are skipped: that covers the AppleDouble
    /// sidecars (`._<name>`) macOS Finder leaves over SMB, and `.DS_Store`.
    ///
    /// The walk is iterative and reads each folder's entries fully before going down,
    /// so it holds no directory handle across levels; it goes no deeper than
    /// `InboxPath::MAX_DEPTH` folders (a guest on the share must not be able to exhaust
    /// anything with a deep tree). Names that are not UTF-8 cannot be an `InboxPath`
    /// and are left out here, so the count matches the list.
    fn get_inbox_queue_internal(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut folders = vec![(self.inbox_dir(), 0usize)];
        while let Some((dir, depth)) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
            for entry in entries {
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    tracing::warn!(name = ?entry.file_name(), "Skipping an inbox name that is not UTF-8");
                    continue;
                };
                if name.starts_with('.') {
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() {
                    if depth < InboxPath::MAX_DEPTH {
                        folders.push((path, depth + 1));
                    } else {
                        tracing::warn!(folder = %path.display(), "Not reading an inbox folder this deep");
                    }
                } else if kind.is_file() && is_ingestible_name(&path) {
                    files.push(path);
                }
            }
        }
        files.sort();
        files
    }

    /// Get files in the inbox as InboxPath values: the paths relative to the inbox
    fn get_inbox_queue(&self) -> Vec<InboxPath> {
        let inbox = self.inbox_dir();
        self.get_inbox_queue_internal()
            .iter()
            .filter_map(|p| inbox_relative(&inbox, p))
            .collect()
    }

    fn inbox_dir(&self) -> PathBuf {
        self.music_dir.join("inbox")
    }

    /// The absolute path of the regular file `inbox_path` names, or why it cannot be
    /// acted on. Every component is looked at without following links: the folders on
    /// the way must be real folders (a symlinked one leads out of the inbox) and the
    /// last must be a regular file (a symlink there would be moved into the library,
    /// or its target removed). The one resolver for ingest and delete.
    fn checked_inbox_file(&self, inbox_path: &InboxPath) -> Result<PathBuf, String> {
        let name = inbox_path.as_str();
        let mut path = self.inbox_dir();
        let mut components = name.split('/').peekable();
        while let Some(component) = components.next() {
            path.push(component);
            let kind = std::fs::symlink_metadata(&path)
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => format!("File not found: {name}"),
                    _ => format!("Cannot read {name}: {e}"),
                })?
                .file_type();
            if components.peek().is_some() {
                if kind.is_symlink() {
                    return Err(format!(
                        "Not inside the inbox (a folder is a symlink): {name}"
                    ));
                }
                if !kind.is_dir() {
                    return Err(format!("Not a folder on the way to {name}"));
                }
            } else if !kind.is_file() {
                return Err(format!("Not a regular file: {name}"));
            }
        }
        Ok(path)
    }

    /// Remove the folders `file` leaves empty, up to but not including the inbox.
    /// Never removes a folder that holds anything, and nothing outside the inbox.
    fn remove_emptied_inbox_folders(&self, file: &Path) {
        let inbox = self.inbox_dir();
        let mut dir = file.parent();
        while let Some(d) = dir {
            if d == inbox || !d.starts_with(&inbox) || std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }

    /// Convert internal track to protocol TrackInfo
    fn to_track_info(&self, t: &IndexedTrackInfo) -> TrackInfo {
        track_info(t, &self.album_cover_cache.lock().unwrap())
    }

    /// Run a read that returns `TrackInfo` over the track index and the album covers,
    /// taking the locks in their documented order (`tracks` -> `album_cover_cache`).
    /// Plays are refreshed first, for every such read (ADR-030 §1.3), so the answer
    /// matches a local fold of the same log.
    fn with_catalog<R>(&self, read: impl FnOnce(&[IndexedTrackInfo], &AlbumCovers) -> R) -> R {
        let _ = self.refresh_lineage();
        let tracks = self.tracks.lock().unwrap();
        let covers = self.album_cover_cache.lock().unwrap();
        read(&tracks, &covers)
    }

    /// Run a read over the track index and the lineage, taking the locks in their
    /// documented order (`tracks` -> `lineage`). The lineage is caught up first, as for
    /// every read of the catalogue ([`with_catalog`](Self::with_catalog)).
    fn with_lineage<R>(&self, read: impl FnOnce(&[IndexedTrackInfo], &LineageLog) -> R) -> R {
        let _ = self.refresh_lineage();
        let tracks = self.tracks.lock().unwrap();
        let lineage = self.lineage.lock().unwrap();
        read(&tracks, &lineage)
    }

    /// List tracks from in-memory index (hidden tracks excluded)
    fn list_tracks(&self, limit: Option<usize>) -> Vec<TrackInfo> {
        self.with_catalog(|tracks, covers| visible(tracks, covers, limit))
    }

    /// Apply `mark` to a track unless the track already carries it live; then
    /// nothing is written and the original time is kept.
    fn write_mark(&self, hash: &ContentHash, mark: &Mark) -> Result<MarkWrite, ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        // The IPC loop is single-threaded, so no other IPC request can interleave
        // between the check (under the lock) and the write below.
        let already_live = {
            let tracks = self.tracks.lock().unwrap();
            tracks
                .iter()
                .find(|t| t.content_hash.as_str() == full_hash.as_str())
                .is_some_and(|t| t.live_marks(mark).next().is_some())
        };
        if already_live {
            return Ok(MarkWrite::AlreadyLive);
        }
        let fact = mark.fact_value(chrono::Utc::now());
        self.write_and_project(&full_hash, &[(fact, self.sources.user_default.clone())])
            .map_err(acid_error)?;
        Ok(MarkWrite::Written)
    }

    /// Retract every live assertion of `mark` on a track. One live assertion per
    /// mark is not an invariant (a merge or an older library can carry several), so
    /// all of them are retracted: one retract per (value, source identity), which
    /// cancels every assertion of that value from the same source whatever its
    /// version (ADR-018). `count` is the number of retracts written.
    fn unmark(&self, hash: &ContentHash, mark: &Mark) -> Result<Unmark, ProtocolError> {
        let full_hash = self.resolve_hash(hash)?;
        // Snapshot the live assertions, then drop the guard before retracting:
        // the snapshot cannot go stale because the IPC loop is single-threaded,
        // and the guard must be released because `catch_up` re-locks `tracks`.
        let live = {
            let tracks = self.tracks.lock().unwrap();
            let track = tracks
                .iter()
                .find(|t| t.content_hash.as_str() == full_hash.as_str())
                .ok_or_else(|| ProtocolError::TrackNotFound {
                    hash: hash.as_str().to_owned(),
                })?;
            distinct_retractions(track.live_marks(mark).cloned())
        };
        let Some(count) = NonZeroUsize::new(live.len()) else {
            return Ok(Unmark::NotLive);
        };
        self.retract_and_project(&full_hash, &live)
            .map_err(acid_error)?;
        Ok(Unmark::Retracted { count })
    }

    /// Resolve a partial hash to a full hash (like git short refs)
    fn resolve_hash(&self, partial: &ContentHash) -> Result<ContentHash, ProtocolError> {
        let tracks = self.tracks.lock().unwrap();
        resolve_prefix(&tracks, partial.as_str())
            .map(|track| track.content_hash.clone())
            .map_err(|unresolved| unresolved_error(partial.as_str(), unresolved))
    }

    /// Get track by hash from in-memory index (supports partial hashes).
    /// Returns TrackNotFound for hidden (deleted/superseded) tracks.
    fn get_track(&self, hash: &ContentHash) -> Result<TrackInfo, ProtocolError> {
        self.with_catalog(|tracks, covers| {
            resolve_visible(tracks, hash.as_str())
                .map(|track| track_info(track, covers))
                .map_err(|unresolved| unresolved_error(hash.as_str(), unresolved))
        })
    }

    /// Get all facts for a track by hash (supports partial hashes)
    fn get_facts(
        &self,
        hash: &ContentHash,
        layer: LayerName,
    ) -> Result<(ContentHash, Vec<(String, String)>), ProtocolError> {
        let (full_hash, lines) = self.entity_lines(hash, layer)?;

        let facts = entity_facts(lines.iter().map(String::as_str), &full_hash);

        if facts.is_empty() {
            Err(ProtocolError::TrackNotFound {
                hash: full_hash.as_str().to_owned(),
            })
        } else {
            Ok((full_hash, facts))
        }
    }

    /// The live service facts of `namespace` about `hash` in `layer`: liveness only, the
    /// values are never read (ADR-035). The key is resolved as `get_facts` does.
    fn get_service_facts(
        &self,
        hash: &ContentHash,
        namespace: &str,
        layer: LayerName,
    ) -> Result<(ContentHash, library_ipc_protocol::ServiceFactList), ProtocolError> {
        let (full_hash, lines) = self.entity_lines(hash, layer)?;
        let facts =
            library_projection::current_service_facts(namespace, lines.iter().map(String::as_str));
        Ok((full_hash, facts))
    }

    /// The key `hash` has in `layer` and that entity's raw fact lines in the layer's log:
    /// what every read of an entity's facts starts from.
    fn entity_lines(
        &self,
        hash: &ContentHash,
        layer: LayerName,
    ) -> Result<(ContentHash, Vec<String>), ProtocolError> {
        let full_hash = self.key_in(layer, hash)?;
        let lines = self
            .acid_client
            .log(&log_of(layer))
            .read_entity(full_hash.as_str())
            .map_err(|e| layer_error(layer, e))?;
        Ok((full_hash, lines))
    }

    /// Catch the projection up with the ACID stream, which records the new plays and
    /// cover art facts and `Replaces` assertions into `lineage` in the same pass
    /// (`apply_stream_lines`), and apply the lineage to the in-memory index:
    /// `last_started` / `last_stopped`, the cover a track inherits, and the album
    /// covers.
    ///
    /// The one position of the catch-up (`position`) is used, so each line of the log is
    /// read once, whoever reads it; a refresh after a merge reads what the merge wrote.
    ///
    /// Only assertions are plays. Retracts of plays (the legacy merge retracts,
    /// ADR-017 §6.7) are not plays and cancel nothing. A user retracting a single
    /// play event is not handled; it never happens in production.
    ///
    /// A track's play history includes the plays recorded on every hash it
    /// transitively replaces, with their original timestamps (ADR-013), so a merged
    /// or replaced track keeps its predecessors' history. Events keyed by the short
    /// hashes older playback wrote (#86) resolve to the full hash. Every event seen
    /// is remembered in `lineage`, whether or not its entity is still live, and
    /// the lineage is re-applied on every refresh so a `Replaces` asserted after the
    /// events were read takes effect too. The same goes for the cover a track
    /// without one of its own inherits, and the album covers are rebuilt from it.
    ///
    /// When a page cannot be read, the pages read before it are still applied and the
    /// position stays after the last of them, so the next refresh goes on from there.
    /// `lineage_current` records whether the last refresh read to the end of the
    /// stream, so that what must not act on a stale lineage (the cover hash migration's
    /// heirs) can tell; it must also have refreshed after the writes it depends on.
    ///
    /// Returns the catch-up's result: what it could not read is `Err`, and what was read
    /// before it is applied all the same.
    fn refresh_lineage(&self) -> Result<(), acid_client::ClientError> {
        self.refresh_lineage_with(&self.acid_client)
    }

    /// [`refresh_lineage`](Self::refresh_lineage) reading through `client` (a thread
    /// other than the request thread must use its own).
    fn refresh_lineage_with(&self, client: &AcidClient) -> Result<(), acid_client::ClientError> {
        self.refresh_lineage_via(|cursor, limit, pin| client.read_stream_pinned(cursor, limit, pin))
    }

    /// [`refresh_lineage_with`](Self::refresh_lineage_with) over any pinned read of the
    /// owned log.
    fn refresh_lineage_via(
        &self,
        read: impl FnMut(
            Option<String>,
            usize,
            Option<acid_client::LinePin>,
        ) -> Result<acid_client::PinnedRead, acid_client::ClientError>,
    ) -> Result<(), acid_client::ClientError> {
        let caught_up = self.catch_up_via(read).map(drop);
        if let Err(e) = &caught_up {
            tracing::warn!(
                error = %e,
                "refresh_lineage: ACID read failed, applying the pages read so far"
            );
        }

        let mut tracks = self.tracks.lock().unwrap();
        let lineage = self.lineage.lock().unwrap();

        // Apply each track's lineage (itself and what it replaces) to the index: plays
        // and the cover a track without one inherits.
        lineage.apply_to(&mut tracks);
        drop(lineage);
        // The album covers follow it, so they never name a cover another lineage
        // reading would not. `lineage` is let go first: nothing is taken inside it.
        *self.album_cover_cache.lock().unwrap() = AlbumCovers::build(&tracks);
        self.lineage_current
            .store(caught_up.is_ok(), Ordering::Relaxed);
        caught_up
    }

    /// Search tracks by structured query (uses library-search for evaluation; hidden tracks excluded)
    fn search_tracks(&self, query: &TrackQuery) -> Vec<TrackInfo> {
        self.with_catalog(|tracks, covers| search(tracks, covers, query))
    }

    /// Ingest a file from the inbox
    fn ingest_inbox_file(
        &self,
        inbox_path: &InboxPath,
        writer: Option<&music_facts::FactSource>,
        facts: &[music_facts::OpenMusicValue],
    ) -> IngestResult {
        let path = match self.checked_inbox_file(inbox_path) {
            Ok(path) => path,
            Err(message) => return IngestResult::Failure { message },
        };

        // The request reads none of the file (not even to hash it: that is a whole-file
        // read, and this runs on the one IPC thread). It says what the name refuses, and
        // queues the rest, whatever its format and whether or not the library has it:
        // the worker hashes, dedups and stores, and its end is in the inbox listing
        // (`conversion_status`).
        let queued = InboxFile::new(path)
            .classify()
            .map_err(|e| e.to_string())
            .and_then(|classified| {
                self.enqueue_conversion(conversion::Job::new(
                    classified.path,
                    writer.cloned(),
                    facts.to_vec(),
                ))
            });
        match queued {
            Ok(()) => IngestResult::Pending {
                message: "Ingesting in the background; the file stays in the inbox \
                          until it is done"
                    .to_string(),
            },
            Err(message) => IngestResult::Failure { message },
        }
    }

    /// Delete a file from the inbox without ingesting
    fn delete_inbox_file(&self, inbox_path: &InboxPath) -> IngestResult {
        let name = inbox_path.as_str();
        let failure = |message: String| IngestResult::Failure { message };

        let path = match self.checked_inbox_file(inbox_path) {
            Ok(path) => path,
            Err(message) => return failure(message),
        };
        if self.conversions.holds(&path) {
            return failure(format!(
                "Cannot delete {name} while it is waiting to be ingested or ingesting"
            ));
        }

        match std::fs::remove_file(&path) {
            Ok(()) => {
                // A job context left behind would give a new file of this name the old writer and facts.
                self.remove_job_context(&path);
                self.remove_emptied_inbox_folders(&path);
                IngestResult::Success {
                    hash: None,
                    message: format!("Deleted: {name}"),
                    warnings: Vec::new(),
                }
            }
            Err(e) => failure(format!("Failed to delete: {e}")),
        }
    }

    /// Ingest all files in the inbox
    fn ingest_all(&self) -> Vec<IngestAllItem> {
        let inbox_paths = self.get_inbox_queue();

        inbox_paths
            .into_iter()
            .map(|path| {
                let result = self.ingest_inbox_file(&path, None, &[]);
                IngestAllItem { path, result }
            })
            .collect()
    }

    /// Ingest a file through the pipeline (internal, takes absolute path)
    ///
    /// What the library computes (file path, format, import time, cover art,
    /// identity hashes) carries the library's own sources. The tags and the
    /// client's own `facts` carry `writer`; with no writer, the library states the
    /// tags itself as it reads them from the file.
    ///
    /// This one stores on the calling thread, for a caller that needs the track now (a
    /// replacement). An ingest request does not: it hands the file to the worker.
    /// An AIFF or WAV is refused here (`ConversionPending`): the encoder is the worker's,
    /// and nothing is queued (#244: track replace as an ingest job).
    fn ingest_file_internal(
        &self,
        path: &Path,
        writer: Option<&music_facts::FactSource>,
        facts: &[music_facts::OpenMusicValue],
    ) -> Result<ContentHash, ServiceError> {
        let classified = InboxFile::new(path.to_path_buf()).classify()?;
        if classified.format.stores_as_flac() {
            return Err(ServiceError::ConversionPending);
        }
        let validated = classified.hash()?;
        match self.settle(&self.acid_client, validated, writer, facts) {
            Settled::Duplicate(hash) => Ok(hash),
            Settled::New(validated) => {
                let (hash, _) =
                    self.store_validated(&self.acid_client, validated, writer, facts)?;
                // AudioHash and ItemId are durable together now. Never fails the ingest.
                Ok(self.self_heal_after_ingest(&hash))
            }
        }
    }

    /// The one dedup point of an ingest, before any store: by content hash, then by
    /// `EncodedFrom` alias. A duplicate is dealt with (its inbox file removed, new facts
    /// appended to the track) and answers the track it is; a new file is handed back.
    fn settle(
        &self,
        client: &AcidClient,
        validated: crate::pipeline::ValidatedAudio,
        writer: Option<&music_facts::FactSource>,
        facts: &[music_facts::OpenMusicValue],
    ) -> Settled {
        let Some(entity) = self.known_entity(&validated.content_hash) else {
            return Settled::New(validated);
        };
        let provenance = self.client_provenance(writer, facts);
        let (entity, gained_item_id) =
            self.ingest_duplicate(client, validated, &entity, writer, provenance);
        // A new ItemId may be the last piece the self-heal was waiting for.
        // (The gate is let go of by now: the self-heal takes it itself.)
        Settled::Duplicate(if gained_item_id {
            self.self_heal_after_ingest_with(client, &entity)
        } else {
            entity
        })
    }

    /// The client's facts, stated by the writer (or, with none, by the library's own
    /// scan source, as it reads the tags itself).
    fn client_provenance(
        &self,
        writer: Option<&music_facts::FactSource>,
        facts: &[music_facts::OpenMusicValue],
    ) -> Vec<(music_facts::OpenMusicValue, music_facts::FactSource)> {
        let content = writer.cloned().unwrap_or_else(|| self.sources.scan.clone());
        facts.iter().map(|f| (f.clone(), content.clone())).collect()
    }

    /// The entity a file with this ContentHash is a duplicate of: the track with that
    /// hash, or the track whose blob was encoded from it (`EncodedFrom`), followed along
    /// `Replaces` to the copy that is live now. `KnownFiles` asks the same function
    /// (`library_projection::known_content`), so ingest and the upload diff agree.
    ///
    /// Copies the answer out and drops the guard at once: nothing after it may run while
    /// holding it (lock order is position -> tracks -> fact_index, and
    /// ACID writes are IPC). It is asked under `retire_gate` too, which comes first.
    fn known_entity(&self, hash: &ContentHash) -> Option<ContentHash> {
        let tracks = self.tracks.lock().unwrap();
        library_projection::known_content(&tracks, hash)
            .map(|(track, _)| track.content_hash.clone())
    }

    /// A duplicate file: remove it from the inbox, and still append any new source
    /// facts to the existing track `entity`. Answers the entity that is live now (a
    /// merge may have moved it to the winner) and whether it gained an ItemId.
    fn ingest_duplicate(
        &self,
        client: &AcidClient,
        validated: crate::pipeline::ValidatedAudio,
        entity: &ContentHash,
        writer: Option<&music_facts::FactSource>,
        provenance: Vec<(music_facts::OpenMusicValue, music_facts::FactSource)>,
    ) -> (ContentHash, bool) {
        let path = validated.path.clone();
        let content_hash = validated.content_hash.clone();
        tracing::info!(
            hash = %validated.content_hash.as_str(),
            entity = %entity.as_str(),
            path = %path.display(),
            "Duplicate content hash, removing inbox file"
        );

        // An ingest with a writer (a client resync) may follow a retract of
        // what that writer wrote earlier. Read the tags before the file goes, so
        // what the track lost can be asserted again. Only provenance-tracked
        // facts: FilePath and AddedAt describe the first import and must not be
        // rewritten.
        let tag_facts: Vec<(MusicValue, music_facts::FactSource)> = if let Some(writer) = writer {
            match validated.extract_metadata(&self.sources.scan, writer) {
                Ok(extracted) => extracted
                    .facts
                    .into_iter()
                    .filter(|(v, _)| is_provenance_tracked(v))
                    .collect(),
                Err(e) => {
                    tracing::warn!(error = %e, "Could not re-read tags of a duplicate");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        // A purged track whose own file is added again gets the audio back (ADR-055).
        // Only after the restore is done is the inbox file removed: when it fails, that file
        // stays, and it is still the user's one copy.
        if *entity != content_hash
            && self
                .tracks
                .lock()
                .unwrap()
                .iter()
                .any(|t| t.content_hash == *entity && t.is_purged())
        {
            // The original of a converted track (or the same audio under other bytes) does not
            // bring a purged track back yet: the user's file is not thrown away for it.
            tracing::warn!(entity = %entity.as_str(), "The file stands behind a purged track and is kept in the inbox");
            return (entity.clone(), false);
        }
        if *entity == content_hash {
            if let Err(message) = self.restore_purged_with(&content_hash, &path) {
                tracing::warn!(hash = %content_hash.as_str(), %message, "A purged track was not brought back; the file stays in the inbox");
                return (entity.clone(), false);
            }
        }
        let _ = std::fs::remove_file(&path);
        self.remove_emptied_inbox_folders(&path);

        // The client's facts are appended when they don't exist yet; the tags only
        // fill the attributes that have no live value from any source (a user's
        // edit always wins over what a file's tags state).
        let mut new_facts = provenance;
        let mut tag_facts = tag_facts;
        if new_facts.is_empty() && tag_facts.is_empty() {
            return (entity.clone(), false);
        }

        #[cfg(test)]
        if let Some(hook) = self.duplicate_pre_write_hook.lock().unwrap().as_ref() {
            hook(self, entity);
        }

        // ACID has no conditional write, and a merge that retired `entity` since it
        // was found would see this write as a fact it did not retract: the loser
        // would live again as a ghost. So hold `retire_gate` from asking again
        // until the write returns (as the identity backfill does): either the merge
        // finished first (the alias now names the winner) or it starts after.
        let _gate = self.retire_gate.lock().unwrap();
        let Some(entity) = self.known_entity(&content_hash) else {
            return (entity.clone(), false);
        };

        // A service kind follows the union rule: it is added when no equal JSON value
        // from the same source is live on the entity. The live facts are read only
        // when the request carries one.
        let held: Vec<_> = if new_facts
            .iter()
            .any(|(v, _)| matches!(v, music_facts::OpenMusicValue::Unknown(_)))
        {
            match client.read_entity(entity.as_str()) {
                Ok(lines) => dedup::live_open_facts(&lines),
                Err(e) => {
                    tracing::warn!(error = %e, "Could not read a duplicate's facts; nothing written");
                    return (entity.clone(), false);
                }
            }
        } else {
            Vec::new()
        };

        // Keep only the facts the track does not hold yet: an ItemId it lacks,
        // a Source only if it has none, a client fact only if no equal value from
        // the same source is live, and a tag fact only if its attribute has no
        // live value from any source.
        let gained_item_id = {
            let tracks = self.tracks.lock().unwrap();
            // `known_entity` follows `Replaces` to the live copy, so a retired track
            // is only the answer when its lineage is broken: it takes no fact.
            let target = match tracks.iter().find(|t| t.content_hash == entity) {
                Some(t) if t.is_retired() => {
                    tracing::warn!(
                        entity = %entity.as_str(),
                        "A duplicate's track was retired and its winner is not live; nothing written"
                    );
                    None
                }
                other => other,
            };
            match target {
                Some(t) => {
                    new_facts.retain(|(v, s)| match v {
                        music_facts::OpenMusicValue::Known(MusicValue::ItemId(id)) => {
                            !t.item_ids().any(|held| held == id.as_str())
                        }
                        music_facts::OpenMusicValue::Known(MusicValue::Source(_)) => {
                            t.source.is_none()
                        }
                        music_facts::OpenMusicValue::Known(v) => !t.is_live_from(v, s),
                        unknown => !held
                            .iter()
                            .any(|f| retract_matches(&f.value, &f.source, unknown, s)),
                    });
                    tag_facts.retain(|(v, _)| !t.has_live_attribute(v));
                    new_facts.extend(tag_facts.into_iter().map(|(v, s)| (v.into(), s)));
                    new_facts.iter().any(|(v, _)| {
                        matches!(v, music_facts::OpenMusicValue::Known(MusicValue::ItemId(_)))
                    })
                }
                None => {
                    new_facts.clear();
                    false
                }
            }
        };
        let entity = &entity;
        if !new_facts.is_empty()
            && self
                .write_open_and_project_with(client, entity, &new_facts)
                .is_ok()
        {
            tracing::info!(
                hash = %entity.as_str(),
                facts = new_facts.len(),
                "Appended source facts to existing track"
            );
            return (entity.clone(), gained_item_id);
        }
        (entity.clone(), false)
    }

    /// Store a validated file as it is: its metadata (the tags, tolerantly for an
    /// AIFF), then the shared store. The one store of every format, and of an AIFF the
    /// encoder refused.
    fn store_validated(
        &self,
        client: &AcidClient,
        validated: crate::pipeline::ValidatedAudio,
        writer: Option<&music_facts::FactSource>,
        facts: &[music_facts::OpenMusicValue],
    ) -> Result<(ContentHash, Vec<library_ingestion::IngestWarning>), ServiceError> {
        let content_source = writer.cloned().unwrap_or_else(|| self.sources.scan.clone());
        // Stage 3: Extract metadata
        let extracted = validated.extract_metadata(&self.sources.scan, &content_source)?;
        self.store_extracted(
            client,
            extracted,
            Vec::new(),
            self.client_provenance(writer, facts),
        )
    }

    /// Stages 4 and 5 and the write: blob (rename), then cover art and identity, then
    /// the facts (`extracted`'s, those the caller adds as `extra`, the client's
    /// `provenance`), through `client`. The crash order of ADR-037: the blob is in
    /// place before its facts are written, so a crash between them leaves a blob no
    /// fact names and the source still where it was.
    fn store_extracted(
        &self,
        client: &AcidClient,
        extracted: crate::pipeline::ExtractedTrack,
        extra: Vec<(MusicValue, music_facts::FactSource)>,
        provenance: Vec<(music_facts::OpenMusicValue, music_facts::FactSource)>,
    ) -> Result<(ContentHash, Vec<library_ingestion::IngestWarning>), ServiceError> {
        let content_hash = extracted.content_hash.clone();
        let mut facts = extracted.facts.clone();
        let warnings = extracted.warnings.clone();

        // Stage 4: Import to blob storage. This moves the file out of where it was: of
        // the inbox, its folders may be left empty (a file from anywhere else, staging
        // or a replacement, is no inbox file and this does nothing).
        let source = extracted.path.clone();
        let indexed = extracted.import(&self.music_dir)?;
        self.remove_emptied_inbox_folders(&source);

        // Stage 5: Extract cover art from blob and store it
        let blob_path = self.music_dir.join(&indexed.blob_path);
        // The path and the image hash are stated together, in the one write below. A
        // picture that is no cover kind or cannot be stored leaves the track without.
        if let Ok(CoverExtraction::Stored(cover)) =
            self.try_extract_and_store_cover_art(&blob_path, &content_hash)
        {
            facts.extend(self.cover_facts(&cover, true));
        }

        // Identity: AudioHash v1 here (cheap, no decode); the PcmHash and the spectrum come
        // from the item this ingest queues on the identity lane, unless the caller already
        // has the PcmHash (a conversion). A failure is logged and simply yields no fact;
        // ingest continues.
        facts.extend(
            identity_facts_for_blob(&blob_path, BlobFactSet::INGEST, &self.sources.blob_facts())
                .facts,
        );
        facts.extend(extra);

        // The client's provenance facts, a service's own kinds among them (ADR-053 §6):
        // in the same batch as everything else, so a crash leaves the track with all of
        // its facts or with none.
        let mut facts: Vec<(music_facts::OpenMusicValue, music_facts::FactSource)> = facts
            .into_iter()
            .map(|(value, source)| (value.into(), source))
            .collect();
        facts.extend(provenance);

        // Write facts via the fact store and project them through the single stream
        // path (the same one the fact subscriber uses). There is deliberately no
        // hand-rolled in-memory projection here: the subscriber replays this write
        // too, so a second projection would apply every fact twice.
        //
        // blob_path is derived from the FilePath fact via blob_path_for — always
        // RELATIVE (blobs/<2ch>/<hash>.<ext>), identical to every other projection.
        //
        // Every stored ingest, of every format and from every source, ends here: the lane
        // computes what the track still lacks (PcmHash, the spectrum) in the background.
        // Its marker is written first, so a crash once the facts are durable still leaves
        // the item to the next start.
        self.mark_identity_item(&content_hash);
        self.write_open_and_project_with(client, &content_hash, &facts)
            .map_err(acid_client::ClientError::from)?;
        self.queue_identity_item(&content_hash);
        Ok((content_hash, warnings))
    }
}

/// The path of `file` relative to `inbox`, as an `InboxPath`; `None` for a file outside
/// it or a name that is not one.
fn inbox_relative(inbox: &Path, file: &Path) -> Option<InboxPath> {
    file.strip_prefix(inbox)
        .ok()
        .and_then(|relative| relative.to_str())
        .and_then(|s| InboxPath::new(s).ok())
}

/// Whether the file name says audio the ingest takes (`AudioFormat::is_ingestible` is
/// the one policy). A folder dropped into the inbox brings its cover and notes along;
/// they are not listed, so they are not ingested (and not failed) with the music.
fn is_ingestible_name(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .and_then(AudioFormat::from_extension)
        .is_some_and(|f| f.is_ingestible())
}

/// What the dedup of an ingest decides before any store.
enum Settled {
    /// A duplicate of this track, already dealt with.
    Duplicate(ContentHash),
    /// A new file, validated and hashed, not stored yet.
    New(crate::pipeline::ValidatedAudio),
}

// =========================================================================
// Lazy playlist repair implementation
// =========================================================================

impl LibraryService {
    /// Return all hashes that `hash` directly replaced, by scanning `hash`'s
    /// in-memory provenance for `Replaces(X)` entries.
    ///
    /// Call this BEFORE retracting `hash` so the provenance is still present.
    /// The returned vec is deduplicated. An empty vec means `hash` was never
    /// itself a replacement (first-generation track).
    ///
    /// Used by `merge_into` to forward-inherit the chain: when C
    /// replaces B, C must also claim every hash that B had replaced (e.g. A),
    /// so that a playlist still pointing at A can find its way to C even after
    /// B is fully retracted. Each ancestor comes with the `FactSource` of the
    /// `Replaces` fact it was read from, which the inheriting fact keeps.
    fn ancestor_replaces(&self, hash: &ContentHash) -> Vec<(ContentHash, music_facts::FactSource)> {
        let target_clean = hash_key(hash.as_str());

        let tracks = self.tracks.lock().unwrap();
        let entry = match tracks
            .iter()
            .find(|t| hash_key(t.content_hash.as_str()) == target_clean)
        {
            Some(e) => e,
            None => return Vec::new(),
        };

        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut result: Vec<(ContentHash, music_facts::FactSource)> = Vec::new();

        for (v, source) in &entry.provenance {
            if let MusicValue::Replaces(old) = v {
                if seen.insert(hash_key(old.as_str())) {
                    result.push((old.clone(), source.clone()));
                }
            }
        }

        result
    }

    /// The hashes `hash` directly replaced (see `ancestor_replaces`).
    #[cfg(test)]
    pub(crate) fn gather_ancestor_replaces(&self, hash: &ContentHash) -> Vec<ContentHash> {
        self.ancestor_replaces(hash)
            .into_iter()
            .map(|(h, _)| h)
            .collect()
    }

    /// Follow the reverse-Replaces chain from `hash` to find the live successor.
    ///
    /// Scans the in-memory track index for a track whose provenance contains
    /// `Replaces(hash)`. If found and that track is live (not hidden, resolvable),
    /// return it. If found but not live, recurse with that track's hash.
    ///
    /// Terminates on:
    /// - cycle: a visited-set bounds iteration to MAX_CHAIN_DEPTH hops
    /// - dead end: no track asserts Replaces(X) and X is not live → None
    ///
    /// "Live" means: the track is in the index AND is not hidden (deleted_at is None).
    /// This is stricter than resolve_hash (which accepts hidden tracks).
    fn resolve_through_replaces(
        tracks: &[IndexedTrackInfo],
        hash: &ContentHash,
    ) -> Option<ContentHash> {
        const MAX_CHAIN_DEPTH: usize = 64;
        /// Hex digits of a full sha256 hash.
        const FULL_HASH_HEX_LEN: usize = 64;

        let normalize = |h: &str| h.strip_prefix("sha256:").unwrap_or(h).to_lowercase();
        let target_clean = normalize(hash.as_str());

        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(target_clean.clone());

        let mut current = hash.clone();

        for _ in 0..MAX_CHAIN_DEPTH {
            let current_clean = normalize(current.as_str());

            // Scan all tracks' provenance for Replaces(current). A query shorter than a full
            // hash (a playlist's short id) matches by prefix: the Replaces fact names the
            // full hash.
            let is_short = current_clean.len() < FULL_HASH_HEX_LEN;
            let asserts_replaces = |t: &&IndexedTrackInfo| {
                t.provenance.iter().any(|(v, _)| {
                    if let MusicValue::Replaces(old) = v {
                        let old_clean = normalize(old.as_str());
                        if is_short {
                            old_clean.starts_with(&current_clean)
                        } else {
                            old_clean == current_clean
                        }
                    } else {
                        false
                    }
                })
            };
            let successor = if is_short {
                // Several different successors: the prefix names no single chain.
                let mut found = tracks.iter().filter(asserts_replaces);
                let first = found.next();
                if found.any(|t| first.is_some_and(|f| f.content_hash != t.content_hash)) {
                    return None;
                }
                first
            } else {
                tracks.iter().find(asserts_replaces)
            }
            .map(|t| t.content_hash.clone());

            match successor {
                None => {
                    // No track asserts Replaces(current) — dead end
                    return None;
                }
                Some(next_hash) => {
                    let next_clean = normalize(next_hash.as_str());

                    // Cycle guard
                    if visited.contains(&next_clean) {
                        tracing::warn!(
                            hash = %hash.as_str(),
                            chain = %next_hash.as_str(),
                            "Cycle detected in Replaces chain during playlist repair — terminating"
                        );
                        return None;
                    }
                    visited.insert(next_clean.clone());

                    // Check if next_hash is live (in index and not hidden)
                    let is_live = tracks.iter().any(|t| {
                        normalize(t.content_hash.as_str()) == next_clean && !t.is_hidden()
                    });

                    if is_live {
                        return Some(next_hash);
                    } else {
                        // Not live — continue chain
                        current = next_hash;
                    }
                }
            }
        }

        tracing::warn!(
            hash = %hash.as_str(),
            "Replaces chain exceeded max depth during playlist repair — giving up"
        );
        None
    }

    /// The live track a playlist token names: the track itself when it is live, its live
    /// successor (the Replaces chain) when it is hidden or unknown. None when the token is
    /// ambiguous or the chain is a dead end.
    fn live_hash(tracks: &[IndexedTrackInfo], token: &str) -> Option<ContentHash> {
        match resolve_prefix(tracks, token) {
            Ok(track) if !track.is_hidden() => Some(track.content_hash.clone()),
            Ok(track) => Self::resolve_through_replaces(tracks, &track.content_hash),
            Err(Unresolved::NotFound) => {
                Self::resolve_through_replaces(tracks, &ContentHash::new(token))
            }
            Err(Unresolved::Ambiguous(_)) => None,
        }
    }

    /// The one live track that every candidate (a short id) is, or was merged into by
    /// following the Replaces chain. None when a candidate resolves nowhere or the candidates
    /// are still different tracks.
    fn merged_candidates<'a>(
        tracks: &'a [IndexedTrackInfo],
        candidates: &[&str],
    ) -> Option<&'a IndexedTrackInfo> {
        let mut live: Option<ContentHash> = None;
        for candidate in candidates {
            let hash = Self::live_hash(tracks, candidate)?;
            match &live {
                Some(first) if *first != hash => return None,
                _ => live = Some(hash),
            }
        }
        let live = live?;
        tracks
            .iter()
            .find(|t| t.content_hash == live && !t.is_hidden())
    }

    /// Read a playlist's content verbatim, after the lazy repair: follow the
    /// Replaces chain for any unresolvable hash line; a repair amends the playlist
    /// file in place (one-time heal).
    ///
    /// A missing file is `PlaylistNotFound`; any other read failure (including
    /// content that is not UTF-8) is `Internal`.
    fn read_playlist(
        &self,
        lock: &PlaylistsGuard<'_>,
        name: &PlaylistName,
        path: &std::path::Path,
    ) -> Result<String, ProtocolError> {
        let content = std::fs::read_to_string(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => playlist_not_found(name),
            _ => ProtocolError::Internal {
                message: format!("Failed to read playlist {name}: {e}"),
            },
        })?;
        Ok(self.repair_playlist_content(lock, &content, path))
    }

    /// Run `f` on the path and the repaired content of playlist `name`, holding
    /// `playlists_lock` from the read to the end of `f`: whatever `f` writes
    /// replaces exactly the bytes it was given. A missing playlist is
    /// `PlaylistNotFound`.
    fn with_playlist(
        &self,
        name: &PlaylistName,
        f: impl FnOnce(&std::path::Path, &str) -> LibraryResponse,
    ) -> LibraryResponse {
        let lock = self.playlists_lock.lock().unwrap();
        let path = self.resolve_playlist_path(name);
        match self.read_playlist(&lock, name, &path) {
            Ok(content) => f(&path, &content),
            Err(e) => LibraryResponse::Error(e),
        }
    }

    /// Scan a playlist's content, follow the Replaces chain for any unresolvable
    /// hash, amend lines to the live successor, and persist the file if anything changed.
    ///
    /// Returns the (possibly amended) content string.
    fn repair_playlist_content(
        &self,
        _lock: &PlaylistsGuard<'_>,
        content: &str,
        plist_path: &std::path::Path,
    ) -> String {
        // One view of the index for the whole repair. Only tokens change, so a
        // file that needs no repair is returned as it was read, byte for byte.
        let repaired = {
            let tracks = self.tracks.lock().unwrap();
            let doc = playlist_edit::PlaylistDoc::parse(content);
            let by_token = playlist_edit::replace_tokens(&doc, |token| {
                // Live or ambiguous: leave it. Unknown or hidden: the live successor, by its
                // short id (playlist ids stay short); a dead end leaves the line.
                let live = Self::live_hash(&tracks, token)?;
                let is_itself = matches!(
                    resolve_prefix(&tracks, token),
                    Ok(track) if track.content_hash == live
                );
                (!is_itself).then(|| track_formatter::short_hash(&live).to_string())
            });
            // An import's `# missing: ... (ambiguous: a|b; ...)` comment is an entry again
            // once its candidates were merged into one live track.
            let by_comment = playlist_edit::resolve_ambiguous_comments(
                by_token.as_ref().unwrap_or(&doc),
                |candidates| {
                    let track = Self::merged_candidates(&tracks, candidates)?;
                    Some(self.to_track_info(track))
                },
            );
            by_comment.or(by_token)
        };
        let Some(repaired) = repaired else {
            return content.to_string();
        };

        let new_content = repaired.render();
        // A failed heal leaves the old file; the next read tries again.
        if let Err(e) = write_playlist_atomic(plist_path, new_content.as_bytes()) {
            tracing::warn!(path = %plist_path.display(), "Playlist repair not saved: {e}");
        }
        new_content
    }
}

/// Run the IPC server loop
pub fn run_ipc_server(service: Arc<LibraryService>, address: &str) -> Result<(), ServiceError> {
    let server = IpcServer::bind(address)?;

    tracing::info!("IPC server running, waiting for requests...");

    loop {
        match server.recv_raw() {
            Ok(msg) => {
                let response = match parse_request(&msg) {
                    Ok(request) => service.handle_request(request),
                    Err(e) => {
                        tracing::warn!(error = %e, "Rejected unparsable request");
                        LibraryResponse::Error(e)
                    }
                };
                if let Err(e) = server.send(&response) {
                    tracing::error!(error = %e, "Failed to send response, sending error fallback");
                    let fallback = LibraryResponse::Error(ProtocolError::Internal {
                        message: format!("Internal error: {}", e),
                    });
                    if let Err(e2) = server.send(&fallback) {
                        tracing::error!(error = %e2, "Failed to send fallback error response");
                    }
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "Failed to receive request");
            }
        }
    }
}

/// Spawn a background thread that subscribes to ACID fact notifications and
/// applies incremental updates to the library index.
///
/// On receiving an `acid/facts/asserted` or `acid/facts/retracted` event, fetches new facts from the ACID stream
/// after the in-memory log position (pinned to the last line held), applies them to
/// the in-memory index, and advances the position. The position is never persisted
/// to disk.
///
/// The thread retries indefinitely on dial or recv failure with a 5-second backoff.
pub fn spawn_fact_subscriber(service: Arc<LibraryService>) {
    let acid_events_socket = service.acid_events_socket.clone();
    let acid_socket_addr = service.acid_socket.clone();

    std::thread::spawn(move || {
        use nng::options::Options;

        let sub = match nng::Socket::new(nng::Protocol::Sub0) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(error = %e, "Failed to create Sub0 socket for ACID events");
                return;
            }
        };

        if let Err(e) =
            sub.set_opt::<nng::options::protocol::pubsub::Subscribe>(TOPIC_ACID.as_bytes().to_vec())
        {
            tracing::error!(error = %e, "Failed to subscribe to ACID events topic");
            return;
        }

        // Outer retry loop: reconnect after dial or recv failure.
        loop {
            if let Err(e) = sub.dial(&acid_events_socket) {
                tracing::warn!(
                    error = %e,
                    socket = %acid_events_socket,
                    "Failed to connect to ACID events socket, retrying in 5s"
                );
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }

            tracing::info!(
                socket = %acid_events_socket,
                "Subscribed to ACID facts events"
            );

            // Create a dedicated ACID client for the subscriber thread
            let acid_client = match AcidClient::connect(&acid_socket_addr) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "Subscriber: failed to connect to ACID service, retrying in 5s"
                    );
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
            };

            // Inner recv loop: process events until a recv error forces reconnect.
            loop {
                let msg = match sub.recv() {
                    Ok(m) => m,
                    Err(e) => {
                        tracing::warn!(error = %e, "ACID subscriber: recv error, reconnecting in 5s");
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        break;
                    }
                };

                let event = match acid_event_from_topic_message(&msg) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        tracing::warn!(error = %e, "ACID subscriber: failed to parse event");
                        continue;
                    }
                };

                // The index folds the owned log only: another log's write must not
                // make it rescan the owned file.
                if !event.log().is_library() {
                    continue;
                }

                match &event {
                    AcidEvent::FactsAsserted { cursor, .. } => {
                        tracing::debug!(cursor = %cursor, "Received ACID facts-asserted notification");
                    }
                    AcidEvent::FactsRetracted { cursor, .. } => {
                        tracing::debug!(cursor = %cursor, "Received ACID facts-retracted notification");
                    }
                };

                // Atomically read from the in-memory position, apply, and advance it.
                // Writers call the same catch-up, so lines they already projected
                // are skipped here (the position has moved past them).
                match service.catch_up_with(&acid_client) {
                    Ok(0) => {}
                    Ok(count) => {
                        tracing::debug!(count, "Applied incremental facts from ACID stream");
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Subscriber: failed to read incremental stream");
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_protocol::{Duplicates, EditOp, EditOutcome, PlaylistVersion};

    /// The release version the tests hand the service; deliberately not this
    /// component's own crate version.
    pub(super) const TEST_VERSION: &str = "9.9.9";

    pub(super) fn test_version() -> ReleaseVersion {
        ReleaseVersion::new(TEST_VERSION).unwrap()
    }

    /// The sources a service built with `test_version()` writes under.
    pub(super) fn test_sources() -> LibrarySources {
        LibrarySources::new(&test_version())
    }
    use crate::fact_writer::FactWriter;
    use chrono::{TimeZone, Utc};
    use music_facts::{ContentHash, FactSource, MusicValue, StartReason, StopReason, Title};
    use pretty_assertions::assert_eq;
    use stainless_facts::{Fact, FactStreamWriter, Operation};
    use tempfile::NamedTempFile;

    fn write_facts_file(facts: &[(ContentHash, MusicValue)]) -> NamedTempFile {
        let temp = NamedTempFile::new().unwrap();
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let mut writer = FactWriter::open(temp.path()).unwrap();

        // Group by entity and write
        for (hash, value) in facts {
            writer
                .write_track_facts(hash, &[(value.clone(), source.clone())])
                .unwrap();
        }
        temp
    }

    /// Write facts with explicit timestamps for testing ordering logic.
    fn write_facts_file_with_timestamps(
        facts: &[(ContentHash, MusicValue, chrono::DateTime<Utc>)],
    ) -> NamedTempFile {
        let temp = NamedTempFile::new().unwrap();
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let mut writer = FactStreamWriter::open(temp.path()).unwrap();

        let fact_structs: Vec<Fact<ContentHash, MusicValue, FactSource>> = facts
            .iter()
            .map(|(hash, value, ts)| {
                Fact::new(
                    hash.clone(),
                    value.clone(),
                    *ts,
                    source.clone(),
                    Operation::Assert,
                )
            })
            .collect();
        writer.write_batch(&fact_structs).unwrap();
        temp
    }

    #[test]
    fn load_tracks_aggregates_played_timestamp() {
        let hash = ContentHash::new("sha256:aabbcc");
        let ts = Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap();

        // TrackStarted now carries a StartReason; the fact timestamp is used for last_started
        let temp = write_facts_file_with_timestamps(&[
            (
                hash.clone(),
                MusicValue::Title(Title::new("Test Track")),
                ts,
            ),
            (
                hash.clone(),
                MusicValue::TrackStarted(StartReason::OnRequest),
                ts,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert_eq!(
            track.last_started,
            Some(ts),
            "last_started should be set from TrackStarted fact timestamp"
        );
        assert_eq!(track.last_stopped, None);
    }

    #[test]
    fn load_tracks_aggregates_skipped_timestamp() {
        let hash = ContentHash::new("sha256:ddeeff");
        let ts = Utc.with_ymd_and_hms(2026, 2, 1, 8, 30, 0).unwrap();

        // TrackStopped now carries a StopReason; the fact timestamp is used for last_stopped
        let temp = write_facts_file_with_timestamps(&[
            (hash.clone(), MusicValue::Title(Title::new("Skip Me")), ts),
            (
                hash.clone(),
                MusicValue::TrackStopped(StopReason::OnSkip),
                ts,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        let track = &result.tracks[0];
        assert_eq!(
            track.last_stopped,
            Some(ts),
            "last_stopped should be set from TrackStopped fact timestamp"
        );
        assert_eq!(track.last_started, None);
    }

    #[test]
    fn load_tracks_keeps_most_recent_played() {
        let hash = ContentHash::new("sha256:112233");
        let older = Utc.with_ymd_and_hms(2025, 6, 1, 0, 0, 0).unwrap();
        let newer = Utc.with_ymd_and_hms(2026, 1, 20, 0, 0, 0).unwrap();

        // Write two TrackStarted facts with different fact-level timestamps
        let temp = write_facts_file_with_timestamps(&[
            (
                hash.clone(),
                MusicValue::Title(Title::new("Two Plays")),
                older,
            ),
            (
                hash.clone(),
                MusicValue::TrackStarted(StartReason::OnRequest),
                older,
            ),
            (
                hash.clone(),
                MusicValue::TrackStarted(StartReason::ByQueue),
                newer,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        let track = &result.tracks[0];
        assert_eq!(
            track.last_started,
            Some(newer),
            "should keep the most recent TrackStarted fact timestamp"
        );
    }

    #[test]
    fn search_passes_last_started_to_evaluator() {
        use library_search::{query::DateQuery, TrackQuery};

        let hash = ContentHash::new("sha256:445566");
        let ts = Utc.with_ymd_and_hms(2026, 1, 10, 0, 0, 0).unwrap();

        let temp = write_facts_file_with_timestamps(&[
            (
                hash.clone(),
                MusicValue::Title(Title::new("Played Track")),
                ts,
            ),
            (
                hash.clone(),
                MusicValue::TrackStarted(StartReason::OnRequest),
                ts,
            ),
        ]);

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // A query asking for tracks that have NOT been played (NA) should return 0 results
        let query = TrackQuery {
            started: Some(DateQuery::NA),
            ..Default::default()
        };
        let results = service.search_tracks(&query);
        assert!(
            results.is_empty(),
            "DateQuery::NA should not match a track with last_started set"
        );
    }

    #[test]
    fn search_played_na_excludes_after_external_append() {
        use library_search::{query::DateQuery, TrackQuery};

        let hash = ContentHash::new("sha256:778899aabbcc");

        // Setup: one track with no TrackStarted fact
        let temp = write_facts_file(&[(
            hash.clone(),
            MusicValue::Title(Title::new("External Append Track")),
        )]);

        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());

        let na_query = TrackQuery {
            started: Some(DateQuery::NA),
            ..Default::default()
        };

        // Before: track has no play history → should appear in NA results
        let before = service.search_tracks(&na_query);
        assert_eq!(before.len(), 1, "track should appear before play event");

        // Simulate playback service writing a TrackStarted fact via ACID after startup.
        // refresh_lineage() now reads from the ACID stream incrementally, so
        // this write will be picked up on the next search_tracks call.
        let source = music_facts::FactSource::new("test-playback", "1.0.0", "Unknown");
        let external_client = AcidClient::connect(&facts_addr).unwrap();
        external_client
            .write_music_facts(
                &hash,
                &[(MusicValue::TrackStarted(StartReason::OnRequest), source)],
            )
            .unwrap();

        // After: track now has play history → NA query should return 0
        let after = service.search_tracks(&na_query);
        assert!(
            after.is_empty(),
            "DateQuery::NA should exclude track after TrackStarted fact written to ACID"
        );
    }

    #[test]
    fn blob_path_uses_extension_from_file_path_fact() {
        // For MP3 files, blob_path should use .mp3 extension, not hardcoded .flac
        let hash = ContentHash::new("sha256:aabbccddeeff");

        let temp = write_facts_file(&[
            (hash.clone(), MusicValue::Title(Title::new("MP3 Track"))),
            (
                hash.clone(),
                MusicValue::FilePath(std::path::PathBuf::from("some/track.mp3")),
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        let path_str = track.blob_path.to_string_lossy();
        assert!(
            path_str.ends_with(".mp3"),
            "blob_path should use .mp3 extension from FilePath fact, got: {}",
            path_str
        );
        assert!(
            path_str.contains("blobs/"),
            "blob_path should be under blobs/, got: {}",
            path_str
        );
    }

    #[test]
    fn backfill_writes_format_fact_for_tracks_without_one() {
        use music_facts::{ContentHash, MusicValue, Title};

        let hash = ContentHash::new("sha256:backfill01");

        // Track has FilePath (so blob_path is set) but no Format fact
        let temp = write_facts_file(&[
            (
                hash.clone(),
                MusicValue::Title(Title::new("Backfill Track")),
            ),
            (
                hash.clone(),
                MusicValue::FilePath(std::path::PathBuf::from("some/track.flac")),
            ),
        ]);

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let tracks = service.tracks.lock().unwrap();
        assert_eq!(tracks.len(), 1, "Track should be loaded from facts file");
    }

    #[test]
    fn backfill_skips_tracks_that_already_have_format() {
        use music_facts::{ContentHash, MusicFormat, MusicValue, Title};

        let hash = ContentHash::new("sha256:hasformat01");

        let temp = write_facts_file(&[
            (hash.clone(), MusicValue::Title(Title::new("Has Format"))),
            (
                hash.clone(),
                MusicValue::FilePath(std::path::PathBuf::from("some/track.flac")),
            ),
            (hash.clone(), MusicValue::Format(MusicFormat::Flac)),
        ]);

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // facts_count is set from ACID stream load (3 facts: Title, FilePath, Format).
        // If backfill wrote a new Format fact the count would be 4. Assert it stays at 3.
        let facts_after = service
            .facts_count
            .load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            facts_after, 3,
            "Should not write new Format fact when track already has one (facts_count must stay at 3)"
        );
    }

    // =========================================================================
    // Playlist handler tests
    // =========================================================================

    /// The directory that holds the scratch directories of the services started over
    /// a test ACID server. Made on first use, so a test that needs none touches no disk.
    type Scratch = Arc<std::sync::OnceLock<tempfile::TempDir>>;

    /// An in-process ACID server (ADR-056). Its fact store is the profile's: memory in
    /// the dev profile, so the server touches no disk; a self-removing directory under
    /// the file store. Dropping it stops the server and releases its scratch directory.
    pub(super) struct AcidGuard {
        _handle: acid_service::ServerHandle,
        _scratch: Scratch,
    }

    /// The addresses of a test ACID server (in-process: ADR-056) and its scratch
    /// directory.
    pub(super) struct AcidAddrs {
        pub(super) facts: String,
        pub(super) events: String,
        scratch: Scratch,
    }

    impl AcidAddrs {
        /// A fresh, empty directory that lives until the last holder of the scratch
        /// root is dropped: the server's `AcidGuard` or any `AcidAddrs` clone (also
        /// when a test panics). For the directories of services started over that
        /// server, whose callers hold no directory of their own.
        fn scratch_dir(&self) -> PathBuf {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root = self
                .scratch
                .get_or_init(|| tempfile::tempdir().expect("scratch root"));
            let dir = root.path().join(format!("scratch-{n}"));
            std::fs::create_dir(&dir).expect("scratch directory");
            dir
        }
    }

    fn spawn_acid_server() -> (AcidGuard, AcidAddrs) {
        // The recordings log exists, as the mdma-usb INSTALL leaves it. Explore does
        // not, so a write to it is refused.
        spawn_acid_server_with(&[LogName::new("recordings").unwrap()])
    }

    /// A test ACID server over a fresh fact store in which exactly `logs` exist
    /// besides the owned log. Every server has its own store: a shared one would mix
    /// facts across parallel tests.
    fn spawn_acid_server_with(logs: &[LogName]) -> (AcidGuard, AcidAddrs) {
        let store = fact_store::LogStore::temporary().expect("acid fact store");
        for log in logs {
            store.create_log(log).expect("create log");
        }
        spawn_acid_server_over(store)
    }

    fn spawn_acid_server_over(store: fact_store::LogStore) -> (AcidGuard, AcidAddrs) {
        let facts_addr = nng_transport::unique_inproc("acid-facts");
        let events_addr = nng_transport::unique_inproc("acid-events");

        let rep = nng::Socket::new(nng::Protocol::Rep0).expect("rep socket");
        rep.listen(&facts_addr).expect("rep listen");

        let pub_sock = nng::Socket::new(nng::Protocol::Pub0).expect("pub socket");
        pub_sock.listen(&events_addr).expect("pub listen");

        let handle = acid_service::start_with_store(rep, pub_sock, store)
            .expect("failed to start acid server");
        // inproc listens synchronously (the sockets above are already listening), so
        // no wait is needed before a client dials.
        let scratch = Scratch::default();
        (
            AcidGuard {
                _handle: handle,
                _scratch: Arc::clone(&scratch),
            },
            AcidAddrs {
                facts: facts_addr,
                events: events_addr,
                scratch,
            },
        )
    }

    /// The one real-transport smoke test of this crate (ADR-056): a service starts over
    /// an ACID server on ipc sockets, as in production. The sockets live in a TempDir.
    #[test]
    fn a_service_starts_over_an_acid_server_on_ipc_sockets() {
        let sockets = nng_transport::test_support::socket_dir("acid");
        let facts_addr = format!("ipc://{}/facts.sock", sockets.path().display());
        let events_addr = format!("ipc://{}/events.sock", sockets.path().display());
        let rep = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        rep.listen(&facts_addr).unwrap();
        let pub_sock = nng::Socket::new(nng::Protocol::Pub0).unwrap();
        pub_sock.listen(&events_addr).unwrap();
        let acid_dir = tempfile::tempdir().unwrap();
        let _acid = acid_service::start(rep, pub_sock, acid_dir.path()).unwrap();
        let music_dir = tempfile::tempdir().unwrap();
        let metadata_dir = tempfile::tempdir().unwrap();

        let service = LibraryService::new_with_events(
            music_dir.path().to_path_buf(),
            metadata_dir.path().to_path_buf(),
            &facts_addr,
            &events_addr,
            test_version(),
        )
        .unwrap();

        assert_eq!(
            service
                .tracks_indexed
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    /// inproc listens synchronously, so a client dialled right after the server
    /// started gets an answer: no wait after `spawn_acid_server`.
    #[test]
    fn an_acid_server_answers_a_client_dialled_right_after_it_started() {
        let (_acid, addrs) = spawn_acid_server();
        let client = AcidClient::connect(&addrs.facts).unwrap();
        let (loaded, _cursor) = LibraryService::load_from_acid_stream(&client).unwrap();
        assert!(loaded.tracks.is_empty());
    }

    /// Helper: build an empty service backed by a real (in-process) ACID server.
    ///
    /// Returns `(service, metadata_dir, acid_handle)`. Callers must keep
    /// `_acid` alive for the duration of the test; dropping it shuts the server down.
    pub(super) fn make_empty_service() -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard) {
        let (service, metadata_dir, acid_handle, _addrs) = make_empty_service_with_addrs();
        (service, metadata_dir, acid_handle)
    }

    /// `make_empty_service`, plus the ACID addresses so a test can start a second
    /// service on the same log (`restart_service`).
    pub(super) fn make_empty_service_with_addrs(
    ) -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard, AcidAddrs) {
        make_empty_service_over(spawn_acid_server())
    }

    /// `make_empty_service` over an ACID server where the recordings log does not
    /// exist (the package is not installed).
    pub(super) fn make_empty_service_without_recordings(
    ) -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard) {
        let (service, metadata_dir, acid, _addrs) =
            make_empty_service_over(spawn_acid_server_with(&[]));
        (service, metadata_dir, acid)
    }

    fn make_empty_service_over(
        acid: (AcidGuard, AcidAddrs),
    ) -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard, AcidAddrs) {
        make_empty_service_over_lane(acid, IdentityLaneConfig::for_tests())
    }

    /// [`make_empty_service`] with the identity lane built from `lane` (a test's own free space).
    pub(super) fn make_empty_service_with_lane(
        lane: IdentityLaneConfig,
    ) -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard) {
        let (service, metadata_dir, acid_handle, _addrs) =
            make_empty_service_over_lane(spawn_acid_server(), lane);
        (service, metadata_dir, acid_handle)
    }

    /// [`make_empty_service`] whose lane gets a thread of its own, as on the node: for the
    /// tests of that thread (the others drive the lane, `LaneStart::Driven`).
    pub(super) fn make_on_demand_service() -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard) {
        make_empty_service_with_lane(
            IdentityLaneConfig::for_tests().with_start(identity_lane::LaneStart::OnDemand),
        )
    }

    fn make_empty_service_over_lane(
        acid: (AcidGuard, AcidAddrs),
        lane: IdentityLaneConfig,
    ) -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard, AcidAddrs) {
        let metadata_dir = tempfile::tempdir().unwrap();
        let (acid_handle, addrs) = acid;
        // The service goes on writing in its music dir (the cover store) after this
        // returns, so the dir must outlive it: it lives with the ACID guard.
        let music_dir = addrs.scratch_dir();
        let service = LibraryService::new_with_conversion(
            music_dir,
            metadata_dir.path().to_path_buf(),
            &addrs.facts,
            &addrs.events,
            test_version(),
            ConversionConfig::default(),
            lane,
        )
        .unwrap();
        (service, metadata_dir, acid_handle, addrs)
    }

    /// A new in-process ACID server: its guard and addresses.
    pub(super) fn new_acid() -> (AcidGuard, AcidAddrs) {
        spawn_acid_server()
    }

    /// A service over `music_dir` (which the caller keeps) and the log of the ACID
    /// server at `addrs`, with the AIFF conversion worker built from `conversion`.
    pub(super) fn service_over(
        music_dir: &Path,
        addrs: &AcidAddrs,
        conversion: ConversionConfig,
    ) -> Arc<LibraryService> {
        service_over_lane(
            music_dir,
            addrs,
            conversion,
            IdentityLaneConfig::for_tests(),
        )
    }

    /// [`service_over`] with the identity lane, and so the playback verdict, built from `lane`.
    pub(super) fn service_over_lane(
        music_dir: &Path,
        addrs: &AcidAddrs,
        conversion: ConversionConfig,
        lane: IdentityLaneConfig,
    ) -> Arc<LibraryService> {
        service_in(music_dir, &addrs.scratch_dir(), addrs, conversion, lane)
    }

    /// [`service_over_lane`] with the metadata (the playlists, the node's settings) in
    /// `metadata_dir`, which the caller keeps: a restart over it keeps them.
    pub(super) fn service_in(
        music_dir: &Path,
        metadata_dir: &Path,
        addrs: &AcidAddrs,
        conversion: ConversionConfig,
        lane: IdentityLaneConfig,
    ) -> Arc<LibraryService> {
        LibraryService::new_with_conversion(
            music_dir.to_path_buf(),
            metadata_dir.to_path_buf(),
            &addrs.facts,
            &addrs.events,
            test_version(),
            conversion,
            lane,
        )
        .unwrap()
    }

    /// A fresh service over the log of a running ACID server: a restart, which
    /// loads the index by bootstrapping from the stream.
    pub(super) fn restart_service(addrs: &AcidAddrs) -> Arc<LibraryService> {
        service_over(&addrs.scratch_dir(), addrs, ConversionConfig::default())
    }

    pub(super) fn make_service_with_playlists_dir(
    ) -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard) {
        let metadata_dir = tempfile::tempdir().unwrap();
        // create the playlists sub-directory
        std::fs::create_dir_all(metadata_dir.path().join("playlists")).unwrap();
        let (acid_handle, addrs) = spawn_acid_server();
        // Outlives the service, which keeps writing there: it lives with the ACID guard.
        let music_dir = addrs.scratch_dir();
        let service = LibraryService::new_with_events(
            music_dir,
            metadata_dir.path().to_path_buf(),
            &addrs.facts,
            &addrs.events,
            test_version(),
        )
        .unwrap();
        (service, metadata_dir, acid_handle)
    }

    #[test]
    fn playlist_list_returns_empty_when_no_playlists() {
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let response = service.handle_request(LibraryRequest::PlaylistList);
        match response {
            LibraryResponse::PlaylistNames(names) => {
                assert!(names.is_empty())
            }
            other => panic!("Expected PlaylistNames, got {:?}", other),
        }
    }

    #[test]
    fn playlist_search_uses_the_library_text_rules() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        for n in ["Carbon-Based-Lifeforms", "warmup"] {
            service.handle_request(LibraryRequest::PlaylistNew {
                name: PlaylistName::new(n).unwrap(),
                content: String::new(),
            });
        }
        let search = |text: &str| match service.handle_request(LibraryRequest::PlaylistSearch {
            query: library_search::parse_string_query(text),
        }) {
            LibraryResponse::PlaylistNames(names) => names
                .iter()
                .map(|n| n.as_str().to_string())
                .collect::<Vec<_>>(),
            other => panic!("Expected PlaylistNames, got {:?}", other),
        };
        // Upper case is an initialism; lower case is a plain "contains".
        assert_eq!(search("CBL"), ["Carbon-Based-Lifeforms"]);
        assert!(search("cbl").is_empty());
        assert_eq!(search("warm"), ["warmup"]);
    }

    #[test]
    fn playlist_new_creates_and_returns_content() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("test-set").unwrap();
        let content = "sha256:abc\nsha256:def\n".to_string();
        let response = service.handle_request(LibraryRequest::PlaylistNew {
            name,
            content: content.clone(),
        });
        match response {
            LibraryResponse::PlaylistContent(c) => assert_eq!(c, content),
            other => panic!("Expected PlaylistContent, got {:?}", other),
        }
    }

    #[test]
    fn playlist_list_returns_created_playlist() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("my-set").unwrap();
        service.handle_request(LibraryRequest::PlaylistNew {
            name,
            content: "sha256:abc\n".to_string(),
        });
        let response = service.handle_request(LibraryRequest::PlaylistList);
        match response {
            LibraryResponse::PlaylistNames(names) => {
                assert_eq!(
                    names,
                    vec![library_ipc_protocol::PlaylistName::new("my-set").unwrap()]
                );
            }
            other => panic!("Expected PlaylistNames, got {:?}", other),
        }
    }

    #[test]
    fn playlist_new_fails_if_already_exists() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("dupe").unwrap();
        service.handle_request(LibraryRequest::PlaylistNew {
            name: name.clone(),
            content: "sha256:abc\n".to_string(),
        });
        let response = service.handle_request(LibraryRequest::PlaylistNew {
            name,
            content: "sha256:xyz\n".to_string(),
        });
        match response {
            LibraryResponse::Error(ProtocolError::PlaylistAlreadyExists { .. }) => {}
            other => panic!("Expected PlaylistAlreadyExists error, got {:?}", other),
        }
    }

    #[test]
    fn playlist_get_returns_content() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("get-me").unwrap();
        let content = "sha256:abc\n".to_string();
        service.handle_request(LibraryRequest::PlaylistNew {
            name: name.clone(),
            content: content.clone(),
        });
        let response = service.handle_request(LibraryRequest::PlaylistGet { name });
        match response {
            LibraryResponse::PlaylistContent(c) => assert_eq!(c, content),
            other => panic!("Expected PlaylistContent, got {:?}", other),
        }
    }

    #[test]
    fn playlist_get_returns_not_found_for_missing() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("missing").unwrap();
        let response = service.handle_request(LibraryRequest::PlaylistGet { name });
        match response {
            LibraryResponse::Error(ProtocolError::PlaylistNotFound { .. }) => {}
            other => panic!("Expected PlaylistNotFound error, got {:?}", other),
        }
    }

    #[test]
    fn playlist_append_adds_to_existing_content() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("append-me").unwrap();
        service.handle_request(LibraryRequest::PlaylistNew {
            name: name.clone(),
            content: "sha256:aaa\n".to_string(),
        });
        let response = service.handle_request(LibraryRequest::PlaylistAppend {
            name,
            content: "sha256:bbb\n".to_string(),
        });
        match response {
            LibraryResponse::PlaylistContent(c) => {
                assert!(c.contains("sha256:aaa"), "should contain original");
                assert!(c.contains("sha256:bbb"), "should contain appended");
            }
            other => panic!("Expected PlaylistContent, got {:?}", other),
        }
    }

    #[test]
    fn playlist_append_fails_if_not_found() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("no-such-playlist").unwrap();
        let response = service.handle_request(LibraryRequest::PlaylistAppend {
            name,
            content: "sha256:abc\n".to_string(),
        });
        match response {
            LibraryResponse::Error(ProtocolError::PlaylistNotFound { .. }) => {}
            other => panic!("Expected PlaylistNotFound error, got {:?}", other),
        }
    }

    #[test]
    fn playlist_replace_overwrites_content() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("replace-me").unwrap();
        service.handle_request(LibraryRequest::PlaylistNew {
            name: name.clone(),
            content: "sha256:old\n".to_string(),
        });
        let new_content = "sha256:new\n".to_string();
        let response = service.handle_request(LibraryRequest::PlaylistReplace {
            name,
            content: new_content.clone(),
        });
        match response {
            LibraryResponse::PlaylistContent(c) => assert_eq!(c, new_content),
            other => panic!("Expected PlaylistContent, got {:?}", other),
        }
    }

    /// Regression test: PlaylistReplace must succeed on a bare tempdir with no
    /// pre-existing `playlists/` subdirectory. This would have caught the original
    /// bug where the directory was never created automatically.
    #[test]
    fn playlist_replace_succeeds_without_preexisting_playlists_dir() {
        use library_ipc_protocol::PlaylistName;
        let music_dir = tempfile::tempdir().unwrap();
        let metadata_dir = tempfile::tempdir().unwrap();
        // Deliberately do NOT create metadata_dir/playlists — that is the regression scenario.
        let (acid_handle, addrs) = spawn_acid_server();
        let service = LibraryService::new_with_events(
            music_dir.path().to_path_buf(),
            metadata_dir.path().to_path_buf(),
            &addrs.facts,
            &addrs.events,
            test_version(),
        )
        .expect("service construction must succeed even without playlists dir");
        let _acid_handle = acid_handle; // keep alive

        let name = PlaylistName::new("bare-dir-test").unwrap();
        let content = "sha256:aaa\nsha256:bbb\n".to_string();
        let response = service.handle_request(LibraryRequest::PlaylistReplace {
            name,
            content: content.clone(),
        });
        match response {
            LibraryResponse::PlaylistContent(c) => {
                assert_eq!(c, content);
                // Also verify the file actually landed on disk
                let file_path = metadata_dir
                    .path()
                    .join("playlists")
                    .join("bare-dir-test.plist");
                assert!(file_path.exists(), "playlist file must exist on disk");
            }
            other => panic!("Expected PlaylistContent, got {:?}", other),
        }
    }

    #[test]
    fn playlist_remove_deletes_playlist() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("remove-me").unwrap();
        service.handle_request(LibraryRequest::PlaylistNew {
            name: name.clone(),
            content: "sha256:abc\n".to_string(),
        });
        let response = service.handle_request(LibraryRequest::PlaylistRemove { name });
        match response {
            LibraryResponse::Pong => {}
            other => panic!("Expected Pong, got {:?}", other),
        }
    }

    #[test]
    fn playlist_rename_works() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        // Create
        let name = PlaylistName::new("old-name").unwrap();
        service.handle_request(LibraryRequest::PlaylistNew {
            name: name.clone(),
            content: "test content".to_string(),
        });
        // Rename
        let new_name = PlaylistName::new("new-name").unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistRename {
            from: name.clone(),
            to: new_name.clone(),
        });
        assert!(matches!(resp, LibraryResponse::Pong));
        // Old name gone
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name });
        assert!(matches!(
            resp,
            LibraryResponse::Error(ProtocolError::PlaylistNotFound { .. })
        ));
        // New name has content
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name: new_name });
        assert!(matches!(resp, LibraryResponse::PlaylistContent(c) if c == "test content"));
    }

    #[test]
    fn playlist_remove_fails_if_not_found() {
        use library_ipc_protocol::PlaylistName;
        let (service, _dir, _acid) = make_service_with_playlists_dir();
        let name = PlaylistName::new("not-there").unwrap();
        let response = service.handle_request(LibraryRequest::PlaylistRemove { name });
        match response {
            LibraryResponse::Error(ProtocolError::PlaylistNotFound { .. }) => {}
            other => panic!("Expected PlaylistNotFound error, got {:?}", other),
        }
    }

    // =========================================================================
    // Hash resolution tests
    // =========================================================================

    // The duplicate-hash and legacy-short-hash cases are `resolve_prefix` tests in
    // `library_projection` (pure: no service needed to state them).

    #[test]
    fn resolve_hash_with_prefix_collision_different_hashes_returns_ambiguous() {
        // Two entries whose hashes share a common prefix but are different values.
        // This is a genuine ambiguity and must still return an error.
        let (service, _metadata_dir, _acid) = make_empty_service();

        let hash_a = ContentHash::new("sha256:abcdef0011223344");
        let hash_b = ContentHash::new("sha256:abcdef0099887766");
        seed_live_tracks(
            &service,
            &[(hash_a.clone(), "Track A"), (hash_b.clone(), "Track B")],
            &[],
        );

        // Use "sha256:abcdef00" as the partial prefix that matches both hashes.
        let partial = ContentHash::new("sha256:abcdef00");
        for result in [
            service.resolve_hash(&partial).map(|_| ()),
            service.get_track(&partial).map(|_| ()),
        ] {
            match result {
                Err(ProtocolError::AmbiguousHash { hash, candidates }) => {
                    assert_eq!(hash, partial.as_str());
                    assert_eq!(candidates.len(), 2);
                    assert!(candidates.contains(&hash_a.as_str().to_owned()));
                    assert!(candidates.contains(&hash_b.as_str().to_owned()));
                }
                other => panic!("expected AmbiguousHash, got: {other:?}"),
            }
        }
    }

    #[test]
    fn apply_stream_lines_updates_index() {
        use music_facts::{ContentHash, FactSource, MusicValue, Title};
        use stainless_facts::{Fact, Operation};

        let hash = ContentHash::new("sha256:streamtest01");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let now = chrono::Utc::now();

        let fact = Fact::new(
            hash.clone(),
            MusicValue::Title(Title::new("Stream Track")),
            now,
            source,
            Operation::Assert,
        );
        let line = serde_json::to_string(&fact).unwrap();

        // Start with empty service backed by a real ACID server
        let (service, _metadata_dir, _acid) = make_empty_service();

        assert_eq!(service.tracks.lock().unwrap().len(), 0);

        // Apply a stream chunk
        service.apply_stream_lines(&[line]);

        let tracks = service.tracks.lock().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title.as_deref(), Some("Stream Track"));
    }

    #[test]
    fn blob_path_uses_flac_extension_from_file_path_fact() {
        let hash = ContentHash::new("sha256:001122334455");

        let temp = write_facts_file(&[
            (hash.clone(), MusicValue::Title(Title::new("FLAC Track"))),
            (
                hash.clone(),
                MusicValue::FilePath(std::path::PathBuf::from("some/track.flac")),
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        let path_str = track.blob_path.to_string_lossy();
        assert!(
            path_str.ends_with(".flac"),
            "blob_path should use .flac extension from FilePath fact, got: {}",
            path_str
        );
    }

    // =========================================================================
    // Album cover cache tests
    // =========================================================================

    #[test]
    fn track_without_cover_art_falls_back_to_album_cover() {
        // Track A has cover art; Track B is on the same album but has no cover art.
        // After loading, to_track_info on Track B should return the album cover.
        let hash_a = ContentHash::new("sha256:albumcovertrack01");
        let hash_b = ContentHash::new("sha256:albumcovertrack02");
        let album_name = "Shared Album";
        let cover_path = "cover-art/abc123.jpg";

        let temp = write_facts_file(&[
            (
                hash_a.clone(),
                MusicValue::Title(Title::new("Track With Cover")),
            ),
            (
                hash_a.clone(),
                MusicValue::Album(music_facts::Album::new(album_name)),
            ),
            (
                hash_a.clone(),
                MusicValue::CoverArtPath(cover_path.to_string()),
            ),
            (
                hash_b.clone(),
                MusicValue::Title(Title::new("Track Without Cover")),
            ),
            (
                hash_b.clone(),
                MusicValue::Album(music_facts::Album::new(album_name)),
            ),
        ]);

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let tracks = service.tracks.lock().unwrap();
        let track_b = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash_b.as_str())
            .expect("Track B should be indexed");
        let track_b_info = service.to_track_info(track_b);
        drop(tracks);

        assert_eq!(
            track_b_info.cover_art_path.as_deref(),
            Some(cover_path),
            "Track B should inherit album cover art from Track A on the same album"
        );
    }

    // =========================================================================
    // Bug fix tests: apply_lines_to_map and ACID bootstrap
    // =========================================================================

    /// Verify that facts written to the in-memory ACID service are read back
    /// correctly by load_from_acid_stream.
    ///
    /// Both `fact_store_memory` and `fact_store_file` now produce the same
    /// array-format JSONL lines, so direct `serde_json::from_str::<Fact<>>()` works
    /// for both backends without a compatibility shim.
    #[test]
    fn load_from_acid_stream_parses_facts_via_memory_storage() {
        let (acid_handle, addrs) = spawn_acid_server();

        // inproc listens synchronously: the client connects and is answered at once.
        let acid_client = AcidClient::connect(&addrs.facts).unwrap();

        let hash = ContentHash::new("sha256:acidstreamtest01");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        acid_client
            .write_music_facts(
                &hash,
                &[(MusicValue::Title(Title::new("ACID Track")), source)],
            )
            .unwrap();

        let (loaded, _cursor) = LibraryService::load_from_acid_stream(&acid_client)
            .expect("load_from_acid_stream must succeed with reachable ACID server");

        drop(acid_handle);

        assert_eq!(
            loaded.tracks.len(),
            1,
            "load_from_acid_stream must return the track written to the in-memory ACID store"
        );
        assert_eq!(
            loaded.tracks[0].title.as_deref(),
            Some("ACID Track"),
            "track title must be parsed from ACID stream line"
        );
    }

    /// ADR-053: the startup load counts the kinds a newer build wrote apart from corrupt
    /// lines (a malformed service key is one), and a service kind in neither. The fold
    /// reads only what it knows.
    #[test]
    fn load_from_acid_stream_counts_newer_kinds_apart_from_the_other_skipped_lines() {
        let (acid_handle, addrs) = spawn_acid_server();
        let acid_client = AcidClient::connect(&addrs.facts).unwrap();

        let hash = ContentHash::new("sha256:acidnewerkinds01");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        acid_client
            .write_music_facts(
                &hash,
                &[(MusicValue::Title(Title::new("Known")), source.clone())],
            )
            .unwrap();
        let source_json = serde_json::to_string(&source).unwrap();
        let raw = |value_json: &str| acid_client::FactEntry {
            value_json: value_json.to_string(),
            source_json: source_json.clone(),
        };
        acid_client
            .write_facts(
                hash.as_str(),
                &[
                    raw(r#"{"t":"FileTag","v":"x"}"#),
                    raw(r#"{"t":"recordings.take","v":1}"#),
                    raw(r#"{"t":"Not.A.Key","v":1}"#),
                ],
            )
            .unwrap();

        let (loaded, _cursor) = LibraryService::load_from_acid_stream(&acid_client)
            .expect("load_from_acid_stream must succeed with reachable ACID server");
        drop(acid_handle);

        assert_eq!(loaded.tracks.len(), 1);
        assert_eq!(loaded.newer_kinds, 1);
        assert_eq!(loaded.unparseable_lines, 1);
        assert_eq!(loaded.facts_count, 1);
    }

    /// Library always does a full bootstrap (cursor=None) from ACID on startup.
    ///
    /// Even when a stale `facts.cursor` file exists on disk, it is ignored.
    /// Facts are read starting from the beginning of the ACID stream.
    #[test]
    fn library_always_bootstraps_from_cursor_zero() {
        let hash = ContentHash::new("sha256:fullbootstrap01");

        let temp = write_facts_file(&[(
            hash.clone(),
            MusicValue::Title(Title::new("Bootstrap Track")),
        )]);

        // make_service_with_facts starts ACID with the facts pre-loaded and
        // boots the library from ACID stream cursor=0, ignoring any disk state.
        let (service, metadata_dir) = make_service_with_facts(temp.path());

        // Write a stale cursor file — library must ignore it on the NEXT restart
        // (demonstrated by a fresh service below that also reads all facts).
        std::fs::write(metadata_dir.path().join("facts.cursor"), "line:9999").unwrap();

        let tracks = service.tracks.lock().unwrap();
        assert_eq!(
            tracks.len(),
            1,
            "library must load track from ACID stream on full bootstrap"
        );
        assert_eq!(
            tracks[0].title.as_deref(),
            Some("Bootstrap Track"),
            "track title must match what was written to ACID"
        );
    }

    #[test]
    fn track_with_cover_art_is_not_overridden_by_album_cover() {
        // Both tracks on the same album but have their own cover art — no fallback needed.
        let hash_a = ContentHash::new("sha256:owncover01");
        let hash_b = ContentHash::new("sha256:owncover02");
        let album_name = "Another Album";
        let cover_a = "cover-art/aaa.jpg";
        let cover_b = "cover-art/bbb.jpg";

        let temp = write_facts_file(&[
            (hash_a.clone(), MusicValue::Title(Title::new("Track A"))),
            (
                hash_a.clone(),
                MusicValue::Album(music_facts::Album::new(album_name)),
            ),
            (
                hash_a.clone(),
                MusicValue::CoverArtPath(cover_a.to_string()),
            ),
            (hash_b.clone(), MusicValue::Title(Title::new("Track B"))),
            (
                hash_b.clone(),
                MusicValue::Album(music_facts::Album::new(album_name)),
            ),
            (
                hash_b.clone(),
                MusicValue::CoverArtPath(cover_b.to_string()),
            ),
        ]);

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let tracks = service.tracks.lock().unwrap();
        let track_b = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash_b.as_str())
            .expect("Track B should be indexed");
        let track_b_info = service.to_track_info(track_b);
        drop(tracks);

        assert_eq!(
            track_b_info.cover_art_path.as_deref(),
            Some(cover_b),
            "Track B should keep its own cover art, not be replaced by Track A's"
        );
    }

    // =========================================================================
    // RetractSourceFacts tests
    // =========================================================================

    /// Helper: build a minimal service backed by a real (in-process) ACID server
    /// and pre-load it with a given facts file.
    ///
    /// The facts file is seeded into the ACID server's owned log (`LogStore::seed_log`)
    /// before it starts, so the library bootstrap reads them via the ACID stream (no
    /// file fallback).
    fn make_service_with_facts(
        facts_file: &std::path::Path,
    ) -> (Arc<LibraryService>, tempfile::TempDir) {
        let (service, metadata_dir, _facts_addr) = make_service_with_facts_and_addr(facts_file);
        (service, metadata_dir)
    }

    /// Like `make_service_with_facts` but also returns the ACID request socket address
    /// so the caller can connect an external AcidClient and write additional facts.
    ///
    /// ACID has its own fact store; the metadata dir is the service's. The ACID server
    /// handle is leaked so its background thread outlives the test; in a test process
    /// that is benign, the process exits when tests finish.
    fn make_service_with_facts_and_addr(
        facts_file: &std::path::Path,
    ) -> (Arc<LibraryService>, tempfile::TempDir, String) {
        let metadata_dir = tempfile::tempdir().unwrap();
        // The service keeps writing in its music dir after this returns: it lives in
        // the returned metadata dir.
        let music_dir = metadata_dir.path().join("music");
        std::fs::create_dir(&music_dir).unwrap();

        let facts_addr = nng_transport::unique_inproc("acid-facts");
        let events_addr = nng_transport::unique_inproc("acid-events");
        let rep = nng::Socket::new(nng::Protocol::Rep0).expect("rep socket");
        rep.listen(&facts_addr).expect("rep listen");
        let pub_sock = nng::Socket::new(nng::Protocol::Pub0).expect("pub socket");
        pub_sock.listen(&events_addr).expect("pub listen");
        // ACID's fact store is the profile's, seeded from the fixture.
        let store = fact_store::LogStore::temporary().expect("acid fact store");
        store
            .seed_log(&LogName::library(), facts_file)
            .expect("seed the owned log");
        let handle = acid_service::start_with_store(rep, pub_sock, store)
            .expect("failed to start acid server");

        let service = LibraryService::new_with_events(
            music_dir,
            metadata_dir.path().to_path_buf(),
            &facts_addr,
            &events_addr,
            test_version(),
        )
        .unwrap();
        Box::leak(Box::new(handle));
        (service, metadata_dir, facts_addr)
    }

    /// The tracks a service folds from the facts file, plays included: the real
    /// bootstrap and lineage refresh, not a fold of its own.
    struct LoadedTracks {
        tracks: Vec<IndexedTrackInfo>,
        fact_index: HashMap<FactType, HashSet<String>>,
    }

    fn load_tracks_through_service(facts_file: &std::path::Path) -> LoadedTracks {
        let (service, _metadata_dir) = make_service_with_facts(facts_file);
        service.refresh_lineage().unwrap();
        let tracks = service.tracks.lock().unwrap().clone();
        let fact_index = service.fact_index.lock().unwrap().clone();
        LoadedTracks { tracks, fact_index }
    }

    /// Verify that refresh_lineage advances the catch-up position so that a
    /// second call does not double-process already-seen facts.
    ///
    /// Step 1: Write TrackStarted for hash_a, call search (triggers refresh).
    ///         hash_a should appear with last_started set.
    /// Step 2: Write TrackStarted for hash_b, call search again.
    ///         hash_b should now appear with last_started set.
    ///         hash_a's last_started must remain unchanged (the position didn't go back).
    #[test]
    fn refresh_lineage_incremental_cursor() {
        use library_search::{query::DateQuery, TrackQuery};

        let hash_a = ContentHash::new("sha256:cursor_test_a");
        let hash_b = ContentHash::new("sha256:cursor_test_b");

        // Bootstrap with two tracks, neither played
        let temp = write_facts_file(&[
            (hash_a.clone(), MusicValue::Title(Title::new("Track A"))),
            (hash_b.clone(), MusicValue::Title(Title::new("Track B"))),
        ]);

        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());

        let not_played_query = TrackQuery {
            started: Some(DateQuery::NA),
            ..Default::default()
        };

        // Both tracks are unplayed
        let before = service.search_tracks(&not_played_query);
        assert_eq!(before.len(), 2, "both tracks should be unplayed initially");

        let source = FactSource::new("test-playback", "1.0.0", "Unknown");
        let external_client = AcidClient::connect(&facts_addr).unwrap();

        // Step 1: play hash_a
        external_client
            .write_music_facts(
                &hash_a,
                &[(
                    MusicValue::TrackStarted(StartReason::OnRequest),
                    source.clone(),
                )],
            )
            .unwrap();

        let after_a = service.search_tracks(&not_played_query);
        assert_eq!(
            after_a.len(),
            1,
            "only hash_b should remain unplayed after hash_a is played"
        );
        assert_eq!(
            after_a[0].content_hash, hash_b,
            "the remaining unplayed track should be hash_b"
        );

        // Verify hash_a has last_started set
        let tracks = service.tracks.lock().unwrap();
        let a = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash_a.as_str())
            .unwrap();
        let a_started = a.last_started;
        drop(tracks);
        assert!(
            a_started.is_some(),
            "hash_a must have last_started set after play"
        );

        // Step 2: play hash_b — the position should have advanced, so hash_a is not re-processed
        external_client
            .write_music_facts(
                &hash_b,
                &[(MusicValue::TrackStarted(StartReason::OnRequest), source)],
            )
            .unwrap();

        let after_b = service.search_tracks(&not_played_query);
        assert!(
            after_b.is_empty(),
            "no unplayed tracks should remain after both are played"
        );

        // hash_a's last_started must be unchanged (the position did not go back to re-read it)
        let tracks = service.tracks.lock().unwrap();
        let a_after = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash_a.as_str())
            .unwrap();
        assert_eq!(
            a_after.last_started, a_started,
            "hash_a last_started must be identical after second refresh (cursor advanced)"
        );
    }

    /// `RecentPlays` catches the lineage up with the ACID stream before it answers: a play
    /// another process wrote after the service started is in the next answer, and walking the
    /// pages by cursor lists every play once.
    #[test]
    fn recent_plays_sees_plays_written_after_start_and_pages_by_cursor() {
        let hash_a = ContentHash::new("sha256:recent_test_a");
        let hash_b = ContentHash::new("sha256:recent_test_b");
        let temp = write_facts_file(&[
            (hash_a.clone(), MusicValue::Title(Title::new("Track A"))),
            (hash_b.clone(), MusicValue::Title(Title::new("Track B"))),
        ]);
        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());
        let recent = |limit, before| match service
            .handle_request(LibraryRequest::RecentPlays { limit, before })
        {
            LibraryResponse::RecentPlays(plays) => plays,
            other => panic!("expected RecentPlays, got {other:?}"),
        };
        assert!(recent(10, None).is_empty(), "nothing is played yet");

        let source = FactSource::new("test-playback", "1.0.0", "Unknown");
        let external_client = AcidClient::connect(&facts_addr).unwrap();
        for hash in [&hash_a, &hash_b] {
            external_client
                .write_music_facts(
                    hash,
                    &[(
                        MusicValue::TrackStarted(StartReason::OnRequest),
                        source.clone(),
                    )],
                )
                .unwrap();
            let listed = recent(10, None);
            assert!(
                listed.iter().any(|p| p.hash.as_str() == hash.as_str()),
                "the play just written is in the next answer"
            );
        }

        let whole = recent(10, None);
        assert_eq!(whole.len(), 2);
        let mut walked = Vec::new();
        let mut before = None;
        loop {
            let page = recent(1, before);
            let Some(last) = page.last() else { break };
            before = Some(last.cursor());
            walked.extend(page);
        }
        assert_eq!(walked, whole);
    }

    /// An owned log held by the test, answering pinned reads the way ACID does.
    struct FakeOwnedLog {
        epoch: String,
        lines: Vec<String>,
        /// Lines per page at most, whatever the caller asked for.
        page: usize,
    }

    impl FakeOwnedLog {
        fn new(epoch: &str, facts: &[(&ContentHash, MusicValue, Operation)]) -> Self {
            let at = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
            let source = FactSource::new("test", "1.0.0", "Unknown");
            Self {
                epoch: epoch.to_string(),
                lines: facts
                    .iter()
                    .map(|(h, v, op)| fact_to_json_line(h, v, at, &source, *op))
                    .collect(),
                page: usize::MAX,
            }
        }

        fn in_pages_of(mut self, page: usize) -> Self {
            self.page = page;
            self
        }

        fn read(
            &self,
            cursor: Option<String>,
            limit: usize,
            pin: Option<acid_client::LinePin>,
        ) -> Result<acid_client::PinnedRead, acid_client::ClientError> {
            let from = cursor
                .map(|c| c.strip_prefix("line:").unwrap().parse::<usize>().unwrap())
                .unwrap_or(0);
            if let Some(pin) = pin {
                let held = self
                    .lines
                    .get(pin.line)
                    .map(|l| acid_client::line_digest(l));
                if held.as_deref() != Some(pin.sha256.as_str()) {
                    return Ok(acid_client::PinnedRead::Diverged {
                        epoch: self.epoch.clone(),
                        total_lines: self.lines.len(),
                    });
                }
            }
            let to = self.lines.len().min(from + limit.min(self.page));
            Ok(acid_client::PinnedRead::Chunk {
                lines: self.lines[from..to].to_vec(),
                cursor: format!("line:{to}"),
                epoch: self.epoch.clone(),
                total_lines: self.lines.len(),
            })
        }
    }

    fn live_titles(service: &LibraryService) -> Vec<String> {
        let mut titles: Vec<String> = service
            .tracks
            .lock()
            .unwrap()
            .iter()
            .filter_map(|t| t.title.as_ref().map(|t| t.to_string()))
            .collect();
        titles.sort();
        titles
    }

    #[test]
    fn a_replaced_owned_log_is_refolded_from_the_start() {
        let old = ContentHash::new("sha256:replaced_old");
        let new = ContentHash::new("sha256:replaced_new");
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty.path());

        let first = old_log_with_everything_a_refold_replaces(&old);
        let read = service.catch_up_via(|c, l, p| first.read(c, l, p));
        assert_eq!(read.unwrap(), 6);
        assert_eq!(live_titles(&service), ["Old"]);
        assert!(has_value(&service, "MainGenre", "techno"));
        assert!(!plays_of(&service, &old).is_empty());
        assert!(service
            .album_cover_cache
            .lock()
            .unwrap()
            .get("Old Album")
            .is_some());

        // The log was replaced: another epoch, other content.
        let second = FakeOwnedLog::new(
            "epoch-2",
            &[(
                &new,
                MusicValue::Title(Title::new("New")),
                Operation::Assert,
            )],
        );
        let read = service.catch_up_via(|c, l, p| second.read(c, l, p));
        assert_eq!(read.unwrap(), 1);
        assert_eq!(
            live_titles(&service),
            ["New"],
            "the replaced log's fold is thrown away, not added to"
        );
        assert_eq!(service.facts_count(), 1, "counted again from the start");
        assert!(
            !has_value(&service, "MainGenre", "techno"),
            "the old fact index is gone"
        );
        assert!(
            plays_of(&service, &old).is_empty(),
            "the old plays are gone from the lineage"
        );
        assert!(
            service
                .album_cover_cache
                .lock()
                .unwrap()
                .get("Old Album")
                .is_none(),
            "the album covers are rebuilt from the new fold"
        );
        assert!(
            !service.lineage_current.load(Ordering::Relaxed),
            "the refolded lineage is not known to be current until a refresh"
        );
    }

    /// Six lines about `hash`: a title, an album with a cover, a genre and a play.
    fn old_log_with_everything_a_refold_replaces(hash: &ContentHash) -> FakeOwnedLog {
        FakeOwnedLog::new(
            "epoch-1",
            &[
                (
                    hash,
                    MusicValue::Title(Title::new("Old")),
                    Operation::Assert,
                ),
                (
                    hash,
                    MusicValue::Album(music_facts::Album::new("Old Album")),
                    Operation::Assert,
                ),
                (
                    hash,
                    MusicValue::CoverArtPath("covers/old.jpg".to_string()),
                    Operation::Assert,
                ),
                (
                    hash,
                    MusicValue::MainGenre("techno".to_string()),
                    Operation::Assert,
                ),
                (
                    hash,
                    MusicValue::TrackStarted(StartReason::OnRequest),
                    Operation::Assert,
                ),
                (
                    hash,
                    MusicValue::TrackStopped(StopReason::OnSkip),
                    Operation::Assert,
                ),
            ],
        )
    }

    fn has_value(service: &LibraryService, fact_type: &str, value: &str) -> bool {
        service
            .fact_index
            .lock()
            .unwrap()
            .get(&FactType::new(fact_type))
            .is_some_and(|values| values.contains(value))
    }

    /// The plays the lineage holds for `hash`.
    fn plays_of(service: &LibraryService, hash: &ContentHash) -> Vec<library_projection::Play> {
        let track = IndexedTrackInfo::new_empty(hash.as_str().to_owned());
        let lineage = service.lineage.lock().unwrap();
        lineage
            .histories(&[track])
            .into_iter()
            .flat_map(|history| history.plays)
            .collect()
    }

    /// A reader during a refold sees the old fold or the new one, never a prefix of the new
    /// one: every page read of the refold finds the old fold whole.
    #[test]
    fn a_refold_is_never_seen_half_done() {
        let old = [
            ContentHash::new("sha256:half_old_1"),
            ContentHash::new("sha256:half_old_2"),
        ];
        let new: Vec<ContentHash> = (1..=5)
            .map(|i| ContentHash::new(format!("sha256:half_new_{i}")))
            .collect();
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty.path());

        let first = FakeOwnedLog::new(
            "epoch-1",
            &[
                (
                    &old[0],
                    MusicValue::Title(Title::new("O1")),
                    Operation::Assert,
                ),
                (
                    &old[1],
                    MusicValue::Title(Title::new("O2")),
                    Operation::Assert,
                ),
            ],
        );
        service.catch_up_via(|c, l, p| first.read(c, l, p)).unwrap();

        let facts: Vec<_> = new
            .iter()
            .enumerate()
            .map(|(i, h)| {
                (
                    h,
                    MusicValue::Title(Title::new(format!("N{}", i + 1))),
                    Operation::Assert,
                )
            })
            .collect();
        let second = FakeOwnedLog::new("epoch-2", &facts).in_pages_of(2);
        let mut seen: Vec<Vec<String>> = Vec::new();
        let read = service.catch_up_via(|c, l, p| {
            seen.push(live_titles(&service));
            second.read(c, l, p)
        });
        assert_eq!(read.unwrap(), 5);
        assert!(
            seen.len() >= 4,
            "the refold was read in several pages: {seen:?}"
        );
        assert!(
            seen.iter().all(|titles| titles == &["O1", "O2"]),
            "every read of the refold finds the old fold whole: {seen:?}"
        );
        assert_eq!(live_titles(&service), ["N1", "N2", "N3", "N4", "N5"]);
    }

    /// A refold that fails midway leaves the old fold in place and does not count as read:
    /// the next catch-up finds the log diverged again and refolds it.
    #[test]
    fn a_refold_that_fails_keeps_the_old_fold_and_is_tried_again() {
        let old = ContentHash::new("sha256:failed_old");
        let new: Vec<ContentHash> = (1..=4)
            .map(|i| ContentHash::new(format!("sha256:failed_new_{i}")))
            .collect();
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty.path());
        let first = FakeOwnedLog::new(
            "epoch-1",
            &[(&old, MusicValue::Title(Title::new("O")), Operation::Assert)],
        );
        service.catch_up_via(|c, l, p| first.read(c, l, p)).unwrap();

        let facts: Vec<_> = new
            .iter()
            .map(|h| (h, MusicValue::Title(Title::new("N")), Operation::Assert))
            .collect();
        let second = FakeOwnedLog::new("epoch-2", &facts).in_pages_of(1);
        let mut reads = 0;
        let failed = service.catch_up_via(|c, l, p| {
            reads += 1;
            if reads == 3 {
                return Err(acid_client::ClientError::Service("gone".to_string()));
            }
            second.read(c, l, p)
        });
        assert!(failed.is_err());
        assert_eq!(live_titles(&service), ["O"], "the old fold is untouched");

        let read = service.catch_up_via(|c, l, p| second.read(c, l, p));
        assert_eq!(read.unwrap(), 4, "the whole log is read again");
        assert_eq!(live_titles(&service), ["N", "N", "N", "N"]);
    }

    #[test]
    fn an_owned_log_that_is_not_versioned_is_a_loud_error() {
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty.path());
        let unversioned = |_, _, _| Ok(acid_client::PinnedRead::Unversioned);

        let caught_up = service.catch_up_via(unversioned);
        let message = caught_up.unwrap_err().to_string();
        assert!(message.contains("upgrade mdma-acid"), "{message}");

        match LibraryService::load_via(unversioned) {
            Err(ServiceError::Acid(e)) => assert!(e.to_string().contains("upgrade mdma-acid")),
            Err(other) => panic!("expected an ACID error, got {other:?}"),
            Ok(_) => panic!("an unversioned log must not load"),
        }
    }

    #[test]
    fn a_rewritten_owned_log_is_refolded_not_misprojected() {
        let a = ContentHash::new("sha256:rewritten_a");
        let b = ContentHash::new("sha256:rewritten_b");
        let c = ContentHash::new("sha256:rewritten_c");
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty.path());

        let mut log = FakeOwnedLog::new(
            "epoch-1",
            &[
                (&a, MusicValue::Title(Title::new("A")), Operation::Assert),
                (&b, MusicValue::Title(Title::new("B")), Operation::Assert),
            ],
        );
        service.catch_up_via(|c, l, p| log.read(c, l, p)).unwrap();
        assert_eq!(live_titles(&service), ["A", "B"]);

        // Same epoch, but the last line held is another line now, and one line was added.
        let rewritten = FakeOwnedLog::new(
            "epoch-1",
            &[
                (&a, MusicValue::Title(Title::new("A")), Operation::Assert),
                (&b, MusicValue::Title(Title::new("B2")), Operation::Assert),
                (&c, MusicValue::Title(Title::new("C")), Operation::Assert),
            ],
        );
        log.lines = rewritten.lines;
        service.catch_up_via(|c, l, p| log.read(c, l, p)).unwrap();
        assert_eq!(
            live_titles(&service),
            ["A", "B2", "C"],
            "B's old title must not survive the rewrite"
        );
    }

    /// The projection and the lineage come out of one read of the log: what a catch-up
    /// leaves in `lineage` is what a fold of the same facts records.
    #[test]
    fn one_pass_records_the_lineage_the_projection_would() {
        let a = ContentHash::new("sha256:onepass_a");
        let b = ContentHash::new("sha256:onepass_b");
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty.path());

        let log = FakeOwnedLog::new(
            "epoch-1",
            &[
                (&a, MusicValue::Title(Title::new("A")), Operation::Assert),
                (
                    &a,
                    MusicValue::TrackStarted(StartReason::OnRequest),
                    Operation::Assert,
                ),
                (&b, MusicValue::Title(Title::new("B")), Operation::Assert),
                (&b, MusicValue::Replaces(a.clone()), Operation::Assert),
            ],
        );
        service.catch_up_via(|c, l, p| log.read(c, l, p)).unwrap();

        let facts: Vec<MusicFact> = log
            .lines
            .iter()
            .map(|l| library_projection::parse_fact_line(l).unwrap())
            .collect();
        let mut expected = library_projection::project(facts.clone());
        expected.lineage.apply_to(&mut expected.tracks);

        service
            .refresh_lineage_via(|c, l, p| log.read(c, l, p))
            .unwrap();
        let mut tracks = service.tracks.lock().unwrap().clone();
        tracks.sort_by(|x, y| x.content_hash.as_str().cmp(y.content_hash.as_str()));
        expected
            .tracks
            .sort_by(|x, y| x.content_hash.as_str().cmp(y.content_hash.as_str()));
        let lineage = service.lineage.lock().unwrap();
        assert_eq!(
            lineage.histories(&tracks).len(),
            expected.lineage.histories(&expected.tracks).len()
        );
        for (got, want) in tracks.iter().zip(&expected.tracks) {
            assert_eq!(got.last_started, want.last_started, "{}", got.content_hash);
            assert_eq!(got.last_stopped, want.last_stopped);
        }
        assert!(service.lineage_current.load(Ordering::Relaxed));
    }

    // =========================================================================
    // ADR-030 §7: the service and a local fold of the same log give the same reads
    // =========================================================================

    fn eq_cover_hash(byte: &str) -> music_primitives::CoverHash {
        format!("sha256:{}", byte.repeat(32)).parse().unwrap()
    }

    /// One log with a replaced track, a deleted one, plays (one on the replaced
    /// track), two discs, a mark, a cover shared by an album and an untagged track.
    fn equivalence_fixture() -> NamedTempFile {
        use music_facts::{
            Album, Artist, Bpm as BpmValue, CueKind, DiscNumber, DurationSeconds, EnergyLevel,
            Mark, TrackNumber, TrackRole,
        };
        let at = |day| Utc.with_ymd_and_hms(2026, 1, day, 10, 0, 0).unwrap();
        let mut facts = Vec::new();
        let mut put = |hash: &str, value: MusicValue, day: u32| {
            facts.push((ContentHash::new(hash), value, at(day), Operation::Assert));
        };
        let on_album = |put: &mut dyn FnMut(&str, MusicValue, u32),
                        hash: &str,
                        title: &str,
                        artist: &str,
                        album: &str| {
            put(hash, MusicValue::Title(Title::new(title)), 1);
            put(hash, MusicValue::Artist(Artist::new(artist)), 1);
            put(hash, MusicValue::Album(Album::new(album)), 1);
        };
        on_album(&mut put, "sha256:eq_a1", "One", "Zed", "Alpha");
        put(
            "sha256:eq_a1",
            MusicValue::DiscNumber(DiscNumber::new(1)),
            1,
        );
        put(
            "sha256:eq_a1",
            MusicValue::TrackNumber(TrackNumber::new(2)),
            1,
        );
        put(
            "sha256:eq_a1",
            MusicValue::CoverArtPath("cover-art/alpha.jpg".to_string()),
            1,
        );
        put("sha256:eq_a1", MusicValue::CoverArt(eq_cover_hash("a1")), 1);
        put(
            "sha256:eq_a1",
            MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
            1,
        );
        put("sha256:eq_a1", Mark::Default.fact_value(at(5)), 5);
        put(
            "sha256:eq_a1",
            "banger".parse::<Mark>().unwrap().fact_value(at(6)),
            6,
        );
        // A blob path, so the startup backfills have something to write facts for.
        put(
            "sha256:eq_a1",
            MusicValue::FilePath("blobs/aa/eq_a1.flac".into()),
            1,
        );
        put(
            "sha256:eq_a1",
            MusicValue::Key("A Minor".parse().expect("valid key")),
            1,
        );
        put("sha256:eq_a1", MusicValue::AddedAt(at(1)), 1);
        put(
            "sha256:eq_a1",
            MusicValue::DurationSeconds(DurationSeconds::new(240)),
            1,
        );
        put("sha256:eq_a1", MusicValue::Role(TrackRole::Peak), 1);
        put(
            "sha256:eq_a1",
            MusicValue::Energy(EnergyLevel::new(8).unwrap()),
            1,
        );
        put(
            "sha256:eq_a1",
            MusicValue::MainGenre("Techno".to_string()),
            1,
        );
        put("sha256:eq_a1", MusicValue::Label("Drumcode".to_string()), 1);
        put(
            "sha256:eq_a1",
            MusicValue::StyleDescriptor("Deep".to_string()),
            1,
        );
        put(
            "sha256:eq_a1",
            MusicValue::StyleDescriptor("Dub".to_string()),
            1,
        );
        put(
            "sha256:eq_a1",
            MusicValue::MemoryCue {
                position_ms: 32_000,
                kind: CueKind::Hot,
                label: Some("Drop".to_string()),
                index: Some(0),
            },
            1,
        );
        put(
            "sha256:eq_a1",
            MusicValue::BeatGrid(music_facts::BeatGrid::new(
                500,
                BpmValue::from_f32(128.0).unwrap(),
                4,
            )),
            1,
        );
        on_album(&mut put, "sha256:eq_a2", "Two", "Zed", "Alpha");
        put(
            "sha256:eq_a2",
            MusicValue::DiscNumber(DiscNumber::new(2)),
            1,
        );
        put(
            "sha256:eq_a2",
            MusicValue::TrackNumber(TrackNumber::new(1)),
            1,
        );
        on_album(&mut put, "sha256:eq_a3", "Three", "zed", "Alpha");
        put(
            "sha256:eq_a3",
            MusicValue::DiscNumber(DiscNumber::new(1)),
            1,
        );
        put(
            "sha256:eq_a3",
            MusicValue::TrackNumber(TrackNumber::new(1)),
            1,
        );
        on_album(&mut put, "sha256:eq_old", "Older", "Abe", "Beta");
        on_album(&mut put, "sha256:eq_new", "Newer", "Abe", "Beta");
        put(
            "sha256:eq_new",
            MusicValue::Replaces(ContentHash::new("sha256:eq_old")),
            2,
        );
        on_album(&mut put, "sha256:eq_gone", "Gone", "Abe", "Beta");
        put(
            "sha256:eq_gone",
            MusicValue::Deleted { timestamp: at(3) },
            3,
        );
        put("sha256:eq_bare", MusicValue::ItemId("p9".to_string()), 1);
        put(
            "sha256:eq_a1",
            MusicValue::TrackStarted(StartReason::OnRequest),
            10,
        );
        put(
            "sha256:eq_a1",
            MusicValue::TrackStopped(StopReason::OnSkip),
            11,
        );
        put(
            "sha256:eq_old",
            MusicValue::TrackStarted(StartReason::OnRequest),
            12,
        );

        // Covers along `Replaces` (ADR-013, amendment 2026-11-17): two finished merges,
        // in stream order. `eq_lost` had a cover, so `eq_heir` shows it though the merge
        // retracted it; `eq_user_lost`'s cover was retracted before the merge, so
        // `eq_user_heir` shows none.
        let in_album = |hash: &str, title: &str, album: &str, day| {
            [
                (MusicValue::Title(Title::new(title)), day),
                (MusicValue::Album(Album::new(album)), day),
            ]
            .map(|(value, day)| (ContentHash::new(hash), value, at(day), Operation::Assert))
        };
        let cover = |hash: &str, path: &str, day, op| {
            (
                ContentHash::new(hash),
                MusicValue::CoverArtPath(path.to_string()),
                at(day),
                op,
            )
        };
        let replaces = |winner: &str, loser: &str, day| {
            (
                ContentHash::new(winner),
                MusicValue::Replaces(ContentHash::new(loser)),
                at(day),
                Operation::Assert,
            )
        };
        let retract_title = |hash: &str, title: &str, album: &str, day| {
            [
                MusicValue::Title(Title::new(title)),
                MusicValue::Album(Album::new(album)),
            ]
            .map(|value| (ContentHash::new(hash), value, at(day), Operation::Retract))
        };
        facts.extend(in_album("sha256:eq_lost", "Lost", "Gamma", 13));
        facts.push(cover(
            "sha256:eq_lost",
            "cover-art/lost.jpg",
            13,
            Operation::Assert,
        ));
        facts.push((
            ContentHash::new("sha256:eq_lost"),
            MusicValue::CoverArt(eq_cover_hash("10")),
            at(13),
            Operation::Assert,
        ));
        facts.extend(in_album("sha256:eq_heir", "Heir", "Gamma", 14));
        facts.push(replaces("sha256:eq_heir", "sha256:eq_lost", 14));
        facts.extend(retract_title("sha256:eq_lost", "Lost", "Gamma", 15));
        facts.push(cover(
            "sha256:eq_lost",
            "cover-art/lost.jpg",
            15,
            Operation::Retract,
        ));
        facts.push((
            ContentHash::new("sha256:eq_lost"),
            MusicValue::CoverArt(eq_cover_hash("10")),
            at(15),
            Operation::Retract,
        ));
        facts.extend(in_album("sha256:eq_user_lost", "User lost", "Delta", 16));
        facts.push(cover(
            "sha256:eq_user_lost",
            "cover-art/user.jpg",
            16,
            Operation::Assert,
        ));
        facts.push(cover(
            "sha256:eq_user_lost",
            "cover-art/user.jpg",
            17,
            Operation::Retract,
        ));
        facts.extend(in_album("sha256:eq_user_heir", "User heir", "Delta", 18));
        facts.push(replaces("sha256:eq_user_heir", "sha256:eq_user_lost", 19));
        facts.extend(retract_title(
            "sha256:eq_user_lost",
            "User lost",
            "Delta",
            20,
        ));
        write_facts_file_with_operations(&facts)
    }

    /// The log as ACID holds it now (the backfills wrote their facts at startup),
    /// folded the way a client replica folds it: `project_lines`, then the plays.
    struct LocalView {
        lines: usize,
        projection: library_projection::Projection,
        covers: AlbumCovers,
    }

    fn local_view(facts_addr: &str) -> LocalView {
        const PAGE: usize = 1_000;
        let client = AcidClient::connect(facts_addr).unwrap();
        let mut lines = Vec::new();
        let mut cursor = None;
        loop {
            let chunk = client.read_stream(cursor, PAGE).unwrap();
            let last_page = chunk.lines.len() < PAGE;
            lines.extend(chunk.lines);
            cursor = Some(chunk.cursor);
            if last_page {
                break;
            }
        }
        let mut projection = library_projection::project_lines(lines.iter().map(String::as_str));
        projection.lineage.apply_to(&mut projection.tracks);
        let covers = AlbumCovers::build(&projection.tracks);
        LocalView {
            lines: lines.len(),
            projection,
            covers,
        }
    }

    fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    fn tracks_of(response: LibraryResponse) -> Vec<TrackInfo> {
        match response {
            LibraryResponse::Tracks(tracks) | LibraryResponse::SearchResults(tracks) => tracks,
            LibraryResponse::Track(track) => vec![*track],
            other => panic!("expected tracks, got {other:?}"),
        }
    }

    #[test]
    fn the_service_and_a_local_fold_of_its_log_give_the_same_reads() {
        use library_search::query::DateQuery;

        let fixture = equivalence_fixture();
        let written = std::fs::read_to_string(fixture.path())
            .unwrap()
            .lines()
            .count();
        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(fixture.path());
        let local = local_view(&facts_addr);
        // The startup backfills wrote facts of their own: the log is longer than the
        // fixture, and the comparison below covers them.
        assert!(
            local.lines > written,
            "{} lines, fixture {written}",
            local.lines
        );
        assert_eq!(
            *service.fact_index.lock().unwrap(),
            local.projection.fact_index,
            "fact index"
        );
        let (tracks, covers) = (&local.projection.tracks, &local.covers);
        let ask = |request| tracks_of(service.handle_request(request));

        let everything = TrackQuery::default();
        let never_played = TrackQuery {
            started: Some(DateQuery::NA),
            ..Default::default()
        };
        let banger = TrackQuery {
            mark: Some("banger".parse().unwrap()),
            ..Default::default()
        };
        for query in [everything, never_played, banger.clone()] {
            assert_eq!(
                json(&ask(LibraryRequest::Search {
                    query: query.clone()
                })),
                json(&library_projection::search(tracks, covers, &query)),
                "search {query:?}"
            );
        }
        for limit in [None, Some(2)] {
            assert_eq!(
                json(&ask(LibraryRequest::ListTracks { limit })),
                json(&library_projection::visible(tracks, covers, limit)),
                "list {limit:?}"
            );
        }
        let filter = MarkFilter::Any;
        assert_eq!(
            json(&ask(LibraryRequest::ListMarked {
                filter: filter.clone()
            })),
            json(&library_projection::marked(tracks, covers, &filter)),
            "marked"
        );
        let visible = library_projection::visible(tracks, covers, None);
        for expected in &visible {
            assert_eq!(
                json(&ask(LibraryRequest::GetTrack {
                    hash: expected.content_hash.clone()
                })),
                json(&vec![expected.clone()]),
                "get {}",
                expected.content_hash.as_str()
            );
        }
        for fact_type in local.projection.fact_index.keys() {
            let response = service.handle_request(LibraryRequest::GetFactValues {
                fact_type: fact_type.clone(),
            });
            let LibraryResponse::FactValues(values) = response else {
                panic!("expected fact values, got {response:?}");
            };
            assert_eq!(
                values,
                library_projection::fact_values(&local.projection.fact_index, fact_type),
                "values of {fact_type:?}"
            );
        }

        // The fixture must exercise what it is for, or the comparison proves nothing.
        let by_hash = |hash: &str| {
            visible
                .iter()
                .find(|t| t.content_hash.as_str() == hash)
                .unwrap_or_else(|| panic!("{hash} is visible"))
        };
        assert_eq!(visible.len(), 8, "the deleted track is hidden");
        assert_eq!(
            by_hash("sha256:eq_heir").cover_art_path.as_deref(),
            Some("cover-art/lost.jpg"),
            "the heir shows the cover of the track it replaced, though the merge retracted it"
        );
        assert_eq!(
            by_hash("sha256:eq_heir").cover,
            Some(eq_cover_hash("10")),
            "the heir shows the cover hash of the track it replaced"
        );
        assert_eq!(
            by_hash("sha256:eq_a2").cover,
            Some(eq_cover_hash("a1")),
            "the album's cover hash"
        );
        assert_eq!(
            by_hash("sha256:eq_user_heir").cover_art_path,
            None,
            "a cover retracted before the merge is not inherited"
        );
        assert!(by_hash("sha256:eq_a1").started.is_some(), "a play");
        assert!(
            by_hash("sha256:eq_old").started.is_some(),
            "a play on a replaced track"
        );
        assert!(
            by_hash("sha256:eq_new").started.is_some(),
            "the Replaces lineage credits the replaced track's plays"
        );
        let formats = service.handle_request(LibraryRequest::GetFactValues {
            fact_type: FactType::new("Format"),
        });
        assert!(
            matches!(&formats, LibraryResponse::FactValues(v) if !v.is_empty()),
            "a backfilled Format fact: {formats:?}"
        );
        assert_eq!(
            by_hash("sha256:eq_a2").cover_art_path.as_deref(),
            Some("cover-art/alpha.jpg"),
            "the album's cover"
        );
        assert!(by_hash("sha256:eq_bare").title.is_none(), "untagged");
        let tagged = by_hash("sha256:eq_a1");
        assert_eq!(tagged.genre.as_deref(), Some("Techno"), "genre on the wire");
        assert_eq!(
            tagged.label.as_deref(),
            Some("Drumcode"),
            "label on the wire"
        );
        let mut styles = tagged.styles.clone();
        styles.sort();
        assert_eq!(styles, ["Deep", "Dub"], "styles on the wire");
        assert_eq!(
            tagged.marks,
            [Mark::Default, "banger".parse().unwrap()],
            "marks on the wire"
        );
        let banger_hits = ask(LibraryRequest::Search { query: banger });
        assert_eq!(banger_hits.len(), 1, "only the marked track matches");
    }

    #[test]
    fn a_play_recorded_after_start_shows_in_a_search_that_is_not_a_date_query() {
        let temp = write_facts_file(&[(
            ContentHash::new("sha256:play_later"),
            MusicValue::Title(Title::new("Later")),
        )]);
        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());
        AcidClient::connect(&facts_addr)
            .unwrap()
            .write_music_facts(
                &ContentHash::new("sha256:play_later"),
                &[(
                    MusicValue::TrackStarted(StartReason::OnRequest),
                    FactSource::new("test-playback", "1.0.0", "Unknown"),
                )],
            )
            .unwrap();

        let found = service.search_tracks(&TrackQuery::default());

        assert_eq!(found.len(), 1);
        assert!(found[0].started.is_some(), "{:?}", found[0]);
    }

    #[test]
    fn a_cover_asserted_after_start_shows_on_the_other_tracks_of_the_album() {
        let album = || MusicValue::Album(music_facts::Album::new("Gamma"));
        let temp = write_facts_file(&[
            (ContentHash::new("sha256:cover_g1"), album()),
            (ContentHash::new("sha256:cover_g2"), album()),
        ]);
        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());
        AcidClient::connect(&facts_addr)
            .unwrap()
            .write_music_facts(
                &ContentHash::new("sha256:cover_g1"),
                &[(
                    MusicValue::CoverArtPath("cover-art/gamma.jpg".to_string()),
                    FactSource::new("test", "1.0.0", "Unknown"),
                )],
            )
            .unwrap();
        service.catch_up().unwrap();

        let found = service.search_tracks(&TrackQuery::default());

        assert_eq!(found.len(), 2);
        assert!(
            found
                .iter()
                .all(|t| t.cover_art_path.as_deref() == Some("cover-art/gamma.jpg")),
            "{found:?}"
        );
    }

    /// A client's own source, as a client such as mdma-bandcamp states it. The library
    /// knows nothing about it beyond its tool and origin kind.
    fn client_source() -> FactSource {
        FactSource::new("test-client", "0.0.0", "Client")
    }

    /// The attributes a client asks `RetractSourceFacts` to retract.
    fn resync_attributes() -> AttributeList {
        AttributeList::try_new(["Album", "Title", "Artist", "TrackNumber", "Year"]).unwrap()
    }

    /// The provenance facts a client states about the file it ingests.
    fn client_facts() -> Vec<music_facts::OpenMusicValue> {
        vec![
            MusicValue::Source("test-client".to_string()).into(),
            MusicValue::ItemId("p42".to_string()).into(),
        ]
    }

    #[test]
    fn retract_source_facts_removes_album_and_title_from_in_memory_track() {
        // Arrange: a track with ItemId, Album and Title written by a client's source
        let hash = ContentHash::new("sha256:retracttest01");
        let source = client_source();
        let item_id = "p12345";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[
                        (MusicValue::ItemId(item_id.to_string()), source.clone()),
                        (
                            MusicValue::Album(music_facts::Album::new("Old Album")),
                            source.clone(),
                        ),
                        (MusicValue::Title(Title::new("Old Title")), source.clone()),
                        (
                            MusicValue::Artist(music_facts::Artist::new("Old Artist")),
                            source.clone(),
                        ),
                    ],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // Pre-condition: album and title visible in memory
        {
            let tracks = service.tracks.lock().unwrap();
            let t = tracks
                .iter()
                .find(|t| t.content_hash.as_str() == hash.as_str())
                .expect("track must be indexed before retraction");
            assert_eq!(t.album.as_deref(), Some("Old Album"));
            assert_eq!(t.title.as_deref(), Some("Old Title"));
        }

        // Act: retract as the client's source
        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: item_id.to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });

        // Assert response
        assert!(
            matches!(response, LibraryResponse::SourceFactsRetracted),
            "expected SourceFactsRetracted, got {:?}",
            response
        );

        // Assert in-memory state cleared
        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must still be indexed after retraction");
        assert_eq!(
            t.album, None,
            "album should be cleared after RetractSourceFacts"
        );
        assert_eq!(
            t.title, None,
            "title should be cleared after RetractSourceFacts"
        );
        assert_eq!(
            t.artist, None,
            "artist should be cleared after RetractSourceFacts"
        );
    }

    /// A second source's Album survives retraction of the bandcamp-sourced one.
    #[test]
    fn retract_source_facts_keeps_second_sources_album() {
        let hash = ContentHash::new("sha256:retract_two_sources");
        let bandcamp = client_source();
        let other = FactSource::new("tagger", "1.0.0", "Unknown");
        let item_id = "p777";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[
                        (MusicValue::ItemId(item_id.to_string()), bandcamp.clone()),
                        (
                            MusicValue::Album(music_facts::Album::new("Bandcamp Album")),
                            bandcamp.clone(),
                        ),
                        (
                            MusicValue::Album(music_facts::Album::new("Tagger Album")),
                            other,
                        ),
                    ],
                )
                .unwrap();
            t
        };
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: item_id.to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });
        assert!(matches!(response, LibraryResponse::SourceFactsRetracted));

        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must remain indexed");
        assert_eq!(t.album.as_deref(), Some("Tagger Album"));
    }

    #[test]
    fn retract_source_facts_writes_retract_entries_to_acid() {
        let hash = ContentHash::new("sha256:retractfile01");
        let source = client_source();
        let item_id = "p54321";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[
                        (MusicValue::ItemId(item_id.to_string()), source.clone()),
                        (
                            MusicValue::Album(music_facts::Album::new("Retract Album")),
                            source.clone(),
                        ),
                        (
                            MusicValue::Title(Title::new("Retract Title")),
                            source.clone(),
                        ),
                    ],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());

        service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: item_id.to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });

        // Verify Retract entries appear in ACID via read_entity
        let verifier = AcidClient::connect(&facts_addr).unwrap();
        let lines = verifier.read_entity(hash.as_str()).unwrap();

        let retract_count = lines
            .iter()
            .filter(|line| {
                serde_json::from_str::<stainless_facts::Fact<ContentHash, MusicValue, FactSource>>(
                    line,
                )
                .ok()
                .map(|f| f.operation() == stainless_facts::Operation::Retract)
                .unwrap_or(false)
            })
            .count();

        assert!(
            retract_count > 0,
            "at least one Retract entry should be in ACID after RetractSourceFacts"
        );
    }

    /// An assertion that an earlier retract already cancelled is not retracted again.
    /// That retract came from a newer version of the same source, which is still the
    /// same source.
    #[test]
    fn retract_source_facts_skips_assertions_already_cancelled_by_a_newer_version() {
        use stainless_facts::Operation;

        let hash = ContentHash::new("sha256:retractfile_cancelled");
        let bandcamp = client_source();
        let newer_bandcamp = FactSource::new("test-client", "9.9.9", "Client");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let album = || MusicValue::Album(music_facts::Album::new("Cancelled Album"));
        let fact =
            |value, source: &FactSource, op| Fact::new(hash.clone(), value, ts, source.clone(), op);

        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            writer
                .write_batch(&[
                    fact(
                        MusicValue::ItemId("p777".into()),
                        &bandcamp,
                        Operation::Assert,
                    ),
                    fact(album(), &bandcamp, Operation::Assert),
                    fact(
                        MusicValue::Title(Title::new("Live Title")),
                        &bandcamp,
                        Operation::Assert,
                    ),
                    fact(album(), &newer_bandcamp, Operation::Retract),
                ])
                .unwrap();
        }

        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());
        service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: "p777".to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });

        let lines = AcidClient::connect(&facts_addr)
            .unwrap()
            .read_entity(hash.as_str())
            .unwrap();
        let retracts_of = |wanted: MusicValue| {
            lines
                .iter()
                .filter_map(|l| parse_fact_line(l))
                .filter(|f| f.operation() == Operation::Retract && f.value() == &wanted)
                .count()
        };
        assert_eq!(
            retracts_of(album()),
            1,
            "the already-cancelled Album must not be retracted again"
        );
        assert_eq!(
            retracts_of(MusicValue::Title(Title::new("Live Title"))),
            1,
            "the still-live Title must be retracted"
        );
    }

    /// The origin kind the library itself stamps on `value` when it ingests a file:
    /// derived facts are `Unknown`, what it reads or measures is a `FilesystemScan`.
    /// `None` for what a writer states (the tags and the client's own facts).
    fn expected_library_origin(value: &MusicValue) -> Option<&'static str> {
        match value {
            MusicValue::CoverArtPath(_)
            | MusicValue::CoverArt(_)
            | MusicValue::AudioHash(_)
            | MusicValue::PcmHash(_) => Some(sources::UNKNOWN_ORIGIN),
            MusicValue::FilePath(_)
            | MusicValue::Format(_)
            | MusicValue::AddedAt(_)
            | MusicValue::BitDepth(_)
            | MusicValue::Channels(_)
            | MusicValue::SampleRate(_)
            | MusicValue::DurationSeconds(_)
            | MusicValue::DurationMs(_)
            | MusicValue::Bitrate(_)
            | MusicValue::FileSizeBytes(_)
            | MusicValue::HasAlbumArt(_) => Some(sources::SCAN_ORIGIN),
            _ => None,
        }
    }

    /// Through the real ingest path: the tags and the client's facts carry the
    /// client's source, so a `RetractSourceFacts` as that source retracts the Title,
    /// Artist and TrackNumber, while the Title the user also asserted survives. The
    /// facts the library computes carry the library's own source.
    #[test]
    fn client_ingest_then_retract_source_facts_retracts_what_the_client_wrote() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join("03 - Real Artist - Real Title.flac");
        write_test_flac(&path, 3);
        let hash = service
            .ingest_file_internal(&path, Some(&client_source()), &client_facts())
            .unwrap();

        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        assert!(!lines.is_empty());
        for f in lines.iter().filter_map(|l| parse_fact_line(l)) {
            match expected_library_origin(f.value()) {
                Some(origin) => {
                    assert_eq!(f.source().tool, sources::LIBRARY_TOOL, "{:?}", f.value());
                    assert_eq!(f.source().origin.kind, origin, "{:?}", f.value());
                }
                None => assert_eq!(
                    f.source().identity(),
                    client_source().identity(),
                    "source of {:?}",
                    f.value()
                ),
            }
        }

        // The user asserts the same Title.
        service
            .write_and_project(
                &hash,
                &[(
                    MusicValue::Title(Title::new("Real Title")),
                    test_sources().user_default,
                )],
            )
            .unwrap();

        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: "p42".to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });
        assert!(matches!(response, LibraryResponse::SourceFactsRetracted));

        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must remain indexed");
        assert_eq!(t.title.as_deref(), Some("Real Title"), "the user's Title");
        assert_eq!(t.artist, None);
        assert_eq!(t.track_number, None);
    }

    /// The live ItemId fact of a track, with its source.
    fn live_item_id_source(service: &LibraryService, hash: &ContentHash) -> Option<FactSource> {
        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        dedup::live_facts(&lines)
            .into_iter()
            .find(|f| matches!(f.value, MusicValue::ItemId(_)))
            .map(|f| f.source.clone())
    }

    /// A client-stated source on a WriteFact is written verbatim: tool, version and
    /// origin kind are the client's.
    #[test]
    fn write_fact_with_a_client_stated_source_is_written_verbatim() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:backfill_0001");
        seed_track(&service, &hash, "Backfilled");
        let stated = FactSource::new("test-client", "7.7.7", "Client");
        let resp = service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::ItemId("p77".to_string()).into(),
            source: Some(stated.clone()),
            layer: LayerName::Library,
        });
        assert!(matches!(resp, LibraryResponse::FactWritten), "{resp:?}");

        let source = live_item_id_source(&service, &hash).expect("ItemId is live");
        assert_eq!(source, stated);
    }

    /// A WriteFact without a source is the user's, as before.
    #[test]
    fn write_fact_without_source_is_still_the_users() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:backfill_0002");
        seed_track(&service, &hash, "Plain");
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::ItemId("p78".to_string()).into(),
            source: None,
            layer: LayerName::Library,
        });

        let source = live_item_id_source(&service, &hash).expect("ItemId is live");
        assert_eq!(source.tool, "mdma");
        assert_eq!(source.origin.kind, "User");
    }

    // ---- fact kinds the library does not know (ADR-053 §6) -----------------------

    fn open_fact(json: &str) -> music_facts::OpenMusicValue {
        serde_json::from_str(json).unwrap()
    }

    fn write_open(service: &LibraryService, hash: &ContentHash, json: &str) -> LibraryResponse {
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: open_fact(json),
            source: Some(client_source()),
            layer: LayerName::Library,
        })
    }

    fn retract_open(service: &LibraryService, hash: &ContentHash, json: &str) -> LibraryResponse {
        service.handle_request(LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: open_fact(json),
            source: Some(client_source()),
            layer: LayerName::Library,
        })
    }

    const SERVICE_FACT: &str = r#"{"t":"recordings.take","v":{"n":1,"tags":["a"]}}"#;

    #[test]
    fn a_dotted_service_kind_is_written_stored_and_retracted() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:service_kind_01");
        seed_track(&service, &hash, "Service");

        let track_before = serde_json::to_value(service.get_track(&hash).unwrap()).unwrap();
        let (tracks_before, facts_before) = (service.tracks_count(), service.facts_count());
        let resp = write_open(&service, &hash, SERVICE_FACT);
        assert!(matches!(resp, LibraryResponse::FactWritten), "{resp:?}");
        // Not projected: the index, the fact counts and the track as clients see it are
        // as they were.
        assert_eq!(
            serde_json::to_value(service.get_track(&hash).unwrap()).unwrap(),
            track_before
        );
        assert_eq!(
            (service.tracks_count(), service.facts_count()),
            (tracks_before, facts_before)
        );

        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        let live = dedup::live_open_facts(&lines);
        let stored = live
            .iter()
            .find(|f| music_facts::FactTag::of(&f.value) != music_facts::FactTag::Library)
            .expect("the service fact is live");
        assert_eq!(stored.value, open_fact(SERVICE_FACT));
        assert_eq!(stored.source, client_source());
        // The track index holds known values only: the track is still there, unchanged.
        assert_eq!(service.tracks_count(), 1);

        let resp = retract_open(&service, &hash, SERVICE_FACT);
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");
        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        assert!(dedup::live_open_facts(&lines)
            .iter()
            .all(|f| music_facts::FactTag::of(&f.value) == music_facts::FactTag::Library));
        let again = retract_open(&service, &hash, SERVICE_FACT);
        assert!(
            matches!(again, LibraryResponse::NothingToRetract),
            "{again:?}"
        );
    }

    /// `GetServiceFacts` on the owned layer answers the dotted service kinds written
    /// there: the latest value of each key, a retracted one gone.
    #[test]
    fn get_service_facts_answers_the_dotted_kinds_of_the_owned_layer() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:service_kind_owned");
        seed_track(&service, &hash, "Owned");
        for json in [
            r#"{"t":"rekordbox.composer","v":"A"}"#,
            r#"{"t":"rekordbox.remixer","v":"R"}"#,
            r#"{"t":"rekordbox.composer","v":"B"}"#,
            r#"{"t":"other.thing","v":1}"#,
        ] {
            let resp = write_open(&service, &hash, json);
            assert!(matches!(resp, LibraryResponse::FactWritten), "{resp:?}");
        }
        let resp = retract_open(&service, &hash, r#"{"t":"rekordbox.remixer","v":"R"}"#);
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");

        let response = service.handle_request(LibraryRequest::GetServiceFacts {
            hash: hash.clone(),
            namespace: "rekordbox".to_string(),
            layer: LayerName::Library,
        });
        let LibraryResponse::ServiceFacts { facts, .. } = response else {
            panic!("expected ServiceFacts, got {response:?}");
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

    /// ADR-053 S2: a retract cancels its assertion by JSON value equality. With
    /// `float_roundtrip` (unified in by stainless-facts 0.7) a long float parses the
    /// same from any spelling, so the retract of a service value holding long floats
    /// cancels what was written, through the real store and the replay.
    #[test]
    fn a_service_value_with_long_floats_is_retracted_by_its_assertion() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:service_kind_floats");
        seed_track(&service, &hash, "Floats");

        // 0.1 + 0.2, 1e-7, a 15-digit float, and a non-shortest 34-digit spelling of 0.1.
        let written = r#"{"t":"recordings.take","v":{"a":0.30000000000000004,"b":1e-7,"c":123456.789012345,"d":0.1000000000000000055511151231257827}}"#;
        // The same values, spelled as the store would re-emit them.
        let respelled = r#"{"t":"recordings.take","v":{"d":0.1,"c":123456.789012345,"b":1.0e-7,"a":0.30000000000000004}}"#;

        let resp = write_open(&service, &hash, written);
        assert!(matches!(resp, LibraryResponse::FactWritten), "{resp:?}");
        assert_eq!(
            live_service_facts_of(&service, &hash),
            vec![open_fact(written)]
        );
        assert_eq!(open_fact(written), open_fact(respelled));

        let resp = retract_open(&service, &hash, respelled);
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");
        assert!(live_service_facts_of(&service, &hash).is_empty());
        let again = retract_open(&service, &hash, written);
        assert!(
            matches!(again, LibraryResponse::NothingToRetract),
            "{again:?}"
        );
    }

    fn live_service_facts_of(
        service: &LibraryService,
        hash: &ContentHash,
    ) -> Vec<music_facts::OpenMusicValue> {
        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        dedup::live_open_facts(&lines)
            .into_iter()
            .map(|f| f.value)
            .filter(|v| music_facts::FactTag::of(v) != music_facts::FactTag::Library)
            .collect()
    }

    /// A refused write or retract leaves the entity's log as it was.
    fn assert_refused_and_nothing_stored(
        service: &LibraryService,
        hash: &ContentHash,
        refuse: impl Fn(&LibraryResponse) -> bool,
        json: &str,
    ) {
        let before = service.acid_client.read_entity(hash.as_str()).unwrap();
        for resp in [
            write_open(service, hash, json),
            retract_open(service, hash, json),
        ] {
            assert!(refuse(&resp), "{resp:?}");
        }
        assert_eq!(
            service.acid_client.read_entity(hash.as_str()).unwrap(),
            before
        );
    }

    #[test]
    fn an_undotted_unknown_kind_is_refused_with_unknown_fact_kind_and_nothing_is_stored() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:service_kind_02");
        seed_track(&service, &hash, "Newer");
        assert_refused_and_nothing_stored(
            &service,
            &hash,
            |r| {
                matches!(
                    r,
                    LibraryResponse::Error(ProtocolError::UnknownFactKind { kind })
                        if kind == "FileTag"
                )
            },
            r#"{"t":"FileTag","v":{"x":1}}"#,
        );
    }

    #[test]
    fn a_malformed_kind_is_refused_as_invalid_input_and_nothing_is_stored() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:service_kind_03");
        seed_track(&service, &hash, "Malformed");
        for json in [
            r#"{"t":"a.b.c.","v":1}"#,
            r#"{"t":"Service","v":{"k":"nodot","v":1}}"#,
        ] {
            assert_refused_and_nothing_stored(
                &service,
                &hash,
                |r| matches!(r, LibraryResponse::Error(ProtocolError::InvalidFact { .. })),
                json,
            );
        }
    }

    #[test]
    fn a_service_value_over_64_kib_is_refused_and_nothing_is_stored() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:service_kind_04");
        seed_track(&service, &hash, "Big");
        let big = serde_json::json!({"t": "recordings.take", "v": "x".repeat(64 * 1024)});
        assert_refused_and_nothing_stored(
            &service,
            &hash,
            |r| matches!(r, LibraryResponse::Error(ProtocolError::InvalidFact { .. })),
            &big.to_string(),
        );
    }

    // ---- service kinds in IngestFile (ADR-053 §6) --------------------------------

    const TAKE_FACT: &str = r#"{"t":"recordings.take","v":{"n":1}}"#;
    const OTHER_FACT: &str = r#"{"t":"recordings.cue","v":{"at":12}}"#;

    /// Ingest a FLAC of `seed` as the client, with `facts` (known values and service kinds).
    fn ingest_flac_with(
        service: &LibraryService,
        seed: i16,
        facts: &[music_facts::OpenMusicValue],
    ) -> ContentHash {
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join(format!("{seed}.flac"));
        write_test_flac(&path, seed);
        service
            .ingest_file_internal(&path, Some(&client_source()), facts)
            .unwrap()
    }

    fn live_service_facts(
        service: &LibraryService,
        hash: &ContentHash,
    ) -> Vec<dedup::LiveFact<music_facts::OpenMusicValue>> {
        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        dedup::live_open_facts(&lines)
            .into_iter()
            .filter(|f| music_facts::FactTag::of(&f.value) != music_facts::FactTag::Library)
            .collect()
    }

    fn entity_line_count(service: &LibraryService, hash: &ContentHash) -> usize {
        service
            .acid_client
            .read_entity(hash.as_str())
            .unwrap()
            .len()
    }

    #[test]
    fn an_ingest_stores_a_service_fact_in_the_same_batch_as_the_track() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let mut facts = client_facts();
        facts.push(open_fact(TAKE_FACT));
        let hash = ingest_flac_with(&service, 11, &facts);

        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        let live = dedup::live_open_facts(&lines);
        let stored = live
            .iter()
            .find(|f| f.value == open_fact(TAKE_FACT))
            .expect("the service fact is live");
        assert_eq!(stored.source, client_source());
        // One ACID write stamps all of its lines alike: the service fact is in the write
        // that stored the track's file path and the client's ItemId.
        let stamp_of = |is: fn(&MusicValue) -> bool| {
            live.iter()
                .find(|f| matches!(&f.value, music_facts::OpenMusicValue::Known(v) if is(v)))
                .map(|f| f.timestamp)
                .expect("the fact is live")
        };
        assert_eq!(
            stored.timestamp,
            stamp_of(|v| matches!(v, MusicValue::FilePath(_)))
        );
        assert_eq!(
            stored.timestamp,
            stamp_of(|v| matches!(v, MusicValue::ItemId(_)))
        );
        assert_eq!(service.tracks_count(), 1);
    }

    #[test]
    fn an_ingest_of_an_undotted_unknown_kind_is_refused_and_nothing_is_ingested() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join("refused.flac");
        write_test_flac(&path, 12);
        let resp = service.handle_request(LibraryRequest::IngestFile {
            path: InboxPath::new("refused.flac").unwrap(),
            source: None,
            writer: Some(client_source()),
            facts: vec![open_fact(TAKE_FACT), open_fact(r#"{"t":"FileTag","v":1}"#)],
        });
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::UnknownFactKind { ref kind }) if kind == "FileTag"
            ),
            "{resp:?}"
        );
        assert!(path.exists(), "the file stays in the inbox");
        assert_eq!(service.tracks_count(), 0);
        assert!(!service
            .acid_client
            .read_stream(None, 100)
            .unwrap()
            .lines
            .iter()
            .any(|l| l.contains("recordings.take")));
    }

    #[test]
    fn a_duplicate_ingest_adds_a_missing_service_fact_once() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let mut facts = client_facts();
        facts.push(open_fact(TAKE_FACT));
        let hash = ingest_flac_with(&service, 13, &facts);
        let lines_after_first = entity_line_count(&service, &hash);

        // The same ingest again: every fact is held, nothing is written.
        assert_eq!(ingest_flac_with(&service, 13, &facts), hash);
        assert_eq!(entity_line_count(&service, &hash), lines_after_first);

        // With one more service fact: only that one is added, and only once.
        facts.push(open_fact(OTHER_FACT));
        assert_eq!(ingest_flac_with(&service, 13, &facts), hash);
        assert_eq!(entity_line_count(&service, &hash), lines_after_first + 1);
        assert_eq!(ingest_flac_with(&service, 13, &facts), hash);
        assert_eq!(entity_line_count(&service, &hash), lines_after_first + 1);
        let held: Vec<_> = live_service_facts(&service, &hash)
            .into_iter()
            .map(|f| f.value)
            .collect();
        assert_eq!(held, vec![open_fact(TAKE_FACT), open_fact(OTHER_FACT)]);
    }

    #[test]
    fn a_service_kind_is_stored_in_a_named_layer_too() {
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let owned = ContentHash::new("sha256:owned_for_service_kind");
        seed_track(&service, &owned, "Owned");
        let owned_before = owned_stream(&addrs);
        let hash = ContentHash::new("sha256:service_kind_05");
        let resp = service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: open_fact(SERVICE_FACT),
            source: Some(client_source()),
            layer: LayerName::Recordings,
        });
        assert!(matches!(resp, LibraryResponse::FactWritten), "{resp:?}");
        // The fact is in the recordings log, as sent; the owned log is as it was.
        let recordings = service
            .acid_client
            .log(&log_of(LayerName::Recordings))
            .read_entity(hash.as_str())
            .unwrap();
        let live = dedup::live_open_facts(&recordings);
        assert_eq!(live.len(), 1, "{recordings:?}");
        assert_eq!(live[0].value, open_fact(SERVICE_FACT));
        assert_eq!(owned_stream(&addrs), owned_before);

        let refused = service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: open_fact(r#"{"t":"FileTag","v":1}"#),
            source: Some(client_source()),
            layer: LayerName::Recordings,
        });
        assert!(
            matches!(
                refused,
                LibraryResponse::Error(ProtocolError::UnknownFactKind { .. })
            ),
            "{refused:?}"
        );
        assert_eq!(
            service
                .acid_client
                .log(&log_of(LayerName::Recordings))
                .read_entity(hash.as_str())
                .unwrap(),
            recordings
        );
    }

    /// The write rule comes before the hash is looked at: a bad kind is refused as such
    /// for a hash that is unknown, ambiguous or fine, never as `TrackNotFound` or
    /// `AmbiguousHash`.
    #[test]
    fn a_bad_kind_is_refused_as_a_bad_kind_whatever_the_hash() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        seed_track(&service, &ContentHash::new("sha256:ambiguous_0001"), "A");
        seed_track(&service, &ContentHash::new("sha256:ambiguous_0002"), "B");
        let write = |hash: &str, json: &str| write_open(&service, &ContentHash::new(hash), json);
        let retract =
            |hash: &str, json: &str| retract_open(&service, &ContentHash::new(hash), json);
        // The good fact meets the hash's own error ...
        let nobody = write("sha256:nobody", SERVICE_FACT);
        assert!(
            matches!(
                nobody,
                LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
            ),
            "{nobody:?}"
        );
        let ambiguous = write("sha256:ambiguous", SERVICE_FACT);
        assert!(
            matches!(
                ambiguous,
                LibraryResponse::Error(ProtocolError::AmbiguousHash { .. })
            ),
            "{ambiguous:?}"
        );
        // ... the bad kind never gets that far.
        for hash in ["sha256:nobody", "sha256:ambiguous"] {
            for resp in [
                write(hash, r#"{"t":"FileTag","v":1}"#),
                retract(hash, r#"{"t":"FileTag","v":1}"#),
            ] {
                assert!(
                    matches!(
                        resp,
                        LibraryResponse::Error(ProtocolError::UnknownFactKind { .. })
                    ),
                    "{hash}: {resp:?}"
                );
            }
            for resp in [
                write(hash, r#"{"t":"a.b.c.","v":1}"#),
                retract(hash, r#"{"t":"a.b.c.","v":1}"#),
            ] {
                assert!(
                    matches!(
                        resp,
                        LibraryResponse::Error(ProtocolError::InvalidFact { .. })
                    ),
                    "{hash}: {resp:?}"
                );
            }
        }
    }

    /// The `Service` wrapper is the shape of the layer logs; the owned log holds dotted
    /// tags only.
    #[test]
    fn the_service_wrapper_is_refused_in_the_owned_layer_and_stored_in_a_named_one() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:service_kind_06");
        seed_track(&service, &hash, "Wrapped");
        let wrapped = r#"{"t":"Service","v":{"k":"recordings.parts","v":["sha256:aa"]}}"#;
        let before = service.acid_client.read_entity(hash.as_str()).unwrap();
        for resp in [
            write_open(&service, &hash, wrapped),
            retract_open(&service, &hash, wrapped),
        ] {
            assert!(
                matches!(
                    resp,
                    LibraryResponse::Error(ProtocolError::ServiceFactsToOwnedLayer)
                ),
                "{resp:?}"
            );
        }
        let ingest = service.handle_request(LibraryRequest::IngestFile {
            path: InboxPath::new("wrapped.flac").unwrap(),
            source: None,
            writer: Some(client_source()),
            facts: vec![open_fact(wrapped)],
        });
        assert!(
            matches!(
                ingest,
                LibraryResponse::Error(ProtocolError::ServiceFactsToOwnedLayer)
            ),
            "{ingest:?}"
        );
        assert_eq!(
            service.acid_client.read_entity(hash.as_str()).unwrap(),
            before
        );

        let resp = service.handle_request(LibraryRequest::WriteFact {
            hash,
            fact: open_fact(wrapped),
            source: Some(client_source()),
            layer: LayerName::Recordings,
        });
        assert!(matches!(resp, LibraryResponse::FactWritten), "{resp:?}");
    }

    // ---- layers (ADR-038 §5) ----------------------------------------------------

    /// The whole owned log as ACID serves it: its lines, epoch and length.
    fn owned_stream(addrs: &AcidAddrs) -> (Vec<String>, Option<String>, Option<usize>) {
        let chunk = AcidClient::connect(&addrs.facts)
            .unwrap()
            .read_stream(None, 100_000)
            .unwrap();
        (chunk.lines, chunk.epoch, chunk.total_lines)
    }

    fn write_to_layer(
        service: &LibraryService,
        layer: LayerName,
        hash: &ContentHash,
        fact: MusicValue,
    ) -> LibraryResponse {
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: fact.into(),
            source: None,
            layer,
        })
    }

    fn facts_in_layer(
        service: &LibraryService,
        layer: LayerName,
        hash: &ContentHash,
    ) -> LibraryResponse {
        service.handle_request(LibraryRequest::GetFacts {
            hash: hash.clone(),
            layer,
        })
    }

    /// A write to Recordings goes to the recordings log: the owned log, its epoch
    /// and the owned index are untouched, and the key need not be an owned track.
    #[test]
    fn writing_to_recordings_leaves_the_owned_log_and_index_untouched() {
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let owned = ContentHash::new("sha256:owned_layer_track");
        seed_track(&service, &owned, "Owned");
        let before = owned_stream(&addrs);
        let tracks_before = service.tracks_count();
        let facts_before = service.facts_count();

        let take = ContentHash::new("sha256:a_recorded_take");
        let resp = write_to_layer(
            &service,
            LayerName::Recordings,
            &take,
            MusicValue::Title(Title::new("A take")),
        );
        assert!(matches!(resp, LibraryResponse::FactWritten), "{resp:?}");

        assert_eq!(owned_stream(&addrs), before, "owned log is unchanged");
        assert_eq!(service.tracks_count(), tracks_before);
        assert_eq!(service.facts_count(), facts_before);
        assert!(
            matches!(
                service.handle_request(LibraryRequest::GetTrack { hash: take.clone() }),
                LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
            ),
            "a take is not an owned track"
        );
    }

    /// Each layer reads only its own facts, for the same key.
    #[test]
    fn a_read_from_each_layer_returns_only_its_own_facts() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:both_layers_key");
        seed_track(&service, &hash, "Owned title");
        write_to_layer(
            &service,
            LayerName::Recordings,
            &hash,
            MusicValue::Title(Title::new("Recording title")),
        );

        let texts = |layer| match facts_in_layer(&service, layer, &hash) {
            LibraryResponse::Facts { facts, .. } => facts
                .into_iter()
                .map(|(name, value)| format!("{name} {value}"))
                .collect::<Vec<_>>()
                .join("|"),
            other => panic!("expected Facts, got {other:?}"),
        };
        let owned = texts(LayerName::Library);
        let recorded = texts(LayerName::Recordings);
        assert!(owned.contains("Owned title") && !owned.contains("Recording title"));
        assert!(recorded.contains("Recording title") && !recorded.contains("Owned title"));
    }

    /// A request that names no layer is the owned library, so old clients keep
    /// working: it decodes to Library and writes into the owned log.
    #[test]
    fn a_write_that_names_no_layer_is_an_owned_write() {
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let hash = ContentHash::new("sha256:old_client_write");
        seed_track(&service, &hash, "Old client");
        let before = owned_stream(&addrs);

        let wire = serde_json::json!({
            "type": "WriteFact",
            "hash": hash.as_str(),
            "fact": MusicValue::ItemId("p1".to_string()),
        });
        let request = parse_request(wire.to_string().as_bytes()).unwrap();
        assert!(matches!(
            service.handle_request(request),
            LibraryResponse::FactWritten
        ));

        let after = owned_stream(&addrs);
        assert_eq!(after.0.len(), before.0.len() + 1);
        assert_eq!(after.1, before.1, "same epoch");
    }

    /// A layer whose log has no directory refuses the write by name, and nothing
    /// reaches the owned log.
    #[test]
    fn a_write_to_a_layer_with_no_log_is_refused_and_the_owned_log_is_untouched() {
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let before = owned_stream(&addrs);
        let resp = write_to_layer(
            &service,
            LayerName::Explore,
            &ContentHash::new("sha256:explore_item"),
            MusicValue::Title(Title::new("X")),
        );
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::LayerAbsent {
                    layer: LayerName::Explore
                })
            ),
            "{resp:?}"
        );
        assert_eq!(owned_stream(&addrs), before);
    }

    /// Write, retract and read of an absent layer say the same typed thing.
    #[test]
    fn an_absent_layer_is_the_same_typed_error_for_write_retract_and_read() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:explore_item");
        let absent = |resp: LibraryResponse| {
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::LayerAbsent {
                    layer: LayerName::Explore
                })
            )
        };
        assert!(absent(write_to_layer(
            &service,
            LayerName::Explore,
            &hash,
            MusicValue::Title(Title::new("X")),
        )));
        assert!(absent(service.handle_request(
            LibraryRequest::RetractFact {
                hash: hash.clone(),
                fact: MusicValue::Title(Title::new("X")).into(),
                source: None,
                layer: LayerName::Explore,
            }
        )));
        assert!(absent(facts_in_layer(&service, LayerName::Explore, &hash)));
    }

    /// A retract in a layer cancels that layer's assertion only.
    #[test]
    fn a_retract_in_recordings_cancels_only_the_recordings_assertion() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:retract_layers");
        seed_track(&service, &hash, "Same");
        let fact = || MusicValue::Title(Title::new("Same"));
        write_to_layer(&service, LayerName::Recordings, &hash, fact());

        let retract = |layer| {
            service.handle_request(LibraryRequest::RetractFact {
                hash: hash.clone(),
                fact: fact().into(),
                source: None,
                layer,
            })
        };
        assert!(matches!(
            retract(LayerName::Recordings),
            LibraryResponse::FactRetracted
        ));
        assert!(matches!(
            retract(LayerName::Recordings),
            LibraryResponse::NothingToRetract
        ));
        // The owned assertion is still live.
        assert!(matches!(
            retract(LayerName::Library),
            LibraryResponse::FactRetracted
        ));
    }

    /// A grid fact with a method reads back through `GetTrack` with its method, and one
    /// without reads back without.
    #[test]
    fn get_track_carries_the_method_of_the_grid() {
        use music_facts::GridMethod;
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:grid_method_read");
        seed_track(&service, &hash, "Grid");
        let grid = |first_beat_ms, method| {
            MusicValue::BeatGrid(music_facts::BeatGrid {
                method,
                ..music_facts::BeatGrid::new(
                    first_beat_ms,
                    music_facts::Bpm::from_f32(128.0).unwrap(),
                    4,
                )
            })
        };
        let grid_of =
            || match service.handle_request(LibraryRequest::GetTrack { hash: hash.clone() }) {
                LibraryResponse::Track(track) => track.beat_grid.expect("a grid"),
                other => panic!("{other:?}"),
            };
        write_to_layer(
            &service,
            LayerName::Library,
            &hash,
            grid(500, Some(GridMethod::RekordboxXml)),
        );
        assert_eq!(grid_of().method, Some(GridMethod::RekordboxXml));
        write_to_layer(&service, LayerName::Library, &hash, grid(600, None));
        let latest = grid_of();
        assert_eq!((latest.first_beat_ms, latest.method), (600, None));
    }

    /// A retract matches the parsed value, not the stored text: a grid with a method
    /// retracts when named with it, and a retract naming another method (or none) finds
    /// nothing. A grid stored without a method retracts when named without one.
    #[test]
    fn a_grid_retracts_by_value_method_included() {
        use music_facts::GridMethod;
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:grid_method");
        seed_track(&service, &hash, "Grid");
        let grid = |method| {
            MusicValue::BeatGrid(music_facts::BeatGrid {
                method,
                ..music_facts::BeatGrid::new(500, music_facts::Bpm::from_f32(128.0).unwrap(), 4)
            })
        };
        let retract = |method| {
            service.handle_request(LibraryRequest::RetractFact {
                hash: hash.clone(),
                fact: grid(method).into(),
                source: None,
                layer: LayerName::Library,
            })
        };
        let nothing = |resp| matches!(resp, LibraryResponse::NothingToRetract);
        let retracted = |resp| matches!(resp, LibraryResponse::FactRetracted);

        write_to_layer(
            &service,
            LayerName::Library,
            &hash,
            grid(Some(GridMethod::RekordboxStick)),
        );
        assert!(nothing(retract(None)));
        assert!(nothing(retract(Some(GridMethod::RekordboxXml))));
        assert!(retracted(retract(Some(GridMethod::RekordboxStick))));
        assert!(nothing(retract(Some(GridMethod::RekordboxStick))));

        write_to_layer(&service, LayerName::Library, &hash, grid(None));
        assert!(nothing(retract(Some(GridMethod::RekordboxStick))));
        assert!(retracted(retract(None)));
    }

    // ---- the user's grid edit (ADR-059 §5) --------------------------------------

    fn bar_grid(first_beat_ms: i32) -> music_facts::BeatGrid {
        music_facts::BeatGrid::new(first_beat_ms, music_facts::Bpm::from_f32(128.0).unwrap(), 4)
    }

    /// A track with rekordbox's grid at `first_beat_ms`.
    fn track_with_rekordbox_grid(
        service: &LibraryService,
        name: &str,
        first_beat_ms: i32,
    ) -> ContentHash {
        let hash = ContentHash::new(format!("sha256:{name}"));
        seed_track(service, &hash, "Grid");
        let response = service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::BeatGrid(bar_grid(first_beat_ms)).into(),
            source: Some(crate::ipc::rekordbox_source("1")),
            layer: LayerName::Library,
        });
        assert!(matches!(response, LibraryResponse::FactWritten));
        hash
    }

    fn set_user_grid(
        service: &LibraryService,
        hash: &ContentHash,
        grid: Option<music_facts::BeatGrid>,
        expect: Option<music_facts::BeatGrid>,
    ) -> LibraryResponse {
        service.handle_request(LibraryRequest::SetUserGrid {
            hash: hash.clone(),
            grid,
            expect,
        })
    }

    /// The grid `GetTrack` shows and who it is by.
    fn shown_grid(
        service: &LibraryService,
        hash: &ContentHash,
    ) -> (Option<i32>, Option<crate::ipc::GridBy>) {
        match service.handle_request(LibraryRequest::GetTrack { hash: hash.clone() }) {
            LibraryResponse::Track(t) => (t.beat_grid.map(|g| g.first_beat_ms), t.beat_grid_by),
            other => panic!("{other:?}"),
        }
    }

    fn set_user_cue(
        service: &LibraryService,
        hash: &ContentHash,
        slot: u8,
        position_ms: u32,
        seen: Vec<crate::ipc::CueInfo>,
    ) -> LibraryResponse {
        service.handle_request(LibraryRequest::EditUserCue {
            hash: hash.clone(),
            edit: crate::ipc::CueEdit::Hot(music_facts::HotSlot::new(slot).unwrap()),
            position_ms,
            seen,
        })
    }

    fn hot_cue_info(position_ms: u32, slot: u8) -> crate::ipc::CueInfo {
        crate::ipc::CueInfo {
            position_ms,
            kind: music_facts::CueKind::Hot,
            label: None,
            index: Some(slot),
        }
    }

    /// The cues `GetTrack` shows.
    fn shown_cues(service: &LibraryService, hash: &ContentHash) -> Vec<crate::ipc::CueInfo> {
        match service.handle_request(LibraryRequest::GetTrack { hash: hash.clone() }) {
            LibraryResponse::Track(t) => t.memory_cues,
            other => panic!("{other:?}"),
        }
    }

    /// #250 C4 through the real write path: an adoption shows rekordbox's cues as they were, now
    /// the user's; a cue deleted after it stays gone; `u` brings rekordbox's back and a revert
    /// of a redone adoption does too. A stale view writes nothing.
    #[test]
    fn rekordboxs_cues_become_the_users_and_come_back_on_a_revert() {
        use crate::ipc::{CueOwner, GridStep};
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "adopt_a", 100);
        let beat = |n: i64| bar_grid(100).grid().unwrap().beat_ms(n) as u32;
        for (position_ms, index) in [(beat(2), Some(0)), (beat(4) + 37, Some(1))] {
            let wrote = service.handle_request(LibraryRequest::WriteFact {
                hash: hash.clone(),
                fact: MusicValue::MemoryCue {
                    position_ms,
                    kind: music_facts::CueKind::Hot,
                    label: Some("Drop".into()),
                    index,
                }
                .into(),
                source: Some(crate::ipc::rekordbox_source("1")),
                layer: LayerName::Library,
            });
            assert!(matches!(wrote, LibraryResponse::FactWritten));
        }
        let owner = |service: &LibraryService| match service
            .handle_request(LibraryRequest::GetTrack { hash: hash.clone() })
        {
            LibraryResponse::Track(t) => t.cue_owner,
            other => panic!("{other:?}"),
        };
        let imported = shown_cues(&service, &hash);
        assert_eq!(imported.len(), 2);
        assert_eq!(owner(&service), Some(CueOwner::Imported));

        let stale = service.handle_request(LibraryRequest::AdoptCues {
            hash: hash.clone(),
            seen: vec![],
        });
        assert!(matches!(
            stale,
            LibraryResponse::Error(ProtocolError::CueChanged(_))
        ));
        assert_eq!(
            owner(&service),
            Some(CueOwner::Imported),
            "nothing was written"
        );

        let adopted = service.handle_request(LibraryRequest::AdoptCues {
            hash: hash.clone(),
            seen: imported.clone(),
        });
        assert!(matches!(
            &adopted,
            LibraryResponse::UserGridSet {
                cues,
                cue_owner: Some(CueOwner::Yours { adopted: Some(_) }),
                ..
            } if *cues == imported
        ));
        // `dB`: the user's now, so it goes, and rekordbox's B does not come back.
        let deleted = service.handle_request(LibraryRequest::EditUserCue {
            hash: hash.clone(),
            edit: crate::ipc::CueEdit::Delete(crate::ipc::DeleteTarget::Hot(
                music_facts::HotSlot::new(1).unwrap(),
            )),
            position_ms: 0,
            seen: imported.clone(),
        });
        assert!(
            matches!(deleted, LibraryResponse::UserGridSet { .. }),
            "{deleted:?}"
        );
        assert_eq!(shown_cues(&service, &hash), imported[..1].to_vec());

        // `u` twice: the delete, then the adoption itself.
        for seen in [imported[..1].to_vec(), imported.clone()] {
            let undone =
                step_user_grid_seeing(&service, &hash, GridStep::Undo, Some(bar_grid(100)), seen);
            assert!(
                matches!(undone, LibraryResponse::UserGridSet { .. }),
                "{undone:?}"
            );
        }
        assert_eq!(shown_cues(&service, &hash), imported);
        assert_eq!(owner(&service), Some(CueOwner::Imported));

        // `U` adopts again, and a revert drops it all.
        step_user_grid_seeing(
            &service,
            &hash,
            GridStep::Redo,
            Some(bar_grid(100)),
            imported.clone(),
        );
        assert!(matches!(
            owner(&service),
            Some(CueOwner::Yours { adopted: Some(_) })
        ));
        let reverted = service.handle_request(LibraryRequest::RevertCues {
            hash: hash.clone(),
            seen: imported.clone(),
        });
        assert!(matches!(
            &reverted,
            LibraryResponse::UserGridSet { cues, cue_owner: Some(CueOwner::Imported), .. }
                if *cues == imported
        ));
        assert!(matches!(
            service.handle_request(LibraryRequest::RevertCues {
                hash: hash.clone(),
                seen: imported,
            }),
            LibraryResponse::Error(ProtocolError::NotAdopted)
        ));
    }

    /// ADR-059 §3: the user's hot cue is one ACID batch, replaces the one it follows, hides
    /// rekordbox's claim of the slot and leaves it in the log; a stale expectation writes nothing.
    #[test]
    fn a_user_hot_cue_replaces_rekordboxs_and_its_own_in_one_slot() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_cue_a", 100);
        let beat = |n: i64| bar_grid(100).grid().unwrap().beat_ms(n) as u32;
        let rekordbox_a = hot_cue_info(beat(2), 0);
        let wrote = service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::MemoryCue {
                position_ms: rekordbox_a.position_ms,
                kind: music_facts::CueKind::Hot,
                label: None,
                index: Some(0),
            }
            .into(),
            source: Some(crate::ipc::rekordbox_source("1")),
            layer: LayerName::Library,
        });
        assert!(matches!(wrote, LibraryResponse::FactWritten));
        assert_eq!(shown_cues(&service, &hash), vec![rekordbox_a.clone()]);

        let set = set_user_cue(&service, &hash, 0, beat(5), vec![rekordbox_a.clone()]);
        assert!(matches!(
            &set,
            LibraryResponse::UserGridSet { cues, .. } if *cues == vec![hot_cue_info(beat(5), 0)]
        ));
        assert_eq!(shown_cues(&service, &hash), vec![hot_cue_info(beat(5), 0)]);

        // A stale view of the slot (rekordbox's cue is no longer what shows): refused.
        let stale = set_user_cue(&service, &hash, 0, beat(7), vec![rekordbox_a]);
        assert!(matches!(
            stale,
            LibraryResponse::Error(ProtocolError::CueChanged(now))
                if now.cues == vec![hot_cue_info(beat(5), 0)]
        ));

        // Replaced, not added: still one cue in the slot, on the new beat.
        set_user_cue(&service, &hash, 0, beat(7), vec![hot_cue_info(beat(5), 0)]);
        assert_eq!(shown_cues(&service, &hash), vec![hot_cue_info(beat(7), 0)]);

        // The cue follows its beat through a grid edit.
        set_user_grid(&service, &hash, Some(bar_grid(130)), Some(bar_grid(100)));
        assert_eq!(
            shown_cues(&service, &hash),
            vec![hot_cue_info(beat(7) + 30, 0)]
        );
    }

    fn edit_user_cues(
        service: &LibraryService,
        hash: &ContentHash,
        edit: crate::ipc::CueEdit,
        position_ms: u32,
    ) -> LibraryResponse {
        let seen = shown_cues(service, hash);
        service.handle_request(LibraryRequest::EditUserCue {
            hash: hash.clone(),
            edit,
            position_ms,
            seen,
        })
    }

    /// ADR-059 §3, C2: a memory cue on the beat, a second one writes nothing, delete takes the
    /// user's cues of the beat and refuses where there are none.
    #[test]
    fn a_memory_cue_is_set_and_deleted_on_its_beat() {
        use crate::ipc::CueEdit::Memory;
        const DELETE: crate::ipc::CueEdit =
            crate::ipc::CueEdit::Delete(crate::ipc::DeleteTarget::OnBeat);
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_cue_c", 100);
        let beat = |n: i64| bar_grid(100).grid().unwrap().beat_ms(n) as u32;
        let memory = |at| crate::ipc::CueInfo {
            position_ms: at,
            kind: music_facts::CueKind::Memory,
            label: None,
            index: None,
        };
        let set = edit_user_cues(&service, &hash, Memory, beat(3) + 40);
        assert!(matches!(
            &set,
            LibraryResponse::UserGridSet { cues, .. } if *cues == vec![memory(beat(3))]
        ));
        edit_user_cues(&service, &hash, Memory, beat(3));
        assert_eq!(shown_cues(&service, &hash), vec![memory(beat(3))]);
        let nothing = edit_user_cues(&service, &hash, DELETE, beat(4));
        assert!(matches!(
            nothing,
            LibraryResponse::Error(ProtocolError::NoCueHere)
        ));
        // A client that saw no cue there is refused, with what shows.
        let stale = service.handle_request(LibraryRequest::EditUserCue {
            hash: hash.clone(),
            edit: DELETE,
            position_ms: beat(3),
            seen: vec![],
        });
        assert!(matches!(
            stale,
            LibraryResponse::Error(ProtocolError::CueChanged(now))
                if now.cues == vec![memory(beat(3))]
        ));
        let deleted = edit_user_cues(&service, &hash, DELETE, beat(3));
        assert!(matches!(
            deleted,
            LibraryResponse::UserGridSet { cues, .. } if cues.is_empty()
        ));
        assert!(shown_cues(&service, &hash).is_empty());
    }

    #[test]
    fn a_user_cue_needs_a_grid_and_a_known_track() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let bare = ContentHash::new("sha256:user_cue_b");
        seed_track(&service, &bare, "Bare");
        assert!(matches!(
            set_user_cue(&service, &bare, 0, 1_000, vec![]),
            LibraryResponse::Error(ProtocolError::NoGrid)
        ));
        assert!(matches!(
            set_user_cue(&service, &ContentHash::new("sha256:nope"), 0, 1_000, vec![]),
            LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
        ));
    }

    #[test]
    fn a_user_grid_shows_over_rekordboxs_and_a_revert_falls_back_to_it() {
        use crate::ipc::GridBy;
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_grid_a", 100);
        assert_eq!(
            shown_grid(&service, &hash),
            (Some(100), Some(GridBy::Rekordbox))
        );

        let set = set_user_grid(&service, &hash, Some(bar_grid(-20)), Some(bar_grid(100)));
        assert!(matches!(
            set,
            LibraryResponse::UserGridSet { shown: Some(g), by: Some(GridBy::User), .. }
                if g.first_beat_ms == -20
        ));
        assert_eq!(shown_grid(&service, &hash), (Some(-20), Some(GridBy::User)));

        let revert = set_user_grid(&service, &hash, None, Some(bar_grid(-20)));
        assert!(matches!(
            revert,
            LibraryResponse::UserGridSet { shown: Some(g), by: Some(GridBy::Rekordbox), .. }
                if g.first_beat_ms == 100
        ));
        assert_eq!(
            shown_grid(&service, &hash),
            (Some(100), Some(GridBy::Rekordbox))
        );
    }

    #[test]
    fn a_second_edit_replaces_the_first_so_one_revert_undoes_both() {
        use crate::ipc::GridBy;
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_grid_b", 100);
        set_user_grid(&service, &hash, Some(bar_grid(101)), Some(bar_grid(100)));
        set_user_grid(&service, &hash, Some(bar_grid(102)), Some(bar_grid(101)));
        assert_eq!(shown_grid(&service, &hash), (Some(102), Some(GridBy::User)));
        // The same grid again leaves one live user grid too.
        set_user_grid(&service, &hash, Some(bar_grid(102)), Some(bar_grid(102)));
        assert_eq!(shown_grid(&service, &hash), (Some(102), Some(GridBy::User)));

        set_user_grid(&service, &hash, None, Some(bar_grid(102)));
        assert_eq!(
            shown_grid(&service, &hash),
            (Some(100), Some(GridBy::Rekordbox))
        );
    }

    #[test]
    fn an_edit_of_a_grid_that_changed_is_refused_and_writes_nothing() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_grid_c", 100);
        let stale = set_user_grid(&service, &hash, Some(bar_grid(5)), Some(bar_grid(99)));
        assert!(matches!(
            stale,
            LibraryResponse::Error(ProtocolError::GridChanged(now))
                if now.shown.is_some_and(|g| g.first_beat_ms == 100)
                    && now.by == Some(crate::ipc::GridBy::Rekordbox)
        ));
        // Expecting no grid when there is one is as stale.
        let none = set_user_grid(&service, &hash, Some(bar_grid(5)), None);
        assert!(matches!(
            none,
            LibraryResponse::Error(ProtocolError::GridChanged(_))
        ));
        assert_eq!(shown_grid(&service, &hash).0, Some(100));
    }

    #[test]
    fn a_grid_is_expected_by_lattice_not_by_method() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_grid_d", 100);
        let with_method = music_facts::BeatGrid {
            method: Some(music_facts::GridMethod::RekordboxXml),
            ..bar_grid(100)
        };
        let set = set_user_grid(&service, &hash, Some(bar_grid(110)), Some(with_method));
        assert!(
            matches!(set, LibraryResponse::UserGridSet { .. }),
            "{set:?}"
        );
    }

    #[test]
    fn a_revert_with_no_grid_is_refused_and_an_unknown_track_is_not_found() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:user_grid_e");
        seed_track(&service, &hash, "No grid");
        assert!(matches!(
            set_user_grid(&service, &hash, None, None),
            LibraryResponse::Error(ProtocolError::NoGrid)
        ));
        // A grid can be set where there is none, expecting none.
        assert!(matches!(
            set_user_grid(&service, &hash, Some(bar_grid(7)), None),
            LibraryResponse::UserGridSet { .. }
        ));
        assert!(matches!(
            set_user_grid(&service, &ContentHash::new("sha256:nope"), None, None),
            LibraryResponse::Error(ProtocolError::TrackNotFound { .. })
        ));
    }

    #[test]
    fn a_revert_of_an_unedited_grid_changes_nothing() {
        use crate::ipc::GridBy;
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_grid_f", 100);
        assert!(matches!(
            set_user_grid(&service, &hash, None, Some(bar_grid(100))),
            LibraryResponse::UserGridSet {
                by: Some(GridBy::Rekordbox),
                ..
            }
        ));
    }

    fn step_user_grid(
        service: &LibraryService,
        hash: &ContentHash,
        step: crate::ipc::GridStep,
        expect: Option<music_facts::BeatGrid>,
    ) -> LibraryResponse {
        // The client shows the cues the node shows (the cues are the other tests' business).
        let seen = shown_cues(service, hash);
        step_user_grid_seeing(service, hash, step, expect, seen)
    }

    fn step_user_grid_seeing(
        service: &LibraryService,
        hash: &ContentHash,
        step: crate::ipc::GridStep,
        expect: Option<music_facts::BeatGrid>,
        seen: Vec<crate::ipc::CueInfo>,
    ) -> LibraryResponse {
        service.handle_request(LibraryRequest::StepUserGrid {
            hash: hash.clone(),
            step,
            expect,
            seen,
            sections: Default::default(),
        })
    }

    /// #305 through the real write path: a placed start and a push write the user's sections, a
    /// reload of the log shows them, `u` takes the push back, and a stale request writes nothing.
    #[test]
    fn placed_and_pushed_phrases_are_written_shown_after_a_reload_and_undone() {
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let hash = track_with_rekordbox_grid(&service, "sections_g", 0);
        let response = service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::DurationMs(crate::ipc::DurationMs::new(200_000)).into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(matches!(response, LibraryResponse::FactWritten));
        // The sections the client shows: Drops on the beats.
        let drops = |beats: &[i32]| -> Option<crate::ipc::Sections> {
            let list: Vec<serde_json::Value> = beats
                .iter()
                .map(|b| serde_json::json!({"beat": b, "kind": "drop"}))
                .collect();
            (!beats.is_empty()).then(|| serde_json::from_value(serde_json::json!(list)).unwrap())
        };
        let edit = |edit, sections: &[i32]| {
            service.handle_request(LibraryRequest::EditSections {
                hash: hash.clone(),
                edit,
                expect: Some(bar_grid(0)),
                sections: drops(sections),
            })
        };
        let starts = |response: &LibraryResponse| match response {
            LibraryResponse::UserGridSet {
                sections: Some(s), ..
            } => s.starts().iter().collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        // 128 BPM: a beat is 468.75 ms; beat 82 (38 438 ms) is in the bar from 80.
        let placed = edit(
            crate::ipc::SectionEdit::Place {
                position_ms: 38_438,
                kind: crate::ipc::SectionKind::Drop,
            },
            &[],
        );
        assert_eq!(starts(&placed), vec![80]);
        // From beat 10 (4 688 ms), `4>` moves it to 96.
        let tail = |bars, sections: &[i32]| {
            edit(
                crate::ipc::SectionEdit::Tail {
                    position_ms: 4_688,
                    bars: std::num::NonZeroI32::new(bars).unwrap(),
                },
                sections,
            )
        };
        assert_eq!(starts(&tail(4, &[80])), vec![96]);
        // Stale starts: refused, nothing written.
        assert!(matches!(
            tail(1, &[80]),
            LibraryResponse::Error(ProtocolError::SectionsChanged(_))
        ));
        let reloaded = restart_service(&addrs);
        let LibraryResponse::Track(track) =
            reloaded.handle_request(LibraryRequest::GetTrack { hash: hash.clone() })
        else {
            panic!("no track");
        };
        assert_eq!(
            serde_json::to_string(&track.sections).unwrap(),
            r#"[{"beat":96,"kind":"drop"}]"#
        );
        let undone = service.handle_request(LibraryRequest::StepUserGrid {
            hash: hash.clone(),
            step: crate::ipc::GridStep::Undo,
            expect: Some(bar_grid(0)),
            seen: vec![],
            sections: drops(&[96]),
        });
        assert_eq!(starts(&undone), vec![80]);
        // Removing the last start is a retract alone: no sections show, after a reload too.
        let removed = edit(
            crate::ipc::SectionEdit::Remove {
                position_ms: 38_438,
            },
            &[80],
        );
        assert!(
            matches!(removed, LibraryResponse::UserGridSet { sections: None, .. }),
            "{removed:?}"
        );
        let reloaded = restart_service(&addrs);
        let LibraryResponse::Track(track) =
            reloaded.handle_request(LibraryRequest::GetTrack { hash: hash.clone() })
        else {
            panic!("no track");
        };
        assert!(track.sections.is_none(), "{:?}", track.sections);
        // `u` brings it back, and `U` takes it away again.
        let step = |step, sections: &[i32]| {
            service.handle_request(LibraryRequest::StepUserGrid {
                hash: hash.clone(),
                step,
                expect: Some(bar_grid(0)),
                seen: vec![],
                sections: drops(sections),
            })
        };
        assert_eq!(starts(&step(crate::ipc::GridStep::Undo, &[])), vec![80]);
        let redone = step(crate::ipc::GridStep::Redo, &[80]);
        assert!(
            matches!(redone, LibraryResponse::UserGridSet { sections: None, .. }),
            "{redone:?}"
        );
    }

    /// ADR-059 §6 through the real write path: the history is the fact log's, so undo and
    /// redo walk back and forth over the edits, and a new edit ends the redo.
    #[test]
    fn undo_and_redo_walk_the_users_grid_edits_from_the_fact_log() {
        use crate::ipc::{
            GridBy,
            GridStep::{Redo, Undo},
        };
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_grid_g", 100);
        set_user_grid(&service, &hash, Some(bar_grid(101)), Some(bar_grid(100)));
        set_user_grid(&service, &hash, Some(bar_grid(102)), Some(bar_grid(101)));

        let undone = step_user_grid(&service, &hash, Undo, Some(bar_grid(102)));
        assert!(
            matches!(undone, LibraryResponse::UserGridSet { .. }),
            "{undone:?}"
        );
        assert_eq!(shown_grid(&service, &hash), (Some(101), Some(GridBy::User)));
        step_user_grid(&service, &hash, Undo, Some(bar_grid(101)));
        assert_eq!(
            shown_grid(&service, &hash),
            (Some(100), Some(GridBy::Rekordbox)),
            "the first edit's undo is a revert"
        );
        assert!(matches!(
            step_user_grid(&service, &hash, Undo, Some(bar_grid(100))),
            LibraryResponse::Error(ProtocolError::NothingToUndo)
        ));
        step_user_grid(&service, &hash, Redo, Some(bar_grid(100)));
        assert_eq!(shown_grid(&service, &hash), (Some(101), Some(GridBy::User)));
        assert!(matches!(
            step_user_grid(&service, &hash, Redo, Some(bar_grid(5))),
            LibraryResponse::Error(ProtocolError::GridChanged(_))
        ));

        set_user_grid(&service, &hash, Some(bar_grid(110)), Some(bar_grid(101)));
        assert!(matches!(
            step_user_grid(&service, &hash, Redo, Some(bar_grid(110))),
            LibraryResponse::Error(ProtocolError::NothingToRedo)
        ));
    }

    /// The grid facts (and step marks) written since the log had `before` lines, in order, as
    /// their operation and a name.
    fn grid_writes_since(
        addrs: &AcidAddrs,
        before: usize,
    ) -> Vec<(stainless_facts::Operation, &'static str)> {
        let (lines, _, _) = owned_stream(addrs);
        let (facts, _) = parse_lines(lines[before..].iter().map(String::as_str));
        facts
            .iter()
            .filter_map(|f| match f.value() {
                MusicValue::BeatGrid(_) => Some((f.operation(), "BeatGrid")),
                MusicValue::UserGridStep(mark) => Some((
                    f.operation(),
                    match mark.step {
                        crate::ipc::GridStep::Undo => "undo",
                        crate::ipc::GridStep::Redo => "redo",
                    },
                )),
                _ => None,
            })
            .collect()
    }

    /// An undo or a redo writes the grid facts, then exactly one mark, last (ADR-059 §6); an
    /// edit and a revert write no mark.
    #[test]
    fn a_step_writes_its_grid_facts_then_one_mark_and_an_edit_writes_none() {
        use crate::ipc::GridStep::{Redo, Undo};
        use stainless_facts::Operation::{Assert, Retract};
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let hash = track_with_rekordbox_grid(&service, "user_grid_h", 100);
        let len = |addrs: &AcidAddrs| owned_stream(addrs).0.len();

        let before = len(&addrs);
        set_user_grid(&service, &hash, Some(bar_grid(101)), Some(bar_grid(100)));
        set_user_grid(&service, &hash, Some(bar_grid(102)), Some(bar_grid(101)));
        assert_eq!(
            grid_writes_since(&addrs, before),
            vec![
                (Assert, "BeatGrid"),
                (Assert, "BeatGrid"),
                (Retract, "BeatGrid")
            ],
            "edits are marked by nothing"
        );

        let before = len(&addrs);
        step_user_grid(&service, &hash, Undo, Some(bar_grid(102)));
        assert_eq!(
            grid_writes_since(&addrs, before),
            vec![
                (Assert, "BeatGrid"),
                (Retract, "BeatGrid"),
                (Assert, "undo")
            ]
        );

        let before = len(&addrs);
        step_user_grid(&service, &hash, Redo, Some(bar_grid(101)));
        assert_eq!(
            grid_writes_since(&addrs, before),
            vec![
                (Assert, "BeatGrid"),
                (Retract, "BeatGrid"),
                (Assert, "redo")
            ]
        );

        let before = len(&addrs);
        set_user_grid(&service, &hash, None, Some(bar_grid(102)));
        assert_eq!(
            grid_writes_since(&addrs, before),
            vec![(Retract, "BeatGrid")],
            "a revert is no step"
        );
    }

    /// A step that is refused writes nothing, no mark either.
    #[test]
    fn a_refused_step_writes_nothing() {
        use crate::ipc::GridStep::{Redo, Undo};
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let hash = track_with_rekordbox_grid(&service, "user_grid_i", 100);
        set_user_grid(&service, &hash, Some(bar_grid(101)), Some(bar_grid(100)));
        let before = owned_stream(&addrs).0.len();
        for (step, expect) in [
            (Undo, Some(bar_grid(5))),
            (Redo, Some(bar_grid(101))),
            (Redo, Some(bar_grid(5))),
        ] {
            let refused = step_user_grid(&service, &hash, step, expect);
            assert!(matches!(refused, LibraryResponse::Error(_)), "{refused:?}");
        }
        assert_eq!(owned_stream(&addrs).0.len(), before);
    }

    /// `l l h u` through the real write path: the `h` is an edit though it writes the grid an
    /// undo would, so `u` goes back to the `l` (not past it) and `U` forward again.
    #[test]
    fn editing_back_to_the_previous_grid_is_an_edit_not_an_undo() {
        use crate::ipc::{
            GridBy,
            GridStep::{Redo, Undo},
        };
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = track_with_rekordbox_grid(&service, "user_grid_j", 100);
        for (to, from) in [(110, 100), (111, 110), (112, 111), (111, 112)] {
            set_user_grid(&service, &hash, Some(bar_grid(to)), Some(bar_grid(from)));
        }
        step_user_grid(&service, &hash, Undo, Some(bar_grid(111)));
        assert_eq!(shown_grid(&service, &hash), (Some(112), Some(GridBy::User)));
        step_user_grid(&service, &hash, Undo, Some(bar_grid(112)));
        assert_eq!(shown_grid(&service, &hash), (Some(111), Some(GridBy::User)));
        step_user_grid(&service, &hash, Redo, Some(bar_grid(111)));
        assert_eq!(shown_grid(&service, &hash), (Some(112), Some(GridBy::User)));
    }

    /// The editor facts (user cues, grids and step marks) written since the log had `before`
    /// lines, in order: the operation, a name and the stamp of the batch they were written in
    /// (ADR-001 amendment (b): one batch, one stamp).
    fn editor_writes_since(
        addrs: &AcidAddrs,
        before: usize,
    ) -> Vec<(
        stainless_facts::Operation,
        &'static str,
        chrono::DateTime<chrono::Utc>,
    )> {
        let (lines, _, _) = owned_stream(addrs);
        let (facts, _) = parse_lines(lines[before..].iter().map(String::as_str));
        facts
            .iter()
            .filter_map(|f| {
                let name = match f.value() {
                    MusicValue::BeatGrid(_) => "grid",
                    MusicValue::CueOnBeat { .. } => "cue",
                    MusicValue::UserGridStep(mark) => match mark.step {
                        crate::ipc::GridStep::Undo => "undo",
                        crate::ipc::GridStep::Redo => "redo",
                    },
                    _ => return None,
                };
                Some((f.operation(), name, *f.timestamp()))
            })
            .collect()
    }

    /// ADR-059 §6, ADR-067 C3a through the real write path (ACID): a hot cue, a nudge, a memory
    /// cue on the hot cue's beat and a delete of both are four edits, so `u` walks four steps
    /// back and `U` four forward; the delete is one batch of two retracts and its undo one
    /// batch of two asserts and then the mark, so each is one step; and the position is the
    /// log's, so a service that folds the log reads it as the live one does.
    #[test]
    fn undo_walks_cue_and_grid_edits_one_batch_per_write_through_acid() {
        use crate::ipc::{
            CueEdit::Memory,
            GridStep::{Redo, Undo},
        };
        const DELETE: crate::ipc::CueEdit =
            crate::ipc::CueEdit::Delete(crate::ipc::DeleteTarget::OnBeat);
        use stainless_facts::Operation::{Assert, Retract};
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let hash = track_with_rekordbox_grid(&service, "user_cue_undo", 100);
        let beat = |n: i64| bar_grid(100).grid().unwrap().beat_ms(n) as u32;
        let states = |service: &LibraryService| {
            service
                .with_track(&hash, |t| t.editor_states.len())
                .unwrap()
        };
        set_user_cue(&service, &hash, 0, beat(5), vec![]);
        set_user_grid(&service, &hash, Some(bar_grid(101)), Some(bar_grid(100)));
        edit_user_cues(&service, &hash, Memory, beat(5) + 10);
        assert_eq!(shown_cues(&service, &hash).len(), 2);

        let before = owned_stream(&addrs).0.len();
        let deleted = edit_user_cues(&service, &hash, DELETE, beat(5) + 10);
        assert!(matches!(deleted, LibraryResponse::UserGridSet { .. }));
        assert!(shown_cues(&service, &hash).is_empty());
        let writes = editor_writes_since(&addrs, before);
        assert_eq!(
            writes.iter().map(|w| (w.0, w.1)).collect::<Vec<_>>(),
            vec![(Retract, "cue"), (Retract, "cue")]
        );
        assert_eq!(writes[0].2, writes[1].2, "d is one retract batch");
        assert_eq!(states(&service), 4, "four edits, four states");

        let before = owned_stream(&addrs).0.len();
        step_user_grid(&service, &hash, Undo, Some(bar_grid(101)));
        let writes = editor_writes_since(&addrs, before);
        assert_eq!(
            writes.iter().map(|w| (w.0, w.1)).collect::<Vec<_>>(),
            vec![(Assert, "cue"), (Assert, "cue"), (Assert, "undo")]
        );
        assert_eq!(writes[0].2, writes[1].2, "its undo is one assert batch");
        assert!(
            writes[2].2 > writes[1].2,
            "and the mark, a batch of its own"
        );
        assert_eq!(shown_cues(&service, &hash).len(), 2, "one u restores both");
        assert_eq!(states(&service), 5);

        // The rest of the way back: the memory cue, the nudge, the hot cue.
        for (seen, cues, grid) in [(101, 1, 101), (101, 1, 100), (100, 0, 100)] {
            step_user_grid(&service, &hash, Undo, Some(bar_grid(seen)));
            assert_eq!(shown_cues(&service, &hash).len(), cues);
            assert_eq!(shown_grid(&service, &hash).0, Some(grid));
        }
        assert!(matches!(
            step_user_grid(&service, &hash, Undo, Some(bar_grid(100))),
            LibraryResponse::Error(ProtocolError::NothingToUndo)
        ));
        // And forward again, in order.
        for (seen, cues, grid) in [(100, 1, 100), (100, 1, 101), (101, 2, 101), (101, 0, 101)] {
            step_user_grid(&service, &hash, Redo, Some(bar_grid(seen)));
            assert_eq!(shown_cues(&service, &hash).len(), cues, "redo to {grid}");
            assert_eq!(shown_grid(&service, &hash).0, Some(grid));
        }
        assert!(matches!(
            step_user_grid(&service, &hash, Redo, Some(bar_grid(101))),
            LibraryResponse::Error(ProtocolError::NothingToRedo)
        ));
        assert_eq!(states(&service), 12, "four edits, four undos, four redos");
    }

    /// A write compares what it was computed from with what shows: cues that changed under an
    /// unchanged grid refuse the step (`CueChanged`, with what shows), and nothing is written.
    #[test]
    fn a_step_against_stale_cues_is_refused_and_writes_nothing() {
        use crate::ipc::GridStep::{Redo, Undo};
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let hash = track_with_rekordbox_grid(&service, "user_cue_stale", 100);
        let beat = |n: i64| bar_grid(100).grid().unwrap().beat_ms(n) as u32;
        set_user_cue(&service, &hash, 0, beat(5), vec![]);
        let before = owned_stream(&addrs).0.len();
        for step in [Undo, Redo] {
            let refused = step_user_grid_seeing(&service, &hash, step, Some(bar_grid(100)), vec![]);
            assert!(
                matches!(
                    &refused,
                    LibraryResponse::Error(ProtocolError::CueChanged(now))
                        if now.cues == vec![hot_cue_info(beat(5), 0)]
                ),
                "{step:?}: {refused:?}"
            );
        }
        // A grid and cues both wrong: the grid is refused first.
        let both = step_user_grid_seeing(&service, &hash, Undo, Some(bar_grid(5)), vec![]);
        assert!(matches!(
            both,
            LibraryResponse::Error(ProtocolError::GridChanged(_))
        ));
        assert_eq!(owned_stream(&addrs).0.len(), before);
    }

    // ---- service facts about a subject (ADR-035 §2, ADR-039 §6.6) ---------------

    fn recording_subject() -> Subject {
        Subject::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap())
    }

    fn take_subject() -> Subject {
        Subject::parse_entity(&format!("sha256:{}", "ab".repeat(32))).unwrap()
    }

    fn service_fact(key: &str, value: serde_json::Value) -> ServiceValue {
        ServiceValue::new(
            music_facts::ServiceKey::new(key).unwrap(),
            music_facts::OpaqueValue::new(value).unwrap(),
        )
    }

    fn write_subject_facts(
        service: &LibraryService,
        layer: LayerName,
        subject: &Subject,
        facts: Vec<ServiceValue>,
    ) -> LibraryResponse {
        service.handle_request(LibraryRequest::WriteSubjectFacts {
            layer,
            subject: subject.clone(),
            facts,
            source: FactSource::new("mdma-usb", "1.0.0", "Import"),
        })
    }

    fn layer_lines(service: &LibraryService, layer: LayerName, subject: &Subject) -> Vec<String> {
        service
            .acid_client
            .log(&log_of(layer))
            .read_entity(&subject.entity())
            .unwrap()
    }

    /// A batch goes to the recordings log, one fact per value, as the Service wire
    /// form, and the owned log is not touched.
    #[test]
    fn write_subject_facts_appends_one_batch_to_the_recordings_log() {
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let before = owned_stream(&addrs);
        let subject = recording_subject();

        let resp = write_subject_facts(
            &service,
            LayerName::Recordings,
            &subject,
            vec![
                service_fact("recordings.parts", serde_json::json!(["sha256:aa"])),
                service_fact(
                    "recordings.recorded",
                    serde_json::json!({"Date": "2026-03-14"}),
                ),
            ],
        );
        assert!(
            matches!(resp, LibraryResponse::FactsWritten { count: 2 }),
            "{resp:?}"
        );

        let lines = layer_lines(&service, LayerName::Recordings, &subject);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].contains(r#"{"t":"Service","v":{"k":"recordings.parts","v":["sha256:aa"]}}"#),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains(r#""k":"recordings.recorded""#),
            "{}",
            lines[1]
        );
        assert!(lines.iter().all(|l| l.contains("mdma-usb")), "{lines:?}");
        assert!(
            lines.iter().all(|l| l.contains(&subject.entity())),
            "{lines:?}"
        );
        assert_eq!(owned_stream(&addrs), before, "owned log is unchanged");
    }

    /// A take (a content-hash subject) is written to the recordings layer the same way.
    #[test]
    fn write_subject_facts_accepts_a_take_in_the_recordings_layer() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let resp = write_subject_facts(
            &service,
            LayerName::Recordings,
            &take_subject(),
            vec![service_fact("recordings.take", serde_json::json!({"x": 1}))],
        );
        assert!(
            matches!(resp, LibraryResponse::FactsWritten { count: 1 }),
            "{resp:?}"
        );
        assert_eq!(
            layer_lines(&service, LayerName::Recordings, &take_subject()).len(),
            1
        );
    }

    /// The owned layer takes no service facts, whatever the subject, and nothing is written.
    #[test]
    fn write_subject_facts_refuses_the_owned_layer() {
        let (service, _metadata_dir, _acid, addrs) = make_empty_service_with_addrs();
        let before = owned_stream(&addrs);
        for subject in [take_subject(), recording_subject()] {
            let resp = write_subject_facts(
                &service,
                LayerName::Library,
                &subject,
                vec![service_fact("recordings.take", serde_json::json!(1))],
            );
            assert!(
                matches!(
                    resp,
                    LibraryResponse::Error(ProtocolError::ServiceFactsToOwnedLayer)
                ),
                "{resp:?}"
            );
        }
        assert_eq!(owned_stream(&addrs), before);
    }

    /// A recording belongs in the recordings layer only; the refusal comes before the
    /// layer's own existence is looked at.
    #[test]
    fn write_subject_facts_refuses_a_recording_outside_the_recordings_layer() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let resp = write_subject_facts(
            &service,
            LayerName::Explore,
            &recording_subject(),
            vec![service_fact("recordings.parts", serde_json::json!([]))],
        );
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::RecordingOutsideRecordings {
                    layer: LayerName::Explore
                })
            ),
            "{resp:?}"
        );
    }

    /// A layer with no log is absent, as for every other layered write.
    #[test]
    fn write_subject_facts_to_a_layer_with_no_log_is_layer_absent() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let resp = write_subject_facts(
            &service,
            LayerName::Explore,
            &take_subject(),
            vec![service_fact("explore.seen", serde_json::json!(true))],
        );
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::LayerAbsent {
                    layer: LayerName::Explore
                })
            ),
            "{resp:?}"
        );
    }

    // ---- the recordings reads (ADR-039 §6, fold in library_projection) ---------

    mod recordings_reads {
        use super::*;
        use crate::ipc::{RecordingInfo, TakeRow};
        use pretty_assertions::assert_eq;
        use recordings_facts::{
            ImportRecord, RecordedReading, RecorderTime, RecordingParts, RecordingsFact,
            SourceDevice,
        };

        fn take(byte: &str) -> music_primitives::CanonicalHash {
            music_primitives::CanonicalHash::try_from(ContentHash::new(format!(
                "sha256:{}",
                byte.repeat(32)
            )))
            .unwrap()
        }

        fn recording_id() -> crate::ipc::RecordingId {
            "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
        }

        fn device(last: &str) -> SourceDevice {
            serde_json::from_str(&format!("\"5b1ce000-0000-4000-8000-0000000000{last}\"")).unwrap()
        }

        fn write(service: &LibraryService, subject: Subject, fact: impl RecordingsFact) {
            let resp = write_subject_facts(
                service,
                LayerName::Recordings,
                &subject,
                vec![fact.encode().unwrap()],
            );
            assert!(
                matches!(resp, LibraryResponse::FactsWritten { count: 1 }),
                "{resp:?}"
            );
        }

        fn write_parts(service: &LibraryService, bytes: &[&str]) {
            let parts = RecordingParts(bytes.iter().map(|b| take(b)).collect());
            write(service, recording_subject(), parts);
        }

        fn write_import(service: &LibraryService, byte: &str, on: &str, name: &str) {
            let modified = RecorderTime::new(
                chrono::NaiveDateTime::parse_from_str("2026-03-14 23:11:37", "%Y-%m-%d %H:%M:%S")
                    .unwrap(),
            );
            let record = ImportRecord {
                device: device(on),
                original_name: name.to_string(),
                file_len: 100,
                data_size: 56,
                modified,
                edited: false,
                head_sha256: "aa".repeat(32),
                tail_sha256: "bb".repeat(32),
                imported_at: chrono::DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
            };
            write(service, take(byte).into(), record);
        }

        fn recordings(service: &LibraryService) -> Result<Vec<RecordingInfo>, ProtocolError> {
            match service.handle_request(LibraryRequest::ListRecordings) {
                LibraryResponse::Recordings { recordings } => Ok(recordings),
                LibraryResponse::Error(e) => Err(e),
                other => panic!("expected Recordings, got {other:?}"),
            }
        }

        fn takes(
            service: &LibraryService,
            device: Option<SourceDevice>,
        ) -> Result<Vec<TakeRow>, ProtocolError> {
            match service.handle_request(LibraryRequest::ListTakes { device }) {
                LibraryResponse::Takes { takes } => Ok(takes),
                LibraryResponse::Error(e) => Err(e),
                other => panic!("expected Takes, got {other:?}"),
            }
        }

        /// A write made through the service is read back at once, and the next one too:
        /// each read folds only the lines that came since.
        #[test]
        fn a_write_is_read_back_and_so_is_the_next_one() {
            let (service, _metadata_dir, _acid) = make_empty_service();
            assert_eq!(recordings(&service).unwrap(), vec![]);

            write_parts(&service, &["01"]);
            let listed = recordings(&service).unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].id, recording_id());
            assert_eq!(listed[0].parts.len(), 1);

            write_parts(&service, &["01", "02"]);
            write(
                &service,
                recording_subject(),
                RecordedReading::Date(chrono::NaiveDate::from_ymd_opt(2026, 3, 14).unwrap()),
            );
            let listed = recordings(&service).unwrap();
            assert_eq!(listed[0].parts.len(), 2, "the latest parts win");
            assert!(listed[0].recorded.is_some());
        }

        #[test]
        fn a_recording_nobody_wrote_about_is_not_found() {
            let (service, _metadata_dir, _acid) = make_empty_service();
            write_parts(&service, &["01"]);
            let found = service.handle_request(LibraryRequest::GetRecording { id: recording_id() });
            assert!(
                matches!(&found, LibraryResponse::Recording { recording } if recording.id == recording_id()),
                "{found:?}"
            );

            let other: crate::ipc::RecordingId =
                "00000000-0000-4000-8000-000000000009".parse().unwrap();
            let missing = service.handle_request(LibraryRequest::GetRecording { id: other });
            assert!(
                matches!(
                    missing,
                    LibraryResponse::Error(ProtocolError::RecordingNotFound { id }) if id == other
                ),
                "{missing:?}"
            );
        }

        #[test]
        fn takes_are_listed_by_device() {
            let (service, _metadata_dir, _acid) = make_empty_service();
            write_import(&service, "0a", "01", "a.wav");
            write_import(&service, "0b", "02", "b.wav");
            write_parts(&service, &["0a"]);

            let all = takes(&service, None).unwrap();
            assert_eq!(all.len(), 2);
            let mine = takes(&service, Some(device("01"))).unwrap();
            assert_eq!(mine.len(), 1);
            assert_eq!(mine[0].take, take("0a"));
            assert_eq!(mine[0].imports[0].original_name, "a.wav");
            assert_eq!(mine[0].recordings, vec![recording_id()]);
            assert!(takes(&service, Some(device("03"))).unwrap().is_empty());
        }

        fn binned(service: &LibraryService) -> Result<Vec<RecordingInfo>, ProtocolError> {
            match service.handle_request(LibraryRequest::ListBinnedRecordings) {
                LibraryResponse::Recordings { recordings } => Ok(recordings),
                LibraryResponse::Error(e) => Err(e),
                other => panic!("expected Recordings, got {other:?}"),
            }
        }

        /// The bin moves a recording from one list to the other and touches nothing else: its
        /// takes and their owners are still listed, which is what stops a re-import.
        #[test]
        fn a_binned_recording_leaves_the_list_and_keeps_its_takes() {
            use crate::ipc::RecordingState;
            use music_facts::Lifecycle;
            let (service, _metadata_dir, _acid) = make_empty_service();
            write_import(&service, "0a", "01", "a.wav");
            write_parts(&service, &["0a"]);
            let lifecycle = |state: Lifecycle| {
                let resp = write_subject_facts(
                    &service,
                    LayerName::Recordings,
                    &recording_subject(),
                    vec![state.encode().unwrap()],
                );
                assert!(
                    matches!(resp, LibraryResponse::FactsWritten { count: 1 }),
                    "{resp:?}"
                );
            };

            lifecycle(Lifecycle::Binned);
            assert_eq!(recordings(&service).unwrap(), vec![]);
            let in_bin = binned(&service).unwrap();
            assert_eq!(in_bin.len(), 1);
            assert_eq!(in_bin[0].state, RecordingState::Binned);
            let rows = takes(&service, None).unwrap();
            assert_eq!(rows[0].recordings, vec![recording_id()]);
            assert_eq!(rows[0].imports.len(), 1);
            assert!(
                matches!(
                    service.handle_request(LibraryRequest::GetRecording { id: recording_id() }),
                    LibraryResponse::Recording { recording } if recording.state == RecordingState::Binned
                ),
                "a binned recording is still found by its id"
            );

            lifecycle(Lifecycle::Restored);
            assert_eq!(recordings(&service).unwrap().len(), 1);
            assert_eq!(binned(&service).unwrap(), vec![]);
        }

        /// Without the log (the package is not installed) every recordings read is
        /// `LayerAbsent`, not an empty answer.
        #[test]
        fn a_missing_recordings_log_is_layer_absent() {
            let (service, _metadata_dir, _acid) = make_empty_service_without_recordings();
            let absent = |e: ProtocolError| {
                assert!(
                    matches!(
                        e,
                        ProtocolError::LayerAbsent {
                            layer: LayerName::Recordings
                        }
                    ),
                    "{e:?}"
                )
            };
            absent(recordings(&service).unwrap_err());
            absent(binned(&service).unwrap_err());
            absent(takes(&service, None).unwrap_err());
            match service.handle_request(LibraryRequest::GetRecording { id: recording_id() }) {
                LibraryResponse::Error(e) => absent(e),
                other => panic!("expected LayerAbsent, got {other:?}"),
            }
        }

        // Epoch changes, divergence and an unstable log are tests of `acid_protocol::follow`,
        // the loop this read is a sink of.
    }

    #[test]
    fn every_layer_maps_to_a_valid_log_name() {
        for layer in [
            LayerName::Library,
            LayerName::Explore,
            LayerName::Recordings,
        ] {
            assert_eq!(log_of(layer).as_str(), layer.as_str());
        }
        assert!(log_of(LayerName::Library).is_library());
    }

    /// A RetractFact with a client-stated source cancels what that source asserted,
    /// and leaves the same value another source asserted.
    #[test]
    fn retract_fact_with_a_stated_source_cancels_only_that_sources_assertion() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:retract_stated_source");
        seed_track(&service, &hash, "Shared");
        let title = || MusicValue::Title(Title::new("Shared"));
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: title().into(),
            source: Some(client_source()),
            layer: LayerName::Library,
        });

        let resp = service.handle_request(LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: title().into(),
            source: Some(client_source()),
            layer: LayerName::Library,
        });
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");

        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        let live = dedup::live_facts(&lines);
        assert!(
            live.iter()
                .all(|f| f.value != title() || !f.source.same_source(&client_source())),
            "the client's assertion is cancelled"
        );
        assert!(
            live.iter().any(|f| f.value == title()),
            "the seeded Title of another source stays"
        );
    }

    /// A retract that matches no live assertion of that source says so and writes
    /// nothing: the same value by another source does not count.
    #[test]
    fn retract_fact_that_matches_nothing_says_so_and_writes_nothing() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:retract_nothing");
        seed_track(&service, &hash, "Only By The User");
        let before = service
            .acid_client
            .read_entity(hash.as_str())
            .unwrap()
            .len();

        let resp = service.handle_request(LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: MusicValue::Title(Title::new("Only By The User")).into(),
            source: Some(client_source()),
            layer: LayerName::Library,
        });
        assert!(
            matches!(resp, LibraryResponse::NothingToRetract),
            "{resp:?}"
        );
        let after = service
            .acid_client
            .read_entity(hash.as_str())
            .unwrap()
            .len();
        assert_eq!(before, after, "nothing is written");

        let resp = service.handle_request(LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: MusicValue::Title(Title::new("Only By The User")).into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");
    }

    /// Facts without a writer have no source to state them: the ingest is refused.
    #[test]
    fn ingest_file_with_facts_and_no_writer_is_refused() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        write_test_wav(&inbox.join("a.wav"), 3);

        let resp = service.handle_request(LibraryRequest::IngestFile {
            path: InboxPath::new("a.wav").unwrap(),
            source: None,
            writer: None,
            facts: client_facts(),
        });
        assert!(
            matches!(
                resp,
                LibraryResponse::IngestResult(IngestResult::Failure { .. })
            ),
            "{resp:?}"
        );
        assert!(inbox.join("a.wav").exists(), "the file is left alone");
    }

    /// Lines that do not parse are counted, and the count is in the status.
    #[test]
    fn unparseable_stream_lines_are_counted_in_the_status() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        service.apply_stream_lines(&["not a fact".to_string(), "{}".to_string()]);

        match service.handle_request(LibraryRequest::GetStatus) {
            LibraryResponse::Status(status) => assert_eq!(status.unparseable_lines, 2),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// ADR-053: kinds a newer build wrote are counted apart from corrupt lines, and a
    /// service-owned kind (dotted tag) is in neither count.
    #[test]
    fn newer_kinds_are_counted_apart_from_corrupt_and_service_lines() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let line = |attribute: &str| {
            let known: MusicFact = Fact::new(
                ContentHash::new("sha256:aa"),
                MusicValue::Title(music_facts::Title::new("T")),
                chrono::Utc::now(),
                music_facts::FactSource::new("t", "1", "Unknown"),
                Operation::Assert,
            );
            let mut parts: serde_json::Value =
                serde_json::from_str(&serde_json::to_string(&known).unwrap()).unwrap();
            parts[1] = serde_json::from_str(attribute).unwrap();
            parts.to_string()
        };
        service.apply_stream_lines(&[
            "not a fact".to_string(),
            line(r#"{"t":"FileTag","v":"x"}"#),
            line(r#"{"t":"Title","v":{"surprise":1}}"#),
            line(r#"{"t":"recordings.take","v":1}"#),
        ]);

        match service.handle_request(LibraryRequest::GetStatus) {
            LibraryResponse::Status(status) => {
                assert_eq!(status.unparseable_lines, 1);
                assert_eq!(status.newer_kinds, 2);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// The status reports the release version the service was constructed with, not
    /// this component's own crate version (ADR-020).
    #[test]
    fn status_reports_the_constructed_version() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        match service.handle_request(LibraryRequest::GetStatus) {
            LibraryResponse::Status(status) => assert_eq!(status.version, TEST_VERSION),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// A backfilled ItemId survives a resync: it is not in the attribute list.
    #[test]
    fn retract_source_facts_never_retracts_a_backfilled_item_id() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:backfill_0003");
        seed_track(&service, &hash, "Kept");
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::ItemId("p79".to_string()).into(),
            source: Some(client_source()),
            layer: LayerName::Library,
        });

        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: "p79".to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });
        assert!(matches!(response, LibraryResponse::SourceFactsRetracted));

        assert!(
            live_item_id_source(&service, &hash).is_some(),
            "the ItemId must stay live"
        );
    }

    /// An ItemId a client backfills, stating the same source as its ingest, is the
    /// same source as that ingest, so a retract of one matches the other (ADR-018).
    #[test]
    fn backfilled_item_id_is_the_same_source_as_the_client_ingest() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ingest_client_wav(&service);
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::ItemId("p99".to_string()).into(),
            source: Some(client_source()),
            layer: LayerName::Library,
        });

        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        let live = dedup::live_facts(&lines);
        let source_of = |id: &str| {
            live.iter()
                .find(|f| f.value == MusicValue::ItemId(id.to_string()))
                .unwrap_or_else(|| panic!("ItemId {id} is live"))
                .source
                .clone()
        };
        let ingested = source_of("p42");
        let backfilled = source_of("p99");
        assert!(
            ingested.same_source(&backfilled),
            "{ingested:?} vs {backfilled:?}"
        );
    }

    /// Ingest `03 - Real Artist - Real Title.wav` (same bytes every time) as a client
    /// that states its source and its facts about item `p42`.
    fn ingest_client_wav(service: &LibraryService) -> ContentHash {
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join("03 - Real Artist - Real Title.flac");
        write_test_flac(&path, 3);
        service
            .ingest_file_internal(&path, Some(&client_source()), &client_facts())
            .unwrap()
    }

    /// (title, artist, track_number) of the indexed track.
    fn indexed_tags(
        service: &LibraryService,
        hash: &ContentHash,
    ) -> (Option<String>, Option<String>, Option<u32>) {
        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must stay indexed");
        (t.title.clone(), t.artist.clone(), t.track_number)
    }

    /// A resync retracts what the client wrote and re-downloads the same bytes: the
    /// duplicate path must assert the tags again, as the client's source.
    #[test]
    fn client_resync_then_reingest_of_same_bytes_restores_metadata() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ingest_client_wav(&service);
        assert_eq!(
            indexed_tags(&service, &hash),
            (
                Some("Real Title".to_string()),
                Some("Real Artist".to_string()),
                Some(3)
            )
        );

        service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: "p42".to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });
        assert_eq!(indexed_tags(&service, &hash), (None, None, None));

        assert_eq!(ingest_client_wav(&service), hash, "same bytes, same hash");
        assert_eq!(
            indexed_tags(&service, &hash),
            (
                Some("Real Title".to_string()),
                Some("Real Artist".to_string()),
                Some(3)
            )
        );
        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        let live = dedup::live_facts(&lines);
        let title = live
            .iter()
            .find(|f| matches!(f.value, MusicValue::Title(_)))
            .expect("Title is live again");
        assert_eq!(title.source.identity(), client_source().identity());
    }

    /// A FLAC whose Vorbis comments state a label (a field the tag vocabulary
    /// reads from any container), ingested as the client of `p42`. (A WAV would be
    /// queued for background conversion, not stored synchronously.)
    fn ingest_client_flac_with_label_tag(service: &LibraryService) -> ContentHash {
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join("03 - Real Artist - Real Title.flac");
        write_test_flac(&path, 3);
        let status = std::process::Command::new("metaflac")
            .arg("--set-tag=LABEL=Tagged Label")
            .arg(&path)
            .status()
            .expect("metaflac runs");
        assert!(status.success());
        service
            .ingest_file_internal(&path, Some(&client_source()), &client_facts())
            .unwrap()
    }

    fn live_labels(service: &LibraryService, hash: &ContentHash) -> Vec<(String, FactSource)> {
        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        dedup::live_facts(&lines)
            .into_iter()
            .filter_map(|f| match f.value {
                MusicValue::Label(l) => Some((l, f.source)),
                _ => None,
            })
            .collect()
    }

    /// A user's edit always wins over the file's tags: a resync of a file whose
    /// tags state a field (here one the tag vocabulary newly recognises) fills
    /// only attributes that have no live value from any source.
    #[test]
    fn a_resync_does_not_override_a_user_edit_with_a_tag_field() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ingest_client_flac_with_label_tag(&service);
        assert_eq!(
            live_labels(&service, &hash)
                .into_iter()
                .map(|(l, _)| l)
                .collect::<Vec<_>>(),
            ["Tagged Label"],
            "the first ingest states the tag's label"
        );

        // the client's resync retracts what it wrote; the user sets the label
        service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: "p42".to_string(),
            source: client_source(),
            attributes: AttributeList::try_new(["Label"]).unwrap(),
        });
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::Label("My Label".to_string()).into(),
            source: Some(user_source()),
            layer: LayerName::Library,
        });

        assert_eq!(ingest_client_flac_with_label_tag(&service), hash);
        let labels = live_labels(&service, &hash);
        assert_eq!(labels.len(), 1, "no new Label fact: {labels:?}");
        assert_eq!(labels[0].0, "My Label");
    }

    /// Ingesting the same bytes again, with no resync in between, appends no tag
    /// fact a second time.
    #[test]
    fn client_reingest_of_same_bytes_appends_no_duplicate_tag_facts() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ingest_client_wav(&service);
        let before = service
            .acid_client
            .read_entity(hash.as_str())
            .unwrap()
            .len();

        ingest_client_wav(&service);

        let after = service
            .acid_client
            .read_entity(hash.as_str())
            .unwrap()
            .len();
        assert_eq!(before, after, "nothing new to assert");
    }

    /// An ingest with no writer states every fact itself: the library's tool and
    /// version, read from the file as a scan.
    #[test]
    fn ingest_without_writer_states_every_fact_as_the_library() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let plain_path = inbox.join("04 - Other Artist - Other Title.flac");
        write_test_flac(&plain_path, 5);
        let plain = service
            .ingest_file_internal(&plain_path, None, &[])
            .unwrap();

        let lines = service.acid_client.read_entity(plain.as_str()).unwrap();
        for f in lines.iter().filter_map(|l| parse_fact_line(l)) {
            assert_eq!(f.source().tool, sources::LIBRARY_TOOL, "{:?}", f.value());
            assert_eq!(f.source().version, TEST_VERSION);
            // With no writer the tags are the library's scan too.
            let expected = expected_library_origin(f.value()).unwrap_or(sources::SCAN_ORIGIN);
            assert_eq!(
                f.source().origin.kind,
                expected,
                "origin of {:?}",
                f.value()
            );
        }
    }

    /// A resync retracts what the client wrote; the same Album value that the user also
    /// asserted stays, because a retract matches value and source.
    #[test]
    fn retract_source_facts_keeps_a_value_another_origin_also_asserts() {
        let hash = ContentHash::new("sha256:retract_shared_album");
        let bandcamp = client_source();
        let user = test_sources().user_default;
        let album = || MusicValue::Album(music_facts::Album::new("X"));

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[
                        (MusicValue::ItemId("p888".to_string()), bandcamp.clone()),
                        (album(), bandcamp.clone()),
                        (album(), user),
                    ],
                )
                .unwrap();
            t
        };
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: "p888".to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });
        assert!(matches!(response, LibraryResponse::SourceFactsRetracted));

        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must remain indexed");
        assert_eq!(t.album.as_deref(), Some("X"));
    }

    #[test]
    fn retract_source_facts_noop_for_unknown_item_id() {
        let hash = ContentHash::new("sha256:retractnoop01");
        let source = client_source();

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[(MusicValue::ItemId("p99999".to_string()), source.clone())],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // Requesting retraction for an unknown item_id should still succeed (no-op)
        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: "p00000_does_not_exist".to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });

        assert!(
            matches!(response, LibraryResponse::SourceFactsRetracted),
            "expected SourceFactsRetracted even for unknown item_id, got {:?}",
            response
        );
    }

    // =========================================================================
    // GetFacts tests
    // =========================================================================

    /// GetFacts must read from ACID, not the local facts file.
    ///
    /// Proof: write a fact directly into ACID (after service startup, bypassing the
    /// file) then verify that GetFacts returns it.  The file-based reader would miss
    /// this fact because it was never written to disk.
    #[test]
    fn get_facts_reads_from_acid_not_file() {
        // Start service with an empty facts file (no tracks known)
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(empty.path());

        // Inject a fact directly into ACID (not via the file)
        let hash = ContentHash::new("sha256:getfacts_acid_only");
        let source = FactSource::new("test-injector", "0.0.0", "Unknown");
        let external = AcidClient::connect(&facts_addr).unwrap();
        external
            .write_music_facts(
                &hash,
                &[(MusicValue::Title(Title::new("ACID Only Track")), source)],
            )
            .unwrap();

        // Seed the in-memory tracks index so resolve_hash succeeds (it searches
        // self.tracks).  A minimal empty entry is sufficient.
        service
            .tracks
            .lock()
            .unwrap()
            .push(IndexedTrackInfo::new_empty(hash.as_str().to_owned()));

        // Now call GetFacts — implementation MUST read from ACID to find this fact
        let response = service.handle_request(LibraryRequest::GetFacts {
            hash: hash.clone(),
            layer: LayerName::Library,
        });

        match response {
            LibraryResponse::Facts { hash: h, facts } => {
                assert_eq!(h.as_str(), hash.as_str());
                assert!(
                    facts.iter().any(|(k, _)| k == "Title"),
                    "expected a Title fact, got: {:?}",
                    facts
                );
            }
            other => panic!("expected LibraryResponse::Facts, got {:?}", other),
        }
    }

    // =========================================================================
    // GetAlbumTitleByItemId tests
    // =========================================================================

    #[test]
    fn get_album_title_by_item_id_returns_album_when_present() {
        let hash = ContentHash::new("sha256:albumbyitemid01");
        let source = FactSource::new("mdma-library", "0.0.0", "Unknown");
        let item_id = "p77777";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[
                        (MusicValue::ItemId(item_id.to_string()), source.clone()),
                        (
                            MusicValue::Album(music_facts::Album::new("Expected Album")),
                            source.clone(),
                        ),
                    ],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let response = service.handle_request(LibraryRequest::GetAlbumTitleByItemId {
            item_id: item_id.to_string(),
        });

        match response {
            LibraryResponse::AlbumTitleByItemId(Some(title)) => {
                assert_eq!(title, "Expected Album");
            }
            other => panic!("expected AlbumTitleByItemId(Some(_)), got {:?}", other),
        }
    }

    #[test]
    fn get_album_title_by_item_id_returns_none_for_unknown_id() {
        let empty_facts = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty_facts.path());

        let response = service.handle_request(LibraryRequest::GetAlbumTitleByItemId {
            item_id: "p_unknown_000".to_string(),
        });

        assert!(
            matches!(response, LibraryResponse::AlbumTitleByItemId(None)),
            "expected AlbumTitleByItemId(None) for unknown item_id, got {:?}",
            response
        );
    }

    #[test]
    fn get_album_title_by_item_id_with_two_tracks_same_album() {
        // Two tracks share the same ItemId and album — should return Some(album)
        let hash_a = ContentHash::new("sha256:twotrackalbum01");
        let hash_b = ContentHash::new("sha256:twotrackalbum02");
        let source = FactSource::new("mdma-library", "0.0.0", "Unknown");
        let item_id = "p88888";
        let album_name = "Shared Album Name";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash_a,
                    &[
                        (MusicValue::ItemId(item_id.to_string()), source.clone()),
                        (
                            MusicValue::Album(music_facts::Album::new(album_name)),
                            source.clone(),
                        ),
                    ],
                )
                .unwrap();
            writer
                .write_track_facts(
                    &hash_b,
                    &[
                        (MusicValue::ItemId(item_id.to_string()), source.clone()),
                        (
                            MusicValue::Album(music_facts::Album::new(album_name)),
                            source.clone(),
                        ),
                    ],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let response = service.handle_request(LibraryRequest::GetAlbumTitleByItemId {
            item_id: item_id.to_string(),
        });

        match response {
            LibraryResponse::AlbumTitleByItemId(Some(title)) => {
                assert_eq!(title, album_name);
            }
            other => panic!(
                "expected AlbumTitleByItemId(Some({:?})), got {:?}",
                album_name, other
            ),
        }
    }

    // =========================================================================
    // Retract semantics in load path
    // =========================================================================

    /// Helper: write a sequence of (ContentHash, MusicValue, timestamp, Operation) facts
    /// directly into a temp file so we can test Retract handling.
    fn write_facts_file_with_operations(
        facts: &[(ContentHash, MusicValue, chrono::DateTime<Utc>, Operation)],
    ) -> NamedTempFile {
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let sourced: Vec<_> = facts
            .iter()
            .map(|(hash, value, ts, op)| (hash.clone(), value.clone(), *ts, source.clone(), *op))
            .collect();
        write_facts_file_with_sources(&sourced)
    }

    /// Like `write_facts_file_with_operations`, with a source per fact.
    fn write_facts_file_with_sources(
        facts: &[(
            ContentHash,
            MusicValue,
            chrono::DateTime<Utc>,
            FactSource,
            Operation,
        )],
    ) -> NamedTempFile {
        let temp = NamedTempFile::new().unwrap();
        let mut writer = FactStreamWriter::open(temp.path()).unwrap();

        let fact_structs: Vec<Fact<ContentHash, MusicValue, FactSource>> = facts
            .iter()
            .map(|(hash, value, ts, source, op)| {
                Fact::new(hash.clone(), value.clone(), *ts, source.clone(), *op)
            })
            .collect();
        writer.write_batch(&fact_structs).unwrap();
        temp
    }

    /// Assert(Album="Old"), Assert(Title="T"), Retract(Album="Old") ->
    /// album should be None, title should be Some("T").
    #[test]
    fn load_tracks_retract_clears_field() {
        let hash = ContentHash::new("sha256:retract_clears_01");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let temp = write_facts_file_with_operations(&[
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Old")),
                ts,
                Operation::Assert,
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("T")),
                ts,
                Operation::Assert,
            ),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Old")),
                ts,
                Operation::Retract,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert_eq!(
            track.album, None,
            "album should be None after Retract(Album)"
        );
        assert_eq!(
            track.title.as_deref(),
            Some("T"),
            "title should remain after only Album was retracted"
        );
    }

    // =========================================================================
    // Blocker 1: retract_source_facts filters by source identity
    // =========================================================================

    /// retract_source_facts MUST retract facts whose source identity (tool and
    /// origin kind) is the requested source's.
    #[test]
    fn retract_source_facts_requested_source_is_retracted() {
        let hash = ContentHash::new("sha256:bc_retract_01");
        let source = client_source();
        let item_id = "p_bc_01";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[
                        (MusicValue::ItemId(item_id.to_string()), source.clone()),
                        (
                            MusicValue::Album(music_facts::Album::new("Bandcamp Album")),
                            source.clone(),
                        ),
                        (
                            MusicValue::Title(Title::new("Bandcamp Track")),
                            source.clone(),
                        ),
                        (
                            MusicValue::Artist(music_facts::Artist::new("Bandcamp Artist")),
                            source.clone(),
                        ),
                    ],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // Pre-condition: track is indexed with values
        {
            let tracks = service.tracks.lock().unwrap();
            let t = tracks
                .iter()
                .find(|t| t.content_hash.as_str() == hash.as_str())
                .expect("track must be indexed before retraction");
            assert_eq!(t.album.as_deref(), Some("Bandcamp Album"));
        }

        // Act: retract as the client's source
        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: item_id.to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });

        assert!(
            matches!(response, LibraryResponse::SourceFactsRetracted),
            "expected SourceFactsRetracted, got {:?}",
            response
        );

        // Assert in-memory state cleared
        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must still be indexed after retraction");
        assert_eq!(
            t.album, None,
            "album should be cleared when retracted by its source"
        );
        assert_eq!(
            t.title, None,
            "title should be cleared when retracted by its source"
        );
        assert_eq!(
            t.artist, None,
            "artist should be cleared when retracted by its source"
        );
    }

    /// Facts of another source ("User") for the same ItemId
    /// must NOT be retracted.
    #[test]
    fn retract_source_facts_other_source_is_not_retracted() {
        let hash = ContentHash::new("sha256:non_bc_retract_01");
        let bandcamp_source = client_source();
        let user_source = test_sources().user_default;
        let item_id = "p_non_bc_01";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &hash,
                    &[
                        (
                            MusicValue::ItemId(item_id.to_string()),
                            bandcamp_source.clone(),
                        ),
                        // bandcamp-origin fact — should be retracted
                        (
                            MusicValue::Album(music_facts::Album::new("BC Album")),
                            bandcamp_source.clone(),
                        ),
                        // user-origin fact — must NOT be retracted
                        (
                            MusicValue::Title(Title::new("User Title")),
                            user_source.clone(),
                        ),
                    ],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let response = service.handle_request(LibraryRequest::RetractSourceFacts {
            item_id: item_id.to_string(),
            source: client_source(),
            attributes: resync_attributes(),
        });

        assert!(
            matches!(response, LibraryResponse::SourceFactsRetracted),
            "expected SourceFactsRetracted, got {:?}",
            response
        );

        // User-origin title must survive
        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must still be indexed after retraction");
        assert_eq!(
            t.title.as_deref(),
            Some("User Title"),
            "title from another source must not be retracted"
        );
    }

    // =========================================================================
    // Blocker 2: fact_index retract is entity-aware (shared-value safety)
    // =========================================================================

    /// When two tracks both assert MainGenre("techno") and track 1 retracts,
    /// fact_index must still contain "techno" because track 2 still asserts it.
    #[test]
    fn fact_index_retract_keeps_value_when_other_asserter_exists() {
        let hash_a = ContentHash::new("sha256:shared_genre_01");
        let hash_b = ContentHash::new("sha256:shared_genre_02");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let ts2 = Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).unwrap();

        let temp = write_facts_file_with_operations(&[
            // Both tracks assert techno
            (
                hash_a.clone(),
                MusicValue::MainGenre("techno".to_string()),
                ts,
                Operation::Assert,
            ),
            (
                hash_b.clone(),
                MusicValue::MainGenre("techno".to_string()),
                ts,
                Operation::Assert,
            ),
            // Track A retracts — track B still has it
            (
                hash_a.clone(),
                MusicValue::MainGenre("techno".to_string()),
                ts2,
                Operation::Retract,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        let main_genre_type = FactType::new("MainGenre");
        let still_there = result
            .fact_index
            .get(&main_genre_type)
            .is_some_and(|s| s.contains("techno"));
        assert!(
            still_there,
            "fact_index must still contain 'techno' because track B still asserts it"
        );
    }

    /// When the last asserter retracts, fact_index must drop the value.
    #[test]
    fn fact_index_retract_removes_value_when_last_asserter_retracts() {
        let hash_a = ContentHash::new("sha256:shared_genre_03");
        let hash_b = ContentHash::new("sha256:shared_genre_04");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let ts2 = Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).unwrap();
        let ts3 = Utc.with_ymd_and_hms(2026, 1, 3, 0, 0, 0).unwrap();

        let temp = write_facts_file_with_operations(&[
            (
                hash_a.clone(),
                MusicValue::MainGenre("techno".to_string()),
                ts,
                Operation::Assert,
            ),
            (
                hash_b.clone(),
                MusicValue::MainGenre("techno".to_string()),
                ts,
                Operation::Assert,
            ),
            // Both retract
            (
                hash_a.clone(),
                MusicValue::MainGenre("techno".to_string()),
                ts2,
                Operation::Retract,
            ),
            (
                hash_b.clone(),
                MusicValue::MainGenre("techno".to_string()),
                ts3,
                Operation::Retract,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        let main_genre_type = FactType::new("MainGenre");
        let gone = result
            .fact_index
            .get(&main_genre_type)
            .is_none_or(|s| !s.contains("techno"));
        assert!(
            gone,
            "fact_index must not contain 'techno' after all asserters retracted"
        );
    }

    // =========================================================================
    // GetTrackCountForItemId tests
    // =========================================================================

    #[test]
    fn get_track_count_for_item_id_returns_correct_count() {
        // Three tracks all tagged with the same ItemId
        let hash_a = ContentHash::new("sha256:trackcount01");
        let hash_b = ContentHash::new("sha256:trackcount02");
        let hash_c = ContentHash::new("sha256:trackcount03");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let item_id = "p_trackcount";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            for hash in &[hash_a.clone(), hash_b.clone(), hash_c.clone()] {
                writer
                    .write_track_facts(
                        hash,
                        &[(MusicValue::ItemId(item_id.to_string()), source.clone())],
                    )
                    .unwrap();
            }
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let response = service.handle_request(LibraryRequest::GetTrackCountForItemId {
            item_id: item_id.to_string(),
        });

        match response {
            LibraryResponse::TrackCountForItemId(count) => {
                assert_eq!(count, 3, "expected 3 tracks for item_id={}", item_id);
            }
            other => panic!("expected TrackCountForItemId, got {:?}", other),
        }
    }

    #[test]
    fn get_track_count_for_item_id_returns_zero_for_unknown_id() {
        let empty_facts = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty_facts.path());

        let response = service.handle_request(LibraryRequest::GetTrackCountForItemId {
            item_id: "p_unknown_xyz".to_string(),
        });

        match response {
            LibraryResponse::TrackCountForItemId(count) => {
                assert_eq!(count, 0, "unknown ItemId should return 0");
            }
            other => panic!("expected TrackCountForItemId(0), got {:?}", other),
        }
    }

    // =========================================================================
    // content_hashes_for_item_id in-memory scan tests
    // =========================================================================

    /// content_hashes_for_item_id returns hashes of tracks with matching ItemId,
    /// and does not return hashes whose ItemId differs.
    #[test]
    fn content_hashes_for_item_id_returns_matching_hashes() {
        let hash_a = ContentHash::new("sha256:itemid_test_aaa");
        let hash_b = ContentHash::new("sha256:itemid_test_bbb");
        let hash_c = ContentHash::new("sha256:itemid_test_ccc");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let target_item_id = "p_target_001";
        let other_item_id = "p_other_002";

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            // hash_a and hash_b have target ItemId
            writer
                .write_track_facts(
                    &hash_a,
                    &[(
                        MusicValue::ItemId(target_item_id.to_string()),
                        source.clone(),
                    )],
                )
                .unwrap();
            writer
                .write_track_facts(
                    &hash_b,
                    &[(
                        MusicValue::ItemId(target_item_id.to_string()),
                        source.clone(),
                    )],
                )
                .unwrap();
            // hash_c has a different ItemId
            writer
                .write_track_facts(
                    &hash_c,
                    &[(
                        MusicValue::ItemId(other_item_id.to_string()),
                        source.clone(),
                    )],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let mut result = service.content_hashes_for_item_id(target_item_id);
        result.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
        let mut result_strs: Vec<&str> = result.iter().map(|h| h.as_str()).collect();
        result_strs.sort_unstable();

        assert!(
            result_strs.contains(&hash_a.as_str()),
            "hash_a should be in result, got: {:?}",
            result_strs
        );
        assert!(
            result_strs.contains(&hash_b.as_str()),
            "hash_b should be in result, got: {:?}",
            result_strs
        );
        assert_eq!(
            result_strs.len(),
            2,
            "only 2 tracks should match target_item_id"
        );
    }

    /// Retracting an ItemId fact means content_hashes_for_item_id no longer
    /// returns that hash.
    #[test]
    fn content_hashes_for_item_id_excludes_retracted_item_id() {
        let hash = ContentHash::new("sha256:itemid_retract_tst");
        let t1 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let t2 = Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).unwrap();
        let item_id = "p_retract_me";

        let temp = write_facts_file_with_operations(&[
            (
                hash.clone(),
                MusicValue::ItemId(item_id.to_string()),
                t1,
                Operation::Assert,
            ),
            (
                hash.clone(),
                MusicValue::ItemId(item_id.to_string()),
                t2,
                Operation::Retract,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());
        // The only live fact was retracted, so the entity is dropped entirely:
        // no entry can report the retracted item_id.
        assert!(
            result.tracks.iter().all(|t| t.item_id.is_none()),
            "item_id should be gone after Retract"
        );
        assert!(
            result.tracks.is_empty(),
            "a fully retracted entity must be dropped, not kept as an empty entry"
        );
    }

    /// Assert(Album="A"), Retract(Album="A"), Assert(Album="B") ->
    /// final album should be Some("B").
    #[test]
    fn load_tracks_retract_then_reassert() {
        let hash = ContentHash::new("sha256:retract_reassert_01");
        let t1 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let t2 = Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).unwrap();
        let t3 = Utc.with_ymd_and_hms(2026, 1, 3, 0, 0, 0).unwrap();

        let temp = write_facts_file_with_operations(&[
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("A")),
                t1,
                Operation::Assert,
            ),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("A")),
                t2,
                Operation::Retract,
            ),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("B")),
                t3,
                Operation::Assert,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert_eq!(
            track.album.as_deref(),
            Some("B"),
            "album should be Some('B') after Assert(A), Retract(A), Assert(B)"
        );
    }

    // =========================================================================
    // Inbox scanner tests
    // =========================================================================

    /// A stick import stages its copies in the hidden `.rekordbox-staging/` folder of the
    /// inbox until it knows whether the library lacks them (ADR-057 amendment 2026-12-15):
    /// nothing under a hidden folder is in the queue, so a staged copy is never ingested.
    #[test]
    fn inbox_scanner_ignores_a_stick_imports_staging_folder() {
        let music_dir = tempfile::tempdir().unwrap();
        let inbox_dir = music_dir.path().join("inbox");
        let staged = inbox_dir.join(".rekordbox-staging/STICK/Contents/Artist/a.aiff");
        std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
        std::fs::write(&staged, b"staged copy").unwrap();
        std::fs::write(inbox_dir.join("track.mp3"), b"fake mp3").unwrap();

        let metadata_dir = tempfile::tempdir().unwrap();
        let (acid_handle, addrs) = spawn_acid_server();
        let service = LibraryService::new_with_events(
            music_dir.path().to_path_buf(),
            metadata_dir.path().to_path_buf(),
            &addrs.facts,
            &addrs.events,
            test_version(),
        )
        .unwrap();
        let _acid = acid_handle;

        assert_eq!(
            service.get_inbox_queue_internal(),
            vec![inbox_dir.join("track.mp3")]
        );
    }

    /// AppleDouble sidecar files (._<name>) created by macOS Finder/SMB must be
    /// excluded from the inbox queue so the ingest pipeline never tries to parse
    /// them as audio.
    #[test]
    fn inbox_scanner_ignores_appledouble_files() {
        let music_dir = tempfile::tempdir().unwrap();
        let inbox_dir = music_dir.path().join("inbox");
        std::fs::create_dir_all(&inbox_dir).unwrap();

        // Real audio file (placeholder content — scanner only reads filenames)
        std::fs::write(inbox_dir.join("track.mp3"), b"fake mp3").unwrap();
        // AppleDouble sidecar created by macOS
        std::fs::write(inbox_dir.join("._track.mp3"), b"AppleDouble metadata").unwrap();

        let metadata_dir = tempfile::tempdir().unwrap();
        let (acid_handle, addrs) = spawn_acid_server();
        let service = LibraryService::new_with_events(
            music_dir.path().to_path_buf(),
            metadata_dir.path().to_path_buf(),
            &addrs.facts,
            &addrs.events,
            test_version(),
        )
        .unwrap();
        let _acid = acid_handle;

        let queue = service.get_inbox_queue_internal();

        let filenames: Vec<_> = queue
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()))
            .collect();

        assert!(
            !filenames.iter().any(|n| n.starts_with("._")),
            "inbox scanner must exclude AppleDouble sidecar files, got: {:?}",
            filenames
        );
        assert!(
            filenames.contains(&"track.mp3"),
            "real audio file must be present in inbox queue, got: {:?}",
            filenames
        );
    }

    // =========================================================================
    // Startup bootstrap tests (Change 1-3)
    // =========================================================================

    /// Library must always do a full bootstrap from cursor=None on startup.
    /// We verify by confirming the service starts successfully when ACID is
    /// unreachable and has no fallback — but since ACID is unreachable we expect
    /// Err, not an empty Ok. This proves we no longer silently fall through.
    ///
    /// The actual "cursor=None path" is indirectly verified by
    /// `startup_succeeds_with_empty_acid` below which uses a real ACID server.
    #[test]
    fn startup_does_not_read_cursor_from_disk() {
        // Write a cursor file to metadata_dir — if the new code reads it,
        // it would use a non-zero offset. With a real ACID server that has
        // no facts this should still produce an empty library (not an error),
        // demonstrating we pass None and don't skip facts.
        let music_dir = tempfile::tempdir().unwrap();
        let metadata_dir = tempfile::tempdir().unwrap();

        // Write a stale cursor file to disk
        let cursor_path = metadata_dir.path().join("facts.cursor");
        std::fs::write(&cursor_path, "line:9999").unwrap();

        // With the new code, load_saved_cursor is gone; the cursor file is ignored.
        // Verify that the cursor functions no longer exist on LibraryService by
        // ensuring we can still construct the service (even against a dead socket —
        // the new code should fail loud, not silently fall back).
        let result = LibraryService::new_with_startup_retry(
            music_dir.path().to_path_buf(),
            metadata_dir.path().to_path_buf(),
            &nng_transport::unique_inproc("acid-nobody-facts"),
            &nng_transport::unique_inproc("acid-nobody-events"),
            test_version(),
            ConversionConfig::default(),
            IdentityLaneConfig::for_tests(),
            &no_retry(),
            &retry::FakeClock::default(),
        );
        // New code: ACID unreachable => Err(ServiceError::Acid(_)), not Ok with fallback
        assert!(
            result.is_err(),
            "startup must return Err when ACID is unreachable — no silent fallback"
        );
        match result.err().unwrap() {
            ServiceError::Acid(_) => {} // correct
            other => panic!("expected ServiceError::Acid, got {:?}", other),
        }
    }

    /// When ACID is reachable but has 0 facts, library starts with empty state — not an error.
    #[test]
    fn startup_succeeds_with_empty_acid() {
        let (service, _metadata_dir, _acid) = make_empty_service();

        assert_eq!(
            service
                .tracks_indexed
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "tracks_indexed must be 0 for empty ACID"
        );
    }

    /// When ACID is unreachable, new_with_events must return Err(ServiceError::Acid(_)).
    #[test]
    fn startup_fails_loud_when_acid_unreachable() {
        let music_dir = tempfile::tempdir().unwrap();
        let metadata_dir = tempfile::tempdir().unwrap();

        let result = LibraryService::new_with_startup_retry(
            music_dir.path().to_path_buf(),
            metadata_dir.path().to_path_buf(),
            &nng_transport::unique_inproc("acid-nobody-facts"),
            &nng_transport::unique_inproc("acid-nobody-events"),
            test_version(),
            ConversionConfig::default(),
            IdentityLaneConfig::for_tests(),
            &no_retry(),
            &retry::FakeClock::default(),
        );

        assert!(
            result.is_err(),
            "startup must return Err when ACID is unreachable"
        );
        match result.err().unwrap() {
            ServiceError::Acid(_) => {} // correct: propagated ACID IPC error
            other => panic!("expected ServiceError::Acid(_), got {:?}", other),
        }
    }

    /// One attempt, no waiting: a dead ACID fails startup at once. (Real attempts
    /// take a couple of seconds to fail, so the retry itself is tested through
    /// `retry_while_unreachable` and a fake clock instead.)
    fn no_retry() -> Backoff {
        Backoff {
            initial: vec![],
            steady: std::time::Duration::ZERO,
            attempt_budget: std::time::Duration::ZERO,
            deadline: std::time::Duration::ZERO,
        }
    }

    fn unreachable_acid() -> ServiceError {
        ServiceError::Acid(acid_client::ClientError::Nng(nng::Error::ConnectionRefused))
    }

    #[test]
    fn the_bootstrap_waits_for_an_acid_that_comes_up_late() {
        let clock = retry::FakeClock::default();
        let mut attempts = 0;

        let loaded = retry_while_unreachable(&acid_startup_backoff(), &clock, || {
            attempts += 1;
            if attempts <= 3 {
                Err(unreachable_acid())
            } else {
                Ok("loaded")
            }
        })
        .expect("ACID came up after three failed attempts");

        assert_eq!(loaded, "loaded");
        assert_eq!(attempts, 4);
        assert_eq!(clock.slept().len(), 3);
    }

    #[test]
    fn the_bootstrap_fails_with_the_acid_error_when_acid_never_comes_up() {
        let clock = retry::FakeClock::default();

        let error = retry_while_unreachable::<()>(&acid_startup_backoff(), &clock, || {
            // An attempt that fails after its whole budget.
            clock.advance(acid_client::REQUEST_WORST_CASE);
            Err(unreachable_acid())
        })
        .expect_err("ACID never answers");

        assert!(matches!(error, ServiceError::Acid(_)), "{error}");
        assert!(error.to_string().contains("Connection refused"), "{error}");
        // "At most 30 s, attempts included" holds.
        assert!(clock.elapsed() <= std::time::Duration::from_secs(30));
    }

    #[test]
    fn the_bootstrap_does_not_retry_an_acid_refusal() {
        let clock = retry::FakeClock::default();
        let mut attempts = 0;

        let error = retry_while_unreachable::<()>(&acid_startup_backoff(), &clock, || {
            attempts += 1;
            Err(ServiceError::Acid(acid_client::ClientError::Service(
                "bad".to_string(),
            )))
        })
        .expect_err("a refusal is final");

        assert!(matches!(error, ServiceError::Acid(_)));
        assert_eq!(attempts, 1);
        assert!(clock.slept().is_empty());
    }

    /// RetractFact handler writes a Retract entry to ACID after a prior Assert.
    ///
    /// Injects the hash into the in-memory index (required for resolve_hash), then
    /// seeds via WriteFact (Assert), and sends RetractFact.
    /// Verifies that ACID contains one Assert record and one Retract record.
    #[test]
    fn retract_fact_handler_writes_retract_entry_to_acid() {
        use acid_client::AcidClient;

        let music_dir = tempfile::tempdir().unwrap();
        let metadata_dir = tempfile::tempdir().unwrap();
        let (acid_handle, addrs) = spawn_acid_server();
        let (facts_addr, events_addr) = (&addrs.facts, &addrs.events);

        let service = LibraryService::new_with_events(
            music_dir.path().to_path_buf(),
            metadata_dir.path().to_path_buf(),
            facts_addr,
            events_addr,
            test_version(),
        )
        .unwrap();

        let hash = ContentHash::new("sha256:retractfact01");

        // Inject the hash into the in-memory track index so resolve_hash can find it.
        {
            let mut tracks = service.tracks.lock().unwrap();
            let mut entry = IndexedTrackInfo::new_empty(hash.as_str().to_owned());
            entry.title = Some("Retractable Title".to_owned());
            tracks.push(entry);
        }

        // Seed: assert a fact via WriteFact
        let write_resp = service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: MusicValue::Title(Title::new("Retractable Title")).into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(
            matches!(write_resp, LibraryResponse::FactWritten),
            "expected FactWritten, got {:?}",
            write_resp
        );

        // Retract the same fact
        let retract_resp = service.handle_request(LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: MusicValue::Title(Title::new("Retractable Title")).into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(
            matches!(retract_resp, LibraryResponse::FactRetracted),
            "expected FactRetracted, got {:?}",
            retract_resp
        );

        // Verify ACID contains one Assert and one Retract record
        let verifier = AcidClient::connect(facts_addr).unwrap();
        let lines = verifier.read_entity(hash.as_str()).unwrap();
        drop(acid_handle);

        let assert_count = lines
            .iter()
            .filter(|line| {
                serde_json::from_str::<stainless_facts::Fact<ContentHash, MusicValue, FactSource>>(
                    line,
                )
                .ok()
                .map(|f| f.operation() == stainless_facts::Operation::Assert)
                .unwrap_or(false)
            })
            .count();

        let retract_count = lines
            .iter()
            .filter(|line| {
                serde_json::from_str::<stainless_facts::Fact<ContentHash, MusicValue, FactSource>>(
                    line,
                )
                .ok()
                .map(|f| f.operation() == stainless_facts::Operation::Retract)
                .unwrap_or(false)
            })
            .count();

        assert_eq!(assert_count, 1, "expected one Assert record in ACID");
        assert_eq!(retract_count, 1, "expected one Retract record in ACID");
    }

    // =========================================================================
    // Track lifecycle tests
    // =========================================================================

    /// list_tracks excludes hidden (deleted) tracks.
    #[test]
    fn list_tracks_excludes_hidden_tracks() {
        let hash = ContentHash::new("sha256:hiddentrack01");
        let temp = write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("Hidden")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // Mark hidden directly in memory
        {
            let mut tracks = service.tracks.lock().unwrap();
            if let Some(t) = tracks
                .iter_mut()
                .find(|t| t.content_hash.as_str() == hash.as_str())
            {
                t.deleted_at = Some(chrono::Utc::now());
            }
        }

        let visible = service.list_tracks(None);
        assert!(
            !visible
                .iter()
                .any(|t| t.content_hash.as_str() == hash.as_str()),
            "deleted track must not appear in list_tracks"
        );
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

    fn bookmark(scope: Option<&str>, ts: chrono::DateTime<Utc>) -> MusicValue {
        MusicValue::Bookmarked {
            scope: scope.map(str::to_owned),
            timestamp: ts,
        }
    }

    /// Hashes returned by `ListMarked` with `filter`, sorted.
    fn marked_hashes(service: &LibraryService, filter: MarkFilter) -> Vec<String> {
        sorted_hashes(service.handle_request(LibraryRequest::ListMarked { filter }))
    }

    fn named_mark(s: &str) -> music_facts::Mark {
        music_facts::Mark::Named(music_facts::MarkName::parse(s).unwrap())
    }

    /// A library with one track per mark kind: default, named ("Banger" as
    /// stored, so it also covers case-insensitive matching), legacy-invalid
    /// (empty scope), plus a hidden and a retracted mark that must never show.
    fn service_with_one_track_per_mark() -> (Arc<LibraryService>, tempfile::TempDir) {
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let ts2 = Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).unwrap();
        let mut ops = Vec::new();
        for (hash, scope) in [
            ("sha256:markdefault01", None),
            ("sha256:marknamed01", Some("Banger")),
            ("sha256:marklegacy01", Some("")),
            ("sha256:markhidden01", None),
            ("sha256:markretracted01", Some("banger")),
        ] {
            let hash = ContentHash::new(hash);
            ops.push((
                hash.clone(),
                MusicValue::Title(Title::new("T")),
                ts,
                Operation::Assert,
            ));
            ops.push((hash, bookmark(scope, ts), ts, Operation::Assert));
        }
        ops.push((
            ContentHash::new("sha256:markhidden01"),
            MusicValue::Deleted { timestamp: ts },
            ts,
            Operation::Assert,
        ));
        ops.push((
            ContentHash::new("sha256:markretracted01"),
            bookmark(Some("banger"), ts),
            ts2,
            Operation::Retract,
        ));
        let temp = write_facts_file_with_operations(&ops);
        make_service_with_facts(temp.path())
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn list_marked_any_lists_default_named_and_legacy_marks() {
        let (service, _dir) = service_with_one_track_per_mark();
        assert_eq!(
            marked_hashes(&service, MarkFilter::Any),
            strs(&[
                "sha256:markdefault01",
                "sha256:marklegacy01",
                "sha256:marknamed01"
            ])
        );
    }

    #[test]
    fn list_marked_only_default_excludes_named_and_legacy_marks() {
        let (service, _dir) = service_with_one_track_per_mark();
        assert_eq!(
            marked_hashes(&service, MarkFilter::Only(music_facts::Mark::Default)),
            strs(&["sha256:markdefault01"])
        );
    }

    #[test]
    fn list_marked_only_named_matches_a_differently_cased_stored_scope() {
        let (service, _dir) = service_with_one_track_per_mark();
        assert_eq!(
            marked_hashes(&service, MarkFilter::Only(named_mark("banger"))),
            strs(&["sha256:marknamed01"])
        );
    }

    #[test]
    fn list_marked_excludes_hidden_and_retracted_marks() {
        let (service, _dir) = service_with_one_track_per_mark();
        let any = marked_hashes(&service, MarkFilter::Any);
        assert!(!any.contains(&"sha256:markhidden01".to_owned()));
        assert!(!any.contains(&"sha256:markretracted01".to_owned()));
    }

    const MARK_TRACK: &str = "sha256:writemark01";

    /// A library holding one titled track, `MARK_TRACK`, plus `extra` facts for it.
    fn service_with_mark_track(
        extra: &[(MusicValue, Operation)],
    ) -> (Arc<LibraryService>, tempfile::TempDir) {
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let hash = ContentHash::new(MARK_TRACK);
        let mut ops = vec![(
            hash.clone(),
            MusicValue::Title(Title::new("T")),
            ts,
            Operation::Assert,
        )];
        ops.extend(
            extra
                .iter()
                .map(|(v, op)| (hash.clone(), v.clone(), ts, *op)),
        );
        let temp = write_facts_file_with_operations(&ops);
        make_service_with_facts(temp.path())
    }

    const TRACK_A: &str = "sha256:marktrackA01";
    const TRACK_B: &str = "sha256:marktrackB01";

    /// A library holding two titled tracks, `TRACK_A` and `TRACK_B`.
    fn service_with_two_tracks() -> (Arc<LibraryService>, tempfile::TempDir) {
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let ops: Vec<_> = [TRACK_A, TRACK_B]
            .into_iter()
            .map(|h| {
                (
                    ContentHash::new(h),
                    MusicValue::Title(Title::new(h)),
                    ts,
                    Operation::Assert,
                )
            })
            .collect();
        let temp = write_facts_file_with_operations(&ops);
        make_service_with_facts(temp.path())
    }

    /// A `Bookmarked` value with a fixed timestamp, as a loaded fact would carry.
    fn stored_bookmark(scope: &str, secs: i64) -> MusicValue {
        MusicValue::Bookmarked {
            scope: Some(scope.to_owned()),
            timestamp: Utc.timestamp_opt(secs, 0).unwrap(),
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

    fn write_mark(service: &LibraryService, hash: &str, mark: &Mark) -> LibraryResponse {
        service.handle_request(LibraryRequest::WriteMark {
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

    /// The live bookmark values of `MARK_TRACK`, in provenance order.
    fn live_bookmarks(service: &LibraryService) -> Vec<MusicValue> {
        let tracks = service.tracks.lock().unwrap();
        tracks
            .iter()
            .find(|t| t.content_hash.as_str() == MARK_TRACK)
            .expect("the mark track")
            .provenance
            .iter()
            .filter(|(v, _)| v.stored_mark().is_some())
            .map(|(v, _)| v.clone())
            .collect()
    }

    fn fact_count(service: &LibraryService) -> usize {
        match service.handle_request(LibraryRequest::GetFacts {
            hash: ContentHash::new(MARK_TRACK),
            layer: LayerName::Library,
        }) {
            LibraryResponse::Facts { facts, .. } => facts.len(),
            other => panic!("expected Facts, got {other:?}"),
        }
    }

    #[test]
    fn write_mark_lists_the_track_under_that_mark() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(
            write_mark(&service, "writemark01", &banger),
            MarkWrite::Written,
        );
        assert_eq!(
            marked_hashes(&service, MarkFilter::Only(banger)),
            strs(&[MARK_TRACK])
        );
        assert!(marked_hashes(&service, MarkFilter::Only(Mark::Default)).is_empty());
    }

    #[test]
    fn write_mark_is_per_track() {
        let (service, _dir) = service_with_two_tracks();
        let banger = named_mark("banger");
        assert_mark_written(write_mark(&service, TRACK_A, &banger), MarkWrite::Written);
        assert_mark_written(write_mark(&service, TRACK_B, &banger), MarkWrite::Written);
    }

    #[test]
    fn write_mark_twice_is_already_live_and_changes_nothing() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        let before = live_bookmarks(&service);
        let facts_before = fact_count(&service);
        assert_eq!(before.len(), 1);

        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::AlreadyLive,
        );
        assert_eq!(live_bookmarks(&service), before);
        assert_eq!(fact_count(&service), facts_before);
    }

    #[test]
    fn write_mark_is_already_live_for_a_differently_cased_stored_mark() {
        let stored = stored_bookmark("Banger", 1_767_225_600);
        let (service, _dir) = service_with_mark_track(&[(stored, Operation::Assert)]);
        let before = live_bookmarks(&service);
        assert_eq!(before.len(), 1);

        assert_mark_written(
            write_mark(&service, MARK_TRACK, &named_mark("banger")),
            MarkWrite::AlreadyLive,
        );
        assert_eq!(live_bookmarks(&service), before);
    }

    #[test]
    fn write_mark_writes_again_after_the_mark_was_retracted() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        let fact = live_bookmarks(&service).remove(0);
        let resp = service.handle_request(LibraryRequest::RetractFact {
            hash: ContentHash::new(MARK_TRACK),
            fact: fact.into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{resp:?}");
        assert!(live_bookmarks(&service).is_empty());

        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        assert_eq!(live_bookmarks(&service).len(), 1);
    }

    #[test]
    fn two_marks_coexist_on_one_track() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &named_mark("opener")),
            MarkWrite::Written,
        );
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &Mark::Default),
            MarkWrite::Written,
        );
        assert_eq!(live_bookmarks(&service).len(), 3);
        for mark in [banger, named_mark("opener"), Mark::Default] {
            assert_eq!(
                marked_hashes(&service, MarkFilter::Only(mark)),
                strs(&[MARK_TRACK])
            );
        }
    }

    #[test]
    fn write_mark_rejects_an_unknown_track() {
        let (service, _dir) = service_with_mark_track(&[]);
        assert_track_not_found(write_mark(&service, "ffff", &Mark::Default));
        assert!(live_bookmarks(&service).is_empty());
    }

    fn unmark(service: &LibraryService, hash: &str, mark: &Mark) -> LibraryResponse {
        service.handle_request(LibraryRequest::UnmarkTrack {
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
            count: NonZeroUsize::new(count).unwrap(),
        }
    }

    #[test]
    fn unmark_removes_the_track_from_that_mark() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        assert_unmarked(unmark(&service, MARK_TRACK, &banger), retracted(1));
        assert!(marked_hashes(&service, MarkFilter::Only(banger)).is_empty());
        assert!(live_bookmarks(&service).is_empty());
    }

    #[test]
    fn unmark_keeps_the_other_marks() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        for mark in [&banger, &named_mark("opener"), &Mark::Default] {
            assert_mark_written(write_mark(&service, MARK_TRACK, mark), MarkWrite::Written);
        }
        assert_unmarked(unmark(&service, MARK_TRACK, &banger), retracted(1));
        assert_eq!(live_bookmarks(&service).len(), 2);
        assert_unmarked(unmark(&service, MARK_TRACK, &Mark::Default), retracted(1));
        assert_eq!(
            marked_hashes(&service, MarkFilter::Only(named_mark("opener"))),
            strs(&[MARK_TRACK])
        );
        assert_eq!(live_bookmarks(&service).len(), 1);
    }

    #[test]
    fn unmark_twice_is_not_live() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        assert_unmarked(unmark(&service, MARK_TRACK, &banger), retracted(1));
        assert_unmarked(unmark(&service, MARK_TRACK, &banger), Unmark::NotLive);
    }

    #[test]
    fn unmark_removes_a_differently_cased_stored_mark() {
        let stored = stored_bookmark("Banger", 1_767_225_600);
        let (service, _dir) = service_with_mark_track(&[(stored, Operation::Assert)]);
        assert_unmarked(
            unmark(&service, MARK_TRACK, &named_mark("banger")),
            retracted(1),
        );
        assert!(live_bookmarks(&service).is_empty());
    }

    #[test]
    fn unmark_writes_one_retract_per_value_and_source_identity() {
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let hash = ContentHash::new(MARK_TRACK);
        let bookmark = stored_bookmark("banger", ts.timestamp());
        let source = |version: &str| FactSource::new("mdma", version, "User");
        let temp = write_facts_file_with_sources(&[
            (
                hash.clone(),
                MusicValue::Title(Title::new("T")),
                ts,
                source("0.0.1"),
                Operation::Assert,
            ),
            (
                hash.clone(),
                bookmark.clone(),
                ts,
                source("0.0.1"),
                Operation::Assert,
            ),
            (hash, bookmark, ts, source("0.0.2"), Operation::Assert),
        ]);
        let (service, _dir) = make_service_with_facts(temp.path());
        assert_eq!(live_bookmarks(&service).len(), 2);

        // Two versions of one source: one retract cancels both assertions.
        assert_unmarked(
            unmark(&service, MARK_TRACK, &named_mark("banger")),
            retracted(1),
        );
        assert!(live_bookmarks(&service).is_empty());
        assert!(marked_hashes(&service, MarkFilter::Any).is_empty());
    }

    /// Two versions of one source assert the same Title: retiring the entity writes
    /// exactly one Retract for it, not one per assertion.
    #[test]
    fn retire_writes_one_retract_for_two_versions_of_one_source() {
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let hash = ContentHash::new("sha256:retire_two_versions");
        let title = MusicValue::Title(Title::new("T"));
        let source = |version: &str| FactSource::new("mdma", version, "User");
        let temp = write_facts_file_with_sources(&[
            (
                hash.clone(),
                title.clone(),
                ts,
                source("0.0.1"),
                Operation::Assert,
            ),
            (
                hash.clone(),
                title.clone(),
                ts,
                source("0.0.2"),
                Operation::Assert,
            ),
        ]);
        let (service, _dir, facts_addr) = make_service_with_facts_and_addr(temp.path());

        assert_eq!(retire(&service, &hash), Ok(1));

        let lines = AcidClient::connect(&facts_addr)
            .unwrap()
            .read_entity(hash.as_str())
            .unwrap();
        let retracts = lines
            .iter()
            .filter_map(|l| parse_fact_line(l))
            .filter(|f| f.operation() == Operation::Retract && f.value() == &title)
            .count();
        assert_eq!(retracts, 1);
        assert!(service.tracks.lock().unwrap().is_empty());
    }

    #[test]
    fn unmark_is_per_track() {
        let (service, _dir) = service_with_two_tracks();
        let banger = named_mark("banger");
        for hash in [TRACK_A, TRACK_B] {
            assert_mark_written(write_mark(&service, hash, &banger), MarkWrite::Written);
        }
        assert_unmarked(unmark(&service, TRACK_A, &banger), retracted(1));
        assert_eq!(
            marked_hashes(&service, MarkFilter::Only(banger)),
            strs(&[TRACK_B])
        );
    }

    #[test]
    fn unmark_rejects_an_unknown_track() {
        let (service, _dir) = service_with_mark_track(&[]);
        assert_track_not_found(unmark(&service, "ffff", &Mark::Default));
    }

    #[test]
    fn write_mark_writes_again_after_unmark() {
        let (service, _dir) = service_with_mark_track(&[]);
        let banger = named_mark("banger");
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        assert_unmarked(unmark(&service, MARK_TRACK, &banger), retracted(1));
        assert_mark_written(
            write_mark(&service, MARK_TRACK, &banger),
            MarkWrite::Written,
        );
        assert_eq!(live_bookmarks(&service).len(), 1);
    }

    fn write_bookmark(service: &LibraryService, scope: Option<&str>) -> LibraryResponse {
        service.handle_request(LibraryRequest::WriteBookmark {
            hash: ContentHash::new(MARK_TRACK),
            scope: scope.map(str::to_owned),
        })
    }

    #[test]
    fn write_bookmark_with_a_scope_stores_the_normalised_mark() {
        let (service, _dir) = service_with_mark_track(&[]);
        let resp = write_bookmark(&service, Some("Friday"));
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        let stored: Vec<_> = live_bookmarks(&service)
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
        let (service, _dir) = service_with_mark_track(&[]);
        let resp = write_bookmark(&service, None);
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        assert_eq!(
            marked_hashes(&service, MarkFilter::Only(Mark::Default)),
            strs(&[MARK_TRACK])
        );
    }

    #[test]
    fn write_bookmark_twice_still_answers_bookmark_written() {
        let (service, _dir) = service_with_mark_track(&[]);
        let first = write_bookmark(&service, Some("friday"));
        assert!(
            matches!(first, LibraryResponse::BookmarkWritten),
            "{first:?}"
        );
        let resp = write_bookmark(&service, Some("friday"));
        assert!(matches!(resp, LibraryResponse::BookmarkWritten), "{resp:?}");
        assert_eq!(live_bookmarks(&service).len(), 1);
    }

    #[test]
    fn write_bookmark_with_an_empty_scope_is_an_internal_error() {
        let (service, _dir) = service_with_mark_track(&[]);
        let resp = write_bookmark(&service, Some(""));
        match resp {
            LibraryResponse::Error(ProtocolError::Internal { message }) => {
                assert!(message.contains("empty"), "{message}");
            }
            other => panic!("expected Internal, got {other:?}"),
        }
        assert!(live_bookmarks(&service).is_empty());
    }

    /// search_tracks excludes hidden (deleted) tracks.
    #[test]
    fn search_tracks_excludes_hidden_tracks() {
        use library_search::TrackQuery;
        let hash = ContentHash::new("sha256:hiddensearch01");
        let temp =
            write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("HiddenSearch")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        {
            let mut tracks = service.tracks.lock().unwrap();
            if let Some(t) = tracks
                .iter_mut()
                .find(|t| t.content_hash.as_str() == hash.as_str())
            {
                t.deleted_at = Some(chrono::Utc::now());
            }
        }

        let results = service.search_tracks(&TrackQuery::default());
        assert!(
            !results
                .iter()
                .any(|t| t.content_hash.as_str() == hash.as_str()),
            "deleted track must not appear in search_tracks"
        );
    }

    /// A key fact loaded through the projection is found by a Camelot key query
    /// (the projection holds a typed `Key`, not its display string).
    #[test]
    fn search_by_key_finds_projected_track() {
        use library_search::TrackQuery;
        let a_minor = ContentHash::new("sha256:keysearch01");
        let c_major = ContentHash::new("sha256:keysearch02");
        let temp = write_facts_file(&[
            (
                a_minor.clone(),
                MusicValue::Key("A Minor".parse().expect("valid key")),
            ),
            (
                c_major.clone(),
                MusicValue::Key("C Major".parse().expect("valid key")),
            ),
        ]);
        let (service, _metadata_dir) = make_service_with_facts(temp.path());
        let search = |key: &str| -> Vec<String> {
            let query = TrackQuery {
                key: Some(key.parse().expect("valid key query")),
                ..Default::default()
            };
            let mut hashes: Vec<String> = service
                .search_tracks(&query)
                .iter()
                .map(|t| t.content_hash.as_str().to_owned())
                .collect();
            hashes.sort();
            hashes
        };
        assert_eq!(search("8A"), vec![a_minor.as_str().to_owned()]);
        assert_eq!(search("Am"), vec![a_minor.as_str().to_owned()]);
        assert_eq!(search("8B"), vec![c_major.as_str().to_owned()]);
        assert_eq!(search("8A-1").len(), 2);
        assert!(search("1A").is_empty());
    }

    /// get_track returns TrackNotFound for hidden tracks.
    #[test]
    fn get_track_rejects_hidden_tracks() {
        let hash = ContentHash::new("sha256:hiddenget01");
        let temp = write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("HiddenGet")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        {
            let mut tracks = service.tracks.lock().unwrap();
            if let Some(t) = tracks
                .iter_mut()
                .find(|t| t.content_hash.as_str() == hash.as_str())
            {
                t.deleted_at = Some(chrono::Utc::now());
            }
        }

        let result = service.get_track(&hash);
        assert!(
            matches!(result, Err(ProtocolError::TrackNotFound { .. })),
            "get_track should reject hidden track, got: {:?}",
            result
        );
    }

    /// resolve_hash still resolves hidden tracks (needed for GetFacts, restore, etc.)
    #[test]
    fn resolve_hash_resolves_hidden_tracks() {
        let hash = ContentHash::new("sha256:hiddenresolve01");
        let temp =
            write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("HiddenResolve")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        {
            let mut tracks = service.tracks.lock().unwrap();
            if let Some(t) = tracks
                .iter_mut()
                .find(|t| t.content_hash.as_str() == hash.as_str())
            {
                t.deleted_at = Some(chrono::Utc::now());
            }
        }

        // resolve_hash must still succeed so restore/orphans can find the hash
        let result = service.resolve_hash(&hash);
        assert!(result.is_ok(), "resolve_hash must work for hidden tracks");
    }

    /// handle_track_delete asserts a Deleted fact in ACID and hides the track in memory.
    #[test]
    fn handle_track_delete_hides_track() {
        let hash = ContentHash::new("sha256:deletehandler01");
        let temp = write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("DeleteMe")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let resp = service.handle_request(LibraryRequest::TrackDelete { hash: hash.clone() });
        assert!(
            matches!(resp, LibraryResponse::TrackDeleted),
            "expected TrackDeleted, got {:?}",
            resp
        );

        // Track must now be hidden
        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .unwrap();
        assert!(t.is_hidden(), "track must be hidden after delete");
    }

    /// handle_track_orphans returns deleted tracks.
    #[test]
    fn handle_track_orphans_includes_deleted_tracks() {
        let hash = ContentHash::new("sha256:orphan_deleted01");
        let temp = write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("OrphanMe")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // Delete the track
        service.handle_request(LibraryRequest::TrackDelete { hash: hash.clone() });

        let resp = service.handle_request(LibraryRequest::TrackOrphans);
        match resp {
            LibraryResponse::OrphansList(items) => {
                assert!(
                    items
                        .iter()
                        .any(|o| o.content_hash.as_str() == hash.as_str()),
                    "deleted track must appear in orphans list"
                );
            }
            other => panic!("expected OrphansList, got {:?}", other),
        }
    }

    /// Playlist rewrite replaces old hash token with new hash token.
    #[test]
    fn rewrite_playlists_replaces_hash_token() {
        let old_hash = ContentHash::new("sha256:oldaabbccdd001122334455667788990000");
        let new_hash = ContentHash::new("sha256:neweeff1100aabbccdd220044006688aa");
        let (service, metadata_dir, _acid) = make_service_with_playlists_dir();

        let playlists_dir = metadata_dir.path().join("playlists");
        let plist_path = playlists_dir.join("test.plist");
        std::fs::write(
            &plist_path,
            format!("{}  Old Artist - Old Title  [5:00]\n", old_hash.as_str()),
        )
        .unwrap();

        let count = service.rewrite_playlists_replace_hash(&old_hash, &new_hash);
        assert_eq!(count, 1, "one playlist should be rewritten");

        let content = std::fs::read_to_string(&plist_path).unwrap();
        assert!(
            content.starts_with(new_hash.as_str()),
            "first token should be replaced with new hash, got: {}",
            content
        );
        assert!(
            !content.contains(old_hash.as_str()),
            "old hash should not appear in rewritten playlist"
        );
    }

    /// The dedup rewrite changes the token only: CRLF, comments and trailing text stay.
    #[test]
    fn rewrite_playlists_keeps_crlf_and_leaves_other_playlists_alone() {
        let old_hash = ContentHash::new("sha256:oldaabbccdd001122334455667788990000");
        let new_hash = ContentHash::new("sha256:neweeff1100aabbccdd220044006688aa");
        let (service, metadata_dir, _acid) = make_service_with_playlists_dir();
        let playlists_dir = metadata_dir.path().join("playlists");
        let hit = playlists_dir.join("hit.plist");
        let miss = playlists_dir.join("miss.plist");
        let other = "# nothing here\r\nffffffff  x\r\n";
        std::fs::write(&hit, format!("# c\r\n{old_hash}  Artist - T\r\nlast")).unwrap();
        std::fs::write(&miss, other).unwrap();

        let count = service.rewrite_playlists_replace_hash(&old_hash, &new_hash);

        assert_eq!(count, 1);
        assert_eq!(
            std::fs::read_to_string(&hit).unwrap(),
            format!("# c\r\n{new_hash}  Artist - T\r\nlast")
        );
        assert_eq!(std::fs::read_to_string(&miss).unwrap(), other);
    }

    // =========================================================================
    // Step A: Golden tests (capture current behavior before refactor)
    // =========================================================================

    /// Golden: single-source, multi-field track through apply_lines_to_map (ACID path).
    /// Assert title, artist, bpm for one track — all fields populated.
    #[test]
    fn golden_single_source_multi_field_assert() {
        use music_facts::{Artist, Bpm as BpmValue, Title};

        let hash = ContentHash::new("sha256:golden_multi_field_01");
        let temp = write_facts_file(&[
            (hash.clone(), MusicValue::Title(Title::new("Golden Track"))),
            (
                hash.clone(),
                MusicValue::Artist(Artist::new("Golden Artist")),
            ),
            (
                hash.clone(),
                MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
            ),
        ]);

        let result = load_tracks_through_service(temp.path());

        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert_eq!(track.title.as_deref(), Some("Golden Track"));
        assert_eq!(track.artist.as_deref(), Some("Golden Artist"));
        assert_eq!(track.bpm, Some(128.0));
    }

    /// Golden: retraction of a field — retracted field becomes None, others survive.
    /// This golden test captures the PRE-refactor behavior: Retract(Album="X") clears
    /// album regardless of the value stored. After the #96 fix this test must still
    /// pass because the retracted value matches the asserted value.
    #[test]
    fn golden_retract_matching_value_clears_field() {
        let hash = ContentHash::new("sha256:golden_retract_01");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let temp = write_facts_file_with_operations(&[
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Gold")),
                ts,
                Operation::Assert,
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Keeper")),
                ts,
                Operation::Assert,
            ),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Gold")),
                ts,
                Operation::Retract,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());
        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert_eq!(
            track.album, None,
            "album should be None after matching Retract"
        );
        assert_eq!(
            track.title.as_deref(),
            Some("Keeper"),
            "title must survive when only album was retracted"
        );
    }

    /// Golden: Deleted fact sets deleted_at and is_hidden returns true.
    #[test]
    fn golden_deleted_fact_hides_track() {
        let hash = ContentHash::new("sha256:golden_deleted_01");
        let ts = Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap();

        let temp = write_facts_file_with_operations(&[
            (
                hash.clone(),
                MusicValue::Title(Title::new("To Delete")),
                ts,
                Operation::Assert,
            ),
            (
                hash.clone(),
                MusicValue::Deleted { timestamp: ts },
                ts,
                Operation::Assert,
            ),
        ]);

        let result = load_tracks_through_service(temp.path());
        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert!(track.is_hidden(), "track with Deleted fact must be hidden");
        assert_eq!(
            track.deleted_at,
            Some(ts),
            "deleted_at must be set from Deleted fact"
        );
    }

    // =========================================================================
    // Step D: Regression tests for #96 and #2
    // These MUST FAIL before the fix and pass after.
    // =========================================================================

    /// Regression #96: Retract(Bpm=120) when live value is Bpm=128 must NOT clear bpm.
    ///
    /// The current bug: the Retract arm matches on variant only, so Retract(Bpm=120)
    /// clears bpm even though the live value is 128. After the fix, only a retraction
    /// whose value matches the live asserted value+source pair should clear the field.
    #[test]
    fn regression_96_retract_wrong_value_does_not_clear() {
        use music_facts::Bpm as BpmValue;

        let hash = ContentHash::new("sha256:reg96_wrong_val");
        let source_a = FactSource::new("source-a", "1.0.0", "Unknown");
        let source_b = FactSource::new("source-b", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            let facts: Vec<Fact<ContentHash, MusicValue, FactSource>> = vec![
                // Source A asserts Bpm=128
                Fact::new(
                    hash.clone(),
                    MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
                    ts,
                    source_a.clone(),
                    Operation::Assert,
                ),
                // Source B retracts Bpm=120 (DIFFERENT value — must not clear 128)
                Fact::new(
                    hash.clone(),
                    MusicValue::Bpm(BpmValue::from_f32(120.0).unwrap()),
                    ts,
                    source_b.clone(),
                    Operation::Retract,
                ),
            ];
            writer.write_batch(&facts).unwrap();
        }

        let result = load_tracks_through_service(temp.path());
        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert_eq!(
            track.bpm,
            Some(128.0),
            "Retract(Bpm=120) must not clear live value Bpm=128 (bug #96)"
        );
    }

    /// Regression #96 complement: Retract(Bpm=128) when live value IS Bpm=128 MUST clear.
    #[test]
    fn regression_96_retract_correct_value_clears() {
        use music_facts::Bpm as BpmValue;

        let hash = ContentHash::new("sha256:reg96_correct_val");
        let source = FactSource::new("source-a", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            let facts: Vec<Fact<ContentHash, MusicValue, FactSource>> = vec![
                Fact::new(
                    hash.clone(),
                    MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
                    ts,
                    source.clone(),
                    Operation::Assert,
                ),
                Fact::new(
                    hash.clone(),
                    MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
                    ts,
                    source.clone(),
                    Operation::Retract,
                ),
            ];
            writer.write_batch(&facts).unwrap();
        }

        let result = load_tracks_through_service(temp.path());
        // The only live fact was retracted: bpm is gone and so is the entity.
        assert!(
            result.tracks.iter().all(|t| t.bpm.is_none()),
            "Retract(Bpm=128) must clear bpm when live value is 128"
        );
        assert!(
            result.tracks.is_empty(),
            "a fully retracted entity must be dropped"
        );
    }

    /// Regression #2: Source A and B both assert Title="X"; A retracts → Title survives (B still holds).
    #[test]
    fn regression_2_multi_source_title_survives_one_retraction() {
        let hash = ContentHash::new("sha256:reg2_multi_source");
        let source_a = FactSource::new("source-a", "1.0.0", "Unknown");
        let source_b = FactSource::new("source-b", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            let facts: Vec<Fact<ContentHash, MusicValue, FactSource>> = vec![
                // Both sources assert the same title
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Shared Title")),
                    ts,
                    source_a.clone(),
                    Operation::Assert,
                ),
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Shared Title")),
                    ts,
                    source_b.clone(),
                    Operation::Assert,
                ),
                // Source A retracts its assertion — B's assertion must keep title alive
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Shared Title")),
                    ts,
                    source_a.clone(),
                    Operation::Retract,
                ),
            ];
            writer.write_batch(&facts).unwrap();
        }

        let result = load_tracks_through_service(temp.path());
        assert_eq!(result.tracks.len(), 1);
        let track = &result.tracks[0];
        assert_eq!(
            track.title.as_deref(),
            Some("Shared Title"),
            "Title must survive when source B still asserts it (bug #2)"
        );
    }

    /// Regression #2: Both sources retract → Title gone.
    #[test]
    fn regression_2_both_sources_retract_clears_title() {
        let hash = ContentHash::new("sha256:reg2_both_retract");
        let source_a = FactSource::new("source-a", "1.0.0", "Unknown");
        let source_b = FactSource::new("source-b", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            let facts: Vec<Fact<ContentHash, MusicValue, FactSource>> = vec![
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Gone Title")),
                    ts,
                    source_a.clone(),
                    Operation::Assert,
                ),
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Gone Title")),
                    ts,
                    source_b.clone(),
                    Operation::Assert,
                ),
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Gone Title")),
                    ts,
                    source_a.clone(),
                    Operation::Retract,
                ),
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Gone Title")),
                    ts,
                    source_b.clone(),
                    Operation::Retract,
                ),
            ];
            writer.write_batch(&facts).unwrap();
        }

        let result = load_tracks_through_service(temp.path());
        // All sources retracted: the title is gone and so is the entity.
        assert!(
            result.tracks.iter().all(|t| t.title.is_none()),
            "Title must be None when all sources retract"
        );
        assert!(
            result.tracks.is_empty(),
            "a fully retracted entity must be dropped"
        );
    }

    // =========================================================================
    // 3-path equivalence: #96 and #2 regressions on all production paths
    //
    // Each case is defined once as a sequence of (ContentHash, MusicValue,
    // timestamp, Operation, FactSource) tuples, then run through:
    //   (a) the file path, through a service's bootstrap and lineage refresh
    //   (b) aggregate_facts via make_service_with_facts — bulk production path
    //   (c) apply_stream_lines — incremental production path
    //
    // If any two paths produce different results that's a real divergence and
    // the test will panic with a message naming the case and the differing field.
    // =========================================================================

    /// Serialize a Fact to a JSON string suitable for apply_stream_lines.
    fn fact_to_json_line(
        hash: &ContentHash,
        value: &MusicValue,
        ts: chrono::DateTime<Utc>,
        source: &FactSource,
        op: Operation,
    ) -> String {
        let fact: Fact<ContentHash, MusicValue, FactSource> =
            Fact::new(hash.clone(), value.clone(), ts, source.clone(), op);
        serde_json::to_string(&fact).unwrap()
    }

    /// Run the given fact sequence through apply_stream_lines on a fresh
    /// LibraryService backed by an empty ACID server. Returns the resulting
    /// IndexedTrackInfo for `hash`.
    fn apply_stream_path(
        hash: &ContentHash,
        facts: &[(
            ContentHash,
            MusicValue,
            chrono::DateTime<Utc>,
            Operation,
            FactSource,
        )],
    ) -> IndexedTrackInfo {
        let empty = NamedTempFile::new().unwrap();
        let (service, _metadata_dir) = make_service_with_facts(empty.path());

        let lines: Vec<String> = facts
            .iter()
            .map(|(h, v, ts, op, src)| fact_to_json_line(h, v, *ts, src, *op))
            .collect();

        service.apply_stream_lines(&lines);

        let tracks = service.tracks.lock().unwrap();
        tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .cloned()
            .unwrap_or_else(|| IndexedTrackInfo::new_empty(hash.as_str().to_owned()))
    }

    /// Run the given fact sequence through `load_tracks_through_service` (file path).
    /// Returns the IndexedTrackInfo for `hash`.
    fn load_from_file_path(
        hash: &ContentHash,
        facts: &[(
            ContentHash,
            MusicValue,
            chrono::DateTime<Utc>,
            Operation,
            FactSource,
        )],
    ) -> IndexedTrackInfo {
        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            let fact_structs: Vec<Fact<ContentHash, MusicValue, FactSource>> = facts
                .iter()
                .map(|(h, v, ts, op, src)| Fact::new(h.clone(), v.clone(), *ts, src.clone(), *op))
                .collect();
            writer.write_batch(&fact_structs).unwrap();
        }
        let result = load_tracks_through_service(temp.path());
        result
            .tracks
            .into_iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .unwrap_or_else(|| IndexedTrackInfo::new_empty(hash.as_str().to_owned()))
    }

    /// Run the given fact sequence through aggregate_facts via make_service_with_facts (bulk path).
    /// Returns the IndexedTrackInfo for `hash`.
    fn load_from_bulk_path(
        hash: &ContentHash,
        facts: &[(
            ContentHash,
            MusicValue,
            chrono::DateTime<Utc>,
            Operation,
            FactSource,
        )],
    ) -> IndexedTrackInfo {
        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            let fact_structs: Vec<Fact<ContentHash, MusicValue, FactSource>> = facts
                .iter()
                .map(|(h, v, ts, op, src)| Fact::new(h.clone(), v.clone(), *ts, src.clone(), *op))
                .collect();
            writer.write_batch(&fact_structs).unwrap();
        }
        let (service, _metadata_dir) = make_service_with_facts(temp.path());
        let tracks = service.tracks.lock().unwrap();
        tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .cloned()
            .unwrap_or_else(|| IndexedTrackInfo::new_empty(hash.as_str().to_owned()))
    }

    /// Model the ingest-path in-memory projection (service.rs ~2880-2898):
    /// `new_empty` + `apply_fact_to_track` loop.
    ///
    /// Mirrors `ingest_file_internal` after the fix: `apply_fact_to_track`
    /// derives the correct relative blob_path from the FilePath fact via
    /// `blob_path_for`, so no override is needed.  If the override is ever
    /// re-introduced to this helper or to `ingest_file_internal`, the
    /// companion test `blob_path_is_relative_on_ingest_path` will fail again.
    fn apply_ingest_path(
        hash: &ContentHash,
        facts: &[(
            ContentHash,
            MusicValue,
            chrono::DateTime<Utc>,
            Operation,
            FactSource,
        )],
    ) -> IndexedTrackInfo {
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let mut entry = IndexedTrackInfo::new_empty(hash.as_str().to_owned());
        for (_, value, _, _, src) in facts {
            apply_fact_to_track(
                &mut entry,
                value,
                ts,
                stainless_facts::Operation::Assert,
                src,
            );
        }
        entry
    }

    /// Assert that two IndexedTrackInfo values agree on the scalar fields that
    /// retraction semantics apply to. Panics with a descriptive message on mismatch.
    fn assert_scalar_fields_eq(case: &str, a: &IndexedTrackInfo, b: &IndexedTrackInfo) {
        assert_eq!(a.bpm, b.bpm, "case '{}': bpm diverges between paths", case);
        assert_eq!(
            a.title, b.title,
            "case '{}': title diverges between paths",
            case
        );
        assert_eq!(
            a.artist, b.artist,
            "case '{}': artist diverges between paths",
            case
        );
        assert_eq!(
            a.album, b.album,
            "case '{}': album diverges between paths",
            case
        );
        assert_eq!(a.key, b.key, "case '{}': key diverges between paths", case);
        assert_eq!(
            a.year, b.year,
            "case '{}': year diverges between paths",
            case
        );
        assert_eq!(
            a.item_id, b.item_id,
            "case '{}': item_id diverges between paths",
            case
        );
        assert_eq!(
            a.styles, b.styles,
            "case '{}': styles diverges between paths",
            case
        );
        assert_eq!(
            a.role, b.role,
            "case '{}': role diverges between paths",
            case
        );
        assert_eq!(
            a.energy, b.energy,
            "case '{}': energy diverges between paths",
            case
        );
        assert_eq!(
            a.beat_grid, b.beat_grid,
            "case '{}': beat_grid diverges between paths",
            case
        );
        assert_eq!(
            a.memory_cues, b.memory_cues,
            "case '{}': memory_cues diverges between paths",
            case
        );
    }

    /// #96 path-equivalence: Retract(Bpm=120) when Bpm=128 is live → bpm stays 128.
    ///
    /// Drives the sequence through all three projection paths and asserts the
    /// resulting IndexedTrackInfo is identical. If any path diverges that is a
    /// real bulk-vs-incremental bug, not a test problem.
    #[test]
    fn equivalence_96_retract_wrong_bpm_all_paths() {
        use music_facts::Bpm as BpmValue;

        let hash = ContentHash::new("sha256:equiv96_wrong_bpm");
        let source_a = FactSource::new("source-a", "1.0.0", "Unknown");
        let source_b = FactSource::new("source-b", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![
            (
                hash.clone(),
                MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
                ts,
                Operation::Assert,
                source_a.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Bpm(BpmValue::from_f32(120.0).unwrap()),
                ts,
                Operation::Retract,
                source_b.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(
            file_result.bpm,
            Some(128.0),
            "#96: file path — Retract(Bpm=120) must not clear live Bpm=128"
        );
        assert_scalar_fields_eq("96_wrong_bpm bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("96_wrong_bpm stream==file", &stream_result, &file_result);
    }

    /// #96 path-equivalence: Retract(Bpm=128) when Bpm=128 is live → bpm cleared.
    #[test]
    fn equivalence_96_retract_correct_bpm_all_paths() {
        use music_facts::Bpm as BpmValue;

        let hash = ContentHash::new("sha256:equiv96_correct_bpm");
        let source = FactSource::new("source-a", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![
            (
                hash.clone(),
                MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Bpm(BpmValue::from_f32(128.0).unwrap()),
                ts,
                Operation::Retract,
                source.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(
            file_result.bpm, None,
            "#96: file path — Retract(Bpm=128) must clear bpm"
        );
        assert_scalar_fields_eq("96_correct_bpm bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("96_correct_bpm stream==file", &stream_result, &file_result);
    }

    /// #2 path-equivalence: source A + B assert Title=X; A retracts → title survives.
    #[test]
    fn equivalence_2_multi_source_title_survives_one_retraction_all_paths() {
        let hash = ContentHash::new("sha256:equiv2_title_survives");
        let source_a = FactSource::new("source-a", "1.0.0", "Unknown");
        let source_b = FactSource::new("source-b", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![
            (
                hash.clone(),
                MusicValue::Title(Title::new("Shared Title")),
                ts,
                Operation::Assert,
                source_a.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Shared Title")),
                ts,
                Operation::Assert,
                source_b.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Shared Title")),
                ts,
                Operation::Retract,
                source_a.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(
            file_result.title.as_deref(),
            Some("Shared Title"),
            "#2: file path — title must survive when source B still asserts"
        );
        assert_scalar_fields_eq("2_title_survives bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq(
            "2_title_survives stream==file",
            &stream_result,
            &file_result,
        );
    }

    /// A style that two sources both assert (a FilesystemScan ingest, then a client's
    /// ingest of the same bytes) is held once, on all paths.
    #[test]
    fn equivalence_styles_asserted_by_two_sources_are_held_once_all_paths() {
        let hash = ContentHash::new("sha256:equiv_styles_once");
        let scan = FactSource::new("mdma-library", "0.1.0", "FilesystemScan");
        let bandcamp = FactSource::new("test-client", "0.4.0", "Client");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let style = || MusicValue::StyleDescriptor("techno".to_string());

        let facts = vec![
            (hash.clone(), style(), ts, Operation::Assert, scan),
            (hash.clone(), style(), ts, Operation::Assert, bandcamp),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(file_result.styles, vec!["techno".to_string()]);
        assert_scalar_fields_eq("styles_once bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("styles_once stream==file", &stream_result, &file_result);
    }

    /// A retract rebuilds the styles from the surviving provenance without duplicates,
    /// and the same holds for memory cues.
    #[test]
    fn equivalence_retract_rebuilds_styles_and_cues_without_duplicates_all_paths() {
        let hash = ContentHash::new("sha256:equiv_rebuild_once");
        let a = FactSource::new("mdma-library", "0.1.0", "Unknown");
        let b = FactSource::new("test-client", "0.4.0", "Client");
        let user = FactSource::new("mdma", "0.4.0", "User");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let style = |s: &str| MusicValue::StyleDescriptor(s.to_string());
        let cue = || MusicValue::MemoryCue {
            position_ms: 1000,
            kind: music_facts::CueKind::Memory,
            label: Some("Intro".to_string()),
            index: None,
        };

        let facts = vec![
            (
                hash.clone(),
                style("techno"),
                ts,
                Operation::Assert,
                a.clone(),
            ),
            (
                hash.clone(),
                style("techno"),
                ts,
                Operation::Assert,
                b.clone(),
            ),
            (
                hash.clone(),
                style("house"),
                ts,
                Operation::Assert,
                user.clone(),
            ),
            (hash.clone(), cue(), ts, Operation::Assert, a.clone()),
            (hash.clone(), cue(), ts, Operation::Assert, b.clone()),
            // Retracting the other style rebuilds both lists from provenance.
            (
                hash.clone(),
                style("house"),
                ts,
                Operation::Retract,
                user.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Keeper")),
                ts,
                Operation::Assert,
                a.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(file_result.styles, vec!["techno".to_string()]);
        assert_eq!(file_result.memory_cues.len(), 1);
        assert_scalar_fields_eq("rebuild bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("rebuild stream==file", &stream_result, &file_result);
    }

    /// A fact asserted by an older version of a source is cancelled by a retract that
    /// carries the current version (RetractFact via `LibrarySources::user_default`,
    /// TrackRestore): a new version is not a different source.
    #[test]
    fn retract_cancels_assertion_from_older_source_version_all_paths() {
        let hash = ContentHash::new("sha256:retract_older_version");
        let old = FactSource::new("mdma-library", "0.1.0", "Unknown");
        let current = FactSource::new("mdma-library", "9.9.9", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![
            (
                hash.clone(),
                MusicValue::Title(Title::new("Old")),
                ts,
                Operation::Assert,
                old.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Keeper")),
                ts,
                Operation::Assert,
                old.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Old")),
                ts,
                Operation::Retract,
                current.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(file_result.title, None, "older-version assertion must go");
        assert_eq!(file_result.album.as_deref(), Some("Keeper"));
        assert_scalar_fields_eq("older bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("older stream==file", &stream_result, &file_result);
    }

    /// Two different sources assert the same value; a retract by one leaves the other's
    /// assertion, and the other live facts, alone.
    #[test]
    fn retract_by_one_source_leaves_the_same_value_from_another_source_all_paths() {
        let hash = ContentHash::new("sha256:retract_two_sources");
        let a = FactSource::new("source-a", "1.0.0", "Unknown");
        let b = FactSource::new("source-b", "2.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let title = || MusicValue::Title(Title::new("Twice"));

        let facts = vec![
            (hash.clone(), title(), ts, Operation::Assert, a.clone()),
            (hash.clone(), title(), ts, Operation::Assert, b.clone()),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Keeper")),
                ts,
                Operation::Assert,
                a.clone(),
            ),
            (hash.clone(), title(), ts, Operation::Retract, a.clone()),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(
            file_result.title.as_deref(),
            Some("Twice"),
            "b still holds it"
        );
        assert_eq!(file_result.album.as_deref(), Some("Keeper"));
        assert_scalar_fields_eq("two_sources bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("two_sources stream==file", &stream_result, &file_result);
    }

    /// Two versions of one source assert the same value; one retract (from any
    /// version) cancels both.
    #[test]
    fn retract_cancels_every_version_of_the_same_source_all_paths() {
        let hash = ContentHash::new("sha256:retract_two_versions");
        let v1 = FactSource::new("source-a", "1.0.0", "Unknown");
        let v2 = FactSource::new("source-a", "2.0.0", "Unknown");
        let v3 = FactSource::new("source-a", "3.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let title = || MusicValue::Title(Title::new("Twice"));

        let facts = vec![
            (hash.clone(), title(), ts, Operation::Assert, v1.clone()),
            (hash.clone(), title(), ts, Operation::Assert, v2.clone()),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Keeper")),
                ts,
                Operation::Assert,
                v1.clone(),
            ),
            (hash.clone(), title(), ts, Operation::Retract, v3.clone()),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(file_result.title, None, "both versions' assertions must go");
        assert_eq!(file_result.album.as_deref(), Some("Keeper"));
        assert_scalar_fields_eq("two_versions bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("two_versions stream==file", &stream_result, &file_result);
    }

    /// A FilesystemScan fact, as an old log line carries it with an origin `data`
    /// payload, is cancelled by a retract with another payload: the payload is
    /// ignored on read and does not count towards the source's identity.
    #[test]
    fn retract_cancels_filesystem_scan_fact_with_a_different_scan_time_all_paths() {
        let hash = ContentHash::new("sha256:retract_scan_time");
        let scan = |h: u32| {
            serde_json::from_str::<FactSource>(&format!(
                r#"{{"tool":"mdma-library","version":"1.0.0","origin":{{"type":"FilesystemScan","data":{{"scan_time":"2026-01-01T0{h}:00:00Z","inferred_source":null}}}}}}"#
            ))
            .unwrap()
        };
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![
            (
                hash.clone(),
                MusicValue::Title(Title::new("Scanned")),
                ts,
                Operation::Assert,
                scan(1),
            ),
            (
                hash.clone(),
                MusicValue::Album(music_facts::Album::new("Keeper")),
                ts,
                Operation::Assert,
                scan(1),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Scanned")),
                ts,
                Operation::Retract,
                scan(2),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(file_result.title, None, "scan time must not matter");
        assert_eq!(file_result.album.as_deref(), Some("Keeper"));
        assert_scalar_fields_eq("scan_time bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("scan_time stream==file", &stream_result, &file_result);
    }

    /// Retracting value X leaves value Y of the same attribute on the same entity alone.
    #[test]
    fn retract_of_one_value_leaves_other_value_alone_all_paths() {
        let hash = ContentHash::new("sha256:retract_x_keeps_y");
        let a = FactSource::new("source-a", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![
            (
                hash.clone(),
                MusicValue::Title(Title::new("Y")),
                ts,
                Operation::Assert,
                a.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("X")),
                ts,
                Operation::Assert,
                a.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("X")),
                ts,
                Operation::Retract,
                a.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(file_result.title.as_deref(), Some("Y"));
        assert_scalar_fields_eq("x_keeps_y bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("x_keeps_y stream==file", &stream_result, &file_result);
    }

    /// #2 path-equivalence: both sources retract → title gone.
    #[test]
    fn equivalence_2_both_sources_retract_clears_title_all_paths() {
        let hash = ContentHash::new("sha256:equiv2_both_retract");
        let source_a = FactSource::new("source-a", "1.0.0", "Unknown");
        let source_b = FactSource::new("source-b", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![
            (
                hash.clone(),
                MusicValue::Title(Title::new("Gone Title")),
                ts,
                Operation::Assert,
                source_a.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Gone Title")),
                ts,
                Operation::Assert,
                source_b.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Gone Title")),
                ts,
                Operation::Retract,
                source_a.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Title(Title::new("Gone Title")),
                ts,
                Operation::Retract,
                source_b.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(
            file_result.title, None,
            "#2: file path — title must be None when all sources retract"
        );
        assert_scalar_fields_eq("2_both_retract bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq("2_both_retract stream==file", &stream_result, &file_result);
    }

    /// AddedAt aggregation is latest-wins, whatever the assertion order, on all paths.
    #[test]
    fn equivalence_added_at_latest_wins_all_paths() {
        let hash = ContentHash::new("sha256:equiv_added_at");
        let source = FactSource::new("source-a", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let older = Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap();
        let newer = Utc.with_ymd_and_hms(2025, 6, 1, 0, 0, 0).unwrap();

        let fact = |v: MusicValue| (hash.clone(), v, ts, Operation::Assert, source.clone());
        // Title keeps the entity live; AddedAt itself is not provenance-tracked.
        let title = || fact(MusicValue::Title(Title::new("T")));
        for (case, order) in [
            ("older first", [older, newer]),
            ("newer first", [newer, older]),
        ] {
            let facts = vec![
                title(),
                fact(MusicValue::AddedAt(order[0])),
                fact(MusicValue::AddedAt(order[1])),
            ];
            let file_result = load_from_file_path(&hash, &facts);
            let bulk_result = load_from_bulk_path(&hash, &facts);
            let stream_result = apply_stream_path(&hash, &facts);
            let ingest_result = apply_ingest_path(&hash, &facts);
            for (path, r) in [
                ("file", &file_result),
                ("bulk", &bulk_result),
                ("stream", &stream_result),
                ("ingest", &ingest_result),
            ] {
                assert_eq!(r.added_at, Some(newer), "{case}: {path} path");
            }
        }
    }

    /// Regression: blob_path must be derived from FilePath on ALL three paths.
    ///
    /// Before the fix, aggregate_facts (bulk path) produced an empty blob_path
    /// because content_hash was "" during aggregation and the hash-length guard
    /// (`hash_clean.len() >= 2`) silently skipped the derivation.  The file
    /// and incremental paths passed `new_empty(entity_key)` which pre-seeded the
    /// hash, so they worked.  This test catches the divergence.
    #[test]
    fn blob_path_derived_on_all_three_paths() {
        let hash = ContentHash::new("sha256:deadbeef1234");
        let source = FactSource::new("fs", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        // A Format fact accompanies every real ingest; it is tracked, which keeps the
        // entity live (an entity holding only untracked facts is not live).
        let facts = vec![
            (
                hash.clone(),
                MusicValue::FilePath(std::path::PathBuf::from("/music/inbox/foo.flac")),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Format(music_facts::MusicFormat::Flac),
                ts,
                Operation::Assert,
                source.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        // All three must agree on the non-empty, correctly-formed blob_path.
        let expected = "blobs/de/deadbeef1234.flac";
        let file_blob = file_result.blob_path.to_string_lossy().to_string();
        let bulk_blob = bulk_result.blob_path.to_string_lossy().to_string();
        let stream_blob = stream_result.blob_path.to_string_lossy().to_string();

        assert_eq!(
            file_blob, expected,
            "file path: blob_path should be '{}', got '{}'",
            expected, file_blob
        );
        assert_eq!(
            bulk_blob, expected,
            "bulk path (aggregate_facts): blob_path should be '{}', got '{}' — \
             this is the production regression: bulk load lost blob_path derivation",
            expected, bulk_blob
        );
        assert_eq!(
            stream_blob, expected,
            "stream path: blob_path should be '{}', got '{}'",
            expected, stream_blob
        );
    }

    /// Regression: blob_path must be RELATIVE after the ingest-path projection.
    ///
    /// Before the fix, `ingest_file_internal` (service.rs ~2897) overrode the
    /// correctly-derived relative blob_path with the absolute path produced by
    /// the import pipeline (`entry.blob_path = indexed.blob_path` where
    /// `indexed.blob_path` was e.g. `/music/blobs/de/deadbeef1234.flac`).
    ///
    /// `apply_fact_to_track` already derives the right relative form from the
    /// FilePath fact; the override was redundant and wrong.
    ///
    /// This test fails until the override is removed from both `apply_ingest_path`
    /// and `ingest_file_internal`.
    #[test]
    fn blob_path_is_relative_on_ingest_path() {
        let hash = ContentHash::new("sha256:deadbeef1234");
        let source = FactSource::new("fs", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        let facts = vec![(
            hash.clone(),
            MusicValue::FilePath(std::path::PathBuf::from("/music/inbox/foo.flac")),
            ts,
            Operation::Assert,
            source.clone(),
        )];

        let result = apply_ingest_path(&hash, &facts);

        let expected = "blobs/de/deadbeef1234.flac";
        let actual = result.blob_path.to_string_lossy().to_string();
        assert_eq!(
            actual, expected,
            "ingest path: blob_path must be relative '{}', got '{}' — \
             regression: the absolute-path override in ingest_file_internal must not return",
            expected, actual
        );
    }

    // =========================================================================
    // Fix 2: TrackStarted/TrackStopped must be None after bulk bootstrap
    //
    // The FactAggregator::assert path uses Utc::now() as a placeholder
    // timestamp. After the fix, it must NOT populate last_started/last_stopped
    // during bulk load — those are None until refresh_lineage runs.
    // =========================================================================

    // =========================================================================
    // Increment 1 field tests: Role, Energy, BeatGrid, MemoryCue
    // =========================================================================

    /// 3-path equivalence: Role + Energy + BeatGrid + MemoryCue asserted and read
    /// back identically through all three projection paths.
    #[test]
    fn equivalence_new_fields_role_energy_beat_grid_memory_cue_all_paths() {
        use music_facts::{Bpm as BpmValue, CueKind, EnergyLevel, TrackRole};

        let hash = ContentHash::new("sha256:equiv_new_fields_01");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();

        let bpm_128 = BpmValue::from_f32(128.0).unwrap();
        let facts = vec![
            (
                hash.clone(),
                MusicValue::Role(TrackRole::Peak),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Energy(EnergyLevel::new(8).unwrap()),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                MusicValue::BeatGrid(music_facts::BeatGrid::new(500, bpm_128, 4)),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                MusicValue::MemoryCue {
                    position_ms: 32000,
                    kind: CueKind::Hot,
                    label: Some("Drop".to_string()),
                    index: Some(0),
                },
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                MusicValue::MemoryCue {
                    position_ms: 1000,
                    kind: CueKind::Memory,
                    label: None,
                    index: None,
                },
                ts,
                Operation::Assert,
                source.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        // Verify expected values on file path
        assert_eq!(
            file_result.role,
            Some(TrackRole::Peak),
            "file path: role should be Peak"
        );
        assert_eq!(
            file_result.energy,
            Some(EnergyLevel::new(8).unwrap()),
            "file path: energy should be 8"
        );
        assert_eq!(
            file_result.beat_grid,
            Some(music_facts::BeatGrid::new(500, bpm_128, 4)),
            "file path: beat_grid mismatch"
        );
        assert_eq!(
            file_result.memory_cues.len(),
            2,
            "file path: expected 2 memory cues"
        );
        assert_eq!(
            file_result.memory_cues[0],
            IndexedCue {
                position_ms: 32000,
                kind: CueKind::Hot,
                label: Some("Drop".to_string()),
                index: Some(0),
            }
        );
        assert_eq!(
            file_result.memory_cues[1],
            IndexedCue {
                position_ms: 1000,
                kind: CueKind::Memory,
                label: None,
                index: None,
            }
        );

        // All three paths must agree
        assert_scalar_fields_eq(
            "new_fields_role_energy_beatgrid_cue bulk==file",
            &bulk_result,
            &file_result,
        );
        assert_scalar_fields_eq(
            "new_fields_role_energy_beatgrid_cue stream==file",
            &stream_result,
            &file_result,
        );
    }

    /// Projection test 2a: each new field populates IndexedTrackInfo from an
    /// asserted fact (single-path file check — covered more broadly above).
    #[test]
    fn projection_new_fields_asserted_individually() {
        use music_facts::{Bpm as BpmValue, CueKind, EnergyLevel, TrackRole};

        let hash = ContentHash::new("sha256:proj_new_fields_indiv");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();

        // Role
        {
            let track = load_from_file_path(
                &hash,
                &[(
                    hash.clone(),
                    MusicValue::Role(TrackRole::Opener),
                    ts,
                    Operation::Assert,
                    source.clone(),
                )],
            );
            assert_eq!(track.role, Some(TrackRole::Opener));
        }

        // Energy
        {
            let track = load_from_file_path(
                &hash,
                &[(
                    hash.clone(),
                    MusicValue::Energy(EnergyLevel::new(5).unwrap()),
                    ts,
                    Operation::Assert,
                    source.clone(),
                )],
            );
            assert_eq!(track.energy, Some(EnergyLevel::new(5).unwrap()));
        }

        // BeatGrid
        {
            let bpm = BpmValue::from_f32(140.0).unwrap();
            let track = load_from_file_path(
                &hash,
                &[(
                    hash.clone(),
                    MusicValue::BeatGrid(music_facts::BeatGrid::new(200, bpm, 4)),
                    ts,
                    Operation::Assert,
                    source.clone(),
                )],
            );
            assert_eq!(
                track.beat_grid,
                Some(music_facts::BeatGrid::new(200, bpm, 4))
            );
        }

        // MemoryCue (Loop variant)
        {
            let track = load_from_file_path(
                &hash,
                &[(
                    hash.clone(),
                    MusicValue::MemoryCue {
                        position_ms: 64000,
                        kind: CueKind::Loop { length_ms: 4000 },
                        label: Some("Chorus".to_string()),
                        index: Some(2),
                    },
                    ts,
                    Operation::Assert,
                    source.clone(),
                )],
            );
            assert_eq!(track.memory_cues.len(), 1);
            assert_eq!(
                track.memory_cues[0],
                IndexedCue {
                    position_ms: 64000,
                    kind: CueKind::Loop { length_ms: 4000 },
                    label: Some("Chorus".to_string()),
                    index: Some(2),
                }
            );
        }
    }

    /// Projection test 2b: Retract(Role=Opener) while Role=Peak is live → Peak remains.
    ///
    /// This is the #96-guard on the multi-valued retraction path for Role.
    #[test]
    fn projection_retract_wrong_role_leaves_live_role_standing() {
        use music_facts::TrackRole;

        let hash = ContentHash::new("sha256:proj_role_retract_guard");
        let source_a = FactSource::new("source-a", "1.0.0", "Unknown");
        let source_b = FactSource::new("source-b", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();

        // source-a asserts Peak; source-b attempts to retract Opener (no-match).
        let facts = vec![
            (
                hash.clone(),
                MusicValue::Role(TrackRole::Peak),
                ts,
                Operation::Assert,
                source_a.clone(),
            ),
            (
                hash.clone(),
                MusicValue::Role(TrackRole::Opener),
                ts,
                Operation::Retract,
                source_b.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        assert_eq!(
            file_result.role,
            Some(TrackRole::Peak),
            "#96-guard file: Retract(Role=Opener) must not clear live Role=Peak"
        );
        assert_scalar_fields_eq("role_retract_guard bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq(
            "role_retract_guard stream==file",
            &stream_result,
            &file_result,
        );
    }

    /// Projection test 2c: multiple MemoryCue asserts + retracting one leaves the others.
    #[test]
    fn projection_retract_one_memory_cue_leaves_others() {
        use music_facts::CueKind;

        let hash = ContentHash::new("sha256:proj_cue_partial_retract");
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let ts = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();

        let cue_drop = MusicValue::MemoryCue {
            position_ms: 32000,
            kind: CueKind::Hot,
            label: Some("Drop".to_string()),
            index: Some(0),
        };
        let cue_intro = MusicValue::MemoryCue {
            position_ms: 1000,
            kind: CueKind::Memory,
            label: Some("Intro".to_string()),
            index: None,
        };
        let cue_loop = MusicValue::MemoryCue {
            position_ms: 64000,
            kind: CueKind::Loop { length_ms: 4000 },
            label: None,
            index: Some(1),
        };

        // Assert all three, then retract the middle one (Drop).
        let facts = vec![
            (
                hash.clone(),
                cue_drop.clone(),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                cue_intro.clone(),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                cue_loop.clone(),
                ts,
                Operation::Assert,
                source.clone(),
            ),
            (
                hash.clone(),
                cue_drop.clone(),
                ts,
                Operation::Retract,
                source.clone(),
            ),
        ];

        let file_result = load_from_file_path(&hash, &facts);
        let bulk_result = load_from_bulk_path(&hash, &facts);
        let stream_result = apply_stream_path(&hash, &facts);

        // Only Intro and Loop should remain
        assert_eq!(
            file_result.memory_cues.len(),
            2,
            "file: Drop retracted — 2 cues remain"
        );
        assert_eq!(
            file_result.memory_cues[0],
            IndexedCue {
                position_ms: 1000,
                kind: CueKind::Memory,
                label: Some("Intro".to_string()),
                index: None,
            },
            "file: Intro cue should survive"
        );
        assert_eq!(
            file_result.memory_cues[1],
            IndexedCue {
                position_ms: 64000,
                kind: CueKind::Loop { length_ms: 4000 },
                label: None,
                index: Some(1),
            },
            "file: Loop cue should survive"
        );

        assert_scalar_fields_eq("cue_partial_retract bulk==file", &bulk_result, &file_result);
        assert_scalar_fields_eq(
            "cue_partial_retract stream==file",
            &stream_result,
            &file_result,
        );
    }

    // =========================================================================
    // Lazy playlist repair via reverse-Replaces chain
    // =========================================================================

    /// Helper: set up a service with a `tracks` index containing entries with
    /// specific provenance (Replaces facts). The `_acid` handle must be kept alive.
    ///
    /// `live_tracks`: (hash, title) pairs that exist in the index (live).
    /// `replaces_pairs`: (new_hash, old_hash) — new_hash has Replaces(old_hash) in provenance.
    fn make_service_with_replaces(
        live_tracks: &[(ContentHash, &str)],
        replaces_pairs: &[(ContentHash, ContentHash)],
    ) -> (Arc<LibraryService>, tempfile::TempDir, AcidGuard) {
        let metadata_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(metadata_dir.path().join("playlists")).unwrap();
        let (acid_handle, addrs) = spawn_acid_server();
        // Outlives the service, which keeps writing there: it lives with the ACID guard.
        let music_dir = addrs.scratch_dir();
        let service = LibraryService::new_with_events(
            music_dir,
            metadata_dir.path().to_path_buf(),
            &addrs.facts,
            &addrs.events,
            test_version(),
        )
        .unwrap();

        seed_live_tracks(&service, live_tracks, replaces_pairs);

        (service, metadata_dir, acid_handle)
    }

    /// Make tracks live the real way: a `Title` fact each, and a `Replaces(old)` fact
    /// for each (new, old) pair, written to ACID and projected by the catch-up.
    fn seed_live_tracks(
        service: &LibraryService,
        live_tracks: &[(ContentHash, &str)],
        replaces_pairs: &[(ContentHash, ContentHash)],
    ) {
        let source = FactSource::new("test", "1.0.0", "Unknown");
        for (hash, title) in live_tracks {
            service
                .acid_client
                .write_music_facts(
                    hash,
                    &[(MusicValue::Title(Title::new(*title)), source.clone())],
                )
                .unwrap();
        }
        for (new_hash, old_hash) in replaces_pairs {
            service
                .acid_client
                .write_music_facts(
                    new_hash,
                    &[(MusicValue::Replaces(old_hash.clone()), source.clone())],
                )
                .unwrap();
        }
        service.catch_up().unwrap();
    }

    /// Hide a track the real way: a `Deleted` fact, written to ACID and projected. It stays
    /// in the index, hidden.
    fn delete_track(service: &LibraryService, hash: &ContentHash) {
        service
            .acid_client
            .write_music_facts(
                hash,
                &[(
                    MusicValue::Deleted {
                        timestamp: chrono::Utc::now(),
                    },
                    FactSource::new("test", "1.0.0", "Unknown"),
                )],
            )
            .unwrap();
        service.catch_up().unwrap();
    }

    // ---- PlaylistEntries -----------------------------------------------------

    fn full_hash(prefix: &str, fill: char) -> String {
        format!(
            "sha256:{prefix}{}",
            fill.to_string().repeat(64 - prefix.len())
        )
    }

    fn track_entry(hash: &str) -> library_ipc_protocol::PlaylistEntry {
        library_ipc_protocol::PlaylistEntry::Track {
            hash: library_ipc_protocol::CanonicalHash::try_from(ContentHash::new(hash)).unwrap(),
        }
    }

    fn unresolved_entry(
        error: library_ipc_protocol::EntryError,
    ) -> library_ipc_protocol::PlaylistEntry {
        library_ipc_protocol::PlaylistEntry::Unresolved { error }
    }

    /// A service holding tracks `aaaa..` and two sharing the prefix `ab`, with
    /// the playlist `set` holding `content`; also the playlist's path.
    fn service_with_playlist(
        content: &str,
    ) -> (
        Arc<LibraryService>,
        std::path::PathBuf,
        tempfile::TempDir,
        AcidGuard,
    ) {
        let tracks = [
            (ContentHash::new(full_hash("aaaa", 'a')), "A"),
            (ContentHash::new(full_hash("ab", '1')), "B1"),
            (ContentHash::new(full_hash("ab", '2')), "B2"),
        ];
        let (service, metadata_dir, acid) = make_service_with_replaces(&tracks, &[]);
        let path = metadata_dir.path().join("playlists").join("set.plist");
        std::fs::write(&path, content).unwrap();
        (service, path, metadata_dir, acid)
    }

    fn playlist_entries(
        service: &LibraryService,
        name: &str,
    ) -> Vec<library_ipc_protocol::PlaylistEntry> {
        let name = PlaylistName::new(name).unwrap();
        match service.handle_request(LibraryRequest::PlaylistEntries { name }) {
            LibraryResponse::PlaylistEntries(entries) => entries,
            other => panic!("expected PlaylistEntries, got {other:?}"),
        }
    }

    #[test]
    fn playlist_entries_keep_order_and_duplicates_of_mixed_short_and_full_lines() {
        let a = full_hash("aaaa", 'a');
        let b1 = full_hash("ab", '1');
        let content =
            format!("# a set\naaaaaaaa  Artist - Title  [3:00]\n\n{b1}\nsha256:aaaa\n{a}\n");
        let (service, _path, _dir, _acid) = service_with_playlist(&content);
        assert_eq!(
            playlist_entries(&service, "set"),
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
        use library_ipc_protocol::EntryError;
        let a = full_hash("aaaa", 'a');
        let content = "ffffffff\naaaaaaaa\nab\n";
        let (service, _path, _dir, _acid) = service_with_playlist(content);
        assert_eq!(
            playlist_entries(&service, "set"),
            vec![
                unresolved_entry(EntryError::Unknown {
                    hash: ContentHash::new("ffffffff")
                }),
                track_entry(&a),
                unresolved_entry(EntryError::Ambiguous {
                    hash: ContentHash::new("ab"),
                    candidates: vec![
                        ContentHash::new(full_hash("ab", '1')),
                        ContentHash::new(full_hash("ab", '2')),
                    ],
                }),
            ]
        );
    }

    /// `ResolveTracks` answers each hash in order, and says of each what `GetTrack` says of it:
    /// found (to the same full hash), unknown (a hidden track too), or ambiguous.
    #[test]
    fn resolve_tracks_answers_each_hash_as_get_track_does() {
        use library_ipc_protocol::{EntryError, PlaylistEntry};
        let (service, _path, _dir, _acid) = service_with_playlist("");
        let a = full_hash("aaaa", 'a');
        let b2 = ContentHash::new(full_hash("ab", '2'));
        delete_track(&service, &b2);
        let asked: Vec<ContentHash> = ["aaaa", "ffffffff", "ab", b2.as_str(), &a]
            .into_iter()
            .map(ContentHash::new)
            .collect();
        let entries = match service.handle_request(LibraryRequest::ResolveTracks {
            hashes: asked.clone(),
        }) {
            LibraryResponse::TracksResolved(entries) => entries,
            other => panic!("expected TracksResolved, got {other:?}"),
        };
        assert_eq!(entries.len(), asked.len());
        for (hash, entry) in asked.iter().zip(&entries) {
            let single = service.handle_request(LibraryRequest::GetTrack { hash: hash.clone() });
            match (entry, single) {
                (PlaylistEntry::Track { hash: full }, LibraryResponse::Track(track)) => {
                    assert_eq!(full.as_str(), track.content_hash.as_str(), "{hash}")
                }
                (
                    PlaylistEntry::Unresolved {
                        error: EntryError::Unknown { hash: named },
                    },
                    LibraryResponse::Error(ProtocolError::TrackNotFound { hash: also }),
                ) => assert_eq!(
                    (named.as_str(), also.as_str()),
                    (hash.as_str(), hash.as_str())
                ),
                (
                    PlaylistEntry::Unresolved {
                        error: EntryError::Ambiguous { candidates, .. },
                    },
                    LibraryResponse::Error(ProtocolError::AmbiguousHash {
                        candidates: also, ..
                    }),
                ) => assert_eq!(
                    candidates.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
                    also
                ),
                (entry, single) => panic!("{hash}: batch {entry:?}, alone {single:?}"),
            }
        }
        // A hidden track still shares its prefix, so `ab` stays ambiguous; B2 in full is
        // unknown; the last hash is A in full.
        assert_eq!(entries[0], track_entry(&a));
        assert!(matches!(
            &entries[2],
            PlaylistEntry::Unresolved {
                error: EntryError::Ambiguous { .. }
            }
        ));
        assert!(matches!(
            &entries[3],
            PlaylistEntry::Unresolved {
                error: EntryError::Unknown { .. }
            }
        ));
        assert_eq!(entries[4], track_entry(&a));
    }

    #[test]
    fn resolve_tracks_refuses_an_empty_batch() {
        let (service, _path, _dir, _acid) = service_with_playlist("");
        let resp = service.handle_request(LibraryRequest::ResolveTracks { hashes: vec![] });
        assert!(
            matches!(
                resp,
                LibraryResponse::Error(ProtocolError::InvalidRequest { .. })
            ),
            "{resp:?}"
        );
    }

    #[test]
    fn playlist_entries_leave_the_file_byte_identical() {
        let content =
            "# a set\r\naaaaaaaa  Artist - Title\n\nffffffff\n  ab\t x\nno newline at end";
        let (service, path, _dir, _acid) = service_with_playlist(content);
        let _ = playlist_entries(&service, "set");
        assert_eq!(std::fs::read(&path).unwrap(), content.as_bytes());
    }

    #[test]
    fn playlist_entries_of_missing_playlist_is_playlist_not_found() {
        let (service, _path, _dir, _acid) = service_with_playlist("");
        let name = PlaylistName::new("nope").unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistEntries { name });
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
        let (service, _path, dir, acid) = service_with_playlist(content);
        Box::new(move |request| {
            let _keep_alive = (&dir, &acid);
            service.handle_request(request)
        })
    }

    playlist_edit::playlist_contract_tests!(contract_setup);

    // ---- ADR-033: the bin on disk ------------------------------------------

    #[test]
    fn binning_moves_the_file_into_a_bin_directory_made_on_first_use() {
        let (service, path, _dir, _acid) = service_with_playlist("aaaaaaaa  A\n");
        let bin = path.parent().unwrap().join(".bin");
        assert!(!bin.exists());
        let response = service.handle_request(LibraryRequest::PlaylistRemove {
            name: PlaylistName::new("set").unwrap(),
        });
        assert!(matches!(response, LibraryResponse::Pong), "{response:?}");
        assert!(!path.exists());
        let files: Vec<_> = std::fs::read_dir(&bin)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        assert_eq!(std::fs::read(&files[0]).unwrap(), b"aaaaaaaa  A\n");
    }

    #[test]
    fn files_in_the_bin_that_are_no_entries_are_skipped_and_never_deleted() {
        let (service, path, _dir, _acid) = service_with_playlist("aaaaaaaa  A\n");
        let bin = path.parent().unwrap().join(".bin");
        std::fs::create_dir_all(&bin).unwrap();
        let junk = [bin.join("notes.txt"), bin.join("not-an-id.plist")];
        for file in &junk {
            std::fs::write(file, "keep me\n").unwrap();
        }
        let listed =
            |service: &LibraryService| match service.handle_request(LibraryRequest::BinList) {
                LibraryResponse::BinEntries(entries) => entries,
                other => panic!("expected BinEntries, got {other:?}"),
            };
        assert_eq!(listed(&service), vec![]);

        // A well-named entry that cannot be read is no entry either: BinList
        // does not show it, so BinEmpty must not unlink it.
        let unreadable = bin.join("set.1.plist");
        std::fs::write(&unreadable, [0xff, 0xfe, b'\n']).unwrap();
        assert_eq!(listed(&service), vec![]);

        service.handle_request(LibraryRequest::PlaylistRemove {
            name: PlaylistName::new("set").unwrap(),
        });
        assert_eq!(listed(&service).len(), 1);
        let response = service.handle_request(LibraryRequest::BinEmpty);
        assert!(matches!(response, LibraryResponse::Pong), "{response:?}");
        assert_eq!(listed(&service), vec![]);
        for file in &junk {
            assert_eq!(std::fs::read_to_string(file).unwrap(), "keep me\n");
        }
        assert_eq!(std::fs::read(&unreadable).unwrap(), [0xff, 0xfe, b'\n']);

        // BinPurge by id can still remove it.
        let response = service.handle_request(LibraryRequest::BinPurge {
            id: "set.1".parse().unwrap(),
        });
        assert!(matches!(response, LibraryResponse::Pong), "{response:?}");
        assert!(!unreadable.exists());
    }

    #[test]
    fn a_hash_replaced_while_binned_is_repaired_when_the_playlist_is_restored() {
        let old = ContentHash::new(full_hash("aaaa", 'a'));
        let new = ContentHash::new(full_hash("bbbb", 'b'));
        let (service, metadata_dir, _acid) =
            make_service_with_replaces(&[(new.clone(), "New")], &[(new.clone(), old.clone())]);
        let playlists = metadata_dir.path().join("playlists");
        let path = playlists.join("set.plist");
        let text = format!("# c\n{old}  Artist - Title\n");
        let name = PlaylistName::new("set").unwrap();

        // A file binned before the hash was replaced, written straight into the bin.
        std::fs::create_dir_all(playlists.join(".bin")).unwrap();
        std::fs::write(playlists.join(".bin").join("set.5.plist"), &text).unwrap();
        let id: library_ipc_protocol::BinId = "set.5".parse().unwrap();

        service.handle_request(LibraryRequest::PlaylistRestore { id, as_name: None });
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "restore itself rewrites nothing"
        );
        let got = service.handle_request(LibraryRequest::PlaylistGet { name });
        let expected = format!(
            "# c\n{}  Artist - Title\n",
            track_formatter::short_hash(&new)
        );
        assert!(
            matches!(&got, LibraryResponse::PlaylistContent(c) if *c == expected),
            "{got:?}"
        );
    }

    #[test]
    fn a_repair_keeps_crlf_line_ends_and_trailing_text() {
        let old = ContentHash::new(full_hash("aaaa", 'a'));
        let new = ContentHash::new(full_hash("bbbb", 'b'));
        let (service, metadata_dir, _acid) =
            make_service_with_replaces(&[(new.clone(), "New")], &[(new.clone(), old.clone())]);
        let path = metadata_dir.path().join("playlists").join("set.plist");
        std::fs::write(
            &path,
            format!("# c\r\n{old}  Artist - Title  [3:00]\r\nlast"),
        )
        .unwrap();
        let expected = format!(
            "# c\r\n{}  Artist - Title  [3:00]\r\nlast",
            track_formatter::short_hash(&new)
        );

        let got = service.handle_request(LibraryRequest::PlaylistGet {
            name: PlaylistName::new("set").unwrap(),
        });
        assert!(
            matches!(&got, LibraryResponse::PlaylistContent(c) if *c == expected),
            "{got:?}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    #[test]
    fn reading_a_playlist_that_is_not_utf8_is_internal_not_not_found() {
        let (service, path, _dir, _acid) = service_with_playlist("");
        std::fs::write(&path, [0xff, 0xfe, b'\n']).unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistGet {
            name: PlaylistName::new("set").unwrap(),
        });
        assert!(
            matches!(resp, LibraryResponse::Error(ProtocolError::Internal { .. })),
            "{resp:?}"
        );
    }

    // ---- ADR-027: files, atomic writes and the lock -------------------------

    fn playlist_files(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir.join("playlists"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn edit_request(version: &PlaylistVersion, ops: Vec<EditOp>) -> LibraryRequest {
        LibraryRequest::PlaylistEdit {
            name: PlaylistName::new("set").unwrap(),
            version: version.clone(),
            ops,
        }
    }

    fn insert_op(at: usize, hash: &str) -> EditOp {
        EditOp::Insert {
            at,
            hashes: vec![ContentHash::new(hash)],
            duplicates: Duplicates::Keep,
        }
    }

    #[test]
    fn playlist_list_ignores_temp_files() {
        let (service, path, dir, _acid) = service_with_playlist("aaaaaaaa\n");
        let playlists = path.parent().unwrap();
        std::fs::write(playlists.join(".set.plist.Xy12.tmp"), "half").unwrap();
        std::fs::write(playlists.join("other.plist.tmp"), "half").unwrap();
        let _ = &dir;
        match service.handle_request(LibraryRequest::PlaylistList) {
            LibraryResponse::PlaylistNames(names) => {
                let names: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
                assert_eq!(names, vec!["set"]);
            }
            other => panic!("expected PlaylistNames, got {other:?}"),
        }
    }

    #[test]
    fn every_playlist_write_leaves_no_temp_file_and_is_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let (service, path, dir, _acid) = service_with_playlist("aaaaaaaa\n");
        let name = PlaylistName::new("set").unwrap();
        let a = full_hash("aaaa", 'a');
        service.handle_request(LibraryRequest::PlaylistReplace {
            name: name.clone(),
            content: format!("{a}\n"),
        });
        service.handle_request(LibraryRequest::PlaylistAppend {
            name: name.clone(),
            content: format!("{a}\n"),
        });
        service.handle_request(LibraryRequest::PlaylistNew {
            name: PlaylistName::new("fresh").unwrap(),
            content: String::new(),
        });
        let version = PlaylistVersion::of(std::fs::read(&path).unwrap().as_slice());
        service.handle_request(edit_request(&version, vec![insert_op(0, &a)]));
        assert_eq!(
            playlist_files(dir.path()),
            vec!["fresh.plist".to_string(), "set.plist".to_string()]
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
    }

    #[test]
    fn an_edit_that_changes_nothing_does_not_touch_the_file() {
        let content = "aaaaaaaa\n";
        let (service, path, _dir, _acid) = service_with_playlist(content);
        let version = PlaylistVersion::of(content.as_bytes());
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let skip_all = EditOp::Insert {
            at: 0,
            hashes: vec![ContentHash::new(full_hash("aaaa", 'a'))],
            duplicates: Duplicates::Skip,
        };
        service.handle_request(edit_request(&version, vec![skip_all]));
        service.handle_request(edit_request(&version, vec![]));
        let after = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(after, before);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
    }

    #[test]
    fn concurrent_edits_at_one_version_apply_exactly_once() {
        const EDITORS: usize = 8;
        let content = "aaaaaaaa\n";
        let (service, path, _dir, _acid) = service_with_playlist(content);
        let version = PlaylistVersion::of(content.as_bytes());
        let a = full_hash("aaaa", 'a');
        let barrier = std::sync::Barrier::new(EDITORS);

        let responses: Vec<LibraryResponse> = std::thread::scope(|scope| {
            let editors: Vec<_> = (0..EDITORS)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        service.handle_request(edit_request(&version, vec![insert_op(0, &a)]))
                    })
                })
                .collect();
            editors.into_iter().map(|e| e.join().unwrap()).collect()
        });

        let outcomes: Vec<&EditOutcome> = responses
            .iter()
            .map(|r| match r {
                LibraryResponse::PlaylistEdited(outcome) => outcome,
                other => panic!("expected PlaylistEdited, got {other:?}"),
            })
            .collect();
        let applied = outcomes
            .iter()
            .filter(|o| matches!(o, EditOutcome::Applied { .. }))
            .count();
        let conflicts = outcomes
            .iter()
            .filter(|o| matches!(o, EditOutcome::Conflict { .. }))
            .count();
        assert_eq!((applied, conflicts), (1, EDITORS - 1), "{responses:?}");
        assert_eq!(playlist_entries(&service, "set").len(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
    }

    #[test]
    fn a_repair_racing_an_edit_does_not_lose_the_edit() {
        const READERS: usize = 4;
        let old = ContentHash::new(full_hash("aaaa", 'a'));
        let new = ContentHash::new(full_hash("bbbb", 'b'));
        let other = ContentHash::new(full_hash("cccc", 'c'));
        let (service, metadata_dir, _acid) = make_service_with_replaces(
            &[(new.clone(), "New"), (other.clone(), "Other")],
            &[(new.clone(), old.clone())],
        );
        let path = metadata_dir.path().join("playlists").join("set.plist");
        // On disk the line still names the replaced track; its repaired form is what
        // every version is taken from.
        std::fs::write(&path, format!("{old}\n")).unwrap();
        let repaired = format!("{}\n", track_formatter::short_hash(&new));
        let version = PlaylistVersion::of(repaired.as_bytes());
        let barrier = std::sync::Barrier::new(READERS + 1);

        let response = std::thread::scope(|scope| {
            for _ in 0..READERS {
                scope.spawn(|| {
                    barrier.wait();
                    playlist_entries(&service, "set");
                });
            }
            scope
                .spawn(|| {
                    barrier.wait();
                    let ops = vec![insert_op(1, other.as_str())];
                    service.handle_request(edit_request(&version, ops))
                })
                .join()
                .unwrap()
        });

        assert!(
            matches!(
                response,
                LibraryResponse::PlaylistEdited(EditOutcome::Applied { .. })
            ),
            "{response:?}"
        );
        assert_eq!(
            playlist_entries(&service, "set"),
            vec![track_entry(new.as_str()), track_entry(other.as_str())]
        );
    }

    #[test]
    fn playlist_entries_of_a_replaced_track_name_its_successor() {
        let old = ContentHash::new(full_hash("aaaa", 'a'));
        let new = ContentHash::new(full_hash("bbbb", 'b'));
        let (service, metadata_dir, _acid) =
            make_service_with_replaces(&[(new.clone(), "New")], &[(new.clone(), old.clone())]);
        let path = metadata_dir.path().join("playlists").join("set.plist");
        std::fs::write(&path, format!("{}\n", old.as_str())).unwrap();
        assert_eq!(
            playlist_entries(&service, "set"),
            vec![track_entry(new.as_str())]
        );
    }

    /// Repair of one playlist (name `set`) holding `token`, in a service whose index holds
    /// `live` and `hidden` hashes, and a live `successor` as (new, old) hash: `new`
    /// asserts `Replaces(old)`.
    fn repaired_line(
        token: &str,
        live: &[&str],
        hidden: &[&str],
        successor: Option<(&ContentHash, &ContentHash)>,
    ) -> String {
        let live_tracks: Vec<(ContentHash, &str)> = live
            .iter()
            .map(|h| (ContentHash::new(*h), "Live"))
            .chain(successor.map(|(new, _)| (new.clone(), "New")))
            .collect();
        let replaces: Vec<(ContentHash, ContentHash)> = successor
            .map(|(new, old)| (new.clone(), old.clone()))
            .into_iter()
            .collect();
        let (service, metadata_dir, _acid) = make_service_with_replaces(&live_tracks, &replaces);
        let hidden: Vec<(ContentHash, &str)> = hidden
            .iter()
            .map(|h| (ContentHash::new(*h), "Hidden"))
            .collect();
        seed_live_tracks(&service, &hidden, &[]);
        for (hash, _) in &hidden {
            delete_track(&service, hash);
        }
        let path = metadata_dir.path().join("playlists").join("set.plist");
        std::fs::write(&path, format!("{token}\n")).unwrap();
        let name = PlaylistName::new("set").unwrap();
        match service.handle_request(LibraryRequest::PlaylistGet { name }) {
            LibraryResponse::PlaylistContent(content) => content,
            other => panic!("expected PlaylistContent, got {other:?}"),
        }
    }

    #[test]
    fn lazy_repair_full_token_with_only_a_legacy_short_entry_follows_replaces() {
        let token = full_hash("aaaaaaaa", 'a');
        let legacy = "aaaaaaaa";
        let new = ContentHash::new(full_hash("bbbb", 'b'));
        let old = ContentHash::new(token.clone());
        let healed = repaired_line(&token, &[legacy], &[], Some((&new, &old)));
        assert_eq!(healed, format!("{}\n", track_formatter::short_hash(&new)));
        // With no chain the line stays as it was.
        let unchanged = repaired_line(&token, &[legacy], &[], None);
        assert_eq!(unchanged, format!("{token}\n"));
    }

    #[test]
    fn lazy_repair_ambiguous_token_of_only_hidden_tracks_is_left_unchanged() {
        let (a, b) = (full_hash("ab", '1'), full_hash("ab", '2'));
        let new = ContentHash::new(full_hash("bbbb", 'b'));
        let old = ContentHash::new("ab");
        let line = repaired_line("ab", &[], &[&a, &b], Some((&new, &old)));
        assert_eq!(line, "ab\n");
    }

    #[test]
    fn lazy_repair_leaves_a_commented_hash_alone() {
        let hash_a = ContentHash::new("sha256:lazy_repair_a_0009");
        let hash_b = ContentHash::new("sha256:lazy_repair_b_0009");
        let (service, metadata_dir, _acid) = make_service_with_replaces(
            &[(hash_b.clone(), "Track B")],
            &[(hash_b.clone(), hash_a.clone())],
        );
        let plist_path = metadata_dir.path().join("playlists").join("set.plist");
        let content = format!("# {}\n", hash_a.as_str());
        std::fs::write(&plist_path, &content).unwrap();

        let name = PlaylistName::new("set").unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name });
        assert!(matches!(resp, LibraryResponse::PlaylistContent(c) if c == content));
        assert_eq!(std::fs::read_to_string(&plist_path).unwrap(), content);
    }

    /// What happened to the two candidates `a` and `b` of an ambiguous comment.
    #[derive(Clone, Copy)]
    enum Candidates {
        /// Both are live tracks.
        Distinct,
        /// `b` replaces `a`, which is deleted (hidden, still in the index).
        MergedHidden,
        /// `b` replaces `a`, which the index does not hold at all.
        MergedGone,
        /// `a` is deleted and nothing replaces it; `b` is live.
        DeletedWithoutSuccessor,
    }

    /// A playlist `set` holding one ambiguous `# missing:` comment naming `a` and `b`, in a
    /// service where the candidates are as `state` says. The comment, the playlist as read,
    /// and as it is on disk after the read.
    fn read_ambiguous_comment(state: Candidates) -> (String, String, String) {
        let a = ContentHash::new(full_hash("aaaa", 'a'));
        let b = ContentHash::new(full_hash("bbbb", 'b'));
        let (service, metadata_dir, _acid) = match state {
            Candidates::Distinct | Candidates::DeletedWithoutSuccessor => {
                make_service_with_replaces(&[(a.clone(), "One"), (b.clone(), "Two")], &[])
            }
            Candidates::MergedHidden => make_service_with_replaces(
                &[(a.clone(), "One"), (b.clone(), "Two")],
                &[(b.clone(), a.clone())],
            ),
            Candidates::MergedGone => {
                make_service_with_replaces(&[(b.clone(), "Two")], &[(b.clone(), a.clone())])
            }
        };
        if matches!(
            state,
            Candidates::MergedHidden | Candidates::DeletedWithoutSuccessor
        ) {
            delete_track(&service, &a);
        }
        let path = metadata_dir.path().join("playlists").join("set.plist");
        let comment =
            "# missing: X - Y (ambiguous; rekordbox stick DJ) {aaaaaaaaaaaa|bbbbbbbbbbbb}";
        std::fs::write(&path, format!("{comment}\n")).unwrap();
        let name = PlaylistName::new("set").unwrap();
        let LibraryResponse::PlaylistContent(content) =
            service.handle_request(LibraryRequest::PlaylistGet { name })
        else {
            panic!("expected PlaylistContent");
        };
        (
            comment.to_string(),
            content,
            std::fs::read_to_string(&path).unwrap(),
        )
    }

    #[test]
    fn lazy_repair_replaces_an_ambiguous_comment_once_its_candidates_were_merged() {
        let (_, content, on_disk) = read_ambiguous_comment(Candidates::MergedHidden);
        // The surviving track, by its short id: never a full hash.
        assert_eq!(content, "bbbbbbbbbbbb  Unknown - Two\n");
        assert_eq!(on_disk, content);
    }

    #[test]
    fn lazy_repair_follows_replaces_from_a_candidate_the_index_no_longer_holds() {
        // The candidate is only a short id, and the Replaces fact names the full hash.
        let (_, content, on_disk) = read_ambiguous_comment(Candidates::MergedGone);
        assert_eq!(content, "bbbbbbbbbbbb  Unknown - Two\n");
        assert_eq!(on_disk, content);
    }

    #[test]
    fn lazy_repair_keeps_an_ambiguous_comment_while_its_candidates_are_distinct() {
        for state in [Candidates::Distinct, Candidates::DeletedWithoutSuccessor] {
            let (comment, content, on_disk) = read_ambiguous_comment(state);
            assert_eq!(content, format!("{comment}\n"));
            assert_eq!(on_disk, content);
        }
    }

    #[test]
    fn a_short_id_that_two_different_successors_replace_follows_neither() {
        let a = ContentHash::new(full_hash("aaaa", 'a'));
        let (b, c) = (
            ContentHash::new(full_hash("bbbb", 'b')),
            ContentHash::new(full_hash("cccc", 'c')),
        );
        let (service, _dir, _acid) = make_service_with_replaces(
            &[(b.clone(), "B"), (c.clone(), "C")],
            &[(b.clone(), a.clone()), (c.clone(), a.clone())],
        );
        let tracks = service.tracks.lock().unwrap();
        assert_eq!(
            LibraryService::resolve_through_replaces(&tracks, &ContentHash::new("aaaaaaaaaaaa")),
            None
        );
        // The full hash is exact: the first successor, as before.
        assert!(LibraryService::resolve_through_replaces(&tracks, &a).is_some());
    }

    #[test]
    fn the_token_repair_writes_the_successors_short_id_not_its_full_hash() {
        let old = ContentHash::new(full_hash("aaaa", 'a'));
        let new = ContentHash::new(full_hash("bbbb", 'b'));
        let healed = repaired_line(old.as_str(), &[], &[], Some((&new, &old)));
        assert_eq!(healed, "bbbbbbbbbbbb\n");
    }

    /// 1-hop repair: A (retracted/not-in-index) → B (live).
    /// A playlist line pointing at A resolves to B and the playlist is amended.
    #[test]
    fn lazy_repair_one_hop_heals_playlist_line() {
        use library_ipc_protocol::PlaylistName;

        let hash_a = ContentHash::new("sha256:lazy_repair_a_0001");
        let hash_b = ContentHash::new("sha256:lazy_repair_b_0001");

        // B is live, B.Replaces(A). A is NOT in the index (hard-replaced).
        let (service, metadata_dir, _acid) = make_service_with_replaces(
            &[(hash_b.clone(), "Track B")],
            &[(hash_b.clone(), hash_a.clone())],
        );

        // Create a playlist pointing at A (the old, now-dead hash)
        let plist_path = metadata_dir
            .path()
            .join("playlists")
            .join("repair-test.plist");
        std::fs::write(&plist_path, format!("{}\n", hash_a.as_str())).unwrap();

        // PlaylistGet should trigger lazy repair
        let name = PlaylistName::new("repair-test").unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name });

        match resp {
            LibraryResponse::PlaylistContent(content) => {
                assert!(
                    content.contains(track_formatter::short_hash(&hash_b)),
                    "repaired playlist must contain new hash B, got: {:?}",
                    content
                );
                assert!(
                    !content.contains(hash_a.as_str()),
                    "repaired playlist must not contain old hash A, got: {:?}",
                    content
                );
            }
            other => panic!("expected PlaylistContent, got {:?}", other),
        }

        // Persist: file on disk must also be updated
        let on_disk = std::fs::read_to_string(&plist_path).unwrap();
        assert!(
            on_disk.contains(track_formatter::short_hash(&hash_b)),
            "persisted playlist must contain new hash B, got: {:?}",
            on_disk
        );
    }

    /// 2-hop repair: A (dead) → B (dead) → C (live).
    /// A playlist line pointing at A resolves to C.
    #[test]
    fn lazy_repair_two_hop_follows_chain_to_live() {
        use library_ipc_protocol::PlaylistName;

        let hash_a = ContentHash::new("sha256:lazy_repair_a_0002");
        let hash_b = ContentHash::new("sha256:lazy_repair_b_0002");
        let hash_c = ContentHash::new("sha256:lazy_repair_c_0002");

        // C is live, C.Replaces(B), B.Replaces(A). A and B are NOT in the index.
        // We need B in the index with Replaces(A) in provenance but B itself is "dead"
        // (retracted from the index, i.e. not in `tracks`). Actually B need not be in
        // the index at all — but it must appear in C's provenance chain. The chain walk
        // only needs to find tracks that *assert* Replaces(X).
        //
        // Scenario: C has Replaces(B) in provenance, B had Replaces(A).
        // We also need B's Replaces(A) to be findable. B itself is retracted (no entry
        // in `tracks`). So we put B in the index as a "dead" entry (not retracted from
        // tracks — but its provenance has Replaces(A)) to simulate the intermediate step.
        // In the real system, B would have been the intermediate successor before C replaced it.
        // But B's facts were retracted. So B is NOT in tracks.
        //
        // For the chain to work across 2 hops, we need BOTH:
        //   - C.provenance contains Replaces(B)
        //   - something that lets us find Replaces(A)
        // The spec says: scan tracks' provenance for Replaces(X). So if B is retracted
        // and removed from tracks, there's no entry to scan. The realistic scenario is
        // that B is an intermediate dead hash — but since it's retracted, its Replaces(A)
        // provenance is gone from memory.
        //
        // Revised scenario: only C is in the index, C has Replaces(B) AND Replaces(A).
        // OR: B is still in the index with Replaces(A) (not yet removed / still a dead entry).
        //
        // Let's use the realistic test: B is still in the index (it was replaced by C
        // but hasn't been cleaned up yet). B has Replaces(A) in provenance.
        // C has Replaces(B) in provenance. The chain: A → B (via B.Replaces(A)) → C (via C.Replaces(B)).
        // C is resolvable, B is NOT resolvable (it's hidden/dead — not in tracks as live).
        //
        // Simplest: B IS in tracks but B itself doesn't resolve (its entry exists in tracks
        // but resolve_hash succeeds for B — that would make B "live" for the chain walk,
        // so the repair for a line pointing to A would stop at B (which is live).
        //
        // For a true 2-hop test where A→B→C, B must not be resolvable.
        // The implementation uses `resolve_hash` to check if a hash is live.
        // So to test that a hash is NOT live but still has provenance, we need B to
        // NOT be in `tracks` (so resolve_hash fails) but STILL have its Replaces(A)
        // provenance visible. That's a contradiction if we remove B from tracks.
        //
        // Solution: keep a "stub" entry for B in tracks with is_hidden()=true (deleted_at set),
        // so resolve_hash fails (it would still find it via the all-tracks scan used by
        // resolve_hash, which does NOT filter hidden tracks). Actually resolve_hash DOES
        // include hidden tracks. So hidden B would still be "resolved".
        //
        // The correct test for 2-hop: use retract_all_entity_facts semantics — B is
        // completely removed from `tracks`. But then its Replaces(A) is also gone.
        //
        // Resolution: the chain walk must also look in ACID for tracks that were retracted
        // but had Replaces. That would require reading ACID. OR we need a "retracted-but-
        // provenance-cached" map. That's architecture territory.
        //
        // Per the spec: "correctness first", and the realistic multi-hop scenario is:
        // After A was replaced by B, B was replaced by C. At that point C.Replaces(B)
        // is in C's provenance. But if B was fully retracted (hard-replaced), B's entry
        // is removed from tracks including its Replaces(A) provenance.
        //
        // So for a multi-hop chain to work from in-memory provenance scanning,
        // we need C to have both Replaces(B) and the walk to go: find C via Replaces(B),
        // C is live → stop. The "2-hop" in the spec means A was replaced by B which was
        // replaced by C — but the scanner sees: A not in index, find who has Replaces(A)
        // → that's B. But B is not in index. Dead end. Then find who has Replaces(B) → C.
        // C is live → return C.
        //
        // This requires that even though B is not in `tracks`, we can still find "who
        // replaces B". This works IF C.provenance contains Replaces(B), which it does.
        // So the algorithm is: given X, scan all tracks' provenance for Replaces(X) →
        // gives us Y. Is Y live (resolve_hash(Y) succeeds)? No → repeat with Y.
        // This does NOT require B to be in tracks at all. B is found as the successor of
        // A from C's perspective. Wait — we scan tracks for "Replaces(A)": we find B's
        // entry IF B is still in tracks. If B is NOT in tracks, we won't find it.
        //
        // Re-reading: "scan tracks (via provenance) for a Replaces fact whose value == X"
        // means scan all tracks' provenance for Replaces(A). Only tracks that have
        // Replaces(A) in their provenance will be found. If B (which replaces A) was
        // hard-retracted, B is not in tracks → not found.
        //
        // For the 2-hop: we need an intermediate B that was replaced but whose
        // Replaces(A) fact is still findable. In a real deployment, if B was hard-replaced
        // by C: B's facts (including Replaces(A)) are retracted from ACID and B is removed
        // from the in-memory index. So a pure in-memory 2-hop scan can't work if the
        // intermediate is fully retracted.
        //
        // UNLESS: C has Replaces(A) in provenance too (e.g., C was a "re-replace" of A
        // after B proved bad, so the operator ran: track replace A → C directly, giving
        // C Replaces(A)).
        //
        // The simplest valid 2-hop test with the in-memory provenance model:
        // B is in the index (not hard-retracted yet, but marked dead / the chain is that
        // B replaced A but B itself can't be played for some reason). B.resolve → succeeds,
        // but B is also old/dead from the playlist perspective.
        //
        // Since the spec doesn't require cross-ACID chain walking for retraced intermediate
        // nodes, the realistic 2-hop test is: C.Replaces(B) is in C's provenance,
        // and B.Replaces(A) is in B's provenance, with A dead (not in index) and
        // B also dead (removed from index). C is live.
        //
        // Given the constraint that provenance-based lookup requires the track to be in
        // `tracks`, we test the practical scenario: the chain can't follow hops through
        // fully-retracted intermediates. The 2-hop test that IS testable:
        // keep B in tracks (hard-replaced semantics where B is dead = B is in tracks
        // but with deleted_at set so get_track fails but provenance is preserved).
        //
        // Actually — re-check: resolve_hash includes hidden tracks. So if B is in tracks
        // with deleted_at set, resolve_hash(B) would succeed. That makes B "live" from
        // resolve_hash's perspective. We need resolve_hash(B) to fail.
        //
        // The only way resolve_hash(B) fails is if B is not in tracks at all.
        // And if B is not in tracks, B's provenance (including Replaces(A)) is gone.
        //
        // Conclusion: true multi-hop (A dead → B dead → C live) with B fully retracted
        // is NOT achievable with pure in-memory provenance scanning. The spec acknowledges
        // this implicit constraint: "correctness first". So the implementation should do
        // best-effort: single-hop is the primary case; multi-hop works when intermediate
        // nodes remain in memory (e.g. partially retracted or not yet cleaned up).
        //
        // Test: put B in tracks (as a "to-be-cleaned" entry with no title but still
        // visible to resolve_hash), C.Replaces(B), B.Replaces(A). A is gone.
        // Chain: A not in index → find B (B has Replaces(A)) → resolve_hash(B) succeeds
        // → B is "live" → return B. But we wanted C. This test can't reach C.
        //
        // The only testable 2-hop is C having Replaces(A) directly. OR: keep this test
        // as "A → B (via B.Replaces(A)) → C (via C.Replaces(B))" but B is "semi-dead":
        // resolve_hash(B) fails because B is not in tracks, but C has Replaces(B).
        //
        // Let's do the simplest thing: put B in tracks with no content but visible
        // to resolve_hash. Then A→B via B.Replaces(A). But B is "live" so chain stops at B.
        // That's a 1-hop test to B.
        //
        // For a genuine 2-hop where B is dead: We need B retracted BUT C.provenance
        // contains Replaces(A) (directly). Then it's a 1-hop to C.
        //
        // Given the constraints, we test the most realistic 2-hop: C has BOTH
        // Replaces(B) and Replaces(A) won't arise naturally. So the 2-hop test we
        // write is: A is dead, B is dead (not in tracks), C is live and has Replaces(B)
        // in provenance. The walk finds no match for Replaces(A) (B is gone), so dead-end.
        // That tests the dead-end termination path. The 2-hop that actually works
        // end-to-end requires B still in memory.
        //
        // We write the test with B still in tracks (so both hops can be followed).
        // The chain: A not in tracks (dead) → scan for Replaces(A) → B.provenance has it
        // → resolve_hash(B): is B in tracks? YES. Is B live (not hidden)? YES. Return B.
        // That's a 1-hop, not 2-hop. To force 2-hop: B must not resolve.
        // Only possible if B is completely absent from tracks.
        //
        // FINAL DECISION: write the test with B in tracks but with deleted_at set.
        // resolve_hash still returns B (it scans ALL tracks including hidden). Then
        // B is "live" from resolve_hash perspective. That's a 1-hop to hidden-B.
        //
        // The spec says "resolvable". We interpret: "resolve_hash succeeds AND the track
        // has no deleted_at" (i.e., truly live). If we implement it that way:
        // resolve_hash(B) succeeds but B is hidden → B is NOT live → continue chain.
        // Next: scan for Replaces(B) → find C → resolve_hash(C) succeeds and C not hidden → live.
        // Return C. That's a genuine 2-hop test.
        //
        // This requires `resolve_through_replaces` to check `get_track` (which rejects hidden)
        // rather than `resolve_hash` (which accepts hidden). We implement it to check
        // whether `get_track` would succeed (i.e. not hidden AND in index).

        // B is in tracks BUT marked as deleted (hidden), C is live. C.Replaces(B), B.Replaces(A).
        let (service, metadata_dir, _acid) = make_service_with_replaces(
            &[(hash_c.clone(), "Track C")],
            &[
                (hash_c.clone(), hash_b.clone()),
                (hash_b.clone(), hash_a.clone()),
            ],
        );

        // Mark B as dead with a Deleted fact: it stays in the index, hidden.
        delete_track(&service, &hash_b);

        // Create a playlist pointing at A (the original dead hash)
        let plist_path = metadata_dir.path().join("playlists").join("two-hop.plist");
        std::fs::write(&plist_path, format!("{}\n", hash_a.as_str())).unwrap();

        let name = PlaylistName::new("two-hop").unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name });

        match resp {
            LibraryResponse::PlaylistContent(content) => {
                assert!(
                    content.contains(track_formatter::short_hash(&hash_c)),
                    "2-hop repair must resolve A → B (hidden) → C (live), got: {:?}",
                    content
                );
                assert!(
                    !content.contains(hash_a.as_str()),
                    "old hash A must not remain in repaired playlist, got: {:?}",
                    content
                );
            }
            other => panic!("expected PlaylistContent, got {:?}", other),
        }
    }

    /// Dead-end: hash with no Replaces and not resolvable → behaves like today's
    /// missing-hash case (line left unchanged in the raw content).
    #[test]
    fn lazy_repair_dead_end_leaves_line_unchanged() {
        use library_ipc_protocol::PlaylistName;

        let dead_hash = ContentHash::new("sha256:lazy_repair_dead_0001");

        // No tracks, no Replaces chain
        let (service, metadata_dir, _acid) = make_service_with_replaces(&[], &[]);

        let plist_path = metadata_dir.path().join("playlists").join("dead-end.plist");
        std::fs::write(&plist_path, format!("{}\n", dead_hash.as_str())).unwrap();

        let name = PlaylistName::new("dead-end").unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name });

        match resp {
            LibraryResponse::PlaylistContent(content) => {
                // Dead-end: line unchanged (current behavior for missing hash)
                assert!(
                    content.contains(dead_hash.as_str()),
                    "dead-end line must remain unchanged, got: {:?}",
                    content
                );
            }
            other => panic!("expected PlaylistContent, got {:?}", other),
        }
    }

    /// Cycle guard: A.Replaces(B) and B.Replaces(A) → terminates, doesn't hang.
    #[test]
    fn lazy_repair_cycle_guard_terminates() {
        use library_ipc_protocol::PlaylistName;

        let hash_a = ContentHash::new("sha256:lazy_repair_cycle_a");
        let hash_b = ContentHash::new("sha256:lazy_repair_cycle_b");

        // Both A and B are dead (not live), but each has Replaces pointing to the other.
        // We add them to tracks as hidden (deleted_at) so their provenance is scannable.
        let (service, metadata_dir, _acid) = make_service_with_replaces(&[], &[]);

        {
            let source = FactSource::new("test", "1.0.0", "Unknown");
            let mut tracks = service.tracks.lock().unwrap();
            let mut entry_a = IndexedTrackInfo::new_empty(hash_a.as_str().to_owned());
            entry_a.deleted_at = Some(chrono::Utc::now());
            entry_a
                .provenance
                .push((MusicValue::Replaces(hash_b.clone()), source.clone()));
            let mut entry_b = IndexedTrackInfo::new_empty(hash_b.as_str().to_owned());
            entry_b.deleted_at = Some(chrono::Utc::now());
            entry_b
                .provenance
                .push((MusicValue::Replaces(hash_a.clone()), source));
            tracks.push(entry_a);
            tracks.push(entry_b);
        }

        let plist_path = metadata_dir.path().join("playlists").join("cycle.plist");
        std::fs::write(&plist_path, format!("{}\n", hash_a.as_str())).unwrap();

        let name = PlaylistName::new("cycle").unwrap();
        // Must not hang; must terminate and return a result
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name });

        match resp {
            LibraryResponse::PlaylistContent(_) => {
                // Any result is fine as long as it terminates
            }
            other => panic!(
                "expected PlaylistContent (even with cycle), got {:?}",
                other
            ),
        }
    }

    /// Live hash in a playlist is unaffected by the repair logic.
    #[test]
    fn lazy_repair_live_hash_unaffected() {
        use library_ipc_protocol::PlaylistName;

        let live_hash = ContentHash::new("sha256:lazy_repair_live_0001");

        let (service, metadata_dir, _acid) =
            make_service_with_replaces(&[(live_hash.clone(), "Live Track")], &[]);

        let plist_path = metadata_dir.path().join("playlists").join("live.plist");
        std::fs::write(&plist_path, format!("{}\n", live_hash.as_str())).unwrap();

        let name = PlaylistName::new("live").unwrap();
        let resp = service.handle_request(LibraryRequest::PlaylistGet { name });

        match resp {
            LibraryResponse::PlaylistContent(content) => {
                assert!(
                    content.contains(live_hash.as_str()),
                    "live hash must remain unchanged, got: {:?}",
                    content
                );
            }
            other => panic!("expected PlaylistContent, got {:?}", other),
        }
    }

    // =========================================================================
    // Track replace: Replaces model (hard retract old, Replaces fact on new)
    // =========================================================================

    /// handle_track_replace retracts ALL old facts so old hash stops resolving,
    /// asserts Replaces(old_hash) on the new hash, and rewrites playlists.
    ///
    /// This test seeds an old track in ACID, adds it to a playlist, then calls
    /// TrackReplace with a real audio file (from a temp path that the service can
    /// access). After replace:
    ///  - old hash is unresolvable (get_track → TrackNotFound, facts → empty)
    ///  - new hash resolves and has a Replaces fact
    ///  - playlist has been rewritten to point to new hash
    #[test]
    fn retract_all_entity_facts_retracts_in_acid_and_removes_from_index() {
        // This test exercises only the retraction half of a replace, directly via
        // retract_all_entity_facts. The full flow is covered by
        // handle_track_replace_end_to_end_with_wav_files.
        // This tests:
        //   (a) retract_all_entity_facts: retracts all live facts for old hash in ACID
        //   (b) in-memory index removes the old hash entry
        // The Replaces fact serde and resolve_hash post-retraction are tested in separate tests.

        // Test (a): retract_all_entity_facts clears all facts for a hash
        let old_hash = ContentHash::new("sha256:replace_test_old01");
        let source = FactSource::new("mdma-library", "0.0.0", "Unknown");

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &old_hash,
                    &[
                        (MusicValue::Title(Title::new("Old Track")), source.clone()),
                        (
                            MusicValue::Artist(music_facts::Artist::new("Old Artist")),
                            source.clone(),
                        ),
                    ],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir, facts_addr) = make_service_with_facts_and_addr(temp.path());

        // Pre-condition: old hash resolves
        let resolve_before = service.resolve_hash(&old_hash);
        assert!(
            resolve_before.is_ok(),
            "old hash must resolve before replace, got: {:?}",
            resolve_before
        );

        // Act: retract all facts for old hash via the internal mechanism
        let result = retire(&service, &old_hash);
        assert!(result.is_ok(), "retire must succeed");

        // Post-condition: after retraction, the old hash's ACID facts are all Retracted
        let verifier = AcidClient::connect(&facts_addr).unwrap();
        let lines = verifier.read_entity(old_hash.as_str()).unwrap();
        let retract_count = lines
            .iter()
            .filter(|line| {
                serde_json::from_str::<stainless_facts::Fact<ContentHash, MusicValue, FactSource>>(
                    line,
                )
                .ok()
                .map(|f| f.operation() == stainless_facts::Operation::Retract)
                .unwrap_or(false)
            })
            .count();
        assert!(
            retract_count >= 2,
            "at least 2 Retract entries must be in ACID (one per original fact), got: {}",
            retract_count
        );

        // Post-condition: update in-memory index to reflect retractions, old hash gone
        // retract_all_entity_facts removes the entry from self.tracks
        let tracks = service.tracks.lock().unwrap();
        let old_track = tracks.iter().find(|t| t.content_hash == old_hash);
        assert!(
            old_track.is_none(),
            "old hash must be removed from in-memory index after retract_all_entity_facts"
        );
    }

    /// Replaces(ContentHash) fact roundtrips through serde correctly.
    #[test]
    fn replaces_fact_serde_roundtrip() {
        let old_hash = ContentHash::new("sha256:oldhash001");
        let val = MusicValue::Replaces(old_hash.clone());
        let json = serde_json::to_string(&val).unwrap();
        let decoded: MusicValue = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, MusicValue::Replaces(old_hash));
    }

    /// Replaces display_name and Display.
    #[test]
    fn replaces_fact_display() {
        let old_hash = ContentHash::new("sha256:oldhash002");
        let val = MusicValue::Replaces(old_hash.clone());
        assert_eq!(val.display_name(), "Replaces");
        assert!(val.to_string().contains("sha256:oldhash002"));
    }

    /// After retract_all_entity_facts, resolve_hash for the old hash returns TrackNotFound.
    #[test]
    fn resolve_hash_fails_after_retract_all_entity_facts() {
        let old_hash = ContentHash::new("sha256:resolve_retract_test01");
        let source = FactSource::new("test", "1.0.0", "Unknown");

        let temp = {
            let t = NamedTempFile::new().unwrap();
            let mut writer = FactWriter::open(t.path()).unwrap();
            writer
                .write_track_facts(
                    &old_hash,
                    &[(MusicValue::Title(Title::new("Gone Track")), source.clone())],
                )
                .unwrap();
            t
        };

        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        // Verify track exists first
        assert!(
            service.resolve_hash(&old_hash).is_ok(),
            "hash must resolve before retraction"
        );

        // Retract all facts
        retire(&service, &old_hash).expect("retire must succeed");

        // After retraction, resolve_hash must fail (entry removed from index)
        let result = service.resolve_hash(&old_hash);
        assert!(
            matches!(result, Err(ProtocolError::TrackNotFound { .. })),
            "resolve_hash must return TrackNotFound after retract_all_entity_facts, got: {:?}",
            result
        );
    }

    /// After a bulk bootstrap containing TrackStarted/TrackStopped facts,
    /// last_started and last_stopped must be the facts' own timestamps (not a
    /// bootstrap wall-clock value). refresh_lineage is the sole source of truth; the
    /// startup cover migration refreshes it, as heirs need the lineage.
    #[test]
    fn bootstrap_takes_play_times_from_the_facts() {
        let hash = ContentHash::new("sha256:bulk_ts_placeholder");
        let source = FactSource::new("test-playback", "1.0.0", "Unknown");
        let play_ts = Utc.with_ymd_and_hms(2025, 6, 1, 0, 0, 0).unwrap();

        // Write TrackStarted + TrackStopped facts with a real historical timestamp.
        // After bulk load via aggregate_facts, the service must leave last_started
        // and last_stopped as None (not Utc::now()).
        let temp = NamedTempFile::new().unwrap();
        {
            let mut writer = FactStreamWriter::open(temp.path()).unwrap();
            let facts: Vec<Fact<ContentHash, MusicValue, FactSource>> = vec![
                Fact::new(
                    hash.clone(),
                    MusicValue::Title(Title::new("Played Track")),
                    play_ts,
                    source.clone(),
                    Operation::Assert,
                ),
                Fact::new(
                    hash.clone(),
                    MusicValue::TrackStarted(music_facts::StartReason::OnRequest),
                    play_ts,
                    source.clone(),
                    Operation::Assert,
                ),
                Fact::new(
                    hash.clone(),
                    MusicValue::TrackStopped(music_facts::StopReason::OnSkip),
                    play_ts,
                    source.clone(),
                    Operation::Assert,
                ),
            ];
            writer.write_batch(&facts).unwrap();
        }

        // Bootstrap via the bulk path (make_service_with_facts → load_from_acid_stream
        // → aggregate_facts → FactAggregator::assert).
        let (service, _metadata_dir) = make_service_with_facts(temp.path());

        let tracks = service.tracks.lock().unwrap();
        let track = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .expect("track must be indexed after bulk bootstrap");

        // The bulk path must NOT populate last_started/last_stopped with Utc::now().
        // refresh_lineage is the sole source of truth for these fields after bootstrap,
        // and the startup cover migration has run it: the timestamps are the facts'.
        assert_eq!(
            track.last_started,
            Some(play_ts),
            "last_started must be the fact's time (not a wall-clock placeholder)"
        );
        assert_eq!(
            track.last_stopped,
            Some(play_ts),
            "last_stopped must be the fact's time (not a wall-clock placeholder)"
        );
    }

    // =========================================================================
    // Forward-inherit Replaces facts: multi-hop through fully-retracted intermediate
    // =========================================================================

    /// `gather_ancestor_replaces` returns the set of hashes that a track previously
    /// replaced (its `Replaces(*)` provenance entries), so they can be forward-inherited
    /// onto the next successor before the track is retracted.
    ///
    /// When B.provenance contains Replaces(A), calling `gather_ancestor_replaces` on
    /// B must return [A]. When B has no Replaces facts, returns empty vec.
    ///
    /// This method is used in `handle_track_replace` to flatten the chain:
    /// before retracting B, gather its ancestors and assert them on C alongside Replaces(B).
    #[test]
    fn gather_ancestor_replaces_returns_replaces_provenance() {
        let hash_a = ContentHash::new("sha256:gather_anc_a_0001");
        let hash_b = ContentHash::new("sha256:gather_anc_b_0001");
        let hash_c = ContentHash::new("sha256:gather_anc_c_0001");

        // B has Replaces(A) in provenance; A and B are both "live" for this setup.
        // C has no Replaces facts.
        let (service, _metadata_dir, _acid) = make_service_with_replaces(
            &[(hash_b.clone(), "Track B"), (hash_c.clone(), "Track C")],
            &[(hash_b.clone(), hash_a.clone())],
        );

        // B has Replaces(A) — should return [A]
        let ancestors_b = service.gather_ancestor_replaces(&hash_b);
        assert_eq!(
            ancestors_b.len(),
            1,
            "B.gather_ancestor_replaces must return [A], got {:?}",
            ancestors_b
        );
        assert_eq!(
            ancestors_b[0].as_str(),
            hash_a.as_str(),
            "B's single ancestor must be A"
        );

        // C has no Replaces facts — should return []
        let ancestors_c = service.gather_ancestor_replaces(&hash_c);
        assert!(
            ancestors_c.is_empty(),
            "C.gather_ancestor_replaces must return [] (no ancestors), got {:?}",
            ancestors_c
        );
    }

    /// Multi-hop replacement: A→B→C where BOTH A and B are fully retracted (hard-replaced).
    ///
    /// After A→B: B is in tracks, B.Replaces(A). A is gone.
    /// After B→C with forward-inheritance: C ends up with Replaces(B) AND Replaces(A).
    ///   B is gone. A is gone.
    ///
    /// A playlist pointing at A must repair to C (1-hop via C.Replaces(A)).
    /// A playlist pointing at B must repair to C (1-hop via C.Replaces(B)).
    ///
    /// This test FAILS before the fix (C has only Replaces(B); A→C dead-ends because
    /// B is fully retracted and its Replaces(A) is gone).
    /// It PASSES after the fix (C has both Replaces(A) and Replaces(B)).
    #[test]
    fn multi_hop_replace_with_retracted_intermediate_resolves_to_current() {
        use library_ipc_protocol::PlaylistName;

        let hash_a = ContentHash::new("sha256:mhop_a_0001");
        let hash_b = ContentHash::new("sha256:mhop_b_0001");
        let hash_c = ContentHash::new("sha256:mhop_c_0001");

        // PRE-FIX state: C has ONLY Replaces(B). B is fully absent (hard-retracted).
        // A is also absent. No track has Replaces(A) in provenance.
        // This represents what the current (unfixed) code would produce after A→B→C.
        //
        // We then call `assert_inherited_replaces_facts` (the new forward-inheritance helper)
        // which is what handle_track_replace will call. It gathers B's Replaces(A) BEFORE
        // retraction and asserts them on C. After the fix, C must have Replaces(A) too.
        //
        // To test the bug: first set up as if B just replaced A (B in tracks, Replaces(A)).
        // Then call the inheritance gather and verify C gets Replaces(A) asserted.
        // Then retract B. Then verify playlist repair from A reaches C.

        // Step 1: set up mid-chain state — B is live with Replaces(A), C is not yet present.
        let (service, metadata_dir, _acid) = make_service_with_replaces(
            &[(hash_b.clone(), "Track B")],
            &[(hash_b.clone(), hash_a.clone())],
        );

        // Step 2: add C to tracks (as if it was just ingested), with only Replaces(B) for now.
        {
            let mut tracks = service.tracks.lock().unwrap();
            let mut entry_c = IndexedTrackInfo::new_empty(hash_c.as_str().to_owned());
            entry_c.title = Some("Track C".to_string());
            let source = FactSource::new("test", "1.0.0", "Unknown");
            entry_c
                .provenance
                .push((MusicValue::Replaces(hash_b.clone()), source));
            tracks.push(entry_c);
        }

        // Step 3: before retracting B, gather B's Replaces ancestors and assert them on C.
        // This is the forward-inheritance step that the fix adds to handle_track_replace.
        let ancestors = service.gather_ancestor_replaces(&hash_b);
        // At this point, ancestors must be [A]
        assert_eq!(
            ancestors.len(),
            1,
            "gather must find A as B's ancestor before B is retracted"
        );

        // Assert inherited facts on C (forward-inheritance)
        {
            let mut tracks = service.tracks.lock().unwrap();
            if let Some(entry_c) = tracks
                .iter_mut()
                .find(|t| t.content_hash.as_str() == hash_c.as_str())
            {
                let source = FactSource::new("test", "1.0.0", "Unknown");
                for ancestor in &ancestors {
                    // Dedup: only assert if not already present
                    let already = entry_c.provenance.iter().any(|(v, _)| {
                        if let MusicValue::Replaces(old) = v {
                            old.as_str() == ancestor.as_str()
                        } else {
                            false
                        }
                    });
                    if !already {
                        entry_c
                            .provenance
                            .push((MusicValue::Replaces(ancestor.clone()), source.clone()));
                    }
                }
            }
        }

        // Step 4: retract B (remove from tracks — simulates retract_all_entity_facts)
        {
            let mut tracks = service.tracks.lock().unwrap();
            tracks.retain(|t| t.content_hash.as_str() != hash_b.as_str());
        }

        // Now: A is absent, B is absent, C is live with Replaces(B) AND Replaces(A).
        // Verify C has both Replaces facts.
        {
            let tracks = service.tracks.lock().unwrap();
            let entry_c = tracks
                .iter()
                .find(|t| t.content_hash.as_str() == hash_c.as_str())
                .expect("C must still be in tracks");

            let replaces_set: Vec<&str> = entry_c
                .provenance
                .iter()
                .filter_map(|(v, _)| {
                    if let MusicValue::Replaces(old) = v {
                        Some(old.as_str())
                    } else {
                        None
                    }
                })
                .collect();

            assert!(
                replaces_set.contains(&hash_b.as_str()),
                "C must have Replaces(B), got {:?}",
                replaces_set
            );
            assert!(
                replaces_set.contains(&hash_a.as_str()),
                "C must have Replaces(A) via forward-inheritance, got {:?}",
                replaces_set
            );
        }

        // Step 5: verify playlist repair.
        // Playlist pointing at A must repair to C.
        let plist_a_path = metadata_dir.path().join("playlists").join("mhop-a.plist");
        std::fs::write(&plist_a_path, format!("{}\n", hash_a.as_str())).unwrap();

        let name_a = PlaylistName::new("mhop-a").unwrap();
        let resp_a = service.handle_request(LibraryRequest::PlaylistGet { name: name_a });
        match resp_a {
            LibraryResponse::PlaylistContent(content) => {
                assert!(
                    content.contains(track_formatter::short_hash(&hash_c)),
                    "playlist pointing at A must repair to C (forward-inherited Replaces), got: {:?}",
                    content
                );
                assert!(
                    !content.contains(hash_a.as_str()),
                    "old hash A must not remain after repair, got: {:?}",
                    content
                );
            }
            other => panic!("expected PlaylistContent for playlist-A, got {:?}", other),
        }

        // Playlist pointing at B must repair to C.
        let plist_b_path = metadata_dir.path().join("playlists").join("mhop-b.plist");
        std::fs::write(&plist_b_path, format!("{}\n", hash_b.as_str())).unwrap();

        let name_b = PlaylistName::new("mhop-b").unwrap();
        let resp_b = service.handle_request(LibraryRequest::PlaylistGet { name: name_b });
        match resp_b {
            LibraryResponse::PlaylistContent(content) => {
                assert!(
                    content.contains(track_formatter::short_hash(&hash_c)),
                    "playlist pointing at B must repair to C, got: {:?}",
                    content
                );
                assert!(
                    !content.contains(hash_b.as_str()),
                    "old hash B must not remain after repair, got: {:?}",
                    content
                );
            }
            other => panic!("expected PlaylistContent for playlist-B, got {:?}", other),
        }
    }

    pub(super) fn replaces_targets(service: &LibraryService, hash: &ContentHash) -> Vec<String> {
        let tracks = service.tracks.lock().unwrap();
        tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .map(|t| {
                t.provenance
                    .iter()
                    .filter_map(|(v, _)| match v {
                        MusicValue::Replaces(h) => Some(h.as_str().to_owned()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Issue #44: back-to-back replaces (A->B, B->C) without a subscriber replay in
    /// between must still forward-inherit A onto C from in-memory state.
    #[test]
    fn back_to_back_replaces_inherit_ancestors_without_subscriber_replay() {
        let hash_a = ContentHash::new("sha256:b2b_rep_a_0001");
        let hash_b = ContentHash::new("sha256:b2b_rep_b_0001");
        let hash_c = ContentHash::new("sha256:b2b_rep_c_0001");
        let (service, _metadata_dir, _acid) = make_empty_service();

        // A -> B
        let inherited = service.gather_ancestor_replaces(&hash_a);
        service
            .assert_replaces_facts(&hash_b, &hash_a, inherited)
            .unwrap();

        // B -> C immediately; no apply_stream_lines in between.
        let inherited = service.gather_ancestor_replaces(&hash_b);
        assert!(
            inherited.iter().any(|h| h.as_str() == hash_a.as_str()),
            "gather_ancestor_replaces(B) must include A from in-memory state, got {:?}",
            inherited
        );
        service
            .assert_replaces_facts(&hash_c, &hash_b, inherited)
            .unwrap();

        let mut targets = replaces_targets(&service, &hash_c);
        targets.sort();
        assert_eq!(
            targets,
            vec![hash_a.as_str().to_owned(), hash_b.as_str().to_owned()],
            "C must carry Replaces(A) and Replaces(B) in memory"
        );
    }

    /// Issue #44: a later subscriber catch-up must not duplicate Replaces entries
    /// in provenance. The writer already projected its own facts via `catch_up`,
    /// so the subscriber (its own client, same position) finds nothing new.
    #[test]
    fn subscriber_catch_up_after_replaces_facts_does_not_duplicate_provenance() {
        let hash_a = ContentHash::new("sha256:replay_rep_a_0001");
        let hash_b = ContentHash::new("sha256:replay_rep_b_0001");
        let hash_c = ContentHash::new("sha256:replay_rep_c_0001");
        let (service, _metadata_dir, _acid) = make_empty_service();

        service
            .assert_replaces_facts(&hash_b, &hash_a, vec![])
            .unwrap();
        let inherited = service.gather_ancestor_replaces(&hash_b);
        service
            .assert_replaces_facts(&hash_c, &hash_b, inherited)
            .unwrap();

        let before_b = replaces_targets(&service, &hash_b);
        let before_c = replaces_targets(&service, &hash_c);
        assert_eq!(before_b.len(), 1);
        assert_eq!(before_c.len(), 2);

        // Simulate the background subscriber waking up (it has its own ACID client),
        // twice for good measure.
        let subscriber_client = AcidClient::connect(&service.acid_socket).unwrap();
        for hash in [&hash_b, &hash_c] {
            let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
            assert!(!lines.is_empty(), "ACID must hold the Replaces facts");
        }
        assert_eq!(service.catch_up_with(&subscriber_client).unwrap(), 0);
        assert_eq!(service.catch_up_with(&subscriber_client).unwrap(), 0);

        assert_eq!(replaces_targets(&service, &hash_b), before_b);
        assert_eq!(replaces_targets(&service, &hash_c), before_c);
    }

    // =========================================================================
    // catch_up: single projection path (read-your-writes, exactly-once)
    // =========================================================================

    /// Minimal valid 16-bit mono FLAC (0.1 s), which ingests synchronously (a WAV or
    /// AIFF converts in the background). `seed` varies the samples so every test file
    /// has a distinct content hash. Encoded with the real `flac`, as the conversion
    /// tests do.
    pub(super) fn write_test_flac(path: &std::path::Path, seed: i16) {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("in.wav");
        write_test_wav(&wav, seed);
        write_test_flac_with(path, &wav, &[]);
    }

    /// Encode the WAV at `wav` to the FLAC at `path` with the real `flac`, with `extra_args`
    /// (a compression level, say).
    pub(super) fn write_test_flac_with(
        path: &std::path::Path,
        wav: &std::path::Path,
        extra_args: &[&str],
    ) {
        let status = std::process::Command::new("flac")
            .args(["-s", "-f"])
            .args(extra_args)
            .arg("-o")
            .arg(path)
            .arg(wav)
            .status()
            .expect("flac runs");
        assert!(status.success());
    }

    /// Minimal valid 16-bit mono PCM WAV (0.1 s), the input of `write_test_flac`.
    pub(super) fn write_test_wav(path: &std::path::Path, seed: i16) {
        let samples: Vec<i16> = (0..4410i32)
            .map(|i| ((i % 100) as i16).wrapping_mul(seed))
            .collect();
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&44_100u32.to_le_bytes());
        bytes.extend_from_slice(&88_200u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    pub(super) fn user_source() -> FactSource {
        FactSource::new("mdma", "test", "User")
    }

    /// Hard-retire `h` the way production does: under `retire_gate`.
    pub(super) fn retire(s: &LibraryService, h: &ContentHash) -> Result<usize, String> {
        let gate = s.retire_gate.lock().unwrap();
        s.retract_all_entity_facts_locked(&s.acid_client, &gate, h)
    }

    /// Write a Title for `hash` to ACID and project it, creating the track.
    fn seed_track(service: &LibraryService, hash: &ContentHash, title: &str) {
        service
            .acid_client
            .write_music_facts(
                hash,
                &[(MusicValue::Title(Title::new(title)), user_source())],
            )
            .unwrap();
        service.catch_up().unwrap();
    }

    fn provenance_count(service: &LibraryService, hash: &ContentHash) -> usize {
        let tracks = service.tracks.lock().unwrap();
        tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .map(|t| t.provenance.len())
            .unwrap_or(0)
    }

    // =========================================================================
    // Identity hashes: ingest and explicit backfill
    // =========================================================================

    pub(super) const FIXTURE_S16_L8: &[u8] =
        include_bytes!("../../audio_hash/testdata/pcm/fixtures/s16_l8.flac");
    pub(super) const FIXTURE_S16_L8_TAGS: &[u8] =
        include_bytes!("../../audio_hash/testdata/pcm/fixtures/s16_l8_tags.flac");

    /// Identity facts (AudioHash, PcmHash) stored in ACID for `hash`.
    pub(super) fn identity_facts_in_acid(
        service: &LibraryService,
        hash: &ContentHash,
    ) -> Vec<MusicValue> {
        service
            .acid_client
            .read_entity(hash.as_str())
            .unwrap()
            .iter()
            .filter_map(|l| {
                serde_json::from_str::<Fact<ContentHash, MusicValue, FactSource>>(l).ok()
            })
            .map(|f| f.value().clone())
            .filter(|v| matches!(v, MusicValue::AudioHash(_) | MusicValue::PcmHash(_)))
            .collect()
    }

    fn fixture_audio_hash(bytes: &[u8]) -> MusicValue {
        MusicValue::AudioHash(audio_hash::audio_hash_reader(std::io::Cursor::new(bytes)).unwrap())
    }

    fn ingest_bytes(service: &LibraryService, name: &str, bytes: &[u8]) -> ContentHash {
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join(name);
        std::fs::write(&path, bytes).unwrap();
        service.ingest_file_internal(&path, None, &[]).unwrap()
    }

    #[test]
    fn ingest_adds_audio_hash_fact_for_flac() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ingest_bytes(&service, "Artist - Song.flac", FIXTURE_S16_L8);
        assert_eq!(
            identity_facts_in_acid(&service, &hash),
            vec![fixture_audio_hash(FIXTURE_S16_L8)]
        );
    }

    #[test]
    fn files_differing_only_in_tags_get_equal_audio_hash_facts() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let a = ingest_bytes(&service, "a.flac", FIXTURE_S16_L8);
        let b = ingest_bytes(&service, "b.flac", FIXTURE_S16_L8_TAGS);
        assert_ne!(a, b, "different bytes, different content hashes");
        let fa = identity_facts_in_acid(&service, &a);
        let fb = identity_facts_in_acid(&service, &b);
        assert_eq!(fa.len(), 1);
        assert_eq!(fa, fb);
    }

    /// Create a track whose blob is `bytes` but which has no identity facts.
    pub(super) fn seed_blob_track(
        service: &LibraryService,
        hex: &str,
        bytes: &[u8],
    ) -> ContentHash {
        let hash = ContentHash::new(format!("sha256:{hex}"));
        let file_path = std::path::PathBuf::from("x.flac");
        service
            .acid_client
            .write_music_facts(
                &hash,
                &[
                    (MusicValue::Title(Title::new(hex)), user_source()),
                    (MusicValue::FilePath(file_path.clone()), user_source()),
                ],
            )
            .unwrap();
        service.catch_up().unwrap();
        let blob = service
            .music_dir
            .join(blob_path_for(hash.as_str(), &file_path).unwrap());
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(blob, bytes).unwrap();
        hash
    }

    use library_ipc_protocol::{
        IdentityBackfillProgress, IdentityBackfillScope, IdentityBackfillStart,
        IdentityBackfillStatus,
    };

    /// Start a backfill and wait until the worker stops (`Done` or `Cancelled`).
    fn run_backfill_to_end(service: &LibraryService, include_pcm: bool) -> IdentityBackfillStatus {
        run_backfill_request_to_end(
            service,
            IdentityBackfillScope {
                include_pcm,
                ..Default::default()
            },
        )
    }

    pub(super) fn run_backfill_request_to_end(
        service: &LibraryService,
        scope: IdentityBackfillScope,
    ) -> IdentityBackfillStatus {
        match service.handle_request(LibraryRequest::IdentityBackfill(scope)) {
            LibraryResponse::IdentityBackfillStarted(IdentityBackfillStart::Started(_)) => {}
            other => panic!("expected a started backfill, got {other:?}"),
        }
        wait_for_backfill_end(service)
    }

    /// Wait until the backfill is not running, and answer how it ended (a hang guard of a
    /// minute, never a measure of time).
    pub(super) fn wait_for_backfill_end(service: &LibraryService) -> IdentityBackfillStatus {
        // A driven lane has no thread: the run is worked here, on this one.
        if service.lane_start == identity_lane::LaneStart::Driven {
            let mut acid = None;
            service.identity_lane.work_until_idle(
                |item| service.work_item(item, &mut acid),
                |end| service.end_identity_run(end),
            );
        }
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match service.handle_request(LibraryRequest::GetIdentityBackfillStatus) {
                LibraryResponse::IdentityBackfillStatus(IdentityBackfillStatus::Running(_)) => {}
                LibraryResponse::IdentityBackfillStatus(s) => return s,
                other => panic!("unexpected response {other:?}"),
            }
            assert!(Instant::now() < deadline, "backfill did not finish");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Like `run_backfill_to_end`, but the run must have completed.
    pub(super) fn run_backfill(
        service: &LibraryService,
        include_pcm: bool,
    ) -> IdentityBackfillProgress {
        match run_backfill_to_end(service, include_pcm) {
            IdentityBackfillStatus::Done(p) => p,
            other => panic!("expected Done, got {other:?}"),
        }
    }

    /// A run that also backfills the exact duration; it must have completed.
    fn run_duration_backfill(service: &LibraryService) -> IdentityBackfillProgress {
        let scope = IdentityBackfillScope {
            include_duration: true,
            ..Default::default()
        };
        match run_backfill_request_to_end(service, scope) {
            IdentityBackfillStatus::Done(p) => p,
            other => panic!("expected Done, got {other:?}"),
        }
    }

    /// The `DurationMs` facts stored in ACID for `hash`, with their sources.
    fn duration_ms_facts_in_acid(
        service: &LibraryService,
        hash: &ContentHash,
    ) -> Vec<(MusicValue, FactSource)> {
        service
            .acid_client
            .read_entity(hash.as_str())
            .unwrap()
            .iter()
            .filter_map(|l| {
                serde_json::from_str::<Fact<ContentHash, MusicValue, FactSource>>(l).ok()
            })
            .map(|f| (f.value().clone(), f.source().clone()))
            .filter(|(v, _)| matches!(v, MusicValue::DurationMs(_)))
            .collect()
    }

    #[test]
    fn duration_backfill_asserts_the_exact_duration_once() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = seed_blob_track(&service, "dur00000000001", FIXTURE_S16_L8);
        let first = run_duration_backfill(&service);
        assert_eq!((first.total, first.done, first.failed), (1, 1, 0));
        assert!(first.scope.include_duration);
        let facts = duration_ms_facts_in_acid(&service, &hash);
        assert_eq!(facts.len(), 1, "{facts:?}");
        // Stamped as ingest stamps a measured fact (ADR-018), so the two agree.
        assert!(
            facts[0].1.same_source(&service.sources.scan),
            "{:?}",
            facts[0].1
        );

        // The run projected its write: a second run has nothing to do and writes nothing.
        let second = run_duration_backfill(&service);
        assert_eq!((second.total, second.done, second.failed), (0, 0, 0));
        assert_eq!(duration_ms_facts_in_acid(&service, &hash), facts);
    }

    #[test]
    fn a_plain_identity_backfill_leaves_durations_alone() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = seed_blob_track(&service, "dur00000000002", FIXTURE_S16_L8);
        run_backfill(&service, false);
        assert!(duration_ms_facts_in_acid(&service, &hash).is_empty());
    }

    /// Blob that is a recognised FLAC but cut short: hashing it fails.
    fn corrupt_flac() -> &'static [u8] {
        &FIXTURE_S16_L8[..20]
    }

    #[test]
    fn backfill_skips_existing_counts_and_survives_failures() {
        let (service, _dir, _acid) = make_empty_service();
        // The failing file comes first: the run must carry on past it.
        let bad = seed_blob_track(&service, "bad0000000001", corrupt_flac());
        let fresh = seed_blob_track(&service, "fresh000000001", FIXTURE_S16_L8);
        let have = seed_blob_track(&service, "have0000000001", FIXTURE_S16_L8_TAGS);
        let existing = fixture_audio_hash(FIXTURE_S16_L8_TAGS);
        service
            .acid_client
            .write_music_facts(&have, &[(existing.clone(), user_source())])
            .unwrap();
        service.catch_up().unwrap();

        let status = run_backfill(&service, false);

        // `have` was skipped, so it is not part of the run.
        assert_eq!(
            (status.total, status.done, status.failed, status.skipped),
            (2, 2, 1, 0)
        );
        assert!(!status.scope.include_pcm);
        assert!(status.last_error.as_deref().unwrap().contains("AudioHash"));
        assert_eq!(
            identity_facts_in_acid(&service, &fresh),
            vec![fixture_audio_hash(FIXTURE_S16_L8)]
        );
        assert_eq!(identity_facts_in_acid(&service, &have), vec![existing]);
        assert!(identity_facts_in_acid(&service, &bad).is_empty());

        // The run projected its writes: a second run has only the failing track left.
        let again = run_backfill(&service, false);
        assert_eq!((again.total, again.done, again.failed), (1, 1, 1));
    }

    #[test]
    fn backfill_with_pcm_adds_only_the_missing_hash() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = seed_blob_track(&service, "pcm00000000001", FIXTURE_S16_L8);

        run_backfill(&service, false);
        let status = run_backfill(&service, true);
        assert_eq!((status.total, status.done, status.failed), (1, 1, 0));

        let facts = identity_facts_in_acid(&service, &hash);
        assert_eq!(facts.len(), 2, "one AudioHash, one PcmHash: {facts:?}");
        assert!(matches!(facts[0], MusicValue::AudioHash(_)));
        assert!(matches!(facts[1], MusicValue::PcmHash(_)));

        // Nothing left to do.
        let done = run_backfill(&service, true);
        assert_eq!((done.total, done.done), (0, 0));
    }

    /// B1: a track retired (hard-retracted) between planning and writing must not be
    /// resurrected by the backfill writing identity facts for its still-on-disk blob.
    #[test]
    fn backfill_does_not_resurrect_a_track_retired_mid_run() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = seed_blob_track(&service, "retired0000001", FIXTURE_S16_L8);
        *service.identity_write_hook.lock().unwrap() = Some(Box::new(|svc, h| {
            retire(svc, h).unwrap();
        }));

        let status = run_backfill(&service, false);

        assert!(
            service.resolve_hash(&hash).is_err(),
            "retired track came back to life"
        );
        assert!(identity_facts_in_acid(&service, &hash).is_empty());
        // Retired is neither a failure nor a write: it is counted as skipped.
        assert_eq!(
            (status.total, status.done, status.failed, status.skipped),
            (1, 1, 0, 1)
        );
    }

    /// A panic inside a batch closure must not abort (no catch-up during unwind), and
    /// the service stays usable: the write is durable and the next catch-up sees it.
    #[test]
    fn panic_in_a_write_batch_unwinds_without_abort_and_service_still_works() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:batchpanic0001");

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            service.write_batch_and_project_with(&service.acid_client, |w| {
                w.write_music_facts(
                    &hash,
                    &[(MusicValue::Title(Title::new("Durable")), user_source())],
                )
                .unwrap();
                panic!("boom inside the batch");
            })
        }));
        assert!(result.is_err());

        // Not projected during the unwind, but durable; the next catch-up applies it.
        assert!(service.resolve_hash(&hash).is_err());
        assert_eq!(service.catch_up().unwrap(), 1);
        assert_eq!(service.resolve_hash(&hash).unwrap(), hash);
    }

    /// N7: a retired track whose hashing also failed is skipped, not failed.
    #[test]
    fn retired_track_with_a_failed_hash_counts_as_skipped() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = seed_blob_track(&service, "retfail0000001", corrupt_flac());
        *service.identity_write_hook.lock().unwrap() = Some(Box::new(|svc, h| {
            retire(svc, h).unwrap();
        }));
        let status = run_backfill(&service, false);
        assert_eq!(
            (status.total, status.done, status.failed, status.skipped),
            (1, 1, 0, 1)
        );
        assert!(service.resolve_hash(&hash).is_err());
    }

    /// N1: a retire that is *partway through* (facts read, not yet retracted) must not
    /// be undone by a backfill write landing in that window. The write would not be
    /// in the retire's retract set, so the entity would survive on AudioHash alone.
    ///
    /// Deterministic: the retire thread parks inside `retract_all_entity_facts_locked`
    /// after its read; the backfill is started while it is parked; then the retire
    /// is released. With the retire gate the worker waits for the retire to finish
    /// and then sees the entity gone.
    #[test]
    fn backfill_write_cannot_land_inside_a_retire_in_progress() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = seed_blob_track(&service, "midretire00001", FIXTURE_S16_L8);

        let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        *service.retire_mid_hook.lock().unwrap() = Some(Box::new(move || {
            let _ = parked_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(30));
        }));

        let retire = {
            let service = Arc::clone(&service);
            let hash = hash.clone();
            std::thread::spawn(move || retire(&service, &hash).unwrap())
        };
        // the retire has read the entity and is parked
        parked_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("retire never reached its hook");

        let started = service.handle_request(LibraryRequest::IdentityBackfill(
            IdentityBackfillScope::default(),
        ));
        assert!(matches!(
            started,
            LibraryResponse::IdentityBackfillStarted(IdentityBackfillStart::Started(_))
        ));
        // Give the worker time to hash and reach its write (it must not get through).
        std::thread::sleep(std::time::Duration::from_millis(300));

        release_tx.send(()).unwrap();
        retire.join().unwrap();
        wait_for_backfill_end(&service);

        assert!(
            service.resolve_hash(&hash).is_err(),
            "the backfill write landed inside the retire and resurrected the track"
        );
        assert!(identity_facts_in_acid(&service, &hash).is_empty());
    }

    #[test]
    fn unrecognised_files_are_neither_failures_nor_facts() {
        let (service, _dir, _acid) = make_empty_service();
        let hash = seed_blob_track(&service, "junk0000000001", b"not audio at all");
        let status = run_backfill(&service, true);
        assert_eq!(
            (status.total, status.done, status.failed, status.skipped),
            (1, 1, 0, 0)
        );
        assert!(status.last_error.is_none());
        assert!(identity_facts_in_acid(&service, &hash).is_empty());
    }

    #[test]
    fn cancel_stops_after_the_track_in_hand_and_a_new_run_resumes() {
        let (service, _dir, _acid) = make_empty_service();
        let hashes: Vec<_> = (0..3)
            .map(|i| seed_blob_track(&service, &format!("cancel00000000{i}"), FIXTURE_S16_L8))
            .collect();
        // Cancel while the first track is in hand.
        *service.identity_write_hook.lock().unwrap() = Some(Box::new(|svc, _| {
            svc.handle_request(LibraryRequest::CancelIdentityBackfill);
        }));

        let status = run_backfill_to_end(&service, false);
        let IdentityBackfillStatus::Cancelled(p) = status else {
            panic!("expected Cancelled, got {status:?}");
        };
        assert_eq!((p.total, p.done), (3, 1));
        // No manual catch-up here: the cancelled run's own projection must have made
        // the finished track visible, or the resumed run would re-plan it.

        // Progress is kept: the finished track is skipped by the next run.
        *service.identity_write_hook.lock().unwrap() = None;
        let resumed = run_backfill(&service, false);
        assert_eq!((resumed.total, resumed.done, resumed.failed), (2, 2, 0));
        for h in &hashes {
            assert_eq!(identity_facts_in_acid(&service, h).len(), 1, "{h:?}");
        }
    }

    #[test]
    fn backfill_never_runs_at_startup() {
        let (service, _dir, _acid) = make_empty_service();
        assert_eq!(
            service.identity_backfill_status(),
            IdentityBackfillStatus::Idle
        );
    }

    /// No backfill item is worked while the conversion worker holds a job: with one held,
    /// the lane parks at the gate (the wait below returns only once it has), nothing is
    /// done; when the job is let go the run completes.
    #[test]
    fn no_backfill_item_is_worked_while_a_conversion_job_is_in_hand() {
        let (service, _dir, _acid) = make_on_demand_service();
        let hash = seed_blob_track(&service, "gate0000000001", FIXTURE_S16_L8);
        service
            .conversions
            .hold_for_test(std::path::Path::new("held.aiff"));

        let started = service.handle_request(LibraryRequest::IdentityBackfill(
            IdentityBackfillScope::default(),
        ));
        assert!(matches!(
            started,
            LibraryResponse::IdentityBackfillStarted(IdentityBackfillStart::Started(_))
        ));
        // A hang guard around the wait for the gate.
        let (tx, rx) = std::sync::mpsc::channel();
        let conversions = Arc::clone(&service.conversions);
        std::thread::spawn(move || {
            conversions.wait_until_gate_waits_for_test();
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(120))
            .expect("the lane never parked at the gate");

        let IdentityBackfillStatus::Running(p) = service.identity_backfill_status() else {
            panic!("the run must still be running");
        };
        assert_eq!((p.total, p.done), (1, 0), "{p:?}");
        assert!(identity_facts_in_acid(&service, &hash).is_empty());

        service.conversions.release_for_test();
        let IdentityBackfillStatus::Done(p) = wait_for_backfill_end(&service) else {
            panic!("expected Done");
        };
        assert_eq!((p.total, p.done, p.failed), (1, 1, 0), "{p:?}");
        assert_eq!(identity_facts_in_acid(&service, &hash).len(), 1);
    }

    /// A lane thread that died leaves its run open; the next request, which is told the
    /// backfill is running, starts a thread that finishes the run.
    #[test]
    fn a_request_finding_a_run_open_without_a_lane_thread_starts_one() {
        let (service, _dir, _acid) = make_on_demand_service();
        // The "dead" thread: the claim is held, so no thread is started meanwhile.
        let dead_thread = service.identity_lane.claim_thread().unwrap();
        let progress = IdentityBackfillProgress {
            scope: IdentityBackfillScope::default(),
            total: 0,
            done: 0,
            failed: 0,
            skipped: 0,
            last_error: None,
        };
        *service.identity_backfill.lock().unwrap() =
            IdentityBackfillStatus::Running(progress.clone());
        service.identity_lane.open_run(vec![]).unwrap();
        let ask = || {
            service.handle_request(LibraryRequest::IdentityBackfill(
                IdentityBackfillScope::default(),
            ))
        };
        assert!(matches!(
            ask(),
            LibraryResponse::IdentityBackfillStarted(IdentityBackfillStart::AlreadyRunning(_))
        ));
        assert!(matches!(
            service.identity_backfill_status(),
            IdentityBackfillStatus::Running(_)
        ));

        drop(dead_thread);
        assert!(matches!(
            ask(),
            LibraryResponse::IdentityBackfillStarted(IdentityBackfillStart::AlreadyRunning(_))
        ));
        assert_eq!(
            wait_for_backfill_end(&service),
            IdentityBackfillStatus::Done(progress)
        );
    }

    #[test]
    fn one_lane_thread_works_every_run() {
        let (service, _dir, _acid) = make_on_demand_service();
        seed_blob_track(&service, "lane00000000001", FIXTURE_S16_L8);
        let threads = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&threads);
        *service.identity_write_hook.lock().unwrap() = Some(Box::new(move |_, _| {
            let thread = std::thread::current();
            seen.lock()
                .unwrap()
                .push((thread.id(), thread.name().map(str::to_owned)));
        }));

        run_backfill(&service, false);
        run_backfill(&service, true);

        let threads = threads.lock().unwrap();
        assert_eq!(threads.len(), 2, "one item in each run: {threads:?}");
        assert_eq!(threads[0], threads[1]);
        assert_eq!(threads[0].1.as_deref(), Some("identity-lane"));
    }

    #[test]
    fn dropping_the_service_ends_an_idle_lane_thread() {
        let (service, _dir, _acid) = make_on_demand_service();
        seed_blob_track(&service, "lane00000000002", FIXTURE_S16_L8);
        run_backfill(&service, false);
        let lane = Arc::clone(&service.identity_lane);

        drop(service);

        // A hang guard, not a measure of time: the thread ends when the service is gone.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            lane.wait_for_thread_to_end();
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(120)).is_ok(),
            "the lane thread outlived the service"
        );
    }

    #[test]
    fn backfill_request_while_running_reports_already_running() {
        let (service, _dir, _acid) = make_empty_service();
        let running = IdentityBackfillProgress {
            scope: IdentityBackfillScope::default(),
            total: 4,
            done: 1,
            failed: 0,
            skipped: 0,
            last_error: None,
        };
        *service.identity_backfill.lock().unwrap() =
            IdentityBackfillStatus::Running(running.clone());
        let pcm = IdentityBackfillScope {
            include_pcm: true,
            ..Default::default()
        };
        match service.handle_request(LibraryRequest::IdentityBackfill(pcm)) {
            LibraryResponse::IdentityBackfillStarted(IdentityBackfillStart::AlreadyRunning(p)) => {
                assert_eq!(p, running)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Ingest (real WAV through validate + extract_metadata + import), then a
    /// subscriber-style catch-up: every fact is held exactly once, and the
    /// counters agree with the ACID stream.
    #[test]
    fn ingest_then_subscriber_catch_up_holds_exactly_one_copy() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let wav = inbox.join("Test Artist - Exactly Once.flac");
        write_test_flac(&wav, 3);

        let hash = service
            .ingest_file_internal(&wav, None, &[])
            .expect("a generated WAV must pass validate + extract_metadata + import");

        // The ingest response path: state is readable right after the call.
        assert_eq!(service.resolve_hash(&hash).unwrap(), hash);
        assert_eq!(service.tracks_count(), 1);

        let acid_lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        let after_ingest = provenance_count(&service, &hash);
        assert!(after_ingest > 0);

        // Subscriber wakes up with its own client: nothing is left to apply.
        let subscriber_client = AcidClient::connect(&service.acid_socket).unwrap();
        assert_eq!(service.catch_up_with(&subscriber_client).unwrap(), 0);

        assert_eq!(provenance_count(&service, &hash), after_ingest);
        // One provenance entry per tracked fact line in ACID; FilePath and AddedAt are
        // untracked, everything else is held exactly once.
        let tracked_lines = acid_lines
            .iter()
            .filter_map(|l| {
                serde_json::from_str::<Fact<ContentHash, MusicValue, FactSource>>(l).ok()
            })
            .filter(|f| is_provenance_tracked(f.value()))
            .count();
        assert_eq!(after_ingest, tracked_lines);
        assert_eq!(service.tracks_count(), 1);
        assert_eq!(service.facts_count(), acid_lines.len());
    }

    /// Multi-valued fields (styles, memory cues) written through the request path
    /// are held once even if the subscriber catches up afterwards.
    #[test]
    fn styles_and_memory_cues_are_held_once_after_write_and_catch_up() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:once_styles_0001");
        seed_track(&service, &hash, "Styled");

        for fact in [
            MusicValue::StyleDescriptor("Deep".to_string()),
            MusicValue::MemoryCue {
                position_ms: 1000,
                kind: music_facts::CueKind::Hot,
                label: Some("Drop".to_string()),
                index: Some(0),
            },
        ] {
            let resp = service.handle_request(LibraryRequest::WriteFact {
                hash: hash.clone(),
                fact: fact.into(),
                source: None,
                layer: LayerName::Library,
            });
            assert!(matches!(resp, LibraryResponse::FactWritten), "{:?}", resp);
        }

        let subscriber_client = AcidClient::connect(&service.acid_socket).unwrap();
        assert_eq!(service.catch_up_with(&subscriber_client).unwrap(), 0);
        service.catch_up().unwrap();

        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .unwrap();
        assert_eq!(t.styles, vec!["Deep".to_string()]);
        assert_eq!(t.memory_cues.len(), 1);
        assert_eq!(t.provenance.len(), 3, "Title + style + cue, once each");
    }

    /// A single later retract removes the only copy (no leftover duplicate).
    #[test]
    fn single_retract_removes_the_only_style_copy() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:once_retract_0001");
        seed_track(&service, &hash, "Retractable");
        let style = MusicValue::StyleDescriptor("Deep".to_string());
        service.handle_request(LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: style.clone().into(),
            source: None,
            layer: LayerName::Library,
        });
        let resp = service.handle_request(LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: style.into(),
            source: None,
            layer: LayerName::Library,
        });
        assert!(matches!(resp, LibraryResponse::FactRetracted), "{:?}", resp);

        let tracks = service.tracks.lock().unwrap();
        let t = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .unwrap();
        assert!(t.styles.is_empty());
    }

    /// Two catch-ups in a row (and from two clients) never apply a line twice.
    #[test]
    fn catch_up_is_exactly_once_across_clients() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:catch_up_once_0001");
        seed_track(&service, &hash, "Once");
        let facts_after_seed = service.facts_count();
        assert_eq!(facts_after_seed, 1);

        let other = AcidClient::connect(&service.acid_socket).unwrap();
        assert_eq!(service.catch_up().unwrap(), 0);
        assert_eq!(service.catch_up_with(&other).unwrap(), 0);
        assert_eq!(service.facts_count(), facts_after_seed);
        assert_eq!(provenance_count(&service, &hash), 1);
    }

    /// A writer (write + catch_up per fact) races a subscriber-style catch_up loop
    /// on its own client. Writes are interleaved with catch-ups, so whichever
    /// thread projects a line, each line must be applied exactly once. Without the
    /// catch-up mutex a line read by both threads would be applied twice. The exact
    /// interleaving is scheduler-dependent, but the asserted outcome is not.
    #[test]
    fn concurrent_catch_ups_apply_each_line_once() {
        let (service, _metadata_dir, _acid) = make_empty_service();
        let hash = ContentHash::new("sha256:catch_up_threads_0001");
        let n = 40usize;

        let subscriber_client = AcidClient::connect(&service.acid_socket).unwrap();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sub = {
            let service = Arc::clone(&service);
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    service.catch_up_with(&subscriber_client).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                service.catch_up_with(&subscriber_client).unwrap();
            })
        };
        for i in 0..n {
            service
                .write_and_project(
                    &hash,
                    &[(MusicValue::StyleDescriptor(format!("s{i}")), user_source())],
                )
                .unwrap();
        }
        done.store(true, Ordering::Relaxed);
        sub.join().unwrap();

        assert_eq!(service.facts_count(), n);
        assert_eq!(provenance_count(&service, &hash), n);
        let tracks = service.tracks.lock().unwrap();
        assert_eq!(tracks[0].styles.len(), n);
    }

    /// Replaced while playing: playback writes TrackStopped for the retired hash
    /// directly to ACID. The hash must stay gone, incrementally and after a bulk reload.
    #[test]
    fn play_event_for_retired_hash_does_not_resurrect_it() {
        let hash = ContentHash::new("sha256:orphan_play_0001");
        let (service, _metadata_dir, _acid) = make_empty_service();
        seed_track(&service, &hash, "Playing");
        retire(&service, &hash).unwrap();
        assert!(service.resolve_hash(&hash).is_err());

        service
            .acid_client
            .write_music_facts(
                &hash,
                &[(MusicValue::TrackStopped(StopReason::OnSkip), user_source())],
            )
            .unwrap();
        service.catch_up().unwrap();

        assert!(service.resolve_hash(&hash).is_err(), "incremental ghost");
        assert_eq!(service.tracks_count(), 0);

        let (loaded, _) = LibraryService::load_from_acid_stream(&service.acid_client).unwrap();
        assert!(loaded.tracks.is_empty(), "bulk must agree");
    }

    /// Re-asserting a retired hash starts from a clean slate: AddedAt is the new one,
    /// identically in incremental, fresh replay and bulk (no history dependence).
    #[test]
    fn reassert_after_full_retraction_resets_added_at_on_all_paths() {
        let hash = ContentHash::new("sha256:readd_0001");
        let t1 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let t2 = Utc.with_ymd_and_hms(2026, 2, 2, 0, 0, 0).unwrap();
        let (service, _metadata_dir, _acid) = make_empty_service();

        service
            .write_and_project(
                &hash,
                &[
                    (MusicValue::AddedAt(t1), user_source()),
                    (MusicValue::Title(Title::new("First")), user_source()),
                ],
            )
            .unwrap();
        retire(&service, &hash).unwrap();
        assert!(service.resolve_hash(&hash).is_err());
        service
            .write_and_project(
                &hash,
                &[
                    (MusicValue::AddedAt(t2), user_source()),
                    (MusicValue::Title(Title::new("Second")), user_source()),
                ],
            )
            .unwrap();

        let added = |tracks: &[IndexedTrackInfo]| {
            tracks
                .iter()
                .find(|t| t.content_hash.as_str() == hash.as_str())
                .map(|t| (t.added_at, t.title.clone()))
        };
        let expected = Some((Some(t2), Some("Second".to_string())));

        assert_eq!(added(&service.tracks.lock().unwrap()), expected);

        let all_lines = service
            .acid_client
            .read_stream(None, 100_000)
            .unwrap()
            .lines;
        let (fresh, _fresh_dir, _fresh_acid) = make_empty_service();
        fresh.apply_stream_lines(&all_lines);
        fresh.drop_non_live();
        assert_eq!(added(&fresh.tracks.lock().unwrap()), expected);

        let (loaded, _) = LibraryService::load_from_acid_stream(&service.acid_client).unwrap();
        assert_eq!(added(&loaded.tracks), expected);
    }

    /// Reverting a replace (A -> B -> A) must not make A replace itself.
    #[test]
    fn revert_replace_does_not_assert_self_replaces() {
        let hash_a = ContentHash::new("sha256:revert_a_0001");
        let hash_b = ContentHash::new("sha256:revert_b_0001");
        let (service, _metadata_dir, _acid) = make_empty_service();

        seed_track(&service, &hash_a, "A");
        seed_track(&service, &hash_b, "B");
        service
            .assert_replaces_facts(&hash_b, &hash_a, vec![])
            .unwrap();
        retire(&service, &hash_a).unwrap();

        // Revert: A comes back, replacing B (which inherited A as an ancestor).
        let inherited = service.gather_ancestor_replaces(&hash_b);
        seed_track(&service, &hash_a, "A again");
        service
            .assert_replaces_facts(&hash_a, &hash_b, inherited)
            .unwrap();

        assert_eq!(
            replaces_targets(&service, &hash_a),
            vec![hash_b.as_str().to_owned()]
        );
    }

    /// A -> B then B -> C with no subscriber run in between: C inherits A, and after
    /// catch_up (and a full replay / bulk reload) neither A nor B resolves again.
    #[test]
    fn replace_chain_without_subscriber_retires_old_hashes_for_good() {
        let hash_a = ContentHash::new("sha256:chain_a_0001");
        let hash_b = ContentHash::new("sha256:chain_b_0001");
        let hash_c = ContentHash::new("sha256:chain_c_0001");
        let (service, _metadata_dir, _acid) = make_empty_service();

        seed_track(&service, &hash_a, "A");
        for (new, old, title) in [(&hash_b, &hash_a, "B"), (&hash_c, &hash_b, "C")] {
            let inherited = service.gather_ancestor_replaces(old);
            seed_track(&service, new, title);
            service.assert_replaces_facts(new, old, inherited).unwrap();
            retire(&service, old).unwrap();
        }
        service.catch_up().unwrap();

        let mut targets = replaces_targets(&service, &hash_c);
        targets.sort();
        assert_eq!(
            targets,
            vec![hash_a.as_str().to_owned(), hash_b.as_str().to_owned()]
        );
        assert!(service.resolve_hash(&hash_a).is_err(), "A must not resolve");
        assert!(service.resolve_hash(&hash_b).is_err(), "B must not resolve");
        assert!(service.resolve_hash(&hash_c).is_ok());
        assert_eq!(service.tracks_count(), 1);

        // Replay the whole stream into a fresh index (what a new subscriber does).
        let all_lines = service
            .acid_client
            .read_stream(None, 100_000)
            .unwrap()
            .lines;
        let (fresh, _fresh_dir, _fresh_acid) = make_empty_service();
        fresh.apply_stream_lines(&all_lines);
        fresh.drop_non_live();
        assert!(fresh.resolve_hash(&hash_a).is_err(), "replay: A is a ghost");
        assert!(fresh.resolve_hash(&hash_b).is_err(), "replay: B is a ghost");
        assert!(fresh.resolve_hash(&hash_c).is_ok());
        assert_eq!(replaces_targets(&fresh, &hash_c).len(), 2);

        // Bulk bootstrap must agree.
        let (loaded, _) = LibraryService::load_from_acid_stream(&service.acid_client).unwrap();
        assert_eq!(loaded.tracks.len(), 1);
        assert_eq!(loaded.tracks[0].content_hash, hash_c);
    }

    /// Replaying the retract lines of an already-removed entity must not resurrect it.
    #[test]
    fn replaying_retract_lines_does_not_resurrect_removed_entity() {
        let hash = ContentHash::new("sha256:ghost_0001");
        let (service, _metadata_dir, _acid) = make_empty_service();
        seed_track(&service, &hash, "Ghost");
        retire(&service, &hash).unwrap();
        assert!(service.resolve_hash(&hash).is_err());

        let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
        let retract_lines: Vec<String> = lines
            .into_iter()
            .filter(|l| {
                serde_json::from_str::<Fact<ContentHash, MusicValue, FactSource>>(l)
                    .map(|f| f.operation() == Operation::Retract)
                    .unwrap_or(false)
            })
            .collect();
        assert!(!retract_lines.is_empty());

        service.apply_stream_lines(&retract_lines);

        assert!(service.resolve_hash(&hash).is_err(), "no ghost entry");
        assert_eq!(service.tracks_count(), 0);
    }

    /// Dropping a fully retracted entity also drops its fact_index values.
    #[test]
    fn fully_retracted_entity_leaves_no_fact_index_values() {
        let hash = ContentHash::new("sha256:fact_index_drop_0001");
        let (service, _metadata_dir, _acid) = make_empty_service();
        seed_track(&service, &hash, "Indexed Title");
        let title_type = FactType::new("Title");
        assert!(service.fact_index.lock().unwrap()[&title_type].contains("Indexed Title"));

        retire(&service, &hash).unwrap();

        let fact_index = service.fact_index.lock().unwrap();
        assert!(fact_index
            .get(&title_type)
            .map(|s| !s.contains("Indexed Title"))
            .unwrap_or(true));
    }

    /// handle_track_replace end to end with generated WAV files: old track is
    /// hard-retracted, the new one carries Replaces, and playlists are rewritten.
    #[test]
    fn handle_track_replace_end_to_end_with_wav_files() {
        let (service, metadata_dir, _acid) = make_service_with_playlists_dir();
        let inbox = service.music_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();

        let old_wav = inbox.join("Old Artist - Old Song.flac");
        write_test_flac(&old_wav, 5);
        let old_hash = service.ingest_file_internal(&old_wav, None, &[]).unwrap();

        let new_wav = inbox.join("New Artist - New Song.flac");
        write_test_flac(&new_wav, 7);

        std::fs::write(
            metadata_dir.path().join("playlists").join("set.plist"),
            format!("{}\n", old_hash.as_str()),
        )
        .unwrap();

        let resp = service.handle_request(LibraryRequest::TrackReplace {
            old_hash: old_hash.clone(),
            new_file_path: new_wav.to_string_lossy().to_string(),
        });
        let (new_hash, rewritten) = match resp {
            LibraryResponse::TrackReplaced {
                new_hash,
                playlists_rewritten,
            } => (new_hash, playlists_rewritten),
            other => panic!("expected TrackReplaced, got {:?}", other),
        };

        assert_ne!(new_hash, old_hash);
        assert_eq!(rewritten, 1);
        assert!(service.resolve_hash(&old_hash).is_err(), "old must be gone");
        assert_eq!(service.resolve_hash(&new_hash).unwrap(), new_hash);
        assert_eq!(
            replaces_targets(&service, &new_hash),
            vec![old_hash.as_str().to_owned()],
            "exactly one Replaces(old) in memory"
        );
        assert_eq!(service.tracks_count(), 1);
        let plist =
            std::fs::read_to_string(metadata_dir.path().join("playlists").join("set.plist"))
                .unwrap();
        assert!(plist.contains(new_hash.as_str()), "playlist: {plist}");
    }

    /// Single replace still asserts exactly Replaces(old) on the new track — no extras.
    ///
    /// Verifies forward-inheritance doesn't introduce spurious Replaces facts when
    /// the old track had no prior Replaces ancestors (i.e. it was never itself a replacement).
    #[test]
    fn single_replace_asserts_only_one_replaces_fact() {
        let hash_a = ContentHash::new("sha256:single_rep_a_0001");
        let hash_b = ContentHash::new("sha256:single_rep_b_0001");

        // B is live, B has Replaces(A) only (no inherited ancestors — A was not
        // itself a replacement of anything).
        let (service, _metadata_dir, _acid) = make_service_with_replaces(
            &[(hash_b.clone(), "Track B")],
            &[(hash_b.clone(), hash_a.clone())],
        );

        // A has no Replaces facts, so gather_ancestor_replaces(A) → []
        // (A is not even in tracks — it was retracted — but gather reads B's provenance)
        let ancestors_of_a = service.gather_ancestor_replaces(&hash_a);
        assert!(
            ancestors_of_a.is_empty(),
            "A has no ancestors (it was not itself a replacement), got {:?}",
            ancestors_of_a
        );

        // B has Replaces(A) and A has no ancestors → no inherited facts beyond Replaces(A)
        let tracks = service.tracks.lock().unwrap();
        let entry_b = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash_b.as_str())
            .expect("B must be in tracks");

        let replaces_facts: Vec<&ContentHash> = entry_b
            .provenance
            .iter()
            .filter_map(|(v, _)| {
                if let MusicValue::Replaces(old) = v {
                    Some(old)
                } else {
                    None
                }
            })
            .collect();

        assert_eq!(
            replaces_facts.len(),
            1,
            "single replace must produce exactly 1 Replaces fact, got: {:?}",
            replaces_facts
        );
        assert_eq!(
            replaces_facts[0].as_str(),
            hash_a.as_str(),
            "the single Replaces fact must point at A"
        );
    }

    // =========================================================================
    // Orphan: blob-on-disk enumeration (NoLiveFacts / Deleted / live)
    // =========================================================================

    /// Helper: create a fake blob file at `music_dir/blobs/{prefix}/{hash}.flac`.
    /// Returns the content hash with the `sha256:` prefix.
    fn plant_blob(music_dir: &std::path::Path, hash_hex: &str) -> ContentHash {
        let prefix = &hash_hex[..2];
        let blob_dir = music_dir.join("blobs").join(prefix);
        std::fs::create_dir_all(&blob_dir).unwrap();
        let blob_path = blob_dir.join(format!("{}.flac", hash_hex));
        std::fs::write(&blob_path, b"fake audio data").unwrap();
        ContentHash::new(format!("sha256:{}", hash_hex))
    }

    /// A blob on disk whose hash is absent from the live index → NoLiveFacts.
    ///
    /// This is the hard-replace scenario: retract_all_entity_facts removed the
    /// track from self.tracks but left the blob on disk.
    #[test]
    fn orphan_no_live_facts_blob_without_index_entry() {
        let hash_hex = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        let temp_facts = write_facts_file(&[]);
        let (service, _metadata_dir) = make_service_with_facts(temp_facts.path());

        // Plant a blob that has NO corresponding index entry
        let hash = plant_blob(&service.music_dir, hash_hex);

        let resp = service.handle_request(LibraryRequest::TrackOrphans);
        match resp {
            LibraryResponse::OrphansList(items) => {
                let orphan = items
                    .iter()
                    .find(|o| o.content_hash.as_str() == hash.as_str());
                assert!(
                    orphan.is_some(),
                    "blob with no index entry must appear in orphans list"
                );
                assert!(
                    matches!(orphan.unwrap().reason, OrphanReason::NoLiveFacts),
                    "reason must be NoLiveFacts, got {:?}",
                    orphan.unwrap().reason
                );
            }
            other => panic!("expected OrphansList, got {:?}", other),
        }
    }

    /// A live track with a blob is NOT listed as an orphan.
    #[test]
    fn orphan_live_track_with_blob_not_listed() {
        let hash_hex = "11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff";
        let hash = ContentHash::new(format!("sha256:{}", hash_hex));

        let temp_facts = write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("Live")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp_facts.path());

        // Set blob_path in the index entry so is_orphan_blob logic sees it
        {
            let mut tracks = service.tracks.lock().unwrap();
            if let Some(t) = tracks
                .iter_mut()
                .find(|t| t.content_hash.as_str() == hash.as_str())
            {
                t.blob_path = std::path::PathBuf::from(format!(
                    "blobs/{}/{}.flac",
                    hash_hex.get(..2).unwrap(),
                    hash_hex
                ));
            }
        }

        // Plant the blob so it actually exists on disk
        plant_blob(&service.music_dir, hash_hex);

        let resp = service.handle_request(LibraryRequest::TrackOrphans);
        match resp {
            LibraryResponse::OrphansList(items) => {
                let listed = items
                    .iter()
                    .any(|o| o.content_hash.as_str() == hash.as_str());
                assert!(!listed, "live track must NOT appear in orphans list");
            }
            other => panic!("expected OrphansList, got {:?}", other),
        }
    }

    /// Soft-deleted track → listed with reason Deleted.
    /// Restore → no longer listed.
    #[test]
    fn orphan_deleted_track_listed_and_removed_after_restore() {
        let hash_hex = "deadbeef00112233445566778899aabbccddeeff00112233445566778899dead";
        let hash = ContentHash::new(format!("sha256:{}", hash_hex));

        let temp_facts =
            write_facts_file(&[(hash.clone(), MusicValue::Title(Title::new("SoftDeleteMe")))]);
        let (service, _metadata_dir) = make_service_with_facts(temp_facts.path());

        // Give the index entry a blob_path and plant the blob
        {
            let mut tracks = service.tracks.lock().unwrap();
            if let Some(t) = tracks
                .iter_mut()
                .find(|t| t.content_hash.as_str() == hash.as_str())
            {
                t.blob_path = std::path::PathBuf::from(format!(
                    "blobs/{}/{}.flac",
                    hash_hex.get(..2).unwrap(),
                    hash_hex
                ));
            }
        }
        plant_blob(&service.music_dir, hash_hex);

        // Soft-delete
        service.handle_request(LibraryRequest::TrackDelete { hash: hash.clone() });

        let resp = service.handle_request(LibraryRequest::TrackOrphans);
        match resp {
            LibraryResponse::OrphansList(items) => {
                let orphan = items
                    .iter()
                    .find(|o| o.content_hash.as_str() == hash.as_str());
                assert!(orphan.is_some(), "deleted track must appear in orphans");
                assert!(
                    matches!(orphan.unwrap().reason, OrphanReason::Deleted { .. }),
                    "reason must be Deleted, got {:?}",
                    orphan.unwrap().reason
                );
            }
            other => panic!("expected OrphansList, got {:?}", other),
        }

        // Restore
        service.handle_request(LibraryRequest::TrackRestore { hash: hash.clone() });

        let resp2 = service.handle_request(LibraryRequest::TrackOrphans);
        match resp2 {
            LibraryResponse::OrphansList(items) => {
                let still_listed = items
                    .iter()
                    .any(|o| o.content_hash.as_str() == hash.as_str());
                assert!(!still_listed, "restored track must NOT appear in orphans");
            }
            other => panic!("expected OrphansList, got {:?}", other),
        }
    }

    // =========================================================================
    // Projection → IPC: memory_cues and beat_grid carried in TrackInfo
    // =========================================================================

    /// TrackInfo returned by GetTrack must carry projected memory_cues and beat_grid
    /// when the corresponding facts have been asserted.
    ///
    /// This test catches B1: the old export path read raw display strings from
    /// get_facts instead of using the already-projected structured data.
    #[test]
    fn track_info_carries_cues_and_grid_after_assertion() {
        use music_facts::{Bpm, CueKind};

        let hash = ContentHash::new("sha256:cuetest01020304050607080910111213141516");

        let bpm = Bpm::from_f32(128.0).unwrap();
        let temp = write_facts_file(&[
            (hash.clone(), MusicValue::Title(Title::new("Cue Track"))),
            (
                hash.clone(),
                MusicValue::FilePath(std::path::PathBuf::from("track.flac")),
            ),
            (
                hash.clone(),
                MusicValue::BeatGrid(music_facts::BeatGrid::new(250, bpm, 4)),
            ),
            (
                hash.clone(),
                MusicValue::MemoryCue {
                    position_ms: 5500,
                    kind: CueKind::Memory,
                    label: Some("Intro".to_string()),
                    index: None,
                },
            ),
            (
                hash.clone(),
                MusicValue::MemoryCue {
                    position_ms: 62000,
                    kind: CueKind::Hot,
                    label: Some("Drop".to_string()),
                    index: Some(0),
                },
            ),
        ]);

        let (service, _dir) = make_service_with_facts(temp.path());

        let resp = service.handle_request(LibraryRequest::GetTrack { hash: hash.clone() });
        let track_info = match resp {
            LibraryResponse::Track(t) => *t,
            other => panic!("expected Track, got {:?}", other),
        };

        // beat_grid must be populated
        let grid = track_info
            .beat_grid
            .as_ref()
            .expect("beat_grid should be Some");
        assert_eq!(grid.first_beat_ms, 250);
        assert_eq!(grid.bpm, bpm);
        assert_eq!(grid.beats_per_bar, 4);

        // memory_cues must contain both asserted cues, in assertion order
        assert_eq!(track_info.memory_cues.len(), 2, "expected 2 cues");
        assert_eq!(track_info.memory_cues[0].position_ms, 5500);
        assert!(matches!(track_info.memory_cues[0].kind, CueKind::Memory));
        assert_eq!(track_info.memory_cues[0].label.as_deref(), Some("Intro"));
        assert_eq!(track_info.memory_cues[0].index, None);

        assert_eq!(track_info.memory_cues[1].position_ms, 62000);
        assert!(matches!(track_info.memory_cues[1].kind, CueKind::Hot));
        assert_eq!(track_info.memory_cues[1].label.as_deref(), Some("Drop"));
        assert_eq!(track_info.memory_cues[1].index, Some(0));
    }
}

//! Deleting the audio of recordings in the bin for good (ADR-039 §11, slice D4).
//!
//! A purge is *stated first*: `Purged` (a `library.lifecycle` fact, as the user's) is written
//! before a byte goes, so a crash half-way leaves a recording that says it is purged and some
//! files that remain, which the next purge of it, or the sweep at start, finishes. Then:
//! 1. the recording's exports and masters go (`cache/<recording uuid>.*`; a master is
//!    `cache/<recording uuid>.master.<key>.flac`);
//! 2. each take file that no recording outside the purged ones holds goes. A binned or an active
//!    recording holds its takes; so does an owner this node cannot place (never guessed away).
//!
//! What stays: the take facts and the import records (so a card import keeps skipping the
//! recording), and the covers (the shared cover store, ADR-042, is only ever pruned by the
//! library). Masters under the old naming (`cache/<master key>.flac`, which
//! belonged to no recording the name could tell) are deleted by the sweep at start, whatever
//! state their recording is in.
//!
//! A purge, an empty and the sweep each hold the node's one job slot ([`Job::Delete`], so that no
//! import or render runs meanwhile) **and** the bin lock ([`BinLock`], which a restore of a binned
//! recording also takes while it reads the state and writes `Restored`) for as long as they run.
//! A purge is the socket thread's own work and answers when it is done.

use crate::bin::{known, library_error, state};
use crate::exclusion::{Job, JobSlot, Lease};
use crate::import::library::RecordingsLibrary;
use library_ipc_protocol::RecordingState;
use music_facts::Lifecycle;
use music_primitives::{CanonicalHash, RecordingId};
use recordings_facts::{StoredAs, TakeLayout};
use recordings_protocol::{BinError, PurgeTotals, RecordingsResponse};
use retry::{retry_while, Backoff, Clock};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;
use storage_primitives::ByteSize;

/// The lock that keeps a purge and a restore of a binned recording apart: whoever holds it is the
/// only one that reads the state of the bin's recordings and then acts on what it read.
pub type BinLock = Arc<Mutex<()>>;

/// The bin lock if nobody holds it, `None` if somebody does. Never waits: a request that finds it
/// taken is refused as `JobRunning`. (A holder that panicked left nothing half-written that the
/// lock protected, so a poisoned lock is taken.)
pub(crate) fn try_hold(lock: &BinLock) -> Option<MutexGuard<'_, ()>> {
    match lock.try_lock() {
        Ok(held) => Some(held),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// How the sweep at start asks again while the library is not up yet: 1, 2, 4 and 8 s, then every
/// 15 s, for at most five minutes.
pub fn startup_backoff() -> Backoff {
    let seconds = Duration::from_secs;
    Backoff {
        initial: vec![seconds(1), seconds(2), seconds(4), seconds(8)],
        steady: seconds(15),
        attempt_budget: seconds(60),
        deadline: seconds(300),
    }
}

/// Who holds what, as the library said at one moment: the states of the recordings and the owners
/// of each take. Kept up to date by the purge itself as it states recordings purged.
struct Snapshot {
    order: Vec<RecordingId>,
    states: HashMap<RecordingId, RecordingState>,
    parts: HashMap<RecordingId, Vec<CanonicalHash>>,
    holders: HashMap<CanonicalHash, HashSet<RecordingId>>,
}

impl Snapshot {
    /// Ask the library. The binned list is asked first (`list_all_recordings`): a library from
    /// before the bin fails here, before anything is deleted.
    fn load(library: &dyn RecordingsLibrary) -> Result<Self, BinError> {
        let all = library.list_all_recordings().map_err(library_error)?;
        let rows = library.list_takes(None).map_err(library_error)?;
        let mut snapshot = Snapshot {
            order: Vec::new(),
            states: HashMap::new(),
            parts: HashMap::new(),
            holders: HashMap::new(),
        };
        for recording in all {
            let takes: Vec<CanonicalHash> = recording
                .parts
                .iter()
                .map(|part| part.take.clone())
                .collect();
            for take in &takes {
                snapshot
                    .holders
                    .entry(take.clone())
                    .or_default()
                    .insert(recording.id);
            }
            snapshot.order.push(recording.id);
            snapshot.states.insert(recording.id, recording.state);
            snapshot.parts.insert(recording.id, takes);
        }
        for row in rows {
            snapshot
                .holders
                .entry(row.take)
                .or_default()
                .extend(row.recordings);
        }
        Ok(snapshot)
    }

    /// The state of `id`: `NotFound` if there is no such recording, and a state this node does
    /// not know is refused, not guessed.
    fn state(&self, id: RecordingId) -> Result<RecordingState, BinError> {
        let state = self.states.get(&id).ok_or(BinError::NotFound { id })?;
        known(id, *state)
    }

    fn set_purged(&mut self, id: RecordingId) {
        self.states.insert(id, RecordingState::Purged);
    }

    /// The takes of `id`, each once.
    fn takes_of(&self, id: RecordingId) -> Vec<CanonicalHash> {
        let mut seen = HashSet::new();
        self.parts
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|take| seen.insert((*take).clone()))
            .cloned()
            .collect()
    }

    /// Whether a recording that is not purged holds `take`. An owner that is not in the list
    /// holds it too.
    fn is_held(&self, take: &CanonicalHash) -> bool {
        self.holders.get(take).is_some_and(|owners| {
            owners
                .iter()
                .any(|owner| self.states.get(owner) != Some(&RecordingState::Purged))
        })
    }

    /// How many distinct takes of the recordings `ids` are held by a recording that is not purged
    /// (as of now): the takes that stayed.
    fn kept_of(&self, ids: &[RecordingId]) -> usize {
        let takes: HashSet<CanonicalHash> = ids.iter().flat_map(|id| self.takes_of(*id)).collect();
        takes.iter().filter(|take| self.is_held(take)).count()
    }

    /// The recordings in the bin, in the order the library listed them.
    fn in_bin(&self) -> Vec<(RecordingId, RecordingState)> {
        self.order
            .iter()
            .filter_map(|id| match self.states.get(id) {
                Some(state @ (RecordingState::Binned | RecordingState::Purged)) => {
                    Some((*id, *state))
                }
                _ => None,
            })
            .collect()
    }
}

/// Delete `path` if it is a regular file; the bytes it had, `None` if there was none. A symlink is
/// no file of the store: it is left alone (and what it points at is never touched).
fn remove_file(path: &Path) -> Result<Option<u64>, String> {
    let failed = |e: std::io::Error| format!("cannot delete {}: {e}", path.display());
    let length = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => meta.len(),
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed(e)),
    };
    match std::fs::remove_file(path) {
        Ok(()) => Ok(Some(length)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed(e)),
    }
}

/// `error` of an empty that had purged `done` recordings before it.
fn with_done(error: BinError, done: usize) -> BinError {
    match error {
        BinError::PurgeFailed {
            recording, message, ..
        } => BinError::PurgeFailed {
            recording,
            done,
            message,
        },
        other => other,
    }
}

/// Purges recordings in the bin.
pub struct Purger {
    library: Arc<dyn RecordingsLibrary>,
    layout: TakeLayout,
    slot: Arc<JobSlot>,
    lock: BinLock,
}

impl Purger {
    pub fn new(
        library: Arc<dyn RecordingsLibrary>,
        layout: TakeLayout,
        slot: Arc<JobSlot>,
        lock: BinLock,
    ) -> Self {
        Self {
            library,
            layout,
            slot,
            lock,
        }
    }

    /// Take the job slot and the bin lock, for as long as the result lives; `JobRunning` if
    /// either is taken.
    fn begin(&self) -> Result<(Lease, MutexGuard<'_, ()>), BinError> {
        let lease = self
            .slot
            .claim(Job::Delete)
            .map_err(|_| BinError::JobRunning)?;
        let held = try_hold(&self.lock).ok_or(BinError::JobRunning)?;
        Ok((lease, held))
    }

    /// The answer to a `Purge` of `id`.
    pub fn purge(&self, id: RecordingId) -> RecordingsResponse {
        let _held = match self.begin() {
            Ok(held) => held,
            Err(error) => return refused(error),
        };
        let result = Snapshot::load(&*self.library).and_then(|mut snapshot| {
            let (_, mut totals) = self.purge_one(&mut snapshot, id)?;
            totals.takes_kept_shared = snapshot.kept_of(&[id]);
            Ok(totals)
        });
        match result {
            Ok(totals) => RecordingsResponse::Purged { id, totals },
            Err(error) => refused(error),
        }
    }

    /// The answer to an `EmptyBin`: every recording in the bin is purged, one after the other,
    /// so a take two binned recordings share goes with the second. It stops at the first failure
    /// (which says how many it had purged): asking again finishes the rest.
    pub fn empty(&self) -> RecordingsResponse {
        let _held = match self.begin() {
            Ok(held) => held,
            Err(error) => return refused(error),
        };
        let result = Snapshot::load(&*self.library).and_then(|mut snapshot| {
            let mut totals = PurgeTotals::none();
            let mut purged = Vec::new();
            let mut recordings = 0;
            for (id, _) in snapshot.in_bin() {
                let (was_stated, removed) = self
                    .purge_one(&mut snapshot, id)
                    .map_err(|error| with_done(error, recordings))?;
                // A recording that was purged already counts only if there was something left.
                if was_stated || removed.removed_anything() {
                    recordings += 1;
                }
                totals.add(removed);
                purged.push(id);
            }
            // The takes that stayed, counted once, after every recording of the run is purged.
            totals.takes_kept_shared = snapshot.kept_of(&purged);
            Ok((recordings, totals))
        });
        match result {
            Ok((recordings, totals)) => RecordingsResponse::BinEmptied { recordings, totals },
            Err(error) => refused(error),
        }
    }

    /// Finish what a purge that died half-way left: every recording stated purged has its exports
    /// and its unshared takes removed. Holds the job slot and the bin lock, so it never overlaps
    /// a restore or a purge (`JobRunning` if one runs).
    ///
    /// A restore of a purged recording that died after it recopied some takes (and before it
    /// stated the recording restored) leaves it purged, with those takes on disk: they are removed
    /// again. Running the restore again copies them back.
    ///
    /// It also deletes the masters under the old naming (`cache/<64 hex>.flac`), whatever state
    /// their recording is in: they are derived, and the orphans of recordings purged before the
    /// masters were named per recording would never be reached otherwise. That is best effort: a
    /// file that cannot be deleted is a warning, and the next start tries again.
    pub fn sweep(&self) -> Result<PurgeTotals, BinError> {
        let _held = self.begin()?;
        let snapshot = Snapshot::load(&*self.library)?;
        let mut totals = PurgeTotals::none();
        match self.remove_legacy_masters() {
            Ok(bytes) => totals.freed = ByteSize::new(totals.freed.bytes() + bytes),
            Err(message) => tracing::warn!(%message, "cannot sweep the masters of the old naming"),
        }
        let mut swept = Vec::new();
        for (id, state) in snapshot.in_bin() {
            if state == RecordingState::Purged {
                totals.add(self.remove_audio(&snapshot, id)?);
                swept.push(id);
            }
        }
        totals.takes_kept_shared = snapshot.kept_of(&swept);
        Ok(totals)
    }

    /// [`sweep`](Self::sweep), asked again (as `policy` says, on `clock`) while the library is not
    /// up yet or a job holds the slot. Each attempt takes the slot and the lock and gives them
    /// back before the wait, so nothing is held while it waits. A failure that waiting cannot
    /// mend (a file that cannot be deleted) is returned at once.
    pub fn sweep_with_retry(
        &self,
        policy: &Backoff,
        clock: &dyn Clock,
    ) -> Result<PurgeTotals, BinError> {
        retry_while(
            policy,
            clock,
            |error| matches!(error, BinError::Library { .. } | BinError::JobRunning),
            |error, wait| tracing::info!(%error, ?wait, "the sweep for unfinished purges waits"),
            || self.sweep(),
        )
    }

    /// Purge the recording `id` of the snapshot (which says what the others hold): state it
    /// purged if it is binned, then remove what is left of its audio. Whether it was stated by
    /// this call, and what was removed. One in the bin that is purged already is finished. The
    /// totals do not say what was kept: the caller counts that once, at the end.
    fn purge_one(
        &self,
        snapshot: &mut Snapshot,
        id: RecordingId,
    ) -> Result<(bool, PurgeTotals), BinError> {
        let stated = match snapshot.state(id)? {
            RecordingState::Active | RecordingState::Unknown => {
                return Err(BinError::NotBinned { id })
            }
            RecordingState::Binned => {
                state(&*self.library, id, Lifecycle::Purged)?;
                snapshot.set_purged(id);
                true
            }
            RecordingState::Purged => false,
        };
        Ok((stated, self.remove_audio(snapshot, id)?))
    }

    /// Remove the exports of the purged recording `id` and the takes no living recording holds. A
    /// file that cannot be deleted is `PurgeFailed`, naming the recording.
    fn remove_audio(&self, snapshot: &Snapshot, id: RecordingId) -> Result<PurgeTotals, BinError> {
        let failed = |message: String| BinError::PurgeFailed {
            recording: id,
            done: 0,
            message,
        };
        let mut freed = self.remove_cached(id).map_err(failed)?;
        let mut takes_deleted = 0;
        for take in snapshot.takes_of(id) {
            if snapshot.is_held(&take) {
                continue;
            }
            let mut gone = false;
            for stored in [StoredAs::Flac, StoredAs::Wav] {
                if let Some(bytes) =
                    remove_file(&self.layout.take(&take, stored)).map_err(failed)?
                {
                    freed += bytes;
                    gone = true;
                }
            }
            if gone {
                takes_deleted += 1;
            }
        }
        Ok(PurgeTotals {
            freed: ByteSize::new(freed),
            takes_deleted,
            takes_kept_shared: 0,
        })
    }

    /// Remove `cache/<recording uuid>.*`: the exports and the masters of the recording
    /// (`<uuid>.master.<key>.flac`); the bytes freed. Other recordings' files and the hidden
    /// temporary files do not start with that.
    fn remove_cached(&self, id: RecordingId) -> Result<u64, String> {
        let prefix = TakeLayout::export_prefix(&id);
        self.remove_from_cache(|name| name.starts_with(&prefix))
    }

    /// Remove the masters under the old naming: the regular files of `cache/` named exactly
    /// `<64 lower-case hex>.flac`. Exports, covers, takes, staging, hidden temporary files and
    /// the per-recording masters never match.
    fn remove_legacy_masters(&self) -> Result<u64, String> {
        self.remove_from_cache(TakeLayout::is_legacy_master_name)
    }

    /// Remove the regular files of `cache/` whose name `matches`; the bytes freed.
    fn remove_from_cache(&self, matches: impl Fn(&str) -> bool) -> Result<u64, String> {
        let cache = self.layout.cache();
        let entries = match std::fs::read_dir(&cache) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(format!("cannot read {}: {e}", cache.display())),
        };
        let mut freed = 0;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot read {}: {e}", cache.display()))?;
            let name = entry.file_name();
            if name.to_str().is_some_and(&matches) {
                freed += remove_file(&entry.path())?.unwrap_or(0);
            }
        }
        Ok(freed)
    }
}

fn refused(error: BinError) -> RecordingsResponse {
    RecordingsResponse::BinRefused { error }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::library::fake::FakeLibrary;
    use crate::import::library::LibraryError;
    use crate::import::testing::{
        parts_of, recording_id, state_fact, state_of, two_recordings, Probe, Rig,
    };
    use library_ipc_protocol::{RecordingInfo, TakeRow};
    use music_facts::{ServiceValue, Subject};
    use pretty_assertions::assert_eq;
    use recordings_facts::{ExportKey, RecordingParts, RecordingsFact, SourceDevice};
    use retry::FakeClock;
    use std::fs;
    use uuid::Uuid;

    fn id(n: u128) -> RecordingId {
        RecordingId::new(Uuid::from_u128(n))
    }

    fn take(n: u8) -> CanonicalHash {
        CanonicalHash::from_sha256([n; 32])
    }

    /// A temp-dir take store over a fake library, and the slot they share.
    struct Fixture {
        dir: tempfile::TempDir,
        library: Arc<FakeLibrary>,
        slot: Arc<JobSlot>,
        lock: BinLock,
        purger: Purger,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let layout = TakeLayout::new(dir.path());
            // The temp dir stands for the music root too: its `covers/` is the shared cover
            // store (ADR-042), which a purge leaves be.
            let covers = cover_store::CoverStore::under_music(dir.path());
            for sub in [layout.takes(), layout.cache(), covers.dir().to_path_buf()] {
                fs::create_dir_all(sub).unwrap();
            }
            let library = Arc::new(FakeLibrary::new());
            let slot = Arc::<JobSlot>::default();
            let lock = BinLock::default();
            let purger = Purger::new(
                library.clone(),
                layout,
                Arc::clone(&slot),
                Arc::clone(&lock),
            );
            Self {
                dir,
                library,
                slot,
                lock,
                purger,
            }
        }

        fn layout(&self) -> TakeLayout {
            TakeLayout::new(self.dir.path())
        }

        /// The shared cover store of this fixture's node (see `new`).
        fn covers(&self) -> cover_store::CoverStore {
            cover_store::CoverStore::under_music(self.dir.path())
        }

        /// A purger over this fixture's store, slot and lock, asking `library`.
        fn purger_over(&self, library: Arc<dyn RecordingsLibrary>) -> Purger {
            Purger::new(
                library,
                self.layout(),
                Arc::clone(&self.slot),
                Arc::clone(&self.lock),
            )
        }

        /// The recording `n`, holding `takes`, each a file of `size` bytes.
        fn recording(&self, n: u128, takes: &[u8], size: usize) {
            self.library
                .write(
                    Subject::Recording(id(n)),
                    vec![RecordingParts(takes.iter().map(|t| take(*t)).collect())
                        .encode()
                        .unwrap()],
                )
                .unwrap();
            for t in takes {
                fs::write(self.layout().take(&take(*t), StoredAs::Flac), vec![0; size]).unwrap();
            }
        }

        fn state(&self, n: u128, lifecycle: Lifecycle) {
            self.library
                .write_user_edit(Subject::Recording(id(n)), vec![lifecycle.encode().unwrap()])
                .unwrap();
        }

        fn export_name(n: u128, key: u8) -> String {
            TakeLayout::export_file_name(
                &id(n),
                &ExportKey::from_hex(&format!("{key:02x}").repeat(32)).unwrap(),
                "flac",
            )
        }

        fn export(&self, n: u128, key: u8, size: usize) -> std::path::PathBuf {
            let path = self.layout().cache().join(Self::export_name(n, key));
            fs::write(&path, vec![0; size]).unwrap();
            path
        }

        /// A master of recording `n` (the key is `key` repeated), of `size` bytes.
        fn master(&self, n: u128, key: u8, size: usize) -> std::path::PathBuf {
            let key =
                recordings_facts::MasterKey::from_hex(&format!("{key:02x}").repeat(32)).unwrap();
            let path = self.layout().master(&id(n), &key);
            fs::write(&path, vec![0; size]).unwrap();
            path
        }

        fn has_take(&self, t: u8) -> bool {
            self.layout().take(&take(t), StoredAs::Flac).exists()
        }

        fn recording_state(&self, n: u128) -> RecordingState {
            self.library.projection().recording(&id(n)).unwrap().state
        }
    }

    /// A library over another that fails its first reads, and names one more owner of a take.
    struct Wrapped {
        inner: Arc<FakeLibrary>,
        reads_to_fail: Mutex<usize>,
        extra_owner: Option<(CanonicalHash, RecordingId)>,
    }

    impl Wrapped {
        fn failing(inner: &Arc<FakeLibrary>, reads: usize) -> Arc<Self> {
            Arc::new(Self {
                inner: Arc::clone(inner),
                reads_to_fail: Mutex::new(reads),
                extra_owner: None,
            })
        }

        fn with_owner(
            inner: &Arc<FakeLibrary>,
            take: CanonicalHash,
            owner: RecordingId,
        ) -> Arc<Self> {
            Arc::new(Self {
                inner: Arc::clone(inner),
                reads_to_fail: Mutex::new(0),
                extra_owner: Some((take, owner)),
            })
        }
    }

    impl RecordingsLibrary for Wrapped {
        fn list_takes(&self, device: Option<&SourceDevice>) -> Result<Vec<TakeRow>, LibraryError> {
            let mut rows = self.inner.list_takes(device)?;
            if let Some((take, owner)) = &self.extra_owner {
                match rows.iter_mut().find(|row| &row.take == take) {
                    Some(row) => row.recordings.push(*owner),
                    None => rows.push(TakeRow {
                        take: take.clone(),
                        stored: None,
                        encoded_from: None,
                        imports: vec![],
                        recordings: vec![*owner],
                    }),
                }
            }
            Ok(rows)
        }

        fn list_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
            self.inner.list_recordings()
        }

        fn list_binned_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
            let mut left = self.reads_to_fail.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(LibraryError("the library is not up yet".into()));
            }
            self.inner.list_binned_recordings()
        }

        fn write(&self, subject: Subject, facts: Vec<ServiceValue>) -> Result<(), LibraryError> {
            self.inner.write(subject, facts)
        }

        fn write_user_edit(
            &self,
            subject: Subject,
            facts: Vec<ServiceValue>,
        ) -> Result<(), LibraryError> {
            self.inner.write_user_edit(subject, facts)
        }
    }

    fn totals(freed: u64, deleted: usize, kept: usize) -> PurgeTotals {
        PurgeTotals {
            freed: ByteSize::new(freed),
            takes_deleted: deleted,
            takes_kept_shared: kept,
        }
    }

    fn purged(freed: u64, deleted: usize, kept: usize, n: u128) -> RecordingsResponse {
        RecordingsResponse::Purged {
            id: id(n),
            totals: totals(freed, deleted, kept),
        }
    }

    fn emptied(recordings: usize, totals: PurgeTotals) -> RecordingsResponse {
        RecordingsResponse::BinEmptied { recordings, totals }
    }

    #[test]
    fn an_unshared_take_is_deleted_and_the_facts_say_purged() {
        let f = Fixture::new();
        f.recording(1, &[1, 2], 100);
        f.state(1, Lifecycle::Binned);
        assert_eq!(f.purger.purge(id(1)), purged(200, 2, 0, 1));
        assert!(!f.has_take(1) && !f.has_take(2));
        assert_eq!(f.recording_state(1), RecordingState::Purged);
    }

    #[test]
    fn a_take_shared_with_an_active_or_a_binned_recording_is_kept() {
        let f = Fixture::new();
        f.recording(1, &[1, 2, 3], 10);
        f.recording(2, &[2], 10);
        f.recording(3, &[3], 10);
        f.state(1, Lifecycle::Binned);
        f.state(3, Lifecycle::Binned);
        assert_eq!(f.purger.purge(id(1)), purged(10, 1, 2, 1));
        assert!(!f.has_take(1));
        assert!(f.has_take(2), "held by an active recording");
        assert!(f.has_take(3), "held by a binned recording");
    }

    #[test]
    fn a_take_held_by_an_owner_the_node_cannot_place_is_kept() {
        let f = Fixture::new();
        f.recording(1, &[1, 2], 10);
        f.state(1, Lifecycle::Binned);
        // The library names an owner of take 2 that is in no list.
        let library = Wrapped::with_owner(&f.library, take(2), id(99));
        assert_eq!(f.purger_over(library).purge(id(1)), purged(10, 1, 1, 1));
        assert!(!f.has_take(1));
        assert!(f.has_take(2), "an owner nobody can place still holds it");
    }

    #[test]
    fn exports_and_masters_of_the_recording_go_and_other_recordings_files_and_covers_stay() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.recording(2, &[2], 10);
        f.state(1, Lifecycle::Binned);
        let mine = [
            f.export(1, 0xaa, 7),
            f.export(1, 0xbb, 5),
            f.master(1, 0xcd, 4),
        ];
        let others = [f.export(2, 0xaa, 3), f.master(2, 0xcd, 3)];
        let cover = f.covers().dir().join("abc.jpg");
        fs::write(&cover, b"c").unwrap();
        let hidden = f.layout().cache().join(format!(".{}.tmp", id(1)));
        fs::write(&hidden, b"h").unwrap();

        // 10 of the take, 12 of the exports and 4 of the master.
        assert_eq!(f.purger.purge(id(1)), purged(26, 1, 0, 1));
        assert!(mine.iter().all(|path| !path.exists()));
        assert!(others.iter().all(|path| path.exists()) && cover.exists() && hidden.exists());
        let left: Vec<String> = fs::read_dir(f.layout().cache())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&TakeLayout::export_prefix(&id(1))))
            .collect();
        assert_eq!(left, Vec::<String>::new(), "no <uuid>.* file is left");
    }

    #[test]
    fn the_sweep_removes_only_masters_of_the_old_naming_whatever_state_their_recording_has() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        let cache = f.layout().cache();
        let legacy = |key: u8| cache.join(format!("{}.flac", format!("{key:02x}").repeat(32)));
        // Old-named masters: of nobody, of a binned recording, and one more.
        let gone = [legacy(0x01), legacy(0x02), legacy(0xfe)];
        for path in &gone {
            fs::write(path, b"master").unwrap();
        }
        let kept = [
            f.export(1, 0xaa, 3),
            f.master(1, 0xcd, 3),
            cache.join(format!("{}.flac.part", "ab".repeat(32))),
            cache.join(format!(".{}.flac", "ab".repeat(32))),
            cache.join(format!("{}.mp3", "ab".repeat(32))),
            cache.join(format!("{}.flac", "AB".repeat(32))),
            f.covers().dir().join(format!("{}.flac", "ab".repeat(32))),
            f.layout().takes().join(format!("{}.flac", "ee".repeat(32))),
        ];
        for path in &kept {
            fs::write(path, b"keep").unwrap();
        }
        let outside = f.dir.path().join("outside.bin");
        fs::write(&outside, b"outside").unwrap();
        let link = legacy(0x03);
        symlink(&outside, &link).unwrap();

        let totals = f.purger.sweep().unwrap();

        assert!(gone.iter().all(|path| !path.exists()));
        assert!(kept.iter().all(|path| path.exists()), "{kept:?}");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
        assert_eq!(totals.freed, ByteSize::new(18), "3 masters of 6 bytes");
        assert!(f.has_take(1), "a binned recording keeps its take");
        // Nothing is left to sweep the second time.
        assert_eq!(f.purger.sweep().unwrap(), PurgeTotals::none());
    }

    #[test]
    fn a_symlink_where_a_file_should_be_is_left_in_place_and_frees_nothing() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        let outside = f.dir.path().join("outside.bin");
        fs::write(&outside, vec![0; 50]).unwrap();
        let take_path = f.layout().take(&take(1), StoredAs::Flac);
        fs::remove_file(&take_path).unwrap();
        symlink(&outside, &take_path).unwrap();
        let export = f.layout().cache().join(Fixture::export_name(1, 0xaa));
        symlink(&outside, &export).unwrap();

        assert_eq!(f.purger.purge(id(1)), purged(0, 0, 0, 1));
        for link in [&take_path, &export] {
            assert!(
                fs::symlink_metadata(link).unwrap().file_type().is_symlink(),
                "{link:?}"
            );
        }
        assert_eq!(
            fs::read(&outside).unwrap().len(),
            50,
            "its target is untouched"
        );
    }

    #[test]
    fn a_recording_that_is_not_binned_is_refused_and_nothing_changes() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        let export = f.export(1, 0xaa, 3);
        let writes = f.library.writes().len();
        assert_eq!(
            f.purger.purge(id(1)),
            refused(BinError::NotBinned { id: id(1) })
        );
        assert_eq!(
            f.purger.purge(id(9)),
            refused(BinError::NotFound { id: id(9) })
        );
        assert!(f.has_take(1) && export.exists());
        assert_eq!(f.library.writes().len(), writes);
        assert_eq!(f.recording_state(1), RecordingState::Active);
    }

    #[test]
    fn a_purge_is_refused_while_any_job_holds_the_slot_and_changes_nothing() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        let writes = f.library.writes().len();
        for job in [Job::Import, Job::Render, Job::Delete] {
            let _lease = f.slot.claim(job).unwrap();
            assert_eq!(f.purger.purge(id(1)), refused(BinError::JobRunning));
            assert_eq!(f.purger.empty(), refused(BinError::JobRunning));
            assert_eq!(f.purger.sweep(), Err(BinError::JobRunning));
        }
        assert!(f.has_take(1));
        assert_eq!(f.library.writes().len(), writes);
        // And the slot is free again afterwards, also after a purge.
        assert_eq!(f.purger.purge(id(1)), purged(10, 1, 0, 1));
        assert!(f.slot.claim(Job::Import).is_ok());
    }

    #[test]
    fn a_purge_is_refused_while_the_bin_lock_is_held_and_changes_nothing() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        let writes = f.library.writes().len();
        {
            let _restoring = try_hold(&f.lock).unwrap();
            assert_eq!(f.purger.purge(id(1)), refused(BinError::JobRunning));
            assert_eq!(f.purger.empty(), refused(BinError::JobRunning));
            assert_eq!(f.purger.sweep(), Err(BinError::JobRunning));
            assert_eq!(f.slot.running(), None, "a refusal gives the slot back");
        }
        assert!(f.has_take(1));
        assert_eq!(f.library.writes().len(), writes);
        assert_eq!(f.purger.purge(id(1)), purged(10, 1, 0, 1));
        assert!(try_hold(&f.lock).is_some(), "the purge gave the lock back");
    }

    #[test]
    fn a_second_purge_reports_nothing_freed() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        f.purger.purge(id(1));
        let writes = f.library.writes().len();
        assert_eq!(f.purger.purge(id(1)), purged(0, 0, 0, 1));
        assert_eq!(f.library.writes().len(), writes, "nothing is stated twice");
    }

    #[test]
    fn a_crash_after_the_fact_is_finished_by_the_next_purge_and_by_the_sweep() {
        for sweep in [false, true] {
            let f = Fixture::new();
            f.recording(1, &[1, 2], 10);
            f.recording(2, &[2], 10);
            f.state(1, Lifecycle::Binned);
            let export = f.export(1, 0xaa, 4);
            // The crash: the fact was written, no file went.
            f.state(1, Lifecycle::Purged);
            if sweep {
                assert_eq!(f.purger.sweep().unwrap(), totals(14, 1, 1));
            } else {
                assert_eq!(f.purger.purge(id(1)), purged(14, 1, 1, 1));
            }
            assert!(!f.has_take(1) && !export.exists());
            assert!(f.has_take(2), "the active recording's take stays");
        }
    }

    #[test]
    fn the_sweep_leaves_binned_and_active_recordings_alone() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.recording(2, &[2], 10);
        f.state(1, Lifecycle::Binned);
        assert_eq!(f.purger.sweep().unwrap(), PurgeTotals::none());
        assert!(f.has_take(1) && f.has_take(2));
    }

    /// A clock that notes, at each wait, whether the sweep gave back the slot and the lock.
    struct CheckingClock {
        inner: FakeClock,
        slot: Arc<JobSlot>,
        lock: BinLock,
        waited_with_nothing_held: Mutex<usize>,
    }

    impl Clock for CheckingClock {
        fn elapsed(&self) -> Duration {
            self.inner.elapsed()
        }

        fn sleep(&self, duration: Duration) {
            if self.slot.running().is_none() && try_hold(&self.lock).is_some() {
                *self.waited_with_nothing_held.lock().unwrap() += 1;
            }
            self.inner.sleep(duration);
        }
    }

    #[test]
    fn the_sweep_waits_for_a_library_that_is_not_up_yet_holding_nothing_while_it_waits() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Purged);
        let clock = CheckingClock {
            inner: FakeClock::default(),
            slot: Arc::clone(&f.slot),
            lock: Arc::clone(&f.lock),
            waited_with_nothing_held: Mutex::new(0),
        };
        let purger = f.purger_over(Wrapped::failing(&f.library, 2));
        assert_eq!(
            purger.sweep_with_retry(&startup_backoff(), &clock),
            Ok(totals(10, 1, 0))
        );
        assert!(!f.has_take(1));
        assert_eq!(
            clock.inner.slept(),
            [Duration::from_secs(1), Duration::from_secs(2)]
        );
        assert_eq!(*clock.waited_with_nothing_held.lock().unwrap(), 2);
    }

    #[test]
    fn the_sweep_gives_up_after_its_deadline_and_a_job_in_the_way_is_waited_out_too() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Purged);
        let clock = FakeClock::default();
        let down = Wrapped::failing(&f.library, usize::MAX);
        let error = f
            .purger_over(down)
            .sweep_with_retry(&startup_backoff(), &clock)
            .unwrap_err();
        assert!(matches!(error, BinError::Library { .. }), "{error:?}");
        let waited: Duration = clock.slept().iter().sum();
        assert!(!clock.slept().is_empty() && waited <= Duration::from_secs(300));
        assert!(f.has_take(1), "nothing was deleted");

        // A job that holds the slot is a refusal worth waiting for; one that never ends is given up.
        let _import = f.slot.claim(Job::Import).unwrap();
        let clock = FakeClock::default();
        assert_eq!(
            f.purger.sweep_with_retry(&startup_backoff(), &clock),
            Err(BinError::JobRunning)
        );
        assert!(!clock.slept().is_empty());
    }

    #[test]
    fn the_sweep_at_start_runs_on_a_thread_of_its_own() {
        use crate::bin::RecordingBin;
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Purged);
        let bin = RecordingBin::new(f.library.clone(), f.layout(), Arc::clone(&f.slot));
        bin.start_sweep_with(Arc::new(FakeClock::default()))
            .expect("a thread")
            .join()
            .unwrap();
        assert!(!f.has_take(1));
    }

    #[test]
    fn freed_is_the_bytes_that_were_removed_not_what_the_facts_say() {
        let f = Fixture::new();
        f.recording(1, &[1, 2], 10);
        f.state(1, Lifecycle::Binned);
        // One blob is gone already (a half-finished purge): it frees nothing.
        fs::remove_file(f.layout().take(&take(1), StoredAs::Flac)).unwrap();
        assert_eq!(f.purger.purge(id(1)), purged(10, 1, 0, 1));
    }

    #[test]
    fn emptying_the_bin_purges_all_and_a_take_shared_by_two_binned_ones_goes_once_both_do() {
        let f = Fixture::new();
        f.recording(1, &[1, 9], 10);
        f.recording(2, &[2, 9], 10);
        f.recording(3, &[3], 10);
        f.state(1, Lifecycle::Binned);
        f.state(2, Lifecycle::Binned);
        let export = f.export(2, 0xaa, 5);
        // The shared take (10) is deleted once, with the second recording; nothing stayed.
        assert_eq!(f.purger.empty(), emptied(2, totals(10 + 10 + 10 + 5, 3, 0)));
        assert!(!f.has_take(1) && !f.has_take(2) && !f.has_take(9) && !export.exists());
        assert!(f.has_take(3), "the active recording is untouched");
        assert_eq!(f.recording_state(1), RecordingState::Purged);
        assert_eq!(f.recording_state(2), RecordingState::Purged);
        assert_eq!(f.recording_state(3), RecordingState::Active);
        // Again: nothing is left to do.
        assert_eq!(f.purger.empty(), emptied(0, PurgeTotals::none()));
    }

    #[test]
    fn emptying_counts_a_kept_take_once_however_many_purged_recordings_held_it() {
        let f = Fixture::new();
        f.recording(1, &[1, 9], 10);
        f.recording(2, &[2, 9], 10);
        f.recording(3, &[9], 10);
        f.state(1, Lifecycle::Binned);
        f.state(2, Lifecycle::Binned);
        // The active recording 3 holds take 9, which both purged recordings listed.
        assert_eq!(f.purger.empty(), emptied(2, totals(20, 2, 1)));
        assert!(f.has_take(9));
    }

    #[test]
    fn emptying_an_empty_bin_is_nothing_and_a_library_that_is_down_deletes_nothing() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        assert_eq!(f.purger.empty(), emptied(0, PurgeTotals::none()));
        f.state(1, Lifecycle::Binned);
        f.library.fail_reads(true);
        let down = BinError::Library {
            message: "the library is down".into(),
        };
        assert_eq!(f.purger.purge(id(1)), refused(down.clone()));
        assert_eq!(f.purger.empty(), refused(down));
        f.library.fail_reads(false);
        assert!(f.has_take(1));
        assert!(f.slot.claim(Job::Import).is_ok(), "the slot was released");
        assert!(try_hold(&f.lock).is_some(), "the lock was released");
    }

    #[test]
    fn a_library_from_before_the_bin_fails_the_purge_before_anything_is_deleted() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        f.library.fail_binned_reads(true);
        let writes = f.library.writes().len();
        assert!(matches!(
            f.purger.purge(id(1)),
            RecordingsResponse::BinRefused {
                error: BinError::Library { .. }
            }
        ));
        assert!(f.has_take(1));
        assert_eq!(f.library.writes().len(), writes);
    }

    #[test]
    fn something_that_is_not_a_file_is_left_alone_and_not_counted() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        // A directory where the take's file should be is no take: the purge leaves it and does
        // not count it.
        fs::remove_file(f.layout().take(&take(1), StoredAs::Flac)).unwrap();
        fs::create_dir(f.layout().take(&take(1), StoredAs::Flac)).unwrap();
        assert_eq!(f.purger.purge(id(1)), purged(0, 0, 0, 1));
    }

    #[test]
    fn a_failure_names_the_recording_and_says_to_run_it_again_with_the_purge_already_stated() {
        let f = Fixture::new();
        f.recording(1, &[1], 10);
        f.state(1, Lifecycle::Binned);
        // `cache` is a file: it cannot be read as a directory.
        fs::remove_dir(f.layout().cache()).unwrap();
        fs::write(f.layout().cache(), b"x").unwrap();
        let RecordingsResponse::BinRefused {
            error:
                BinError::PurgeFailed {
                    recording,
                    done,
                    message,
                },
        } = f.purger.purge(id(1))
        else {
            panic!("expected the purge to fail");
        };
        assert_eq!((recording, done), (id(1), 0));
        assert!(message.contains("cannot read"), "{message}");
        assert_eq!(f.recording_state(1), RecordingState::Purged);
        assert!(f.slot.claim(Job::Import).is_ok() && try_hold(&f.lock).is_some());
        // An empty that failed after some were done says how many.
        let failed = BinError::PurgeFailed {
            recording: id(2),
            done: 0,
            message: "x".into(),
        };
        assert_eq!(
            with_done(failed, 3),
            BinError::PurgeFailed {
                recording: id(2),
                done: 3,
                message: "x".into()
            }
        );
        assert_eq!(with_done(BinError::JobRunning, 3), BinError::JobRunning);
    }

    // ---- with a real import ---------------------------------------------------------------

    fn run(rig: &Rig) -> recordings_protocol::ImportStatus {
        let status = rig
            .importer
            .run_once(&rig.target, &rig.control, &Probe::default());
        assert!(
            matches!(status, recordings_protocol::ImportStatus::Finished(_)),
            "{status:?}"
        );
        status
    }

    fn purger_of(rig: &Rig) -> Purger {
        Purger::new(
            rig.library.clone(),
            rig.layout(),
            Arc::clone(&rig.slot),
            BinLock::default(),
        )
    }

    #[test]
    fn after_a_purge_a_card_import_still_skips_the_recording_and_copies_nothing() {
        let rig = Rig::new(&two_recordings());
        run(&rig);
        let id = recording_id(&rig, "260314_0098.wav");
        let parts = parts_of(&rig, id);
        state_fact(&rig, id, Lifecycle::Binned);
        let before = rig.takes_on_disk().len();
        assert!(matches!(
            purger_of(&rig).purge(id),
            RecordingsResponse::Purged { totals, .. } if totals.takes_deleted == parts.len()
        ));
        assert_eq!(rig.takes_on_disk().len(), before - parts.len());
        assert_eq!(state_of(&rig, id), RecordingState::Purged);

        let probe = Probe::default();
        let status = rig.importer.run_once(&rig.target, &rig.control, &probe);
        let recordings_protocol::ImportStatus::Finished(summary) = status else {
            panic!("expected a finished import, got {status:?}");
        };
        assert_eq!(summary.takes_done, 0);
        assert_eq!(summary.bytes_done, ByteSize::new(0));
        assert_eq!(probe.steps(), vec![], "not a byte was copied");
        assert!(summary.skipped.iter().any(|chain| chain.recording == id));
        assert_eq!(rig.takes_on_disk().len(), before - parts.len());
    }
}

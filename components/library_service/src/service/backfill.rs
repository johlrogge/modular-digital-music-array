//! Explicit blob backfill: the identity hashes (ADR-010, ADR-012) and, when the scope
//! asks for it, the exact `DurationMs` for tracks that lack it and the fine spectrum
//! (ADR-054 §2) of tracks whose audio has no valid spectrum file.
//!
//! Started only by an `IdentityBackfill` request, never at startup. Each request is one
//! run on the identity lane (see `identity_lane`): one long-lived low-priority thread, so
//! it cannot block library requests, and it paces itself by playback and waits for the
//! conversion worker. Resumable: tracks that already carry the requested hash facts (and
//! audio that already has a spectrum file) are left out when the run is planned, and
//! cancelling keeps progress.
//!
//! One item is one track and one path: whatever the track is missing is computed, its
//! identity facts first and then, under the AudioHash it now has, its spectrum. The
//! spectrum is a file in the spectrum store, not a fact, so it needs no `retire_gate`.
//!
//! The same path works the lane's other items, one per stored ingest (ADR-013 amendment
//! 2026-12-07 §1, see `identity_items`): such an item is planned when it is taken, with
//! the widest scope, and its outcome is not part of any run's progress. An item that
//! writes an identity hash ends with the self-heal of the track's duplicate group.

use super::cover_sweep::in_grace;
use super::identity_lane::{Item, LaneStart, RunEnd};
use super::*;
use crate::identity::{drop_page_cache, lower_current_thread_priority};
use crate::ipc::{
    IdentityBackfillProgress, IdentityBackfillScope, IdentityBackfillStart, IdentityBackfillStatus,
};
use music_primitives::AudioHash;
use spectrum_store::{Lookup, SpectrumStore, StoreError};
use std::time::{Duration, SystemTime};
use storage_primitives::ByteSize;

/// What one second of a track's spectrum takes on disk: 150 entries of 29 bytes (ADR-054 §1).
const SPECTRUM_BYTES_PER_SECOND: u64 = 150 * 29;
/// What a track of unknown length is assumed to take: a six-minute track, rounded up.
const UNKNOWN_DURATION_SPECTRUM_BYTES: u64 = 1_600_000;
/// A spectrum run is refused unless the disk has this much more than the spectra will take.
pub(super) const SPECTRUM_FREE_SPACE_RESERVE: ByteSize = ByteSize::from_gb(2);
/// The sweep at the end of a run leaves a file younger than this alone: a write may be in
/// flight, and a track just ingested has not been indexed for long.
pub(super) const SPECTRUM_GC_GRACE: Duration = Duration::from_secs(10 * 60);
/// An info line with the run's progress after this many items.
const PROGRESS_LOG_EVERY: usize = 25;

/// One track to process, with only what it is still missing.
pub(super) struct Work {
    hash: ContentHash,
    blob: PathBuf,
    /// The identity facts it lacks (`BlobFactSet::NONE` for an item that only banks a spectrum).
    opts: BlobFactSet,
    /// The AudioHash it carries when planned: `IndexedTrackInfo::audio_hash`, the one rule for
    /// which hash keys a track's spectrum file (the console reads by the same rule).
    audio: Option<AudioHash>,
    /// Its spectrum is to be banked, once it has an AudioHash.
    spectrum: bool,
    /// The length the index knows, for the disk estimate.
    duration_seconds: Option<u32>,
}

impl Work {
    /// Whether the item has anything left to compute.
    fn has_work(&self) -> bool {
        self.opts != BlobFactSet::NONE || self.spectrum
    }
}

/// What the lane carries: a track of a backfill run, planned with the run, or a track that
/// was just stored, planned when its turn comes (what it still lacks then is what counts,
/// and a marker that outlives a restart holds no more than the hash).
pub(super) enum Task {
    Planned(Work),
    Ingested(ContentHash),
}

/// What one item came to.
#[derive(Debug, Default)]
struct ItemOutcome {
    /// Why it failed, if it did.
    failure: Option<String>,
    /// Nothing was left to write for it (or its track was retired).
    skipped: bool,
    /// The disk is full: every further spectrum would meet it too.
    out_of_space: bool,
}

impl ItemOutcome {
    fn failed(why: impl Into<String>) -> Self {
        Self {
            failure: Some(why.into()),
            ..Self::default()
        }
    }
}

/// Whether the store has no valid spectrum under `audio`. A disk error counts as absent: the
/// write that follows will say what is wrong.
fn spectrum_absent(store: &SpectrumStore, audio: &AudioHash) -> bool {
    !matches!(store.check(audio), Ok(Lookup::Found(_)))
}

/// What a spectrum of a track of `duration_seconds` takes on disk (a conservative size when the
/// length is unknown).
pub(super) fn spectrum_bytes_for(duration_seconds: Option<u32>) -> u64 {
    duration_seconds.map_or(UNKNOWN_DURATION_SPECTRUM_BYTES, |s| {
        u64::from(s) * SPECTRUM_BYTES_PER_SECOND
    })
}

/// What the spectra of the run's items take on disk.
fn spectrum_bytes_needed(work: &[Work]) -> ByteSize {
    ByteSize::new(
        work.iter()
            .filter(|w| w.spectrum)
            .map(|w| spectrum_bytes_for(w.duration_seconds))
            .fold(0u64, u64::saturating_add),
    )
}

/// Whether the disk refused for lack of room.
fn is_out_of_space(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::Io { source, .. }
            if matches!(source.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT))
    )
}

/// What banking one spectrum came to.
enum SpectrumStep {
    /// A valid file was there already (a twin item banked it).
    Held,
    Banked,
    Failed(String),
    /// The disk is full: every further spectrum would meet it too.
    OutOfSpace(String),
}

/// What an item's identity part came to.
struct IdentityStep {
    retired: bool,
    had_facts: bool,
    wrote: bool,
    /// An identity hash (AudioHash or PcmHash) of the track was written: the trigger of the
    /// self-heal (ADR-013 amendment 2026-12-07 §2).
    wrote_hash: bool,
    /// Why it failed, if it did.
    failure: Option<String>,
    /// The AudioHash the item's spectrum goes under: none for a retired track.
    audio: Option<AudioHash>,
}

/// What the sweep at the end of a run removed, or why it did not sweep.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct SpectrumSweep {
    pub(super) spectra_removed: usize,
    pub(super) temp_files_removed: usize,
    /// Files it meant to remove and could not (logged).
    pub(super) failed: usize,
    /// Why nothing was swept: the index is not known to be current (the sweep fails closed,
    /// as the cover sweep does).
    pub(super) refused: Option<String>,
}

/// The AudioHashes any indexed track carries (retired and binned ones included: they keep
/// their files), or why that is not known: the index must have been brought up to date
/// (`caught_up`, the cause if it was not), or an index that is behind would make every file
/// an orphan. The one place the sweep fails closed, over plain values.
pub(super) fn carried_audio(
    caught_up: Result<(), String>,
    tracks: &[IndexedTrackInfo],
) -> Result<HashSet<String>, String> {
    caught_up
        .map_err(|cause| format!("the track index could not be brought up to date: {cause}"))?;
    Ok(tracks
        .iter()
        .flat_map(|t| t.audio_hashes().map(str::to_owned))
        .collect())
}

/// `Ok` when a disk with `free` room can take spectra of `needed` bytes and still have the
/// `reserve` left. Nothing needed asks nothing of the disk.
pub(super) fn room_for_spectra(
    needed: ByteSize,
    free: ByteSize,
    reserve: ByteSize,
) -> Result<(), ProtocolError> {
    if needed.bytes() == 0 {
        return Ok(());
    }
    let needed = needed.saturating_add(reserve);
    if free.bytes() < needed.bytes() {
        return Err(ProtocolError::InsufficientSpace { needed, free });
    }
    Ok(())
}

/// The AudioHash an item's spectrum goes under: none for a retired track; the hash the item
/// computed only if its fact was written (or already held), so a failed write cannot leave a
/// file under a hash the index does not carry; otherwise the hash the track carried when
/// planned.
pub(super) fn spectrum_audio(
    retired: bool,
    computed: Option<AudioHash>,
    written: bool,
    planned: Option<&AudioHash>,
) -> Option<AudioHash> {
    if retired {
        return None;
    }
    computed.filter(|_| written).or_else(|| planned.cloned())
}

/// A track as the plan sees it, taken under the `tracks` lock and worked on without it.
struct Candidate {
    hash: ContentHash,
    blob: PathBuf,
    /// What identity facts it lacks, if any.
    opts: Option<BlobFactSet>,
    audio: Option<AudioHash>,
    duration_seconds: Option<u32>,
}

/// Result of re-checking a planned track right before writing.
enum Recheck {
    /// The entity is gone (retired since planning): write nothing.
    Retired,
    /// The facts the live track still lacks (possibly none).
    Write(Vec<(MusicValue, music_facts::FactSource)>),
}

fn progress_mut(status: &mut IdentityBackfillStatus) -> Option<&mut IdentityBackfillProgress> {
    match status {
        IdentityBackfillStatus::Idle | IdentityBackfillStatus::Unknown => None,
        IdentityBackfillStatus::Running(p)
        | IdentityBackfillStatus::Done(p)
        | IdentityBackfillStatus::Cancelled(p)
        | IdentityBackfillStatus::Failed(p) => Some(p),
    }
}

impl LibraryService {
    pub(super) fn identity_backfill_status(&self) -> IdentityBackfillStatus {
        self.identity_backfill.lock().unwrap().clone()
    }

    /// Handle `CancelIdentityBackfill`: ask a running worker to stop after the
    /// track in hand. The state flips to `Cancelled` when the worker notices.
    pub(super) fn cancel_identity_backfill(&self) -> IdentityBackfillStatus {
        let status = self.identity_backfill.lock().unwrap();
        if matches!(*status, IdentityBackfillStatus::Running(_)) {
            self.identity_lane.cancel_run();
        }
        status.clone()
    }

    /// The spectrum store of this node (`<music>/spectra/v1`).
    pub(super) fn spectrum_store(&self) -> SpectrumStore {
        SpectrumStore::under_music(&self.music_dir)
    }

    /// Plan the run: tracks with a blob that lack a requested hash fact or, when the scope
    /// asks for spectra, whose AudioHash has no valid spectrum file. Audio is planned once: a
    /// second track with the same AudioHash is left out. A track without an AudioHash is
    /// planned (it gets one first); a twin it turns out to have is found at work time.
    ///
    /// The tracks are snapshotted under the `tracks` lock; the store is read (one header per
    /// track) after it is let go.
    pub(super) fn plan_identity_backfill(&self, scope: IdentityBackfillScope) -> Vec<Work> {
        self.plan_tracks(scope, None)
    }

    /// Whether a track lacks anything an item computes (the disk is not asked: an item
    /// that finds no room gives up only its spectrum).
    pub(super) fn lacks_identity_work(&self, hash: &ContentHash) -> bool {
        !self
            .plan_tracks(IdentityBackfillScope::ALL, Some(hash))
            .is_empty()
    }

    /// The one planner: the tracks of the library, or only `only`, as [`Work`].
    fn plan_tracks(&self, scope: IdentityBackfillScope, only: Option<&ContentHash>) -> Vec<Work> {
        let candidates: Vec<Candidate> = {
            let tracks = self.tracks.lock().unwrap();
            tracks
                .iter()
                .filter(|t| only.is_none_or(|h| t.content_hash == *h))
                .filter(|t| !t.is_retired())
                .filter(|t| !t.blob_path.as_os_str().is_empty())
                .map(|t| Candidate {
                    hash: t.content_hash.clone(),
                    blob: self.music_dir.join(&t.blob_path),
                    opts: BlobFactSet::missing(scope, t.provenance.iter().map(|(v, _)| v)),
                    audio: t.audio_hash().cloned(),
                    duration_seconds: t.duration_seconds,
                })
                .collect()
        };
        let store = self.spectrum_store();
        let mut planned_audio = HashSet::new();
        candidates
            .into_iter()
            .filter_map(|c| {
                let spectrum = scope.include_spectrum
                    && match &c.audio {
                        Some(a) => {
                            spectrum_absent(&store, a)
                                && planned_audio.insert(a.as_str().to_owned())
                        }
                        // No AudioHash yet: `opts` asks for it, and this item hashes first.
                        None => true,
                    };
                if c.opts.is_none() && !spectrum {
                    return None;
                }
                Some(Work {
                    hash: c.hash,
                    blob: c.blob,
                    opts: c.opts.unwrap_or(BlobFactSet::NONE),
                    audio: c.audio,
                    spectrum,
                    duration_seconds: c.duration_seconds,
                })
            })
            .collect()
    }

    /// Plan the item of a track that was stored: what it lacks now, of everything an item
    /// can compute. The disk is asked as a run's plan asks it (`ensure_room_for_spectra`),
    /// but the answer differs in what it refuses: a run is refused as a whole, an item gives
    /// up only its spectrum (logged), so that its identity facts, which the self-heal
    /// waits for, are never held back by a full disk. `None`: nothing to do (the track is
    /// gone or retired, or has everything).
    fn plan_ingested(&self, hash: &ContentHash) -> Option<Work> {
        let work = self
            .plan_tracks(IdentityBackfillScope::ALL, Some(hash))
            .pop()?;
        let room = self.ensure_room_for_spectra(std::slice::from_ref(&work));
        if let Err(refused) = &room {
            tracing::warn!(
                hash = %hash.as_str(), %refused,
                "The disk did not allow the spectrum of a stored track (no room, or its free space is unknown); its identity facts are still computed"
            );
        }
        Some(Work {
            spectrum: work.spectrum && room.is_ok(),
            ..work
        })
        .filter(Work::has_work)
    }

    /// Refuse a run whose spectra the disk has no room for (with the reserve). A run with no
    /// spectrum to compute asks nothing of the disk.
    fn ensure_room_for_spectra(&self, work: &[Work]) -> Result<(), ProtocolError> {
        let needed = spectrum_bytes_needed(work);
        // Nothing to compute: return before the `statvfs` probe, which a run without spectra
        // has no reason to make (or to fail on).
        if needed.bytes() == 0 {
            return Ok(());
        }
        let free = (self.free_space)(&self.music_dir).map_err(|e| ProtocolError::Internal {
            message: format!("cannot tell how much disk space is free: {e}"),
        })?;
        room_for_spectra(needed, free, SPECTRUM_FREE_SPACE_RESERVE)
    }

    /// The sweep at the end of every run: remove the spectra no indexed track carries and
    /// the temporary files of writes, each only when older than [`SPECTRUM_GC_GRACE`] at `now`
    /// (so a write in flight, or a track whose facts the index has not caught up with, loses
    /// nothing). "Carries" is wider than the key of `audio_hash()`: any AudioHash of any indexed
    /// track, retired and binned ones included, keeps its file.
    ///
    /// Fails closed: the index is brought up to date first, and when that fails nothing is
    /// removed (`refused`). No projection lock is held across the catch-up.
    pub(super) fn sweep_spectra(&self, now: SystemTime) -> SpectrumSweep {
        let caught_up = self.catch_up().map(|_| ()).map_err(|e| e.to_string());
        self.sweep_spectra_after(now, caught_up)
    }

    /// [`sweep_spectra`](Self::sweep_spectra) given how the catch-up went.
    pub(super) fn sweep_spectra_after(
        &self,
        now: SystemTime,
        caught_up: Result<(), String>,
    ) -> SpectrumSweep {
        let mut sweep = SpectrumSweep::default();
        let carried = carried_audio(caught_up, &self.tracks.lock().unwrap());
        let carried = match carried {
            Ok(carried) => carried,
            Err(reason) => {
                tracing::warn!(%reason, "Spectrum sweep refused: index not current; nothing swept");
                sweep.refused = Some(reason);
                return sweep;
            }
        };
        let store = self.spectrum_store();
        let listing = match store.list() {
            Ok(listing) => listing,
            Err(e) => {
                tracing::warn!(error = %e, "Cannot list the spectrum store; nothing swept");
                return sweep;
            }
        };
        for stored in &listing.spectra {
            if carried.contains(stored.hash.as_str())
                || in_grace(stored.modified, now, SPECTRUM_GC_GRACE)
            {
                continue;
            }
            match store.remove(&stored.hash) {
                Ok(true) => sweep.spectra_removed += 1,
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "Cannot remove an orphan spectrum");
                    sweep.failed += 1;
                }
            }
        }
        for temp in &listing.temp_files {
            if in_grace(temp.modified, now, SPECTRUM_GC_GRACE) {
                continue;
            }
            match store.remove_temp(temp) {
                Ok(true) => sweep.temp_files_removed += 1,
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "Cannot remove a stale temporary file");
                    sweep.failed += 1;
                }
            }
        }
        sweep
    }

    /// Handle `IdentityBackfill`: open the run on the lane, or report that one is
    /// running. If the lane's thread cannot be spawned the status is left as it was.
    pub(super) fn start_identity_backfill(
        &self,
        scope: IdentityBackfillScope,
    ) -> Result<IdentityBackfillStart, ProtocolError> {
        let mut status = self.identity_backfill.lock().unwrap();
        if let IdentityBackfillStatus::Running(p) = &*status {
            // A lane thread that died leaves its run open: the request that finds it
            // running starts a thread again (a no-op while one lives).
            if let Err(e) = self.ensure_identity_lane_thread() {
                tracing::warn!(error = %e, "The identity lane's thread did not restart");
            }
            return Ok(IdentityBackfillStart::AlreadyRunning(p.clone()));
        }

        let work = self.plan_identity_backfill(scope);
        self.ensure_room_for_spectra(&work)?;
        let progress = IdentityBackfillProgress {
            scope,
            total: work.len(),
            done: 0,
            failed: 0,
            skipped: 0,
            last_error: None,
        };
        // Running before the run opens, so the lane's first update finds it.
        let previous = std::mem::replace(
            &mut *status,
            IdentityBackfillStatus::Running(progress.clone()),
        );

        if let Err(e) = self.ensure_identity_lane_thread() {
            *status = previous;
            return Err(ProtocolError::Internal {
                message: format!("failed to start identity backfill worker: {e}"),
            });
        }
        if self
            .identity_lane
            .open_run(work.into_iter().map(Task::Planned).collect())
            .is_err()
        {
            // The status said no run was open, the lane says one is: a fault, not a state.
            *status = previous;
            return Err(ProtocolError::Internal {
                message: "the identity lane has a run open that the status does not know".into(),
            });
        }

        Ok(IdentityBackfillStart::Started(progress))
    }

    /// Start the lane's thread if none runs: the first run starts it, it then lives as long
    /// as the service. A thread that died gave up its claim, so the next run starts a new one.
    /// The one rule of who starts it: a lane that is [`LaneStart::Driven`] gets no thread from
    /// anyone (its caller drives it), whatever asks.
    pub(super) fn ensure_identity_lane_thread(&self) -> std::io::Result<()> {
        if self.lane_start == LaneStart::Driven {
            return Ok(());
        }
        let Some(claim) = self.identity_lane.claim_thread() else {
            return Ok(());
        };
        let (lane, service) = (Arc::clone(&self.identity_lane), self.self_ref.clone());
        // A failed spawn drops the closure, and the claim with it.
        std::thread::Builder::new()
            .name("identity-lane".into())
            .spawn(move || {
                let _claim = claim;
                lower_current_thread_priority();
                // SIGTERM does not stop the lane: the process exits under it. That is safe,
                // because each item's facts go to ACID in one write and nothing else is kept:
                // an item cut short is planned again by the next run.
                //
                // The thread holds the service only while it works an item, so an idle lane
                // does not keep the service alive; the service's `Drop` ends the lane.
                let mut acid_client = None;
                lane.work(
                    |item| {
                        let Some(service) = service.upgrade() else {
                            lane.shutdown();
                            return;
                        };
                        service.work_item(item, &mut acid_client);
                    },
                    |end| match service.upgrade() {
                        Some(service) => service.end_identity_run(end),
                        None => lane.shutdown(),
                    },
                );
            })
            .map(|_| ())
    }

    fn update_backfill(&self, f: impl FnOnce(&mut IdentityBackfillProgress)) {
        if let Some(p) = progress_mut(&mut self.identity_backfill.lock().unwrap()) {
            f(p);
        }
    }

    /// The run has no items left: leave it `Done`, `Cancelled` or `Failed`. A cancel that came
    /// after the last track left nothing to cancel, so that run is `Done`.
    ///
    /// Every run sweeps the spectrum store first (ADR-054 §2.5), whether it finished, was
    /// cancelled or stopped: orphans and stale temporary files are orphans either way, the
    /// grace period protects what is in flight, and after a run that stopped for lack of room
    /// the sweep may give some back. The sweep runs before the status is taken (it reads the
    /// index).
    pub(super) fn end_identity_run(&self, end: RunEnd) {
        if !matches!(
            &*self.identity_backfill.lock().unwrap(),
            IdentityBackfillStatus::Running(_)
        ) {
            return;
        }
        let sweep = self.sweep_spectra(SystemTime::now());

        let mut status = self.identity_backfill.lock().unwrap();
        if let IdentityBackfillStatus::Running(p) = &*status {
            let p = p.clone();
            let end = match end {
                RunEnd::Cancelled if p.done >= p.total => RunEnd::Finished,
                end => end,
            };
            tracing::info!(
                total = p.total,
                done = p.done,
                failed = p.failed,
                skipped = p.skipped,
                end = ?end,
                spectra_removed = sweep.spectra_removed,
                spectrum_temp_files_removed = sweep.temp_files_removed,
                spectrum_sweep_failures = sweep.failed,
                spectrum_sweep_refused = sweep.refused.as_deref(),
                "Identity backfill finished"
            );
            *status = match end {
                RunEnd::Stopped => IdentityBackfillStatus::Failed(p),
                RunEnd::Cancelled => IdentityBackfillStatus::Cancelled(p),
                RunEnd::Finished => IdentityBackfillStatus::Done(p),
            };
        }
    }

    /// Re-check a planned track against the live index. The caller must hold
    /// `retire_gate`, otherwise the answer can be stale by the time it writes.
    fn recheck_identity_facts(
        &self,
        _gate: &super::RetireGuard<'_>,
        hash: &ContentHash,
        facts: Vec<(MusicValue, music_facts::FactSource)>,
    ) -> Recheck {
        let tracks = self.tracks.lock().unwrap();
        let Some(track) = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == hash.as_str())
        else {
            return Recheck::Retired;
        };
        if track.is_retired() {
            return Recheck::Retired;
        }
        let Some(missing) = BlobFactSet::missing(
            IdentityBackfillScope::ALL,
            track.provenance.iter().map(|(v, _)| v),
        ) else {
            return Recheck::Write(Vec::new());
        };
        Recheck::Write(
            facts
                .into_iter()
                .filter(|(v, _)| match v {
                    MusicValue::AudioHash(_) => missing.audio_hash,
                    MusicValue::PcmHash(_) => missing.pcm_hash,
                    MusicValue::DurationMs(_) => missing.duration_ms,
                    _ => false,
                })
                .collect(),
        )
    }

    /// The lane's own ACID client, connected when first needed and kept: nng REQ sockets
    /// must not be shared between concurrent requests, and the request threads use
    /// `self.acid_client`.
    fn lane_acid_client<'a>(
        &self,
        slot: &'a mut Option<AcidClient>,
    ) -> Result<&'a AcidClient, acid_client::ClientError> {
        if slot.is_none() {
            *slot = Some(AcidClient::connect(&self.acid_socket)?);
        }
        Ok(slot.as_ref().expect("connected just above"))
    }

    /// Work one item of the lane, once, whatever comes of it. An item of a run ends counted
    /// in the run's progress; an item of the lane's own (a stored ingest) is in no run's
    /// progress, and its marker is removed (ADR-013 amendment 2026-12-07 §1).
    ///
    /// A crash between an item's hash write and the self-heal that follows leaves the group
    /// to the later dedup scan (`dedup --deep`), which ADR-013 accepts: the item queued again
    /// at the next start finds nothing left to write, so nothing triggers the heal.
    pub(super) fn work_item(&self, item: Item<Task>, acid_client: &mut Option<AcidClient>) {
        let (of_run, task) = match item {
            Item::Backfill(task) => (true, task),
            Item::Priority(task) => (false, task),
        };
        // Backstop only: hashing panics are already contained per hash in
        // `identity_facts_for_blob`.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.work_task(&task, acid_client)
        }))
        .unwrap_or_else(|_| ItemOutcome::failed("backfill worker panicked"));

        if of_run {
            self.count_in_run(outcome);
            return;
        }
        if let Some(why) = &outcome.failure {
            tracing::warn!(error = %why, "An ingest item failed; it is not tried again");
        }
        if let Task::Ingested(hash) = &task {
            self.finish_ingest_item(hash);
        }
    }

    /// The item's track, planned when the item is an ingest's, then worked: the one path.
    fn work_task(&self, task: &Task, acid_client: &mut Option<AcidClient>) -> ItemOutcome {
        match task {
            Task::Planned(work) => self.work_planned(work, acid_client),
            Task::Ingested(hash) => match self.plan_ingested(hash) {
                Some(work) => self.work_planned(&work, acid_client),
                None => ItemOutcome {
                    skipped: true,
                    ..ItemOutcome::default()
                },
            },
        }
    }

    /// Put an item of the open run in its progress.
    fn count_in_run(&self, outcome: ItemOutcome) {
        let mut counts = (0, 0, 0);
        self.update_backfill(|p| {
            p.done += 1;
            if outcome.skipped {
                p.skipped += 1;
            }
            if let Some(why) = outcome.failure {
                p.failed += 1;
                p.last_error = Some(why);
            }
            counts = (p.done, p.total, p.failed);
        });
        let (done, total, failed) = counts;
        if done > 0 && done % PROGRESS_LOG_EVERY == 0 {
            tracing::info!(done, total, failed, "Identity backfill progress");
        }

        if outcome.out_of_space {
            // Every further spectrum would meet the same disk: end the run, as an error.
            self.identity_lane.stop_run();
        }
    }

    fn work_planned(&self, w: &Work, acid_client: &mut Option<AcidClient>) -> ItemOutcome {
        let client = match self.lane_acid_client(acid_client) {
            Ok(client) => client,
            // The track counts as handled and failed, as the protocol defines.
            Err(e) => return ItemOutcome::failed(format!("cannot connect to ACID: {e}")),
        };
        let sources = self.sources.blob_facts();

        // A projection per item, also on unwind: the writes are visible to the index (and
        // to the next run's plan) as soon as the item is done (ADR-013 amendment §1).
        let identity = self.write_batch_and_project_with(client, |writer| {
            let computed = identity_facts_for_blob(&w.blob, w.opts, &sources);
            let hash_failed = !computed.errors.is_empty();

            #[cfg(test)]
            if let Some(hook) = self.identity_write_hook.lock().unwrap().as_ref() {
                hook(self, &w.hash);
            }

            // The plan is a snapshot: the track may be retired (hard replace, later
            // a duplicate merge) while its blob is being hashed, and the blob stays
            // on disk. Writing then would resurrect the entity, because identity
            // facts are provenance-tracked. So re-check liveness right before
            // writing, and hold `retire_gate` from the re-check until the write
            // returns: a retire either finished before the re-check (entity gone,
            // nothing written) or starts after the write (its read sees our fact).
            // ACID has no conditional write, so the gate is what closes the window.
            // The one case left is a retire whose catch-up failed: the entity is
            // gone in ACID but still indexed, and that failure is logged.
            let had_facts = !computed.facts.is_empty();
            let computed_audio = computed.facts.iter().find_map(|(v, _)| match v {
                MusicValue::AudioHash(h) => Some(h.clone()),
                _ => None,
            });
            let (retired, to_write_empty, write_error, hash_in_write) = {
                let gate = self.retire_gate.lock().unwrap();
                match self.recheck_identity_facts(&gate, &w.hash, computed.facts) {
                    Recheck::Retired => (true, true, None, false),
                    Recheck::Write(to_write) if to_write.is_empty() => (false, true, None, false),
                    Recheck::Write(to_write) => {
                        let hash_in_write = to_write.iter().any(|(v, _)| {
                            matches!(v, MusicValue::AudioHash(_) | MusicValue::PcmHash(_))
                        });
                        let err = match writer.write_music_facts(&w.hash, &to_write) {
                            Ok(_) => None,
                            Err(e) => {
                                tracing::warn!(
                                    hash = %w.hash.as_str(), error = %e,
                                    "identity fact write failed"
                                );
                                Some(format!("write failed: {e}"))
                            }
                        };
                        (false, false, err, hash_in_write)
                    }
                }
            };

            let failed = !retired && (hash_failed || write_error.is_some());
            IdentityStep {
                retired,
                had_facts,
                wrote: !to_write_empty,
                wrote_hash: hash_in_write && write_error.is_none(),
                audio: spectrum_audio(
                    retired,
                    computed_audio,
                    write_error.is_none(),
                    w.audio.as_ref(),
                ),
                failure: failed.then(|| {
                    write_error
                        .or_else(|| computed.errors.last().cloned())
                        .unwrap_or_else(|| "identity facts failed".into())
                }),
            }
        });

        // The spectrum is decoded outside the batch and every lock: it takes seconds.
        let spectrum = match (&identity.audio, w.spectrum) {
            (Some(audio), true) => Some(self.bank_spectrum(audio, &w.blob)),
            _ => None,
        };
        let mut failure = identity.failure;
        let mut out_of_space = false;
        match &spectrum {
            Some(SpectrumStep::Failed(why)) => failure = Some(why.clone()),
            Some(SpectrumStep::OutOfSpace(why)) => {
                failure = Some(why.clone());
                out_of_space = true;
            }
            _ => {}
        }
        let banked = matches!(spectrum, Some(SpectrumStep::Banked));
        let held = matches!(spectrum, Some(SpectrumStep::Held));
        // Both reads of the blob are done: the kernel may drop its pages (once per item).
        drop_page_cache(&w.blob);

        // Exclusive outcomes: retired is skipped (even if a hash failed too, the failure is
        // moot); then failed; then "nothing left to write": hashed or banked by someone else.
        let skipped = identity.retired
            || (failure.is_none() && !identity.wrote && !banked && (identity.had_facts || held));

        // An identity hash of the track just landed: its duplicate group may be complete now,
        // whichever copy and whichever hash came last. After the spectrum, because a merge
        // archives the loser's blob; outside the batch, because the merge takes `retire_gate`
        // itself. A failure is logged there and never reaches the item.
        if identity.wrote_hash {
            self.self_heal_after_ingest_with(client, &w.hash);
        }

        ItemOutcome {
            failure,
            skipped,
            out_of_space,
        }
    }

    /// Bank the spectrum of the audio at `blob` under `audio`, unless a valid file is there
    /// (a twin of this track banked it meanwhile). Logs the time of the decode and the bank
    /// (one pass, `spectrum_of_file`) and of the write.
    fn bank_spectrum(&self, audio: &AudioHash, blob: &Path) -> SpectrumStep {
        let store = self.spectrum_store();
        if !spectrum_absent(&store, audio) {
            return SpectrumStep::Held;
        }
        let started = std::time::Instant::now();
        let computed = track_spectrum::spectrum_of_file(blob);
        let decode_and_bank = started.elapsed();
        let spectrum = match computed {
            Ok(spectrum) => spectrum,
            Err(e) => {
                tracing::warn!(blob = %blob.display(), error = %e, "Spectrum failed");
                return SpectrumStep::Failed(format!("Spectrum: {e}"));
            }
        };
        let write_started = std::time::Instant::now();
        match self.put_spectrum(&store, audio, &spectrum) {
            Ok(()) => {
                tracing::debug!(
                    audio = %audio.as_str(),
                    entries = spectrum.len(),
                    decode_and_bank_ms = u64::try_from(decode_and_bank.as_millis()).unwrap_or(u64::MAX),
                    write_ms = u64::try_from(write_started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    "Spectrum banked"
                );
                SpectrumStep::Banked
            }
            Err(e) if is_out_of_space(&e) => {
                tracing::error!(error = %e, "The disk is full; a spectrum was not stored");
                SpectrumStep::OutOfSpace(format!("the disk is full: {e}"))
            }
            Err(e) => {
                tracing::warn!(error = %e, "Spectrum not stored");
                SpectrumStep::Failed(format!("Spectrum not stored: {e}"))
            }
        }
    }

    /// `SpectrumStore::put`; a test may make the disk answer with an error of its own.
    fn put_spectrum(
        &self,
        store: &SpectrumStore,
        audio: &AudioHash,
        spectrum: &waveform::spectrum::Spectrum,
    ) -> Result<(), StoreError> {
        #[cfg(test)]
        if let Some(errno) = *self.spectrum_put_errno.lock().unwrap() {
            return Err(StoreError::Io {
                path: store.path(audio),
                source: std::io::Error::from_raw_os_error(errno),
            });
        }
        store.put(audio, spectrum)
    }
}

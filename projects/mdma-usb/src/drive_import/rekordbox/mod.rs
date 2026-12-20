//! The import of a rekordbox stick plugged into the node (ADR-057, the node pipeline): a session
//! import like the music import of a drive, sharing its job slot, its read-only mount
//! (`MountForImport`, `nosymfollow`), its status and its cancel and eject paths.
//!
//! Nothing starts on plug-in: only `PlanRekordbox` and `StartRekordbox` do.
//!
//! - **Plan** mounts the stick read-only, reads `export.pdb` and its ANLZ files through
//!   `stick-files`, looks the audio up in the node's hash cache (no file is read: the instant
//!   estimate), asks the library what it holds (`KnownFiles`, the metadata ladder, local IPC),
//!   and makes the dry run over everything. The plan is kept in memory under its `PlanId` as an
//!   immutable snapshot ([`plan::StickPlan`]) that `PlanPage` pages; the mount is kept with it.
//! - **Start** runs the per-track job of `rekordbox_import::job` with the shared host
//!   (`rekordbox_import::host`) and the node's transport. A file the hash cache knows, or that
//!   is probably a library track, is not read (ADR-057 amendment 2026-12-15). Every other file
//!   is copied once from the read-only mount into a hidden staging folder of the inbox
//!   (`.rekordbox-staging/<label>/`, which the library does not look at), hashed while it
//!   copies, and its audio hashed from the copy on the node's own disk; the library is asked,
//!   and the copy is put in place under its shared inbox path for `IngestFile` when the library
//!   lacks it, else deleted. (A file the cache knows the library lacks is copied from the stick
//!   at the send, checked against the cached content hash: a copy that is not it is read
//!   again.) Once every file is sent ([`Event::AllSent`]) the stick is unmounted: it may be
//!   taken out while conversions, facts and playlists finish.

pub(crate) mod plan;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use library_ipc_client::{ContentHash, InboxPath};
use library_scan::{
    hash_handle_cancellable, open_strict, scan_folder, HashCache, KeyScheme, Label, Links, ScanFile,
};
use mdma_client::LibraryBackend;
use pioneer_import::StickCollection;
use rekordbox_import::host::{self, Fetched, RunWith, Staged, StickHost, Transport};
use rekordbox_import::job::{Counts, Event, Failure, Job, Keep, SendError};
use rekordbox_import::ladder::{L0Facts, Probe};
use rekordbox_import::stick::{read_stick_files, resolve};
use rekordbox_import::{plan_report, track_ref, words, ImportError, Origin, PlanOptions};
use rekordbox_import_report::{MissingReason, PlaylistSelection, Selection};
use removable_media::{DiskSeq, KernelName};
use stick_files::StickFiles;
use storage_primitives::ByteSize;
use usb_protocol::{
    DeviceRef, FileFailure, ImportPhase, ImportProgress, ImportRefusal, ImportResponse, JobFailure,
    PlanId, PlanKind, PlanSection, UnlistedAudioRow, MAX_LISTED,
};

use super::copy::{copy_into_inbox, place_staged, stage_copy, CopyError, CHUNK};
use super::library::{import_writer, provenance};
use super::partition::{choose, Chosen};
use super::{refused, Core, DriveHold, FsIdentity};
use crate::exclusion::{spawn_job, Job as SlotJob};
use crate::hardware::{Hardware, MountLease};
use plan::{everything, StickPlan};

/// Connects to the library over its local IPC socket: each rekordbox job has a connection of its
/// own, on its own thread.
pub type ConnectLibrary = Arc<dyn Fn() -> Result<LibraryBackend, String> + Send + Sync>;

/// Why a plan of a stick failed: the words, and the kind when a client acts on it.
struct PlanFailure {
    message: String,
    kind: Option<JobFailure>,
}

impl From<String> for PlanFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            kind: None,
        }
    }
}

/// How many lines of what the job did the status keeps (the latest).
const RECENT_LINES: usize = 20;

/// The hidden folder of the inbox a rekordbox job stages its copies in, one folder per stick
/// label: the library's walk of the inbox skips hidden names, so nothing here is ingested.
const STAGING: &str = ".rekordbox-staging";

/// How often at most the job's progress is logged, besides at each change of phase.
const LOG_EVERY: Duration = Duration::from_secs(10);

/// What a rekordbox job is doing, as its counts say: what a progress line in the log is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Looking each track up without reading it (the hash cache, the probable tier).
    Identifying,
    /// Reading (copying and hashing) the files only a read can tell.
    Reading,
    /// Sending the files the library lacks.
    Sending,
    /// Waiting for conversions, facts and playlists.
    Settling,
}

impl Phase {
    fn of(counts: &Counts) -> Self {
        if counts.read < counts.to_read {
            Self::Reading
        } else if counts.identifying > 0 {
            Self::Identifying
        } else if counts.sending > 0 || counts.bytes_sent < counts.bytes_total {
            Self::Sending
        } else {
            Self::Settling
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Identifying => "identifying",
            Self::Reading => "reading",
            Self::Sending => "sending",
            Self::Settling => "settling",
        }
    }
}

/// How fast a rekordbox job reads, and when it last said how far it is in the log.
#[derive(Debug, Default)]
struct JobPace {
    /// When the first file was read, and the bytes read before it (none).
    reading_since: Option<Instant>,
    logged: Option<(Instant, Phase)>,
}

impl JobPace {
    /// The bytes per second the files are read at while the job reads them; none otherwise.
    fn rate(&mut self, counts: &Counts, now: Instant) -> Option<u64> {
        if Phase::of(counts) != Phase::Reading {
            return None;
        }
        let since = *self.reading_since.get_or_insert(now);
        Some(super::rate(counts.bytes_read, now.duration_since(since)))
    }

    /// Whether a progress line is due at `now` in `phase`: at a change of phase, and at most
    /// every [`LOG_EVERY`] otherwise.
    fn log_due(&mut self, phase: Phase, now: Instant) -> bool {
        let due = match self.logged {
            None => true,
            Some((at, was)) => was != phase || now.duration_since(at) >= LOG_EVERY,
        };
        if due {
            self.logged = Some((now, phase));
        }
        due
    }
}

/// A rekordbox plan that waits to be started: it keeps the mount it was made on.
pub(super) struct RekordboxHeld<H: Hardware> {
    pub(super) id: PlanId,
    pub(super) device: KernelName,
    pub(super) fs: FsIdentity,
    /// The stick's label, as its inbox folder and its `# missing:` lines name it.
    label: String,
    files: StickFiles,
    collection: Arc<StickCollection>,
    plan: Arc<StickPlan>,
    /// Where the hashes of this stick are kept, and under which keys.
    cache: (Option<PathBuf>, KeyScheme),
    pub(super) lease: MountLease<H>,
}

/// The plan pages are read from: the latest rekordbox plan.
pub(super) struct Pages {
    pub(super) id: PlanId,
    pub(super) plan: Arc<StickPlan>,
}

/// Sleep `wait`, waking early when `cancel` is set: the job's backoff on the node.
pub(super) fn sleep_unless_cancelled(wait: Duration, cancel: &AtomicBool) {
    let step = Duration::from_millis(100);
    let mut left = wait;
    while !left.is_zero() && !cancel.load(Ordering::SeqCst) {
        let now = left.min(step);
        std::thread::sleep(now);
        left -= now;
    }
}

/// The lines of a rekordbox job while it plans.
fn planning_line(phase: ImportPhase, label: &str) -> String {
    match phase {
        ImportPhase::Mounting => format!("mounting the rekordbox stick {label}"),
        ImportPhase::Scanning => format!("reading the rekordbox database of {label}"),
        _ => format!("looking the tracks of {label} up in the library"),
    }
}

/// The plan in a line, for a status that waits to be started.
fn planned_lines(id: PlanId, plan: &StickPlan) -> Vec<String> {
    let summary = plan.summary();
    let buckets = summary.buckets;
    vec![format!(
        "plan {id}: {} tracks, {} not in the library",
        buckets.total,
        buckets.not_in_library + buckets.restore
    )]
}

impl<H: Hardware + 'static> Core<H> {
    // ---- plan ---------------------------------------------------------------------------------

    /// `PlanRekordbox`: claim the slot and plan on a thread; answered at once with the status.
    pub(super) fn plan_rekordbox(self: &Arc<Self>, device: &DeviceRef) -> ImportResponse {
        let Some(connect) = self.rekordbox.clone() else {
            return super::unsupported("import a rekordbox stick");
        };
        let job = match self.slot.claim(SlotJob::DriveImport) {
            Ok(job) => job,
            Err(running) => {
                return refused(ImportRefusal::Busy {
                    running: running.describe().to_string(),
                })
            }
        };
        let chosen = match choose(&self.table.entries(), |d| self.table.disk_of(d), device) {
            Ok(chosen) => chosen,
            Err(refusal) => return refused(refusal),
        };
        let label = host::stick_label(super::label_of(&chosen.entry).as_str());
        let diskseq = self.table.diskseq(&chosen.entry.device);
        tracing::info!(device = %chosen.entry.device, %label, "rekordbox import: planning");
        let (cancel, id) = self.begin_plan(&chosen, &label, PlanKind::Rekordbox);
        {
            let mut state = self.state();
            state.lines = vec![planning_line(ImportPhase::Mounting, &label)];
        }
        let (work, settle) = (Arc::clone(self), Arc::clone(self));
        let spawned = spawn_job(
            job,
            (),
            "usb-rekordbox-plan",
            self.lower_priority,
            move || work.run_rekordbox_plan(&chosen, &label, diskseq, id, &cancel, &connect),
            move |outcome| {
                if outcome.is_none() {
                    settle.fail("the planning thread panicked".to_string());
                }
            },
        );
        if let Err(e) = spawned {
            let message = format!("cannot start the planning thread: {e}");
            self.fail(message.clone());
            return refused(ImportRefusal::Unusable { message });
        }
        self.status_response()
    }

    fn rekordbox_phase(&self, phase: ImportPhase, label: &str) {
        let mut state = self.state();
        if let Some(status) = state.status.as_mut() {
            status.phase = phase;
        }
        state.lines = vec![planning_line(phase, label)];
    }

    fn run_rekordbox_plan(
        &self,
        chosen: &Chosen,
        label: &str,
        diskseq: Option<DiskSeq>,
        id: PlanId,
        cancel: &AtomicBool,
        connect: &ConnectLibrary,
    ) {
        match self.make_rekordbox_plan(chosen, label, diskseq, id, cancel, connect) {
            Ok(Some(held)) => {
                tracing::info!(
                    device = %chosen.entry.device,
                    plan = %id,
                    tracks = held.plan.summary().buckets.total,
                    "rekordbox import: plan ready"
                );
                // a cancel (or an eject) that came meanwhile is looked for under the lock
                let cancelled = {
                    let mut state = self.state();
                    if cancel.load(Ordering::SeqCst) {
                        Some(held)
                    } else {
                        let plan = Arc::clone(&held.plan);
                        state.lines = planned_lines(id, &plan);
                        if let Some(status) = state.status.as_mut() {
                            status.phase = ImportPhase::Planned;
                            status.plan_id = Some(id);
                            status.progress.current = None;
                            status.rekordbox = Some(plan.summary().clone());
                        }
                        state.pages = Some(Pages { id, plan });
                        state.rekordbox = Some(held);
                        None
                    }
                };
                if cancelled.is_some() {
                    drop(cancelled);
                    super::gave_up(&mut self.state());
                }
            }
            Ok(None) => super::gave_up(&mut self.state()),
            Err(PlanFailure { message, kind }) => self.fail_as(message, kind),
        }
    }

    /// Mount, read, look up and plan. `None` if cancelled on the way (the mount is given back).
    fn make_rekordbox_plan(
        &self,
        chosen: &Chosen,
        label: &str,
        diskseq: Option<DiskSeq>,
        id: PlanId,
        cancel: &AtomicBool,
        connect: &ConnectLibrary,
    ) -> Result<Option<RekordboxHeld<H>>, PlanFailure> {
        let entry = &chosen.entry;
        let (lease, root, fs) = self.mount_for_import(entry, diskseq)?;
        self.rekordbox_phase(ImportPhase::Scanning, label);
        let files = StickFiles::open(&root)
            .map_err(|e| format!("cannot read the mount of {}: {e}", entry.device))?;
        let collection = read_stick_files(&files).map_err(|e| match e {
            ImportError::Read { error, .. } if error.kind() == std::io::ErrorKind::NotFound => {
                PlanFailure {
                    message: format!(
                        "not a rekordbox stick: {label} has no {}",
                        rekordbox_import::stick::EXPORT_PDB
                    ),
                    kind: Some(JobFailure::NotRekordboxStick),
                }
            }
            other => PlanFailure::from(other.to_string()),
        })?;
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }

        self.rekordbox_phase(ImportPhase::Hashing, label);
        let library = connect()?;
        let cache = self.cache_for(&fs, &root);
        let hashes = HashCache::load(cache.0.clone(), cache.1.clone());
        if let Some(problem) = hashes.problem() {
            tracing::warn!("rekordbox import: {problem}");
        }
        let Some(plan) = plan_stick(&library, &files, &collection, &hashes, label, &root, cancel)?
        else {
            return Ok(None);
        };
        Ok(Some(RekordboxHeld {
            id,
            device: entry.device.clone(),
            fs,
            label: label.to_string(),
            files,
            collection: Arc::new(collection),
            plan: Arc::new(plan),
            cache,
            lease,
        }))
    }

    // ---- page ---------------------------------------------------------------------------------

    /// `PlanPage`: a page of the latest rekordbox plan, if `plan_id` is it.
    pub(super) fn page(
        &self,
        plan_id: PlanId,
        section: PlanSection,
        offset: usize,
        limit: usize,
    ) -> ImportResponse {
        let state = self.state();
        let made = PlanId::new(state.last_plan);
        let refusal = match (&state.pages, state.last_kind) {
            _ if state.last_plan == 0 => ImportRefusal::NoPlan,
            (Some(pages), _) if pages.id == plan_id => {
                return match pages.plan.page(&section, offset, limit) {
                    Ok(rows) => ImportResponse::Page {
                        plan_id,
                        section,
                        offset,
                        rows,
                    },
                    Err(refusal) => refused(refusal),
                }
            }
            _ if plan_id != made => ImportRefusal::Stale {
                message: format!("plan {plan_id} is not the plan that was made ({made})"),
            },
            (_, PlanKind::Music) => ImportRefusal::NotRekordbox,
            _ if state.status.as_ref().is_some_and(|s| s.phase.is_running()) => {
                ImportRefusal::NotReady
            }
            _ => ImportRefusal::NoPlan,
        };
        refused(refusal)
    }

    // ---- start --------------------------------------------------------------------------------

    /// `StartRekordbox`: carry out the plan `plan_id` for `selection` on a thread; answered at
    /// once with the status.
    pub(super) fn start_rekordbox(
        self: &Arc<Self>,
        device: &DeviceRef,
        plan_id: PlanId,
        selection: Selection,
    ) -> ImportResponse {
        if self.rekordbox.is_none() {
            return super::unsupported("import a rekordbox stick");
        }
        let chosen = match choose(&self.table.entries(), |d| self.table.disk_of(d), device) {
            Ok(chosen) => chosen,
            Err(refusal) => return refused(refusal),
        };
        if let Err(refusal) = self.check_rekordbox(plan_id, &chosen.entry.device, &selection) {
            return refused(refusal);
        }
        let job = match self.slot.claim(SlotJob::DriveImport) {
            Ok(job) => job,
            Err(running) => {
                return refused(ImportRefusal::Busy {
                    running: running.describe().to_string(),
                })
            }
        };
        let Some(held) = self.state().rekordbox.take() else {
            return refused(ImportRefusal::NoPlan);
        };
        if held.id != plan_id || held.device != chosen.entry.device {
            let message = format!(
                "plan {plan_id} is not the plan that waits ({} for {}); plan again",
                held.id, held.device
            );
            self.state().rekordbox = Some(held);
            return refused(ImportRefusal::Stale { message });
        }
        if let Err(message) = self.verify_mount(&held.fs, &held.device, held.lease.path()) {
            {
                let mut state = self.state();
                // the plan is of a stick that is not there as it was: no page of it holds
                state.pages = None;
                if let Some(status) = state.status.as_mut() {
                    status.phase = ImportPhase::Failed;
                    status.error = Some(message.clone());
                }
            }
            drop(held);
            return refused(ImportRefusal::Stale { message });
        }
        tracing::info!(device = %held.device, plan = %plan_id, "rekordbox import: starting");
        let cancel = {
            let mut state = self.state();
            state.cancel = Arc::new(AtomicBool::new(false));
            state.drive = DriveHold::Held;
            state.lines = Vec::new();
            if let Some(status) = state.status.as_mut() {
                status.phase = ImportPhase::Copying;
                status.progress = ImportProgress::default();
                status.imported = 0;
                status.failed = 0;
                status.failures.clear();
                status.error = None;
                status.failure = None;
                status.all_sent = false;
            }
            Arc::clone(&state.cancel)
        };
        let connect = self.rekordbox.clone().expect("looked at above");
        let (work, settle) = (Arc::clone(self), Arc::clone(self));
        let spawned = spawn_job(
            job,
            (),
            "usb-rekordbox-import",
            self.lower_priority,
            move || work.run_rekordbox(held, &selection, &cancel, &connect),
            move |outcome| {
                if outcome.is_none() {
                    settle.fail("the import thread panicked".to_string());
                }
            },
        );
        if let Err(e) = spawned {
            let message = format!("cannot start the import thread: {e}");
            self.fail(message.clone());
            return refused(ImportRefusal::Unusable { message });
        }
        self.status_response()
    }

    /// That the plan `plan_id` is the rekordbox plan that waits, for `device`, and that
    /// `selection` names only its playlists.
    fn check_rekordbox(
        &self,
        plan_id: PlanId,
        device: &KernelName,
        selection: &Selection,
    ) -> Result<(), ImportRefusal> {
        let state = self.state();
        let held = match &state.rekordbox {
            Some(held) => held,
            None if state.held.as_ref().is_some_and(|h| h.id == plan_id) => {
                return Err(ImportRefusal::NotRekordbox)
            }
            None if state.status.as_ref().is_some_and(|s| s.phase.is_running()) => {
                return Err(ImportRefusal::NotReady)
            }
            None => return Err(ImportRefusal::NoPlan),
        };
        if held.id != plan_id {
            return Err(ImportRefusal::Stale {
                message: format!(
                    "plan {plan_id} is not the plan that was made ({}); plan again",
                    held.id
                ),
            });
        }
        if &held.device != device {
            return Err(ImportRefusal::Stale {
                message: format!(
                    "plan {plan_id} is for {}, not {device}; plan again",
                    held.device
                ),
            });
        }
        let named = match &selection.playlists {
            PlaylistSelection::All { first } => first,
            PlaylistSelection::Only(ids) => ids,
        };
        match named.iter().find(|id| !held.plan.has_playlist(id)) {
            Some(id) => Err(ImportRefusal::UnknownPlaylist { id: id.clone() }),
            None => Ok(()),
        }
    }

    /// The job's thread: run the per-track job with the node's ports, and say how it ended.
    fn run_rekordbox(
        &self,
        held: RekordboxHeld<H>,
        selection: &Selection,
        cancel: &AtomicBool,
        connect: &ConnectLibrary,
    ) {
        let RekordboxHeld {
            device,
            label,
            files,
            collection,
            cache,
            lease,
            ..
        } = held;
        let library = match connect() {
            Ok(library) => library,
            Err(message) => {
                drop(lease);
                return self.fail(message);
            }
        };
        let origin = Origin::Stick {
            label: label.clone(),
        };
        let lookup = host::library_lookup(&library);
        let by_metadata = host::by_lookup(&lookup);
        let warn = |line: &str| tracing::warn!("rekordbox import: {line}");
        // What a run that died left staged is ours to remove, of every stick: the job slot is
        // the node's one, so no other job stages now.
        let staging_root = self.inbox.join(STAGING);
        if let Err(e) = std::fs::remove_dir_all(&staging_root) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, folder = %staging_root.display(), "rekordbox import: cannot clear the staging folder");
            }
        }
        let staging = staging_root.join(&label);
        let fetch = |file: &ScanFile, keep: Keep| self.fetch(file, keep, &staging, cancel);
        let deliver = |file: &ScanFile,
                       content: &ContentHash,
                       wanted: &InboxPath,
                       staged: Option<&Staged>| {
            self.deliver(file, content, wanted, staged, cancel)
        };
        let discard = |staged: &Staged| discard(staged);
        let writer = import_writer();
        let ingest = |path: &InboxPath| library.ingest_file_as(path, &writer, provenance());
        let stick_host = StickHost::new(
            &library,
            &files,
            &collection,
            &label,
            &by_metadata,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
            &warn,
            HashCache::load(cache.0, cache.1),
        );
        let tracks = host::track_refs(&collection);
        let job = Job {
            selection,
            playlists: &collection.playlists,
            tracks: &tracks,
        };
        let mut lease = Some(lease);
        let mut pace = JobPace::default();
        let sleep = self.sleep;
        let (summary, _energy) = host::run(
            &stick_host,
            &job,
            RunWith {
                mode: selection.mode,
                dry_run: false,
                origin: origin.clone(),
                writer_version: env!("CARGO_PKG_VERSION"),
                cancelled: &|| cancel.load(Ordering::SeqCst),
                sleep: &mut |wait| sleep(wait, cancel),
                progress: &mut |event| self.job_event(&event, &origin, &mut lease, &mut pace),
            },
        );
        // (the stick is given back before the status says the job is over)
        drop(lease);
        // every copy is in place or let go by now (`host::run`): what is left is the folders
        let _ = std::fs::remove_dir_all(&staging_root);
        let lines = words::job_summary(&summary, &origin);
        tracing::info!(
            %device,
            applied = summary.counts.applied,
            broken = summary.counts.broken,
            cancelled = summary.cancelled,
            "rekordbox import: over"
        );
        let mut state = self.state();
        state.drive = DriveHold::Released;
        state.lines = lines.out.into_iter().chain(lines.err).collect();
        if let Some(status) = state.status.as_mut() {
            status.progress.current = None;
            status.phase = if summary.cancelled {
                ImportPhase::Cancelled
            } else {
                ImportPhase::Done
            };
        }
    }

    /// What the job says, in the status: its counts as progress, its other events as lines; the
    /// stick unmounted once every file is sent.
    fn job_event(
        &self,
        event: &Event,
        origin: &Origin,
        lease: &mut Option<MountLease<H>>,
        pace: &mut JobPace,
    ) {
        if let Event::AllSent = event {
            // Nothing more is read from the stick: it is given back, and may be taken out. While
            // it is unmounted an eject waits for it (never cancelling the job); once it is, an
            // eject lets the job go on.
            self.state().drive = DriveHold::Releasing;
            drop(lease.take());
            {
                let mut state = self.state();
                state.drive = DriveHold::Released;
                if let Some(status) = state.status.as_mut() {
                    status.all_sent = true;
                }
            }
            tracing::info!("rekordbox import: all audio sent, the stick is unmounted");
        }
        let mut state = self.state();
        match event {
            Event::Counts(counts) => {
                let left_out = counts.left_out;
                let settled = counts.applied
                    + counts.broken
                    + left_out.deleted
                    + left_out.purged
                    + left_out.ambiguous
                    + left_out.audio_off
                    + left_out.not_identified;
                let now = Instant::now();
                let rate = pace.rate(counts, now);
                let line = words::job_counts(counts, rate);
                let phase = Phase::of(counts);
                if pace.log_due(phase, now) {
                    tracing::info!(phase = phase.name(), "rekordbox import: {line}");
                }
                match state.lines.first_mut() {
                    Some(first) => *first = line,
                    None => state.lines.push(line),
                }
                if let Some(status) = state.status.as_mut() {
                    status.progress.files_total = counts.total;
                    status.progress.files_done = settled;
                    // the bytes of the phase that moves them: the reads, then the sends
                    let (done, total) = if phase == Phase::Reading {
                        (counts.bytes_read, counts.bytes_to_read)
                    } else {
                        (counts.bytes_sent, counts.bytes_total)
                    };
                    status.progress.bytes_total = total;
                    status.progress.bytes_done = done;
                    status.progress.bytes_per_sec = rate.unwrap_or(0);
                    status.progress.cache_hits = counts.from_cache;
                    status.progress.converting = counts.converting;
                    status.imported = counts.applied;
                    status.failed = counts.broken;
                }
            }
            other => {
                if let Event::Broken { track, reason } = other {
                    if let Some(status) = state.status.as_mut() {
                        if status.failures.len() < MAX_LISTED {
                            status.failures.push(FileFailure {
                                name: track.who.clone(),
                                reason: words::missing_reason(reason, origin.absent_reason()),
                            });
                        }
                    }
                }
                if let Some(line) = words::job_event(other, origin) {
                    if state.lines.is_empty() {
                        // the first line is the counts'
                        state.lines.push(String::new());
                    }
                    state.lines.push(line);
                    let extra = state.lines.len().saturating_sub(RECENT_LINES + 1);
                    state.lines.drain(1..1 + extra);
                }
            }
        }
    }

    /// The node's fetch port: copy the stick file from the read-only mount into the staging
    /// folder `staging` (the reserve of ADR-046 kept free, as for every copy), hashing while it
    /// copies, then hash its audio from the copy on the node's own disk. A copy that does not
    /// hash as what was read is a mismatch (read again); nothing of a failed fetch stays.
    ///
    /// A file whose copy would not be sent (`Keep::Hashes`: the selection brings no audio) is
    /// hashed where it is, on the stick, with no copy; so is one there is no room to copy:
    /// identifying never waits for room. A file the library lacks is then copied at its send,
    /// which waits for room as every copy does.
    fn fetch(
        &self,
        file: &ScanFile,
        keep: Keep,
        staging: &Path,
        cancel: &AtomicBool,
    ) -> Result<Fetched, SendError> {
        self.update(|s| s.progress.current = Some(file.name.clone()));
        let copy = keep == Keep::Copy
            && match room_for(file.size, (self.free_space)(&self.inbox)) {
                Ok(()) => true,
                Err(SendError::NoSpace) => false,
                Err(e) => return Err(e),
            };
        if !copy {
            return host::hash_in_place(file, cancel);
        }
        let source = open_strict(file)
            .map_err(|e| SendError::Failed(host::read_failure(e.kind(), &e.to_string())))?;
        let at = staging.join(file.name.trim_start_matches('/'));
        let read = stage_copy(source, &at, cancel, CHUNK, |_| {}).map_err(send_error)?;
        let hashed =
            std::fs::File::open(&at).and_then(|copy| hash_handle_cancellable(copy, cancel));
        let hashes = match hashed {
            Ok(hashes) if hashes.content == read => hashes,
            Ok(_) => {
                let _ = std::fs::remove_file(&at);
                return Err(SendError::Mismatch);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&at);
                // a cancel included: the job sees the cancel before it tries again
                return Err(SendError::Failed(Failure::Transient(format!(
                    "cannot hash the copy of {}: {e}",
                    file.name
                ))));
            }
        };
        Ok(Fetched {
            hashes,
            staged: Some(Staged(at)),
        })
    }

    /// The node's deliver port: put the copy a fetch staged in the inbox as `wanted`, or copy the
    /// stick file from the read-only mount there, hashing while it copies; a copy that is not
    /// `content` is a mismatch (read again).
    fn deliver(
        &self,
        file: &ScanFile,
        content: &ContentHash,
        wanted: &InboxPath,
        staged: Option<&Staged>,
        cancel: &AtomicBool,
    ) -> Result<InboxPath, SendError> {
        if let Some(Staged(at)) = staged {
            return place_staged(at, &self.inbox, wanted, content)
                .map(|placed| placed.inbox)
                .map_err(send_error);
        }
        self.update(|s| s.progress.current = Some(file.name.clone()));
        // the reserve of ADR-046 stays free: nothing is written that would take it
        room_for(file.size, (self.free_space)(&self.inbox))?;
        let source = open_strict(file)
            .map_err(|e| SendError::Failed(host::read_failure(e.kind(), &e.to_string())))?;
        let placed = copy_into_inbox(source, &self.inbox, wanted, content, cancel, CHUNK, |_| {})
            .map_err(send_error)?;
        Ok(placed.inbox)
    }
}

/// The node's discard port: delete a staged copy that is not kept. A copy that cannot be deleted
/// is logged (the next job of the stick clears its staging folder).
fn discard(Staged(at): &Staged) {
    if let Err(e) = std::fs::remove_file(at) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(error = %e, file = %at.display(), "rekordbox import: cannot delete a staged copy");
        }
    }
}

/// Whether a file of `size` bytes may be copied into an inbox whose volume has `free` bytes free:
/// only when [`inbox_utils::FREE_RESERVE_BYTES`] stays free (ADR-046). The node out of space is
/// no fault of the file's: the job waits for room.
fn room_for(size: u64, free: std::io::Result<ByteSize>) -> Result<(), SendError> {
    let free = free.map_err(|e| {
        SendError::Failed(Failure::Transient(format!(
            "cannot tell the free space of the inbox: {e}"
        )))
    })?;
    if inbox_utils::leaves_reserve(size, free.bytes()) {
        Ok(())
    } else {
        Err(SendError::NoSpace)
    }
}

/// What a failed copy into the inbox is to the job: a mismatch is read again, a full volume
/// waited for, a read judged by its kind, an inbox that cannot take the file broken, anything
/// else tried again.
fn send_error(error: CopyError) -> SendError {
    match error {
        CopyError::Mismatch => SendError::Mismatch,
        CopyError::NoSpace(_) => SendError::NoSpace,
        CopyError::Read { kind, message } => SendError::Failed(host::read_failure(kind, &message)),
        CopyError::Permanent(_) => SendError::Failed(Failure::Broken(MissingReason::Refused(
            "inbox path".to_string(),
        ))),
        // the job sees the cancel before it tries again
        CopyError::Cancelled => SendError::Failed(Failure::Transient(error.to_string())),
        CopyError::Io(message) => SendError::Failed(Failure::Transient(message)),
    }
}

/// The plan of the stick read as `collection` from `files` (mounted at `root`), looked up in the
/// hash cache `hashes` and against `library`. None once `cancel` is set: it is looked at between
/// the tracks the library is searched for, and before and after the dry run (one dry run is the
/// longest a cancel waits).
fn plan_stick(
    library: &LibraryBackend,
    files: &StickFiles,
    collection: &StickCollection,
    hashes: &HashCache,
    label: &str,
    root: &Path,
    cancel: &AtomicBool,
) -> Result<Option<StickPlan>, String> {
    let cancelled = || cancel.load(Ordering::SeqCst);
    let audio = host::StickAudio::of(files, &collection.tracks);
    let planned = host::plan_from_cache(&audio.files, hashes, |batch| library.known_files(batch))?;
    // what the plan cannot read is broken, by the host's one rule, in the dry run as in the job
    let mut states = audio.broken_buckets();
    states.extend(host::buckets_of(&planned));
    let outcomes = host::outcomes_of(&planned);
    // L0: the metadata ladder, once per track
    let lookup = host::library_lookup(library);
    let by_metadata = host::by_lookup(&lookup);
    let mut meta = HashMap::new();
    for track in &collection.tracks {
        if cancelled() {
            return Ok(None);
        }
        meta.insert(track.track.track_id, by_metadata(&track.track)?);
    }
    let probes: Vec<Probe> = collection
        .tracks
        .iter()
        .map(|track| {
            let pdb = track.audio_path.as_str();
            Probe {
                track: track_ref(&track.track),
                l0: L0Facts {
                    meta: meta[&track.track.track_id].clone(),
                    ..L0Facts::unprobed(audio.stat(pdb))
                },
                cached: outcomes
                    .get(pdb)
                    .cloned()
                    .or_else(|| audio.unreadable_outcome(pdb)),
            }
        })
        .collect();
    let resolution = resolve(&collection.tracks, &states, |track| {
        meta[&track.track_id].clone()
    })
    .with_warnings_of(collection);
    if cancelled() {
        return Ok(None);
    }
    let run = plan_report(
        &collection.playlists,
        &resolution,
        PlanOptions {
            report: None,
            selection: everything(),
        },
        env!("CARGO_PKG_VERSION"),
        Origin::Stick {
            label: label.to_string(),
        },
        library,
        &mut rekordbox_import::no_progress,
    );
    if cancelled() {
        return Ok(None);
    }
    if let Some(error) = run.error() {
        return Err(error.to_string());
    }
    let existing: HashSet<String> = library
        .playlist_list()
        .map_err(|e| format!("cannot list the library's playlists: {e}"))?
        .into_iter()
        .map(|name| name.as_str().to_string())
        .collect();
    Ok(Some(StickPlan::new(
        collection,
        &probes,
        &run.report,
        &existing,
        unlisted_audio(collection, root),
    )))
}

/// The audio on the stick at `root` that no track of `collection` names, in path order: counted,
/// not imported (the music import is for it).
fn unlisted_audio(collection: &StickCollection, root: &Path) -> Vec<UnlistedAudioRow> {
    let listed: HashSet<&str> = collection
        .tracks
        .iter()
        .map(|t| t.audio_path.trim_start_matches('/'))
        .collect();
    let label = Label::new("stick").expect("a plain word is a label");
    scan_folder(root, &label, Links::Never)
        .files
        .into_iter()
        .filter_map(|file| {
            let path = file
                .path
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .into_owned();
            (!listed.contains(path.as_str())).then_some(UnlistedAudioRow {
                path,
                bytes: file.size,
            })
        })
        .collect()
}

#[cfg(test)]
mod rules {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::io::ErrorKind;

    #[test]
    fn a_copy_is_tried_only_when_the_reserve_stays_free() {
        let reserve = inbox_utils::FREE_RESERVE_BYTES;
        assert_eq!(room_for(100, Ok(ByteSize::new(reserve + 100))), Ok(()));
        assert_eq!(
            room_for(101, Ok(ByteSize::new(reserve + 100))),
            Err(SendError::NoSpace)
        );
        assert!(matches!(
            room_for(1, Err(std::io::Error::other("no statvfs"))),
            Err(SendError::Failed(Failure::Transient(_)))
        ));
    }

    #[test]
    fn a_failed_copy_is_to_the_job_what_it_says_of_the_file_and_the_inbox() {
        assert_eq!(send_error(CopyError::Mismatch), SendError::Mismatch);
        assert_eq!(
            send_error(CopyError::NoSpace("full".into())),
            SendError::NoSpace
        );
        assert_eq!(
            send_error(CopyError::Permanent("names taken".into())),
            SendError::Failed(Failure::Broken(MissingReason::Refused("inbox path".into())))
        );
        assert_eq!(
            send_error(CopyError::Io("interrupted".into())),
            SendError::Failed(Failure::Transient("interrupted".into()))
        );
        assert_eq!(
            send_error(CopyError::Read {
                kind: ErrorKind::PermissionDenied,
                message: "denied".into()
            }),
            SendError::Failed(Failure::Broken(MissingReason::Unreadable))
        );
        assert!(matches!(
            send_error(CopyError::Cancelled),
            SendError::Failed(Failure::Transient(_))
        ));
    }
}

#[cfg(test)]
mod pace_tests {
    use super::*;

    fn reading(read: usize, bytes_read: u64) -> Counts {
        Counts {
            total: 10,
            identifying: 10 - read,
            to_read: 10,
            read,
            bytes_to_read: 100_000_000,
            bytes_read,
            ..Counts::default()
        }
    }

    #[test]
    fn the_phase_is_read_from_the_counts() {
        let identifying = Counts {
            total: 3,
            identifying: 3,
            ..Counts::default()
        };
        assert_eq!(Phase::of(&identifying), Phase::Identifying);
        assert_eq!(Phase::of(&reading(2, 0)), Phase::Reading);
        let sending = Counts {
            bytes_total: 10,
            bytes_sent: 5,
            ..Counts::default()
        };
        assert_eq!(Phase::of(&sending), Phase::Sending);
        assert_eq!(Phase::of(&Counts::default()), Phase::Settling);
    }

    #[test]
    fn progress_is_logged_at_each_change_of_phase_and_at_most_every_ten_seconds() {
        let mut pace = JobPace::default();
        let t0 = Instant::now();
        assert!(pace.log_due(Phase::Identifying, t0), "the first is logged");
        assert!(!pace.log_due(Phase::Identifying, t0 + Duration::from_secs(9)));
        assert!(
            pace.log_due(Phase::Reading, t0 + Duration::from_secs(9)),
            "a new phase"
        );
        assert!(!pace.log_due(Phase::Reading, t0 + Duration::from_secs(18)));
        assert!(pace.log_due(Phase::Reading, t0 + Duration::from_secs(19)));
    }

    #[test]
    fn the_speed_is_measured_only_while_files_are_read() {
        let mut pace = JobPace::default();
        let now = Instant::now();
        assert_eq!(pace.rate(&Counts::default(), now), None);
        // (0 until half a second has passed since the reading began)
        assert_eq!(pace.rate(&reading(0, 0), now), Some(0));
        assert_eq!(
            pace.rate(&reading(0, 3_000_000), now + Duration::from_secs(2)),
            Some(1_500_000),
            "measured from when the reading began"
        );
        let mut done = reading(10, 100_000_000);
        done.identifying = 0;
        assert_eq!(pace.rate(&done, now), None, "nothing is read any more");
    }
}

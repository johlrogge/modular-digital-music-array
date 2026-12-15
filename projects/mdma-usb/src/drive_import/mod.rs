//! The import of the music of a drive (ADR-048): a session import, with nothing registered and
//! nothing written to the drive.
//!
//! Two jobs, both holding the node's one job slot while they work, both on a thread of their own at
//! the lowest priority:
//!
//! - **Plan** mounts the drive read-only (`MountForImport`), walks it without following a link,
//!   hashes every audio file (the node's hash cache spares a drive read before), asks the library
//!   what it holds (`KnownFiles`) and makes the plan. Nothing is copied. The mount is *kept* with
//!   the plan: the files are checked against the device and inode the walk saw, and a new mount
//!   would number them anew.
//! - **Start** carries out a plan the person has read: it checks the mount still holds the planned
//!   file system, copies each new file into `/music/inbox/usb/<label>/<path>` (hashing while it
//!   copies, so a file that is not what the plan hashed is a failure and never ingested), and has
//!   the library ingest it (writer `mdma-usb`, `Source("usb")`).
//!
//! Resume is a new plan: what was ingested is in the library by then, and what was copied but not
//! ingested is found in the inbox, not copied again. The drive is unmounted when the job ends, is
//! cancelled or fails.
//!
//! What the drive holds is untrusted: names are checked by the inbox path, links are never
//! followed (the mount has `nosymfollow` too), every file is opened with `O_NOFOLLOW` and must be
//! the regular file, of the size and time, the walk saw.

mod copy;
pub(crate) mod library;
pub(crate) mod partition;
pub(crate) mod rekordbox;
#[cfg(test)]
mod tests;

pub use library::{rekordbox_library, ImportLibrary, IpcImportLibrary};
pub use rekordbox::ConnectLibrary;

use crate::exclusion::{spawn_job, Job, JobSlot};
use crate::hardware::{Hardware, MountLease, Mounts};
use crate::table::DeviceTable;
use copy::{copy_into_inbox, CopyError, CHUNK};
use library_ipc_client::{ContentHash, InboxPath, IngestResult};
use library_scan::{
    ask_known, hash_all, hash_file_cancellable, open_strict, plan, scan_folder,
    FsUuid as CacheUuid, HashCache, HashProgress, Hashed, KeyScheme, Label, Links, Outcome,
    Planned, Scan, ScanFile, Summary,
};
use partition::{choose, Chosen};
use removable_media::{DiskSeq, FsUuid, KernelName};
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;
use usb_protocol::{
    DeviceEntry, DeviceRef, FileFailure, ImportPhase, ImportPlan, ImportProgress, ImportRefusal,
    ImportRequest, ImportResponse, ImportSummary, JobFailure, PlanId, PlanKind, Skipped, Tally,
    UsbImportStatus, MAX_LISTED,
};

/// Readers hashing at once: the drive is the bottleneck, and a spinning disk dislikes many.
const HASH_WORKERS: usize = 2;

/// The folder of the inbox the files of every drive go under: `usb/<label>/<path on the drive>`.
const INBOX_FOLDER: &str = "usb";

/// Which file system a plan is for: what the mount is checked against before anything is copied
/// (ADR-048, obligation c).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FsIdentity {
    diskseq: Option<DiskSeq>,
    uuid: Option<FsUuid>,
    /// The device number of the mount: the walk's `(dev, ino)` of each file is under it.
    dev: u64,
}

/// What the file system is now, as far as it can be told.
struct Seen {
    diskseq: Option<DiskSeq>,
    uuid: Option<FsUuid>,
}

/// Whether the mount still holds the file system the plan was made of, or why not (in words
/// that end with what to do).
fn check_same_fs(
    planned: &FsIdentity,
    device: &KernelName,
    now: Option<Seen>,
    dev: Option<u64>,
) -> Result<(), String> {
    let Some(now) = now else {
        return Err(format!(
            "{device} is not attached any more; plug the drive in and plan again"
        ));
    };
    if now.diskseq != planned.diskseq {
        return Err(format!("another drive is in {device} now; plan again"));
    }
    if now.uuid != planned.uuid {
        return Err(format!(
            "the file system of {device} is not the one that was planned; plan again"
        ));
    }
    if dev != Some(planned.dev) {
        return Err(format!(
            "what is mounted for {device} is not the file system that was planned; plan again"
        ));
    }
    Ok(())
}

/// A file to copy: as the walk saw it, with the hash the plan was made of.
#[derive(Debug, Clone)]
struct Copy {
    file: ScanFile,
    content: ContentHash,
}

/// What a survey of a drive found: the mount it was made on (kept), the file system it is, what
/// was scanned, hashed and planned, and where the hashes are kept.
struct Survey<H: Hardware> {
    lease: MountLease<H>,
    fs: FsIdentity,
    scan: Scan,
    #[allow(dead_code)] // for the import kinds that read the hashes themselves
    hashed: Hashed,
    planned: Vec<Planned>,
    evict: Option<(PathBuf, KeyScheme)>,
}

/// What is to be copied of a plan: the new files, and the purged ones the ingest brings back.
fn copies_of(planned: &[Planned]) -> Vec<Copy> {
    planned
        .iter()
        .filter_map(|planned| match &planned.outcome {
            // a purged track's own file is copied again: the ingest brings it back
            Outcome::New { hashes } | Outcome::Restore { hashes, .. } => Some(Copy {
                file: planned.file.clone(),
                content: hashes.content.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// A plan that waits to be started: it keeps the mount it was made on.
struct Held<H: Hardware> {
    id: PlanId,
    device: KernelName,
    fs: FsIdentity,
    copies: Vec<Copy>,
    /// Where the hashes of this drive are kept and under which keys, to forget a file whose copy
    /// did not hash to what the cache said.
    evict: Option<(PathBuf, KeyScheme)>,
    lease: MountLease<H>,
}

/// Whether the job that runs holds its drive. A music import does until it ends; a rekordbox
/// import gives the stick back once every file is sent (ADR-057), and goes on without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DriveHold {
    Held,
    /// The stick is being unmounted: an eject waits for it, and never cancels the job.
    Releasing,
    /// Given back: an eject lets the job go on.
    Released,
}

struct State<H: Hardware> {
    status: Option<UsbImportStatus>,
    held: Option<Held<H>>,
    /// A rekordbox plan that waits to be started (ADR-057), with its mount.
    rekordbox: Option<rekordbox::RekordboxHeld<H>>,
    /// The latest rekordbox plan, which `PlanPage` reads: gone with a cancel, an eject or a newer
    /// plan.
    pages: Option<rekordbox::Pages>,
    /// Set to stop the job that runs.
    cancel: Arc<AtomicBool>,
    last_plan: u64,
    /// What the plan `last_plan` is a plan of.
    last_kind: PlanKind,
    /// Whether the job that runs still holds its drive (see [`DriveHold`]).
    drive: DriveHold,
    /// What is said of a rekordbox job (`usb_view` words the music import).
    lines: Vec<String>,
}

struct Core<H: Hardware> {
    mounts: Arc<Mounts<H>>,
    table: DeviceTable,
    library: Arc<dyn ImportLibrary>,
    slot: Arc<JobSlot>,
    /// `/music/inbox`: the files are copied under `usb/` in it.
    inbox: PathBuf,
    /// `/metadata/usb/hash-cache.json`, if hashes are kept between imports.
    cache_file: Option<PathBuf>,
    lower_priority: fn(),
    /// The library over local IPC for the rekordbox import; none: it is refused as unsupported.
    rekordbox: Option<ConnectLibrary>,
    /// How the rekordbox job waits between attempts (a cancel ends the wait).
    sleep: fn(std::time::Duration, &AtomicBool),
    /// How much room the inbox's volume has (`statvfs`; a test says).
    free_space: storage_primitives::fs::FreeSpace,
    state: Mutex<State<H>>,
    /// Told each time the state was let go of: what [`Core::wait_until`] waits on.
    changed: Condvar,
}

/// The state, locked; letting go of it tells whoever waits for it to change.
struct StateGuard<'a, H: Hardware> {
    state: MutexGuard<'a, State<H>>,
    changed: &'a Condvar,
}

impl<H: Hardware> std::ops::Deref for StateGuard<'_, H> {
    type Target = State<H>;

    fn deref(&self) -> &State<H> {
        &self.state
    }
}

impl<H: Hardware> std::ops::DerefMut for StateGuard<'_, H> {
    fn deref_mut(&mut self) -> &mut State<H> {
        &mut self.state
    }
}

impl<H: Hardware> Drop for StateGuard<'_, H> {
    fn drop(&mut self) {
        self.changed.notify_all();
    }
}

/// Answers `ImportRequest`s: plans and imports the music of a drive. A clone is the same importer
/// (the poll thread holds one, to let go of a drive that is taken out).
pub struct DriveImporter<H: Hardware> {
    core: Arc<Core<H>>,
}

impl<H: Hardware> Clone for DriveImporter<H> {
    fn clone(&self) -> Self {
        Self {
            core: Arc::clone(&self.core),
        }
    }
}

fn refused(error: ImportRefusal) -> ImportResponse {
    ImportResponse::Refused { error }
}

fn unsupported(what: &str) -> ImportResponse {
    refused(ImportRefusal::Unsupported {
        what: what.to_string(),
    })
}

/// How a file that is copied ends, when it does not fail.
enum Done {
    Ingested,
    /// The library took it and converts it in the background.
    Converting,
}

/// Why a file did not end as imported.
enum Stop {
    Cancelled,
    File(String),
    /// What was copied is not what the plan hashed: the hashes known of the file are wrong.
    Changed(String),
}

/// `usb/<name>`: where the file called `name` (`<label>/<path on the drive>`) goes in the inbox.
fn inbox_name(name: &str) -> Result<InboxPath, String> {
    InboxPath::new(&format!("{INBOX_FOLDER}/{name}")).map_err(|e| format!("{name}: {e}"))
}

/// What the files of the drive are called in the inbox: its label, else the kernel name.
fn label_of(entry: &DeviceEntry) -> Label {
    entry
        .fingerprint
        .label
        .as_ref()
        .and_then(|label| Label::new(label.as_str()).ok())
        .or_else(|| Label::new(entry.device.as_str()).ok())
        .unwrap_or_else(|| Label::new("drive").expect("a plain word is a label"))
}

fn skipped(list: &[(String, String)]) -> Vec<Skipped> {
    list.iter()
        .take(MAX_LISTED)
        .map(|(name, reason)| Skipped {
            name: name.clone(),
            reason: reason.clone(),
        })
        .collect()
}

/// The plan as it travels: the numbers, and what is left out and why.
fn wire_plan(summary: &Summary, scan: &Scan, planned: &[Planned]) -> ImportPlan {
    let tally = |t: library_scan::Tally| Tally {
        files: t.files,
        bytes: t.bytes,
    };
    let unreadable_files: Vec<(String, String)> = planned
        .iter()
        .filter_map(|p| match &p.outcome {
            Outcome::Unreadable(failure) => Some((p.file.name.clone(), failure.reason.clone())),
            _ => None,
        })
        .collect();
    let unreadable: Vec<(String, String)> = scan
        .unreadable
        .iter()
        .cloned()
        .chain(unreadable_files)
        .collect();
    // No `..`: a field added on either side does not compile until both are taught it.
    let Summary {
        total,
        new,
        by_content,
        converted,
        retagged,
        deleted,
        purged,
        restored,
        twins,
        unreadable: unreadable_count,
        unsupported: unsupported_count,
        cancelled,
    } = summary;
    ImportPlan {
        summary: ImportSummary {
            total: tally(*total),
            new: tally(*new),
            by_content: *by_content,
            converted: *converted,
            retagged: *retagged,
            deleted: *deleted,
            purged: *purged,
            restored: *restored,
            twins: *twins,
            unreadable: *unreadable_count,
            unsupported: *unsupported_count,
            cancelled: *cancelled,
        },
        unsupported: skipped(&scan.unsupported),
        unreadable: skipped(&unreadable),
    }
}

/// A plan was given up before it was started (a cancel, an eject): the job is cancelled, and
/// nothing was imported.
fn gave_up<H: Hardware>(state: &mut State<H>) {
    if let Some(status) = state.status.as_mut() {
        status.phase = ImportPhase::Cancelled;
    }
    state.lines = vec!["cancelled: the plan was given up, nothing was imported".to_string()];
}

/// Bytes per second, `bytes` in `elapsed`; 0 until half a second has passed (too little to say).
fn rate(bytes: u64, elapsed: std::time::Duration) -> u64 {
    let seconds = elapsed.as_secs_f64();
    if seconds >= 0.5 {
        (bytes as f64 / seconds) as u64
    } else {
        0
    }
}

impl<H: Hardware + 'static> DriveImporter<H> {
    pub fn new(
        mounts: Arc<Mounts<H>>,
        table: DeviceTable,
        library: Arc<dyn ImportLibrary>,
        slot: Arc<JobSlot>,
        inbox: PathBuf,
        cache_file: Option<PathBuf>,
    ) -> Self {
        Self {
            core: Arc::new(Core {
                mounts,
                table,
                library,
                slot,
                inbox,
                cache_file,
                lower_priority: background_priority::lower_this_thread,
                rekordbox: None,
                sleep: rekordbox::sleep_unless_cancelled,
                free_space: Arc::new(storage_primitives::fs::available_bytes),
                state: Mutex::new(State {
                    status: None,
                    held: None,
                    rekordbox: None,
                    pages: None,
                    cancel: Arc::new(AtomicBool::new(false)),
                    last_plan: 0,
                    last_kind: PlanKind::Music,
                    drive: DriveHold::Held,
                    lines: Vec::new(),
                }),
                changed: Condvar::new(),
            }),
        }
    }

    /// The importer, able to import a rekordbox stick (ADR-057) with the library `connect` gives.
    /// Called on a new importer, before it is cloned.
    pub fn with_rekordbox(mut self, connect: ConnectLibrary) -> Self {
        Arc::get_mut(&mut self.core)
            .expect("set up before the importer is shared")
            .rekordbox = Some(connect);
        self
    }

    /// The importer, with the inbox's volume as roomy as `free_space` says.
    #[cfg(test)]
    pub(crate) fn with_free_space(mut self, free_space: storage_primitives::fs::FreeSpace) -> Self {
        Arc::get_mut(&mut self.core)
            .expect("set up before the importer is shared")
            .free_space = free_space;
        self
    }

    /// The importer, with the rekordbox job waiting with `sleep`.
    #[cfg(test)]
    pub(crate) fn with_sleep(mut self, sleep: fn(std::time::Duration, &AtomicBool)) -> Self {
        Arc::get_mut(&mut self.core)
            .expect("set up before the importer is shared")
            .sleep = sleep;
        self
    }

    /// Let go of `device` for an eject: a plan that waits on it is given up, a job that runs on it
    /// is asked to stop and waited for (up to `timeout`). True once nothing of the import holds
    /// the drive: the drive is unmounted by then. What was copied stays; a later plan resumes.
    pub fn release_device(&self, device: &KernelName, timeout: std::time::Duration) -> bool {
        self.core.release_device(device, timeout)
    }

    /// As [`release_device`](Self::release_device), for the import of any partition of `disk`: the
    /// medium is being taken out or swapped, and a copy must end as cancelled, not as a failure
    /// per file. Asked while the table still knows which disk the partition is on.
    pub fn release_disk(&self, disk: &KernelName, timeout: std::time::Duration) -> bool {
        let device = self.core.state().status.as_ref().map(|s| s.device.clone());
        match device {
            Some(device) if self.core.table.disk_of(&device).as_ref() == Some(disk) => {
                self.core.release_device(&device, timeout)
            }
            _ => true,
        }
    }

    /// The answer to one request. A plan or a start answers at once, with the job running.
    pub fn handle(&self, request: ImportRequest) -> ImportResponse {
        match request {
            ImportRequest::Plan { device } => self.core.plan(&device),
            ImportRequest::Start { device, plan_id } => self.core.start(&device, plan_id),
            ImportRequest::PlanRekordbox { device } => self.core.plan_rekordbox(&device),
            ImportRequest::StartRekordbox {
                device,
                plan_id,
                selection,
            } => self.core.start_rekordbox(&device, plan_id, selection),
            ImportRequest::PlanPage {
                plan_id,
                section,
                offset,
                limit,
            } => self.core.page(plan_id, section, offset, limit),
            ImportRequest::Cancel => self.core.cancel(),
            ImportRequest::Status => self.core.status_response(),
            ImportRequest::Dismiss { job } => self.core.dismiss(job),
        }
    }
}

impl<H: Hardware + 'static> Core<H> {
    fn state(&self) -> StateGuard<'_, H> {
        StateGuard {
            state: self.state.lock().unwrap_or_else(|p| p.into_inner()),
            changed: &self.changed,
        }
    }

    fn update(&self, change: impl FnOnce(&mut UsbImportStatus)) {
        if let Some(status) = self.state().status.as_mut() {
            change(status);
        }
    }

    /// The job as it is, with its words: what is said is worked out here, from what is in memory
    /// (a poll of this must not touch the drive), so it is always as current as the status, and
    /// is not part of the state.
    fn status_response(&self) -> ImportResponse {
        let (status, said) = {
            let state = self.state();
            (state.status.clone(), state.lines.clone())
        };
        let lines = match &status {
            Some(status) if status.kind == PlanKind::Rekordbox => match &status.error {
                Some(error) if status.phase == ImportPhase::Failed => {
                    vec![format!("failed: {error}")]
                }
                _ => said,
            },
            Some(status) => usb_view::status_lines(status),
            None => Vec::new(),
        };
        ImportResponse::Status { status, lines }
    }

    /// The person has seen how job `job` ended: say so in the status, so that every client stops
    /// asking for attention. Memory only; a job that is not the last, or is not over, is `Stale`.
    fn dismiss(&self, job: u64) -> ImportResponse {
        let refusal = {
            let mut state = self.state();
            match state.status.as_mut() {
                Some(status) if status.job == job && status.phase.is_over() => {
                    status.acknowledged = true;
                    // seen: the stick's "may be removed" is over with the job
                    status.all_sent = false;
                    None
                }
                Some(status) if status.job == job => Some(format!("job {job} is not over yet")),
                Some(status) => Some(format!(
                    "job {job} is not the last job ({}); look again",
                    status.job
                )),
                None => Some(format!("there is no job {job} to dismiss")),
            }
        };
        match refusal {
            None => self.status_response(),
            Some(message) => refused(ImportRefusal::Stale { message }),
        }
    }

    // ---- plan ---------------------------------------------------------------------------------

    fn plan(self: &Arc<Self>, device: &DeviceRef) -> ImportResponse {
        let job = match self.slot.claim(Job::DriveImport) {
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
        let label = label_of(&chosen.entry);
        let diskseq = self.table.diskseq(&chosen.entry.device);
        tracing::info!(
            device = %chosen.entry.device,
            label = %label.as_str(),
            "drive import: planning"
        );
        let (cancel, id) = self.begin_plan(&chosen, label.as_str(), PlanKind::Music);

        let (work, settle) = (Arc::clone(self), Arc::clone(self));
        let spawned = spawn_job(
            job,
            (),
            "usb-drive-plan",
            self.lower_priority,
            move || work.run_plan(&chosen, &label, diskseq, id, &cancel),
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

    /// A new plan of `kind` for `chosen`, called `label`: its status (`Mounting`), its number,
    /// and the flag that cancels it. A plan that was waiting (either kind) is given up, and its
    /// drive unmounted, outside the lock; the pages of an earlier rekordbox plan are gone.
    fn begin_plan(
        &self,
        chosen: &Chosen,
        label: &str,
        kind: PlanKind,
    ) -> (Arc<AtomicBool>, PlanId) {
        let (cancel, id, earlier) = {
            let mut state = self.state();
            state.last_plan += 1;
            state.last_kind = kind;
            state.drive = DriveHold::Held;
            state.lines = Vec::new();
            state.pages = None;
            let id = PlanId::new(state.last_plan);
            state.cancel = Arc::new(AtomicBool::new(false));
            state.status = Some(UsbImportStatus {
                phase: ImportPhase::Mounting,
                device: chosen.entry.device.clone(),
                label: label.to_string(),
                note: chosen.note.clone(),
                plan_id: None,
                progress: ImportProgress::default(),
                plan: None,
                imported: 0,
                failed: 0,
                failures: Vec::new(),
                error: None,
                job: state.last_plan,
                acknowledged: false,
                rekordbox: None,
                kind,
                all_sent: false,
                failure: None,
            });
            (
                Arc::clone(&state.cancel),
                id,
                (state.held.take(), state.rekordbox.take()),
            )
        };
        drop(earlier);
        (cancel, id)
    }

    /// Mount `entry` for import (read-only, `nosymfollow`): the lease, the canonical path of the
    /// mount (what a walk and the hash cache name files by) and the file system it is.
    fn mount_for_import(
        &self,
        entry: &DeviceEntry,
        diskseq: Option<DiskSeq>,
    ) -> Result<(MountLease<H>, PathBuf, FsIdentity), String> {
        let device = &entry.device;
        let lease = self
            .mounts
            .lease_for_import(device, diskseq)
            .map_err(|e| e.to_string())?;
        let root = lease
            .path()
            .canonicalize()
            .map_err(|e| format!("cannot read the mount of {device}: {e}"))?;
        let dev = std::fs::metadata(&root)
            .map_err(|e| format!("cannot read the mount of {device}: {e}"))?
            .dev();
        let fs = FsIdentity {
            diskseq,
            uuid: entry.fingerprint.fs_uuid.clone(),
            dev,
        };
        Ok((lease, root, fs))
    }

    /// Where the hashes of the file system `fs` mounted at `root` are kept, and under which keys:
    /// by the drive's own id, so the same drive is not read in full twice; not kept when it has
    /// none.
    fn cache_for(&self, fs: &FsIdentity, root: &Path) -> (Option<PathBuf>, KeyScheme) {
        let keys = fs
            .uuid
            .as_ref()
            .and_then(|uuid| CacheUuid::new(uuid.as_str()).ok())
            .and_then(|uuid| KeyScheme::drive(uuid, root).ok());
        match keys {
            Some(keys) => (self.cache_file.clone(), keys),
            None => (None, KeyScheme::path()),
        }
    }

    /// The job's thread: plan, and say how it ended. The drive is unmounted before the status is
    /// final, unless the plan waits.
    fn run_plan(
        &self,
        chosen: &Chosen,
        label: &Label,
        diskseq: Option<DiskSeq>,
        id: PlanId,
        cancel: &AtomicBool,
    ) {
        match self.make_plan(&chosen.entry, label, diskseq, id, cancel) {
            Ok(Some((held, plan))) => {
                tracing::info!(
                    device = %chosen.entry.device,
                    plan = %id,
                    total = plan.summary.total.files,
                    new = plan.summary.new.files,
                    by_content = plan.summary.by_content,
                    unsupported = plan.summary.unsupported,
                    unreadable = plan.summary.unreadable,
                    "drive import: plan ready"
                );
                // A cancel (or an eject) that came while the library was asked is not lost: it is
                // looked for under the lock the cancel takes, so it is seen here or it saw the plan.
                let cancelled = {
                    let mut state = self.state();
                    if cancel.load(Ordering::SeqCst) {
                        Some(held)
                    } else {
                        state.held = Some(held);
                        if let Some(status) = state.status.as_mut() {
                            status.phase = ImportPhase::Planned;
                            status.plan_id = Some(id);
                            status.progress.current = None;
                            status.plan = Some(plan);
                        }
                        None
                    }
                };
                // The drive is given back outside the lock, and before the status says
                // `Cancelled`: whoever sees that finds nothing of the import holding the drive
                // (as in `run_copy`).
                if cancelled.is_some() {
                    drop(cancelled);
                    self.update(|s| s.phase = ImportPhase::Cancelled);
                }
            }
            Ok(None) => {
                tracing::info!(device = %chosen.entry.device, "drive import: planning cancelled");
                self.update(|s| s.phase = ImportPhase::Cancelled);
            }
            Err(message) => self.fail(message),
        }
    }

    fn make_plan(
        &self,
        entry: &DeviceEntry,
        label: &Label,
        diskseq: Option<DiskSeq>,
        id: PlanId,
        cancel: &AtomicBool,
    ) -> Result<Option<(Held<H>, ImportPlan)>, String> {
        let Some(survey) = self.survey(entry, label, diskseq, cancel, None)? else {
            return Ok(None);
        };
        let Survey {
            lease,
            fs,
            scan,
            planned,
            evict,
            ..
        } = survey;
        let summary = Summary::of(&planned, &scan);
        let copies = copies_of(&planned);
        let held = Held {
            id,
            device: entry.device.clone(),
            fs,
            copies,
            evict,
            lease,
        };
        Ok(Some((held, wire_plan(&summary, &scan, &planned))))
    }

    /// Mount the drive for import, scan it (only the files at `filter`, paths relative to the
    /// mount, if given), hash what was found and ask the library what it holds. `None` if
    /// cancelled on the way; the mount is given back then.
    fn survey(
        &self,
        entry: &DeviceEntry,
        label: &Label,
        diskseq: Option<DiskSeq>,
        cancel: &AtomicBool,
        filter: Option<&BTreeSet<PathBuf>>,
    ) -> Result<Option<Survey<H>>, String> {
        // The walk is of the canonical path, which is also what the hash cache is keyed under.
        let (lease, root, fs) = self.mount_for_import(entry, diskseq)?;

        self.update(|s| s.phase = ImportPhase::Scanning);
        let mut scan = scan_folder(&root, label, Links::Never);
        if let Some(filter) = filter {
            scan.files.retain(|f| {
                f.path
                    .strip_prefix(&root)
                    .is_ok_and(|rel| filter.contains(rel))
            });
        }
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }

        self.update(|s| {
            s.phase = ImportPhase::Hashing;
            s.progress = ImportProgress {
                files_total: scan.files.len(),
                bytes_total: scan.bytes(),
                ..ImportProgress::default()
            };
        });
        let (cache_file, keys) = self.cache_for(&fs, &root);
        // What a copy that does not match its hash evicts from the cache again (see `run_copy`).
        let evict = cache_file.clone().map(|file| (file, keys.clone()));
        let mut cache = HashCache::load(cache_file, keys);
        if let Some(problem) = cache.problem() {
            tracing::warn!("drive import: {problem}");
        }
        let started = Instant::now();
        let hashed = hash_all(
            scan.files.clone(),
            &mut cache,
            HASH_WORKERS,
            cancel,
            &|file: &ScanFile| hash_file_cancellable(file, cancel),
            |progress: &HashProgress| self.hashing(progress, started),
        )
        .map_err(|e| e.to_string())?;
        cache.forget_unseen_under(&root, &scan.files);
        if let Err(e) = cache.save() {
            tracing::warn!(error = %e, "cannot keep the hashes of the drive");
        }
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }

        let matches = ask_known(&hashed.identities(), |batch| {
            self.library.known_files(batch).map_err(Into::into)
        })
        .map_err(|e| e.to_string())?;
        let planned = plan(hashed.clone(), matches).map_err(|e| e.to_string())?;
        Ok(Some(Survey {
            lease,
            fs,
            scan,
            hashed,
            planned,
            evict,
        }))
    }

    fn hashing(&self, progress: &HashProgress, started: Instant) {
        self.update(|s| {
            s.progress.files_done = progress.files_done;
            s.progress.files_total = progress.files_total;
            s.progress.bytes_done = progress.bytes_done;
            s.progress.bytes_total = progress.bytes_total;
            s.progress.bytes_per_sec = rate(progress.bytes_read, started.elapsed());
            s.progress.cache_hits = progress.cache_hits;
        });
    }

    /// The job failed: say why, and keep no plan.
    fn fail(&self, message: String) {
        self.fail_as(message, None);
    }

    /// The job failed, of a kind a client acts on (`failure`): say why, and keep no plan.
    fn fail_as(&self, message: String, failure: Option<JobFailure>) {
        tracing::error!(error = %message, "the import of a drive failed");
        let held = {
            let mut state = self.state();
            if let Some(status) = state.status.as_mut() {
                status.phase = ImportPhase::Failed;
                status.error = Some(message);
                status.failure = failure;
                status.progress.current = None;
            }
            (state.held.take(), state.rekordbox.take())
        };
        drop(held);
    }

    // ---- start --------------------------------------------------------------------------------

    fn start(self: &Arc<Self>, device: &DeviceRef, plan_id: PlanId) -> ImportResponse {
        let chosen = match choose(&self.table.entries(), |d| self.table.disk_of(d), device) {
            Ok(chosen) => chosen,
            Err(refusal) => return refused(refusal),
        };
        // The plan is looked at before the slot: a plan that is still being made is "not ready",
        // not "busy".
        if let Err(refusal) = self.check_plan(plan_id, &chosen.entry.device) {
            return refused(refusal);
        }
        let job = match self.slot.claim(Job::DriveImport) {
            Ok(job) => job,
            Err(running) => {
                return refused(ImportRefusal::Busy {
                    running: running.describe().to_string(),
                })
            }
        };
        let Some(held) = self.state().held.take() else {
            return refused(ImportRefusal::NoPlan);
        };
        // (what was checked above may have changed before the plan was taken)
        if held.id != plan_id || held.device != chosen.entry.device {
            let message = format!(
                "plan {plan_id} is not the plan that waits ({} for {}); plan again",
                held.id, held.device
            );
            self.state().held = Some(held);
            return refused(ImportRefusal::Stale { message });
        }
        if let Err(message) = self.verify(&held) {
            self.update(|s| {
                s.phase = ImportPhase::Failed;
                s.error = Some(message.clone());
            });
            // (the drive is unmounted as the plan is dropped, here)
            drop(held);
            return refused(ImportRefusal::Stale { message });
        }

        tracing::info!(
            device = %held.device,
            plan = %plan_id,
            files = held.copies.len(),
            bytes = held.copies.iter().map(|c| c.file.size).sum::<u64>(),
            "drive import: copying"
        );
        let cancel = {
            let mut state = self.state();
            state.cancel = Arc::new(AtomicBool::new(false));
            if let Some(status) = state.status.as_mut() {
                status.phase = ImportPhase::Copying;
                status.progress = ImportProgress {
                    files_total: held.copies.len(),
                    bytes_total: held.copies.iter().map(|c| c.file.size).sum(),
                    ..ImportProgress::default()
                };
                status.imported = 0;
                status.failed = 0;
                status.failures.clear();
                status.error = None;
            }
            Arc::clone(&state.cancel)
        };
        let (work, settle) = (Arc::clone(self), Arc::clone(self));
        let spawned = spawn_job(
            job,
            (),
            "usb-drive-copy",
            self.lower_priority,
            move || work.run_copy(held, &cancel),
            move |outcome| {
                if outcome.is_none() {
                    settle.fail("the copying thread panicked".to_string());
                }
            },
        );
        if let Err(e) = spawned {
            let message = format!("cannot start the copying thread: {e}");
            self.fail(message.clone());
            return refused(ImportRefusal::Unusable { message });
        }
        self.status_response()
    }

    /// That the plan `plan_id` is the one that waits, and is for `device`.
    fn check_plan(&self, plan_id: PlanId, device: &KernelName) -> Result<(), ImportRefusal> {
        let state = self.state();
        match &state.held {
            None if state.rekordbox.as_ref().is_some_and(|r| r.id == plan_id) => {
                Err(ImportRefusal::Stale {
                    message: format!(
                        "plan {plan_id} is a rekordbox plan: start it with what to import"
                    ),
                })
            }
            None if state.status.as_ref().is_some_and(|s| s.phase.is_running()) => {
                Err(ImportRefusal::NotReady)
            }
            None => Err(ImportRefusal::NoPlan),
            Some(held) if held.id != plan_id => Err(ImportRefusal::Stale {
                message: format!(
                    "plan {plan_id} is not the plan that was made ({}); plan again",
                    held.id
                ),
            }),
            Some(held) if &held.device != device => Err(ImportRefusal::Stale {
                message: format!(
                    "plan {plan_id} is for {}, not {device}; plan again",
                    held.device
                ),
            }),
            Some(_) => Ok(()),
        }
    }

    /// That the mount still holds the file system the plan was made of.
    fn verify(&self, held: &Held<H>) -> Result<(), String> {
        self.verify_mount(&held.fs, &held.device, held.lease.path())
    }

    /// That `device`, mounted at `mount`, still holds the file system `fs`.
    fn verify_mount(
        &self,
        fs: &FsIdentity,
        device: &KernelName,
        mount: &Path,
    ) -> Result<(), String> {
        let devices = self
            .mounts
            .hardware()
            .list_removable()
            .map_err(|e| format!("cannot look at the drive again: {e}"))?;
        let now = devices.iter().find(|d| d.device == *device).map(|d| Seen {
            diskseq: d.diskseq,
            uuid: d.uuid.clone(),
        });
        let dev = std::fs::metadata(mount).ok().map(|m| m.dev());
        check_same_fs(fs, device, now, dev)
    }

    fn run_copy(&self, held: Held<H>, cancel: &AtomicBool) {
        let (cancelled, changed) = self.copy_all(&held.copies, cancel);
        // What the cache said of these files was not true: the next plan reads them again.
        if let (false, Some((file, keys))) = (changed.is_empty(), &held.evict) {
            let mut cache = HashCache::load(Some(file.clone()), keys.clone());
            changed.iter().for_each(|f| cache.forget(f));
            if let Err(e) = cache.save() {
                tracing::warn!(error = %e, "cannot forget the hashes of files that changed");
            }
        }
        // The drive is given back before the status says it is over.
        let device = held.device.clone();
        drop(held);
        let (imported, failed) = self
            .state()
            .status
            .as_ref()
            .map_or((0, 0), |s| (s.imported, s.failed));
        if cancelled {
            tracing::info!(%device, imported, failed, "drive import: cancelled");
        } else {
            tracing::info!(%device, imported, failed, "drive import: done");
        }
        self.update(|s| {
            s.progress.current = None;
            s.phase = if cancelled {
                ImportPhase::Cancelled
            } else {
                ImportPhase::Done
            };
        });
    }

    /// Copy and ingest each of `copies` in turn. Whether it was cancelled, and the files whose copy
    /// did not match what was hashed.
    fn copy_all(&self, copies: &[Copy], cancel: &AtomicBool) -> (bool, Vec<ScanFile>) {
        let started = Instant::now();
        let mut cancelled = false;
        let mut changed: Vec<ScanFile> = Vec::new();
        for copy in copies {
            if cancel.load(Ordering::SeqCst) {
                cancelled = true;
                break;
            }
            self.update(|s| s.progress.current = Some(copy.file.name.clone()));
            match self.copy_one(copy, cancel, started) {
                Ok(done) => self.update(|s| {
                    s.imported += 1;
                    if matches!(done, Done::Converting) {
                        s.progress.converting += 1;
                    }
                }),
                Err(Stop::Cancelled) => {
                    cancelled = true;
                    break;
                }
                Err(Stop::File(reason)) => self.record_failure(copy, reason),
                Err(Stop::Changed(reason)) => {
                    changed.push(copy.file.clone());
                    self.record_failure(copy, reason);
                }
            }
            self.update(|s| s.progress.files_done += 1);
        }
        (cancelled, changed)
    }

    fn record_failure(&self, copy: &Copy, reason: String) {
        self.update(|s| {
            s.failed += 1;
            if s.failures.len() < MAX_LISTED {
                s.failures.push(FileFailure {
                    name: copy.file.name.clone(),
                    reason,
                });
            }
        });
    }

    /// One new file: opened as the walk saw it, copied under the hash of the plan, ingested.
    fn copy_one(&self, copy: &Copy, cancel: &AtomicBool, started: Instant) -> Result<Done, Stop> {
        let source =
            open_strict(&copy.file).map_err(|e| Stop::File(format!("cannot read: {e}")))?;
        let wanted = inbox_name(&copy.file.name).map_err(Stop::File)?;
        let placed = copy_into_inbox(
            source,
            &self.inbox,
            &wanted,
            &copy.content,
            cancel,
            CHUNK,
            |bytes| {
                self.update(|s| {
                    s.progress.bytes_done += bytes;
                    s.progress.bytes_per_sec = rate(s.progress.bytes_done, started.elapsed());
                })
            },
        )
        .map_err(|e| match e {
            CopyError::Cancelled => Stop::Cancelled,
            CopyError::Mismatch => Stop::Changed(e.to_string()),
            other => Stop::File(other.to_string()),
        })?;
        match self.library.ingest(&placed.inbox) {
            Ok(IngestResult::Success { .. }) => Ok(Done::Ingested),
            Ok(IngestResult::Pending { .. }) => Ok(Done::Converting),
            Ok(IngestResult::Failure { message }) => Err(Stop::File(message)),
            Err(e) => Err(Stop::File(e.to_string())),
        }
    }

    // ---- eject --------------------------------------------------------------------------------

    fn release_device(&self, device: &KernelName, timeout: std::time::Duration) -> bool {
        let (waiting, running) = {
            let mut state = self.state();
            let Some(status) = state.status.as_ref().filter(|s| &s.device == device) else {
                return true;
            };
            let running = status.phase.is_running();
            // a rekordbox import that sent every file holds the drive no longer: it goes on (its
            // plan is gone with the drive); while the stick is being given back, the eject waits
            // for that, not for the job
            match state.drive {
                DriveHold::Released if running => {
                    state.pages = None;
                    return true;
                }
                DriveHold::Releasing if running => {
                    state.pages = None;
                    drop(state);
                    return self.wait_until(timeout, |state| state.drive != DriveHold::Releasing);
                }
                _ => {}
            }
            state.cancel.store(true, Ordering::SeqCst);
            state.pages = None;
            let waiting = (state.held.take(), state.rekordbox.take());
            if waiting.0.is_some() || waiting.1.is_some() {
                gave_up(&mut state);
            }
            (waiting, running)
        };
        drop(waiting);
        if !running {
            return true;
        }
        self.wait_until(timeout, |state| {
            !state.status.as_ref().is_some_and(|s| s.phase.is_running())
        })
    }

    /// Wait up to `timeout` for `done` to hold of the state; whether it did.
    fn wait_until(&self, timeout: std::time::Duration, done: impl Fn(&State<H>) -> bool) -> bool {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| !done(state))
            .unwrap_or_else(|p| p.into_inner());
        done(&state)
    }

    // ---- cancel -------------------------------------------------------------------------------

    /// Stop the job that runs; or give a plan that waits up (and the drive back).
    fn cancel(&self) -> ImportResponse {
        let waiting = {
            let mut state = self.state();
            state.cancel.store(true, Ordering::SeqCst);
            state.pages = None;
            let waiting = (state.held.take(), state.rekordbox.take());
            let waiting_plan = waiting.0.is_some() || waiting.1.is_some();
            tracing::info!(
                waiting_plan,
                running = state.status.as_ref().is_some_and(|s| s.phase.is_running()),
                "drive import: cancel asked"
            );
            if waiting_plan {
                gave_up(&mut state);
            }
            waiting
        };
        drop(waiting);
        self.status_response()
    }
}

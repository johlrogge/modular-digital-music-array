//! The ingest worker (ADR-037, phase 6; every format since #241).
//!
//! An ingest request classifies the file by its name, reads none of it, queues a [`Job`]
//! and answers `Pending`, whatever the format: the hash and the store of a long
//! recording must not outlast the client's wait. One background thread (nice 19,
//! idle IO) takes the jobs in order and runs each to one of four ends ([`JobEnd`]).
//! A lossless file (AIFF, WAV) is encoded first when the node's ingest settings say FLAC
//! (ADR-074, read when the job starts); otherwise it is stored as uploaded, as FLAC, MP3 and
//! M4A always are (the "refused" end below, without the warning):
//!
//! - **verified**: the FLAC goes into `blobs/`, then its facts are written, then the
//!   source AIFF is removed (the crash order of ADR-037 decision 7);
//! - **refused**: the encoder says the file cannot be converted or verified, so the
//!   AIFF is stored as an AIFF blob through the normal ingest, with a warning;
//! - **environment error** (no `flac`, disk I/O): the file stays in the inbox and the
//!   job is retried with a growing delay, a bounded number of times, and then shows
//!   as failed. It never becomes an AIFF blob because of this;
//! - **source gone**: nothing to do.
//!
//! Every job starts by hashing the file and the one dedup check (`settle`), so a file
//! that was converted (an `EncodedFrom` alias) or stored meanwhile is not encoded or
//! stored again: it ends as a duplicate. That is also how a restart is handled: the
//! jobs the sidecars in `staging/jobs` describe are queued again, for every format
//! (`recover_conversions`), and one whose file was stored but not yet removed is only
//! cleaned up. A file in the inbox that no request asked to ingest has no sidecar and
//! is left alone.

use super::identity_lane::PlaybackVerdicts;
use super::*;
use crate::identity::lower_current_thread_priority;
use crate::ipc::{ConversionState, InboxConversion, LosslessStorage};
use crate::pipeline::{AudioFormat, ExtractedTrack, IngestError, IngestWarning, ValidatedAudio};
use lossless_encoder::{
    BudgetPoint, CpuBudget, EncodeError, Encoder, Phase, PhaseRecorder, Verified,
};
use playback_probe::Verdict;
use retry::RealClock;
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::{Condvar, MutexGuard};
use std::time::Duration;

/// Staging for converted files, under the music directory.
const STAGING_DIR: &str = "staging";
/// A SHA-256 as hex: the name of a verified FLAC waiting in staging.
const HEX_LEN: usize = 64;

/// Whether `name` is a SHA-256 as 64 lowercase hex digits, the form every digest in a file
/// name of staging takes (the hash's own hex, which is lowercase). The one test of the
/// conversion sweep and of the identity lane's markers.
pub(super) fn is_sha256_hex(name: &str) -> bool {
    name.len() == HEX_LEN && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
/// The sidecars of the queued jobs, under staging (the sweep leaves it alone: it
/// removes files by name pattern only).
const JOBS_DIR: &str = "jobs";
/// How many finished jobs the status remembers, newest first. A count, not an age:
/// the memory and the status stay bounded however fast files arrive, and nothing
/// depends on a clock. 100 holds several large releases (an album is a few dozen
/// files) for a client that polls while it waits.
const RECENT_OUTCOMES: usize = 100;
/// ... and none older than this: a status read a day later does not show the news of
/// yesterday.
const RECENT_OUTCOME_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// A job that ended stored: the file (gone from the inbox), the track, the warnings,
/// whether the library had the file already, and when.
type Outcome = (
    PathBuf,
    ContentHash,
    Vec<crate::ipc::IngestWarning>,
    bool,
    Instant,
);

/// What a queued job keeps across a restart: the request's own context.
#[derive(serde::Serialize, serde::Deserialize)]
struct JobContext {
    path: PathBuf,
    writer: Option<music_facts::FactSource>,
    /// Open: a service's own kinds wait with the job (ADR-053 §6). A sidecar written
    /// before them holds known values, which decode as before.
    facts: Vec<music_facts::OpenMusicValue>,
}

#[cfg(test)]
type SourceHook = Box<dyn Fn(&Path) + Send + Sync>;
#[cfg(test)]
type NoteHook = Box<dyn Fn(&WorkerNote) + Send + Sync>;

/// How often, and how patiently, a conversion that failed for want of the machine
/// is tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Tries in all; the last failure makes the job `Failed`.
    pub max_attempts: u32,
    /// The wait after the first failure; it doubles with each one.
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            base_delay: Duration::from_secs(30),
            max_delay: Duration::from_secs(15 * 60),
        }
    }
}

impl RetryPolicy {
    /// The wait after the `failures`-th failure (1 for the first).
    fn delay(&self, failures: u32) -> Duration {
        let doublings = failures.saturating_sub(1).min(20);
        self.base_delay
            .saturating_mul(1u32 << doublings)
            .min(self.max_delay)
    }
}

/// The most threads an encode takes while music plays: playback and the requests need at most
/// two cores (Joakim, Ludwig 1472), and nice 19 still gives them the CPU first.
const THREADS_WHILE_PLAYING: NonZeroUsize = NonZeroUsize::new(2).expect("two is not zero");

/// How much of the machine an ingest's encode may take, given what playback does (ADR-037
/// amendment 2026-12-27) and `full`, every core but one ([`CpuBudget::full`]):
/// - nothing plays (paused counts): `full`;
/// - a deck, a preview or a capture plays: `full`, but at most two threads;
/// - playback cannot say: quiet, as we cannot tell whether music plays.
///
/// The library's own mapping: `Verdict::budget` (quiet while playing) stays the import's.
fn ingest_budget(verdict: Verdict, full: CpuBudget) -> CpuBudget {
    match (verdict, full) {
        (Verdict::Idle, _) => full,
        (Verdict::Playing, CpuBudget::Full { threads }) => CpuBudget::Full {
            threads: threads.min(THREADS_WHILE_PLAYING),
        },
        (Verdict::Playing, CpuBudget::Quiet) | (Verdict::Unreachable, _) => CpuBudget::Quiet,
    }
}

/// What the conversion worker is built from. The default is the production one: the
/// `flac` on PATH and today's ingest policy.
pub struct ConversionConfig {
    encoder: Encoder,
    retry: RetryPolicy,
    /// Test hook: called with the source AIFF after its facts are written and before
    /// it is removed, to change it in that window.
    #[cfg(test)]
    pub(super) before_source_removal: Option<SourceHook>,
    /// Test hook: called with the file when a job that is not a duplicate is about to
    /// be stored (encoded, or stored as it is), so a test can hold the store open.
    #[cfg(test)]
    pub(super) before_store: Option<SourceHook>,
    /// Test hook: told every [`WorkerNote`] as it is logged.
    #[cfg(test)]
    pub(super) notes: Option<NoteHook>,
}

impl Default for ConversionConfig {
    fn default() -> Self {
        Self {
            encoder: Encoder::new(),
            retry: RetryPolicy::default(),
            #[cfg(test)]
            before_source_removal: None,
            #[cfg(test)]
            before_store: None,
            #[cfg(test)]
            notes: None,
        }
    }
}

impl ConversionConfig {
    /// Encode with this encoder (a given `flac` binary, say).
    pub fn with_encoder(mut self, encoder: Encoder) -> Self {
        self.encoder = encoder;
        self
    }

    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// The encoder asks `verdicts` for its budget ([`ingest_budget`]), before `flac` starts and
    /// before the checks, never during a run. The service gives it the library's one verdict.
    pub(super) fn paced_by(mut self, verdicts: Arc<dyn PlaybackVerdicts>) -> Self {
        self.encoder = self
            .encoder
            .with_budget(move || ingest_budget(verdicts.verdict(), CpuBudget::full()));
        self
    }
}

/// One file to ingest: hashed and deduped, then stored (a lossless one encoded first).
pub(super) struct Job {
    path: PathBuf,
    /// The client of the ingest request, and the facts it states (as in `IngestFile`).
    writer: Option<music_facts::FactSource>,
    facts: Vec<music_facts::OpenMusicValue>,
    /// Failures so far.
    attempt: u32,
    /// When it was queued (by a request, or by a restart): its queue wait, retries included, is
    /// logged when it starts.
    queued_at: Instant,
    /// Not before this, for a job waiting to retry.
    not_before: Option<Instant>,
    last_error: Option<String>,
}

impl Job {
    pub(super) fn new(
        path: PathBuf,
        writer: Option<music_facts::FactSource>,
        facts: Vec<music_facts::OpenMusicValue>,
    ) -> Self {
        Self {
            path,
            writer,
            facts,
            attempt: 0,
            queued_at: Instant::now(),
            not_before: None,
            last_error: None,
        }
    }

    /// Test-only: queued at `at`.
    #[cfg(test)]
    pub(super) fn queued_at(mut self, at: Instant) -> Self {
        self.queued_at = at;
        self
    }

    /// Not waiting to retry at `now`.
    fn is_due(&self, now: Instant) -> bool {
        !matches!(self.not_before, Some(t) if t > now)
    }
}

/// Removes the verified FLAC in staging when dropped.
struct StagedFlac(PathBuf);

impl Drop for StagedFlac {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// How a job ended.
#[derive(Debug)]
pub(super) enum JobEnd {
    /// In the library: converted, or stored as it is.
    Stored {
        hash: ContentHash,
        warnings: Vec<IngestWarning>,
    },
    /// The library had it already (its own hash, or an alias of a track): the inbox
    /// copy is dealt with, and `hash` is the track it is.
    Duplicate { hash: ContentHash },
    /// The file is gone from the inbox.
    SourceGone,
    /// The machine failed; try again later. The file stays in the inbox.
    Retry(String),
    /// Not to be retried; the file stays in the inbox.
    Failed(String),
}

#[derive(Default)]
struct Queue {
    /// In arrival order, retrying jobs among them (they wait for `not_before`).
    pending: VecDeque<Job>,
    current: Option<PathBuf>,
    /// Given up on, with the last error.
    failed: Vec<(PathBuf, String)>,
    /// The latest jobs that ended stored, newest first, at most `RECENT_OUTCOMES`.
    done: VecDeque<Outcome>,
    /// Paths claimed by `try_reserve`, not queued yet.
    reserved: std::collections::HashSet<PathBuf>,
    shutdown: bool,
    /// The worker is inside a condvar wait. Set under the lock before the wait
    /// releases it, so seeing it set under the lock means the worker is parked.
    waiting: bool,
    /// A worker thread was started for this queue.
    worker_started: bool,
    /// Test-only: the identity lane's gate has seen a job held and parked on it. Set under
    /// the lock just before the wait releases it (like `waiting`), and never reset.
    #[cfg(test)]
    gate_waiting: bool,
}

/// The job queue and what the worker needs to run it.
pub(super) struct Conversions {
    config: ConversionConfig,
    queue: Mutex<Queue>,
    wake: Condvar,
    /// Notified whenever the worker lets go of a job (and on shutdown): what the identity
    /// lane waits on.
    released: Condvar,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Queue {
    /// The worker holds a job: one in hand, or one that is due. With no worker (it did
    /// not start) nothing is held, whatever is queued.
    fn busy(&self, now: Instant) -> bool {
        self.worker_started
            && (self.current.is_some() || self.pending.iter().any(|j| j.is_due(now)))
    }
}

impl super::identity_lane::ConversionGate for Conversions {
    fn wait_idle(&self, interrupted: &dyn Fn() -> bool) {
        // `interrupted` is asked before the queue lock is taken, never under it.
        while !interrupted() {
            #[cfg_attr(not(test), allow(unused_mut))]
            let mut queue = self.lock();
            if queue.shutdown || !queue.busy(Instant::now()) {
                return;
            }
            #[cfg(test)]
            {
                queue.gate_waiting = true;
            }
            // Parked until the worker lets go of a job; the timeout only bounds how long
            // a cancel goes unnoticed.
            drop(
                self.released
                    .wait_timeout(queue, super::identity_lane::INTERRUPT_POLL)
                    .unwrap(),
            );
        }
    }
}

impl Conversions {
    pub(super) fn new(config: ConversionConfig) -> Self {
        Self {
            config,
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            released: Condvar::new(),
            worker: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }

    /// A worker thread now takes this queue's jobs.
    fn mark_worker_started(&self) {
        self.lock().worker_started = true;
    }

    /// Test-only: a job the worker holds, until [`release_for_test`](Self::release_for_test).
    #[cfg(test)]
    pub(super) fn hold_for_test(&self, path: &Path) {
        let mut queue = self.lock();
        queue.worker_started = true;
        queue.current = Some(path.to_path_buf());
    }

    #[cfg(test)]
    pub(super) fn release_for_test(&self) {
        self.finish();
    }

    /// Test-only: return once the gate has seen a held job and parked on it. A hang guard
    /// belongs around the caller.
    #[cfg(test)]
    pub(super) fn wait_until_gate_waits_for_test(&self) {
        while !self.lock().gate_waiting {
            std::thread::yield_now();
        }
    }

    /// Claim `path` for a job about to be queued (`enqueue` releases it): false when
    /// the file is already queued, being converted or claimed, so the caller must not
    /// touch the context that job keeps.
    pub(super) fn try_reserve(&self, path: &Path) -> bool {
        let mut queue = self.lock();
        let known = queue.current.as_deref() == Some(path)
            || queue.pending.iter().any(|j| j.path == path)
            || queue.reserved.contains(path);
        if !known {
            queue.reserved.insert(path.to_path_buf());
        }
        !known
    }

    /// Let go of a claim of `try_reserve` whose job will not be queued.
    pub(super) fn release(&self, path: &Path) {
        self.lock().reserved.remove(path);
    }

    /// Whether the worker holds `path` for conversion: claimed, queued, being
    /// converted or waiting to retry. Files it gave up on are not held.
    pub(super) fn holds(&self, path: &Path) -> bool {
        let queue = self.lock();
        queue.current.as_deref() == Some(path)
            || queue.pending.iter().any(|j| j.path == path)
            || queue.reserved.contains(path)
    }

    /// Queue `job`, unless that file is queued or being converted already. A file
    /// that failed before starts over.
    pub(super) fn enqueue(&self, job: Job) {
        let mut queue = self.lock();
        queue.reserved.remove(&job.path);
        queue.failed.retain(|(path, _)| *path != job.path);
        // An earlier outcome of the same name is not this job's.
        queue.done.retain(|(path, ..)| *path != job.path);
        let known = queue.current.as_ref() == Some(&job.path)
            || queue.pending.iter().any(|j| j.path == job.path);
        if !known {
            queue.pending.push_back(job);
            self.wake.notify_all();
        }
    }

    /// The next job that is due, waiting for one. `None` once shut down.
    fn next_job(&self) -> Option<Job> {
        let mut queue = self.lock();
        loop {
            if queue.shutdown {
                return None;
            }
            let now = Instant::now();
            let due = queue.pending.iter().position(|j| j.is_due(now));
            if let Some(i) = due {
                let job = queue.pending.remove(i).expect("position is in range");
                queue.current = Some(job.path.clone());
                return Some(job);
            }
            let next_due = queue.pending.iter().filter_map(|j| j.not_before).min();
            queue.waiting = true;
            queue = match next_due {
                Some(at) => {
                    self.wake
                        .wait_timeout(queue, at.saturating_duration_since(now))
                        .unwrap()
                        .0
                }
                None => self.wake.wait(queue).unwrap(),
            };
            queue.waiting = false;
        }
    }

    fn finish(&self) {
        self.lock().current = None;
        self.released.notify_all();
    }

    /// The current job is in the library as `hash`: remember how it ended.
    fn finish_done(
        &self,
        path: PathBuf,
        hash: ContentHash,
        warnings: Vec<crate::ipc::IngestWarning>,
        already_in_library: bool,
    ) {
        let mut queue = self.lock();
        queue.current = None;
        queue
            .done
            .push_front((path, hash, warnings, already_in_library, Instant::now()));
        queue.done.truncate(RECENT_OUTCOMES);
        self.released.notify_all();
    }

    /// Forget the outcomes older than `RECENT_OUTCOME_AGE` at `now`.
    fn expire_outcomes(&self, now: Instant) {
        self.lock()
            .done
            .retain(|(.., at)| now.saturating_duration_since(*at) <= RECENT_OUTCOME_AGE);
    }

    /// The machine failed `job`: wait and try again, or give up at the limit.
    fn retry_later(&self, mut job: Job, error: String) {
        let mut queue = self.lock();
        queue.current = None;
        job.attempt += 1;
        if job.attempt >= self.config.retry.max_attempts {
            queue.failed.push((job.path, error));
        } else {
            job.not_before = Some(Instant::now() + self.config.retry.delay(job.attempt));
            job.last_error = Some(error);
            queue.pending.push_back(job);
        }
        self.released.notify_all();
    }

    fn give_up(&self, job: Job, error: String) {
        let mut queue = self.lock();
        queue.current = None;
        queue.failed.push((job.path, error));
        self.released.notify_all();
    }

    /// Stop the worker after the job in hand, and wait for it to end.
    pub(super) fn shutdown(&self) {
        self.request_shutdown();
        let handle = self.worker.lock().unwrap().take();
        if let Some(handle) = handle {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
    }

    /// [`shutdown`](Self::shutdown), but give up waiting after `limit`: answers
    /// whether the worker had ended. A worker still encoding is left running (it ends
    /// with the process; the crash order makes that safe).
    pub(super) fn shutdown_timeout(&self, limit: Duration) -> bool {
        self.request_shutdown();
        let Some(handle) = self.worker.lock().unwrap().take() else {
            return true;
        };
        let deadline = Instant::now() + limit;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = handle.join();
        true
    }

    /// Ask the worker to stop, without waiting (for `Drop`).
    pub(super) fn request_shutdown(&self) {
        self.lock().shutdown = true;
        self.wake.notify_all();
        self.released.notify_all();
    }

    /// Every file the worker holds, relative to the inbox: the one being converted,
    /// then the others in order, then those given up on that are still there, then
    /// the recent ones that ended stored, newest first.
    pub(super) fn status(&self, inbox: &Path) -> Vec<InboxConversion> {
        self.expire_outcomes(Instant::now());
        let queue = self.lock();
        let entry = |path: &Path, state: ConversionState| {
            Some(InboxConversion {
                path: inbox_relative(inbox, path)?,
                state,
            })
        };
        let current = queue
            .current
            .iter()
            .filter_map(|p| entry(p, ConversionState::Converting));
        let pending = queue.pending.iter().filter_map(|j| {
            let state = match &j.last_error {
                Some(last_error) if j.attempt > 0 => ConversionState::Retrying {
                    attempt: j.attempt,
                    last_error: last_error.clone(),
                },
                _ => ConversionState::Queued,
            };
            entry(&j.path, state)
        });
        let failed = queue
            .failed
            .iter()
            .filter(|(path, _)| path.exists())
            .filter_map(|(path, message)| {
                entry(
                    path,
                    ConversionState::Failed {
                        message: message.clone(),
                    },
                )
            });
        // Done files are gone from the inbox, so unlike the failed they are not
        // checked against it.
        let done = queue
            .done
            .iter()
            .filter_map(|(path, hash, warnings, already_in_library, _)| {
                entry(
                    path,
                    ConversionState::Done {
                        hash: hash.clone(),
                        warnings: warnings.clone(),
                        already_in_library: *already_in_library,
                    },
                )
            });
        current.chain(pending).chain(failed).chain(done).collect()
    }
}

/// The wire form of the warnings of an ingest.
pub(super) fn wire_warnings(warnings: &[IngestWarning]) -> Vec<crate::ipc::IngestWarning> {
    warnings
        .iter()
        .map(|w| match w {
            IngestWarning::TagsUnreadable { detail } => crate::ipc::IngestWarning::TagsUnreadable {
                detail: detail.clone(),
            },
            IngestWarning::StoredAsAiff { reason } => crate::ipc::IngestWarning::StoredAsAiff {
                reason: reason.clone(),
            },
        })
        .collect()
}

/// How an encode ended, in the worker's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EncodeOutcome {
    Verified,
    Refused,
    EnvironmentError,
}

impl EncodeOutcome {
    fn of(encoded: &Result<Verified, EncodeError>) -> Self {
        match encoded {
            Ok(_) => Self::Verified,
            Err(EncodeError::Refused(_)) => Self::Refused,
            Err(EncodeError::Environment(_)) => Self::EnvironmentError,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Refused => "refused",
            Self::EnvironmentError => "environment error",
        }
    }
}

/// What the worker logs of a job beside its end (#289): where the time of an ingest went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WorkerNote {
    /// The worker took a job: how long it waited since it was queued (retry waits included),
    /// and which try this is (1 for the first).
    JobStarted {
        file: PathBuf,
        queued: Duration,
        attempt: u32,
    },
    /// An encode ended, also in a refusal or an environment error (the time was spent): what
    /// each phase took, and the budget at both points with what asking for it took (`None`
    /// where it was not asked). The asks are in no phase: with playback down each waits about
    /// 2 s for its timeouts, and the budget is then quiet anyway.
    Encoded {
        file: PathBuf,
        outcome: EncodeOutcome,
        encode_budget: Option<CpuBudget>,
        encode_budget_took: Option<Duration>,
        checks_budget: Option<CpuBudget>,
        checks_budget_took: Option<Duration>,
        phases: Vec<(Phase, Duration)>,
    },
    /// A lossless file was stored as it was uploaded, as the node's settings say (ADR-074): no
    /// encode ran. `took` is the store's time (the hash before it is in the job's).
    StoredAsUploaded {
        file: PathBuf,
        format: AudioFormat,
        took: Duration,
    },
    /// A lossless file's job needed the node's ingest settings and they cannot be read: it waits
    /// for them (retried). Never noted for a job that does not need them.
    SettingsUnreadable { file: PathBuf, error: String },
}

impl WorkerNote {
    fn encoded(
        file: &Path,
        encoded: &Result<Verified, EncodeError>,
        phases: &PhaseRecorder,
    ) -> Self {
        Self::Encoded {
            file: file.to_path_buf(),
            outcome: EncodeOutcome::of(encoded),
            encode_budget: phases.budget_at(BudgetPoint::Encode),
            encode_budget_took: phases.budget_took(BudgetPoint::Encode),
            checks_budget: phases.budget_at(BudgetPoint::Checks),
            checks_budget_took: phases.budget_took(BudgetPoint::Checks),
            phases: phases.phases(),
        }
    }

    /// One INFO line.
    fn log(&self) {
        match self {
            WorkerNote::JobStarted {
                file,
                queued,
                attempt,
            } => tracing::info!(
                file = %file.display(),
                queued_ms = queued.as_millis(),
                attempt,
                "Ingest job started"
            ),
            WorkerNote::Encoded {
                file,
                outcome,
                encode_budget,
                encode_budget_took,
                checks_budget,
                checks_budget_took,
                phases,
            } => {
                let budget = |b: &Option<CpuBudget>| {
                    b.map_or_else(|| "not asked".to_string(), |b| b.to_string())
                };
                let took = |t: &Option<Duration>| {
                    t.map_or_else(|| "not asked".to_string(), |t| t.as_millis().to_string())
                };
                tracing::info!(
                    file = %file.display(),
                    outcome = outcome.name(),
                    encode_budget = %budget(encode_budget),
                    encode_budget_ms = %took(encode_budget_took),
                    checks_budget = %budget(checks_budget),
                    checks_budget_ms = %took(checks_budget_took),
                    phases = %phase_summary(phases),
                    "Ingest encode"
                );
            }
            WorkerNote::StoredAsUploaded { file, format, took } => tracing::info!(
                file = %file.display(),
                format = ?format,
                store_ms = took.as_millis(),
                "Ingest stored as uploaded"
            ),
            WorkerNote::SettingsUnreadable { file, error } => tracing::error!(
                file = %file.display(),
                %error,
                "The ingest settings cannot be read; the job waits for them"
            ),
        }
    }
}

/// `read_source=3ms hash_source=310ms ...`, in the order of [`Phase`].
fn phase_summary(phases: &[(Phase, Duration)]) -> String {
    phases
        .iter()
        .map(|(phase, took)| format!("{}={}ms", phase.name(), took.as_millis()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// How a failed store ends a job: I/O and ACID are the machine's, the rest the
/// file's.
fn end_for_error(error: ServiceError) -> JobEnd {
    match error {
        ServiceError::Io(_)
        | ServiceError::Ipc(_)
        | ServiceError::Acid(_)
        | ServiceError::Ingest(IngestError::Io(_)) => JobEnd::Retry(error.to_string()),
        // `ConversionPending` comes only from `ingest_file_internal`, which the worker
        // never calls: this arm is unreachable there, and only makes the match total.
        ServiceError::Ingest(_) | ServiceError::ConversionPending => {
            JobEnd::Failed(error.to_string())
        }
    }
}

impl LibraryService {
    pub(super) fn staging_dir(&self) -> PathBuf {
        self.music_dir.join(STAGING_DIR)
    }

    /// Stop the conversion worker after the job in hand and wait for it. The worker
    /// also stops when the service is dropped.
    pub fn shutdown_conversions(&self) {
        self.conversions.shutdown();
    }

    /// [`shutdown_conversions`](Self::shutdown_conversions), waiting at most `limit`
    /// for a job in hand. Answers whether the worker had ended.
    pub fn shutdown_conversions_timeout(&self, limit: Duration) -> bool {
        self.conversions.shutdown_timeout(limit)
    }

    /// The conversion worker's view of the inbox, for the status.
    pub(super) fn conversion_status(&self) -> Vec<InboxConversion> {
        self.conversions.status(&self.inbox_dir())
    }

    /// Startup: remove what a crashed ingest left in staging, never promoting any of it
    /// (the sweep runs before the worker starts, so nothing in staging is in use), and
    /// queue the jobs the sidecars in `staging/jobs` describe.
    ///
    /// One rule for every format: a file the library was asked to ingest has a sidecar
    /// (it is written before the request is answered, and a request whose sidecar cannot
    /// be written is refused), so it resumes, with the writer and facts of the request
    /// that queued it. A file that only sits in the inbox is not ingested by a restart,
    /// whatever its format. Jobs dedup first, so one that was stored but not removed is
    /// only cleaned up.
    pub(super) fn recover_conversions(&self) {
        self.sweep_staging();
        for job in self.load_job_contexts() {
            self.conversions.enqueue(job);
        }
    }

    fn jobs_dir(&self) -> PathBuf {
        self.staging_dir().join(JOBS_DIR)
    }

    /// The sidecar of the job for `path`.
    fn context_file(&self, path: &Path) -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        // FNV-1a: a stable name for a path (the file holds the path itself).
        let hash = path
            .as_os_str()
            .as_bytes()
            .iter()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
            });
        self.jobs_dir().join(format!("{hash:016x}.json"))
    }

    /// Queue `job` and keep what the request stated (writer, facts) in a sidecar
    /// until the job ends, so a restart does not lose it: the ItemId of a purchase
    /// would otherwise never be written and the purchase downloaded again. The
    /// sidecar is written (temp file, then rename) before the job is queued; when it
    /// cannot be written nothing is queued and the request is refused with the reason,
    /// so no accepted job is one a restart would lose.
    pub(super) fn enqueue_conversion(&self, job: Job) -> Result<(), String> {
        // A file already queued keeps its job, and so its sidecar: the first
        // request's writer and facts are the ones a restart must see.
        if !self.conversions.try_reserve(&job.path) {
            return Ok(());
        }
        if let Err(e) = self.save_job_context(&job) {
            self.conversions.release(&job.path);
            tracing::warn!(file = %job.path.display(), error = %e, "Could not keep the context of an ingest job; it is refused");
            return Err(format!("Cannot record the ingest of the file: {e}"));
        }
        self.conversions.enqueue(job);
        Ok(())
    }

    fn save_job_context(&self, job: &Job) -> Result<(), String> {
        let context = JobContext {
            path: job.path.clone(),
            writer: job.writer.clone(),
            facts: job.facts.clone(),
        };
        std::fs::create_dir_all(self.jobs_dir()).map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec(&context).map_err(|e| e.to_string())?;
        private_file::write_file_atomic(&self.context_file(&job.path), &bytes, 0o600)
            .map_err(|e| e.to_string())
    }

    pub(super) fn remove_job_context(&self, path: &Path) {
        match std::fs::remove_file(self.context_file(path)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "Could not remove the context of a conversion job")
            }
        }
    }

    /// The jobs the sidecars describe. A sidecar that cannot be read, or whose file
    /// is no longer in the inbox, is removed.
    fn load_job_contexts(&self) -> Vec<Job> {
        let Ok(entries) = std::fs::read_dir(self.jobs_dir()) else {
            return Vec::new();
        };
        let mut jobs = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let file = entry.path();
            if file.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let context = std::fs::read(&file)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<JobContext>(&b).map_err(|e| e.to_string()));
            match context {
                Ok(c) if c.path.exists() => jobs.push(Job::new(c.path, c.writer, c.facts)),
                Ok(c) => {
                    tracing::info!(file = %c.path.display(), "Removing the context of a conversion job whose file is gone");
                    let _ = std::fs::remove_file(&file);
                }
                Err(e) => {
                    tracing::warn!(file = %file.display(), error = %e, "Removing an unreadable conversion job context");
                    let _ = std::fs::remove_file(&file);
                }
            }
        }
        jobs
    }

    /// Remove `*.encoding.flac`, `*.rebuilt.aiff` and `<hex>.flac` from staging.
    fn sweep_staging(&self) {
        let staging = self.staging_dir();
        let Ok(entries) = std::fs::read_dir(&staging) else {
            return;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let is_leftover = name.ends_with(".encoding.flac")
                || name.ends_with(".rebuilt.aiff")
                || name.strip_suffix(".flac").is_some_and(is_sha256_hex);
            if !is_leftover {
                continue;
            }
            match std::fs::remove_file(entry.path()) {
                Ok(()) => tracing::info!(file = name, "Removed a leftover of a conversion"),
                Err(e) => {
                    tracing::warn!(file = name, error = %e, "Could not remove a leftover of a conversion")
                }
            }
        }
    }

    /// Start the worker thread. It holds the service weakly, so it never keeps it
    /// alive; it ends when the queue is shut down or the service is gone.
    pub(super) fn start_conversion_worker(self: &Arc<Self>) {
        let conversions = Arc::clone(&self.conversions);
        let service = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("ingest-worker".into())
            .spawn(move || {
                lower_current_thread_priority();
                while let Some(job) = conversions.next_job() {
                    let Some(service) = service.upgrade() else {
                        break;
                    };
                    service.run_conversion_job(job);
                }
            });
        match spawned {
            Ok(handle) => {
                self.conversions.mark_worker_started();
                *self.conversions.worker.lock().unwrap() = Some(handle);
            }
            Err(e) => tracing::warn!(error = %e, "The conversion worker did not start"),
        }
    }

    /// Log `note`, and tell a test that listens.
    fn note(&self, note: WorkerNote) {
        note.log();
        #[cfg(test)]
        if let Some(hook) = &self.conversions.config.notes {
            hook(&note);
        }
    }

    pub(super) fn run_conversion_job(&self, job: Job) {
        let path = job.path.display().to_string();
        let started = Instant::now();
        self.note(WorkerNote::JobStarted {
            file: job.path.clone(),
            queued: started.saturating_duration_since(job.queued_at),
            attempt: job.attempt + 1,
        });
        let ended =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.convert_job(&job)))
                .unwrap_or_else(|_| JobEnd::Failed("the conversion worker panicked".into()));
        let took_ms = started.elapsed().as_millis();
        match ended {
            JobEnd::Stored { hash, warnings } => {
                tracing::info!(file = path, took_ms, hash = %hash.as_str(), ?warnings, "Conversion job done");
                self.remove_job_context(&job.path);
                self.conversions
                    .finish_done(job.path, hash, wire_warnings(&warnings), false);
            }
            JobEnd::Duplicate { hash } => {
                tracing::info!(file = path, took_ms, hash = %hash.as_str(), "Ingest job done: the library had the file");
                self.remove_job_context(&job.path);
                self.conversions
                    .finish_done(job.path, hash, Vec::new(), true);
            }
            JobEnd::SourceGone => {
                tracing::warn!(
                    file = path,
                    took_ms,
                    "Conversion job dropped: the file is gone"
                );
                self.remove_job_context(&job.path);
                self.conversions.finish();
            }
            JobEnd::Retry(error) => {
                tracing::warn!(file = path, took_ms, %error, "Conversion failed; it will be tried again");
                self.conversions.retry_later(job, error);
            }
            JobEnd::Failed(error) => {
                tracing::error!(file = path, took_ms, %error, "Conversion failed");
                self.conversions.give_up(job, error);
            }
        }
    }

    /// Run one job to its end, on the calling thread, through its own ACID client
    /// (the request thread uses the service's).
    pub(super) fn convert_job(&self, job: &Job) -> JobEnd {
        // The whole-file read of the ingest: the request did not do it.
        let validated = match crate::pipeline::InboxFile::new(job.path.clone())
            .classify()
            .and_then(|classified| classified.hash())
        {
            Ok(v) => v,
            Err(IngestError::FileNotFound(_)) => return JobEnd::SourceGone,
            Err(e) => return end_for_error(e.into()),
        };
        // How the node stores a lossless file, as it is when the job starts (ADR-074): a change
        // after it is the next job's. Read only for a lossless file: no other job needs it, nor
        // waits or logs for a settings file that cannot be read.
        let lossless_storage = validated
            .format
            .stores_as_flac()
            .then(|| self.ingest_settings().map(|s| s.lossless_storage));
        let client = match AcidClient::connect(&self.acid_socket) {
            Ok(c) => c,
            Err(e) => return end_for_error(e.into()),
        };

        // The one dedup of an ingest, before any work.
        let validated = match self.settle(&client, validated, job.writer.as_ref(), &job.facts) {
            Settled::Duplicate(hash) => return JobEnd::Duplicate { hash },
            Settled::New(validated) => validated,
        };

        #[cfg(test)]
        if let Some(hook) = &self.conversions.config.before_store {
            hook(&job.path);
        }

        // The one decision (ADR-074): a lossless file (AIFF, WAV) is encoded only when the
        // node says FLAC, and then stored as it is only when the encoder refuses it. Anything
        // else (FLAC, MP3, M4A, or a lossless file the node keeps as uploaded) is stored as it is.
        let lossless = lossless_storage.is_some();
        let encode = match lossless_storage {
            None | Some(Ok(LosslessStorage::AsUploaded)) => false,
            Some(Ok(LosslessStorage::Flac)) => true,
            Some(Err(e)) => {
                self.note(WorkerNote::SettingsUnreadable {
                    file: job.path.clone(),
                    error: e.to_string(),
                });
                return JobEnd::Retry(e.to_string());
            }
        };
        if !encode {
            let format = validated.format;
            let started = Instant::now();
            let ended = self.store_as_it_is(&client, validated, job);
            if lossless && matches!(ended, JobEnd::Stored { .. }) {
                self.note(WorkerNote::StoredAsUploaded {
                    file: job.path.clone(),
                    format,
                    took: started.elapsed(),
                });
            }
            return ended;
        }

        let clock = RealClock::start();
        let phases = PhaseRecorder::new(&clock);
        let encoded = self.conversions.config.encoder.encode_observed(
            &job.path,
            &self.staging_dir(),
            &phases,
        );
        self.note(WorkerNote::encoded(&job.path, &encoded, &phases));
        match encoded {
            Ok(verified) => self.store_converted(&client, job, &validated, verified),
            Err(EncodeError::Refused(refusal)) => {
                tracing::warn!(file = %job.path.display(), %refusal, "Not converted; storing the file as it is");
                match self.store_as_it_is(&client, validated, job) {
                    JobEnd::Stored { hash, mut warnings } => {
                        warnings.push(IngestWarning::StoredAsAiff {
                            reason: refusal.to_string(),
                        });
                        JobEnd::Stored { hash, warnings }
                    }
                    other => other,
                }
            }
            Err(EncodeError::Environment(e)) => JobEnd::Retry(e.to_string()),
        }
    }

    /// Store the validated file as it is, with its facts, and let the self-heal look at it.
    fn store_as_it_is(&self, client: &AcidClient, validated: ValidatedAudio, job: &Job) -> JobEnd {
        match self.store_validated(client, validated, job.writer.as_ref(), &job.facts) {
            Ok((hash, warnings)) => JobEnd::Stored {
                hash: self.self_heal_after_ingest_with(client, &hash),
                warnings,
            },
            Err(e) => end_for_error(e),
        }
    }

    /// A verified FLAC: the blob (rename), then its facts, then the source AIFF goes.
    fn store_converted(
        &self,
        client: &AcidClient,
        job: &Job,
        source: &ValidatedAudio,
        verified: Verified,
    ) -> JobEnd {
        // Whatever happens below, a verified FLAC that did not become a blob is not
        // left in staging (the guard finds nothing once it was renamed into `blobs/`).
        let _staged = StagedFlac(verified.flac_path.clone());

        if verified.source_content_hash != source.content_hash {
            // The file changed after it was validated: what was verified is not what
            // is in the inbox. Nothing is stored; the next try starts over.
            return JobEnd::Retry("the file changed while it was converted".into());
        }

        let scan = self.sources.scan.clone();
        let derived = self.sources.derived.clone();
        let content = job.writer.clone().unwrap_or_else(|| scan.clone());

        // File facts of the FLAC, tag facts of the AIFF (proved equal to the FLAC's
        // by the encoder), name facts of the AIFF's own file name.
        let mut facts = match crate::fact_generator::file_facts(
            &verified.flac_path,
            AudioFormat::Flac,
            &scan,
        ) {
            Ok(facts) => facts,
            Err(e) => return end_for_error(e.into()),
        };
        let states = |is: fn(&MusicValue) -> bool| verified.tag_facts.iter().any(is);
        let name_facts = crate::fact_generator::name_facts(
            &job.path,
            states(|v| matches!(v, MusicValue::Title(_))),
            states(|v| matches!(v, MusicValue::Artist(_))),
            states(|v| matches!(v, MusicValue::TrackNumber(_))),
            &content,
        );
        facts.extend(
            verified
                .tag_facts
                .iter()
                .map(|v| (v.clone(), content.clone())),
        );
        facts.extend(name_facts);

        let extracted = ExtractedTrack {
            path: verified.flac_path.clone(),
            format: AudioFormat::Flac,
            content_hash: verified.flac_content_hash.clone(),
            facts,
            warnings: Vec::new(),
        };
        let identity = vec![
            (
                MusicValue::PcmHash(verified.pcm_hash.clone()),
                derived.clone(),
            ),
            (
                MusicValue::EncodedFrom(verified.source_content_hash.clone()),
                derived,
            ),
        ];
        let provenance = self.client_provenance(job.writer.as_ref(), &job.facts);
        let hash = match self.store_extracted(client, extracted, identity, provenance) {
            Ok((hash, _)) => hash,
            Err(e) => return end_for_error(e),
        };

        self.remove_converted_source(&job.path, &verified.source_content_hash);
        // AudioHash and ItemId are durable together now: as in the IPC path, merge a
        // re-download into its predecessor. It holds no lock of ours and never fails.
        JobEnd::Stored {
            hash: self.self_heal_after_ingest_with(client, &hash),
            warnings: Vec::new(),
        }
    }

    /// Remove the source AIFF of a conversion that is stored, if it is still the
    /// file that was converted; one that changed since is kept.
    fn remove_converted_source(&self, path: &Path, converted: &ContentHash) {
        #[cfg(test)]
        if let Some(hook) = &self.conversions.config.before_source_removal {
            hook(path);
        }
        match crate::pipeline::compute_hash(path) {
            Ok(now) if now == *converted => match std::fs::remove_file(path) {
                Ok(()) => self.remove_emptied_inbox_folders(path),
                Err(e) => {
                    tracing::warn!(file = %path.display(), error = %e, "Could not remove a converted source");
                }
            },
            Ok(_) => tracing::warn!(
                file = %path.display(),
                "The source changed after its conversion was verified; keeping it"
            ),
            Err(IngestError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                file = %path.display(), error = %e,
                "Could not check the source after its conversion; keeping it"
            ),
        }
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    fn full(threads: usize) -> CpuBudget {
        CpuBudget::Full {
            threads: NonZeroUsize::new(threads).unwrap(),
        }
    }

    #[rstest]
    #[case::idle_takes_every_core_but_one(Verdict::Idle, full(3), full(3))]
    #[case::playing_takes_two(Verdict::Playing, full(3), full(2))]
    #[case::playing_on_a_small_machine_takes_what_there_is(Verdict::Playing, full(1), full(1))]
    #[case::unreachable_is_quiet(Verdict::Unreachable, full(3), CpuBudget::Quiet)]
    fn an_ingest_takes_the_budget_of_what_playback_does(
        #[case] verdict: Verdict,
        #[case] all_but_one: CpuBudget,
        #[case] expected: CpuBudget,
    ) {
        assert_eq!(ingest_budget(verdict, all_but_one), expected);
    }

    #[test]
    fn the_phase_summary_names_each_phase_in_milliseconds_in_order() {
        assert_eq!(
            phase_summary(&[
                (Phase::ReadSource, Duration::from_micros(2_500)),
                (Phase::Encode, Duration::from_millis(1_200)),
            ]),
            "read_source=2ms encode=1200ms"
        );
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn conversions(max_attempts: u32) -> Conversions {
        Conversions::new(ConversionConfig::default().with_retry(RetryPolicy {
            max_attempts,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(2),
        }))
    }

    fn job(inbox: &Path, name: &str) -> Job {
        let path = inbox.join(name);
        std::fs::write(&path, b"x").unwrap();
        Job::new(path, None, Vec::new())
    }

    fn states(c: &Conversions, inbox: &Path) -> Vec<(String, ConversionState)> {
        c.status(inbox)
            .into_iter()
            .map(|i| (i.path.as_str().to_string(), i.state))
            .collect()
    }

    /// Run `body` on a thread of its own and fail if it has not finished in two minutes: no
    /// test blocks without bound. A hang guard, never a measure of time.
    fn bounded(body: impl FnOnce() + Send + 'static) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            body();
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(120)).is_ok(),
            "the test body panicked or did not finish in two minutes"
        );
    }

    /// A queue whose worker is there (no thread: the test plays the worker).
    fn conversions_with_worker(max_attempts: u32) -> Conversions {
        let c = conversions(max_attempts);
        c.mark_worker_started();
        c
    }

    /// The identity lane waits for as long as a job is held, and goes on when it is let go.
    #[test]
    fn the_gate_holds_while_a_job_is_in_hand_and_opens_when_it_is_let_go() {
        use super::super::identity_lane::ConversionGate;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::mpsc::channel;

        let inbox = tempfile::tempdir().unwrap();
        let c = Arc::new(conversions_with_worker(3));
        c.enqueue(job(inbox.path(), "a.aiff"));
        let _in_hand = c.next_job().unwrap();

        let let_go = Arc::new(AtomicBool::new(false));
        let asks = AtomicUsize::new(0);
        let (waited_tx, waited_rx) = channel();
        let (done_tx, done_rx) = channel();
        let waiter = {
            let (c, let_go) = (Arc::clone(&c), Arc::clone(&let_go));
            std::thread::spawn(move || {
                c.wait_idle(&|| {
                    // The second ask comes after a round of waiting with the job held:
                    // the first one is before the queue was looked at.
                    if asks.fetch_add(1, Ordering::SeqCst) == 1 {
                        let _ = waited_tx.send(());
                    }
                    false
                });
                // Only reachable once the job is let go.
                done_tx.send(let_go.load(Ordering::SeqCst)).unwrap();
            })
        };
        waited_rx.recv_timeout(Duration::from_secs(60)).unwrap();

        let_go.store(true, Ordering::SeqCst);
        c.finish();

        assert!(done_rx.recv_timeout(Duration::from_secs(60)).unwrap());
        waiter.join().unwrap();
    }

    #[test]
    fn the_gate_is_open_for_a_job_that_waits_to_retry_and_for_an_interrupt() {
        use super::super::identity_lane::ConversionGate;
        bounded(|| {
            let inbox = tempfile::tempdir().unwrap();
            let c = conversions_with_worker(3);
            let mut waiting = job(inbox.path(), "a.aiff");
            waiting.not_before = Some(Instant::now() + Duration::from_secs(3600));
            c.enqueue(waiting);
            c.wait_idle(&|| false);

            c.enqueue(job(inbox.path(), "b.aiff"));
            c.wait_idle(&|| true);
        });
    }

    #[test]
    fn the_gate_is_open_when_no_worker_was_started() {
        use super::super::identity_lane::ConversionGate;
        bounded(|| {
            let inbox = tempfile::tempdir().unwrap();
            let c = conversions(3);
            c.enqueue(job(inbox.path(), "a.aiff"));
            c.wait_idle(&|| false);
        });
    }

    #[test]
    fn a_job_is_due_unless_it_waits_to_retry() {
        let inbox = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let mut j = job(inbox.path(), "a.aiff");
        assert!(j.is_due(now));
        j.not_before = Some(now + Duration::from_secs(1));
        assert!(!j.is_due(now));
        assert!(j.is_due(now + Duration::from_secs(1)));
    }

    #[test]
    fn jobs_are_taken_in_order_and_the_status_follows() {
        let inbox = tempfile::tempdir().unwrap();
        let c = conversions(3);
        for name in ["a.aiff", "b.aiff", "c.aiff"] {
            c.enqueue(job(inbox.path(), name));
        }
        // Queued twice is queued once.
        c.enqueue(job(inbox.path(), "b.aiff"));
        assert_eq!(
            states(&c, inbox.path()),
            [
                ("a.aiff".to_string(), ConversionState::Queued),
                ("b.aiff".to_string(), ConversionState::Queued),
                ("c.aiff".to_string(), ConversionState::Queued),
            ]
        );

        let first = c.next_job().unwrap();
        assert_eq!(first.path, inbox.path().join("a.aiff"));
        assert_eq!(
            states(&c, inbox.path())[..2],
            [
                ("a.aiff".to_string(), ConversionState::Converting),
                ("b.aiff".to_string(), ConversionState::Queued),
            ]
        );
        // The one being converted is not queued again.
        c.enqueue(job(inbox.path(), "a.aiff"));
        assert_eq!(c.status(inbox.path()).len(), 3);

        c.finish();
        assert_eq!(c.next_job().unwrap().path, inbox.path().join("b.aiff"));
    }

    #[test]
    fn a_failing_job_retries_with_backoff_and_then_fails() {
        let inbox = tempfile::tempdir().unwrap();
        let c = conversions(3);
        c.enqueue(job(inbox.path(), "a.aiff"));

        let first = c.next_job().unwrap();
        c.retry_later(first, "no flac".into());
        assert_eq!(
            states(&c, inbox.path()),
            [(
                "a.aiff".to_string(),
                ConversionState::Retrying {
                    attempt: 1,
                    last_error: "no flac".into()
                }
            )]
        );

        // It comes back after its delay, and the second failure waits again.
        let second = c.next_job().unwrap();
        assert_eq!(second.attempt, 1);
        c.retry_later(second, "still no flac".into());
        let third = c.next_job().unwrap();
        assert_eq!(third.attempt, 2);
        // The third failure is the last of 3 tries.
        c.retry_later(third, "gave up".into());
        assert_eq!(
            states(&c, inbox.path()),
            [(
                "a.aiff".to_string(),
                ConversionState::Failed {
                    message: "gave up".into()
                }
            )]
        );

        // Ingested again, the file starts over.
        c.enqueue(job(inbox.path(), "a.aiff"));
        assert_eq!(
            states(&c, inbox.path()),
            [("a.aiff".to_string(), ConversionState::Queued)]
        );
    }

    #[test]
    fn a_failed_file_that_is_gone_is_not_listed() {
        let inbox = tempfile::tempdir().unwrap();
        let c = conversions(1);
        let j = job(inbox.path(), "a.aiff");
        let path = j.path.clone();
        c.enqueue(j);
        let taken = c.next_job().unwrap();
        c.give_up(taken, "broken".into());
        assert_eq!(c.status(inbox.path()).len(), 1);
        std::fs::remove_file(path).unwrap();
        assert_eq!(c.status(inbox.path()), vec![]);
    }

    #[test]
    fn only_the_latest_outcomes_are_kept_newest_first() {
        let inbox = tempfile::tempdir().unwrap();
        let c = conversions(3);
        for i in 0..RECENT_OUTCOMES + 5 {
            c.finish_done(
                inbox.path().join(format!("{i}.aiff")),
                ContentHash::new(format!("sha256:{i}")),
                Vec::new(),
                false,
            );
        }
        let held = states(&c, inbox.path());
        assert_eq!(held.len(), RECENT_OUTCOMES);
        assert_eq!(held[0].0, format!("{}.aiff", RECENT_OUTCOMES + 4));
        assert_eq!(held[RECENT_OUTCOMES - 1].0, "5.aiff");
    }

    #[test]
    fn outcomes_older_than_a_day_are_forgotten() {
        let inbox = tempfile::tempdir().unwrap();
        let c = conversions(3);
        c.finish_done(
            inbox.path().join("a.aiff"),
            ContentHash::new("sha256:1"),
            Vec::new(),
            false,
        );
        let now = Instant::now();
        c.expire_outcomes(now + RECENT_OUTCOME_AGE - Duration::from_secs(60));
        assert_eq!(c.status(inbox.path()).len(), 1);
        c.expire_outcomes(now + RECENT_OUTCOME_AGE + Duration::from_secs(60));
        assert_eq!(c.status(inbox.path()), vec![]);
    }

    #[test]
    fn ingesting_a_name_again_forgets_its_earlier_outcome() {
        let inbox = tempfile::tempdir().unwrap();
        let c = conversions(3);
        c.finish_done(
            inbox.path().join("a.aiff"),
            ContentHash::new("sha256:1"),
            Vec::new(),
            false,
        );
        c.enqueue(job(inbox.path(), "a.aiff"));
        assert_eq!(
            states(&c, inbox.path()),
            [("a.aiff".to_string(), ConversionState::Queued)]
        );
    }

    #[test]
    fn the_retry_delay_doubles_up_to_its_cap() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.delay(1), Duration::from_secs(30));
        assert_eq!(policy.delay(2), Duration::from_secs(60));
        assert_eq!(policy.delay(3), Duration::from_secs(120));
        assert_eq!(policy.delay(30), policy.max_delay);
    }

    #[test]
    fn a_waiting_worker_wakes_for_a_shutdown() {
        let c = Arc::new(conversions(3));
        let waiting = Arc::clone(&c);
        let handle = std::thread::spawn(move || waiting.next_job().is_none());
        // `waiting` is set under the lock that the wait releases, so seeing it
        // set means the worker is parked and the shutdown has to wake it.
        while !c.lock().waiting {
            std::thread::yield_now();
        }
        c.request_shutdown();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn shutdown_requested_before_next_job_returns_none() {
        let c = conversions(3);
        c.request_shutdown();
        assert!(c.next_job().is_none());
    }
}

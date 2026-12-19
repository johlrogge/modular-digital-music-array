//! Running adoptions in the background, and finding the sessions nobody asked for (ADR-044 §3,
//! §8).
//!
//! An adoption encodes hours of audio, so a request only starts it ([`AdoptSupervisor::handle`]
//! answers at once, with the adoption running) and the work is done by a thread called
//! `usb-adopt`, at the lowest CPU and I/O priority, holding the node's one job slot.
//!
//! mdma-capture asks for the adoption of a session when it has written its final manifest, and
//! may not be heard (mdma-usb down, its socket not open to it). So the service also looks at the
//! spool itself: [`AdoptSupervisor::sweep_once`] adopts every session that is finished or
//! interrupted, and the sweep thread does it at start and then every [`SWEEP_PERIOD`]. A session
//! that cannot be adopted is tried again at each look, and said once for each way it fails.

use super::{Adopter, Failure, Prepared};
use crate::exclusion::{spawn_job, Job, JobSlot, Lease};
use capture_protocol::SessionId;
use music_primitives::RecordingId;
use recordings_protocol::{AdoptError, PendingCapture, PendingState, RecordingsResponse};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the sweep thread waits between looks at the spool.
pub const SWEEP_PERIOD: Duration = Duration::from_secs(60);

/// Starts adoptions and sweeps the spool.
pub struct AdoptSupervisor {
    adopter: Arc<Adopter>,
    /// The node's one slot for a background job, shared with the import and render supervisors.
    slot: Arc<JobSlot>,
    /// What the adoption thread does first: lower its own priority.
    lower_priority: fn(),
    /// Why each session failed at the last look, so that a failure is said once, not per look.
    failures: Failures,
    /// The session being taken in now (the slot holds one adoption at a time), for the list of
    /// what is pending.
    saving: Arc<Mutex<Option<SessionId>>>,
}

/// Why each session failed at its last try; shared with the adoption threads that settle.
type Failures = Arc<Mutex<HashMap<SessionId, String>>>;

/// Marks a session as being saved for as long as it lives. It clears only its own mark: the slot
/// is freed before a job's guard drops, so the next adoption may have marked its session already.
pub(super) struct Saving {
    mark: Arc<Mutex<Option<SessionId>>>,
    session: SessionId,
}

impl Drop for Saving {
    fn drop(&mut self) {
        let mut mark = self.mark.lock().unwrap_or_else(|p| p.into_inner());
        if mark.as_ref() == Some(&self.session) {
            *mark = None;
        }
    }
}

/// Say why `session` failed, unless it failed the same way at the try before: whether it is new.
fn remember_failure(failures: &Failures, session: &SessionId, said: String) -> bool {
    let mut failures = failures.lock().unwrap_or_else(|p| p.into_inner());
    if failures.get(session) == Some(&said) {
        return false;
    }
    failures.insert(session.clone(), said);
    true
}

fn forget_failure(failures: &Failures, session: &SessionId) {
    failures
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(session);
}

impl AdoptSupervisor {
    pub fn new(adopter: Arc<Adopter>, slot: Arc<JobSlot>) -> Self {
        Self {
            adopter,
            slot,
            lower_priority: background_priority::lower_this_thread,
            failures: Arc::default(),
            saving: Arc::default(),
        }
    }

    pub(super) fn mark_saving(&self, session: &SessionId) -> Saving {
        *self.saving.lock().unwrap_or_else(|p| p.into_inner()) = Some(session.clone());
        Saving {
            mark: Arc::clone(&self.saving),
            session: session.clone(),
        }
    }

    /// The answer to a `ListPendingCaptures`: the sessions that are ended and not recordings yet,
    /// the one being taken in `Saving`, one whose last try failed `Failed` with why, the others
    /// `Waiting`; or the refusal when the library cannot be asked.
    pub fn handle_list(&self) -> RecordingsResponse {
        match self.pending() {
            Ok(sessions) => RecordingsResponse::PendingCaptures { sessions },
            Err(error) => RecordingsResponse::AdoptRefused { error },
        }
    }

    /// The pending captures, ordered by session id.
    pub fn pending(&self) -> Result<Vec<PendingCapture>, AdoptError> {
        // Read the running session first: one that finishes in between is not in the spool's
        // answer (its recording is stated), and one that starts is `Waiting` at worst.
        let saving = self
            .saving
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut pending = self.adopter.unadopted()?;
        let failures = self.failures.lock().unwrap_or_else(|p| p.into_inner());
        for capture in &mut pending {
            if saving.as_ref() == Some(&capture.session) {
                capture.state = PendingState::Saving;
            } else if let Some(reason) = failures.get(&capture.session) {
                capture.state = PendingState::Failed {
                    reason: reason.clone(),
                };
            }
        }
        Ok(pending)
    }

    /// The answer to an `AdoptCapture` of `session`: refused, or started and running on.
    pub fn handle(&self, session: SessionId) -> RecordingsResponse {
        match self.start(&session) {
            Ok(Started::Running) => RecordingsResponse::CaptureAdopting { session },
            Ok(Started::Already(recording)) => RecordingsResponse::AdoptRefused {
                error: AdoptError::AlreadyAdopted { session, recording },
            },
            Err(error) => RecordingsResponse::AdoptRefused { error },
        }
    }

    fn claim(&self) -> Result<Lease, AdoptError> {
        self.slot
            .claim(Job::Adopt)
            .map_err(|_| AdoptError::JobRunning)
    }

    /// Claim the slot, look at the session, and run the adoption on its own thread.
    fn start(&self, session: &SessionId) -> Result<Started, AdoptError> {
        let lease = self.claim()?;
        let pending = match self.adopter.prepare(session)? {
            Prepared::Adopted(recording) => return Ok(Started::Already(recording)),
            Prepared::Pending(pending) => pending,
        };
        let adopter = Arc::clone(&self.adopter);
        let saving = self.mark_saving(session);
        let session = session.clone();
        let failures = Arc::clone(&self.failures);
        // `spawn_job` frees the slot, then drops its guard: a mark held as the guard would outlive
        // the slot, and a look in between would find the session still `Saving` after it failed.
        // So the mark goes in `settle`, after the failure is kept and before the slot is freed:
        // whoever sees the slot free finds the session `Failed` (or gone), never `Saving`.
        let spawned = spawn_job(
            lease,
            (),
            "usb-adopt",
            self.lower_priority,
            move || adopter.run(&pending),
            move |result| {
                report(&failures, &session, result);
                drop(saving);
            },
        );
        spawned.map_err(|e| AdoptError::Failed {
            message: format!("cannot start the adoption thread: {e}"),
        })?;
        Ok(Started::Running)
    }

    /// Adopt every session of the spool that is ready, one after the other, on this thread.
    /// Stops when another job holds the slot (the next look finds the rest). How many sessions
    /// were adopted.
    pub fn sweep_once(&self) -> usize {
        let mut adopted = 0;
        for session in self.adopter.sessions() {
            let Ok(lease) = self.claim() else {
                break;
            };
            let outcome = self.adopter.prepare(&session);
            let result = match outcome {
                Ok(Prepared::Adopted(recording)) => Ok(recording),
                Ok(Prepared::Pending(pending)) => {
                    let _saving = self.mark_saving(&session);
                    self.adopter.run(&pending).map_err(|f| match f {
                        Failure::Error(error) => error,
                        Failure::Aborted => AdoptError::Failed {
                            message: "aborted".to_string(),
                        },
                    })
                }
                Err(error) => Err(error),
            };
            drop(lease);
            match result {
                Ok(recording) => {
                    adopted += 1;
                    self.forget(&session);
                    tracing::info!(%session, %recording, "adopted a capture session");
                }
                // Still recording is not a failure: it is not ready.
                Err(AdoptError::StillRecording { .. } | AdoptError::NotFound { .. }) => {}
                Err(error) => self.note_failure(&session, &error),
            }
        }
        adopted
    }

    fn forget(&self, session: &SessionId) {
        forget_failure(&self.failures, session);
    }

    /// Say why `session` failed, unless it failed the same way at the look before.
    fn note_failure(&self, session: &SessionId, error: &AdoptError) {
        let said = error.to_string();
        if remember_failure(&self.failures, session, said.clone()) {
            tracing::warn!(%session, error = %said, "cannot adopt a capture session; will look again");
        }
    }

    /// Look at the spool now and then, on a thread of its own, at the lowest priority.
    pub fn spawn_sweep(self: Arc<Self>) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("usb-adopt-sweep".into())
            .spawn(move || {
                (self.lower_priority)();
                loop {
                    self.sweep_once();
                    std::thread::sleep(SWEEP_PERIOD);
                }
            })
            .map(|_| ())
    }
}

enum Started {
    Running,
    Already(RecordingId),
}

/// How an adoption that ran on its own thread ended: said, and kept for the list of what is
/// pending (a failure stays until a try succeeds).
fn report(failures: &Failures, session: &SessionId, result: Option<Result<RecordingId, Failure>>) {
    match result {
        Some(Ok(recording)) => {
            forget_failure(failures, session);
            tracing::info!(%session, %recording, "adopted a capture session")
        }
        Some(Err(Failure::Error(error))) => {
            remember_failure(failures, session, error.to_string());
            tracing::error!(%session, %error, "cannot adopt a capture session")
        }
        Some(Err(Failure::Aborted)) => tracing::warn!(%session, "adoption aborted by a test"),
        None => tracing::error!(%session, "the adoption thread panicked"),
    }
}

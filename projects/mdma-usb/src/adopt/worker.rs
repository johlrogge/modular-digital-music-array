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
use recordings_protocol::{AdoptError, RecordingsResponse};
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
    failures: Mutex<HashMap<SessionId, String>>,
}

impl AdoptSupervisor {
    pub fn new(adopter: Arc<Adopter>, slot: Arc<JobSlot>) -> Self {
        Self {
            adopter,
            slot,
            lower_priority: background_priority::lower_this_thread,
            failures: Mutex::default(),
        }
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
        let session = session.clone();
        let spawned = spawn_job(
            lease,
            (),
            "usb-adopt",
            self.lower_priority,
            move || adopter.run(&pending),
            move |result| report(&session, result),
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
                Ok(Prepared::Pending(pending)) => self.adopter.run(&pending).map_err(|f| match f {
                    Failure::Error(error) => error,
                    Failure::Aborted => AdoptError::Failed {
                        message: "aborted".to_string(),
                    },
                }),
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
        self.failures
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(session);
    }

    /// Say why `session` failed, unless it failed the same way at the look before.
    fn note_failure(&self, session: &SessionId, error: &AdoptError) {
        let said = error.to_string();
        let mut failures = self.failures.lock().unwrap_or_else(|p| p.into_inner());
        if failures.get(session) != Some(&said) {
            tracing::warn!(%session, error = %said, "cannot adopt a capture session; will look again");
            failures.insert(session.clone(), said);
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

/// How an adoption that ran on its own thread ended.
fn report(session: &SessionId, result: Option<Result<RecordingId, Failure>>) {
    match result {
        Some(Ok(recording)) => tracing::info!(%session, %recording, "adopted a capture session"),
        Some(Err(Failure::Error(error))) => {
            tracing::error!(%session, %error, "cannot adopt a capture session")
        }
        Some(Err(Failure::Aborted)) => tracing::warn!(%session, "adoption aborted by a test"),
        None => tracing::error!(%session, "the adoption thread panicked"),
    }
}

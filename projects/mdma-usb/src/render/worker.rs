//! Running renders in the background and answering about them (ADR-039 §9).
//!
//! A render takes minutes to hours, so the socket thread only starts it:
//! [`RenderSupervisor::handle`] answers `StartRender` at once, with the render running, and the
//! work is done by a thread called `usb-render` at the lowest CPU and I/O priority (the `flac` and
//! ffmpeg it starts inherit it, and ffmpeg is also asked for it). Every other request asks how it
//! goes, or tells it to stop. One render runs at a time and never beside an import (they share
//! the node's one [`JobSlot`]); the last one's status stays until the next starts, so a client
//! that looks later still learns how it ended.

use super::{Ended, Observer, RenderJob, Request};
use crate::exclusion::{spawn_job, Job, JobSlot};
use chrono::Utc;
use recordings_protocol::{
    RecordingsRequest, RecordingsResponse, RenderError, RenderPhase, RenderProgress, RenderStatus,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// A hook for tests that sits at each report of the render thread. Never set in production.
pub trait ProgressHook: Send + Sync {
    fn reached(&self, progress: &RenderProgress);
}

/// The status the socket answers from, kept current by the render thread.
struct StatusObserver {
    status: Arc<Mutex<RenderStatus>>,
    hook: Option<Arc<dyn ProgressHook>>,
}

impl Observer for StatusObserver {
    fn progress(&self, progress: &RenderProgress) {
        *self.status.lock().unwrap_or_else(|p| p.into_inner()) =
            RenderStatus::Running(progress.clone());
        if let Some(hook) = &self.hook {
            hook.reached(progress);
        }
    }
}

/// Starts renders, and answers about the one that runs or ran last.
pub struct RenderSupervisor {
    job: Arc<RenderJob>,
    slot: Arc<JobSlot>,
    status: Arc<Mutex<RenderStatus>>,
    /// Set by `StopRender`, read by the render thread between blocks.
    stop: Arc<AtomicBool>,
    /// What the render thread does first: lower its own priority.
    lower_priority: fn(),
    hook: Option<Arc<dyn ProgressHook>>,
}

impl RenderSupervisor {
    pub fn new(job: Arc<RenderJob>, slot: Arc<JobSlot>) -> Self {
        Self {
            job,
            slot,
            status: Arc::new(Mutex::new(RenderStatus::Idle)),
            stop: Arc::new(AtomicBool::new(false)),
            lower_priority: background_priority::lower_this_thread,
            hook: None,
        }
    }

    /// Stop the render thread at the reports `hook` holds.
    #[cfg(test)]
    pub fn with_hook(mut self, hook: Arc<dyn ProgressHook>) -> Self {
        self.hook = Some(hook);
        self
    }

    fn status(&self) -> MutexGuard<'_, RenderStatus> {
        self.status.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The answer to one request.
    pub fn handle(&self, request: RecordingsRequest) -> RecordingsResponse {
        let result = match request {
            RecordingsRequest::StartRender {
                recording,
                format,
                normalize,
            } => self.start(Request {
                recording,
                format,
                normalize,
            }),
            RecordingsRequest::GetRenderStatus => Ok(self.status().clone()),
            RecordingsRequest::StopRender => {
                if self.status().is_running() {
                    self.stop.store(true, Ordering::SeqCst);
                }
                Ok(self.status().clone())
            }
            // Not about a render: the service answers it (`UsbService::recordings`).
            _ => Err(RenderError::Environment {
                message: "that is not a render request".to_string(),
            }),
        };
        match result {
            Ok(status) => RecordingsResponse::RenderStatus { status },
            Err(error) => RecordingsResponse::RenderRefused { error },
        }
    }

    /// Start the render and answer with it running.
    fn start(&self, request: Request) -> Result<RenderStatus, RenderError> {
        let lease = self
            .slot
            .claim(Job::Render)
            .map_err(|running| match running {
                Job::Render => RenderError::AlreadyRunning,
                Job::Import | Job::Adopt | Job::DriveImport => RenderError::ImportRunning,
                Job::Delete => RenderError::BinBusy,
            })?;
        self.stop.store(false, Ordering::SeqCst);
        let started_at = Utc::now();
        let initial = RenderProgress {
            recording: request.recording,
            format: request.format,
            normalize: request.normalize,
            phase: RenderPhase::Preparing,
            frames_done: 0,
            frames_total: 0,
            started_at,
        };
        let started = RenderStatus::Running(initial.clone());
        *self.status() = started.clone();

        let job = Arc::clone(&self.job);
        let status = Arc::clone(&self.status);
        let observed = Arc::clone(&self.status);
        let stop = Arc::clone(&self.stop);
        let hook = self.hook.clone();
        // A render holds nothing but the slot: the guard is nothing.
        let spawned = spawn_job(
            lease,
            (),
            "usb-render",
            self.lower_priority,
            move || {
                let observer = StatusObserver {
                    status: observed,
                    hook,
                };
                job.run(
                    &request,
                    started_at,
                    &|| stop.load(Ordering::SeqCst),
                    &observer,
                )
            },
            move |result| {
                let mut status = status.lock().unwrap_or_else(|p| p.into_inner());
                let last = match &*status {
                    RenderStatus::Running(progress) => progress.clone(),
                    _ => initial,
                };
                let ended = match result {
                    Some(Ok(done)) => RenderStatus::Finished(done),
                    Some(Err(Ended::Cancelled)) => RenderStatus::Stopped(last),
                    Some(Err(Ended::Failed(error))) => RenderStatus::Failed {
                        error,
                        progress: Some(last),
                    },
                    None => RenderStatus::Failed {
                        error: RenderError::Environment {
                            message: "the render thread panicked".to_string(),
                        },
                        progress: Some(last),
                    },
                };
                tracing::info!(?ended, "render ended");
                *status = ended;
            },
        );
        match spawned {
            Ok(()) => Ok(started),
            Err(e) => {
                // The closure, and with it the lease, went when the spawn failed.
                let error = RenderError::Environment {
                    message: format!("cannot start the render thread: {e}"),
                };
                *self.status() = RenderStatus::Failed {
                    error: error.clone(),
                    progress: None,
                };
                Err(error)
            }
        }
    }
}

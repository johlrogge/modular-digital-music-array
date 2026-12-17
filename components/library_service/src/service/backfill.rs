//! Explicit blob backfill: the identity hashes (ADR-010, ADR-012) and, when the scope
//! asks for it, the exact `DurationMs` for tracks that lack it.
//!
//! Started only by an `IdentityBackfill` request, never at startup. Each request is one
//! run on the identity lane (see `identity_lane`): one long-lived low-priority thread, so
//! it cannot block library requests, and it paces itself by playback and waits for the
//! conversion worker. Resumable: tracks that already carry the requested hash facts are
//! left out when the run is planned, and cancelling keeps progress.

use super::identity_lane::Item;
use super::*;
use crate::identity::{drop_page_cache, lower_current_thread_priority};
use crate::ipc::{
    IdentityBackfillProgress, IdentityBackfillScope, IdentityBackfillStart, IdentityBackfillStatus,
};

/// One track to process, with only the hashes it is still missing.
pub(super) struct Work {
    hash: ContentHash,
    blob: PathBuf,
    opts: BlobFactSet,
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
        IdentityBackfillStatus::Idle => None,
        IdentityBackfillStatus::Running(p)
        | IdentityBackfillStatus::Done(p)
        | IdentityBackfillStatus::Cancelled(p) => Some(p),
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

    /// Plan the run: tracks with a blob that lack a requested hash fact.
    fn plan_identity_backfill(&self, scope: IdentityBackfillScope) -> Vec<Work> {
        let tracks = self.tracks.lock().unwrap();
        tracks
            .iter()
            .filter(|t| !t.is_retired())
            .filter(|t| !t.blob_path.as_os_str().is_empty())
            .filter_map(|t| {
                let opts = BlobFactSet::missing(scope, t.provenance.iter().map(|(v, _)| v))?;
                Some(Work {
                    hash: t.content_hash.clone(),
                    blob: self.music_dir.join(&t.blob_path),
                    opts,
                })
            })
            .collect()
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
        if self.identity_lane.open_run(work).is_err() {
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
    fn ensure_identity_lane_thread(&self) -> std::io::Result<()> {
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
                        match item {
                            Item::Backfill(work) => {
                                service.work_identity_item(work, &mut acid_client)
                            }
                            // The lane's own work (ingest, spectrum) has no producer yet.
                            Item::Priority(_) => {}
                        }
                    },
                    |cancelled| match service.upgrade() {
                        Some(service) => service.end_identity_run(cancelled),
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

    /// The run has no items left: leave it `Done` or `Cancelled`. A cancel that came after
    /// the last track left nothing to cancel, so that run is `Done`.
    fn end_identity_run(&self, cancelled: bool) {
        let mut status = self.identity_backfill.lock().unwrap();
        if let IdentityBackfillStatus::Running(p) = &*status {
            let p = p.clone();
            let cancelled = cancelled && p.done < p.total;
            tracing::info!(
                total = p.total,
                done = p.done,
                failed = p.failed,
                skipped = p.skipped,
                cancelled,
                "Identity backfill finished"
            );
            *status = if cancelled {
                IdentityBackfillStatus::Cancelled(p)
            } else {
                IdentityBackfillStatus::Done(p)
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

    /// Work one item of the run, always ending it counted in the progress.
    fn work_identity_item(&self, w: Work, acid_client: &mut Option<AcidClient>) {
        // Backstop only: hashing panics are already contained per hash in
        // `identity_facts_for_blob`.
        // Whether the item is in the progress already: a panic after that must not count it
        // a second time.
        let mut counted = false;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.work_identity_item_unguarded(&w, acid_client, &mut counted)
        }));
        if outcome.is_err() && !counted {
            self.update_backfill(|p| {
                p.done += 1;
                p.failed += 1;
                p.last_error = Some("backfill worker panicked".into());
            });
        }
    }

    fn work_identity_item_unguarded(
        &self,
        w: &Work,
        acid_client: &mut Option<AcidClient>,
        counted: &mut bool,
    ) {
        let client = match self.lane_acid_client(acid_client) {
            Ok(client) => client,
            Err(e) => {
                // The track counts as handled and failed, as the protocol defines.
                self.update_backfill(|p| {
                    p.done += 1;
                    p.failed += 1;
                    p.last_error = Some(format!("cannot connect to ACID: {e}"));
                });
                *counted = true;
                return;
            }
        };
        let sources = self.sources.blob_facts();

        // A projection per item, also on unwind: the writes are visible to the index (and
        // to the next run's plan) as soon as the item is done (ADR-013 amendment §1).
        self.write_batch_and_project_with(client, |writer| {
            let computed = identity_facts_for_blob(&w.blob, w.opts, &sources);
            drop_page_cache(&w.blob);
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
            let (retired, to_write_empty, write_error) = {
                let gate = self.retire_gate.lock().unwrap();
                match self.recheck_identity_facts(&gate, &w.hash, computed.facts) {
                    Recheck::Retired => (true, true, None),
                    Recheck::Write(to_write) if to_write.is_empty() => (false, true, None),
                    Recheck::Write(to_write) => {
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
                        (false, false, err)
                    }
                }
            };

            // Exclusive outcomes: retired is skipped (even if a hash failed too, the
            // failure is moot); then failed; then "hashed but nothing left to write".
            let failed = !retired && (hash_failed || write_error.is_some());
            let skipped = retired || (!failed && had_facts && to_write_empty);
            self.update_backfill(|p| {
                p.done += 1;
                if skipped {
                    p.skipped += 1;
                }
                if failed {
                    p.failed += 1;
                    p.last_error = write_error.or_else(|| computed.errors.last().cloned());
                }
            });
            *counted = true;
        });
    }
}

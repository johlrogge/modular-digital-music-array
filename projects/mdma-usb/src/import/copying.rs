//! The copying stage of an import: the card, as the stage that reads it holds it, and the copy of
//! each file to copy into `staging/`, handed on to the finishing stage (see the module above).

use super::control::{Cancel, CardHold, ImportControl};
use super::handoff::ProducerEnd;
use super::{ImportTarget, Importer, PartError, Place, Shared, StageEnd, Step, Stop};
use crate::hardware::{Hardware, MountLease};
use recorder_import::{CardFile, PartAction, PlannedChain, PlannedPart, RecorderProfile};
use recordings_protocol::{CurrentTake, ImportError, Phase};
use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;
use storage_primitives::ByteSize;
use take_store::{StageError, Staged, TakeStore};

/// What the copying stage needs of the run: the card, and where to copy to.
pub(super) struct CardCtx<'a> {
    pub(super) target: &'a ImportTarget,
    pub(super) control: &'a ImportControl,
    /// Where the card is mounted.
    pub(super) root: PathBuf,
    pub(super) profile: RecorderProfile,
    pub(super) store: &'a TakeStore,
}

/// The card, as the copying stage holds it. Dropped in the order of its fields, which is the
/// order that matters: the lease unmounts the card, and only then does the hold tell the poll
/// thread that the card is given back, so that it never looks at a reader that is still mounted.
pub(super) struct OnCard<'a, H: Hardware> {
    pub(super) lease: MountLease<H>,
    /// Kept for its drop.
    pub(super) _hold: CardHold<'a>,
}

/// A part copied into `staging/` and checked, on its way to the finishing stage.
pub(super) struct Copied {
    pub(super) at: Place,
    pub(super) staged: Staged,
    /// When the copy began, on the importer's clock.
    pub(super) began: Duration,
    /// When it was ready to be handed over.
    pub(super) ready: Duration,
}

/// What the copying stage gives the finishing stage, in plan order.
pub(super) enum Handed {
    Staged(Copied),
    /// The part cannot be imported now (its file changed, or is gone): its chain stops.
    Failed {
        at: Place,
        cause: String,
    },
}

impl Handed {
    pub(super) fn at(&self) -> Place {
        match self {
            Handed::Staged(copied) => copied.at,
            Handed::Failed { at, .. } => *at,
        }
    }
}

/// Whether the medium the import was started for is still in its reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Medium {
    Present,
    Gone,
    Changed,
}

/// Tell the kernel the card file is read from start to end. It is a hint: a failure is only logged.
fn advise_sequential(file: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for as long as `file` is borrowed; offset and length 0 mean
    // the whole file.
    let error = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL) };
    if error != 0 {
        tracing::debug!(
            error = %std::io::Error::from_raw_os_error(error),
            "cannot advise sequential reads"
        );
    }
}

impl<H: Hardware> Importer<H> {
    /// Copy the parts of the plan that are to be copied and hand them over, and give the card
    /// back: unmount it and say so, and only then close the hand-off.
    pub(super) fn copy_stage(
        &self,
        card: &CardCtx<'_>,
        on_card: OnCard<'_, H>,
        chains: &[PlannedChain],
        shared: &Shared<'_>,
        end: ProducerEnd<'_, Handed>,
    ) -> Result<(), StageEnd> {
        let mut on_card = Some(on_card);
        let result = self.copy_all(card, &mut on_card, chains, shared, &end);
        // However the copying ended, no copy is in progress any more (a copy dropped before its
        // hand-over would otherwise stay in the final progress).
        shared.update(|progress| progress.current = None);
        drop(on_card);
        drop(end);
        result
    }

    /// `on_card` is dropped as soon as the last copy is made: nothing more is read from the card
    /// then, and the poll thread is not kept waiting for the finishing stage.
    fn copy_all(
        &self,
        card: &CardCtx<'_>,
        on_card: &mut Option<OnCard<'_, H>>,
        chains: &[PlannedChain],
        shared: &Shared<'_>,
        end: &ProducerEnd<'_, Handed>,
    ) -> Result<(), StageEnd> {
        let stop = || shared.stop_reason(card.control).is_some();
        // The chains whose part failed here: no more of them is copied.
        let mut failed: HashSet<usize> = HashSet::new();
        for (chain, planned) in chains.iter().enumerate() {
            for (part, planned_part) in planned.parts.iter().enumerate() {
                if planned_part.action != PartAction::Copy {
                    continue;
                }
                if failed.contains(&chain) || shared.is_stopped(chain) {
                    continue;
                }
                // A cancel is seen before anything is begun, and before anything is handed over.
                if let Some(end) = shared.stop_reason(card.control) {
                    return Err(end);
                }
                let at = shared.place(chain, part);
                let name = planned_part.file.name.file_name();
                let began = self.clock.elapsed();
                let handed = match self.copy_part(card, shared, at, planned_part, began) {
                    Ok(copied) => Handed::Staged(copied),
                    Err(PartError::Failed(cause)) => {
                        failed.insert(chain);
                        Handed::Failed { at, cause }
                    }
                    Err(PartError::Stop(end)) => return Err(end),
                };
                let staged = matches!(handed, Handed::Staged(_));
                if let Some(end) = shared.stop_reason(card.control) {
                    // Copied, and left for the sweep: nobody takes it now.
                    return Err(end);
                }
                if !shared.copies_left_after(chains, chain, part, &failed) {
                    drop(on_card.take());
                }
                // The take stays the one being copied (done = total) until the finishing stage
                // has taken it: it is a copy waiting, not yet the finishing stage's.
                let put = end.put(handed, &stop);
                shared.update(|progress| progress.current = None);
                if put.is_err() {
                    return Err(shared.stop_reason(card.control).unwrap_or(StageEnd::Halted));
                }
                if staged {
                    shared.reached(Step::Handed, &name)?;
                }
            }
        }
        Ok(())
    }

    /// Copy one part into `staging/`, checking the card file before and after.
    fn copy_part(
        &self,
        card: &CardCtx<'_>,
        shared: &Shared<'_>,
        at: Place,
        part: &PlannedPart,
        began: Duration,
    ) -> Result<Copied, PartError> {
        let file = &part.file;
        let name = file.name.file_name();
        let path = card.root.join(card.profile.audio_dir()).join(&name);
        self.check_card_file(card.target, file, &path, &name)?;

        let base = shared.read(|progress| progress.bytes_done);
        let total = ByteSize::new(file.file_len);
        let copying = |done: u64| {
            Some(CurrentTake {
                number: at.number,
                name: name.clone(),
                phase: Phase::Copying {
                    done: ByteSize::new(done),
                    total,
                },
                bytes: Some(total),
            })
        };
        shared.update(|progress| progress.current = copying(0));

        let staged = match self.stage_and_check(card, shared, part, &path, base, &copying) {
            Ok(staged) => staged,
            Err(e) => {
                // A copy that is dropped is not counted.
                shared.update(|progress| {
                    progress.bytes_done = base;
                    progress.current = None;
                });
                return Err(e);
            }
        };
        shared.reached(Step::Copied, &name)?;
        let ready = self.clock.elapsed();
        shared.reached(Step::Staged, &name)?;
        Ok(Copied {
            at,
            staged,
            began,
            ready,
        })
    }

    /// Stage the card file, and check that it is what was listed (the file and the medium) once it
    /// is copied: what was copied is what the plan was made for.
    fn stage_and_check(
        &self,
        card: &CardCtx<'_>,
        shared: &Shared<'_>,
        part: &PlannedPart,
        path: &Path,
        base: ByteSize,
        copying: &dyn Fn(u64) -> Option<CurrentTake>,
    ) -> Result<Staged, PartError> {
        let file = &part.file;
        let name = file.name.file_name();
        let source = File::open(path)
            .map_err(|e| PartError::from(self.read_failure(card.target, &name, &e)))?;
        advise_sequential(&source);
        let cancel = || shared.stop_reason(card.control).is_some();
        let mut copied = |bytes: u64| {
            shared.update(|progress| {
                progress.bytes_done = base.saturating_add(ByteSize::new(bytes));
                progress.current = copying(bytes);
            });
        };
        let staged = card
            .store
            .stage(source, file.file_len, &cancel, &mut copied)
            .map_err(|e| self.stage_failure(card, shared, &name, e))?;
        if let Err(e) = self.check_card_file(card.target, file, path, &name) {
            let _ = card.store.discard(&staged);
            return Err(e);
        }
        Ok(staged)
    }

    /// Where the medium the import is for is now.
    fn medium(&self, target: &ImportTarget) -> Medium {
        let Ok(snapshot) = self.mounts.hardware().snapshot() else {
            // Cannot tell: a read that failed is reported as it failed.
            return Medium::Present;
        };
        match snapshot.disk_of(&target.device) {
            None => Medium::Gone,
            Some(disk) if snapshot.diskseq_of(disk) == Some(target.diskseq) => Medium::Present,
            Some(_) => Medium::Changed,
        }
    }

    fn check_medium(&self, target: &ImportTarget) -> Result<(), Stop> {
        match self.medium(target) {
            Medium::Present => Ok(()),
            Medium::Gone => Err(Stop::Cancelled(Cancel::CardRemoved)),
            Medium::Changed => Err(Stop::Cancelled(Cancel::MediumChanged)),
        }
    }

    /// The card file is the file that was listed: the same medium, the same length, the same
    /// modification time.
    fn check_card_file(
        &self,
        target: &ImportTarget,
        file: &CardFile,
        path: &Path,
        name: &str,
    ) -> Result<(), PartError> {
        self.check_medium(target)?;
        let metadata = fs::metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                PartError::Failed("the file is gone from the card".to_string())
            } else {
                PartError::from(self.read_failure(target, name, &e))
            }
        })?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(recorder_import::RecorderTime::from_system_time);
        if metadata.len() != file.file_len || modified != Some(file.modified) {
            return Err(PartError::Failed(
                "the file changed on the card after it was listed".to_string(),
            ));
        }
        Ok(())
    }

    /// An I/O error reading the card: the card going away if it has, else the read that failed.
    pub(super) fn read_failure(
        &self,
        target: &ImportTarget,
        name: &str,
        error: &std::io::Error,
    ) -> Stop {
        match self.medium(target) {
            Medium::Gone => Stop::Cancelled(Cancel::CardRemoved),
            Medium::Changed => Stop::Cancelled(Cancel::MediumChanged),
            Medium::Present => Stop::Error(ImportError::ReadFailed {
                name: name.to_string(),
                cause: error.to_string(),
            }),
        }
    }

    fn stage_failure(
        &self,
        card: &CardCtx<'_>,
        shared: &Shared<'_>,
        name: &str,
        error: StageError,
    ) -> PartError {
        match error {
            StageError::Cancelled => PartError::Stop(
                shared
                    .stop_reason(card.control)
                    .unwrap_or(Stop::Cancelled(Cancel::Stop).into()),
            ),
            StageError::Read(e) => self.read_failure(card.target, name, &e).into(),
            StageError::Write { path, source } => {
                PartError::from(Stop::Error(ImportError::Environment {
                    message: format!("cannot write {}: {source}", path.display()),
                }))
            }
            // The card file grew or shrank while it was read: not this run's card file any more.
            StageError::LengthMismatch { .. } => {
                PartError::Failed("the file changed on the card while it was copied".to_string())
            }
        }
    }
}

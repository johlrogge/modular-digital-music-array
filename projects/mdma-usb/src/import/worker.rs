//! Running imports in the background and answering about them (ADR-039 §8, slice 3b.3c).
//!
//! A card import takes hours, so the socket thread only starts it: [`ImportSupervisor::handle`]
//! answers `StartImport` at once, with the import running, and the work is done by a thread called
//! `usb-import` (and the `usb-import-copy` thread it starts, which inherits its priority), at the
//! lowest CPU and I/O priority. Every other request asks the supervisor how
//! it goes, or tells it to stop. One import runs at a time; the last one's status stays until the
//! next starts, so a client that looks later still learns how it ended.

use super::control::ImportControl;
use super::{Aborted, ImportTarget, Importer, Observer, Scope, Step};
use crate::exclusion::{spawn_job, Job, JobSlot};
use crate::hardware::Hardware;
use crate::table::DeviceTable;
use music_primitives::RecordingId;
use recorder_import::TakeName;
use recordings_facts::SourceDevice;
use recordings_protocol::{
    BinError, ImportError, ImportProgress, ImportStatus, RecordingsRequest, RecordingsResponse,
};
use std::sync::{Arc, Mutex, MutexGuard};
use storage_primitives::ByteSize;
use usb_protocol::{resolve, DeviceEntry, DeviceRef, DeviceState, DevicesError, Role};

/// A hook for tests that sits at the [`Step`]s of the import thread. Never set in production.
pub trait StepHook: Send + Sync {
    fn reached(&self, step: Step, take: &str) -> Result<(), Aborted>;
}

/// The status the socket answers from, kept current by the import thread.
struct StatusObserver {
    status: Arc<Mutex<ImportStatus>>,
    hook: Option<Arc<dyn StepHook>>,
}

impl Observer for StatusObserver {
    fn progress(&self, progress: &ImportProgress) {
        *self.status.lock().unwrap_or_else(|p| p.into_inner()) =
            ImportStatus::Running(progress.clone());
    }

    fn reached(&self, step: Step, take: &str) -> Result<(), Aborted> {
        match &self.hook {
            Some(hook) => hook.reached(step, take),
            None => Ok(()),
        }
    }
}

/// Starts imports, and answers about the one that runs or ran last.
pub struct ImportSupervisor<H> {
    importer: Arc<Importer<H>>,
    table: DeviceTable,
    control: Arc<ImportControl>,
    /// The node's one slot for a background job, shared with the render supervisor: an import
    /// does not start while a render runs.
    slot: Arc<JobSlot>,
    status: Arc<Mutex<ImportStatus>>,
    /// What the import thread does first: lower its own priority.
    lower_priority: fn(),
    hook: Option<Arc<dyn StepHook>>,
}

impl<H: Hardware + 'static> ImportSupervisor<H> {
    pub fn new(
        importer: Arc<Importer<H>>,
        table: DeviceTable,
        control: Arc<ImportControl>,
        slot: Arc<JobSlot>,
    ) -> Self {
        Self {
            importer,
            table,
            control,
            slot,
            status: Arc::new(Mutex::new(ImportStatus::Idle)),
            lower_priority: background_priority::lower_this_thread,
            hook: None,
        }
    }

    /// What the import thread does to lower its priority, where a test wants to see it called.
    #[cfg(test)]
    pub fn with_priority(mut self, lower: fn()) -> Self {
        self.lower_priority = lower;
        self
    }

    /// Stop the import thread at the steps `hook` says.
    #[cfg(test)]
    pub fn with_hook(mut self, hook: Arc<dyn StepHook>) -> Self {
        self.hook = Some(hook);
        self
    }

    fn status(&self) -> MutexGuard<'_, ImportStatus> {
        self.status.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The answer to one request.
    pub fn handle(&self, request: RecordingsRequest) -> RecordingsResponse {
        let result = match request {
            RecordingsRequest::StartImport { device } => self.start(device, None),
            RecordingsRequest::StartImportRecording { device, take } => {
                self.start(device, Some(take))
            }
            RecordingsRequest::GetImportStatus => Ok(self.status().clone()),
            RecordingsRequest::StopImport => {
                self.control.stop();
                Ok(self.status().clone())
            }
            // Not about an import (a metadata edit, a render): the service answers it
            // (`UsbService::recordings`).
            _ => Err(ImportError::Environment {
                message: "that is not an import request".to_string(),
            }),
        };
        match result {
            Ok(status) => RecordingsResponse::ImportStatus { status },
            Err(error) => RecordingsResponse::Error { error },
        }
    }

    /// Start an import of the card `device` names (the one registered recorder's card if none is
    /// named) and answer with it running; for the one recording that has the take `selection`
    /// among its parts, or the whole card without one.
    fn start(
        &self,
        device: Option<DeviceRef>,
        selection: Option<TakeName>,
    ) -> Result<ImportStatus, ImportError> {
        let scope = selection.map_or(Scope::Card, Scope::Recording);
        self.launch(|table| select(table, device.as_ref()), scope)
    }

    /// Restore the purged recording `id`: re-import its parts from the card it came from (the
    /// card of the recorder `origin`, when the library states one), into the same recording. A
    /// job like an import: it holds the job slot, answers with it running, and is followed through
    /// the import status. Refused as `JobRunning` while a job runs, and as `PurgedNeedsCard`
    /// (naming `device_name`) while the card is not attached.
    pub fn restore(
        &self,
        id: RecordingId,
        origin: Option<SourceDevice>,
        device_name: Option<String>,
    ) -> RecordingsResponse {
        match self.launch(|table| select_origin(table, origin), Scope::Restore(id)) {
            Ok(status) => RecordingsResponse::ImportStatus { status },
            Err(
                ImportError::AlreadyRunning | ImportError::RenderRunning | ImportError::BinBusy,
            ) => RecordingsResponse::BinRefused {
                error: BinError::JobRunning,
            },
            Err(ImportError::NoRecorderAttached | ImportError::NotRegistered { .. }) => {
                RecordingsResponse::BinRefused {
                    error: BinError::PurgedNeedsCard { id, device_name },
                }
            }
            Err(error) => RecordingsResponse::Error { error },
        }
    }

    /// Claim the job slot, choose the card with `choose`, and run the import (of one recording of
    /// the card, or the restore of a purged recording, as `scope` says) in the background.
    fn launch(
        &self,
        choose: impl FnOnce(&DeviceTable) -> Result<ImportTarget, ImportError>,
        scope: Scope,
    ) -> Result<ImportStatus, ImportError> {
        // A running import is the answer whatever else is the matter.
        if self.control.is_running() {
            return Err(ImportError::AlreadyRunning);
        }
        let lease = self
            .slot
            .claim(Job::Import)
            .map_err(|running| match running {
                Job::Import | Job::Adopt | Job::DriveImport => ImportError::AlreadyRunning,
                Job::Render => ImportError::RenderRunning,
                Job::Delete => ImportError::BinBusy,
            })?;
        let target = choose(&self.table)?;
        let Some(running) = self.control.begin(&target.disk) else {
            return Err(ImportError::AlreadyRunning);
        };
        let started = ImportStatus::Running(ImportProgress {
            device: target.id,
            device_name: target.name.clone(),
            takes_new: 0,
            takes_known: 0,
            takes_done: 0,
            bytes_total: ByteSize::new(0),
            bytes_done: ByteSize::new(0),
            current: None,
            finishing: None,
            failed: Vec::new(),
            started_at: self.importer.now(),
            last_done: None,
            selection: scope.selection(),
            skipped: Vec::new(),
            restoring: scope.restoring(),
        });
        *self.status() = started.clone();

        let importer = Arc::clone(&self.importer);
        let control = Arc::clone(&self.control);
        let status = Arc::clone(&self.status);
        let observed = Arc::clone(&self.status);
        let hook = self.hook.clone();
        // The running mark is the job's guard: it goes after the slot (see `spawn_job`).
        let spawned = spawn_job(
            lease,
            running,
            "usb-import",
            self.lower_priority,
            move || {
                let observer = StatusObserver {
                    status: observed,
                    hook,
                };
                importer.run(&target, scope, &control, &observer)
            },
            move |result| {
                let result = result.unwrap_or_else(|| ImportStatus::Failed {
                    error: ImportError::Environment {
                        message: "the import thread panicked".to_string(),
                    },
                    progress: None,
                });
                tracing::info!(?result, "import ended");
                *status.lock().unwrap_or_else(|p| p.into_inner()) = result;
            },
        );
        match spawned {
            Ok(()) => Ok(started),
            Err(e) => {
                // The closure, and with it the running mark, went when the spawn failed.
                let error = ImportError::Environment {
                    message: format!("cannot start the import thread: {e}"),
                };
                *self.status() = ImportStatus::Failed {
                    error: error.clone(),
                    progress: None,
                };
                Err(error)
            }
        }
    }
}

/// The card to import: the one `device` names, or the one registered recorder's card attached.
fn select(table: &DeviceTable, device: Option<&DeviceRef>) -> Result<ImportTarget, ImportError> {
    let entries = table.entries();
    let entry = match device {
        Some(device) => {
            let entry = resolve(&entries, device).map_err(|e| match e {
                DevicesError::NotFound { device } => ImportError::NotRegistered {
                    device: device.to_string(),
                },
                DevicesError::Ambiguous { candidates, .. } => {
                    ImportError::SeveralRecordersAttached {
                        devices: candidates.iter().map(ToString::to_string).collect(),
                    }
                }
                other => ImportError::Environment {
                    message: other.to_string(),
                },
            })?;
            if !is_recorder(entry) {
                return Err(ImportError::NotRegistered {
                    device: entry.name(),
                });
            }
            entry
        }
        None => {
            let recorders: Vec<&DeviceEntry> =
                entries.iter().filter(|entry| is_recorder(entry)).collect();
            match recorders.as_slice() {
                [only] => *only,
                [] => {
                    // A card that looks like a recorder's and is not registered is the thing to
                    // say: registering it is what is missing.
                    let unregistered = entries.iter().find(|entry| {
                        matches!(
                            entry.state,
                            DeviceState::Unregistered {
                                suggestion: Some(_),
                                ..
                            }
                        )
                    });
                    return Err(match unregistered {
                        Some(entry) => ImportError::NotRegistered {
                            device: entry.name(),
                        },
                        None => ImportError::NoRecorderAttached,
                    });
                }
                several => {
                    return Err(ImportError::SeveralRecordersAttached {
                        devices: several.iter().map(|e| e.device.to_string()).collect(),
                    })
                }
            }
        }
    };
    target_of(table, entry)
}

/// Whether the entry is a registered recorder's card.
fn is_recorder(entry: &DeviceEntry) -> bool {
    matches!(
        &entry.state,
        DeviceState::Registered { registration }
            if matches!(registration.role, Role::Recordings { .. })
    )
}

/// The card a purged recording came from: the attached, registered recorder whose marker is
/// `origin`; the one registered recorder's card when the recording does not say. Another
/// recorder's card is not it: with none attached the answer is `NoRecorderAttached`.
fn select_origin(
    table: &DeviceTable,
    origin: Option<SourceDevice>,
) -> Result<ImportTarget, ImportError> {
    let Some(origin) = origin else {
        return select(table, None);
    };
    let entries = table.entries();
    let entry = entries.iter().find(|entry| {
        is_recorder(entry)
            && matches!(
                &entry.state,
                DeviceState::Registered { registration }
                    if SourceDevice::from(registration.id) == origin
            )
    });
    match entry {
        Some(entry) => target_of(table, entry),
        None => Err(ImportError::NoRecorderAttached),
    }
}

/// The medium of a registered recorder's `entry`, as it is looked at now.
fn target_of(table: &DeviceTable, entry: &DeviceEntry) -> Result<ImportTarget, ImportError> {
    let DeviceState::Registered { registration } = &entry.state else {
        unreachable!("is_recorder checked above");
    };
    let environment = |message: &str| ImportError::Environment {
        message: format!("{}: {message}", entry.device),
    };
    // The medium that was looked at: the import is for that one, never for what is in the
    // device by the time it gets to read.
    let diskseq = table.diskseq(&entry.device).ok_or_else(|| {
        environment("it reports no diskseq, so it cannot be told from another card")
    })?;
    let disk = table
        .disk_of(&entry.device)
        .ok_or_else(|| environment("it is no longer attached"))?;
    Ok(ImportTarget {
        device: entry.device.clone(),
        disk,
        diskseq,
        id: registration.id,
        name: registration.name.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::fake::FakeHardware;
    use crate::hardware::Mounts;
    use crate::import::control::Cancel;
    use crate::import::testing::{two_recordings, Rig};
    use crate::poller::Poller;
    use background_priority::read;
    use device_registry::Registry;
    use pretty_assertions::assert_eq;
    use recordings_protocol::Phase;
    use removable_media::{DiskSeq, Filesystem, KernelName};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;
    use usb_protocol::{DeviceId, Registration};

    const LONG: Duration = Duration::from_secs(60);

    fn start(supervisor: &ImportSupervisor<FakeHardware>) -> RecordingsResponse {
        supervisor.handle(RecordingsRequest::StartImport { device: None })
    }

    fn status(supervisor: &ImportSupervisor<FakeHardware>) -> ImportStatus {
        match supervisor.handle(RecordingsRequest::GetImportStatus) {
            RecordingsResponse::ImportStatus { status } => status,
            other => panic!("expected a status, got {other:?}"),
        }
    }

    fn running(response: RecordingsResponse) -> ImportProgress {
        match response {
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Running(progress),
            } => progress,
            other => panic!("expected the import to be running, got {other:?}"),
        }
    }

    /// Holds the import at a step of a take, the first time it gets there, until the test lets it
    /// go. (The hook stays for a resumed import, which is not held.)
    struct Gate {
        at: Step,
        take: &'static str,
        closed: AtomicBool,
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl StepHook for Gate {
        fn reached(&self, step: Step, take: &str) -> Result<(), Aborted> {
            if step == self.at && take == self.take && !self.closed.swap(true, Ordering::SeqCst) {
                self.entered.lock().unwrap().send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
            Ok(())
        }
    }

    fn gate(at: Step, take: &'static str) -> (Arc<Gate>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gate = Arc::new(Gate {
            at,
            take,
            closed: AtomicBool::new(false),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
        });
        (gate, entered_rx, release_tx)
    }

    #[test]
    fn start_answers_at_once_with_the_import_running_and_the_work_ends_in_a_finished_status() {
        let rig = Rig::new(&two_recordings());
        let supervisor = rig.supervisor();
        let progress = running(start(&supervisor));
        assert_eq!(progress.device_name, "DR-40X");
        assert_eq!(progress.device, crate::import::testing::device_id());

        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished, got {:?}", status(&supervisor));
        };
        assert_eq!(summary.takes_done, 4);
        // The status stays until the next import starts.
        assert!(matches!(status(&supervisor), ImportStatus::Finished(_)));
        assert_eq!(rig.takes_on_disk().len(), 4);
    }

    fn start_recording(
        supervisor: &ImportSupervisor<FakeHardware>,
        take: &str,
    ) -> RecordingsResponse {
        supervisor.handle(RecordingsRequest::StartImportRecording {
            device: None,
            take: take.parse().unwrap(),
        })
    }

    #[test]
    fn starting_one_recording_runs_an_import_of_that_recording_alone() {
        let rig = Rig::new(&two_recordings());
        let supervisor = rig.supervisor();
        // The status that answers the start already says what the import is of.
        let started = running(start_recording(&supervisor, "260314_0100"));
        let take = "260314_0100".parse().ok();
        assert_eq!(started.selection, take);

        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished, got {:?}", status(&supervisor));
        };
        assert_eq!((summary.takes_done, summary.takes_known), (3, 0));
        assert_eq!(summary.selection, take);
        assert_eq!(rig.takes_on_disk().len(), 3);
        assert_eq!(rig.library.projection().recordings().len(), 1);
    }

    #[test]
    fn starting_a_take_the_card_does_not_have_ends_in_a_failed_status_naming_it() {
        let rig = Rig::new(&two_recordings());
        let supervisor = rig.supervisor();
        running(start_recording(&supervisor, "260314_0101"));

        assert!(rig.control.wait_until_idle(LONG));
        assert_eq!(
            status(&supervisor),
            ImportStatus::Failed {
                error: ImportError::TakeNotOnCard {
                    take: "260314_0101".parse().unwrap()
                },
                progress: None
            }
        );
    }

    /// Holds the import at every gate it has: each stage at its own.
    struct Gates(Vec<Arc<Gate>>);

    impl StepHook for Gates {
        fn reached(&self, step: Step, take: &str) -> Result<(), Aborted> {
            self.0.iter().try_for_each(|gate| gate.reached(step, take))
        }
    }

    #[test]
    fn a_second_start_while_one_runs_is_refused_and_a_stop_drops_the_copy_that_is_not_taken() {
        let rig = Rig::new(&two_recordings());
        // The finishing stage is encoding the first take while the copying stage has copied the
        // second, which the finishing stage has not taken.
        let (finishing, finishing_entered, finishing_release) =
            gate(Step::Encoded, "260314_0098.wav");
        let (copying, copying_entered, copying_release) = gate(Step::Copied, "260314_0099.wav");
        let supervisor = rig
            .supervisor()
            .with_hook(Arc::new(Gates(vec![finishing, copying])));
        running(start(&supervisor));
        finishing_entered.recv().unwrap();
        copying_entered.recv().unwrap();

        assert_eq!(
            start(&supervisor),
            RecordingsResponse::Error {
                error: ImportError::AlreadyRunning
            }
        );
        let ImportStatus::Running(progress) = status(&supervisor) else {
            panic!("expected Running");
        };
        assert_eq!(progress.takes_done, 0);
        assert_eq!(progress.finishing.unwrap().name, "260314_0098.wav");

        // A stop is a request: the import is still running until it sees it.
        assert!(status_is_running(
            &supervisor.handle(RecordingsRequest::StopImport)
        ));
        finishing_release.send(()).unwrap();
        copying_release.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Stopped(progress) = status(&supervisor) else {
            panic!("expected Stopped, got {:?}", status(&supervisor));
        };
        // The take that was being finished is finished, not dropped; the copy that nobody had
        // taken is dropped, and the next is not begun.
        assert_eq!(progress.takes_done, 1);
        assert_eq!(rig.library.projection().takes(None).len(), 1);
        assert_eq!(rig.takes_on_disk().len(), 1);
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new());

        // A new import resumes where it stopped.
        running(start(&supervisor));
        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished");
        };
        assert_eq!((summary.takes_done, summary.takes_known), (3, 1));
    }

    #[test]
    fn a_copy_waiting_to_be_taken_stays_the_take_being_copied_and_the_finished_one_the_finishing() {
        let rig = Rig::new(&two_recordings());
        // The finishing stage is held in the encode of the first take; the copying stage has
        // staged the second and waits for the finishing stage to take it.
        let (finishing, finishing_entered, finishing_release) =
            gate(Step::Encoded, "260314_0098.wav");
        let (copying, copying_entered, copying_release) = gate(Step::Staged, "260314_0099.wav");
        let supervisor = rig
            .supervisor()
            .with_hook(Arc::new(Gates(vec![finishing, copying])));
        running(start(&supervisor));
        finishing_entered.recv().unwrap();
        copying_entered.recv().unwrap();

        // Whether the copying stage is before or in the hand-over, the board says the same.
        let check = |supervisor: &ImportSupervisor<FakeHardware>| {
            let ImportStatus::Running(progress) = status(supervisor) else {
                panic!("expected Running");
            };
            let current = progress.current.expect("the staged copy is still current");
            assert_eq!(current.name, "260314_0099.wav");
            let total = current.bytes.expect("the length of the card file");
            assert_eq!(current.phase, Phase::Copying { done: total, total });
            assert_eq!(progress.finishing.unwrap().name, "260314_0098.wav");
        };
        check(&supervisor);
        copying_release.send(()).unwrap();
        check(&supervisor);

        finishing_release.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished");
        };
        assert_eq!(summary.takes_done, 4);
    }

    /// An import that has the first take in the encoder (its gate closed) and the second copied
    /// or staged; the card is then unplugged or a stop is asked for, which the test does through
    /// `interrupt`.
    fn interrupted_during_an_encode(
        interrupt: impl FnOnce(&Rig, &ImportSupervisor<FakeHardware>),
    ) -> (Rig, ImportStatus) {
        let rig = Rig::new(&two_recordings());
        let (gate, entered, release) = gate(Step::Encoded, "260314_0098.wav");
        let supervisor = rig.supervisor().with_hook(gate);
        running(start(&supervisor));
        entered.recv().unwrap();

        interrupt(&rig, &supervisor);
        // The card was given back while the encode was held.
        let disk = KernelName::new("sda").unwrap();
        assert!(!rig.control.is_reading(&disk));
        assert!(
            rig.control.is_running(),
            "the finishing stage is still at work"
        );
        assert_eq!(
            rig.admin_log().last().map(String::as_str),
            Some("unmount sda1")
        );

        release.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        let result = status(&supervisor);
        (rig, result)
    }

    #[test]
    fn a_card_pulled_during_an_encode_is_given_back_at_once_and_that_take_is_finished() {
        let (rig, result) = interrupted_during_an_encode(|rig, _| {
            rig.mounts.hardware().unplug("sda");
            // The wait is for the card, not for the encode: it ends with the encode still held.
            assert!(rig.control.cancel_and_wait(
                &KernelName::new("sda").unwrap(),
                Cancel::CardRemoved,
                LONG
            ));
        });
        let ImportStatus::Failed { error, progress } = result else {
            panic!("expected Failed, got {result:?}");
        };
        assert_eq!(error, ImportError::CardRemoved);
        assert_eq!(progress.unwrap().takes_done, 1);
        // The take that was encoded is stored and stated; the copy behind it is swept.
        assert_eq!(rig.library.projection().takes(None).len(), 1);
        assert_eq!(rig.takes_on_disk().len(), 1);
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    }

    #[test]
    fn the_card_is_given_back_once_the_last_take_is_copied_and_pulling_it_then_changes_nothing() {
        let rig = Rig::new(&two_recordings());
        // The finishing stage is held in the encode of the second to last take; the copying
        // stage then copies the last one, and has nothing more to read from the card.
        let (gate, entered, release) = gate(Step::Encoded, "260314_0100.wav");
        let supervisor = rig.supervisor().with_hook(gate);
        running(start(&supervisor));
        entered.recv().unwrap();
        let sda = KernelName::new("sda").unwrap();
        assert!(rig.control.wait_until_given_back(&sda, LONG));
        assert!(!rig.control.is_reading(&sda));
        assert!(rig.control.is_running());

        // The card was given back before the last take was handed over: pulling it is for
        // the poll thread to deal with, and the import is not asked to stop.
        rig.mounts.hardware().unplug("sda");
        assert!(rig.control.cancel_and_wait(&sda, Cancel::CardRemoved, LONG));
        assert_eq!(rig.control.cancelled(), None);

        release.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished, got {:?}", status(&supervisor));
        };
        assert_eq!(summary.takes_done, 4);
        assert_eq!(rig.takes_on_disk().len(), 4);
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    }

    #[test]
    fn a_stop_during_an_encode_finishes_that_take_and_drops_the_copy_behind_it() {
        let (rig, result) = interrupted_during_an_encode(|rig, supervisor| {
            assert!(status_is_running(
                &supervisor.handle(RecordingsRequest::StopImport)
            ));
            // The stop was first: it stays the reason. The wait is for the card.
            assert!(rig.control.cancel_and_wait(
                &KernelName::new("sda").unwrap(),
                Cancel::CardRemoved,
                LONG
            ));
        });
        let ImportStatus::Stopped(progress) = result else {
            panic!("expected Stopped, got {result:?}");
        };
        assert_eq!(progress.takes_done, 1);
        // The copy that was dropped is no longer reported as the take being copied.
        assert_eq!(progress.current, None);
        assert_eq!(rig.library.projection().takes(None).len(), 1);
        assert_eq!(rig.takes_on_disk().len(), 1);
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    }

    #[test]
    fn a_stop_between_the_end_of_a_copy_and_its_hand_over_leaves_no_current_take() {
        let rig = Rig::new(&two_recordings());
        // The copying stage has staged 0099 and is held before it hands it over; the stop comes
        // then, and is seen at the check after the copy, not in the hand-over.
        let (copying, entered, release) = gate(Step::Staged, "260314_0099.wav");
        let supervisor = rig.supervisor().with_hook(copying);
        running(start(&supervisor));
        entered.recv().unwrap();
        assert!(status_is_running(
            &supervisor.handle(RecordingsRequest::StopImport)
        ));
        release.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Stopped(progress) = status(&supervisor) else {
            panic!("expected Stopped, got {:?}", status(&supervisor));
        };
        assert_eq!(progress.current, None);
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    }

    fn status_is_running(response: &RecordingsResponse) -> bool {
        matches!(
            response,
            RecordingsResponse::ImportStatus {
                status: ImportStatus::Running(_)
            }
        )
    }

    /// Reads the thread's priorities from the kernel, at every step.
    #[derive(Default)]
    struct ReadPriority(Mutex<Vec<(String, i32, Option<i64>)>>);

    impl StepHook for ReadPriority {
        fn reached(&self, _: Step, _: &str) -> Result<(), Aborted> {
            self.0.lock().unwrap().push((
                std::thread::current().name().unwrap_or("").to_string(),
                read::nice(),
                read::ioprio(),
            ));
            Ok(())
        }
    }

    #[test]
    fn the_import_runs_at_nice_19_and_the_idle_io_class_and_the_caller_does_not() {
        let rig = Rig::new(&two_recordings());
        let reader = Arc::new(ReadPriority::default());
        let supervisor = rig.supervisor().with_hook(reader.clone());
        let mine = (read::nice(), read::ioprio());
        running(start(&supervisor));
        assert!(rig.control.wait_until_idle(LONG));

        let seen = reader.0.lock().unwrap();
        assert!(!seen.is_empty());
        // Both stages: the copying stage inherits what the import thread lowered.
        let mut threads: Vec<&str> = seen.iter().map(|(thread, _, _)| thread.as_str()).collect();
        threads.sort();
        threads.dedup();
        assert_eq!(threads, ["usb-import", "usb-import-copy"]);
        for (thread, nice, ioprio) in seen.iter() {
            assert!(
                thread == "usb-import" || thread == "usb-import-copy",
                "{thread}"
            );
            assert_eq!(*nice, 19, "{thread}");
            if let Some(ioprio) = ioprio {
                assert_eq!(*ioprio, read::IDLE);
            }
        }
        assert_eq!(
            (read::nice(), read::ioprio()),
            mine,
            "only the import thread is lowered"
        );
    }

    static LOWERED_ON: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn record_the_thread() {
        LOWERED_ON
            .lock()
            .unwrap()
            .push(std::thread::current().name().unwrap_or("").to_string());
    }

    #[test]
    fn the_priority_is_lowered_by_the_import_thread_before_it_works() {
        let rig = Rig::new(&two_recordings());
        let supervisor = rig.supervisor().with_priority(record_the_thread);
        running(start(&supervisor));
        assert!(rig.control.wait_until_idle(LONG));
        assert_eq!(*LOWERED_ON.lock().unwrap(), ["usb-import"]);
    }

    /// Holds the import thread, the first time it copies the second file, until it is told to
    /// stop.
    struct WaitForCancel {
        control: Arc<ImportControl>,
        entered: Mutex<mpsc::Sender<()>>,
        waited: AtomicBool,
    }

    impl StepHook for WaitForCancel {
        fn reached(&self, step: Step, take: &str) -> Result<(), Aborted> {
            if step == Step::Copied
                && take == "260314_0099.wav"
                && !self.waited.swap(true, Ordering::SeqCst)
            {
                self.entered.lock().unwrap().send(()).unwrap();
                assert!(self.control.wait_cancelled(LONG).is_some());
            }
            Ok(())
        }
    }

    #[test]
    fn a_card_taken_out_is_waited_for_by_the_poller_before_it_looks_at_the_reader_again() {
        let rig = Rig::new(&two_recordings());
        let (entered_tx, entered) = mpsc::channel();
        let supervisor = rig.supervisor().with_hook(Arc::new(WaitForCancel {
            control: Arc::clone(&rig.control),
            entered: Mutex::new(entered_tx),
            waited: AtomicBool::new(false),
        }));
        let mut poller = Poller::new(
            Arc::clone(&rig.mounts),
            rig.table.clone(),
            Duration::from_secs(2),
        )
        .with_control(Arc::clone(&rig.control));
        poller.tick(Duration::ZERO);

        running(start(&supervisor));
        entered.recv().unwrap();
        rig.mounts.hardware().unplug("sda");
        // This waits for the import to give the card back, which it does when it sees the stop.
        poller.tick(Duration::from_secs(2));

        assert!(
            !rig.control.is_reading(&KernelName::new("sda").unwrap()),
            "the card was given back"
        );
        // The status is final once the import has ended, which is a moment after the card.
        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Failed { error, progress } = status(&supervisor) else {
            panic!("expected Failed, got {:?}", status(&supervisor));
        };
        assert_eq!(error, ImportError::CardRemoved);
        assert_eq!(progress.unwrap().takes_done, 1);
        assert_eq!(
            rig.admin_log().last().map(String::as_str),
            Some("unmount sda1")
        );
        assert_eq!(rig.table.entries(), vec![]);
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new());

        // There is no restart by itself: the status says what happened until someone asks again.
        assert!(matches!(status(&supervisor), ImportStatus::Failed { .. }));
        rig.mounts.hardware().plug(
            "sda",
            "sda1",
            Some("DR-40X"),
            Filesystem::Exfat,
            rig.card.path(),
        );
        poller.tick(Duration::from_secs(4));
        assert_eq!(
            rig.table.entries().len(),
            1,
            "the reinserted card is identified"
        );
        running(start(&supervisor));
        assert!(rig.control.wait_until_idle(LONG));
        // The first take was complete; the others are copied now (the hook only held the first
        // attempt at the second).
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished, got {:?}", status(&supervisor));
        };
        assert_eq!((summary.takes_done, summary.takes_known), (3, 1));
    }

    // ---- the restore of a purged recording is a job

    use crate::import::testing::{parts_of, purge, recording_id, state_of};
    use library_ipc_protocol::RecordingState;

    /// Import the whole card and purge its first recording: the one a restore brings back.
    fn rig_with_a_purged_recording() -> (Rig, ImportSupervisor<FakeHardware>, RecordingId) {
        let rig = Rig::new(&two_recordings());
        let supervisor = rig.supervisor();
        running(start(&supervisor));
        assert!(rig.control.wait_until_idle(LONG));
        let id = recording_id(&rig, "260314_0098.wav");
        purge(&rig, id);
        (rig, supervisor, id)
    }

    /// The restore of `id` from the recorder the rig's card is.
    fn restore(supervisor: &ImportSupervisor<FakeHardware>, id: RecordingId) -> RecordingsResponse {
        supervisor.restore(
            id,
            Some(SourceDevice::from(crate::import::testing::device_id())),
            Some("DR-40X".to_string()),
        )
    }

    fn refused(error: BinError) -> RecordingsResponse {
        RecordingsResponse::BinRefused { error }
    }

    #[test]
    fn restoring_a_purged_recording_starts_a_job_that_the_import_status_follows() {
        let (rig, supervisor, id) = rig_with_a_purged_recording();
        let parts = parts_of(&rig, id);
        let progress = running(restore(&supervisor, id));
        assert_eq!(progress.restoring, Some(id));
        assert_eq!(progress.device_name, "DR-40X");
        // The status that answers the start already says what the job is of.
        assert_eq!(ImportStatus::Running(progress).restoring(), Some(id));

        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished, got {:?}", status(&supervisor));
        };
        assert_eq!((summary.takes_done, summary.restoring), (3, Some(id)));
        assert_eq!(state_of(&rig, id), RecordingState::Active);
        assert_eq!(parts_of(&rig, id), parts);
        assert_eq!(rig.takes_on_disk().len(), 4);
        // The slot is free again: the next job may start.
        assert!(rig.slot.claim(Job::Render).is_ok());
    }

    #[test]
    fn a_restore_without_its_card_is_refused_naming_the_recorder_and_starts_nothing() {
        let (rig, _, id) = rig_with_a_purged_recording();
        // A node that sees no card at all.
        let blind = ImportSupervisor::new(
            Arc::clone(&rig.importer),
            DeviceTable::default(),
            Arc::clone(&rig.control),
            Arc::clone(&rig.slot),
        );
        let writes = rig.library.writes().len();
        assert_eq!(
            restore(&blind, id),
            refused(BinError::PurgedNeedsCard {
                id,
                device_name: Some("DR-40X".into())
            })
        );
        assert_eq!(status(&blind), ImportStatus::Idle);
        assert!(!rig.control.is_running());
        assert!(rig.slot.claim(Job::Render).is_ok(), "the slot was not kept");
        assert_eq!(rig.library.writes().len(), writes);
        assert_eq!(state_of(&rig, id), RecordingState::Purged);
    }

    #[test]
    fn another_recorders_card_is_not_the_card_a_recording_came_from() {
        let (rig, supervisor, id) = rig_with_a_purged_recording();
        let elsewhere = SourceDevice::new(uuid::Uuid::from_u128(9));
        assert_eq!(
            supervisor.restore(id, Some(elsewhere), Some("Stage".into())),
            refused(BinError::PurgedNeedsCard {
                id,
                device_name: Some("Stage".into())
            })
        );
        assert!(!rig.control.is_running());
        assert_eq!(state_of(&rig, id), RecordingState::Purged);
    }

    #[test]
    fn a_restore_while_an_import_runs_is_refused_and_the_import_is_untouched() {
        let rig = Rig::new(&two_recordings());
        let (hold, held, go) = gate(Step::Encoded, "260314_0098.wav");
        let supervisor = rig.supervisor().with_hook(hold);
        running(start(&supervisor));
        held.recv().unwrap();

        let id = RecordingId::new(uuid::Uuid::from_u128(7));
        assert_eq!(restore(&supervisor, id), refused(BinError::JobRunning));
        let ImportStatus::Running(progress) = status(&supervisor) else {
            panic!("expected the import to run on");
        };
        assert_eq!(progress.restoring, None);
        go.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        let ImportStatus::Finished(summary) = status(&supervisor) else {
            panic!("expected Finished, got {:?}", status(&supervisor));
        };
        assert_eq!((summary.takes_done, summary.restoring), (4, None));
    }

    #[test]
    fn a_restore_while_a_restore_runs_is_refused_and_nothing_else_starts() {
        let (rig, _, id) = rig_with_a_purged_recording();
        let (hold, held, go) = gate(Step::Encoded, "260314_0098.wav");
        let supervisor = rig.supervisor().with_hook(hold);
        running(restore(&supervisor, id));
        held.recv().unwrap();

        assert_eq!(restore(&supervisor, id), refused(BinError::JobRunning));
        assert_eq!(
            start(&supervisor),
            RecordingsResponse::Error {
                error: ImportError::AlreadyRunning
            }
        );
        let ImportStatus::Running(progress) = status(&supervisor) else {
            panic!("expected the first restore to run on");
        };
        assert_eq!(progress.restoring, Some(id));
        go.send(()).unwrap();
        assert!(rig.control.wait_until_idle(LONG));
        assert_eq!(state_of(&rig, id), RecordingState::Active);
    }

    #[test]
    fn a_restore_while_a_render_runs_is_refused_and_writes_nothing() {
        let (rig, supervisor, id) = rig_with_a_purged_recording();
        let render = rig.slot.claim(Job::Render).unwrap();
        let writes = rig.library.writes().len();
        assert_eq!(restore(&supervisor, id), refused(BinError::JobRunning));
        assert_eq!(rig.library.writes().len(), writes);
        assert!(!rig.control.is_running(), "no import was begun");
        drop(render);
        // Once the render has ended the restore runs.
        running(restore(&supervisor, id));
        assert!(rig.control.wait_until_idle(LONG));
        assert_eq!(state_of(&rig, id), RecordingState::Active);
    }

    #[test]
    fn the_handlers_route_a_purged_restore_to_the_import_job_and_a_binned_one_to_the_bin() {
        use crate::bin::RecordingBin;
        use crate::handlers::RecordingsHandlers;
        use crate::metadata::MetadataWriter;
        use crate::render::worker::RenderSupervisor;
        let (rig, supervisor, id) = rig_with_a_purged_recording();
        let handlers = RecordingsHandlers {
            adopts: rig.adopts(),
            imports: supervisor,
            metadata: MetadataWriter::new(rig.library.clone(), rig.covers()),
            bin: RecordingBin::new(rig.library.clone(), rig.layout(), Arc::clone(&rig.slot)),
            renders: RenderSupervisor::new(
                Arc::new(crate::render::RenderJob::new(
                    rig.library.clone(),
                    rig.layout(),
                    rig.covers(),
                    crate::render::testing::quiet(),
                )),
                Arc::clone(&rig.slot),
            ),
        };
        let RecordingsResponse::ImportStatus {
            status: ImportStatus::Running(progress),
        } = handlers.handle(RecordingsRequest::Restore { id })
        else {
            panic!("expected the restore to run as an import");
        };
        assert_eq!(progress.restoring, Some(id));
        assert!(rig.control.wait_until_idle(LONG));
        assert_eq!(state_of(&rig, id), RecordingState::Active);

        // The other recording is binned and restored by facts alone, with no job.
        let lone = recording_id(&rig, "260314_0102.wav");
        crate::import::testing::state_fact(&rig, lone, music_facts::Lifecycle::Binned);
        assert_eq!(
            handlers.handle(RecordingsRequest::Restore { id: lone }),
            RecordingsResponse::Restored { id: lone }
        );
        assert!(!rig.control.is_running());
    }

    /// Two registered recorders' cards, in readers `sda` and `sdb`, and a third that is not.
    struct Cards {
        table: DeviceTable,
        _keep: Vec<tempfile::TempDir>,
    }

    fn card(marker: Option<DeviceId>) -> tempfile::TempDir {
        let card = tempfile::tempdir().unwrap();
        std::fs::create_dir(card.path().join("MUSIC")).unwrap();
        if let Some(id) = marker {
            device_registry::write_marker(card.path(), id).unwrap();
        }
        card
    }

    fn registration(id: DeviceId, name: &str) -> Registration {
        Registration {
            id,
            name: name.parse().unwrap(),
            role: Role::recordings(usb_protocol::dr40x()),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        }
    }

    fn cards(registered: &[(&str, &str, &str)], unregistered: &[(&str, &str)]) -> Cards {
        let mounts = Arc::new(Mounts::new(FakeHardware::default()));
        let table = DeviceTable::default();
        let mut registry = Registry::default();
        let mut keep = Vec::new();
        for (n, (disk, partition, name)) in registered.iter().enumerate() {
            let id = DeviceId::new(uuid::Uuid::from_u128(n as u128 + 1));
            let dir = card(Some(id));
            mounts.hardware().plug(
                disk,
                partition,
                Some("DR-40X"),
                Filesystem::Exfat,
                dir.path(),
            );
            registry = registry.with(registration(id, name));
            keep.push(dir);
        }
        for (disk, partition) in unregistered {
            let dir = card(None);
            mounts.hardware().plug(
                disk,
                partition,
                Some("DR-40X"),
                Filesystem::Exfat,
                dir.path(),
            );
            keep.push(dir);
        }
        table.set_registry(registry);
        Poller::new(Arc::clone(&mounts), table.clone(), Duration::from_secs(2))
            .tick(Duration::ZERO);
        Cards { table, _keep: keep }
    }

    fn reference(text: &str) -> DeviceRef {
        text.parse().unwrap()
    }

    #[test]
    fn with_several_recorders_attached_one_must_be_named_and_a_kernel_name_is_enough() {
        let cards = cards(&[("sda", "sda1", "Booth"), ("sdb", "sdb1", "Stage")], &[]);
        assert_eq!(
            select(&cards.table, None).unwrap_err(),
            ImportError::SeveralRecordersAttached {
                devices: vec!["sda1".into(), "sdb1".into()]
            }
        );
        // Both are labelled DR-40X: the label does not tell them apart, the kernel name does.
        assert_eq!(
            select(&cards.table, Some(&reference("DR-40X"))).unwrap_err(),
            ImportError::SeveralRecordersAttached {
                devices: vec!["sda1".into(), "sdb1".into()]
            }
        );
        let target = select(&cards.table, Some(&reference("sdb1"))).unwrap();
        assert_eq!(target.device.as_str(), "sdb1");
        assert_eq!(target.disk.as_str(), "sdb");
        assert_eq!(target.name, "Stage");
        assert_eq!(target.diskseq, DiskSeq::new(1));
        assert_eq!(
            target.id,
            DeviceId::new(uuid::Uuid::from_u128(2)),
            "the id its marker carries"
        );
    }

    #[test]
    fn the_one_registered_recorder_is_chosen_without_naming_it_and_a_stranger_is_not() {
        let cards = cards(&[("sda", "sda1", "Booth")], &[("sdb", "sdb1")]);
        let target = select(&cards.table, None).unwrap();
        assert_eq!(target.device.as_str(), "sda1");
        assert_eq!(target.name, "Booth");
        // The card nobody registered is named, and registering it is the cure.
        assert_eq!(
            select(&cards.table, Some(&reference("sdb1"))).unwrap_err(),
            ImportError::NotRegistered {
                device: "DR-40X".into()
            }
        );
        assert_eq!(
            select(&cards.table, Some(&reference("nothing"))).unwrap_err(),
            ImportError::NotRegistered {
                device: "nothing".into()
            }
        );
    }

    #[test]
    fn nothing_attached_and_only_a_stranger_attached_are_told_apart() {
        let none = cards(&[], &[]);
        assert_eq!(
            select(&none.table, None).unwrap_err(),
            ImportError::NoRecorderAttached
        );
        let stranger = cards(&[], &[("sda", "sda1")]);
        assert_eq!(
            select(&stranger.table, None).unwrap_err(),
            ImportError::NotRegistered {
                device: "DR-40X".into()
            }
        );
    }
}

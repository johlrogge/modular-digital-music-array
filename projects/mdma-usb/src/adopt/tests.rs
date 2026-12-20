//! Adopting capture sessions, against the fake library, a take store in a temp dir and a spool
//! the tests fill with sessions as mdma-capture leaves them.

use super::worker::AdoptSupervisor;
use super::{Adopter, Failure, Prepared, CAPTURE_PROFILE};
use crate::exclusion::{Job, JobSlot};
use crate::import::library::fake::FakeLibrary;
use crate::import::testing::{roomy_store, sine_wav};
use crate::import::worker::StepHook;
use crate::import::{Aborted, Step};
use crate::register::Mint;
use capture_protocol::{ClockVerdict, SessionId, StopReason};
use capture_session::{CaptureManifest, MANIFEST_FILE};
use chrono::{DateTime, NaiveDateTime, Utc};
use music_primitives::RecordingId;
use pretty_assertions::assert_eq;
use recordings_facts::{RecordedReading, RecorderTime, SourceDevice, TakeLayout};
use recordings_protocol::{AdoptError, PendingCapture, PendingState, RecordingsResponse};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use usb_protocol::DeviceId;
use uuid::Uuid;
use wav_parts::{PartCap, PartInfo, PcmFormat, SessionManifest, SessionState};

const TASCAM: &str = "alsa_input.usb-TASCAM_DR-40X.analog-stereo";
const FIRST_SESSION: &str = "20261205T101500Z";

/// Ids that count up, so that two inputs get two devices and the same run mints the same ids.
#[derive(Default)]
struct CountingMint {
    devices: AtomicU64,
    recordings: AtomicU64,
}

impl Mint for CountingMint {
    fn device_id(&self) -> DeviceId {
        let n = self.devices.fetch_add(1, Ordering::SeqCst);
        DeviceId::new(Uuid::from_u128(0xCA0_0000 + u128::from(n)))
    }

    fn recording_id(&self) -> RecordingId {
        let n = self.recordings.fetch_add(1, Ordering::SeqCst);
        RecordingId::new(Uuid::from_u128(0x5EC_0000 + u128::from(n)))
    }

    fn now(&self) -> DateTime<Utc> {
        "2026-12-05T12:00:00Z".parse().unwrap()
    }
}

fn first_device() -> SourceDevice {
    SourceDevice::new(Uuid::from_u128(0xCA0_0000))
}

/// Stops the run at a step of a part, as a crash would.
struct AbortAt {
    step: Step,
    name: String,
}

impl StepHook for AbortAt {
    fn reached(&self, step: Step, name: &str) -> Result<(), Aborted> {
        if step == self.step && name == self.name {
            Err(Aborted)
        } else {
            Ok(())
        }
    }
}

struct Rig {
    dir: tempfile::TempDir,
    library: Arc<FakeLibrary>,
    mint: Arc<CountingMint>,
    slot: Arc<JobSlot>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("spool")).unwrap();
        Self {
            dir,
            library: Arc::new(FakeLibrary::new()),
            mint: Arc::default(),
            slot: Arc::default(),
        }
    }

    fn spool(&self) -> PathBuf {
        self.dir.path().join("spool")
    }

    fn layout(&self) -> TakeLayout {
        TakeLayout::new(self.dir.path().join("recordings"))
    }

    fn adopter(&self) -> Adopter {
        Adopter::new(
            self.spool(),
            self.dir.path().join("metadata/capture/inputs.json"),
            roomy_store(self.dir.path().join("recordings"), None),
            self.library.clone(),
            self.mint.clone(),
        )
    }

    fn crashing_at(&self, step: Step, name: &str) -> Adopter {
        self.adopter().with_hook(Arc::new(AbortAt {
            step,
            name: name.to_string(),
        }))
    }

    fn supervisor(&self, adopter: Adopter) -> AdoptSupervisor {
        AdoptSupervisor::new(Arc::new(adopter), Arc::clone(&self.slot))
    }

    /// A session as mdma-capture leaves it: parts named `<id>_000n.wav` of the given frames
    /// (the seed makes each tone unlike the others) and a manifest in `state`.
    fn session(&self, id: &str, state: SessionState, device: &str, parts: &[(u32, u32)]) {
        let dir = self.spool().join(id);
        fs::create_dir_all(&dir).unwrap();
        let mut infos = Vec::new();
        let mut start = 0u64;
        for (n, (frames, seed)) in parts.iter().enumerate() {
            let name = format!("{id}_{:04}.wav", n + 1);
            fs::write(dir.join(&name), sine_wav(*frames, *seed)).unwrap();
            infos.push(PartInfo {
                name,
                start_frame: start,
                frames: u64::from(*frames),
                data_bytes: u64::from(*frames) * 6,
            });
            start += u64::from(*frames);
        }
        let manifest = CaptureManifest {
            session: SessionManifest {
                format: PcmFormat::new(96_000, 2, 24).unwrap(),
                cap: PartCap::default(),
                parts: infos,
                state,
                started_at: Some("2026-12-05T10:15:00Z".parse().unwrap()),
            },
            device: device.parse().unwrap(),
            end: (state == SessionState::Finished).then_some(StopReason::Requested),
            dropped_frames: 0,
            first_drop_frame: None,
            clips: 0,
            clock: ClockVerdict::BitExact {
                driver: device.to_string(),
            },
            ever_not_exact: false,
        };
        manifest.write(&dir.join(MANIFEST_FILE)).unwrap();
    }

    fn two_parts(&self) {
        self.session(
            FIRST_SESSION,
            SessionState::Finished,
            TASCAM,
            &[(4_800, 1), (2_400, 2)],
        );
    }

    fn in_spool(&self, id: &str) -> bool {
        self.spool().join(id).exists()
    }

    fn takes_on_disk(&self) -> usize {
        fs::read_dir(self.layout().takes()).unwrap().count()
    }
}

fn session(id: &str) -> SessionId {
    id.parse().unwrap()
}

fn pending(adopter: &Adopter, id: &str) -> Box<super::Pending> {
    match adopter.prepare(&session(id)) {
        Ok(Prepared::Pending(pending)) => pending,
        Ok(Prepared::Adopted(recording)) => panic!("adopted already as {recording}"),
        Err(error) => panic!("not ready: {error}"),
    }
}

fn run(adopter: &Adopter, id: &str) -> Result<RecordingId, Failure> {
    adopter.run(&pending(adopter, id))
}

fn aborted(result: Result<RecordingId, Failure>) {
    assert!(matches!(result, Err(Failure::Aborted)), "{result:?}");
}

#[test]
fn a_finished_session_of_two_parts_is_one_recording_with_its_facts_and_the_spool_is_cleared() {
    let rig = Rig::new();
    rig.two_parts();
    let adopter = rig.adopter();

    let id = run(&adopter, FIRST_SESSION).unwrap();

    let projection = rig.library.projection();
    let recordings = projection.recordings();
    assert_eq!(recordings.len(), 1);
    let recording = &recordings[0];
    assert_eq!(recording.id, id);
    // The parts, in manifest order, each by the name it had in the spool.
    let names: Vec<_> = recording
        .parts
        .iter()
        .map(|part| part.original_name.clone().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            format!("{FIRST_SESSION}_0001.wav"),
            format!("{FIRST_SESSION}_0002.wav")
        ]
    );
    let origin = recording.origin.clone().unwrap();
    assert_eq!(origin.device, first_device());
    assert_eq!(origin.device_name, TASCAM);
    assert_eq!(origin.profile, CAPTURE_PROFILE);
    assert!(!origin.continuation_missing);
    assert_eq!(
        recording.recorded,
        Some(RecordedReading::At(RecorderTime::new(
            NaiveDateTime::parse_from_str("2026-12-05 10:15:00", "%Y-%m-%d %H:%M:%S").unwrap()
        )))
    );
    // Verified FLAC takes of the audio, a take per part, each imported from the input's device.
    for part in &recording.parts {
        assert_eq!(part.stored, Some(recordings_facts::StoredAs::Flac));
        assert_eq!(part.format.unwrap().sample_rate, 96_000);
    }
    let rows = projection.takes(Some(&first_device()));
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.imports.len() == 1));
    assert_eq!(rig.takes_on_disk(), 2);
    assert_eq!(projection.unreadable(), 0);

    // The facts, batch by batch: each take, then the recording last.
    let writes: Vec<_> = rig
        .library
        .writes()
        .into_iter()
        .map(|w| (w.entity.split(':').next().unwrap().to_string(), w.keys))
        .collect();
    let take = vec![
        "recordings.take".to_string(),
        "recordings.imported".to_string(),
    ];
    assert_eq!(
        writes,
        [
            ("sha256".to_string(), take.clone()),
            ("sha256".to_string(), take),
            (
                "recording".to_string(),
                vec![
                    "recordings.parts".to_string(),
                    "recordings.origin".to_string(),
                    "recordings.recorded".to_string()
                ]
            )
        ]
    );

    // Everything the spool held of it is gone, and no staging is left.
    assert!(!rig.in_spool(FIRST_SESSION));
    assert_eq!(fs::read_dir(rig.layout().staging()).unwrap().count(), 0);
}

#[test]
fn a_session_that_is_still_recording_is_refused_and_nothing_is_touched() {
    let rig = Rig::new();
    rig.session(
        FIRST_SESSION,
        SessionState::Recording,
        TASCAM,
        &[(4_800, 1)],
    );
    let adopter = rig.adopter();
    assert!(matches!(
        adopter.prepare(&session(FIRST_SESSION)),
        Err(AdoptError::StillRecording { .. })
    ));
    assert!(matches!(
        adopter.prepare(&session("20990101T000000Z")),
        Err(AdoptError::NotFound { .. })
    ));
    assert_eq!(rig.library.writes(), vec![]);
    assert!(rig.in_spool(FIRST_SESSION));
}

#[test]
fn an_interrupted_session_is_adopted_like_a_finished_one() {
    let rig = Rig::new();
    rig.session(
        FIRST_SESSION,
        SessionState::Interrupted,
        TASCAM,
        &[(4_800, 1), (2_400, 2)],
    );
    let id = run(&rig.adopter(), FIRST_SESSION).unwrap();
    let recording = rig.library.projection().recording(&id).unwrap();
    assert_eq!(recording.parts.len(), 2);
    assert!(!rig.in_spool(FIRST_SESSION));
}

#[test]
fn a_crash_between_the_take_store_and_its_facts_leaves_the_spool_and_a_retry_makes_one_recording() {
    let rig = Rig::new();
    rig.two_parts();
    // The second part's take is in `takes/`, and nothing is stated of it.
    let second = format!("{FIRST_SESSION}_0002.wav");
    aborted(run(&rig.crashing_at(Step::Stored, &second), FIRST_SESSION));
    assert!(rig.in_spool(FIRST_SESSION), "the spool is intact");
    assert_eq!(rig.library.projection().recordings(), vec![]);
    assert_eq!(rig.library.projection().takes(None).len(), 1);
    assert_eq!(rig.takes_on_disk(), 2);

    // The service starts again, and the retry finishes the job.
    let id = run(&rig.adopter(), FIRST_SESSION).unwrap();
    let projection = rig.library.projection();
    assert_eq!(projection.recordings().len(), 1);
    assert_eq!(projection.recording(&id).unwrap().parts.len(), 2);
    let rows = projection.takes(None);
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter().all(|row| row.imports.len() == 1),
        "no take is imported twice"
    );
    assert_eq!(rig.takes_on_disk(), 2);
    assert!(!rig.in_spool(FIRST_SESSION));
}

#[test]
fn a_crash_after_a_take_is_stated_does_not_state_it_again() {
    let rig = Rig::new();
    rig.two_parts();
    let first = format!("{FIRST_SESSION}_0001.wav");
    aborted(run(
        &rig.crashing_at(Step::TakeFactsWritten, &first),
        FIRST_SESSION,
    ));
    assert_eq!(rig.library.writes().len(), 1);

    run(&rig.adopter(), FIRST_SESSION).unwrap();
    // The first take is not stated a second time: one write for it, one for the second take,
    // one for the recording.
    assert_eq!(rig.library.writes().len(), 3);
    assert_eq!(rig.library.projection().recordings().len(), 1);
}

#[test]
fn a_crash_after_the_recording_is_stated_is_already_adopted_and_clears_the_spool() {
    let rig = Rig::new();
    rig.two_parts();
    aborted(run(
        &rig.crashing_at(Step::RecordingFactsWritten, FIRST_SESSION),
        FIRST_SESSION,
    ));
    let recording = rig.library.projection().recordings()[0].id;
    assert!(rig.in_spool(FIRST_SESSION));
    let writes = rig.library.writes().len();

    let supervisor = rig.supervisor(rig.adopter());
    let already = RecordingsResponse::AdoptRefused {
        error: AdoptError::AlreadyAdopted {
            session: session(FIRST_SESSION),
            recording,
        },
    };
    assert_eq!(supervisor.handle(session(FIRST_SESSION)), already);
    // The answer cleared what the crash left, and wrote nothing.
    assert!(!rig.in_spool(FIRST_SESSION));
    assert_eq!(rig.library.writes().len(), writes);
    assert_eq!(rig.library.projection().recordings().len(), 1);
    // Nothing is left to adopt.
    assert_eq!(
        supervisor.handle(session(FIRST_SESSION)),
        RecordingsResponse::AdoptRefused {
            error: AdoptError::NotFound {
                session: session(FIRST_SESSION)
            }
        }
    );
}

#[test]
fn a_session_with_some_of_its_parts_deleted_is_adopted_already_and_the_rest_is_cleared() {
    // The crash came during the deletion: the recording is stated and part of the spool is gone.
    let rig = Rig::new();
    rig.two_parts();
    aborted(run(
        &rig.crashing_at(Step::RecordingFactsWritten, FIRST_SESSION),
        FIRST_SESSION,
    ));
    fs::remove_file(
        rig.spool()
            .join(FIRST_SESSION)
            .join(format!("{FIRST_SESSION}_0001.wav")),
    )
    .unwrap();
    assert!(matches!(
        rig.adopter().prepare(&session(FIRST_SESSION)),
        Ok(Prepared::Adopted(_))
    ));
    assert!(!rig.in_spool(FIRST_SESSION));
}

#[test]
fn a_file_nobody_adopted_survives_and_the_session_is_adopted_without_its_manifest() {
    let rig = Rig::new();
    rig.two_parts();
    let dir = rig.spool().join(FIRST_SESSION);
    fs::write(dir.join("notes.txt"), b"keep me").unwrap();
    fs::write(dir.join("other_0001.wav"), b"not a part of the session").unwrap();

    run(&rig.adopter(), FIRST_SESSION).unwrap();

    assert_eq!(rig.library.projection().recordings().len(), 1);
    assert_eq!(fs::read(dir.join("notes.txt")).unwrap(), b"keep me");
    assert!(dir.join("other_0001.wav").exists());
    assert!(!dir.join(MANIFEST_FILE).exists());
    assert!(!dir.join(format!("{FIRST_SESSION}_0001.wav")).exists());
    // With no manifest it is no session: the sweep leaves it alone.
    assert_eq!(rig.adopter().sessions(), Vec::<SessionId>::new());
    assert_eq!(rig.supervisor(rig.adopter()).sweep_once(), 0);
}

#[test]
fn a_recording_whose_take_file_is_gone_is_not_cleared_but_stored_again_from_the_spool() {
    let rig = Rig::new();
    rig.two_parts();
    aborted(run(
        &rig.crashing_at(Step::RecordingFactsWritten, FIRST_SESSION),
        FIRST_SESSION,
    ));
    let recording = rig.library.projection().recordings()[0].id;
    let gone = fs::read_dir(rig.layout().takes())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(&gone).unwrap();

    let adopter = rig.adopter();
    let pending = match adopter.prepare(&session(FIRST_SESSION)) {
        Ok(Prepared::Pending(pending)) => pending,
        Ok(Prepared::Adopted(_)) => panic!("cleared a spool whose take file is missing"),
        Err(error) => panic!("{error}"),
    };
    assert!(rig.in_spool(FIRST_SESSION));

    assert_eq!(adopter.run(&pending).unwrap(), recording);
    assert!(gone.exists(), "the take is stored again");
    assert!(!rig.in_spool(FIRST_SESSION));
    // No second recording was stated.
    assert_eq!(rig.library.projection().recordings().len(), 1);
    assert_eq!(rig.takes_on_disk(), 2);
}

#[test]
fn a_started_adoption_runs_in_the_background_holding_the_job_slot() {
    let rig = Rig::new();
    rig.two_parts();
    let supervisor = rig.supervisor(rig.adopter());

    // Another job holds the slot: refused, nothing read.
    let held = rig.slot.claim(Job::Import).unwrap();
    assert_eq!(
        supervisor.handle(session(FIRST_SESSION)),
        RecordingsResponse::AdoptRefused {
            error: AdoptError::JobRunning
        }
    );
    drop(held);

    assert_eq!(
        supervisor.handle(session(FIRST_SESSION)),
        RecordingsResponse::CaptureAdopting {
            session: session(FIRST_SESSION)
        }
    );
    rig.slot.wait_until_free();
    assert_eq!(rig.library.projection().recordings().len(), 1);
    assert!(!rig.in_spool(FIRST_SESSION));
}

const SECOND_SESSION: &str = "20261205T120000Z";

fn waiting(id: &str, started_at: &str) -> PendingCapture {
    PendingCapture {
        session: session(id),
        state: PendingState::Waiting,
        started_at: Some(started_at.parse().unwrap()),
    }
}

/// Asks the supervisor what is pending each time a part is staged: what a console sees while the
/// adoption runs.
#[derive(Default)]
struct Observe {
    supervisor: OnceLock<Arc<AdoptSupervisor>>,
    seen: Mutex<Vec<Vec<PendingCapture>>>,
}

impl StepHook for Observe {
    fn reached(&self, step: Step, _: &str) -> Result<(), Aborted> {
        if step == Step::Staged {
            if let Some(supervisor) = self.supervisor.get() {
                self.seen
                    .lock()
                    .unwrap()
                    .push(supervisor.pending().unwrap());
            }
        }
        Ok(())
    }
}

#[test]
fn a_finished_session_is_pending_with_its_start_time_until_it_is_adopted() {
    let rig = Rig::new();
    rig.two_parts();
    // Still recording: not for the list yet, capture's own panel shows it.
    rig.session(
        SECOND_SESSION,
        SessionState::Recording,
        TASCAM,
        &[(2_400, 3)],
    );
    let supervisor = rig.supervisor(rig.adopter());

    assert_eq!(
        supervisor.pending().unwrap(),
        [waiting(FIRST_SESSION, "2026-12-05T10:15:00Z")]
    );

    assert_eq!(supervisor.sweep_once(), 1);
    assert_eq!(supervisor.pending().unwrap(), []);
}

#[test]
fn the_session_being_adopted_is_saving_and_the_others_wait() {
    let rig = Rig::new();
    rig.two_parts();
    rig.session(
        SECOND_SESSION,
        SessionState::Finished,
        TASCAM,
        &[(2_400, 3)],
    );
    let observe = Arc::new(Observe::default());
    let supervisor = Arc::new(rig.supervisor(rig.adopter().with_hook(observe.clone())));
    observe.supervisor.set(Arc::clone(&supervisor)).ok();

    assert_eq!(supervisor.sweep_once(), 2);

    let saving = |id: &str| PendingCapture {
        state: PendingState::Saving,
        ..waiting(id, "2026-12-05T10:15:00Z")
    };
    let seen = observe.seen.lock().unwrap().clone();
    // Two parts of the first session, then the one part of the second.
    assert_eq!(seen.len(), 3);
    for during_first in &seen[..2] {
        assert_eq!(
            *during_first,
            [
                saving(FIRST_SESSION),
                waiting(SECOND_SESSION, "2026-12-05T10:15:00Z")
            ]
        );
    }
    assert_eq!(seen[2], [saving(SECOND_SESSION)]);
    assert_eq!(supervisor.pending().unwrap(), []);
}

#[test]
fn a_session_whose_recording_is_stated_is_not_pending_even_before_its_spool_is_cleared() {
    let rig = Rig::new();
    rig.two_parts();
    aborted(run(
        &rig.crashing_at(Step::RecordingFactsWritten, FIRST_SESSION),
        FIRST_SESSION,
    ));
    assert!(rig.in_spool(FIRST_SESSION));
    let writes = rig.library.writes().len();

    let supervisor = rig.supervisor(rig.adopter());
    // The recording is in the list, so the session is not a second row; and asking cleans nothing.
    assert_eq!(supervisor.pending().unwrap(), []);
    assert!(rig.in_spool(FIRST_SESSION));
    assert_eq!(rig.library.writes().len(), writes);
}

#[test]
fn a_library_that_cannot_be_asked_is_an_error_not_an_empty_list() {
    let rig = Rig::new();
    rig.two_parts();
    // The input has a device once a session of it is adopted; only then can a session of it be
    // found adopted, which is what the library is asked.
    run(&rig.adopter(), FIRST_SESSION).unwrap();
    rig.session(
        SECOND_SESSION,
        SessionState::Finished,
        TASCAM,
        &[(2_400, 3)],
    );
    rig.library.fail_reads(true);
    let supervisor = rig.supervisor(rig.adopter());
    assert!(matches!(
        supervisor.pending(),
        Err(AdoptError::LibraryUnavailable { .. })
    ));
}

#[test]
fn a_saving_mark_is_cleared_only_by_the_guard_that_set_it() {
    let rig = Rig::new();
    rig.two_parts();
    rig.session(
        SECOND_SESSION,
        SessionState::Finished,
        TASCAM,
        &[(2_400, 3)],
    );
    let supervisor = rig.supervisor(rig.adopter());
    let states = |supervisor: &AdoptSupervisor| -> Vec<PendingState> {
        supervisor
            .pending()
            .unwrap()
            .into_iter()
            .map(|capture| capture.state)
            .collect()
    };

    // The slot is freed before a job's guard drops, so the next adoption can mark its own session
    // before the earlier guard goes: the earlier one must leave the later mark alone.
    let first = supervisor.mark_saving(&session(FIRST_SESSION));
    let second = supervisor.mark_saving(&session(SECOND_SESSION));
    drop(first);
    assert_eq!(
        states(&supervisor),
        [PendingState::Waiting, PendingState::Saving]
    );
    drop(second);
    assert_eq!(
        states(&supervisor),
        [PendingState::Waiting, PendingState::Waiting]
    );
}

/// A take store with `free` bytes the adoption may use, as long as `roomy` is false; then plenty.
fn store_with_room(
    rig: &Rig,
    roomy: Arc<std::sync::atomic::AtomicBool>,
) -> crate::import::StoreFactory {
    let root = rig.dir.path().join("recordings");
    Box::new(move || {
        let roomy = Arc::clone(&roomy);
        take_store::TakeStore::open(
            recordings_facts::TakeLayout::new(root.clone()),
            lossless_encoder::Encoder::new(),
        )
        .map(|store| {
            store.with_free_space(move |_| {
                Ok(if roomy.load(Ordering::SeqCst) {
                    storage_primitives::ByteSize::from_tb(1)
                } else {
                    storage_primitives::ByteSize::new(1)
                })
            })
        })
    })
}

fn supervisor_with_room(rig: &Rig, roomy: Arc<std::sync::atomic::AtomicBool>) -> AdoptSupervisor {
    rig.supervisor(Adopter::new(
        rig.spool(),
        rig.dir.path().join("metadata/capture/inputs.json"),
        store_with_room(rig, roomy),
        rig.library.clone(),
        rig.mint.clone(),
    ))
}

fn failed_state(supervisor: &AdoptSupervisor) -> Option<String> {
    match supervisor.pending().unwrap().into_iter().next()?.state {
        PendingState::Failed { reason } => Some(reason),
        _ => None,
    }
}

#[test]
fn a_session_that_cannot_be_saved_is_listed_with_why_until_a_try_succeeds() {
    let rig = Rig::new();
    rig.two_parts();
    let roomy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let supervisor = supervisor_with_room(&rig, Arc::clone(&roomy));
    assert_eq!(failed_state(&supervisor), None, "not tried yet: waiting");

    // The sweep fails on space.
    assert_eq!(supervisor.sweep_once(), 0);
    let reason = failed_state(&supervisor).expect("listed as failed");
    assert!(reason.contains("not enough space"), "{reason}");

    // The room is made, and an asked-for adoption (the thread's settle path) succeeds: the
    // failure is forgotten along with the session.
    roomy.store(true, Ordering::SeqCst);
    assert!(matches!(
        supervisor.handle(session(FIRST_SESSION)),
        RecordingsResponse::CaptureAdopting { .. }
    ));
    rig.slot.wait_until_free();
    assert_eq!(supervisor.pending().unwrap(), []);
}

#[test]
fn an_asked_for_adoption_that_fails_on_its_thread_is_listed_with_why() {
    let rig = Rig::new();
    rig.two_parts();
    let supervisor = supervisor_with_room(&rig, Arc::default());
    assert!(matches!(
        supervisor.handle(session(FIRST_SESSION)),
        RecordingsResponse::CaptureAdopting { .. }
    ));
    rig.slot.wait_until_free();
    let reason = failed_state(&supervisor).expect("listed as failed");
    assert!(reason.contains("not enough space"), "{reason}");
}

#[test]
fn the_device_of_an_input_is_minted_once_per_node_name_and_kept() {
    let rig = Rig::new();
    rig.session(FIRST_SESSION, SessionState::Finished, TASCAM, &[(2_400, 1)]);
    rig.session(
        "20261205T120000Z",
        SessionState::Finished,
        TASCAM,
        &[(2_400, 2)],
    );
    rig.session(
        "20261205T130000Z",
        SessionState::Finished,
        "alsa_input.other",
        &[(2_400, 3)],
    );

    run(&rig.adopter(), FIRST_SESSION).unwrap();
    // The service restarts between the sessions: the registry is read from its file.
    run(&rig.adopter(), "20261205T120000Z").unwrap();
    run(&rig.adopter(), "20261205T130000Z").unwrap();

    let devices: Vec<SourceDevice> = rig
        .library
        .projection()
        .recordings()
        .iter()
        .map(|recording| recording.origin.clone().unwrap().device)
        .collect();
    assert_eq!(devices.len(), 3);
    // The sessions began at the same time, so the recordings come by id, which is the order
    // they were adopted in: the Tascam twice, then the other input.
    let tascam = first_device();
    let other = SourceDevice::new(Uuid::from_u128(0xCA0_0001));
    assert_eq!(devices, [tascam, tascam, other]);
    let file = fs::read_to_string(rig.dir.path().join("metadata/capture/inputs.json")).unwrap();
    assert!(
        file.contains(TASCAM) && file.contains("alsa_input.other"),
        "{file}"
    );
}

#[test]
fn an_unreadable_registry_stops_the_adoption_and_is_not_overwritten() {
    let rig = Rig::new();
    rig.two_parts();
    let path = rig.dir.path().join("metadata/capture");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("inputs.json"), b"not json").unwrap();
    assert!(matches!(
        rig.adopter().prepare(&session(FIRST_SESSION)),
        Err(AdoptError::Failed { .. })
    ));
    assert_eq!(fs::read(path.join("inputs.json")).unwrap(), b"not json");
    assert!(rig.in_spool(FIRST_SESSION));
}

#[test]
fn the_sweep_adopts_every_finished_or_interrupted_session_and_leaves_one_that_records() {
    let rig = Rig::new();
    rig.session(FIRST_SESSION, SessionState::Finished, TASCAM, &[(2_400, 1)]);
    rig.session(
        "20261205T120000Z",
        SessionState::Interrupted,
        TASCAM,
        &[(2_400, 2), (1_200, 3)],
    );
    rig.session(
        "20261205T130000Z",
        SessionState::Recording,
        TASCAM,
        &[(2_400, 4)],
    );
    let supervisor = rig.supervisor(rig.adopter());

    assert_eq!(supervisor.sweep_once(), 2);
    assert_eq!(rig.library.projection().recordings().len(), 2);
    assert!(!rig.in_spool(FIRST_SESSION));
    assert!(!rig.in_spool("20261205T120000Z"));
    assert!(rig.in_spool("20261205T130000Z"), "it still records");
    assert!(
        rig.slot.claim(Job::Render).is_ok(),
        "the slot is free again"
    );

    // A second look finds nothing new.
    assert_eq!(supervisor.sweep_once(), 0);
    assert_eq!(rig.library.projection().recordings().len(), 2);
}

#[test]
fn the_sweep_waits_while_another_job_holds_the_slot_and_a_failure_is_tried_again() {
    let rig = Rig::new();
    rig.two_parts();
    let supervisor = rig.supervisor(rig.adopter());
    let held = rig.slot.claim(Job::Render).unwrap();
    assert_eq!(supervisor.sweep_once(), 0);
    assert_eq!(rig.library.writes(), vec![]);
    drop(held);

    // The library is down at the look, and up at the next.
    rig.library.fail_reads(true);
    assert_eq!(supervisor.sweep_once(), 0);
    assert!(rig.in_spool(FIRST_SESSION));
    rig.library.fail_reads(false);
    assert_eq!(supervisor.sweep_once(), 1);
    assert!(!rig.in_spool(FIRST_SESSION));
}

#[test]
fn a_session_holding_no_audio_is_refused_and_left_alone() {
    let rig = Rig::new();
    rig.session(FIRST_SESSION, SessionState::Finished, TASCAM, &[]);
    assert!(matches!(
        rig.adopter().prepare(&session(FIRST_SESSION)),
        Err(AdoptError::Failed { .. })
    ));
    assert!(rig.in_spool(FIRST_SESSION));
}

#[test]
fn a_part_missing_from_the_spool_fails_the_run_and_states_no_recording() {
    let rig = Rig::new();
    rig.two_parts();
    let adopter = rig.adopter();
    let pending = pending(&adopter, FIRST_SESSION);
    fs::remove_file(
        rig.spool()
            .join(FIRST_SESSION)
            .join(format!("{FIRST_SESSION}_0002.wav")),
    )
    .unwrap();
    assert!(matches!(
        adopter.run(&pending),
        Err(Failure::Error(AdoptError::Failed { .. }))
    ));
    assert_eq!(rig.library.projection().recordings(), vec![]);
}

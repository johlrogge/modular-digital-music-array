//! The importer against a card in a tempdir, a library that folds what it is told, the real
//! `flac` and a take store in a tempdir (brief §9). Nothing waits on a clock.
//!
//! The import is two stages that run side by side. Where a test depends on the order between a
//! step of one and a step of the other, it says so with latches and gates: never with a sleep.

use super::testing::*;
use super::*;
use crate::hardware::MountError;
use crate::test_support::bounded;
use library_ipc_protocol::{RecordingInfo, TakeRow};
use music_facts::{ServiceValue, Subject};
use music_primitives::RecordingId;
use pretty_assertions::assert_eq;
use recordings_facts::{RecordedReading, RecordingParts, RecordingsFact};
use recordings_protocol::{CurrentTake, Phase};
use removable_media::Filesystem;
use std::fs;
use std::sync::mpsc;

const ALL_STEPS: [Step; 7] = [
    Step::Copied,
    Step::Staged,
    Step::Handed,
    Step::Encoded,
    Step::Stored,
    Step::TakeFactsWritten,
    Step::RecordingFactsWritten,
];

fn run(rig: &Rig) -> ImportStatus {
    rig.importer
        .run_once(&rig.target, &rig.control, &Probe::default())
}

/// One run of the rig's importer with `probe`, on a thread that is given two minutes: a hook
/// that waits for the other stage cannot hang the test for ever. Gives the probe back to look at.
fn run_with(rig: &Rig, probe: Probe) -> (ImportStatus, Arc<Probe>) {
    run_on(Arc::clone(&rig.importer), rig, probe)
}

/// Like [`run_with`], with another importer over the rig's card.
fn run_on(
    importer: Arc<Importer<crate::hardware::fake::FakeHardware>>,
    rig: &Rig,
    probe: Probe,
) -> (ImportStatus, Arc<Probe>) {
    let probe = Arc::new(probe);
    let seen = Arc::clone(&probe);
    let (target, control) = (rig.target.clone(), Arc::clone(&rig.control));
    let (tx, rx) = mpsc::channel();
    bounded(move || {
        tx.send(importer.run_once(&target, &control, &*seen))
            .unwrap();
    });
    (rx.recv().unwrap(), probe)
}

/// A latch: `wait` returns once `open` was called, whichever came first.
#[derive(Clone)]
struct Latch(Arc<(Mutex<bool>, std::sync::Condvar)>);

impl Latch {
    fn new() -> Self {
        Latch(Arc::default())
    }

    fn open(&self) {
        *self.0 .0.lock().unwrap() = true;
        self.0 .1.notify_all();
    }

    fn wait(&self) {
        let open = self.0 .0.lock().unwrap();
        drop(self.0 .1.wait_while(open, |open| !*open).unwrap());
    }
}

fn finished(status: ImportStatus) -> ImportSummary {
    match status {
        ImportStatus::Finished(summary) => summary,
        other => panic!("expected the import to finish, got {other:?}"),
    }
}

fn failed(status: ImportStatus) -> (ImportError, Option<ImportProgress>) {
    match status {
        ImportStatus::Failed { error, progress } => (error, progress),
        other => panic!("expected the import to fail, got {other:?}"),
    }
}

/// The recordings, newest first, as the file names of their parts.
fn recordings_by_name(rig: &Rig) -> Vec<Vec<String>> {
    rig.library
        .projection()
        .recordings()
        .iter()
        .map(|recording| {
            recording
                .parts
                .iter()
                .map(|part| {
                    part.original_name
                        .clone()
                        .expect("a part that was imported")
                })
                .collect()
        })
        .collect()
}

/// How many import records the library holds, by (device, name): each must be one.
fn imports_by_device_and_name(rig: &Rig) -> Vec<((uuid::Uuid, String), usize)> {
    let mut counts: std::collections::BTreeMap<(uuid::Uuid, String), usize> = Default::default();
    for row in rig.library.projection().takes(None) {
        for import in row.imports {
            *counts
                .entry((import.device.uuid(), import.original_name))
                .or_default() += 1;
        }
    }
    counts.into_iter().collect()
}

fn kind(entity: &str) -> &'static str {
    if entity.starts_with("recording:") {
        "recording"
    } else {
        "take"
    }
}

// ---------------------------------------------------------------------------------------------
// The whole import

#[test]
fn two_full_files_and_a_tail_with_a_single_become_two_recordings_of_four_flac_takes() {
    let rig = Rig::new(&two_recordings());
    let probe = Probe::default();
    let status = rig.importer.run_once(&rig.target, &rig.control, &probe);
    let summary = finished(status);
    assert_eq!(
        (
            summary.takes_done,
            summary.takes_known,
            summary.failed.len()
        ),
        (4, 0, 0)
    );
    assert_eq!(summary.device_name, "DR-40X");
    assert_eq!(summary.conflicts, vec![]);

    // Two recordings, the later one first, the parts in chain order.
    assert_eq!(
        recordings_by_name(&rig),
        [
            vec!["260314_0102.wav".to_string()],
            vec![
                "260314_0098.wav".to_string(),
                "260314_0099.wav".to_string(),
                "260314_0100.wav".to_string(),
            ],
        ]
    );
    // Four takes, each a FLAC encoded from the WAV, imported once from this card.
    let takes = rig.library.projection().takes(None);
    assert_eq!(takes.len(), 4);
    for take in &takes {
        assert_eq!(take.stored, Some(StoredAs::Flac));
        assert!(take.encoded_from.is_some());
        assert_eq!(take.imports.len(), 1);
        assert_eq!(take.imports[0].device, SourceDevice::from(device_id()));
    }
    let on_disk = rig.takes_on_disk();
    assert_eq!(on_disk.len(), 4);
    assert!(
        on_disk.iter().all(|name| name.ends_with(".flac")),
        "{on_disk:?}"
    );
    let mut expected: Vec<String> = takes
        .iter()
        .map(|take| format!("{}.flac", take.take.hex()))
        .collect();
    expected.sort();
    assert_eq!(on_disk, expected);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());

    // What each recording says of itself.
    let recordings = rig.library.projection().recordings();
    let origin = recordings[1].origin.clone().expect("an origin");
    assert_eq!(origin.device_name, "DR-40X");
    assert_eq!(origin.profile, "dr-40x");
    assert!(!origin.continuation_missing);
    assert_eq!(origin.device, SourceDevice::from(device_id()));
    assert!(matches!(
        recordings[1].recorded,
        Some(RecordedReading::At(_))
    ));
    assert_eq!(
        recordings[1].id.to_string(),
        crate::register::testing::FIRST_RECORDING
    );
    assert_ne!(recordings[0].id, recordings[1].id);

    // The crash order: a take is stated before the recording that holds it, a part at a time.
    let writes: Vec<(&str, Vec<String>)> = rig
        .library
        .writes()
        .iter()
        .map(|w| (kind(&w.entity), w.keys.clone()))
        .collect();
    let take = (
        "take",
        vec![
            "recordings.take".to_string(),
            "recordings.imported".to_string(),
        ],
    );
    let first = (
        "recording",
        vec![
            "recordings.parts".to_string(),
            "recordings.origin".to_string(),
            "recordings.recorded".to_string(),
        ],
    );
    let more = ("recording", vec!["recordings.parts".to_string()]);
    assert_eq!(
        writes,
        [
            take.clone(),
            first.clone(),
            take.clone(),
            more.clone(),
            take.clone(),
            more,
            take,
            first,
        ]
    );
    // Taken once, read once, and given back.
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
    // Each file went through the steps in order: those of each stage in its own order (what the
    // two stages reach between them is not fixed).
    assert_eq!(
        probe.copy_steps_of("260314_0099.wav"),
        [Step::Copied, Step::Staged, Step::Handed]
    );
    assert_eq!(
        probe.finish_steps_of("260314_0099.wav"),
        [
            Step::Encoded,
            Step::Stored,
            Step::TakeFactsWritten,
            Step::RecordingFactsWritten
        ]
    );
    // The take was copied and handed over before the finishing stage did anything to it.
    let steps = probe.steps_of("260314_0099.wav");
    let at = |step| steps.iter().position(|s| *s == step).unwrap();
    assert!(at(Step::Staged) < at(Step::Encoded));
}

#[test]
fn the_card_is_compared_with_this_cards_imports_and_the_wav_index_with_everyones() {
    // 1.5a: the device filter must not leak into the cross-device dedup index.
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    assert_eq!(
        rig.library.asks(),
        [
            "list_takes device",
            "list_takes all",
            "list_binned_recordings",
            "list_recordings"
        ]
    );
}

#[test]
fn running_it_again_copies_nothing_and_writes_nothing() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let writes = rig.library.writes().len();
    let projection_lines = rig.library.lines();
    rig.mounts.hardware().clear_log();

    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert_eq!(
        (summary.takes_done, summary.takes_known, summary.bytes_done),
        (0, 4, ByteSize::new(0))
    );
    assert_eq!(probe.steps(), vec![], "nothing was copied");
    assert_eq!(rig.library.writes().len(), writes, "nothing was written");
    assert_eq!(rig.library.lines(), projection_lines);
    assert_eq!(rig.takes_on_disk().len(), 4);
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
}

#[test]
fn a_card_whose_recordings_are_binned_or_purged_imports_nothing_and_says_which_it_left() {
    // The bin touches no import record or take: the card is still imported, so it is not new,
    // and the chains of the recordings in the bin are left alone, each reported.
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let recordings = rig.library.projection().recordings();
    for (recording, state) in recordings.iter().zip([
        music_facts::Lifecycle::Binned,
        music_facts::Lifecycle::Purged,
    ]) {
        rig.library
            .write_user_edit(
                Subject::Recording(recording.id),
                vec![state.encode().unwrap()],
            )
            .unwrap();
    }
    assert_eq!(rig.library.projection().recordings(), vec![]);
    let writes = rig.library.writes().len();

    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert_eq!(
        (summary.takes_done, summary.takes_known, summary.bytes_done),
        (0, 0, ByteSize::new(0))
    );
    // In the card's order: the first recording (purged), then the lone take (binned).
    assert_eq!(
        summary.skipped,
        [
            skipped("260314_0098.wav", recordings[1].id, SkipReason::Purged),
            skipped("260314_0102.wav", recordings[0].id, SkipReason::Binned),
        ]
    );
    assert_eq!(probe.steps(), vec![], "nothing was copied");
    assert_eq!(rig.library.writes().len(), writes, "nothing was written");
    assert_eq!(rig.library.projection().binned_recordings().len(), 2);
}

#[test]
fn every_step_of_a_take_can_be_crashed_at_and_a_new_importer_finishes_the_same_job() {
    let reference = Rig::new(&two_recordings());
    finished(run(&reference));

    for step in ALL_STEPS {
        let rig = Rig::new(&two_recordings());
        let mut probe = Probe::aborting_at(step, "260314_0099.wav");
        if step == Step::Handed {
            // The take is the finishing stage's by now, and may be stored before the copying
            // stage aborts: hold the finishing stage until the copying stage has ended (the card
            // is unmounted) and the run is halted, so that the crash leaves the take in staging/.
            let unmounted = Latch::new();
            let (opens, waits) = (unmounted.clone(), unmounted);
            rig.mounts.hardware().on_unmount(move |_| opens.open());
            probe = probe.and_on_step(move |step, name| {
                if step == Step::Encoded && name == "260314_0099.wav" {
                    waits.wait();
                }
            });
        }
        let (status, _) = run_with(&rig, probe);
        let (error, _) = failed(status);
        assert!(
            matches!(error, ImportError::Environment { .. }),
            "{step:?}: {error:?}"
        );
        // A crash cleans up nothing: the card is given back, the copy stays in staging/.
        assert_eq!(
            rig.admin_log().last().map(String::as_str),
            Some("unmount sda1")
        );
        assert!(
            !rig.staging_on_disk().is_empty(),
            "{step:?} left nothing in staging/"
        );

        // The service starts again: a new importer, a new take store over the same directory.
        let restarted = rig.restarted();
        restarted.store().sweep().expect("the startup sweep");
        let summary = finished(restarted.run_once(&rig.target, &rig.control, &Probe::default()));
        assert_eq!(summary.failed, vec![], "{step:?}");

        assert_eq!(
            rig.library.projection(),
            reference.library.projection(),
            "{step:?}: the same facts as an import that was not interrupted"
        );
        assert_eq!(rig.takes_on_disk(), reference.takes_on_disk(), "{step:?}");
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new(), "{step:?}");
        for (key, count) in imports_by_device_and_name(&rig) {
            assert_eq!(count, 1, "{step:?}: {key:?} was imported more than once");
        }
        assert_eq!(imports_by_device_and_name(&rig).len(), 4, "{step:?}");
    }
}

#[test]
fn a_crash_without_the_startup_sweep_is_swept_by_the_next_run_itself() {
    let rig = Rig::new(&two_recordings());
    let probe = Probe::aborting_at(Step::Stored, "260314_0098.wav");
    failed(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert!(!rig.staging_on_disk().is_empty());

    // The run clears staging before it copies anything, not only when it is over.
    let staging = rig.layout().staging();
    let at_the_start: Arc<Mutex<Option<usize>>> = Arc::default();
    let seen = Arc::clone(&at_the_start);
    let probe = Probe::on_progress(move |_| {
        seen.lock()
            .unwrap()
            .get_or_insert_with(|| std::fs::read_dir(&staging).unwrap().count());
    });
    finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert_eq!(*at_the_start.lock().unwrap(), Some(0));
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_eq!(rig.takes_on_disk().len(), 4);
}

// ---------------------------------------------------------------------------------------------
// The card goes away

#[test]
fn a_card_pulled_mid_copy_fails_the_run_keeps_the_finished_take_and_a_rerun_completes() {
    let reference = Rig::new(&two_recordings());
    finished(run(&reference));

    let rig = Rig::new(&two_recordings());
    let mounts = Arc::clone(&rig.mounts);
    let probe = Probe::on_progress(move |progress| {
        if let Some(CurrentTake {
            name,
            phase: Phase::Copying { .. },
            ..
        }) = &progress.current
        {
            if name == "260314_0099.wav" {
                mounts.hardware().unplug("sda");
            }
        }
    });
    let status = rig.importer.run_once(&rig.target, &rig.control, &probe);
    let (error, progress) = failed(status);
    assert_eq!(error, ImportError::CardRemoved);
    assert_eq!(progress.expect("progress").takes_done, 1);

    // Take #1 is complete, in the library and in takes/; nothing is stated of #2.
    let takes = rig.library.projection().takes(None);
    assert_eq!(takes.len(), 1);
    assert_eq!(takes[0].imports[0].original_name, "260314_0098.wav");
    assert_eq!(rig.takes_on_disk().len(), 1);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    // The lease was dropped: the card is unmounted.
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);

    // The card goes back in: the next run picks up where this one stopped.
    rig.mounts.hardware().plug(
        "sda",
        "sda1",
        Some("DR-40X"),
        Filesystem::Exfat,
        rig.card.path(),
    );
    let summary = finished(run(&rig));
    assert_eq!((summary.takes_done, summary.takes_known), (3, 1));
    assert_eq!(rig.library.projection(), reference.library.projection());
    assert_eq!(rig.takes_on_disk(), reference.takes_on_disk());
}

#[test]
fn another_card_in_the_reader_ends_the_run_and_is_not_imported_into_this_cards_facts() {
    let rig = Rig::new(&two_recordings());
    let mounts = Arc::clone(&rig.mounts);
    let other = tempfile::tempdir().unwrap();
    let other_path = other.path().to_path_buf();
    // The copying stage reaches this just before it looks at the second file, and the first is
    // the finishing stage's by now.
    let probe = Probe::on_step(move |step, name| {
        if step == Step::Handed && name == "260314_0098.wav" {
            mounts.hardware().swap_card("sda", &other_path, 2);
        }
    });
    let (error, progress) = failed(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert_eq!(error, ImportError::MediumChanged);
    assert_eq!(progress.unwrap().takes_done, 1);
    assert_eq!(rig.library.projection().takes(None).len(), 1);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

#[test]
fn a_read_error_is_the_card_going_away_if_it_has_and_else_the_read_that_failed() {
    let rig = Rig::new(&two_recordings());
    let io = std::io::Error::other("input/output error");
    let cause = |stop: Stop| match stop {
        Stop::Cancelled(why) => format!("{why:?}"),
        Stop::Error(error) => format!("{error:?}"),
        Stop::Aborted => "aborted".to_string(),
    };

    // The medium is in its reader: the read failed.
    let text = cause(
        rig.importer
            .read_failure(&rig.target, "260314_0098.wav", &io),
    );
    assert!(text.contains("ReadFailed"), "{text}");
    assert!(text.contains("input/output error"), "{text}");
    assert!(text.contains("260314_0098.wav"), "{text}");

    // Another medium is in the reader.
    let other = tempfile::tempdir().unwrap();
    rig.mounts.hardware().swap_card("sda", other.path(), 2);
    assert_eq!(
        cause(rig.importer.read_failure(&rig.target, "x.wav", &io)),
        "MediumChanged"
    );

    // The reader is empty.
    rig.mounts.hardware().unplug("sda");
    assert_eq!(
        cause(rig.importer.read_failure(&rig.target, "x.wav", &io)),
        "CardRemoved"
    );
}

#[test]
fn a_file_that_changed_after_it_was_listed_fails_its_chain_and_the_run_goes_on() {
    let rig = Rig::new(&two_recordings());
    let card = rig.card.path().to_path_buf();
    let probe = Probe::on_step(move |step, name| {
        // The first file is the finishing stage's: the recorder rewrites the second just before
        // the copying stage looks at it.
        if step == Step::Handed && name == "260314_0098.wav" {
            write_card_file(&card, &CardFileSpec::new("260314_0099.wav", 4_700, 9, 1));
        }
    });
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].name, "260314_0099.wav");
    assert!(
        summary.failed[0].cause.contains("changed"),
        "{}",
        summary.failed[0].cause
    );
    // The chain stopped at the failure: the first part is stated, the tail was not copied. The
    // single, in its own chain, was imported.
    assert_eq!(summary.takes_done, 2);
    assert_eq!(
        recordings_by_name(&rig),
        [
            vec!["260314_0102.wav".to_string()],
            vec!["260314_0098.wav".to_string()],
        ]
    );
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

// ---------------------------------------------------------------------------------------------
// Dedup

#[test]
fn the_same_wav_under_another_name_is_not_stored_again_and_gets_one_more_import_record() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let blobs = rig.takes_on_disk();
    let take_writes = rig.library.take_infos().len();

    // The card gains a copy of the first take under another name, stopped much later.
    write_card_file(
        rig.card.path(),
        &CardFileSpec::new("260314_0120.wav", FULL_FRAMES, 1, 7_200),
    );
    let summary = finished(run(&rig));
    assert_eq!((summary.takes_done, summary.takes_known), (1, 4));

    assert_eq!(rig.takes_on_disk(), blobs, "no new blob");
    assert_eq!(
        rig.library.take_infos().len(),
        take_writes,
        "the take is not stated again, only its import"
    );
    let first = rig
        .library
        .projection()
        .takes(None)
        .into_iter()
        .find(|take| {
            take.imports
                .iter()
                .any(|i| i.original_name == "260314_0098.wav")
        })
        .unwrap();
    let mut names: Vec<_> = first
        .imports
        .iter()
        .map(|i| i.original_name.clone())
        .collect();
    names.sort();
    assert_eq!(names, ["260314_0098.wav", "260314_0120.wav"]);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_in_one_recording_and_no_conflict(&rig, &summary);
}

/// Every take is in exactly one recording, no new recording was made for a duplicate, and a
/// run after it finds no conflict (the importer made none).
fn assert_in_one_recording_and_no_conflict(rig: &Rig, summary: &ImportSummary) {
    assert_eq!(summary.conflicts, vec![], "the run reported a conflict");
    for take in rig.library.projection().takes(None) {
        assert_eq!(
            take.recordings.len(),
            1,
            "{} is in {:?}",
            take.take,
            take.recordings
        );
    }
    assert_eq!(rig.library.projection().recordings().len(), 2);
    let again = finished(run(rig));
    assert_eq!(again.conflicts, vec![], "the next run reports a conflict");
    assert_eq!(again.takes_done, 0);
}

#[test]
fn the_same_wav_from_a_second_card_is_not_stored_again_and_gets_one_more_import_record() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let blobs = rig.takes_on_disk();

    // Another registered card, a copy of the first.
    let second: DeviceId = "0a5a3f6e-6a43-4e5b-8f0e-0d0d9a7f5b11".parse().unwrap();
    device_registry::write_marker(rig.card.path(), second).unwrap();
    rig.table.set_registry(
        device_registry::Registry::default().with(usb_protocol::Registration {
            id: second,
            name: "Booth".parse().unwrap(),
            role: usb_protocol::Role::recordings(usb_protocol::dr40x()),
            registered_at: "2026-12-02T10:30:00Z".parse().unwrap(),
        }),
    );
    let target = ImportTarget {
        id: second,
        name: "Booth".to_string(),
        ..rig.target.clone()
    };
    let summary = finished(
        rig.importer
            .run_once(&target, &rig.control, &Probe::default()),
    );
    assert_eq!(summary.takes_done, 4, "all four were copied to be compared");
    assert_eq!(rig.takes_on_disk(), blobs, "and none was stored again");
    for take in rig.library.projection().takes(None) {
        let devices: std::collections::BTreeSet<_> =
            take.imports.iter().map(|i| i.device.uuid()).collect();
        assert_eq!(devices.len(), 2, "one import record per card");
    }
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_eq!(summary.conflicts, vec![]);
    for take in rig.library.projection().takes(None) {
        assert_eq!(
            take.recordings.len(),
            1,
            "{} is in {:?}",
            take.take,
            take.recordings
        );
    }
    assert_eq!(rig.library.projection().recordings().len(), 2);
    let again = finished(rig.importer.run_once(
        &target_for(&rig, second),
        &rig.control,
        &Probe::default(),
    ));
    assert_eq!(again.conflicts, vec![], "the next run reports a conflict");
    assert_eq!(again.takes_done, 0);
}

fn target_for(rig: &Rig, id: DeviceId) -> ImportTarget {
    ImportTarget {
        id,
        name: "Booth".to_string(),
        ..rig.target.clone()
    }
}

// ---------------------------------------------------------------------------------------------
// A chain that contradicts its recording is a conflict, and says so on every run

/// No recording lists a take twice.
fn assert_no_take_twice(rig: &Rig) {
    for recording in rig.library.projection().recordings() {
        let mut takes: Vec<String> = recording
            .parts
            .iter()
            .map(|part| part.take.as_str().to_string())
            .collect();
        let listed = takes.len();
        takes.sort();
        takes.dedup();
        assert_eq!(takes.len(), listed, "{} lists a take twice", recording.id);
    }
}

/// The recording of the first chain of [`first_chain_then`]'s card.
fn first_recording(rig: &Rig) -> RecordingId {
    rig.library
        .projection()
        .recordings()
        .into_iter()
        .find(|r| {
            r.parts.first().and_then(|p| p.original_name.as_deref()) == Some("260314_0098.wav")
        })
        .expect("the first recording")
        .id
}

#[test]
fn a_later_part_that_repeats_an_earlier_one_is_a_conflict_and_no_take_is_listed_twice() {
    // Three full files, the third with the first's bytes.
    let rig = Rig::new(&[
        CardFileSpec::new("260314_0098.wav", FULL_FRAMES, 1, 0),
        CardFileSpec::new("260314_0099.wav", FULL_FRAMES, 2, 1),
        CardFileSpec::new("260314_0100.wav", FULL_FRAMES, 1, 2),
    ]);
    let summary = finished(run(&rig));
    assert_eq!(summary.conflicts.len(), 1, "{:?}", summary.conflicts);
    assert_eq!(summary.conflicts[0].first_part, "260314_0098.wav");
    assert_no_take_twice(&rig);
    assert_eq!(recordings_by_name(&rig).len(), 1);

    // The conflict is not forgotten: the next run says so too, and writes nothing.
    let writes = rig.library.writes().len();
    let again = finished(run(&rig));
    assert_eq!(again.conflicts.len(), 1, "the next run is silent about it");
    assert_eq!(again.takes_done, 0);
    assert_eq!(rig.library.writes().len(), writes);
    assert_no_take_twice(&rig);
}

/// One recording of two full files, and a second chain of a full file with the bytes of one of
/// them, then a tail that is new.
fn first_chain_then(dup_seed: u32) -> Vec<CardFileSpec> {
    vec![
        CardFileSpec::new("260314_0098.wav", FULL_FRAMES, 1, 0),
        CardFileSpec::new("260314_0099.wav", FULL_FRAMES, 2, 1),
        CardFileSpec::new("260314_0110.wav", FULL_FRAMES, dup_seed, 600),
        CardFileSpec::new("260314_0111.wav", 2_400, 5, 601),
    ]
}

#[test]
fn a_chain_whose_first_part_is_the_second_take_of_a_recording_is_a_conflict() {
    let rig = Rig::new(&first_chain_then(2));
    let summary = finished(run(&rig));
    let first = first_recording(&rig);
    assert_eq!(
        summary.conflicts,
        vec![ChainConflict {
            first_part: "260314_0110.wav".to_string(),
            recordings: vec![first],
        }]
    );
    // The new take is stored and said, not left in no recording without a word.
    assert_eq!(summary.takes_done, 4);
    assert_no_take_twice(&rig);
    assert_eq!(recordings_by_name(&rig).len(), 1);
    let again = finished(run(&rig));
    assert_eq!(again.conflicts.len(), 1, "the next run is silent about it");
}

#[test]
fn two_chains_sharing_a_take_are_a_conflict_for_the_second_and_its_new_take_is_said() {
    let rig = Rig::new(&first_chain_then(1));
    let summary = finished(run(&rig));
    let first = first_recording(&rig);
    assert_eq!(
        summary.conflicts,
        vec![ChainConflict {
            first_part: "260314_0110.wav".to_string(),
            recordings: vec![first],
        }]
    );
    assert_eq!(summary.takes_done, 4);
    // The new take (0111) is in no recording, and the conflict is what says why.
    let loose: Vec<_> = rig
        .library
        .projection()
        .takes(None)
        .into_iter()
        .filter(|take| take.recordings.is_empty())
        .collect();
    assert_eq!(loose.len(), 1);
    assert_eq!(loose[0].imports[0].original_name, "260314_0111.wav");
    assert_no_take_twice(&rig);
    let again = finished(run(&rig));
    assert_eq!(again.conflicts.len(), 1, "the next run is silent about it");
    assert_eq!(again.takes_done, 0);
}

// ---------------------------------------------------------------------------------------------
// Space

#[test]
fn not_enough_space_refuses_the_whole_run_and_writes_nothing() {
    let rig = Rig::new(&two_recordings());
    let tight = rig.restarted_with_free(1_000_000);
    let probe = Probe::default();
    let (error, progress) = failed(tight.run_once(&rig.target, &rig.control, &probe));
    let ImportError::NotEnoughSpace { need, free } = error else {
        panic!("expected NotEnoughSpace, got {error:?}");
    };
    assert_eq!(free, ByteSize::new(1_000_000));
    assert!(need > free);
    assert_eq!(progress.unwrap().takes_done, 0);
    assert_eq!(probe.steps(), vec![], "nothing was copied");
    assert_eq!(rig.library.writes(), vec![]);
    assert_eq!(rig.takes_on_disk(), Vec::<String>::new());
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    // Given back at once.
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
    // With room, the same card imports.
    finished(run(&rig));
}

// ---------------------------------------------------------------------------------------------
// What the encoder says

/// A WAV the encoder refuses (three channels), as a card file.
fn three_channel_take(name: &'static str, offset: u64) -> CardFileSpec {
    let samples: Vec<i32> = (0..3_000 * 3).map(|i| (i % 4_001) - 2_000).collect();
    CardFileSpec {
        name,
        wav: audio_fixtures::testkit::WavBuilder::new()
            .channels(3)
            .rate(96_000)
            .bits(24)
            .block_align(9)
            .data_bytes(audio_fixtures::le_samples(&samples, 3))
            .build(),
        mtime: EVENING + offset,
    }
}

#[test]
fn a_wav_the_encoder_refuses_becomes_a_wav_take_with_its_refusal() {
    let rig = Rig::new(&[three_channel_take("260314_0098.wav", 0)]);
    let summary = finished(run(&rig));
    assert_eq!((summary.takes_done, summary.failed.len()), (1, 0));

    let rows = rig.library.projection().takes(None);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].stored, Some(StoredAs::Wav));
    assert_eq!(rows[0].encoded_from, None);
    // The take is the WAV, named by its hash.
    assert_eq!(rig.takes_on_disk(), [format!("{}.wav", rows[0].take.hex())]);
    // The refusal is kept with the take.
    let infos = rig.library.take_infos();
    assert_eq!(infos.len(), 1);
    let refusal = infos[0].1.refusal.clone().expect("the refusal");
    assert!(refusal.contains("more than 2 channels"), "{refusal}");
    // It is still a recording of one part.
    assert_eq!(
        recordings_by_name(&rig),
        [vec!["260314_0098.wav".to_string()]]
    );
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    // And the WAV is known to dedup by its own hash.
    let again = finished(run(&rig));
    assert_eq!(again.takes_done, 0);
}

#[test]
fn a_missing_flac_stops_the_run_with_an_environment_error_and_leaves_staging_empty() {
    let rig = Rig::with_flac(&two_recordings(), Some("/nonexistent/mdma-test/flac"));
    let (error, progress) = failed(run(&rig));
    let ImportError::Environment { message } = error else {
        panic!("expected an Environment error, got {error:?}");
    };
    assert!(message.contains("flac"), "{message}");
    assert_eq!(progress.unwrap().takes_done, 0);
    assert_eq!(rig.library.writes(), vec![]);
    assert_eq!(rig.takes_on_disk(), Vec::<String>::new());
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);

    // With flac, the same card imports: nothing was lost.
    let restarted = rig.restarted();
    finished(restarted.run_once(&rig.target, &rig.control, &Probe::default()));
    assert_eq!(rig.takes_on_disk().len(), 4);
}

#[test]
fn a_library_that_cannot_be_written_stops_the_run_and_the_next_run_heals() {
    let rig = Rig::new(&two_recordings());
    rig.library.fail_writes(true);
    let (error, _) = failed(run(&rig));
    assert!(matches!(error, ImportError::Library { .. }), "{error:?}");
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    // The blob of the first take is in takes/, with no fact to say so.
    assert_eq!(rig.takes_on_disk().len(), 1);
    assert_eq!(rig.library.projection().takes(None), vec![]);

    rig.library.fail_writes(false);
    let summary = finished(run(&rig));
    assert_eq!(summary.takes_done, 4);
    assert_eq!(
        rig.takes_on_disk().len(),
        4,
        "the blob is the same file, written over itself"
    );
}

#[test]
fn a_library_that_cannot_be_read_stops_the_run_before_anything_is_copied() {
    let rig = Rig::new(&two_recordings());
    rig.library.fail_reads(true);
    let probe = Probe::default();
    let (error, progress) = failed(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert!(matches!(error, ImportError::Library { .. }), "{error:?}");
    assert_eq!(progress, None);
    assert_eq!(probe.steps(), vec![]);
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
}

// ---------------------------------------------------------------------------------------------
// Conflicts

#[test]
fn a_chain_in_conflict_copies_its_takes_and_touches_no_recording() {
    // Two full files on the card: one recording, cut short.
    let mut files = two_recordings();
    let tail = files.remove(2);
    files.truncate(2);
    let rig = Rig::new(&files);
    finished(run(&rig));
    let a = rig.library.projection().recordings()[0].id;

    // Another recording claims the second file's take.
    let second = rig
        .library
        .projection()
        .takes(None)
        .into_iter()
        .find(|take| take.imports[0].original_name == "260314_0099.wav")
        .unwrap();
    let z = rig.mint.recording_id();
    rig.library
        .write(
            Subject::Recording(z),
            vec![RecordingParts(vec![second.take.clone()]).encode().unwrap()],
        )
        .unwrap();
    let before = rig.library.projection().recordings();
    let writes = rig.library.writes().len();

    // The tail arrives on the card: it continues a chain whose parts are in two recordings.
    write_card_file(rig.card.path(), &tail);
    let summary = finished(run(&rig));
    assert_eq!(summary.takes_done, 1);
    assert_eq!(
        summary.conflicts,
        vec![ChainConflict {
            first_part: "260314_0098.wav".to_string(),
            recordings: {
                let mut both = vec![a, z];
                both.sort();
                both
            },
        }]
    );
    // The tail is a take; no recording was written.
    let new_writes = &rig.library.writes()[writes..];
    assert_eq!(new_writes.len(), 1);
    assert_eq!(kind(&new_writes[0].entity), "take");
    assert_eq!(rig.library.projection().recordings(), before);
    assert_eq!(rig.takes_on_disk().len(), 3);
}

// ---------------------------------------------------------------------------------------------
// Refusing to start

#[test]
fn a_card_that_is_not_registered_is_not_imported() {
    let rig = Rig::new(&two_recordings());
    rig.table.set_registry(device_registry::Registry::default());
    let (error, progress) = failed(run(&rig));
    assert!(
        matches!(error, ImportError::NotRegistered { .. }),
        "{error:?}"
    );
    assert_eq!(progress, None);
    assert_eq!(rig.admin_log(), Vec::<String>::new(), "not even mounted");
}

#[test]
fn a_card_with_another_cards_marker_is_not_imported() {
    let rig = Rig::new(&two_recordings());
    let other: DeviceId = "0a5a3f6e-6a43-4e5b-8f0e-0d0d9a7f5b11".parse().unwrap();
    device_registry::write_marker(rig.card.path(), other).unwrap();
    let (error, _) = failed(run(&rig));
    assert_eq!(error, ImportError::MarkerMismatch);
    assert_eq!(rig.library.writes(), vec![]);
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
}

#[test]
fn a_device_held_for_another_medium_is_a_changed_medium() {
    let rig = Rig::new(&two_recordings());
    let _held = rig
        .mounts
        .lease(&rig.target.device, Some(DiskSeq::new(2)))
        .unwrap();
    let (error, _) = failed(run(&rig));
    assert_eq!(error, ImportError::MediumChanged);
}

// ---------------------------------------------------------------------------------------------
// Stop

#[test]
fn a_stop_is_seen_between_buffers_and_drops_the_copy_in_progress() {
    // 1 600 000 frames is 9.6 MB: three 4 MiB buffers to copy.
    let rig = Rig::new(&[CardFileSpec::new("260314_0098.wav", 1_600_000, 1, 0)]);
    let control = Arc::clone(&rig.control);
    let probe = Probe::on_progress(move |progress| {
        if let Some(CurrentTake {
            phase: Phase::Copying { done, .. },
            ..
        }) = &progress.current
        {
            if done.bytes() > 0 {
                control.cancel(Cancel::Stop);
            }
        }
    });
    let status = rig.importer.run_once(&rig.target, &rig.control, &probe);
    let ImportStatus::Stopped(progress) = status else {
        panic!("expected Stopped, got {status:?}");
    };
    assert_eq!(progress.takes_done, 0);
    assert_eq!(
        progress.bytes_done,
        ByteSize::new(0),
        "the dropped copy is not counted"
    );
    // The copy stopped after one buffer, not after all three.
    let copied: Vec<u64> = probe
        .progress()
        .iter()
        .filter_map(|p| match &p.current {
            Some(CurrentTake {
                phase: Phase::Copying { done, .. },
                ..
            }) => Some(done.bytes()),
            _ => None,
        })
        .collect();
    assert_eq!(copied.last(), Some(&(4 * 1024 * 1024)));
    // No facts for a partial take, and nothing left behind.
    assert_eq!(rig.library.writes(), vec![]);
    assert_eq!(rig.takes_on_disk(), Vec::<String>::new());
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
}

// ---------------------------------------------------------------------------------------------
// The lease is shared

#[test]
fn the_card_cannot_be_registered_while_it_is_being_imported() {
    let rig = Rig::new(&two_recordings());
    let mounts = Arc::clone(&rig.mounts);
    type Refused = Vec<Result<crate::hardware::Written, MountError>>;
    let refused: Arc<Mutex<Refused>> = Arc::default();
    let seen = Arc::clone(&refused);
    // While a take is being copied: the card is given back as soon as the last one is, and the
    // finishing stage goes on without it.
    let probe = Probe::on_progress(move |progress| {
        // Only while the card is being read (a staged copy waiting to be taken is not).
        let reading = matches!(
            &progress.current,
            Some(CurrentTake { phase: Phase::Copying { done, total }, .. }) if done < total
        );
        if !reading {
            return;
        }
        let id: DeviceId = "0a5a3f6e-6a43-4e5b-8f0e-0d0d9a7f5b11".parse().unwrap();
        seen.lock().unwrap().push(mounts.write_marker(
            &KernelName::new("sda1").unwrap(),
            id,
            DiskSeq::new(1),
        ));
    });
    finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    let refused = refused.lock().unwrap();
    assert!(!refused.is_empty());
    for answer in refused.iter() {
        assert_eq!(
            answer,
            &Err(MountError::Leased {
                device: KernelName::new("sda1").unwrap()
            })
        );
    }
    // The marker on the card is the one it was registered with.
    assert_eq!(read_marker(rig.card.path()), Some(device_id()));
}

/// What the admin service was asked while a status request was answered, and the answer.
type Answer = (Vec<String>, source_protocol::SourceResponse);

#[test]
fn a_status_request_during_the_import_asks_the_admin_service_for_no_mount() {
    let rig = Rig::new(&two_recordings());
    let registry_dir = tempfile::tempdir().unwrap();
    let service = crate::service::UsbService::new(
        Arc::clone(&rig.mounts),
        rig.table.clone(),
        device_registry::RegistryStore::new(registry_dir.path().join("registry.json")),
        Arc::<crate::register::testing::FixedMint>::default(),
        crate::handlers::RecordingsHandlers {
            adopts: rig.adopts(),
            imports: rig.supervisor(),
            metadata: crate::metadata::MetadataWriter::new(rig.library.clone(), rig.covers()),
            bin: crate::bin::RecordingBin::new(
                rig.library.clone(),
                rig.layout(),
                Arc::clone(&rig.slot),
            ),
            renders: crate::render::worker::RenderSupervisor::new(
                Arc::new(crate::render::RenderJob::new(
                    rig.library.clone(),
                    rig.layout(),
                    rig.covers(),
                    crate::render::testing::quiet(),
                )),
                Arc::clone(&rig.slot),
            ),
        },
        crate::drive_import::DriveImporter::new(
            Arc::clone(&rig.mounts),
            rig.table.clone(),
            Arc::new(crate::drive_import::library::fake::FakeImportLibrary::default()),
            Arc::clone(&rig.slot),
            registry_dir.path().join("inbox"),
            None,
        ),
        Arc::clone(&rig.control),
    );
    let answers: Arc<Mutex<Vec<Answer>>> = Arc::default();
    let seen = Arc::clone(&answers);
    let mounts = Arc::clone(&rig.mounts);
    let probe = Probe::on_step(move |step, _| {
        if step == Step::Copied {
            mounts.hardware().clear_log();
            let request = serde_json::to_vec(&source_protocol::SourceRequest::Devices(
                usb_protocol::DevicesRequest::GetDeviceStatus {
                    device: "sda1".parse().unwrap(),
                },
            ))
            .unwrap();
            let response = service.answer(&request);
            seen.lock()
                .unwrap()
                .push((mounts.hardware().log(), response));
        }
    });
    finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    let answers = answers.lock().unwrap();
    assert_eq!(answers.len(), 4, "once per take");
    for (log, response) in answers.iter() {
        let mounted: Vec<_> = log
            .iter()
            .filter(|entry| entry.starts_with("mount") || entry.starts_with("unmount"))
            .collect();
        assert_eq!(
            mounted,
            Vec::<&String>::new(),
            "the lease is shared: {log:?}"
        );
        let source_protocol::SourceResponse::Devices(usb_protocol::DevicesResponse::DeviceStatus {
            status,
        }) = response
        else {
            panic!("expected a device status, got {response:?}");
        };
        assert!(
            matches!(status.detail, usb_protocol::DeviceDetail::Recordings { .. }),
            "{:?}",
            status.detail
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The progress that is reported

#[test]
fn progress_counts_takes_and_bytes_and_names_what_is_being_done() {
    let rig = Rig::new(&two_recordings());
    let probe = Probe::default();
    finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    let reports = probe.progress();
    let first = reports.first().unwrap();
    assert_eq!((first.takes_new, first.takes_known), (4, 0));
    let total: u64 = two_recordings().iter().map(|f| f.wav.len() as u64).sum();
    assert_eq!(first.bytes_total, ByteSize::new(total));
    assert_eq!((&first.current, &first.finishing), (&None, &None));

    // Every phase of the third take is reported, in order: its copy by the copying stage in
    // `current`, then what the finishing stage does to it in `finishing`. The stages report
    // each their own take, so what is looked at is the take, not the order of the reports.
    let of_take = |take: usize| -> Vec<(&'static str, Option<ByteSize>)> {
        let mut seen = Vec::new();
        for report in &reports {
            for current in [&report.current, &report.finishing].into_iter().flatten() {
                if current.number != take {
                    continue;
                }
                let phase = match current.phase {
                    Phase::Copying { .. } => "copying",
                    Phase::Encoding => "encoding",
                    Phase::Verifying => "verifying",
                    Phase::Storing => "storing",
                };
                seen.push((phase, current.bytes));
            }
        }
        seen.dedup();
        seen
    };
    let third = two_recordings()[2].wav.len() as u64;
    let bytes = Some(ByteSize::new(third));
    assert_eq!(
        of_take(3),
        [("copying", bytes), ("encoding", bytes), ("storing", bytes)]
    );
    // What is copied is never what is being finished, at the same moment.
    for report in &reports {
        if let (Some(copying), Some(finishing)) = (&report.current, &report.finishing) {
            assert!(copying.number > finishing.number, "{report:?}");
        }
    }

    let last = reports.last().unwrap();
    assert_eq!(last.takes_done, 4);
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!((&last.current, &last.finishing), (&None, &None));
    // The bytes copied never go back, and the takes done never go back.
    for pair in reports.windows(2) {
        assert!(pair[0].bytes_done <= pair[1].bytes_done);
        assert!(pair[0].takes_done <= pair[1].takes_done);
    }
}

#[test]
fn the_last_done_take_is_set_as_each_take_completes_and_not_before() {
    let files = two_recordings();
    let rig = Rig::new(&files);
    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));

    // The summary carries the final take, for a client that never saw it as progress.
    let records = probe.records();
    let progress = probe.progress();
    let last = records.last().unwrap();
    assert_eq!(
        summary.last_done.as_ref().map(|d| d.name.as_str()),
        Some(last.name.as_str())
    );
    assert_eq!(records.len(), 4);
    assert_eq!(progress.first().unwrap().last_done, None);
    for (done, record) in records.iter().enumerate().map(|(i, r)| (i + 1, r)) {
        let len = files
            .iter()
            .find(|f| f.name == record.name)
            .unwrap()
            .wav
            .len() as u64;
        let expected = DoneTake {
            name: record.name.clone(),
            stored: StoredAs::Flac,
            bytes: ByteSize::new(len),
            seconds: record.total.as_secs_f64().round() as u64,
            finish_seconds: Some(record.finish.as_secs_f64().round() as u64),
            // The default encoder runs on one core.
            budget: Some(Budget::Quiet),
        };
        let reports: Vec<&ImportProgress> =
            progress.iter().filter(|p| p.takes_done == done).collect();
        assert!(!reports.is_empty(), "no report with {done} done");
        for report in reports {
            assert_eq!(report.last_done.as_ref(), Some(&expected), "{done} done");
        }
    }
}

/// The library, where each write takes the clock some time: 9 s for a take, 19 s for a recording.
struct SlowLibrary {
    inner: Arc<library::fake::FakeLibrary>,
    clock: Arc<retry::FakeClock>,
}

impl RecordingsLibrary for SlowLibrary {
    fn list_takes(&self, device: Option<&SourceDevice>) -> Result<Vec<TakeRow>, LibraryError> {
        self.inner.list_takes(device)
    }

    fn list_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
        self.inner.list_recordings()
    }

    fn list_binned_recordings(&self) -> Result<Vec<RecordingInfo>, LibraryError> {
        self.inner.list_binned_recordings()
    }

    fn write(&self, subject: Subject, facts: Vec<ServiceValue>) -> Result<(), LibraryError> {
        let seconds = match subject {
            Subject::Recording(_) => 19,
            _ => 9,
        };
        self.clock.advance(Duration::from_secs(seconds));
        self.inner.write(subject, facts)
    }

    fn write_user_edit(
        &self,
        subject: Subject,
        facts: Vec<ServiceValue>,
    ) -> Result<(), LibraryError> {
        self.inner.write_user_edit(subject, facts)
    }
}

/// An importer over the rig's card and library, whose store, library writes and own timings all
/// run on `clock`.
fn importer_on(
    rig: &Rig,
    clock: &Arc<retry::FakeClock>,
) -> Importer<crate::hardware::fake::FakeHardware> {
    importer_reading(rig, clock, clock.clone())
}

/// Reads of the clock that are not the copying stage's open the latch (the first of them is the
/// finishing stage asking for its first take): the test lets time pass only after that.
struct SignalClock {
    clock: Arc<retry::FakeClock>,
    finishing_asked: Latch,
}

impl Clock for SignalClock {
    fn elapsed(&self) -> Duration {
        if std::thread::current().name() != Some("usb-import-copy") {
            self.finishing_asked.open();
        }
        self.clock.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        self.clock.sleep(duration);
    }
}

/// Like [`importer_on`], timing by `timing`, which reads `clock`.
fn importer_reading(
    rig: &Rig,
    clock: &Arc<retry::FakeClock>,
    timing: Arc<dyn Clock + Send + Sync>,
) -> Importer<crate::hardware::fake::FakeHardware> {
    let layout = rig.layout();
    let store_clock = Arc::clone(&timing);
    let open_store: StoreFactory = Box::new(move || {
        TakeStore::open(layout.clone(), lossless_encoder::Encoder::new()).map(|store| {
            store
                .with_free_space(|_| Ok(ByteSize::from_tb(1)))
                .with_clock(store_clock.clone())
        })
    });
    let library = SlowLibrary {
        inner: Arc::clone(&rig.library),
        clock: Arc::clone(clock),
    };
    Importer::new(
        Arc::clone(&rig.mounts),
        rig.table.clone(),
        open_store,
        Arc::new(library),
        rig.mint.clone(),
    )
    .with_rules(rules())
    .with_clock(timing)
}

fn names_of(record: &TakeRecord) -> Vec<&'static str> {
    record.phases.iter().map(|p| p.phase).collect()
}

#[test]
fn a_flac_take_carries_every_phase_with_the_durations_of_the_injected_clock() {
    let file = CardFileSpec::new("260314_0102.wav", 3_000, 4, 600);
    let len = file.wav.len() as u64;
    let rig = Rig::new(&[file]);
    // Nothing moves this clock but the test: the copy (3 s, at its one buffer), what the
    // copying stage does after it (5 s, then 7 s: the take is ready after the first and handed
    // after the second) and the library (9 and 19 s a write). The finishing stage waited for the
    // take from the start of the run, and took it 15 s on; it held the take for the 28 s of the
    // library.
    let clock = Arc::new(retry::FakeClock::default());
    let (on_copy, on_step) = (Arc::clone(&clock), Arc::clone(&clock));
    // Time passes only once the finishing stage has asked for its take: it waits from then on.
    let asked = Latch::new();
    let timing = Arc::new(SignalClock {
        clock: Arc::clone(&clock),
        finishing_asked: asked.clone(),
    });
    // The copy stays `current` until the hand-over returns, and every report of the finishing
    // stage says so: the copy takes its 3 s once, at the report of its one buffer.
    let copied = std::sync::atomic::AtomicBool::new(false);
    let probe = Probe::on_progress(move |progress| {
        if let Some(CurrentTake {
            phase: Phase::Copying { done, .. },
            ..
        }) = &progress.current
        {
            if done.bytes() > 0 && !copied.swap(true, std::sync::atomic::Ordering::SeqCst) {
                asked.wait();
                on_copy.advance(Duration::from_secs(3));
            }
        }
    })
    .and_on_step(move |step, _| match step {
        Step::Copied => on_step.advance(Duration::from_secs(5)),
        Step::Staged => on_step.advance(Duration::from_secs(7)),
        _ => {}
    });
    let importer = importer_reading(&rig, &clock, timing);
    let (status, probe) = run_on(Arc::new(importer), &rig, probe);
    assert_eq!(finished(status).takes_done, 1);

    let records = probe.records();
    let [record] = records.as_slice() else {
        panic!("expected one take, got {records:?}");
    };
    let phases = names_of(record);
    assert_eq!(
        phases,
        [
            "copy",
            "handoff",
            "idle",
            "read_source",
            "tag_facts_source",
            "encode",
            "tag",
            "stream_info",
            "pcm_hash_flac",
            "rebuild",
            "hash_rebuilt",
            "hash_flac",
            "check_tags",
            "sync_flac",
            "promote",
            "take_facts",
            "recording_facts",
        ]
    );
    for timing in &record.phases {
        let expected = match timing.phase {
            "copy" => 3,
            "handoff" => 7,
            "idle" => 15,
            "take_facts" => 9,
            "recording_facts" => 19,
            // The encoder and the store take no time on a clock that nothing moves.
            _ => 0,
        };
        assert_eq!(
            timing.elapsed,
            Duration::from_secs(expected),
            "{}",
            timing.phase
        );
    }
    assert_eq!(record.stored, StoredAs::Flac);
    assert_eq!(record.bytes, len);
    // From the start of the take's copy to its facts; and what the finishing stage had of it.
    assert_eq!(record.total, Duration::from_secs(15 + 28));
    assert_eq!(record.finish, Duration::from_secs(28));

    let done = probe.progress().last().unwrap().last_done.clone().unwrap();
    assert_eq!(
        done,
        DoneTake {
            name: "260314_0102.wav".into(),
            stored: StoredAs::Flac,
            bytes: ByteSize::new(len),
            seconds: 43,
            finish_seconds: Some(28),
            budget: Some(Budget::Quiet),
        }
    );
}

#[test]
fn a_wav_kept_as_it_is_carries_the_phases_the_encoder_got_to_and_its_own() {
    let rig = Rig::new(&[three_channel_take("260314_0098.wav", 0)]);
    let clock = Arc::new(retry::FakeClock::default());
    let probe = Probe::default();
    finished(importer_on(&rig, &clock).run_once(&rig.target, &rig.control, &probe));

    let records = probe.records();
    let [record] = records.as_slice() else {
        panic!("expected one take, got {records:?}");
    };
    assert_eq!(
        names_of(record),
        [
            // Three channels: the audio could not be hashed while it was copied, so the encoder
            // is not asked (no `read_source`).
            "copy",
            "handoff",
            "idle",
            "hash_staged",
            "sync_wav",
            "identify",
            "promote",
            "take_facts",
            "recording_facts"
        ]
    );
    assert_eq!(record.stored, StoredAs::Wav);
    let done = probe.progress().last().unwrap().last_done.clone().unwrap();
    assert_eq!(done.stored, StoredAs::Wav);
    // The encoder was asked nothing of its budget: none ran.
    assert_eq!(done.budget, None);
}

#[test]
fn a_take_stored_already_carries_its_copy_and_its_import_record_only() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    write_card_file(
        rig.card.path(),
        &CardFileSpec::new("260314_0120.wav", FULL_FRAMES, 1, 7_200),
    );
    let clock = Arc::new(retry::FakeClock::default());
    let probe = Probe::default();
    finished(importer_on(&rig, &clock).run_once(&rig.target, &rig.control, &probe));

    let records = probe.records();
    let [record] = records.as_slice() else {
        panic!("expected one take, got {records:?}");
    };
    assert_eq!(
        &names_of(record)[..4],
        ["copy", "handoff", "idle", "take_facts"]
    );
    assert!(!names_of(record).contains(&"encode"));
    assert_eq!(record.stored, StoredAs::Flac);
}

// ---------------------------------------------------------------------------------------------
// The two stages

#[test]
fn the_next_take_is_copied_while_the_one_before_it_is_finished() {
    let rig = Rig::new(&two_recordings());
    let staged = Latch::new();
    let (opened, waits) = (staged.clone(), staged);
    // The finishing stage cannot go on with the first take until the copying stage has the
    // second staged: the two stages in turn on one thread would wait for ever.
    let probe = Probe::on_step(move |step, name| match (step, name) {
        (Step::Staged, "260314_0099.wav") => opened.open(),
        (Step::Encoded, "260314_0098.wav") => waits.wait(),
        _ => {}
    });
    let (status, _) = run_with(&rig, probe);
    assert_eq!(finished(status).takes_done, 4);
    assert_eq!(rig.takes_on_disk().len(), 4);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

#[test]
fn a_fault_at_each_finishing_step_while_the_next_take_is_staged_is_healed_by_a_rerun() {
    let reference = Rig::new(&two_recordings());
    finished(run(&reference));

    for step in [
        Step::Encoded,
        Step::Stored,
        Step::TakeFactsWritten,
        Step::RecordingFactsWritten,
    ] {
        let rig = Rig::new(&two_recordings());
        let staged = Latch::new();
        let (opened, waits) = (staged.clone(), staged);
        // The fault comes when the copying stage has the next take of the chain staged, and is
        // waiting for the finishing stage to take it.
        let probe = Probe::aborting_at(step, "260314_0098.wav").and_on_step(move |at, name| {
            if at == Step::Staged && name == "260314_0099.wav" {
                opened.open();
            }
            if at == step && name == "260314_0098.wav" {
                waits.wait();
            }
        });
        let (status, probe) = run_with(&rig, probe);
        let (error, _) = failed(status);
        assert!(
            matches!(error, ImportError::Environment { .. }),
            "{step:?}: {error:?}"
        );
        assert!(
            probe
                .steps()
                .contains(&(Step::Staged, "260314_0099.wav".to_string())),
            "{step:?}: the next take was not staged"
        );
        assert!(
            !rig.staging_on_disk().is_empty(),
            "{step:?} left nothing in staging/"
        );
        assert_eq!(
            rig.admin_log().last().map(String::as_str),
            Some("unmount sda1")
        );

        let restarted = Arc::new(rig.restarted());
        restarted.store().sweep().expect("the startup sweep");
        let (status, _) = run_on(restarted, &rig, Probe::default());
        let summary = finished(status);
        assert_eq!(summary.failed, vec![], "{step:?}");

        assert_eq!(
            rig.library.projection(),
            reference.library.projection(),
            "{step:?}: the same facts as an import that was not interrupted"
        );
        assert_eq!(rig.takes_on_disk(), reference.takes_on_disk(), "{step:?}");
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new(), "{step:?}");
        for (key, count) in imports_by_device_and_name(&rig) {
            assert_eq!(count, 1, "{step:?}: {key:?} was imported more than once");
        }
        assert_eq!(imports_by_device_and_name(&rig).len(), 4, "{step:?}");
    }
}

#[test]
fn an_error_of_the_finishing_stage_ends_the_copying_stage_that_waits_to_hand_over() {
    let rig = Rig::new(&two_recordings());
    let staged = Latch::new();
    let (opened, waits) = (staged.clone(), staged);
    let library = Arc::clone(&rig.library);
    // The copying stage has the second take staged and offers it; the library goes down while
    // the finishing stage is still with the first.
    let probe = Probe::on_step(move |step, name| match (step, name) {
        (Step::Staged, "260314_0099.wav") => opened.open(),
        (Step::Stored, "260314_0098.wav") => {
            waits.wait();
            library.fail_writes(true);
        }
        _ => {}
    });
    let (status, _) = run_with(&rig, probe);
    let (error, _) = failed(status);
    assert!(matches!(error, ImportError::Library { .. }), "{error:?}");
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
    assert_eq!(rig.library.projection().takes(None), vec![]);
}

#[test]
fn a_chain_that_fails_in_the_finishing_stage_drops_its_next_part_that_is_staged_already() {
    let rig = Rig::new(&two_recordings());
    let staged = Latch::new();
    let (opened, waits) = (staged.clone(), staged);
    // The first part's take cannot be stated; the second part is staged by then.
    let probe = Probe::on_step(move |step, name| match (step, name) {
        (Step::Staged, "260314_0099.wav") => opened.open(),
        (Step::Encoded, "260314_0098.wav") => waits.wait(),
        _ => {}
    });
    let importer = rig
        .restarted()
        .with_take_fault(|name| name == "260314_0098.wav");
    let (status, probe) = run_on(Arc::new(importer), &rig, probe);
    let summary = finished(status);

    assert_eq!(summary.failed.len(), 1, "{:?}", summary.failed);
    assert_eq!(summary.failed[0].name, "260314_0098.wav");
    assert!(
        summary.failed[0].cause.contains("cannot state the take"),
        "{}",
        summary.failed[0].cause
    );
    // The single of the other chain was imported; nothing of the failed chain was stated, and
    // its second part, which was staged, was dropped and never stated.
    assert_eq!(summary.takes_done, 1);
    assert_eq!(
        recordings_by_name(&rig),
        [vec!["260314_0102.wav".to_string()]]
    );
    assert_eq!(rig.library.writes().len(), 2, "its take and its recording");
    assert_eq!(
        probe.finish_steps_of("260314_0099.wav"),
        vec![],
        "dropped, not finished"
    );
    // Nor was the rest of the chain copied.
    assert_eq!(probe.steps_of("260314_0100.wav"), vec![]);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

#[test]
fn a_part_that_fails_in_the_copying_stage_stops_its_chain_in_plan_order_and_the_next_goes_on() {
    let rig = Rig::new(&two_recordings());
    let card = rig.card.path().to_path_buf();
    // The recorder rewrites the second file after it was listed, while the first is the
    // finishing stage's (the copying stage reaches this just before it looks at the second).
    let probe = Probe::on_step(move |step, name| {
        if step == Step::Handed && name == "260314_0098.wav" {
            write_card_file(&card, &CardFileSpec::new("260314_0099.wav", 4_700, 9, 1));
        }
    });
    let (status, probe) = run_with(&rig, probe);
    let summary = finished(status);
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].name, "260314_0099.wav");
    assert_eq!(summary.takes_done, 2);
    assert_eq!(
        recordings_by_name(&rig),
        [
            vec!["260314_0102.wav".to_string()],
            vec!["260314_0098.wav".to_string()],
        ]
    );
    // The failure is said where it is in the plan: after the take before it was done.
    let first_failed = probe
        .progress()
        .into_iter()
        .find(|progress| !progress.failed.is_empty())
        .expect("a report with the failure");
    assert_eq!(first_failed.takes_done, 1);
    // The rest of the chain was not copied, and the failed part was never staged.
    assert_eq!(probe.steps_of("260314_0099.wav"), vec![]);
    assert_eq!(probe.steps_of("260314_0100.wav"), vec![]);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

#[test]
fn two_chains_state_their_facts_in_plan_order_whatever_the_stages_do() {
    let rig = Rig::new(&two_recordings());
    let staged = Latch::new();
    let (opened, waits) = (staged.clone(), staged);
    // The copying stage is a take ahead when the finishing stage is held.
    let probe = Probe::on_step(move |step, name| match (step, name) {
        (Step::Staged, "260314_0099.wav") => opened.open(),
        (Step::TakeFactsWritten, "260314_0098.wav") => waits.wait(),
        _ => {}
    });
    let (status, _) = run_with(&rig, probe);
    finished(status);

    let writes = rig.library.writes();
    let rows = rig.library.projection().takes(None);
    let name_of = |entity: &str| {
        rows.iter()
            .find(|row| row.take.as_str() == entity)
            .expect("a take that was stated")
            .imports[0]
            .original_name
            .clone()
    };
    let takes: Vec<String> = writes
        .iter()
        .filter(|w| kind(&w.entity) == "take")
        .map(|w| name_of(&w.entity))
        .collect();
    assert_eq!(
        takes,
        [
            "260314_0098.wav",
            "260314_0099.wav",
            "260314_0100.wav",
            "260314_0102.wav"
        ]
    );
    // All of the first recording's writes come before any of the second's.
    let mut recordings: Vec<&str> = writes
        .iter()
        .filter(|w| kind(&w.entity) == "recording")
        .map(|w| w.entity.as_str())
        .collect();
    assert_eq!(recordings.len(), 4);
    recordings.dedup();
    assert_eq!(
        recordings.len(),
        2,
        "the recordings were stated by turns: {recordings:?}"
    );
    assert_eq!(recordings[0], first_recording(&rig).entity());
}

#[test]
fn staging_holds_at_most_two_takes_and_one_unfinished_copy_at_every_finishing_step() {
    // Six full files in one chain: the copying stage has a take to copy at every step.
    let names = [
        "260314_0098.wav",
        "260314_0099.wav",
        "260314_0100.wav",
        "260314_0101.wav",
        "260314_0102.wav",
        "260314_0103.wav",
    ];
    let files: Vec<CardFileSpec> = names
        .iter()
        .zip(1u32..)
        .map(|(name, seed)| CardFileSpec::new(name, FULL_FRAMES, seed, u64::from(seed)))
        .collect();
    let rig = Rig::new(&files);
    let staging = rig.layout().staging();
    let seen: Arc<Mutex<Vec<(usize, usize)>>> = Arc::default();
    let observed = Arc::clone(&seen);
    let probe = Probe::on_step(move |step, _| {
        if COPY_STEPS.contains(&step) {
            return;
        }
        // Whether a copy is unfinished at a step depends on how far the copying thread got:
        // counted without a branch of its own, so every run goes through the same lines.
        let (partials, complete): (Vec<String>, Vec<String>) = std::fs::read_dir(&staging)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .partition(|name| name.ends_with(".partial"));
        let partials = partials.len();
        let takes: std::collections::BTreeSet<String> = complete
            .iter()
            .map(|name| name.split('.').next().unwrap().to_string())
            .collect();
        observed.lock().unwrap().push((takes.len(), partials));
    });
    let (status, _) = run_with(&rig, probe);
    assert_eq!(finished(status).takes_done, 6);

    let seen = seen.lock().unwrap();
    // Four steps for each of the six takes.
    assert_eq!(seen.len(), 24);
    for (takes, partials) in seen.iter() {
        // The rendezvous: the take being finished and one copy, staged or not yet complete.
        assert!(
            takes + partials <= 2,
            "{takes} takes and {partials} unfinished copies in staging/"
        );
    }
}

#[test]
fn the_space_an_import_needs_is_three_quarters_of_the_copies_four_times_the_largest_and_a_gib() {
    let files = two_recordings();
    let lens: Vec<u64> = files.iter().map(|f| f.wav.len() as u64).collect();
    let need = lens.iter().map(|len| len * 3 / 4).sum::<u64>()
        + 4 * lens.iter().max().unwrap()
        + (1 << 30);
    let rig = Rig::new(&files);

    // One byte short is refused, and nothing is done.
    let tight = rig.restarted_with_free(need - 1);
    let probe = Probe::default();
    let (error, _) = failed(tight.run_once(&rig.target, &rig.control, &probe));
    assert_eq!(
        error,
        ImportError::NotEnoughSpace {
            need: ByteSize::new(need),
            free: ByteSize::new(need - 1)
        }
    );
    assert_eq!(probe.steps(), vec![], "nothing was copied");
    assert_eq!(rig.library.writes(), vec![]);
    assert_eq!(rig.takes_on_disk(), Vec::<String>::new());

    // Exactly enough is accepted.
    let exact = rig.restarted_with_free(need);
    let summary = finished(exact.run_once(&rig.target, &rig.control, &Probe::default()));
    assert_eq!(summary.takes_done, 4);
}

#[test]
fn the_card_is_unmounted_before_the_poll_thread_is_told_it_is_given_back() {
    for tight in [false, true] {
        let rig = Rig::new(&two_recordings());
        let disk = rig.target.disk.clone();
        let running = rig.control.begin(&disk).expect("nothing else runs");
        let reading: Arc<Mutex<Vec<bool>>> = Arc::default();
        let (control, seen) = (Arc::clone(&rig.control), Arc::clone(&reading));
        let watched = disk.clone();
        rig.mounts.hardware().on_unmount(move |_| {
            seen.lock().unwrap().push(control.is_reading(&watched));
        });

        // Whether the copying stage gives the card back, or the run ends before there is one.
        let importer = if tight {
            rig.restarted_with_free(1_000_000)
        } else {
            rig.restarted()
        };
        importer.run_once(&rig.target, &rig.control, &Probe::default());

        assert_eq!(
            *reading.lock().unwrap(),
            [true],
            "tight {tight}: the card was still marked as read when it was unmounted"
        );
        assert!(
            !rig.control.is_reading(&disk),
            "tight {tight}: and is given back once it is"
        );
        assert!(rig.control.is_running(), "the run itself is not over");
        drop(running);
    }
}

// ---------------------------------------------------------------------------------------------
// Recordings in the bin, and the restore of a purged one (ADR-039 §11)

fn restore(rig: &Rig, id: RecordingId, probe: &Probe) -> ImportStatus {
    rig.importer
        .run_restore(&rig.target, id, &rig.control, probe)
}

fn skipped(
    first_part: &str,
    recording: RecordingId,
    reason: SkipReason,
) -> recordings_protocol::SkippedChain {
    recordings_protocol::SkippedChain {
        first_part: first_part.into(),
        recording,
        reason,
    }
}

/// What the library was told after the `from`th write: the kind of entity and the keys.
fn writes_since(rig: &Rig, from: usize) -> Vec<(&'static str, Vec<String>)> {
    rig.library.writes()[from..]
        .iter()
        .map(|write| (kind(&write.entity), write.keys.clone()))
        .collect()
}

/// A card of the two full files of a recording; its tail is added by the test.
fn two_full_files() -> Vec<CardFileSpec> {
    vec![
        CardFileSpec::new("260314_0098.wav", FULL_FRAMES, 1, 0),
        CardFileSpec::new("260314_0099.wav", FULL_FRAMES, 2, 1),
    ]
}

fn tail() -> CardFileSpec {
    CardFileSpec::new("260314_0100.wav", 2_400, 3, 2)
}

#[test]
fn a_binned_recordings_chain_is_not_imported_and_its_new_continuation_is_not_added() {
    let rig = Rig::new(&two_full_files());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    assert_eq!(parts_of(&rig, id).len(), 2);
    state_fact(&rig, id, music_facts::Lifecycle::Binned);
    // The recorder's tail of the recording arrives on the card.
    write_card_file(rig.card.path(), &tail());
    let (writes, blobs) = (rig.library.writes().len(), rig.takes_on_disk());

    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    assert_eq!((summary.takes_done, summary.takes_known), (0, 0));
    assert_eq!(
        summary.skipped,
        [skipped("260314_0098.wav", id, SkipReason::Binned)]
    );
    // Not a byte copied, not a fact written, and the hidden recording has the parts it had.
    assert_eq!(probe.steps(), vec![]);
    assert_eq!(rig.library.writes().len(), writes);
    assert_eq!(rig.takes_on_disk(), blobs);
    assert_eq!(parts_of(&rig, id).len(), 2);
    assert!(imports_by_device_and_name(&rig)
        .iter()
        .all(|((_, name), _)| name != "260314_0100.wav"));
    // The status said so while it ran, too.
    assert_eq!(probe.progress()[0].skipped, summary.skipped);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

#[test]
fn a_purged_recordings_chain_is_not_imported_either_and_its_known_takes_are_not_copied_back() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    purge(&rig, id);
    let (writes, blobs) = (rig.library.writes().len(), rig.takes_on_disk());
    assert_eq!(blobs.len(), 1, "only the other recording's take is left");

    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    // A normal import knows the purged takes by their import records and copies none of them.
    assert_eq!((summary.takes_done, summary.takes_known), (0, 1));
    assert_eq!(
        summary.skipped,
        [skipped("260314_0098.wav", id, SkipReason::Purged)]
    );
    assert_eq!(probe.steps(), vec![]);
    assert_eq!(rig.library.writes().len(), writes);
    assert_eq!(rig.takes_on_disk(), blobs);
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Purged
    );
}

#[test]
fn a_selected_take_of_a_skipped_chain_copies_nothing_and_says_why() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    state_fact(&rig, id, music_facts::Lifecycle::Binned);
    let writes = rig.library.writes().len();
    let summary = finished(run_recording(&rig, "260314_0099", &Probe::default()));
    assert_eq!(summary.takes_done, 0);
    assert_eq!(
        summary.skipped,
        [skipped("260314_0098.wav", id, SkipReason::Binned)]
    );
    assert_eq!(rig.library.writes().len(), writes);
}

#[test]
fn a_copy_of_a_take_of_a_binned_recording_is_not_added_to_it_or_made_a_recording_of_its_own() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let lone = recording_id(&rig, "260314_0102.wav");
    state_fact(&rig, lone, music_facts::Lifecycle::Binned);
    // The very same audio under another name: no import record knows it, so the planner cannot
    // tell, and only the copy shows it is a take that the bin holds.
    write_card_file(
        rig.card.path(),
        &CardFileSpec::new("260314_0300.wav", 3_000, 4, 900),
    );
    let recordings = all_recordings(&rig).len();
    let parts = parts_of(&rig, lone);

    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    // The lone take's own chain is skipped by the plan; the copy of it, by the finishing stage.
    assert_eq!(
        summary.skipped,
        [
            skipped("260314_0102.wav", lone, SkipReason::Binned),
            skipped("260314_0300.wav", lone, SkipReason::Binned),
        ]
    );
    assert_eq!(
        all_recordings(&rig).len(),
        recordings,
        "no recording of its own"
    );
    assert_eq!(
        parts_of(&rig, lone),
        parts,
        "and none added to the binned one"
    );
    // It was copied and found stored: nothing was encoded or stored again.
    assert!(!probe.steps_of("260314_0300.wav").contains(&Step::Stored));
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    // The card file is imported all the same, so the next run knows it and skips it by the plan.
    let again = finished(run(&rig));
    assert_eq!(
        again.skipped.len(),
        2,
        "both chains are skipped by the plan now"
    );
    assert_eq!(all_recordings(&rig).len(), recordings);
}

#[test]
fn a_copy_of_a_purged_recordings_take_does_not_bring_its_audio_back_as_a_new_recording() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let lone = recording_id(&rig, "260314_0102.wav");
    purge(&rig, lone);
    write_card_file(
        rig.card.path(),
        &CardFileSpec::new("260314_0300.wav", 3_000, 4, 900),
    );
    let (blobs, recordings) = (rig.takes_on_disk().len(), all_recordings(&rig).len());

    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    // The same audio under another name: the library knows the take of it, whose recording is
    // purged. Nothing is encoded or stored, no recording is made, and the chain is reported.
    assert_eq!(summary.takes_done, 0);
    assert_eq!(
        summary.skipped,
        [
            skipped("260314_0102.wav", lone, SkipReason::Purged),
            skipped("260314_0300.wav", lone, SkipReason::Purged),
        ]
    );
    let steps = probe.steps_of("260314_0300.wav");
    assert!(!steps.contains(&Step::Encoded) && !steps.contains(&Step::Stored));
    assert_eq!(rig.takes_on_disk().len(), blobs, "no blob came back");
    assert_eq!(all_recordings(&rig).len(), recordings);
    assert_eq!(
        state_of(&rig, lone),
        library_ipc_protocol::RecordingState::Purged
    );
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

#[test]
fn a_known_audio_that_comes_out_as_another_take_fails_the_part_instead_of_diverging() {
    let lone = || CardFileSpec::new("260314_0300.wav", 3_000, 4, 900);
    // The WAV's hash, as the encoder of this node states it.
    let reference = Rig::new(&[lone()]);
    finished(run(&reference));
    let wav = reference.library.take_infos()[0]
        .1
        .encoded_from
        .clone()
        .expect("an encoded take names its WAV");

    // A library that holds a take of that WAV, under a hash this encoder does not make (the
    // encoder changed since), whose blob is not in the store.
    let rig = Rig::new(&[lone()]);
    let old = music_primitives::CanonicalHash::from_sha256([7; 32]);
    let info = recordings_facts::TakeInfo {
        stored: StoredAs::Flac,
        stored_bytes: 1,
        encoded_from: Some(wav),
        pcm_hash: None,
        format: None,
        frames: None,
        refusal: None,
    };
    rig.library
        .write(Subject::Content(old), vec![info.encode().unwrap()])
        .unwrap();

    let summary = finished(run(&rig));
    assert_eq!(summary.takes_done, 0);
    assert_eq!(summary.failed.len(), 1, "{:?}", summary.failed);
    assert_eq!(summary.failed[0].name, "260314_0300.wav");
    assert!(
        summary.failed[0]
            .cause
            .contains(recordings_protocol::ENCODER_CHANGED),
        "{:?}",
        summary.failed
    );
    // No recording was made of it, now or on the next run: the part fails the same way.
    assert_eq!(all_recordings(&rig).len(), 0);
    let again = finished(run(&rig));
    assert_eq!(again.failed.len(), 1);
    assert_eq!(all_recordings(&rig).len(), 0);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
}

#[test]
fn a_copy_of_an_active_recordings_lost_blob_is_stored_into_that_recording_not_a_duplicate() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let lone = recording_id(&rig, "260314_0102.wav");
    let parts = parts_of(&rig, lone);
    // The blob is lost (the recording is still active): the same audio comes on the card again.
    remove_blob(&rig, &parts[0]);
    write_card_file(
        rig.card.path(),
        &CardFileSpec::new("260314_0300.wav", 3_000, 4, 900),
    );
    let (blobs, recordings) = (rig.takes_on_disk().len(), all_recordings(&rig).len());

    let probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &probe));
    // The audio is not a duplicate of a stored take (there is no file), so it is stored; and the
    // take it comes out as is the recording's, so the copy belongs to that recording.
    assert_eq!((summary.takes_done, summary.skipped), (1, vec![]));
    assert!(probe.steps_of("260314_0300.wav").contains(&Step::Stored));
    assert_eq!(rig.takes_on_disk().len(), blobs + 1);
    assert!(rig.layout().take(&parts[0], StoredAs::Flac).exists());
    assert_eq!(
        all_recordings(&rig).len(),
        recordings,
        "no duplicate recording"
    );
    assert_eq!(parts_of(&rig, lone), parts);
    let owners: Vec<_> = rig
        .library
        .projection()
        .takes(None)
        .into_iter()
        .filter(|row| row.take == parts[0])
        .map(|row| row.recordings)
        .collect();
    assert_eq!(owners, [vec![lone]]);
}

#[test]
fn a_purged_restore_copies_every_part_back_into_the_same_recording_and_states_restored_last() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    let parts = parts_of(&rig, id);
    purge(&rig, id);
    assert_eq!(rig.takes_on_disk().len(), 1);
    let before = rig.library.writes().len();

    let probe = Probe::default();
    let summary = finished(restore(&rig, id, &probe));
    assert_eq!(
        (summary.takes_done, summary.takes_known, summary.restoring),
        (3, 0, Some(id))
    );
    assert_eq!(summary.selection, None);
    assert_eq!(summary.failed, vec![]);
    assert_eq!(summary.skipped, vec![]);
    // The same recording, with the same takes, whose blobs are all there again.
    assert_eq!(parts_of(&rig, id), parts);
    for take in &parts {
        assert!(rig.layout().take(take, StoredAs::Flac).exists(), "{take}");
    }
    assert_eq!(rig.takes_on_disk().len(), 4);
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Active
    );
    assert_eq!(all_recordings(&rig).len(), 2, "no recording was made");
    // The take facts, then `Restored`, which is the last thing written and the only fact about
    // the recording: its parts, origin and the rest were never removed.
    let written = writes_since(&rig, before);
    assert_eq!(
        written.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        ["take", "take", "take", "recording"]
    );
    assert_eq!(written[3].1, ["library.lifecycle".to_string()]);
    // The rest of the card was not touched.
    assert_eq!(probe.steps_of("260314_0102.wav"), vec![]);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    // The card was taken once more, read once and given back.
    assert_eq!(rig.admin_log()[2..], ["mount sda1", "unmount sda1"]);
}

#[test]
fn a_restore_copies_only_the_takes_whose_blob_is_missing() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    let parts = parts_of(&rig, id);
    // Purged, with one blob that did not go (or came back by itself).
    remove_blob(&rig, &parts[1]);
    state_fact(&rig, id, music_facts::Lifecycle::Purged);

    let summary = finished(restore(&rig, id, &Probe::default()));
    assert_eq!((summary.takes_done, summary.takes_known), (1, 2));
    assert!(rig.layout().take(&parts[1], StoredAs::Flac).exists());
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Active
    );
}

#[test]
fn a_restore_adds_nothing_to_the_recording_a_new_continuation_included() {
    let rig = Rig::new(&two_full_files());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    purge(&rig, id);
    write_card_file(rig.card.path(), &tail());

    let summary = finished(restore(&rig, id, &Probe::default()));
    assert_eq!(summary.takes_done, 2, "the tail is not one of its parts");
    assert_eq!(parts_of(&rig, id).len(), 2);
    assert!(imports_by_device_and_name(&rig)
        .iter()
        .all(|((_, name), _)| name != "260314_0100.wav"));
    // A normal import now takes the tail into the restored (active) recording.
    let summary = finished(run(&rig));
    assert_eq!(summary.takes_done, 1);
    assert_eq!(parts_of(&rig, id).len(), 3);
}

#[test]
fn a_restore_stopped_anywhere_before_restored_leaves_the_recording_purged_and_a_rerun_completes() {
    for crash_at in FIRST_RECORDING_PARTS {
        let rig = Rig::new(&two_recordings());
        finished(run(&rig));
        let id = recording_id(&rig, "260314_0098.wav");
        let parts = parts_of(&rig, id);
        purge(&rig, id);

        // The run ends as a crash does, after the take facts of `crash_at` are written.
        let (status, _) = run_restore_aborting(&rig, id, crash_at);
        assert_eq!(
            failed(status).0.to_string(),
            "the import was aborted by a test"
        );
        assert_eq!(
            state_of(&rig, id),
            library_ipc_protocol::RecordingState::Purged,
            "{crash_at}"
        );
        // The facts stated so far agree with the store: a take whose facts were written (the
        // takes up to the one the run ended at) has its blob, since the blob comes first.
        let crashed = FIRST_RECORDING_PARTS
            .iter()
            .position(|name| *name == crash_at)
            .unwrap();
        for take in &parts[..=crashed] {
            assert!(
                rig.layout().take(take, StoredAs::Flac).exists(),
                "{crash_at}"
            );
        }
        assert_eq!(
            parts_of(&rig, id),
            parts,
            "the recording's parts were never touched"
        );

        // Running restore again finishes it, copying what is still missing and nothing else.
        let probe = Probe::default();
        let summary = finished(restore(&rig, id, &probe));
        assert_eq!(summary.restoring, Some(id));
        assert_eq!(
            state_of(&rig, id),
            library_ipc_protocol::RecordingState::Active,
            "{crash_at}"
        );
        for take in &parts {
            assert!(
                rig.layout().take(take, StoredAs::Flac).exists(),
                "{crash_at}"
            );
        }
        assert_eq!(parts_of(&rig, id), parts);
        assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    }
}

/// A restore that ends as a crash does when the take facts of the file `take` are written.
fn run_restore_aborting(rig: &Rig, id: RecordingId, take: &'static str) -> (ImportStatus, Probe) {
    let probe = Probe::aborting_at(Step::TakeFactsWritten, take);
    let status = restore(rig, id, &probe);
    (status, probe)
}

#[test]
fn a_part_that_fails_to_be_stated_leaves_the_recording_purged_and_a_rerun_completes() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    let parts = parts_of(&rig, id);
    purge(&rig, id);

    let faulty = rig
        .restarted()
        .with_take_fault(|name| name == "260314_0099.wav");
    let status = faulty.run_restore(&rig.target, id, &rig.control, &Probe::default());
    let (error, progress) = failed(status);
    let ImportError::NotRestored { recording, causes } = error else {
        panic!("expected NotRestored, got {error:?}");
    };
    assert_eq!(recording, id);
    assert_eq!(causes.len(), 1);
    assert!(
        causes[0].starts_with("260314_0099.wav: cannot state the take"),
        "{causes:?}"
    );
    assert_eq!(progress.unwrap().restoring, Some(id));
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Purged
    );
    assert_eq!(parts_of(&rig, id), parts);

    let summary = finished(restore(&rig, id, &Probe::default()));
    assert_eq!(summary.restoring, Some(id));
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Active
    );
    for take in &parts {
        assert!(rig.layout().take(take, StoredAs::Flac).exists());
    }
}

#[test]
fn a_restore_of_a_card_that_lacks_a_part_is_refused_by_name_and_nothing_is_written() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    purge(&rig, id);
    // The middle file is gone from the card: the recording cannot be whole again.
    fs::remove_file(rig.card.path().join("MUSIC/260314_0099.wav")).unwrap();
    let (writes, blobs) = (rig.library.writes().len(), rig.takes_on_disk());

    let (error, progress) = failed(restore(&rig, id, &Probe::default()));
    assert_eq!(
        error,
        ImportError::RestorePartsMissing {
            recording: id,
            missing: vec!["260314_0099.wav".into(), "260314_0100.wav".into()],
        }
    );
    assert_eq!(progress, None);
    // Never a half restore: not a byte copied, not a fact written.
    assert_eq!(rig.library.writes().len(), writes);
    assert_eq!(rig.takes_on_disk(), blobs);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Purged
    );

    // A card with none of its files misses all three.
    for name in ["260314_0098.wav", "260314_0100.wav"] {
        fs::remove_file(rig.card.path().join("MUSIC").join(name)).unwrap();
    }
    let (error, _) = failed(restore(&rig, id, &Probe::default()));
    let ImportError::RestorePartsMissing { missing, .. } = error else {
        panic!("expected RestorePartsMissing, got {error:?}");
    };
    assert_eq!(missing, FIRST_RECORDING_PARTS.map(String::from));
    assert_eq!(rig.library.writes().len(), writes);
}

#[test]
fn a_restore_of_a_recording_that_is_not_purged_any_more_is_refused_and_writes_nothing() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    let writes = rig.library.writes().len();
    let (error, _) = failed(restore(&rig, id, &Probe::default()));
    assert_eq!(error, ImportError::NotPurged { recording: id });
    assert_eq!(rig.library.writes().len(), writes);
}

#[test]
fn a_restore_does_not_need_the_card_for_a_part_whose_blob_survived() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    let parts = parts_of(&rig, id);
    // Only the first two blobs are gone; the third is still in the store, and its file is gone
    // from the card.
    state_fact(&rig, id, music_facts::Lifecycle::Purged);
    remove_blob(&rig, &parts[0]);
    remove_blob(&rig, &parts[1]);
    fs::remove_file(rig.card.path().join("MUSIC/260314_0100.wav")).unwrap();

    let summary = finished(restore(&rig, id, &Probe::default()));
    assert_eq!(summary.takes_done, 2);
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Active
    );
    for take in &parts {
        assert!(rig.layout().take(take, StoredAs::Flac).exists());
    }
}

#[test]
fn a_part_that_is_on_the_card_but_cannot_be_read_says_why_it_counts_as_missing() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    purge(&rig, id);
    // The middle file is damaged: not a WAV any more.
    fs::write(rig.card.path().join("MUSIC/260314_0099.wav"), b"damaged").unwrap();

    let (error, _) = failed(restore(&rig, id, &Probe::default()));
    let ImportError::RestorePartsMissing { missing, .. } = error else {
        panic!("expected RestorePartsMissing, got {error:?}");
    };
    assert!(
        missing[0].starts_with("260314_0099.wav (it cannot be read from the card: "),
        "{missing:?}"
    );
}

#[test]
fn a_restore_whose_audio_comes_out_as_another_take_is_refused_before_any_fact() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let id = recording_id(&rig, "260314_0098.wav");
    purge(&rig, id);
    // The second part's card file now holds the first part's audio (the same name, length and
    // time, so the plan cannot tell): the recording names the take of the old audio, and the
    // copy comes out as another.
    write_card_file(
        rig.card.path(),
        &CardFileSpec {
            name: "260314_0099.wav",
            wav: sine_wav(FULL_FRAMES, 1),
            mtime: EVENING + 1,
        },
    );
    let writes = rig.library.writes().len();
    let (error, _) = failed(restore(&rig, id, &Probe::default()));
    assert!(
        matches!(error, ImportError::NotRestored { .. }),
        "{error:?}"
    );
    assert_eq!(
        writes_since(&rig, writes)
            .iter()
            .filter(|(kind, _)| *kind == "take")
            .count(),
        1,
        "only the take that was copied right is stated"
    );
    assert_eq!(
        state_of(&rig, id),
        library_ipc_protocol::RecordingState::Purged
    );
}

// ---------------------------------------------------------------------------------------------
// One recording of the card

/// One run of the rig's importer for the recording that has the take `name` among its parts.
fn run_recording(rig: &Rig, name: &str, probe: &Probe) -> ImportStatus {
    let take: TakeName = name.parse().unwrap();
    rig.importer
        .run_selected(&rig.target, Some(&take), &rig.control, probe)
}

const FIRST_RECORDING_PARTS: [&str; 3] = ["260314_0098.wav", "260314_0099.wav", "260314_0100.wav"];

#[test]
fn a_selected_recording_is_imported_whole_and_nothing_else_of_the_card_is_touched() {
    let rig = Rig::new(&two_recordings());
    let probe = Probe::default();
    // The middle part names the recording; with or without the extension is the same take.
    let summary = finished(run_recording(&rig, "260314_0099", &probe));
    assert_eq!(
        (
            summary.takes_done,
            summary.takes_known,
            summary.failed.len()
        ),
        (3, 0, 0)
    );
    assert_eq!(summary.conflicts, vec![]);

    assert_eq!(
        recordings_by_name(&rig),
        [FIRST_RECORDING_PARTS.map(String::from).to_vec()]
    );
    assert_eq!(rig.library.projection().takes(None).len(), 3);
    assert_eq!(
        imports_by_device_and_name(&rig)
            .into_iter()
            .map(|((_, name), count)| (name, count))
            .collect::<Vec<_>>(),
        FIRST_RECORDING_PARTS.map(|name| (name.to_string(), 1))
    );
    assert_eq!(rig.takes_on_disk().len(), 3);
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    assert_eq!(
        probe.steps_of("260314_0102.wav"),
        vec![],
        "the other recording was not copied"
    );
    // The plan the status was made from is the recording's alone.
    let first = &probe.progress()[0];
    assert_eq!((first.takes_new, first.takes_known), (3, 0));
    let wavs: u64 = two_recordings()[..3]
        .iter()
        .map(|file| file.wav.len() as u64)
        .sum();
    assert_eq!(first.bytes_total, ByteSize::new(wavs));
    assert_eq!(summary.bytes_done, ByteSize::new(wavs));
    // The card was taken once, read once and given back, as for the whole card.
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
}

#[test]
fn a_selected_single_take_is_imported_alone() {
    let rig = Rig::new(&two_recordings());
    let summary = finished(run_recording(&rig, "260314_0102.wav", &Probe::default()));
    assert_eq!(summary.takes_done, 1);
    assert_eq!(
        recordings_by_name(&rig),
        [vec!["260314_0102.wav".to_string()]]
    );
    assert_eq!(rig.takes_on_disk().len(), 1);
}

#[test]
fn a_full_import_after_a_selected_one_adds_the_rest_with_no_conflict_and_no_duplicates() {
    let rig = Rig::new(&two_recordings());
    finished(run_recording(&rig, "260314_0098", &Probe::default()));
    let first_recording = rig.library.projection().recordings()[0].id;

    let summary = finished(run(&rig));
    assert_eq!(
        (
            summary.takes_done,
            summary.takes_known,
            summary.failed.len()
        ),
        (1, 3, 0)
    );
    assert_eq!(summary.conflicts, vec![]);

    // As if the whole card had been imported at once.
    let reference = Rig::new(&two_recordings());
    finished(run(&reference));
    assert_eq!(recordings_by_name(&rig), recordings_by_name(&reference));
    assert_eq!(rig.library.projection().takes(None).len(), 4);
    assert_eq!(rig.takes_on_disk().len(), 4);
    assert_eq!(
        imports_by_device_and_name(&rig),
        imports_by_device_and_name(&reference)
    );
    assert!(imports_by_device_and_name(&rig)
        .iter()
        .all(|(_, count)| *count == 1));
    assert_no_take_twice(&rig);
    // The recording the selection made is the one that stands, with the parts it had.
    let recordings = rig.library.projection().recordings();
    assert_eq!(recordings.len(), 2);
    assert!(recordings
        .iter()
        .any(|r| r.id == first_recording && r.parts.len() == FIRST_RECORDING_PARTS.len()));
}

#[test]
fn a_selected_recording_that_is_imported_already_copies_nothing_and_says_how_many_it_has() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let writes = rig.library.writes().len();
    let lines = rig.library.lines();

    let probe = Probe::default();
    let summary = finished(run_recording(&rig, "260314_0100", &probe));
    assert_eq!(
        (summary.takes_done, summary.takes_known, summary.bytes_done),
        (0, 3, ByteSize::new(0))
    );
    assert_eq!(probe.steps(), vec![], "nothing was copied");
    assert_eq!(rig.library.writes().len(), writes);
    assert_eq!(rig.library.lines(), lines);
}

#[test]
fn a_take_that_is_not_on_the_card_fails_the_import_before_anything_is_copied() {
    let rig = Rig::new(&two_recordings());
    let probe = Probe::default();
    // 0101 was never written: the recorder skipped it.
    let (error, progress) = failed(run_recording(&rig, "260314_0101", &probe));
    assert_eq!(
        error,
        ImportError::TakeNotOnCard {
            take: "260314_0101".parse().unwrap()
        }
    );
    assert_eq!(progress, None);
    assert_eq!(probe.steps(), vec![]);
    assert_eq!(rig.library.writes(), vec![]);
    assert_eq!(rig.takes_on_disk(), Vec::<String>::new());
    assert_eq!(rig.staging_on_disk(), Vec::<String>::new());
    // The card is given back, as after any other end.
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
    assert!(!rig.control.is_reading(&rig.target.disk));
}

/// A file named like a take whose header is not a WAV's.
fn corrupt_take(name: &'static str) -> CardFileSpec {
    CardFileSpec {
        name,
        wav: b"this is not a RIFF file".to_vec(),
        mtime: EVENING,
    }
}

#[test]
fn a_selected_take_that_cannot_be_read_is_that_and_not_missing_from_the_card() {
    let mut files = two_recordings();
    files.push(corrupt_take("260314_0101.wav"));
    let rig = Rig::new(&files);
    let probe = Probe::default();
    let (error, progress) = failed(run_recording(&rig, "260314_0101", &probe));
    let ImportError::ReadFailed { name, cause } = error else {
        panic!("expected ReadFailed, got {error:?}");
    };
    assert_eq!(name, "260314_0101.wav");
    assert!(!cause.is_empty());
    assert_eq!(progress, None);
    assert_eq!(probe.steps(), vec![]);
    assert_eq!(rig.library.writes(), vec![]);
    // Another name is still not on the card.
    let (error, _) = failed(run_recording(&rig, "260314_0103", &Probe::default()));
    assert!(
        matches!(error, ImportError::TakeNotOnCard { .. }),
        "{error:?}"
    );
}

#[test]
fn a_selective_summary_names_only_the_unreadable_files_of_its_recording() {
    // The recording is 0098 to 0100. Before it, after the next number and far away, are files that
    // look like takes and cannot be read; only 0101, the number after its last part, is its.
    let mut files = two_recordings();
    for name in [
        "260314_0097.wav",
        "260314_0101.wav",
        "260314_0103.wav",
        "260314_0110.wav",
    ] {
        files.push(corrupt_take(name));
    }
    let rig = Rig::new(&files);
    let summary = finished(run_recording(&rig, "260314_0099", &Probe::default()));
    assert_eq!(summary.takes_done, 3);
    assert_eq!(
        summary
            .failed
            .iter()
            .map(|failure| failure.name.as_str())
            .collect::<Vec<_>>(),
        ["260314_0101.wav"]
    );

    // The whole card says them all.
    let whole = Rig::new(&files);
    let summary = finished(run(&whole));
    assert_eq!(
        summary
            .failed
            .iter()
            .map(|failure| failure.name.as_str())
            .collect::<Vec<_>>(),
        [
            "260314_0097.wav",
            "260314_0101.wav",
            "260314_0103.wav",
            "260314_0110.wav"
        ]
    );
    assert_eq!(summary.selection, None);
}

#[test]
fn the_selection_is_in_the_progress_and_the_summary() {
    let rig = Rig::new(&two_recordings());
    let probe = Probe::default();
    let summary = finished(run_recording(&rig, "260314_0099", &probe));
    let take: Option<TakeName> = "260314_0099".parse().ok();
    assert_eq!(summary.selection, take);
    assert!(probe.progress().iter().all(|p| p.selection == take));
}

#[test]
fn the_space_of_a_selected_recording_is_that_of_its_chain_alone() {
    let files = two_recordings();
    let lens: Vec<u64> = files[..3].iter().map(|f| f.wav.len() as u64).collect();
    let need = lens.iter().map(|len| len * 3 / 4).sum::<u64>()
        + 4 * lens.iter().max().unwrap()
        + (1 << 30);
    let rig = Rig::new(&files);
    let take: TakeName = "260314_0099".parse().unwrap();

    let tight = rig.restarted_with_free(need - 1);
    let (error, _) =
        failed(tight.run_selected(&rig.target, Some(&take), &rig.control, &Probe::default()));
    assert_eq!(
        error,
        ImportError::NotEnoughSpace {
            need: ByteSize::new(need),
            free: ByteSize::new(need - 1)
        }
    );
    assert_eq!(rig.library.writes(), vec![]);

    let exact = rig.restarted_with_free(need);
    let summary =
        finished(exact.run_selected(&rig.target, Some(&take), &rig.control, &Probe::default()));
    assert_eq!(summary.takes_done, 3);
}

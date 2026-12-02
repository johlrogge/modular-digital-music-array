//! The importer against a card in a tempdir, a library that folds what it is told, the real
//! `flac` and a take store in a tempdir (brief §9). Nothing waits on a clock.

use super::testing::*;
use super::*;
use crate::hardware::MountError;
use pretty_assertions::assert_eq;
use recordings_facts::RecordedReading;
use removable_media::Filesystem;
use std::cell::RefCell;
use std::rc::Rc;

const ALL_STEPS: [Step; 6] = [
    Step::Copied,
    Step::Staged,
    Step::Encoded,
    Step::Stored,
    Step::TakeFactsWritten,
    Step::RecordingFactsWritten,
];

fn run(rig: &Rig) -> ImportStatus {
    rig.importer
        .run_once(&rig.target, &rig.control, &mut Probe::default())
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
    let mut probe = Probe::default();
    let status = rig.importer.run_once(&rig.target, &rig.control, &mut probe);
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
    // Each file went through the steps in order.
    assert_eq!(probe.steps_of("260314_0099.wav"), ALL_STEPS.to_vec());
}

#[test]
fn the_card_is_compared_with_this_cards_imports_and_the_wav_index_with_everyones() {
    // 1.5a: the device filter must not leak into the cross-device dedup index.
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    assert_eq!(
        rig.library.asks(),
        ["list_takes device", "list_takes all", "list_recordings"]
    );
}

#[test]
fn running_it_again_copies_nothing_and_writes_nothing() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    let writes = rig.library.writes().len();
    let projection_lines = rig.library.lines();
    rig.mounts.hardware().clear_log();

    let mut probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
    assert_eq!(
        (summary.takes_done, summary.takes_known, summary.bytes_done),
        (0, 4, ByteSize::new(0))
    );
    assert_eq!(probe.steps, vec![], "nothing was copied");
    assert_eq!(rig.library.writes().len(), writes, "nothing was written");
    assert_eq!(rig.library.lines(), projection_lines);
    assert_eq!(rig.takes_on_disk().len(), 4);
    assert_eq!(rig.admin_log(), ["mount sda1", "unmount sda1"]);
}

#[test]
fn every_step_of_a_take_can_be_crashed_at_and_a_new_importer_finishes_the_same_job() {
    let reference = Rig::new(&two_recordings());
    finished(run(&reference));

    for step in ALL_STEPS {
        let rig = Rig::new(&two_recordings());
        let mut probe = Probe::aborting_at(step, "260314_0099.wav");
        let status = rig.importer.run_once(&rig.target, &rig.control, &mut probe);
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
        let summary =
            finished(restarted.run_once(&rig.target, &rig.control, &mut Probe::default()));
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
    let mut probe = Probe::aborting_at(Step::Stored, "260314_0098.wav");
    failed(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
    assert!(!rig.staging_on_disk().is_empty());

    // The run clears staging before it copies anything, not only when it is over.
    let staging = rig.layout().staging();
    let at_the_start: Rc<RefCell<Option<usize>>> = Rc::default();
    let seen = Rc::clone(&at_the_start);
    let mut probe = Probe::on_progress(move |_| {
        seen.borrow_mut()
            .get_or_insert_with(|| std::fs::read_dir(&staging).unwrap().count());
    });
    finished(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
    assert_eq!(*at_the_start.borrow(), Some(0));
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
    let mut probe = Probe::on_progress(move |progress| {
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
    let status = rig.importer.run_once(&rig.target, &rig.control, &mut probe);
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
    let mut probe = Probe::on_step(move |step, name| {
        if step == Step::Stored && name == "260314_0098.wav" {
            mounts.hardware().swap_card("sda", &other_path, 2);
        }
    });
    let (error, progress) = failed(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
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
    let mut probe = Probe::on_step(move |step, name| {
        // While the first file is being stated, the recorder rewrites the second.
        if step == Step::Stored && name == "260314_0098.wav" {
            write_card_file(&card, &CardFileSpec::new("260314_0099.wav", 4_700, 9, 1));
        }
    });
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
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
            .run_once(&target, &rig.control, &mut Probe::default()),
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
        &mut Probe::default(),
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
    let mut probe = Probe::default();
    let (error, progress) = failed(tight.run_once(&rig.target, &rig.control, &mut probe));
    let ImportError::NotEnoughSpace { need, free } = error else {
        panic!("expected NotEnoughSpace, got {error:?}");
    };
    assert_eq!(free, ByteSize::new(1_000_000));
    assert!(need > free);
    assert_eq!(progress.unwrap().takes_done, 0);
    assert_eq!(probe.steps, vec![], "nothing was copied");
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
    finished(restarted.run_once(&rig.target, &rig.control, &mut Probe::default()));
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
    let mut probe = Probe::default();
    let (error, progress) = failed(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
    assert!(matches!(error, ImportError::Library { .. }), "{error:?}");
    assert_eq!(progress, None);
    assert_eq!(probe.steps, vec![]);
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
    let mut probe = Probe::on_progress(move |progress| {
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
    let status = rig.importer.run_once(&rig.target, &rig.control, &mut probe);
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
        .progress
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
    let refused: Rc<RefCell<Vec<Result<crate::hardware::Written, MountError>>>> = Rc::default();
    let seen = Rc::clone(&refused);
    let mut probe = Probe::on_progress(move |_| {
        let id: DeviceId = "0a5a3f6e-6a43-4e5b-8f0e-0d0d9a7f5b11".parse().unwrap();
        seen.borrow_mut().push(mounts.write_marker(
            &KernelName::new("sda1").unwrap(),
            id,
            DiskSeq::new(1),
        ));
    });
    finished(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
    let refused = refused.borrow();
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
        rig.supervisor(),
    );
    let answers: Rc<RefCell<Vec<Answer>>> = Rc::default();
    let seen = Rc::clone(&answers);
    let mounts = Arc::clone(&rig.mounts);
    let mut probe = Probe::on_step(move |step, _| {
        if step == Step::Copied {
            mounts.hardware().clear_log();
            let request = serde_json::to_vec(&source_protocol::SourceRequest::Devices(
                usb_protocol::DevicesRequest::GetDeviceStatus {
                    device: "sda1".parse().unwrap(),
                },
            ))
            .unwrap();
            let response = service.answer(&request);
            seen.borrow_mut().push((mounts.hardware().log(), response));
        }
    });
    finished(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
    let answers = answers.borrow();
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
    let mut probe = Probe::default();
    finished(rig.importer.run_once(&rig.target, &rig.control, &mut probe));
    let first = probe.progress.first().unwrap();
    assert_eq!((first.takes_new, first.takes_known), (4, 0));
    let total: u64 = two_recordings().iter().map(|f| f.wav.len() as u64).sum();
    assert_eq!(first.bytes_total, ByteSize::new(total));
    assert_eq!(first.current, None);

    // Every phase of the third take is reported, in order.
    let phases: Vec<&'static str> = probe
        .progress
        .iter()
        .filter_map(|p| match &p.current {
            Some(CurrentTake {
                number: 3, phase, ..
            }) => Some(match phase {
                Phase::Copying { .. } => "copying",
                Phase::Encoding => "encoding",
                Phase::Verifying => "verifying",
                Phase::Storing => "storing",
            }),
            _ => None,
        })
        .collect();
    let mut deduped = phases.clone();
    deduped.dedup();
    assert_eq!(deduped, ["copying", "encoding", "storing"]);

    let last = probe.progress.last().unwrap();
    assert_eq!(last.takes_done, 4);
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!(last.current, None);
}

#[test]
fn the_last_done_take_is_set_as_each_take_completes_and_not_before() {
    let files = two_recordings();
    let rig = Rig::new(&files);
    let mut probe = Probe::default();
    let summary = finished(rig.importer.run_once(&rig.target, &rig.control, &mut probe));

    // The summary carries the final take, for a client that never saw it as progress.
    let last = probe.records.last().unwrap();
    assert_eq!(
        summary.last_done.as_ref().map(|d| d.name.as_str()),
        Some(last.name.as_str())
    );
    assert_eq!(probe.records.len(), 4);
    assert_eq!(probe.progress.first().unwrap().last_done, None);
    for (done, record) in probe.records.iter().enumerate().map(|(i, r)| (i + 1, r)) {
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
            finish_seconds: None,
            budget: None,
        };
        let reports: Vec<&ImportProgress> = probe
            .progress
            .iter()
            .filter(|p| p.takes_done == done)
            .collect();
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

    fn write(&self, subject: Subject, facts: Vec<ServiceValue>) -> Result<(), LibraryError> {
        let seconds = match subject {
            Subject::Recording(_) => 19,
            _ => 9,
        };
        self.clock.advance(Duration::from_secs(seconds));
        self.inner.write(subject, facts)
    }
}

/// An importer over the rig's card and library, whose store, library writes and own timings all
/// run on `clock`.
fn importer_on(
    rig: &Rig,
    clock: &Arc<retry::FakeClock>,
) -> Importer<crate::hardware::fake::FakeHardware> {
    let layout = rig.layout();
    let store_clock = Arc::clone(clock);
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
    .with_clock(clock.clone())
}

fn names_of(record: &TakeRecord) -> Vec<&'static str> {
    record.phases.iter().map(|p| p.phase).collect()
}

#[test]
fn a_flac_take_carries_every_phase_with_the_durations_of_the_injected_clock() {
    let file = CardFileSpec::new("260314_0102.wav", 3_000, 4, 600);
    let len = file.wav.len() as u64;
    let rig = Rig::new(&[file]);
    // Every read of this clock is a second on.
    let clock = Arc::new(retry::FakeClock::ticking(Duration::from_secs(1)));
    let mut probe = Probe::default();
    let status = importer_on(&rig, &clock).run_once(&rig.target, &rig.control, &mut probe);
    assert_eq!(finished(status).takes_done, 1);

    let [record] = probe.records.as_slice() else {
        panic!("expected one take, got {:?}", probe.records);
    };
    let phases = names_of(record);
    assert_eq!(
        phases,
        [
            "copy",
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
    // A phase is its two reads of the clock, one second apart; the facts also wait for the
    // library, 9 and 19 seconds. The encoder's four parallel checks interleave their reads of
    // the clock: what each took is not fixed here (`take_store` times overlapping phases by
    // hand), but they are all in the record, and in the total below.
    for timing in record
        .phases
        .iter()
        .filter(|t| !lossless_encoder::Phase::name_runs_in_parallel(t.phase))
    {
        let expected = match timing.phase {
            "take_facts" => 10,
            "recording_facts" => 20,
            _ => 1,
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
    // From the take's first read of the clock to its last: two reads for each of the phases, one
    // for each end, and the 28 seconds of the library.
    assert_eq!(
        record.total,
        Duration::from_secs(2 * phases.len() as u64 + 1 + 28)
    );

    let done = probe.progress.last().unwrap().last_done.clone().unwrap();
    assert_eq!(
        done,
        DoneTake {
            name: "260314_0102.wav".into(),
            stored: StoredAs::Flac,
            bytes: ByteSize::new(len),
            seconds: record.total.as_secs(),
            finish_seconds: None,
            budget: None,
        }
    );
}

#[test]
fn a_wav_kept_as_it_is_carries_the_phases_the_encoder_got_to_and_its_own() {
    let rig = Rig::new(&[three_channel_take("260314_0098.wav", 0)]);
    let clock = Arc::new(retry::FakeClock::ticking(Duration::from_secs(1)));
    let mut probe = Probe::default();
    finished(importer_on(&rig, &clock).run_once(&rig.target, &rig.control, &mut probe));

    let [record] = probe.records.as_slice() else {
        panic!("expected one take, got {:?}", probe.records);
    };
    assert_eq!(
        names_of(record),
        [
            // Three channels: the audio could not be hashed while it was copied, so the encoder
            // is not asked (no `read_source`).
            "copy",
            "hash_staged",
            "sync_wav",
            "identify",
            "promote",
            "take_facts",
            "recording_facts"
        ]
    );
    assert_eq!(record.stored, StoredAs::Wav);
    let done = probe.progress.last().unwrap().last_done.clone().unwrap();
    assert_eq!(done.stored, StoredAs::Wav);
}

#[test]
fn a_take_stored_already_carries_its_copy_and_its_import_record_only() {
    let rig = Rig::new(&two_recordings());
    finished(run(&rig));
    write_card_file(
        rig.card.path(),
        &CardFileSpec::new("260314_0120.wav", FULL_FRAMES, 1, 7_200),
    );
    let clock = Arc::new(retry::FakeClock::ticking(Duration::from_secs(1)));
    let mut probe = Probe::default();
    finished(importer_on(&rig, &clock).run_once(&rig.target, &rig.control, &mut probe));

    let [record] = probe.records.as_slice() else {
        panic!("expected one take, got {:?}", probe.records);
    };
    assert_eq!(&names_of(record)[..2], ["copy", "take_facts"]);
    assert!(!names_of(record).contains(&"encode"));
    assert_eq!(record.stored, StoredAs::Flac);
}

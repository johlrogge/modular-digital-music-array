//! The import of a drive, end to end against fakes: the admin service (a tempdir stands for the
//! mounted drive), the library (it answers as it is told) and a tempdir for the inbox.

use super::library::fake::FakeImportLibrary;
use super::*;
use crate::hardware::fake::FakeHardware;
use crate::poller::Poller;
use library_ipc_client::{CanonicalHash, FileMatch, MatchTier, TrackState};
use pretty_assertions::assert_eq;
use removable_media::{ByteSize, Filesystem, VolumeLabel};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::path::Path;
use std::time::{Duration, SystemTime};
use usb_protocol::DeviceFingerprint;

fn content_of(bytes: &[u8]) -> ContentHash {
    ContentHash::from(CanonicalHash::from_sha256(Sha256::digest(bytes).into()))
}

fn put(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn reference(text: &str) -> DeviceRef {
    text.parse().unwrap()
}

/// Every file under `dir` (hidden ones too), relative and sorted.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, base, out);
            } else {
                out.push(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn known(by: MatchTier, state: TrackState, of: &[u8]) -> FileMatch {
    FileMatch::Known {
        entity: content_of(of),
        by: by.into(),
        state,
        others: 0,
    }
}

struct Rig {
    importer: Arc<DriveImporter<FakeHardware>>,
    mounts: Arc<Mounts<FakeHardware>>,
    library: Arc<FakeImportLibrary>,
    slot: Arc<JobSlot>,
    table: DeviceTable,
    /// What the node mounted: the files of the drive.
    drive: tempfile::TempDir,
    inbox: tempfile::TempDir,
}

fn rig() -> Rig {
    rig_with_cache(None)
}

/// An NTFS drive called MUSIC in `sda1`, which the table has seen.
fn rig_with_cache(cache_file: Option<PathBuf>) -> Rig {
    let drive = tempfile::tempdir().unwrap();
    let inbox = tempfile::tempdir().unwrap();
    let mounts = Arc::new(Mounts::new(FakeHardware::default()));
    mounts.hardware().plug(
        "sda",
        "sda1",
        Some("MUSIC"),
        Filesystem::Other("ntfs".into()),
        drive.path(),
    );
    let table = DeviceTable::default();
    Poller::new(Arc::clone(&mounts), table.clone(), Duration::from_secs(2)).tick(Duration::ZERO);
    mounts.hardware().clear_log();
    let library = Arc::new(FakeImportLibrary::default());
    let slot = Arc::new(JobSlot::default());
    let importer = Arc::new(DriveImporter::new(
        Arc::clone(&mounts),
        table.clone(),
        library.clone(),
        Arc::clone(&slot),
        inbox.path().to_path_buf(),
        cache_file,
    ));
    Rig {
        importer,
        mounts,
        library,
        slot,
        table,
        drive,
        inbox,
    }
}

impl Rig {
    fn ask(&self, request: ImportRequest) -> ImportResponse {
        self.importer.handle(request)
    }

    fn status(&self) -> UsbImportStatus {
        match self.ask(ImportRequest::Status) {
            ImportResponse::Status {
                status: Some(status),
                ..
            } => status,
            other => panic!("expected a status, got {other:?}"),
        }
    }

    /// What the answer to a status request says of the job, for a screen.
    fn lines(&self) -> Vec<String> {
        match self.ask(ImportRequest::Status) {
            ImportResponse::Status { lines, .. } => lines,
            other => panic!("expected a status, got {other:?}"),
        }
    }

    /// The job that runs is over, and the status is its last.
    fn wait(&self) -> UsbImportStatus {
        self.slot.wait_until_free();
        self.status()
    }

    fn plan(&self) -> UsbImportStatus {
        match self.ask(ImportRequest::Plan {
            device: reference("sda1"),
        }) {
            ImportResponse::Status { .. } => self.wait(),
            other => panic!("the plan was refused: {other:?}"),
        }
    }

    fn start_request(&self, plan_id: PlanId) -> ImportRequest {
        ImportRequest::Start {
            device: reference("sda1"),
            plan_id,
        }
    }

    /// Start the plan `planned` is the status of, and wait for the end.
    fn start(&self, planned: &UsbImportStatus) -> UsbImportStatus {
        match self.ask(self.start_request(planned.plan_id.expect("a plan"))) {
            ImportResponse::Status { .. } => self.wait(),
            other => panic!("the start was refused: {other:?}"),
        }
    }

    fn put(&self, name: &str, bytes: &[u8]) {
        put(&self.drive.path().join(name), bytes);
    }

    fn log(&self) -> Vec<String> {
        self.mounts.hardware().log()
    }

    fn inbox_tree(&self) -> Vec<String> {
        tree(self.inbox.path())
    }
}

fn refusal(response: ImportResponse) -> ImportRefusal {
    match response {
        ImportResponse::Refused { error } => error,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

// ---- plan -------------------------------------------------------------------------------------

#[test]
fn a_plan_counts_what_is_new_there_deleted_retagged_twin_unsupported_and_unreadable() {
    let rig = rig();
    rig.put("new1.flac", b"new one");
    rig.put("new2.mp3", b"new two!");
    rig.put("dir/known.flac", b"known one");
    rig.put("gone.flac", b"deleted one");
    rig.put("tags.flac", b"retagged one");
    rig.put("z-copy.flac", b"new one");
    rig.put("cover.jpg", b"not audio");
    rig.put("empty.flac", b"");
    std::os::unix::fs::symlink(
        rig.drive.path().join("new1.flac"),
        rig.drive.path().join("link.flac"),
    )
    .unwrap();
    rig.library.knows(
        content_of(b"known one").as_str(),
        known(MatchTier::Content, TrackState::Live, b"known one"),
    );
    rig.library.knows(
        content_of(b"deleted one").as_str(),
        known(MatchTier::Content, TrackState::Deleted, b"deleted one"),
    );
    rig.library.knows(
        content_of(b"retagged one").as_str(),
        known(MatchTier::Audio, TrackState::Live, b"retagged one"),
    );

    let planned = rig.plan();

    assert_eq!(planned.phase, ImportPhase::Planned);
    assert_eq!(planned.label, "MUSIC");
    assert_eq!(planned.device.as_str(), "sda1");
    assert_eq!(planned.note, None);
    assert_eq!(planned.error, None);
    let plan = planned.plan.expect("the plan");
    let total_bytes: u64 = [7, 8, 9, 11, 12, 7].iter().sum();
    assert_eq!(
        plan.summary,
        ImportSummary {
            total: Tally {
                files: 6,
                bytes: total_bytes
            },
            new: Tally {
                files: 2,
                bytes: 15
            },
            by_content: 1,
            converted: 0,
            retagged: 1,
            deleted: 1,
            purged: 0,
            restored: 0,
            twins: 1,
            unreadable: 1,
            unsupported: 1,
            cancelled: 0,
        }
    );
    assert_eq!(
        plan.unsupported,
        vec![Skipped {
            name: "MUSIC/link.flac".into(),
            reason: "a link".into()
        }]
    );
    assert_eq!(plan.unreadable.len(), 1);
    assert_eq!(plan.unreadable[0].name, "MUSIC/empty.flac");
    assert!(plan.unreadable[0].reason.contains("empty"), "{plan:?}");
    // hashing read every file once; the library was asked once, about each content once
    assert_eq!(
        (planned.progress.files_done, planned.progress.files_total),
        (6, 6)
    );
    assert_eq!(rig.library.asked(), vec![5]);
    // a plan copies nothing and ingests nothing, and keeps the drive mounted for its start
    assert_eq!(rig.inbox_tree(), Vec::<String>::new());
    assert_eq!(rig.library.ingested(), Vec::<String>::new());
    assert_eq!(rig.log(), ["mount-for-import sda1"]);
    assert_eq!(rig.slot.running(), None, "a waiting plan holds no slot");
}

#[test]
fn the_status_carries_the_words_the_cli_uses_and_asking_for_it_touches_nothing() {
    let rig = rig();
    rig.put("new1.flac", b"new one");
    let planned = rig.plan();
    let plan = planned.plan.clone().unwrap();
    // said to a screen, and not kept in the state
    let said = rig.lines();
    assert_eq!(
        said,
        usb_view::plan_lines(&planned, &plan, usb_view::Audience::Screen)
    );
    assert!(
        said[0].starts_with("1 new track to copy")
            && said[0].ends_with("into usb/MUSIC in the inbox"),
        "{said:?}"
    );
    assert!(said.iter().all(|l| !l.contains("sda1")), "{said:?}");

    // The poll of a plan that waits (and of an idle importer) is read from memory: no mount,
    // no unmount, no listing of the hardware, and the slot is not taken.
    rig.mounts.hardware().clear_log();
    for _ in 0..5 {
        assert!(rig.status().plan.is_some());
    }
    assert_eq!(rig.log(), Vec::<String>::new());
    assert_eq!(rig.slot.running(), None);

    let done = rig.start(&planned);
    let said = rig.lines();
    assert_eq!(
        said,
        usb_view::finished_lines(&done, usb_view::Audience::Screen)
    );
    assert!(said[0].contains("you can unplug MUSIC"), "{said:?}");
}

fn dismiss(rig: &Rig, job: u64) -> ImportResponse {
    rig.ask(ImportRequest::Dismiss { job })
}

#[test]
fn a_dismissed_job_is_acknowledged_for_every_client_and_a_new_job_is_not() {
    let rig = rig();
    rig.mounts.hardware().state.lock().unwrap().fail_mount = true;
    let failed = rig.plan();
    assert_eq!(failed.phase, ImportPhase::Failed);
    assert!(!failed.acknowledged);

    // Dismissing touches no hardware and holds no slot.
    rig.mounts.hardware().clear_log();
    let answer = dismiss(&rig, failed.job);
    assert!(matches!(
        answer,
        ImportResponse::Status { status: Some(ref s), .. } if s.acknowledged && s.job == failed.job
    ));
    assert_eq!(rig.log(), Vec::<String>::new());
    assert_eq!(rig.slot.running(), None);
    // another client reads it too
    assert!(rig.status().acknowledged);

    // The same thing failing again looks the same but is another job: not acknowledged.
    let again = rig.plan();
    assert_eq!(again.phase, ImportPhase::Failed);
    assert_eq!(again.error, failed.error);
    assert_ne!(again.job, failed.job);
    assert!(!again.acknowledged);
    assert!(!rig.status().acknowledged);
}

#[test]
fn a_dismiss_of_another_job_or_of_one_that_is_not_over_is_refused_as_stale() {
    let rig = rig();
    // no job yet
    assert!(matches!(
        refusal(dismiss(&rig, 1)),
        ImportRefusal::Stale { .. }
    ));
    rig.put("a.flac", b"a");
    let planned = rig.plan();
    // a plan that waits is not over
    let ImportRefusal::Stale { message } = refusal(dismiss(&rig, planned.job)) else {
        panic!("expected Stale");
    };
    assert!(message.contains("not over"), "{message}");
    assert!(!rig.status().acknowledged);
    // not the last job
    let ImportRefusal::Stale { message } = refusal(dismiss(&rig, planned.job + 1)) else {
        panic!("expected Stale");
    };
    assert!(message.contains("not the last job"), "{message}");
    let done = rig.start(&planned);
    assert_eq!(done.job, planned.job, "a job is a plan and its copy");
    assert!(matches!(
        refusal(dismiss(&rig, done.job + 5)),
        ImportRefusal::Stale { .. }
    ));
    assert!(!rig.status().acknowledged);
    assert!(matches!(
        dismiss(&rig, done.job),
        ImportResponse::Status { .. }
    ));
}

#[test]
fn a_drive_with_no_music_plans_to_do_nothing_and_starts_to_done() {
    let rig = rig();
    rig.put("notes.txt", b"hello");
    let planned = rig.plan();
    let plan = planned.plan.clone().unwrap();
    assert_eq!(plan.summary, ImportSummary::default());
    let done = rig.start(&planned);
    assert_eq!(
        (done.phase, done.imported, done.failed),
        (ImportPhase::Done, 0, 0)
    );
}

#[test]
fn a_drive_that_cannot_be_mounted_fails_the_plan_with_the_admin_words_and_holds_nothing() {
    let rig = rig();
    rig.mounts.hardware().state.lock().unwrap().fail_mount = true;
    let failed = rig.plan();
    assert_eq!(failed.phase, ImportPhase::Failed);
    assert_eq!(
        failed.error.as_deref(),
        Some("failed to mount sda1: no driver")
    );
    assert_eq!(failed.plan, None);
    assert_eq!(
        refusal(rig.ask(rig.start_request(PlanId::new(1)))),
        ImportRefusal::NoPlan
    );
    assert_eq!(rig.slot.running(), None);
}

#[test]
fn a_library_that_cannot_be_asked_fails_the_plan_and_gives_the_drive_back() {
    let rig = rig();
    rig.put("a.flac", b"a");
    rig.library.fail_known_files();
    let failed = rig.plan();
    assert_eq!(failed.phase, ImportPhase::Failed);
    assert!(
        failed
            .error
            .as_deref()
            .unwrap()
            .contains("cannot reach the library"),
        "{failed:?}"
    );
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
}

#[test]
fn a_plan_that_is_cancelled_gives_the_drive_back_and_cannot_be_started() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let planned = rig.plan();
    let cancelled = match rig.ask(ImportRequest::Cancel) {
        ImportResponse::Status {
            status: Some(status),
            ..
        } => status,
        other => panic!("{other:?}"),
    };
    assert_eq!(cancelled.phase, ImportPhase::Cancelled);
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
    assert_eq!(
        refusal(rig.ask(rig.start_request(planned.plan_id.unwrap()))),
        ImportRefusal::NoPlan
    );
}

#[test]
fn a_new_plan_gives_up_the_one_that_waits_and_has_its_own_number() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let first = rig.plan();
    let second = rig.plan();
    assert_ne!(first.plan_id, second.plan_id);
    assert_eq!(
        rig.log(),
        [
            "mount-for-import sda1",
            "unmount sda1",
            "mount-for-import sda1"
        ]
    );
    let stale = rig.ask(rig.start_request(first.plan_id.unwrap()));
    assert!(
        matches!(refusal(stale), ImportRefusal::Stale { .. }),
        "the plan the person read is the plan that runs"
    );
    assert_eq!(rig.start(&second).phase, ImportPhase::Done);
}

#[test]
fn a_start_with_no_plan_or_for_another_drive_is_refused() {
    let rig = rig();
    assert_eq!(
        refusal(rig.ask(rig.start_request(PlanId::new(1)))),
        ImportRefusal::NoPlan
    );
    let planned = rig.plan();
    let other = ImportRequest::Start {
        device: reference("nothing"),
        plan_id: planned.plan_id.unwrap(),
    };
    assert!(matches!(
        refusal(rig.ask(other)),
        ImportRefusal::Device { .. }
    ));
}

#[test]
fn the_hashes_of_a_drive_are_kept_and_its_second_plan_reads_none_of_it() {
    let cache = tempfile::tempdir().unwrap();
    let rig = rig_with_cache(Some(cache.path().join("hash-cache.json")));
    for n in 0..3 {
        rig.put(&format!("{n}.flac"), format!("song {n}").as_bytes());
    }
    let first = rig.plan();
    assert_eq!(first.progress.cache_hits, 0);
    assert!(cache.path().join("hash-cache.json").is_file());
    rig.ask(ImportRequest::Cancel);
    let second = rig.plan();
    assert_eq!(second.progress.cache_hits, 3);
    assert_eq!(second.plan.unwrap().summary.new.files, 3);
}

#[test]
fn a_survey_with_a_filter_scans_and_hashes_only_the_listed_paths() {
    let rig = rig();
    rig.put("a.flac", b"song a");
    rig.put("sub/b.flac", b"song b");
    rig.put("c.flac", b"song c");
    let entry = rig.table.entries().remove(0);
    let label = label_of(&entry);
    let cancel = AtomicBool::new(false);
    let filter: BTreeSet<PathBuf> = ["a.flac", "sub/b.flac"]
        .into_iter()
        .map(PathBuf::from)
        .collect();

    let survey = rig
        .importer
        .core
        .survey(&entry, &label, None, &cancel, Some(&filter))
        .unwrap()
        .expect("not cancelled");
    let names = |files: &[ScanFile]| files.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    assert_eq!(
        names(&survey.scan.files),
        vec!["MUSIC/a.flac", "MUSIC/sub/b.flac"]
    );
    assert_eq!(names(&survey.hashed.files), names(&survey.scan.files));
    assert_eq!(survey.planned.len(), 2);
    drop(survey);

    let all = rig
        .importer
        .core
        .survey(&entry, &label, None, &cancel, None)
        .unwrap()
        .expect("not cancelled");
    assert_eq!(all.scan.files.len(), 3);
}

// ---- start ------------------------------------------------------------------------------------

fn drive_of_four(rig: &Rig) {
    rig.put("new1.flac", b"new one");
    rig.put("sub/new2.mp3", b"new two!");
    rig.put("known.flac", b"known one");
    rig.put("gone.flac", b"deleted one");
    rig.library.knows(
        content_of(b"known one").as_str(),
        known(MatchTier::Content, TrackState::Live, b"known one"),
    );
    rig.library.knows(
        content_of(b"deleted one").as_str(),
        known(MatchTier::Content, TrackState::Deleted, b"deleted one"),
    );
}

#[test]
fn a_start_copies_and_ingests_only_what_is_new_and_gives_the_drive_back() {
    let rig = rig();
    drive_of_four(&rig);
    let planned = rig.plan();
    let done = rig.start(&planned);

    assert_eq!(done.phase, ImportPhase::Done);
    assert_eq!((done.imported, done.failed), (2, 0));
    assert_eq!(
        rig.inbox_tree(),
        ["usb/MUSIC/new1.flac", "usb/MUSIC/sub/new2.mp3"],
        "not what the library has, not what it deleted"
    );
    assert_eq!(
        std::fs::read(rig.inbox.path().join("usb/MUSIC/sub/new2.mp3")).unwrap(),
        b"new two!"
    );
    assert_eq!(
        rig.library.ingested(),
        ["usb/MUSIC/new1.flac", "usb/MUSIC/sub/new2.mp3"]
    );
    assert_eq!(
        (done.progress.files_done, done.progress.bytes_done),
        (2, 15),
        "{done:?}"
    );
    assert_eq!(done.progress.current, None);
    let log = rig.log();
    assert_eq!(log.first().unwrap(), "mount-for-import sda1");
    assert_eq!(log.last().unwrap(), "unmount sda1");
    assert_eq!(
        log.iter().filter(|l| l.starts_with("mount")).count(),
        1,
        "the plan's mount is the copy's mount: {log:?}"
    );
    // nothing was written to the drive
    assert_eq!(tree(rig.drive.path()).len(), 4);
}

#[test]
fn a_name_the_inbox_holds_with_other_content_is_never_overwritten_the_new_file_gets_a_suffix() {
    let rig = rig();
    rig.put("new1.flac", b"new one");
    put(
        &rig.inbox.path().join("usb/MUSIC/new1.flac"),
        b"another drive's file",
    );
    let planned = rig.plan();
    let done = rig.start(&planned);
    assert_eq!((done.phase, done.imported), (ImportPhase::Done, 1));
    assert_eq!(
        std::fs::read(rig.inbox.path().join("usb/MUSIC/new1.flac")).unwrap(),
        b"another drive's file"
    );
    assert_eq!(
        std::fs::read(rig.inbox.path().join("usb/MUSIC/new1 (2).flac")).unwrap(),
        b"new one"
    );
    assert_eq!(rig.library.ingested(), ["usb/MUSIC/new1 (2).flac"]);
}

#[test]
fn a_file_that_changed_after_it_was_hashed_is_a_failure_and_never_ingested() {
    let rig = rig();
    rig.put("good.flac", b"good one");
    rig.put("bad.flac", b"bad one!");
    let planned = rig.plan();

    // The same size, the same inode, the same time: only the bytes are not what was hashed.
    let path = rig.drive.path().join("bad.flac");
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, b"BAD ONE!").unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();

    let done = rig.start(&planned);
    assert_eq!(done.phase, ImportPhase::Done);
    assert_eq!((done.imported, done.failed), (1, 1));
    assert_eq!(done.failures.len(), 1);
    assert_eq!(done.failures[0].name, "MUSIC/bad.flac");
    assert!(
        done.failures[0]
            .reason
            .contains("changed since it was hashed"),
        "{:?}",
        done.failures
    );
    assert_eq!(rig.library.ingested(), ["usb/MUSIC/good.flac"]);
    assert_eq!(
        rig.inbox_tree(),
        ["usb/MUSIC/good.flac"],
        "no copy, no part"
    );
}

#[test]
fn a_file_that_changed_size_or_time_since_the_walk_is_a_failure_before_a_byte_is_copied() {
    let rig = rig();
    rig.put("grown.flac", b"short");
    rig.put("touched.flac", b"same");
    rig.put("fine.flac", b"fine");
    let planned = rig.plan();
    rig.put("grown.flac", b"short and then longer");
    File::options()
        .write(true)
        .open(rig.drive.path().join("touched.flac"))
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(3600))
        .unwrap();

    let done = rig.start(&planned);
    assert_eq!((done.imported, done.failed), (1, 2), "{done:?}");
    let reasons: Vec<&str> = done.failures.iter().map(|f| f.reason.as_str()).collect();
    assert!(
        reasons
            .iter()
            .all(|r| r.contains("changed since it was scanned")),
        "{reasons:?}"
    );
    assert_eq!(rig.inbox_tree(), ["usb/MUSIC/fine.flac"]);
}

#[test]
fn a_link_is_never_followed_not_in_the_walk_and_not_when_put_in_a_file_s_place() {
    let rig = rig();
    let outside = tempfile::tempdir().unwrap();
    put(&outside.path().join("secret.flac"), b"not on the drive");
    put(&outside.path().join("folder/also.flac"), b"nor this");
    rig.put("real.flac", b"real");
    rig.put("swapped.flac", b"swap");
    std::os::unix::fs::symlink(
        outside.path().join("secret.flac"),
        rig.drive.path().join("link.flac"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("folder"),
        rig.drive.path().join("linked-folder"),
    )
    .unwrap();

    let planned = rig.plan();
    let plan = planned.plan.clone().unwrap();
    assert_eq!(plan.summary.new.files, 2, "only the two real files");
    assert_eq!(plan.summary.unsupported, 2, "both links are said");

    // After the plan, a file is replaced by a link to something else.
    std::fs::remove_file(rig.drive.path().join("swapped.flac")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.flac"),
        rig.drive.path().join("swapped.flac"),
    )
    .unwrap();

    let done = rig.start(&planned);
    assert_eq!((done.imported, done.failed), (1, 1), "{done:?}");
    assert_eq!(done.failures[0].name, "MUSIC/swapped.flac");
    assert!(
        done.failures[0].reason.contains("a link"),
        "{:?}",
        done.failures
    );
    assert_eq!(rig.inbox_tree(), ["usb/MUSIC/real.flac"]);
}

#[test]
fn a_drive_whose_file_system_changed_since_the_plan_is_refused_and_nothing_is_copied() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let planned = rig.plan();
    // Another drive's file system is in the device now.
    rig.mounts.hardware().state.lock().unwrap().devices[0].uuid = Some(FsUuid::new("dead-beef"));

    let error = refusal(rig.ask(rig.start_request(planned.plan_id.unwrap())));
    let ImportRefusal::Stale { message } = error else {
        panic!("{error:?}");
    };
    assert!(
        message.contains("not the one that was planned"),
        "{message}"
    );
    assert!(message.contains("plan again"), "{message}");
    assert_eq!(rig.inbox_tree(), Vec::<String>::new());
    assert_eq!(rig.library.ingested(), Vec::<String>::new());
    let status = rig.status();
    assert_eq!(status.phase, ImportPhase::Failed);
    assert_eq!(
        rig.log().last().unwrap(),
        "unmount sda1",
        "the drive is given back"
    );
    assert_eq!(rig.slot.running(), None);
}

#[test]
fn a_medium_swapped_in_the_same_device_is_refused_too() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let planned = rig.plan();
    let other = tempfile::tempdir().unwrap();
    rig.mounts.hardware().swap_card("sda", other.path(), 2);
    let error = refusal(rig.ask(rig.start_request(planned.plan_id.unwrap())));
    let ImportRefusal::Stale { message } = error else {
        panic!("{error:?}");
    };
    assert!(message.contains("another drive"), "{message}");
}

fn unsupported_what(request: ImportRequest) -> String {
    let rig = rig();
    match refusal(rig.ask(request)) {
        ImportRefusal::Unsupported { what } => {
            assert_eq!(rig.log(), Vec::<String>::new(), "nothing was mounted");
            what
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn planning_a_rekordbox_stick_is_refused_as_unsupported_without_a_library_for_it() {
    let what = unsupported_what(ImportRequest::PlanRekordbox {
        device: reference("sda1"),
    });
    assert_eq!(what, "import a rekordbox stick");
}

#[test]
fn starting_a_rekordbox_import_is_refused_as_unsupported_without_a_library_for_it() {
    let what = unsupported_what(ImportRequest::StartRekordbox {
        device: reference("sda1"),
        plan_id: PlanId::new(1),
        selection: Default::default(),
    });
    assert_eq!(what, "import a rekordbox stick");
}

#[test]
fn paging_with_no_plan_made_is_refused_as_no_plan() {
    let rig = rig();
    assert_eq!(
        refusal(rig.ask(ImportRequest::PlanPage {
            plan_id: PlanId::new(1),
            section: usb_protocol::PlanSection::Playlists,
            offset: 0,
            limit: 10,
        })),
        ImportRefusal::NoPlan
    );
    assert_eq!(rig.log(), Vec::<String>::new(), "nothing was mounted");
}

#[test]
fn a_busy_slot_refuses_a_plan_and_a_start_and_the_plan_waits_for_a_free_one() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let render = rig.slot.claim(Job::Render).unwrap();
    assert_eq!(
        refusal(rig.ask(ImportRequest::Plan {
            device: reference("sda1")
        })),
        ImportRefusal::Busy {
            running: "a render".into()
        }
    );
    assert_eq!(rig.log(), Vec::<String>::new(), "nothing was mounted");
    drop(render);

    let planned = rig.plan();
    let adoption = rig.slot.claim(Job::Adopt).unwrap();
    let busy = refusal(rig.ask(rig.start_request(planned.plan_id.unwrap())));
    assert_eq!(
        busy,
        ImportRefusal::Busy {
            running: "the adoption of a capture".into()
        }
    );
    assert_eq!(
        busy.to_string(),
        "busy: the adoption of a capture is running; try again when it is done"
    );
    drop(adoption);
    // the plan was kept: the same one starts now
    assert_eq!(rig.start(&planned).phase, ImportPhase::Done);
}

#[test]
fn an_import_holds_the_slot_while_it_copies_so_a_render_is_refused() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let planned = rig.plan();
    let seen = Arc::new(Mutex::new(None));
    {
        let (slot, seen) = (Arc::clone(&rig.slot), Arc::clone(&seen));
        rig.library.after_each_ingest(move || {
            *seen.lock().unwrap() = Some(slot.claim(Job::Render).err());
        });
    }
    rig.start(&planned);
    assert_eq!(*seen.lock().unwrap(), Some(Some(Job::DriveImport)));
}

#[test]
fn a_cancel_while_copying_stops_at_the_next_file_leaves_no_partial_file_and_gives_the_drive_back() {
    let rig = rig();
    for name in ["a.flac", "b.flac", "c.flac"] {
        rig.put(name, name.as_bytes());
    }
    let planned = rig.plan();
    {
        let importer = Arc::clone(&rig.importer);
        rig.library.after_each_ingest(move || {
            importer.handle(ImportRequest::Cancel);
        });
    }
    let cancelled = rig.start(&planned);
    assert_eq!(cancelled.phase, ImportPhase::Cancelled);
    assert_eq!(cancelled.imported, 1);
    assert_eq!(rig.library.ingested(), ["usb/MUSIC/a.flac"]);
    assert_eq!(
        rig.inbox_tree(),
        ["usb/MUSIC/a.flac"],
        "no .part, no b, no c"
    );
    assert_eq!(rig.log().last().unwrap(), "unmount sda1");
    assert_eq!(rig.slot.running(), None);
}

#[test]
fn an_aiff_the_library_converts_in_the_background_is_counted_as_converting() {
    let rig = rig();
    rig.put("a.aiff", b"aiff data");
    rig.put("b.flac", b"flac data");
    rig.library.ingest_answers(
        "a.aiff",
        Ok(library_ipc_client::IngestResult::Pending {
            message: "converting".into(),
        }),
    );
    let planned = rig.plan();
    let done = rig.start(&planned);
    assert_eq!((done.imported, done.failed), (2, 0));
    assert_eq!(done.progress.converting, 1);
}

#[test]
fn a_file_the_library_refuses_is_reported_with_its_reason_and_the_rest_go_on() {
    let rig = rig();
    rig.put("a.flac", b"a");
    rig.put("b.flac", b"b");
    rig.library.ingest_answers(
        "a.flac",
        Ok(library_ipc_client::IngestResult::Failure {
            message: "not audio".into(),
        }),
    );
    let planned = rig.plan();
    let done = rig.start(&planned);
    assert_eq!((done.imported, done.failed), (1, 1));
    assert_eq!(
        done.failures,
        vec![FileFailure {
            name: "MUSIC/a.flac".into(),
            reason: "not audio".into()
        }]
    );
}

#[test]
fn a_resumed_import_is_a_new_plan_that_offers_the_rest_without_copying_a_file_twice() {
    let rig = rig();
    rig.put("a.flac", b"first");
    rig.put("b.flac", b"second");
    // The first import: the library takes a and fails on b.
    rig.library.ingest_answers(
        "b.flac",
        Ok(library_ipc_client::IngestResult::Failure {
            message: "disk full".into(),
        }),
    );
    let planned = rig.plan();
    assert_eq!(planned.plan.as_ref().unwrap().summary.new.files, 2);
    let first = rig.start(&planned);
    assert_eq!((first.imported, first.failed), (1, 1));

    // Later: the library holds a (it is a Content hit now) and the disk has room.
    rig.library.knows(
        content_of(b"first").as_str(),
        known(MatchTier::Content, TrackState::Live, b"first"),
    );
    rig.library.ingest_answers(
        "b.flac",
        Ok(library_ipc_client::IngestResult::Success {
            hash: None,
            message: "ingested".into(),
            warnings: Vec::new(),
        }),
    );
    let again = rig.plan();
    let summary = again.plan.as_ref().unwrap().summary;
    assert_eq!((summary.new.files, summary.by_content), (1, 1));
    let second = rig.start(&again);
    assert_eq!((second.imported, second.failed), (1, 0));
    // b was in the inbox from the first run: it is ingested from there, not copied again
    assert_eq!(rig.inbox_tree(), ["usb/MUSIC/a.flac", "usb/MUSIC/b.flac"]);
    assert_eq!(
        rig.library.ingested(),
        ["usb/MUSIC/a.flac", "usb/MUSIC/b.flac", "usb/MUSIC/b.flac"]
    );
}

// ---- a cancel while planning, a drive taken out, the cache -----------------------------------------

#[test]
fn a_cancel_that_comes_while_the_library_is_asked_is_not_lost() {
    let rig = rig();
    rig.put("a.flac", b"a");
    {
        let importer = Arc::clone(&rig.importer);
        rig.library.after_each_known_files(move || {
            importer.handle(ImportRequest::Cancel);
        });
    }
    let ended = rig.plan();
    assert_eq!(ended.phase, ImportPhase::Cancelled);
    assert_eq!(ended.plan, None);
    assert_eq!(rig.log().last().unwrap(), "unmount sda1");
    assert_eq!(
        refusal(rig.ask(rig.start_request(PlanId::new(1)))),
        ImportRefusal::NoPlan
    );
}

#[test]
fn once_a_cancelled_plan_says_so_nothing_of_it_holds_the_drive_any_more() {
    let rig = rig();
    rig.put("a.flac", b"a");
    {
        let importer = Arc::clone(&rig.importer);
        rig.library.after_each_known_files(move || {
            importer.handle(ImportRequest::Cancel);
        });
    }
    // A watcher: the moment `Cancelled` can be seen, the drive must be free to eject.
    let watcher = {
        let (importer, mounts) = (Arc::clone(&rig.importer), Arc::clone(&rig.mounts));
        // yields before it looks, so every run goes through the same lines however soon the
        // cancel shows
        std::thread::spawn(move || loop {
            std::thread::yield_now();
            let seen = matches!(
                importer.handle(ImportRequest::Status),
                ImportResponse::Status { status: Some(s), .. } if s.phase == ImportPhase::Cancelled
            );
            if seen {
                return mounts.eject(&sda1(), None).map(|_| ());
            }
        })
    };
    rig.plan();
    assert_eq!(
        watcher.join().unwrap(),
        Ok(()),
        "no lease was left when Cancelled showed"
    );
}

#[test]
fn a_drive_taken_out_cancels_its_import_and_a_new_medium_is_identified() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let mut poller = Poller::new(
        Arc::clone(&rig.mounts),
        rig.table.clone(),
        Duration::from_secs(2),
    )
    .with_drive_import((*rig.importer).clone());
    poller.tick(Duration::ZERO);
    let planned = rig.plan();
    assert_eq!(planned.phase, ImportPhase::Planned);

    rig.mounts.hardware().unplug("sda");
    poller.tick(Duration::from_secs(2));
    assert_eq!(rig.status().phase, ImportPhase::Cancelled);
    assert_eq!(rig.log().last().unwrap(), "unmount sda1");
    // the drive is not there to start from, and the plan is gone either way
    assert!(matches!(
        refusal(rig.ask(rig.start_request(planned.plan_id.unwrap()))),
        ImportRefusal::Device { .. }
    ));
    assert_eq!(rig.status().plan_id, planned.plan_id);
    assert_eq!(rig.status().phase, ImportPhase::Cancelled);

    let other = tempfile::tempdir().unwrap();
    rig.mounts.hardware().plug(
        "sda",
        "sda1",
        Some("OTHER"),
        Filesystem::Exfat,
        other.path(),
    );
    poller.tick(Duration::from_secs(4));
    assert!(rig.table.entries().iter().any(|e| e.name() == "OTHER"));
}

#[test]
fn a_file_whose_copy_did_not_match_is_forgotten_by_the_cache_and_read_again_by_the_next_plan() {
    let cache = tempfile::tempdir().unwrap();
    let rig = rig_with_cache(Some(cache.path().join("hash-cache.json")));
    rig.put("good.flac", b"good one");
    rig.put("bad.flac", b"bad one!");
    let planned = rig.plan();

    let path = rig.drive.path().join("bad.flac");
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, b"BAD ONE!").unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let done = rig.start(&planned);
    assert_eq!(done.failed, 1);
    assert!(
        done.failures[0].reason.ends_with("plan again"),
        "{:?}",
        done.failures
    );

    let again = rig.plan();
    assert_eq!(
        again.progress.cache_hits, 1,
        "only the file that was not wrong comes from the cache"
    );
    let ended = rig.start(&again);
    assert_eq!((ended.imported, ended.failed), (2, 0), "{ended:?}");
}

// ---- eject --------------------------------------------------------------------------------------

fn sda1() -> KernelName {
    KernelName::new("sda1").unwrap()
}

#[test]
fn an_eject_gives_up_a_waiting_plan_and_the_drive_is_unmounted() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let planned = rig.plan();
    assert!(rig.importer.release_device(&sda1(), Duration::ZERO));
    assert_eq!(rig.status().phase, ImportPhase::Cancelled);
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
    assert_eq!(
        refusal(rig.ask(rig.start_request(planned.plan_id.unwrap()))),
        ImportRefusal::NoPlan
    );
}

#[test]
fn an_eject_during_the_copy_cancels_it_leaves_no_partial_file_and_lets_go_of_the_drive() {
    let rig = rig();
    for name in ["a.flac", "b.flac", "c.flac"] {
        rig.put(name, name.as_bytes());
    }
    let planned = rig.plan();
    let asked = Arc::new(Mutex::new(None));
    {
        let (importer, asked) = (Arc::clone(&rig.importer), Arc::clone(&asked));
        rig.library.after_each_ingest(move || {
            // the copy is running: the eject asks it to stop and does not wait here
            let mut first = asked.lock().unwrap();
            if first.is_none() {
                *first = Some(importer.release_device(&sda1(), Duration::ZERO));
            }
        });
    }
    let ended = rig.start(&planned);
    assert_eq!(*asked.lock().unwrap(), Some(false), "it was still running");
    assert_eq!(ended.phase, ImportPhase::Cancelled);
    assert_eq!(ended.imported, 1);
    assert_eq!(
        rig.inbox_tree(),
        ["usb/MUSIC/a.flac"],
        "no part, no b, no c"
    );
    assert_eq!(rig.log().last().unwrap(), "unmount sda1");
    // now nothing of the import holds the drive
    assert!(rig.importer.release_device(&sda1(), Duration::ZERO));
}

#[test]
fn a_drive_the_import_was_never_on_is_let_go_of_at_once() {
    let rig = rig();
    assert!(rig.importer.release_device(&sda1(), Duration::ZERO));
    rig.put("a.flac", b"a");
    rig.plan();
    let other = KernelName::new("sdz1").unwrap();
    assert!(rig.importer.release_device(&other, Duration::ZERO));
    assert_eq!(rig.status().phase, ImportPhase::Planned, "left alone");
}

#[test]
fn a_finished_import_leaves_nothing_mounted() {
    let rig = rig();
    rig.put("a.flac", b"a");
    let planned = rig.plan();
    let done = rig.start(&planned);
    assert_eq!(done.phase, ImportPhase::Done);
    assert_eq!(rig.log().last().unwrap(), "unmount sda1");
    // the same drive can be mounted afresh: no lease is left holding it
    assert!(rig.mounts.lease_for_import(&sda1(), None).is_ok());
}

// ---- the words and the pure parts ---------------------------------------------------------------

fn entry(label: Option<&str>) -> DeviceEntry {
    DeviceEntry {
        device: KernelName::new("sdb1").unwrap(),
        fingerprint: DeviceFingerprint {
            usb_id: "058f:6335".parse().unwrap(),
            usb_serial: None,
            fs: Some(Filesystem::Exfat),
            fs_uuid: None,
            label: label.map(VolumeLabel::new),
            size: ByteSize::new(1),
        },
        state: usb_protocol::DeviceState::Unregistered {
            marker: None,
            suggestion: None,
        },
        content: None,
        ejected: false,
    }
}

#[test]
fn the_files_are_filed_under_the_volume_label_made_safe_or_the_kernel_name() {
    assert_eq!(label_of(&entry(Some("DJ Stick"))).as_str(), "DJ Stick");
    assert_eq!(label_of(&entry(Some("../../etc"))).as_str(), "_.._etc");
    assert_eq!(label_of(&entry(Some("a/b"))).as_str(), "a_b");
    assert_eq!(label_of(&entry(Some("..."))).as_str(), "sdb1");
    assert_eq!(label_of(&entry(None)).as_str(), "sdb1");
}

#[test]
fn a_name_on_the_drive_that_the_inbox_cannot_hold_is_a_failure_not_a_path() {
    assert_eq!(
        inbox_name("MUSIC/a.flac").unwrap().as_str(),
        "usb/MUSIC/a.flac"
    );
    // one level more than the walk allows, because of the `usb/` in front
    let deep = format!("MUSIC/{}x.flac", "d/".repeat(InboxPath::MAX_DEPTH - 1));
    assert!(inbox_name(&deep).is_err());
}

#[test]
fn what_a_plan_leaves_out_is_listed_up_to_a_limit_and_counted_in_full() {
    let scan = Scan {
        unreadable: (0..MAX_LISTED + 50)
            .map(|n| (format!("MUSIC/f{n}.flac"), "Permission denied".to_string()))
            .collect(),
        ..Scan::default()
    };
    let plan = wire_plan(&Summary::of(&[], &scan), &scan, &[]);
    assert_eq!(plan.summary.unreadable, MAX_LISTED + 50);
    assert_eq!(plan.unreadable.len(), MAX_LISTED);
}

fn planned_fs() -> FsIdentity {
    FsIdentity {
        diskseq: Some(DiskSeq::new(1)),
        uuid: Some(FsUuid::new("0123-4567")),
        dev: 42,
    }
}

fn seen(diskseq: u64, uuid: &str) -> Option<Seen> {
    Some(Seen {
        diskseq: Some(DiskSeq::new(diskseq)),
        uuid: Some(FsUuid::new(uuid)),
    })
}

#[test]
fn the_mount_is_checked_against_the_drive_the_file_system_and_the_mounts_device_number() {
    let device = KernelName::new("sda1").unwrap();
    let check = |now, dev| check_same_fs(&planned_fs(), &device, now, dev);
    assert_eq!(check(seen(1, "0123-4567"), Some(42)), Ok(()));
    assert!(check(None, Some(42)).unwrap_err().contains("not attached"));
    assert!(check(seen(2, "0123-4567"), Some(42))
        .unwrap_err()
        .contains("another drive"));
    assert!(check(seen(1, "ffff-ffff"), Some(42))
        .unwrap_err()
        .contains("file system of sda1"));
    // the same drive and file system, but not the mount that was walked
    for dev in [Some(43), None] {
        assert!(check(seen(1, "0123-4567"), dev)
            .unwrap_err()
            .contains("what is mounted for sda1"));
    }
}

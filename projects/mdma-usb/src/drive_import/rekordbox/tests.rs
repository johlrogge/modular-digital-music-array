//! The rekordbox import on the node, end to end against fakes: the admin service (the folder of
//! a stick built by `pioneer_export` stands for the mount), the library in memory
//! (`rekordbox_import`'s test node, over a connection of the job's own) and a tempdir for the
//! inbox (the copy is real).

use super::super::library::fake::FakeImportLibrary;
use super::super::*;
use crate::hardware::fake::FakeHardware;
use crate::poller::Poller;
use library_ipc_client::{ContentHash, PlaylistName};
use mdma_client::LibraryBackend;
use pretty_assertions::assert_eq;
use rekordbox_import::test_support::stick_rig::{TestNode, TestStick, LABEL};
use rekordbox_import_report::{
    Kinds, Mode, Orphaned, PlaylistId, PlaylistSelection, Section, Selection,
};
use removable_media::Filesystem;
use std::collections::HashSet;
use std::time::Duration;
use storage_primitives::ByteSize;
use usb_protocol::{
    BucketKind, LibraryMatch, Page, PlanRows, PlanSection, PlaylistRow, TrackState, MAX_PAGE,
};

fn entity(c: char) -> ContentHash {
    ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
}

fn reference(text: &str) -> DeviceRef {
    text.parse().unwrap()
}

/// Waits nothing: the job's backoff in a test.
fn no_wait(_: Duration, _: &AtomicBool) {}

/// What the inbox's volume says of its free space: a test may change it, and act when it is
/// asked (just before each copy).
type Space = Arc<Mutex<Box<dyn FnMut() -> std::io::Result<ByteSize> + Send>>>;

/// Room enough for anything.
fn roomy() -> std::io::Result<ByteSize> {
    Ok(ByteSize::new(u64::MAX / 2))
}

struct Rig {
    importer: Arc<DriveImporter<FakeHardware>>,
    space: Space,
    mounts: Arc<Mounts<FakeHardware>>,
    slot: Arc<JobSlot>,
    node: TestNode,
    stick: TestStick,
    inbox: tempfile::TempDir,
    _cache: tempfile::TempDir,
}

/// The stick `stick` (vfat, labelled `STICK`) in `sda1`, which the table has seen; a library
/// that converts what it is handed into `converted`.
fn rig(stick: TestStick) -> Rig {
    let inbox = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mounts = Arc::new(Mounts::new(FakeHardware::default()));
    mounts
        .hardware()
        .plug("sda", "sda1", Some(LABEL), Filesystem::Vfat, stick.root());
    let table = DeviceTable::default();
    Poller::new(Arc::clone(&mounts), table.clone(), Duration::from_secs(2)).tick(Duration::ZERO);
    mounts.hardware().clear_log();
    let node = TestNode::new(entity('z'));
    let address = node.library.address().to_string();
    let slot = Arc::new(JobSlot::default());
    let space: Space = Arc::new(Mutex::new(Box::new(roomy)));
    let asked = Arc::clone(&space);
    let importer = Arc::new(
        DriveImporter::new(
            Arc::clone(&mounts),
            table,
            Arc::new(FakeImportLibrary::default()),
            Arc::clone(&slot),
            inbox.path().to_path_buf(),
            Some(cache.path().join("hash-cache.json")),
        )
        .with_rekordbox(Arc::new(move || {
            LibraryBackend::connect_direct(&address).map_err(|e| e.to_string())
        }))
        .with_sleep(no_wait)
        .with_free_space(Arc::new(move |_| (asked.lock().unwrap())())),
    );
    Rig {
        importer,
        space,
        mounts,
        slot,
        node,
        stick,
        inbox,
        _cache: cache,
    }
}

fn everything() -> Selection {
    Selection {
        playlists: PlaylistSelection::default(),
        orphaned: Orphaned::All,
        mode: Mode::Import(Kinds {
            audio: true,
            ..Kinds::default()
        }),
        ..Selection::default()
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

    fn lines(&self) -> Vec<String> {
        match self.ask(ImportRequest::Status) {
            ImportResponse::Status { lines, .. } => lines,
            other => panic!("expected a status, got {other:?}"),
        }
    }

    fn wait(&self) -> UsbImportStatus {
        self.slot.wait_until_free();
        self.status()
    }

    fn plan(&self) -> UsbImportStatus {
        match self.ask(ImportRequest::PlanRekordbox {
            device: reference("sda1"),
        }) {
            ImportResponse::Status { .. } => self.wait(),
            other => panic!("the plan was refused: {other:?}"),
        }
    }

    fn start(&self, plan_id: PlanId, selection: Selection) -> ImportResponse {
        self.ask(ImportRequest::StartRekordbox {
            device: reference("sda1"),
            plan_id,
            selection,
        })
    }

    fn page(
        &self,
        plan_id: PlanId,
        section: PlanSection,
        offset: usize,
        limit: usize,
    ) -> ImportResponse {
        self.ask(ImportRequest::PlanPage {
            plan_id,
            section,
            offset,
            limit,
        })
    }

    fn rows(&self, plan_id: PlanId, section: PlanSection) -> PlanRows {
        match self.page(plan_id, section, 0, MAX_PAGE) {
            ImportResponse::Page { rows, .. } => rows,
            other => panic!("expected a page, got {other:?}"),
        }
    }

    /// What was mounted and unmounted, in order.
    fn log(&self) -> Vec<String> {
        self.mounts
            .hardware()
            .log()
            .into_iter()
            .filter(|line| line.contains("mount"))
            .collect()
    }
}

fn refusal(response: ImportResponse) -> ImportRefusal {
    match response {
        ImportResponse::Refused { error } => error,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn track_states(rows: PlanRows) -> Vec<(String, TrackState)> {
    let rows = match rows {
        PlanRows::PlaylistTracks(page) | PlanRows::Orphaned(page) | PlanRows::Bucket(page) => {
            page.items
        }
        other => panic!("expected track rows, got {other:?}"),
    };
    rows.into_iter().map(|r| (r.track.who, r.state)).collect()
}

// ---- plan -------------------------------------------------------------------------------------

#[test]
fn nothing_is_planned_on_plug_in_only_when_asked() {
    let rig = rig(TestStick::of(&["One"]));
    assert_eq!(
        rig.ask(ImportRequest::Status),
        ImportResponse::Status {
            status: None,
            lines: vec![]
        }
    );
    assert!(rig.log().is_empty(), "{:?}", rig.log());
}

#[test]
fn a_plan_mounts_read_only_reads_the_stick_and_says_what_the_library_lacks() {
    let rig = rig(TestStick::with_playlists(
        &["One", "Two", "Three"],
        &[("Set", &["One", "Two"]), ("Other", &["Three"])],
    ));

    let status = rig.plan();

    assert_eq!(status.phase, ImportPhase::Planned, "{status:?}");
    assert_eq!(status.kind, PlanKind::Rekordbox);
    assert_eq!(status.label, LABEL);
    assert_eq!(
        rig.log(),
        ["mount-for-import sda1"],
        "the mount is kept with the plan"
    );
    let summary = status.rekordbox.expect("a rekordbox summary");
    assert_eq!(summary.playlists, 2);
    assert_eq!(summary.orphaned, 0);
    assert_eq!(summary.buckets.total, 3);
    assert_eq!(summary.buckets.not_in_library, 3);
    assert!(
        summary.default_kinds.audio,
        "the stick has tracks the library lacks"
    );
    assert!(summary.bytes_not_in_library > 0);
    assert_eq!(summary.unlisted_audio, 0);
    assert_eq!(rig.lines(), ["plan 1: 3 tracks, 3 not in the library"]);
    // nothing was copied or written
    assert!(std::fs::read_dir(rig.inbox.path())
        .unwrap()
        .next()
        .is_none());
    assert_eq!(rig.node.written_to().len(), 0);
}

#[test]
fn a_plan_is_paged_by_section_in_stick_order() {
    let rig = rig(TestStick::with_playlists(
        &["One", "Two", "Three"],
        &[("Set", &["Two", "One"]), ("Other", &["Three"])],
    ));
    // the library has a playlist of the name: importing replaces it
    rig.node
        .library
        .backend
        .playlist_new(&PlaylistName::new("Set").unwrap(), String::new())
        .unwrap();
    let id = rig.plan().plan_id.unwrap();

    assert_eq!(
        rig.rows(id, PlanSection::Playlists),
        PlanRows::Playlists(Page {
            total: 2,
            items: vec![
                PlaylistRow {
                    id: PlaylistId::new(["Set"]),
                    mdma_name: "Set".into(),
                    replaces: true,
                    in_library: 0,
                    not_in_library: 2,
                    missing: 0,
                },
                PlaylistRow {
                    id: PlaylistId::new(["Other"]),
                    mdma_name: "Other".into(),
                    replaces: false,
                    in_library: 0,
                    not_in_library: 1,
                    missing: 0,
                }
            ]
        })
    );
    assert_eq!(
        track_states(rig.rows(id, PlanSection::PlaylistTracks(PlaylistId::new(["Set"])))),
        [
            ("Artist - Two".to_string(), TrackState::NotInLibrary),
            ("Artist - One".to_string(), TrackState::NotInLibrary)
        ]
    );
    // (a stick `pioneer_export` writes has no track outside a playlist: see `plan`'s tests)
    assert!(track_states(rig.rows(id, PlanSection::Orphaned)).is_empty());
    assert_eq!(
        track_states(rig.rows(id, PlanSection::Bucket(BucketKind::New))).len(),
        3
    );
    assert!(track_states(rig.rows(id, PlanSection::Bucket(BucketKind::SameFile))).is_empty());
    // a page of one, and one past the end: the true total either way
    match rig.page(id, PlanSection::Bucket(BucketKind::New), 1, 1) {
        ImportResponse::Page {
            offset: 1,
            rows: PlanRows::Bucket(page),
            ..
        } => {
            assert_eq!(page.total, 3);
            assert_eq!(page.items.len(), 1);
        }
        other => panic!("expected a page, got {other:?}"),
    }
    match rig.page(id, PlanSection::Playlists, 1000, 10) {
        ImportResponse::Page {
            rows: PlanRows::Playlists(page),
            ..
        } => assert_eq!((page.total, page.items.len()), (2, 0)),
        other => panic!("expected a page, got {other:?}"),
    }
    // nothing of the library matches: no fact would change
    match rig.rows(id, PlanSection::Changes(Section::BeatGrid)) {
        PlanRows::Changes(page) => assert_eq!(page.total, 0),
        other => panic!("expected changes, got {other:?}"),
    }
    match rig.rows(id, PlanSection::UnlistedAudio) {
        PlanRows::UnlistedAudio(page) => assert_eq!(page.total, 0),
        other => panic!("expected unlisted audio, got {other:?}"),
    }
}

#[test]
fn audio_the_pdb_does_not_list_is_counted_and_paged_not_imported() {
    let stick = TestStick::of(&["One"]);
    let stray = stick.root().join("Contents/Stray/loose.wav");
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    std::fs::write(
        &stray,
        audio_fixtures::testkit::AiffBuilder::new()
            .frames(10)
            .build(),
    )
    .unwrap();
    let rig = rig(stick);
    let id = rig.plan().plan_id.unwrap();
    match rig.rows(id, PlanSection::UnlistedAudio) {
        PlanRows::UnlistedAudio(page) => {
            assert_eq!(page.total, 1);
            assert_eq!(page.items[0].path, "Contents/Stray/loose.wav");
        }
        other => panic!("expected unlisted audio, got {other:?}"),
    }
}

#[test]
fn pages_are_refused_with_what_is_wrong() {
    let rig = rig(TestStick::of(&["One"]));
    let first = PlanId::new(1);
    assert_eq!(
        refusal(rig.page(first, PlanSection::Playlists, 0, 10)),
        ImportRefusal::NoPlan
    );
    let id = rig.plan().plan_id.unwrap();
    assert_eq!(
        refusal(rig.page(
            id,
            PlanSection::PlaylistTracks(PlaylistId::new(["Nope"])),
            0,
            10
        )),
        ImportRefusal::UnknownPlaylist {
            id: PlaylistId::new(["Nope"])
        }
    );
    assert!(matches!(
        refusal(rig.page(id, PlanSection::Bucket(BucketKind::Unknown), 0, 10)),
        ImportRefusal::Unsupported { .. }
    ));
    // a newer plan makes it stale
    let newer = rig.plan().plan_id.unwrap();
    assert!(matches!(
        refusal(rig.page(id, PlanSection::Playlists, 0, 10)),
        ImportRefusal::Stale { .. }
    ));
    // a music plan is no rekordbox plan
    match rig.ask(ImportRequest::Plan {
        device: reference("sda1"),
    }) {
        ImportResponse::Status { .. } => {}
        other => panic!("the music plan was refused: {other:?}"),
    }
    let music = rig.wait().plan_id.unwrap();
    assert!(newer != music);
    assert_eq!(
        refusal(rig.page(music, PlanSection::Playlists, 0, 10)),
        ImportRefusal::NotRekordbox
    );
    assert_eq!(
        refusal(rig.start(music, everything())),
        ImportRefusal::NotRekordbox
    );
    // a cancel throws the plan away
    let id = rig.plan().plan_id.unwrap();
    rig.ask(ImportRequest::Cancel);
    assert_eq!(
        refusal(rig.page(id, PlanSection::Playlists, 0, 10)),
        ImportRefusal::NoPlan
    );
    assert!(
        rig.log().ends_with(&["unmount sda1".to_string()]),
        "{:?}",
        rig.log()
    );
}

#[test]
fn an_eject_throws_the_waiting_plan_away_and_unmounts() {
    let rig = rig(TestStick::of(&["One"]));
    let id = rig.plan().plan_id.unwrap();
    assert!(rig
        .importer
        .release_device(&KernelName::new("sda1").unwrap(), Duration::ZERO));
    assert_eq!(rig.status().phase, ImportPhase::Cancelled);
    assert_eq!(
        rig.lines(),
        ["cancelled: the plan was given up, nothing was imported"]
    );
    assert_eq!(
        refusal(rig.page(id, PlanSection::Playlists, 0, 10)),
        ImportRefusal::NoPlan
    );
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
}

#[test]
fn a_folder_without_a_rekordbox_database_fails_the_plan() {
    let stick = TestStick::of(&["One"]);
    std::fs::remove_file(stick.root().join(rekordbox_import::stick::EXPORT_PDB)).unwrap();
    let rig = rig(stick);
    let status = rig.plan();
    assert_eq!(status.phase, ImportPhase::Failed);
    assert_eq!(
        rig.lines(),
        ["failed: not a rekordbox stick: STICK has no PIONEER/rekordbox/export.pdb"]
    );
    assert_eq!(
        status.error.as_deref(),
        Some("not a rekordbox stick: STICK has no PIONEER/rekordbox/export.pdb")
    );
    assert_eq!(status.failure, Some(JobFailure::NotRekordboxStick));
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
}

// ---- start ------------------------------------------------------------------------------------

#[test]
fn a_start_with_a_selection_that_names_no_playlist_of_the_plan_is_refused() {
    let rig = rig(TestStick::of(&["One"]));
    let id = rig.plan().plan_id.unwrap();
    let mut selection = everything();
    selection.playlists = PlaylistSelection::Only(vec![PlaylistId::new(["Nope"])]);
    assert_eq!(
        refusal(rig.start(id, selection)),
        ImportRefusal::UnknownPlaylist {
            id: PlaylistId::new(["Nope"])
        }
    );
    assert!(matches!(
        refusal(rig.start(PlanId::new(99), everything())),
        ImportRefusal::Stale { .. }
    ));
    assert_eq!(
        rig.status().phase,
        ImportPhase::Planned,
        "the plan still waits"
    );
}

#[test]
fn a_start_copies_what_the_library_lacks_into_the_inbox_unmounts_and_applies_as_it_converts() {
    let rig = rig(TestStick::of(&["One", "Two"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    rig.node.converts(&rig.stick, "Two", entity('b'));
    // what the job is doing when the stick is given back
    let at_unmount: Arc<Mutex<Option<(ImportPhase, usize)>>> = Arc::default();
    let (seen, importer) = (Arc::clone(&at_unmount), Arc::clone(&rig.importer));
    let id = rig.plan().plan_id.unwrap();
    rig.mounts.hardware().on_unmount(move |_| {
        if let ImportResponse::Status {
            status: Some(status),
            ..
        } = importer.handle(ImportRequest::Status)
        {
            *seen.lock().unwrap() = Some((status.phase, status.imported));
        }
    });

    match rig.start(id, everything()) {
        ImportResponse::Status {
            status: Some(status),
            ..
        } => assert_eq!(status.phase, ImportPhase::Copying),
        other => panic!("the start was refused: {other:?}"),
    }
    let status = rig.wait();

    assert_eq!(status.phase, ImportPhase::Done, "{status:?}");
    assert_eq!((status.imported, status.failed), (2, 0));
    // both files are in the inbox at their shared paths, and were ingested from there
    let inboxed = [rig.stick.inbox("One"), rig.stick.inbox("Two")];
    for path in &inboxed {
        assert!(rig.inbox.path().join(path).is_file(), "{path}");
    }
    assert_eq!(rig.node.ingested(), inboxed);
    let mut placed = files_in(rig.inbox.path());
    placed.sort();
    let mut expected = inboxed.to_vec();
    expected.sort();
    assert_eq!(placed, expected, "nothing is left staged");
    assert_eq!(
        rig.node.written_to(),
        HashSet::from([entity('a'), entity('b')])
    );
    assert!(rig.node.library.playlist("Set").is_some());
    // the stick went back once all was sent, while the job still ran
    let (phase, _) = at_unmount.lock().unwrap().expect("unmounted");
    assert_eq!(phase, ImportPhase::Copying);
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
    assert!(
        rig.lines().iter().any(|l| l.contains("2 applied")),
        "{:?}",
        rig.lines()
    );
}

#[test]
fn an_excluded_track_is_not_copied_and_its_playlist_line_says_excluded() {
    let rig = rig(TestStick::of(&["One", "Two"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    rig.node.converts(&rig.stick, "Two", entity('b'));
    let two = rig
        .stick
        .collection
        .tracks
        .iter()
        .find(|t| t.track.name == "Two")
        .unwrap()
        .track
        .track_id;
    let planned = rig.plan();
    // the plan says this node leaves tracks out, so a client may offer it
    assert!(planned.rekordbox.as_ref().unwrap().takes_exclude);
    let selection = Selection {
        exclude: vec![two],
        ..everything()
    };

    match rig.start(planned.plan_id.unwrap(), selection) {
        ImportResponse::Status {
            status: Some(_), ..
        } => {}
        other => panic!("the start was refused: {other:?}"),
    }
    let status = rig.wait();

    assert_eq!(status.phase, ImportPhase::Done, "{status:?}");
    assert_eq!((status.imported, status.failed), (1, 0));
    assert_eq!(rig.node.ingested(), [rig.stick.inbox("One")]);
    assert_eq!(rig.node.written_to(), HashSet::from([entity('a')]));
    let set = rig.node.library.playlist("Set").expect("written");
    assert!(
        set.contains(&format!(
            "# missing: Artist - Two (excluded; rekordbox stick {LABEL})"
        )),
        "{set}"
    );
}

#[test]
fn the_status_says_all_audio_is_sent_from_the_event_until_the_job_is_dismissed() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    let planned = rig.plan();
    assert!(!planned.all_sent, "a plan has sent nothing");
    let started = match rig.start(planned.plan_id.unwrap(), everything()) {
        ImportResponse::Status {
            status: Some(status),
            ..
        } => status,
        other => panic!("the start was refused: {other:?}"),
    };
    assert!(!started.all_sent);

    let done = rig.wait();

    assert_eq!(done.phase, ImportPhase::Done, "{done:?}");
    assert!(done.all_sent, "kept after the job is over: {done:?}");
    match rig
        .importer
        .handle(ImportRequest::Dismiss { job: done.job })
    {
        ImportResponse::Status {
            status: Some(status),
            ..
        } => assert!(status.acknowledged && !status.all_sent, "{status:?}"),
        other => panic!("the dismiss was refused: {other:?}"),
    }
}

#[test]
fn a_replan_after_a_run_finds_the_files_in_the_library_by_the_hash_cache() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    let id = rig.plan().plan_id.unwrap();
    rig.start(id, everything());
    assert_eq!(rig.wait().phase, ImportPhase::Done);

    let replanned = rig.plan();

    let summary = replanned.rekordbox.unwrap();
    assert_eq!(summary.buckets.same_file, 1, "{summary:?}");
    assert!(!summary.default_kinds.audio, "nothing is left to bring in");
    assert_eq!(
        track_states(rig.rows(
            replanned.plan_id.unwrap(),
            PlanSection::Bucket(BucketKind::SameFile)
        )),
        [(
            "Artist - One".to_string(),
            TrackState::InLibrary {
                how: LibraryMatch::SameFile
            }
        )]
    );
}

#[test]
fn an_eject_after_every_file_is_sent_lets_the_job_finish() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    let id = rig.plan().plan_id.unwrap();
    let released: Arc<Mutex<Option<bool>>> = Arc::default();
    let (said, importer) = (Arc::clone(&released), Arc::clone(&rig.importer));
    let waited: Arc<Mutex<Option<std::thread::JoinHandle<bool>>>> = Arc::default();
    let eject = Arc::clone(&waited);
    let unmounted = Arc::new(AtomicBool::new(false));
    let given_back = Arc::clone(&unmounted);
    rig.mounts.hardware().on_unmount(move |device| {
        // while the stick is being given back an eject waits for that, and cancels nothing
        *said.lock().unwrap() = Some(importer.release_device(device, Duration::ZERO));
        let (importer, device) = (Arc::clone(&importer), device.clone());
        *eject.lock().unwrap() = Some(std::thread::spawn(move || {
            importer.release_device(&device, Duration::from_secs(10))
        }));
        given_back.store(true, Ordering::SeqCst);
    });
    // the job waits for the conversion with the stick given back: an eject then lets it go on
    let after: Arc<Mutex<Option<bool>>> = Arc::default();
    let (said_after, importer) = (Arc::clone(&after), Arc::clone(&rig.importer));
    rig.node.on_status(move || {
        let mut said = said_after.lock().unwrap();
        if unmounted.load(Ordering::SeqCst) && said.is_none() {
            *said =
                Some(importer.release_device(&KernelName::new("sda1").unwrap(), Duration::ZERO));
        }
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(
        *released.lock().unwrap(),
        Some(false),
        "not given back yet: the eject waits"
    );
    let eject = waited.lock().unwrap().take().expect("an eject was asked");
    assert!(eject.join().unwrap(), "given back once unmounted");
    assert_eq!(
        *after.lock().unwrap(),
        Some(true),
        "given back: the eject does not wait for the job"
    );
    assert_eq!(status.phase, ImportPhase::Done, "not cancelled: {status:?}");
    assert_eq!(
        refusal(rig.page(id, PlanSection::Playlists, 0, 10)),
        ImportRefusal::NoPlan,
        "the plan is gone with the stick"
    );
    assert_eq!(rig.node.written_to(), HashSet::from([entity('a')]));
}

#[test]
fn a_cancel_stops_the_job_and_files_already_handed_over_are_left_to_the_library() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    let id = rig.plan().plan_id.unwrap();
    // cancelled once all is sent: before the conversion is followed to its end
    let importer = Arc::clone(&rig.importer);
    rig.mounts.hardware().on_unmount(move |_| {
        importer.handle(ImportRequest::Cancel);
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(status.phase, ImportPhase::Cancelled, "{status:?}");
    assert_eq!(rig.node.ingested(), [rig.stick.inbox("One")]);
    assert!(rig.node.written_to().is_empty());
    assert!(
        rig.lines()
            .iter()
            .any(|l| l.contains("cancelled") || l.contains("again")),
        "{:?}",
        rig.lines()
    );
}

// ---- cancel and eject while it runs ------------------------------------------------------------

#[test]
fn an_eject_while_the_library_is_searched_for_the_plan_stops_it_and_unmounts() {
    let rig = rig(TestStick::of(&["One", "Two"]));
    let (importer, waited) = (
        Arc::clone(&rig.importer),
        Arc::new(Mutex::new(None::<(bool, std::thread::JoinHandle<bool>)>)),
    );
    let eject = Arc::clone(&waited);
    rig.node.on_search(move || {
        let mut eject = eject.lock().unwrap();
        if eject.is_some() {
            return;
        }
        let sda1 = KernelName::new("sda1").unwrap();
        // asked to stop at once (the plan is in this very search, so it is not over yet) ...
        let now = importer.release_device(&sda1, Duration::ZERO);
        // ... and an eject that waits sees it stop
        let importer = Arc::clone(&importer);
        let later =
            std::thread::spawn(move || importer.release_device(&sda1, Duration::from_secs(10)));
        *eject = Some((now, later));
    });

    let status = rig.plan();

    let (now, later) = waited.lock().unwrap().take().expect("an eject was asked");
    assert!(!now);
    assert!(later.join().unwrap(), "the plan let go of the stick");
    assert_eq!(status.phase, ImportPhase::Cancelled, "{status:?}");
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
    assert_eq!(
        refusal(rig.page(PlanId::new(1), PlanSection::Playlists, 0, 10)),
        ImportRefusal::NoPlan
    );
}

/// Every file of `dir`, relative (hidden ones too).
fn files_in(dir: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, base: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, base, out);
            } else {
                out.push(path.strip_prefix(base).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn a_cancel_while_a_file_is_copied_leaves_no_part_and_gives_the_stick_back() {
    let rig = rig(TestStick::of(&["One"]));
    let id = rig.plan().plan_id.unwrap();
    let importer = Arc::clone(&rig.importer);
    *rig.space.lock().unwrap() = Box::new(move || {
        importer.handle(ImportRequest::Cancel);
        roomy()
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(status.phase, ImportPhase::Cancelled, "{status:?}");
    assert!(
        files_in(rig.inbox.path()).is_empty(),
        "{:?}",
        files_in(rig.inbox.path())
    );
    assert!(rig.node.ingested().is_empty());
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
}

#[test]
fn an_eject_while_a_file_is_copied_ends_the_job_as_cancelled() {
    let rig = rig(TestStick::of(&["One"]));
    let id = rig.plan().plan_id.unwrap();
    let importer = Arc::clone(&rig.importer);
    let asked: Arc<Mutex<Option<bool>>> = Arc::default();
    let said = Arc::clone(&asked);
    *rig.space.lock().unwrap() = Box::new(move || {
        let sda1 = KernelName::new("sda1").unwrap();
        // the job holds the stick: asked to stop, not given back yet
        *said.lock().unwrap() = Some(importer.release_device(&sda1, Duration::ZERO));
        roomy()
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(*asked.lock().unwrap(), Some(false));
    assert_eq!(status.phase, ImportPhase::Cancelled, "{status:?}");
    assert!(rig
        .importer
        .release_device(&KernelName::new("sda1").unwrap(), Duration::ZERO));
    assert!(files_in(rig.inbox.path()).is_empty());
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
}

#[test]
fn a_file_that_never_reads_as_its_cached_hash_is_read_three_times_then_broken() {
    let rig = rig(TestStick::of(&["One"]));
    // a first run without audio reads the file once: its hashes are in the cache since
    let id = rig.plan().plan_id.unwrap();
    let mut no_audio = everything();
    no_audio.edit_import_kinds(|kinds| kinds.audio = false);
    rig.start(id, no_audio);
    assert_eq!(rig.wait().phase, ImportPhase::Done);
    assert!(files_in(rig.inbox.path()).is_empty(), "its copy was let go");

    let id = rig.plan().plan_id.unwrap();
    // just before each copy the file on the stick is other bytes of the same length
    let file = rig
        .stick
        .root()
        .join(rig.stick.track("One").audio_path.trim_start_matches('/'));
    let reads = Arc::new(Mutex::new(0u8));
    let counted = Arc::clone(&reads);
    *rig.space.lock().unwrap() = Box::new(move || {
        let mut n = counted.lock().unwrap();
        *n += 1;
        // a bad read: other bytes, the size and the time the scan saw
        let seen = std::fs::metadata(&file).unwrap().modified().unwrap();
        let mut bytes = std::fs::read(&file).unwrap();
        let last = bytes.len() - 1;
        bytes[last] = bytes[last].wrapping_add(*n);
        std::fs::write(&file, bytes).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(seen)
            .unwrap();
        roomy()
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(*reads.lock().unwrap(), 3, "{status:?}");
    assert_eq!(status.phase, ImportPhase::Done, "{status:?}");
    assert_eq!((status.imported, status.failed), (0, 1));
    assert_eq!(status.failures[0].reason, "hash mismatch");
    assert!(files_in(rig.inbox.path()).is_empty(), "no copy, no part");
    assert!(rig.node.ingested().is_empty());
}

#[test]
fn a_copy_whose_file_the_library_has_is_deleted_and_never_ingested() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.has(rig.stick.content("One"), entity('a'));
    let id = rig.plan().plan_id.unwrap();

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(status.phase, ImportPhase::Done, "{status:?}");
    assert_eq!((status.imported, status.failed), (1, 0));
    assert!(
        files_in(rig.inbox.path()).is_empty(),
        "the copy is let go, and its staging folder: {:?}",
        files_in(rig.inbox.path())
    );
    assert!(rig.node.ingested().is_empty());
    assert_eq!(rig.node.written_to(), HashSet::from([entity('a')]));
}

#[test]
fn a_cancel_after_a_copy_was_kept_lets_go_of_it_and_leaves_nothing_staged() {
    let rig = rig(TestStick::of(&["One", "Two"]));
    let id = rig.plan().plan_id.unwrap();
    let importer = Arc::clone(&rig.importer);
    let asks = Arc::new(Mutex::new(0u8));
    let counted = Arc::clone(&asks);
    *rig.space.lock().unwrap() = Box::new(move || {
        let mut n = counted.lock().unwrap();
        *n += 1;
        if *n == 2 {
            // One is copied and kept for its send; Two is being copied
            importer.handle(ImportRequest::Cancel);
        }
        roomy()
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(status.phase, ImportPhase::Cancelled, "{status:?}");
    assert!(
        files_in(rig.inbox.path()).is_empty(),
        "no part, no staged copy: {:?}",
        files_in(rig.inbox.path())
    );
    assert!(rig.node.ingested().is_empty());
}

#[test]
fn a_staged_copy_a_run_that_died_left_is_cleared_by_the_next_job() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    let left = rig
        .inbox
        .path()
        .join(".rekordbox-staging")
        .join(LABEL)
        .join("Contents/old.aiff");
    std::fs::create_dir_all(left.parent().unwrap()).unwrap();
    std::fs::write(&left, b"half").unwrap();
    let id = rig.plan().plan_id.unwrap();

    rig.start(id, everything());
    assert_eq!(rig.wait().phase, ImportPhase::Done);

    assert_eq!(files_in(rig.inbox.path()), [rig.stick.inbox("One")]);
}

#[test]
fn a_node_out_of_space_writes_nothing_and_waits_for_room() {
    let rig = rig(TestStick::of(&["One"]));
    let id = rig.plan().plan_id.unwrap();
    let importer = Arc::clone(&rig.importer);
    let asks = Arc::new(Mutex::new(0u8));
    let counted = Arc::clone(&asks);
    *rig.space.lock().unwrap() = Box::new(move || {
        let mut n = counted.lock().unwrap();
        *n += 1;
        if *n == 3 {
            // the person gives up waiting
            importer.handle(ImportRequest::Cancel);
        }
        Ok(ByteSize::new(0))
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(*asks.lock().unwrap(), 3, "tried again, never broken");
    assert_eq!(status.phase, ImportPhase::Cancelled, "{status:?}");
    assert_eq!(status.failed, 0);
    assert!(files_in(rig.inbox.path()).is_empty());
}

#[test]
fn without_room_to_stage_a_file_is_hashed_on_the_stick_and_copied_at_its_send() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    let id = rig.plan().plan_id.unwrap();
    let asks = Arc::new(Mutex::new(0u8));
    let counted = Arc::clone(&asks);
    *rig.space.lock().unwrap() = Box::new(move || {
        let mut n = counted.lock().unwrap();
        *n += 1;
        // no room when it is identified; room when it is sent
        if *n == 1 {
            Ok(ByteSize::new(0))
        } else {
            roomy()
        }
    });

    rig.start(id, everything());
    let status = rig.wait();

    assert_eq!(status.phase, ImportPhase::Done, "{status:?}");
    assert_eq!((status.imported, status.failed), (1, 0));
    assert_eq!(*asks.lock().unwrap(), 2, "one check to stage, one to send");
    assert_eq!(files_in(rig.inbox.path()), [rig.stick.inbox("One")]);
    assert_eq!(rig.node.ingested(), [rig.stick.inbox("One")]);
}

/// MPEG-1 layer III frames, 128 kbit/s at 44.1 kHz: what a hash takes for an MP3.
fn mp3_frames(n: usize) -> Vec<u8> {
    let mut frame = vec![0xFF, 0xFB, 0x90, 0x00];
    frame.resize(417, 0);
    frame.repeat(n)
}

#[test]
fn a_second_job_after_a_completed_one_reads_nothing_of_an_mp3_a_flac_or_an_aiff() {
    let mut stick = TestStick::of(&["One", "Two", "Three"]);
    stick.replace_audio("One", "mp3", &mp3_frames(40));
    stick.replace_audio(
        "Two",
        "flac",
        include_bytes!("../../../../../components/audio_hash/testdata/pcm/fixtures/s16_l8.flac"),
    );
    let rig = rig(stick);
    for title in ["One", "Two", "Three"] {
        rig.node.converts(&rig.stick, title, entity('a'));
    }
    // every fetch and send with the audio kind on asks for room first: what this counts
    let reads = Arc::new(Mutex::new(0usize));
    let counted = Arc::clone(&reads);
    *rig.space.lock().unwrap() = Box::new(move || {
        *counted.lock().unwrap() += 1;
        roomy()
    });

    let id = rig.plan().plan_id.unwrap();
    rig.start(id, everything());
    let first = rig.wait();
    assert_eq!(first.phase, ImportPhase::Done, "{first:?}");
    assert_eq!((first.imported, first.failed), (3, 0), "{first:?}");
    assert_eq!(*reads.lock().unwrap(), 3);

    *reads.lock().unwrap() = 0;
    let id = rig.plan().plan_id.unwrap();
    rig.start(id, everything());
    let second = rig.wait();

    assert_eq!(second.phase, ImportPhase::Done, "{second:?}");
    assert_eq!((second.imported, second.failed), (3, 0), "{second:?}");
    assert_eq!(
        second.progress.cache_hits, 3,
        "every file from the hash cache"
    );
    assert_eq!(second.progress.files_total, 3);
    // with the audio kind on and room to spare, every fetch and every send asks for room first:
    // none did, so no file was fetched (to_read is 0) and none sent
    assert_eq!(*reads.lock().unwrap(), 0, "no file fetched or sent");
    assert_eq!(second.progress.bytes_total, 0, "no audio to send");
    assert_eq!(rig.node.ingested().len(), 3, "nothing ingested again");
}

// ---- refusals of a start ----------------------------------------------------------------------

#[test]
fn a_start_without_a_plan_is_refused_and_one_while_the_plan_is_made_is_not_ready() {
    let rig = rig(TestStick::of(&["One"]));
    assert_eq!(
        refusal(rig.start(PlanId::new(1), everything())),
        ImportRefusal::NoPlan
    );
    // asked while the plan is made: it is not there yet, nor refused for good
    let said: Arc<Mutex<Option<ImportRefusal>>> = Arc::default();
    let (asked, importer) = (Arc::clone(&said), Arc::clone(&rig.importer));
    rig.node.on_search(move || {
        let mut asked = asked.lock().unwrap();
        if asked.is_none() {
            *asked = Some(refusal(importer.handle(ImportRequest::StartRekordbox {
                device: reference("sda1"),
                plan_id: PlanId::new(1),
                selection: everything(),
            })));
        }
    });

    let id = rig.plan().plan_id.unwrap();

    assert_eq!(*said.lock().unwrap(), Some(ImportRefusal::NotReady));
    assert_eq!(
        rig.status().phase,
        ImportPhase::Planned,
        "the plan was made"
    );
    assert!(matches!(
        rig.start(id, everything()),
        ImportResponse::Status { .. }
    ));
    assert_eq!(rig.wait().phase, ImportPhase::Done);
}

#[test]
fn a_plan_or_a_start_while_another_job_runs_is_refused_as_busy_and_the_plan_still_waits() {
    let rig = rig(TestStick::of(&["One"]));
    rig.node.converts(&rig.stick, "One", entity('a'));
    let id = rig.plan().plan_id.unwrap();
    let render = rig.slot.claim(crate::exclusion::Job::Render).unwrap();
    let busy = ImportRefusal::Busy {
        running: "a render".to_string(),
    };

    assert_eq!(refusal(rig.start(id, everything())), busy);
    assert_eq!(
        refusal(rig.ask(ImportRequest::PlanRekordbox {
            device: reference("sda1"),
        })),
        busy
    );
    assert_eq!(rig.status().phase, ImportPhase::Planned, "the plan waits");

    drop(render);
    assert!(matches!(
        rig.start(id, everything()),
        ImportResponse::Status { .. }
    ));
    let status = rig.wait();
    assert_eq!(status.phase, ImportPhase::Done, "{status:?}");
    assert_eq!(rig.node.written_to(), HashSet::from([entity('a')]));
}

#[test]
fn a_start_after_another_stick_went_into_the_slot_fails_the_plan_and_gives_the_mount_back() {
    let rig = rig(TestStick::of(&["One"]));
    let id = rig.plan().plan_id.unwrap();
    let other = TestStick::of(&["Two"]);
    rig.mounts.hardware().swap_card("sda", other.root(), 2);

    let message = "another drive is in sda1 now; plan again".to_string();
    assert_eq!(
        refusal(rig.start(id, everything())),
        ImportRefusal::Stale {
            message: message.clone()
        }
    );
    let status = rig.status();
    assert_eq!(status.phase, ImportPhase::Failed);
    assert_eq!(status.error, Some(message));
    assert_eq!(
        refusal(rig.page(id, PlanSection::Playlists, 0, 10)),
        ImportRefusal::NoPlan,
        "no page of a stick that is gone"
    );
    assert_eq!(rig.log(), ["mount-for-import sda1", "unmount sda1"]);
    assert!(rig.node.ingested().is_empty(), "nothing was sent");
}

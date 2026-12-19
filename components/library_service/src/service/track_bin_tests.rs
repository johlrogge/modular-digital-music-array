//! The track bin (ADR-055) through the service, against an in-process ACID server: the shared
//! contract, then what only the real service can show (files on disk, facts kept, locks).

use super::tests::{make_empty_service, AcidGuard};
use super::*;
use music_facts::{FactSource, MusicValue};
use playlist_edit::track_bin_contract::{one, two, BLOB_BYTES};
use pretty_assertions::assert_eq;

fn source() -> FactSource {
    FactSource::new("test-client", "test", "Client")
}

/// Seed a live track `hash` with tags, a `.flac` path and (when `blob`) a stored file of
/// `BLOB_BYTES` bytes; answers the file's path.
fn seed(service: &LibraryService, hash: &ContentHash, blob: bool) -> PathBuf {
    let facts: Vec<(MusicValue, FactSource)> = vec![
        MusicValue::Artist(music_facts::Artist::new("Artist")),
        MusicValue::Title(music_facts::Title::new(if *hash == one() {
            "One"
        } else {
            "Two"
        })),
        MusicValue::FilePath(PathBuf::from("x.flac")),
        MusicValue::Energy(music_facts::EnergyLevel::new(7).unwrap()),
    ]
    .into_iter()
    .map(|v| (v, source()))
    .collect();
    service.acid_client.write_music_facts(hash, &facts).unwrap();
    service.catch_up().unwrap();
    let rel = library_projection::blob_path_for(hash.as_str(), Path::new("x.flac")).unwrap();
    let path = service.music_dir.join(rel);
    if blob {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![0u8; BLOB_BYTES as usize]).unwrap();
    }
    path
}

struct Rig {
    service: Arc<LibraryService>,
    blobs: [PathBuf; 2],
    _dir: tempfile::TempDir,
    _acid: AcidGuard,
}

fn rig() -> Rig {
    let (service, dir, acid) = make_empty_service();
    let blobs = [seed(&service, &one(), true), seed(&service, &two(), true)];
    Rig {
        service,
        blobs,
        _dir: dir,
        _acid: acid,
    }
}

fn ask(service: &LibraryService, request: LibraryRequest) -> LibraryResponse {
    service.handle_request(request)
}

fn bin(service: &LibraryService, hash: &ContentHash) {
    let resp = ask(service, LibraryRequest::TrackDelete { hash: hash.clone() });
    assert!(matches!(resp, LibraryResponse::TrackDeleted), "{resp:?}");
}

fn purge(service: &LibraryService, hash: &ContentHash) -> LibraryResponse {
    ask(service, LibraryRequest::TrackPurge { hash: hash.clone() })
}

// The ADR-055 contract, stated once in `playlist_edit::track_bin_contract`.

fn contract_setup() -> playlist_edit::contract::Handler {
    let Rig {
        service,
        _dir,
        _acid,
        ..
    } = rig();
    Box::new(move |request| {
        let _keep_alive = (&_dir, &_acid);
        service.handle_request(request)
    })
}

playlist_edit::track_bin_contract_tests!(contract_setup);

#[test]
fn a_bin_or_a_restore_that_finds_the_gate_taken_is_busy_and_does_nothing() {
    let rig = rig();
    bin(&rig.service, &one());
    let held = rig.service.retire_gate.lock().unwrap();
    assert!(matches!(
        ask(&rig.service, LibraryRequest::TrackDelete { hash: two() }),
        LibraryResponse::Error(ProtocolError::BinBusy)
    ));
    assert!(matches!(
        ask(&rig.service, LibraryRequest::TrackRestore { hash: one() }),
        LibraryResponse::Error(ProtocolError::BinBusy)
    ));
    drop(held);
    // nothing was written meanwhile: the one is still binned, the two still live
    let rows = match ask(&rig.service, LibraryRequest::TrackBinList) {
        LibraryResponse::BinnedTracks(rows) => rows,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        rows.iter().map(|r| r.hash.clone()).collect::<Vec<_>>(),
        vec![one()]
    );
    bin(&rig.service, &two());
}

#[test]
fn binning_a_binned_track_again_writes_no_fact() {
    let rig = rig();
    let lines = |rig: &Rig| {
        rig.service
            .acid_client
            .read_entity(one().as_str())
            .unwrap()
            .len()
    };
    bin(&rig.service, &one());
    let after_first = lines(&rig);
    bin(&rig.service, &one());
    assert_eq!(lines(&rig), after_first, "the second bin wrote a fact line");
}

#[test]
fn a_purge_deletes_the_file_and_keeps_every_fact() {
    let rig = rig();
    bin(&rig.service, &one());
    assert!(rig.blobs[0].exists());
    assert!(matches!(
        purge(&rig.service, &one()),
        LibraryResponse::TrackPurged { .. }
    ));
    assert!(!rig.blobs[0].exists(), "the stored file is gone");
    assert!(rig.blobs[1].exists(), "the other track keeps its file");
    let tracks = rig.service.tracks.lock().unwrap();
    let track = tracks.iter().find(|t| t.content_hash == one()).unwrap();
    assert!(track.is_purged() && track.is_hidden());
    assert_eq!(track.energy.map(|e| e.value()), Some(7), "facts are kept");
    assert_eq!(track.title.as_deref(), Some("One"));
}

#[test]
fn a_half_done_purge_is_finished_by_a_repeat_an_emptying_and_the_start_up_sweep() {
    // The tombstone alone: what a crash between the two steps leaves.
    let tombstone = |rig: &Rig, hash: &ContentHash| {
        bin(&rig.service, hash);
        let fact = MusicValue::Purged {
            timestamp: chrono::Utc::now(),
        };
        rig.service
            .write_and_project(hash, &[(fact, source())])
            .unwrap();
    };

    let repeat = rig();
    tombstone(&repeat, &one());
    match purge(&repeat.service, &one()) {
        LibraryResponse::TrackPurged { totals } => {
            assert_eq!((totals.deleted, totals.freed.bytes()), (1, BLOB_BYTES));
        }
        other => panic!("{other:?}"),
    }
    assert!(!repeat.blobs[0].exists());

    let emptied = rig();
    tombstone(&emptied, &one());
    match ask(&emptied.service, LibraryRequest::TrackBinEmpty) {
        LibraryResponse::TrackBinEmptied { tracks, totals } => {
            assert_eq!((tracks, totals.deleted), (1, 1));
        }
        other => panic!("{other:?}"),
    }
    assert!(!emptied.blobs[0].exists());

    let swept = rig();
    tombstone(&swept, &one());
    swept.service.finish_purges_at_start();
    assert!(!swept.blobs[0].exists());
    assert!(
        swept.blobs[1].exists(),
        "a track that is not binned is untouched"
    );
}

#[test]
fn empty_skips_a_track_restored_meanwhile_and_carries_on_with_the_totals() {
    let rig = rig();
    bin(&rig.service, &one());
    bin(&rig.service, &two());
    *rig.service.bin_empty_hook.lock().unwrap() = Some(Box::new(|service, i| {
        if i == 1 {
            // the track the loop has not come to yet is taken out of the bin
            let next = service
                .tracks
                .lock()
                .unwrap()
                .iter()
                .find(|t| t.in_bin() && !t.is_purged())
                .map(|t| t.content_hash.clone())
                .unwrap();
            let resp = service.handle_request(LibraryRequest::TrackRestore { hash: next });
            assert!(matches!(resp, LibraryResponse::TrackRestored), "{resp:?}");
        }
    }));
    match ask(&rig.service, LibraryRequest::TrackBinEmpty) {
        LibraryResponse::TrackBinEmptied { tracks, totals } => {
            assert_eq!((tracks, totals.deleted), (1, 1));
            assert_eq!(totals.freed.bytes(), BLOB_BYTES);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.blobs.iter().filter(|b| b.exists()).count(), 1);
}

#[test]
fn empty_waits_for_the_gate_after_its_first_track_instead_of_failing() {
    let rig = rig();
    bin(&rig.service, &one());
    bin(&rig.service, &two());
    *rig.service.bin_empty_hook.lock().unwrap() = Some(Box::new(|service, i| {
        if i == 1 {
            // another job (an ingest, a merge) holds the gate for a moment
            let service = service.self_ref.upgrade().unwrap();
            let (taken, held) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _gate = service.retire_gate.lock().unwrap();
                taken.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(150));
            });
            held.recv().unwrap();
        }
    }));
    match ask(&rig.service, LibraryRequest::TrackBinEmpty) {
        LibraryResponse::TrackBinEmptied { tracks, totals } => {
            assert_eq!((tracks, totals.deleted), (2, 2));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_dedup_merge_with_a_purged_winner_is_refused_with_a_typed_error_and_changes_nothing() {
    let rig = rig();
    bin(&rig.service, &one());
    purge(&rig.service, &one());
    let resp = ask(
        &rig.service,
        LibraryRequest::DedupMerge {
            winner: one(),
            losers: vec![two()],
        },
    );
    assert!(
        matches!(
            resp,
            LibraryResponse::Error(ProtocolError::TrackPurged { .. })
        ),
        "{resp:?}"
    );
    let tracks = rig.service.tracks.lock().unwrap();
    assert!(tracks
        .iter()
        .any(|t| t.content_hash == two() && !t.is_retired()));
    assert!(rig.blobs[1].exists());
}

#[test]
fn a_merge_refuses_a_purged_winner_and_changes_nothing() {
    let rig = rig();
    bin(&rig.service, &one());
    purge(&rig.service, &one());
    let refused = rig.service.merge_into(
        &rig.service.acid_client,
        &one(),
        &two(),
        &source(),
        Vec::new(),
    );
    assert!(
        matches!(refused, Err(ProtocolError::TrackPurged { .. })),
        "{refused:?}"
    );
    let tracks = rig.service.tracks.lock().unwrap();
    assert!(tracks
        .iter()
        .any(|t| t.content_hash == two() && !t.is_retired()));
}

#[test]
fn a_symlink_is_unlinked_and_never_followed_out_of_the_store() {
    let rig = rig();
    bin(&rig.service, &one());
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.flac");
    std::fs::write(&victim, b"precious").unwrap();
    std::fs::remove_file(&rig.blobs[0]).unwrap();
    std::os::unix::fs::symlink(&victim, &rig.blobs[0]).unwrap();
    assert!(matches!(
        purge(&rig.service, &one()),
        LibraryResponse::TrackPurged { .. }
    ));
    assert!(rig.blobs[0].symlink_metadata().is_err(), "the link is gone");
    assert_eq!(std::fs::read(&victim).unwrap(), b"precious");
}

#[test]
fn a_symlinked_blob_folder_is_refused_and_its_target_untouched() {
    let rig = rig();
    bin(&rig.service, &one());
    let folder = rig.blobs[0].parent().unwrap().to_path_buf();
    let outside = tempfile::tempdir().unwrap();
    std::fs::rename(&folder, outside.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("moved"), &folder).unwrap();
    match purge(&rig.service, &one()) {
        LibraryResponse::Error(ProtocolError::TrackPurgeFailed { message, .. }) => {
            assert!(message.contains("not a plain directory"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let moved = outside
        .path()
        .join("moved")
        .join(rig.blobs[0].file_name().unwrap());
    assert!(moved.exists());
    // the tombstone went first: the failed purge is finished by a repeat
    let tracks = rig.service.tracks.lock().unwrap();
    assert!(tracks
        .iter()
        .any(|t| t.content_hash == one() && t.is_purged()));
}

#[test]
fn the_dedup_archive_is_untouched() {
    let rig = rig();
    let archived = rig.service.music_dir.join("archive/blobs/c0/old.flac");
    std::fs::create_dir_all(archived.parent().unwrap()).unwrap();
    std::fs::write(&archived, b"dup").unwrap();
    bin(&rig.service, &one());
    purge(&rig.service, &one());
    ask(&rig.service, LibraryRequest::TrackBinEmpty);
    assert_eq!(std::fs::read(&archived).unwrap(), b"dup");
}

#[test]
fn a_purge_or_an_emptying_that_finds_the_gate_taken_is_busy_and_does_nothing() {
    let rig = rig();
    bin(&rig.service, &one());
    let held = rig.service.retire_gate.lock().unwrap();
    assert!(matches!(
        purge(&rig.service, &one()),
        LibraryResponse::Error(ProtocolError::BinBusy)
    ));
    assert!(matches!(
        ask(&rig.service, LibraryRequest::TrackBinEmpty),
        LibraryResponse::Error(ProtocolError::BinBusy)
    ));
    drop(held);
    assert!(rig.blobs[0].exists(), "nothing was deleted");
    assert!(matches!(
        purge(&rig.service, &one()),
        LibraryResponse::TrackPurged { .. }
    ));
}

/// Ask the library to ingest inbox file `name`, and wait until the worker has let go of it
/// (a new file is stored in the background; a duplicate is dealt with at once).
fn ingest_and_wait(service: &Arc<LibraryService>, name: &str) {
    let resp = service.handle_request(LibraryRequest::IngestFile {
        path: InboxPath::new(name).unwrap(),
        source: None,
        writer: None,
        facts: Vec::new(),
    });
    assert!(matches!(resp, LibraryResponse::IngestResult(_)), "{resp:?}");
    let path = service.music_dir.join("inbox").join(name);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while service.conversions.holds(&path) {
        assert!(
            std::time::Instant::now() < deadline,
            "the worker did not finish {name}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A track whose bytes are `seed`'s test FLAC, ingested, binned and purged; the service, the
/// inbox, the track's hash and where its file is.
fn purged_flac(service: &Arc<LibraryService>) -> (PathBuf, ContentHash, PathBuf) {
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    super::tests::write_test_flac(&inbox.join("a.flac"), 1);
    ingest_and_wait(service, "a.flac");
    let (hash, blob) = {
        let tracks = service.tracks.lock().unwrap();
        (
            tracks[0].content_hash.clone(),
            service.music_dir.join(&tracks[0].blob_path),
        )
    };
    bin(service, &hash);
    purge(service, &hash);
    (inbox, hash, blob)
}

fn add_again(service: &Arc<LibraryService>, inbox: &Path, name: &str) -> PathBuf {
    let path = inbox.join(name);
    super::tests::write_test_flac(&path, 1);
    ingest_and_wait(service, name);
    path
}

#[test]
fn a_restore_that_cannot_retract_removes_the_copy_and_keeps_the_inbox_file() {
    let (service, _dir, _acid) = make_empty_service();
    let (inbox, hash, blob) = purged_flac(&service);
    service
        .restore_retract_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let again = add_again(&service, &inbox, "again.flac");
    assert!(!blob.exists(), "no copy is left at the track's place");
    assert!(again.exists(), "the user's file stays in the inbox");
    assert!(!PathBuf::from(format!("{}.tmp", blob.display())).exists());
    let tracks = service.tracks.lock().unwrap();
    assert!(tracks
        .iter()
        .any(|t| t.content_hash == hash && t.is_purged()));
    drop(tracks);
    // and a later try, when the retract works, brings it back and takes the file
    service
        .restore_retract_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let again = add_again(&service, &inbox, "third.flac");
    assert!(blob.exists() && !again.exists());
}

#[test]
fn a_file_that_is_not_the_tracks_audio_is_never_accepted_at_its_place() {
    let (service, _dir, _acid) = make_empty_service();
    let (inbox, hash, blob) = purged_flac(&service);
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, b"half a file").unwrap();
    let again = add_again(&service, &inbox, "again.flac");
    assert_eq!(
        std::fs::read(&blob).unwrap(),
        b"half a file",
        "left as it was"
    );
    assert!(again.exists(), "the user's file stays");
    let tracks = service.tracks.lock().unwrap();
    assert!(tracks
        .iter()
        .any(|t| t.content_hash == hash && t.is_purged()));
}

#[test]
fn a_binned_track_whose_file_is_missing_is_restored_by_adding_the_file() {
    let (service, _dir, _acid) = make_empty_service();
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    add_again(&service, &inbox, "a.flac");
    let (hash, blob) = {
        let tracks = service.tracks.lock().unwrap();
        (
            tracks[0].content_hash.clone(),
            service.music_dir.join(&tracks[0].blob_path),
        )
    };
    // binned but never purged, and its file lost
    bin(&service, &hash);
    std::fs::remove_file(&blob).unwrap();
    let again = add_again(&service, &inbox, "again.flac");
    assert!(blob.exists() && !again.exists());
    let tracks = service.tracks.lock().unwrap();
    assert!(tracks
        .iter()
        .any(|t| t.content_hash == hash && !t.is_hidden()));
}

#[test]
fn adding_the_same_file_again_brings_a_purged_track_back() {
    let (service, _dir, _acid) = make_empty_service();
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let ingest = |name: &str| {
        super::tests::write_test_flac(&inbox.join(name), 1);
        ingest_and_wait(&service, name);
    };
    ingest("a.flac");
    let (hash, blob) = {
        let tracks = service.tracks.lock().unwrap();
        assert_eq!(tracks.len(), 1);
        (
            tracks[0].content_hash.clone(),
            service.music_dir.join(&tracks[0].blob_path),
        )
    };
    assert!(blob.exists());
    bin(&service, &hash);
    purge(&service, &hash);
    assert!(!blob.exists());

    ingest("again.flac");

    assert!(blob.exists(), "the file is the audio again");
    let tracks = service.tracks.lock().unwrap();
    let track = tracks.iter().find(|t| t.content_hash == hash).unwrap();
    assert!(
        !track.is_purged() && !track.is_hidden(),
        "the track is back"
    );
    assert!(
        !inbox.join("again.flac").exists(),
        "the inbox file was taken"
    );
}

#[test]
fn a_purged_track_survives_a_restart_as_purged() {
    let (service, _dir, _acid, addrs) = super::tests::make_empty_service_with_addrs();
    seed(&service, &one(), true);
    bin(&service, &one());
    purge(&service, &one());
    let restarted = super::tests::restart_service(&addrs);
    let tracks = restarted.tracks.lock().unwrap();
    assert!(tracks
        .iter()
        .any(|t| t.content_hash == one() && t.is_purged()));
}

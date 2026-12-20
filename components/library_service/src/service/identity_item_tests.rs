//! The identity lane's ingest items (ADR-013 amendment 2026-12-07 §1, ADR-054 §2): every stored
//! ingest queues an item that computes what the track still lacks, survives a restart as a
//! marker, is attempted once, and ends in the self-heal when it wrote an identity hash.
//!
//! Nothing here starts the lane's thread or sleeps: the test drives the lane's own loop on its
//! thread until the queues are empty (`work_until_idle`), through `IdentityLaneConfig::for_tests`.

use super::backfill::Task;
use super::identity_lane::{Item, LaneStart};
use super::tests::{
    identity_facts_in_acid, make_empty_service, make_empty_service_with_addrs,
    make_empty_service_with_lane, retire, seed_blob_track, service_over, user_source,
    write_test_flac, write_test_flac_with, write_test_wav, AcidAddrs, FIXTURE_S16_L8,
};
use super::*;
use library_ipc_protocol::{
    IdentityBackfillProgress, IdentityBackfillScope, IdentityBackfillStatus, IdentityPriority,
};
use music_facts::MusicValue;
use pretty_assertions::assert_eq;
use spectrum_store::Lookup;
use std::sync::atomic::AtomicUsize;
use storage_primitives::ByteSize;

/// Ingest a generated FLAC (it stores synchronously): the track, queued for the lane.
fn ingest_flac(service: &LibraryService, name: &str, seed: i16) -> ContentHash {
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let path = inbox.join(name);
    write_test_flac(&path, seed);
    service.ingest_file_internal(&path, None, &[]).unwrap()
}

/// Work every queued item on this thread, in the lane's order and with its pacing.
fn drain(service: &LibraryService) {
    drain_logged(service, |_| {});
}

/// [`drain`], telling `seen` what kind of item each is before it is worked.
fn drain_logged(service: &LibraryService, mut seen: impl FnMut(&Item<Task>)) {
    let mut acid = None;
    service.identity_lane.work_until_idle(
        |item| {
            seen(&item);
            service.work_item(item, &mut acid);
        },
        |_| {},
    );
}

/// A new service over the same music directory and the same log.
fn restart(service: &LibraryService, addrs: &AcidAddrs) -> Arc<LibraryService> {
    service_over(&service.music_dir, addrs, ConversionConfig::default())
}

fn marker(service: &LibraryService, hash: &ContentHash) -> PathBuf {
    service
        .music_dir
        .join("staging")
        .join("identity")
        .join(hash.hex())
}

fn values(service: &LibraryService, hash: &ContentHash) -> Vec<MusicValue> {
    service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.content_hash == *hash)
        .map(|t| t.provenance.iter().map(|(v, _)| v.clone()).collect())
        .unwrap_or_default()
}

fn has_pcm(service: &LibraryService, hash: &ContentHash) -> bool {
    values(service, hash)
        .iter()
        .any(|v| matches!(v, MusicValue::PcmHash(_)))
}

fn has_spectrum(service: &LibraryService, hash: &ContentHash) -> bool {
    let audio = audio_of(service, hash).expect("the track has an AudioHash");
    matches!(
        service.spectrum_store().check(&audio).unwrap(),
        Lookup::Found(_)
    )
}

fn audio_of(service: &LibraryService, hash: &ContentHash) -> Option<music_primitives::AudioHash> {
    service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.content_hash == *hash)
        .and_then(|t| t.audio_hash().cloned())
}

/// Run `body` on a thread of its own and fail if it has not finished in two minutes: a hang
/// guard, never a measure of time.
fn bounded(body: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        body();
        let _ = tx.send(());
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_secs(120)).is_ok(),
        "did not finish in two minutes"
    );
}

#[test]
fn on_demand_the_service_starts_the_lane_thread_that_works_an_ingest_item() {
    let (service, _dir, _acid) = make_empty_service_with_lane(
        IdentityLaneConfig::for_tests().with_start(LaneStart::OnDemand),
    );

    let hash = ingest_flac(&service, "a.flac", 3);
    let lane = Arc::clone(&service.identity_lane);
    bounded(move || lane.wait_until_drained());

    assert!(has_pcm(&service, &hash));
    assert!(!marker(&service, &hash).exists());
}

#[test]
fn a_stored_ingest_queues_an_item_that_writes_the_pcm_hash_and_the_spectrum() {
    let (service, _dir, _acid) = make_empty_service();

    let hash = ingest_flac(&service, "a.flac", 3);

    // The request thread wrote the AudioHash only, and left a marker for the item.
    assert!(!has_pcm(&service, &hash));
    assert!(!has_spectrum(&service, &hash));
    assert!(marker(&service, &hash).exists());

    drain(&service);

    assert!(has_pcm(&service, &hash));
    assert!(has_spectrum(&service, &hash));
    assert!(
        identity_facts_in_acid(&service, &hash).len() >= 2,
        "AudioHash and PcmHash are in ACID"
    );
    assert!(!marker(&service, &hash).exists());
}

#[test]
fn an_ingest_item_is_worked_before_the_next_item_of_the_open_run() {
    let (service, _dir, _acid) = make_empty_service();
    let seeded = seed_blob_track(&service, "run00000000001", FIXTURE_S16_L8);
    let planned = service.plan_identity_backfill(IdentityBackfillScope::default());
    assert_eq!(planned.len(), 1);
    service
        .identity_lane
        .open_run(planned.into_iter().map(Task::Planned).collect())
        .unwrap();

    // Stored after the run was opened.
    let ingested = ingest_flac(&service, "a.flac", 3);

    let mut order = Vec::new();
    drain_logged(&service, |item| {
        order.push(match item {
            Item::Priority(_) => "ingest",
            Item::Backfill(_) => "run",
        })
    });

    assert_eq!(order, vec!["ingest", "run"]);
    assert!(has_pcm(&service, &ingested));
    assert!(!identity_facts_in_acid(&service, &seeded).is_empty());
}

#[test]
fn an_ingest_item_is_in_no_runs_progress() {
    let (service, _dir, _acid) = make_empty_service();
    let progress = IdentityBackfillProgress {
        scope: IdentityBackfillScope::default(),
        total: 0,
        done: 0,
        failed: 0,
        skipped: 0,
        last_error: None,
    };
    *service.identity_backfill.lock().unwrap() = IdentityBackfillStatus::Running(progress.clone());
    ingest_flac(&service, "a.flac", 3);

    drain(&service);

    assert_eq!(
        service.identity_backfill_status(),
        IdentityBackfillStatus::Running(progress)
    );
}

#[test]
fn a_cancel_of_the_run_leaves_the_ingest_items() {
    let (service, _dir, _acid) = make_empty_service();
    let seeded = seed_blob_track(&service, "run00000000002", FIXTURE_S16_L8);
    let planned = service.plan_identity_backfill(IdentityBackfillScope::default());
    *service.identity_backfill.lock().unwrap() =
        IdentityBackfillStatus::Running(IdentityBackfillProgress {
            scope: IdentityBackfillScope::default(),
            total: planned.len(),
            done: 0,
            failed: 0,
            skipped: 0,
            last_error: None,
        });
    service
        .identity_lane
        .open_run(planned.into_iter().map(Task::Planned).collect())
        .unwrap();
    let ingested = ingest_flac(&service, "a.flac", 3);

    service.cancel_identity_backfill();
    drain(&service);

    assert!(has_pcm(&service, &ingested), "the ingest item was worked");
    assert!(
        identity_facts_in_acid(&service, &seeded).is_empty(),
        "the run's item was dropped"
    );
}

#[test]
fn a_marker_survives_a_restart_and_its_item_is_queued_again() {
    let (service, _dir, _acid, addrs) = make_empty_service_with_addrs();
    let hash = ingest_flac(&service, "a.flac", 3);
    assert!(marker(&service, &hash).exists());

    // The restart: the first service never worked its item.
    let restarted = restart(&service, &addrs);
    assert!(marker(&restarted, &hash).exists(), "the marker is kept");
    assert!(!has_pcm(&restarted, &hash));
    drain(&restarted);

    assert!(has_pcm(&restarted, &hash));
    assert!(has_spectrum(&restarted, &hash));
    assert!(!marker(&restarted, &hash).exists());
}

#[test]
fn a_marker_whose_track_is_gone_is_removed_at_startup() {
    let (service, _dir, _acid, addrs) = make_empty_service_with_addrs();
    let kept = ingest_flac(&service, "a.flac", 3);
    let gone = ContentHash::new(format!("sha256:{}", "ab".repeat(32)));
    let stray = marker(&service, &gone);
    std::fs::write(&stray, b"").unwrap();

    let restarted = restart(&service, &addrs);

    assert!(!stray.exists());
    assert!(marker(&restarted, &kept).exists());
}

#[test]
fn a_failing_file_is_attempted_once_and_its_marker_removed() {
    let (service, _dir, _acid, addrs) = make_empty_service_with_addrs();
    let hash = ingest_flac(&service, "a.flac", 3);
    let blob = service.music_dir.join(
        service
            .tracks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.content_hash == hash)
            .unwrap()
            .blob_path
            .clone(),
    );
    std::fs::write(&blob, b"this is not audio at all").unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let count_attempts = |service: &LibraryService| {
        let counted = Arc::clone(&attempts);
        *service.identity_write_hook.lock().unwrap() = Some(Box::new(move |_, _| {
            counted.fetch_add(1, Ordering::Relaxed);
        }));
    };
    count_attempts(&service);

    drain(&service);

    assert_eq!(attempts.load(Ordering::Relaxed), 1);
    assert!(!has_pcm(&service, &hash));
    assert!(!marker(&service, &hash).exists());

    // A restart does not bring it back: no marker is left to queue.
    let restarted = restart(&service, &addrs);
    count_attempts(&restarted);
    drain(&restarted);
    assert_eq!(attempts.load(Ordering::Relaxed), 1);
}

#[test]
fn a_marker_whose_track_was_retired_is_removed_at_startup() {
    let (service, _dir, _acid, addrs) = make_empty_service_with_addrs();
    let hash = ingest_flac(&service, "a.flac", 3);
    retire(&service, &hash).unwrap();
    assert!(marker(&service, &hash).exists());

    let restarted = restart(&service, &addrs);
    drain(&restarted);

    assert!(!marker(&restarted, &hash).exists());
    assert!(!has_pcm(&restarted, &hash));
}

#[test]
fn an_item_that_finds_no_room_for_the_spectrum_still_writes_the_identity_facts() {
    let (service, _dir, _acid) = make_empty_service_with_lane(
        IdentityLaneConfig::for_tests().with_free_space(Arc::new(|_| Ok(ByteSize::new(0)))),
    );
    // A second long: a track that takes no room is asked nothing of the disk.
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let wav = inbox.join("one-second.wav.tmp");
    std::fs::write(&wav, audio_fixtures::testkit::WavBuilder::new().build()).unwrap();
    let path = inbox.join("a.flac");
    write_test_flac_with(&path, &wav, &[]);
    let hash = service.ingest_file_internal(&path, None, &[]).unwrap();

    drain(&service);

    assert!(has_pcm(&service, &hash));
    assert!(!has_spectrum(&service, &hash));
    assert!(!marker(&service, &hash).exists());
}

/// The bytes of a generated FLAC, to seed a track that no ingest queued an item for.
fn flac_bytes(seed: i16) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("seed.flac");
    write_test_flac(&path, seed);
    std::fs::read(path).unwrap()
}

/// What `PrioritiseIdentity` answers for `hash`.
fn prioritise(
    service: &LibraryService,
    hash: &ContentHash,
) -> Result<IdentityPriority, ProtocolError> {
    match service.handle_request(LibraryRequest::PrioritiseIdentity { hash: hash.clone() }) {
        LibraryResponse::IdentityPrioritised(priority) => Ok(priority),
        LibraryResponse::Error(e) => Err(e),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn a_prioritised_track_without_a_spectrum_is_worked_before_the_next_item_of_the_run() {
    let (service, _dir, _acid) = make_empty_service();
    let in_run = seed_blob_track(&service, "run00000000003", FIXTURE_S16_L8);
    let planned = service.plan_identity_backfill(IdentityBackfillScope::default());
    assert_eq!(planned.len(), 1);
    service
        .identity_lane
        .open_run(planned.into_iter().map(Task::Planned).collect())
        .unwrap();
    // Stored after the run was opened, so that it is not in the run.
    let wanted = seed_blob_track(&service, "fast0000000001", &flac_bytes(3));

    assert_eq!(
        prioritise(&service, &wanted).unwrap(),
        IdentityPriority::Queued
    );
    assert!(marker(&service, &wanted).exists());

    let mut order = Vec::new();
    drain_logged(&service, |item| {
        order.push(match item {
            Item::Priority(_) => "prioritised",
            Item::Backfill(_) => "run",
        })
    });

    assert_eq!(order, vec!["prioritised", "run"]);
    assert!(!identity_facts_in_acid(&service, &in_run).is_empty());
    assert!(has_spectrum(&service, &wanted));
    assert!(!marker(&service, &wanted).exists());
}

#[test]
fn prioritising_a_track_twice_queues_one_item() {
    let (service, _dir, _acid) = make_empty_service();
    let wanted = seed_blob_track(&service, "fast0000000002", &flac_bytes(3));

    assert_eq!(
        prioritise(&service, &wanted).unwrap(),
        IdentityPriority::Queued
    );
    assert_eq!(
        prioritise(&service, &wanted).unwrap(),
        IdentityPriority::AlreadyQueued
    );

    let mut items = 0;
    drain_logged(&service, |_| items += 1);
    assert_eq!(items, 1);
    assert!(has_spectrum(&service, &wanted));
}

#[test]
fn a_track_an_ingest_item_waits_for_is_already_queued() {
    let (service, _dir, _acid) = make_empty_service();
    let hash = ingest_flac(&service, "a.flac", 3);

    assert_eq!(
        prioritise(&service, &hash).unwrap(),
        IdentityPriority::AlreadyQueued
    );

    let mut items = 0;
    drain_logged(&service, |_| items += 1);
    assert_eq!(items, 1);
}

#[test]
fn a_track_that_lacks_nothing_is_already_complete_and_nothing_is_queued() {
    let (service, _dir, _acid) = make_empty_service();
    let hash = ingest_flac(&service, "a.flac", 3);
    drain(&service);
    assert!(has_spectrum(&service, &hash));

    assert_eq!(
        prioritise(&service, &hash).unwrap(),
        IdentityPriority::AlreadyComplete
    );

    assert!(!marker(&service, &hash).exists());
    let mut items = 0;
    drain_logged(&service, |_| items += 1);
    assert_eq!(items, 0);
}

#[test]
fn a_track_with_its_identity_facts_but_no_spectrum_gets_the_spectrum() {
    let (service, _dir, _acid) = make_empty_service();
    let hash = ingest_flac(&service, "a.flac", 3);
    drain(&service);
    let audio = audio_of(&service, &hash).unwrap();
    assert!(service.spectrum_store().remove(&audio).unwrap());
    assert!(!has_spectrum(&service, &hash));
    assert!(has_pcm(&service, &hash));

    assert_eq!(
        prioritise(&service, &hash).unwrap(),
        IdentityPriority::Queued
    );
    drain(&service);

    assert!(has_spectrum(&service, &hash));
    assert!(!marker(&service, &hash).exists());
}

#[test]
fn a_unique_prefix_queues_under_the_full_hash_and_an_ambiguous_one_is_refused() {
    let (service, _dir, _acid) = make_empty_service();
    let one = seed_blob_track(&service, "pre1000000000a", &flac_bytes(3));
    seed_blob_track(&service, "pre2000000000b", &flac_bytes(4));

    assert!(matches!(
        prioritise(&service, &ContentHash::new("sha256:pre")),
        Err(ProtocolError::AmbiguousHash { .. })
    ));
    assert!(!marker(&service, &one).exists());

    assert_eq!(
        prioritise(&service, &ContentHash::new("sha256:pre1")).unwrap(),
        IdentityPriority::Queued
    );
    assert!(marker(&service, &one).exists());
}

#[test]
fn an_unknown_or_retired_track_is_refused_and_nothing_is_queued() {
    let (service, _dir, _acid) = make_empty_service();
    let retired = ingest_flac(&service, "a.flac", 3);
    drain(&service);
    retire(&service, &retired).unwrap();
    let unknown = ContentHash::new(format!("sha256:{}", "ab".repeat(32)));

    for hash in [&retired, &unknown] {
        assert!(
            matches!(
                prioritise(&service, hash),
                Err(ProtocolError::TrackNotFound { .. })
            ),
            "{hash:?}"
        );
        assert!(!marker(&service, hash).exists());
    }
    let mut items = 0;
    drain_logged(&service, |_| items += 1);
    assert_eq!(items, 0);
}

/// The same samples in two encodings: the AudioHashes differ, the PcmHash is one.
fn write_flac_with(path: &Path, level: &str) {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("in.wav");
    write_test_wav(&wav, 3);
    write_test_flac_with(path, &wav, &[level]);
}

#[test]
fn ingesting_the_same_file_twice_queues_one_item_and_one_marker() {
    let (service, _dir, _acid) = make_empty_service();
    let first = ingest_flac(&service, "a.flac", 3);
    let again = ingest_flac(&service, "b.flac", 3);
    assert_eq!(first, again, "the second is a duplicate");

    let markers = std::fs::read_dir(marker(&service, &first).parent().unwrap())
        .unwrap()
        .count();
    let mut items = 0;
    drain_logged(&service, |_| items += 1);

    assert_eq!((markers, items), (1, 1));
}

#[test]
fn a_track_retired_between_queue_and_take_is_not_written_to() {
    let (service, _dir, _acid) = make_empty_service();
    let hash = ingest_flac(&service, "a.flac", 3);
    retire(&service, &hash).unwrap();

    drain(&service);

    let live = service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .any(|t| t.content_hash == hash && !t.is_retired());
    assert!(!live, "the retired track was not brought back");
    assert!(!has_pcm(&service, &hash));
    assert!(!marker(&service, &hash).exists());
}

/// Two encodings of the same samples as bytes: different AudioHashes, one PcmHash.
fn two_encodings() -> (Vec<u8>, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.flac"), dir.path().join("b.flac"));
    write_flac_with(&a, "-0");
    write_flac_with(&b, "-8");
    (std::fs::read(a).unwrap(), std::fs::read(b).unwrap())
}

/// Two tracks, linked by their PcmHash once the run has written it, with the given ItemIds;
/// answers whether each is live after a run that writes the PcmHashes (no ingest item is
/// queued: the tracks are seeded).
fn run_pcm_over_a_pair(ids: [Option<&str>; 2]) -> [bool; 2] {
    let (service, _dir, _acid) = make_empty_service();
    let (a_bytes, b_bytes) = two_encodings();
    let hashes = [
        seed_blob_track(&service, "pair0000000001", &a_bytes),
        seed_blob_track(&service, "pair0000000002", &b_bytes),
    ];
    for (hash, id) in hashes.iter().zip(ids) {
        if let Some(id) = id {
            service
                .acid_client
                .write_music_facts(hash, &[(MusicValue::ItemId(id.into()), user_source())])
                .unwrap();
        }
    }
    service.catch_up().unwrap();
    let scope = IdentityBackfillScope {
        include_pcm: true,
        ..Default::default()
    };
    let planned = service.plan_identity_backfill(scope);
    assert_eq!(planned.len(), 2);
    // Linked by the PcmHash only: the AudioHashes (written by the run) differ.
    assert_ne!(a_bytes, b_bytes);
    service
        .identity_lane
        .open_run(planned.into_iter().map(Task::Planned).collect())
        .unwrap();

    drain(&service);

    // (A merged loser holds no facts any more; the winner's PcmHash is there either way.)
    assert!(has_pcm(&service, &hashes[0]));
    let tracks = service.tracks.lock().unwrap();
    hashes.map(|h| {
        tracks
            .iter()
            .any(|t| t.content_hash == h && !t.is_retired())
    })
}

#[test]
fn a_run_item_that_writes_a_pcm_hash_runs_the_self_heal() {
    assert_eq!(run_pcm_over_a_pair([Some("p1"), None]), [true, false]);
}

#[test]
fn copies_of_different_purchases_are_not_merged_by_the_self_heal() {
    assert_eq!(run_pcm_over_a_pair([Some("p1"), Some("p2")]), [true, true]);
}

#[test]
fn a_written_pcm_hash_runs_the_self_heal() {
    let (service, _dir, _acid) = make_empty_service();
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let ingest = |name: &str, level: &str| {
        let path = inbox.join(name);
        write_flac_with(&path, level);
        service.ingest_file_internal(&path, None, &[]).unwrap()
    };
    let purchase = ingest("purchase.flac", "-0");
    let upload = ingest("upload.flac", "-8");
    assert_ne!(purchase, upload);
    // Linked by the PcmHash only: the AudioHashes differ, so the ingest could not merge them.
    assert_ne!(audio_of(&service, &purchase), audio_of(&service, &upload));
    service
        .acid_client
        .write_music_facts(
            &purchase,
            &[(MusicValue::ItemId("p1".into()), user_source())],
        )
        .unwrap();
    service.catch_up().unwrap();

    drain(&service);

    let tracks = service.tracks.lock().unwrap();
    let live = |hash: &ContentHash| {
        tracks
            .iter()
            .find(|t| t.content_hash == *hash)
            .is_some_and(|t| !t.is_retired())
    };
    assert!(live(&purchase), "the purchase wins");
    assert!(!live(&upload), "the copy without an ItemId joined it");
}

//! The spectrum half of the identity backfill (ADR-054 §2.4, §2.5) through the service, against
//! an in-process ACID server: what a run plans, banks and sweeps, and when it refuses or stops.
//! The lane's config has no real sleeping (`IdentityLaneConfig::for_tests`); the disk is a
//! scratch directory only for the spectrum files, and the two things a test cannot make a real
//! disk do (be full, report free space) are injected.

use super::backfill::{
    carried_audio, room_for_spectra, spectrum_audio, spectrum_bytes_for, SpectrumSweep,
    SPECTRUM_FREE_SPACE_RESERVE, SPECTRUM_GC_GRACE,
};
use super::tests::{
    make_empty_service, make_empty_service_with_lane, run_backfill_request_to_end, user_source,
    AcidGuard, FIXTURE_S16_L8, FIXTURE_S16_L8_TAGS,
};
use super::*;
use audio_fixtures::testkit::AiffBuilder;
use library_ipc_protocol::{
    IdentityBackfillProgress, IdentityBackfillScope, IdentityBackfillStatus,
};
use music_facts::MusicValue;
use music_primitives::AudioHash;
use pretty_assertions::assert_eq;
use spectrum_store::{Absence, Lookup};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, SystemTime};
use storage_primitives::ByteSize;

fn spectrum_scope() -> IdentityBackfillScope {
    IdentityBackfillScope {
        include_spectrum: true,
        ..Default::default()
    }
}

/// A distinct, decodable AIFF: its length makes its AudioHash.
fn aiff(n: u32) -> Vec<u8> {
    AiffBuilder::new().frames(3_000 + 100 * n).build()
}

fn audio_hash_of(bytes: &[u8]) -> AudioHash {
    audio_hash::audio_hash_reader(std::io::Cursor::new(bytes)).unwrap()
}

/// A track `hex` whose blob `name` holds `bytes`, with no identity facts.
fn seed(service: &LibraryService, hex: &str, name: &str, bytes: &[u8]) -> ContentHash {
    let hash = ContentHash::new(format!("sha256:{hex}"));
    let file_path = PathBuf::from(name);
    service
        .acid_client
        .write_music_facts(
            &hash,
            &[
                (
                    MusicValue::Title(music_facts::Title::new(hex)),
                    user_source(),
                ),
                (MusicValue::FilePath(file_path.clone()), user_source()),
            ],
        )
        .unwrap();
    service.catch_up().unwrap();
    let blob = service
        .music_dir
        .join(library_projection::blob_path_for(hash.as_str(), &file_path).unwrap());
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(blob, bytes).unwrap();
    hash
}

/// `n` distinct AIFF tracks.
fn seed_aiffs(service: &LibraryService, n: u32) -> Vec<(ContentHash, AudioHash)> {
    (0..n)
        .map(|i| {
            let bytes = aiff(i);
            (
                seed(service, &format!("spec{i:010}"), "x.aiff", &bytes),
                audio_hash_of(&bytes),
            )
        })
        .collect()
}

fn run(service: &LibraryService, scope: IdentityBackfillScope) -> IdentityBackfillStatus {
    run_backfill_request_to_end(service, scope)
}

fn done(status: IdentityBackfillStatus) -> IdentityBackfillProgress {
    match status {
        IdentityBackfillStatus::Done(p) => p,
        other => panic!("expected Done, got {other:?}"),
    }
}

fn has_spectrum(service: &LibraryService, audio: &AudioHash) -> bool {
    matches!(
        service.spectrum_store().check(audio).unwrap(),
        Lookup::Found(_)
    )
}

fn spectrum_count(service: &LibraryService) -> usize {
    service.spectrum_store().list().unwrap().spectra.len()
}

/// Make `path` look last written `age` ago.
fn age(path: &Path, age: Duration) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
}

fn old() -> Duration {
    SPECTRUM_GC_GRACE * 2
}

/// A file that is a spectrum of nothing in particular, under `audio`.
fn put_any(service: &LibraryService, audio: &AudioHash) {
    let spectrum = track_spectrum::spectrum_of_file({
        let dir = service.music_dir.join("scratch.aiff");
        std::fs::write(&dir, aiff(0)).unwrap();
        dir
    })
    .unwrap();
    service
        .spectrum_store()
        .put(audio, &spectrum)
        .expect("a spectrum");
}

fn orphan(n: u8) -> AudioHash {
    AudioHash::from_sha256_v1([n; 32])
}

// ── planning and banking ─────────────────────────────────────────────────────────────

#[test]
fn a_track_without_an_audio_hash_gets_its_hash_and_then_its_spectrum_in_one_item() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 1);

    let p = done(run(&service, spectrum_scope()));

    assert_eq!(
        (p.total, p.done, p.failed, p.skipped),
        (1, 1, 0, 0),
        "{p:?}"
    );
    assert!(p.scope.include_spectrum);
    let (hash, audio) = &tracks[0];
    let carried: Vec<_> = service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.content_hash == *hash)
        .unwrap()
        .audio_hashes()
        .map(str::to_owned)
        .collect();
    assert_eq!(carried, vec![audio.as_str().to_owned()]);
    assert!(has_spectrum(&service, audio));
}

#[test]
fn a_spectrum_is_the_spectrum_of_the_decoded_blob() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 1);
    let (hash, audio) = &tracks[0];
    done(run(&service, spectrum_scope()));

    let blob = service
        .music_dir
        .join(library_projection::blob_path_for(hash.as_str(), Path::new("x.aiff")).unwrap());
    let expected = track_spectrum::spectrum_of_file(&blob).unwrap();
    assert_eq!(
        service.spectrum_store().open(audio).unwrap(),
        Lookup::Found(expected)
    );
}

#[test]
fn planning_skips_a_valid_file_and_takes_a_missing_or_an_invalid_one() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 3);
    // The hashes are known to the index before the spectrum run.
    done(run(&service, IdentityBackfillScope::default()));
    let [(_, valid), (_, missing), (_, invalid)] =
        [&tracks[0], &tracks[1], &tracks[2]].map(|(h, a)| (h.clone(), a.clone()));
    put_any(&service, &valid);
    let kept = std::fs::read(service.spectrum_store().path(&valid)).unwrap();
    std::fs::create_dir_all(service.spectrum_store().dir()).unwrap();
    std::fs::write(service.spectrum_store().path(&invalid), b"cut shor").unwrap();
    assert!(matches!(
        service.spectrum_store().check(&invalid).unwrap(),
        Lookup::Absent(Absence::Invalid(_))
    ));

    let p = done(run(&service, spectrum_scope()));

    assert_eq!((p.total, p.done, p.failed), (2, 2, 0), "{p:?}");
    assert!(has_spectrum(&service, &missing));
    assert!(
        has_spectrum(&service, &invalid),
        "an invalid file is redone"
    );
    assert_eq!(
        std::fs::read(service.spectrum_store().path(&valid)).unwrap(),
        kept,
        "a valid file is left as it is"
    );
}

#[test]
fn a_run_with_nothing_to_compute_is_empty() {
    let (service, _dir, _acid) = make_empty_service();
    seed_aiffs(&service, 2);
    done(run(&service, spectrum_scope()));

    let again = done(run(&service, spectrum_scope()));
    assert_eq!((again.total, again.done), (0, 0));
}

#[test]
fn every_run_sweeps_at_its_end_and_a_run_without_spectrum_makes_no_spectrum() {
    let (service, _dir, _acid) = make_empty_service();
    seed_aiffs(&service, 1);
    let stray = orphan(9);
    put_any(&service, &stray);
    age(&service.spectrum_store().path(&stray), old());

    done(run(&service, IdentityBackfillScope::default()));

    assert_eq!(
        spectrum_count(&service),
        0,
        "the stray is swept, none is made"
    );
}

#[test]
fn tracks_sharing_an_audio_hash_are_computed_once() {
    let (service, _dir, _acid) = make_empty_service();
    seed(&service, "twin000000001", "x.flac", FIXTURE_S16_L8);
    seed(&service, "twin000000002", "x.flac", FIXTURE_S16_L8_TAGS);
    done(run(&service, IdentityBackfillScope::default()));

    // The hash is known: the audio is planned once.
    let p = done(run(&service, spectrum_scope()));
    assert_eq!((p.total, p.done, p.failed), (1, 1, 0), "{p:?}");
    assert_eq!(spectrum_count(&service), 1);
}

#[test]
fn twins_that_get_their_hash_in_the_run_find_the_spectrum_banked_by_the_first() {
    let (service, _dir, _acid) = make_empty_service();
    seed(&service, "twin000000003", "x.flac", FIXTURE_S16_L8);
    seed(&service, "twin000000004", "x.flac", FIXTURE_S16_L8_TAGS);
    let audio = audio_hash_of(FIXTURE_S16_L8);
    // The file's inode when the second item starts: a `put` writes beside and renames, so a
    // second write would give the file another one.
    let items = std::sync::atomic::AtomicUsize::new(0);
    let inode_at_second_item = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&inode_at_second_item);
    let path = service.spectrum_store().path(&audio);
    *service.identity_write_hook.lock().unwrap() = Some(Box::new(move |_, _| {
        if items.fetch_add(1, Ordering::SeqCst) == 1 {
            *seen.lock().unwrap() = Some(std::fs::metadata(&path).unwrap().ino());
        }
    }));

    let p = done(run(&service, spectrum_scope()));

    // Both are items (neither has a hash yet); the second finds the file and leaves it.
    assert_eq!((p.total, p.done, p.failed), (2, 2, 0), "{p:?}");
    assert_eq!(spectrum_count(&service), 1);
    let at_the_end = std::fs::metadata(service.spectrum_store().path(&audio))
        .unwrap()
        .ino();
    assert_eq!(
        *inode_at_second_item.lock().unwrap(),
        Some(at_the_end),
        "the second item wrote the spectrum again"
    );
}

#[test]
fn a_track_that_has_everything_but_a_spectrum_is_an_item_that_writes_no_facts() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 1);
    done(run(&service, IdentityBackfillScope::default()));
    let before = service
        .acid_client
        .read_entity(tracks[0].0.as_str())
        .unwrap()
        .len();

    let p = done(run(&service, spectrum_scope()));

    assert_eq!(
        (p.total, p.done, p.failed, p.skipped),
        (1, 1, 0, 0),
        "{p:?}"
    );
    assert_eq!(
        service
            .acid_client
            .read_entity(tracks[0].0.as_str())
            .unwrap()
            .len(),
        before
    );
    assert!(has_spectrum(&service, &tracks[0].1));
}

#[test]
fn a_track_with_two_audio_hashes_is_keyed_by_the_one_the_accessor_chooses() {
    let (service, _dir, _acid) = make_empty_service();
    let bytes = aiff(0);
    let hash = seed(&service, "two0000000001", "x.aiff", &bytes);
    let (first, latest) = (orphan(11), orphan(12));
    for audio in [&first, &latest] {
        service
            .acid_client
            .write_music_facts(
                &hash,
                &[(MusicValue::AudioHash(audio.clone()), user_source())],
            )
            .unwrap();
        service.catch_up().unwrap();
    }
    let chosen = service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.content_hash == hash)
        .and_then(|t| t.audio_hash().cloned())
        .unwrap();
    assert_eq!(chosen, latest, "the accessor takes the latest");

    let p = done(run(&service, spectrum_scope()));

    assert_eq!((p.total, p.done, p.failed), (1, 1, 0), "{p:?}");
    assert!(has_spectrum(&service, &chosen));
    assert!(
        !has_spectrum(&service, &first),
        "no file under the other hash"
    );
    // Both hashes are carried, so the sweep keeps whichever file exists.
    put_any(&service, &first);
    age(&service.spectrum_store().path(&first), old());
    assert_eq!(
        service.sweep_spectra(SystemTime::now()),
        SpectrumSweep::default()
    );
}

#[test]
fn a_retired_track_gets_no_spectrum() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 1);
    *service.identity_write_hook.lock().unwrap() = Some(Box::new(|svc, h| {
        super::tests::retire(svc, h).unwrap();
    }));

    let p = done(run(&service, spectrum_scope()));

    assert_eq!(
        (p.total, p.done, p.failed, p.skipped),
        (1, 1, 0, 1),
        "{p:?}"
    );
    assert!(!has_spectrum(&service, &tracks[0].1));
}

#[test]
fn a_cancelled_run_keeps_what_it_banked_and_the_next_run_plans_only_the_rest() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 3);
    done(run(&service, IdentityBackfillScope::default()));
    *service.identity_write_hook.lock().unwrap() = Some(Box::new(|svc, _| {
        svc.handle_request(LibraryRequest::CancelIdentityBackfill);
    }));

    let status = run(&service, spectrum_scope());
    let IdentityBackfillStatus::Cancelled(p) = status else {
        panic!("expected Cancelled, got {status:?}");
    };
    assert_eq!((p.total, p.done), (3, 1), "{p:?}");
    assert_eq!(spectrum_count(&service), 1);

    *service.identity_write_hook.lock().unwrap() = None;
    let resumed = done(run(&service, spectrum_scope()));
    assert_eq!((resumed.total, resumed.done, resumed.failed), (2, 2, 0));
    for (_, audio) in &tracks {
        assert!(has_spectrum(&service, audio));
    }
}

#[test]
fn a_cancelled_spectrum_run_is_swept_too() {
    let (service, _dir, _acid) = make_empty_service();
    seed_aiffs(&service, 2);
    let stray = orphan(7);
    put_any(&service, &stray);
    age(&service.spectrum_store().path(&stray), old());
    *service.identity_write_hook.lock().unwrap() = Some(Box::new(|svc, _| {
        svc.handle_request(LibraryRequest::CancelIdentityBackfill);
    }));

    let status = run(&service, spectrum_scope());

    assert!(matches!(status, IdentityBackfillStatus::Cancelled(_)));
    assert!(!has_spectrum(&service, &stray));
}

// ── the sweep ────────────────────────────────────────────────────────────────────────

fn temp_file(service: &LibraryService, tag: &str, age_of: Duration) -> PathBuf {
    let dir = service.spectrum_store().dir().to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!(".{}.mdsp.{tag}.tmp", "ab".repeat(32)));
    std::fs::write(&path, b"half a spectru").unwrap();
    age(&path, age_of);
    path
}

#[test]
fn the_sweep_keeps_carried_and_fresh_files_and_removes_old_orphans_and_old_temps() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 1);
    done(run(&service, IdentityBackfillScope::default()));
    let carried = tracks[0].1.clone();
    let (old_orphan, fresh_orphan) = (orphan(1), orphan(2));
    for audio in [&carried, &old_orphan, &fresh_orphan] {
        put_any(&service, audio);
    }
    // The carried file is old too: carried is what keeps it.
    age(&service.spectrum_store().path(&carried), old());
    age(&service.spectrum_store().path(&old_orphan), old());
    let old_temp = temp_file(&service, "Old111", old());
    let fresh_temp = temp_file(&service, "New222", Duration::from_secs(5));

    let sweep = service.sweep_spectra(SystemTime::now());

    assert_eq!(
        sweep,
        SpectrumSweep {
            spectra_removed: 1,
            temp_files_removed: 1,
            failed: 0,
            refused: None,
        }
    );
    assert!(has_spectrum(&service, &carried));
    assert!(has_spectrum(&service, &fresh_orphan));
    assert!(!has_spectrum(&service, &old_orphan));
    assert!(fresh_temp.exists());
    assert!(!old_temp.exists());
}

#[test]
fn a_spectrum_run_sweeps_at_its_end_and_a_second_sweep_has_nothing_left() {
    let (service, _dir, _acid) = make_empty_service();
    seed_aiffs(&service, 1);
    let stray = orphan(3);
    put_any(&service, &stray);
    age(&service.spectrum_store().path(&stray), old());
    let temp = temp_file(&service, "Old333", old());

    done(run(&service, spectrum_scope()));

    assert!(!has_spectrum(&service, &stray));
    assert!(!temp.exists());
    assert_eq!(
        service.sweep_spectra(SystemTime::now()),
        SpectrumSweep::default()
    );
}

#[test]
fn a_sweep_whose_catch_up_failed_removes_nothing_and_says_why() {
    let (service, _dir, _acid) = make_empty_service();
    seed_aiffs(&service, 1);
    // An index that is behind would make every file an orphan: old ones, and old temporaries.
    let old_orphan = orphan(4);
    put_any(&service, &old_orphan);
    age(&service.spectrum_store().path(&old_orphan), old());
    let old_temp = temp_file(&service, "Old444", old());

    let sweep = service.sweep_spectra_after(SystemTime::now(), Err("acid unreachable".into()));

    let reason = sweep.refused.as_deref().expect("a refusal");
    assert!(reason.contains("acid unreachable"), "{reason}");
    assert_eq!(
        (
            sweep.spectra_removed,
            sweep.temp_files_removed,
            sweep.failed
        ),
        (0, 0, 0)
    );
    assert!(has_spectrum(&service, &old_orphan));
    assert!(old_temp.exists());

    // The same sweep with the index current does remove them.
    let sweep = service.sweep_spectra_after(SystemTime::now(), Ok(()));
    assert_eq!((sweep.spectra_removed, sweep.temp_files_removed), (1, 1));
}

#[test]
fn what_is_carried_is_every_hash_of_every_track_or_why_it_is_not_known() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 2);
    done(run(&service, IdentityBackfillScope::default()));
    let indexed = service.tracks.lock().unwrap().clone();

    let carried = carried_audio(Ok(()), &indexed).unwrap();
    assert_eq!(
        carried,
        tracks
            .iter()
            .map(|(_, audio)| audio.as_str().to_owned())
            .collect::<HashSet<_>>()
    );
    assert!(carried_audio(Ok(()), &[]).unwrap().is_empty());
    let why = carried_audio(Err("acid unreachable".into()), &indexed).unwrap_err();
    assert!(why.contains("acid unreachable"), "{why}");
}

#[test]
fn a_run_that_failed_is_swept_too() {
    let (service, _dir, _acid) = make_empty_service();
    seed_aiffs(&service, 2);
    let stray = orphan(8);
    put_any(&service, &stray);
    age(&service.spectrum_store().path(&stray), old());
    *service.spectrum_put_errno.lock().unwrap() = Some(libc::ENOSPC);

    let status = run(&service, spectrum_scope());

    assert!(
        matches!(status, IdentityBackfillStatus::Failed(_)),
        "{status:?}"
    );
    assert!(!has_spectrum(&service, &stray));
}

#[test]
fn the_grace_period_is_ten_minutes() {
    assert_eq!(SPECTRUM_GC_GRACE, Duration::from_secs(600));
}

// ── which hash a spectrum goes under ─────────────────────────────────────────────────

#[test]
fn the_spectrum_goes_under_the_computed_hash_only_if_it_was_written() {
    let (computed, planned) = (orphan(21), orphan(22));
    // (retired, computed, written, planned) and the hash the spectrum goes under.
    let cases = [
        // Written: the hash the item computed, whatever the plan carried.
        (
            false,
            Some(&computed),
            true,
            Some(&planned),
            Some(&computed),
        ),
        (false, Some(&computed), true, None, Some(&computed)),
        // Not written: what the plan carried, or nothing: never a hash the index does not
        // carry.
        (
            false,
            Some(&computed),
            false,
            Some(&planned),
            Some(&planned),
        ),
        (false, Some(&computed), false, None, None),
        // Nothing computed: what the plan carried.
        (false, None, true, Some(&planned), Some(&planned)),
        (false, None, true, None, None),
        // Retired: nothing, whatever else.
        (true, Some(&computed), true, Some(&planned), None),
    ];
    for (retired, computed, written, planned, expected) in cases {
        assert_eq!(
            spectrum_audio(retired, computed.cloned(), written, planned),
            expected.cloned(),
            "{retired} {computed:?} {written} {planned:?}"
        );
    }
}

// ── room on the disk ─────────────────────────────────────────────────────────────────

/// A service whose disk has `bytes` free, and the cell to change that in.
fn service_with_room(
    bytes: u64,
) -> (
    Arc<LibraryService>,
    Arc<AtomicU64>,
    tempfile::TempDir,
    AcidGuard,
) {
    let free = Arc::new(AtomicU64::new(bytes));
    let cell = Arc::clone(&free);
    let probe: storage_primitives::fs::FreeSpace =
        Arc::new(move |_| Ok(ByteSize::new(cell.load(Ordering::SeqCst))));
    let (service, dir, acid) =
        make_empty_service_with_lane(IdentityLaneConfig::for_tests().with_free_space(probe));
    (service, free, dir, acid)
}

#[test]
fn room_is_needed_plus_the_reserve_and_nothing_needed_asks_nothing() {
    let reserve = ByteSize::from_gb(2);
    let needed = ByteSize::new(5_000_000);
    let total = needed.bytes() + reserve.bytes();
    // (needed, free, enough)
    for (needed, free, enough) in [
        (needed.bytes(), total, true),
        (needed.bytes(), total + 1, true),
        (needed.bytes(), total - 1, false),
        (needed.bytes(), 0, false),
        (0, 0, true),
        (0, 1, true),
    ] {
        let verdict = room_for_spectra(ByteSize::new(needed), ByteSize::new(free), reserve);
        match (enough, verdict) {
            (true, Ok(())) => {}
            (false, Err(ProtocolError::InsufficientSpace { needed: n, free: f })) => {
                // The refusal names what was needed with the reserve, and what is free.
                assert_eq!((n.bytes(), f.bytes()), (total, free));
            }
            (enough, verdict) => panic!("{needed} needed, {free} free: {enough} but {verdict:?}"),
        }
    }
}

#[test]
fn the_estimate_is_150_entries_of_29_bytes_a_second_or_a_conservative_size_when_unknown() {
    assert_eq!(spectrum_bytes_for(Some(360)), 360 * 150 * 29);
    assert_eq!(spectrum_bytes_for(Some(0)), 0);
    assert_eq!(spectrum_bytes_for(None), 1_600_000);
    assert_eq!(SPECTRUM_FREE_SPACE_RESERVE, ByteSize::from_gb(2));
}

#[test]
fn a_run_is_refused_unless_the_disk_has_the_spectra_plus_the_reserve() {
    // The tracks' lengths are not known: 1.6 MB each.
    let needed = 2 * 1_600_000 + SPECTRUM_FREE_SPACE_RESERVE.bytes();
    let (service, free, _dir, _acid) = service_with_room(needed - 1);
    seed_aiffs(&service, 2);

    match service.handle_request(LibraryRequest::IdentityBackfill(spectrum_scope())) {
        LibraryResponse::Error(ProtocolError::InsufficientSpace { needed: n, free: f }) => {
            assert_eq!((n.bytes(), f.bytes()), (needed, needed - 1));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    // Nothing started: no status change, no spectrum, and the next request is not "running".
    assert_eq!(
        service.identity_backfill_status(),
        IdentityBackfillStatus::Idle
    );
    assert_eq!(spectrum_count(&service), 0);

    free.store(needed, Ordering::SeqCst);
    let p = done(run(&service, spectrum_scope()));
    assert_eq!((p.total, p.done, p.failed), (2, 2, 0), "{p:?}");
}

#[test]
fn a_run_with_no_spectrum_to_compute_asks_nothing_of_the_disk() {
    let (service, _free, _dir, _acid) = service_with_room(0);
    // No tracks at all; and a run without spectrum, with a track.
    assert_eq!(done(run(&service, spectrum_scope())).total, 0);
    seed_aiffs(&service, 1);
    done(run(&service, IdentityBackfillScope::default()));
}

#[test]
fn a_disk_that_cannot_say_how_much_is_free_refuses_as_an_error() {
    let probe: storage_primitives::fs::FreeSpace =
        Arc::new(|_| Err(std::io::Error::other("statvfs went wrong")));
    let (service, _dir, _acid) =
        make_empty_service_with_lane(IdentityLaneConfig::for_tests().with_free_space(probe));
    seed_aiffs(&service, 1);
    match service.handle_request(LibraryRequest::IdentityBackfill(spectrum_scope())) {
        LibraryResponse::Error(ProtocolError::Internal { message }) => {
            assert!(message.contains("free"), "{message}");
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

// ── a full disk ──────────────────────────────────────────────────────────────────────

#[test]
fn a_full_disk_stops_the_run_with_an_error_status_and_the_next_run_resumes() {
    let (service, _dir, _acid) = make_empty_service();
    let tracks = seed_aiffs(&service, 3);
    *service.spectrum_put_errno.lock().unwrap() = Some(libc::ENOSPC);

    let status = run(&service, spectrum_scope());

    let IdentityBackfillStatus::Failed(p) = status else {
        panic!("expected Failed, got {status:?}");
    };
    assert_eq!((p.total, p.done, p.failed), (3, 1, 1), "{p:?}");
    assert!(
        p.last_error.as_deref().unwrap().contains("disk is full"),
        "{p:?}"
    );
    assert_eq!(spectrum_count(&service), 0);

    *service.spectrum_put_errno.lock().unwrap() = None;
    let resumed = done(run(&service, spectrum_scope()));
    assert_eq!((resumed.total, resumed.done, resumed.failed), (3, 3, 0));
    for (_, audio) in &tracks {
        assert!(has_spectrum(&service, audio));
    }
}

#[test]
fn another_write_error_fails_that_track_and_the_run_goes_on() {
    let (service, _dir, _acid) = make_empty_service();
    seed_aiffs(&service, 2);
    *service.spectrum_put_errno.lock().unwrap() = Some(libc::EACCES);

    let p = done(run(&service, spectrum_scope()));

    assert_eq!((p.total, p.done, p.failed), (2, 2, 2), "{p:?}");
    assert!(p.last_error.unwrap().contains("not stored"));
}

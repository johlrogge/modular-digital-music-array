//! Tests of the cover store's sweep (ADR-042 §7). Time is injected: every test sweeps as of
//! `now()`, and the age of a file is the modification time the test sets on it.

use super::cover_sweep::{assemble_references, RecordingCovers, COVER_GRACE};
use super::cover_tests::{file_names, merge_into_heir, state, title};
use super::tests::make_empty_service;
use super::*;
use crate::ipc::{CoverSweepCounts, CoverSweepOutcome, CoverSweepReport};
use cover_store::CoverHash;
use pretty_assertions::assert_eq;
use recordings_facts::{RecordingCover, RecordingsFact};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: Duration = Duration::from_secs(86_400);

/// Old enough to be archived, and young enough not to be.
const OLD: Duration = Duration::from_secs(3 * 86_400);
const YOUNG: Duration = Duration::from_secs(3_600);

fn now() -> SystemTime {
    UNIX_EPOCH + 200 * DAY
}

/// An image (as far as the store is concerned) of its own, by number.
fn image(n: u8) -> Vec<u8> {
    let mut bytes = b"\xFF\xD8\xFF\xE0 cover number ".to_vec();
    bytes.push(n);
    bytes
}

fn set_modified(path: &Path, at: SystemTime) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

/// Put image `n` in the store as a file last touched `age` before `now()`.
fn put(service: &LibraryService, n: u8, age: Duration) -> CoverHash {
    let stored = service.cover_store().put(&image(n)).unwrap();
    let (_, path) = service.cover_store().find(&stored.hash).unwrap();
    set_modified(&path, now() - age);
    stored.hash
}

fn held(service: &LibraryService, hash: &CoverHash) -> bool {
    service.cover_store().find(hash).is_some()
}

fn sweep(service: &LibraryService, apply: bool) -> CoverSweepReport {
    service.cover_sweep_at(apply, now())
}

/// The report of a sweep that ran, as it is whole.
fn swept(applied: bool, counts: CoverSweepCounts) -> CoverSweepReport {
    CoverSweepReport {
        applied,
        outcome: CoverSweepOutcome::Swept(counts),
    }
}

/// The counts of a sweep that ran.
fn counts_of(report: CoverSweepReport) -> CoverSweepCounts {
    match report.outcome {
        CoverSweepOutcome::Swept(counts) => counts,
        CoverSweepOutcome::Refused { reason } => panic!("the sweep was refused: {reason}"),
    }
}

/// The reason of a sweep that was refused.
fn refusal_of(report: CoverSweepReport) -> String {
    match report.outcome {
        CoverSweepOutcome::Refused { reason } => reason,
        CoverSweepOutcome::Swept(counts) => panic!("the sweep ran: {counts:?}"),
    }
}

fn archive_dir(service: &LibraryService) -> PathBuf {
    service.music_dir.join("archive").join("covers")
}

/// The names in `archive/covers/`, none when it was never made.
fn archived(service: &LibraryService) -> Vec<String> {
    let dir = archive_dir(service);
    if dir.exists() {
        file_names(&dir)
    } else {
        Vec::new()
    }
}

fn name_of(hash: &CoverHash) -> String {
    format!("{}.jpg", hash.hex())
}

fn track_with_cover(service: &LibraryService, id: &str, cover: &CoverHash) -> ContentHash {
    state(
        service,
        id,
        None,
        vec![title(), MusicValue::CoverArt(cover.clone())],
    )
}

fn recording(n: u128) -> crate::ipc::RecordingId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}

fn write_recording(
    service: &LibraryService,
    id: crate::ipc::RecordingId,
    facts: Vec<ServiceValue>,
) {
    service
        .append_service_in(
            LayerName::Recordings,
            &Subject::Recording(id),
            facts,
            service.sources.user_default.clone(),
        )
        .unwrap();
}

fn recording_cover(service: &LibraryService, id: crate::ipc::RecordingId, cover: &CoverHash) {
    write_recording(
        service,
        id,
        vec![RecordingCover(cover.clone()).encode().unwrap()],
    );
}

fn lifecycle(service: &LibraryService, id: crate::ipc::RecordingId, state: music_facts::Lifecycle) {
    write_recording(service, id, vec![state.encode().unwrap()]);
}

// ---------------------------------------------------------------------------
// What is kept
// ---------------------------------------------------------------------------

#[test]
fn a_cover_only_a_recording_refers_to_survives_and_an_unused_one_is_archived() {
    let (service, _meta, _acid) = make_empty_service();
    let kept = put(&service, 1, OLD);
    let unused = put(&service, 2, OLD);
    recording_cover(&service, recording(1), &kept);

    let report = sweep(&service, true);

    assert_eq!(
        report,
        swept(
            true,
            CoverSweepCounts {
                referenced: 1,
                archived: 1,
                archived_bytes: image(2).len() as u64,
                ..Default::default()
            }
        )
    );
    assert!(held(&service, &kept));
    assert!(!held(&service, &unused));
    assert_eq!(archived(&service), vec![name_of(&unused)]);
}

#[test]
fn binned_and_purged_recordings_keep_their_covers() {
    use music_facts::Lifecycle;
    let (service, _meta, _acid) = make_empty_service();
    let binned = put(&service, 1, OLD);
    let purged = put(&service, 2, OLD);
    let restored = put(&service, 3, OLD);
    for (n, cover, state) in [
        (1, &binned, Lifecycle::Binned),
        (2, &purged, Lifecycle::Purged),
        (3, &restored, Lifecycle::Restored),
    ] {
        recording_cover(&service, recording(n), cover);
        lifecycle(&service, recording(n), state);
    }

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.referenced, counts.archived), (3, 0));
    for cover in [&binned, &purged, &restored] {
        assert!(held(&service, cover));
    }
}

#[test]
fn a_track_keeps_its_own_cover() {
    let (service, _meta, _acid) = make_empty_service();
    let own = put(&service, 1, OLD);
    let unused = put(&service, 2, OLD);
    track_with_cover(&service, "sha256:a1", &own);

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.referenced, counts.archived), (1, 1));
    assert!(held(&service, &own));
    assert!(!held(&service, &unused));
}

#[test]
fn a_cover_a_live_heir_inherits_from_a_retired_loser_survives() {
    let (service, _meta, _acid) = make_empty_service();
    let inherited = put(&service, 1, OLD);
    let unused = put(&service, 2, OLD);
    let old = track_with_cover(&service, "sha256:e1", &inherited);
    merge_into_heir(&service, &old, "sha256:e2");

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.referenced, counts.archived), (1, 1));
    assert!(
        held(&service, &inherited),
        "the loser's cover is the heir's"
    );
    assert!(!held(&service, &unused));
}

#[test]
fn an_album_cover_survives_though_the_track_it_comes_from_is_retired() {
    let (service, _meta, _acid) = make_empty_service();
    let album = put(&service, 1, OLD);
    let winners = put(&service, 2, OLD);
    let unused = put(&service, 3, OLD);
    let in_album = |cover: Option<&CoverHash>| {
        let mut facts = vec![title(), MusicValue::Album(music_facts::Album::new("A"))];
        facts.extend(cover.map(|c| MusicValue::CoverArt(c.clone())));
        facts
    };
    // `a1` is retired by the unfinished merge into `b1`, whose own cover outranks the one it
    // inherits. `c1` shows the album's cover, which is `a1`'s.
    let retired = state(&service, "sha256:a1", None, in_album(Some(&album)));
    state(&service, "sha256:c1", None, in_album(None));
    state(
        &service,
        "sha256:b1",
        None,
        vec![
            title(),
            MusicValue::Replaces(retired),
            MusicValue::CoverArt(winners.clone()),
        ],
    );

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.referenced, counts.archived), (2, 1));
    assert!(held(&service, &album), "an album shows it");
    assert!(held(&service, &winners));
    assert!(!held(&service, &unused));
}

#[test]
fn a_replaced_track_cover_becomes_collectable() {
    let (service, _meta, _acid) = make_empty_service();
    let (replaced, current) = (put(&service, 1, OLD), put(&service, 2, OLD));
    let track = track_with_cover(&service, "sha256:a1", &replaced);
    let derived = service.sources.derived.clone();
    service
        .write_and_project(
            &track,
            &[(MusicValue::CoverArt(current.clone()), derived.clone())],
        )
        .unwrap();
    service
        .retract_and_project(&track, &[(MusicValue::CoverArt(replaced.clone()), derived)])
        .unwrap();

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.referenced, counts.archived), (1, 1));
    assert!(held(&service, &current));
    assert!(!held(&service, &replaced));
}

#[test]
fn a_replaced_recording_cover_becomes_collectable() {
    let (service, _meta, _acid) = make_empty_service();
    let (replaced, current) = (put(&service, 1, OLD), put(&service, 2, OLD));
    recording_cover(&service, recording(1), &replaced);
    recording_cover(&service, recording(1), &current);

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.referenced, counts.archived), (1, 1));
    assert!(held(&service, &current));
    assert!(!held(&service, &replaced));
}

#[test]
fn a_cover_both_a_track_and_a_recording_use_counts_once() {
    let (service, _meta, _acid) = make_empty_service();
    let shared = put(&service, 1, OLD);
    track_with_cover(&service, "sha256:a1", &shared);
    recording_cover(&service, recording(1), &shared);

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.referenced, counts.archived), (1, 0));
}

// ---------------------------------------------------------------------------
// The grace period, the archive and the dry run
// ---------------------------------------------------------------------------

#[test]
fn an_unreferenced_cover_inside_the_grace_period_is_kept_and_past_it_is_archived() {
    let (service, _meta, _acid) = make_empty_service();
    let young = put(&service, 1, COVER_GRACE - Duration::from_secs(1));
    let old = put(&service, 2, COVER_GRACE + Duration::from_secs(1));
    let brand_new = put(&service, 3, Duration::ZERO);

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.in_grace, counts.archived), (2, 1));
    assert!(held(&service, &young));
    assert!(held(&service, &brand_new));
    assert!(!held(&service, &old));
}

#[test]
fn an_archived_cover_is_moved_not_deleted_and_stamped_with_the_time_it_was_archived() {
    let (service, _meta, _acid) = make_empty_service();
    let unused = put(&service, 1, OLD);

    sweep(&service, true);

    let in_archive = archive_dir(&service).join(name_of(&unused));
    assert_eq!(std::fs::read(&in_archive).unwrap(), image(1));
    assert_eq!(modified(&in_archive), now());
    // The archive's own listing finds it, under the hash it is named after.
    let listing = service.archive_listing();
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(
        listing.entries[0].path,
        format!("covers/{}", name_of(&unused))
    );
    assert_eq!(listing.entries[0].hash, unused.hex());
}

#[test]
fn a_cover_archived_before_is_never_overwritten_by_the_next_one_of_the_same_name() {
    let (service, _meta, _acid) = make_empty_service();
    let unused = put(&service, 1, OLD);
    sweep(&service, true);
    put(&service, 1, OLD);

    let counts = counts_of(sweep(&service, true));

    assert_eq!(counts.archived, 1);
    assert_eq!(
        archived(&service),
        vec![format!("{}.1.jpg", unused.hex()), name_of(&unused)]
    );
}

#[test]
fn a_dry_run_archives_nothing_and_reports_what_would_be() {
    let (service, _meta, _acid) = make_empty_service();
    let kept = put(&service, 1, OLD);
    let (a, b) = (put(&service, 2, OLD), put(&service, 3, OLD));
    let young = put(&service, 4, YOUNG);
    recording_cover(&service, recording(1), &kept);

    let report = sweep(&service, false);

    assert_eq!(
        report,
        swept(
            false,
            CoverSweepCounts {
                referenced: 1,
                in_grace: 1,
                would_archive: 2,
                would_archive_bytes: (image(2).len() + image(3).len()) as u64,
                ..Default::default()
            }
        )
    );
    for cover in [&kept, &a, &b, &young] {
        assert!(held(&service, cover));
    }
    assert!(!service.music_dir.join("archive").exists());
}

#[test]
fn the_request_is_a_dry_run_unless_apply_is_asked_for() {
    let (service, _meta, _acid) = make_empty_service();
    // Put just now, by the real clock: inside the grace period.
    let fresh = service.cover_store().put(&image(1)).unwrap().hash;

    let response = service.handle_request(LibraryRequest::CoverSweep { apply: false });

    match response {
        LibraryResponse::CoverSweep(report) => {
            assert_eq!(
                report,
                swept(
                    false,
                    CoverSweepCounts {
                        in_grace: 1,
                        ..Default::default()
                    }
                )
            );
        }
        other => panic!("expected CoverSweep, got {other:?}"),
    }
    assert!(held(&service, &fresh));
}

// ---------------------------------------------------------------------------
// Only the store's own regular files
// ---------------------------------------------------------------------------

#[test]
fn symlinks_dotfiles_directories_and_strangers_in_the_store_are_left_alone() {
    let (service, _meta, _acid) = make_empty_service();
    let unused = put(&service, 1, OLD);
    let store = service.music_dir.join("covers");
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("target.jpg");
    std::fs::write(&target, image(9)).unwrap();
    set_modified(&target, now() - OLD);
    let hex = |n: u8| format!("{n:02x}").repeat(32);
    let linked = store.join(format!("{}.jpg", hex(0xa1)));
    std::os::unix::fs::symlink(&target, &linked).unwrap();
    let dot = store.join(format!(".{}.jpg", hex(0xa2)));
    std::fs::write(&dot, image(8)).unwrap();
    set_modified(&dot, now() - OLD);
    let directory = store.join(format!("{}.png", hex(0xa3)));
    std::fs::create_dir(&directory).unwrap();
    let temporary = store.join(".tmpAbC123");
    std::fs::write(&temporary, image(7)).unwrap();
    set_modified(&temporary, now() - OLD);
    let stranger = store.join("notes.txt");
    std::fs::write(&stranger, "mine").unwrap();
    let short = store.join("abcd.jpg");
    std::fs::write(&short, image(6)).unwrap();
    set_modified(&short, now() - OLD);

    let report = sweep(&service, true);

    assert_eq!(
        report,
        swept(
            true,
            CoverSweepCounts {
                archived: 1,
                archived_bytes: image(1).len() as u64,
                ..Default::default()
            }
        )
    );
    assert_eq!(archived(&service), vec![name_of(&unused)]);
    assert!(linked.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read(&target).unwrap(), image(9));
    for kept in [&dot, &temporary, &stranger, &short] {
        assert!(kept.is_file(), "{}", kept.display());
    }
    assert!(directory.is_dir());
}

#[test]
fn a_store_that_was_never_made_holds_nothing_to_sweep() {
    let (service, _meta, _acid) = make_empty_service();

    assert_eq!(
        sweep(&service, true),
        swept(true, CoverSweepCounts::default())
    );
}

#[test]
fn an_archive_that_is_not_a_plain_directory_refuses_the_move_and_counts_nothing() {
    let (service, _meta, _acid) = make_empty_service();
    let unused = put(&service, 1, OLD);
    let kept = put(&service, 2, OLD);
    recording_cover(&service, recording(1), &kept);
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), service.music_dir.join("archive")).unwrap();

    let report = sweep(&service, true);

    assert_eq!(report.applied, true);
    let reason = refusal_of(report);
    assert!(reason.starts_with("nothing is archived: "), "{reason}");
    assert!(held(&service, &unused));
    assert!(file_names(elsewhere.path()).is_empty());
    // A dry run moves nothing, so the archive does not matter to it.
    assert_eq!(counts_of(sweep(&service, false)).would_archive, 1);
}

// ---------------------------------------------------------------------------
// Failing closed
// ---------------------------------------------------------------------------

fn no_recordings() -> Result<RecordingCovers, ProtocolError> {
    Ok(RecordingCovers {
        covers: Vec::new(),
        unreadable: Vec::new(),
    })
}

fn assemble(
    caught_up: Result<(), String>,
    lineage_current: bool,
    recordings: Result<RecordingCovers, ProtocolError>,
) -> Result<cover_sweep::CoverReferences, String> {
    assemble_references(
        caught_up,
        lineage_current,
        &[],
        &AlbumCovers::default(),
        recordings,
    )
}

#[test]
fn references_are_known_when_everything_was_read() {
    let cover: CoverHash = format!("sha256:{}", "ab".repeat(32)).parse().unwrap();
    let recordings = Ok(RecordingCovers {
        covers: vec![cover.clone(), cover.clone()],
        unreadable: Vec::new(),
    });

    let references = assemble(Ok(()), true, recordings).unwrap();

    assert_eq!(
        references.recordings.into_iter().collect::<Vec<_>>(),
        vec![cover]
    );
    assert!(!references.recordings_layer_absent);
}

#[test]
fn an_index_that_could_not_be_caught_up_refuses() {
    let refused = assemble(Err("socket closed".into()), true, no_recordings());

    assert_eq!(
        refused.err(),
        Some("the track index could not be brought up to date: socket closed".to_owned())
    );
}

#[test]
fn a_lineage_that_is_not_current_refuses() {
    let refused = assemble(Ok(()), false, no_recordings());

    assert_eq!(
        refused.err(),
        Some("the lineage of replaced tracks was not read to the end".to_owned())
    );
}

#[test]
fn recordings_that_cannot_be_read_refuse() {
    let failed = ProtocolError::Internal {
        message: "the log kept changing".to_owned(),
    };

    let expected = format!("the recordings layer could not be read: {failed}");

    let refused = assemble(Ok(()), true, Err(failed));

    assert_eq!(refused.err(), Some(expected));
}

#[test]
fn an_unreadable_recording_cover_refuses_and_names_the_recordings() {
    let unreadable = Ok(RecordingCovers {
        covers: Vec::new(),
        unreadable: vec![recording(2), recording(5)],
    });

    let reason = assemble(Ok(()), true, unreadable).err().expect("a refusal");

    assert_eq!(
        reason,
        format!(
            "2 recording cover fact(s) could not be read (recordings {}, {}), \
             so what they name may be in use",
            recording(2),
            recording(5)
        )
    );
}

#[test]
fn an_absent_recordings_layer_is_no_references_and_not_a_refusal() {
    let absent = ProtocolError::LayerAbsent {
        layer: LayerName::Recordings,
    };

    let references = assemble(Ok(()), true, Err(absent)).unwrap();

    assert_eq!(references.recordings.len(), 0);
    assert!(references.recordings_layer_absent);
}

#[test]
fn references_that_cannot_be_computed_archive_nothing_and_say_why() {
    let (service, _meta, _acid) = make_empty_service();
    let unused = put(&service, 1, OLD);
    let gate = service.retire_gate.lock().unwrap();

    let report = service.sweep_store(
        &gate,
        Err("the lineage of replaced tracks was not read to the end".to_owned()),
        true,
        now(),
    );

    assert_eq!(
        report,
        CoverSweepReport {
            applied: true,
            outcome: CoverSweepOutcome::Refused {
                reason: "the lineage of replaced tracks was not read to the end".to_owned()
            },
        }
    );
    assert!(held(&service, &unused));
    assert_eq!(archived(&service), Vec::<String>::new());
}

#[test]
fn a_missing_recordings_log_means_no_recording_refers_to_a_cover() {
    let (service, _meta, acid) = make_empty_service();
    let unused = put(&service, 1, OLD);
    std::fs::remove_dir_all(acid.dir().join("layers").join("recordings")).unwrap();

    let report = sweep(&service, true);

    assert_eq!(
        report,
        swept(
            true,
            CoverSweepCounts {
                archived: 1,
                archived_bytes: image(1).len() as u64,
                recordings_layer_absent: true,
                ..Default::default()
            }
        )
    );
    assert!(!held(&service, &unused));
}

#[test]
fn a_recording_cover_that_cannot_be_read_archives_nothing() {
    let (service, _meta, _acid) = make_empty_service();
    let unused = put(&service, 1, OLD);
    let broken = ServiceValue::new(
        music_facts::ServiceKey::new("recordings.cover").unwrap(),
        music_facts::OpaqueValue::new(serde_json::json!("sha256:9fb4105e")).unwrap(),
    );
    write_recording(&service, recording(1), vec![broken]);

    let reason = refusal_of(sweep(&service, true));

    assert_eq!(
        reason,
        format!(
            "1 recording cover fact(s) could not be read (recordings {}), \
             so what they name may be in use",
            recording(1)
        )
    );
    assert!(held(&service, &unused));
}

#[test]
fn a_recording_cover_the_store_does_not_hold_is_reported() {
    let (service, _meta, _acid) = make_empty_service();
    let missing: CoverHash = format!("sha256:{}", "ab".repeat(32)).parse().unwrap();
    recording_cover(&service, recording(1), &missing);

    let counts = counts_of(sweep(&service, true));

    assert_eq!(counts.missing_recording_covers, vec![missing]);
}

// ---------------------------------------------------------------------------
// A put or a merge during the sweep
// ---------------------------------------------------------------------------

fn on_moved(service: &LibraryService, hook: impl Fn(&Path) + Send + Sync + 'static) {
    *service.cover_sweep_moved_hook.lock().unwrap() = Some(Box::new(hook));
}

#[test]
fn a_file_touched_while_it_was_moved_goes_back() {
    let (service, _meta, _acid) = make_empty_service();
    let touched = put(&service, 1, OLD);
    // A `put` of the same image reached the file after it was looked at and before it moved.
    on_moved(&service, |archived| set_modified(archived, now()));

    let report = sweep(&service, true);

    assert_eq!(
        report,
        swept(
            true,
            CoverSweepCounts {
                returned: 1,
                ..Default::default()
            }
        )
    );
    assert!(held(&service, &touched));
    assert_eq!(archived(&service), Vec::<String>::new());
}

#[test]
fn an_image_put_again_after_it_moved_stays_in_the_store_and_the_old_copy_is_archived() {
    let (service, _meta, _acid) = make_empty_service();
    let again = put(&service, 1, OLD);
    let store = service.cover_store();
    // The put finds the file gone (it was just moved) and writes the image anew.
    on_moved(&service, move |_| {
        store.put(&image(1)).unwrap();
    });

    let counts = counts_of(sweep(&service, true));

    assert_eq!((counts.archived, counts.returned), (1, 0));
    assert!(held(&service, &again));
    assert_eq!(archived(&service), vec![name_of(&again)]);
}

#[test]
fn a_merge_cannot_retire_a_loser_between_the_lineage_and_the_tracks() {
    let (service, _meta, _acid) = make_empty_service();
    let inherited = put(&service, 1, OLD);
    let old = track_with_cover(&service, "sha256:e1", &inherited);
    // A merge starts just after the lineage was refreshed. It holds the retire gate, as the
    // merges do, so it cannot run until the sweep has let go of it.
    let merger = Arc::new(Mutex::new(None));
    let slot = merger.clone();
    *service.cover_sweep_refreshed_hook.lock().unwrap() = Some(Box::new(move |service| {
        let service = service.self_ref.upgrade().unwrap();
        let old = old.clone();
        *slot.lock().unwrap() = Some(std::thread::spawn(move || {
            let _gate = service.retire_gate.lock().unwrap();
            merge_into_heir(&service, &old, "sha256:e2");
        }));
    }));

    let first = counts_of(sweep(&service, true));
    merger.lock().unwrap().take().unwrap().join().unwrap();

    assert_eq!((first.referenced, first.archived), (1, 0));
    assert!(held(&service, &inherited));
    // The merge has run now: the heir inherits it, and the sweep still keeps it.
    *service.cover_sweep_refreshed_hook.lock().unwrap() = None;
    let second = counts_of(sweep(&service, true));
    assert_eq!((second.referenced, second.archived), (1, 0));
    assert!(held(&service, &inherited));
}

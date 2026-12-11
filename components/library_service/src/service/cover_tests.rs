//! Tests of the cover heal: a cover is present when the track has a `CoverArtPath` fact
//! and that file exists; the rest is repaired (fact, no file) or extracted (no fact).

use super::tests::{make_empty_service, new_acid, service_over, FIXTURE_S16_L8};
use super::*;
use lofty::{MimeType, Picture, PictureType, Tag, TagExt, TagType, TaggedFileExt};
use pretty_assertions::assert_eq;

/// Not a decodable image; the heal moves bytes, it never decodes them.
pub(super) const ART: &[u8] = b"\xFF\xD8\xFF\xE0 pretend this is a jpeg";

fn summary_of(f: impl FnOnce(&mut CoverSummary)) -> CoverSummary {
    let mut s = CoverSummary::default();
    f(&mut s);
    s
}

/// Put a FLAC at `blob_rel` under the music dir, with `art` embedded as its front
/// cover if given.
fn write_blob(service: &LibraryService, blob_rel: &str, art: Option<&[u8]>) {
    let path = service.music_dir.join(blob_rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, FIXTURE_S16_L8).unwrap();
    if let Some(art) = art {
        let mut tagged = lofty::Probe::open(&path).unwrap().read().unwrap();
        if tagged.primary_tag_mut().is_none() {
            tagged.insert_tag(Tag::new(TagType::VorbisComments));
        }
        let picture = Picture::new_unchecked(
            PictureType::CoverFront,
            Some(MimeType::Jpeg),
            None,
            art.to_vec(),
        );
        let tag = tagged.primary_tag_mut().unwrap();
        tag.push_picture(picture);
        tag.save_to_path(&path).unwrap();
    }
}

/// Index a track with `blob_rel` and, if given, a cover fact naming `cover_rel`.
fn index_track(service: &LibraryService, hash: &str, blob_rel: &str, cover_rel: Option<&str>) {
    let mut entry = IndexedTrackInfo::new_empty(hash.to_owned());
    entry.blob_path = PathBuf::from(blob_rel);
    entry.cover_art_path = cover_rel.map(PathBuf::from);
    service.tracks.lock().unwrap().push(entry);
}

pub(super) fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_missing_cover_file_is_repaired_without_writing_a_fact() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/aa/aa.flac", Some(ART));
    index_track(
        &service,
        "sha256:aa",
        "blobs/aa/aa.flac",
        Some("cover-art/aa.jpg"),
    );
    let facts = service.facts_count();

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.repaired = 1));
    assert_eq!(
        std::fs::read(service.music_dir.join("cover-art/aa.jpg")).unwrap(),
        ART
    );
    assert_eq!(service.facts_count(), facts, "no fact is written");
    assert_eq!(
        file_names(&service.music_dir.join("cover-art")),
        vec!["aa.jpg"],
        "no temp file is left behind"
    );
}

#[test]
fn a_present_cover_file_is_left_untouched() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/bb/bb.flac", Some(ART));
    index_track(
        &service,
        "sha256:bb",
        "blobs/bb/bb.flac",
        Some("cover-art/bb.jpg"),
    );
    std::fs::create_dir_all(service.music_dir.join("cover-art")).unwrap();
    std::fs::write(
        service.music_dir.join("cover-art/bb.jpg"),
        b"the curated one",
    )
    .unwrap();

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.present = 1));
    assert_eq!(
        std::fs::read(service.music_dir.join("cover-art/bb.jpg")).unwrap(),
        b"the curated one"
    );
}

#[test]
fn a_zero_length_cover_file_is_not_present() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/ee/ee.flac", Some(ART));
    index_track(
        &service,
        "sha256:ee",
        "blobs/ee/ee.flac",
        Some("cover-art/ee.jpg"),
    );
    std::fs::create_dir_all(service.music_dir.join("cover-art")).unwrap();
    std::fs::write(service.music_dir.join("cover-art/ee.jpg"), b"").unwrap();

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.repaired = 1));
    assert_eq!(
        std::fs::read(service.music_dir.join("cover-art/ee.jpg")).unwrap(),
        ART
    );
}

#[test]
fn a_track_without_a_cover_fact_is_extracted_and_asserted() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/cc/cc.flac", Some(ART));
    index_track(&service, "sha256:cc", "blobs/cc/cc.flac", None);
    let facts = service.facts_count();

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.extracted = 1));
    assert_eq!(
        std::fs::read(service.music_dir.join("cover-art/cc.jpg")).unwrap(),
        ART
    );
    assert_eq!(
        service.facts_count(),
        facts + 2,
        "a CoverArtPath and a CoverArt fact"
    );
}

#[test]
fn a_blob_without_art_leaves_the_fact_alone_and_is_counted() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/dd/dd.flac", None);
    index_track(
        &service,
        "sha256:dd",
        "blobs/dd/dd.flac",
        Some("cover-art/dd.jpg"),
    );
    let facts = service.facts_count();

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.no_art = 1));
    assert!(!service.music_dir.join("cover-art/dd.jpg").exists());
    assert_eq!(service.facts_count(), facts);
}

#[test]
fn an_unreadable_blob_counts_as_failed() {
    let (service, _meta, _acid) = make_empty_service();
    index_track(
        &service,
        "sha256:ff",
        "blobs/ff/missing.flac",
        Some("cover-art/ff.jpg"),
    );

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.failed = 1));
    assert!(!service.music_dir.join("cover-art/ff.jpg").exists());
}

#[test]
fn a_cover_fact_outside_the_cover_store_is_never_written_to() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/11/11.flac", Some(ART));
    index_track(
        &service,
        "sha256:11",
        "blobs/11/11.flac",
        Some("../outside.jpg"),
    );

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.failed = 1));
    assert!(!service.music_dir.join("../outside.jpg").exists());
}

#[test]
fn a_retired_track_is_skipped() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/22/22.flac", Some(ART));
    index_track(
        &service,
        "sha256:22",
        "blobs/22/22.flac",
        Some("cover-art/22.jpg"),
    );
    service.tracks.lock().unwrap()[0].retired_by = Some("sha256:winner".to_owned());

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, CoverSummary::default());
    assert!(!service.music_dir.join("cover-art/22.jpg").exists());
}

#[test]
fn tracks_sharing_a_cover_path_are_one_repair_and_the_first_blob_with_art_wins() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/33/33.flac", None);
    write_blob(&service, "blobs/44/44.flac", Some(ART));
    for (hash, blob) in [
        ("sha256:33", "blobs/33/33.flac"),
        ("sha256:44", "blobs/44/44.flac"),
    ] {
        index_track(&service, hash, blob, Some("cover-art/shared.jpg"));
    }

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.repaired = 1));
    assert_eq!(
        std::fs::read(service.music_dir.join("cover-art/shared.jpg")).unwrap(),
        ART
    );
}

#[test]
fn the_start_adopts_the_recordings_covers_into_the_cover_store() {
    let music = tempfile::tempdir().unwrap();
    let (_acid, addrs) = new_acid();
    let legacy = music.path().join("recordings/covers");
    std::fs::create_dir_all(&legacy).unwrap();
    let image = b"\x89PNG\r\n\x1a\n a recording's cover".to_vec();
    let hash = audio_hash::content_hash_reader(&image[..]).unwrap();
    let name = format!("{}.png", hash.hex());
    std::fs::write(legacy.join(&name), &image).unwrap();
    let odd = legacy.join(format!("{}.png", "ab".repeat(32)));
    std::fs::write(&odd, &image).unwrap();

    let _service = service_over(music.path(), &addrs, ConversionConfig::default());

    // The matching file moved; the one that does not hash to its name stayed.
    assert_eq!(file_names(&music.path().join("covers")), vec![name.clone()]);
    assert_eq!(
        std::fs::read(music.path().join("covers").join(&name)).unwrap(),
        image
    );
    assert_eq!(
        file_names(&legacy),
        [odd.file_name().unwrap().to_string_lossy().into_owned()]
    );

    // A restart finds nothing more to do.
    let _again = service_over(music.path(), &addrs, ConversionConfig::default());
    assert_eq!(file_names(&music.path().join("covers")), [name]);
    assert!(odd.is_file());
}

#[test]
fn reindex_covers_reports_the_heal_in_its_message() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/55/55.flac", Some(ART));
    index_track(
        &service,
        "sha256:55",
        "blobs/55/55.flac",
        Some("cover-art/55.jpg"),
    );

    let response = service.handle_request(LibraryRequest::ReindexCovers);

    match response {
        LibraryResponse::IngestResult(IngestResult::Success {
            hash: None,
            message,
            ..
        }) => {
            assert_eq!(
                message,
                "Cover art: 0 present, 1 repaired, 0 extracted, 0 without art, 0 of unknown kind, 0 failed"
            );
        }
        other => panic!("expected IngestResult::Success, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The cover hash migration (ADR-042 §5) and the writers that state hashes
// ---------------------------------------------------------------------------

/// Another image, of another hash.
pub(super) const ART_B: &[u8] = b"\xFF\xD8\xFF\xE0 a second jpeg";
/// A bitmap: not one of the four kinds a cover may be.
const BMP: &[u8] = b"BM\x36\x00\x00\x00 a bitmap, not a cover kind";

pub(super) fn image_hash(bytes: &[u8]) -> cover_store::CoverHash {
    cover_store::CoverHash::from(audio_hash::content_hash_reader(bytes).unwrap())
}

fn migration_of(f: impl FnOnce(&mut CoverMigration)) -> CoverMigration {
    let mut m = CoverMigration::default();
    f(&mut m);
    m
}

fn migrate(service: &LibraryService) -> CoverMigration {
    service.migrate_cover_hashes_with(&service.acid_client)
}

/// Write `values` for `hash` as the library's derived source, as ingest did before the
/// store; the blob is where `blob` says, if given.
pub(super) fn state(
    service: &LibraryService,
    hash: &str,
    blob: Option<&str>,
    values: Vec<MusicValue>,
) -> ContentHash {
    let entity = ContentHash::new(hash);
    let facts: Vec<_> = values
        .into_iter()
        .map(|v| (v, service.sources.derived.clone()))
        .collect();
    service.write_and_project(&entity, &facts).unwrap();
    if let Some(blob) = blob {
        set_blob(service, hash, blob);
    }
    entity
}

fn set_blob(service: &LibraryService, hash: &str, blob: &str) {
    service
        .tracks
        .lock()
        .unwrap()
        .iter_mut()
        .find(|t| t.content_hash.as_str() == hash)
        .unwrap()
        .blob_path = PathBuf::from(blob);
}

pub(super) fn title() -> MusicValue {
    MusicValue::Title(music_facts::Title::new("t"))
}

/// An old-style cover file `cover-art/<name>.jpg` holding `bytes`; its relative path.
fn old_cover(service: &LibraryService, name: &str, bytes: &[u8]) -> String {
    let rel = format!("cover-art/{name}.jpg");
    let abs = service.music_dir.join(&rel);
    std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
    std::fs::write(&abs, bytes).unwrap();
    rel
}

/// Every line of the fact log.
fn log(service: &LibraryService) -> Vec<String> {
    service
        .acid_client
        .read_stream(None, 1_000_000)
        .unwrap()
        .lines
}

/// The images `hash` has `CoverArt` facts of, as asserted or as retracted.
fn cover_facts_of(
    service: &LibraryService,
    hash: &ContentHash,
    operation: stainless_facts::Operation,
) -> Vec<cover_store::CoverHash> {
    service
        .acid_client
        .read_entity(hash.as_str())
        .unwrap()
        .iter()
        .filter_map(|l| parse_fact_line(l))
        .filter(|f| f.operation() == operation)
        .filter_map(|f| match f.value() {
            MusicValue::CoverArt(h) => Some(h.clone()),
            _ => None,
        })
        .collect()
}

fn asserted(service: &LibraryService, hash: &ContentHash) -> Vec<cover_store::CoverHash> {
    cover_facts_of(service, hash, stainless_facts::Operation::Assert)
}

/// The names of the files in the cover store, none when it was never made.
fn store_names(service: &LibraryService) -> Vec<String> {
    let dir = service.music_dir.join("covers");
    if dir.exists() {
        file_names(&dir)
    } else {
        Vec::new()
    }
}

fn stored_bytes(service: &LibraryService, hash: &cover_store::CoverHash) -> Vec<u8> {
    let (_, path) = service.cover_store().find(hash).expect("the image is held");
    std::fs::read(path).unwrap()
}

/// What the index says the cover of `hash` is, by hash.
fn effective_cover(service: &LibraryService, hash: &str) -> Option<cover_store::CoverHash> {
    service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.content_hash.as_str() == hash)
        .and_then(|t| t.effective_cover().cloned())
}

/// `heir` replaced `old`, whose facts are retracted by the merge: the heir has no cover of its
/// own and inherits the one `old` had.
pub(super) fn merge_into_heir(
    service: &LibraryService,
    old: &ContentHash,
    heir: &str,
) -> ContentHash {
    let heir = state(
        service,
        heir,
        None,
        vec![title(), MusicValue::Replaces(old.clone())],
    );
    let own: Vec<_> = service
        .acid_client
        .read_entity(old.as_str())
        .unwrap()
        .iter()
        .filter_map(|l| parse_fact_line(l))
        .map(|f| (f.value().clone(), f.source().clone()))
        .collect();
    service.retract_and_project(old, &own).unwrap();
    service.refresh_lineage().unwrap();
    heir
}

#[test]
fn identical_art_under_different_old_names_is_one_store_file_and_two_facts() {
    let (service, _meta, _acid) = make_empty_service();
    let mut hashes = Vec::new();
    for (hash, name) in [("sha256:a1", "one"), ("sha256:a2", "two")] {
        let rel = old_cover(&service, name, ART);
        hashes.push(state(
            &service,
            hash,
            None,
            vec![MusicValue::CoverArtPath(rel)],
        ));
    }

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.migrated = 2));
    assert_eq!(
        store_names(&service),
        vec![format!("{}.jpg", image_hash(ART).hex())]
    );
    for hash in &hashes {
        assert_eq!(asserted(&service, hash), vec![image_hash(ART)]);
    }
    // The old files stay for the replicas that read them.
    for name in ["one", "two"] {
        assert_eq!(
            std::fs::read(service.music_dir.join(format!("cover-art/{name}.jpg"))).unwrap(),
            ART
        );
    }
}

#[test]
fn the_migration_states_the_hash_with_the_derived_source_of_the_library() {
    let (service, _meta, _acid) = make_empty_service();
    let rel = old_cover(&service, "src", ART);
    let hash = state(
        &service,
        "sha256:5c",
        None,
        vec![MusicValue::CoverArtPath(rel)],
    );

    migrate(&service);

    let lines = service.acid_client.read_entity(hash.as_str()).unwrap();
    let fact = lines
        .iter()
        .filter_map(|l| parse_fact_line(l))
        .find(|f| matches!(f.value(), MusicValue::CoverArt(_)))
        .expect("a CoverArt fact");
    assert_eq!(fact.source().tool, sources::LIBRARY_TOOL);
    assert_eq!(fact.source().origin.kind, sources::UNKNOWN_ORIGIN);
}

#[test]
fn a_missing_old_file_is_re_extracted_from_the_blob_and_its_hash_stated() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/b1/b1.flac", Some(ART));
    let hash = state(
        &service,
        "sha256:b1",
        Some("blobs/b1/b1.flac"),
        vec![MusicValue::CoverArtPath("cover-art/b1.jpg".to_owned())],
    );

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.re_extracted = 1));
    assert_eq!(
        std::fs::read(service.music_dir.join("cover-art/b1.jpg")).unwrap(),
        ART,
        "the file the path fact names is repaired as well"
    );
    assert_eq!(asserted(&service, &hash), vec![image_hash(ART)]);
    assert_eq!(stored_bytes(&service, &image_hash(ART)), ART);
}

#[test]
fn a_missing_old_file_with_no_art_writes_nothing_and_is_reported() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/b2/b2.flac", None);
    let hash = state(
        &service,
        "sha256:b2",
        Some("blobs/b2/b2.flac"),
        vec![MusicValue::CoverArtPath("cover-art/b2.jpg".to_owned())],
    );
    let before = log(&service);

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.no_art = 1));
    assert_eq!(log(&service), before, "not a byte is written");
    assert_eq!(asserted(&service, &hash), vec![]);
    assert_eq!(store_names(&service), Vec::<String>::new());
}

#[test]
fn an_heir_whose_inherited_cover_states_a_hash_takes_that_hash_and_shows_the_same_image() {
    let (service, _meta, _acid) = make_empty_service();
    let stored = service.cover_store().put(ART).unwrap();
    // The file of the loser is gone: the hash is what the heir can go by.
    let old = state(
        &service,
        "sha256:e1",
        None,
        vec![
            title(),
            MusicValue::CoverArtPath("cover-art/e1.jpg".to_owned()),
            MusicValue::CoverArt(stored.hash.clone()),
        ],
    );
    let heir = merge_into_heir(&service, &old, "sha256:e2");
    let shown_before = effective_cover(&service, "sha256:e2").expect("inherited");
    let old_log = service.acid_client.read_entity(old.as_str()).unwrap();

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.heirs = 1));
    assert_eq!(asserted(&service, &heir), vec![stored.hash.clone()]);
    assert_eq!(
        service.acid_client.read_entity(old.as_str()).unwrap(),
        old_log,
        "nothing is written on the retired member"
    );
    let own = service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.content_hash.as_str() == "sha256:e2")
        .and_then(|t| t.cover.clone());
    assert_eq!(own, Some(stored.hash.clone()), "the heir's own cover");
    assert_eq!(
        stored_bytes(&service, &effective_cover(&service, "sha256:e2").unwrap()),
        stored_bytes(&service, &shown_before)
    );
}

#[test]
fn an_heir_whose_inherited_cover_is_path_only_gets_the_hash_of_those_bytes() {
    let (service, _meta, _acid) = make_empty_service();
    let rel = old_cover(&service, "p1", ART);
    let old = state(
        &service,
        "sha256:f1",
        None,
        vec![title(), MusicValue::CoverArtPath(rel.clone())],
    );
    let heir = merge_into_heir(&service, &old, "sha256:f2");
    let shown_before = {
        let tracks = service.tracks.lock().unwrap();
        let track = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == "sha256:f2")
            .unwrap();
        assert!(track.effective_cover().is_none(), "path only, so far");
        std::fs::read(
            service
                .music_dir
                .join(track.effective_cover_art_path().unwrap()),
        )
        .unwrap()
    };
    let old_log = service.acid_client.read_entity(old.as_str()).unwrap();

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.heirs = 1));
    assert_eq!(asserted(&service, &heir), vec![image_hash(ART)]);
    assert_eq!(
        service.acid_client.read_entity(old.as_str()).unwrap(),
        old_log
    );
    assert_eq!(
        stored_bytes(&service, &effective_cover(&service, "sha256:f2").unwrap()),
        shown_before
    );
}

#[test]
fn a_second_run_appends_nothing_and_the_log_only_grows() {
    let (service, _meta, _acid) = make_empty_service();
    let own = old_cover(&service, "own", ART);
    state(
        &service,
        "sha256:d1",
        None,
        vec![MusicValue::CoverArtPath(own)],
    );
    let lost = old_cover(&service, "lost", ART_B);
    let old = state(
        &service,
        "sha256:d2",
        None,
        vec![title(), MusicValue::CoverArtPath(lost)],
    );
    merge_into_heir(&service, &old, "sha256:d3");
    write_blob(&service, "blobs/d4/d4.flac", None);
    state(
        &service,
        "sha256:d4",
        Some("blobs/d4/d4.flac"),
        vec![MusicValue::CoverArtPath("cover-art/d4.jpg".to_owned())],
    );
    let before = log(&service);

    let first = migrate(&service);
    let after_first = log(&service);
    let second = migrate(&service);
    let after_second = log(&service);

    assert_eq!(
        first,
        migration_of(|m| {
            m.migrated = 1;
            m.heirs = 1;
            m.no_art = 1;
        })
    );
    assert_eq!(after_first.len(), before.len() + 2);
    assert_eq!(after_first[..before.len()], before[..], "append-only");
    assert_eq!(
        second,
        migration_of(|m| {
            m.already_done = 2;
            m.no_art = 1;
        })
    );
    assert_eq!(after_second, after_first, "a second run appends nothing");
}

#[test]
fn an_image_of_no_cover_kind_is_reported_with_no_cover_art_and_nothing_aborts() {
    let (service, _meta, _acid) = make_empty_service();
    let bmp = old_cover(&service, "bmp", BMP);
    let in_file = state(
        &service,
        "sha256:91",
        None,
        vec![MusicValue::CoverArtPath(bmp)],
    );
    write_blob(&service, "blobs/92/92.flac", Some(BMP));
    let in_blob = state(
        &service,
        "sha256:92",
        Some("blobs/92/92.flac"),
        vec![MusicValue::CoverArtPath("cover-art/92.jpg".to_owned())],
    );
    let good = old_cover(&service, "good", ART);
    let fine = state(
        &service,
        "sha256:93",
        None,
        vec![MusicValue::CoverArtPath(good)],
    );

    let summary = migrate(&service);

    assert_eq!(
        summary,
        migration_of(|m| {
            m.unknown_kind = 2;
            m.migrated = 1;
        })
    );
    assert_eq!(asserted(&service, &in_file), vec![]);
    assert_eq!(asserted(&service, &in_blob), vec![]);
    assert_eq!(asserted(&service, &fine), vec![image_hash(ART)]);
    assert_eq!(store_names(&service).len(), 1, "only the jpeg is held");
}

#[test]
fn the_heal_reports_a_picture_of_no_cover_kind_and_writes_nothing() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/94/94.flac", Some(BMP));
    index_track(&service, "sha256:94", "blobs/94/94.flac", None);
    let facts = service.facts_count();

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.unknown_kind = 1));
    assert_eq!(service.facts_count(), facts);
    assert!(!service.music_dir.join("cover-art").exists());
    assert_eq!(store_names(&service), Vec::<String>::new());
}

#[test]
fn retired_tracks_are_skipped_by_the_migration() {
    let (service, _meta, _acid) = make_empty_service();
    let rel = old_cover(&service, "ret", ART);
    // A merge that began and was not finished: the loser is live but retired.
    let old = state(
        &service,
        "sha256:81",
        None,
        vec![title(), MusicValue::CoverArtPath(rel)],
    );
    let heir = state(
        &service,
        "sha256:82",
        None,
        vec![title(), MusicValue::Replaces(old.clone())],
    );
    service.refresh_lineage().unwrap();
    assert!(service
        .tracks
        .lock()
        .unwrap()
        .iter()
        .any(|t| t.content_hash.as_str() == "sha256:81" && t.is_retired()));
    let old_log = service.acid_client.read_entity(old.as_str()).unwrap();

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.heirs = 1));
    assert_eq!(asserted(&service, &old), vec![], "never on a retired track");
    assert_eq!(
        service.acid_client.read_entity(old.as_str()).unwrap(),
        old_log
    );
    assert_eq!(asserted(&service, &heir), vec![image_hash(ART)]);
}

#[test]
fn a_track_that_states_its_cover_by_hash_is_left_alone() {
    let (service, _meta, _acid) = make_empty_service();
    let rel = old_cover(&service, "done", ART);
    state(
        &service,
        "sha256:71",
        None,
        vec![
            MusicValue::CoverArtPath(rel),
            MusicValue::CoverArt(image_hash(ART_B)),
        ],
    );
    let before = log(&service);

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.already_done = 1));
    assert_eq!(log(&service), before);
    assert_eq!(store_names(&service), Vec::<String>::new());
}

#[test]
fn a_cover_fact_outside_cover_art_is_not_read_by_the_migration() {
    let (service, _meta, _acid) = make_empty_service();
    let outside = service.music_dir.join("secret.jpg");
    std::fs::create_dir_all(&service.music_dir).unwrap();
    std::fs::write(&outside, ART).unwrap();
    state(
        &service,
        "sha256:61",
        None,
        vec![MusicValue::CoverArtPath("secret.jpg".to_owned())],
    );
    let before = log(&service);

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.failed = 1));
    assert_eq!(log(&service), before);
    assert_eq!(store_names(&service), Vec::<String>::new());
}

#[test]
fn the_start_runs_the_migration_before_answering_and_a_restart_appends_nothing() {
    let music = tempfile::tempdir().unwrap();
    let (_acid, addrs) = new_acid();
    let first = service_over(music.path(), &addrs, ConversionConfig::default());
    let rel = old_cover(&first, "start", ART);
    let hash = state(
        &first,
        "sha256:51",
        None,
        vec![MusicValue::CoverArtPath(rel)],
    );
    assert_eq!(asserted(&first, &hash), vec![]);

    let second = service_over(music.path(), &addrs, ConversionConfig::default());
    assert_eq!(asserted(&second, &hash), vec![image_hash(ART)]);
    let after_second = log(&second);

    let third = service_over(music.path(), &addrs, ConversionConfig::default());
    assert_eq!(log(&third), after_second);
}

#[test]
fn ingest_of_a_track_with_art_states_the_path_and_the_hash_in_one_batch() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "inbox/song.flac", Some(ART));

    let hash = service
        .ingest_file_internal(&service.music_dir.join("inbox/song.flac"), None, &[])
        .unwrap();

    let facts: Vec<_> = service
        .acid_client
        .read_entity(hash.as_str())
        .unwrap()
        .iter()
        .filter_map(|l| parse_fact_line(l))
        .collect();
    let position =
        |wanted: fn(&MusicValue) -> bool| facts.iter().position(|f| wanted(f.value())).unwrap();
    let path_at = position(|v| matches!(v, MusicValue::CoverArtPath(_)));
    let hash_at = position(|v| matches!(v, MusicValue::CoverArt(_)));
    assert_eq!(hash_at, path_at + 1, "one write: the two are adjacent");
    assert_eq!(facts[path_at].timestamp(), facts[hash_at].timestamp());
    assert_eq!(
        facts[hash_at].value(),
        &MusicValue::CoverArt(image_hash(ART))
    );
    assert_eq!(facts[hash_at].source().tool, sources::LIBRARY_TOOL);
    assert_eq!(facts[hash_at].source().origin.kind, sources::UNKNOWN_ORIGIN);
    assert_eq!(stored_bytes(&service, &image_hash(ART)), ART);
    let legacy = format!(
        "cover-art/{}.jpg",
        hash.as_str().trim_start_matches("sha256:")
    );
    assert_eq!(std::fs::read(service.music_dir.join(legacy)).unwrap(), ART);
}

#[test]
fn a_heal_that_finds_another_image_retracts_the_old_hash_and_asserts_the_new() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/c1/c1.flac", Some(ART_B));
    // The track states a cover by hash but names no path, so the heal extracts again.
    let hash = state(
        &service,
        "sha256:c1",
        Some("blobs/c1/c1.flac"),
        vec![MusicValue::CoverArt(image_hash(ART))],
    );

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.extracted = 1));
    assert_eq!(
        asserted(&service, &hash),
        vec![image_hash(ART), image_hash(ART_B)]
    );
    assert_eq!(
        cover_facts_of(&service, &hash, stainless_facts::Operation::Retract),
        vec![image_hash(ART)]
    );
    assert_eq!(
        effective_cover(&service, "sha256:c1"),
        Some(image_hash(ART_B))
    );
}

#[test]
fn a_track_retired_between_the_scan_and_the_write_gets_no_cover() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/b3/b3.flac", Some(ART));
    let hash = state(
        &service,
        "sha256:b3",
        Some("blobs/b3/b3.flac"),
        vec![title()],
    );
    // A merge retires the track after the scan, before the heal writes.
    *service.cover_pre_write_hook.lock().unwrap() = Some(Box::new(|service, hash| {
        let mut tracks = service.tracks.lock().unwrap();
        let track = tracks
            .iter_mut()
            .find(|t| t.content_hash.as_str() == hash.as_str())
            .unwrap();
        track.retired_by = Some("sha256:winner".to_owned());
    }));
    let before = log(&service);

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, CoverSummary::default());
    assert_eq!(log(&service), before, "no fact on a retired track");
    assert_eq!(asserted(&service, &hash), vec![]);
    assert!(
        !service.music_dir.join("cover-art").exists(),
        "no orphan file"
    );
    assert_eq!(store_names(&service), Vec::<String>::new());
}

#[test]
fn an_heir_with_art_of_its_own_is_stated_once_and_never_retracted() {
    let (service, _meta, _acid) = make_empty_service();
    let lost = old_cover(&service, "lost", ART);
    let old = state(
        &service,
        "sha256:1a",
        None,
        vec![title(), MusicValue::CoverArtPath(lost)],
    );
    let heir = merge_into_heir(&service, &old, "sha256:1b");
    write_blob(&service, "blobs/1b/1b.flac", Some(ART_B));
    set_blob(&service, "sha256:1b", "blobs/1b/1b.flac");

    let (summary, migration, _) = service.state_covers_at_start(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.extracted = 1));
    assert_eq!(migration, migration_of(|m| m.already_done = 1));
    assert_eq!(asserted(&service, &heir), vec![image_hash(ART_B)]);
    assert_eq!(
        cover_facts_of(&service, &heir, stainless_facts::Operation::Retract),
        vec![]
    );
}

fn candidate() -> MigrationCandidate {
    MigrationCandidate {
        hash: ContentHash::new("sha256:dc"),
        blob: PathBuf::new(),
        own_path: None,
        inherited_path: None,
        inherited: None,
        stated: false,
    }
}

#[test]
fn the_decision_for_a_track_that_has_nothing_to_migrate() {
    let (service, _meta, _acid) = make_empty_service();
    let decide = |c: &MigrationCandidate, known| service.decide_cover_migration(c, known);

    let stated = MigrationCandidate {
        stated: true,
        ..candidate()
    };
    assert_eq!(decide(&stated, true), MigrationOutcome::AlreadyDone);
    assert_eq!(decide(&candidate(), true), MigrationOutcome::Nothing);
    // Without the lineage an heir cannot be told: it waits.
    let heir = MigrationCandidate {
        inherited_path: Some("cover-art/x.jpg".into()),
        ..candidate()
    };
    assert_eq!(decide(&heir, false), MigrationOutcome::Deferred);
    // ... but a track with no inheritance at all is nothing, known or not.
    assert_eq!(decide(&candidate(), false), MigrationOutcome::Nothing);
}

#[test]
fn the_decision_for_an_own_cover_that_is_gone_reads_only_gone_as_gone() {
    let (service, _meta, _acid) = make_empty_service();
    std::fs::create_dir_all(service.music_dir.join("cover-art/dir.jpg")).unwrap();
    old_cover(&service, "empty", b"");
    let own = |path: &str| MigrationCandidate {
        own_path: Some(path.into()),
        ..candidate()
    };
    let decide = |c: &MigrationCandidate| service.decide_cover_migration(c, true);

    // A directory is no file: never "gone", never overwritten.
    assert_eq!(decide(&own("cover-art/dir.jpg")), MigrationOutcome::Failed);
    assert!(service.music_dir.join("cover-art/dir.jpg").is_dir());
    // Gone (empty or missing) with no blob: nothing to take it from, nothing to retry.
    assert_eq!(decide(&own("cover-art/empty.jpg")), MigrationOutcome::NoArt);
    assert_eq!(decide(&own("cover-art/never.jpg")), MigrationOutcome::NoArt);
    // A path outside cover-art/ is never read.
    assert_eq!(decide(&own("secret.jpg")), MigrationOutcome::Failed);
    assert_eq!(decide(&own("cover-art/../x.jpg")), MigrationOutcome::Failed);
}

#[test]
fn the_decision_for_an_heir_goes_by_the_store_then_by_the_inherited_file() {
    let (service, _meta, _acid) = make_empty_service();
    let kept = old_cover(&service, "kept", ART);
    let decide = |c: &MigrationCandidate| service.decide_cover_migration(c, true);
    let heir = |hash: Option<cover_store::CoverHash>, path: Option<&str>| MigrationCandidate {
        inherited: hash,
        inherited_path: path.map(Into::into),
        ..candidate()
    };
    let heir_of = |hash| MigrationOutcome::State(hash, MigrationKind::Heir);

    // The hash is stated and the store holds the image: that hash.
    let stored = service.cover_store().put(ART_B).unwrap().hash;
    assert_eq!(
        decide(&heir(Some(stored.clone()), None)),
        heir_of(stored.clone())
    );
    // The store does not hold it: the bytes of the inherited path, hashed.
    let missing = image_hash(b"\xFF\xD8\xFF\xE0 not in the store");
    assert_eq!(
        decide(&heir(Some(missing.clone()), Some(kept.as_str()))),
        heir_of(image_hash(ART))
    );
    // ... and without a file there is nothing: no art.
    assert_eq!(
        decide(&heir(Some(missing), Some("cover-art/gone.jpg"))),
        MigrationOutcome::NoArt
    );
    assert_eq!(
        decide(&heir(None, Some("cover-art/gone.jpg"))),
        MigrationOutcome::NoArt
    );
    // A path outside cover-art/ is a failure, as for an own cover.
    assert_eq!(
        decide(&heir(None, Some("secret.jpg"))),
        MigrationOutcome::Failed
    );
}

#[test]
fn the_summary_names_what_a_next_start_tries_again() {
    let m = migration_of(|m| {
        m.failed = 2;
        m.deferred = 3;
        m.no_art = 5;
        m.unknown_kind = 7;
    });
    assert_eq!(
        m.unmigrated(),
        5,
        "failed and deferred, not the final states"
    );
}

#[test]
fn a_blob_less_track_whose_cover_file_is_gone_is_no_art_not_a_failure() {
    let (service, _meta, _acid) = make_empty_service();
    state(
        &service,
        "sha256:b4",
        None,
        vec![MusicValue::CoverArtPath("cover-art/b4.jpg".to_owned())],
    );

    let summary = migrate(&service);

    assert_eq!(summary, migration_of(|m| m.no_art = 1));
    assert_eq!(summary.unmigrated(), 0);
}

#[test]
fn a_second_run_appends_nothing_for_an_image_of_no_cover_kind() {
    let (service, _meta, _acid) = make_empty_service();
    let bmp = old_cover(&service, "bmp2", BMP);
    state(
        &service,
        "sha256:95",
        None,
        vec![MusicValue::CoverArtPath(bmp)],
    );
    let first = migrate(&service);
    let after_first = log(&service);

    let second = migrate(&service);

    assert_eq!(first, migration_of(|m| m.unknown_kind = 1));
    assert_eq!(second, first, "reported again, written never");
    assert_eq!(log(&service), after_first);
    assert_eq!(store_names(&service), Vec::<String>::new());
}

#[test]
fn the_file_repair_refuses_a_picture_of_no_cover_kind() {
    let (service, _meta, _acid) = make_empty_service();
    write_blob(&service, "blobs/96/96.flac", Some(BMP));
    index_track(
        &service,
        "sha256:96",
        "blobs/96/96.flac",
        Some("cover-art/96.jpg"),
    );

    let summary = service.heal_covers_with(&service.acid_client);

    assert_eq!(summary, summary_of(|s| s.unknown_kind = 1));
    assert!(!service.music_dir.join("cover-art/96.jpg").exists());
}

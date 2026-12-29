//! Tests of the duplicate scan and merge (ADR-013), against an in-process ACID server.

use super::dedup::{carry_rule, live_facts, same_member, CarryRule, LiveFact};
use super::tests::{
    identity_facts_in_acid, make_empty_service, make_service_with_playlists_dir, replaces_targets,
    retire, run_backfill, test_sources, user_source, write_test_flac, FIXTURE_S16_L8,
    FIXTURE_S16_L8_TAGS,
};
use super::*;
use crate::ipc::{
    ArchiveEmptyReport, ArchiveListing, ConfirmationReason, DedupApplyReport, DedupDisposition,
    DedupGroup, IdentityBackfillStatus, MergeRefusal,
};
use chrono::{DateTime, TimeZone, Utc};
use library_projection::dedup::{build_group, ScanTrack};
use music_facts::{
    Album, Bpm, CueKind, DurationSeconds, FactSource, Key, MusicValue, OpenMusicValue, StartReason,
    StopReason, Title,
};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::Path;

type Facts = Vec<(MusicValue, FactSource)>;

fn day(d: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, d, 0, 0, 0).unwrap()
}

fn audio(n: u8) -> MusicValue {
    MusicValue::AudioHash(music_primitives::AudioHash::from_sha256_v1([n; 32]))
}

fn pcm(n: u8) -> MusicValue {
    MusicValue::PcmHash(music_primitives::PcmHash::from_sha256_v1([n; 32]))
}

/// The source of a client that ingests (and resyncs) what it downloads.
fn client_source() -> FactSource {
    FactSource::new("test-client", "test", "Client")
}

/// A client-source fact, as an ingest with a writer writes it.
fn src(v: MusicValue) -> (MusicValue, FactSource) {
    (v, client_source())
}

fn usr(v: MusicValue) -> (MusicValue, FactSource) {
    (v, user_source())
}

fn album(name: &str) -> MusicValue {
    MusicValue::Album(Album::new(name))
}

fn title(t: &str) -> MusicValue {
    MusicValue::Title(Title::new(t))
}

fn bpm(v: f32) -> MusicValue {
    MusicValue::Bpm(Bpm::from_f32(v).unwrap())
}

fn hash(name: &str) -> ContentHash {
    ContentHash::new(format!("sha256:{name}"))
}

/// The facts of a track from one purchase: identity, item id and when it was added.
fn base(audio_n: u8, item: Option<&str>, added_day: u32) -> Facts {
    let mut f = vec![
        src(audio(audio_n)),
        src(MusicValue::AddedAt(day(added_day))),
    ];
    if let Some(item) = item {
        f.push(src(MusicValue::ItemId(item.into())));
    }
    f
}

/// Write `facts` for `name` to ACID and project them. A short sleep keeps the ACID
/// fact timestamps of consecutive writes strictly ordered.
fn write(service: &LibraryService, h: &ContentHash, facts: Facts) {
    std::thread::sleep(std::time::Duration::from_millis(3));
    service.acid_client.write_music_facts(h, &facts).unwrap();
    service.catch_up().unwrap();
}

/// The source of a service that writes its own fact kinds.
fn service_source() -> FactSource {
    FactSource::new("mdma-recordings", "1.0.0", "Unknown")
}

/// Write a fact of a kind this build does not know, `{"t": tag, "v": value}`, as
/// `service_source()`.
fn write_unknown(service: &LibraryService, h: &ContentHash, tag: &str, value: serde_json::Value) {
    std::thread::sleep(std::time::Duration::from_millis(3));
    service
        .acid_client
        .write_facts(
            h.as_str(),
            &[acid_client::FactEntry {
                value_json: serde_json::json!({"t": tag, "v": value}).to_string(),
                source_json: serde_json::to_string(&service_source()).unwrap(),
            }],
        )
        .unwrap();
    service.catch_up().unwrap();
}

/// The unknown facts of `h` that are live in ACID, as `(tag, value)`.
fn unknown_in_acid(service: &LibraryService, h: &ContentHash) -> Vec<(String, serde_json::Value)> {
    let lines = service.acid_client.read_entity(h.as_str()).unwrap();
    super::dedup::live_unknown_facts(&lines)
        .into_iter()
        .map(|u| (u.value.t, u.value.v))
        .collect()
}

fn seed(service: &LibraryService, name: &str, facts: Facts) -> ContentHash {
    let h = hash(name);
    write(service, &h, facts);
    h
}

fn blob_file(service: &LibraryService, h: &ContentHash) -> std::path::PathBuf {
    service
        .music_dir
        .join(blob_path_for(h.as_str(), Path::new("x.flac")).unwrap())
}

/// A track that has a blob on disk: FilePath fact plus the file itself.
fn seed_with_blob(service: &LibraryService, name: &str, mut facts: Facts) -> ContentHash {
    facts.push(src(MusicValue::FilePath("x.flac".into())));
    let h = seed(service, name, facts);
    let blob = blob_file(service, &h);
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, name.as_bytes()).unwrap();
    h
}

fn scan(service: &LibraryService) -> Vec<DedupGroup> {
    match service.handle_request(LibraryRequest::DedupScan { apply: false }) {
        LibraryResponse::DedupScan(r) => {
            assert!(r.applied.is_none());
            r.groups
        }
        other => panic!("expected DedupScan, got {other:?}"),
    }
}

fn apply(service: &LibraryService) -> (DedupApplyReport, Vec<DedupGroup>) {
    match service.handle_request(LibraryRequest::DedupScan { apply: true }) {
        LibraryResponse::DedupScan(r) => (r.applied.expect("apply report"), r.groups),
        other => panic!("expected DedupScan, got {other:?}"),
    }
}

fn hashes(group: &DedupGroup) -> Vec<String> {
    group
        .members
        .iter()
        .map(|m| m.hash.as_str().to_owned())
        .collect()
}

fn gone(service: &LibraryService, h: &ContentHash) -> bool {
    matches!(
        service.get_track(h),
        Err(ProtocolError::TrackNotFound { .. })
    )
}

fn asserted_in_acid(service: &LibraryService, h: &ContentHash) -> Vec<(MusicValue, FactSource)> {
    let lines = service.acid_client.read_entity(h.as_str()).unwrap();
    live_facts(&lines)
        .into_iter()
        .map(|f| (f.value, f.source))
        .collect()
}

fn count_in_acid(service: &LibraryService, h: &ContentHash, v: &MusicValue) -> usize {
    asserted_in_acid(service, h)
        .iter()
        .filter(|(x, _)| x == v)
        .count()
}

// ---------------------------------------------------------------------------
// Scan
// ---------------------------------------------------------------------------

#[test]
fn scan_groups_tracks_with_equal_audio_hash_newest_first() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "aaa", base(1, Some("p1"), 1));
    let b = seed(&service, "bbb", base(1, Some("p1"), 2));
    seed(&service, "ccc", base(2, Some("p1"), 3));

    let groups = scan(&service);

    assert_eq!(groups.len(), 1);
    assert_eq!(hashes(&groups[0]), vec![b.to_string(), a.to_string()]);
    assert_eq!(groups[0].winner, b);
    assert_eq!(groups[0].disposition, DedupDisposition::Automatic);
    assert_eq!(groups[0].members[0].item_id.as_deref(), Some("p1"));
    assert_eq!(groups[0].members[1].added, Some(day(1).to_rfc3339()));
}

#[test]
fn scan_needs_confirmation_for_other_item_ids_no_item_id_and_soft_deleted() {
    let (service, _d, _acid) = make_empty_service();
    // 1: two purchases
    seed(&service, "a1", base(1, Some("p1"), 1));
    seed(&service, "a2", base(1, Some("p2"), 2));
    // 2: no member has an item id (ADR-013 2026-12-07: one without is no reason)
    seed(&service, "b1", base(2, None, 1));
    seed(&service, "b2", base(2, None, 2));
    // 3: one purchase, but one copy is soft-deleted
    seed(&service, "c1", base(3, Some("p1"), 1));
    let mut deleted = base(3, Some("p1"), 2);
    deleted.push(usr(MusicValue::Deleted { timestamp: day(5) }));
    seed(&service, "c2", deleted);

    let groups = scan(&service);

    assert_eq!(groups.len(), 3);
    let reasons = |winner: &str| match &groups
        .iter()
        .find(|g| g.winner == hash(winner))
        .unwrap()
        .disposition
    {
        DedupDisposition::NeedsConfirmation { reasons } => reasons.clone(),
        DedupDisposition::Automatic => panic!("{winner} must need confirmation"),
    };
    assert_eq!(reasons("a2"), vec![ConfirmationReason::DifferentItemIds]);
    assert_eq!(reasons("b2"), vec![ConfirmationReason::NoItemId]);
    assert_eq!(reasons("c2"), vec![ConfirmationReason::SoftDeleted]);
    assert!(groups.iter().all(|g| !g.is_automatic()));
}

/// The scan a person reads says what each copy is used for: its plays, its marks and the
/// playlists that name it, as the projection folds them (the one fold).
#[test]
fn scan_says_the_plays_marks_and_playlists_of_each_copy() {
    let (service, metadata, _acid) = make_service_with_playlists_dir();
    let old = seed(&service, "old", base(1, Some("p1"), 1));
    let mut new_facts = base(1, Some("p1"), 2);
    new_facts.push(src(MusicValue::Format(music_facts::MusicFormat::Flac)));
    let new = seed(&service, "new", new_facts);
    write(
        &service,
        &old,
        vec![
            src(MusicValue::TrackStarted(StartReason::OnRequest)),
            src(MusicValue::TrackStopped(StopReason::OnSkip)),
            usr(music_facts::Mark::Default.fact_value(day(3))),
        ],
    );
    let playlists = metadata.path().join("playlists");
    std::fs::write(playlists.join("a.plist"), format!("{old}\n{old}\n")).unwrap();
    std::fs::write(playlists.join("b.plist"), format!("{old}\n{new}\n")).unwrap();
    service.refresh_lineage().unwrap();

    let groups = scan(&service);

    let usage = |h: &ContentHash| {
        groups[0]
            .members
            .iter()
            .find(|m| m.hash == *h)
            .and_then(|m| m.usage.clone())
            .expect("usage")
    };
    assert_eq!(
        usage(&old),
        crate::ipc::DedupUsage {
            plays: 1,
            marks: vec![music_facts::Mark::Default],
            playlists: 2,
        }
    );
    assert_eq!(
        usage(&new),
        crate::ipc::DedupUsage {
            plays: 0,
            marks: vec![],
            playlists: 1,
        }
    );
    assert_eq!(
        groups[0].members[0].format,
        Some(crate::ipc::FileFormat::Known(
            music_facts::MusicFormat::Flac
        ))
    );
}

#[test]
fn scan_lists_automatic_groups_first() {
    let (service, _d, _acid) = make_empty_service();
    seed(&service, "a1", base(1, Some("p1"), 1));
    seed(&service, "a2", base(1, Some("p2"), 2));
    seed(&service, "z1", base(2, Some("p9"), 1));
    seed(&service, "z2", base(2, Some("p9"), 2));

    let groups = scan(&service);

    assert_eq!(groups.len(), 2);
    assert!(groups[0].is_automatic(), "{groups:?}");
    assert!(!groups[1].is_automatic());
}

#[test]
fn scan_connects_groups_through_audio_and_pcm_hash() {
    let (service, _d, _acid) = make_empty_service();
    seed(&service, "a", base(1, Some("p1"), 1));
    let mut b = base(1, Some("p1"), 2);
    b.push(src(pcm(7)));
    seed(&service, "b", b);
    // Different AudioHash, but the same PcmHash as b: still one group.
    let mut c = base(2, Some("p1"), 3);
    c.push(src(pcm(7)));
    seed(&service, "c", c);

    let groups = scan(&service);

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].members.len(), 3);
}

#[test]
fn audio_hash_and_pcm_hash_with_the_same_digest_are_not_equal() {
    let (service, _d, _acid) = make_empty_service();
    seed(
        &service,
        "a",
        vec![src(audio(4)), src(MusicValue::AddedAt(day(1)))],
    );
    seed(
        &service,
        "b",
        vec![src(pcm(4)), src(MusicValue::AddedAt(day(1)))],
    );
    assert!(scan(&service).is_empty());
}

#[test]
fn winner_is_latest_added_at_and_ties_go_to_the_lowest_hash() {
    let (service, _d, _acid) = make_empty_service();
    seed(&service, "bbb", base(1, Some("p1"), 5));
    seed(&service, "aaa", base(1, Some("p1"), 5));
    seed(&service, "zzz", base(1, Some("p1"), 2));

    let groups = scan(&service);

    assert_eq!(groups[0].winner, hash("aaa"));
}

// ---------------------------------------------------------------------------
// Merge: fact rules
// ---------------------------------------------------------------------------

#[test]
fn winner_keeps_its_newest_tags() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![src(album("Part III & IV"))]].concat(),
    );
    let new = seed(
        &service,
        "new",
        [base(1, Some("p1"), 2), vec![src(album("Part 3 & 4"))]].concat(),
    );

    let (report, left) = apply(&service);

    assert_eq!((report.merged, report.errors.len()), (1, 0), "{report:?}");
    assert!(left.is_empty());
    assert_eq!(
        service.get_track(&new).unwrap().album.as_deref(),
        Some("Part 3 & 4")
    );
    assert!(gone(&service, &old));
}

#[test]
fn user_facts_that_exist_only_on_the_loser_are_carried() {
    let (service, _d, _acid) = make_empty_service();
    let grid = MusicValue::BeatGrid(music_facts::BeatGrid::new(
        120,
        Bpm::from_f32(128.0).unwrap(),
        4,
    ));
    seed(
        &service,
        "old",
        [
            base(1, Some("p1"), 1),
            vec![
                usr(bpm(128.0)),
                usr(MusicValue::Key(Key::from_traditional("A Minor").unwrap())),
                usr(grid),
            ],
        ]
        .concat(),
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));

    apply(&service);

    let t = service.get_track(&new).unwrap();
    assert_eq!(t.bpm.map(|b| b.as_f32()), Some(128.0));
    assert!(t.key.is_some());
    assert_eq!(t.beat_grid.map(|g| g.first_beat_ms), Some(120));
    // The carried facts keep their user origin (a source retract must not touch them).
    let carried = asserted_in_acid(&service, &new);
    let bpm_fact = carried.iter().find(|(v, _)| *v == bpm(128.0)).unwrap();
    assert_eq!(bpm_fact.1, user_source());
}

#[test]
fn a_newer_user_fact_beats_the_winners_older_source_fact() {
    let (service, _d, _acid) = make_empty_service();
    let new = seed(
        &service,
        "new",
        [base(1, Some("p1"), 2), vec![src(bpm(120.0))]].concat(),
    );
    // Written later than the winner's own Bpm, although the copy is older.
    seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![usr(bpm(128.0))]].concat(),
    );

    apply(&service);

    assert_eq!(
        service.get_track(&new).unwrap().bpm.map(|b| b.as_f32()),
        Some(128.0)
    );
}

#[test]
fn an_older_loser_fact_does_not_override_the_winners_newer_one() {
    let (service, _d, _acid) = make_empty_service();
    seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![usr(bpm(128.0))]].concat(),
    );
    let new = seed(
        &service,
        "new",
        [base(1, Some("p1"), 2), vec![src(bpm(120.0))]].concat(),
    );

    apply(&service);

    assert_eq!(
        service.get_track(&new).unwrap().bpm.map(|b| b.as_f32()),
        Some(120.0)
    );
    assert_eq!(count_in_acid(&service, &new, &bpm(128.0)), 0);
}

#[test]
fn bookmarks_are_the_same_member_when_they_carry_the_same_mark() {
    let bm = |scope: Option<&str>, d| MusicValue::Bookmarked {
        scope: scope.map(str::to_owned),
        timestamp: day(d),
    };
    assert!(same_member(&bm(Some("Banger"), 1), &bm(Some("banger"), 2)));
    assert!(same_member(&bm(None, 1), &bm(Some("liked"), 2)));
    assert!(!same_member(&bm(None, 1), &bm(Some("banger"), 1)));
    // Legacy scopes compare by raw text.
    assert!(same_member(&bm(Some(""), 1), &bm(Some(""), 2)));
    assert!(!same_member(&bm(Some(""), 1), &bm(Some("  "), 1)));
}

#[test]
fn live_facts_retract_cancels_every_equal_value_of_the_same_source_only() {
    let h = hash("live_facts_retract");
    let line = |source: FactSource, op| {
        serde_json::to_string(&stainless_facts::Fact::new(
            h.clone(),
            album("X"),
            day(1),
            source,
            op,
        ))
        .unwrap()
    };
    // s1 and s3 are two versions of one source, s2 is another source.
    let s1 = FactSource::new("tool-1", "0.1.0", "Unknown");
    let s2 = FactSource::new("tool-2", "1.0.0", "Unknown");
    let s3 = FactSource::new("tool-1", "9.9.9", "Unknown");
    let other = serde_json::to_string(&stainless_facts::Fact::new(
        h.clone(),
        album("Y"),
        day(1),
        s1.clone(),
        stainless_facts::Operation::Assert,
    ))
    .unwrap();

    let lines = vec![
        line(s1.clone(), stainless_facts::Operation::Assert),
        line(s1.clone(), stainless_facts::Operation::Assert),
        line(s2.clone(), stainless_facts::Operation::Assert),
        other,
        line(s3, stainless_facts::Operation::Retract),
    ];
    let live: Vec<(MusicValue, FactSource)> = live_facts(&lines)
        .into_iter()
        .map(|l| (l.value, l.source))
        .collect();
    // Both tool-1 assertions of X are gone; tool-2's X and tool-1's Y stay.
    assert_eq!(live, vec![(album("X"), s2), (album("Y"), s1)]);
}

#[test]
fn multi_valued_facts_are_united_without_duplicates() {
    let (service, _d, _acid) = make_empty_service();
    let cue = |ms| MusicValue::MemoryCue {
        position_ms: ms,
        kind: CueKind::Hot,
        label: None,
        index: None,
    };
    seed(
        &service,
        "old",
        [
            base(1, Some("p1"), 1),
            vec![
                src(MusicValue::StyleDescriptor("Deep".into())),
                src(MusicValue::StyleDescriptor("Dub".into())),
                usr(cue(1000)),
                usr(cue(2000)),
            ],
        ]
        .concat(),
    );
    let new = seed(
        &service,
        "new",
        [
            base(1, Some("p1"), 2),
            vec![
                src(MusicValue::StyleDescriptor("Deep".into())),
                usr(cue(1000)),
            ],
        ]
        .concat(),
    );

    apply(&service);

    let tracks = service.tracks.lock().unwrap();
    let t = tracks.iter().find(|t| t.content_hash == new).unwrap();
    let mut styles = t.styles.clone();
    styles.sort();
    assert_eq!(styles, vec!["Deep".to_string(), "Dub".to_string()]);
    let mut cues: Vec<u32> = t.memory_cues.iter().map(|c| c.position_ms).collect();
    cues.sort();
    assert_eq!(cues, vec![1000, 2000]);
}

/// A user cue's beat indexes the grid of the copy it was set on (ADR-059 §3): it is not carried
/// to a survivor with another grid, and the survivor's own cue keeps its slot (#242 translates).
#[test]
fn a_user_cue_of_the_loser_is_not_carried_to_a_survivor_with_another_grid() {
    let (service, _d, _acid) = make_empty_service();
    let grid = |first_beat_ms| {
        MusicValue::BeatGrid(music_facts::BeatGrid::new(
            first_beat_ms,
            music_facts::Bpm::from_u32(120).unwrap(),
            4,
        ))
    };
    let cue_a = |beat| MusicValue::CueOnBeat {
        beat,
        kind: CueKind::Hot,
        label: None,
        index: Some(0),
        loop_beats: None,
        offset_ms: 0,
        loop_end_offset_ms: 0,
    };
    seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![usr(grid(100)), usr(cue_a(4))]].concat(),
    );
    let new = seed(
        &service,
        "new",
        [base(1, Some("p1"), 2), vec![usr(grid(300)), usr(cue_a(2))]].concat(),
    );

    apply(&service);

    let tracks = service.tracks.lock().unwrap();
    let t = tracks.iter().find(|t| t.content_hash == new).unwrap();
    // Beat 2 of the survivor's grid (300 + 2 * 500 ms): its own cue, not the loser's beat 4.
    assert_eq!(
        t.shown_cues()
            .iter()
            .map(|c| c.position_ms)
            .collect::<Vec<_>>(),
        vec![1_300]
    );
    assert_eq!(
        count_in_acid(&service, &new, &cue_a(4)),
        0,
        "the loser's cue was not written to the survivor"
    );
}

/// The user's phrase starts are beats of the loser's grid, as its cues are (#305): a merge does
/// not carry them to the survivor.
#[test]
fn the_losers_phrase_starts_are_not_carried_to_the_survivor() {
    let (service, _d, _acid) = make_empty_service();
    let sections =
        MusicValue::Sections(serde_json::from_str(r#"[{"beat":272,"kind":"drop"}]"#).unwrap());
    seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![usr(sections.clone())]].concat(),
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));

    apply(&service);

    let tracks = service.tracks.lock().unwrap();
    let t = tracks.iter().find(|t| t.content_hash == new).unwrap();
    assert!(t.sections.is_none(), "{:?}", t.sections);
    assert_eq!(count_in_acid(&service, &new, &sections), 0);
}

#[test]
fn file_derived_facts_are_never_copied_from_the_loser() {
    let (service, _d, _acid) = make_empty_service();
    let dur = |s| MusicValue::DurationSeconds(DurationSeconds::new(s));
    let new = seed(
        &service,
        "new",
        [base(1, Some("p1"), 2), vec![src(dur(199))]].concat(),
    );
    // Written after the winner's own duration, so "latest wins" would take all of
    // these from the loser if file-derived facts were not exempt.
    seed(
        &service,
        "old",
        [
            base(1, Some("p1"), 1),
            vec![
                src(dur(200)),
                src(MusicValue::FilePath("old.flac".into())),
                src(MusicValue::EncoderSoftware("newer encoder".into())),
            ],
        ]
        .concat(),
    );

    apply(&service);

    let facts = asserted_in_acid(&service, &new);
    assert_eq!(
        facts
            .iter()
            .filter(|(v, _)| matches!(
                v,
                MusicValue::DurationSeconds(_)
                    | MusicValue::FilePath(_)
                    | MusicValue::EncoderSoftware(_)
            ))
            .count(),
        1,
        "only the winner's own duration: {facts:?}"
    );
    assert_eq!(count_in_acid(&service, &new, &dur(199)), 1);
}

#[test]
fn the_latest_value_across_a_group_of_three_wins() {
    let (service, _d, _acid) = make_empty_service();
    let w = seed(
        &service,
        "w",
        [base(1, Some("p1"), 3), vec![src(album("A"))]].concat(),
    );
    seed(
        &service,
        "l1",
        [base(1, Some("p1"), 1), vec![src(album("B"))]].concat(),
    );
    // The newest assertion of the whole group sits on the last loser.
    seed(
        &service,
        "l2",
        [base(1, Some("p1"), 2), vec![src(album("C"))]].concat(),
    );

    let (report, _) = apply(&service);

    assert_eq!(report.merged, 2, "{report:?}");
    assert_eq!(service.get_track(&w).unwrap().album.as_deref(), Some("C"));
    assert_eq!(service.tracks_count(), 1);
}

#[test]
fn the_winner_gets_the_latest_added_at_of_a_confirmed_group() {
    let (service, _d, _acid) = make_empty_service();
    let w = seed(&service, "w", base(1, Some("p1"), 1));
    let l = seed(&service, "l", base(1, Some("p9"), 9));

    // The user picks the older copy as winner.
    let resp = service.handle_request(LibraryRequest::DedupMerge {
        winner: w.clone(),
        losers: vec![l],
    });

    assert!(matches!(resp, LibraryResponse::DedupMerged(_)), "{resp:?}");
    assert_eq!(
        service.get_track(&w).unwrap().added,
        Some(day(9).to_rfc3339())
    );
}

// ---------------------------------------------------------------------------
// Merge: Replaces, playlists, idempotence
// ---------------------------------------------------------------------------

#[test]
fn winner_replaces_the_loser_and_what_the_loser_replaced() {
    let (service, _d, _acid) = make_empty_service();
    let ancient = hash("ancient");
    let old = seed(
        &service,
        "old",
        [
            base(1, Some("p1"), 1),
            vec![usr(MusicValue::Replaces(ancient.clone()))],
        ]
        .concat(),
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));

    apply(&service);

    let mut targets = replaces_targets(&service, &new);
    targets.sort();
    let mut want = vec![old.to_string(), ancient.to_string()];
    want.sort();
    assert_eq!(targets, want, "each exactly once");
    // The loser itself is asserted by the dedup tool; the inherited link keeps its source.
    let facts = asserted_in_acid(&service, &new);
    let source_of = |h: &ContentHash| {
        facts
            .iter()
            .find(|(v, _)| *v == MusicValue::Replaces(h.clone()))
            .unwrap()
            .1
            .clone()
    };
    assert_eq!(source_of(&old).tool, "mdma-dedup");
    assert_eq!(source_of(&ancient), user_source());
    assert!(gone(&service, &old), "the loser no longer resolves");
}

#[test]
fn playlists_are_rewritten_from_the_loser_to_the_winner() {
    let (service, metadata, _acid) = make_service_with_playlists_dir();
    let old = seed(&service, "old", base(1, Some("p1"), 1));
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    let plist = metadata.path().join("playlists").join("set.plist");
    std::fs::write(&plist, format!("{}  Artist - Song\n", old.as_str())).unwrap();

    apply(&service);

    assert_eq!(
        std::fs::read_to_string(plist).unwrap(),
        format!("{}  Artist - Song\n", new.as_str())
    );
}

#[test]
fn a_binned_playlist_is_left_alone_by_the_sweep_and_repaired_when_restored() {
    // ADR-033 §4: the sweep never sees `.bin/`; the on-read repair fixes the
    // hash that was merged away meanwhile.
    let (service, metadata, _acid) = make_service_with_playlists_dir();
    let old = seed(&service, "old", base(1, Some("p1"), 1));
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    let plist = metadata.path().join("playlists").join("set.plist");
    let text = format!("{}  Artist - Song\n", old.as_str());
    std::fs::write(&plist, &text).unwrap();
    let name = PlaylistName::new("set").unwrap();

    let response = service.handle_request(LibraryRequest::PlaylistRemove { name: name.clone() });
    assert!(matches!(response, LibraryResponse::Pong), "{response:?}");
    apply(&service);

    let binned: Vec<_> = std::fs::read_dir(metadata.path().join("playlists").join(".bin"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(binned.len(), 1);
    assert_eq!(std::fs::read_to_string(&binned[0]).unwrap(), text);

    let id = match service.handle_request(LibraryRequest::BinList) {
        LibraryResponse::BinEntries(entries) => entries[0].id.clone(),
        other => panic!("expected BinEntries, got {other:?}"),
    };
    let response = service.handle_request(LibraryRequest::PlaylistRestore { id, as_name: None });
    assert!(
        matches!(response, LibraryResponse::PlaylistRestored { .. }),
        "{response:?}"
    );
    let response = service.handle_request(LibraryRequest::PlaylistGet { name });
    assert!(
        matches!(&response, LibraryResponse::PlaylistContent(c)
            if *c == format!("{}  Artist - Song\n", track_formatter::short_hash(&new))),
        "{response:?}"
    );
}

#[test]
fn a_rerun_after_a_crash_before_the_retire_completes_without_duplicating_facts() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![usr(bpm(128.0))]].concat(),
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    // Step 2 of the merge (carry + Replaces) is durable; the crash comes before step 3.
    let carry = service
        .plan_group_carry(&new, std::slice::from_ref(&old))
        .unwrap();
    let gate = service.retire_gate.lock().unwrap();
    service
        .write_merge_facts(
            &service.acid_client,
            &gate,
            &new,
            &old,
            vec![],
            &test_sources().dedup,
            carry,
        )
        .unwrap();
    drop(gate);
    // The loser is retired now: no group any more, but an unfinished merge to find.
    assert_eq!(dedup_report(&service, false).unfinished.len(), 1);

    let (report, _) = apply(&service);

    // The crashed merge is an unfinished merge now: the apply finishes it.
    assert_eq!(
        (report.merged, report.finished, report.errors.len()),
        (0, 1, 0),
        "{report:?}"
    );
    assert_eq!(count_in_acid(&service, &new, &bpm(128.0)), 1);
    assert_eq!(
        count_in_acid(&service, &new, &MusicValue::Replaces(old.clone())),
        1
    );
    assert!(gone(&service, &old));
}

// ---------------------------------------------------------------------------
// Merge: play history follows Replaces
// ---------------------------------------------------------------------------

fn play_times(service: &LibraryService, h: &ContentHash) -> Vec<(bool, DateTime<Utc>)> {
    use stainless_facts::{Fact, Operation};
    service
        .acid_client
        .read_entity(h.as_str())
        .unwrap()
        .iter()
        .filter_map(|l| serde_json::from_str::<Fact<ContentHash, MusicValue, FactSource>>(l).ok())
        .filter(|f| f.operation() == Operation::Assert)
        .filter_map(|f| match f.value() {
            MusicValue::TrackStarted(_) => Some((true, *f.timestamp())),
            MusicValue::TrackStopped(_) => Some((false, *f.timestamp())),
            _ => None,
        })
        .collect()
}

fn played(service: &LibraryService, h: &ContentHash) -> (Option<String>, Option<String>) {
    let t = service.get_track(h).unwrap();
    (t.started, t.stopped)
}

#[test]
fn plays_recorded_on_the_loser_show_on_the_winner_with_their_original_time() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed(&service, "old", base(1, Some("p1"), 1));
    write(
        &service,
        &old,
        vec![
            src(MusicValue::TrackStarted(StartReason::OnRequest)),
            src(MusicValue::TrackStopped(StopReason::OnSkip)),
        ],
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    let times = play_times(&service, &old);
    let started = times.iter().find(|t| t.0).unwrap().1;
    let stopped = times.iter().find(|t| !t.0).unwrap().1;

    apply(&service);

    assert_eq!(
        played(&service, &new),
        (Some(started.to_rfc3339()), Some(stopped.to_rfc3339())),
        "the merge's own retractions must not count as plays"
    );
    // Not copied: the winner holds no play facts of its own.
    assert!(play_times(&service, &new).is_empty());
}

#[test]
fn the_latest_play_across_winner_and_loser_counts() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed(&service, "old", base(1, Some("p1"), 1));
    write(
        &service,
        &old,
        vec![src(MusicValue::TrackStarted(StartReason::OnRequest))],
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    write(
        &service,
        &new,
        vec![src(MusicValue::TrackStarted(StartReason::ByQueue))],
    );
    let own = play_times(&service, &new)[0].1;

    apply(&service);

    assert_eq!(played(&service, &new).0, Some(own.to_rfc3339()));
}

#[test]
fn track_replace_keeps_the_plays_of_the_replaced_track() {
    let (service, _d, _acid) = make_empty_service();
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let old_wav = inbox.join("Old Artist - Old Song.flac");
    write_test_flac(&old_wav, 5);
    let old = service.ingest_file_internal(&old_wav, None, &[]).unwrap();
    write(
        &service,
        &old,
        vec![usr(MusicValue::TrackStarted(StartReason::OnRequest))],
    );
    let started = play_times(&service, &old)[0].1;
    let new_wav = inbox.join("New Artist - New Song.flac");
    write_test_flac(&new_wav, 7);

    let resp = service.handle_request(LibraryRequest::TrackReplace {
        old_hash: old,
        new_file_path: new_wav.to_string_lossy().to_string(),
    });

    let LibraryResponse::TrackReplaced { new_hash, .. } = resp else {
        panic!("expected TrackReplaced, got {resp:?}");
    };
    assert_eq!(played(&service, &new_hash).0, Some(started.to_rfc3339()));
}

#[test]
fn plays_follow_the_replaces_chain_through_retired_intermediates() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "a", vec![src(MusicValue::Title(Title::new("A")))]);
    write(
        &service,
        &a,
        vec![src(MusicValue::TrackStarted(StartReason::OnRequest))],
    );
    let started = play_times(&service, &a)[0].1;
    // c replaces b which replaced a; b is gone, c inherited Replaces(a).
    let c = seed(
        &service,
        "c",
        vec![
            src(MusicValue::Title(Title::new("C"))),
            src(MusicValue::Replaces(hash("b"))),
            src(MusicValue::Replaces(a.clone())),
        ],
    );
    retire(&service, &a).unwrap();

    service.refresh_lineage().unwrap();

    assert_eq!(played(&service, &c).0, Some(started.to_rfc3339()));
}

#[test]
fn play_events_under_short_hashes_resolve_to_the_full_hash() {
    let (service, _d, _acid) = make_empty_service();
    let full = "ab".repeat(32);
    let track = seed(
        &service,
        &full,
        vec![src(MusicValue::Title(Title::new("T")))],
    );
    for key in [&full[..12], &full[..8]] {
        let short = ContentHash::new(key);
        write(
            &service,
            &short,
            vec![src(MusicValue::TrackStarted(StartReason::OnRequest))],
        );
    }

    service.refresh_lineage().unwrap();

    assert!(played(&service, &track).0.is_some());
}

// ---------------------------------------------------------------------------
// Merge: the loser's plays and marks survive (ADR-017 §3.9)
// ---------------------------------------------------------------------------

fn live_plays(service: &LibraryService, h: &ContentHash) -> usize {
    asserted_in_acid(service, h)
        .iter()
        .filter(|(v, _)| is_play_event(v))
        .count()
}

fn marked_hashes(service: &LibraryService, mark: Mark) -> Vec<String> {
    match service.handle_request(LibraryRequest::ListMarked {
        filter: MarkFilter::Only(mark),
    }) {
        LibraryResponse::Tracks(tracks) => tracks
            .iter()
            .map(|t| t.content_hash.as_str().to_owned())
            .collect(),
        other => panic!("expected Tracks, got {other:?}"),
    }
}

/// A loser with plays and a winner, merged: `(loser, winner)`.
fn merge_played_loser(service: &LibraryService) -> (ContentHash, ContentHash) {
    let old = seed(service, "old", base(1, Some("p1"), 1));
    write(
        service,
        &old,
        vec![
            src(MusicValue::TrackStarted(StartReason::OnRequest)),
            src(MusicValue::TrackStopped(StopReason::OnSkip)),
            src(MusicValue::TrackStarted(StartReason::ByQueue)),
        ],
    );
    let new = seed(service, "new", base(1, Some("p1"), 2));
    apply(service);
    (old, new)
}

#[test]
fn the_losers_play_facts_stay_live_after_a_merge() {
    let (service, _d, _acid) = make_empty_service();
    let (old, _new) = merge_played_loser(&service);

    assert_eq!(live_plays(&service, &old), 3);
}

#[test]
fn a_loser_kept_alive_by_its_plays_still_does_not_resolve_list_or_search() {
    let (service, _d, _acid) = make_empty_service();
    let (old, new) = merge_played_loser(&service);

    assert!(gone(&service, &old));
    let listed = |tracks: Vec<TrackInfo>| -> Vec<String> {
        tracks
            .iter()
            .map(|t| t.content_hash.as_str().to_owned())
            .collect()
    };
    assert_eq!(listed(service.list_tracks(None)), vec![new.to_string()]);
    assert_eq!(
        listed(service.search_tracks(&Default::default())),
        vec![new.to_string()]
    );
}

#[test]
fn the_winner_shows_the_losers_last_start_and_stop_after_a_merge() {
    let (service, _d, _acid) = make_empty_service();
    let (old, new) = merge_played_loser(&service);
    let times = play_times(&service, &old);
    let latest = |started: bool| {
        times
            .iter()
            .filter(|t| t.0 == started)
            .map(|t| t.1)
            .max()
            .unwrap()
            .to_rfc3339()
    };

    assert_eq!(
        played(&service, &new),
        (Some(latest(true)), Some(latest(false)))
    );
}

fn liked(d: u32) -> (MusicValue, FactSource) {
    usr(Mark::Default.fact_value(day(d)))
}

#[test]
fn a_losers_mark_shows_on_the_winner_and_marked_lists_it_once() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![liked(3)]].concat(),
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));

    apply(&service);

    assert!(gone(&service, &old));
    assert_eq!(
        marked_hashes(&service, Mark::Default),
        vec![new.to_string()]
    );
}

#[test]
fn a_mark_on_both_loser_and_winner_is_listed_once() {
    let (service, _d, _acid) = make_empty_service();
    seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![liked(3)]].concat(),
    );
    let new = seed(
        &service,
        "new",
        [base(1, Some("p1"), 2), vec![liked(4)]].concat(),
    );

    apply(&service);

    assert_eq!(
        marked_hashes(&service, Mark::Default),
        vec![new.to_string()]
    );
    let held = asserted_in_acid(&service, &new)
        .iter()
        .filter(|(v, _)| Mark::Default.matches(v))
        .count();
    assert_eq!(held, 1, "carried only when the winner lacks it");
}

/// Ingest an "old" file, give it `extra` facts, then replace it by a "new" file.
/// Returns `(old, new)`.
fn replace_with_facts(service: &LibraryService, extra: Facts) -> (ContentHash, ContentHash) {
    let (old, resp) = replace_response(service, extra, &[]);
    let LibraryResponse::TrackReplaced { new_hash, .. } = resp else {
        panic!("expected TrackReplaced, got {resp:?}");
    };
    (old, new_hash)
}

/// [`replace_with_facts`], also giving the old track the unknown facts `unknown`
/// (`(tag, value)`), and returning the response as it is.
fn replace_response(
    service: &LibraryService,
    extra: Facts,
    unknown: &[(&str, serde_json::Value)],
) -> (ContentHash, LibraryResponse) {
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let old_wav = inbox.join("Old Artist - Old Song.flac");
    write_test_flac(&old_wav, 5);
    let old = service.ingest_file_internal(&old_wav, None, &[]).unwrap();
    write(service, &old, extra);
    for (tag, value) in unknown {
        write_unknown(service, &old, tag, value.clone());
    }
    let new_wav = inbox.join("New Artist - New Song.flac");
    write_test_flac(&new_wav, 7);

    let resp = service.handle_request(LibraryRequest::TrackReplace {
        old_hash: old.clone(),
        new_file_path: new_wav.to_string_lossy().to_string(),
    });
    (old, resp)
}

#[test]
fn track_replace_keeps_the_marks_of_the_replaced_track() {
    let (service, _d, _acid) = make_empty_service();

    let (_old, new) = replace_with_facts(&service, vec![liked(3)]);

    assert_eq!(
        marked_hashes(&service, Mark::Default),
        vec![new.to_string()]
    );
}

#[test]
fn track_replace_carries_cues_item_id_and_user_scalars_like_a_dedup_merge() {
    let (service, _d, _acid) = make_empty_service();
    let cue = MusicValue::MemoryCue {
        position_ms: 1500,
        kind: CueKind::Hot,
        label: None,
        index: None,
    };

    let (_old, new) = replace_with_facts(
        &service,
        vec![
            usr(cue),
            src(MusicValue::ItemId("p9".into())),
            usr(MusicValue::Role(music_facts::TrackRole::Peak)),
        ],
    );

    let tracks = service.tracks.lock().unwrap();
    let t = tracks.iter().find(|t| t.content_hash == new).unwrap();
    assert_eq!(
        t.memory_cues
            .iter()
            .map(|c| c.position_ms)
            .collect::<Vec<_>>(),
        vec![1500]
    );
    assert_eq!(t.item_ids().collect::<Vec<_>>(), vec!["p9"]);
    assert_eq!(t.role, Some(music_facts::TrackRole::Peak));
}

#[test]
fn track_replace_keeps_the_new_files_tags_over_the_old_ones() {
    let (service, _d, _acid) = make_empty_service();

    let (_old, new) = replace_with_facts(&service, vec![]);

    let t = service.get_track(&new).unwrap();
    assert_eq!(t.title.as_deref(), Some("New Song"));
    // File-derived facts are never carried: they describe the new file only.
    let durations = asserted_in_acid(&service, &new)
        .iter()
        .filter(|(v, _)| matches!(v, MusicValue::DurationSeconds(_)))
        .count();
    assert_eq!(durations, 1);
}

// ---------------------------------------------------------------------------
// Merge: restart, unmark, re-ingest
// ---------------------------------------------------------------------------

#[test]
fn after_a_restart_the_loser_is_gone_and_the_winner_still_shows_its_plays() {
    let (service, _d, _acid, addrs) = super::tests::make_empty_service_with_addrs();
    let (old, new) = merge_played_loser(&service);
    let times = play_times(&service, &old);
    let latest = |started: bool| {
        times
            .iter()
            .filter(|t| t.0 == started)
            .map(|t| t.1)
            .max()
            .unwrap()
            .to_rfc3339()
    };

    let restarted = super::tests::restart_service(&addrs);
    restarted.refresh_lineage().unwrap();

    assert!(gone(&restarted, &old));
    let listed: Vec<String> = restarted
        .list_tracks(None)
        .iter()
        .map(|t| t.content_hash.to_string())
        .collect();
    assert_eq!(listed, vec![new.to_string()]);
    assert_eq!(
        played(&restarted, &new),
        (Some(latest(true)), Some(latest(false)))
    );
}

#[test]
fn unmarking_the_winner_after_a_carried_mark_retracts_it_once() {
    let (service, _d, _acid) = make_empty_service();
    seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![liked(3)]].concat(),
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    apply(&service);

    let resp = service.handle_request(LibraryRequest::UnmarkTrack {
        hash: new,
        mark: Mark::Default,
    });

    assert!(
        matches!(
            resp,
            LibraryResponse::TrackUnmarked(Unmark::Retracted { count }) if count.get() == 1
        ),
        "{resp:?}"
    );
    assert!(marked_hashes(&service, Mark::Default).is_empty());
}

#[test]
fn a_reingested_loser_resolves_with_its_own_plays_and_a_second_merge_adds_no_second_replaces() {
    let (service, _d, _acid) = make_empty_service();
    let (old, new) = merge_played_loser(&service);
    assert!(gone(&service, &old));

    // The same bytes arrive again: the loser's identity is back.
    seed(&service, "old", base(1, Some("p1"), 1));
    assert!(!gone(&service, &old));
    service.refresh_lineage().unwrap();
    assert!(played(&service, &old).0.is_some(), "its own plays");
    assert_eq!(live_plays(&service, &old), 3);

    let (report, _) = apply(&service);

    assert_eq!((report.merged, report.errors.len()), (1, 0), "{report:?}");
    assert_eq!(
        count_in_acid(&service, &new, &MusicValue::Replaces(old.clone())),
        1
    );
    assert!(gone(&service, &old));
}

// ---------------------------------------------------------------------------
// Blob and cover art removal
// ---------------------------------------------------------------------------

#[test]
fn the_loser_blob_is_removed_only_after_its_facts_are_retracted() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed_with_blob(&service, "old", base(1, Some("p1"), 1));
    let new = seed_with_blob(&service, "new", base(1, Some("p1"), 2));
    let (old_blob, new_blob) = (blob_file(&service, &old), blob_file(&service, &new));
    // Inside the retire the loser's facts are read but not yet retracted: not durable.
    let seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let probe: Box<dyn Fn() + Send + Sync> = {
        let (seen, old_blob) = (Arc::clone(&seen), old_blob.clone());
        Box::new(move || seen.store(old_blob.exists(), Ordering::SeqCst))
    };
    *service.retire_mid_hook.lock().unwrap() = Some(probe);

    let (report, _) = apply(&service);

    assert!(
        seen.load(Ordering::SeqCst),
        "blob was deleted before the retire"
    );
    assert_eq!(report.blobs_archived, 1, "{report:?}");
    assert!(!old_blob.exists());
    assert_eq!(
        std::fs::read(archived(&service, &old_blob)).unwrap(),
        b"old",
        "the loser's blob is moved, bytes intact"
    );
    assert!(new_blob.exists(), "the winner's blob is kept");
    assert!(!archived(&service, &new_blob).exists());
}

/// Where the archive keeps the file at `abs` (under `music_dir`).
fn archived(service: &LibraryService, abs: &Path) -> std::path::PathBuf {
    service
        .music_dir
        .join("archive")
        .join(abs.strip_prefix(&service.music_dir).unwrap())
}

#[test]
fn cover_files_of_merged_tracks_are_kept_whoever_holds_them() {
    let (service, _d, _acid) = make_empty_service();
    let art = |name: &str| {
        let rel = format!("cover-art/{name}.jpg");
        let abs = service.music_dir.join(&rel);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(&abs, b"jpg").unwrap();
        (rel, abs)
    };
    let (own_rel, own_abs) = art("own");
    let (shared_rel, shared_abs) = art("shared");
    seed(
        &service,
        "lone-old",
        [
            base(1, Some("p1"), 1),
            vec![src(MusicValue::CoverArtPath(own_rel))],
        ]
        .concat(),
    );
    // The winner has a cover of its own, and the loser's is its fallback.
    let (winner_rel, winner_abs) = art("winner");
    seed(
        &service,
        "lone-new",
        [
            base(1, Some("p1"), 2),
            vec![src(MusicValue::CoverArtPath(winner_rel))],
        ]
        .concat(),
    );
    seed(
        &service,
        "shared-old",
        [
            base(2, Some("p2"), 1),
            vec![src(MusicValue::CoverArtPath(shared_rel.clone()))],
        ]
        .concat(),
    );
    seed(&service, "shared-new", base(2, Some("p2"), 2));
    // A third, live track on the same image.
    seed(
        &service,
        "other",
        vec![
            src(MusicValue::CoverArtPath(shared_rel)),
            src(MusicValue::Title(Title::new("O"))),
        ],
    );

    apply(&service);

    // The covers are not archived: a merge says nothing about whether an image is unused.
    for abs in [&own_abs, &shared_abs, &winner_abs] {
        assert!(abs.exists(), "{abs:?} is kept");
        assert!(!archived(&service, abs).exists());
    }
}

fn archive_listing(service: &LibraryService) -> ArchiveListing {
    match service.handle_request(LibraryRequest::ArchiveList) {
        LibraryResponse::ArchiveListing(l) => l,
        other => panic!("expected ArchiveListing, got {other:?}"),
    }
}

fn empty_archive(service: &LibraryService) -> ArchiveEmptyReport {
    empty_archive_up_to(service, None)
}

fn empty_archive_up_to(service: &LibraryService, up_to: Option<String>) -> ArchiveEmptyReport {
    match service.handle_request(LibraryRequest::ArchiveEmpty { up_to }) {
        LibraryResponse::ArchiveEmptied(r) => r,
        other => panic!("expected ArchiveEmptied, got {other:?}"),
    }
}

fn set_mtime(path: &Path, when: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

#[test]
fn a_name_collision_in_the_archive_keeps_both_files() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed_with_blob(&service, "old", base(1, Some("p1"), 1));
    seed_with_blob(&service, "new", base(1, Some("p1"), 2));
    let earlier = archived(&service, &blob_file(&service, &old));
    std::fs::create_dir_all(earlier.parent().unwrap()).unwrap();
    std::fs::write(&earlier, b"earlier").unwrap();

    let (report, _) = apply(&service);

    assert_eq!(
        (report.blobs_archived, report.errors.len()),
        (1, 0),
        "{report:?}"
    );
    assert_eq!(
        std::fs::read(&earlier).unwrap(),
        b"earlier",
        "never overwritten"
    );
    let listing = archive_listing(&service);
    let mut contents: Vec<Vec<u8>> = listing
        .entries
        .iter()
        .map(|e| std::fs::read(service.music_dir.join("archive").join(&e.path)).unwrap())
        .collect();
    contents.sort();
    assert_eq!(contents, vec![b"earlier".to_vec(), b"old".to_vec()]);
    assert!(
        listing.entries.iter().all(|e| e.hash == "old"),
        "{listing:?}"
    );
}

#[test]
fn the_archive_lists_hash_size_and_the_time_it_was_archived() {
    let (service, _d, _acid) = make_empty_service();
    assert_eq!(archive_listing(&service), ArchiveListing::default());
    let old = seed_with_blob(&service, "old", base(1, Some("p1"), 1));
    seed_with_blob(&service, "new", base(1, Some("p1"), 2));
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400 * 30);
    set_mtime(&blob_file(&service, &old), long_ago);

    apply(&service);

    let listing = archive_listing(&service);
    assert_eq!(listing.entries.len(), 1, "{listing:?}");
    assert_eq!(listing.total_bytes, 3);
    let e = &listing.entries[0];
    assert_eq!((e.hash.as_str(), e.size_bytes), ("old", 3));
    assert!(e.path.starts_with("blobs/"), "{e:?}");
    let at = DateTime::parse_from_rfc3339(e.archived_at.as_deref().unwrap()).unwrap();
    assert!(
        Utc::now().signed_duration_since(at).num_seconds() < 60,
        "archived time is when it was moved, not the file's old mtime: {e:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_file_archived_after_the_cutoff_is_never_deleted_even_with_an_old_mtime() {
    use std::os::unix::fs::PermissionsExt;
    let (service, _d, _acid) = make_empty_service();
    let old = seed_with_blob(&service, "old", base(1, Some("p1"), 1));
    seed_with_blob(&service, "new", base(1, Some("p1"), 2));
    let src = blob_file(&service, &old);
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400 * 30);
    set_mtime(&src, long_ago);
    // A read-only source: the archived time must still be stamped.
    std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o444)).unwrap();
    let cutoff = (Utc::now() - chrono::Duration::seconds(5)).to_rfc3339();

    apply(&service);
    assert!(archived(&service, &src).exists());

    let report = empty_archive_up_to(&service, Some(cutoff));

    assert_eq!(report.files_deleted, 0, "{report:?}");
    assert!(
        archived(&service, &src).exists(),
        "archived after the cutoff"
    );
}

#[test]
fn emptying_the_archive_deletes_only_the_archive() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed_with_blob(&service, "old", base(1, Some("p1"), 1));
    let new = seed_with_blob(&service, "new", base(1, Some("p1"), 2));
    let other = |rel: &str| {
        let p = service.music_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"keep").unwrap();
        p
    };
    let (inbox, art, archive_like) = (
        other("inbox/song.flac"),
        other("cover-art/live.jpg"),
        other("archive-not/x.flac"),
    );
    apply(&service);
    assert!(archived(&service, &blob_file(&service, &old)).exists());

    let report = empty_archive(&service);

    assert_eq!(
        (report.files_deleted, report.bytes_freed),
        (1, 3),
        "{report:?}"
    );
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(archive_listing(&service), ArchiveListing::default());
    assert!(!archived(&service, &blob_file(&service, &old)).exists());
    assert!(blob_file(&service, &new).exists(), "live blobs stay");
    assert!(inbox.exists() && art.exists() && archive_like.exists());
    // Idempotent, and nothing to do on a library that never archived.
    assert_eq!(empty_archive(&service).files_deleted, 0);
}

#[cfg(unix)]
#[test]
fn emptying_the_archive_never_follows_a_symlink_out_of_it() {
    let (service, _d, _acid) = make_empty_service();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.flac");
    std::fs::write(&victim, b"precious").unwrap();
    let archive = service.music_dir.join("archive");
    std::fs::create_dir_all(archive.join("blobs")).unwrap();
    std::os::unix::fs::symlink(outside.path(), archive.join("blobs/escape")).unwrap();
    std::os::unix::fs::symlink(&victim, archive.join("blobs/link.flac")).unwrap();

    let report = empty_archive(&service);

    assert!(
        victim.exists(),
        "a symlink target outside the archive survives"
    );
    assert!(outside.path().exists());
    assert!(report.errors.is_empty(), "{report:?}");
    for gone in ["blobs/escape", "blobs/link.flac"] {
        assert!(
            archive.join(gone).symlink_metadata().is_err(),
            "{gone} removed"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_archive_root_is_never_walked_or_emptied() {
    let (service, _d, _acid) = make_empty_service();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.flac");
    std::fs::write(&victim, b"precious").unwrap();
    std::fs::create_dir_all(&service.music_dir).unwrap();
    std::os::unix::fs::symlink(outside.path(), service.music_dir.join("archive")).unwrap();

    assert_eq!(
        archive_listing(&service),
        ArchiveListing::default(),
        "nothing is listed through the link"
    );
    let report = empty_archive(&service);

    assert!(victim.exists(), "the link's target is untouched");
    assert_eq!(report.files_deleted, 0, "{report:?}");
    assert!(
        !report.errors.is_empty(),
        "the refusal is reported: {report:?}"
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_archive_directory_is_reported_not_hidden() {
    use std::os::unix::fs::PermissionsExt;
    let (service, _d, _acid) = make_empty_service();
    let locked = service.music_dir.join("archive/blobs");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("a.flac"), b"x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

    let readable_anyway = std::fs::read_dir(&locked).is_ok();
    let report = empty_archive(&service);

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !readable_anyway {
        assert!(
            !report.errors.is_empty(),
            "a skipped subtree is reported: {report:?}"
        );
        assert!(locked.join("a.flac").exists());
    }
}

#[test]
fn a_confirmed_emptying_deletes_only_what_was_listed() {
    let (service, _d, _acid) = make_empty_service();
    let archive = service.music_dir.join("archive/blobs");
    std::fs::create_dir_all(&archive).unwrap();
    let listed_at = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    let later = listed_at + std::time::Duration::from_secs(60);
    for (name, at) in [("listed.flac", listed_at), ("later.flac", later)] {
        std::fs::write(archive.join(name), name).unwrap();
        set_mtime(&archive.join(name), at);
    }
    let cutoff = archive_listing(&service)
        .entries
        .iter()
        .find(|e| e.path.ends_with("listed.flac"))
        .and_then(|e| e.archived_at.clone())
        .unwrap();

    let report = empty_archive_up_to(&service, Some(cutoff));

    assert_eq!(report.files_deleted, 1, "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(!archive.join("listed.flac").exists());
    assert!(
        archive.join("later.flac").exists(),
        "archived after the cutoff"
    );
    assert_eq!(empty_archive_up_to(&service, None).files_deleted, 1);
    assert!(!archive.join("later.flac").exists());

    let refused = empty_archive_up_to(&service, Some("yesterday".into()));
    assert!(!refused.errors.is_empty(), "{refused:?}");
}

#[test]
fn a_loser_that_comes_back_before_archiving_keeps_its_files() {
    let (service, _d, _acid) = make_empty_service();
    let art_rel = "cover-art/old.jpg".to_owned();
    let art = service.music_dir.join(&art_rel);
    std::fs::create_dir_all(art.parent().unwrap()).unwrap();
    std::fs::write(&art, b"jpg").unwrap();
    let old_facts = || {
        [
            base(1, Some("p1"), 1),
            vec![
                src(MusicValue::FilePath("x.flac".into())),
                src(MusicValue::CoverArtPath(art_rel.clone())),
            ],
        ]
        .concat()
    };
    let old = seed_with_blob(&service, "old", old_facts());
    let new = seed_with_blob(&service, "new", base(1, Some("p1"), 2));
    // The loser's bytes are ingested again between the merge and the archiving.
    *service.merge_pre_archive_hook.lock().unwrap() = Some(Box::new({
        let facts = old_facts();
        move |service, loser| write(service, loser, facts.clone())
    }));

    let (report, _) = apply(&service);

    assert_eq!(report.merged, 1, "{report:?}");
    assert_eq!(report.blobs_archived, 0, "{report:?}");
    assert!(blob_file(&service, &old).exists(), "the revived blob stays");
    assert!(art.exists(), "the revived cover art stays");
    assert!(!archived(&service, &blob_file(&service, &old)).exists());
    assert!(blob_file(&service, &new).exists());
}

/// A cover-art file `cover-art/<name>.jpg` under `music_dir`; returns its relative path.
fn cover_file(service: &LibraryService, name: &str) -> String {
    let rel = format!("cover-art/{name}.jpg");
    let abs = service.music_dir.join(&rel);
    std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
    std::fs::write(&abs, b"jpg").unwrap();
    rel
}

/// The legacy cover path the album "A" shows, from the service's album cover cache.
fn album_path(service: &LibraryService) -> Option<String> {
    let covers = service.album_cover_cache.lock().unwrap();
    Some(covers.get("A")?.path?.to_string_lossy().into_owned())
}

#[test]
fn cover_art_that_only_the_merged_loser_held_is_kept_for_the_winner_and_the_album() {
    let (service, _d, _acid) = make_empty_service();
    let rel = cover_file(&service, "album");
    seed(
        &service,
        "old",
        [
            base(1, Some("p1"), 1),
            vec![src(album("A")), src(MusicValue::CoverArtPath(rel.clone()))],
        ]
        .concat(),
    );
    seed(
        &service,
        "new",
        [base(1, Some("p1"), 2), vec![src(album("A"))]].concat(),
    );
    // The album's cover is the old copy's.
    assert_eq!(album_path(&service).as_deref(), Some(rel.as_str()));

    apply(&service);

    // The loser was the only holder, but the winner has none of its own and follows
    // the `Replaces` to it: the winner still shows it, so it is not archived and the
    // album keeps it (ADR-013, amendment 2026-11-17).
    assert!(service.music_dir.join(&rel).exists(), "still shown");
    assert!(!archived(&service, &service.music_dir.join(&rel)).exists());
    assert_eq!(album_path(&service).as_deref(), Some(rel.as_str()));
    assert_eq!(
        service.get_track(&hash("new")).unwrap().cover_art_path,
        Some(rel)
    );
}

#[test]
fn the_winners_own_cover_wins_and_the_losers_file_stays_as_its_fallback() {
    let (service, _d, _acid) = make_empty_service();
    let (old_rel, new_rel) = (cover_file(&service, "old"), cover_file(&service, "new"));
    let with_cover = |day, rel: &String| {
        [
            base(1, Some("p1"), day),
            vec![src(album("A")), src(MusicValue::CoverArtPath(rel.clone()))],
        ]
        .concat()
    };
    seed(&service, "old", with_cover(1, &old_rel));
    seed(&service, "new", with_cover(2, &new_rel));

    apply(&service);

    // The winner shows its own, and the loser's file is the cover it falls back to
    // should its own be retracted: any live track's own or inherited cover is in use.
    assert!(service.music_dir.join(&old_rel).exists());
    assert!(!archived(&service, &service.music_dir.join(&old_rel)).exists());
    assert!(service.music_dir.join(&new_rel).exists());
    assert_eq!(
        service.get_track(&hash("new")).unwrap().cover_art_path,
        Some(new_rel.clone())
    );
    assert_eq!(album_path(&service).as_deref(), Some(new_rel.as_str()));
}

#[test]
fn cover_art_that_another_track_of_the_album_holds_is_kept() {
    let (service, _d, _acid) = make_empty_service();
    let rel = cover_file(&service, "album");
    let with_cover = |audio_n, item, day| {
        [
            base(audio_n, Some(item), day),
            vec![src(album("A")), src(MusicValue::CoverArtPath(rel.clone()))],
        ]
        .concat()
    };
    seed(&service, "old", with_cover(1, "p1", 1));
    seed(&service, "new", with_cover(1, "p1", 2));
    seed(
        &service,
        "other",
        [base(2, Some("p2"), 1), vec![src(album("A"))]].concat(),
    );

    apply(&service);

    assert!(service.music_dir.join(&rel).exists(), "still shown");
    assert!(!archived(&service, &service.music_dir.join(&rel)).exists());
    assert_eq!(album_path(&service).as_deref(), Some(rel.as_str()));
    assert_eq!(
        service.get_track(&hash("other")).unwrap().cover_art_path,
        Some(rel)
    );
}

#[test]
fn an_album_cache_entry_is_repointed_to_the_winners_own_cover() {
    let (service, _d, _acid) = make_empty_service();
    let (old_rel, new_rel) = (cover_file(&service, "old"), cover_file(&service, "new"));
    // The old copy's hash is the smaller one, so its cover is the album's.
    seed(
        &service,
        "a-old",
        [
            base(1, Some("p1"), 1),
            vec![
                src(album("A")),
                src(MusicValue::CoverArtPath(old_rel.clone())),
            ],
        ]
        .concat(),
    );
    seed(
        &service,
        "new",
        [
            base(1, Some("p1"), 2),
            vec![
                src(album("A")),
                src(MusicValue::CoverArtPath(new_rel.clone())),
            ],
        ]
        .concat(),
    );
    assert_eq!(album_path(&service).as_deref(), Some(old_rel.as_str()));

    apply(&service);

    assert!(
        !archived(&service, &service.music_dir.join(&old_rel)).exists(),
        "the loser's file is the winner's fallback"
    );
    assert_eq!(
        album_path(&service).as_deref(),
        Some(new_rel.as_str()),
        "the winner's own cover wins the album"
    );
    assert_eq!(
        service.get_track(&hash("new")).unwrap().cover_art_path,
        Some(new_rel)
    );
}

#[test]
fn the_repointed_album_cover_does_not_depend_on_track_order() {
    let repointed = |reversed: bool| {
        let (service, _d, _acid) = make_empty_service();
        let old_rel = cover_file(&service, "old");
        let a_rel = cover_file(&service, "a");
        let b_rel = cover_file(&service, "b");
        let with_cover = |audio_n, item, rel: &String| {
            [
                base(audio_n, Some(item), 1),
                vec![src(album("A")), src(MusicValue::CoverArtPath(rel.clone()))],
            ]
            .concat()
        };
        let mut others = vec![
            ("a-track", with_cover(2, "p2", &a_rel)),
            ("b-track", with_cover(3, "p3", &b_rel)),
        ];
        if reversed {
            others.reverse();
        }
        // The old copy's hash is the smallest, so its cover is the album's until it is merged.
        seed(&service, "0-old", with_cover(1, "p1", &old_rel));
        for (name, facts) in others {
            seed(&service, name, facts);
        }
        seed(
            &service,
            "new",
            [base(1, Some("p1"), 2), vec![src(album("A"))]].concat(),
        );
        assert_eq!(album_path(&service).as_deref(), Some(old_rel.as_str()));

        apply(&service);

        (album_path(&service), a_rel)
    };
    let (forward, a_rel) = repointed(false);
    let (backward, _) = repointed(true);
    assert_eq!(forward.as_deref(), Some(a_rel.as_str()));
    assert_eq!(backward, forward);
}

#[test]
fn only_plain_paths_below_the_stores_may_be_archived() {
    use super::dedup::is_store_path;
    assert!(is_store_path(Path::new("blobs/ab/abcd.flac"), "blobs"));
    assert!(is_store_path(Path::new("cover-art/x.jpg"), "cover-art"));
    for bad in [
        "blobs/../secret",
        "/etc/passwd",
        "/blobs/x",
        "cover-art/x.jpg",
        "archive/blobs/x",
        "other/x",
    ] {
        assert!(!is_store_path(Path::new(bad), "blobs"), "{bad}");
    }

    let (service, _d, _acid) = make_empty_service();
    let victim = service.music_dir.join("secret.txt");
    std::fs::create_dir_all(&service.music_dir).unwrap();
    std::fs::write(&victim, b"x").unwrap();
    let mut report = DedupApplyReport::default();
    let gate = service.retire_gate.lock().unwrap();
    service.archive_retired_files(
        &gate,
        &RetiredFiles {
            blob: Some("blobs/../secret.txt".into()),
        },
        &mut report,
    );
    assert!(victim.exists(), "a traversing path moves nothing");
    assert_eq!(report, DedupApplyReport::default());
    assert!(!service.music_dir.join("archive").exists());
}

#[test]
fn dedup_no_longer_archives_cover_files_whether_or_not_a_track_holds_them() {
    let (service, _d, _acid) = make_empty_service();
    let (inherited, unheld) = (
        cover_file(&service, "inherited"),
        cover_file(&service, "unheld"),
    );
    // The loser's cover, which the heir inherits, and the file of a merge orphan that
    // is named like the orphan and that no track holds.
    let orphan_cover = cover_file(&service, "aa11merged");
    seed(
        &service,
        "old",
        [
            base(1, Some("p1"), 1),
            vec![src(MusicValue::CoverArtPath(inherited.clone()))],
        ]
        .concat(),
    );
    seed(&service, "new", base(1, Some("p1"), 2));
    seed(
        &service,
        "winner",
        vec![
            src(MusicValue::Title(Title::new("W"))),
            (
                MusicValue::Replaces(hash("aa11merged")),
                test_sources().dedup,
            ),
        ],
    );

    apply(&service);
    // A retired track's cover is archived by nothing, not even a direct retire.
    let mut report = DedupApplyReport::default();
    let gate = service.retire_gate.lock().unwrap();
    service.archive_retired_files(&gate, &RetiredFiles { blob: None }, &mut report);
    drop(gate);

    for rel in [&inherited, &unheld, &orphan_cover] {
        assert!(service.music_dir.join(rel).exists(), "{rel} is kept");
        assert!(!archived(&service, &service.music_dir.join(rel)).exists());
    }
    assert_eq!(report, DedupApplyReport::default());
}

#[test]
fn only_plain_paths_below_the_archive_may_be_deleted() {
    use super::dedup::is_archive_path;
    assert!(is_archive_path(Path::new("blobs/ab/abcd.flac")));
    for bad in ["", "..", "../x", "blobs/../../x", "/abs", "./x"] {
        assert!(!is_archive_path(Path::new(bad)), "{bad:?}");
    }
}

fn plant(service: &LibraryService, hex: &str) -> std::path::PathBuf {
    let path = service
        .music_dir
        .join("blobs")
        .join(&hex[..2])
        .join(format!("{hex}.flac"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, hex).unwrap();
    path
}

#[test]
fn orphan_cleanup_removes_only_merge_orphans_and_is_idempotent() {
    let (service, _d, _acid) = make_empty_service();
    let dedup = |v| (v, test_sources().dedup);
    let merge_orphan = plant(&service, "aa11merged");
    let plain_orphan = plant(&service, "bb22plain");
    let replace_leftover = plant(&service, "cc33replaced");
    let live_again = plant(&service, "dd44live");
    seed(
        &service,
        "winner",
        vec![
            src(MusicValue::Title(Title::new("W"))),
            dedup(MusicValue::Replaces(hash("aa11merged"))),
            // An ADR-004 replace leftover: Replaces from the user, not from dedup.
            usr(MusicValue::Replaces(hash("cc33replaced"))),
            dedup(MusicValue::Replaces(hash("dd44live"))),
        ],
    );
    // dd44live has live facts again (re-ingested), so it is not an orphan.
    seed(
        &service,
        "dd44live",
        vec![src(MusicValue::Title(Title::new("L")))],
    );

    let (first, _) = apply(&service);
    let (second, _) = apply(&service);

    assert_eq!(first.blobs_archived, 1, "{first:?}");
    assert_eq!(second.blobs_archived, 0);
    assert!(!merge_orphan.exists());
    assert_eq!(
        std::fs::read(archived(&service, &merge_orphan)).unwrap(),
        b"aa11merged",
        "the orphan cleanup archives instead of deleting"
    );
    assert!(!archived(&service, &plain_orphan).exists());
    assert!(plain_orphan.exists(), "other NoLiveFacts orphans stay");
    assert!(replace_leftover.exists(), "ADR-004 leftovers stay");
    assert!(live_again.exists(), "a live track's blob stays");
}

// ---------------------------------------------------------------------------
// Confirmed merges
// ---------------------------------------------------------------------------

#[test]
fn a_confirmed_merge_accepts_short_hashes_and_merges_across_item_ids() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed_with_blob(&service, "aaaa1", base(1, Some("p1"), 1));
    let new = seed_with_blob(&service, "bbbb1", base(1, Some("p2"), 2));
    assert!(!scan(&service)[0].is_automatic());

    let resp = service.handle_request(LibraryRequest::DedupMerge {
        winner: ContentHash::new("bbbb"),
        losers: vec![ContentHash::new("aaaa")],
    });

    let LibraryResponse::DedupMerged(report) = resp else {
        panic!("expected DedupMerged, got {resp:?}");
    };
    assert_eq!((report.merged, report.blobs_archived), (1, 1), "{report:?}");
    assert!(gone(&service, &old));
    assert!(service.get_track(&new).is_ok());
}

#[test]
fn a_confirmed_merge_of_tracks_that_are_not_duplicates_is_refused() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed_with_blob(&service, "aaaa1", base(1, Some("p1"), 1));
    let b = seed_with_blob(&service, "bbbb1", base(2, Some("p1"), 2));

    let resp = service.handle_request(LibraryRequest::DedupMerge {
        winner: b.clone(),
        losers: vec![a.clone()],
    });

    assert!(matches!(resp, LibraryResponse::Error(_)), "{resp:?}");
    assert!(service.get_track(&a).is_ok());
    assert!(blob_file(&service, &a).exists());
}

#[test]
fn a_confirmed_merge_needs_at_least_one_distinct_loser() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "aaaa1", base(1, Some("p1"), 1));
    seed(&service, "bbbb1", base(1, Some("p1"), 2));
    for losers in [vec![], vec![a.clone()]] {
        let resp = service.handle_request(LibraryRequest::DedupMerge {
            winner: a.clone(),
            losers,
        });
        assert!(matches!(resp, LibraryResponse::Error(_)), "{resp:?}");
    }
}

fn merge_request(
    service: &LibraryService,
    winner: &ContentHash,
    losers: &[ContentHash],
) -> LibraryResponse {
    service.handle_request(LibraryRequest::DedupMerge {
        winner: winner.clone(),
        losers: losers.to_vec(),
    })
}

fn refusal(resp: LibraryResponse) -> MergeRefusal {
    match resp {
        LibraryResponse::Error(ProtocolError::MergeRefused(r)) => r,
        other => panic!("expected a typed merge refusal, got {other:?}"),
    }
}

#[test]
fn a_confirmed_merge_without_losers_is_refused_as_no_losers() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "aaaa1", base(1, Some("p1"), 1));
    seed(&service, "bbbb1", base(1, Some("p1"), 2));
    assert_eq!(
        refusal(merge_request(&service, &a, &[])),
        MergeRefusal::NoLosers
    );
}

#[test]
fn a_confirmed_merge_of_a_copy_into_itself_is_refused_as_into_itself() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "aaaa1", base(1, Some("p1"), 1));
    let b = seed(&service, "bbbb1", base(1, Some("p1"), 2));
    assert_eq!(
        refusal(merge_request(&service, &a, &[b.clone(), a.clone()])),
        MergeRefusal::IntoItself {
            hash: a.as_str().to_owned()
        }
    );
    assert!(service.get_track(&b).is_ok(), "nothing was merged");
}

#[test]
fn a_confirmed_merge_into_a_track_without_duplicates_is_refused_as_no_duplicates() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "aaaa1", base(1, Some("p1"), 1));
    let b = seed(&service, "bbbb1", base(2, Some("p1"), 2));
    assert_eq!(
        refusal(merge_request(&service, &b, std::slice::from_ref(&a))),
        MergeRefusal::NoDuplicates {
            hash: b.as_str().to_owned()
        }
    );
    assert!(service.get_track(&a).is_ok());
}

#[test]
fn a_confirmed_merge_of_a_track_from_another_group_is_refused_as_not_a_duplicate() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed_with_blob(&service, "aaaa1", base(1, Some("p1"), 1));
    let b = seed(&service, "bbbb1", base(1, Some("p1"), 2));
    let c = seed(&service, "cccc1", base(2, Some("p2"), 1));
    seed(&service, "dddd1", base(2, Some("p2"), 2));
    assert_eq!(
        refusal(merge_request(&service, &b, &[a.clone(), c.clone()])),
        MergeRefusal::NotADuplicate {
            loser: c.as_str().to_owned(),
            winner: b.as_str().to_owned()
        }
    );
    // Checked before anything is written: not even the loser that fits was merged.
    assert!(service.get_track(&a).is_ok());
    assert!(blob_file(&service, &a).exists());
}

#[test]
fn a_confirmed_merge_into_a_purged_copy_is_refused_as_track_purged() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "aaaa1", base(1, Some("p1"), 1));
    let b = seed(&service, "bbbb1", base(1, Some("p1"), 2));
    let purged = MusicValue::Purged {
        timestamp: Utc::now(),
    };
    service
        .write_and_project(&b, &[(purged, service_source())])
        .unwrap();
    let resp = merge_request(&service, &b, std::slice::from_ref(&a));
    assert!(
        matches!(
            resp,
            LibraryResponse::Error(ProtocolError::TrackPurged { .. })
        ),
        "{resp:?}"
    );
    assert!(service.get_track(&a).is_ok());
}

/// The newer-kind check covers every loser before anything is written: a refusal over the
/// second loser leaves the first untouched.
#[test]
fn a_newer_library_kind_on_the_second_loser_leaves_the_first_untouched() {
    let (service, _d, _acid) = make_empty_service();
    let first = seed_with_blob(&service, "aaaa1", base(1, Some("p1"), 1));
    let second = seed_with_blob(&service, "bbbb1", base(1, Some("p1"), 2));
    let keep = seed(&service, "cccc1", base(1, Some("p1"), 3));
    write_unknown(&service, &second, "FileTag", serde_json::json!({"k": 1}));
    let before = service.acid_client.read_entity(first.as_str()).unwrap();

    let resp = merge_request(&service, &keep, &[first.clone(), second.clone()]);

    assert!(
        matches!(
            &resp,
            LibraryResponse::Error(ProtocolError::FactKindTooNew { hash, .. })
                if *hash == second.to_string()
        ),
        "{resp:?}"
    );
    assert_eq!(
        service.acid_client.read_entity(first.as_str()).unwrap(),
        before
    );
    assert!(service.get_track(&first).is_ok());
    assert!(blob_file(&service, &first).exists());
}

/// What the console's confirm says: the other copy's file goes to the archive; its plays, marks
/// and playlist entries follow the copy kept.
#[test]
fn a_confirmed_merge_carries_plays_marks_and_playlist_entries_and_archives_the_file() {
    let (service, metadata, _acid) = make_service_with_playlists_dir();
    // The loser is the scan's winner (newer): the person keeps the older copy.
    let keep = seed_with_blob(
        &service,
        "keep1",
        [base(1, Some("p1"), 1), vec![src(album("Old Album"))]].concat(),
    );
    // Written later: its album is the most recently set value.
    let loser = seed_with_blob(
        &service,
        "lose1",
        [
            base(1, Some("p2"), 2),
            vec![liked(3), src(album("New Album"))],
        ]
        .concat(),
    );
    let play = || {
        vec![
            src(MusicValue::TrackStarted(StartReason::OnRequest)),
            src(MusicValue::TrackStopped(StopReason::OnSkip)),
        ]
    };
    // One write per play, as a player records them.
    write(&service, &loser, play());
    write(&service, &loser, play());
    write(&service, &keep, play());
    let plist = metadata.path().join("playlists").join("set.plist");
    std::fs::write(&plist, format!("{}  Artist - Song\n", loser.as_str())).unwrap();
    let blob = blob_file(&service, &loser);

    let LibraryResponse::DedupMerged(report) =
        merge_request(&service, &keep, std::slice::from_ref(&loser))
    else {
        panic!("expected DedupMerged");
    };

    assert_eq!((report.merged, report.blobs_archived), (1, 1), "{report:?}");
    assert!(gone(&service, &loser));
    // plays: the kept copy's history includes the loser's, through `Replaces`
    let plays = {
        let tracks = service.tracks.lock().unwrap();
        let lineage = service.lineage.lock().unwrap();
        let track = tracks.iter().find(|t| t.content_hash == keep).unwrap();
        lineage.resolved(&tracks).history(track).count()
    };
    assert_eq!(plays, 3, "1 play of the kept copy + 2 of the merged one");
    // marks: united
    assert_eq!(
        marked_hashes(&service, Mark::Default),
        vec![keep.to_string()]
    );
    // details: the most recently set value wins, whichever copy held it
    assert_eq!(
        service.get_track(&keep).unwrap().album.as_deref(),
        Some("New Album")
    );
    // playlist entries: repointed
    assert_eq!(
        std::fs::read_to_string(&plist).unwrap(),
        format!("{}  Artist - Song\n", keep.as_str())
    );
    // the file: in the archive, not deleted
    assert!(!blob.exists());
    assert!(archived(&service, &blob).exists());
    assert_eq!(archive_listing(&service).entries.len(), 1);
}

// ---------------------------------------------------------------------------
// Gate
// ---------------------------------------------------------------------------

/// A backfill write must not land inside a merge's retire and resurrect the loser.
#[test]
fn a_concurrent_identity_backfill_does_not_resurrect_a_merged_loser() {
    // A real lane thread: the backfill must run concurrently with the parked merge.
    let (service, _d, _acid) = super::tests::make_on_demand_service();
    // The loser has a real blob and no identity facts yet, so the backfill plans it.
    let loser = {
        let h = hash("loser0000001");
        write(
            &service,
            &h,
            vec![
                src(MusicValue::Title(Title::new("L"))),
                src(MusicValue::FilePath("x.flac".into())),
            ],
        );
        let blob = blob_file(&service, &h);
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(
            blob,
            include_bytes!("../../../audio_hash/testdata/pcm/fixtures/s16_l8.flac"),
        )
        .unwrap();
        h
    };
    let winner = seed(&service, "winner000001", base(1, Some("p1"), 2));

    let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    *service.retire_mid_hook.lock().unwrap() = Some(Box::new(move || {
        parked_tx.send(()).unwrap();
        let _ = release_rx
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(30));
    }));

    let merge = {
        let (service, winner, loser) = (Arc::clone(&service), winner.clone(), loser.clone());
        std::thread::spawn(move || service.merge_group(&winner, &[loser]))
    };
    // The merge has read the loser and is parked.
    parked_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the merge never reached its retire");

    let started = service.handle_request(LibraryRequest::IdentityBackfill(
        library_ipc_protocol::IdentityBackfillScope::default(),
    ));
    assert!(matches!(
        started,
        LibraryResponse::IdentityBackfillStarted(_)
    ));
    std::thread::sleep(std::time::Duration::from_millis(300));
    release_tx.send(()).unwrap();
    let report = merge.join().unwrap();
    let deadline = Instant::now() + std::time::Duration::from_secs(60);
    while matches!(
        service.identity_backfill_status(),
        IdentityBackfillStatus::Running(_)
    ) {
        assert!(Instant::now() < deadline, "backfill did not finish");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    assert_eq!(report.merged, 1, "{report:?}");
    assert!(gone(&service, &loser), "the backfill resurrected the loser");
    assert!(identity_facts_in_acid(&service, &loser).is_empty());
}

#[test]
fn a_backfill_run_after_a_merge_leaves_the_winner_alone() {
    let (service, _d, _acid) = make_empty_service();
    seed(&service, "old", base(1, Some("p1"), 1));
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    apply(&service);
    let status = run_backfill(&service, false);
    assert_eq!(status.failed, 0);
    assert!(service.get_track(&new).is_ok());
}

/// The merge checks both tracks are live under the gate, so a winner retired after
/// the merge was planned is refused instead of being resurrected by `Replaces`.
#[test]
fn a_merge_refuses_a_winner_retired_after_it_was_planned() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed_with_blob(&service, "loser0000001", base(1, Some("p1"), 1));
    let winner = seed_with_blob(&service, "winner000001", base(1, Some("p1"), 2));

    let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    *service.merge_pre_write_hook.lock().unwrap() = Some(Box::new(move || {
        let _ = parked_tx.send(());
        let _ = release_rx
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(30));
    }));

    let merge = {
        let (service, winner, loser) = (Arc::clone(&service), winner.clone(), loser.clone());
        std::thread::spawn(move || service.merge_group(&winner, &[loser]))
    };
    parked_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the merge never reached its write");
    retire(&service, &winner).unwrap();
    release_tx.send(()).unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(merge.join().unwrap());
    });
    let report = done_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the merge never finished");

    assert_eq!((report.merged, report.errors.len()), (0, 1), "{report:?}");
    assert!(gone(&service, &winner), "the merge resurrected the winner");
    assert!(service.get_track(&loser).is_ok(), "the loser is kept");
    assert!(blob_file(&service, &loser).exists());
}

// ---------------------------------------------------------------------------
// Carry rules and orphan cleanup, regression
// ---------------------------------------------------------------------------

#[test]
fn a_confirmed_merge_keeps_every_purchase_known_to_the_source() {
    let (service, _d, _acid) = make_empty_service();
    // The winner's own ItemId is the newer assertion, so a scalar rule would not
    // carry the loser's.
    let l = seed(&service, "l", base(1, Some("p2"), 1));
    let w = seed(&service, "w", base(1, Some("p1"), 2));

    let resp = service.handle_request(LibraryRequest::DedupMerge {
        winner: w,
        losers: vec![l],
    });

    assert!(matches!(resp, LibraryResponse::DedupMerged(_)), "{resp:?}");
    let resp = service.handle_request(LibraryRequest::HasFacts {
        fact_type: FactType::new("ItemId"),
        values: vec!["p1".into(), "p2".into()],
    });
    let LibraryResponse::FactsExist { mut existing, .. } = resp else {
        panic!("expected FactsExist, got {resp:?}");
    };
    existing.sort();
    assert_eq!(existing, vec!["p1".to_string(), "p2".to_string()]);
}

#[test]
fn a_confirmed_merge_unites_the_encoded_from_of_its_members() {
    let (service, _d, _acid) = make_empty_service();
    let encoded = |h: &str| src(MusicValue::EncodedFrom(ContentHash::new(h)));
    // The winner's own EncodedFrom is the newer assertion, so a scalar rule would not
    // carry the loser's.
    let l = seed(
        &service,
        "l",
        [base(1, Some("p1"), 1), vec![encoded("sha256:aiffl")]].concat(),
    );
    let w = seed(
        &service,
        "w",
        [base(1, Some("p1"), 2), vec![encoded("sha256:aiffw")]].concat(),
    );

    let resp = service.handle_request(LibraryRequest::DedupMerge {
        winner: w.clone(),
        losers: vec![l],
    });

    assert!(matches!(resp, LibraryResponse::DedupMerged(_)), "{resp:?}");
    let tracks = service.tracks.lock().unwrap();
    for source in ["sha256:aiffl", "sha256:aiffw"] {
        let alias = library_projection::known_content(&tracks, &ContentHash::new(source));
        assert_eq!(alias.map(|(t, _)| t.content_hash.clone()), Some(w.clone()));
    }
}

#[test]
fn a_confirmed_merge_unites_the_exported_pcms_of_its_members() {
    let (service, _d, _acid) = make_empty_service();
    let exported = |n: u8| {
        src(MusicValue::ExportedPcm(
            music_primitives::PcmHash::from_sha256_v1([n; 32]),
        ))
    };
    let l = seed(
        &service,
        "l",
        [base(1, Some("p1"), 1), vec![exported(1)]].concat(),
    );
    let w = seed(
        &service,
        "w",
        [base(1, Some("p1"), 2), vec![exported(2)]].concat(),
    );

    let resp = service.handle_request(LibraryRequest::DedupMerge {
        winner: w.clone(),
        losers: vec![l],
    });

    assert!(matches!(resp, LibraryResponse::DedupMerged(_)), "{resp:?}");
    let tracks = service.tracks.lock().unwrap();
    let winner = tracks.iter().find(|t| t.content_hash == w).unwrap();
    let mut held: Vec<&str> = winner.exported_pcms().collect();
    held.sort();
    let expect = |n: u8| music_primitives::PcmHash::from_sha256_v1([n; 32]);
    let (a, b) = (expect(1), expect(2));
    assert_eq!(held, vec![a.as_str(), b.as_str()]);
}

/// Two purchases of one file, merged by confirmation: the winner (p1) now also holds
/// p2, and the carried p2 is the newest ItemId fact, so the display scalar shows p2.
fn merged_across_item_ids(service: &LibraryService) -> ContentHash {
    let l = seed(service, "l", base(1, Some("p2"), 1));
    let w = seed(
        service,
        "w",
        [base(1, Some("p1"), 2), vec![src(album("Album One"))]].concat(),
    );
    let resp = service.handle_request(LibraryRequest::DedupMerge {
        winner: w.clone(),
        losers: vec![l],
    });
    assert!(matches!(resp, LibraryResponse::DedupMerged(_)), "{resp:?}");
    w
}

fn track_count(service: &LibraryService, item_id: &str) -> usize {
    match service.handle_request(LibraryRequest::GetTrackCountForItemId {
        item_id: item_id.into(),
    }) {
        LibraryResponse::TrackCountForItemId(n) => n,
        other => panic!("expected TrackCountForItemId, got {other:?}"),
    }
}

#[test]
fn a_merged_track_counts_under_every_item_id_it_holds() {
    let (service, _d, _acid) = make_empty_service();
    merged_across_item_ids(&service);

    assert_eq!(track_count(&service, "p1"), 1);
    assert_eq!(track_count(&service, "p2"), 1);
}

#[test]
fn a_fresh_copy_of_a_purchase_is_automatic_after_a_cross_item_id_merge() {
    let (service, _d, _acid) = make_empty_service();
    let w = merged_across_item_ids(&service);
    let fresh = seed(&service, "fresh", base(1, Some("p1"), 3));

    let groups = scan(&service);

    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(
        groups[0].disposition,
        DedupDisposition::Automatic,
        "{groups:?}"
    );
    assert_eq!(groups[0].winner, fresh);
    assert!(hashes(&groups[0]).contains(&w.to_string()));
}

#[test]
fn a_group_without_a_shared_item_id_needs_confirmation_even_if_ids_overlap_pairwise() {
    let (service, _d, _acid) = make_empty_service();
    // a holds {p1, p2}, b holds {p2, p3}, c holds {p3}: no id is common to all.
    seed(
        &service,
        "a",
        [
            base(1, Some("p1"), 1),
            vec![src(MusicValue::ItemId("p2".into()))],
        ]
        .concat(),
    );
    seed(
        &service,
        "b",
        [
            base(1, Some("p2"), 2),
            vec![src(MusicValue::ItemId("p3".into()))],
        ]
        .concat(),
    );
    seed(&service, "c", base(1, Some("p3"), 3));

    let groups = scan(&service);

    assert_eq!(
        groups[0].disposition,
        DedupDisposition::NeedsConfirmation {
            reasons: vec![ConfirmationReason::DifferentItemIds.into()]
        }
    );
}

#[test]
fn retract_source_facts_still_finds_a_track_merged_under_another_item_id() {
    let (service, _d, _acid) = make_empty_service();
    let w = merged_across_item_ids(&service);
    assert_eq!(
        service.get_track(&w).unwrap().album.as_deref(),
        Some("Album One")
    );

    let resp = service.handle_request(LibraryRequest::RetractSourceFacts {
        item_id: "p1".into(),
        source: client_source(),
        attributes: AttributeList::try_new(["Album"]).unwrap(),
    });

    assert!(
        matches!(resp, LibraryResponse::SourceFactsRetracted),
        "{resp:?}"
    );
    assert_eq!(
        service.get_track(&w).unwrap().album,
        None,
        "the resync missed the track"
    );
}

// ---------------------------------------------------------------------------
// Overlapping merges
// ---------------------------------------------------------------------------

/// Merge A into B parks inside its retire, holding the gate. Merge B into A must wait
/// on the gate, and once released it finds its loser retired: one merge wins.
#[test]
fn overlapping_merges_of_the_same_pair_leave_exactly_one_track() {
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;

    let (service, _d, _acid) = make_empty_service();
    let a = seed_with_blob(&service, "aaaa0000001", base(1, Some("p1"), 1));
    let b = seed_with_blob(&service, "bbbb0000001", base(1, Some("p1"), 2));

    let (parked_tx, parked_rx) = channel::<()>();
    let (release_tx, release_rx) = channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let first = AtomicBool::new(true);
    *service.retire_mid_hook.lock().unwrap() = Some(Box::new(move || {
        // Only the first retire parks.
        if first.swap(false, Ordering::SeqCst) {
            let _ = parked_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30));
        }
    }));

    let spawn_merge = |winner: &ContentHash, loser: &ContentHash| {
        let (service, winner, loser) = (Arc::clone(&service), winner.clone(), loser.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(service.merge_group(&winner, &[loser]));
        });
        rx
    };

    let a_into_b = spawn_merge(&b, &a);
    parked_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("merge A into B never reached its retire");
    let b_into_a = spawn_merge(&a, &b);
    assert!(
        matches!(
            b_into_a.recv_timeout(Duration::from_millis(500)),
            Err(RecvTimeoutError::Timeout)
        ),
        "merge B into A got past the gate"
    );

    release_tx.send(()).unwrap();
    let first = a_into_b
        .recv_timeout(Duration::from_secs(30))
        .expect("merge A into B never finished");
    let second = b_into_a
        .recv_timeout(Duration::from_secs(30))
        .expect("merge B into A never finished");

    assert_eq!((first.merged, first.errors.len()), (1, 0), "{first:?}");
    assert_eq!((second.merged, second.errors.len()), (0, 1), "{second:?}");
    let live = [&a, &b]
        .iter()
        .filter(|h| service.get_track(h).is_ok())
        .count();
    assert_eq!(live, 1, "exactly one of the pair is live");
    assert!(service.get_track(&b).is_ok());
    let blobs = [&a, &b]
        .iter()
        .filter(|h| blob_file(&service, h).exists())
        .count();
    assert_eq!(blobs, 1, "exactly one blob remains");
}

#[test]
fn a_user_replaces_the_loser_carried_is_not_a_merge_orphan() {
    let (service, _d, _acid) = make_empty_service();
    let x = plant(&service, "ee55replacedbyuser");
    let loser = seed(
        &service,
        "loser",
        [
            base(1, Some("p1"), 1),
            vec![usr(MusicValue::Replaces(hash("ee55replacedbyuser")))],
        ]
        .concat(),
    );
    let winner = seed(&service, "winner", base(1, Some("p1"), 2));

    let (report, _) = apply(&service);
    let (second, _) = apply(&service);

    assert_eq!((report.merged, report.errors.len()), (1, 0), "{report:?}");
    assert!(gone(&service, &loser));
    assert_eq!(
        count_in_acid(
            &service,
            &winner,
            &MusicValue::Replaces(hash("ee55replacedbyuser"))
        ),
        1,
        "the user's link is inherited"
    );
    assert_eq!(second.blobs_archived, 0);
    assert!(
        x.exists(),
        "an ADR-004 replaced blob is not the dedup cleanup's business"
    );
}

// ---------------------------------------------------------------------------
// Short-hash play events
// ---------------------------------------------------------------------------

#[test]
fn a_short_hash_shared_by_two_tracks_belongs_to_neither() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(
        &service,
        &format!("abcdef01{}", "a".repeat(56)),
        vec![src(MusicValue::Title(Title::new("A")))],
    );
    let b = seed(
        &service,
        &format!("abcdef01{}", "b".repeat(56)),
        vec![src(MusicValue::Title(Title::new("B")))],
    );
    write(
        &service,
        &ContentHash::new("abcdef01"),
        vec![src(MusicValue::TrackStarted(StartReason::OnRequest))],
    );

    service.refresh_lineage().unwrap();

    assert_eq!(played(&service, &a).0, None);
    assert_eq!(played(&service, &b).0, None);
}

// ---------------------------------------------------------------------------
// Tagliabue: one purchase, re-downloaded after the prerelease became the release
// ---------------------------------------------------------------------------

#[test]
fn tagliabue_prerelease_and_release_merge_into_one_track() {
    let (service, _d, _acid) = make_empty_service();
    let prerelease = seed_with_blob(
        &service,
        "prerelease",
        [
            base(1, Some("p387309426"), 10),
            vec![
                src(album("Espansione - Part III & IV")),
                src(MusicValue::Title(Title::new("Espansione"))),
                usr(bpm(122.0)),
            ],
        ]
        .concat(),
    );
    let release = seed_with_blob(
        &service,
        "release",
        [
            base(1, Some("p387309426"), 20),
            vec![
                src(album("Espansione - Part 3 & 4")),
                src(MusicValue::Title(Title::new("Espansione"))),
            ],
        ]
        .concat(),
    );

    let (report, left) = apply(&service);

    assert_eq!(
        (report.merged, report.blobs_archived, report.errors.len()),
        (1, 1, 0),
        "{report:?}"
    );
    assert!(left.is_empty());
    let tracks = service.list_tracks(None);
    assert_eq!(tracks.len(), 1);
    let t = &tracks[0];
    assert_eq!(t.content_hash, release);
    assert_eq!(t.album.as_deref(), Some("Espansione - Part 3 & 4"));
    assert_eq!(t.bpm.map(|b| b.as_f32()), Some(122.0));
    assert_eq!(t.added, Some(day(20).to_rfc3339()));
    assert!(gone(&service, &prerelease));
    assert!(!blob_file(&service, &prerelease).exists());
    assert!(archived(&service, &blob_file(&service, &prerelease)).exists());
    assert!(blob_file(&service, &release).exists());
}

// ---------------------------------------------------------------------------
// Self-healing merge at ingest (ADR-013, "Where it runs")
// ---------------------------------------------------------------------------

/// Ingest `bytes` the way a downloading client does: its source and the ItemId travel
/// with the request.
fn ingest_item(
    service: &LibraryService,
    name: &str,
    bytes: &[u8],
    item: Option<&str>,
) -> ContentHash {
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let path = inbox.join(name);
    std::fs::write(&path, bytes).unwrap();
    let facts: Vec<OpenMusicValue> = item
        .map(|item_id| MusicValue::ItemId(item_id.into()).into())
        .into_iter()
        .collect();
    let writer = item.map(|_| client_source());
    service
        .ingest_file_internal(&path, writer.as_ref(), &facts)
        .unwrap()
}

fn old_blob(service: &LibraryService, h: &ContentHash) -> std::path::PathBuf {
    service
        .music_dir
        .join(blob_path_for(h.as_str(), Path::new("x.flac")).unwrap())
}

#[test]
fn ingest_merges_a_new_copy_into_the_live_copy_of_the_same_purchase() {
    let (service, _d, _acid) = make_empty_service();
    let old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));
    assert!(old_blob(&service, &old).exists());

    let new = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));

    assert_ne!(old, new);
    assert!(gone(&service, &old), "the old copy is retired");
    assert!(service.get_track(&new).is_ok(), "the new copy wins");
    assert_eq!(track_count(&service, "p1"), 1);
    assert!(replaces_targets(&service, &new).contains(&old.as_str().to_owned()));
    assert!(
        !old_blob(&service, &old).exists(),
        "the old blob is removed"
    );
    assert!(old_blob(&service, &new).exists());
}

#[test]
fn ingest_does_not_merge_across_item_ids() {
    let (service, _d, _acid) = make_empty_service();
    let old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));
    let new = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p2"));

    assert!(service.get_track(&old).is_ok());
    assert!(service.get_track(&new).is_ok());
    assert!(old_blob(&service, &old).exists());
    assert!(replaces_targets(&service, &new).is_empty());
}

#[test]
fn ingest_merges_a_copy_without_an_item_id_into_the_purchase_but_not_two_without() {
    let (service, _d, _acid) = make_empty_service();
    let plain_old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, None);
    let new = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));
    assert!(gone(&service, &plain_old));
    assert!(service.get_track(&new).is_ok());
    assert!(replaces_targets(&service, &new).contains(&plain_old.as_str().to_owned()));

    // The purchase wins even when the copy without an ItemId is the newer one.
    let (service, _d, _acid) = make_empty_service();
    let old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));
    let live = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, None);
    assert_eq!(live, old);
    assert_eq!(service.tracks_count(), 1);

    // Neither has an ItemId: needs confirmation.
    let (service, _d, _acid) = make_empty_service();
    let a = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, None);
    let b = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, None);
    assert!(service.get_track(&a).is_ok());
    assert!(service.get_track(&b).is_ok());
    assert!(replaces_targets(&service, &b).is_empty());
}

#[test]
fn ingest_leaves_a_soft_deleted_copy_for_the_scan() {
    let (service, _d, _acid) = make_empty_service();
    let old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));
    let deleted = service.handle_track_delete(&old);
    assert!(
        matches!(deleted, LibraryResponse::TrackDeleted),
        "{deleted:?}"
    );

    let new = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));

    assert!(replaces_targets(&service, &new).is_empty());
    assert!(old_blob(&service, &old).exists(), "the blob is kept");
    assert!(service.is_live(&old), "the track is not retired");
}

#[test]
fn an_item_id_that_arrives_after_the_audio_hash_still_merges() {
    let (service, _d, _acid) = make_empty_service();
    let old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, None);
    // The new copy lands first, with its AudioHash but no ItemId, like the old one:
    // no merge yet.
    let new = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, None);
    assert!(service.get_track(&old).is_ok());

    // The same file arrives again, now carrying the purchase.
    let again = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));

    assert_eq!(again, new, "identical bytes keep their content hash");
    assert!(gone(&service, &old));
    assert_eq!(track_count(&service, "p1"), 1);
    assert!(replaces_targets(&service, &new).contains(&old.as_str().to_owned()));
}

#[test]
fn ingesting_identical_bytes_again_is_a_no_op() {
    let (service, _d, _acid) = make_empty_service();
    let first = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));
    let second = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));

    assert_eq!(first, second);
    assert!(service.get_track(&first).is_ok());
    assert!(old_blob(&service, &first).exists());
    assert!(replaces_targets(&service, &first).is_empty());
}

#[test]
fn ingest_carries_a_user_fact_that_only_the_old_copy_has() {
    let (service, _d, _acid) = make_empty_service();
    let old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));
    write(&service, &old, vec![usr(bpm(128.0))]);

    let new = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));

    assert!(gone(&service, &old));
    assert_eq!(count_in_acid(&service, &new, &bpm(128.0)), 1);
    assert_eq!(
        service.get_track(&new).unwrap().bpm.map(|b| b.as_f32()),
        Some(128.0)
    );
}

fn upload(service: &LibraryService, name: &str, bytes: &[u8]) -> ContentHash {
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let path = inbox.join(name);
    std::fs::write(&path, bytes).unwrap();
    service.ingest_file_internal(&path, None, &[]).unwrap()
}

#[test]
fn the_heal_does_not_merge_a_track_that_holds_two_item_ids_with_copies_of_each() {
    let (service, _d, _acid) = make_empty_service();
    // `new` holds X and Y from an earlier confirmed merge; C1 has X, C2 has Y.
    let c1 = seed(&service, "c1", base(1, Some("x"), 1));
    let c2 = seed(&service, "c2", base(1, Some("y"), 2));
    let mut facts = base(1, Some("x"), 10);
    facts.push(src(MusicValue::ItemId("y".into())));
    let new = seed(&service, "new", facts);

    service.self_heal_after_ingest(&new);

    // The scan sees no ItemId common to all three (DifferentItemIds).
    assert!(service.is_live(&c1));
    assert!(service.is_live(&c2));
    assert!(service.is_live(&new));
    assert!(replaces_targets(&service, &new).is_empty());
}

#[test]
fn the_copy_with_the_item_id_wins_when_an_old_copy_gains_it() {
    let (service, _d, _acid) = make_empty_service();
    let a = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, None);
    let b = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, None);
    assert!(service.get_track(&a).is_ok());
    assert!(service.get_track(&b).is_ok());

    // A's bytes arrive again, now carrying the purchase.
    let again = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));

    assert_eq!(again, a, "ingest returns the winner's hash");
    assert!(
        gone(&service, &b),
        "the newer copy without the ItemId loses"
    );
    assert!(
        service.get_track(&a).is_ok(),
        "the older copy of the purchase wins"
    );
    assert!(!old_blob(&service, &b).exists());
    assert!(old_blob(&service, &a).exists());
    assert!(replaces_targets(&service, &a).contains(&b.as_str().to_owned()));
}

#[test]
fn an_item_id_lands_on_a_track_that_already_has_a_source_and_the_heal_runs() {
    let (service, _d, _acid) = make_empty_service();
    let old = upload(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS);
    // First seen as an upload: a Source, but no ItemId.
    let up = upload(&service, "A - Song.flac", FIXTURE_S16_L8);
    assert!(service.get_track(&old).is_ok());
    assert!(service.get_track(&up).is_ok());

    // Bandcamp delivers the same bytes with the purchase.
    let again = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));

    assert_eq!(again, up);
    assert!(gone(&service, &old), "the heal ran and merged the old copy");
    assert_eq!(track_count(&service, "p1"), 1);
}

#[test]
fn track_replace_is_unaffected_by_the_self_heal() {
    let (service, _d, _acid) = make_empty_service();
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let old_path = inbox.join("A - Song.flac");
    std::fs::write(&old_path, FIXTURE_S16_L8_TAGS).unwrap();
    let old = service.ingest_file_internal(&old_path, None, &[]).unwrap();
    let new_path = inbox.join("A - Song (new).flac");
    std::fs::write(&new_path, FIXTURE_S16_L8).unwrap();

    let resp = service.handle_request(LibraryRequest::TrackReplace {
        old_hash: old.clone(),
        new_file_path: new_path.to_string_lossy().to_string(),
    });

    let LibraryResponse::TrackReplaced { new_hash, .. } = resp else {
        panic!("expected TrackReplaced, got {resp:?}");
    };
    assert_ne!(new_hash, old);
    assert!(gone(&service, &old));
    assert!(service.get_track(&new_hash).is_ok());
    let replaced = replaces_targets(&service, &new_hash);
    assert_eq!(
        replaced.iter().filter(|h| *h == old.as_str()).count(),
        1,
        "{replaced:?}"
    );
}

#[test]
fn the_heal_merges_two_old_copies_of_one_purchase_and_carries_from_both() {
    let (service, _d, _acid) = make_empty_service();
    let o1 = seed_with_blob(&service, "o1", base(1, Some("p1"), 1));
    let o2 = seed_with_blob(&service, "o2", base(1, Some("p1"), 2));
    write(&service, &o1, vec![usr(bpm(128.0))]);
    write(
        &service,
        &o2,
        vec![usr(MusicValue::Key(
            Key::from_traditional("A Minor").unwrap(),
        ))],
    );
    let new = seed_with_blob(&service, "new", base(1, Some("p1"), 10));

    service.self_heal_after_ingest(&new);

    assert!(gone(&service, &o1));
    assert!(gone(&service, &o2));
    assert!(service.get_track(&new).is_ok());
    let replaced = replaces_targets(&service, &new);
    assert!(replaced.contains(&o1.as_str().to_owned()), "{replaced:?}");
    assert!(replaced.contains(&o2.as_str().to_owned()), "{replaced:?}");
    assert_eq!(count_in_acid(&service, &new, &bpm(128.0)), 1);
    assert_eq!(
        count_in_acid(
            &service,
            &new,
            &MusicValue::Key(Key::from_traditional("A Minor").unwrap())
        ),
        1
    );
    assert!(!blob_file(&service, &o1).exists());
    assert!(!blob_file(&service, &o2).exists());
}

#[test]
fn a_failed_self_heal_merge_does_not_fail_the_ingest() {
    let (service, _d, _acid) = make_empty_service();
    let old = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));

    // The old copy is retired after the candidates were found, so the merge refuses.
    let weak = Arc::downgrade(&service);
    let victim = old.clone();
    *service.merge_pre_write_hook.lock().unwrap() = Some(Box::new(move || {
        if let Some(service) = weak.upgrade() {
            retire(&service, &victim).unwrap();
        }
    }));

    let new = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));

    assert!(
        service.get_track(&new).is_ok(),
        "the ingest still succeeded"
    );
    assert!(old_blob(&service, &new).exists());
    assert!(replaces_targets(&service, &new).is_empty());
}

// ---------------------------------------------------------------------------
// Merge: the loser is left with no live fact but its plays (no ghost)
// ---------------------------------------------------------------------------

/// What a loser written by an older release carries, in every source kind the library
/// meets: measured (FilesystemScan), derived (Unknown), tags and a client, the user's
/// mark, and plays. The versions differ from the ones the merge retracts with.
fn ghost_loser_facts() -> Facts {
    let old = |tool: &str, origin: &str| FactSource::new(tool, "0.4.0", origin);
    let scan = || old("mdma-library", "FilesystemScan");
    let derived = || old("mdma-library", "Unknown");
    let tags = || old("test-client", "Client");
    let older_client = || FactSource::new("test-client", "0.3.0", "Client");
    let playback = || FactSource::new("mdma-playback", "0.4.0", "Playback");
    vec![
        (MusicValue::FilePath("x.flac".into()), scan()),
        (MusicValue::Format(music_facts::MusicFormat::Flac), scan()),
        (
            MusicValue::HasAlbumArt(music_facts::AlbumArtPresence::Present),
            scan(),
        ),
        (
            MusicValue::DurationSeconds(DurationSeconds::new(201)),
            scan(),
        ),
        (MusicValue::AddedAt(day(1)), scan()),
        (audio(1), derived()),
        (pcm(1), derived()),
        (
            MusicValue::CoverArtPath("cover-art/ghost.jpg".into()),
            derived(),
        ),
        (MusicValue::Title(Title::new("Ghost")), tags()),
        (album("Ghost Album"), tags()),
        (bpm(128.0), tags()),
        (MusicValue::ItemId("p1".into()), tags()),
        (MusicValue::ItemId("p1".into()), older_client()),
        usr(Mark::Default.fact_value(day(3))),
        (MusicValue::TrackStarted(StartReason::OnRequest), playback()),
        (MusicValue::TrackStopped(StopReason::OnSkip), playback()),
    ]
}

/// Facts as the stage2 ghost carried them: a `HasAlbumArt = true` from release 0.1.0
/// (the legacy boolean wire form, a scan origin with a `data` payload), and plays
/// recorded under the 8-character short key by older playback releases.
fn add_stage2_traces(service: &LibraryService, loser: &ContentHash) {
    use acid_client::FactEntry;
    std::thread::sleep(std::time::Duration::from_millis(3));
    service
        .acid_client
        .write_facts(
            loser.as_str(),
            &[FactEntry {
                value_json: r#"{"t":"HasAlbumArt","v":true}"#.into(),
                source_json: r#"{"tool":"mdma-library","version":"0.1.0","origin":{"type":"FilesystemScan","data":{"scan_time":"2026-01-01T00:00:00Z","inferred_source":null}}}"#.into(),
            }],
        )
        .unwrap();
    service.catch_up().unwrap();
    let short = ContentHash::new(&hash_key(loser.as_str())[..8]);
    for version in ["0.4.0", "0.6.1"] {
        let playback = FactSource::new("mdma-playback", version, "Playback");
        write(
            service,
            &short,
            vec![
                (
                    MusicValue::TrackStarted(StartReason::OnRequest),
                    playback.clone(),
                ),
                (MusicValue::TrackStopped(StopReason::OnSkip), playback),
            ],
        );
    }
}

/// The projection of the whole log of `entities`, as a restart would rebuild it.
fn projected_log(service: &LibraryService, entities: &[&str]) -> library_projection::Projection {
    let lines: Vec<String> = entities
        .iter()
        .flat_map(|e| service.acid_client.read_entity(e).unwrap())
        .collect();
    library_projection::project_lines(lines.iter().map(String::as_str))
}

/// The loser is no track in the log, in the live index or in the ACID replay, keeps no
/// live fact but its plays, and the winner shows the plays and the mark.
fn assert_loser_is_not_a_ghost(
    service: &LibraryService,
    loser: &ContentHash,
    winner: &ContentHash,
) {
    let short = &hash_key(loser.as_str())[..8];
    let projection = projected_log(service, &[loser.as_str(), winner.as_str(), short]);
    let tracks: Vec<String> = projection
        .tracks
        .iter()
        .map(|t| t.content_hash.as_str().to_owned())
        .collect();
    assert_eq!(tracks, vec![winner.to_string()], "projected tracks");

    let live: Vec<_> = asserted_in_acid(service, loser)
        .into_iter()
        .filter(|(v, _)| !is_play_event(v))
        .collect();
    assert!(live.is_empty(), "facts still live on the loser: {live:?}");

    assert!(gone(service, loser));
    assert_eq!(live_plays(service, loser), 2);
    assert_eq!(
        marked_hashes(service, Mark::Default),
        vec![winner.to_string()]
    );
}

/// The winner shows the latest play of the loser, under its full and its short key.
fn assert_winner_shows_short_key_plays(
    service: &LibraryService,
    loser: &ContentHash,
    winner: &ContentHash,
) {
    let short = ContentHash::new(&hash_key(loser.as_str())[..8]);
    let latest = |started: bool| {
        play_times(service, loser)
            .into_iter()
            .chain(play_times(service, &short))
            .filter(|t| t.0 == started)
            .map(|t| t.1)
            .max()
            .unwrap()
            .to_rfc3339()
    };
    assert_eq!(
        played(service, winner),
        (Some(latest(true)), Some(latest(false)))
    );
    let short_latest = play_times(service, &short)
        .into_iter()
        .filter(|t| t.0)
        .map(|t| t.1)
        .max()
        .unwrap()
        .to_rfc3339();
    assert_eq!(
        played(service, winner).0,
        Some(short_latest),
        "the short-key plays are the latest, so they must be what the winner shows"
    );
}

const GHOST: &str = "ec9ce8d0";
const KEEPER: &str = "4dfe138e";

fn long_hash(prefix: &str) -> ContentHash {
    hash(&prefix.repeat(8))
}

fn seed_ghost_pair(service: &LibraryService) -> (ContentHash, ContentHash) {
    let loser = seed(
        service,
        &long_hash(GHOST).as_str()[7..],
        ghost_loser_facts(),
    );
    add_stage2_traces(service, &loser);
    let winner = seed(
        service,
        &long_hash(KEEPER).as_str()[7..],
        [base(1, Some("p1"), 2), vec![src(pcm(1))]].concat(),
    );
    (loser, winner)
}

#[test]
fn a_dedup_merged_loser_with_a_realistic_fact_set_is_not_a_ghost() {
    let (service, _d, _acid) = make_empty_service();
    let (loser, winner) = seed_ghost_pair(&service);

    let (report, _) = apply(&service);

    assert_eq!(report.merged, 1, "{:?}", report.errors);
    assert_loser_is_not_a_ghost(&service, &loser, &winner);
}

#[test]
fn short_key_plays_of_a_dedup_merged_loser_show_on_the_winner() {
    let (service, _d, _acid) = make_empty_service();
    let (loser, winner) = seed_ghost_pair(&service);

    apply(&service);

    assert_winner_shows_short_key_plays(&service, &loser, &winner);
}

#[test]
fn a_replaced_track_with_a_realistic_fact_set_is_not_a_ghost() {
    let (service, _d, _acid) = make_empty_service();

    let (loser, winner) = replace_with_ghost_traces(&service);

    assert_loser_is_not_a_ghost(&service, &loser, &winner);
    assert_winner_shows_short_key_plays(&service, &loser, &winner);
}

/// `replace_with_facts`, with the stage2 traces added to the old track first.
fn replace_with_ghost_traces(service: &LibraryService) -> (ContentHash, ContentHash) {
    let inbox = service.music_dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let old_wav = inbox.join("Old Artist - Old Song.flac");
    write_test_flac(&old_wav, 5);
    let old = service.ingest_file_internal(&old_wav, None, &[]).unwrap();
    write(service, &old, ghost_loser_facts());
    add_stage2_traces(service, &old);
    let new_wav = inbox.join("New Artist - New Song.flac");
    write_test_flac(&new_wav, 7);
    let resp = service.handle_request(LibraryRequest::TrackReplace {
        old_hash: old.clone(),
        new_file_path: new_wav.to_string_lossy().to_string(),
    });
    let LibraryResponse::TrackReplaced { new_hash, .. } = resp else {
        panic!("expected TrackReplaced, got {resp:?}");
    };
    (old, new_hash)
}

/// Every line of the loser's own entity and its short key, to see nothing is written.
fn loser_log(service: &LibraryService, loser: &ContentHash) -> Vec<String> {
    [loser.as_str(), &hash_key(loser.as_str())[..8]]
        .iter()
        .flat_map(|e| service.acid_client.read_entity(e).unwrap())
        .collect()
}

#[test]
fn no_library_path_writes_facts_for_a_merged_loser_not_even_after_a_restart() {
    let (service, _d, _acid, addrs) = super::tests::make_empty_service_with_addrs();
    let (loser, winner) = seed_ghost_pair(&service);
    apply(&service);
    let log = loser_log(&service, &loser);

    // Startup backfills Format and cover art for every track that lacks them.
    let restarted = super::tests::restart_service(&addrs);
    assert_eq!(loser_log(&restarted, &loser), log, "startup backfill");
    run_backfill(&restarted, true);
    assert_eq!(loser_log(&restarted, &loser), log, "identity backfill");
    restarted.refresh_lineage().unwrap();
    assert!(gone(&restarted, &loser));
    assert_winner_shows_short_key_plays(&restarted, &loser, &winner);
}

// ---------------------------------------------------------------------------
// Unfinished merges: finding and finishing a ghost an older release left
// ---------------------------------------------------------------------------

/// A log shaped like the stage2 ghost: the loser's facts and plays (a legacy 0.1.0
/// `HasAlbumArt` among them), the winner's `Replaces(loser)` from a 0.4.0 merge, then
/// that merge's retracts of everything but the `HasAlbumArt` and the plays. With
/// `format_after`, a Format is derived for the loser after the merge; with `keep_path`,
/// the merge missed the loser's file path as well.
fn seed_stage2_ghost(
    service: &LibraryService,
    format_after: bool,
    keep_path: bool,
) -> (ContentHash, ContentHash) {
    let loser = seed(
        service,
        &long_hash(GHOST).as_str()[7..],
        ghost_loser_facts(),
    );
    add_stage2_traces(service, &loser);
    let merge = FactSource::new("mdma-dedup", "0.4.0", "Unknown");
    let winner = seed(
        service,
        &long_hash(KEEPER).as_str()[7..],
        [
            base(1, Some("p1"), 2),
            vec![
                src(pcm(1)),
                usr(Mark::Default.fact_value(day(3))),
                (MusicValue::Replaces(loser.clone()), merge),
            ],
        ]
        .concat(),
    );
    let missed: Facts = ghost_loser_facts()
        .into_iter()
        .filter(|(v, _)| !is_play_event(v) && !matches!(v, MusicValue::HasAlbumArt(_)))
        .filter(|(v, _)| !(keep_path && matches!(v, MusicValue::FilePath(_))))
        .collect();
    service
        .acid_client
        .retract_music_facts(&loser, &missed)
        .unwrap();
    service.catch_up().unwrap();
    if format_after {
        write(
            service,
            &loser,
            vec![(
                MusicValue::Format(music_facts::MusicFormat::Flac),
                FactSource::new("mdma-library", "0.4.0", "Unknown"),
            )],
        );
    }
    (loser, winner)
}

fn dedup_report(service: &LibraryService, apply: bool) -> crate::ipc::DedupScanReport {
    match service.handle_request(LibraryRequest::DedupScan { apply }) {
        LibraryResponse::DedupScan(r) => r,
        other => panic!("expected DedupScan, got {other:?}"),
    }
}

#[test]
fn the_dry_run_lists_an_unfinished_merge_with_its_leftover_facts() {
    let (service, _d, _acid) = make_empty_service();
    let (loser, winner) = seed_stage2_ghost(&service, true, false);

    let report = dedup_report(&service, false);

    assert!(report.applied.is_none());
    assert_eq!(report.unfinished.len(), 1, "{:?}", report.unfinished);
    let u = &report.unfinished[0];
    assert_eq!((&u.loser, u.winner.as_ref()), (&loser, Some(&winner)));
    let held = |attribute: &str, version: &str| {
        u.leftovers.iter().any(|l| {
            matches!(&l.value, OpenMusicValue::Known(v) if v.display_name() == attribute)
                && l.source.version == version
        })
    };
    assert!(held("HasAlbumArt", "0.4.0"));
    assert!(held("HasAlbumArt", "0.1.0"));
    assert!(held("Format", "0.4.0"));
    assert!(
        u.leftovers
            .iter()
            .all(|l| !matches!(&l.value, OpenMusicValue::Known(v) if is_play_event(v))),
        "plays are no leftovers: {:?}",
        u.leftovers
    );
    // Listing changes nothing.
    assert!(!gone(&service, &loser));
}

#[test]
fn apply_finishes_an_unfinished_merge_like_a_merge() {
    let (service, _d, _acid, addrs) = super::tests::make_empty_service_with_addrs();
    let (loser, winner) = seed_stage2_ghost(&service, true, false);
    assert!(
        !gone(&service, &loser),
        "the ghost is indexed as a track before"
    );

    let report = dedup_report(&service, true);

    let applied = report.applied.expect("apply report");
    assert_eq!((applied.finished, applied.merged), (1, 0), "{applied:?}");
    assert!(applied.errors.is_empty(), "{:?}", applied.errors);
    assert!(report.unfinished.is_empty());
    assert_loser_is_not_a_ghost(&service, &loser, &winner);
    assert_winner_shows_short_key_plays(&service, &loser, &winner);
    assert_eq!(
        asserted_in_acid(&service, &winner)
            .iter()
            .filter(|(v, _)| matches!(v, MusicValue::Replaces(_)))
            .count(),
        1,
        "no second Replaces"
    );
    assert!(dedup_report(&service, false).unfinished.is_empty());

    let restarted = super::tests::restart_service(&addrs);
    restarted.refresh_lineage().unwrap();
    assert!(gone(&restarted, &loser));
    assert_winner_shows_short_key_plays(&restarted, &loser, &winner);
}

#[test]
fn a_replaced_track_is_given_no_derived_fact_by_the_startup_backfills() {
    let (service, _d, _acid, addrs) = super::tests::make_empty_service_with_addrs();
    // No Format after the merge: only the leftover HasAlbumArt keeps the loser
    // indexed, with the file path the merge could not clear.
    let (loser, _winner) = seed_stage2_ghost(&service, false, true);
    let log = loser_log(&service, &loser);

    let restarted = super::tests::restart_service(&addrs);
    assert_eq!(loser_log(&restarted, &loser), log, "startup backfill");
    run_backfill(&restarted, true);
    assert_eq!(loser_log(&restarted, &loser), log, "identity backfill");
}

#[test]
fn applying_unfinished_merges_leaves_groups_that_need_confirmation_alone() {
    let (service, _d, _acid) = make_empty_service();
    let (loser, _winner) = seed_stage2_ghost(&service, true, false);
    let a = seed(&service, "a", base(7, Some("p1"), 1));
    let b = seed(&service, "b", base(7, Some("p2"), 2));

    let report = dedup_report(&service, true);

    assert_eq!(report.applied.unwrap().finished, 1);
    assert!(gone(&service, &loser));
    assert!(!gone(&service, &a) && !gone(&service, &b));
    assert_eq!(report.groups.len(), 1);
    assert!(!report.groups[0].is_automatic());
}

#[test]
fn a_loser_that_came_back_after_its_merge_is_not_an_unfinished_merge() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed(&service, "old", base(1, Some("p1"), 1));
    seed(&service, "new", base(1, Some("p1"), 2));
    apply(&service);
    // Ingested again after the merge: it was not live at the `Replaces`.
    write(&service, &old, base(1, Some("p1"), 3));

    assert!(!gone(&service, &old));
    assert!(dedup_report(&service, false).unfinished.is_empty());
}

/// A merge of `loser` into `winner` as an older release left it: `Replaces(loser)` on
/// the winner, then the retract of everything of the loser's but `keep`.
fn leave_unfinished(
    service: &LibraryService,
    winner: &ContentHash,
    loser: &ContentHash,
    loser_facts: Facts,
    keep: impl Fn(&MusicValue) -> bool,
) {
    let merge = FactSource::new("mdma-dedup", "0.4.0", "Unknown");
    write(
        service,
        winner,
        vec![(MusicValue::Replaces(loser.clone()), merge)],
    );
    let missed: Facts = loser_facts.into_iter().filter(|(v, _)| !keep(v)).collect();
    service
        .acid_client
        .retract_music_facts(loser, &missed)
        .unwrap();
    service.catch_up().unwrap();
}

#[test]
fn a_chain_of_unfinished_merges_converges_in_one_apply() {
    let (service, _d, _acid) = make_empty_service();
    let of = |n: u8, t: &str| vec![src(audio(n)), src(title(t)), src(bpm(100.0))];
    let l = seed(&service, "lll", of(11, "L"));
    let w = seed(&service, "www", of(12, "W"));
    // W replaces L, and both stay indexed through their bpm.
    leave_unfinished(&service, &w, &l, of(11, "L"), |v| {
        matches!(v, MusicValue::Bpm(_))
    });
    let w2 = seed(&service, "zzz", of(13, "W2"));
    // W2 replaces the ghost W, which is itself the winner of the ghost L.
    leave_unfinished(&service, &w2, &w, of(12, "W"), |v| {
        matches!(v, MusicValue::Bpm(_))
    });

    let dry = dedup_report(&service, false);
    assert_eq!(dry.unfinished.len(), 2, "{:?}", dry.unfinished);
    assert!(
        dry.unfinished
            .iter()
            .all(|u| u.winner.as_ref() == Some(&w2)),
        "every winner is the live head: {:?}",
        dry.unfinished
    );

    let report = dedup_report(&service, true);

    let applied = report.applied.expect("apply report");
    assert_eq!((applied.finished, applied.merged), (2, 0), "{applied:?}");
    assert!(applied.errors.is_empty(), "{:?}", applied.errors);
    assert!(report.unfinished.is_empty());
    assert!(gone(&service, &l) && gone(&service, &w));
    assert!(!gone(&service, &w2));
    for ancestor in [&w, &l] {
        assert_eq!(
            count_in_acid(&service, &w2, &MusicValue::Replaces(ancestor.clone())),
            1,
            "W2 replaces {ancestor} once"
        );
    }
    assert!(dedup_report(&service, true).applied.unwrap().finished == 0);
}

#[test]
fn a_ghost_that_is_still_in_a_duplicate_group_is_finished_not_merged_twice() {
    let (service, _d, _acid) = make_empty_service();
    let l = seed(
        &service,
        "lll",
        [base(1, Some("p1"), 1), vec![src(title("T"))]].concat(),
    );
    let w = seed(&service, "www", base(1, Some("p1"), 2));
    // The merge retracted the title only: the audio hash would keep L in W's group, but
    // a retired track is in no group (it can never be a winner), only in the findings.
    leave_unfinished(&service, &w, &l, vec![src(title("T"))], |_| false);
    let dry = dedup_report(&service, false);
    assert_eq!((dry.groups.len(), dry.unfinished.len()), (0, 1), "{dry:?}");

    let report = dedup_report(&service, true);

    let applied = report.applied.expect("apply report");
    assert_eq!((applied.finished, applied.merged), (1, 0), "{applied:?}");
    assert!(applied.errors.is_empty(), "{:?}", applied.errors);
    assert!(gone(&service, &l) && !gone(&service, &w));
    assert!(report.groups.is_empty() && report.unfinished.is_empty());
}

#[test]
fn a_retired_ghost_is_never_the_winner_of_a_merge() {
    let (service, _d, _acid) = make_empty_service();
    let ghost = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8_TAGS, Some("p1"));
    // Retired by an unfinished merge, with the newest AddedAt: it would win any group.
    let merge = FactSource::new("mdma-dedup", "0.4.0", "Unknown");
    seed(
        &service,
        "www",
        vec![src(audio(77)), (MusicValue::Replaces(ghost.clone()), merge)],
    );
    let newest = Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap();
    write(&service, &ghost, vec![src(MusicValue::AddedAt(newest))]);

    // An ingest of a re-downloaded copy does not self-heal into the ghost.
    let copy = ingest_item(&service, "A - Song.flac", FIXTURE_S16_L8, Some("p1"));
    assert!(!gone(&service, &copy), "the copy stays");
    assert!(replaces_targets(&service, &ghost).is_empty());
    assert!(
        !gone(&service, &ghost),
        "the ghost waits for the dedup apply"
    );

    // Nor does a direct merge, nor a confirmed one.
    let direct = service.merge_group(&ghost, std::slice::from_ref(&copy));
    assert_eq!(direct.merged, 0);
    assert!(
        direct
            .errors
            .iter()
            .any(|e| e.contains("retired by an unfinished merge")),
        "{:?}",
        direct.errors
    );
    let confirmed = service.handle_request(LibraryRequest::DedupMerge {
        winner: ghost.clone(),
        losers: vec![copy.clone()],
    });
    assert!(
        matches!(confirmed, LibraryResponse::Error(_)),
        "{confirmed:?}"
    );
    assert!(!gone(&service, &copy));
}

#[test]
fn a_merge_does_not_claim_an_ancestor_that_was_ingested_again() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed(&service, "aaa", base(1, Some("p1"), 1));
    let w = seed(&service, "www", base(1, Some("p1"), 2));
    apply(&service);
    assert!(gone(&service, &a));
    // A is ingested again, with another audio file, so it is a track of its own.
    write(&service, &a, vec![src(audio(5)), src(title("A again"))]);
    let w2 = seed(&service, "zzz", base(1, Some("p1"), 3));

    let (report, _) = apply(&service);

    assert_eq!((report.merged, report.finished), (1, 0), "{report:?}");
    assert!(gone(&service, &w) && !gone(&service, &w2));
    assert!(!gone(&service, &a), "A is still a track");
    assert_eq!(
        count_in_acid(&service, &w2, &MusicValue::Replaces(a.clone())),
        0,
        "W2 does not replace the track that came back"
    );
    assert_eq!(
        count_in_acid(&service, &w2, &MusicValue::Replaces(w.clone())),
        1
    );
    assert!(dedup_report(&service, false).unfinished.is_empty());
}

// ---------------------------------------------------------------------------
// The merge rule (ADR-013, amendment 2026-12-07): purchases absorb copies without
// an ItemId
// ---------------------------------------------------------------------------

/// A scan member: its name, its ItemIds, the day it was added and whether it is
/// soft-deleted.
type Member = (&'static str, &'static [&'static str], u32, bool);

fn scan_track(m: &Member) -> ScanTrack {
    let (name, ids, added_day, deleted) = *m;
    ScanTrack {
        hash: hash(name),
        title: None,
        artist: None,
        album: None,
        format: None,
        audio: Default::default(),
        added_at: Some(day(added_day)),
        item_id: ids.last().map(|s| s.to_string()),
        item_ids: ids.iter().map(|s| s.to_string()).collect(),
        deleted,
        purged: false,
        identities: vec![],
    }
}

#[test]
fn a_purged_member_is_never_the_winner_even_when_it_is_the_newest_with_an_item_id() {
    let mut purged = scan_track(&("a", &["p1"], 9, true));
    purged.purged = true;
    let other = scan_track(&("b", &["p1"], 1, false));
    let group = build_group(&[purged, other], &[0, 1]);
    assert_eq!(group.winner, hash("b"));
}

#[test]
fn build_group_decides_by_the_purchases_of_the_members_that_have_one() {
    use ConfirmationReason::{DifferentItemIds, NoItemId, SoftDeleted};
    // (case, members, reasons (empty = automatic), winner)
    let cases: &[(&str, &[Member], &[ConfirmationReason], &str)] = &[
        (
            "within one ItemId: the newest",
            &[("a", &["p1"], 1, false), ("b", &["p1"], 2, false)],
            &[],
            "b",
        ),
        (
            "one with, one without: the copy with the ItemId, though older",
            &[("a", &["p1"], 1, false), ("b", &[], 2, false)],
            &[],
            "a",
        ),
        (
            "two with, one without: the newest with",
            &[
                ("a", &["p1"], 1, false),
                ("b", &["p1"], 3, false),
                ("c", &[], 5, false),
            ],
            &[],
            "b",
        ),
        (
            "one with, two without",
            &[
                ("a", &["p1"], 1, false),
                ("b", &[], 2, false),
                ("c", &[], 3, false),
            ],
            &[],
            "a",
        ),
        (
            "neither has one: needs confirmation, the newest",
            &[("a", &[], 1, false), ("b", &[], 2, false)],
            &[NoItemId],
            "b",
        ),
        (
            "different ItemIds",
            &[("a", &["p1"], 1, false), ("b", &["p2"], 2, false)],
            &[DifferentItemIds],
            "b",
        ),
        (
            "different ItemIds plus one without: any ItemId before none",
            &[
                ("a", &["p1"], 1, false),
                ("b", &["p2"], 2, false),
                ("c", &[], 3, false),
            ],
            &[DifferentItemIds],
            "b",
        ),
        (
            "soft-deleted",
            &[("a", &["p1"], 1, false), ("b", &["p1"], 2, true)],
            &[SoftDeleted],
            "b",
        ),
        (
            "ties go to the lowest hash among the copies with the ItemId",
            &[
                ("b", &["p1"], 2, false),
                ("a", &["p1"], 2, false),
                ("c", &[], 9, false),
            ],
            &[],
            "a",
        ),
    ];
    for (case, members, reasons, winner) in cases {
        let tracks: Vec<ScanTrack> = members.iter().map(scan_track).collect();
        let component: Vec<usize> = (0..tracks.len()).collect();

        let group = build_group(&tracks, &component);

        let expected = if reasons.is_empty() {
            DedupDisposition::Automatic
        } else {
            DedupDisposition::NeedsConfirmation {
                reasons: reasons.iter().map(|&r| r.into()).collect(),
            }
        };
        assert_eq!(group.disposition, expected, "{case}");
        assert_eq!(group.winner, hash(winner), "{case}");
        assert_eq!(group.members[0].hash, hash(winner), "{case}: winner first");
    }
}

#[test]
fn the_source_of_a_merged_track_is_the_winners_own() {
    assert_eq!(
        carry_rule(&MusicValue::Source("upload".into())),
        CarryRule::Skip
    );
}

/// A purchase copy and an upload of the same samples, linked only by PcmHash: the
/// upload is newer, has no ItemId, and was converted from an AIFF.
fn seed_purchase_and_upload(service: &LibraryService) -> (ContentHash, ContentHash) {
    let purchase = seed_with_blob(
        service,
        "purchase",
        [
            base(1, Some("p1"), 1),
            vec![
                src(pcm(7)),
                src(MusicValue::Source("bandcamp".into())),
                src(MusicValue::EncodedFrom(ContentHash::new("sha256:wavsrc"))),
            ],
        ]
        .concat(),
    );
    let upload = seed_with_blob(
        service,
        "upload",
        [
            base(2, None, 5),
            vec![
                src(pcm(7)),
                src(MusicValue::Source("upload".into())),
                src(MusicValue::EncodedFrom(ContentHash::new("sha256:aiffsrc"))),
                src(MusicValue::TrackStarted(StartReason::OnRequest)),
            ],
        ]
        .concat(),
    );
    (purchase, upload)
}

#[test]
fn the_heal_merges_a_pcm_linked_upload_into_the_purchase_copy_even_when_older() {
    let (service, _d, _acid) = make_empty_service();
    let (purchase, upload) = seed_purchase_and_upload(&service);

    let live = service.self_heal_after_ingest(&upload);

    assert_eq!(live, purchase, "the ItemId copy wins");
    assert!(gone(&service, &upload));
    assert!(replaces_targets(&service, &purchase).contains(&upload.as_str().to_owned()));
    let source = |s: &str| count_in_acid(&service, &purchase, &MusicValue::Source(s.into()));
    assert_eq!((source("bandcamp"), source("upload")), (1, 0));
    assert_eq!(
        count_in_acid(&service, &purchase, &MusicValue::ItemId("p1".into())),
        1
    );
    for src_hash in ["sha256:wavsrc", "sha256:aiffsrc"] {
        let encoded = MusicValue::EncodedFrom(ContentHash::new(src_hash));
        assert_eq!(
            count_in_acid(&service, &purchase, &encoded),
            1,
            "{src_hash}"
        );
    }
    assert!(
        played(&service, &purchase).0.is_some(),
        "the upload's plays follow Replaces"
    );
}

#[test]
fn the_heal_leaves_pcm_linked_copies_alone_when_neither_has_an_item_id() {
    let (service, _d, _acid) = make_empty_service();
    let a = seed_with_blob(
        &service,
        "aaa",
        [base(1, None, 1), vec![src(pcm(7))]].concat(),
    );
    let b = seed_with_blob(
        &service,
        "bbb",
        [base(2, None, 2), vec![src(pcm(7))]].concat(),
    );

    assert_eq!(service.self_heal_after_ingest(&b), b);

    assert!(service.is_live(&a) && service.is_live(&b));
    assert!(replaces_targets(&service, &b).is_empty());
}

#[test]
fn a_third_member_with_another_item_id_blocks_the_heal() {
    let (service, _d, _acid) = make_empty_service();
    let (purchase, upload) = seed_purchase_and_upload(&service);
    // Linked to the upload by AudioHash, from another purchase.
    let other = seed_with_blob(&service, "other", base(2, Some("p2"), 3));

    service.self_heal_after_ingest(&upload);

    assert!(service.is_live(&purchase) && service.is_live(&upload) && service.is_live(&other));
    assert!(replaces_targets(&service, &purchase).is_empty());
}

#[test]
fn a_soft_deleted_member_blocks_the_heal() {
    let (service, _d, _acid) = make_empty_service();
    let (purchase, upload) = seed_purchase_and_upload(&service);
    let mut deleted = base(1, Some("p1"), 2);
    deleted.push(usr(MusicValue::Deleted { timestamp: day(6) }));
    let hidden = seed_with_blob(&service, "hidden", deleted);

    service.self_heal_after_ingest(&upload);

    assert!(service.is_live(&purchase) && service.is_live(&upload) && service.is_live(&hidden));
    assert!(replaces_targets(&service, &purchase).is_empty());
}

#[test]
fn a_soft_deleted_new_track_merges_nothing() {
    let (service, _d, _acid) = make_empty_service();
    let purchase = seed_with_blob(&service, "purchase", base(1, Some("p1"), 1));
    let mut deleted = base(1, None, 2);
    deleted.push(usr(MusicValue::Deleted { timestamp: day(6) }));
    let hidden = seed_with_blob(&service, "hidden", deleted);

    assert_eq!(service.self_heal_after_ingest(&hidden), hidden);

    assert!(service.is_live(&purchase) && service.is_live(&hidden));
    assert!(replaces_targets(&service, &purchase).is_empty());
    assert!(replaces_targets(&service, &hidden).is_empty());
}

#[test]
fn the_heal_follows_a_two_hop_link_and_merges_all_three_into_the_purchase() {
    let (service, _d, _acid) = make_empty_service();
    // P (ItemId) is linked to X by PcmHash only; `new` to X by AudioHash only.
    let p = seed_with_blob(
        &service,
        "ppp",
        [base(1, Some("p1"), 1), vec![src(pcm(7))]].concat(),
    );
    let x = seed_with_blob(
        &service,
        "xxx",
        [base(2, None, 2), vec![src(pcm(7))]].concat(),
    );
    let new = seed_with_blob(&service, "new", base(2, None, 3));

    assert_eq!(service.self_heal_after_ingest(&new), p);

    assert!(gone(&service, &x) && gone(&service, &new));
    let replaced = replaces_targets(&service, &p);
    assert!(replaced.contains(&x.as_str().to_owned()), "{replaced:?}");
    assert!(replaced.contains(&new.as_str().to_owned()), "{replaced:?}");
}

// ---------------------------------------------------------------------------
// Fact kinds this build does not know (ADR-053 §7)
// ---------------------------------------------------------------------------

/// The line of an unknown fact `{"t": tag, "v": value}` that `source` wrote.
fn unknown_line(
    tag: &str,
    value: serde_json::Value,
    source: FactSource,
    operation: stainless_facts::Operation,
) -> String {
    serde_json::to_string(&stainless_facts::Fact::new(
        hash("unknown_line"),
        stainless_facts::UnknownAttribute {
            t: tag.into(),
            v: value,
        },
        day(1),
        source,
        operation,
    ))
    .unwrap()
}

fn unknown_values(lines: &[String]) -> Vec<(String, serde_json::Value)> {
    super::dedup::live_unknown_facts(lines)
        .into_iter()
        .map(|u| (u.value.t, u.value.v))
        .collect()
}

/// A retract cancels an unknown assertion when it names the same JSON value (whatever
/// the key order; `1` is not `1.0`, as writers emit canonical JSON) from the same
/// source (any version of it).
#[rstest::rstest]
#[case::same_value_in_another_key_order(
    json!({"n": 1, "a": "x"}), json!({"a": "x", "n": 1}), service_source(), true
)]
#[case::another_version_of_the_same_source(
    json!({"n": 1}),
    json!({"n": 1}),
    FactSource::new("mdma-recordings", "9.9.9", "Unknown"),
    true
)]
#[case::another_value(json!({"n": 1}), json!({"n": 2}), service_source(), false)]
#[case::one_is_not_one_point_zero(json!(1), json!(1.0), service_source(), false)]
#[case::another_source(
    json!({"n": 1}), json!({"n": 1}), FactSource::new("other-tool", "1.0.0", "Unknown"), false
)]
fn a_retract_of_an_unknown_fact_matches_by_its_json_value_and_source(
    #[case] asserted: serde_json::Value,
    #[case] retracted: serde_json::Value,
    #[case] retracted_by: FactSource,
    #[case] cancels: bool,
) {
    use stainless_facts::Operation::{Assert, Retract};
    let lines = vec![
        unknown_line(
            "recordings.take",
            asserted.clone(),
            service_source(),
            Assert,
        ),
        unknown_line("recordings.take", retracted, retracted_by, Retract),
    ];

    let live = unknown_values(&lines);

    let expected = if cancels {
        vec![]
    } else {
        vec![("recordings.take".to_owned(), asserted)]
    };
    assert_eq!(live, expected);
}

#[test]
fn malformed_output_and_non_facts_are_not_live() {
    use stainless_facts::Operation::Assert;
    let lines = vec![
        unknown_line("FileTag", json!("kept"), service_source(), Assert),
        unknown_line("Bad.Key.here", json!(1), service_source(), Assert),
        unknown_line("Service", json!({"k": "nodot"}), service_source(), Assert),
        "not a fact".to_owned(),
    ];

    assert_eq!(
        unknown_values(&lines),
        vec![("FileTag".to_owned(), json!("kept"))]
    );
}

// The open carry plan (known values by their rule, service kinds united by JSON value,
// newer library kinds never carried).

fn live_open(
    value: OpenMusicValue,
    source: FactSource,
    timestamp: u32,
) -> LiveFact<OpenMusicValue> {
    LiveFact {
        value,
        source,
        timestamp: day(timestamp),
    }
}

fn open_unknown(tag: &str, value: serde_json::Value) -> OpenMusicValue {
    stainless_facts::Attr::Unknown(stainless_facts::UnknownAttribute {
        t: tag.into(),
        v: value,
    })
}

#[test]
fn the_carry_plan_unites_service_kinds_by_json_value_with_their_own_source() {
    let winner = vec![live_open(
        open_unknown("recordings.take", json!({"n": 1, "a": "x"})),
        service_source(),
        1,
    )];
    let losers = vec![vec![
        live_open(
            open_unknown("recordings.take", json!({"a": "x", "n": 1})),
            service_source(),
            2,
        ),
        live_open(
            open_unknown("recordings.take", json!({"n": 2})),
            service_source(),
            3,
        ),
    ]];

    let plan = super::dedup::plan_carry(&winner, &losers);

    assert_eq!(
        plan,
        vec![(
            open_unknown("recordings.take", json!({"n": 2})),
            service_source()
        )]
    );
}

#[test]
fn the_carry_plan_never_carries_a_newer_library_kind_or_a_skipped_known_one() {
    let losers = vec![vec![
        live_open(open_unknown("FileTag", json!(1)), service_source(), 2),
        live_open(
            stainless_facts::Attr::Known(MusicValue::FilePath("x.flac".into())),
            client_source(),
            2,
        ),
    ]];

    assert_eq!(super::dedup::plan_carry(&[], &losers), vec![]);
}

#[test]
fn the_carry_plan_keeps_the_rules_of_the_known_values() {
    let known = stainless_facts::Attr::Known;
    let winner = vec![live_open(known(title("Old")), client_source(), 1)];
    let losers = vec![vec![
        live_open(known(title("New")), client_source(), 5),
        live_open(known(MusicValue::ItemId("p9".into())), client_source(), 4),
    ]];

    let plan = super::dedup::plan_carry(&winner, &losers);

    assert_eq!(
        plan,
        vec![
            (known(title("New")), client_source()),
            (known(MusicValue::ItemId("p9".into())), client_source()),
        ]
    );
}

#[test]
fn a_merge_carries_a_service_fact_to_the_winner_and_retracts_it_on_the_loser() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed(&service, "old", base(1, Some("p1"), 1));
    let winner = seed(&service, "new", base(1, Some("p1"), 2));
    let take = serde_json::json!({"n": 1});
    write_unknown(&service, &loser, "recordings.take", take.clone());

    let (report, _) = apply(&service);

    assert_eq!(report.merged, 1, "{report:?}");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(gone(&service, &loser));
    assert!(
        unknown_in_acid(&service, &loser).is_empty(),
        "no live fact left on the loser"
    );
    assert_eq!(
        unknown_in_acid(&service, &winner),
        vec![("recordings.take".to_owned(), take)]
    );
    // It keeps the service's own source, not the merge's.
    let lines = service.acid_client.read_entity(winner.as_str()).unwrap();
    let carried = super::dedup::live_unknown_facts(&lines);
    assert!(carried[0].source.same_source(&service_source()));
}

#[test]
fn a_merge_carries_a_service_fact_the_winner_already_holds_once() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed(&service, "old", base(1, Some("p1"), 1));
    let winner = seed(&service, "new", base(1, Some("p1"), 2));
    let take = serde_json::json!({"n": 1});
    write_unknown(&service, &loser, "recordings.take", take.clone());
    write_unknown(&service, &winner, "recordings.take", take.clone());

    apply(&service);

    assert_eq!(
        unknown_in_acid(&service, &winner),
        vec![("recordings.take".to_owned(), take)]
    );
}

#[test]
fn a_hard_replace_retracts_the_loser_service_fact() {
    let (service, _d, _acid) = make_empty_service();
    let take = serde_json::json!({"n": 1});

    let (old, resp) = replace_response(&service, vec![], &[("recordings.take", take.clone())]);

    let LibraryResponse::TrackReplaced { new_hash, .. } = resp else {
        panic!("expected TrackReplaced, got {resp:?}");
    };
    assert!(gone(&service, &old));
    assert!(unknown_in_acid(&service, &old).is_empty());
    assert_eq!(
        unknown_in_acid(&service, &new_hash),
        vec![("recordings.take".to_owned(), take)]
    );
}

#[test]
fn a_merge_whose_loser_holds_a_newer_library_kind_is_refused_and_writes_nothing() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed(&service, "old", base(1, Some("p1"), 1));
    let winner = seed(&service, "new", base(1, Some("p1"), 2));
    write_unknown(&service, &loser, "FileTag", serde_json::json!({"k": 1}));
    let before = (
        service.acid_client.read_entity(winner.as_str()).unwrap(),
        service.acid_client.read_entity(loser.as_str()).unwrap(),
    );

    let confirmed = service.handle_request(LibraryRequest::DedupMerge {
        winner: winner.clone(),
        losers: vec![loser.clone()],
    });

    assert!(
        matches!(
            &confirmed,
            LibraryResponse::Error(ProtocolError::FactKindTooNew { hash, kind })
                if kind == "FileTag" && *hash == loser.to_string()
        ),
        "{confirmed:?}"
    );
    let (report, _) = apply(&service);
    assert_eq!(report.merged, 0, "{report:?}");
    assert!(
        report.errors.iter().any(|e| e.contains("FileTag")),
        "{:?}",
        report.errors
    );
    assert!(!gone(&service, &loser));
    let after = (
        service.acid_client.read_entity(winner.as_str()).unwrap(),
        service.acid_client.read_entity(loser.as_str()).unwrap(),
    );
    assert_eq!(after, before, "nothing was written");
}

#[test]
fn a_replace_whose_old_track_holds_a_newer_library_kind_is_refused_before_ingesting() {
    let (service, _d, _acid) = make_empty_service();

    let (old, resp) = replace_response(
        &service,
        vec![],
        &[("FileTag", serde_json::json!({"k": 1}))],
    );

    assert!(
        matches!(
            &resp,
            LibraryResponse::Error(ProtocolError::FactKindTooNew { hash, kind })
                if kind == "FileTag" && *hash == old.to_string()
        ),
        "{resp:?}"
    );
    assert!(!gone(&service, &old));
    assert_eq!(
        service.tracks.lock().unwrap().len(),
        1,
        "the new file stays out"
    );
    assert_eq!(unknown_in_acid(&service, &old).len(), 1);
}

#[test]
fn a_merge_unites_service_facts_across_losers_once_each() {
    let (service, _d, _acid) = make_empty_service();
    let first = seed(&service, "first", base(1, Some("p1"), 1));
    let second = seed(&service, "second", base(1, Some("p1"), 2));
    let winner = seed(&service, "winner", base(1, Some("p1"), 3));
    write_unknown(&service, &first, "recordings.take", json!({"n": 1}));
    write_unknown(&service, &first, "recordings.take", json!({"n": 2}));
    write_unknown(&service, &second, "recordings.take", json!({"n": 1}));
    write_unknown(&service, &second, "recordings.take", json!({"n": 3}));

    let (report, _) = apply(&service);

    assert_eq!(report.merged, 2, "{report:?}");
    assert!(gone(&service, &first) && gone(&service, &second));
    assert!(unknown_in_acid(&service, &first).is_empty());
    assert!(unknown_in_acid(&service, &second).is_empty());
    let mut held: Vec<String> = unknown_in_acid(&service, &winner)
        .into_iter()
        .map(|(_, v)| v.to_string())
        .collect();
    held.sort();
    assert_eq!(held, vec![r#"{"n":1}"#, r#"{"n":2}"#, r#"{"n":3}"#]);
}

#[test]
fn a_service_wrapper_fact_is_carried_and_retracted_like_a_dotted_kind() {
    let (service, _d, _acid) = make_empty_service();
    let loser = seed(&service, "old", base(1, Some("p1"), 1));
    let winner = seed(&service, "new", base(1, Some("p1"), 2));
    let parts = json!({"k": "recordings.parts", "v": [1, 2]});
    write_unknown(&service, &loser, "Service", parts.clone());

    let (report, _) = apply(&service);

    assert_eq!(report.merged, 1, "{report:?}");
    assert!(unknown_in_acid(&service, &loser).is_empty());
    assert_eq!(
        unknown_in_acid(&service, &winner),
        vec![("Service".to_owned(), parts)]
    );
}

#[test]
fn a_merge_that_stopped_before_the_retire_is_finished_with_its_service_fact() {
    let (service, _d, _acid) = make_empty_service();
    let old = seed(
        &service,
        "old",
        [base(1, Some("p1"), 1), vec![usr(bpm(128.0))]].concat(),
    );
    let new = seed(&service, "new", base(1, Some("p1"), 2));
    let take = json!({"n": 1});
    write_unknown(&service, &old, "recordings.take", take.clone());
    // The carry and `Replaces` are durable (one batch); the retire never ran.
    let carry = service
        .plan_group_carry(&new, std::slice::from_ref(&old))
        .unwrap();
    let gate = service.retire_gate.lock().unwrap();
    service
        .write_merge_facts(
            &service.acid_client,
            &gate,
            &new,
            &old,
            vec![],
            &test_sources().dedup,
            carry,
        )
        .unwrap();
    drop(gate);
    assert_eq!(dedup_report(&service, false).unfinished.len(), 1);

    let report = dedup_report(&service, true);

    let applied = report.applied.expect("apply report");
    assert_eq!(applied.finished, 1, "{applied:?}");
    assert!(gone(&service, &old));
    assert!(unknown_in_acid(&service, &old).is_empty());
    assert_eq!(
        unknown_in_acid(&service, &new),
        vec![("recordings.take".to_owned(), take)],
        "carried once"
    );
}

#[test]
fn finishing_unfinished_merges_goes_on_past_a_loser_with_a_newer_kind() {
    let (service, _d, _acid) = make_empty_service();
    let of = |n: u8, t: &str| vec![src(audio(n)), src(title(t)), src(bpm(100.0))];
    let blocked = seed(&service, "blocked", of(11, "B"));
    let free = seed(&service, "free", of(13, "F"));
    let winner = seed(&service, "winner", of(12, "W"));
    write_unknown(&service, &blocked, "FileTag", json!(1));
    for loser in [&blocked, &free] {
        let facts = if *loser == blocked {
            of(11, "B")
        } else {
            of(13, "F")
        };
        leave_unfinished(&service, &winner, loser, facts, |v| {
            matches!(v, MusicValue::Bpm(_))
        });
    }
    assert_eq!(dedup_report(&service, false).unfinished.len(), 2);

    let applied = dedup_report(&service, true).applied.expect("apply report");

    assert_eq!(applied.finished, 1, "{applied:?}");
    assert!(
        applied.errors.iter().any(|e| e.contains("FileTag")),
        "{:?}",
        applied.errors
    );
    assert!(gone(&service, &free));
    assert!(!gone(&service, &blocked), "the blocked loser is left alone");
}

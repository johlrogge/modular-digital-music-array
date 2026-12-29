//! The committed fixtures (`tests/fixtures/*.json`) are the wire shapes of the rekordbox import
//! protocol. Each is read into the typed value it stands for, and that value is written back to
//! the same JSON, so a fixture cannot drift from the types. The console's JS tests read the files.

use pretty_assertions::assert_eq;
use rekordbox_import_report::{
    Change, ChangeAction, ChangeWhy, FactKind, Kinds, MetadataField, MissingReason, Mode, Orphaned,
    PlaylistId, PlaylistSelection, Section, Selection, SkipKind, TrackRef,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::fmt::Debug;
use usb_protocol::*;

/// `text` reads as `expected`, and `expected` writes as the same JSON.
fn check<T: Serialize + DeserializeOwned + PartialEq + Debug>(name: &str, text: &str, expected: T) {
    let read: T = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(read, expected, "{name}");
    let written = serde_json::to_value(&expected).unwrap();
    let fixture: Value = serde_json::from_str(text).unwrap();
    assert_eq!(written, fixture, "{name} written back");
}

fn plan_id() -> PlanId {
    PlanId::new(7)
}

fn warm() -> PlaylistId {
    PlaylistId::new(["Sets", "2026", "Warm"])
}

fn track(who: &str, artist: Option<&str>, title: &str, id: u32, location: &str) -> TrackRef {
    TrackRef {
        who: who.into(),
        artist: artist.map(Into::into),
        title: title.into(),
        rekordbox_id: id,
        location: location.into(),
    }
}

fn title() -> TrackRef {
    track(
        "Artist - Title",
        Some("Artist"),
        "Title",
        11,
        "/Contents/Artist/title.flac",
    )
}

#[test]
fn the_requests_read_and_write_as_their_fixtures() {
    check(
        "plan",
        include_str!("fixtures/plan_request_rekordbox.json"),
        ImportRequest::PlanRekordbox {
            device: "CDJ_RB_HW1".parse().unwrap(),
        },
    );
    check(
        "start",
        include_str!("fixtures/start_request_rekordbox.json"),
        ImportRequest::StartRekordbox {
            device: "CDJ_RB_HW1".parse().unwrap(),
            plan_id: plan_id(),
            selection: Selection {
                playlists: PlaylistSelection::Only(vec![warm(), PlaylistId::new(["Peak"])]),
                orphaned: Orphaned::Only(vec![3, 9]),
                mode: Mode::Import(Kinds {
                    cues: false,
                    audio: true,
                    ..Kinds::default()
                }),
                ..Selection::default()
            },
        },
    );
    check(
        "start all, some first",
        include_str!("fixtures/start_request_rekordbox_all.json"),
        ImportRequest::StartRekordbox {
            device: "CDJ_RB_HW1".parse().unwrap(),
            plan_id: plan_id(),
            selection: Selection {
                playlists: PlaylistSelection::All {
                    first: vec![PlaylistId::new(["Peak"]), warm()],
                },
                orphaned: Orphaned::All,
                mode: Mode::Import(Kinds {
                    energy: false,
                    audio: false,
                    ..Kinds::default()
                }),
                ..Selection::default()
            },
        },
    );
    check(
        "start, some tracks left out",
        include_str!("fixtures/start_request_rekordbox_exclude.json"),
        ImportRequest::StartRekordbox {
            device: "CDJ_RB_HW1".parse().unwrap(),
            plan_id: plan_id(),
            selection: excluding_two(),
        },
    );
    // a selection without exclusions is written as it always was
    assert!(!include_str!("fixtures/start_request_rekordbox.json").contains("exclude"));
    check(
        "start, the probable tracks checked too",
        include_str!("fixtures/start_request_rekordbox_verify.json"),
        ImportRequest::StartRekordbox {
            device: "CDJ_RB_HW1".parse().unwrap(),
            plan_id: plan_id(),
            selection: Selection {
                mode: Mode::Import(Kinds {
                    audio: true,
                    ..Kinds::default()
                }),
                verify_probable: true,
                ..Selection::default()
            },
        },
    );
    // and without the check, as it always was
    assert!(!include_str!("fixtures/start_request_rekordbox.json").contains("verify_probable"));
    check(
        "plan page",
        include_str!("fixtures/plan_page_request.json"),
        ImportRequest::PlanPage {
            plan_id: plan_id(),
            section: PlanSection::PlaylistTracks(warm()),
            offset: 100,
            limit: 50,
        },
    );
}

/// Everything, audio too, with the tracks 42 and 7 left out.
fn excluding_two() -> Selection {
    Selection {
        mode: Mode::Import(Kinds {
            audio: true,
            ..Kinds::default()
        }),
        exclude: vec![42, 7],
        ..Selection::default()
    }
}

fn page(section: PlanSection, offset: usize, rows: PlanRows) -> ImportResponse {
    ImportResponse::Page {
        plan_id: plan_id(),
        section,
        offset,
        rows,
    }
}

#[test]
fn every_section_answers_with_its_fixture() {
    check(
        "playlists",
        include_str!("fixtures/page_playlists.json"),
        page(
            PlanSection::Playlists,
            0,
            PlanRows::Playlists(Page {
                total: 120,
                items: vec![
                    PlaylistRow {
                        id: warm(),
                        mdma_name: "Warm".into(),
                        replaces: true,
                        in_library: 2,
                        not_in_library: 1,
                        missing: 1,
                    },
                    PlaylistRow {
                        id: PlaylistId::new(["Peak"]),
                        mdma_name: "Peak".into(),
                        replaces: false,
                        in_library: 2,
                        not_in_library: 0,
                        missing: 0,
                    },
                ],
            }),
        ),
    );
    check(
        "playlist tracks",
        include_str!("fixtures/page_playlist_tracks.json"),
        page(
            PlanSection::PlaylistTracks(warm()),
            0,
            PlanRows::PlaylistTracks(Page {
                total: 4,
                items: vec![
                    TrackRow {
                        track: title(),
                        state: TrackState::InLibrary {
                            how: LibraryMatch::SameFile,
                        },
                    },
                    TrackRow {
                        track: track("Untitled", None, "Untitled", 12, "/Contents/untitled.mp3"),
                        state: TrackState::NotInLibrary,
                    },
                    TrackRow {
                        track: track(
                            "Gone - Away",
                            Some("Gone"),
                            "Away",
                            13,
                            "/Contents/Gone/away.mp3",
                        ),
                        state: TrackState::Missing {
                            reason: MissingReason::Deleted,
                        },
                    },
                ],
            }),
        ),
    );
    check(
        "orphaned",
        include_str!("fixtures/page_orphaned.json"),
        page(
            PlanSection::Orphaned,
            0,
            PlanRows::Orphaned(Page {
                total: 1,
                items: vec![TrackRow {
                    track: track(
                        "Loner - In No Playlist",
                        Some("Loner"),
                        "In No Playlist",
                        3,
                        "/Contents/Loner/x.flac",
                    ),
                    state: TrackState::InLibrary {
                        how: LibraryMatch::DifferentFile,
                    },
                }],
            }),
        ),
    );
    check(
        "changes",
        include_str!("fixtures/page_changes.json"),
        page(
            PlanSection::Changes(Section::BeatGrid),
            0,
            PlanRows::Changes(Page {
                total: 30,
                items: vec![Change::Grid {
                    track: title(),
                    entity: "sha256:aa".into(),
                    action: ChangeAction::Write,
                    old: Some("first beat 156 ms, 128.00 bpm, 4/bar".into()),
                    new: Some("first beat 0 ms, 128.00 bpm, 4/bar".into()),
                    via: Some("rekordbox stick".into()),
                    why: ChangeWhy::SourceOfTruth,
                }],
            }),
        ),
    );
    check(
        "metadata changes",
        include_str!("fixtures/page_changes_metadata.json"),
        page(
            PlanSection::Changes(Section::Metadata),
            0,
            PlanRows::Changes(Page {
                total: 19,
                items: vec![
                    Change::Value {
                        track: title(),
                        entity: "sha256:aa".into(),
                        kind: FactKind::Metadata(MetadataField::AlbumArtist),
                        action: ChangeAction::Write,
                        old: None,
                        new: Some("Various".into()),
                        why: None,
                    },
                    Change::Value {
                        track: title(),
                        entity: "sha256:aa".into(),
                        kind: FactKind::Metadata(MetadataField::Comment),
                        action: ChangeAction::Conflict,
                        old: Some("Nice".into()),
                        new: None,
                        why: Some(ChangeWhy::CopiesDisagree { copies: 2 }),
                    },
                ],
            }),
        ),
    );
    // #250 C4: a cue written, and a track whose adopted cues the import left alone.
    check(
        "cue changes",
        include_str!("fixtures/page_changes_cues.json"),
        page(
            PlanSection::Changes(Section::Cue),
            0,
            PlanRows::Changes(Page {
                total: 2,
                items: vec![
                    Change::Value {
                        track: title(),
                        entity: "sha256:aa".into(),
                        kind: FactKind::Cue,
                        action: ChangeAction::Write,
                        old: None,
                        new: Some("Cue Memory @1000ms".into()),
                        why: None,
                    },
                    Change::Value {
                        track: title(),
                        entity: "sha256:bb".into(),
                        kind: FactKind::Cue,
                        action: ChangeAction::KeptMdma,
                        old: None,
                        new: None,
                        why: None,
                    },
                ],
            }),
        ),
    );
    check(
        "bucket",
        include_str!("fixtures/page_bucket.json"),
        page(
            PlanSection::Bucket(BucketKind::Skipped(SkipKind::Purged)),
            0,
            PlanRows::Bucket(Page {
                total: 1,
                items: vec![TrackRow {
                    track: track("Bin - Old", Some("Bin"), "Old", 20, "/Contents/Bin/old.mp3"),
                    state: TrackState::Missing {
                        reason: MissingReason::Purged,
                    },
                }],
            }),
        ),
    );
    check(
        "unlisted audio",
        include_str!("fixtures/page_unlisted_audio.json"),
        page(
            PlanSection::UnlistedAudio,
            0,
            PlanRows::UnlistedAudio(Page {
                total: 1,
                items: vec![UnlistedAudioRow {
                    path: "Contents/Stray/loose.mp3".into(),
                    bytes: 7_340_032,
                }],
            }),
        ),
    );
    // An offset past the end is an empty page with the true total.
    check(
        "past the end",
        include_str!("fixtures/page_past_the_end.json"),
        page(
            PlanSection::Orphaned,
            1000,
            PlanRows::Orphaned(Page {
                total: 1,
                items: vec![],
            }),
        ),
    );
}

fn status(rekordbox: Option<RekordboxPlanSummary>, kind: PlanKind) -> UsbImportStatus {
    UsbImportStatus {
        phase: ImportPhase::Planned,
        device: removable_media::KernelName::new("sda1").unwrap(),
        label: "CDJ_RB_HW1".into(),
        note: None,
        plan_id: Some(plan_id()),
        progress: ImportProgress::default(),
        plan: None,
        imported: 0,
        failed: 0,
        failures: vec![],
        error: None,
        job: 3,
        acknowledged: false,
        rekordbox,
        kind,
        all_sent: false,
        failure: None,
    }
}

#[test]
fn a_planned_rekordbox_status_carries_the_summary() {
    let summary = RekordboxPlanSummary {
        exported: Some("2026-12-01".parse().unwrap()),
        playlists: 120,
        orphaned: 1,
        buckets: BucketCounts {
            total: 46,
            same_file: 40,
            different_file: 0,
            deleted: 1,
            purged: 0,
            not_in_library: 5,
            ..BucketCounts::default()
        },
        changes: [
            (Section::Bpm, 12),
            (Section::Key, 10),
            (Section::BeatGrid, 30),
            (Section::Cue, 25),
            (Section::Energy, 8),
            (Section::Metadata, 19),
        ]
        .into_iter()
        .map(|(kind, count)| KindCount { kind, count })
        .collect(),
        default_kinds: Kinds {
            audio: true,
            ..Kinds::default()
        },
        bytes_not_in_library: 52_428_800,
        unlisted_audio: 1,
        takes_exclude: true,
        takes_verify: true,
    };
    check(
        "status",
        include_str!("fixtures/status_rekordbox.json"),
        ImportResponse::Status {
            status: Some(status(Some(summary), PlanKind::Rekordbox)),
            lines: vec!["plan 7: 46 tracks, 5 not in the library".into()],
        },
    );
    // a node from before exclusions says nothing of them: it does not take them
    let mut older: Value =
        serde_json::from_str(include_str!("fixtures/status_rekordbox.json")).unwrap();
    older["status"]["rekordbox"]
        .as_object_mut()
        .unwrap()
        .remove("takes_exclude");
    let ImportResponse::Status {
        status: Some(status),
        ..
    } = serde_json::from_value(older).unwrap()
    else {
        panic!("a status");
    };
    assert!(!status.rekordbox.unwrap().takes_exclude);
    // nor does one from before the probable tier say it checks them
    let mut older: Value =
        serde_json::from_str(include_str!("fixtures/status_rekordbox.json")).unwrap();
    older["status"]["rekordbox"]
        .as_object_mut()
        .unwrap()
        .remove("takes_verify");
    let ImportResponse::Status {
        status: Some(status),
        ..
    } = serde_json::from_value(older).unwrap()
    else {
        panic!("a status");
    };
    assert!(!status.rekordbox.unwrap().takes_verify);
}

#[test]
fn a_rekordbox_status_says_when_all_audio_is_sent() {
    let sent = UsbImportStatus {
        phase: ImportPhase::Copying,
        progress: ImportProgress {
            files_done: 40,
            files_total: 46,
            bytes_done: 52_428_800,
            bytes_total: 52_428_800,
            converting: 3,
            ..ImportProgress::default()
        },
        imported: 39,
        failed: 1,
        failures: vec![usb_protocol::FileFailure {
            name: "Gone - Away".into(),
            reason: "unreadable".into(),
        }],
        all_sent: true,
        ..status(None, PlanKind::Rekordbox)
    };
    check(
        "all sent",
        include_str!("fixtures/status_rekordbox_sent.json"),
        ImportResponse::Status {
            status: Some(sent),
            lines: vec![
                "40/46 tracks: 3 converting, 39 applied, 1 broken; audio 50.0 MiB of 50.0 MiB"
                    .into(),
                "All audio is sent: the stick may be removed; conversions and facts go on".into(),
                "Playlist Warm written".into(),
            ],
        },
    );
    // false is left out, and a status without it (a music import, an older node) reads as false
    let planned: ImportResponse =
        serde_json::from_str(include_str!("fixtures/status_rekordbox.json")).unwrap();
    assert!(!include_str!("fixtures/status_rekordbox.json").contains("all_sent"));
    match planned {
        ImportResponse::Status {
            status: Some(status),
            ..
        } => assert!(!status.all_sent),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_plan_of_a_drive_that_is_no_rekordbox_stick_fails_with_a_typed_failure() {
    let message = "not a rekordbox stick: CDJ_RB_HW1 has no PIONEER/rekordbox/export.pdb";
    check(
        "not a stick",
        include_str!("fixtures/status_not_a_stick.json"),
        ImportResponse::Status {
            status: Some(UsbImportStatus {
                phase: ImportPhase::Failed,
                plan_id: None,
                error: Some(message.into()),
                failure: Some(JobFailure::NotRekordboxStick),
                ..status(None, PlanKind::Rekordbox)
            }),
            lines: vec![format!("failed: {message}")],
        },
    );
    // a failure a newer node makes up reads as unknown; none is left out
    let read: JobFailure = serde_json::from_str("\"melted\"").unwrap();
    assert_eq!(read, JobFailure::Unknown);
    assert!(!include_str!("fixtures/status_rekordbox.json").contains("\"failure\""));
}

#[test]
fn a_music_status_is_written_without_rekordbox_and_kind() {
    let mut music = status(None, PlanKind::Music);
    music.phase = ImportPhase::Copying;
    music.device = removable_media::KernelName::new("sda2").unwrap();
    music.label = "MUSIC".into();
    music.plan_id = Some(PlanId::new(5));
    music.progress = ImportProgress {
        files_done: 3,
        files_total: 9,
        bytes_done: 30,
        bytes_total: 90,
        bytes_per_sec: 10,
        current: Some("MUSIC/a.flac".into()),
        converting: 0,
        cache_hits: 0,
    };
    music.imported = 2;
    music.job = 4;
    check(
        "music status",
        include_str!("fixtures/status_music.json"),
        ImportResponse::Status {
            status: Some(music),
            lines: vec!["copying 3/9 files".into()],
        },
    );
}

#[test]
fn the_refusals_of_the_rekordbox_requests_read_and_write_as_their_fixtures() {
    let refused = |error| ImportResponse::Refused { error };
    check(
        "unsupported",
        include_str!("fixtures/refusal_unsupported.json"),
        refused(ImportRefusal::Unsupported {
            what: "import a rekordbox stick".into(),
        }),
    );
    check(
        "not rekordbox",
        include_str!("fixtures/refusal_not_rekordbox.json"),
        refused(ImportRefusal::NotRekordbox),
    );
    check(
        "unknown playlist",
        include_str!("fixtures/refusal_unknown_playlist.json"),
        refused(ImportRefusal::UnknownPlaylist {
            id: PlaylistId::new(["Sets", "Nope"]),
        }),
    );
}

#[test]
fn a_refusal_a_newer_node_makes_up_reads_as_unknown() {
    let read: ImportResponse =
        serde_json::from_str(include_str!("fixtures/refusal_from_a_newer_node.json")).unwrap();
    assert_eq!(
        read,
        ImportResponse::Refused {
            error: ImportRefusal::Unknown
        }
    );
}

#[test]
fn the_sections_roundtrip_by_name() {
    for (section, json) in [
        (PlanSection::Playlists, r#""playlists""#),
        (PlanSection::Orphaned, r#""orphaned""#),
        (PlanSection::UnlistedAudio, r#""unlisted_audio""#),
        (PlanSection::Changes(Section::Cue), r#"{"changes":"cue"}"#),
        (
            PlanSection::Changes(Section::Metadata),
            r#"{"changes":"metadata"}"#,
        ),
        (
            PlanSection::Bucket(BucketKind::SameFile),
            r#"{"bucket":"same_file"}"#,
        ),
        (
            PlanSection::Bucket(BucketKind::Skipped(SkipKind::Deleted)),
            r#"{"bucket":{"skipped":"deleted"}}"#,
        ),
        (
            PlanSection::Bucket(BucketKind::SameAudio),
            r#"{"bucket":"same_audio"}"#,
        ),
        (
            PlanSection::Bucket(BucketKind::SameTrack),
            r#"{"bucket":"same_track"}"#,
        ),
        (PlanSection::Bucket(BucketKind::New), r#"{"bucket":"new"}"#),
        (
            PlanSection::Bucket(BucketKind::Restore),
            r#"{"bucket":"restore"}"#,
        ),
        (
            PlanSection::Bucket(BucketKind::Ambiguous),
            r#"{"bucket":"ambiguous"}"#,
        ),
        (
            PlanSection::Bucket(BucketKind::Broken),
            r#"{"bucket":"broken"}"#,
        ),
    ] {
        assert_eq!(serde_json::to_string(&section).unwrap(), json);
        assert_eq!(serde_json::from_str::<PlanSection>(json).unwrap(), section);
    }
}

/// A request of an older client names the buckets as it did; one of a newer client reads as an
/// unknown bucket (which the node refuses: see ADR-057).
#[test]
fn a_bucket_section_reads_the_old_names_and_a_newer_one_as_unknown() {
    let read = |json: &str| serde_json::from_str::<PlanSection>(json).unwrap();
    assert_eq!(
        read(r#"{"bucket":"different_file"}"#),
        PlanSection::Bucket(BucketKind::SameTrack)
    );
    assert_eq!(
        read(r#"{"bucket":"not_in_library"}"#),
        PlanSection::Bucket(BucketKind::New)
    );
    assert_eq!(
        read(r#"{"bucket":{"teleported":[1]}}"#),
        PlanSection::Bucket(BucketKind::Unknown)
    );
}

#[test]
fn the_music_requests_and_statuses_are_what_they_were_before_rekordbox() {
    let plan: ImportRequest = serde_json::from_str(r#"{"op":"Plan","device":"sda"}"#).unwrap();
    assert_eq!(
        plan,
        ImportRequest::Plan {
            device: "sda".parse().unwrap()
        }
    );
    assert_eq!(
        serde_json::to_string(&plan).unwrap(),
        r#"{"op":"Plan","device":"sda"}"#
    );
    // A status without `rekordbox` and `kind` is a music import.
    let mut json: Value =
        serde_json::from_str(include_str!("fixtures/status_rekordbox.json")).unwrap();
    let object = json["status"].as_object_mut().unwrap();
    object.remove("rekordbox");
    object.remove("kind");
    match serde_json::from_value::<ImportResponse>(json).unwrap() {
        ImportResponse::Status {
            status: Some(status),
            ..
        } => assert_eq!((status.rekordbox, status.kind), (None, PlanKind::Music)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_report_from_before_the_track_names_read_with_none() {
    let old: TrackRef =
        serde_json::from_str(r#"{"who":"A - B","rekordbox_id":1,"location":"/a.mp3"}"#).unwrap();
    assert_eq!((old.artist, old.title.as_str()), (None, ""));
}

#[test]
fn the_page_limit_is_bounded() {
    assert_eq!(MAX_PAGE, 500);
}

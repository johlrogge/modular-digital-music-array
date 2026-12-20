//! The plan of a rekordbox stick as the node keeps it (ADR-057, amendment 2026-12-11 (b)): an
//! immutable snapshot of what is true of the stick and the library, read in pages.
//!
//! Every track is in the bucket the instant estimate puts it in (L0 and the node's hash cache:
//! no file is read for a plan), and the changes are those of the dry run over every playlist and
//! every orphan with every kind on: the rows never say what a selection would do, so one plan
//! serves every selection.

use std::collections::{HashMap, HashSet};

use pioneer_import::StickCollection;
use playlist_import::SanitizedPlaylistName;
use rekordbox_import::ladder::{estimate_of, plan_estimate, Probe};
use rekordbox_import_report::{
    Change, ImportReport, Kinds, MissingReason, Mode, Orphaned, PlaylistId, PlaylistSelection,
    Section, Selection, TrackRef,
};
use usb_protocol::{
    BucketCounts, BucketKind, ImportRefusal, KindCount, LibraryMatch, Page, PlanRows, PlanSection,
    PlaylistRow, RekordboxPlanSummary, TrackRow, TrackState, UnlistedAudioRow, MAX_PAGE,
};

/// One track of the stick, as the plan has it.
#[derive(Debug, Clone)]
struct Planned {
    row: TrackRow,
    kind: BucketKind,
}

/// The plan of a stick: its rows by section, and its numbers.
#[derive(Debug)]
pub(crate) struct StickPlan {
    /// The tracks, in collection order.
    tracks: Vec<Planned>,
    playlists: Vec<PlaylistRow>,
    /// The entries of each playlist (same order as `playlists`), in playlist order.
    entries: Vec<Vec<TrackRow>>,
    /// Tracks in no playlist, in collection order (indexes into `tracks`).
    orphaned: Vec<usize>,
    /// Every change of the dry run, in the order the tracks were visited.
    changes: Vec<Change>,
    unlisted: Vec<UnlistedAudioRow>,
    summary: RekordboxPlanSummary,
}

/// Everything, as the plan is made of: every playlist, every orphan, every kind.
pub(crate) fn everything() -> Selection {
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

/// What a track of the stick is to the library, from its estimated bucket.
fn state_of(kind: BucketKind, missing: Option<MissingReason>) -> TrackState {
    match missing {
        None if kind == BucketKind::SameTrack => TrackState::InLibrary {
            how: LibraryMatch::DifferentFile,
        },
        None => TrackState::InLibrary {
            how: LibraryMatch::SameFile,
        },
        Some(MissingReason::NotInLibrary) => TrackState::NotInLibrary,
        Some(reason) => TrackState::Missing { reason },
    }
}

/// A playlist entry the stick has no track for.
fn absent(rekordbox_id: u32) -> TrackRow {
    TrackRow {
        track: TrackRef {
            who: format!("rekordbox track {rekordbox_id}"),
            artist: None,
            title: String::new(),
            rekordbox_id,
            location: String::new(),
        },
        state: TrackState::Missing {
            reason: MissingReason::Absent,
        },
    }
}

/// The MDMA playlist a rekordbox playlist becomes.
fn mdma_name(name: &str) -> String {
    SanitizedPlaylistName::new(name)
        .map(|n| n.name().as_str().to_string())
        .unwrap_or_else(|_| name.to_string())
}

/// The sections a change count is given for, in this order.
const SECTIONS: [Section; 6] = [
    Section::Bpm,
    Section::Key,
    Section::BeatGrid,
    Section::Cue,
    Section::Energy,
    Section::Metadata,
];

impl StickPlan {
    /// The plan of `collection`, whose tracks the instant estimate saw as `probes` (in
    /// collection order), whose dry run over [`everything`] is `report`, against a library that
    /// has the playlists `existing`. `unlisted` is the audio on the stick that the pdb does not
    /// list.
    pub(crate) fn new(
        collection: &StickCollection,
        probes: &[Probe],
        report: &ImportReport,
        existing: &HashSet<String>,
        unlisted: Vec<UnlistedAudioRow>,
    ) -> Self {
        let tracks: Vec<Planned> = probes
            .iter()
            .map(|probe| {
                let (kind, missing) = estimate_of(probe);
                Planned {
                    row: TrackRow {
                        track: probe.track.clone(),
                        state: state_of(kind, missing),
                    },
                    kind,
                }
            })
            .collect();
        let by_id: HashMap<u32, usize> = tracks
            .iter()
            .enumerate()
            .map(|(at, t)| (t.row.track.rekordbox_id, at))
            .collect();
        let entries: Vec<Vec<TrackRow>> = collection
            .playlists
            .iter()
            .map(|playlist| {
                playlist
                    .track_ids
                    .iter()
                    .map(|id| {
                        by_id
                            .get(id)
                            .map_or_else(|| absent(*id), |at| tracks[*at].row.clone())
                    })
                    .collect()
            })
            .collect();
        let playlists = collection
            .playlists
            .iter()
            .zip(&entries)
            .map(|(playlist, rows)| {
                let name = mdma_name(&playlist.name);
                let count =
                    |f: fn(&TrackState) -> bool| rows.iter().filter(|r| f(&r.state)).count();
                PlaylistRow {
                    id: PlaylistId(playlist.path.clone()),
                    replaces: existing.contains(&name),
                    mdma_name: name,
                    in_library: count(|s| matches!(s, TrackState::InLibrary { .. })),
                    not_in_library: count(|s| matches!(s, TrackState::NotInLibrary)),
                    missing: count(|s| matches!(s, TrackState::Missing { .. })),
                }
            })
            .collect();
        let listed: HashSet<u32> = collection
            .playlists
            .iter()
            .flat_map(|p| p.track_ids.iter().copied())
            .collect();
        let orphaned: Vec<usize> = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| !listed.contains(&t.row.track.rekordbox_id))
            .map(|(at, _)| at)
            .collect();
        let changes = report.changes.clone();
        let estimate = plan_estimate(&everything(), &collection.playlists, probes);
        let summary = RekordboxPlanSummary {
            exported: None,
            playlists: collection.playlists.len(),
            orphaned: orphaned.len(),
            buckets: BucketCounts::of(tracks.iter().map(|t| t.kind)),
            changes: SECTIONS
                .iter()
                .map(|&kind| KindCount {
                    kind,
                    count: changes
                        .iter()
                        .filter(|c| c.kind().section() == kind)
                        .count(),
                })
                .filter(|c| c.count > 0)
                .collect(),
            default_kinds: Kinds {
                audio: estimate.to_bring_in > 0,
                ..Kinds::default()
            },
            bytes_not_in_library: estimate.bytes,
            unlisted_audio: unlisted.len(),
            // the job leaves out what `Selection::exclude` names
            takes_exclude: true,
            // the job skips probable tracks unread and checks them when asked
            takes_verify: true,
        };
        Self {
            tracks,
            playlists,
            entries,
            orphaned,
            changes,
            unlisted,
            summary,
        }
    }

    pub(crate) fn summary(&self) -> &RekordboxPlanSummary {
        &self.summary
    }

    /// Whether the plan has a playlist with this id.
    pub(crate) fn has_playlist(&self, id: &PlaylistId) -> bool {
        self.playlists.iter().any(|p| p.id == *id)
    }

    /// The rows of `section` from `offset`, at most `limit` (clamped to [`MAX_PAGE`]).
    pub(crate) fn page(
        &self,
        section: &PlanSection,
        offset: usize,
        limit: usize,
    ) -> Result<PlanRows, ImportRefusal> {
        Ok(match section {
            PlanSection::Playlists => PlanRows::Playlists(slice(&self.playlists, offset, limit)),
            PlanSection::PlaylistTracks(id) => {
                let at = self
                    .playlists
                    .iter()
                    .position(|p| p.id == *id)
                    .ok_or_else(|| ImportRefusal::UnknownPlaylist { id: id.clone() })?;
                PlanRows::PlaylistTracks(slice(&self.entries[at], offset, limit))
            }
            PlanSection::Orphaned => {
                let rows: Vec<TrackRow> = self
                    .orphaned
                    .iter()
                    .map(|at| self.tracks[*at].row.clone())
                    .collect();
                PlanRows::Orphaned(slice(&rows, offset, limit))
            }
            PlanSection::Changes(kind) => {
                let rows: Vec<Change> = self
                    .changes
                    .iter()
                    .filter(|c| c.kind().section() == *kind)
                    .cloned()
                    .collect();
                PlanRows::Changes(slice(&rows, offset, limit))
            }
            PlanSection::Bucket(BucketKind::Unknown) => {
                return Err(ImportRefusal::Unsupported {
                    what: "page a bucket of a newer node".to_string(),
                })
            }
            PlanSection::Bucket(kind) => {
                let rows: Vec<TrackRow> = self
                    .tracks
                    .iter()
                    .filter(|t| t.kind == *kind)
                    .map(|t| t.row.clone())
                    .collect();
                PlanRows::Bucket(slice(&rows, offset, limit))
            }
            PlanSection::UnlistedAudio => {
                PlanRows::UnlistedAudio(slice(&self.unlisted, offset, limit))
            }
        })
    }
}

/// The rows of `rows` from `offset`, at most `limit` (clamped to [`MAX_PAGE`]); none past the end.
fn slice<T: Clone>(rows: &[T], offset: usize, limit: usize) -> Page<T> {
    Page {
        total: rows.len(),
        items: rows
            .iter()
            .skip(offset)
            .take(limit.min(MAX_PAGE))
            .cloned()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pioneer_import::StickTrack;
    use pretty_assertions::assert_eq;
    use rekordbox_import::ladder::{L0Facts, Stat};
    use rekordbox_import::test_support::rb;
    use rekordbox_import::track_ref;
    use rekordbox_import_report::{ChangeAction, FactKind};
    use rekordbox_xml::RekordboxPlaylist;
    use track_matcher::{MatchConfidence, MatchResult, NoMatchReason};

    fn entity(c: char) -> library_ipc_client::ContentHash {
        library_ipc_client::ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    fn stick_track(id: u32, title: &str) -> StickTrack {
        let mut track = rb(title, 0);
        track.track_id = id;
        // (the estimate counts the tracks that name one file once, by location)
        track.location = format!("file:///mnt/stick/Contents/{title}.aiff");
        StickTrack {
            track,
            audio_path: format!("/Contents/{title}.aiff"),
        }
    }

    /// Tracks 1 (matched by metadata), 2 (new), 3 (no file on the stick) and 4 (new, in no
    /// playlist); the playlist "Set" lists 2, 1, 3 and 9 (no track of the stick).
    fn collection() -> StickCollection {
        StickCollection {
            tracks: vec![
                stick_track(1, "Known"),
                stick_track(2, "Fresh"),
                stick_track(3, "Gone"),
                stick_track(4, "Loner"),
            ],
            playlists: vec![RekordboxPlaylist {
                name: "Set".into(),
                path: vec!["Sets".into(), "Set".into()],
                track_ids: vec![2, 1, 3, 9],
            }],
            warnings: vec![],
        }
    }

    fn probes(collection: &StickCollection) -> Vec<Probe> {
        collection
            .tracks
            .iter()
            .map(|t| {
                let (stat, meta) = match t.track.track_id {
                    1 => (
                        Stat::Present { bytes: 10 },
                        MatchResult::Definitive(entity('a'), MatchConfidence::ArtistTitleDuration),
                    ),
                    3 => (
                        Stat::Absent,
                        MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle),
                    ),
                    _ => (
                        Stat::Present { bytes: 100 },
                        MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle),
                    ),
                };
                Probe {
                    track: track_ref(&t.track),
                    l0: L0Facts {
                        meta,
                        ..L0Facts::unprobed(stat)
                    },
                    cached: None,
                }
            })
            .collect()
    }

    fn grid_change(collection: &StickCollection) -> Change {
        Change::Value {
            track: track_ref(&collection.tracks[0].track),
            entity: entity('a').as_str().to_string(),
            kind: FactKind::Bpm,
            action: ChangeAction::Write,
            old: None,
            new: Some("128.00".into()),
            why: None,
        }
    }

    fn plan() -> StickPlan {
        let collection = collection();
        let report = ImportReport {
            changes: vec![grid_change(&collection)],
            ..ImportReport::default()
        };
        StickPlan::new(
            &collection,
            &probes(&collection),
            &report,
            &HashSet::new(),
            vec![UnlistedAudioRow {
                path: "Contents/Stray/x.mp3".into(),
                bytes: 7,
            }],
        )
    }

    fn rows(rows: PlanRows) -> Vec<(u32, TrackState)> {
        match rows {
            PlanRows::PlaylistTracks(page) | PlanRows::Orphaned(page) | PlanRows::Bucket(page) => {
                page.items
                    .into_iter()
                    .map(|r| (r.track.rekordbox_id, r.state))
                    .collect()
            }
            other => panic!("expected track rows, got {other:?}"),
        }
    }

    #[test]
    fn the_summary_counts_buckets_changes_and_what_is_to_bring_in() {
        let plan = plan();
        let summary = plan.summary();
        assert_eq!(summary.playlists, 1);
        assert_eq!(summary.orphaned, 1);
        assert_eq!(
            (
                summary.buckets.total,
                summary.buckets.different_file,
                summary.buckets.not_in_library,
                summary.buckets.broken
            ),
            (4, 1, 2, 1)
        );
        assert_eq!(
            summary.changes,
            [KindCount {
                kind: Section::Bpm,
                count: 1
            }]
        );
        assert!(summary.default_kinds.audio);
        assert_eq!(summary.bytes_not_in_library, 200);
        assert_eq!(summary.unlisted_audio, 1);
    }

    #[test]
    fn a_playlist_lists_every_entry_in_order_an_absent_one_included() {
        let plan = plan();
        let set = PlaylistId::new(["Sets", "Set"]);
        assert_eq!(
            rows(plan.page(&PlanSection::PlaylistTracks(set), 0, 10).unwrap()),
            [
                (2, TrackState::NotInLibrary),
                (
                    1,
                    TrackState::InLibrary {
                        how: LibraryMatch::DifferentFile
                    }
                ),
                (
                    3,
                    TrackState::Missing {
                        reason: MissingReason::Absent
                    }
                ),
                (
                    9,
                    TrackState::Missing {
                        reason: MissingReason::Absent
                    }
                ),
            ]
        );
        match plan.page(&PlanSection::Playlists, 0, 10).unwrap() {
            PlanRows::Playlists(page) => {
                let row = &page.items[0];
                assert_eq!((row.in_library, row.not_in_library, row.missing), (1, 1, 2));
                assert_eq!(row.mdma_name, "Set");
            }
            other => panic!("expected playlists, got {other:?}"),
        }
    }

    #[test]
    fn orphans_buckets_and_changes_are_paged_from_the_snapshot() {
        let plan = plan();
        assert_eq!(
            rows(plan.page(&PlanSection::Orphaned, 0, 10).unwrap()),
            [(4, TrackState::NotInLibrary)]
        );
        assert_eq!(
            rows(
                plan.page(&PlanSection::Bucket(BucketKind::New), 0, 10)
                    .unwrap()
            )
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
            [2, 4]
        );
        match plan
            .page(&PlanSection::Changes(Section::Bpm), 0, 10)
            .unwrap()
        {
            PlanRows::Changes(page) => assert_eq!(page.total, 1),
            other => panic!("expected changes, got {other:?}"),
        }
        match plan
            .page(&PlanSection::Changes(Section::Key), 0, 10)
            .unwrap()
        {
            PlanRows::Changes(page) => assert_eq!(page.total, 0),
            other => panic!("expected changes, got {other:?}"),
        }
    }

    #[test]
    fn a_page_is_clamped_to_the_most_an_answer_holds_and_empty_past_the_end() {
        let rows: Vec<u32> = (0..(MAX_PAGE as u32 + 20)).collect();
        let page = slice(&rows, 10, usize::MAX);
        assert_eq!((page.total, page.items.len()), (MAX_PAGE + 20, MAX_PAGE));
        assert_eq!(page.items[0], 10);
        let past = slice(&rows, MAX_PAGE + 100, 5);
        assert_eq!((past.total, past.items.len()), (MAX_PAGE + 20, 0));
    }

    #[test]
    fn an_unknown_bucket_and_an_unknown_playlist_are_refused() {
        let plan = plan();
        assert!(matches!(
            plan.page(&PlanSection::Bucket(BucketKind::Unknown), 0, 10),
            Err(ImportRefusal::Unsupported { .. })
        ));
        assert_eq!(
            plan.page(
                &PlanSection::PlaylistTracks(PlaylistId::new(["Set"])),
                0,
                10
            ),
            Err(ImportRefusal::UnknownPlaylist {
                id: PlaylistId::new(["Set"])
            })
        );
    }
}

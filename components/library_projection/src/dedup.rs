//! The pure part of the duplicate scan (ADR-013): which live tracks are duplicates of
//! each other, how a group is decided and who wins. The library service merges what
//! this finds; the scan and the self-heal at ingest both go through
//! [`duplicate_groups`], so the same members give the same decision.
//!
//! A duplicate group is a connected component of live tracks that share an AudioHash
//! v1 or a PcmHash v1.

use crate::{IndexedTrackInfo, LineageLog};
use chrono::{DateTime, Utc};
use library_ipc_protocol::{
    AudioProperties, ConfirmationReason, DedupDisposition, DedupGroup, DedupMember, DedupUsage,
    FileFormat,
};
use music_facts::{ContentHash, MusicFormat};
use std::collections::{BTreeSet, HashMap};

/// What the scan needs to know about one indexed track.
pub struct ScanTrack {
    pub hash: ContentHash,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub format: Option<MusicFormat>,
    pub audio: AudioProperties,
    pub added_at: Option<DateTime<Utc>>,
    /// Display only: the last-wins scalar. Matching uses `item_ids`.
    pub item_id: Option<String>,
    /// Every ItemId in the provenance (a merge unions them).
    pub item_ids: BTreeSet<String>,
    pub deleted: bool,
    /// Its audio was purged (ADR-055): it can never be a winner, whatever else it has.
    pub purged: bool,
    /// Identity keys. The hash strings carry their version prefix, so equal keys are
    /// equal hashes of the same version; the kind keeps AudioHash and PcmHash apart.
    pub identities: Vec<String>,
}

impl From<&IndexedTrackInfo> for ScanTrack {
    fn from(t: &IndexedTrackInfo) -> Self {
        ScanTrack {
            hash: t.content_hash.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            format: t.format(),
            audio: t.audio,
            added_at: t.added_at,
            item_id: t.item_id.clone(),
            item_ids: t.item_ids().map(str::to_owned).collect(),
            deleted: t.is_hidden(),
            purged: t.is_purged(),
            identities: t
                .audio_hashes()
                .map(|h| format!("audio:{h}"))
                .chain(t.pcm_hashes().map(|h| format!("pcm:{h}")))
                .collect(),
        }
    }
}

/// Connected components (of two or more tracks) of the "shares an identity key" relation.
pub fn duplicate_components(tracks: &[ScanTrack]) -> Vec<Vec<usize>> {
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }

    let mut parent: Vec<usize> = (0..tracks.len()).collect();
    let mut owner: HashMap<&str, usize> = HashMap::new();
    for (i, t) in tracks.iter().enumerate() {
        for key in &t.identities {
            match owner.get(key.as_str()) {
                Some(&j) => {
                    let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                    if a != b {
                        parent[a] = b;
                    }
                }
                None => {
                    owner.insert(key, i);
                }
            }
        }
    }

    let mut components: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    for i in 0..tracks.len() {
        let root = find(&mut parent, i);
        components.entry(root).or_default().push(i);
    }
    components.into_values().filter(|c| c.len() > 1).collect()
}

/// Decide one component: its disposition, its members and its winner.
pub fn build_group(tracks: &[ScanTrack], component: &[usize]) -> DedupGroup {
    let mut members: Vec<&ScanTrack> = component.iter().map(|&i| &tracks[i]).collect();

    // A track's ItemIds are a set (a confirmed merge unions them), so the purchases
    // agree when one id is common to every member that has any.
    let mut with_ids = members.iter().filter(|m| !m.item_ids.is_empty());
    let shared: BTreeSet<&str> = match with_ids.next() {
        Some(first) => with_ids.fold(
            first.item_ids.iter().map(String::as_str).collect(),
            |common, m| {
                common
                    .into_iter()
                    .filter(|id| m.item_ids.contains(*id))
                    .collect()
            },
        ),
        None => BTreeSet::new(),
    };
    // Members without an ItemId join the purchase of the members that have one.
    let any_item_id = members.iter().any(|m| !m.item_ids.is_empty());
    let mut reasons = Vec::new();
    if any_item_id && shared.is_empty() {
        reasons.push(ConfirmationReason::DifferentItemIds.into());
    }
    if !any_item_id {
        reasons.push(ConfirmationReason::NoItemId.into());
    }
    if members.iter().any(|m| m.deleted) {
        reasons.push(ConfirmationReason::SoftDeleted.into());
    }

    // Winner first: members with an ItemId before those without, then the newest;
    // ties go to the lowest hash. When the group is automatic, every member with an
    // ItemId holds a common one, so "has an ItemId" is "is in the purchase". When the
    // group has no common ItemId (it needs confirmation) the suggestion prefers any
    // ItemId over none. The order is the same in both cases.
    //
    // Only the first two steps say a copy is better (`quality`, lower is better): a
    // purged member (no audio left) is never the winner while another can be, and one
    // with an ItemId beats one without. Newest and lowest hash only break ties.
    let quality = |m: &ScanTrack| (m.purged, m.item_ids.is_empty());
    members.sort_by(|a, b| {
        quality(a)
            .cmp(&quality(b))
            .then_with(|| crate::newest_first((&a.added_at, &a.hash), (&b.added_at, &b.hash)))
    });

    let winner = members[0];
    // Where the library is in doubt (the group needs confirmation) every copy as good
    // as the winner on `quality` could be the best, so each starts as kept.
    let automatic = reasons.is_empty();
    let as_good_as_winner = |m: &ScanTrack| quality(m) == quality(winner);

    DedupGroup {
        winner: winner.hash.clone(),
        disposition: if automatic {
            DedupDisposition::Automatic
        } else {
            DedupDisposition::NeedsConfirmation { reasons }
        },
        members: members
            .iter()
            .map(|m| DedupMember {
                hash: m.hash.clone(),
                title: m.title.clone(),
                album: m.album.clone(),
                added: m.added_at.map(|d| d.to_rfc3339()),
                item_id: m.item_id.clone(),
                deleted: m.deleted,
                artist: m.artist.clone(),
                format: m.format.map(FileFormat::from),
                audio: m.audio,
                // Deciding a group needs none of it; `add_usage` adds it for a person to read.
                usage: None,
                preselected: m.hash == winner.hash || (!automatic && as_good_as_winner(m)),
            })
            .collect(),
    }
}

/// Every duplicate group among the live tracks of `tracks` (retired tracks, the
/// unfinished merges, are in no group), automatic groups first, then by winner.
pub fn duplicate_groups(tracks: &[IndexedTrackInfo]) -> Vec<DedupGroup> {
    let scan: Vec<ScanTrack> = tracks
        .iter()
        .filter(|t| !t.is_retired())
        .map(ScanTrack::from)
        .collect();
    let mut groups: Vec<DedupGroup> = duplicate_components(&scan)
        .iter()
        .map(|c| build_group(&scan, c))
        .collect();
    groups.sort_by(|a, b| {
        b.is_automatic()
            .cmp(&a.is_automatic())
            .then_with(|| a.winner.as_str().cmp(b.winner.as_str()))
    });
    groups
}

/// Say what each member of `groups` is used for ([`DedupUsage`]), for a person deciding a
/// merge: its plays over its lineage (`lineage`, the one fold of plays), the marks it carries
/// and how many of the `playlists` (their texts) name it. Every count is the projection's own
/// read; nothing is counted here. A member that is not among `tracks` is left without usage.
pub fn add_usage<'a>(
    groups: &mut [DedupGroup],
    tracks: &[IndexedTrackInfo],
    lineage: &LineageLog,
    playlists: impl IntoIterator<Item = &'a str>,
) {
    let by_hash: HashMap<&ContentHash, &IndexedTrackInfo> = tracks
        .iter()
        .filter(|t| !t.is_retired())
        .map(|t| (&t.content_hash, t))
        .collect();
    let members: Vec<&ContentHash> = groups
        .iter()
        .flat_map(|g| g.members.iter().map(|m| &m.hash))
        .collect();
    let in_playlists = crate::playlists_naming(tracks, playlists, &members);
    let in_playlists: HashMap<ContentHash, usize> =
        members.into_iter().cloned().zip(in_playlists).collect();
    let resolved = lineage.resolved(tracks);
    for member in groups.iter_mut().flat_map(|g| g.members.iter_mut()) {
        let Some(track) = by_hash.get(&member.hash) else {
            continue;
        };
        member.usage = Some(DedupUsage {
            plays: resolved.history(track).count(),
            marks: track.marks(),
            playlists: in_playlists.get(&member.hash).copied().unwrap_or(0),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project, MusicFact};
    use chrono::TimeZone;
    use music_facts::{Artist, FactSource, Mark, MusicValue, StartReason, StopReason, Title};
    use music_primitives::AudioHash;
    use pretty_assertions::assert_eq;
    use stainless_facts::{Fact, Operation};

    const WINNER: &str = "sha256:aa000000000000000000000000000000000000000000000000000000000000aa";
    const LOSER: &str = "sha256:bb000000000000000000000000000000000000000000000000000000000000bb";
    const OTHER: &str = "sha256:cc000000000000000000000000000000000000000000000000000000000000cc";

    fn ts(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, 12, 0, 0).unwrap()
    }

    fn assert(entity: &str, value: MusicValue, day: u32) -> MusicFact {
        Fact::new(
            ContentHash::new(entity),
            value,
            ts(day),
            FactSource::new("test", "1", "Unknown"),
            Operation::Assert,
        )
    }

    /// A copy of one recording (`AudioHash` 7) bought as `item`, added on `day`.
    fn copy(hash: &str, item: &str, day: u32) -> Vec<MusicFact> {
        vec![
            assert(hash, MusicValue::Title(Title::new("Espansione")), day),
            assert(hash, MusicValue::Artist(Artist::new("Tagliabue")), day),
            assert(hash, MusicValue::AddedAt(ts(day)), day),
            assert(hash, MusicValue::ItemId(item.into()), day),
            assert(hash, MusicValue::Format(MusicFormat::Flac), day),
            assert(
                hash,
                MusicValue::AudioHash(AudioHash::from_sha256_v1([7; 32])),
                day,
            ),
        ]
    }

    fn play(hash: &str, day: u32) -> Vec<MusicFact> {
        vec![
            assert(hash, MusicValue::TrackStarted(StartReason::OnRequest), day),
            assert(hash, MusicValue::TrackStopped(StopReason::OnSkip), day),
        ]
    }

    fn scan(facts: Vec<MusicFact>, playlists: &[&str]) -> Vec<DedupGroup> {
        let lineage = LineageLog::from_facts(&facts);
        let tracks = project(facts).tracks;
        let mut groups = duplicate_groups(&tracks);
        add_usage(&mut groups, &tracks, &lineage, playlists.iter().copied());
        groups
    }

    fn usage<'a>(groups: &'a [DedupGroup], hash: &str) -> &'a DedupUsage {
        groups[0]
            .members
            .iter()
            .find(|m| m.hash.as_str() == hash)
            .and_then(|m| m.usage.as_ref())
            .unwrap()
    }

    fn scan_track(hash: &str, item: Option<&str>, day: u32, purged: bool) -> ScanTrack {
        ScanTrack {
            hash: ContentHash::new(hash),
            title: None,
            artist: None,
            album: None,
            format: None,
            audio: AudioProperties::default(),
            added_at: Some(ts(day)),
            item_id: item.map(str::to_owned),
            item_ids: item.map(str::to_owned).into_iter().collect(),
            deleted: false,
            purged,
            identities: vec!["audio:7".into()],
        }
    }

    /// The hashes the page starts as kept, with the winner, for one group of `tracks`.
    fn kept(tracks: &[ScanTrack]) -> (DedupGroup, Vec<&str>) {
        let component: Vec<usize> = (0..tracks.len()).collect();
        let group = build_group(tracks, &component);
        assert!(
            group
                .members
                .iter()
                .any(|m| m.hash == group.winner && m.preselected),
            "the winner is always preselected"
        );
        let kept = tracks
            .iter()
            .filter(|t| {
                group
                    .members
                    .iter()
                    .any(|m| m.hash == t.hash && m.preselected)
            })
            .map(|t| t.hash.as_str())
            .collect();
        (group, kept)
    }

    #[test]
    fn an_automatic_group_preselects_only_its_winner() {
        let tracks = [
            scan_track(WINNER, Some("p1"), 5, false),
            scan_track(LOSER, Some("p1"), 2, false),
            scan_track(OTHER, None, 1, false),
        ];
        let (group, kept) = kept(&tracks);
        assert!(group.is_automatic());
        assert_eq!(kept, [WINNER]);
    }

    #[test]
    fn different_purchases_preselect_every_copy_with_an_item_id() {
        let tracks = [
            scan_track(WINNER, Some("p1"), 5, false),
            scan_track(LOSER, Some("p2"), 9, false),
            scan_track(OTHER, None, 12, false),
        ];
        let (group, kept) = kept(&tracks);
        assert!(!group.is_automatic());
        // newest and lowest hash only break ties: both purchases start as kept
        assert_eq!(kept.len(), 2);
        assert!(kept.contains(&WINNER) && kept.contains(&LOSER));
    }

    #[test]
    fn copies_without_any_item_id_all_start_as_kept() {
        let tracks = [
            scan_track(WINNER, None, 5, false),
            scan_track(LOSER, None, 2, false),
            scan_track(OTHER, None, 9, false),
        ];
        assert_eq!(kept(&tracks).1.len(), 3);
    }

    #[test]
    fn a_purged_copy_is_never_preselected_while_one_with_audio_exists() {
        let tracks = [
            scan_track(WINNER, None, 5, true),
            scan_track(LOSER, None, 2, false),
            scan_track(OTHER, Some("p1"), 1, true),
        ];
        assert_eq!(kept(&tracks).1, [LOSER]);
        let tracks = [
            scan_track(WINNER, Some("p1"), 5, true),
            scan_track(LOSER, Some("p2"), 2, false),
            scan_track(OTHER, Some("p3"), 3, false),
        ];
        let (_, kept) = kept(&tracks);
        assert_eq!(kept.len(), 2);
        assert!(!kept.contains(&WINNER));
    }

    #[test]
    fn a_scan_alone_says_nothing_about_usage_but_carries_the_file() {
        let facts = [copy(WINNER, "p1", 5), copy(LOSER, "p1", 2)].concat();
        let groups = duplicate_groups(&project(facts).tracks);
        assert_eq!(groups.len(), 1);
        for m in &groups[0].members {
            assert_eq!(m.usage, None);
            assert_eq!(m.artist.as_deref(), Some("Tagliabue"));
            assert_eq!(m.format, Some(FileFormat::Known(MusicFormat::Flac)));
        }
    }

    #[test]
    fn a_member_missing_from_the_tracks_is_left_without_usage() {
        let facts = [copy(WINNER, "p1", 5), copy(LOSER, "p1", 2)].concat();
        let lineage = LineageLog::from_facts(&facts);
        let tracks = project(facts).tracks;
        let mut groups = duplicate_groups(&tracks);
        add_usage(&mut groups, &[], &lineage, std::iter::empty());
        for m in &groups[0].members {
            assert_eq!(m.usage, None);
        }
    }

    #[test]
    fn each_copy_says_its_plays_marks_and_playlists() {
        let liked = MusicValue::Bookmarked {
            scope: None,
            timestamp: ts(3),
        };
        let banger = Mark::Named("banger".parse().unwrap()).fact_value(ts(3));
        let facts = [
            copy(WINNER, "p1", 5),
            copy(LOSER, "p1", 2),
            play(LOSER, 3),
            play(LOSER, 4),
            play(WINNER, 6),
            vec![assert(LOSER, liked, 3), assert(LOSER, banger, 3)],
        ]
        .concat();
        let winner_short = &WINNER["sha256:".len().."sha256:".len() + 12];
        let playlists = [
            // the loser twice in one playlist counts once
            &*format!("{LOSER}\n{LOSER}  again\n"),
            &*format!("# mix\n{winner_short}\n{LOSER}\n"),
            "",
        ];
        let groups = scan(facts, &playlists);
        assert_eq!(groups[0].winner.as_str(), WINNER);
        assert_eq!(
            usage(&groups, LOSER),
            &DedupUsage {
                plays: 2,
                marks: vec![Mark::Default, Mark::Named("banger".parse().unwrap())],
                playlists: 2,
            }
        );
        assert_eq!(
            usage(&groups, WINNER),
            &DedupUsage {
                plays: 1,
                marks: vec![],
                playlists: 1,
            }
        );
    }

    /// Plays follow `Replaces` (ADR-013): a copy that already absorbed an earlier merge is
    /// credited with the plays of what it replaced, exactly as the projection counts them.
    #[test]
    fn plays_are_the_lineage_fold_of_the_projection() {
        let facts = [
            copy(WINNER, "p1", 5),
            copy(LOSER, "p1", 2),
            play(OTHER, 1),
            vec![assert(
                LOSER,
                MusicValue::Replaces(ContentHash::new(OTHER)),
                2,
            )],
        ]
        .concat();
        let lineage = LineageLog::from_facts(&facts);
        let tracks = project(facts.clone()).tracks;
        let groups = scan(facts, &[]);
        let loser = tracks
            .iter()
            .find(|t| t.content_hash.as_str() == LOSER)
            .unwrap();
        let folded = lineage.resolved(&tracks).history(loser).count();
        assert_eq!(folded, 1);
        assert_eq!(usage(&groups, LOSER).plays, folded);
    }
}

//! The pure part of the duplicate scan (ADR-013): which live tracks are duplicates of
//! each other, how a group is decided and who wins. The library service merges what
//! this finds; the scan and the self-heal at ingest both go through
//! [`duplicate_groups`], so the same members give the same decision.
//!
//! A duplicate group is a connected component of live tracks that share an AudioHash
//! v1 or a PcmHash v1.

use crate::IndexedTrackInfo;
use chrono::{DateTime, Utc};
use library_ipc_protocol::{ConfirmationReason, DedupDisposition, DedupGroup, DedupMember};
use music_facts::ContentHash;
use std::collections::{BTreeSet, HashMap};

/// What the scan needs to know about one indexed track.
pub struct ScanTrack {
    pub hash: ContentHash,
    pub title: Option<String>,
    pub album: Option<String>,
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
            album: t.album.clone(),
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
        reasons.push(ConfirmationReason::DifferentItemIds);
    }
    if !any_item_id {
        reasons.push(ConfirmationReason::NoItemId);
    }
    if members.iter().any(|m| m.deleted) {
        reasons.push(ConfirmationReason::SoftDeleted);
    }

    // Winner first: members with an ItemId before those without, then the newest;
    // ties go to the lowest hash. When the group is automatic, every member with an
    // ItemId holds a common one, so "has an ItemId" is "is in the purchase". When the
    // group has no common ItemId (it needs confirmation) the suggestion prefers any
    // ItemId over none. The order is the same in both cases.
    let has_item_id = |m: &ScanTrack| !m.item_ids.is_empty();
    members.sort_by(|a, b| {
        // a purged member (no audio left) is never the winner while another can be
        a.purged
            .cmp(&b.purged)
            .then_with(|| has_item_id(b).cmp(&has_item_id(a)))
            .then_with(|| crate::newest_first((&a.added_at, &a.hash), (&b.added_at, &b.hash)))
    });

    DedupGroup {
        winner: members[0].hash.clone(),
        disposition: if reasons.is_empty() {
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

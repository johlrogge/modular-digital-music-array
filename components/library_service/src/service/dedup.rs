//! Duplicate scan and merge (ADR-013).
//!
//! A duplicate group is a connected component of live tracks that share an
//! AudioHash v1 or a PcmHash v1. `merge_group` merges its losers into the winner
//! through `merge_into`, the generalised ADR-004 replace that `track replace` uses
//! too. Facts are made durable first and the losers' files are moved to
//! `<music_dir>/archive/` afterwards (never deleted; `archive_empty` is the only
//! deletion), so a crash leaves either a merge orphan that the cleanup archives, or,
//! once the winner holds `Replaces(loser)`, an unfinished merge: the projection marks
//! the loser retired (`IndexedTrackInfo::is_retired`), library writers leave it alone
//! and `dedup_scan` with `apply` finishes the merge into the live head of the chain.

use super::*;
use crate::ipc::{
    ArchiveEmptyReport, ArchiveEntry, ArchiveListing, DedupApplyReport, DedupGroup,
    DedupScanReport, LeftoverFact, UnfinishedMerge,
};
use chrono::{DateTime, Utc};
use library_projection::{try_parse_fact_line, FactLine};
use music_facts::{FactSource, FactTag, OpenMusicValue, UnknownKind};
#[cfg(test)]
use stainless_facts::UnknownAttribute;
use stainless_facts::{Attr, Operation};
use std::mem::{discriminant, Discriminant};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

// =========================================================================
// Fact rules (pure)
// =========================================================================

/// One live assertion of an entity, as read back from ACID.
pub(super) struct LiveFact<V = MusicValue> {
    pub value: V,
    pub source: FactSource,
    /// The ACID timestamp of the assertion.
    pub timestamp: DateTime<Utc>,
}

/// The assertions of an entity that no later retraction has cancelled, in stream
/// order, of every kind: a value this build knows, or an unknown one (ADR-053), a
/// service kind or a newer library kind, kept as the `{t, v}` JSON it was read as.
/// Malformed output and lines that are no fact are ignored. A retraction cancels every
/// earlier assertion with an equal value and the same source
/// (`FactSource::same_source`), through the same `remove_cancelled` the in-memory
/// projection uses. That holds for provenance-tracked values only: in memory the
/// retracts of TrackStarted, TrackStopped and AddedAt are ignored, and a retract of
/// FilePath matches by value only, whereas this replay cancels them all by value and
/// source. An unknown value matches by its JSON value (`{"n":1}` is `{"n":1}` whatever
/// the key order; `1` is not `1.0`: writers emit canonical JSON).
pub(super) fn live_open_facts(lines: &[String]) -> Vec<LiveFact<OpenMusicValue>> {
    let mut live: Vec<LiveFact<OpenMusicValue>> = Vec::new();
    for line in lines {
        let (value, source, timestamp, operation) = match try_parse_fact_line(line) {
            FactLine::Known(f) => (
                Attr::Known(f.value().clone()),
                f.source().clone(),
                *f.timestamp(),
                f.operation(),
            ),
            FactLine::Unknown(f) => {
                if matches!(FactTag::of_unknown(f.value()), UnknownKind::Malformed(_)) {
                    continue;
                }
                (
                    Attr::Unknown(f.value().clone()),
                    f.source().clone(),
                    *f.timestamp(),
                    f.operation(),
                )
            }
            FactLine::Unparseable(_) => continue,
        };
        match operation {
            Operation::Assert => live.push(LiveFact {
                value,
                source,
                timestamp,
            }),
            Operation::Retract => {
                remove_cancelled(&mut live, &value, &source, |l| (&l.value, &l.source));
            }
        }
    }
    live
}

/// The live assertions of the values this build knows: [`live_open_facts`] without the
/// unknown kinds.
pub(super) fn live_facts(lines: &[String]) -> Vec<LiveFact> {
    known_facts(live_open_facts(lines))
}

/// The known values among `live`.
pub(super) fn known_facts(live: Vec<LiveFact<OpenMusicValue>>) -> Vec<LiveFact> {
    live.into_iter()
        .filter_map(|f| match f.value {
            Attr::Known(value) => Some(LiveFact {
                value,
                source: f.source,
                timestamp: f.timestamp,
            }),
            Attr::Unknown(_) => None,
        })
        .collect()
}

/// The unknown live assertions of `live`: service kinds and newer library kinds.
#[cfg(test)]
pub(super) fn live_unknown_facts(lines: &[String]) -> Vec<LiveFact<UnknownAttribute>> {
    live_open_facts(lines)
        .into_iter()
        .filter_map(|f| match f.value {
            Attr::Unknown(u) => Some(LiveFact {
                value: u,
                source: f.source,
                timestamp: f.timestamp,
            }),
            Attr::Known(_) => None,
        })
        .collect()
}

/// Whether the merge retires this live fact of the loser: everything but play events
/// (ADR-017 §3.9), unknown kinds included.
pub(super) fn is_retired_with_loser(value: &OpenMusicValue) -> bool {
    match value {
        Attr::Known(v) => !is_play_event(v),
        Attr::Unknown(_) => true,
    }
}

/// Refuse to retire an entity that holds a live fact of a library kind from a newer
/// build: a newer reader would see it as live again (ADR-053 §7).
pub(super) fn refuse_newer_kinds(
    hash: &ContentHash,
    live: &[LiveFact<OpenMusicValue>],
) -> Result<(), ProtocolError> {
    let newer = live.iter().find_map(|f| match &f.value {
        Attr::Unknown(u) => match FactTag::of_unknown(u) {
            UnknownKind::NewerLibrary(kind) => Some(kind),
            _ => None,
        },
        Attr::Known(_) => None,
    });
    match newer {
        Some(kind) => Err(ProtocolError::FactKindTooNew {
            hash: hash.to_string(),
            kind,
        }),
        None => Ok(()),
    }
}

/// How a fact is treated when a loser is merged into a winner (ADR-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CarryRule {
    /// Never copied: file-derived, play history, lifecycle, or written by the merge
    /// itself (`Replaces`).
    Skip,
    /// The latest value across the group wins.
    Scalar,
    /// The union of the members' values.
    Union,
    /// The latest value across the group wins, as the projection does for every track.
    AddedAt,
}

/// Exhaustive on purpose: a new `MusicValue` variant must be given a rule here.
pub(super) fn carry_rule(v: &MusicValue) -> CarryRule {
    use MusicValue as V;
    match v {
        // File-derived: always the winner's own, they describe its file.
        V::FilePath(_)
        | V::AudioHash(_)
        | V::PcmHash(_)
        | V::Format(_)
        | V::DurationSeconds(_)
        | V::DurationMs(_)
        | V::Bitrate(_)
        | V::FileSizeBytes(_)
        | V::HasAlbumArt(_)
        | V::EncoderSoftware(_)
        | V::EncodedBy(_)
        | V::CoverArtPath(_)
        // Inherited along `Replaces` like the path; heirs get it asserted in S2b (ADR-042).
        | V::CoverArt(_)
        | V::BitDepth(_)
        | V::Channels(_)
        | V::SampleRate(_) => CarryRule::Skip,
        // Copying would restamp the events; the projection follows `Replaces` instead.
        V::TrackStarted(_) | V::TrackStopped(_) => CarryRule::Skip,
        // `Replaces` is written by the merge; a soft-delete belongs to the copy it hid.
        V::Replaces(_) | V::Deleted { .. } | V::Purged { .. } => CarryRule::Skip,
        V::AddedAt(_) => CarryRule::AddedAt,
        // Every purchase the group stands for stays known to the source: a source's
        // `has_facts("ItemId")` must not report a retired copy's purchase as new.
        // `EncodedFrom` is united for the same reason (ADR-037): the winner must still
        // recognise every source file that was converted into any member as a duplicate.
        V::StyleDescriptor(_)
        | V::MemoryCue { .. }
        | V::Bookmarked { .. }
        | V::ItemId(_)
        | V::EncodedFrom(_) => CarryRule::Union,
        V::Title(_)
        | V::Artist(_)
        | V::Album(_)
        | V::AlbumArtist(_)
        | V::TrackNumber(_)
        | V::DiscNumber(_)
        | V::Year(_)
        | V::Bpm(_)
        | V::Key(_)
        | V::MainGenre(_)
        | V::FullGenre(_)
        | V::Role(_)
        | V::Energy(_)
        | V::BeatGrid { .. }
        | V::Isrc(_)
        | V::Label(_)
        | V::RecordingYear(_)
        | V::RecordingDate(_)
        | V::BeatportTrackUrl(_)
        | V::BeatportLabelUrl(_)
        | V::BandcampUrl(_)
        | V::Comment(_)
        | V::BeatportTrackId(_) => CarryRule::Scalar,
        // Names who delivered the winner's file, so it is the winner's own (ADR-013).
        V::Source(_) => CarryRule::Skip,
    }
}

/// Members of a multi-valued attribute are the same when they are equal; a
/// bookmark is the same bookmark when it carries the same mark (legacy scopes
/// compare by their raw text).
pub(super) fn same_member(a: &MusicValue, b: &MusicValue) -> bool {
    match (a.stored_mark(), b.stored_mark()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// How an open fact is treated when its entity is merged away: a known value by its
/// [`carry_rule`], a service kind is united (lifecycle, not meaning: ADR-035, the merge
/// never reads the value), a newer library kind is never carried (the merge refuses it
/// before anything is written).
pub(super) fn open_carry_rule(v: &OpenMusicValue) -> CarryRule {
    match v {
        Attr::Known(v) => carry_rule(v),
        Attr::Unknown(u) => match FactTag::of_unknown(u) {
            UnknownKind::Service(_) => CarryRule::Union,
            UnknownKind::NewerLibrary(_) | UnknownKind::Malformed(_) => CarryRule::Skip,
        },
    }
}

/// Members of a multi-valued open attribute: a known one by [`same_member`], an
/// unknown one by its JSON value.
fn same_open_member(a: &OpenMusicValue, b: &OpenMusicValue) -> bool {
    match (a, b) {
        (Attr::Known(a), Attr::Known(b)) => same_member(a, b),
        (Attr::Unknown(a), Attr::Unknown(b)) => a == b,
        _ => false,
    }
}

fn latest_added<'a>(
    facts: impl Iterator<Item = &'a LiveFact<OpenMusicValue>>,
) -> Option<(DateTime<Utc>, &'a FactSource)> {
    facts
        .filter_map(|f| match &f.value {
            Attr::Known(MusicValue::AddedAt(d)) => Some((*d, &f.source)),
            _ => None,
        })
        .max_by_key(|(d, _)| *d)
}

/// The known value of an open fact, if it is one.
fn known(v: &OpenMusicValue) -> Option<&MusicValue> {
    match v {
        Attr::Known(v) => Some(v),
        Attr::Unknown(_) => None,
    }
}

/// The facts to assert on the winner so that it shows what one entity would show if
/// every member's facts had been asserted on it (ADR-013), each with its original
/// `FactSource`.
///
/// For a scalar attribute the value with the latest ACID timestamp across the whole
/// group wins. Nothing is written when the winner's own newest assertion is that
/// one, or when the winner already shows that value, so a rerun adds nothing.
/// Multi-valued attributes are united. Planning the whole group at once is what
/// makes the latest value win across more than one loser: a carried copy is stamped
/// "now" and would outrank every later-planned loser.
///
/// It works on open facts (ADR-053): a service kind of a loser is united onto the winner
/// with its own source, compared by its JSON value; a newer library kind is never
/// carried (see [`refuse_newer_kinds`]).
pub(super) fn plan_carry(
    winner: &[LiveFact<OpenMusicValue>],
    losers: &[Vec<LiveFact<OpenMusicValue>>],
) -> Vec<(OpenMusicValue, FactSource)> {
    type Open = LiveFact<OpenMusicValue>;
    let mut out: Vec<(OpenMusicValue, FactSource)> = Vec::new();
    let loser_facts = || losers.iter().flatten();
    let discriminant_of = |f: &Open| known(&f.value).map(discriminant);

    // Scalars, in order of first appearance.
    let mut attributes: Vec<Discriminant<MusicValue>> = Vec::new();
    for f in loser_facts().filter(|f| open_carry_rule(&f.value) == CarryRule::Scalar) {
        if let Some(d) = discriminant_of(f) {
            if !attributes.contains(&d) {
                attributes.push(d);
            }
        }
    }
    for d in attributes {
        let own: Vec<&Open> = winner
            .iter()
            .filter(|f| discriminant_of(f) == Some(d))
            .collect();
        let newest = loser_facts()
            .filter(|f| discriminant_of(f) == Some(d))
            .fold(None::<&Open>, |best, f| match best {
                Some(b) if b.timestamp >= f.timestamp => Some(b),
                _ => Some(f),
            });
        let Some(newest) = newest else { continue };
        let winner_is_newest = own.iter().any(|w| w.timestamp >= newest.timestamp);
        let already_shown = own.last().is_some_and(|w| w.value == newest.value);
        if !winner_is_newest && !already_shown {
            out.push((newest.value.clone(), newest.source.clone()));
        }
    }

    // Multi-valued: what the winner lacks, newest first.
    let mut candidates: Vec<&Open> = loser_facts()
        .filter(|f| open_carry_rule(&f.value) == CarryRule::Union)
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.timestamp));
    for f in candidates {
        let held = winner
            .iter()
            .map(|w| &w.value)
            .chain(out.iter().map(|(v, _)| v))
            .any(|v| same_open_member(v, &f.value));
        if !held {
            out.push((f.value.clone(), f.source.clone()));
        }
    }

    // AddedAt: the latest across the group.
    if let Some((added, source)) = latest_added(loser_facts()) {
        if latest_added(winner.iter()).is_none_or(|(own, _)| added > own) {
            out.push((Attr::Known(MusicValue::AddedAt(added)), source.clone()));
        }
    }

    out
}

// =========================================================================
// Scan
// =========================================================================

/// Where merged duplicates' files go, below `music_dir`. Only `archive_empty`
/// deletes from it.
pub(super) const ARCHIVE_DIR: &str = "archive";

/// Only plain components below `dir` may be archived: a fact must never steer a
/// move outside the blob and cover-art stores.
pub(super) fn is_store_path(rel: &Path, dir: &str) -> bool {
    rel.starts_with(dir) && is_archive_path(rel)
}

/// A non-empty path of plain components: no `..`, no root, no `.` prefix. Anything
/// the archive walk yields satisfies it; the check keeps deletion confined if it
/// ever did not.
pub(super) fn is_archive_path(rel: &Path) -> bool {
    rel.components().next().is_some()
        && rel
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Why nothing is walked or deleted when `archive/` is not a real directory.
const NOT_A_PLAIN_DIR: &str = "archive/ is not a plain directory; refusing";

/// What a walk of `archive/` found.
#[derive(Default)]
struct ArchiveWalk {
    files: Vec<(PathBuf, std::fs::Metadata)>,
    dirs: Vec<PathBuf>,
    /// Refusals and entries the walk could not cover.
    problems: Vec<String>,
}

/// `Ok` when `path` is a real directory or does not exist: a symlink or a file in its place
/// must never steer a move somewhere else.
pub(super) fn plain_dir_or_absent(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(format!("{} is not a plain directory", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Move `src` into the archive at `wanted` (the first free numbered name when it is taken,
/// never overwriting). `Ok(Some(path))` is where it went; `Ok(None)` means the source was
/// already gone. The directories from `archive/` down to `wanted`'s parent must each be a
/// plain directory or absent (a symlink in their place would steer the move elsewhere); the
/// missing ones are made.
pub(super) fn move_into_archive(src: &Path, wanted: &Path) -> std::io::Result<Option<PathBuf>> {
    let parent = wanted.parent().unwrap_or(Path::new(""));
    for dir in parent.ancestors() {
        plain_dir_or_absent(dir).map_err(std::io::Error::other)?;
        if dir.file_name().is_some_and(|n| n == ARCHIVE_DIR) {
            break;
        }
    }
    let dst = free_archive_path(wanted);
    let src_exists = || src.symlink_metadata().is_ok();
    let try_move = || std::fs::create_dir_all(parent).and_then(|()| std::fs::rename(src, &dst));
    let mut moved = try_move();
    // `NotFound` can be the source or the destination directory (e.g. a concurrent
    // `archive empty` pruned it): retry once while the source is there.
    if matches!(&moved, Err(e) if e.kind() == std::io::ErrorKind::NotFound) && src_exists() {
        moved = try_move();
    }
    match moved {
        Ok(()) => Ok(Some(dst)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !src_exists() => Ok(None),
        Err(e) => Err(e),
    }
}

/// `dst`, or the first of `stem.1.ext`, `stem.2.ext`, ... that does not exist yet.
pub(super) fn free_archive_path(dst: &Path) -> PathBuf {
    if dst.symlink_metadata().is_err() {
        return dst.to_path_buf();
    }
    let name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_owned();
    let (stem, ext) = match name.split_once('.') {
        Some((stem, ext)) => (stem.to_owned(), format!(".{ext}")),
        None => (name, String::new()),
    };
    (1u32..)
        .map(|n| dst.with_file_name(format!("{stem}.{n}{ext}")))
        .find(|p| p.symlink_metadata().is_err())
        .expect("an unbounded counter finds a free name")
}

impl LibraryService {
    /// Every live fact of `hash` in ACID, known or not: the one read of an entity that
    /// the merge's planning, its refusal and its retire all work from.
    pub(super) fn live_of(
        &self,
        client: &AcidClient,
        hash: &ContentHash,
    ) -> Result<Vec<LiveFact<OpenMusicValue>>, acid_client::ClientError> {
        client
            .read_entity(hash.as_str())
            .map(|lines| live_open_facts(&lines))
    }

    /// `Err(FactKindTooNew)` when `hash` holds a live library fact from a newer build.
    /// The early refusal of a request, through the service's own ACID client; the merge
    /// checks again under the retire gate.
    pub(super) fn refuse_newer_kinds_of(&self, hash: &ContentHash) -> Result<(), ProtocolError> {
        let live = self
            .live_of(&self.acid_client, hash)
            .map_err(|e| ProtocolError::Internal {
                message: format!("Failed to read {hash} from ACID: {e}"),
            })?;
        refuse_newer_kinds(hash, &live)
    }

    /// Every duplicate group in the index, automatic groups first, then by winner.
    fn scan_duplicate_groups(&self) -> Vec<DedupGroup> {
        library_projection::dedup::duplicate_groups(&self.tracks.lock().unwrap())
    }

    /// Self-healing merge at ingest (ADR-013): group `new` with its whole connected
    /// component (equal AudioHash v1 or equal PcmHash v1, live, not retired,
    /// soft-deleted copies included) through the scan's own functions, and merge the
    /// group only if the scan would merge it automatically (`build_group`). The same
    /// members give the same decision. The winner is the copy of the purchase, per
    /// the scan rule: a copy without an ItemId joins the purchase and never wins
    /// over one that has it.
    ///
    /// Call it after the facts of `new` are durable and projected, and again whenever
    /// an ItemId or an identity hash lands on an existing track, so the order does
    /// not matter. A group in which no member has an ItemId (`NoItemId`), or in which
    /// `new` is soft-deleted, never merges here: it needs confirmation. It holds no
    /// lock when it calls `merge_group` (which takes the retire gate itself): the
    /// group is decided under `tracks` alone. A failure is logged and never reaches
    /// the caller: the scan picks the group up later.
    ///
    /// Returns the hash that is live afterwards: the winner if a merge happened,
    /// otherwise `new`.
    pub(super) fn self_heal_after_ingest(&self, new: &ContentHash) -> ContentHash {
        self.self_heal_after_ingest_with(&self.acid_client, new)
    }

    /// [`self_heal_after_ingest`](Self::self_heal_after_ingest) through an explicit ACID
    /// client: the conversion worker, which has its own, calls it. The caller must not
    /// hold `retire_gate` (the merge takes it).
    pub(super) fn self_heal_after_ingest_with(
        &self,
        client: &AcidClient,
        new: &ContentHash,
    ) -> ContentHash {
        let Some((winner, losers)) = self.self_heal_group(new) else {
            return new.clone();
        };

        let mut report = self.merge_group_with(client, &winner, &losers);
        if report.merged > 0 {
            self.cleanup_merge_orphans(&mut report);
        }
        if report.errors.is_empty() {
            tracing::info!(
                winner = %winner.as_str(),
                merged = report.merged,
                blobs_archived = report.blobs_archived,
                "Self-heal merged a duplicate group"
            );
        } else if report.merged > 0 {
            tracing::warn!(
                winner = %winner.as_str(),
                merged = report.merged,
                errors = ?report.errors,
                "Self-heal merged a duplicate group, but archiving its files (or merging \
                 another copy) had errors"
            );
        } else {
            tracing::warn!(
                winner = %winner.as_str(),
                errors = ?report.errors,
                "Ingest self-heal merge failed; the dedup scan will pick the group up"
            );
        }
        if report.merged > 0 {
            winner
        } else {
            new.clone()
        }
    }

    /// The winner and losers of the automatic duplicate group `new` belongs to, if any.
    /// Retired tracks (unfinished merges) are in no group: they are never a winner.
    ///
    /// Cost: one full scan per call, under the `tracks` lock for its whole duration
    /// (`library_projection::dedup::duplicate_groups`), with no index: an index is
    /// extra state that can be wrong. Measure with `just replica-fold-cost <facts.jsonl>`
    /// (the "dedup scan" section, stage by stage). Add an index only if a heal exceeds
    /// 50 ms p95 on the Pi at 10k tracks, or the lock is held more than 20 ms.
    /// Measured on the laptop in a DEBUG (unoptimised) build, 20 runs, the whole scan
    /// (so also the lock hold) p50/p95: 913 real tracks 3.6/3.9 ms, 10k synthetic
    /// tracks 44.6/45.6 ms, 20k 90.4/91.8 ms (about 5 % of the synthetic tracks
    /// duplicated; most of it is `duplicate_components` and `ScanTrack::from`). A
    /// release build is faster; the Pi figures are still to be taken.
    fn self_heal_group(&self, new: &ContentHash) -> Option<(ContentHash, Vec<ContentHash>)> {
        // The scan itself: the whole connected component of `new`, soft-deleted copies
        // included, decided by `build_group`. A soft-deleted `new` makes its group
        // need confirmation, so nothing merges.
        let key = hash_key(new.as_str());
        let group = self.scan_duplicate_groups().into_iter().find(|g| {
            g.is_automatic() && g.members.iter().any(|m| hash_key(m.hash.as_str()) == key)
        })?;
        let losers: Vec<ContentHash> = group.losers().map(|m| m.hash.clone()).collect();
        Some((group.winner, losers))
    }

    /// The live head of the chain of `Replaces` that retired `track`: the winner, or
    /// the winner's winner when that one is unfinished too. `None` when the chain
    /// leaves the index or loops.
    fn live_head(tracks: &[IndexedTrackInfo], track: &IndexedTrackInfo) -> Option<ContentHash> {
        library_projection::live_head(tracks, track).map(|head| head.content_hash.clone())
    }

    /// The merges that did not retract everything of their loser, read from the
    /// projection: the tracks a `Replaces` retired while they were live and that still
    /// hold facts (`IndexedTrackInfo::is_retired`). A loser that came back after its
    /// merge is not one. The winner is the live head of the chain, so it is never itself
    /// a retired track.
    fn unfinished_report(&self) -> Vec<UnfinishedMerge> {
        let tracks = self.tracks.lock().unwrap();
        tracks
            .iter()
            .filter(|t| t.is_retired())
            .map(|t| UnfinishedMerge {
                loser: t.content_hash.clone(),
                winner: Self::live_head(&tracks, t),
                leftovers: t
                    .provenance
                    .iter()
                    .map(|(value, source)| LeftoverFact {
                        value: value.clone().into(),
                        source: source.clone(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// Finish the unfinished merges, one at a time, re-reading the projection after each
    /// so that a loser that is also a winner, and chains of them, converge: each loser
    /// is merged into the live head of its chain, with the same merge as any other (it
    /// carries marks and plays, retracts every live non-play fact of the loser and
    /// archives its files). A loser that holds a fact kind from a newer mdma
    /// (`FactKindTooNew`) is reported and left; the others go on.
    fn finish_unfinished_merges(&self, report: &mut DedupApplyReport) {
        let attempts = {
            let tracks = self.tracks.lock().unwrap();
            tracks.iter().filter(|t| t.is_retired()).count()
        };
        let mut blocked: Vec<ContentHash> = Vec::new();
        for _ in 0..attempts {
            let next = {
                let tracks = self.tracks.lock().unwrap();
                tracks
                    .iter()
                    .find(|t| t.is_retired() && !blocked.contains(&t.content_hash))
                    .map(|t| {
                        (
                            t.content_hash.clone(),
                            Self::live_head(&tracks, t)
                                .ok_or_else(|| format!("{} has no live winner", t.content_hash)),
                        )
                    })
            };
            let Some((loser, head)) = next else {
                return;
            };
            let head = match head {
                Ok(head) => head,
                Err(e) => {
                    report.errors.push(e);
                    return;
                }
            };
            if let Err(e) = self.refuse_newer_kinds_of(&loser) {
                report.errors.push(format!("{loser} into {head}: {e}"));
                blocked.push(loser);
                continue;
            }
            let merged = self.merge_group(&head, std::slice::from_ref(&loser));
            report.finished += merged.merged;
            report.blobs_archived += merged.blobs_archived;
            let failed = !merged.errors.is_empty();
            report.errors.extend(merged.errors);
            if failed {
                return;
            }
        }
    }

    /// Handle `DedupScan`. With `apply`, finish the unfinished merges, merge the
    /// automatic groups and run the merge-orphan cleanup, then report what is left.
    pub(super) fn dedup_scan(&self, apply: bool) -> DedupScanReport {
        if !apply {
            return DedupScanReport {
                groups: self.scan_duplicate_groups(),
                applied: None,
                unfinished: self.unfinished_report(),
            };
        }

        let mut report = DedupApplyReport::default();
        // A different finding from the groups below, which it never touches (it runs
        // first, so a duplicate group is read after it).
        self.finish_unfinished_merges(&mut report);
        for group in self
            .scan_duplicate_groups()
            .into_iter()
            .filter(|g| g.is_automatic())
        {
            let losers: Vec<ContentHash> = group.losers().map(|m| m.hash.clone()).collect();
            let merged = self.merge_group(&group.winner, &losers);
            report.merged += merged.merged;
            report.blobs_archived += merged.blobs_archived;
            report.errors.extend(merged.errors);
        }
        self.cleanup_merge_orphans(&mut report);

        DedupScanReport {
            groups: self.scan_duplicate_groups(),
            applied: Some(report),
            unfinished: self.unfinished_report(),
        }
    }

    /// Handle `DedupMerge`: a user-confirmed merge. The tracks must form (part of)
    /// one duplicate group as the scan finds it, so a mistyped hash cannot make the
    /// service archive the blob of an unrelated track.
    pub(super) fn dedup_merge_request(
        &self,
        winner: &ContentHash,
        losers: &[ContentHash],
    ) -> LibraryResponse {
        let refuse = |message: String| LibraryResponse::Error(ProtocolError::Internal { message });

        let winner = match self.resolve_hash(winner) {
            Ok(h) => h,
            Err(e) => return LibraryResponse::Error(e),
        };
        // A winner whose audio was purged would leave the group with no file (ADR-055).
        if self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.content_hash == winner && t.is_purged())
        {
            return LibraryResponse::Error(ProtocolError::TrackPurged {
                hash: winner.as_str().to_owned(),
            });
        }
        let mut resolved: Vec<ContentHash> = Vec::new();
        for l in losers {
            match self.resolve_hash(l) {
                Ok(h) if !resolved.contains(&h) => resolved.push(h),
                Ok(_) => {}
                Err(e) => return LibraryResponse::Error(e),
            }
        }
        if resolved.is_empty() {
            return refuse("nothing to merge: no losers given".into());
        }
        if resolved.contains(&winner) {
            return refuse(format!("{winner} cannot be merged into itself"));
        }

        let groups = self.scan_duplicate_groups();
        let Some(group) = groups
            .iter()
            .find(|g| g.members.iter().any(|m| m.hash == winner))
        else {
            return refuse(format!("{winner} has no duplicates"));
        };
        if let Some(stray) = resolved
            .iter()
            .find(|l| !group.members.iter().any(|m| m.hash == **l))
        {
            return refuse(format!("{stray} is not a duplicate of {winner}"));
        }

        for loser in &resolved {
            if let Err(e) = self.refuse_newer_kinds_of(loser) {
                return LibraryResponse::Error(e);
            }
        }

        LibraryResponse::DedupMerged(self.merge_group(&winner, &resolved))
    }

    /// Merge every loser into the winner, one after the other, and archive the
    /// losers' files once their facts are retracted. Stops at the first failure:
    /// the rest of the group stays detectable and a rerun completes it.
    pub(super) fn merge_group(
        &self,
        winner: &ContentHash,
        losers: &[ContentHash],
    ) -> DedupApplyReport {
        self.merge_group_with(&self.acid_client, winner, losers)
    }

    /// [`merge_group`](Self::merge_group) through an explicit ACID client (see
    /// `write_and_project_with`). The caller must not hold `retire_gate`.
    pub(super) fn merge_group_with(
        &self,
        client: &AcidClient,
        winner: &ContentHash,
        losers: &[ContentHash],
    ) -> DedupApplyReport {
        let mut report = DedupApplyReport::default();

        // Planned for the whole group up front and written with the first merge (see
        // `plan_carry`); later merges only add their `Replaces` links.
        let mut carry = match self.plan_group_carry_with(client, winner, losers) {
            Ok(c) => Some(c),
            Err(e) => {
                report.errors.push(e);
                return report;
            }
        };
        let source = self.sources.dedup.clone();

        for loser in losers {
            match self.merge_into(
                client,
                winner,
                loser,
                &source,
                carry.take().unwrap_or_default(),
            ) {
                Ok(outcome) => {
                    report.merged += 1;
                    // The facts are retracted (and projected): now the files may be
                    // moved to the archive, unless the loser came back meanwhile.
                    self.archive_retired_files_if_still_gone(loser, &outcome.retired, &mut report);
                }
                Err(e) => {
                    report.errors.push(format!("{loser} into {winner}: {e}"));
                    break;
                }
            }
        }
        report
    }

    /// Read the winner and the losers from ACID and plan what the winner must carry.
    pub(super) fn plan_group_carry(
        &self,
        winner: &ContentHash,
        losers: &[ContentHash],
    ) -> Result<Vec<(OpenMusicValue, FactSource)>, String> {
        self.plan_group_carry_with(&self.acid_client, winner, losers)
    }

    fn plan_group_carry_with(
        &self,
        client: &AcidClient,
        winner: &ContentHash,
        losers: &[ContentHash],
    ) -> Result<Vec<(OpenMusicValue, FactSource)>, String> {
        let read = |h: &ContentHash| {
            self.live_of(client, h)
                .map_err(|e| format!("Failed to read {h} from ACID: {e}"))
        };
        let winner_facts = read(winner)?;
        let loser_facts = losers.iter().map(read).collect::<Result<Vec<_>, _>>()?;
        Ok(plan_carry(&winner_facts, &loser_facts))
    }

    // =====================================================================
    // File archiving (a merge never deletes; only `archive_empty` does)
    // =====================================================================

    /// Move `rel` (relative to `music_dir`, in `blobs`) to the same
    /// place under `archive/`. `true` when a file was moved; a file that is already
    /// gone counts as nothing to do. A name already taken in the archive is never
    /// overwritten: the file gets a numbered name instead. The gate proves that the
    /// caller serialises with merges and the backfill; it has re-checked that the
    /// file's track is still gone.
    fn archive_store_file(
        &self,
        _gate: &super::RetireGuard<'_>,
        rel: &Path,
        report: &mut DedupApplyReport,
    ) -> bool {
        if !is_store_path(rel, "blobs") {
            return false;
        }
        let src = self.music_dir.join(rel);
        if src.symlink_metadata().is_err() {
            return false;
        }
        // `rename` keeps the mtime and the archive lists when a file was archived, so
        // stamp it BEFORE the move: there is then no moment at which an archived file
        // carries its old ingest-time mtime (`archive empty` could delete it unseen).
        // Opened read-only: the owner may set times without write permission.
        let stamped = match src.symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                std::fs::File::open(&src).and_then(|f| f.set_modified(std::time::SystemTime::now()))
            }
            Ok(_) => Err(std::io::Error::other("not a regular file")),
            Err(e) => Err(e),
        };
        if let Err(e) = stamped {
            tracing::warn!(
                path = %src.display(),
                error = %e,
                "Could not set the archived time; archiving anyway"
            );
        }
        match move_into_archive(&src, &self.music_dir.join(ARCHIVE_DIR).join(rel)) {
            Ok(moved) => moved.is_some(),
            Err(e) => {
                report
                    .errors
                    .push(format!("failed to archive {}: {e}", rel.display()));
                false
            }
        }
    }

    /// Archive the blob of a track whose facts are already retracted. Its cover files stay
    /// where they are: in the shared cover store retiring one track says nothing about
    /// whether its image is unused (ADR-042), and the `cover-art/` files are kept until
    /// they are retired in S2c. The cover sweep (S3) archives what nothing refers to.
    pub(super) fn archive_retired_files(
        &self,
        gate: &super::RetireGuard<'_>,
        retired: &RetiredFiles,
        report: &mut DedupApplyReport,
    ) {
        if let Some(blob) = retired
            .blob
            .as_deref()
            .filter(|b| is_store_path(b, "blobs"))
        {
            if self.archive_store_file(gate, blob, report) {
                report.blobs_archived += 1;
            }
        }
    }

    /// Archive the files of the merged-away `loser` unless it came back to life since
    /// the merge (a re-ingest of its bytes). Takes the retire gate for the check and
    /// the moves. Ingest does not take the gate, so the check closes all but a tiny
    /// window; a file archived in it is recoverable, because it is archived, not
    /// deleted.
    fn archive_retired_files_if_still_gone(
        &self,
        loser: &ContentHash,
        retired: &RetiredFiles,
        report: &mut DedupApplyReport,
    ) {
        #[cfg(test)]
        if let Some(hook) = self.merge_pre_archive_hook.lock().unwrap().as_ref() {
            hook(self, loser);
        }
        let gate = self.retire_gate.lock().unwrap();
        if self.is_live(loser) {
            return;
        }
        self.archive_retired_files(&gate, retired, report);
    }

    // =====================================================================
    // The archive: listing and explicit emptying
    // =====================================================================

    /// Walk `archive/`: every file (symlinks are listed, never followed) and every
    /// directory, both relative to the archive. Nothing is walked unless `archive/`
    /// is a real directory, so a symlink or file in its place can never steer a
    /// walk (and an emptying) somewhere else; an entry on another filesystem
    /// is not descended into. Whatever is skipped or unreadable is in
    /// `problems`, so a result is never silently partial.
    fn walk_archive(&self) -> ArchiveWalk {
        let root = self.music_dir.join(ARCHIVE_DIR);
        let mut walk = ArchiveWalk::default();
        let root_dev = match root.symlink_metadata() {
            Ok(meta) if meta.is_dir() => meta.dev(),
            Ok(_) => {
                walk.problems.push(NOT_A_PLAIN_DIR.to_owned());
                return walk;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return walk,
            Err(e) => {
                walk.problems.push(format!("{NOT_A_PLAIN_DIR}: {e}"));
                return walk;
            }
        };

        let mut pending = vec![PathBuf::new()];
        while let Some(rel) = pending.pop() {
            let entries = match std::fs::read_dir(root.join(&rel)) {
                Ok(entries) => entries,
                Err(e) => {
                    walk.problems
                        .push(format!("cannot read archive/{}: {e}", rel.display()));
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) => {
                        walk.problems.push(format!(
                            "cannot read an entry of archive/{}: {e}",
                            rel.display()
                        ));
                        continue;
                    }
                };
                let rel = rel.join(entry.file_name());
                match entry.path().symlink_metadata() {
                    Ok(meta) if meta.is_dir() && meta.dev() != root_dev => {
                        let shown = rel.display();
                        walk.problems
                            .push(format!("skipping archive/{shown}: another filesystem"));
                    }
                    Ok(meta) if meta.is_dir() => {
                        walk.dirs.push(rel.clone());
                        pending.push(rel);
                    }
                    Ok(meta) => walk.files.push((rel, meta)),
                    Err(e) => walk
                        .problems
                        .push(format!("cannot stat archive/{}: {e}", rel.display())),
                }
            }
        }
        walk
    }

    /// Handle `ArchiveList`: what merges moved out of the library, oldest first.
    pub(super) fn archive_listing(&self) -> ArchiveListing {
        let walk = self.walk_archive();
        for problem in &walk.problems {
            tracing::warn!(problem = %problem, "The archive listing is incomplete");
        }
        let mut entries: Vec<(std::time::SystemTime, ArchiveEntry)> = walk
            .files
            .into_iter()
            .filter(|(rel, _)| is_archive_path(rel))
            .map(|(rel, meta)| {
                let modified = meta.modified().ok();
                let hash = rel
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.split('.').next())
                    .unwrap_or_default()
                    .to_owned();
                (
                    modified.unwrap_or(std::time::UNIX_EPOCH),
                    ArchiveEntry {
                        path: rel.to_string_lossy().into_owned(),
                        hash,
                        size_bytes: meta.len(),
                        archived_at: modified.map(|t| DateTime::<Utc>::from(t).to_rfc3339()),
                    },
                )
            })
            .collect();
        entries.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
        let entries: Vec<ArchiveEntry> = entries.into_iter().map(|(_, e)| e).collect();
        ArchiveListing {
            total_bytes: entries.iter().map(|e| e.size_bytes).sum(),
            entries,
        }
    }

    /// Handle `ArchiveEmpty`: permanently delete the archive's files. Confined to
    /// `archive/`: only plain relative paths found by walking it are touched, and a
    /// symlink is removed itself, never followed. Emptied directories are pruned
    /// (the `archive/` directory itself stays). With `up_to` (RFC 3339), only files
    /// archived at or before it go: what a user confirmed from a listing. Anything
    /// the walk could not cover is in `errors`.
    pub(super) fn archive_empty(&self, up_to: Option<&str>) -> ArchiveEmptyReport {
        let root = self.music_dir.join(ARCHIVE_DIR);
        let mut report = ArchiveEmptyReport::default();
        let cutoff = match up_to.map(DateTime::parse_from_rfc3339).transpose() {
            Ok(cutoff) => cutoff.map(|c| c.with_timezone(&Utc)),
            Err(e) => {
                report
                    .errors
                    .push(format!("invalid cutoff {up_to:?}, nothing deleted: {e}"));
                return report;
            }
        };
        // Serialised against archive moves (which hold the gate); nothing else is held.
        let _gate = self.retire_gate.lock().unwrap();
        let ArchiveWalk {
            files,
            mut dirs,
            problems,
        } = self.walk_archive();
        report.errors.extend(problems);
        let archived_by_cutoff = |meta: &std::fs::Metadata| {
            cutoff.is_none_or(|cutoff| {
                let at = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                DateTime::<Utc>::from(at) <= cutoff
            })
        };
        for (rel, meta) in files
            .into_iter()
            .filter(|(rel, _)| is_archive_path(rel))
            .filter(|(_, meta)| archived_by_cutoff(meta))
        {
            match std::fs::remove_file(root.join(&rel)) {
                Ok(()) => {
                    report.files_deleted += 1;
                    report.bytes_freed += meta.len();
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => report
                    .errors
                    .push(format!("failed to delete {}: {e}", rel.display())),
            }
        }
        // Deepest first; `remove_dir` only ever removes an empty directory.
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for dir in dirs.into_iter().filter(|d| is_archive_path(d)) {
            let _ = std::fs::remove_dir(root.join(dir));
        }
        report
    }

    // =====================================================================
    // Merge-orphan cleanup
    // =====================================================================

    /// Hashes that a live `Replaces` fact from `mdma-dedup` names and that have no
    /// live facts: the blobs a merge may have left behind after a crash.
    fn merge_orphan_candidates(&self) -> Vec<String> {
        let tracks = self.tracks.lock().unwrap();
        let live: HashSet<String> = tracks
            .iter()
            .map(|t| hash_key(t.content_hash.as_str()))
            .collect();
        let mut orphans: Vec<String> = tracks
            .iter()
            .flat_map(|t| t.provenance.iter())
            .filter_map(|(v, s)| match v {
                MusicValue::Replaces(h) if s.tool == sources::DEDUP_TOOL => {
                    Some(hash_key(h.as_str()))
                }
                _ => None,
            })
            .filter(|key| !live.contains(key))
            // The key becomes a file name: plain names only.
            .filter(|key| {
                key.len() >= 2 && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
            .collect();
        orphans.sort();
        orphans.dedup();
        orphans
    }

    /// Files in `dir` whose stem is `stem`, with their path relative to `music_dir`.
    fn store_files_named(&self, dir: &str, sub: Option<&str>, stem: &str) -> Vec<PathBuf> {
        let rel_dir = match sub {
            Some(sub) => Path::new(dir).join(sub),
            None => PathBuf::from(dir),
        };
        std::fs::read_dir(self.music_dir.join(&rel_dir))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().file_stem().and_then(|s| s.to_str()) == Some(stem))
            .map(|e| rel_dir.join(e.file_name()))
            .collect()
    }

    /// Archive the blob of every merge orphan (its cover files stay, see
    /// [`archive_retired_files`](Self::archive_retired_files)). Idempotent, and it only
    /// ever touches hashes named by a live `Replaces` from `mdma-dedup`: other
    /// `NoLiveFacts` orphans (ADR-004 replace leftovers) are not its business.
    pub(super) fn cleanup_merge_orphans(&self, report: &mut DedupApplyReport) {
        for key in self.merge_orphan_candidates() {
            // Liveness is re-checked under the retire gate right before the files
            // move, so a track that came back since the candidate list was made
            // keeps its blob.
            let gate = self.retire_gate.lock().unwrap();
            self.archive_orphan_files_if_still_gone(&gate, &key, report);
        }
    }

    /// Archive the files of `key` unless it came back to life. The gate serialises
    /// against merges and the backfill. A new ingest (on the IPC thread or in the
    /// conversion worker) does not take it, so the check closes all but a tiny window, which is recoverable: files are archived, not deleted.
    fn archive_orphan_files_if_still_gone(
        &self,
        gate: &super::RetireGuard<'_>,
        key: &str,
        report: &mut DedupApplyReport,
    ) {
        if self.is_live(&ContentHash::new(key)) {
            return;
        }
        for blob in self.store_files_named("blobs", key.get(..2), key) {
            if self.archive_store_file(gate, &blob, report) {
                report.blobs_archived += 1;
            }
        }
    }
}

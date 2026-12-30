//! The read side of the library projection (ADR-030 §1): the one mapping from the
//! folded index to `TrackInfo`, the one search, and the one order.
//!
//! The library service answers its reads with these functions under its locks, and a
//! client holding a replica answers the same reads from its own fold, so the node and
//! a local fold over the same lines cannot disagree.

use crate::{
    hash_key, live_head, newest_first, try_parse_fact_line, CoverRef, FactLine, IndexedTrackInfo,
};
use acid_protocol::is_entity_match;
use library_ipc_protocol::{
    Bpm, DurationSeconds, FactType, FileIdentity, FileMatch, MatchTier, TrackInfo, TrackQuery,
    TrackState,
};
use library_search::{matches_query, TrackFields};
use music_facts::{ContentHash, MarkFilter, MusicValue};
use music_primitives::CoverHash;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Album name -> cover, for tracks that have both.
///
/// A track without cover art of its own shows the cover of its album. The cover of
/// the track with the smallest content hash wins, whatever the order of the tracks.
/// A track's cover is its effective one (`IndexedTrackInfo::effective_covers`): its own,
/// else the one it inherits along its `Replaces` lineage. The album shows the covers (hash
/// and legacy path together) of ONE representative track, so they never come from two
/// different tracks.
#[derive(Clone, Debug, Default)]
pub struct AlbumCovers(HashMap<String, AlbumCover>);

/// What an album shows: a cover by hash, a legacy cover by path, or both (at least one).
#[derive(Clone, Debug, PartialEq)]
struct AlbumCover {
    hash: Option<CoverHash>,
    path: Option<PathBuf>,
}

impl AlbumCovers {
    /// Build the cache from an indexed track list.
    pub fn build(tracks: &[IndexedTrackInfo]) -> Self {
        let mut by_album: HashMap<&str, Vec<&IndexedTrackInfo>> = HashMap::new();
        for track in tracks {
            if let Some(album) = &track.album {
                by_album.entry(album.as_str()).or_default().push(track);
            }
        }
        Self(
            by_album
                .into_iter()
                .filter_map(|(album, of_album)| Some((album.to_owned(), album_cover(&of_album)?)))
                .collect(),
        )
    }

    /// The covers of `album`, if any track on it has one.
    pub fn get(&self, album: &str) -> Option<CoverRef<'_>> {
        let cover = self.0.get(album)?;
        Some(CoverRef {
            hash: cover.hash.as_ref(),
            path: cover.path.as_deref(),
        })
    }
}

/// The cover an album shows: the effective covers of the representative track, the one
/// with the smallest content hash among `of_album` (the tracks of one album) that has
/// any, whatever their order.
fn album_cover(of_album: &[&IndexedTrackInfo]) -> Option<AlbumCover> {
    of_album
        .iter()
        .filter_map(|t| Some((t.content_hash.as_str(), t.effective_covers()?)))
        .min_by_key(|(hash, _)| *hash)
        .map(|(_, cover)| AlbumCover {
            hash: cover.hash.cloned(),
            path: cover.path.map(Path::to_path_buf),
        })
}

impl AlbumCovers {
    /// The image hashes the albums show.
    fn hashes(&self) -> impl Iterator<Item = &CoverHash> {
        self.0.values().filter_map(|cover| cover.hash.as_ref())
    }
}

/// The cover images the library's tracks refer to, by hash: what the cover store's sweep
/// must keep (ADR-042 §6, §7). The one place that says which covers are in use, built from
/// the same rule as the display ([`IndexedTrackInfo::effective_covers`] and
/// [`AlbumCovers`]), never from the raw `CoverArt` assertions: an assertion no track shows
/// is not a reference.
///
/// - Every live track's effective cover: its own, else the one it inherits along its
///   `Replaces` lineage. That includes the hash of a retired loser that a live heir inherits,
///   which is a reference of the heir, though the loser itself is not read. A hidden
///   (deleted) track counts: it can be restored.
/// - The albums' covers, which tracks without one of their own show.
///
/// `tracks` must have the lineage applied ([`LineageLog::apply_to`](crate::LineageLog::apply_to))
/// and `albums` be built from them; a caller whose lineage is not current must not use the
/// answer to remove anything. A track retired by a merge is not read for its own cover.
pub fn referenced_covers(tracks: &[IndexedTrackInfo], albums: &AlbumCovers) -> BTreeSet<CoverHash> {
    tracks
        .iter()
        .filter(|t| t.is_live() && !t.is_retired())
        .filter_map(|t| t.effective_cover().cloned())
        .chain(albums.hashes().cloned())
        .collect()
}

/// The covers a track shows: its own tier or the inherited one
/// ([`IndexedTrackInfo::effective_covers`]), else those of its album. The one place
/// the three tiers are ordered for display.
fn shown_covers<'a>(t: &'a IndexedTrackInfo, covers: &'a AlbumCovers) -> Option<CoverRef<'a>> {
    t.effective_covers()
        .or_else(|| covers.get(t.album.as_deref()?))
}

/// Convert an indexed track to the protocol `TrackInfo`.
pub fn track_info(t: &IndexedTrackInfo, covers: &AlbumCovers) -> TrackInfo {
    let shown = shown_covers(t, covers);
    TrackInfo {
        content_hash: t.content_hash.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        duration: t.duration_seconds.map(DurationSeconds::new),
        audio: t.audio,
        bpm: t.bpm.and_then(|b| Bpm::from_f32(b).ok()),
        key: t.key,
        blob_path: Some(t.blob_path.to_string_lossy().to_string()),
        cover_art_path: shown
            .and_then(|c| c.path)
            .map(|p| p.to_string_lossy().to_string()),
        cover: shown.and_then(|c| c.hash).cloned(),
        track_number: t.track_number,
        disc_number: t.disc_number,
        added: t.added_at.map(|dt| dt.to_rfc3339()),
        started: t.last_started.map(|dt| dt.to_rfc3339()),
        stopped: t.last_stopped.map(|dt| dt.to_rfc3339()),
        memory_cues: t.shown_cues(),
        beat_grid: t.beat_grid,
        beat_grid_by: t.beat_grid.and(t.beat_grid_by()),
        rekordbox_beat_grid: t.latest_grid_by(library_ipc_protocol::GridBy::Rekordbox),
        rekordbox_grids: t.live_grids_by(library_ipc_protocol::GridBy::Rekordbox),
        rekordbox_cues: t.claimed_cues_of(&library_ipc_protocol::rekordbox_source("")),
        user_cues_on_beat: Some(t.user_cues_on_beat()),
        cue_owner: Some(t.cue_owner()),
        sections: t.sections.clone(),
        role: t.role,
        energy: t.energy,
        genre: t.genre.clone(),
        label: t.label.clone(),
        styles: t.styles.clone(),
        year: t.year,
        recording_year: t.recording_year,
        comment: t.comment.clone(),
        album_artist: t.album_artist.clone(),
        isrc: t.isrc.clone(),
        full_genre: t.full_genre.clone(),
        marks: t.marks(),
        audio_hash: t.audio_hash().cloned(),
    }
}

/// The flat fields a `TrackQuery` is evaluated against. The one mapping from an
/// indexed track to `TrackFields`.
pub fn search_fields(t: &IndexedTrackInfo) -> TrackFields<'_> {
    TrackFields {
        title: t.title.as_deref(),
        artist: t.artist.as_deref(),
        album: t.album.as_deref(),
        label: t.label.as_deref(),
        genre: t.genre.as_deref(),
        styles: &t.styles,
        bpm: t.bpm,
        key: t.key,
        duration: t.duration_seconds,
        year: t.year,
        source: t.source.as_deref(),
        last_started: t.last_started,
        last_stopped: t.last_stopped,
        added: t.added_at,
        role: t.role,
        energy: t.energy.map(u8::from),
        marks: t.marks(),
        has_beat_grid: t.beat_grid.is_some(),
    }
}

/// Visible tracks (hidden ones excluded) that satisfy `keep`, in catalog order,
/// optionally limited. The one path every track list takes.
fn select(
    tracks: &[IndexedTrackInfo],
    covers: &AlbumCovers,
    keep: impl Fn(&IndexedTrackInfo) -> bool,
    limit: Option<usize>,
) -> Vec<TrackInfo> {
    let mut found: Vec<TrackInfo> = tracks
        .iter()
        .filter(|t| !t.is_hidden() && keep(t))
        .map(|t| track_info(t, covers))
        .collect();
    sort_catalog(&mut found);
    if let Some(n) = limit {
        found.truncate(n);
    }
    found
}

/// Tracks matching `query` (hidden tracks excluded), in catalog order.
pub fn search(
    tracks: &[IndexedTrackInfo],
    covers: &AlbumCovers,
    query: &TrackQuery,
) -> Vec<TrackInfo> {
    select(
        tracks,
        covers,
        |t| matches_query(query, &search_fields(t)),
        None,
    )
}

/// All visible tracks, in catalog order, optionally limited.
pub fn visible(
    tracks: &[IndexedTrackInfo],
    covers: &AlbumCovers,
    limit: Option<usize>,
) -> Vec<TrackInfo> {
    select(tracks, covers, |_| true, limit)
}

/// Visible tracks carrying a live mark admitted by `filter`, in catalog order.
pub fn marked(
    tracks: &[IndexedTrackInfo],
    covers: &AlbumCovers,
    filter: &MarkFilter,
) -> Vec<TrackInfo> {
    select(tracks, covers, |t| t.has_mark(filter), None)
}

/// The values currently asserted for `fact_type`, sorted.
pub fn fact_values(
    fact_index: &HashMap<FactType, HashSet<String>>,
    fact_type: &FactType,
) -> Vec<String> {
    let mut values: Vec<String> = fact_index
        .get(fact_type)
        .map(|set| set.iter().cloned().collect())
        .unwrap_or_default();
    values.sort();
    values
}

/// The tracks' own hashes and `EncodedFrom` aliases, keyed by [`hash_key`], for asking
/// [`ContentKeys::get`] many times over one index (`KnownFiles` asks once per file).
///
/// The own keys are those of the live tracks; the alias keys those of the live tracks no
/// `Replaces` retired (a merge carries a loser's aliases to the winner). Where two tracks
/// claim one key the first in `tracks` wins.
pub struct ContentKeys<'a> {
    tracks: &'a [IndexedTrackInfo],
    own: HashMap<String, usize>,
    alias: HashMap<String, usize>,
}

impl<'a> ContentKeys<'a> {
    pub fn new(tracks: &'a [IndexedTrackInfo]) -> Self {
        let mut own = HashMap::new();
        let mut alias = HashMap::new();
        for (i, track) in tracks.iter().enumerate().filter(|(_, t)| t.is_live()) {
            own.entry(hash_key(track.content_hash.as_str()))
                .or_insert(i);
            if !track.is_retired() {
                for source in track.encoded_from() {
                    alias.entry(hash_key(source.as_str())).or_insert(i);
                }
            }
        }
        Self { tracks, own, alias }
    }

    /// The track a file with this ContentHash is a duplicate of, and how: see
    /// [`known_content`].
    pub fn get(&self, hash: &ContentHash) -> Option<(&'a IndexedTrackInfo, MatchTier)> {
        let key = hash_key(hash.as_str());
        let (i, tier) = match self.own.get(&key) {
            Some(&i) => (i, MatchTier::Content),
            None => (*self.alias.get(&key)?, MatchTier::EncodedFrom),
        };
        let hit = &self.tracks[i];
        Some((live_head(self.tracks, hit).unwrap_or(hit), tier))
    }
}

/// The track a file with this ContentHash is a duplicate of, and how: the track with that
/// hash (`Content`), or else the track whose blob was encoded from it (`EncodedFrom`, an
/// AIFF that became a FLAC, ADR-037). This is the one definition of "known by content":
/// ingest dedup and `KnownFiles` both ask it ([`ContentKeys`] is the same question asked
/// many times), so they cannot disagree.
///
/// Hashes are compared as [`hash_key`] does (the `sha256:` prefix and case do not matter),
/// among the live tracks. A hit that a `Replaces` retired is followed to the copy that is
/// live now ([`live_head`]); when the lineage cannot be followed (it leaves the index or
/// loops) the hit itself is the answer, so the first tier that hits always answers. An alias
/// on a retired track is skipped: a merge carries it to the winner. A soft-deleted track
/// still answers (the file is known, only hidden).
pub fn known_content<'a>(
    tracks: &'a [IndexedTrackInfo],
    hash: &ContentHash,
) -> Option<(&'a IndexedTrackInfo, MatchTier)> {
    ContentKeys::new(tracks).get(hash)
}

/// What the library holds of each of `files`, in order (`KnownFiles`).
///
/// The tiers are tried in order and the first hit wins: the file's own ContentHash and the
/// `EncodedFrom` alias of an original that was converted (both [`known_content`]), then
/// the AudioHash, then the PcmHash, then the `ExportedPcm` of a file the node exported
/// (ADR-057). A hit on a track a `Replaces` retired is followed to
/// the copy that is live now, so `entity` is a live or a deleted track; only a broken
/// lineage (see [`known_content`]) leaves a retired track as the answer, as `dedup
/// unfinished` reports. A track with no facts left is not in `tracks`, so it is `New`.
///
/// The Audio and Pcm tiers can hit a group of copies. The answer names the newest live
/// copy (a deleted copy only when the whole group is deleted; ties go to the lowest hash,
/// [`newest_first`]); `others` counts the rest. A member whose lineage is broken is left
/// out of a group.
///
/// The maps (content, alias, Audio and Pcm) are built per call from `tracks`, once for all
/// the files: nothing is kept between requests.
pub fn known_files(tracks: &[IndexedTrackInfo], files: &[FileIdentity]) -> Vec<FileMatch> {
    let content = ContentKeys::new(tracks);
    let mut by_audio: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_pcm: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_exported: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, t) in tracks.iter().enumerate().filter(|(_, t)| t.is_live()) {
        for exported in t.exported_pcms() {
            by_exported.entry(exported).or_default().push(i);
        }
        for audio in t.audio_hashes() {
            by_audio.entry(audio).or_default().push(i);
        }
        for pcm in t.pcm_hashes() {
            by_pcm.entry(pcm).or_default().push(i);
        }
    }

    let known = |track: &IndexedTrackInfo, by: MatchTier, others: usize| FileMatch::Known {
        entity: track.content_hash.clone(),
        by: by.into(),
        state: track_state(track),
        others: u32::try_from(others).unwrap_or(u32::MAX),
    };
    let group = |indices: Option<&Vec<usize>>, by: MatchTier| {
        let mut heads: Vec<&IndexedTrackInfo> = indices?
            .iter()
            .filter_map(|&i| live_head(tracks, &tracks[i]))
            .collect();
        heads.sort_by(|a, b| {
            a.is_hidden().cmp(&b.is_hidden()).then_with(|| {
                newest_first(
                    (&a.added_at, &a.content_hash),
                    (&b.added_at, &b.content_hash),
                )
            })
        });
        heads.dedup_by(|a, b| a.content_hash == b.content_hash);
        let winner = heads.first()?;
        Some(known(winner, by, heads.len() - 1))
    };

    files
        .iter()
        .map(|file| {
            content
                .get(&file.content)
                .map(|(track, by)| known(track, by, 0))
                .or_else(|| {
                    file.audio
                        .as_ref()
                        .and_then(|a| group(by_audio.get(a.as_str()), MatchTier::Audio))
                })
                .or_else(|| {
                    file.pcm
                        .as_ref()
                        .and_then(|p| group(by_pcm.get(p.as_str()), MatchTier::Pcm))
                })
                .or_else(|| {
                    file.pcm
                        .as_ref()
                        .and_then(|p| group(by_exported.get(p.as_str()), MatchTier::Exported))
                })
                .unwrap_or(FileMatch::New)
        })
        .collect()
}

fn track_state(track: &IndexedTrackInfo) -> TrackState {
    if track.is_purged() {
        TrackState::Purged
    } else if track.is_hidden() {
        TrackState::Deleted
    } else {
        TrackState::Live
    }
}

/// The tracks in the bin (ADR-055): hidden by a `Deleted` fact, not yet purged, and not a
/// retired merge loser. Newest binned first, ties by hash: the one order of the bin list.
pub fn binned_tracks(tracks: &[IndexedTrackInfo]) -> Vec<&IndexedTrackInfo> {
    let mut binned: Vec<&IndexedTrackInfo> = tracks
        .iter()
        .filter(|t| t.in_bin() && !t.is_purged())
        .collect();
    binned.sort_by(|a, b| {
        b.deleted_at
            .cmp(&a.deleted_at)
            .then_with(|| a.content_hash.cmp(&b.content_hash))
    });
    binned
}

/// One row of the bin list for `track`, whose stored file is `bytes` long and which
/// `playlist_refs` playlist lines name.
pub fn binned_row(
    track: &IndexedTrackInfo,
    bytes: u64,
    playlist_refs: usize,
) -> library_ipc_protocol::BinnedTrack {
    library_ipc_protocol::BinnedTrack {
        hash: track.content_hash.clone(),
        artist: track.artist.clone(),
        title: track.title.clone(),
        binned_at: track
            .deleted_at
            .map(|at| at.to_rfc3339())
            .unwrap_or_default(),
        bytes,
        playlist_refs,
    }
}

/// How many entry lines of the `playlists` (their texts) name the track `hash`: a line counts
/// when its token resolves to that track, as a playlist read would resolve it, so a short
/// token that is ambiguous with another track counts for neither.
pub fn playlist_refs<'a>(
    tracks: &[IndexedTrackInfo],
    playlists: impl IntoIterator<Item = &'a str>,
    hash: &ContentHash,
) -> usize {
    let key = hash_key(hash.as_str());
    playlists
        .into_iter()
        .flat_map(library_ipc_protocol::playlist_hashes)
        .filter(|token| token_names(tracks, token, hash, &key))
        .count()
}

/// For each of `hashes`, how many of the `playlists` (their texts) name it in at least one
/// line, a line naming a track as [`playlist_refs`] counts it ([`token_names`]'s rule).
///
/// Each token's key is computed once per playlist, and a token is resolved (a scan over every
/// track) at most once per call, only when it is a prefix of one of `hashes`: equal keys
/// resolve alike, since the resolution compares the same normalised form.
pub fn playlists_naming<'a>(
    tracks: &[IndexedTrackInfo],
    playlists: impl IntoIterator<Item = &'a str>,
    hashes: &[&ContentHash],
) -> Vec<usize> {
    let keys: Vec<String> = hashes.iter().map(|h| hash_key(h.as_str())).collect();
    let mut resolved: HashMap<String, Option<&ContentHash>> = HashMap::new();
    let mut counts = vec![0; hashes.len()];
    for text in playlists {
        let mut named = vec![false; hashes.len()];
        for token in library_ipc_protocol::playlist_hashes(text) {
            let token_key = hash_key(token);
            for (i, key) in keys.iter().enumerate() {
                if named[i] || !key.starts_with(&token_key) {
                    continue;
                }
                let found = *resolved.entry(token_key.clone()).or_insert_with(|| {
                    crate::resolve_prefix(tracks, token)
                        .ok()
                        .map(|t| &t.content_hash)
                });
                named[i] = found == Some(hashes[i]);
            }
        }
        for (count, named) in counts.iter_mut().zip(named) {
            *count += usize::from(named);
        }
    }
    counts
}

/// Whether a playlist line's `token` names the track `hash` (whose [`hash_key`] is `key`): it
/// resolves to that track, as a playlist read resolves it, so a short token that is ambiguous
/// with another track names neither. A token that is not a prefix of the hash cannot resolve
/// to it, so the scan over every track is made only for the tokens that can.
fn token_names(tracks: &[IndexedTrackInfo], token: &str, hash: &ContentHash, key: &str) -> bool {
    key.starts_with(&hash_key(token))
        && matches!(
            crate::resolve_prefix(tracks, token),
            Ok(found) if found.content_hash == *hash
        )
}

/// Format a MusicValue for display (returns type name and string value).
pub fn format_fact_for_display(value: &MusicValue) -> (String, String) {
    music_facts::display_known(value)
}

/// The facts of `entity` among the raw fact `lines`, formatted for display, in log
/// order. A line belongs to the entity by the one key rule of the fact log
/// (`acid_protocol::is_entity_match`); lines that are not facts are skipped. A fact this
/// build does not know is listed as its tag and the compact JSON of its value
/// (ADR-053 §4), so `mdma library fact` shows what the folds do not read.
pub fn entity_facts<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    entity: &ContentHash,
) -> Vec<(String, String)> {
    lines
        .into_iter()
        .filter(|line| line.contains(entity.as_str()) && is_entity_match(line, entity.as_str()))
        .filter_map(|line| match try_parse_fact_line(line) {
            FactLine::Known(fact) => Some(format_fact_for_display(fact.value())),
            FactLine::Unknown(fact) => Some(music_facts::display_unknown(fact.value())),
            FactLine::Unparseable(_) => None,
        })
        .collect()
}

/// Put `tracks` in catalog order (ADR-030 §1.2): artist, album, disc, track, then
/// content hash.
///
/// Text compares case-insensitively (`str::to_lowercase`); equal folded text is then
/// ordered by the original text, so the order is total. Disc and track compare as
/// numbers. A missing value sorts last, for every key.
pub fn sort_catalog(tracks: &mut [TrackInfo]) {
    tracks.sort_by_cached_key(|t| {
        (
            text_key(&t.artist),
            text_key(&t.album),
            number_key(t.disc_number),
            number_key(t.track_number),
            t.content_hash.as_str().to_owned(),
        )
    });
}

/// Sort key of an optional text: present before missing, then folded, then original.
fn text_key(text: &Option<String>) -> (bool, String, String) {
    (
        text.is_none(),
        text.as_deref().map(str::to_lowercase).unwrap_or_default(),
        text.clone().unwrap_or_default(),
    )
}

/// Sort key of an optional number: present before missing, then numeric.
fn number_key(number: Option<u32>) -> (bool, u32) {
    (number.is_none(), number.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project_lines, MusicFact};
    use library_ipc_protocol::KeyQuery;
    use music_facts::{Artist, FactSource, Mark, Title};
    use pretty_assertions::assert_eq;
    use stainless_facts::{Fact, Operation};

    fn indexed(hash: &str) -> IndexedTrackInfo {
        IndexedTrackInfo::new_empty(hash.to_owned())
    }

    fn info(t: &IndexedTrackInfo) -> TrackInfo {
        track_info(t, &AlbumCovers::default())
    }

    /// The tag scalars reach the wire `TrackInfo` as folded: the year the user changed to
    /// (not the first one), and no comment once it is retracted.
    #[test]
    fn the_track_info_carries_the_current_tags() {
        use chrono::{TimeZone, Utc};
        let source = FactSource::new("mdma", "1", "User");
        let fact = |value: MusicValue, n: u32, op: Operation| -> MusicFact {
            Fact::new(
                ContentHash::new("sha256:aa01"),
                value,
                Utc.with_ymd_and_hms(2026, 1, n, 0, 0, 0).unwrap(),
                source.clone(),
                op,
            )
        };
        let year = |y| MusicValue::Year(music_facts::Year::new(y));
        let comment = MusicValue::Comment("nice".into());
        let projection = crate::project(vec![
            fact(MusicValue::Title(Title::new("T")), 1, Operation::Assert),
            fact(year(2001), 2, Operation::Assert),
            fact(comment.clone(), 3, Operation::Assert),
            fact(year(2020), 4, Operation::Assert),
            fact(comment, 5, Operation::Retract),
        ]);
        let t = info(&projection.tracks[0]);
        assert_eq!(t.year, Some(2020));
        assert_eq!(t.comment, None);
    }

    /// The AudioHash fact reaches the wire `TrackInfo` (the key of the spectrum file): the
    /// latest live one, and none once it is retracted or when the track has none.
    #[test]
    fn the_track_info_carries_the_audio_hash() {
        use chrono::{TimeZone, Utc};
        let source = FactSource::new("mdma", "1", "User");
        let fact = |value: MusicValue, n: u32, op: Operation| -> MusicFact {
            Fact::new(
                ContentHash::new("sha256:aa01"),
                value,
                Utc.with_ymd_and_hms(2026, 1, n, 0, 0, 0).unwrap(),
                source.clone(),
                op,
            )
        };
        let audio =
            |n: u8| MusicValue::AudioHash(music_primitives::AudioHash::from_sha256_v1([n; 32]));
        let title = || MusicValue::Title(Title::new("T"));
        let of = |facts: Vec<MusicFact>| info(&crate::project(facts).tracks[0]);

        let none = of(vec![fact(title(), 1, Operation::Assert)]);
        assert_eq!(none.audio_hash, None);

        let one = of(vec![
            fact(title(), 1, Operation::Assert),
            fact(audio(1), 2, Operation::Assert),
        ]);
        assert_eq!(
            one.audio_hash,
            Some(music_primitives::AudioHash::from_sha256_v1([1; 32]))
        );

        let latest = of(vec![
            fact(title(), 1, Operation::Assert),
            fact(audio(1), 2, Operation::Assert),
            fact(audio(2), 3, Operation::Assert),
        ]);
        assert_eq!(
            latest.audio_hash,
            Some(music_primitives::AudioHash::from_sha256_v1([2; 32]))
        );

        let retracted = of(vec![
            fact(title(), 1, Operation::Assert),
            fact(audio(1), 2, Operation::Assert),
            fact(audio(1), 3, Operation::Retract),
        ]);
        assert_eq!(retracted.audio_hash, None);
    }

    /// After a dedup merge (`Replaces(loser)` on the winner, ADR-013) the winner's spectrum is
    /// keyed by the winner's own AudioHash, not the loser's.
    #[test]
    fn a_merged_winner_keeps_the_audio_hash_of_its_own_file() {
        use chrono::{TimeZone, Utc};
        let source = FactSource::new("mdma", "1", "User");
        let fact = |entity: &str, value: MusicValue, n: u32, op: Operation| -> MusicFact {
            Fact::new(
                ContentHash::new(entity),
                value,
                Utc.with_ymd_and_hms(2026, 1, n, 0, 0, 0).unwrap(),
                source.clone(),
                op,
            )
        };
        let audio =
            |n: u8| MusicValue::AudioHash(music_primitives::AudioHash::from_sha256_v1([n; 32]));
        let title = || MusicValue::Title(Title::new("T"));
        let projection = crate::project(vec![
            fact("sha256:loser", title(), 1, Operation::Assert),
            fact("sha256:loser", audio(1), 2, Operation::Assert),
            fact("sha256:winner", title(), 3, Operation::Assert),
            fact("sha256:winner", audio(2), 4, Operation::Assert),
            fact(
                "sha256:winner",
                MusicValue::Replaces(ContentHash::new("sha256:loser")),
                5,
                Operation::Assert,
            ),
        ]);
        let winner = projection
            .tracks
            .iter()
            .find(|t| t.content_hash.as_str() == "sha256:winner")
            .unwrap();
        assert_eq!(
            info(winner).audio_hash,
            Some(music_primitives::AudioHash::from_sha256_v1([2; 32]))
        );
    }

    mod bin {
        use super::*;
        use chrono::{TimeZone, Utc};
        use pretty_assertions::assert_eq;

        fn at(day: u32) -> Option<chrono::DateTime<Utc>> {
            Some(Utc.with_ymd_and_hms(2026, 12, day, 9, 0, 0).unwrap())
        }

        fn track(hash: &str, deleted: Option<u32>, purged: Option<u32>) -> IndexedTrackInfo {
            let mut t = indexed(hash);
            t.deleted_at = deleted.and_then(at);
            t.purged_at = purged.and_then(at);
            t
        }

        #[test]
        fn the_bin_holds_binned_unpurged_tracks_newest_first() {
            let tracks = vec![
                track("sha256:aa01", None, None),
                track("sha256:aa02", Some(3), None),
                track("sha256:aa03", Some(5), None),
                track("sha256:aa04", Some(4), Some(6)),
            ];
            let hashes: Vec<&str> = binned_tracks(&tracks)
                .iter()
                .map(|t| t.content_hash.as_str())
                .collect();
            assert_eq!(hashes, vec!["sha256:aa03", "sha256:aa02"]);
        }

        #[test]
        fn a_row_carries_the_binned_time_size_and_refs() {
            let mut t = track("sha256:aa02", Some(3), None);
            t.artist = Some("A".into());
            let row = binned_row(&t, 42, 2);
            assert_eq!(row.hash.as_str(), "sha256:aa02");
            assert_eq!(row.artist.as_deref(), Some("A"));
            assert_eq!((row.bytes, row.playlist_refs), (42, 2));
            assert!(row.binned_at.starts_with("2026-12-03T09:00:00"));
        }

        #[test]
        fn playlist_refs_count_the_lines_that_resolve_to_the_track() {
            let tracks = vec![
                track("sha256:aa0011", Some(3), None),
                track("sha256:aa0022", None, None),
            ];
            let lists = ["# x\nsha256:aa0011  one\naa0011\n", "aa0022\naa00\n"];
            let h = tracks[0].content_hash.clone();
            // the ambiguous `aa00` counts for neither track
            assert_eq!(playlist_refs(&tracks, lists, &h), 2);
            let other = tracks[1].content_hash.clone();
            assert_eq!(playlist_refs(&tracks, lists, &other), 1);
        }

        #[test]
        fn playlists_naming_counts_each_playlist_once_by_the_same_rule() {
            let tracks = vec![
                track("sha256:aa0011", None, None),
                track("sha256:aa0022", None, None),
                track("sha256:bb0033", None, None),
            ];
            // twice in the first list, once in the second; `aa00` is ambiguous and names neither
            let lists = [
                "# x\nsha256:aa0011  one\naa0011\n",
                "aa0022\naa00\nAA0011\n",
                "",
            ];
            let hashes: Vec<&ContentHash> = tracks.iter().map(|t| &t.content_hash).collect();
            assert_eq!(playlists_naming(&tracks, lists, &hashes), vec![2, 1, 0]);
            // the same lines, counted as lines
            assert_eq!(playlist_refs(&tracks, lists, &tracks[0].content_hash), 3);
        }
    }

    mod known {
        use super::*;
        use chrono::{TimeZone, Utc};
        use music_primitives::{AudioHash, PcmHash};
        use pretty_assertions::assert_eq;

        fn src() -> FactSource {
            FactSource::new("t", "1", "Test")
        }

        fn h(name: &str) -> ContentHash {
            ContentHash::new(format!("sha256:{name}"))
        }

        fn audio(n: u8) -> AudioHash {
            AudioHash::from_sha256_v1([n; 32])
        }

        fn pcm(n: u8) -> PcmHash {
            PcmHash::from_sha256_v1([n; 32])
        }

        /// A track `name` added on day `day`, holding `facts`.
        fn track(name: &str, day: u32, facts: Vec<MusicValue>) -> IndexedTrackInfo {
            let mut t = indexed(&format!("sha256:{name}"));
            t.added_at = Some(Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap());
            t.provenance = facts.into_iter().map(|v| (v, src())).collect();
            // a live track holds at least one assertion
            t.provenance
                .push((MusicValue::Title(Title::new(name)), src()));
            t
        }

        fn deleted(mut t: IndexedTrackInfo) -> IndexedTrackInfo {
            t.deleted_at = Some(Utc::now());
            t
        }

        fn retired_by(mut t: IndexedTrackInfo, winner: &str) -> IndexedTrackInfo {
            t.retired_by = Some(format!("sha256:{winner}"));
            t
        }

        fn file(content: &str, audio: Option<u8>, pcm_n: Option<u8>) -> FileIdentity {
            FileIdentity {
                content: h(content),
                audio: audio.map(self::audio),
                pcm: pcm_n.map(pcm),
            }
        }

        fn known(entity: &str, by: MatchTier, state: TrackState, others: u32) -> FileMatch {
            FileMatch::Known {
                entity: h(entity),
                by: by.into(),
                state,
                others,
            }
        }

        fn ask(tracks: &[IndexedTrackInfo], files: Vec<FileIdentity>) -> Vec<FileMatch> {
            known_files(tracks, &files)
        }

        #[test]
        fn the_tiers_are_tried_content_then_encoded_from_then_audio_then_pcm() {
            let tracks = vec![
                track("a", 1, vec![MusicValue::AudioHash(audio(1))]),
                track("b", 1, vec![MusicValue::EncodedFrom(h("orig"))]),
                track("c", 1, vec![MusicValue::AudioHash(audio(3))]),
                track("d", 1, vec![MusicValue::PcmHash(pcm(4))]),
            ];
            let live = TrackState::Live;
            assert_eq!(
                ask(
                    &tracks,
                    vec![
                        file("a", Some(3), Some(4)),
                        file("orig", Some(3), None),
                        file("x", Some(3), Some(4)),
                        file("x", Some(9), Some(4)),
                        file("x", Some(9), Some(9)),
                        file("x", None, None),
                    ]
                ),
                vec![
                    known("a", MatchTier::Content, live, 0),
                    known("b", MatchTier::EncodedFrom, live, 0),
                    known("c", MatchTier::Audio, live, 0),
                    known("d", MatchTier::Pcm, live, 0),
                    FileMatch::New,
                    FileMatch::New,
                ]
            );
        }

        #[test]
        fn an_exported_pcm_answers_last_and_a_pcm_hit_wins_over_it() {
            let tracks = vec![
                track("a", 1, vec![MusicValue::ExportedPcm(pcm(5))]),
                track("b", 1, vec![MusicValue::PcmHash(pcm(6))]),
                track("c", 1, vec![MusicValue::ExportedPcm(pcm(6))]),
            ];
            let live = TrackState::Live;
            assert_eq!(
                ask(
                    &tracks,
                    vec![
                        file("x", None, Some(5)),
                        file("x", None, Some(6)),
                        file("x", None, Some(9)),
                    ]
                ),
                vec![
                    known("a", MatchTier::Exported, live, 0),
                    known("b", MatchTier::Pcm, live, 0),
                    FileMatch::New,
                ]
            );
        }

        #[test]
        fn the_exported_pcms_of_a_track_are_a_set_of_its_facts() {
            let t = track(
                "a",
                1,
                vec![
                    MusicValue::ExportedPcm(pcm(1)),
                    MusicValue::PcmHash(pcm(2)),
                    MusicValue::ExportedPcm(pcm(3)),
                ],
            );
            assert_eq!(
                t.exported_pcms().collect::<Vec<_>>(),
                vec![pcm(1).as_str(), pcm(3).as_str()]
            );
        }

        #[test]
        fn a_hash_is_matched_with_or_without_its_prefix_and_in_either_case() {
            let tracks = vec![track("abcdef", 1, vec![])];
            let file = FileIdentity {
                content: ContentHash::new("ABCDEF"),
                audio: None,
                pcm: None,
            };
            assert_eq!(
                ask(&tracks, vec![file]),
                vec![known("abcdef", MatchTier::Content, TrackState::Live, 0)]
            );
        }

        #[test]
        fn a_deleted_track_is_known_as_deleted_in_every_tier() {
            let tracks = vec![deleted(track(
                "t",
                1,
                vec![
                    MusicValue::AudioHash(audio(1)),
                    MusicValue::PcmHash(pcm(1)),
                    MusicValue::EncodedFrom(h("orig")),
                ],
            ))];
            let gone = TrackState::Deleted;
            assert_eq!(
                ask(
                    &tracks,
                    vec![
                        file("t", None, None),
                        file("orig", None, None),
                        file("x", Some(1), None),
                        file("x", None, Some(1)),
                    ]
                ),
                vec![
                    known("t", MatchTier::Content, gone, 0),
                    known("t", MatchTier::EncodedFrom, gone, 0),
                    known("t", MatchTier::Audio, gone, 0),
                    known("t", MatchTier::Pcm, gone, 0),
                ]
            );
        }

        #[test]
        fn a_retired_copy_resolves_along_the_lineage_to_the_live_heir() {
            // loser -> middle -> winner, each retired by the next
            let tracks = vec![
                retired_by(
                    track("loser", 1, vec![MusicValue::AudioHash(audio(1))]),
                    "middle",
                ),
                retired_by(track("middle", 2, vec![]), "winner"),
                track("winner", 3, vec![MusicValue::EncodedFrom(h("orig"))]),
            ];
            assert_eq!(
                ask(
                    &tracks,
                    vec![
                        file("loser", None, None),
                        file("x", Some(1), None),
                        file("orig", None, None),
                    ]
                ),
                vec![
                    known("winner", MatchTier::Content, TrackState::Live, 0),
                    known("winner", MatchTier::Audio, TrackState::Live, 0),
                    known("winner", MatchTier::EncodedFrom, TrackState::Live, 0),
                ]
            );
        }

        #[test]
        fn a_broken_lineage_is_answered_by_the_hit_itself_at_its_own_tier() {
            // The loser's winner is gone from the index: the lineage cannot be followed.
            let tracks = vec![
                retired_by(
                    track("loser", 1, vec![MusicValue::EncodedFrom(h("orig"))]),
                    "gone",
                ),
                // a live track with the same audio must not take the Content hit
                track("other", 2, vec![MusicValue::AudioHash(audio(1))]),
            ];
            let mut with_audio = tracks.clone();
            with_audio[0]
                .provenance
                .push((MusicValue::AudioHash(audio(1)), src()));
            assert_eq!(
                ask(
                    &with_audio,
                    vec![file("loser", Some(1), None), file("orig", Some(1), None)]
                ),
                vec![
                    known("loser", MatchTier::Content, TrackState::Live, 0),
                    // (the alias pass skips a retired track, so this is the Audio tier's)
                    known("other", MatchTier::Audio, TrackState::Live, 0),
                ]
            );
            // a broken-lineage member is no member of an Audio group
            assert_eq!(
                ask(&tracks, vec![file("x", Some(1), None)]),
                vec![known("other", MatchTier::Audio, TrackState::Live, 0)]
            );
        }

        #[test]
        fn a_broken_lineage_hit_that_is_deleted_says_deleted() {
            let tracks = vec![retired_by(deleted(track("loser", 1, vec![])), "gone")];
            assert_eq!(
                ask(&tracks, vec![file("loser", None, None)]),
                vec![known("loser", MatchTier::Content, TrackState::Deleted, 0)]
            );
        }

        #[test]
        fn known_content_is_one_function_for_the_content_tiers() {
            let tracks = vec![
                retired_by(track("loser", 1, vec![]), "middle"),
                retired_by(track("middle", 2, vec![]), "winner"),
                track("winner", 3, vec![MusicValue::EncodedFrom(h("ORIG"))]),
                retired_by(track("lost", 4, vec![]), "gone"),
            ];
            let answer = |name: &str| {
                known_content(&tracks, &h(name))
                    .map(|(t, tier)| (t.content_hash.as_str().to_owned(), tier))
            };
            let winner = |tier| Some(("sha256:winner".to_owned(), tier));
            assert_eq!(answer("loser"), winner(MatchTier::Content));
            assert_eq!(answer("middle"), winner(MatchTier::Content));
            assert_eq!(answer("winner"), winner(MatchTier::Content));
            assert_eq!(answer("orig"), winner(MatchTier::EncodedFrom));
            // a broken chain answers the track itself
            assert_eq!(
                answer("lost"),
                Some(("sha256:lost".to_owned(), MatchTier::Content))
            );
            assert_eq!(answer("nothing"), None);
        }

        #[test]
        fn content_keys_answer_what_known_content_answers_and_the_first_track_wins_a_tie() {
            let tracks = vec![
                track("first", 1, vec![MusicValue::EncodedFrom(h("orig"))]),
                track("second", 2, vec![MusicValue::EncodedFrom(h("orig"))]),
                retired_by(
                    track("loser", 3, vec![MusicValue::EncodedFrom(h("late"))]),
                    "second",
                ),
            ];
            let keys = ContentKeys::new(&tracks);
            for asked in [
                "first", "second", "loser", "orig", "late", "nothing", "SHA256:x",
            ] {
                let one = known_content(&tracks, &h(asked))
                    .map(|(t, tier)| (t.content_hash.clone(), tier));
                let many = keys
                    .get(&h(asked))
                    .map(|(t, tier)| (t.content_hash.clone(), tier));
                assert_eq!(one, many, "{asked}");
            }
            assert_eq!(
                keys.get(&h("orig")).map(|(t, _)| t.content_hash.as_str()),
                Some("sha256:first")
            );
            // an alias on a retired track is skipped
            assert!(keys.get(&h("late")).is_none());
        }

        #[test]
        fn known_content_prefers_the_own_hash_to_an_alias_and_skips_non_live_tracks() {
            let mut gone = track("gone", 1, vec![MusicValue::EncodedFrom(h("x"))]);
            gone.provenance.clear();
            let tracks = vec![
                gone,
                track("alias", 1, vec![MusicValue::EncodedFrom(h("own"))]),
                track("own", 2, vec![]),
            ];
            assert_eq!(
                known_content(&tracks, &h("own")).map(|(t, tier)| (t.content_hash.as_str(), tier)),
                Some(("sha256:own", MatchTier::Content))
            );
            assert!(known_content(&tracks, &h("x")).is_none(), "not live");
            assert!(known_content(&tracks, &h("gone")).is_none(), "not live");
        }

        #[test]
        fn the_same_audio_twice_on_one_track_is_no_other_copy() {
            let tracks = vec![track(
                "a",
                1,
                vec![
                    MusicValue::AudioHash(audio(1)),
                    MusicValue::AudioHash(audio(1)),
                ],
            )];
            assert_eq!(
                ask(&tracks, vec![file("x", Some(1), None)]),
                vec![known("a", MatchTier::Audio, TrackState::Live, 0)]
            );
        }

        #[test]
        fn a_track_that_is_not_live_is_not_known() {
            let mut gone = track("gone", 1, vec![MusicValue::AudioHash(audio(1))]);
            gone.provenance.clear();
            assert_eq!(
                ask(&[gone], vec![file("gone", Some(1), None)]),
                vec![FileMatch::New]
            );
        }

        #[test]
        fn a_group_names_its_newest_live_copy_and_counts_the_others() {
            let tracks = vec![
                track("old", 1, vec![MusicValue::AudioHash(audio(1))]),
                track("new", 5, vec![MusicValue::AudioHash(audio(1))]),
                deleted(track(
                    "newer-in-bin",
                    9,
                    vec![MusicValue::AudioHash(audio(1))],
                )),
                // a retired copy is the same entity as its heir: not counted twice
                retired_by(
                    track("lost", 2, vec![MusicValue::AudioHash(audio(1))]),
                    "new",
                ),
            ];
            assert_eq!(
                ask(&tracks, vec![file("x", Some(1), None)]),
                vec![known("new", MatchTier::Audio, TrackState::Live, 2)]
            );
        }

        #[test]
        fn a_group_of_equally_new_copies_names_the_lowest_hash() {
            let tracks = vec![
                track("b", 1, vec![MusicValue::PcmHash(pcm(1))]),
                track("a", 1, vec![MusicValue::PcmHash(pcm(1))]),
            ];
            assert_eq!(
                ask(&tracks, vec![file("x", None, Some(1))]),
                vec![known("a", MatchTier::Pcm, TrackState::Live, 1)]
            );
        }

        #[test]
        fn an_empty_index_and_an_empty_request_answer_nothing_known() {
            assert_eq!(
                ask(&[], vec![file("x", Some(1), Some(1))]),
                vec![FileMatch::New]
            );
            assert_eq!(ask(&[], vec![]), vec![]);
        }
    }

    fn hashes(tracks: &[TrackInfo]) -> Vec<&str> {
        tracks.iter().map(|t| t.content_hash.as_str()).collect()
    }

    fn catalog_entry(
        hash: &str,
        artist: Option<&str>,
        album: Option<&str>,
        disc: Option<u32>,
        track: Option<u32>,
    ) -> TrackInfo {
        let mut t = indexed(hash);
        t.artist = artist.map(str::to_owned);
        t.album = album.map(str::to_owned);
        t.disc_number = disc;
        t.track_number = track;
        info(&t)
    }

    fn sorted(mut tracks: Vec<TrackInfo>) -> Vec<TrackInfo> {
        sort_catalog(&mut tracks);
        tracks
    }

    #[test]
    fn track_info_carries_the_main_genre() {
        let mut with = indexed("h1");
        with.genre = Some("Techno".to_owned());

        assert_eq!(info(&with).genre.as_deref(), Some("Techno"));
        assert_eq!(info(&indexed("h2")).genre, None);
    }

    #[test]
    fn track_info_carries_the_exact_duration_next_to_the_seconds() {
        use music_facts::{DurationMs, DurationSeconds as Secs};
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let at = chrono::Utc::now();
        let mut t = indexed("h1");
        assert_eq!(info(&t).audio.duration_ms, None);

        for v in [
            MusicValue::DurationSeconds(Secs::new(367)),
            MusicValue::DurationMs(DurationMs::new(367_123)),
        ] {
            crate::apply_fact_to_track(&mut t, &v, at, Operation::Assert, &source);
        }
        let got = info(&t);
        assert_eq!(got.audio.duration_ms, Some(DurationMs::new(367_123)));
        assert_eq!(got.duration.map(|d| d.value()), Some(367));

        let retract = MusicValue::DurationMs(DurationMs::new(367_123));
        crate::apply_fact_to_track(&mut t, &retract, at, Operation::Retract, &source);
        assert_eq!(info(&t).audio.duration_ms, None);
    }

    #[test]
    fn track_info_carries_the_bitrate_and_sample_rate_and_drops_them_on_retract() {
        use music_facts::{Bitrate, SampleRate};
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let at = chrono::Utc::now();
        let mut t = indexed("h1");
        let (rate, hz) = (Bitrate::new(1411), SampleRate::new(44100));
        for v in [MusicValue::Bitrate(rate), MusicValue::SampleRate(hz)] {
            crate::apply_fact_to_track(&mut t, &v, at, Operation::Assert, &source);
        }
        let got = info(&t);
        assert_eq!(got.audio.bitrate, Some(rate));
        assert_eq!(got.audio.sample_rate, Some(hz));

        crate::apply_fact_to_track(
            &mut t,
            &MusicValue::Bitrate(rate),
            at,
            Operation::Retract,
            &source,
        );
        let got = info(&t);
        assert_eq!(got.audio.bitrate, None);
        assert_eq!(got.audio.sample_rate, Some(hz), "the other property stays");

        crate::apply_fact_to_track(
            &mut t,
            &MusicValue::SampleRate(hz),
            at,
            Operation::Retract,
            &source,
        );
        assert_eq!(info(&t).audio.sample_rate, None);
    }

    /// What a size check of a PCM file needs (the stick import's probable tier): the bit depth
    /// and the channels the ingest measured, folded like the other audio properties.
    #[test]
    fn track_info_carries_the_bit_depth_and_channels_and_drops_them_on_retract() {
        use music_facts::{BitDepth, Channels};
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let at = chrono::Utc::now();
        let mut t = indexed("h1");
        let (depth, channels) = (BitDepth::new(24), Channels::new(2));
        for v in [MusicValue::BitDepth(depth), MusicValue::Channels(channels)] {
            crate::apply_fact_to_track(&mut t, &v, at, Operation::Assert, &source);
        }
        let got = info(&t);
        assert_eq!(got.audio.bit_depth, Some(depth));
        assert_eq!(got.audio.channels, Some(channels));

        crate::apply_fact_to_track(
            &mut t,
            &MusicValue::BitDepth(depth),
            at,
            Operation::Retract,
            &source,
        );
        let got = info(&t);
        assert_eq!(got.audio.bit_depth, None);
        assert_eq!(
            got.audio.channels,
            Some(channels),
            "the other property stays"
        );
    }

    // ---- referenced covers ---------------------------------------------------------

    fn cover(byte: &str) -> CoverHash {
        format!("sha256:{}", byte.repeat(32)).parse().unwrap()
    }

    /// A live track (it holds one assertion) of `album`, with its own cover.
    fn live(hash: &str, album: Option<&str>, own: Option<&str>) -> IndexedTrackInfo {
        let mut t = indexed(hash);
        crate::apply_fact_to_track(
            &mut t,
            &MusicValue::Title(Title::new("t")),
            chrono::Utc::now(),
            Operation::Assert,
            &FactSource::new("test", "1.0.0", "Unknown"),
        );
        t.album = album.map(str::to_owned);
        t.cover = own.map(cover);
        t
    }

    fn referenced(tracks: &[IndexedTrackInfo]) -> Vec<CoverHash> {
        referenced_covers(tracks, &AlbumCovers::build(tracks))
            .into_iter()
            .collect()
    }

    #[test]
    fn a_track_refers_to_its_own_cover_and_an_inherited_one_it_shows() {
        let own = live("sha256:a", None, Some("aa"));
        let mut heir = live("sha256:b", None, None);
        heir.inherited_cover = Some(cover("bb"));
        assert_eq!(referenced(&[own, heir]), vec![cover("aa"), cover("bb")]);
    }

    #[test]
    fn an_inherited_cover_the_track_does_not_show_is_not_referenced() {
        let mut heir = live("sha256:b", None, Some("aa"));
        heir.inherited_cover = Some(cover("bb"));
        assert_eq!(referenced(&[heir]), vec![cover("aa")]);
    }

    #[test]
    fn a_retired_track_refers_to_nothing_and_a_hidden_one_still_does() {
        let mut retired = live("sha256:a", None, Some("aa"));
        retired.retired_by = Some("sha256:b".to_owned());
        let mut hidden = live("sha256:c", None, Some("cc"));
        hidden.deleted_at = Some(chrono::Utc::now());
        assert_eq!(referenced(&[retired, hidden]), vec![cover("cc")]);
    }

    #[test]
    fn an_albums_cover_is_referenced_even_when_its_track_is_retired() {
        // The retired track is not read for its own cover, but the album it represents
        // shows it on the track without one.
        let mut retired = live("sha256:a", Some("Album"), Some("aa"));
        retired.retired_by = Some("sha256:b".to_owned());
        let bare = live("sha256:c", Some("Album"), None);
        assert_eq!(referenced(&[retired, bare]), vec![cover("aa")]);
    }

    #[test]
    fn a_track_that_is_not_live_refers_to_nothing() {
        let mut ghost = indexed("sha256:c");
        ghost.cover = Some(cover("ee"));
        assert_eq!(referenced(&[ghost]), vec![]);
    }

    #[test]
    fn a_path_only_cover_refers_to_no_stored_image() {
        let mut t = live("sha256:a", None, None);
        t.cover_art_path = Some(PathBuf::from("cover-art/a.jpg"));
        assert_eq!(referenced(&[t]), vec![]);
    }

    // ---- marks ------------------------------------------------------------------

    fn apply_mark(t: &mut IndexedTrackInfo, scope: Option<&str>, op: Operation) {
        let at = chrono::Utc::now();
        let value = MusicValue::Bookmarked {
            scope: scope.map(str::to_owned),
            timestamp: at,
        };
        let source = FactSource::new("test", "1.0.0", "Unknown");
        crate::apply_fact_to_track(t, &value, at, op, &source);
    }

    fn named(name: &str) -> Mark {
        name.parse().unwrap()
    }

    #[test]
    fn track_info_lists_live_marks_default_first_then_named_sorted() {
        let mut t = indexed("h1");
        for scope in [Some("opener"), None, Some("banger"), Some("banger")] {
            apply_mark(&mut t, scope, Operation::Assert);
        }
        assert_eq!(
            info(&t).marks,
            vec![Mark::Default, named("banger"), named("opener")]
        );
        assert_eq!(info(&indexed("h2")).marks, Vec::<Mark>::new());
    }

    #[test]
    fn track_info_leaves_out_retracted_and_legacy_marks() {
        let mut t = indexed("h1");
        apply_mark(&mut t, Some("banger"), Operation::Assert);
        apply_mark(&mut t, Some("opener"), Operation::Assert);
        apply_mark(&mut t, Some("Some Free Text!\u{200B}"), Operation::Assert);
        let retract = |t: &mut IndexedTrackInfo| {
            let value = t
                .provenance
                .iter()
                .find(|(v, _)| named("banger").matches(v))
                .map(|(v, _)| v.clone())
                .unwrap();
            let source = FactSource::new("test", "1.0.0", "Unknown");
            crate::apply_fact_to_track(t, &value, chrono::Utc::now(), Operation::Retract, &source);
        };
        retract(&mut t);
        assert_eq!(info(&t).marks, vec![named("opener")]);
    }

    #[test]
    fn scopes_that_fold_to_one_mark_are_listed_once() {
        let mut t = indexed("h1");
        for scope in [Some("Banger"), Some("banger"), Some("liked"), None] {
            apply_mark(&mut t, scope, Operation::Assert);
        }
        assert_eq!(info(&t).marks, vec![Mark::Default, named("banger")]);
    }

    #[test]
    fn marks_and_has_mark_agree() {
        let mut t = indexed("h1");
        for scope in [Some("banger"), Some("Free Text!\u{200B}"), None] {
            apply_mark(&mut t, scope, Operation::Assert);
        }
        for mark in [Mark::Default, named("banger"), named("opener")] {
            assert_eq!(
                t.marks().contains(&mark),
                t.has_mark(&MarkFilter::Only(mark.clone())),
                "{mark}"
            );
        }
    }

    #[test]
    fn search_matches_a_live_mark_and_only_that_mark() {
        let mut marked_track = indexed("sha256:a");
        apply_mark(&mut marked_track, Some("banger"), Operation::Assert);
        let tracks = vec![marked_track, indexed("sha256:b")];
        let covers = AlbumCovers::build(&tracks);
        let by = |mark: Mark| {
            let query = TrackQuery {
                mark: Some(mark),
                ..TrackQuery::default()
            };
            hashes(&search(&tracks, &covers, &query))
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(by(named("banger")), vec!["sha256:a"]);
        assert!(by(Mark::Default).is_empty());
    }

    #[test]
    fn search_unanalysed_finds_the_tracks_without_a_beat_grid() {
        let mut gridded = indexed("sha256:a");
        gridded.beat_grid = Some(grid());
        let tracks = vec![gridded, indexed("sha256:b")];
        let covers = AlbumCovers::build(&tracks);
        let query = TrackQuery {
            unanalysed: true,
            ..TrackQuery::default()
        };
        assert_eq!(hashes(&search(&tracks, &covers, &query)), vec!["sha256:b"]);
    }

    fn grid() -> music_facts::BeatGrid {
        music_facts::BeatGrid::new(18, music_facts::Bpm::from_u32(128).unwrap(), 4)
    }

    /// One notion of "has a grid": the read shows the stored grid exactly when the
    /// search counts the track as analysed.
    #[test]
    fn the_read_grid_and_the_search_has_beat_grid_agree() {
        let mut gridded = indexed("sha256:a");
        gridded.beat_grid = Some(grid());
        let bare = indexed("sha256:b");
        assert_eq!(info(&gridded).beat_grid, Some(grid()));
        assert_eq!(info(&bare).beat_grid, None);
        for t in [&gridded, &bare] {
            assert_eq!(info(t).beat_grid.is_some(), search_fields(t).has_beat_grid);
        }
    }

    #[test]
    fn the_file_size_fact_is_carried_and_dropped_on_retract() {
        use music_facts::FileSizeBytes;
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let at = chrono::Utc::now();
        let mut t = indexed("h1");
        let size = FileSizeBytes::new(42_000_000);
        assert_eq!(info(&t).audio.file_size, None);
        let fact = MusicValue::FileSizeBytes(size);
        crate::apply_fact_to_track(&mut t, &fact, at, Operation::Assert, &source);
        assert_eq!(info(&t).audio.file_size, Some(size));
        crate::apply_fact_to_track(&mut t, &fact, at, Operation::Retract, &source);
        assert_eq!(info(&t).audio.file_size, None);
    }

    #[test]
    fn entity_facts_skips_a_line_of_the_entity_that_is_not_a_fact() {
        let entity = ContentHash::new("sha256:a1");
        let lines = [r#"["sha256:a1","not a fact"]"#];
        assert_eq!(entity_facts(lines, &entity), Vec::<(String, String)>::new());
    }

    // ---- order ------------------------------------------------------------------

    #[test]
    fn order_is_artist_then_album_then_disc_then_track_then_hash() {
        let out = sorted(vec![
            catalog_entry("h6", Some("B"), Some("X"), Some(1), Some(1)),
            catalog_entry("h5", Some("A"), Some("Y"), Some(1), Some(1)),
            catalog_entry("h4", Some("A"), Some("X"), Some(2), Some(1)),
            catalog_entry("h3", Some("A"), Some("X"), Some(1), Some(2)),
            catalog_entry("h2", Some("A"), Some("X"), Some(1), Some(1)),
            catalog_entry("h1", Some("A"), Some("X"), Some(1), Some(1)),
        ]);
        assert_eq!(hashes(&out), vec!["h1", "h2", "h3", "h4", "h5", "h6"]);
    }

    #[test]
    fn text_order_ignores_case_and_ties_go_to_the_original_text() {
        let out = sorted(vec![
            catalog_entry("h1", Some("beta"), None, None, None),
            catalog_entry("h2", Some("Alpha"), None, None, None),
            catalog_entry("h3", Some("alpha"), None, None, None),
            catalog_entry("h4", Some("Beta"), None, None, None),
        ]);
        // "Alpha" < "alpha" and "Beta" < "beta" in the original text.
        assert_eq!(hashes(&out), vec!["h2", "h3", "h4", "h1"]);
    }

    #[test]
    fn disc_and_track_compare_as_numbers() {
        let out = sorted(vec![
            catalog_entry("h1", Some("A"), Some("X"), Some(1), Some(10)),
            catalog_entry("h2", Some("A"), Some("X"), Some(1), Some(9)),
            catalog_entry("h3", Some("A"), Some("X"), Some(10), Some(1)),
            catalog_entry("h4", Some("A"), Some("X"), Some(2), Some(1)),
        ]);
        assert_eq!(hashes(&out), vec!["h2", "h1", "h4", "h3"]);
    }

    #[test]
    fn a_missing_value_sorts_last_for_every_key() {
        let out = sorted(vec![
            catalog_entry("h1", None, Some("X"), Some(1), Some(1)),
            catalog_entry("h2", Some("A"), None, Some(1), Some(1)),
            catalog_entry("h3", Some("A"), Some("X"), None, Some(1)),
            catalog_entry("h4", Some("A"), Some("X"), Some(1), None),
            catalog_entry("h5", Some("A"), Some("X"), Some(1), Some(1)),
        ]);
        assert_eq!(hashes(&out), vec!["h5", "h4", "h3", "h2", "h1"]);
    }

    // ---- search ------------------------------------------------------------------

    #[test]
    fn search_excludes_hidden_tracks() {
        let mut gone = indexed("sha256:gone");
        gone.deleted_at = Some(chrono::Utc::now());
        let tracks = vec![indexed("sha256:kept"), gone];
        let covers = AlbumCovers::build(&tracks);
        let found = search(&tracks, &covers, &TrackQuery::default());
        assert_eq!(hashes(&found), vec!["sha256:kept"]);
        assert_eq!(
            hashes(&visible(&tracks, &covers, None)),
            vec!["sha256:kept"]
        );
    }

    #[test]
    fn search_matches_a_key_on_the_wheel_and_orders_the_result() {
        let key = |hash: &str, k: &str| {
            let mut t = indexed(hash);
            t.key = Some(k.parse().unwrap());
            t.artist = Some("A".to_owned());
            t
        };
        let tracks = vec![
            key("sha256:b", "A minor"),
            key("sha256:far", "C minor"),
            key("sha256:a", "E minor"),
        ];
        let query = TrackQuery {
            key: Some("8A+-1".parse::<KeyQuery>().unwrap()),
            ..TrackQuery::default()
        };
        let found = search(&tracks, &AlbumCovers::build(&tracks), &query);
        assert_eq!(hashes(&found), vec!["sha256:a", "sha256:b"]);
    }

    #[test]
    fn visible_limits_after_ordering() {
        let tracks: Vec<_> = ["sha256:c", "sha256:a", "sha256:b"]
            .into_iter()
            .map(indexed)
            .collect();
        let found = visible(&tracks, &AlbumCovers::default(), Some(2));
        assert_eq!(hashes(&found), vec!["sha256:a", "sha256:b"]);
    }

    #[test]
    fn a_track_borrows_the_cover_of_its_album() {
        let mut with_cover = indexed("sha256:a");
        with_cover.album = Some("Album".to_owned());
        with_cover.cover_art_path = Some("cover-art/a.jpg".into());
        let mut without = indexed("sha256:b");
        without.album = Some("Album".to_owned());
        let tracks = vec![with_cover, without];
        let found = visible(&tracks, &AlbumCovers::build(&tracks), None);
        assert_eq!(found[1].cover_art_path.as_deref(), Some("cover-art/a.jpg"));
    }

    #[test]
    fn the_album_cover_does_not_depend_on_track_order() {
        let track = |hash: &str, cover: &str| {
            let mut t = indexed(hash);
            t.album = Some("Album".to_owned());
            t.cover_art_path = Some(cover.into());
            t
        };
        let a = track("sha256:a", "cover-art/a.jpg");
        let b = track("sha256:b", "cover-art/b.jpg");
        let forward = AlbumCovers::build(&[a.clone(), b.clone()]);
        let backward = AlbumCovers::build(&[b, a]);
        let path = |covers: &AlbumCovers| {
            covers
                .get("Album")
                .and_then(|c| c.path)
                .map(Path::to_path_buf)
        };
        assert_eq!(path(&forward), Some(PathBuf::from("cover-art/a.jpg")));
        assert_eq!(path(&backward), Some(PathBuf::from("cover-art/a.jpg")));
    }

    #[test]
    fn album_cover_picks_the_smallest_hash_that_has_a_cover() {
        let mut bare = indexed("sha256:0");
        bare.album = Some("Album".to_owned());
        let mut b = indexed("sha256:b");
        b.cover_art_path = Some("cover-art/b.jpg".into());
        let mut a = indexed("sha256:a");
        a.cover_art_path = Some("cover-art/a.jpg".into());
        assert_eq!(
            album_cover(&[&bare, &b, &a]).and_then(|c| c.path),
            Some(PathBuf::from("cover-art/a.jpg"))
        );
        assert_eq!(album_cover(&[&bare]), None);
    }

    fn cover_hash(byte: &str) -> CoverHash {
        format!("sha256:{}", byte.repeat(32)).parse().unwrap()
    }

    #[test]
    fn a_track_shows_its_cover_hash_and_keeps_the_legacy_path() {
        let mut t = indexed("sha256:a");
        t.cover = Some(cover_hash("ab"));
        t.cover_art_path = Some("cover-art/a.jpg".into());
        let shown = info(&t);
        assert_eq!(shown.cover, Some(cover_hash("ab")));
        assert_eq!(shown.cover_art_path.as_deref(), Some("cover-art/a.jpg"));
    }

    #[test]
    fn a_legacy_only_track_shows_its_path_and_no_hash() {
        let mut t = indexed("sha256:a");
        t.cover_art_path = Some("cover-art/a.jpg".into());
        let shown = info(&t);
        assert_eq!(shown.cover, None);
        assert_eq!(shown.cover_art_path.as_deref(), Some("cover-art/a.jpg"));
    }

    #[test]
    fn an_inherited_hash_does_not_hide_a_legacy_cover_of_its_own() {
        let mut t = indexed("sha256:a");
        t.cover_art_path = Some("cover-art/a.jpg".into());
        t.inherited_cover = Some(cover_hash("cd"));
        let shown = info(&t);
        assert_eq!(shown.cover, None);
        assert_eq!(shown.cover_art_path.as_deref(), Some("cover-art/a.jpg"));
    }

    #[test]
    fn a_track_inherits_a_cover_hash() {
        let mut t = indexed("sha256:a");
        t.inherited_cover = Some(cover_hash("cd"));
        assert_eq!(info(&t).cover, Some(cover_hash("cd")));
    }

    #[test]
    fn an_heir_with_its_own_hash_keeps_the_legacy_path_of_the_same_image() {
        // The migration stated the heir's hash from the inherited path-only cover.
        let mut from_path = indexed("sha256:a");
        from_path.cover = Some(cover_hash("ab"));
        from_path.inherited_cover_art_path = Some("cover-art/lost.jpg".into());
        // ... or from the hash the inherited cover stated.
        let mut from_hash = from_path.clone();
        from_hash.inherited_cover = Some(cover_hash("ab"));
        for t in [from_path, from_hash] {
            let shown = info(&t);
            assert_eq!(shown.cover, Some(cover_hash("ab")));
            assert_eq!(shown.cover_art_path.as_deref(), Some("cover-art/lost.jpg"));
        }
    }

    #[test]
    fn an_own_hash_of_another_image_does_not_take_the_inherited_path() {
        let mut t = indexed("sha256:a");
        t.cover = Some(cover_hash("ab"));
        t.inherited_cover = Some(cover_hash("cd"));
        t.inherited_cover_art_path = Some("cover-art/lost.jpg".into());
        let shown = info(&t);
        assert_eq!(shown.cover, Some(cover_hash("ab")));
        assert_eq!(shown.cover_art_path, None);
    }

    #[test]
    fn a_track_borrows_the_cover_hash_of_its_album() {
        let mut with_cover = indexed("sha256:a");
        with_cover.album = Some("Album".to_owned());
        with_cover.cover = Some(cover_hash("ab"));
        let mut without = indexed("sha256:b");
        without.album = Some("Album".to_owned());
        let tracks = vec![with_cover, without];
        let found = visible(&tracks, &AlbumCovers::build(&tracks), None);
        assert_eq!(found[1].cover, Some(cover_hash("ab")));
        assert_eq!(found[1].cover_art_path, None);
    }

    #[test]
    fn the_album_cover_hash_does_not_depend_on_track_order() {
        let track = |hash: &str, cover: &str| {
            let mut t = indexed(hash);
            t.album = Some("Album".to_owned());
            t.cover = Some(cover_hash(cover));
            t
        };
        let a = track("sha256:a", "aa");
        let b = track("sha256:b", "bb");
        let forward = AlbumCovers::build(&[a.clone(), b.clone()]);
        let backward = AlbumCovers::build(&[b, a]);
        let hash = |covers: &AlbumCovers| covers.get("Album").and_then(|c| c.hash).cloned();
        assert_eq!(hash(&forward), Some(cover_hash("aa")));
        assert_eq!(hash(&backward), Some(cover_hash("aa")));
    }

    #[test]
    fn an_album_takes_its_hash_and_path_from_one_track() {
        // The smallest hash with any cover is `a`: legacy only. `b` has a hash and a
        // path, but the album does not mix them with `a`'s.
        let mut a = indexed("sha256:a");
        a.cover_art_path = Some("cover-art/a.jpg".into());
        let mut b = indexed("sha256:b");
        b.cover = Some(cover_hash("bb"));
        b.cover_art_path = Some("cover-art/b.jpg".into());
        let cover = album_cover(&[&b, &a]).unwrap();
        assert_eq!(cover.hash, None);
        assert_eq!(cover.path, Some(PathBuf::from("cover-art/a.jpg")));

        a.cover = Some(cover_hash("aa"));
        let cover = album_cover(&[&b, &a]).unwrap();
        assert_eq!(cover.hash, Some(cover_hash("aa")));
        assert_eq!(cover.path, Some(PathBuf::from("cover-art/a.jpg")));
    }

    #[test]
    fn a_track_with_its_own_cover_does_not_take_the_album_hash() {
        let mut hashed = indexed("sha256:a");
        hashed.album = Some("Album".to_owned());
        hashed.cover = Some(cover_hash("aa"));
        let mut legacy = indexed("sha256:b");
        legacy.album = Some("Album".to_owned());
        legacy.cover_art_path = Some("cover-art/b.jpg".into());
        let tracks = vec![hashed, legacy];
        let found = visible(&tracks, &AlbumCovers::build(&tracks), None);
        assert_eq!(found[1].cover, None);
        assert_eq!(found[1].cover_art_path.as_deref(), Some("cover-art/b.jpg"));
    }

    #[test]
    fn a_hidden_track_that_sorts_first_does_not_use_up_the_limit() {
        let mut hidden = indexed("sha256:a");
        hidden.artist = Some("A".to_owned());
        hidden.deleted_at = Some(chrono::Utc::now());
        let mut shown = indexed("sha256:b");
        shown.artist = Some("B".to_owned());
        let tracks = vec![hidden, shown];
        let found = visible(&tracks, &AlbumCovers::default(), Some(1));
        assert_eq!(hashes(&found), vec!["sha256:b"]);
    }

    #[test]
    fn marked_returns_only_marked_visible_tracks_in_order() {
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let mark = Mark::Default;
        let mut tracks = Vec::new();
        for hash in ["sha256:b", "sha256:a", "sha256:plain"] {
            tracks.push(indexed(hash));
        }
        for track in tracks.iter_mut().take(2) {
            track
                .provenance
                .push((mark.fact_value(chrono::Utc::now()), source.clone()));
        }
        let found = marked(&tracks, &AlbumCovers::default(), &MarkFilter::Only(mark));
        assert_eq!(hashes(&found), vec!["sha256:a", "sha256:b"]);
    }

    #[test]
    fn an_empty_artist_is_present_and_sorts_before_a() {
        let out = sorted(vec![
            catalog_entry("h1", Some("a"), None, None, None),
            catalog_entry("h2", None, None, None, None),
            catalog_entry("h3", Some(""), None, None, None),
        ]);
        assert_eq!(hashes(&out), vec!["h3", "h1", "h2"]);
    }

    // ---- fact values and entity facts -----------------------------------------

    #[test]
    fn fact_values_are_sorted() {
        let fact_type = FactType::new("Title");
        let index = HashMap::from([(
            fact_type.clone(),
            HashSet::from(["b".to_owned(), "c".to_owned(), "a".to_owned()]),
        )]);
        assert_eq!(fact_values(&index, &fact_type), vec!["a", "b", "c"]);
        assert!(fact_values(&index, &FactType::new("Artist")).is_empty());
    }

    #[test]
    fn entity_facts_keeps_only_the_exact_entity() {
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let line = |entity: &str, value: MusicValue| {
            let fact: MusicFact = Fact::new(
                ContentHash::new(entity),
                value,
                chrono::Utc::now(),
                source.clone(),
                Operation::Assert,
            );
            serde_json::to_string(&fact).unwrap()
        };
        let mine_title = MusicValue::Title(Title::new("Mine"));
        let mine_artist = MusicValue::Artist(Artist::new("Me"));
        let lines = [
            line("sha256:abc", mine_title.clone()),
            line(
                "sha256:abcdef",
                MusicValue::Title(Title::new("Longer hash")),
            ),
            "not a fact".to_owned(),
            line("sha256:abc", mine_artist.clone()),
        ];
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        // The fixture lines must be facts, or the test proves nothing.
        assert_eq!(project_lines(lines.iter().copied()).tracks.len(), 2);
        let facts = entity_facts(lines.iter().copied(), &ContentHash::new("sha256:abc"));
        assert_eq!(
            facts,
            vec![
                format_fact_for_display(&mine_title),
                format_fact_for_display(&mine_artist),
            ]
        );
    }

    /// ADR-053 §4: `mdma library fact` shows what this build cannot fold, as the tag and
    /// the compact JSON of its value, in log order among the known facts.
    #[test]
    fn entity_facts_lists_unknown_facts_as_tag_and_compact_json() {
        let source = FactSource::new("test", "1.0.0", "Unknown");
        let title: MusicFact = Fact::new(
            ContentHash::new("sha256:abc"),
            MusicValue::Title(Title::new("Mine")),
            chrono::Utc::now(),
            source.clone(),
            Operation::Assert,
        );
        let known = serde_json::to_string(&title).unwrap();
        let with = |attribute: serde_json::Value| crate::with_attribute(&known, attribute);
        let lines = [
            with(serde_json::json!({"t": "recordings.take", "v": {"n": 1, "of": [2]}})),
            known.clone(),
            with(serde_json::json!({"t": "FileTag", "v": "x"})),
        ];
        let facts = entity_facts(
            lines.iter().map(String::as_str),
            &ContentHash::new("sha256:abc"),
        );
        assert_eq!(
            facts,
            vec![
                (
                    "recordings.take".to_owned(),
                    r#"{"n":1,"of":[2]}"#.to_owned()
                ),
                format_fact_for_display(title.value()),
                ("FileTag".to_owned(), r#""x""#.to_owned()),
            ]
        );
    }
}

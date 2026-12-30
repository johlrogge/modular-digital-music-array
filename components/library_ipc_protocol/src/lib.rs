//! IPC Protocol types for mdma-library
//!
//! Pure types with no network dependencies. Shared between:
//! - mdma-library (server)
//! - library-ipc-client (used by CLI and console)

// Re-export types used in the protocol so clients don't need to depend on music-facts
pub use music_facts::{
    dotted_service_value, Bitrate, Bpm, ContentHash, CueKind, DurationMs, DurationSeconds,
    FactKind, FactSource, FineLattice, GridMethod, GridPrecision, Key, Mark, MarkFilter, MarkName,
    MarkNameError, MusicValue, NanoBpm, OpaqueValue, OpenMusicValue, RecordingId, SampleRate,
    ServiceKey, ServiceValue, Subject,
};
pub use music_facts::{
    sections_list, BitDepth, Channels, CueOrigin, CuesAdoption, Section, SectionKind, Sections,
};
pub use music_primitives::{
    AudioHash, BarsPerPhrase, BeatGrid, CanonicalHash, CoverHash, EnergyLevel, MatchTier, Mode,
    PcmHash, PhraseStarts, Phrasing, TrackRole,
};
// The values of the recordings answers, so a client reads them without depending on the facts crate
pub use recordings_facts::{
    ImportRecord, RecordedReading, RecordingDate, RecordingMeasurements, RecordingMetadata,
    RecordingOrigin, SourceDevice, StoredAs, TakeFormat,
};
// Re-export query types so clients can use them without depending on library-search directly
pub use library_search::{
    DurationQuery, DurationUnit, KeyQuery, NumericQuery, StringQuery, TrackQuery,
};
mod playable;

pub use playable::{NotPlayable, PlayablePart, PlayablePlan};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroUsize;
use thiserror::Error;

// ============================================================================
// FactType Newtype
// ============================================================================

/// Typed fact name (e.g. "artist", "genre", "isrc").
///
/// Replaces bare `String` in request/response types to prevent accidental
/// confusion between a fact type name and a fact value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FactType(String);

impl FactType {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FactType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Why a list of attributes was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AttributeListError {
    #[error("attribute list is empty")]
    Empty,

    #[error("unknown attribute: {0}")]
    Unknown(String),
}

/// A non-empty list of fact attribute names, each one of `MusicValue::ATTRIBUTE_NAMES`.
///
/// Validated on construction and on deserialization, so a request that carries one
/// is already known to name something (a typo would otherwise retract nothing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<FactType>", into = "Vec<FactType>")]
pub struct AttributeList(Vec<FactKind>);

impl AttributeList {
    pub fn try_new<S: AsRef<str>>(
        names: impl IntoIterator<Item = S>,
    ) -> Result<Self, AttributeListError> {
        Self::try_from(
            names
                .into_iter()
                .map(|n| FactType::new(n.as_ref()))
                .collect::<Vec<_>>(),
        )
    }

    /// Whether `value` is of one of the listed attributes.
    pub fn contains(&self, value: &MusicValue) -> bool {
        self.0.contains(&value.kind())
    }

    pub fn as_slice(&self) -> &[FactKind] {
        &self.0
    }
}

impl TryFrom<Vec<FactType>> for AttributeList {
    type Error = AttributeListError;

    fn try_from(names: Vec<FactType>) -> Result<Self, Self::Error> {
        if names.is_empty() {
            return Err(AttributeListError::Empty);
        }
        let kinds = names
            .iter()
            .map(|n| {
                n.as_str()
                    .parse::<FactKind>()
                    .map_err(|_| AttributeListError::Unknown(n.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self(kinds))
    }
}

impl From<AttributeList> for Vec<FactType> {
    fn from(list: AttributeList) -> Self {
        list.0.iter().map(|k| FactType::new(k.as_str())).collect()
    }
}

// ============================================================================
// Security Newtypes
// ============================================================================

/// Validated inbox path - prevents path traversal attacks.
///
/// A relative path within the inbox directory: a file name, or a subpath of `/`-separated
/// folders and a file name (`Artist/Album/01 Track.flac`).
/// Rejects: absolute paths, ".." components, null bytes, empty strings, empty components
/// (`a//b`, a trailing `/`) and hidden components (a leading `.`, as `.DS_Store` or `._x`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct InboxPath(String);

/// Errors when constructing an InboxPath
#[derive(Debug, Clone, Error)]
pub enum InboxPathError {
    #[error("inbox path cannot be empty")]
    Empty,
    #[error("inbox path cannot be absolute")]
    AbsolutePath,
    #[error("inbox path cannot contain '..'")]
    PathTraversal,
    #[error("inbox path cannot contain null bytes")]
    NullByte,
    #[error("inbox path cannot contain empty components")]
    EmptyComponent,
    #[error("inbox path cannot contain hidden components (starting with '.')")]
    HiddenComponent,
    #[error("inbox path cannot be more than {} folders deep", InboxPath::MAX_DEPTH)]
    TooDeep,
}

impl InboxPath {
    /// How many folders deep the inbox is read, and so how many an `InboxPath` may
    /// have: a folder an album sits in is a few deep, and a guest on the share must not
    /// be able to exhaust anything with a deep tree.
    pub const MAX_DEPTH: usize = 16;

    /// Create a new InboxPath after validation: a relative path of `/`-separated
    /// components, each a plain, visible name, in at most `MAX_DEPTH` folders.
    pub fn new(name: &str) -> Result<Self, InboxPathError> {
        if name.is_empty() {
            return Err(InboxPathError::Empty);
        }
        if name.starts_with('/') {
            return Err(InboxPathError::AbsolutePath);
        }
        if name.contains('\0') {
            return Err(InboxPathError::NullByte);
        }
        for component in name.split('/') {
            if component == ".." {
                return Err(InboxPathError::PathTraversal);
            }
            if component.is_empty() {
                return Err(InboxPathError::EmptyComponent);
            }
            if component.starts_with('.') {
                return Err(InboxPathError::HiddenComponent);
            }
        }
        if name.matches('/').count() > Self::MAX_DEPTH {
            return Err(InboxPathError::TooDeep);
        }
        Ok(Self(name.to_string()))
    }

    /// Get the path as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for InboxPath {
    type Error = InboxPathError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::new(&s)
    }
}

impl From<InboxPath> for String {
    fn from(p: InboxPath) -> String {
        p.0
    }
}

impl std::fmt::Display for InboxPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ============================================================================
// Playlist Name Validation
// ============================================================================

/// Validated playlist name — only allows `[a-zA-Z0-9_-]`, rejects empty strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PlaylistName(String);

/// Errors when constructing a PlaylistName
#[derive(Debug, Clone, Error)]
pub enum PlaylistNameError {
    #[error("playlist name cannot be empty")]
    Empty,
    #[error(
        "playlist name contains invalid characters (only a-z, A-Z, 0-9, _, - allowed): {name}"
    )]
    InvalidCharacters { name: String },
}

impl PlaylistName {
    pub fn new(name: &str) -> Result<Self, PlaylistNameError> {
        if name.is_empty() {
            return Err(PlaylistNameError::Empty);
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(PlaylistNameError::InvalidCharacters {
                name: name.to_string(),
            });
        }
        Ok(Self(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PlaylistName {
    type Error = PlaylistNameError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::new(&s)
    }
}

impl From<PlaylistName> for String {
    fn from(p: PlaylistName) -> String {
        p.0
    }
}

impl std::fmt::Display for PlaylistName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ============================================================================
// Playlist Bin (ADR-033)
// ============================================================================

/// Id of a binned playlist: `<name>.<unix-ms>`. A `PlaylistName` cannot hold
/// `.`, so the split at the dot is unambiguous. Binning the same name twice
/// gives two ids, because the timestamps differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BinId {
    name: PlaylistName,
    binned_at_ms: u64,
}

/// Why a string is not a `BinId`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BinIdError {
    #[error("bin id must be <name>.<unix-ms>: {id}")]
    Malformed { id: String },
    #[error("bin id has an invalid playlist name: {id}")]
    InvalidName { id: String },
    #[error("bin id has an invalid timestamp: {id}")]
    InvalidTimestamp { id: String },
}

impl BinId {
    /// The id of `name` binned at `at`, to the millisecond. Refused when `at` is
    /// before the Unix epoch or beyond the range an id can hold.
    pub fn new(name: PlaylistName, at: std::time::SystemTime) -> Result<Self, BinIdError> {
        let binned_at_ms = at
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .and_then(Self::checked_ms)
            .ok_or_else(|| BinIdError::InvalidTimestamp {
                id: format!("{name}.{at:?}"),
            })?;
        Ok(Self { name, binned_at_ms })
    }

    /// `ms` when it is in range: it fits an `i64` and is a time `SystemTime`
    /// can hold, so `binned_at` never panics. The one bound, for `new` and
    /// for parsing.
    fn checked_ms(ms: u64) -> Option<u64> {
        i64::try_from(ms).ok()?;
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))?;
        Some(ms)
    }

    /// The playlist's name when it was binned.
    pub fn name(&self) -> &PlaylistName {
        &self.name
    }

    /// When the playlist was binned, milliseconds since the Unix epoch.
    pub fn binned_at_ms(&self) -> u64 {
        self.binned_at_ms
    }

    /// When the playlist was binned.
    pub fn binned_at(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(self.binned_at_ms)
    }
}

impl std::str::FromStr for BinId {
    type Err = BinIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (name, ms) = s
            .split_once('.')
            .ok_or_else(|| BinIdError::Malformed { id: s.to_string() })?;
        let name =
            PlaylistName::new(name).map_err(|_| BinIdError::InvalidName { id: s.to_string() })?;
        // Only the canonical form, so that parse and display round-trip: digits
        // only (`u64::from_str` also takes '+'), and no leading zero.
        let canonical =
            ms.bytes().all(|b| b.is_ascii_digit()) && (ms == "0" || !ms.starts_with('0'));
        let binned_at_ms = canonical
            .then(|| ms.parse::<u64>().ok())
            .flatten()
            .and_then(Self::checked_ms)
            .ok_or_else(|| BinIdError::InvalidTimestamp { id: s.to_string() })?;
        Ok(Self { name, binned_at_ms })
    }
}

impl TryFrom<String> for BinId {
    type Error = BinIdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<BinId> for String {
    fn from(id: BinId) -> String {
        id.to_string()
    }
}

impl std::fmt::Display for BinId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.name, self.binned_at_ms)
    }
}

/// One binned playlist, as `BinList` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinEntry {
    /// Carries the name (`id.name()`) and the binned time (`id.binned_at_ms()`).
    pub id: BinId,
    /// Entry lines in the stored bytes.
    pub entry_count: usize,
}

// ============================================================================
// Playlist Entries
// ============================================================================

/// The hash tokens of a playlist file, in order, duplicates kept.
///
/// Skips blank lines and `#` comments; a line's hash is its first whitespace
/// token. The one reader of the playlist line format, so every consumer
/// agrees on which lines are entries.
pub fn playlist_hashes(content: &str) -> impl Iterator<Item = &str> {
    // The same split as the playlist editor's parse: at '\n', so a '\r' stays
    // in its line (and is trimmed away by the entry rule).
    content.split('\n').filter_map(entry_token)
}

/// Whether a playlist line is an entry: not blank and not a `#` comment.
///
/// The one definition of the rule, shared by [`playlist_hashes`] and by the
/// playlist editor, so they always agree on which lines are entries.
pub fn is_entry_line(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with('#')
}

/// The hash token of an entry line (its first whitespace token); `None` for
/// a line that is not an entry.
pub fn entry_token(line: &str) -> Option<&str> {
    if is_entry_line(line) {
        line.split_whitespace().next()
    } else {
        None
    }
}

// ============================================================================
// Playlist Edits (ADR-027)
// ============================================================================

/// The version of a playlist file: the sha256 of its bytes as stored, as hex.
/// Opaque to clients, which only compare it for equality.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlaylistVersion(String);

impl PlaylistVersion {
    /// The version of a file holding `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(bytes);
        Self(digest.iter().map(|b| format!("{b:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PlaylistVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A playlist's entries together with the version they were read at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSnapshot {
    pub version: PlaylistVersion,
    pub entries: Vec<PlaylistEntry>,
}

/// Whether an insert leaves out hashes the playlist already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Duplicates {
    /// Leave out hashes already in the playlist, and repeats within the insert.
    Skip,
    /// Insert every hash ("Add again").
    Keep,
}

/// One edit of a playlist. Positions are 0-based indices among the entry
/// lines, in the state left by the ops before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum EditOp {
    /// Insert the tracks named by `hashes` before entry `at` (`at == len` appends).
    Insert {
        at: usize,
        hashes: Vec<ContentHash>,
        duplicates: Duplicates,
    },
    /// Remove entry `at`.
    Remove { at: usize },
    /// Move entry `from` so that it ends up at `to`.
    Move { from: usize, to: usize },
}

/// The exact text of a playlist file. Written verbatim, so a revert puts back
/// the bytes it was given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StoredPlaylist(String);

impl StoredPlaylist {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A hash an `Insert` left out because the playlist already holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub hash: ContentHash,
    /// 0-based position of the entry that already holds it, in the state after
    /// the same op (not after the whole edit).
    pub existing_at: usize,
}

/// The result of `PlaylistEdit` and `PlaylistRevert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditOutcome {
    /// The edit was applied (or changed nothing, with the version unchanged).
    /// `previous` is present exactly when the file was written: the file as it
    /// was before, for a `PlaylistRevert` that undoes the edit (and whose own
    /// `previous` redoes it). `None` means nothing changed, so there is nothing
    /// to undo.
    Applied {
        snapshot: PlaylistSnapshot,
        skipped: Vec<Skipped>,
        previous: Option<StoredPlaylist>,
    },
    /// The version did not match; nothing was written.
    Conflict { current: PlaylistSnapshot },
}

/// One playlist line as the library resolved it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "status")]
pub enum PlaylistEntry {
    /// The line names this track.
    Track { hash: CanonicalHash },
    /// The line could not be resolved to one track.
    Unresolved { error: EntryError },
}

/// Why a playlist line did not resolve to a track. `hash` is the stored token.
///
/// Decoding is tolerant (ADR-055): a refusal of a newer node that this build does not know reads
/// as [`EntryError::Other`], so one new reason does not fail a whole playlist read.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Error)]
#[serde(remote = "Self")]
pub enum EntryError {
    #[error("unknown track {hash}")]
    Unknown { hash: ContentHash },

    #[error("ambiguous hash {hash}: {}", join_hashes(.candidates))]
    Ambiguous {
        hash: ContentHash,
        candidates: Vec<ContentHash>,
    },

    #[error("library holds only a non-full hash {found} for {hash}")]
    NotCanonical {
        hash: ContentHash,
        found: ContentHash,
    },

    /// The line names a track whose audio was purged from the bin (ADR-055): the line stays
    /// in the file, and is unavailable until the file is added again.
    #[error("track {hash} was purged")]
    Purged { hash: ContentHash },

    /// A refusal this build does not know (from a newer node): its tag as `reason`.
    #[error("track {hash} is unavailable ({reason})")]
    Other { hash: ContentHash, reason: String },
}

impl Serialize for EntryError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        EntryError::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for EntryError {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(EntryError::deserialize(&value).unwrap_or_else(|_| {
            let (reason, body) = match &value {
                serde_json::Value::Object(map) if map.len() == 1 => map
                    .iter()
                    .next()
                    .map(|(k, v)| (k.clone(), Some(v)))
                    .unwrap_or_default(),
                other => (other.to_string(), None),
            };
            let hash = body
                .and_then(|b| b.get("hash"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            EntryError::Other {
                hash: ContentHash::new(hash),
                reason,
            }
        }))
    }
}

/// The hashes as one space-separated list, for error messages.
fn join_hashes(hashes: &[ContentHash]) -> String {
    hashes
        .iter()
        .map(ContentHash::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

impl EntryError {
    /// The stored token this error is about.
    pub fn hash(&self) -> &ContentHash {
        match self {
            EntryError::Unknown { hash }
            | EntryError::Ambiguous { hash, .. }
            | EntryError::NotCanonical { hash, .. }
            | EntryError::Purged { hash }
            | EntryError::Other { hash, .. } => hash,
        }
    }
}

// ============================================================================
// Protocol Errors
// ============================================================================

/// Typed errors returned by the library service.
///
/// The wire form is the derived one, with one exception: [`ProtocolError::MergeRefused`] travels
/// as `Internal { message, merge_refusal }` (ADR-013, amendment 2026-12-15), so a client that
/// predates it still reads the refusal's sentence as an internal error instead of failing to
/// decode the answer.
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum ProtocolError {
    #[error("track not found: {hash}")]
    TrackNotFound { hash: String },

    /// A partial hash that starts several different tracks: the hash as given and
    /// the full hash of every track it matches.
    #[error("ambiguous hash '{hash}' matches {} tracks: {}", .candidates.len(), .candidates.join(", "))]
    AmbiguousHash {
        hash: String,
        candidates: Vec<String>,
    },

    /// A hash that resolves to a track the library holds only under a
    /// non-full hash: `hash` as given, `found` as stored.
    #[error("library holds only a non-full hash {found} for {hash}")]
    HashNotCanonical { hash: String, found: String },

    /// A `TrackPurge` of a track that is not in the bin (ADR-055). Nothing was deleted.
    #[error("track {hash} is not in the bin; bin it first")]
    TrackNotBinned { hash: String },

    /// A `TrackRestore` of a purged track: the facts are kept, the audio is not.
    #[error("track {hash}: its audio was purged; upload or import the same file again to bring it back (the original of a converted track does not restore it yet)")]
    TrackPurged { hash: String },

    /// A purge, or an emptying, that finds another one (or a restore, an ingest or a dedup)
    /// holding the library's store lock. Nothing was done; try again.
    #[error("the track bin is busy; try again when the other job has ended")]
    BinBusy,

    /// A purge that stopped before it finished: `done` is what it had removed. The tombstone
    /// is written, so a repeat finishes it.
    #[error("purging {hash} stopped: {message}; run it again to finish")]
    TrackPurgeFailed {
        hash: String,
        done: BinTotals,
        message: String,
    },

    /// A `SetUserGrid` whose `expect` is not the grid shown now: someone else changed it.
    /// Nothing was written; it carries what shows now ([`ShownNow`]).
    #[error("the beat grid changed under the edit")]
    GridChanged(Box<ShownNow>),

    /// An `EditUserCue` whose `seen` is not the cues shown now: someone else changed them.
    /// Nothing was written; it carries what shows now, as `GridChanged` does.
    #[error("the cue changed under the edit")]
    CueChanged(Box<ShownNow>),

    /// An `EditSections` or a `StepUserGrid` whose `sections` are not the phrase starts shown
    /// now (#305): someone else changed them. Nothing was written; it carries what shows now,
    /// as `GridChanged` does.
    #[error("the phrase starts changed under the edit")]
    SectionsChanged(Box<ShownNow>),

    /// An `EditSections` tail that would move the next start onto or before the start before
    /// it, onto or past the start after it, or out of the track (#305): a phrase would vanish.
    /// Nothing was written.
    #[error(
        "that would move the next phrase onto the one after it, onto this one, or out of the track"
    )]
    WouldCross,

    /// An `EditSections` tail with no start of the user's after the cursor (#305): there is no
    /// next phrase to move. Nothing was written.
    #[error("no phrase of yours starts after the cursor, so there is none to move")]
    NoNextStart,

    /// An `EditSections` remove before the user's first start (#305): the cursor is in no phrase
    /// of theirs. Nothing was written.
    #[error("the cursor is in no phrase of yours, so there is none to remove")]
    NoPhrase,

    /// An `EditSections` on a track whose length the library does not know (#305): without it
    /// the last phrase has no end. Nothing was written.
    #[error("the track's length is not known, so neither are its phrases")]
    NoLength,

    /// An `AdoptCues` of a track whose cues that show are all the user's already (adopted, or
    /// never imported). Nothing was written.
    #[error("there are no imported cues to adopt")]
    NothingToAdopt,

    /// An `AdoptCues` of cues that are not all claimed by rekordbox (an older import, a script):
    /// only rekordbox's cues are adopted, so the adoption can say where they came from. Nothing
    /// was written.
    #[error("only rekordbox's cues can be adopted, and some of these are another source's")]
    NotRekordbox,

    /// A `RevertCues` of a track whose cues were not adopted. Nothing was written.
    #[error("the cues were not adopted, so there is nothing to revert")]
    NotAdopted,

    /// An `EditUserCue` delete that names none of the user's cues (rekordbox's are not theirs
    /// to delete). Nothing was written.
    #[error("you have no such cue")]
    NoCueHere,

    /// An `EditUserCue` loop whose start and end are on the same beat of the shown grid (#250).
    /// Nothing was written.
    #[error("a loop needs at least one beat")]
    EmptyLoop,

    /// A `SetUserGrid` revert of a track that has no grid at all, or an
    /// `EditUserCue` on one (a cue sits on a beat of the grid). Nothing was written.
    #[error("the track has no beat grid")]
    NoGrid,

    /// A `SetUserGrid` revert that would leave the track with no grid: every live grid is the
    /// user's (older imports were tagged User). Nothing was written.
    #[error("there is no other beat grid beneath the user's to fall back to")]
    NothingBeneath,

    /// A `StepUserGrid` undo with no edit left to undo. Nothing was written.
    #[error("there is no grid edit to undo")]
    NothingToUndo,

    /// A `StepUserGrid` redo with no undone edit to redo. Nothing was written.
    #[error("there is no undone grid edit to redo")]
    NothingToRedo,

    #[error("inbox file not found: {path}")]
    InboxFileNotFound { path: String },

    #[error("ingestion failed: {message}")]
    IngestionFailed { message: String },

    #[error("internal error: {message}")]
    Internal { message: String },

    /// An `IdentityBackfill` that would compute spectra for which the disk has no room (plus
    /// its reserve). Nothing was started.
    #[error(
        "not enough free disk space for the spectra: about {needed} needed (with a reserve), \
         {free} free"
    )]
    InsufficientSpace {
        needed: storage_primitives::ByteSize,
        free: storage_primitives::ByteSize,
    },

    #[error("playlist not found: {name}")]
    PlaylistNotFound { name: String },

    #[error("playlist already exists: {name}")]
    PlaylistAlreadyExists { name: String },

    /// No such entry in the playlist bin (ADR-033).
    #[error("bin entry not found: {id}")]
    BinEntryNotFound { id: String },

    #[error("invalid playlist name: {name}")]
    InvalidPlaylistName { name: String },

    /// The request bytes could not be parsed as a `LibraryRequest`.
    #[error("invalid request: {message}")]
    InvalidRequest { message: String },

    /// A `PlaylistEdit` that cannot be applied; `op` is the 0-based index of
    /// the offending op.
    #[error("invalid edit (op {op}): {reason}")]
    InvalidEdit { op: usize, reason: String },

    /// The request named a layer whose log does not exist on this node, because
    /// the package that creates it is not installed (ADR-038 §6.1). The same for
    /// a read, a write and a retract.
    #[error("layer not installed: {layer}")]
    LayerAbsent { layer: LayerName },

    /// A `WriteSubjectFacts` to the owned layer: its facts are typed music facts,
    /// and a service's opaque facts do not belong in the track fold (ADR-038 §4).
    #[error("service facts cannot be written to the owned layer")]
    ServiceFactsToOwnedLayer,

    /// A `WriteSubjectFacts` about a recording outside the recordings layer.
    #[error("a recording's facts belong in the recordings layer, not {layer}")]
    RecordingOutsideRecordings { layer: LayerName },

    /// A `GetRecording` of an id the recordings layer holds no facts for.
    #[error("recording not found: {id}")]
    RecordingNotFound { id: RecordingId },

    /// A merge or replace whose loser holds a live fact of a library kind this build
    /// does not know (ADR-053 §7): retiring the loser would leave that fact behind for
    /// a newer reader to find. Nothing was written. `hash` is the loser that holds it,
    /// `kind` the tag of the fact.
    #[error(
        "{hash} holds a '{kind}' fact from a newer mdma that this library cannot retire; \
         upgrade mdma on the node and try again"
    )]
    FactKindTooNew { hash: String, kind: String },

    /// A `WriteFact` or `RetractFact` of a library fact kind this build does not know
    /// (ADR-053 §6): an undotted tag from a newer mdma. Nothing was written. A service's
    /// own kinds are dotted and are stored.
    #[error("this library does not know the '{kind}' fact kind; upgrade mdma on the node")]
    UnknownFactKind { kind: String },

    /// A `WriteFact`, `RetractFact` or `IngestFile` fact the library refuses as input
    /// (ADR-053 §6): a malformed kind, a known tag whose payload this build cannot read,
    /// or a service value over 64 KiB. `reason` says which, with the size. `IngestFile`
    /// takes service kinds like `WriteFact` does (in the batch that stores the track), so
    /// a service kind there is no reason for this error. Nothing was written (nor ingested).
    #[error("invalid fact: {reason}")]
    InvalidFact { reason: String },

    /// A `DedupMerge` the library refuses: why, typed. Nothing was merged. On the wire it is
    /// `Internal` with a `merge_refusal` beside the message (see the enum's docs).
    #[serde(skip)]
    #[error("{0}")]
    MergeRefused(MergeRefusal),
}

/// Why a `DedupMerge` was refused (ADR-013). Nothing was merged.
///
/// Its `Display` is the one statement of the refusal: the CLI adds its hint to it, the console
/// sends it as the error's sentence. On the wire it sits inside `ProtocolError::Internal` as
/// `merge_refusal`, tagged `kind` (see [`MergeRefusal::kind`]); that is its only serialized form,
/// for every variant. A kind this build does not know (from a newer node) reads as
/// [`MergeRefusal::Other`], so one new reason never fails the answer.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "kind", rename_all = "snake_case")]
pub enum MergeRefusal {
    /// The request named no copy to merge (none, or only the winner's own hash repeated away).
    #[error("nothing to merge: no copy besides the one to keep was given")]
    NoLosers,
    /// A copy was named both as the one to keep and as one to merge.
    #[error("{hash} cannot be merged into itself")]
    IntoItself { hash: String },
    /// The copy to keep is in no duplicate group (any more: merged meanwhile, or never one).
    #[error("{hash} has no duplicates")]
    NoDuplicates { hash: String },
    /// A copy to merge is not in the duplicate group of the copy to keep (any more).
    #[error("{loser} is not a duplicate of {winner}")]
    NotADuplicate { loser: String, winner: String },
    /// A refusal of a newer node: its `kind` and the sentence it sent (the `Internal` message,
    /// which `ProtocolError`'s decoding fills in). Serialized by hand as `{"kind": kind}`; the
    /// derived (remote) half skips it.
    #[serde(skip)]
    #[error("{message}")]
    Other { kind: String, message: String },
}

impl MergeRefusal {
    /// The request itself is wrong whatever the library holds (nothing to merge, a copy into
    /// itself); otherwise the library's duplicate groups do not (or no longer) match it.
    pub fn is_bad_request(&self) -> bool {
        matches!(
            self,
            MergeRefusal::NoLosers | MergeRefusal::IntoItself { .. }
        )
    }

    /// The wire tag of the refusal, as `merge_refusal.kind` carries it (a test pins it to the
    /// serialized form).
    pub fn kind(&self) -> &str {
        match self {
            MergeRefusal::NoLosers => "no_losers",
            MergeRefusal::IntoItself { .. } => "into_itself",
            MergeRefusal::NoDuplicates { .. } => "no_duplicates",
            MergeRefusal::NotADuplicate { .. } => "not_a_duplicate",
            MergeRefusal::Other { kind, .. } => kind,
        }
    }
}

impl Serialize for MergeRefusal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            MergeRefusal::Other { kind, .. } => {
                serde_json::json!({ "kind": kind }).serialize(serializer)
            }
            known => MergeRefusal::serialize(known, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for MergeRefusal {
    /// Tolerant: a kind this build does not know, or one it cannot read, is
    /// [`MergeRefusal::Other`] with an empty message (the enclosing error supplies it).
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(
            MergeRefusal::deserialize(&value).unwrap_or_else(|_| MergeRefusal::Other {
                kind: value
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                message: String::new(),
            }),
        )
    }
}

impl From<MergeRefusal> for ProtocolError {
    fn from(refusal: MergeRefusal) -> Self {
        ProtocolError::MergeRefused(refusal)
    }
}

impl Serialize for ProtocolError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            ProtocolError::MergeRefused(refusal) => serde_json::json!({
                "Internal": { "message": refusal.to_string(), "merge_refusal": refusal }
            })
            .serialize(serializer),
            other => ProtocolError::serialize(other, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ProtocolError {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        let refusal = value.get("Internal").and_then(|internal| {
            let refusal =
                <MergeRefusal as Deserialize>::deserialize(internal.get("merge_refusal")?);
            let message = internal.get("message").and_then(serde_json::Value::as_str);
            Some(match refusal {
                Ok(MergeRefusal::Other { kind, .. }) => MergeRefusal::Other {
                    kind,
                    message: message.unwrap_or_default().to_owned(),
                },
                Ok(known) => known,
                Err(_) => return None,
            })
        });
        match refusal {
            Some(refusal) => Ok(ProtocolError::MergeRefused(refusal)),
            None => ProtocolError::deserialize(&value).map_err(D::Error::custom),
        }
    }
}

impl ProtocolError {
    /// `hash` starts every one of `candidates`, which are different tracks. The
    /// candidates are sorted, so the text does not depend on the order of the index, and
    /// each is named once (the index can hold one hash twice, hidden and visible).
    pub fn ambiguous_hash<'a>(hash: &str, candidates: impl IntoIterator<Item = &'a str>) -> Self {
        let mut candidates: Vec<String> = candidates.into_iter().map(str::to_owned).collect();
        candidates.sort();
        candidates.dedup();
        ProtocolError::AmbiguousHash {
            hash: hash.to_owned(),
            candidates,
        }
    }
}

/// Decode an `OpenMusicValue` field. `Attr` reads its attribute as raw JSON text, which a
/// serde-buffered input (the fields of an internally or adjacently tagged enum, as
/// `LibraryRequest` and `LibraryResponse` are) cannot give, so the field is read as a
/// `serde_json::Value` first. Used by `deserialize_with` on every open field of this
/// protocol; serializing needs nothing: a known value is the bytes it always had.
fn deserialize_open<'de, D>(deserializer: D) -> Result<OpenMusicValue, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let value = <serde_json::Value as Deserialize>::deserialize(deserializer)?;
    open_from_value(value).map_err(D::Error::custom)
}

/// [`deserialize_open`] for a list of values.
fn deserialize_open_list<'de, D>(deserializer: D) -> Result<Vec<OpenMusicValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let values = <Vec<serde_json::Value> as Deserialize>::deserialize(deserializer)?;
    values
        .into_iter()
        .map(|value| open_from_value(value).map_err(D::Error::custom))
        .collect()
}

/// A known value decodes from the `Value` as it always did, in one parse by reference.
/// `Attr` itself re-reads its input as JSON text: only a value this build cannot decode
/// takes that path, and it is kept as the `{t, v}` JSON it is. (Floats are no reason
/// for the split since stainless-facts 0.7 enabled serde_json's `float_roundtrip`.)
fn open_from_value(value: serde_json::Value) -> Result<OpenMusicValue, serde_json::Error> {
    match MusicValue::deserialize(&value) {
        Ok(known) => Ok(OpenMusicValue::Known(known)),
        Err(_) => serde_json::from_value(value),
    }
}

/// Whether `tag` names a `MusicValue` variant of this build. (`ATTRIBUTE_NAMES` are display
/// names, not wire tags, so the probe asks the decoder: it complains of an "unknown
/// variant" for a tag it lacks, and of the payload for one it has.)
fn is_known_tag(tag: &str) -> bool {
    let probe = serde_json::json!({ "t": tag, "v": null });
    match MusicValue::deserialize(&probe) {
        Ok(_) => true,
        Err(e) => !e.to_string().contains("unknown variant"),
    }
}

/// The write rule for a fact value a client sends (ADR-053 §6), the same for the library
/// and its stub. A value this build knows is admitted. An unknown one is admitted only
/// when it is a service kind (a dotted tag that is a `ServiceKey`, or the `Service`
/// wrapper) of at most 64 KiB of JSON (ADR-035's `OpaqueValue` cap).
///
/// Refused: an undotted unknown tag, which is library vocabulary from a newer mdma
/// (`UnknownFactKind`); a known tag whose payload this build cannot read, malformed
/// writer output and an oversize value (`InvalidFact`).
pub fn admit_open_fact(fact: &OpenMusicValue) -> Result<(), ProtocolError> {
    use music_facts::{FactTag, UnknownKind};
    match fact {
        OpenMusicValue::Known(_) => Ok(()),
        OpenMusicValue::Unknown(unknown) => match FactTag::of_unknown(unknown) {
            UnknownKind::Service(_) => OpaqueValue::new(unknown.v.clone())
                .map(drop)
                .map_err(|e| ProtocolError::InvalidFact {
                    reason: format!("fact '{}' is too large: {e}", unknown.t),
                }),
            // A tag this build knows, with a payload it cannot read: not a kind it lacks.
            UnknownKind::NewerLibrary(tag) if is_known_tag(&tag) => {
                Err(ProtocolError::InvalidFact {
                    reason: format!("cannot read this '{tag}' value (from a newer mdma?)"),
                })
            }
            UnknownKind::NewerLibrary(kind) => Err(ProtocolError::UnknownFactKind { kind }),
            UnknownKind::Malformed(tag) => Err(ProtocolError::InvalidFact {
                reason: format!(
                    "malformed key: '{tag}' is not a valid fact kind: a service kind is <namespace>.<name>"
                ),
            }),
        },
    }
}

/// Parse one raw request. Bytes that do not parse give
/// `ProtocolError::InvalidRequest`, so a request/reply server can still send
/// the caller a reply.
pub fn parse_request(bytes: &[u8]) -> Result<LibraryRequest, ProtocolError> {
    serde_json::from_slice(bytes).map_err(|e| ProtocolError::InvalidRequest {
        message: e.to_string(),
    })
}

// ============================================================================
// Recordings (ADR-039): what the fold of the recordings layer answers
// ============================================================================

/// One recording as the recordings layer's facts fold to it: the takes a chain of recorder
/// files make, with what is known of when and where it was made.
///
/// The values are the typed facts of `recordings_facts`; the fold lives in
/// `library_projection::recordings`, and no client counts facts itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingInfo {
    pub id: RecordingId,
    /// When it was made, as the recorder's clock said; `None` until stated.
    pub recorded: Option<RecordedReading>,
    pub origin: Option<RecordingOrigin>,
    /// The takes in chain order.
    pub parts: Vec<PartInfo>,
    /// The sum of the parts' durations; `None` unless it has parts and every one is known.
    pub duration_ms: Option<u64>,
    /// The chain ends in a part whose continuation the card did not hold.
    pub continuation_missing: bool,
    /// What it is called and described as, as stated (ADR-039 E4). Absent from a node that does
    /// not fold them.
    #[serde(default)]
    pub metadata: RecordingMetadata,
    /// What the render job measured of its audio, if it has, and of which parts
    /// (`recordings.measurements`). Absent from a node that does not fold it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurements: Option<RecordingMeasurements>,
    /// Where it is in its life: active, in the bin, or purged (the folded `library.lifecycle`
    /// fact, ADR-039 §11). Absent from a node that does not fold it, and then active.
    #[serde(default, skip_serializing_if = "RecordingState::is_active")]
    pub state: RecordingState,
}

/// Where a recording is in its life, as the fold of its `library.lifecycle` facts says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingState {
    /// Listed and usable: never binned, or restored since.
    #[default]
    Active,
    /// In the bin: hidden from `ListRecordings`, listed by `ListBinnedRecordings`; nothing deleted.
    Binned,
    /// Its audio was deleted for good: hidden like a binned one; a restore can re-import it only
    /// if the original card still holds the files.
    Purged,
    /// A state a newer node reports that this client does not know. Never treated as active:
    /// a client shows it as it is and writes nothing about the recording.
    #[serde(other)]
    Unknown,
}

impl RecordingState {
    pub fn is_active(&self) -> bool {
        *self == RecordingState::Active
    }
}

impl RecordingInfo {
    /// The day it is published under: the stated date, else the day of the recorder's clock.
    pub fn date(&self) -> Option<RecordingDate> {
        self.metadata
            .date
            .or_else(|| self.recorded.as_ref().map(RecordedReading::day))
    }
}

/// One take of a recording. Everything but `take` is `None` while the fact that states it is
/// missing (a take that was never written, or a torn batch).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartInfo {
    pub take: CanonicalHash,
    /// The file name on the recorder, of its first import.
    pub original_name: Option<String>,
    pub duration_ms: Option<u64>,
    pub stored: Option<StoredAs>,
    pub stored_bytes: Option<u64>,
    pub format: Option<TakeFormat>,
    /// The hash of the audio the take holds, as the take store proved it: what a render checks
    /// each part against. `None` for a take whose audio was not identified, and from a node that
    /// does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pcm_hash: Option<PcmHash>,
}

/// One take as the importer asks for it: what is known of its storage, and every import of
/// it (`ListTakes` with a device answers that device's imports only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeRow {
    pub take: CanonicalHash,
    pub stored: Option<StoredAs>,
    /// The WAV this take was encoded from, if it was encoded.
    pub encoded_from: Option<CanonicalHash>,
    pub imports: Vec<ImportRecord>,
    /// The recordings whose parts hold this take, by id. More than one is a conflict for
    /// the importer to report, not to resolve.
    pub recordings: Vec<RecordingId>,
}

// ============================================================================
// Ingest Source Metadata
// ============================================================================

/// Legacy source metadata of an ingest. A client that wants its own provenance
/// states it with `IngestFile::writer` and `IngestFile::facts` instead.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "source_type")]
pub enum IngestSource {
    /// Uploaded via HTTP or dropped into inbox
    Upload,
}

// ============================================================================
// Layers
// ============================================================================

/// A layer of the library (ADR-038): each has its own fact log. Closed on
/// purpose: a new layer is a code change everywhere that matches on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerName {
    /// What the user owns (the default layer).
    Library,
    /// Ephemeral items of services such as yt-dlp.
    Explore,
    /// Recordings and their tracklists.
    Recordings,
}

impl Default for LayerName {
    /// The owned layer: what a request that names no layer means.
    fn default() -> Self {
        LayerName::Library
    }
}

impl LayerName {
    /// Whether this is the owned layer. Requests leave it out on the wire.
    pub fn is_library(&self) -> bool {
        matches!(self, LayerName::Library)
    }

    /// The name as written on the wire and in the log directory.
    pub fn as_str(&self) -> &'static str {
        match self {
            LayerName::Library => "library",
            LayerName::Explore => "explore",
            LayerName::Recordings => "recordings",
        }
    }
}

impl fmt::Display for LayerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ============================================================================
// User Source
// ============================================================================

/// Tool of the source shared by every user-facing UI (CLI, TUI, console), so a fact
/// written in one can be retracted from another.
pub const USER_TOOL: &str = "mdma";

/// Origin kind of the user's source.
pub const USER_ORIGIN: &str = "User";

/// The source of an unattributed write: what `WriteFact` and `RetractFact` use when
/// they carry no `source`. `version` is the version of the writer.
pub fn user_fact_source(version: impl Into<String>) -> FactSource {
    FactSource::new(USER_TOOL, version, USER_ORIGIN)
}

/// Whether `source` is the user's (its origin kind is [`USER_ORIGIN`], whatever tool or version):
/// the tier a user's own facts are in (ADR-059 §3).
pub fn is_user_source(source: &FactSource) -> bool {
    source.origin.kind.as_str() == USER_ORIGIN
}

/// Origin kind of facts imported from Rekordbox.
pub const REKORDBOX_ORIGIN: &str = "Rekordbox";

/// The source of facts a Rekordbox import writes (ADR-034). `version` is the version
/// of the writer.
pub fn rekordbox_source(version: impl Into<String>) -> FactSource {
    FactSource::new(USER_TOOL, version, REKORDBOX_ORIGIN)
}

/// Every source that writes energy: the user's and Rekordbox's. A clear retracts the
/// energy of both, or one it left behind would show again (ADR-034 §4).
pub fn energy_sources(version: &str) -> [FactSource; 2] {
    [user_fact_source(version), rekordbox_source(version)]
}

// ============================================================================
// Ingest Settings (ADR-074)
// ============================================================================

/// How the library stores a lossless upload (AIFF, WAV): the node's choice (ADR-074).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LosslessStorage {
    /// Stored as it was uploaded: no encode, so the track is listed as soon as it is hashed.
    AsUploaded,
    /// Encoded to a verified FLAC first (ADR-037), when the format can be.
    Flac,
}

/// The library's ingest settings, as the node keeps them and the wire carries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestSettings {
    pub lossless_storage: LosslessStorage,
}

impl Default for IngestSettings {
    /// A node that has not chosen stores lossless files as uploaded, new and existing nodes
    /// alike (Joakim, Ludwig 1479).
    fn default() -> Self {
        Self {
            lossless_storage: LosslessStorage::AsUploaded,
        }
    }
}

// ============================================================================
// Request Types
// ============================================================================

/// The live service facts of one namespace about a subject: the value of each key.
pub type ServiceFactList = Vec<(ServiceKey, OpaqueValue)>;

/// Requests that can be sent to the library service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
#[allow(clippy::large_enum_variant)]
pub enum LibraryRequest {
    /// Ping to check if service is alive.
    Ping,

    /// Get service status.
    GetStatus,

    /// List all tracks (optionally limited).
    ListTracks { limit: Option<usize> },

    /// List every visible track that carries a live mark admitted by `filter`.
    /// Answered with `LibraryResponse::Tracks`, order unspecified.
    ListMarked { filter: MarkFilter },

    /// One page of the plays the library recorded, newest first (ADR-017 §2.10): at most
    /// `limit`, all after the cursor `before` (absent: from the newest). The cursor of the
    /// next page is that of the last entry (`RecentPlay::cursor`). Answered with
    /// `LibraryResponse::RecentPlays`. A node that predates it refuses the request as
    /// invalid (`InvalidRequest`).
    RecentPlays {
        limit: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<PlayCursor>,
    },

    /// Get a specific track by content hash (supports partial hashes).
    GetTrack { hash: ContentHash },

    /// Get all facts for a track (supports partial hashes).
    ///
    /// `layer` names the layer read; absent means the owned library. A layer
    /// other than the library is read from its own fact log, by the hash as given.
    GetFacts {
        hash: ContentHash,
        #[serde(default, skip_serializing_if = "LayerName::is_library")]
        layer: LayerName,
    },

    /// The current service facts of `namespace` about `hash` (ADR-035): the latest live
    /// value of each key, a retracted one gone. The library applies liveness only and
    /// never reads into a value. `layer` names the layer read; absent means the owned
    /// library (which holds no service facts, so the answer is empty).
    ///
    /// Answered with `ServiceFacts`. A node that predates it refuses the request as
    /// invalid (`InvalidRequest`), never answers it with another response.
    GetServiceFacts {
        hash: ContentHash,
        namespace: String,
        #[serde(default, skip_serializing_if = "LayerName::is_library")]
        layer: LayerName,
    },

    /// Search tracks by structured query.
    Search { query: TrackQuery },

    /// Get all distinct values stored for a given fact type.
    /// Returns a sorted list usable for discovery (e.g. all genres, all labels).
    GetFactValues { fact_type: FactType },

    /// Get files currently in inbox queue.
    GetInboxQueue,

    /// Ingest a specific file from inbox.
    ///
    /// `writer` is the source of the facts the file's tags state and of `facts`; the
    /// facts the library computes (file path, format, import time, cover art, identity
    /// hashes) carry the library's own source. `facts` are the client's own provenance
    /// facts about the file (e.g. its source and item id). A request with `facts` and
    /// no `writer` is refused: facts need a source that states them. With no `writer`
    /// the library states the tags itself.
    IngestFile {
        path: InboxPath,
        /// Legacy source metadata.
        source: Option<IngestSource>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        writer: Option<FactSource>,
        #[serde(
            default,
            skip_serializing_if = "Vec::is_empty",
            deserialize_with = "deserialize_open_list"
        )]
        facts: Vec<OpenMusicValue>,
    },

    /// Delete a file from inbox without ingesting.
    DeleteInboxFile { path: InboxPath },

    /// Ingest all files in inbox.
    IngestAll,

    /// Check if any track has a fact matching the given type and value.
    HasFact { fact_type: FactType, value: String },

    /// Batch check: which of these values exist for a given fact type?
    HasFacts {
        fact_type: FactType,
        values: Vec<String>,
    },

    /// Which of these files does the library already hold? Answered with
    /// `LibraryResponse::KnownFilesResult`: one `FileMatch` per file, in the order asked.
    /// One to `MAX_KNOWN_FILES` files; any other count is refused as `InvalidRequest`.
    KnownFiles { files: Vec<FileIdentity> },

    /// List all playlist names.
    PlaylistList,

    /// Search playlists by name with the library's text rules (the same matcher as the track
    /// search). Answered with `LibraryResponse::PlaylistNames`, sorted by name.
    PlaylistSearch { query: StringQuery },

    /// Get playlist content verbatim.
    PlaylistGet { name: PlaylistName },

    /// Get a playlist's entries resolved to full hashes, in file order.
    PlaylistEntries { name: PlaylistName },

    /// Resolve each of `hashes` (full or prefix) to the visible track it names, as `GetTrack`
    /// would one by one (ADR-026, amendment 2026-12-25). Answered with
    /// `LibraryResponse::TracksResolved`: one `PlaylistEntry` per hash, in the order asked.
    /// One to `MAX_RESOLVE_TRACKS` hashes; any other count is refused as `InvalidRequest`. A
    /// node that predates it refuses the request.
    ResolveTracks { hashes: Vec<ContentHash> },

    /// Get a playlist's entries with the version they were read at.
    PlaylistSnapshot { name: PlaylistName },

    /// Apply edits to a playlist if it is still at `version`.
    PlaylistEdit {
        name: PlaylistName,
        version: PlaylistVersion,
        ops: Vec<EditOp>,
    },

    /// Put `content` back as the playlist if it is still at `version` (undo).
    /// Answers like `PlaylistEdit`.
    PlaylistRevert {
        name: PlaylistName,
        version: PlaylistVersion,
        content: StoredPlaylist,
    },

    /// Remove a playlist if it is still at `version`.
    PlaylistDelete {
        name: PlaylistName,
        version: PlaylistVersion,
    },

    /// Move a playlist to the bin if it is still at `version` (ADR-033).
    /// Answers `PlaylistBinned`, or `PlaylistDeleteConflict`.
    PlaylistBin {
        name: PlaylistName,
        version: PlaylistVersion,
    },

    /// Move a binned playlist back to `playlists/`, under `as` when given
    /// (ADR-033). Answers `PlaylistRestored`; `PlaylistAlreadyExists` when the
    /// target name is taken, `BinEntryNotFound` when the id is not in the bin.
    PlaylistRestore {
        id: BinId,
        #[serde(rename = "as", default, skip_serializing_if = "Option::is_none")]
        as_name: Option<PlaylistName>,
    },

    /// List the binned playlists. Answers `BinEntries`.
    BinList,

    /// Permanently delete one binned playlist. Answers `Pong`.
    BinPurge { id: BinId },

    /// Permanently delete every binned playlist. Answers `Pong`.
    BinEmpty,

    /// Create a new playlist (fails if it already exists).
    PlaylistNew { name: PlaylistName, content: String },

    /// Append content to an existing playlist.
    PlaylistAppend { name: PlaylistName, content: String },

    /// Replace (overwrite) a playlist's content.
    PlaylistReplace { name: PlaylistName, content: String },

    /// Remove a playlist.
    PlaylistRemove { name: PlaylistName },

    /// Rename a playlist.
    PlaylistRename {
        from: PlaylistName,
        to: PlaylistName,
    },

    /// Re-extract cover art for tracks that don't have a CoverArtPath fact yet.
    ReindexCovers,

    /// Start the explicit identity-hash backfill (AudioHash, and PcmHash when
    /// `include_pcm`) for tracks that lack the requested hash fact. When
    /// `include_duration`, tracks that lack the exact `DurationMs` fact get it too
    /// (read from the tags, no decode). When `include_spectrum`, tracks whose AudioHash has
    /// no valid spectrum file get one (a decode; refused with `InsufficientSpace` when the
    /// disk lacks room). The scope's fields sit flat in the request.
    ///
    /// Runs on a low-priority background worker in the library service and never
    /// blocks other requests. If a run is already in progress it is left alone and
    /// the response says so. Poll with `GetIdentityBackfillStatus`.
    IdentityBackfill(IdentityBackfillScope),

    /// Report progress of the identity-hash backfill.
    GetIdentityBackfillStatus,

    /// Ask a running identity-hash backfill to stop after the track in hand.
    /// Progress is kept, and a later `IdentityBackfill` resumes (tracks that already
    /// carry the hash are skipped). Answered with the current status.
    CancelIdentityBackfill,

    /// Compute what one track still lacks (identity facts, the spectrum) now, ahead of any
    /// running backfill: the item an ingest would queue, on the lane's priority queue (the
    /// waveform fast lane). Answered with `LibraryResponse::IdentityPrioritised`; a hash that
    /// names no live track is `TrackNotFound`. A repeat while the item waits queues nothing.
    PrioritiseIdentity { hash: ContentHash },

    /// Write a bookmark fact for a track.
    ///
    /// Deprecated; kept for old clients, use `WriteMark`. The server turns `scope`
    /// into a mark, so it is an alias of `WriteMark` that always answers
    /// `BookmarkWritten`.
    WriteBookmark {
        hash: ContentHash,
        scope: Option<String>,
    },

    /// Apply a mark to a track, unless the track already carries it live.
    /// Answered with `LibraryResponse::MarkWritten`.
    WriteMark { hash: ContentHash, mark: Mark },

    /// Retract every live assertion of a mark on a track.
    /// Answered with `LibraryResponse::TrackUnmarked`.
    UnmarkTrack { hash: ContentHash, mark: Mark },

    /// Set the track's grid as the user's, or revert it (ADR-059 §5): `grid` is the whole new
    /// grid, absent to revert (retract the user's grids, so the next grid shows). Written only
    /// if the grid shown now is the lattice `expect` (absent: no grid); else refused with
    /// `GridChanged`. A revert of a track with no grid is refused with `NoGrid`, and one that
    /// would leave it with none with `NothingBeneath`.
    /// Answered with `LibraryResponse::UserGridSet`.
    SetUserGrid {
        hash: ContentHash,
        grid: Option<BeatGridInfo>,
        #[serde(default)]
        expect: Option<BeatGridInfo>,
    },

    /// Edit the user's cues, as the user's (ADR-059 §3). Setting a cue acts on the beat of the
    /// shown grid nearest `position_ms` (and not before the track starts): set hot cue A to H (it
    /// replaces the user's cue in that slot and hides any other source's claim there) or a memory
    /// cue, or a loop to the beat nearest its end (`EmptyLoop` on one beat). A delete's target
    /// picks what goes: the user's cues on that beat, their memory cue or loop
    /// there, or their cue in a hot slot wherever it is (imported cues are not theirs;
    /// `NoCueHere` when the user has none of what the target names). A
    /// cue the user already has writes nothing. `seen` is the cues the client shows: written
    /// only if they are the cues shown now (a multiset of position, kind with a loop's length,
    /// index and label), else refused with `CueChanged`. Refused with `NoGrid` on a track with
    /// no grid.
    /// Answered with `LibraryResponse::UserGridSet`: the grid and the cues as they show.
    EditUserCue {
        hash: ContentHash,
        edit: CueEdit,
        position_ms: u32,
        #[serde(default)]
        seen: Vec<CueInfo>,
    },

    /// Undo or redo the user's last edit of a track, a grid edit or a cue edit (ADR-059 §6,
    /// ADR-067 C3a), read from the editor history the node folds from its fact log; the step is
    /// a new forward write. A write compares what it was computed from with what the node shows
    /// now, and a step is computed from both: `expect` is the grid the client shows
    /// (`GridChanged`, as for `SetUserGrid`) and `seen` the cues it shows (`CueChanged`, as for
    /// `EditUserCue`), checked in that order, and nothing is written on a mismatch. Then
    /// `NothingToUndo` or `NothingToRedo` at an end of the history (and `NothingBeneath` for an
    /// undo back to "no user grid" that would leave the track with none).
    /// Answered with `LibraryResponse::UserGridSet`.
    StepUserGrid {
        hash: ContentHash,
        step: GridStep,
        #[serde(default)]
        expect: Option<BeatGridInfo>,
        #[serde(default)]
        seen: Vec<CueInfo>,
        /// The phrase sections the client shows (#305), beats and kinds, compared after the cues
        /// (`SectionsChanged`); `[]` or absent is none, as a client that predates them sends.
        #[serde(default, with = "music_facts::sections_list")]
        sections: Option<Sections>,
    },

    /// Edit the user's phrase sections (#305, ADR-067 §5), as the user's, at the beat of the
    /// shown grid nearest `position_ms` (the cursor): `Place` a start of a kind on the first
    /// beat of the cursor's bar (one there already takes the kind), `Remove` the start of the
    /// cursor's phrase (`NoPhrase` before the first start), or `Tail` the next start after the
    /// cursor by `bars` (`NoNextStart` when there is none, `WouldCross` when it would reach a
    /// neighbouring start or leave the track; `NoLength` when the track's length is unknown).
    /// `expect` is the grid the client shows (`GridChanged`) and `sections` the sections it
    /// shows, beats and kinds (`SectionsChanged`), checked in that order after `NoGrid`, and
    /// nothing is written on a refusal. Answered with `LibraryResponse::UserGridSet`.
    EditSections {
        hash: ContentHash,
        edit: SectionEdit,
        #[serde(default)]
        expect: Option<BeatGridInfo>,
        /// The phrase sections the client shows, beats and kinds; `[]` or absent is none.
        #[serde(default, with = "music_facts::sections_list")]
        sections: Option<Sections>,
    },

    /// Make the cues that show the user's own (#250 C4): every cue that shows and is not the
    /// user's is copied as a user `CueOnBeat` on the nearest beat of the shown grid, with the
    /// offset that keeps its exact time (and a loop's exact end), and a `CuesAdopted` marker is
    /// written with them as the user's, in one batch: one state of the editor history. While the
    /// marker is live only the user's cues show, so nothing moves and a cue deleted later stays
    /// gone. `seen` is compared as for `EditUserCue` (`CueChanged`). Refused with `NoGrid` on a
    /// track with no grid, `NothingToAdopt` when every cue that shows is the user's already,
    /// `NotRekordbox` when a cue to adopt is not claimed by rekordbox (the marker names it).
    /// Answered with `LibraryResponse::UserGridSet`.
    AdoptCues {
        hash: ContentHash,
        #[serde(default)]
        seen: Vec<CueInfo>,
    },

    /// Go back to the imported cues (#250 C4): the user's cues return to the editor state just
    /// before the adoption and the `CuesAdopted` marker is retracted, so the source's cues show
    /// again; the grid stays. `seen` is compared as for `EditUserCue` (`CueChanged`). Refused
    /// with `NotAdopted` when no adoption is live.
    /// Answered with `LibraryResponse::UserGridSet`.
    RevertCues {
        hash: ContentHash,
        #[serde(default)]
        seen: Vec<CueInfo>,
    },

    /// Write a single fact for a track. Used for importing metadata from external sources.
    ///
    /// `source` is the writer's own source. Absent, the fact is the user's
    /// (`user_fact_source`).
    ///
    /// `layer` names the layer written (ADR-038 §5); absent means the owned
    /// library, so old clients are unchanged. A write to another layer goes to
    /// that layer's own fact log and never touches the owned log or its index.
    WriteFact {
        hash: ContentHash,
        #[serde(deserialize_with = "deserialize_open")]
        fact: OpenMusicValue,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<FactSource>,
        #[serde(default, skip_serializing_if = "LayerName::is_library")]
        layer: LayerName,
    },

    /// Retract a single fact for a track. Used for removing manually-added metadata.
    ///
    /// Cancels the assertions of an equal value from `source`'s identity. Absent,
    /// that is the user's source (`user_fact_source`).
    ///
    /// `layer` is as for `WriteFact`.
    RetractFact {
        hash: ContentHash,
        #[serde(deserialize_with = "deserialize_open")]
        fact: OpenMusicValue,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<FactSource>,
        #[serde(default, skip_serializing_if = "LayerName::is_library")]
        layer: LayerName,
    },

    /// Write service facts about `subject` into `layer`'s log (ADR-035 §2, ADR-039 §6.6):
    /// keys and values the library stores and never interprets, in one ACID batch
    /// (all of `facts` or none), each stated by `source`.
    ///
    /// Refused: the owned layer (`ServiceFactsToOwnedLayer`), and a recording
    /// outside the recordings layer (`RecordingOutsideRecordings`). A layer whose
    /// log does not exist is `LayerAbsent`. Answered with `FactsWritten`.
    WriteSubjectFacts {
        layer: LayerName,
        subject: Subject,
        facts: Vec<ServiceValue>,
        source: FactSource,
    },

    /// Every active recording of the recordings layer (not binned, not purged), newest recorded
    /// first, then by id.
    /// Answered with `Recordings`; a node without the layer answers `LayerAbsent`.
    ListRecordings,

    /// The recordings `ListRecordings` hides: the binned and the purged ones, each with its
    /// `state` (ADR-039 §11), in the same order. A request of its own: a node that predates the
    /// bin cannot parse it, so it never answers a bin view with the live recordings. Answered
    /// with `Recordings`.
    ListBinnedRecordings,

    /// One recording, whatever its state. Answered with `Recording`, or `RecordingNotFound`.
    GetRecording { id: RecordingId },

    /// The takes of the recordings layer, by hash, each with its imports. With a `device`,
    /// only the takes that device imported, with that device's imports. Answered with `Takes`.
    ListTakes {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<SourceDevice>,
    },

    /// Retract the live facts of the given `attributes` that the source `source`
    /// wrote (matched on tool and origin kind) for every ContentHash that has an
    /// ItemId fact equal to `item_id`. Another source's assertion of the same value
    /// stays (a retract matches value and source, ADR-018). The retracts are stamped
    /// with `source`. `attributes` is validated on the wire (see `AttributeList`).
    RetractSourceFacts {
        item_id: String,
        source: FactSource,
        attributes: AttributeList,
    },

    /// Look up the album title(s) stored for any track tagged with this ItemId.
    /// If multiple tracks have different album titles for the same ItemId, returns
    /// one value (the first encountered during iteration).
    GetAlbumTitleByItemId { item_id: String },

    /// Count the number of tracks in the library whose facts include `ItemId = item_id`.
    GetTrackCountForItemId { item_id: String },

    // -------------------------------------------------------------------------
    // Track lifecycle
    // -------------------------------------------------------------------------
    /// Soft-delete a track: assert Deleted fact, hide from default views.
    /// File/blob is retained and the track is recoverable via TrackRestore.
    TrackDelete { hash: ContentHash },

    /// Restore a soft-deleted track: retract the Deleted fact. A purged track is refused
    /// (`TrackPurged`).
    TrackRestore { hash: ContentHash },

    /// List the binned tracks (ADR-055), newest binned first. Answers `BinnedTracks`.
    TrackBinList,

    /// Delete the audio of one binned track for good, keeping every fact. Answers
    /// `TrackPurged`; `TrackNotFound`, `TrackNotBinned`, `BinBusy` or `TrackPurgeFailed`.
    TrackPurge { hash: ContentHash },

    /// Purge every binned track. Answers `TrackBinEmptied`; `BinBusy` or `TrackPurgeFailed`.
    TrackBinEmpty,

    /// Replace an old track with a new one: ingest new file (path must be on the
    /// device, accessible by the library service), retract ALL old track facts
    /// (hard delete the old identity), assert Replaces(old_hash) on the new track,
    /// and rewrite playlists.
    ///
    /// After replace, the old hash is unresolvable (gone from search/list/get_track).
    /// The new track carries a Replaces(old_hash) fact as the only trace.
    ///
    /// Note: `new_file_path` must be a path on the device running the library
    /// service. CLI users should place the file in the inbox and pass its path,
    /// or copy the file to the device first.
    TrackReplace {
        old_hash: ContentHash,
        new_file_path: String,
    },

    /// List hidden tracks (deleted or superseded).
    TrackOrphans,

    // -------------------------------------------------------------------------
    // Duplicate detection and merge (ADR-013)
    // -------------------------------------------------------------------------
    /// Find duplicate tracks: groups of live tracks with equal AudioHash v1 or equal
    /// PcmHash v1. With `apply`, the automatic groups (one purchase, nothing
    /// soft-deleted) are merged and the merge-orphan cleanup runs; the answer then
    /// lists the groups that are left (the ones needing confirmation).
    DedupScan { apply: bool },

    /// Merge the `losers` into `winner` (a user-confirmed group). All of them must
    /// belong to one duplicate group as `DedupScan` finds it. Short hashes accepted.
    DedupMerge {
        winner: ContentHash,
        losers: Vec<ContentHash>,
    },

    // -------------------------------------------------------------------------
    // Archive of merged duplicates' files (ADR-013)
    // -------------------------------------------------------------------------
    /// List what the archive holds: the blobs and cover art that merges moved out
    /// of the library instead of deleting them.
    ArchiveList,

    /// Permanently delete the archive's files. The only way files leave it.
    ArchiveEmpty {
        /// Delete only files archived at or before this time (RFC 3339, the format of
        /// `ArchiveEntry::archived_at`), so a confirmed emptying deletes only files
        /// archived at or before the listed time. `None` deletes everything.
        #[serde(default)]
        up_to: Option<String>,
    },

    // -------------------------------------------------------------------------
    // The cover store's sweep (ADR-042 §7)
    // -------------------------------------------------------------------------
    /// Find the covers in the cover store that nothing refers to. With `apply`, the ones
    /// older than the grace period are moved to the archive (never deleted); without it,
    /// the answer only says what would be moved. Fails closed: if what refers to covers
    /// cannot be read in full, nothing is moved and the answer says why.
    CoverSweep { apply: bool },

    // -------------------------------------------------------------------------
    // Ingest settings (ADR-074)
    // -------------------------------------------------------------------------
    /// The node's ingest settings. Answered with `IngestSettings`; a settings file that cannot
    /// be read is an `Internal` error, never the default.
    GetIngestSettings,

    /// Keep `settings` as the node's ingest settings; a job the worker has not started yet
    /// follows them. Answered with `IngestSettings` (what is kept now).
    SetIngestSettings { settings: IngestSettings },
}

// ============================================================================
// Response Types
// ============================================================================

/// A time in milliseconds since the Unix epoch: the unit of the plays on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnixMillis(i64);

impl UnixMillis {
    pub fn new(ms: i64) -> Self {
        Self(ms)
    }

    pub fn get(self) -> i64 {
        self.0
    }
}

/// Truncated to the millisecond, the unit every comparison of plays is made in.
impl From<chrono::DateTime<chrono::Utc>> for UnixMillis {
    fn from(at: chrono::DateTime<chrono::Utc>) -> Self {
        Self(at.timestamp_millis())
    }
}

/// One play of a track, as `RecentPlays` lists it: the track as the library holds it (full
/// hash, the one every track list uses) and when the play happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentPlay {
    pub hash: ContentHash,
    pub at_ms: UnixMillis,
}

impl RecentPlay {
    /// The cursor of the page that follows a page ending in this play.
    pub fn cursor(&self) -> PlayCursor {
        PlayCursor {
            at_ms: self.at_ms,
            hash: self.hash.clone(),
        }
    }
}

/// A position in the list of plays, which is ordered by time (newest first), then by the
/// track's content hash (ascending). A page holds the plays after the cursor in that order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayCursor {
    pub at_ms: UnixMillis,
    pub hash: ContentHash,
}

/// Responses from the library service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
// A response is built and read once per request: a recording's size costs nothing worth boxing.
#[allow(clippy::large_enum_variant)]
pub enum LibraryResponse {
    /// Pong response to Ping.
    Pong,

    /// Service status.
    Status(ServiceStatus),

    /// List of tracks.
    Tracks(Vec<TrackInfo>),

    /// A page of recent plays, newest first (`RecentPlays`).
    RecentPlays(Vec<RecentPlay>),

    /// Single track.
    Track(Box<TrackInfo>),

    /// All facts for a track (type, value pairs).
    Facts {
        hash: ContentHash,
        facts: Vec<(String, String)>,
    },

    /// Search results.
    SearchResults(Vec<TrackInfo>),

    /// Inbox queue contents.
    InboxQueue(Vec<InboxPath>),

    /// Result of single file ingestion.
    IngestResult(IngestResult),

    /// Results of ingest-all operation.
    IngestAllResult(Vec<IngestAllItem>),

    /// Sorted distinct values for a requested fact type.
    FactValues(Vec<String>),

    /// Whether a single fact exists.
    FactExists {
        fact_type: FactType,
        value: String,
        exists: bool,
    },

    /// Batch result: which values exist for a given fact type.
    FactsExist {
        fact_type: FactType,
        existing: Vec<String>,
    },

    /// Answer to `KnownFiles`: what the library holds of each file asked about, in order.
    KnownFilesResult(Vec<FileMatch>),

    /// List of playlist names.
    PlaylistNames(Vec<PlaylistName>),

    /// Verbatim playlist content.
    PlaylistContent(String),

    /// A playlist's entries in file order, duplicates kept; the position is
    /// the index.
    PlaylistEntries(Vec<PlaylistEntry>),

    /// Answer to `ResolveTracks`: one entry per hash asked about, in order.
    TracksResolved(Vec<PlaylistEntry>),

    /// Answer to `PlaylistSnapshot`.
    PlaylistSnapshot(PlaylistSnapshot),

    /// Answer to `PlaylistEdit`.
    PlaylistEdited(EditOutcome),

    /// Answer to `PlaylistDelete`: the playlist is gone.
    PlaylistDeleted,

    /// Answer to `PlaylistDelete` when the version did not match; nothing was
    /// removed.
    PlaylistDeleteConflict { current: PlaylistSnapshot },

    /// Answer to `PlaylistBin`: the playlist is in the bin under `id`.
    PlaylistBinned { id: BinId },

    /// Answer to `PlaylistRestore`: the playlist is back under `name`.
    PlaylistRestored { name: PlaylistName },

    /// Answer to `BinList`.
    BinEntries(Vec<BinEntry>),

    /// Bookmark written successfully.
    BookmarkWritten,

    /// Answer to `WriteMark`.
    MarkWritten(MarkWrite),

    /// Answer to `UnmarkTrack`.
    TrackUnmarked(Unmark),

    /// Answer to `SetUserGrid`: the grid shown now and who it is by (none: the track has no
    /// grid), and the cues as they show with it: they follow their beats (ADR-059 §3). The cues
    /// are absent from a library that predates it (none).
    UserGridSet {
        shown: Option<BeatGridInfo>,
        by: Option<GridBy>,
        #[serde(default)]
        cues: Vec<CueInfo>,
        /// Whose the cues are (#250 C4); absent from a library that predates it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cue_owner: Option<CueOwner>,
        /// The user's phrase sections (#305), on lattice indices of `shown`; absent when none,
        /// and from a library that predates them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sections: Option<Sections>,
    },

    /// Fact written successfully.
    FactWritten,

    /// Fact retracted successfully.
    FactRetracted,

    /// Answer to `GetServiceFacts`: the live value of each key, in write order.
    ServiceFacts {
        hash: ContentHash,
        facts: ServiceFactList,
    },

    /// Answer to `WriteSubjectFacts`: how many facts the batch wrote.
    FactsWritten { count: usize },

    /// Answer to `ListRecordings`.
    Recordings { recordings: Vec<RecordingInfo> },

    /// Answer to `GetRecording`.
    Recording { recording: RecordingInfo },

    /// Answer to `ListTakes`.
    Takes { takes: Vec<TakeRow> },

    /// A `RetractFact` that matched no live assertion (equal value, same source
    /// identity); nothing was written.
    NothingToRetract,

    /// Source facts retracted successfully.
    SourceFactsRetracted,

    /// Album title for a given ItemId (None if no tracks with that ItemId have an album title).
    AlbumTitleByItemId(Option<String>),

    /// Number of tracks in the library whose facts include a given ItemId.
    TrackCountForItemId(usize),

    /// Track soft-deleted successfully.
    TrackDeleted,

    /// Track restored (Deleted fact retracted) successfully.
    TrackRestored,

    /// Answer to `TrackBinList`.
    BinnedTracks(Vec<BinnedTrack>),

    /// Answer to `TrackPurge`: the audio is gone (a second purge answers zero totals).
    TrackPurged { totals: BinTotals },

    /// Answer to `TrackBinEmpty`: `tracks` were purged (or finished), with these totals.
    TrackBinEmptied { tracks: usize, totals: BinTotals },

    /// Track replaced: new hash, and number of playlist lines rewritten.
    TrackReplaced {
        new_hash: ContentHash,
        playlists_rewritten: usize,
    },

    /// List of hidden (deleted or superseded) tracks.
    OrphansList(Vec<OrphanInfo>),

    /// Answer to `IdentityBackfill`.
    IdentityBackfillStarted(IdentityBackfillStart),

    /// Answer to `GetIdentityBackfillStatus` and `CancelIdentityBackfill`.
    IdentityBackfillStatus(IdentityBackfillStatus),

    /// Answer to `PrioritiseIdentity`.
    IdentityPrioritised(IdentityPriority),

    /// Answer to `DedupScan`.
    DedupScan(DedupScanReport),

    /// Answer to `DedupMerge`.
    DedupMerged(DedupApplyReport),

    /// Answer to `ArchiveList`.
    ArchiveListing(ArchiveListing),

    /// Answer to `ArchiveEmpty`.
    ArchiveEmptied(ArchiveEmptyReport),

    /// Answer to `CoverSweep`.
    CoverSweep(CoverSweepReport),

    /// Answer to `GetIngestSettings` and `SetIngestSettings`.
    IngestSettings(IngestSettings),

    /// Error response.
    Error(ProtocolError),
}

// ============================================================================
// Data Types
// ============================================================================

// ============================================================================
// Cue and BeatGrid protocol structs
// ============================================================================

/// A single memory/hot cue or loop point as projected from the library.
///
/// Mirrors the internal `IndexedCue` but is serialisable over IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CueInfo {
    pub position_ms: u32,
    pub kind: CueKind,
    pub label: Option<String>,
    pub index: Option<u8>,
}

/// A cue a source claimed, as it claimed it and as the library shows it (ADR-059 §3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimedCue {
    /// The cue as claimed: raw, in the claimant's own terms.
    pub claimed: CueInfo,
    /// The cue as the library shows it on its beat grid: the projection's own resolution
    /// (`library_projection::resolve_cues`), so no reader re-derives it.
    pub shown: CueInfo,
}

/// Projected beat-grid anchor for a track: the one grid type of the fact
/// (`music_facts::BeatGrid`), with the same wire bytes. `.grid()` gives the
/// `music_primitives::BeatGrid` to snap and step with.
pub type BeatGridInfo = music_facts::BeatGrid;

/// Who the shown beat grid is by (ADR-059 §5): what a reader may say about where a grid came
/// from without knowing every writer's vocabulary. The one mapping from a fact source to it is
/// [`GridBy::of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridBy {
    /// The user's own source: a grid edited in MDMA.
    User,
    /// A rekordbox import.
    Rekordbox,
    /// Any other source (an older import, a script).
    Other,
}

/// Whose the cues that show are (#250 C4): what the editor says about them, and whether it offers
/// to adopt them. The projection derives it (`library_projection`); no reader re-derives it.
///
/// On the wire: `{"by":"imported"}`, `{"by":"user"}`, or `{"by":"user","from":"rekordbox","at_ms":
/// <Unix epoch milliseconds, UTC>}` for adopted cues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "CueOwnerWire", try_from = "CueOwnerWire")]
pub enum CueOwner {
    /// Some cue that shows is another source's (a rekordbox import's): the user may adopt them.
    Imported,
    /// Every cue that shows is the user's; `adopted` says from where and when, when they were
    /// adopted (the live `CuesAdopted` marker).
    Yours { adopted: Option<CuesAdoption> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CueOwnerBy {
    Imported,
    User,
}

/// The wire form of [`CueOwner`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct CueOwnerWire {
    by: CueOwnerBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<CueOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at_ms: Option<i64>,
}

impl From<CueOwner> for CueOwnerWire {
    fn from(owner: CueOwner) -> Self {
        match owner {
            CueOwner::Imported => Self {
                by: CueOwnerBy::Imported,
                from: None,
                at_ms: None,
            },
            CueOwner::Yours { adopted } => Self {
                by: CueOwnerBy::User,
                from: adopted.map(|a| a.from),
                at_ms: adopted.map(|a| a.at.timestamp_millis()),
            },
        }
    }
}

impl TryFrom<CueOwnerWire> for CueOwner {
    type Error = String;

    fn try_from(wire: CueOwnerWire) -> Result<Self, String> {
        match (wire.by, wire.from, wire.at_ms) {
            (CueOwnerBy::Imported, None, None) => Ok(CueOwner::Imported),
            (CueOwnerBy::User, None, None) => Ok(CueOwner::Yours { adopted: None }),
            (CueOwnerBy::User, Some(from), Some(at_ms)) => {
                let at = chrono::DateTime::from_timestamp_millis(at_ms)
                    .ok_or_else(|| format!("cue_owner: at_ms {at_ms} is no time"))?;
                Ok(CueOwner::Yours {
                    adopted: Some(CuesAdoption { from, at }),
                })
            }
            _ => Err("cue_owner: adopted cues say both from where and when".to_owned()),
        }
    }
}

/// A step through the user's grid history (ADR-059 §6): defined with the fact that marks it
/// (`music_facts::GridStepMark`), the wire form unchanged.
pub use music_facts::GridStep;

/// A hot cue slot, A to H (`music_facts::HotSlot`): rejected past H when a request is read.
pub use music_facts::HotSlot;

/// What an `EditUserCue` does on a beat (ADR-059 §3): set the user's hot cue in a slot (A to H,
/// rejected past H when a request is read), set their memory cue, set a loop, or delete some of
/// their cues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CueEdit {
    Hot(HotSlot),
    Memory,
    /// A loop (#250) from the beat nearest the position to the beat nearest `to_ms` (either way
    /// round): a hot loop in `slot`, which it holds as a hot cue does, or a memory loop without
    /// one. Both ends on one beat is `EmptyLoop`. Its own variant, so the point cues keep their
    /// wire words and a library that predates loops refuses one instead of saving a point.
    Loop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot: Option<HotSlot>,
        to_ms: u32,
    },
    Delete(DeleteTarget),
}

/// What shows now, as the refusal of a write made against something else says it
/// (`GridChanged`, `CueChanged`, `SectionsChanged`): the grid, who it is by, the cues as they
/// show with it, whose they are and the user's phrase starts. Boxed in the refusals, so a
/// `ProtocolError` stays small. A field a library that predates it leaves out reads as none.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShownNow {
    pub shown: Option<BeatGridInfo>,
    #[serde(default)]
    pub by: Option<GridBy>,
    #[serde(default)]
    pub cues: Vec<CueInfo>,
    /// Whose the cues are (#250 C4); absent from a library that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_owner: Option<CueOwner>,
    /// The user's phrase sections (#305); absent when none, and from a library that predates
    /// them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Sections>,
}

impl From<ShownNow> for LibraryResponse {
    /// The answer to every user edit (a grid, a cue, a section, a step, an adoption or its
    /// revert): what shows after it.
    fn from(now: ShownNow) -> Self {
        let ShownNow {
            shown,
            by,
            cues,
            cue_owner,
            sections,
        } = now;
        Self::UserGridSet {
            shown,
            by,
            cues,
            cue_owner,
            sections,
        }
    }
}

impl ShownNow {
    /// Where the user's phrases start (none without sections): what a client echoes back.
    pub fn starts(&self) -> PhraseStarts {
        Sections::starts_of(self.sections.as_ref())
    }
}

/// What an `EditSections` does (#305).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionEdit {
    /// A phrase of `kind` starting on the first beat of the bar the cursor is in; a start there
    /// already takes the kind.
    Place {
        // newtype: ms of audio, as EditUserCue's position_ms
        position_ms: u32,
        kind: SectionKind,
    },
    /// Remove the start of the phrase the cursor is in.
    Remove {
        // newtype: ms of audio, as EditUserCue's position_ms
        position_ms: u32,
    },
    /// Move the next start after the cursor by `bars` (later when positive).
    Tail {
        // newtype: ms of audio, as EditUserCue's position_ms
        position_ms: u32,
        bars: std::num::NonZeroI32,
    },
}

/// Which of the user's cues a `CueEdit::Delete` removes (ADR-059 §3). Imported cues are never
/// deleted; what is deleted is what shows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteTarget {
    /// Every cue of the user's on the beat nearest the position, hot and memory.
    #[default]
    #[serde(rename = "beat")]
    OnBeat,
    /// The user's memory cues and loops on the beat nearest the position.
    Memory,
    /// The user's cue in a hot slot wherever it is: the position is irrelevant.
    Hot(HotSlot),
}

impl GridBy {
    /// The grid's author, by the source that asserted it.
    pub fn of(source: &FactSource) -> Self {
        match source.origin.kind.as_str() {
            USER_ORIGIN => GridBy::User,
            REKORDBOX_ORIGIN => GridBy::Rekordbox,
            _ => GridBy::Other,
        }
    }

    /// The wire word (`"user"`, `"rekordbox"`, `"other"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            GridBy::User => "user",
            GridBy::Rekordbox => "rekordbox",
            GridBy::Other => "other",
        }
    }
}

/// Whether two optional grids are the same lattice, strictly (ADR-059 §7): both absent, or both
/// present with the same tempo, bar length and beat 1 (the method is not compared).
pub fn same_lattice(a: Option<&BeatGridInfo>, b: Option<&BeatGridInfo>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same_grid_as(b),
        _ => false,
    }
}

/// The audio properties of a track's file, as the facts the library measures from it.
///
/// One group for the facts that are only ever read from the file. Plain data: the
/// projection folds the facts into it (in `library_projection`) and [`TrackInfo`]
/// carries it flat, so each field is a top-level key on the wire. Every field is
/// absent from nodes that predate it, which reads as unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioProperties {
    /// Exact duration (the `DurationMs` fact). For MP3 an estimate. Prefer
    /// [`TrackInfo::length_ms`].
    pub duration_ms: Option<DurationMs>,
    /// The `Bitrate` fact (kbps).
    pub bitrate: Option<Bitrate>,
    /// The `SampleRate` fact (Hz).
    pub sample_rate: Option<SampleRate>,
    /// The `FileSize` fact: the size of the file in the library.
    pub file_size: Option<storage_primitives::ByteSize>,
    /// The `BitDepth` fact (bits per sample, of PCM-based formats). Left out when unknown,
    /// so a track without it reads as it did before it was folded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<BitDepth>,
    /// The `Channels` fact. Left out when unknown, as `bit_depth`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<Channels>,
}

impl AudioProperties {
    /// The track's length in milliseconds: the exact `duration_ms` when it is known, else the
    /// whole `seconds` times 1000. `None` when neither is known. The one rule of a track's
    /// length ([`TrackInfo::length_ms`], the projection's).
    // newtype: ms, as TrackInfo::length_ms has always answered
    pub fn length_ms(&self, seconds: Option<DurationSeconds>) -> Option<u64> {
        self.duration_ms
            .map(DurationMs::value)
            .or_else(|| seconds.map(|d| u64::from(d.value()) * 1000))
    }
}

impl TrackInfo {
    /// A track with only its hash known: everything else is `None` or empty.
    pub fn new(content_hash: ContentHash) -> Self {
        Self {
            content_hash,
            title: None,
            artist: None,
            album: None,
            duration: None,
            audio: AudioProperties::default(),
            bpm: None,
            key: None,
            blob_path: None,
            cover_art_path: None,
            cover: None,
            track_number: None,
            disc_number: None,
            added: None,
            started: None,
            stopped: None,
            memory_cues: Vec::new(),
            beat_grid: None,
            beat_grid_by: None,
            rekordbox_beat_grid: None,
            rekordbox_grids: Vec::new(),
            rekordbox_cues: Vec::new(),
            user_cues_on_beat: None,
            sections: None,
            cue_owner: None,
            role: None,
            energy: None,
            genre: None,
            label: None,
            styles: Vec::new(),
            year: None,
            recording_year: None,
            comment: None,
            album_artist: None,
            isrc: None,
            full_genre: None,
            marks: Vec::new(),
            audio_hash: None,
        }
    }

    /// The track's length in milliseconds: the exact `DurationMs` when the library has
    /// it, else the whole seconds times 1000. `None` when neither is known.
    ///
    /// For MP3 the exact value is the tag reader's estimate (Xing/VBRI header, or the
    /// bitrate for CBR), so it can be off by tens of milliseconds.
    pub fn length_ms(&self) -> Option<u64> {
        self.audio.length_ms(self.duration)
    }
}

/// Track information for display.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackInfo {
    pub content_hash: ContentHash,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration: Option<DurationSeconds>,
    /// What the library measured from the file. Flat on the wire.
    #[serde(flatten)]
    pub audio: AudioProperties,
    pub bpm: Option<Bpm>,
    pub key: Option<Key>,
    /// Relative blob path (no absolute paths in protocol).
    pub blob_path: Option<String>,
    /// Relative path to cover art image (e.g. "cover-art/<hash>.jpg"). No absolute paths.
    pub cover_art_path: Option<String>,
    /// The cover by the hash of its image (cover store, ADR-042); served at
    /// `/covers/<hex>`. `cover_art_path` stays the legacy fallback. Absent on the wire
    /// when there is none, and from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<CoverHash>,
    /// Track number on album (from tags).
    pub track_number: Option<u32>,
    /// Disc number on a multi-disc release (from tags).
    pub disc_number: Option<u32>,
    /// ISO 8601 datetime when track was added to the library.
    pub added: Option<String>,
    /// ISO 8601 datetime when the track was last started (played). None if never played.
    #[serde(default)]
    pub started: Option<String>,
    /// ISO 8601 datetime when the track was last stopped. None if never played.
    #[serde(default)]
    pub stopped: Option<String>,
    /// Projected memory/hot cue and loop points. Empty when none have been asserted.
    #[serde(default)]
    pub memory_cues: Vec<CueInfo>,
    /// Projected beat-grid anchor. None when no BeatGrid fact has been asserted.
    #[serde(default)]
    pub beat_grid: Option<BeatGridInfo>,
    /// Who the shown `beat_grid` is by. Absent when there is no grid, and from nodes that
    /// predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_grid_by: Option<GridBy>,
    /// The live grid a rekordbox import wrote, which an edit in MDMA leaves beneath it: the
    /// base of the import's three-way rule. Absent when there is none, and from nodes that
    /// predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rekordbox_beat_grid: Option<BeatGridInfo>,
    /// Every distinct grid the rekordbox source has live, oldest first (the last is
    /// `rekordbox_beat_grid`): a run cut between an assert and its retract leaves a superseded one
    /// beneath, which the grids-only re-read retracts (ADR-069 §7). Absent when there is none,
    /// and from nodes that predate it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rekordbox_grids: Vec<BeatGridInfo>,
    /// The cues a rekordbox import claimed, each as it claimed it (raw, in rekordbox's terms)
    /// and as it shows on the beat grid: what an import restates, retracting the ones rekordbox
    /// no longer states (ADR-059 §3). Cues of other sources are not in it. Absent when there
    /// are none, and from nodes that predate it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rekordbox_cues: Vec<ClaimedCue>,
    /// How many of the user's cues on beats (`CueOnBeat`) show: they follow the shown grid's
    /// lattice indices (ADR-059 §3). Always given by a node that counts them, zero included;
    /// absent (unknown, never zero) from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_cues_on_beat: Option<usize>,
    /// Whose the cues in `memory_cues` are (#250 C4). Always given by a node that knows; absent
    /// from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_owner: Option<CueOwner>,
    /// The user's own phrase sections (#305), on lattice indices of `beat_grid`. Absent when
    /// there are none, and from nodes that predate them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Sections>,
    /// DJ curation role (Opener, BuildUp, Peak, etc.). None when not set.
    #[serde(default)]
    pub role: Option<TrackRole>,
    /// Energy level 1–10. None when not set.
    #[serde(default)]
    pub energy: Option<EnergyLevel>,
    /// Main genre (the `MainGenre` fact). None when not set. Absent on the wire from
    /// nodes that predate it, so old nodes and clients still decode.
    #[serde(default)]
    pub genre: Option<String>,
    /// Label (the `Label` fact). None when not set. Absent on the wire from nodes
    /// that predate it (ADR-022 0a).
    #[serde(default)]
    pub label: Option<String>,
    /// Style descriptors (the `StyleDescriptor` facts). Empty when none. Absent on
    /// the wire from nodes that predate it (ADR-022 0a).
    #[serde(default)]
    pub styles: Vec<String>,
    /// The `Year` fact. Absent on the wire from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    /// The `RecordingYear` fact. Absent on the wire from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_year: Option<u32>,
    /// The `Comment` fact. Absent on the wire from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// The `AlbumArtist` fact. Absent on the wire from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<String>,
    /// The `Isrc` fact. Absent on the wire from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    /// The `FullGenre` fact. Absent on the wire from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_genre: Option<String>,
    /// The marks the track holds live: the default mark first, then named ones by name.
    /// Legacy free-text scopes are left out. Absent on the wire from nodes that
    /// predate it (ADR-016 amendment 2026-11-17), which reads as unmarked.
    #[serde(default)]
    pub marks: Vec<Mark>,
    /// The `AudioHash` fact (the latest live one): the key of the track's spectrum file
    /// (ADR-054 §2). Absent on the wire when there is none, and from nodes that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_hash: Option<AudioHash>,
}

/// Service status information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub version: String,
    pub tracks_indexed: usize,
    pub facts_count: usize,
    pub inbox_queue_size: usize,
    pub uptime_seconds: u64,
    /// Fact-log lines skipped since startup because they did not parse.
    #[serde(default)]
    pub unparseable_lines: usize,
    /// Fact-log lines skipped since startup because a newer build wrote a library kind
    /// this one does not know (ADR-053); the reader should upgrade. Service-owned kinds
    /// are not counted. Absent on the wire from nodes that predate it.
    #[serde(default)]
    pub newer_kinds: usize,
    /// Inbox files the conversion worker holds (ADR-037): queued, being converted,
    /// waiting to retry, or given up on, then the most recent it finished (`Done`,
    /// newest first). Absent on the wire from nodes that predate it, which reads as
    /// none.
    #[serde(default)]
    pub conversions: Vec<InboxConversion>,
}

/// An inbox file the conversion worker holds, and where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxConversion {
    pub path: InboxPath,
    pub state: ConversionState,
}

/// Where an inbox file is in the conversion worker (ADR-037).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConversionState {
    /// Waiting for its turn.
    Queued,
    /// The worker is converting it now.
    Converting,
    /// The machine failed (no `flac`, disk I/O); it is tried again later.
    Retrying { attempt: u32, last_error: String },
    /// Retried to the limit. The file is still in the inbox; ingesting it again
    /// starts over.
    Failed { message: String },
    /// Converted (or stored as it was, or found to be a duplicate): the file is gone
    /// from the inbox and the track is `hash`. The service keeps the most recent of
    /// these, so a client that asked for a conversion can learn how it ended.
    Done {
        hash: ContentHash,
        #[serde(default)]
        warnings: Vec<IngestWarning>,
        /// The library had the file already: nothing new was stored, and the inbox
        /// copy was removed. Absent (false) from nodes that predate it, and on the
        /// wire when false, so an older client reads the same JSON as before.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        already_in_library: bool,
    },
    /// A state a newer node reports that this client does not know.
    #[serde(other)]
    Unknown,
}

impl std::fmt::Display for ConversionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown => write!(f, "unknown state (upgrade the CLI)"),
            Self::Done {
                already_in_library: true,
                ..
            } => write!(f, "done, already in the library (inbox copy removed)"),
            Self::Done { warnings, .. } if warnings.is_empty() => write!(f, "done"),
            Self::Done { warnings, .. } => {
                let warnings: Vec<String> = warnings.iter().map(|w| w.to_string()).collect();
                write!(f, "done, {}", warnings.join("; "))
            }
            Self::Queued => write!(f, "queued for conversion"),
            Self::Converting => write!(f, "converting"),
            Self::Retrying {
                attempt,
                last_error,
            } => write!(
                f,
                "conversion failed (attempt {attempt}), retrying: {last_error}"
            ),
            Self::Failed { message } => write!(f, "conversion failed: {message}"),
        }
    }
}

/// Something an ingest went on without, as the ingest result reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IngestWarning {
    /// The file's tags could not be read; it is stored without tag facts.
    TagsUnreadable { detail: String },
    /// A lossless file (AIFF or WAV) that could not be converted to FLAC and verified
    /// is stored as it was, in its own format (ADR-037). The name is kept for wire
    /// compatibility; it covers WAV too, and the text does not name a format.
    StoredAsAiff { reason: String },
}

impl std::fmt::Display for IngestWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TagsUnreadable { detail } => {
                write!(f, "tags unreadable, stored without them ({detail})")
            }
            Self::StoredAsAiff { reason } => {
                write!(
                    f,
                    "not converted to FLAC, kept in its original format ({reason})"
                )
            }
        }
    }
}

/// Result of a single file ingestion.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IngestResult {
    Success {
        hash: Option<ContentHash>,
        /// Free text, for clients that do not read `warnings`.
        message: String,
        /// What the ingest went on without. Not sent when there is none, so the
        /// JSON of a plain success is what older clients know; absent on the wire
        /// from nodes that predate it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<IngestWarning>,
    },
    Failure {
        message: String,
    },
    /// Accepted, and finishing in the background (every new file, whatever its
    /// format: stored, or converted to FLAC first, ADR-037): the file stays in the
    /// inbox until the worker is done.
    /// Progress is in `ServiceStatus::conversions`. A client that predates this
    /// state cannot read it (ADR-004: the services redeploy together).
    Pending {
        message: String,
    },
}

/// The most files one `KnownFiles` request may ask about.
pub const MAX_KNOWN_FILES: usize = 1000;

/// The most hashes one `ResolveTracks` request may ask about.
pub const MAX_RESOLVE_TRACKS: usize = 1000;

/// What a client knows of a file without sending it: the hashes it computed.
/// Absent hashes are not sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    /// The ContentHash of the file's bytes.
    pub content: ContentHash,
    /// The AudioHash of its audio payload (tags excluded), when it could be computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioHash>,
    /// The PcmHash of its decoded samples, when the client decoded the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pcm: Option<PcmHash>,
}

/// Whether a matched track is in the library or in the bin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackState {
    Live,
    /// Soft-deleted: the client skips the file and reports it.
    Deleted,
    /// Purged from the bin (ADR-055): the audio is gone and the library keeps the facts. The
    /// client skips the file and says it was purged; adding it again is a restore.
    Purged,
    /// A state of a newer node that this build does not know: the client skips the file.
    #[serde(other)]
    Unknown,
}

/// One binned track, as `TrackBinList` lists it (ADR-055). A purged track is not listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinnedTrack {
    pub hash: ContentHash,
    pub artist: Option<String>,
    pub title: Option<String>,
    /// When it was binned: RFC 3339.
    pub binned_at: String,
    /// What a purge would free: the size of the blob on disk (0 when it is not there).
    pub bytes: u64,
    /// How many playlist lines name the track (they stay, and read "purged" after a purge).
    pub playlist_refs: usize,
}

/// What a track purge took off the disk. The same shape as the recordings' `PurgeTotals`,
/// with names that do not say "takes": that type lives in `recordings_protocol`, whose
/// field names are on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinTotals {
    /// The bytes of the files removed: blobs and derived caches.
    pub freed: storage_primitives::ByteSize,
    /// The files deleted.
    pub deleted: usize,
    /// The files that stayed, because something outside the purged tracks still holds them.
    pub kept_shared: usize,
}

impl BinTotals {
    pub const fn none() -> Self {
        Self {
            freed: storage_primitives::ByteSize::new(0),
            deleted: 0,
            kept_shared: 0,
        }
    }

    pub fn add(&mut self, other: BinTotals) {
        self.freed = self.freed.saturating_add(other.freed);
        self.deleted += other.deleted;
        self.kept_shared += other.kept_shared;
    }
}

/// How the library recognised a file, as it is on the wire: the domain [`MatchTier`] and
/// `Unknown` for a tier a newer node has and this build does not (such an answer is read,
/// never turned into an upload). The domain type stays closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownTier {
    Content,
    EncodedFrom,
    Audio,
    Pcm,
    Exported,
    #[serde(other)]
    Unknown,
}

impl From<MatchTier> for KnownTier {
    fn from(tier: MatchTier) -> Self {
        match tier {
            MatchTier::Content => Self::Content,
            MatchTier::EncodedFrom => Self::EncodedFrom,
            MatchTier::Audio => Self::Audio,
            MatchTier::Pcm => Self::Pcm,
            MatchTier::Exported => Self::Exported,
        }
    }
}

impl KnownTier {
    /// The domain tier, unless it is one this build does not know.
    pub fn known(self) -> Option<MatchTier> {
        match self {
            Self::Content => Some(MatchTier::Content),
            Self::EncodedFrom => Some(MatchTier::EncodedFrom),
            Self::Audio => Some(MatchTier::Audio),
            Self::Pcm => Some(MatchTier::Pcm),
            Self::Exported => Some(MatchTier::Exported),
            Self::Unknown => None,
        }
    }
}

/// What the library holds of one file asked about in `KnownFiles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FileMatch {
    /// The library has nothing like it.
    New,
    Known {
        /// A live or soft-deleted track: a `Replaces` lineage is followed to the copy
        /// that is live now. Only a lineage that cannot be followed (the one `dedup
        /// unfinished` reports) leaves the retired track itself.
        entity: ContentHash,
        by: KnownTier,
        state: TrackState,
        /// How many more tracks the Audio or Pcm tier hit (an ADR-013 group);
        /// `entity` is the newest live copy, a deleted one only when the whole group is
        /// deleted, ties to the lowest hash. Always 0 for the Content tiers.
        others: u32,
    },
}

/// Result item for ingest-all operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestAllItem {
    pub path: InboxPath,
    pub result: IngestResult,
}

/// What a blob backfill run computes. AudioHash is always wanted; the rest is opt-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IdentityBackfillScope {
    /// Also PcmHash (full decode; lossless only).
    pub include_pcm: bool,
    /// Also the exact `DurationMs`, read from the tags. Absent from clients and
    /// nodes that predate it.
    #[serde(default)]
    pub include_duration: bool,
    /// Also the fine spectrum of every track whose AudioHash has no valid spectrum file
    /// (ADR-054 §2.4): a file in the spectrum store, not a fact. Absent from clients and
    /// nodes that predate it.
    #[serde(default)]
    pub include_spectrum: bool,
}

impl IdentityBackfillScope {
    /// Everything a run can compute.
    pub const ALL: Self = Self {
        include_pcm: true,
        include_duration: true,
        include_spectrum: true,
    };
}

impl std::fmt::Display for IdentityBackfillScope {
    /// `AudioHash [+ PcmHash] [+ DurationMs] [+ Spectrum]`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AudioHash")?;
        if self.include_pcm {
            f.write_str(" + PcmHash")?;
        }
        if self.include_duration {
            f.write_str(" + DurationMs")?;
        }
        if self.include_spectrum {
            f.write_str(" + Spectrum")?;
        }
        Ok(())
    }
}

/// Progress counters of one identity-hash backfill run.
///
/// `total` counts the tracks that lacked a requested hash when the run started
/// (tracks that already carry it are left out, which makes a run resumable).
/// `done` counts tracks handled so far: written, `failed` and `skipped` alike.
/// `skipped` are tracks retired or already hashed by someone else between planning
/// and writing; nothing is written for them and they are not errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityBackfillProgress {
    /// What the run computes. Flat on the wire; a node that predates
    /// `include_duration` reports none.
    #[serde(flatten)]
    pub scope: IdentityBackfillScope,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    pub skipped: usize,
    pub last_error: Option<String>,
}

/// State and progress of the identity-hash backfill worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum IdentityBackfillStatus {
    /// No backfill has run since the service started.
    Idle,
    /// A worker is processing tracks.
    Running(IdentityBackfillProgress),
    /// The last run finished (individual tracks may still have failed).
    Done(IdentityBackfillProgress),
    /// The last run was cancelled; progress is kept and a new run resumes.
    Cancelled(IdentityBackfillProgress),
    /// The last run stopped on an error that every further track would meet (the disk is
    /// full): `last_error` says which. Progress is kept and a new run resumes.
    Failed(IdentityBackfillProgress),
    /// A state of a newer node that this build does not know (so the next state added does
    /// not break the clients that poll for it). Never sent by a node of this build.
    #[serde(other)]
    Unknown,
}

/// Answer to `IdentityBackfill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "start", rename_all = "snake_case")]
pub enum IdentityBackfillStart {
    /// A new run was started.
    Started(IdentityBackfillProgress),
    /// A run is already in progress and was left untouched.
    AlreadyRunning(IdentityBackfillProgress),
}

/// Answer to `PrioritiseIdentity`: none of these is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdentityPriority {
    /// The track's item was queued now, ahead of any backfill run.
    Queued,
    /// The track's item is queued already (an ingest's, or an earlier request's) and has not
    /// been worked yet; nothing was queued.
    AlreadyQueued,
    /// Nothing more will be computed for this track (nothing queued): its spectrum is there, or
    /// it has no audio to compute one from. Read the track's `spectrum_url`, which may still
    /// be null.
    AlreadyComplete,
}

/// The mark an old-client `WriteBookmark` scope stands for. A bad scope is an
/// `Internal` error because old clients can't decode newer error variants.
pub fn bookmark_scope_mark(scope: Option<&str>) -> Result<Mark, ProtocolError> {
    Mark::from_scope(scope).map_err(|e| ProtocolError::Internal {
        message: format!("invalid bookmark scope: {e}"),
    })
}

/// Outcome of `WriteMark`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarkWrite {
    /// The mark was applied now.
    Written,
    /// The track already carried the mark live; nothing was written and the
    /// original time is kept.
    AlreadyLive,
}

/// Outcome of `UnmarkTrack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unmark {
    /// The mark was live and has been retracted; `count` retracts were written (more
    /// than one when a merge or an older library carried several distinct values or
    /// sources).
    Retracted { count: NonZeroUsize },
    /// The track did not carry the mark live; nothing was changed.
    NotLive,
}

/// One track of a duplicate group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DedupMember {
    pub hash: ContentHash,
    pub title: Option<String>,
    pub album: Option<String>,
    /// ISO 8601 datetime the track was (last) added to the library.
    pub added: Option<String>,
    /// Source item id (e.g. the Bandcamp purchase), if the track has one.
    pub item_id: Option<String>,
    /// Soft-deleted (ADR-003).
    pub deleted: bool,
    /// Absent from nodes that predate it.
    #[serde(default)]
    pub artist: Option<String>,
    /// The file's format (the `Format` fact). Absent from nodes that predate it; open, so
    /// a format a newer node knows is read as its name (ADR-053).
    #[serde(default)]
    pub format: Option<FileFormat>,
    /// The properties measured from the file (bitrate, sample rate, size). Absent from
    /// nodes that predate it, which reads as unknown. Nested on purpose, unlike
    /// `TrackInfo` which carries it flat: it is the one group of measured properties, so
    /// a property added to it reaches this answer without a change here.
    #[serde(default)]
    pub audio: AudioProperties,
    /// What the copy is used for, so a person can tell what a merge carries over.
    /// `None` when the answer does not say: a node that predates it, or a scan made
    /// only to decide a merge (the self-heal, `DedupMerge`).
    #[serde(default)]
    pub usage: Option<DedupUsage>,
    /// Starts as kept on the duplicates page: the winner, plus in a group that needs
    /// confirmation every copy as good as the winner on purged and ItemId (ADR-013).
    /// Absent from nodes that predate it.
    #[serde(default)]
    pub preselected: bool,
}

/// What one copy of a duplicate group is used for, from the library projection (the
/// one fold of plays, marks and playlist membership).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DedupUsage {
    /// Plays over the copy's lineage (its own and those of every hash it replaces),
    /// as the projection counts them.
    pub plays: usize,
    /// The marks the copy carries live, default mark first.
    pub marks: Vec<Mark>,
    /// How many playlists name the copy in at least one line.
    pub playlists: usize,
}

/// A file format as an answer carries it: one this build knows, or the name a newer node
/// sent (ADR-053). A known format is on the wire exactly as [`music_facts::MusicFormat`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FileFormat {
    Known(music_facts::MusicFormat),
    Other(String),
}

impl From<music_facts::MusicFormat> for FileFormat {
    fn from(f: music_facts::MusicFormat) -> Self {
        FileFormat::Known(f)
    }
}

impl fmt::Display for FileFormat {
    /// As people write it: "FLAC", "MP3"; another format by the name it came with.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileFormat::Known(known) => write!(f, "{known}"),
            FileFormat::Other(name) => f.write_str(name),
        }
    }
}

/// Why a duplicate group is not merged automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationReason {
    /// Members come from different source items (different releases or purchases).
    DifferentItemIds,
    /// No member has a source item id. (A member without one joins the purchase of
    /// the members that have one, so a single member without is not a reason.)
    NoItemId,
    /// At least one member is soft-deleted.
    SoftDeleted,
}

impl ConfirmationReason {
    /// The reason in plain words: the one wording of the CLI and the console.
    pub fn describe(self) -> &'static str {
        match self {
            ConfirmationReason::DifferentItemIds => "different purchases",
            ConfirmationReason::NoItemId => "no copy has a purchase id",
            ConfirmationReason::SoftDeleted => "a copy is deleted",
        }
    }
}

/// A [`ConfirmationReason`] as an answer carries it: one this build knows, or the name of
/// a reason a newer node gives (ADR-053). A known reason is on the wire exactly as before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OpenConfirmationReason {
    Known(ConfirmationReason),
    Other(String),
}

impl OpenConfirmationReason {
    /// In plain words; a reason this build does not know is said by its name, `_` as spaces.
    pub fn describe(&self) -> std::borrow::Cow<'static, str> {
        match self {
            OpenConfirmationReason::Known(r) => r.describe().into(),
            OpenConfirmationReason::Other(name) => name.replace('_', " ").into(),
        }
    }
}

impl From<ConfirmationReason> for OpenConfirmationReason {
    fn from(r: ConfirmationReason) -> Self {
        OpenConfirmationReason::Known(r)
    }
}

impl PartialEq<ConfirmationReason> for OpenConfirmationReason {
    fn eq(&self, other: &ConfirmationReason) -> bool {
        matches!(self, OpenConfirmationReason::Known(r) if r == other)
    }
}

/// Whether a duplicate group is merged by `DedupScan { apply: true }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum DedupDisposition {
    /// The members with ItemIds share one, the others join that purchase, and none is
    /// soft-deleted.
    Automatic,
    /// Only a user-confirmed `DedupMerge` merges the group.
    NeedsConfirmation {
        reasons: Vec<OpenConfirmationReason>,
    },
}

/// A set of live tracks that are duplicates of each other (ADR-013).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DedupGroup {
    /// Every member in winner order: the winner comes first.
    pub members: Vec<DedupMember>,
    /// The member that survives a merge. Members that have the group's common ItemId
    /// come first, then the newest AddedAt, ties to the lowest hash. In a group that
    /// needs confirmation, a member with any ItemId is preferred to one with none.
    pub winner: ContentHash,
    pub disposition: DedupDisposition,
}

impl DedupGroup {
    pub fn is_automatic(&self) -> bool {
        self.disposition == DedupDisposition::Automatic
    }

    /// The members that a merge removes.
    pub fn losers(&self) -> impl Iterator<Item = &DedupMember> {
        self.members.iter().filter(|m| m.hash != self.winner)
    }
}

/// What a dedup merge did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DedupApplyReport {
    /// Tracks merged away (losers retired).
    pub merged: usize,
    /// Blob files moved to the archive (never deleted), including merge orphans
    /// cleaned up. Called `blobs_removed` before files were archived instead of deleted.
    #[serde(alias = "blobs_removed")]
    pub blobs_archived: usize,
    /// One message per failed merge or file archiving.
    pub errors: Vec<String>,
    /// Unfinished merges completed (their losers' leftover facts retracted); not
    /// counted in `merged`. Absent in reports from before unfinished merges were healed.
    #[serde(default)]
    pub finished: usize,
}

/// A live fact a merged-away track still has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeftoverFact {
    /// Open: a leftover may be a kind this build does not know (ADR-053).
    #[serde(deserialize_with = "deserialize_open")]
    pub value: OpenMusicValue,
    pub source: FactSource,
}

/// A merge that did not retract everything of its loser: a `Replaces` fact names the
/// loser, yet the loser still has live facts (other than plays) from before the merge,
/// so it is still indexed as a track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnfinishedMerge {
    pub loser: ContentHash,
    /// The live track that ends up holding the loser: the head of the chain of
    /// `Replaces` that retired the loser (the winner itself may be unfinished too).
    /// `None` when the chain loops or leaves the index: there is no live winner.
    pub winner: Option<ContentHash>,
    /// The loser's live tracked facts; `DedupScan { apply: true }` retracts them (and
    /// whatever else of the loser's is live, such as its file path).
    pub leftovers: Vec<LeftoverFact>,
}

/// Answer to `DedupScan`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DedupScanReport {
    /// Duplicate groups, automatic ones first. With `apply`, the groups left after merging.
    pub groups: Vec<DedupGroup>,
    /// Present when the scan was run with `apply`.
    pub applied: Option<DedupApplyReport>,
    /// Unfinished merges, a finding of their own: `apply` finishes them whatever the
    /// state of the groups. With `apply`, the ones left after finishing.
    #[serde(default)]
    pub unfinished: Vec<UnfinishedMerge>,
}

/// One file in the archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    /// Path relative to the archive, e.g. `blobs/ab/abcd....flac`.
    pub path: String,
    /// The content hash key the file is named after (collision suffix stripped).
    pub hash: String,
    pub size_bytes: u64,
    /// When the file was archived (its mtime, set when it was moved), RFC 3339.
    pub archived_at: Option<String>,
}

/// Answer to `ArchiveList`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveListing {
    /// Oldest first.
    pub entries: Vec<ArchiveEntry>,
    pub total_bytes: u64,
}

/// Answer to `ArchiveEmpty`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEmptyReport {
    pub files_deleted: usize,
    pub bytes_freed: u64,
    /// One message per file that could not be deleted.
    pub errors: Vec<String>,
}

/// Answer to `CoverSweep` (ADR-042 §7): what the cover store holds that nothing refers to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverSweepReport {
    /// Whether the sweep was asked to archive (`apply`); false is a dry run.
    pub applied: bool,
    pub outcome: CoverSweepOutcome,
}

/// What a sweep came to. A refusal has no counts: the two cannot both be stated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome")]
pub enum CoverSweepOutcome {
    /// Nothing was archived and nothing was counted, because the sweep could not tell
    /// which covers are in use (it fails closed) or could not do its work.
    Refused { reason: String },
    /// The sweep ran (a dry run, or an apply).
    Swept(CoverSweepCounts),
}

/// What a sweep that ran found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverSweepCounts {
    /// Files in the store that something refers to.
    pub referenced: usize,
    /// Unreferenced files younger than the grace period: kept for now.
    pub in_grace: usize,
    /// Files moved to the archive, and their size.
    pub archived: usize,
    pub archived_bytes: u64,
    /// In a dry run: the files that `apply` would move, and their size.
    pub would_archive: usize,
    pub would_archive_bytes: u64,
    /// Files that were touched while the sweep moved them, and so are in use: they were
    /// moved back, or the store holds the image again already (a copy may then also remain
    /// in the archive).
    pub returned: usize,
    /// One message per file that could not be moved or moved back.
    pub failed: Vec<String>,
    /// Covers a recording names that the store does not hold. Nothing can repair them.
    pub missing_recording_covers: Vec<CoverHash>,
    /// The recordings layer does not exist on this node (its package is not installed), so no
    /// recording refers to a cover.
    pub recordings_layer_absent: bool,
}

/// Why a track is an orphan (shown in orphan/GC workflows).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "reason")]
pub enum OrphanReason {
    /// Track was soft-deleted at this timestamp.  Blob is present; track is
    /// recoverable via restore.
    Deleted { timestamp: String },
    /// Blob is on disk but has no live facts in the index.  This is the
    /// hard-replace leftover: the old blob was never deleted when its facts
    /// were retracted.  Primary GC candidate.
    NoLiveFacts,
}

/// A track entry returned by TrackOrphans: either soft-deleted (recoverable)
/// or a blob on disk with no live facts (hard-replace leftover, GC candidate).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrphanInfo {
    pub content_hash: ContentHash,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub reason: OrphanReason,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ingest settings travel as plain JSON, in a request and in its answer, and each
    /// choice has its own name on the wire (the console and the settings file read them).
    #[test]
    fn the_ingest_settings_travel_as_plain_json() {
        for (storage, name) in [
            (LosslessStorage::AsUploaded, "as_uploaded"),
            (LosslessStorage::Flac, "flac"),
        ] {
            let settings = IngestSettings {
                lossless_storage: storage,
            };
            let request = LibraryRequest::SetIngestSettings { settings };
            let wire = serde_json::to_value(&request).unwrap();
            assert_eq!(
                wire,
                serde_json::json!({"type": "SetIngestSettings", "settings": {"lossless_storage": name}})
            );
            match parse_request(wire.to_string().as_bytes()) {
                Ok(LibraryRequest::SetIngestSettings { settings: back }) => {
                    assert_eq!(back, settings)
                }
                other => panic!("{other:?}"),
            }
            let answer = LibraryResponse::IngestSettings(settings);
            let json = serde_json::to_string(&answer).unwrap();
            match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
                LibraryResponse::IngestSettings(back) => assert_eq!(back, settings),
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(
            parse_request(br#"{"type":"GetIngestSettings"}"#),
            Ok(LibraryRequest::GetIngestSettings)
        ));
    }

    /// A node that has not chosen stores lossless files as uploaded (Joakim, Ludwig 1479).
    #[test]
    fn the_default_ingest_settings_store_lossless_files_as_uploaded() {
        assert_eq!(
            IngestSettings::default().lossless_storage,
            LosslessStorage::AsUploaded
        );
    }

    /// A choice the node does not know is refused, never taken as some other choice.
    #[test]
    fn an_unknown_lossless_storage_is_refused() {
        assert!(parse_request(
            br#"{"type":"SetIngestSettings","settings":{"lossless_storage":"mp3"}}"#
        )
        .is_err());
    }

    #[test]
    fn known_files_travel_as_plain_json() {
        let request = LibraryRequest::KnownFiles {
            files: vec![FileIdentity {
                content: ContentHash::new("sha256:a"),
                audio: None,
                pcm: None,
            }],
        };
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"type": "KnownFiles", "files": [{"content": "sha256:a"}]})
        );
        let known = FileMatch::Known {
            entity: ContentHash::new("sha256:b"),
            by: MatchTier::EncodedFrom.into(),
            state: TrackState::Deleted,
            others: 2,
        };
        let wire = serde_json::to_value(&known).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "status": "known", "entity": "sha256:b", "by": "encoded_from",
                "state": "deleted", "others": 2
            })
        );
        assert_eq!(serde_json::from_value::<FileMatch>(wire).unwrap(), known);
        assert_eq!(
            serde_json::to_value(FileMatch::New).unwrap(),
            serde_json::json!({"status": "new"})
        );
    }

    #[test]
    fn a_track_without_a_cover_hash_omits_it_and_an_old_node_still_decodes() {
        let mut json = serde_json::to_value(TrackInfo::new(ContentHash::new("sha256:a"))).unwrap();
        assert!(json.get("cover").is_none(), "skipped when None");
        json.as_object_mut().unwrap().remove("cover");
        let info: TrackInfo = serde_json::from_value(json).unwrap();
        assert_eq!(info.cover, None);
    }

    #[test]
    fn a_cover_hash_travels_as_its_sha256_string() {
        let hash: CoverHash = format!("sha256:{}", "ab".repeat(32)).parse().unwrap();
        let mut track = TrackInfo::new(ContentHash::new("sha256:a"));
        track.cover = Some(hash.clone());
        let json = serde_json::to_value(&track).unwrap();
        assert_eq!(json["cover"], hash.as_str());
        let back: TrackInfo = serde_json::from_value(json).unwrap();
        assert_eq!(back.cover, Some(hash));
    }
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[test]
    fn layer_names_are_lowercase_on_the_wire() {
        for (layer, wire) in [
            (LayerName::Library, "\"library\""),
            (LayerName::Explore, "\"explore\""),
            (LayerName::Recordings, "\"recordings\""),
        ] {
            assert_eq!(serde_json::to_string(&layer).unwrap(), wire);
            assert_eq!(serde_json::from_str::<LayerName>(wire).unwrap(), layer);
            assert_eq!(format!("\"{layer}\""), wire);
        }
        assert!(serde_json::from_str::<LayerName>("\"other\"").is_err());
    }

    #[test]
    fn write_subject_facts_has_a_wire_form_that_round_trips() {
        let json = r#"{"type":"WriteSubjectFacts","layer":"recordings","subject":"recording:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9","facts":[{"t":"Service","v":{"k":"recordings.parts","v":["sha256:aa"]}}],"source":{"tool":"mdma-usb","version":"1.0.0","origin":{"type":"Import"}}}"#;
        let request = parse_request(json.as_bytes()).unwrap();
        match &request {
            LibraryRequest::WriteSubjectFacts {
                layer,
                subject,
                facts,
                source,
            } => {
                assert_eq!(*layer, LayerName::Recordings);
                assert!(subject.is_recording());
                assert_eq!(facts.len(), 1);
                assert_eq!(facts[0].key.as_str(), "recordings.parts");
                assert_eq!(source.tool, "mdma-usb");
            }
            other => panic!("expected WriteSubjectFacts, got {other:?}"),
        }
        assert_eq!(serde_json::to_string(&request).unwrap(), json);

        let answer = serde_json::to_string(&LibraryResponse::FactsWritten { count: 2 }).unwrap();
        assert_eq!(answer, r#"{"type":"FactsWritten","data":{"count":2}}"#);
    }

    #[test]
    fn write_subject_facts_refuses_a_bad_key_or_subject_at_parse() {
        let bad_key = r#"{"type":"WriteSubjectFacts","layer":"recordings","subject":"recording:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9","facts":[{"t":"Service","v":{"k":"Bad","v":1}}],"source":{"tool":"t","version":"1","origin":{"type":"Import"}}}"#;
        assert!(matches!(
            parse_request(bad_key.as_bytes()),
            Err(ProtocolError::InvalidRequest { .. })
        ));
        let bad_subject = bad_key
            .replace("Bad", "recordings.take")
            .replace("recording:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9", "nonsense");
        assert!(matches!(
            parse_request(bad_subject.as_bytes()),
            Err(ProtocolError::InvalidRequest { .. })
        ));
    }

    #[test]
    fn the_recordings_requests_have_wire_forms_that_round_trip() {
        let id = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
        let device = "5b1ce000-0000-4000-8000-000020261201";
        let wires = [
            r#"{"type":"ListRecordings"}"#.to_string(),
            format!(r#"{{"type":"GetRecording","id":"{id}"}}"#),
            r#"{"type":"ListTakes"}"#.to_string(),
            format!(r#"{{"type":"ListTakes","device":"{device}"}}"#),
        ];
        for wire in wires {
            let parsed = parse_request(wire.as_bytes()).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), wire);
        }
        match parse_request(format!(r#"{{"type":"GetRecording","id":"{id}"}}"#).as_bytes()) {
            Ok(LibraryRequest::GetRecording { id: parsed }) => {
                assert_eq!(parsed, id.parse().unwrap())
            }
            other => panic!("expected GetRecording, got {other:?}"),
        }
        match parse_request(format!(r#"{{"type":"ListTakes","device":"{device}"}}"#).as_bytes()) {
            Ok(LibraryRequest::ListTakes { device: Some(d) }) => {
                assert_eq!(d.uuid().to_string(), device)
            }
            other => panic!("expected ListTakes with a device, got {other:?}"),
        }
    }

    /// The requests of the last released library, from before the bin, as its serde reads them.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "type")]
    #[allow(dead_code)]
    enum PreBinLibraryRequest {
        ListRecordings,
        GetRecording { id: RecordingId },
        ListTakes,
    }

    #[test]
    fn list_binned_recordings_is_a_request_of_its_own_that_an_old_library_rejects() {
        let wire = r#"{"type":"ListBinnedRecordings"}"#;
        let parsed = parse_request(wire.as_bytes()).unwrap();
        assert!(matches!(parsed, LibraryRequest::ListBinnedRecordings));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), wire);
        let error = serde_json::from_str::<PreBinLibraryRequest>(wire).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unknown variant `ListBinnedRecordings`"),
            "{error}"
        );
        // What that library does read is unchanged.
        for old in [r#"{"type":"ListRecordings"}"#, r#"{"type":"ListTakes"}"#] {
            serde_json::from_str::<PreBinLibraryRequest>(old).unwrap();
            parse_request(old.as_bytes()).unwrap();
        }
    }

    fn bare_recording(extra: &str) -> String {
        format!(
            r#"{{"id":"1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9","recorded":null,"origin":null,"parts":[],"duration_ms":null,"continuation_missing":false{extra}}}"#
        )
    }

    #[test]
    fn a_recordings_state_is_active_when_absent_and_left_out_when_active() {
        let bare: RecordingInfo = serde_json::from_str(&bare_recording("")).unwrap();
        assert_eq!(bare.state, RecordingState::Active);
        let json = serde_json::to_value(&bare).unwrap();
        assert!(json.get("state").is_none(), "{json}");
        for (state, word) in [
            (RecordingState::Binned, "binned"),
            (RecordingState::Purged, "purged"),
        ] {
            let recording = RecordingInfo {
                state,
                ..bare.clone()
            };
            let json = serde_json::to_value(&recording).unwrap();
            assert_eq!(json["state"], word);
            let back: RecordingInfo = serde_json::from_value(json).unwrap();
            assert_eq!(back.state, state);
        }
    }

    #[test]
    fn a_state_a_newer_node_reports_reads_as_unknown_and_is_not_active() {
        let read: RecordingInfo =
            serde_json::from_str(&bare_recording(r#","state":"archived""#)).unwrap();
        assert_eq!(read.state, RecordingState::Unknown);
        assert!(!read.state.is_active());
    }

    #[test]
    fn the_recordings_answers_and_the_missing_recording_round_trip() {
        let recording: RecordingInfo = serde_json::from_str(&format!(
            r#"{{"id":"1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9","recorded":{{"At":"2026-03-14T23:11:37"}},"origin":null,"parts":[{{"take":"sha256:{hash}","original_name":"260314_0099.wav","duration_ms":3726000,"stored":"flac","stored_bytes":1400000000,"format":{{"channels":2,"sample_rate":96000,"bits_per_sample":24}}}}],"duration_ms":3726000,"continuation_missing":false}}"#,
            hash = "ab".repeat(32)
        ))
        .unwrap();
        for response in [
            LibraryResponse::Recordings {
                recordings: vec![recording.clone()],
            },
            LibraryResponse::Recording {
                recording: recording.clone(),
            },
            LibraryResponse::Takes { takes: vec![] },
        ] {
            let wire = serde_json::to_string(&response).unwrap();
            let back: LibraryResponse = serde_json::from_str(&wire).unwrap();
            assert_eq!(serde_json::to_string(&back).unwrap(), wire);
        }
        let wire = serde_json::to_string(&LibraryResponse::Takes { takes: vec![] }).unwrap();
        assert_eq!(wire, r#"{"type":"Takes","data":{"takes":[]}}"#);

        let error = ProtocolError::RecordingNotFound { id: recording.id };
        assert_eq!(
            error.to_string(),
            "recording not found: 1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9"
        );
        let wire = serde_json::to_string(&LibraryResponse::Error(error)).unwrap();
        match serde_json::from_str::<LibraryResponse>(&wire).unwrap() {
            LibraryResponse::Error(ProtocolError::RecordingNotFound { id: back }) => {
                assert_eq!(back, recording.id)
            }
            other => panic!("expected RecordingNotFound, got {other:?}"),
        }
    }

    #[test]
    fn beat_grid_info_gives_the_grid_with_the_same_anchor_tempo_and_bar() {
        let info = BeatGridInfo::new(250, Bpm::from_u32(120).unwrap(), 4);
        let grid = info.grid().expect("a grid");
        assert_eq!(grid.first_beat_ms(), 250);
        assert_eq!(grid.bpm(), info.bpm);
        assert_eq!(grid.beats_per_bar().get(), 4);
        assert_eq!(grid.beat_ms(2), 1_250);
    }

    #[test]
    fn a_grid_of_zero_beats_per_bar_is_no_grid() {
        let info = BeatGridInfo::new(0, Bpm::from_u32(120).unwrap(), 0);
        assert_eq!(info.grid(), None);
    }

    fn grid_at(first_beat_ms: i32) -> BeatGridInfo {
        BeatGridInfo::new(first_beat_ms, Bpm::from_u32(120).unwrap(), 4)
    }

    #[test]
    fn the_wire_word_of_an_author_is_the_word_it_serialises_to() {
        for by in [GridBy::User, GridBy::Rekordbox, GridBy::Other] {
            assert_eq!(
                serde_json::to_string(&by).unwrap(),
                format!("\"{}\"", by.as_str())
            );
        }
    }

    #[test]
    fn a_playlist_version_displays_as_its_digest() {
        let version = PlaylistVersion::of(b"a\nb\n");
        assert_eq!(version.to_string(), version.as_str());
        assert_eq!(version.to_string().len(), 64);
    }

    #[test]
    fn a_grid_is_by_the_origin_of_its_source() {
        assert_eq!(GridBy::of(&user_fact_source("1")), GridBy::User);
        assert_eq!(GridBy::of(&rekordbox_source("1")), GridBy::Rekordbox);
        assert_eq!(
            GridBy::of(&FactSource::new("mdma", "1", "Unknown")),
            GridBy::Other
        );
        assert_eq!(
            serde_json::to_string(&GridBy::Rekordbox).unwrap(),
            "\"rekordbox\""
        );
    }

    #[test]
    fn grids_compare_by_lattice_and_none_matches_only_none() {
        let a = grid_at(10);
        let with_method = BeatGridInfo {
            method: Some(GridMethod::RekordboxXml),
            ..a
        };
        assert!(same_lattice(Some(&a), Some(&with_method)));
        assert!(same_lattice(None, None));
        assert!(!same_lattice(Some(&a), None));
        assert!(!same_lattice(Some(&a), Some(&grid_at(11))));
    }

    #[test]
    fn set_user_grid_travels_with_a_negative_anchor_and_its_refusals_decode() {
        let request = LibraryRequest::SetUserGrid {
            hash: ContentHash::new("sha256:aa"),
            grid: Some(grid_at(-5)),
            expect: Some(grid_at(0)),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains(r#""first_beat_ms":-5"#), "{json}");
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(&json).unwrap(),
            LibraryRequest::SetUserGrid { grid: Some(g), expect: Some(e), .. }
                if g.first_beat_ms == -5 && e.first_beat_ms == 0
        ));
        // A revert states no grid; `expect` may be left out.
        let revert: LibraryRequest =
            serde_json::from_str(r#"{"type":"SetUserGrid","hash":"sha256:aa","grid":null}"#)
                .unwrap();
        assert!(matches!(
            revert,
            LibraryRequest::SetUserGrid {
                grid: None,
                expect: None,
                ..
            }
        ));
        for error in [
            ProtocolError::GridChanged(Box::new(ShownNow {
                shown: Some(grid_at(7)),
                by: Some(GridBy::User),
                cues: vec![],
                cue_owner: Some(CueOwner::Imported),
                sections: Default::default(),
            })),
            ProtocolError::NoGrid,
        ] {
            let json = serde_json::to_string(&LibraryResponse::Error(error)).unwrap();
            assert!(matches!(
                serde_json::from_str::<LibraryResponse>(&json).unwrap(),
                LibraryResponse::Error(ProtocolError::GridChanged(_) | ProtocolError::NoGrid)
            ));
        }
    }

    /// #305: the refusals of a stale write carry what shows now in one boxed `ShownNow`, and
    /// the wire is as it was with the fields inline (the sections now with their kinds): each
    /// written so and read back.
    #[test]
    fn the_refusals_of_a_stale_write_keep_their_wire_form() {
        let cue = CueInfo {
            position_ms: 1_100,
            kind: music_facts::CueKind::Hot,
            label: Some("Drop".into()),
            index: Some(0),
        };
        let grid = Some(BeatGridInfo::new(100, Bpm::from_u32(120).unwrap(), 4));
        let starts: Sections =
            serde_json::from_str(r#"[{"beat":272,"kind":"drop"},{"beat":336,"kind":"main"}]"#)
                .unwrap();
        let now = |by, cue_owner, sections: &Sections| {
            Box::new(ShownNow {
                shown: grid,
                by: Some(by),
                cues: vec![cue.clone()],
                cue_owner: Some(cue_owner),
                sections: Some(sections.clone()),
            })
        };
        let grid_json = r#"{"first_beat_ms":100,"bpm":12000,"beats_per_bar":4}"#;
        let cue_json = r#"[{"position_ms":1100,"kind":"Hot","label":"Drop","index":0}]"#;
        let wire = |kind: &str, by: &str, owner: &str| {
            format!(
                r#"{{"type":"Error","data":{{"{kind}":{{"shown":{grid_json},"by":"{by}","cues":{cue_json},"cue_owner":{{"by":"{owner}"}},"sections":[{{"beat":272,"kind":"drop"}},{{"beat":336,"kind":"main"}}]}}}}}}"#
            )
        };
        for (error, json) in [
            (
                ProtocolError::GridChanged(now(GridBy::User, CueOwner::Imported, &starts)),
                wire("GridChanged", "user", "imported"),
            ),
            (
                ProtocolError::CueChanged(now(
                    GridBy::Rekordbox,
                    CueOwner::Yours { adopted: None },
                    &starts,
                )),
                wire("CueChanged", "rekordbox", "user"),
            ),
            (
                ProtocolError::SectionsChanged(now(GridBy::User, CueOwner::Imported, &starts)),
                wire("SectionsChanged", "user", "imported"),
            ),
            (
                ProtocolError::GridChanged(Box::default()),
                r#"{"type":"Error","data":{"GridChanged":{"shown":null,"by":null,"cues":[]}}}"#
                    .to_owned(),
            ),
            (
                ProtocolError::CueChanged(Box::default()),
                r#"{"type":"Error","data":{"CueChanged":{"shown":null,"by":null,"cues":[]}}}"#
                    .to_owned(),
            ),
        ] {
            let written = serde_json::to_string(&LibraryResponse::Error(error.clone())).unwrap();
            assert_eq!(written, json);
            let read: LibraryResponse = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&read).unwrap(), json);
        }
        // A library that predates the starts and the owner: they read as none.
        let old = r#"{"type":"Error","data":{"GridChanged":{"shown":null,"by":"user","cues":[]}}}"#;
        assert!(matches!(
            serde_json::from_str::<LibraryResponse>(old).unwrap(),
            LibraryResponse::Error(ProtocolError::GridChanged(now))
                if now.sections.is_none() && now.cue_owner.is_none() && now.by == Some(GridBy::User)
        ));
    }

    /// #305: a push of a phrase's end travels with the grid and the starts the client shows,
    /// and its refusals decode; an older client's undo, without `sections`, still reads.
    #[test]
    fn edit_sections_travels_and_its_refusals_decode() {
        // The sections the client shows travel with their kinds, so a kind changed under the
        // edit is seen too.
        let starts: Option<Sections> = Some(
            serde_json::from_str(r#"[{"beat":272,"kind":"drop"},{"beat":336,"kind":"main"}]"#)
                .unwrap(),
        );
        let request = |edit| LibraryRequest::EditSections {
            hash: ContentHash::new("sha256:aa"),
            edit,
            expect: None,
            sections: starts.clone(),
        };
        let bars = |n| std::num::NonZeroI32::new(n).unwrap();
        for (edit, wire) in [
            (
                SectionEdit::Place {
                    position_ms: 125_538,
                    kind: SectionKind::Drop,
                },
                r#"{"place":{"position_ms":125538,"kind":"drop"}}"#,
            ),
            (
                SectionEdit::Remove {
                    position_ms: 125_538,
                },
                r#"{"remove":{"position_ms":125538}}"#,
            ),
            (
                SectionEdit::Tail {
                    position_ms: 88_600,
                    bars: bars(-4),
                },
                r#"{"tail":{"position_ms":88600,"bars":-4}}"#,
            ),
        ] {
            let json = serde_json::to_string(&request(edit)).unwrap();
            assert_eq!(
                json,
                format!(
                    r#"{{"type":"EditSections","hash":"sha256:aa","edit":{wire},"expect":null,"sections":[{{"beat":272,"kind":"drop"}},{{"beat":336,"kind":"main"}}]}}"#
                )
            );
            assert!(matches!(
                serde_json::from_str::<LibraryRequest>(&json).unwrap(),
                LibraryRequest::EditSections { edit: back, sections, .. } if back == edit && sections == starts
            ));
        }
        // No sections shown is an empty list; a list of bare beats is no longer one.
        let none = r#"{"type":"EditSections","hash":"sha256:aa","edit":{"remove":{"position_ms":0}},"sections":[]}"#;
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(none).unwrap(),
            LibraryRequest::EditSections { sections: None, .. }
        ));
        for bad in [
            r#"{"type":"EditSections","hash":"sha256:aa","edit":{"remove":{"position_ms":0}},"sections":[272]}"#,
            r#"{"type":"EditSections","hash":"sha256:aa","edit":{"tail":{"position_ms":0,"bars":0}}}"#,
            r#"{"type":"EditSections","hash":"sha256:aa","edit":{"place":{"position_ms":0}}}"#,
            r#"{"type":"EditSections","hash":"sha256:aa","edit":{"place":{"position_ms":0,"kind":"verse"}}}"#,
        ] {
            assert!(
                serde_json::from_str::<LibraryRequest>(bad).is_err(),
                "{bad}"
            );
        }
        let decoded = |error: ProtocolError| {
            let json = serde_json::to_string(&LibraryResponse::Error(error)).unwrap();
            serde_json::from_str::<LibraryResponse>(&json).unwrap()
        };
        for (error, wire) in [
            (ProtocolError::WouldCross, r#""WouldCross""#),
            (ProtocolError::NoNextStart, r#""NoNextStart""#),
            (ProtocolError::NoPhrase, r#""NoPhrase""#),
            (ProtocolError::NoLength, r#""NoLength""#),
            (ProtocolError::NoGrid, r#""NoGrid""#),
        ] {
            let json = serde_json::to_string(&LibraryResponse::Error(error.clone())).unwrap();
            assert_eq!(json, format!(r#"{{"type":"Error","data":{wire}}}"#));
            assert_eq!(
                serde_json::to_string(&decoded(error)).unwrap(),
                json,
                "{wire}"
            );
        }
        // A reply carries the sections with their kinds; one from a library that predates them
        // has none.
        let sections: Sections =
            serde_json::from_str(r#"[{"beat":272,"kind":"drop"},{"beat":336,"kind":"drop"}]"#)
                .unwrap();
        let reply = LibraryResponse::UserGridSet {
            shown: None,
            by: None,
            cues: vec![],
            cue_owner: None,
            sections: Some(sections.clone()),
        };
        let json = serde_json::to_string(&reply).unwrap();
        assert_eq!(
            json,
            r#"{"type":"UserGridSet","data":{"shown":null,"by":null,"cues":[],"sections":[{"beat":272,"kind":"drop"},{"beat":336,"kind":"drop"}]}}"#
        );
        let old = r#"{"type":"UserGridSet","data":{"shown":null,"by":null}}"#;
        assert!(matches!(
            serde_json::from_str::<LibraryResponse>(old).unwrap(),
            LibraryResponse::UserGridSet { sections: None, .. }
        ));
    }

    #[test]
    fn step_user_grid_travels_and_its_refusals_decode() {
        let json = serde_json::to_string(&LibraryRequest::StepUserGrid {
            hash: ContentHash::new("sha256:aa"),
            step: GridStep::Undo,
            expect: None,
            seen: vec![CueInfo {
                position_ms: 1_100,
                kind: music_facts::CueKind::Memory,
                label: None,
                index: None,
            }],
            sections: None,
        })
        .unwrap();
        assert!(json.contains(r#""step":"undo""#), "{json}");
        assert!(json.contains(r#""sections":[]"#), "{json}");
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(&json).unwrap(),
            LibraryRequest::StepUserGrid {
                step: GridStep::Undo,
                expect: None,
                seen,
                ..
            } if seen.len() == 1
        ));
        // A client from before `seen` sends none: it says it shows no cues.
        let old = r#"{"type":"StepUserGrid","hash":"sha256:aa","step":"undo"}"#;
        assert!(
            matches!(
                serde_json::from_str::<LibraryRequest>(old),
                Ok(LibraryRequest::StepUserGrid { seen, sections, .. })
                    if seen.is_empty() && sections.is_none()
            ),
            "{old}"
        );
        let decoded = |error: ProtocolError| {
            let json = serde_json::to_string(&LibraryResponse::Error(error)).unwrap();
            serde_json::from_str::<LibraryResponse>(&json).unwrap()
        };
        assert!(matches!(
            decoded(ProtocolError::NothingToUndo),
            LibraryResponse::Error(ProtocolError::NothingToUndo)
        ));
        assert!(matches!(
            decoded(ProtocolError::NothingToRedo),
            LibraryResponse::Error(ProtocolError::NothingToRedo)
        ));
    }

    #[test]
    fn edit_user_cue_travels_and_its_refusal_decodes() {
        let cue = CueInfo {
            position_ms: 1_000,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
        };
        let json = serde_json::to_string(&LibraryRequest::EditUserCue {
            hash: ContentHash::new("sha256:aa"),
            edit: CueEdit::Hot(HotSlot::new(2).unwrap()),
            position_ms: 1_500,
            seen: vec![cue.clone()],
        })
        .unwrap();
        assert!(json.contains(r#""edit":{"hot":2}"#), "{json}");
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(&json).unwrap(),
            LibraryRequest::EditUserCue { edit: CueEdit::Hot(slot), position_ms: 1_500, seen, .. }
                if slot.get() == 2 && seen == vec![cue.clone()]
        ));
        // A slot past H is refused when the request is read.
        assert!(serde_json::from_str::<LibraryRequest>(
            r#"{"type":"EditUserCue","hash":"sha256:aa","edit":{"hot":8},"position_ms":0}"#
        )
        .is_err());
        // `seen` may be left out: no cue shown.
        let bare = r#"{"type":"EditUserCue","hash":"sha256:aa","edit":"memory","position_ms":0}"#;
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(bare).unwrap(),
            LibraryRequest::EditUserCue { edit: CueEdit::Memory, seen, .. } if seen.is_empty()
        ));
        // A delete names its target; the wire words are "beat", "memory" and {"hot": slot}.
        let delete = |target: &str| {
            serde_json::from_str::<CueEdit>(&format!(r#"{{"delete":{target}}}"#)).unwrap()
        };
        assert_eq!(delete(r#""beat""#), CueEdit::Delete(DeleteTarget::OnBeat));
        assert_eq!(delete(r#""memory""#), CueEdit::Delete(DeleteTarget::Memory));
        assert_eq!(
            delete(r#"{"hot":3}"#),
            CueEdit::Delete(DeleteTarget::Hot(HotSlot::new(3).unwrap()))
        );
        assert_eq!(
            serde_json::to_string(&CueEdit::Delete(DeleteTarget::OnBeat)).unwrap(),
            r#"{"delete":"beat"}"#
        );
        assert_eq!(DeleteTarget::default(), DeleteTarget::OnBeat);
        // A loop (#250) names its end, and its slot when it is a hot loop; the point cues keep
        // their wire words, so an older library refuses a loop rather than save a point.
        let hot_loop = CueEdit::Loop {
            slot: Some(HotSlot::new(1).unwrap()),
            to_ms: 9_000,
        };
        let json = serde_json::to_string(&hot_loop).unwrap();
        assert_eq!(json, r#"{"loop":{"slot":1,"to_ms":9000}}"#);
        assert_eq!(serde_json::from_str::<CueEdit>(&json).unwrap(), hot_loop);
        let memory_loop = CueEdit::Loop {
            slot: None,
            to_ms: 9_000,
        };
        assert_eq!(
            serde_json::to_string(&memory_loop).unwrap(),
            r#"{"loop":{"to_ms":9000}}"#
        );
        assert_eq!(
            serde_json::from_str::<CueEdit>(r#"{"loop":{"to_ms":9000}}"#).unwrap(),
            memory_loop
        );
        assert!(serde_json::from_str::<CueEdit>(r#"{"loop":{"slot":8,"to_ms":1}}"#).is_err());
        assert!(serde_json::from_str::<CueEdit>(r#"{"delete":{"hot":8}}"#).is_err());
        assert!(serde_json::from_str::<CueEdit>(r#""delete""#).is_err());
        let json = serde_json::to_string(&LibraryResponse::Error(ProtocolError::CueChanged(
            Box::new(ShownNow {
                shown: Some(grid_at(7)),
                by: Some(GridBy::User),
                cues: vec![cue],
                cue_owner: None,
                sections: Default::default(),
            }),
        )))
        .unwrap();
        assert!(matches!(
            serde_json::from_str::<LibraryResponse>(&json).unwrap(),
            LibraryResponse::Error(ProtocolError::CueChanged(now)) if now.cues.len() == 1
        ));
    }

    #[test]
    fn no_cue_here_decodes() {
        let json =
            serde_json::to_string(&LibraryResponse::Error(ProtocolError::NoCueHere)).unwrap();
        assert!(matches!(
            serde_json::from_str::<LibraryResponse>(&json).unwrap(),
            LibraryResponse::Error(ProtocolError::NoCueHere)
        ));
    }

    #[test]
    fn empty_loop_decodes_and_says_why() {
        let json =
            serde_json::to_string(&LibraryResponse::Error(ProtocolError::EmptyLoop)).unwrap();
        assert!(matches!(
            serde_json::from_str::<LibraryResponse>(&json).unwrap(),
            LibraryResponse::Error(ProtocolError::EmptyLoop)
        ));
        assert_eq!(
            ProtocolError::EmptyLoop.to_string(),
            "a loop needs at least one beat"
        );
    }

    /// ADR-059 §3: an edit's answer carries the cues as they show; one from a library that
    /// predates the field reads with none.
    /// #250 C4: the contract's three shapes of `cue_owner`, and nothing else reads as one.
    #[test]
    fn whose_the_cues_are_reads_and_writes_the_contracts_three_shapes() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-28T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let adopted = CueOwner::Yours {
            adopted: Some(CuesAdoption {
                from: CueOrigin::Rekordbox,
                at,
            }),
        };
        for (owner, wire) in [
            (CueOwner::Imported, serde_json::json!({"by": "imported"})),
            (
                CueOwner::Yours { adopted: None },
                serde_json::json!({"by": "user"}),
            ),
            (
                adopted,
                // The contract (docs/design/250-c4-adopt-cues.md): `at_ms` is Unix epoch ms, UTC.
                serde_json::json!({"by": "user", "from": "rekordbox", "at_ms": 1_798_452_000_000_i64}),
            ),
        ] {
            assert_eq!(serde_json::to_value(owner).unwrap(), wire);
            assert_eq!(serde_json::from_value::<CueOwner>(wire).unwrap(), owner);
        }
        for bad in [
            serde_json::json!({"by": "user", "from": "rekordbox"}),
            serde_json::json!({"by": "imported", "from": "rekordbox", "at_ms": 1_798_452_000_000_i64}),
            serde_json::json!({"by": "user", "from": "rekordbox", "at": "2026-12-28T10:00:00Z"}),
            serde_json::json!({"by": "someone"}),
        ] {
            assert!(
                serde_json::from_value::<CueOwner>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_grid_edits_answer_carries_the_cues_and_reads_without_them() {
        let cue = CueInfo {
            position_ms: 1_234,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
        };
        let set = LibraryResponse::UserGridSet {
            shown: Some(grid_at(7)),
            by: Some(GridBy::User),
            cues: vec![cue.clone()],
            cue_owner: Some(CueOwner::Yours { adopted: None }),
            sections: Default::default(),
        };
        let json = serde_json::to_string(&set).unwrap();
        let LibraryResponse::UserGridSet { cues, .. } = serde_json::from_str(&json).unwrap() else {
            panic!("{json}");
        };
        assert_eq!(cues, vec![cue]);
        let old = r#"{"type":"UserGridSet","data":{"shown":null,"by":null}}"#;
        assert!(matches!(
            serde_json::from_str::<LibraryResponse>(old).unwrap(),
            LibraryResponse::UserGridSet { cues, .. } if cues.is_empty()
        ));
    }

    #[test]
    fn beat_grid_info_method_is_absent_on_the_wire_when_none_and_round_trips() {
        let mut info = BeatGridInfo::new(250, Bpm::from_u32(120).unwrap(), 4);
        let json = serde_json::to_string(&info).unwrap();
        // The exact bytes of the IPC grid (the fact payload has the same).
        assert_eq!(
            json,
            r#"{"first_beat_ms":250,"bpm":12000,"beats_per_bar":4}"#
        );
        let old: BeatGridInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(old.method, None);
        info.method = Some(GridMethod::RekordboxXml);
        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains(r#""method":"rekordbox_xml""#), "{json}");
        assert_eq!(serde_json::from_str::<BeatGridInfo>(&json).unwrap(), info);
    }

    fn invalid_message(result: Result<LibraryRequest, ProtocolError>) -> String {
        match result {
            Err(ProtocolError::InvalidRequest { message }) => message,
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }

    #[test]
    fn playlist_hashes_skip_comments_and_blanks_and_take_first_token() {
        let content = "# a comment\n\nsha256:aaa  Artist - Title\n   \n  bbb\t# trailing\n#sha256:ccc\nsha256:aaa\n";
        let hashes: Vec<&str> = playlist_hashes(content).collect();
        assert_eq!(hashes, vec!["sha256:aaa", "bbb", "sha256:aaa"]);
    }

    #[test]
    fn playlist_entries_response_roundtrips_json() {
        let full = CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", "ab".repeat(32))))
            .unwrap();
        let entries = vec![
            PlaylistEntry::Track { hash: full },
            PlaylistEntry::Unresolved {
                error: EntryError::Unknown {
                    hash: ContentHash::new("dead"),
                },
            },
            PlaylistEntry::Unresolved {
                error: EntryError::Ambiguous {
                    hash: ContentHash::new("9f"),
                    candidates: vec![
                        ContentHash::new("sha256:9f1"),
                        ContentHash::new("sha256:9f2"),
                    ],
                },
            },
            PlaylistEntry::Unresolved {
                error: EntryError::NotCanonical {
                    hash: ContentHash::new("9fb4"),
                    found: ContentHash::new("9fb4105e"),
                },
            },
        ];
        let json =
            serde_json::to_string(&LibraryResponse::PlaylistEntries(entries.clone())).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryResponse::PlaylistEntries(back) => assert_eq!(back, entries),
            other => panic!("expected PlaylistEntries, got {other:?}"),
        }
        assert!(json.contains(r#""status":"Track""#), "{json}");
    }

    #[test]
    fn resolve_tracks_travels_as_plain_json_and_its_answer_roundtrips() {
        let request = LibraryRequest::ResolveTracks {
            hashes: vec![ContentHash::new("sha256:aa"), ContentHash::new("bb")],
        };
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"type": "ResolveTracks", "hashes": ["sha256:aa", "bb"]})
        );
        match serde_json::from_value::<LibraryRequest>(wire).unwrap() {
            LibraryRequest::ResolveTracks { hashes } => assert_eq!(
                hashes,
                vec![ContentHash::new("sha256:aa"), ContentHash::new("bb")]
            ),
            other => panic!("expected ResolveTracks, got {other:?}"),
        }

        let full = CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", "ab".repeat(32))))
            .unwrap();
        let entries = vec![
            PlaylistEntry::Track { hash: full },
            PlaylistEntry::Unresolved {
                error: EntryError::Unknown {
                    hash: ContentHash::new("bb"),
                },
            },
        ];
        match roundtrip(&LibraryResponse::TracksResolved(entries.clone())) {
            LibraryResponse::TracksResolved(back) => assert_eq!(back, entries),
            other => panic!("expected TracksResolved, got {other:?}"),
        }
    }

    fn roundtrip<T>(value: &T) -> T
    where
        T: Serialize + serde::de::DeserializeOwned,
    {
        serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
    }

    fn snapshot() -> PlaylistSnapshot {
        PlaylistSnapshot {
            version: PlaylistVersion::of(b"x\n"),
            entries: vec![PlaylistEntry::Unresolved {
                error: EntryError::Unknown {
                    hash: ContentHash::new("dead"),
                },
            }],
        }
    }

    fn all_ops() -> Vec<EditOp> {
        vec![
            EditOp::Insert {
                at: 2,
                hashes: vec![ContentHash::new("9fb4105e")],
                duplicates: Duplicates::Skip,
            },
            EditOp::Insert {
                at: 0,
                hashes: vec![],
                duplicates: Duplicates::Keep,
            },
            EditOp::Remove { at: 1 },
            EditOp::Move { from: 0, to: 3 },
        ]
    }

    #[test]
    fn is_entry_line_rejects_blank_and_comment_lines() {
        assert!(is_entry_line("sha256:aaa  Artist - Title"));
        assert!(is_entry_line("  aaa\r"));
        assert!(!is_entry_line(""));
        assert!(!is_entry_line("  \t\r"));
        assert!(!is_entry_line("  # comment"));
        assert_eq!(entry_token("  aaa  # why"), Some("aaa"));
        assert_eq!(entry_token("# aaa"), None);
    }

    #[test]
    fn playlist_version_is_the_hex_sha256_of_the_bytes() {
        assert_eq!(
            PlaylistVersion::of(b"").as_str(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_ne!(PlaylistVersion::of(b"a"), PlaylistVersion::of(b"a\n"));
        assert_eq!(
            serde_json::to_string(&PlaylistVersion::of(b"")).unwrap(),
            "\"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\""
        );
    }

    #[test]
    fn hash_not_canonical_error_roundtrips_and_names_both_hashes() {
        let error = ProtocolError::HashNotCanonical {
            hash: "9f".to_string(),
            found: "9fb4105e".to_string(),
        };
        let back: ProtocolError = roundtrip(&error);
        assert!(matches!(
            &back,
            ProtocolError::HashNotCanonical { hash, found } if hash == "9f" && found == "9fb4105e"
        ));
        assert_eq!(
            error.to_string(),
            "library holds only a non-full hash 9fb4105e for 9f"
        );
    }

    #[test]
    fn edit_ops_roundtrip_json() {
        let ops = all_ops();
        assert_eq!(roundtrip(&ops), ops);
        let json = serde_json::to_string(&ops[2]).unwrap();
        assert_eq!(json, r#"{"op":"Remove","at":1}"#);
    }

    #[test]
    fn snapshot_and_edit_requests_roundtrip_json() {
        let name = PlaylistName::new("friday").unwrap();
        let version = PlaylistVersion::of(b"abc");
        let requests = [
            LibraryRequest::PlaylistSnapshot { name: name.clone() },
            LibraryRequest::PlaylistEdit {
                name: name.clone(),
                version: version.clone(),
                ops: all_ops(),
            },
            LibraryRequest::PlaylistRevert {
                name: name.clone(),
                version: version.clone(),
                content: StoredPlaylist::new("# a\r\n9fb4  # unknown track"),
            },
            LibraryRequest::PlaylistDelete { name, version },
        ];
        for request in requests {
            let json = serde_json::to_string(&request).unwrap();
            let back = parse_request(json.as_bytes()).unwrap();
            assert_eq!(serde_json::to_string(&back).unwrap(), json);
        }
    }

    #[test]
    fn edit_responses_roundtrip_json() {
        let applied = EditOutcome::Applied {
            snapshot: snapshot(),
            skipped: vec![Skipped {
                hash: ContentHash::new("sha256:aaa"),
                existing_at: 4,
            }],
            previous: Some(StoredPlaylist::new("aaa\n# c\n")),
        };
        let unchanged = EditOutcome::Applied {
            snapshot: snapshot(),
            skipped: Vec::new(),
            previous: None,
        };
        let conflict = EditOutcome::Conflict {
            current: snapshot(),
        };
        for outcome in [applied, unchanged, conflict] {
            match roundtrip(&LibraryResponse::PlaylistEdited(outcome.clone())) {
                LibraryResponse::PlaylistEdited(back) => assert_eq!(back, outcome),
                other => panic!("expected PlaylistEdited, got {other:?}"),
            }
        }
        match roundtrip(&LibraryResponse::PlaylistSnapshot(snapshot())) {
            LibraryResponse::PlaylistSnapshot(back) => assert_eq!(back, snapshot()),
            other => panic!("expected PlaylistSnapshot, got {other:?}"),
        }
        assert!(matches!(
            roundtrip(&LibraryResponse::PlaylistDeleted),
            LibraryResponse::PlaylistDeleted
        ));
        match roundtrip(&LibraryResponse::PlaylistDeleteConflict {
            current: snapshot(),
        }) {
            LibraryResponse::PlaylistDeleteConflict { current } => {
                assert_eq!(current, snapshot())
            }
            other => panic!("expected PlaylistDeleteConflict, got {other:?}"),
        }
    }

    #[test]
    fn invalid_edit_error_roundtrips_and_names_the_op() {
        let error = ProtocolError::InvalidEdit {
            op: 2,
            reason: "position 9 is out of range".to_string(),
        };
        let back: ProtocolError = roundtrip(&error);
        assert_eq!(back.to_string(), error.to_string());
        assert_eq!(
            error.to_string(),
            "invalid edit (op 2): position 9 is out of range"
        );
    }

    fn bin_id(s: &str) -> BinId {
        s.parse().unwrap()
    }

    #[test]
    fn bin_id_parses_and_displays_round_trip() {
        let id = bin_id("friday-set_2.1763470000123");
        assert_eq!(id.name().as_str(), "friday-set_2");
        assert_eq!(id.binned_at_ms(), 1_763_470_000_123);
        assert_eq!(
            id.binned_at(),
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_763_470_000_123)
        );
        assert_eq!(id.to_string(), "friday-set_2.1763470000123");
        assert_eq!(bin_id(&id.to_string()), id);
    }

    #[rstest::rstest]
    #[case::no_dot("friday")]
    #[case::empty("")]
    #[case::empty_name(".123")]
    #[case::empty_ms("friday.")]
    #[case::bad_name("fri day.123")]
    #[case::non_numeric_ms("friday.abc")]
    #[case::signed_ms("friday.+123")]
    #[case::negative_ms("friday.-1")]
    #[case::overflowing_ms("friday.99999999999999999999999")]
    #[case::out_of_range_ms("friday.18446744073709551615")]
    #[case::leading_zero("friday.042")]
    #[case::extra_dots("friday.1.2")]
    #[case::dotted_name("a.b.123")]
    fn bin_id_rejects(#[case] input: &str) {
        assert!(input.parse::<BinId>().is_err(), "{input:?} was accepted");
    }

    #[test]
    fn bin_id_serializes_as_a_string_and_rejects_bad_strings() {
        let id = bin_id("friday.42");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"friday.42\"");
        assert_eq!(roundtrip(&id), id);
        assert!(serde_json::from_str::<BinId>("\"friday\"").is_err());
    }

    #[test]
    fn bin_requests_roundtrip_json() {
        let name = PlaylistName::new("friday").unwrap();
        let id = bin_id("friday.42");
        let requests = [
            LibraryRequest::PlaylistBin {
                name: name.clone(),
                version: PlaylistVersion::of(b"abc"),
            },
            LibraryRequest::PlaylistRestore {
                id: id.clone(),
                as_name: None,
            },
            LibraryRequest::PlaylistRestore {
                id: id.clone(),
                as_name: Some(name),
            },
            LibraryRequest::BinList,
            LibraryRequest::BinPurge { id },
            LibraryRequest::BinEmpty,
        ];
        for request in requests {
            let json = serde_json::to_string(&request).unwrap();
            let back = parse_request(json.as_bytes()).unwrap();
            assert_eq!(serde_json::to_string(&back).unwrap(), json);
        }
    }

    #[test]
    fn restore_request_names_its_field_as() {
        let request = LibraryRequest::PlaylistRestore {
            id: bin_id("friday.42"),
            as_name: Some(PlaylistName::new("saturday").unwrap()),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r#"{"type":"PlaylistRestore","id":"friday.42","as":"saturday"}"#
        );
        let without = parse_request(br#"{"type":"PlaylistRestore","id":"friday.42"}"#).unwrap();
        assert!(matches!(
            without,
            LibraryRequest::PlaylistRestore { as_name: None, .. }
        ));
    }

    #[test]
    fn bin_responses_roundtrip_json() {
        let id = bin_id("friday.42");
        match roundtrip(&LibraryResponse::PlaylistBinned { id: id.clone() }) {
            LibraryResponse::PlaylistBinned { id: back } => assert_eq!(back, id),
            other => panic!("expected PlaylistBinned, got {other:?}"),
        }
        let entry = BinEntry {
            id: id.clone(),
            entry_count: 7,
        };
        match roundtrip(&LibraryResponse::BinEntries(vec![entry.clone()])) {
            LibraryResponse::BinEntries(back) => assert_eq!(back, vec![entry]),
            other => panic!("expected BinEntries, got {other:?}"),
        }
        let name = PlaylistName::new("friday").unwrap();
        match roundtrip(&LibraryResponse::PlaylistRestored { name: name.clone() }) {
            LibraryResponse::PlaylistRestored { name: back } => assert_eq!(back, name),
            other => panic!("expected PlaylistRestored, got {other:?}"),
        }
    }

    #[test]
    fn bin_entry_not_found_error_roundtrips_and_names_the_id() {
        let error = ProtocolError::BinEntryNotFound {
            id: "friday.42".to_string(),
        };
        let back: ProtocolError = roundtrip(&error);
        assert_eq!(back.to_string(), "bin entry not found: friday.42");
    }

    #[test]
    fn bin_id_new_takes_a_time_and_refuses_one_out_of_range() {
        let name = PlaylistName::new("friday").unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_763_470_000_123);
        let id = BinId::new(name.clone(), at).unwrap();
        assert_eq!(id.to_string(), "friday.1763470000123");
        assert_eq!(id.binned_at(), at);

        let beyond = std::time::UNIX_EPOCH + std::time::Duration::from_millis(u64::MAX);
        assert!(BinId::new(name.clone(), beyond).is_err());
        let before = std::time::UNIX_EPOCH - std::time::Duration::from_millis(1);
        assert!(BinId::new(name, before).is_err());
    }

    mod bin_id_properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn parse_of_display_is_the_id(
                name in "[A-Za-z0-9_-]{1,24}",
                ms in 0..=i64::MAX as u64,
            ) {
                let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
                let id = BinId::new(PlaylistName::new(&name).unwrap(), at).unwrap();
                prop_assert_eq!(id.binned_at_ms(), ms);
                prop_assert_eq!(id.to_string().parse::<BinId>().unwrap(), id);
            }
        }
    }

    #[test]
    fn parse_request_accepts_a_known_request() {
        let req = parse_request(br#"{"type":"Ping"}"#);
        assert!(matches!(req, Ok(LibraryRequest::Ping)), "{req:?}");
    }

    #[test]
    fn parse_request_rejects_an_unknown_request_type() {
        let result = parse_request(br#"{"type":"NoSuch"}"#);
        assert!(invalid_message(result).contains("unknown variant"));
    }

    #[test]
    fn parse_request_rejects_non_json() {
        assert!(!invalid_message(parse_request(b"not json")).is_empty());
    }

    #[test]
    fn parse_request_rejects_a_known_variant_failing_newtype_validation() {
        let result = parse_request(br#"{"type":"IngestFile","path":"../x","source":null}"#);
        assert!(!invalid_message(result).is_empty());
    }

    #[test]
    fn invalid_request_roundtrips_and_displays() {
        let err = ProtocolError::InvalidRequest {
            message: "unknown variant `X`".into(),
        };
        let json = serde_json::to_string(&err).unwrap();
        let back: ProtocolError = serde_json::from_str(&json).unwrap();
        match &back {
            ProtocolError::InvalidRequest { message } => {
                assert_eq!(message, "unknown variant `X`");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(back.to_string(), "invalid request: unknown variant `X`");
    }

    fn progress() -> IdentityBackfillProgress {
        IdentityBackfillProgress {
            scope: IdentityBackfillScope::ALL,
            total: 5,
            done: 3,
            failed: 1,
            skipped: 1,
            last_error: Some("boom".into()),
        }
    }

    /// The scope's fields stay flat in the request, so the pre-scope request and
    /// the pre-duration progress still decode, and ours is the same shape.
    #[test]
    fn identity_backfill_scope_keeps_the_old_wire_shape() {
        let old = parse_request(br#"{"type":"IdentityBackfill","include_pcm":true}"#).unwrap();
        match old {
            LibraryRequest::IdentityBackfill(scope) => assert_eq!(
                scope,
                IdentityBackfillScope {
                    include_pcm: true,
                    include_duration: false,
                    include_spectrum: false
                }
            ),
            other => panic!("unexpected request: {other:?}"),
        }
        let json =
            serde_json::to_value(LibraryRequest::IdentityBackfill(IdentityBackfillScope::ALL))
                .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type":"IdentityBackfill","include_pcm":true,"include_duration":true,"include_spectrum":true})
        );

        // A client that predates the spectrum asks for none, and an old node's progress says none.
        let before_spectrum = parse_request(
            br#"{"type":"IdentityBackfill","include_pcm":false,"include_duration":true}"#,
        )
        .unwrap();
        assert!(matches!(
            before_spectrum,
            LibraryRequest::IdentityBackfill(IdentityBackfillScope {
                include_duration: true,
                include_spectrum: false,
                ..
            })
        ));

        let old_progress: IdentityBackfillProgress = serde_json::from_str(
            r#"{"include_pcm":true,"total":1,"done":0,"failed":0,"skipped":0,"last_error":null}"#,
        )
        .unwrap();
        assert!(old_progress.scope.include_pcm && !old_progress.scope.include_duration);
    }

    #[test]
    fn identity_backfill_scope_displays_what_it_computes() {
        assert_eq!(IdentityBackfillScope::default().to_string(), "AudioHash");
        assert_eq!(
            IdentityBackfillScope::ALL.to_string(),
            "AudioHash + PcmHash + DurationMs + Spectrum"
        );
        let spectrum_only = IdentityBackfillScope {
            include_spectrum: true,
            ..Default::default()
        };
        assert_eq!(spectrum_only.to_string(), "AudioHash + Spectrum");
    }

    #[test]
    fn a_refusal_for_lack_of_space_names_what_is_needed_and_what_is_free() {
        let refusal = ProtocolError::InsufficientSpace {
            needed: storage_primitives::ByteSize::from_gb(5),
            free: storage_primitives::ByteSize::from_gb(3),
        };
        let json = serde_json::to_string(&LibraryResponse::Error(refusal.clone())).unwrap();
        match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
            LibraryResponse::Error(back) => {
                assert!(matches!(back, ProtocolError::InsufficientSpace { .. }));
                assert_eq!(back.to_string(), refusal.to_string());
            }
            other => panic!("unexpected {other:?}"),
        }
        let text = refusal.to_string();
        assert!(text.contains("not enough free disk space"), "{text}");
    }

    #[test]
    fn identity_backfill_status_roundtrips_and_is_tagged_by_state() {
        for status in [
            IdentityBackfillStatus::Idle,
            IdentityBackfillStatus::Running(progress()),
            IdentityBackfillStatus::Done(progress()),
            IdentityBackfillStatus::Cancelled(progress()),
            IdentityBackfillStatus::Failed(progress()),
        ] {
            let json =
                serde_json::to_string(&LibraryResponse::IdentityBackfillStatus(status.clone()))
                    .unwrap();
            match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
                LibraryResponse::IdentityBackfillStatus(back) => assert_eq!(back, status),
                other => panic!("unexpected {other:?}"),
            }
        }
        let json = serde_json::to_value(IdentityBackfillStatus::Running(progress())).unwrap();
        assert_eq!(json["state"], "running");
        assert_eq!(json["total"], 5);
    }

    #[test]
    fn a_state_of_a_newer_node_decodes_as_unknown() {
        let status: IdentityBackfillStatus = serde_json::from_str(
            r#"{"state":"paused","include_pcm":false,"total":1,"done":0,"failed":0,"skipped":0,"last_error":null}"#,
        )
        .unwrap();
        assert_eq!(status, IdentityBackfillStatus::Unknown);
        let mut json = serde_json::to_value(LibraryResponse::IdentityBackfillStatus(
            IdentityBackfillStatus::Running(progress()),
        ))
        .unwrap();
        json["data"]["state"] = "paused".into();
        assert!(matches!(
            serde_json::from_value::<LibraryResponse>(json).unwrap(),
            LibraryResponse::IdentityBackfillStatus(IdentityBackfillStatus::Unknown)
        ));
    }

    #[test]
    fn identity_backfill_start_roundtrips() {
        for start in [
            IdentityBackfillStart::Started(progress()),
            IdentityBackfillStart::AlreadyRunning(progress()),
        ] {
            let json =
                serde_json::to_string(&LibraryResponse::IdentityBackfillStarted(start.clone()))
                    .unwrap();
            match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
                LibraryResponse::IdentityBackfillStarted(back) => assert_eq!(back, start),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn prioritise_identity_roundtrips() {
        let json = r#"{"type":"PrioritiseIdentity","hash":"sha256:abc"}"#;
        match parse_request(json.as_bytes()).unwrap() {
            LibraryRequest::PrioritiseIdentity { hash } => assert_eq!(hash.as_str(), "sha256:abc"),
            other => panic!("unexpected {other:?}"),
        }
        for answer in [
            IdentityPriority::Queued,
            IdentityPriority::AlreadyQueued,
            IdentityPriority::AlreadyComplete,
        ] {
            let json =
                serde_json::to_string(&LibraryResponse::IdentityPrioritised(answer)).unwrap();
            match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
                LibraryResponse::IdentityPrioritised(back) => assert_eq!(back, answer),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    fn dedup_group(disposition: DedupDisposition) -> DedupGroup {
        let member = |h: &str| DedupMember {
            hash: ContentHash::new(h),
            title: Some("Espansione".into()),
            album: None,
            added: Some("2026-09-01T00:00:00+00:00".into()),
            item_id: Some("p387309426".into()),
            deleted: false,
            artist: None,
            format: None,
            audio: Default::default(),
            usage: None,
            preselected: false,
        };
        DedupGroup {
            members: vec![member("sha256:a"), member("sha256:b")],
            winner: ContentHash::new("sha256:a"),
            disposition,
        }
    }

    /// The scan answer the console's duplicates page is built from: the console's view model
    /// test (projects/mdma-console/src/api/duplicates.rs) reads the same file, so the protocol
    /// shape and the page cannot drift apart unseen.
    /// The merge request, its answers and its refusals, shared with the console's route tests
    /// (projects/mdma-console/src/api/duplicates.rs) and, through its view, the page's.
    const DEDUP_MERGE_FIXTURE: &str = include_str!("../tests/fixtures/dedup_merge.json");

    fn merge_fixture() -> serde_json::Value {
        serde_json::from_str(DEDUP_MERGE_FIXTURE).unwrap()
    }

    #[test]
    fn the_dedup_merge_fixture_round_trips_exactly() {
        let fixture = merge_fixture();
        let request: LibraryRequest = serde_json::from_value(fixture["request"].clone()).unwrap();
        assert!(matches!(&request, LibraryRequest::DedupMerge { losers, .. } if losers.len() == 1));
        assert_eq!(serde_json::to_value(&request).unwrap(), fixture["request"]);
        for key in ["merged", "failed", "applied"] {
            let response: LibraryResponse = serde_json::from_value(fixture[key].clone()).unwrap();
            assert_eq!(
                serde_json::to_value(&response).unwrap(),
                fixture[key],
                "{key}"
            );
        }
        let refusals: Vec<MergeRefusal> = fixture["refused"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| match serde_json::from_value(v.clone()).unwrap() {
                LibraryResponse::Error(ProtocolError::MergeRefused(r)) => r,
                other => panic!("expected a merge refusal, got {other:?}"),
            })
            .collect();
        let h = |c: &str| format!("sha256:{}", c.repeat(64));
        assert_eq!(
            refusals,
            vec![
                MergeRefusal::NoLosers,
                MergeRefusal::IntoItself { hash: h("1") },
                MergeRefusal::NoDuplicates { hash: h("1") },
                MergeRefusal::NotADuplicate {
                    loser: h("3"),
                    winner: h("1")
                },
                MergeRefusal::Other {
                    kind: "different_masters".into(),
                    message: "the copies come from different masters".into()
                },
            ]
        );
        for (refusal, wire) in refusals.iter().zip(fixture["refused"].as_array().unwrap()) {
            let written = LibraryResponse::Error(refusal.clone().into());
            assert_eq!(&serde_json::to_value(&written).unwrap(), wire);
        }
    }

    /// A client that predates typed merge refusals reads one as the `Internal` error it always
    /// got, with the same kind of sentence: the answer never fails to decode (ADR-053 ordering).
    #[test]
    fn an_older_client_reads_a_merge_refusal_as_an_internal_error_with_its_sentence() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum OldProtocolError {
            TrackNotFound { hash: String },
            Internal { message: String },
        }
        #[derive(Deserialize)]
        #[serde(tag = "type", content = "data")]
        enum OldResponse {
            Error(OldProtocolError),
        }
        let refusal = MergeRefusal::NotADuplicate {
            loser: "sha256:b".into(),
            winner: "sha256:a".into(),
        };
        let json = serde_json::to_string(&LibraryResponse::Error(refusal.into())).unwrap();
        let OldResponse::Error(OldProtocolError::Internal { message }) =
            serde_json::from_str(&json).unwrap()
        else {
            panic!("an old client reads an Internal error");
        };
        assert_eq!(message, "sha256:b is not a duplicate of sha256:a");
    }

    #[test]
    fn a_plain_internal_error_is_still_internal_and_other_errors_are_unchanged() {
        let internal: ProtocolError =
            serde_json::from_value(serde_json::json!({"Internal": {"message": "acid down"}}))
                .unwrap();
        assert!(matches!(internal, ProtocolError::Internal { message } if message == "acid down"));
        let purged = ProtocolError::TrackPurged { hash: "a".into() };
        assert_eq!(
            serde_json::to_value(&purged).unwrap(),
            serde_json::json!({"TrackPurged": {"hash": "a"}})
        );
        assert!(serde_json::from_value::<ProtocolError>(serde_json::json!({"Nope": {}})).is_err());
    }

    #[test]
    fn a_merge_refusal_tells_bad_requests_from_conflicts() {
        assert!(MergeRefusal::NoLosers.is_bad_request());
        assert!(MergeRefusal::IntoItself { hash: "a".into() }.is_bad_request());
        assert!(!MergeRefusal::NoDuplicates { hash: "a".into() }.is_bad_request());
        let other = MergeRefusal::Other {
            kind: "x".into(),
            message: "m".into(),
        };
        assert!(!other.is_bad_request());
        assert_eq!(other.kind(), "x");
        // `kind()` is the serialized tag, for every variant.
        let h = || "a".to_owned();
        for r in [
            MergeRefusal::NoLosers,
            MergeRefusal::IntoItself { hash: h() },
            MergeRefusal::NoDuplicates { hash: h() },
            MergeRefusal::NotADuplicate {
                loser: h(),
                winner: h(),
            },
            other.clone(),
        ] {
            assert_eq!(serde_json::to_value(&r).unwrap()["kind"], r.kind(), "{r:?}");
        }
    }

    const DEDUP_SCAN_FIXTURE: &str = include_str!("../tests/fixtures/dedup_scan.json");

    #[test]
    fn the_dedup_scan_fixture_round_trips_exactly() {
        let report: DedupScanReport = serde_json::from_str(DEDUP_SCAN_FIXTURE).unwrap();
        let written = serde_json::to_value(&report).unwrap();
        let mut fixture: serde_json::Value = serde_json::from_str(DEDUP_SCAN_FIXTURE).unwrap();
        // One member is written the way an older node does: without `preselected`. It is
        // written back with the field, as false.
        let absent = &mut fixture["groups"][0]["members"][1];
        assert!(absent.get("preselected").is_none());
        assert!(!report.groups[0].members[1].preselected);
        absent["preselected"] = false.into();
        assert_eq!(written, fixture);
        // A group that needs confirmation starts every copy with an ItemId as kept.
        let kept: Vec<bool> = report.groups[3]
            .members
            .iter()
            .map(|m| m.preselected)
            .collect();
        assert_eq!(kept, [true, true, false]);
        // It carries what the page shows: usage, the file's format and measured properties.
        let member = &report.groups[0].members[1];
        assert_eq!(
            member.usage,
            Some(DedupUsage {
                plays: 7,
                marks: vec![Mark::Default, "banger".parse().unwrap()],
                playlists: 2,
            })
        );
        assert_eq!(
            member.format,
            Some(FileFormat::Known(music_facts::MusicFormat::Flac))
        );
        assert_eq!(member.audio.bitrate, Some(Bitrate::new(905)));
    }

    /// A format or a confirmation reason a newer node knows is read by its name, never a
    /// failed answer (ADR-053); the known ones are on the wire as they always were.
    #[test]
    fn formats_and_reasons_from_a_newer_node_are_read_by_name() {
        let format: FileFormat = serde_json::from_value(serde_json::json!("Opus")).unwrap();
        assert_eq!(format, FileFormat::Other("Opus".into()));
        assert_eq!(format.to_string(), "Opus");
        let flac: FileFormat = serde_json::from_value(serde_json::json!("Flac")).unwrap();
        assert_eq!(flac, FileFormat::Known(music_facts::MusicFormat::Flac));
        assert_eq!(flac.to_string(), "FLAC");
        assert_eq!(
            serde_json::to_value(&flac).unwrap(),
            serde_json::json!("Flac")
        );

        let reason: OpenConfirmationReason =
            serde_json::from_value(serde_json::json!("different_masters")).unwrap();
        assert_eq!(reason.describe(), "different masters");
        let known: OpenConfirmationReason =
            serde_json::from_value(serde_json::json!("soft_deleted")).unwrap();
        assert_eq!(known, ConfirmationReason::SoftDeleted);
        assert_eq!(known.describe(), "a copy is deleted");
        assert_eq!(
            serde_json::to_value(&known).unwrap(),
            serde_json::json!("soft_deleted")
        );
    }

    /// A node that predates the usage and file fields answers without them: they read as
    /// unknown, never as zero plays.
    #[test]
    fn a_dedup_member_from_an_older_node_reads_as_unknown_usage() {
        let old = serde_json::json!({
            "hash": "sha256:a", "title": "T", "album": null, "added": null,
            "item_id": null, "deleted": false
        });
        let member: DedupMember = serde_json::from_value(old).unwrap();
        assert_eq!(member.usage, None);
        assert_eq!(member.artist, None);
        assert_eq!(member.format, None);
        assert_eq!(member.audio, AudioProperties::default());
        assert!(!member.preselected);
    }

    #[test]
    fn dedup_responses_roundtrip() {
        let report = DedupScanReport {
            groups: vec![
                dedup_group(DedupDisposition::Automatic),
                dedup_group(DedupDisposition::NeedsConfirmation {
                    reasons: vec![ConfirmationReason::DifferentItemIds.into()],
                }),
            ],
            applied: Some(DedupApplyReport {
                merged: 1,
                blobs_archived: 1,
                errors: vec!["boom".into()],
                finished: 2,
            }),
            unfinished: vec![UnfinishedMerge {
                loser: ContentHash::new("sha256:b"),
                winner: Some(ContentHash::new("sha256:a")),
                leftovers: vec![LeftoverFact {
                    value: MusicValue::Format(music_facts::MusicFormat::Flac).into(),
                    source: FactSource::new("mdma-library", "0.1.0", "FilesystemScan"),
                }],
            }],
        };
        let json = serde_json::to_string(&LibraryResponse::DedupScan(report.clone())).unwrap();
        match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
            LibraryResponse::DedupScan(back) => assert_eq!(back, report),
            other => panic!("unexpected {other:?}"),
        }
        let applied = DedupApplyReport::default();
        let json = serde_json::to_string(&LibraryResponse::DedupMerged(applied.clone())).unwrap();
        match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
            LibraryResponse::DedupMerged(back) => assert_eq!(back, applied),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn an_apply_report_from_before_the_archive_still_decodes() {
        let old = r#"{"merged":2,"blobs_removed":3,"errors":["boom"]}"#;
        let report: DedupApplyReport = serde_json::from_str(old).unwrap();
        assert_eq!(
            report,
            DedupApplyReport {
                merged: 2,
                blobs_archived: 3,
                errors: vec!["boom".into()],
                finished: 0,
            }
        );
        let old_scan = r#"{"groups":[],"applied":null}"#;
        let scan: DedupScanReport = serde_json::from_str(old_scan).unwrap();
        assert!(scan.unfinished.is_empty());
    }

    #[test]
    fn dedup_requests_roundtrip() {
        let json = serde_json::to_string(&LibraryRequest::DedupScan { apply: true }).unwrap();
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(&json).unwrap(),
            LibraryRequest::DedupScan { apply: true }
        ));
        let req = LibraryRequest::DedupMerge {
            winner: ContentHash::new("sha256:a"),
            losers: vec![ContentHash::new("sha256:b")],
        };
        let json = serde_json::to_string(&req).unwrap();
        match serde_json::from_str::<LibraryRequest>(&json).unwrap() {
            LibraryRequest::DedupMerge { winner, losers } => {
                assert_eq!(winner.as_str(), "sha256:a");
                assert_eq!(losers.len(), 1);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn archive_messages_roundtrip() {
        for req in [
            LibraryRequest::ArchiveList,
            LibraryRequest::ArchiveEmpty { up_to: None },
            LibraryRequest::ArchiveEmpty {
                up_to: Some("2026-09-01T00:00:00.123456789+00:00".into()),
            },
        ] {
            let json = serde_json::to_string(&req).unwrap();
            let back = serde_json::from_str::<LibraryRequest>(&json).unwrap();
            assert_eq!(format!("{back:?}"), format!("{req:?}"));
        }
        let listing = ArchiveListing {
            entries: vec![ArchiveEntry {
                path: "blobs/ab/abcd.flac".into(),
                hash: "abcd".into(),
                size_bytes: 12,
                archived_at: Some("2026-09-01T00:00:00+00:00".into()),
            }],
            total_bytes: 12,
        };
        let json =
            serde_json::to_string(&LibraryResponse::ArchiveListing(listing.clone())).unwrap();
        match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
            LibraryResponse::ArchiveListing(back) => assert_eq!(back, listing),
            other => panic!("unexpected {other:?}"),
        }
        let emptied = ArchiveEmptyReport {
            files_deleted: 2,
            bytes_freed: 24,
            errors: vec!["boom".into()],
        };
        let json =
            serde_json::to_string(&LibraryResponse::ArchiveEmptied(emptied.clone())).unwrap();
        match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
            LibraryResponse::ArchiveEmptied(back) => assert_eq!(back, emptied),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// The requests of the last released library, from before the cover sweep, as its serde
    /// reads them.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "type")]
    #[allow(dead_code)]
    enum PreSweepLibraryRequest {
        ArchiveList,
        ArchiveEmpty {
            #[serde(default)]
            up_to: Option<String>,
        },
    }

    #[test]
    fn cover_sweep_is_a_request_of_its_own_that_an_old_library_rejects() {
        let wire = r#"{"type":"CoverSweep","apply":false}"#;
        let parsed = parse_request(wire.as_bytes()).unwrap();
        assert!(matches!(
            parsed,
            LibraryRequest::CoverSweep { apply: false }
        ));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), wire);
        let error = serde_json::from_str::<PreSweepLibraryRequest>(wire).unwrap_err();
        assert!(
            error.to_string().contains("unknown variant `CoverSweep`"),
            "{error}"
        );
        // What that library does read is unchanged.
        for old in [r#"{"type":"ArchiveList"}"#, r#"{"type":"ArchiveEmpty"}"#] {
            serde_json::from_str::<PreSweepLibraryRequest>(old).unwrap();
            parse_request(old.as_bytes()).unwrap();
        }
    }

    #[test]
    fn a_cover_sweep_report_roundtrips() {
        let swept = CoverSweepReport {
            applied: true,
            outcome: CoverSweepOutcome::Swept(CoverSweepCounts {
                referenced: 3,
                in_grace: 1,
                archived: 2,
                archived_bytes: 40,
                would_archive: 0,
                would_archive_bytes: 0,
                returned: 1,
                failed: vec!["boom".into()],
                missing_recording_covers: vec![format!("sha256:{}", "cd".repeat(32))
                    .parse()
                    .unwrap()],
                recordings_layer_absent: true,
            }),
        };
        let refused = CoverSweepReport {
            applied: false,
            outcome: CoverSweepOutcome::Refused {
                reason: "no".into(),
            },
        };
        for report in [swept, refused] {
            let json = serde_json::to_string(&LibraryResponse::CoverSweep(report.clone())).unwrap();
            match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
                LibraryResponse::CoverSweep(back) => assert_eq!(back, report),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn dedup_group_knows_its_losers_and_disposition() {
        let g = dedup_group(DedupDisposition::Automatic);
        assert!(g.is_automatic());
        let losers: Vec<_> = g.losers().map(|m| m.hash.as_str()).collect();
        assert_eq!(losers, vec!["sha256:b"]);
        assert!(!dedup_group(DedupDisposition::NeedsConfirmation {
            reasons: vec![ConfirmationReason::SoftDeleted.into()]
        })
        .is_automatic());
    }

    #[rstest]
    #[case("track.flac")]
    #[case("subdir/track.flac")]
    #[case("a/b/c/track.flac")]
    #[case("Paramnésie I..flac")] // regression: adjacent dots in stem, not a .. component
    #[case("foo..flac")] // regression: simpler form of same
    #[case("a..b/c..d")] // multiple double-dots in filenames, no actual .. component
    fn inbox_path_valid(#[case] path: &str) {
        assert!(InboxPath::new(path).is_ok());
    }

    #[test]
    fn inbox_path_rejects_empty() {
        assert!(matches!(InboxPath::new(""), Err(InboxPathError::Empty)));
    }

    #[test]
    fn inbox_path_rejects_absolute() {
        assert!(matches!(
            InboxPath::new("/etc/passwd"),
            Err(InboxPathError::AbsolutePath)
        ));
    }

    #[rstest]
    #[case("../../../etc/passwd")]
    #[case("foo/../bar")]
    #[case("..")]
    fn inbox_path_rejects_traversal(#[case] path: &str) {
        assert!(matches!(
            InboxPath::new(path),
            Err(InboxPathError::PathTraversal)
        ));
    }

    #[test]
    fn inbox_path_accepts_a_nested_subpath() {
        assert_eq!(InboxPath::new("a/b/c.flac").unwrap().as_str(), "a/b/c.flac");
    }

    #[test]
    fn inbox_path_allows_max_depth_folders_and_no_more() {
        let folders = |n: usize| format!("{}c.flac", "d/".repeat(n));
        assert!(InboxPath::new(&folders(InboxPath::MAX_DEPTH)).is_ok());
        assert!(matches!(
            InboxPath::new(&folders(InboxPath::MAX_DEPTH + 1)),
            Err(InboxPathError::TooDeep)
        ));
    }

    #[rstest]
    #[case("a//b")]
    #[case("a/")]
    fn inbox_path_rejects_empty_components(#[case] path: &str) {
        assert!(matches!(
            InboxPath::new(path),
            Err(InboxPathError::EmptyComponent)
        ));
    }

    #[rstest]
    #[case(".hidden/x")]
    #[case("a/.hidden")]
    #[case("a/._x.flac")]
    #[case("./a")]
    #[case(".DS_Store")]
    fn inbox_path_rejects_hidden_components(#[case] path: &str) {
        assert!(matches!(
            InboxPath::new(path),
            Err(InboxPathError::HiddenComponent)
        ));
    }

    #[test]
    fn inbox_path_rejects_null() {
        assert!(matches!(
            InboxPath::new("foo\0bar"),
            Err(InboxPathError::NullByte)
        ));
    }

    #[test]
    fn inbox_path_serde_roundtrip() {
        let path = InboxPath::new("track.flac").unwrap();
        let json = serde_json::to_string(&path).unwrap();
        assert_eq!(json, "\"track.flac\"");

        let parsed: InboxPath = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.as_str(), "track.flac");
    }

    #[test]
    fn inbox_path_serde_rejects_invalid() {
        // Malicious JSON should fail deserialization
        let result: Result<InboxPath, _> = serde_json::from_str("\"../../../etc/passwd\"");
        assert!(result.is_err());
    }

    #[rstest]
    #[case("techno-set")]
    #[case("My_Playlist_2")]
    #[case("a")]
    fn playlist_name_valid(#[case] name: &str) {
        assert!(PlaylistName::new(name).is_ok());
    }

    #[test]
    fn playlist_name_rejects_empty() {
        assert!(matches!(
            PlaylistName::new(""),
            Err(PlaylistNameError::Empty)
        ));
    }

    #[rstest]
    #[case("foo/bar")]
    #[case("foo bar")]
    #[case("../etc")]
    #[case("name.plist")]
    fn playlist_name_rejects_invalid_chars(#[case] name: &str) {
        assert!(PlaylistName::new(name).is_err());
    }

    #[test]
    fn playlist_name_serde_roundtrip() {
        let name = PlaylistName::new("my-set").unwrap();
        let json = serde_json::to_string(&name).unwrap();
        assert_eq!(json, "\"my-set\"");
        let parsed: PlaylistName = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.as_str(), "my-set");
    }

    #[test]
    fn playlist_name_serde_rejects_invalid() {
        let result: Result<PlaylistName, _> = serde_json::from_str("\"../../../etc\"");
        assert!(result.is_err());
    }

    #[test]
    fn write_fact_request_roundtrip() {
        use music_facts::{Bpm, MusicValue};
        let hash = ContentHash::new("sha256:abc");
        let fact = MusicValue::Bpm(Bpm::from_u32(128).unwrap());
        let req = LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: fact.clone().into(),
            source: None,
            layer: LayerName::Library,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(
            !json.contains("source"),
            "absent source is not sent: {json}"
        );
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        if let LibraryRequest::WriteFact {
            hash: h,
            fact: f,
            source,
            ..
        } = decoded
        {
            assert_eq!(h.as_str(), hash.as_str());
            assert_eq!(f, OpenMusicValue::from(fact));
            assert_eq!(source, None);
        } else {
            panic!("unexpected variant");
        }
    }

    #[test]
    fn write_fact_source_wire_format_is_pinned() {
        let req = LibraryRequest::WriteFact {
            hash: ContentHash::new("sha256:abc"),
            fact: MusicValue::ItemId("p1".to_string()).into(),
            source: Some(FactSource::new("mdma-bandcamp", "0.4.0", "Bandcamp")),
            layer: LayerName::Library,
        };
        let value = serde_json::to_value(&req).unwrap();
        assert_eq!(
            value["source"],
            serde_json::json!({"tool":"mdma-bandcamp","version":"0.4.0","origin":{"type":"Bandcamp"}})
        );
        let decoded: LibraryRequest = serde_json::from_value(value).unwrap();
        assert!(matches!(
            decoded,
            LibraryRequest::WriteFact {
                source: Some(s),
                ..
            } if s == FactSource::new("mdma-bandcamp", "0.4.0", "Bandcamp")
        ));
    }

    /// The JSON of a WriteFact as an old client sends it, no `source` key.
    fn old_write_fact_json() -> String {
        let req = LibraryRequest::WriteFact {
            hash: ContentHash::new("sha256:abc"),
            fact: MusicValue::ItemId("p1".to_string()).into(),
            source: None,
            layer: LayerName::Library,
        };
        serde_json::to_string(&req).unwrap()
    }

    /// An old client names no layer: the owned library, and the owned library is
    /// not written, so its requests are unchanged on the wire.
    #[test]
    fn write_fact_without_layer_key_is_the_owned_library() {
        // A WriteFact line as v0.44.0 sent it, written out, not built by this
        // build's serializer.
        let v0_44_0 = r#"{"type":"WriteFact","hash":"sha256:abc","fact":{"t":"ItemId","v":"p1"},"source":{"tool":"mdma-bandcamp","version":"0.44.0","origin":{"type":"Bandcamp"}}}"#;
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(v0_44_0).unwrap(),
            LibraryRequest::WriteFact {
                layer: LayerName::Library,
                ..
            }
        ));
        // And this build writes the owned layer in the same bytes, so an old
        // node still reads what a new client sends.
        let owned: LibraryRequest = serde_json::from_str(v0_44_0).unwrap();
        assert_eq!(serde_json::to_string(&owned).unwrap(), v0_44_0);
    }

    #[test]
    fn named_layer_roundtrips_on_every_request_that_carries_one() {
        let hash = ContentHash::new("sha256:abc");
        let requests = [
            LibraryRequest::WriteFact {
                hash: hash.clone(),
                fact: MusicValue::ItemId("p1".to_string()).into(),
                source: None,
                layer: LayerName::Recordings,
            },
            LibraryRequest::RetractFact {
                hash: hash.clone(),
                fact: MusicValue::ItemId("p1".to_string()).into(),
                source: None,
                layer: LayerName::Recordings,
            },
            LibraryRequest::GetFacts {
                hash,
                layer: LayerName::Recordings,
            },
        ];
        for request in requests {
            let json = serde_json::to_string(&request).unwrap();
            assert!(json.contains(r#""layer":"recordings""#), "{json}");
            let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&decoded).unwrap(), json);
        }
    }

    /// A layer this build does not know is an error, never the owned library.
    #[test]
    fn unknown_layer_on_a_write_is_an_error() {
        let json = with_keys(&old_write_fact_json(), r#""layer":"mixes""#);
        assert!(serde_json::from_str::<LibraryRequest>(&json).is_err());
    }

    #[test]
    fn get_facts_without_layer_is_the_owned_library() {
        let json = r#"{"type":"GetFacts","hash":"sha256:abc"}"#;
        assert!(matches!(
            serde_json::from_str::<LibraryRequest>(json).unwrap(),
            LibraryRequest::GetFacts {
                layer: LayerName::Library,
                ..
            }
        ));
    }

    /// Splice extra top-level keys (a JSON fragment such as `"source":{...}`) into a
    /// WriteFact's JSON object.
    fn with_keys(json: &str, fragment: &str) -> String {
        let body = json.strip_suffix('}').expect("a JSON object");
        format!("{body},{fragment}}}")
    }

    /// An old client's WriteFact has no `source` key and decodes to None.
    #[test]
    fn write_fact_without_source_key_decodes_to_none() {
        let json = old_write_fact_json();
        assert!(!json.contains("source"), "{json}");
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            LibraryRequest::WriteFact { source: None, .. }
        ));
    }

    /// A key a newer client adds is ignored, not rejected.
    #[test]
    fn write_fact_with_unknown_key_still_decodes() {
        let json = with_keys(&old_write_fact_json(), r#""future_field":1"#);
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            LibraryRequest::WriteFact { source: None, .. }
        ));
    }

    #[test]
    fn user_fact_source_is_mdma_user() {
        let source = user_fact_source("1.2.3");
        assert_eq!(source.tool, USER_TOOL);
        assert_eq!(source.origin.kind, USER_ORIGIN);
        assert_eq!(source.version, "1.2.3");
    }

    #[test]
    fn rekordbox_is_its_own_source_under_the_user_tool() {
        let source = rekordbox_source("1.2.3");
        assert_eq!(source.tool, USER_TOOL);
        assert_eq!(source.origin.kind, REKORDBOX_ORIGIN);
        assert!(!source.same_source(&user_fact_source("1.2.3")));
    }

    #[test]
    fn every_source_that_writes_energy_is_listed() {
        let sources = energy_sources("9");
        assert_eq!(sources.len(), 2);
        assert!(sources[0].same_source(&user_fact_source("0")));
        assert!(sources[1].same_source(&rekordbox_source("0")));
    }

    fn named(s: &str) -> Mark {
        Mark::Named(MarkName::parse(s).unwrap())
    }

    #[test]
    fn recent_plays_wire_format_is_pinned() {
        let first = serde_json::to_string(&LibraryRequest::RecentPlays {
            limit: 50,
            before: None,
        })
        .unwrap();
        assert_eq!(first, r#"{"type":"RecentPlays","limit":50}"#);
        let next = serde_json::to_string(&LibraryRequest::RecentPlays {
            limit: 50,
            before: Some(PlayCursor {
                at_ms: UnixMillis::new(1_700_000_000_123),
                hash: ContentHash::new("sha256:aa"),
            }),
        })
        .unwrap();
        assert_eq!(
            next,
            r#"{"type":"RecentPlays","limit":50,"before":{"at_ms":1700000000123,"hash":"sha256:aa"}}"#
        );
        assert!(matches!(
            parse_request(first.as_bytes()),
            Ok(LibraryRequest::RecentPlays {
                limit: 50,
                before: None
            })
        ));
        let page = LibraryResponse::RecentPlays(vec![RecentPlay {
            hash: ContentHash::new("sha256:aa"),
            at_ms: UnixMillis::new(7),
        }]);
        assert_eq!(
            serde_json::to_string(&page).unwrap(),
            r#"{"type":"RecentPlays","data":[{"hash":"sha256:aa","at_ms":7}]}"#
        );
    }

    #[test]
    fn list_marked_wire_format_is_pinned() {
        for (filter, expected) in [
            (MarkFilter::Any, r#"{"type":"ListMarked","filter":"Any"}"#),
            (
                MarkFilter::Only(Mark::Default),
                r#"{"type":"ListMarked","filter":{"Only":"Default"}}"#,
            ),
            (
                MarkFilter::Only(named("banger")),
                r#"{"type":"ListMarked","filter":{"Only":{"Named":"banger"}}}"#,
            ),
        ] {
            let json = serde_json::to_string(&LibraryRequest::ListMarked {
                filter: filter.clone(),
            })
            .unwrap();
            assert_eq!(json, expected);
            match serde_json::from_str::<LibraryRequest>(&json).unwrap() {
                LibraryRequest::ListMarked { filter: decoded } => assert_eq!(decoded, filter),
                other => panic!("unexpected variant {other:?}"),
            }
        }
    }

    #[test]
    fn list_marked_with_an_invalid_mark_name_is_an_invalid_request() {
        let err =
            parse_request(br#"{"type":"ListMarked","filter":{"Only":{"Named":""}}}"#).unwrap_err();
        assert!(
            matches!(err, ProtocolError::InvalidRequest { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn list_marked_with_the_default_name_spelled_out_is_an_invalid_request() {
        // serde does not map "liked" to Default; only the "Default" variant does.
        let err = parse_request(br#"{"type":"ListMarked","filter":{"Only":{"Named":"liked"}}}"#)
            .unwrap_err();
        assert!(
            matches!(err, ProtocolError::InvalidRequest { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn write_mark_wire_format_is_pinned() {
        for (mark, expected) in [
            (
                Mark::Default,
                r#"{"type":"WriteMark","hash":"sha256:abc","mark":"Default"}"#,
            ),
            (
                named("banger"),
                r#"{"type":"WriteMark","hash":"sha256:abc","mark":{"Named":"banger"}}"#,
            ),
        ] {
            let json = serde_json::to_string(&LibraryRequest::WriteMark {
                hash: ContentHash::new("sha256:abc"),
                mark: mark.clone(),
            })
            .unwrap();
            assert_eq!(json, expected);
            match parse_request(json.as_bytes()).unwrap() {
                LibraryRequest::WriteMark {
                    hash,
                    mark: decoded,
                } => {
                    assert_eq!(hash.as_str(), "sha256:abc");
                    assert_eq!(decoded, mark);
                }
                other => panic!("unexpected variant {other:?}"),
            }
        }
    }

    #[test]
    fn write_mark_with_an_invalid_mark_name_is_an_invalid_request() {
        let err = parse_request(br#"{"type":"WriteMark","hash":"sha256:abc","mark":{"Named":""}}"#)
            .unwrap_err();
        assert!(
            matches!(err, ProtocolError::InvalidRequest { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn mark_written_wire_format_is_pinned() {
        for (outcome, expected) in [
            (
                MarkWrite::Written,
                r#"{"type":"MarkWritten","data":"Written"}"#,
            ),
            (
                MarkWrite::AlreadyLive,
                r#"{"type":"MarkWritten","data":"AlreadyLive"}"#,
            ),
        ] {
            let json = serde_json::to_string(&LibraryResponse::MarkWritten(outcome)).unwrap();
            assert_eq!(json, expected);
            match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
                LibraryResponse::MarkWritten(decoded) => assert_eq!(decoded, outcome),
                other => panic!("unexpected variant {other:?}"),
            }
        }
    }

    #[test]
    fn unmark_track_wire_format_is_pinned() {
        for (mark, expected) in [
            (
                Mark::Default,
                r#"{"type":"UnmarkTrack","hash":"sha256:abc","mark":"Default"}"#,
            ),
            (
                named("banger"),
                r#"{"type":"UnmarkTrack","hash":"sha256:abc","mark":{"Named":"banger"}}"#,
            ),
        ] {
            let json = serde_json::to_string(&LibraryRequest::UnmarkTrack {
                hash: ContentHash::new("sha256:abc"),
                mark: mark.clone(),
            })
            .unwrap();
            assert_eq!(json, expected);
            match parse_request(json.as_bytes()).unwrap() {
                LibraryRequest::UnmarkTrack {
                    hash,
                    mark: decoded,
                } => {
                    assert_eq!(hash.as_str(), "sha256:abc");
                    assert_eq!(decoded, mark);
                }
                other => panic!("unexpected variant {other:?}"),
            }
        }
    }

    #[test]
    fn unmark_track_with_an_invalid_mark_name_is_an_invalid_request() {
        let err =
            parse_request(br#"{"type":"UnmarkTrack","hash":"sha256:abc","mark":{"Named":""}}"#)
                .unwrap_err();
        assert!(
            matches!(err, ProtocolError::InvalidRequest { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn track_unmarked_wire_format_is_pinned() {
        for (outcome, expected) in [
            (
                Unmark::Retracted {
                    count: NonZeroUsize::new(2).unwrap(),
                },
                r#"{"type":"TrackUnmarked","data":{"Retracted":{"count":2}}}"#,
            ),
            (
                Unmark::NotLive,
                r#"{"type":"TrackUnmarked","data":"NotLive"}"#,
            ),
        ] {
            let json = serde_json::to_string(&LibraryResponse::TrackUnmarked(outcome)).unwrap();
            assert_eq!(json, expected);
            match serde_json::from_str::<LibraryResponse>(&json).unwrap() {
                LibraryResponse::TrackUnmarked(decoded) => assert_eq!(decoded, outcome),
                other => panic!("unexpected variant {other:?}"),
            }
        }
    }

    #[test]
    fn track_unmarked_with_a_zero_count_fails_to_decode() {
        let json = r#"{"type":"TrackUnmarked","data":{"Retracted":{"count":0}}}"#;
        assert!(serde_json::from_str::<LibraryResponse>(json).is_err());
    }

    #[test]
    fn write_bookmark_wire_format_is_unchanged() {
        let json = serde_json::to_string(&LibraryRequest::WriteBookmark {
            hash: ContentHash::new("sha256:abc"),
            scope: Some("Friday".to_owned()),
        })
        .unwrap();
        assert_eq!(
            json,
            r#"{"type":"WriteBookmark","hash":"sha256:abc","scope":"Friday"}"#
        );
        assert_eq!(
            serde_json::to_string(&LibraryResponse::BookmarkWritten).unwrap(),
            r#"{"type":"BookmarkWritten"}"#
        );
    }

    #[test]
    fn fact_written_response_roundtrip() {
        let resp = LibraryResponse::FactWritten;
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, LibraryResponse::FactWritten));
    }

    #[test]
    fn retract_fact_request_roundtrip() {
        use music_facts::{Bpm, MusicValue};
        let hash = ContentHash::new("sha256:abc");
        let fact = MusicValue::Bpm(Bpm::from_u32(128).unwrap());
        let req = LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: fact.clone().into(),
            source: None,
            layer: LayerName::Library,
        };
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        if let LibraryRequest::RetractFact {
            hash: h, fact: f, ..
        } = decoded
        {
            assert_eq!(h.as_str(), hash.as_str());
            assert_eq!(f, OpenMusicValue::from(fact));
        } else {
            panic!("unexpected variant");
        }
    }

    #[test]
    fn fact_retracted_response_roundtrip() {
        let resp = LibraryResponse::FactRetracted;
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, LibraryResponse::FactRetracted));
    }

    #[test]
    fn retract_source_facts_request_roundtrip() {
        let req = LibraryRequest::RetractSourceFacts {
            item_id: "p123456".to_string(),
            source: FactSource::new("mdma-bandcamp", "0.4.0", "Bandcamp"),
            attributes: AttributeList::try_new(["Album", "Title"]).unwrap(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryRequest::RetractSourceFacts {
                item_id,
                source,
                attributes,
            } => {
                assert_eq!(item_id, "p123456");
                assert_eq!(
                    source,
                    FactSource::new("mdma-bandcamp", "0.4.0", "Bandcamp")
                );
                assert_eq!(
                    attributes,
                    AttributeList::try_new(["Album", "Title"]).unwrap()
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn attribute_list_refuses_empty_and_unknown_names() {
        assert_eq!(
            AttributeList::try_new(Vec::<String>::new()),
            Err(AttributeListError::Empty)
        );
        assert_eq!(
            AttributeList::try_new(["Albm"]),
            Err(AttributeListError::Unknown("Albm".to_string()))
        );
        assert!(serde_json::from_str::<AttributeList>("[]").is_err());
        assert!(serde_json::from_str::<AttributeList>(r#"["Albm"]"#).is_err());
        assert_eq!(
            serde_json::to_string(&AttributeList::try_new(["Album"]).unwrap()).unwrap(),
            r#"["Album"]"#
        );
    }

    #[test]
    fn attribute_list_keeps_the_canonical_spelling() {
        let list = AttributeList::try_new(["title", "BPM", "bpm"]).unwrap();
        assert_eq!(
            serde_json::to_string(&list).unwrap(),
            r#"["Title","BPM","BPM"]"#
        );
        assert!(list.contains(&MusicValue::Title(music_facts::Title::new("t"))));
    }

    #[test]
    fn service_status_without_unparseable_lines_decodes() {
        let status: ServiceStatus = serde_json::from_str(
            r#"{"version":"1","tracks_indexed":1,"facts_count":2,"inbox_queue_size":0,"uptime_seconds":3}"#,
        )
        .unwrap();
        assert_eq!(status.unparseable_lines, 0);
        assert_eq!(status.newer_kinds, 0);
    }

    #[test]
    fn retract_fact_source_is_optional_on_the_wire() {
        let req = LibraryRequest::RetractFact {
            hash: ContentHash::new("sha256:abc"),
            fact: MusicValue::ItemId("p1".to_string()).into(),
            source: None,
            layer: LayerName::Library,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(
            !json.contains("source"),
            "absent source is not sent: {json}"
        );
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            LibraryRequest::RetractFact { source: None, .. }
        ));
    }

    #[test]
    fn ingest_file_without_writer_or_facts_decodes_as_before() {
        let decoded =
            parse_request(br#"{"type":"IngestFile","path":"a.flac","source":null}"#).unwrap();
        match decoded {
            LibraryRequest::IngestFile {
                writer,
                facts,
                source,
                ..
            } => {
                assert!(writer.is_none() && source.is_none());
                assert!(facts.is_empty());
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    #[test]
    fn ingest_file_writer_and_facts_roundtrip() {
        let req = LibraryRequest::IngestFile {
            path: InboxPath::new("a.flac").unwrap(),
            source: None,
            writer: Some(FactSource::new("mdma-bandcamp", "0.4.0", "Bandcamp")),
            facts: vec![
                MusicValue::Source("bandcamp".to_string()).into(),
                MusicValue::ItemId("p1".to_string()).into(),
            ],
        };
        let value = serde_json::to_value(&req).unwrap();
        assert_eq!(
            value["writer"],
            serde_json::json!({"tool":"mdma-bandcamp","version":"0.4.0","origin":{"type":"Bandcamp"}})
        );
        let decoded: LibraryRequest = serde_json::from_value(value).unwrap();
        match decoded {
            LibraryRequest::IngestFile { writer, facts, .. } => {
                assert_eq!(
                    writer,
                    Some(FactSource::new("mdma-bandcamp", "0.4.0", "Bandcamp"))
                );
                assert_eq!(facts.len(), 2);
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    /// A WriteFact of a known value is the bytes it was when the field was a `MusicValue`
    /// (ADR-053 §2): pinned as a literal, not built by this build's serializer.
    #[test]
    fn write_fact_of_a_known_value_keeps_its_wire_bytes() {
        let req = LibraryRequest::WriteFact {
            hash: ContentHash::new("sha256:abc"),
            fact: MusicValue::ItemId("p1".to_string()).into(),
            source: None,
            layer: LayerName::Library,
        };
        assert_eq!(
            serde_json::to_string(&req).unwrap(),
            r#"{"type":"WriteFact","hash":"sha256:abc","fact":{"t":"ItemId","v":"p1"}}"#
        );
    }

    #[test]
    fn ingest_and_retract_and_leftover_known_values_keep_their_wire_bytes() {
        let retract = LibraryRequest::RetractFact {
            hash: ContentHash::new("sha256:abc"),
            fact: MusicValue::ItemId("p1".to_string()).into(),
            source: None,
            layer: LayerName::Library,
        };
        assert_eq!(
            serde_json::to_string(&retract).unwrap(),
            r#"{"type":"RetractFact","hash":"sha256:abc","fact":{"t":"ItemId","v":"p1"}}"#
        );
        let ingest = LibraryRequest::IngestFile {
            path: InboxPath::new("a.flac").unwrap(),
            source: None,
            writer: None,
            facts: vec![MusicValue::ItemId("p1".to_string()).into()],
        };
        assert_eq!(
            serde_json::to_value(&ingest).unwrap()["facts"],
            serde_json::json!([{"t":"ItemId","v":"p1"}])
        );
        let leftover = LeftoverFact {
            value: MusicValue::ItemId("p1".to_string()).into(),
            source: FactSource::new("mdma-bandcamp", "0.4.0", "Bandcamp"),
        };
        assert_eq!(
            serde_json::to_value(&leftover).unwrap()["value"],
            serde_json::json!({"t":"ItemId","v":"p1"})
        );
    }

    /// A fact kind this build does not know decodes, and is written back as it was read.
    #[test]
    fn an_unknown_fact_value_survives_decode_and_encode_on_every_field_that_carries_one() {
        let unknown = r#"{"t":"recordings.take","v":{"n":1,"tags":["a"]}}"#;
        let source = r#"{"tool":"t","version":"1","origin":{"type":"Import"}}"#;
        for json in [
            format!(
                r#"{{"type":"WriteFact","hash":"sha256:abc","fact":{unknown},"source":{source}}}"#
            ),
            format!(
                r#"{{"type":"RetractFact","hash":"sha256:abc","fact":{unknown},"source":{source}}}"#
            ),
            format!(
                r#"{{"type":"IngestFile","path":"a.flac","source":null,"writer":{source},"facts":[{unknown}]}}"#
            ),
        ] {
            let request = parse_request(json.as_bytes()).unwrap();
            assert_eq!(
                serde_json::to_value(&request).unwrap(),
                serde_json::from_str::<serde_json::Value>(&json).unwrap(),
                "{json}"
            );
        }
        let leftover: LeftoverFact =
            serde_json::from_str(&format!(r#"{{"value":{unknown},"source":{source}}}"#)).unwrap();
        assert!(matches!(
            music_facts::FactTag::of(&leftover.value),
            music_facts::FactTag::Service(_)
        ));
    }

    fn open(json: &str) -> OpenMusicValue {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn the_write_rule_admits_known_values_and_service_kinds() {
        assert!(admit_open_fact(&open(r#"{"t":"ItemId","v":"p1"}"#)).is_ok());
        assert!(admit_open_fact(&open(r#"{"t":"recordings.take","v":{"n":1}}"#)).is_ok());
        assert!(admit_open_fact(&open(
            r#"{"t":"Service","v":{"k":"recordings.parts","v":["sha256:aa"]}}"#
        ))
        .is_ok());
    }

    #[test]
    fn the_write_rule_refuses_an_undotted_unknown_kind_as_unknown_fact_kind() {
        let refused = admit_open_fact(&open(r#"{"t":"FileTag","v":1}"#));
        assert!(
            matches!(refused, Err(ProtocolError::UnknownFactKind { kind }) if kind == "FileTag")
        );
    }

    #[test]
    fn the_write_rule_refuses_malformed_kinds_as_invalid_input() {
        for json in [
            r#"{"t":"a.b.c.","v":1}"#,
            r#"{"t":"Service","v":{"k":"nodot","v":1}}"#,
            r#"{"t":"Service","v":1}"#,
        ] {
            assert!(
                matches!(
                    admit_open_fact(&open(json)),
                    Err(ProtocolError::InvalidFact { reason }) if reason.contains("malformed key")
                ),
                "{json}"
            );
        }
    }

    #[test]
    fn the_write_rule_limit_is_exactly_64_kib_of_json() {
        // A string of n characters is n + 2 bytes of JSON (the quotes).
        let at = |n: usize| serde_json::json!({"t": "recordings.take", "v": "x".repeat(n)});
        let at_limit = at(64 * 1024 - 2).to_string();
        assert!(admit_open_fact(&open(&at_limit)).is_ok());
        let over = at(64 * 1024 - 1).to_string();
        match admit_open_fact(&open(&over)) {
            Err(ProtocolError::InvalidFact { reason }) => {
                assert!(reason.contains("too large"), "{reason}");
                assert!(reason.contains("65537 bytes"), "{reason}");
                assert!(reason.contains("limit is 65536"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_known_tag_with_a_payload_this_build_cannot_read_is_not_an_unknown_kind() {
        match admit_open_fact(&open(r#"{"t":"Bpm","v":"fast"}"#)) {
            Err(ProtocolError::InvalidFact { reason }) => {
                assert_eq!(reason, "cannot read this 'Bpm' value (from a newer mdma?)")
            }
            other => panic!("{other:?}"),
        }
    }

    /// A known value decodes as a plain `MusicValue` does, in one parse (no text round
    /// trip through `Attr`; floats are no reason for that since stainless-facts 0.7
    /// enabled serde_json's `float_roundtrip`). Wire literals, not built by this build's serializer: Bpm (hundredths) and
    /// a struct variant (MemoryCue). No `MusicValue` variant carries a float today; the
    /// rule keeps it so when one does.
    #[test]
    fn a_known_value_decodes_as_a_plain_music_value_does_and_keeps_its_bytes() {
        for fact in [
            r#"{"t":"Bpm","v":12545}"#,
            r#"{"t":"MemoryCue","v":{"position_ms":61500,"kind":{"Loop":{"length_ms":4000}},"label":"drop","index":2}}"#,
            r#"{"t":"BeatGrid","v":{"first_beat_ms":123,"bpm":12800,"beats_per_bar":4}}"#,
        ] {
            let plain: MusicValue = serde_json::from_str(fact).unwrap();
            let json = format!(r#"{{"type":"WriteFact","hash":"sha256:abc","fact":{fact}}}"#);
            let request = parse_request(json.as_bytes()).unwrap();
            match &request {
                LibraryRequest::WriteFact { fact: decoded, .. } => {
                    assert_eq!(*decoded, OpenMusicValue::Known(plain), "{fact}");
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(serde_json::to_string(&request).unwrap(), json);
        }
    }

    /// An unknown value keeps its numbers as sent: a long float, and `1` apart from `1.0`.
    #[test]
    fn an_unknown_value_keeps_its_long_float_and_its_integer_apart_from_a_float() {
        let json = r#"{"type":"WriteFact","hash":"sha256:abc","fact":{"t":"recordings.take","v":{"x":0.12345678901234568,"one":1,"one_f":1.0}}}"#;
        let request = parse_request(json.as_bytes()).unwrap();
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            serde_json::from_str::<serde_json::Value>(json).unwrap()
        );
        assert!(serde_json::to_string(&request)
            .unwrap()
            .contains(r#""one":1,"one_f":1.0"#));
    }

    #[test]
    fn invalid_fact_error_roundtrips_and_carries_its_reason() {
        let error = ProtocolError::InvalidFact {
            reason: "too large".into(),
        };
        assert!(error.to_string().contains("too large"));
        let back: ProtocolError = roundtrip(&error);
        assert!(matches!(back, ProtocolError::InvalidFact { reason } if reason == "too large"));
    }

    #[test]
    fn unknown_fact_kind_error_roundtrips_and_names_the_kind() {
        let error = ProtocolError::UnknownFactKind {
            kind: "FileTag".into(),
        };
        assert!(error.to_string().contains("FileTag"));
        let back: ProtocolError = roundtrip(&error);
        assert!(matches!(back, ProtocolError::UnknownFactKind { kind } if kind == "FileTag"));
    }

    #[test]
    fn get_album_title_by_item_id_request_roundtrip() {
        let req = LibraryRequest::GetAlbumTitleByItemId {
            item_id: "p123456".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryRequest::GetAlbumTitleByItemId { item_id } => {
                assert_eq!(item_id, "p123456");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn source_facts_retracted_response_roundtrip() {
        let resp = LibraryResponse::SourceFactsRetracted;
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, LibraryResponse::SourceFactsRetracted));
    }

    #[test]
    fn album_title_by_item_id_response_some_roundtrip() {
        let resp = LibraryResponse::AlbumTitleByItemId(Some("My Album".to_string()));
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryResponse::AlbumTitleByItemId(Some(title)) => {
                assert_eq!(title, "My Album");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn album_title_by_item_id_response_none_roundtrip() {
        let resp = LibraryResponse::AlbumTitleByItemId(None);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, LibraryResponse::AlbumTitleByItemId(None)));
    }

    #[test]
    fn get_track_count_for_item_id_request_roundtrip() {
        let req = LibraryRequest::GetTrackCountForItemId {
            item_id: "p123456".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryRequest::GetTrackCountForItemId { item_id } => {
                assert_eq!(item_id, "p123456");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn track_count_for_item_id_response_roundtrip() {
        let resp = LibraryResponse::TrackCountForItemId(3);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryResponse::TrackCountForItemId(count) => assert_eq!(count, 3),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn track_count_for_item_id_zero_roundtrip() {
        let resp = LibraryResponse::TrackCountForItemId(0);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryResponse::TrackCountForItemId(count) => assert_eq!(count, 0),
            _ => panic!("wrong variant"),
        }
    }

    // ── track lifecycle protocol roundtrips ───────────────────────────────────

    #[test]
    fn track_delete_request_roundtrip() {
        let req = LibraryRequest::TrackDelete {
            hash: ContentHash::new("sha256:abc123"),
        };
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryRequest::TrackDelete { hash } => assert_eq!(hash.as_str(), "sha256:abc123"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn track_restore_request_roundtrip() {
        let req = LibraryRequest::TrackRestore {
            hash: ContentHash::new("sha256:abc123"),
        };
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryRequest::TrackRestore { hash } => assert_eq!(hash.as_str(), "sha256:abc123"),
            _ => panic!("wrong variant"),
        }
    }

    // ── track bin (ADR-055) ───────────────────────────────────────────────────

    fn totals() -> BinTotals {
        BinTotals {
            freed: storage_primitives::ByteSize::new(1_500),
            deleted: 3,
            kept_shared: 1,
        }
    }

    #[test]
    fn track_bin_requests_have_a_golden_wire_form() {
        use serde_json::json;
        let hash = ContentHash::new("sha256:abc123");
        let list = serde_json::to_value(LibraryRequest::TrackBinList).unwrap();
        assert_eq!(list, json!({"type": "TrackBinList"}));
        let purge = serde_json::to_value(LibraryRequest::TrackPurge { hash }).unwrap();
        assert_eq!(
            purge,
            json!({"type": "TrackPurge", "hash": "sha256:abc123"})
        );
        let empty = serde_json::to_value(LibraryRequest::TrackBinEmpty).unwrap();
        assert_eq!(empty, json!({"type": "TrackBinEmpty"}));
        for v in [list, purge, empty] {
            serde_json::from_value::<LibraryRequest>(v).unwrap();
        }
    }

    #[test]
    fn track_bin_responses_round_trip_with_a_golden_wire_form() {
        use serde_json::json;
        let listed = LibraryResponse::BinnedTracks(vec![BinnedTrack {
            hash: ContentHash::new("sha256:abc123"),
            artist: Some("A".into()),
            title: None,
            binned_at: "2026-12-08T10:00:00+00:00".into(),
            bytes: 42,
            playlist_refs: 2,
        }]);
        let value = serde_json::to_value(&listed).unwrap();
        assert_eq!(
            value,
            json!({"type": "BinnedTracks", "data": [{
                "hash": "sha256:abc123", "artist": "A", "title": null,
                "binned_at": "2026-12-08T10:00:00+00:00", "bytes": 42, "playlist_refs": 2
            }]})
        );
        assert!(matches!(
            serde_json::from_value::<LibraryResponse>(value).unwrap(),
            LibraryResponse::BinnedTracks(rows) if rows.len() == 1 && rows[0].playlist_refs == 2
        ));

        let purged = serde_json::to_value(LibraryResponse::TrackPurged { totals: totals() });
        assert_eq!(
            purged.unwrap(),
            json!({"type": "TrackPurged", "data": {
                   "totals": {"freed": 1500, "deleted": 3, "kept_shared": 1}}})
        );
        let emptied = LibraryResponse::TrackBinEmptied {
            tracks: 4,
            totals: totals(),
        };
        let value = serde_json::to_value(&emptied).unwrap();
        assert_eq!(value["data"]["tracks"], 4);
        assert!(matches!(
            serde_json::from_value::<LibraryResponse>(value).unwrap(),
            LibraryResponse::TrackBinEmptied { tracks: 4, totals: t } if t == totals()
        ));
    }

    #[test]
    fn track_bin_refusals_round_trip_and_say_what_to_do() {
        let cases = [
            ProtocolError::TrackNotBinned {
                hash: "sha256:a".into(),
            },
            ProtocolError::BinBusy,
            ProtocolError::TrackPurgeFailed {
                hash: "sha256:a".into(),
                done: totals(),
                message: "disk".into(),
            },
            ProtocolError::TrackPurged {
                hash: "sha256:a".into(),
            },
        ];
        for case in cases {
            let json = serde_json::to_string(&LibraryResponse::Error(case.clone())).unwrap();
            let back: LibraryResponse = serde_json::from_str(&json).unwrap();
            assert!(matches!(back, LibraryResponse::Error(e) if e.to_string() == case.to_string()));
        }
        assert!(ProtocolError::TrackPurged { hash: "x".into() }
            .to_string()
            .contains("same file again"));
    }

    #[test]
    fn a_refusal_or_state_of_a_newer_node_decodes_as_unknown_not_as_an_error() {
        let e: EntryError =
            serde_json::from_value(serde_json::json!({"Frozen": {"hash": "ab12"}})).unwrap();
        assert_eq!(
            e,
            EntryError::Other {
                hash: ContentHash::new("ab12"),
                reason: "Frozen".into()
            }
        );
        let known: EntryError =
            serde_json::from_value(serde_json::json!({"Purged": {"hash": "ab12"}})).unwrap();
        assert!(matches!(known, EntryError::Purged { .. }));
        let state: TrackState = serde_json::from_value(serde_json::json!("frozen")).unwrap();
        assert_eq!(state, TrackState::Unknown);
        // and an Other survives a round trip
        let back: EntryError = serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
        assert!(matches!(back, EntryError::Other { .. }));
    }

    #[test]
    fn a_purged_known_file_is_state_purged() {
        let m = FileMatch::Known {
            entity: ContentHash::new("sha256:a"),
            by: MatchTier::Content.into(),
            state: TrackState::Purged,
            others: 0,
        };
        assert_eq!(serde_json::to_value(&m).unwrap()["state"], "purged");
    }

    #[test]
    fn a_tier_of_a_newer_node_reads_as_unknown_and_the_known_ones_keep_their_words() {
        for (tier, word) in [
            (MatchTier::Content, "content"),
            (MatchTier::EncodedFrom, "encoded_from"),
            (MatchTier::Audio, "audio"),
            (MatchTier::Pcm, "pcm"),
            (MatchTier::Exported, "exported"),
        ] {
            let wire = serde_json::json!({
                "status": "known", "entity": "sha256:a", "by": word,
                "state": "live", "others": 0
            });
            let FileMatch::Known { by, .. } = serde_json::from_value(wire.clone()).unwrap() else {
                panic!("{wire}");
            };
            assert_eq!(by, KnownTier::from(tier));
            assert_eq!(by.known(), Some(tier));
            assert_eq!(serde_json::to_value(by).unwrap(), word);
        }
        let newer = serde_json::json!({
            "status": "known", "entity": "sha256:a", "by": "hologram",
            "state": "live", "others": 0
        });
        let FileMatch::Known { by, .. } = serde_json::from_value(newer).unwrap() else {
            panic!("not known");
        };
        assert_eq!(by, KnownTier::Unknown);
        assert_eq!(by.known(), None);
    }

    #[test]
    fn track_replace_request_roundtrip() {
        let req = LibraryRequest::TrackReplace {
            old_hash: ContentHash::new("sha256:old"),
            new_file_path: "/music/inbox/new.flac".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryRequest::TrackReplace {
                old_hash,
                new_file_path,
            } => {
                assert_eq!(old_hash.as_str(), "sha256:old");
                assert_eq!(new_file_path, "/music/inbox/new.flac");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn track_orphans_request_roundtrip() {
        let req = LibraryRequest::TrackOrphans;
        let json = serde_json::to_string(&req).unwrap();
        let decoded: LibraryRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, LibraryRequest::TrackOrphans));
    }

    #[test]
    fn track_deleted_response_roundtrip() {
        let resp = LibraryResponse::TrackDeleted;
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, LibraryResponse::TrackDeleted));
    }

    #[test]
    fn track_restored_response_roundtrip() {
        let resp = LibraryResponse::TrackRestored;
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, LibraryResponse::TrackRestored));
    }

    #[test]
    fn track_replaced_response_roundtrip() {
        let resp = LibraryResponse::TrackReplaced {
            new_hash: ContentHash::new("sha256:new"),
            playlists_rewritten: 3,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryResponse::TrackReplaced {
                new_hash,
                playlists_rewritten,
            } => {
                assert_eq!(new_hash.as_str(), "sha256:new");
                assert_eq!(playlists_rewritten, 3);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn orphans_list_response_roundtrip() {
        let resp = LibraryResponse::OrphansList(vec![OrphanInfo {
            content_hash: ContentHash::new("sha256:abc"),
            artist: Some("Artist".to_string()),
            title: Some("Title".to_string()),
            reason: OrphanReason::Deleted {
                timestamp: "2026-06-01T00:00:00+00:00".to_string(),
            },
        }]);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: LibraryResponse = serde_json::from_str(&json).unwrap();
        match decoded {
            LibraryResponse::OrphansList(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].content_hash.as_str(), "sha256:abc");
                assert_eq!(items[0].title.as_deref(), Some("Title"));
                assert!(matches!(items[0].reason, OrphanReason::Deleted { .. }));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn orphan_reason_no_live_facts_roundtrip() {
        let reason = OrphanReason::NoLiveFacts;
        let json = serde_json::to_string(&reason).unwrap();
        let decoded: OrphanReason = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(decoded, OrphanReason::NoLiveFacts),
            "expected NoLiveFacts, got: {:?}",
            decoded
        );
    }

    #[test]
    fn request_serialize() {
        let req = LibraryRequest::GetStatus;
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("GetStatus"));
    }

    #[test]
    fn response_serialize() {
        let resp = LibraryResponse::Pong;
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("Pong"));
    }

    #[test]
    fn ingest_result_success_serialization() {
        let hash = ContentHash::new("sha256:abc");
        let result = IngestResult::Success {
            hash: Some(hash.clone()),
            message: "ingested".to_string(),
            warnings: Vec::new(),
        };
        let json = serde_json::to_string(&result).unwrap();
        let decoded: IngestResult = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, IngestResult::Success { .. }));
        if let IngestResult::Success {
            hash: h,
            message: m,
            warnings,
        } = decoded
        {
            assert_eq!(h, Some(hash));
            assert_eq!(m, "ingested");
            assert!(warnings.is_empty());
        }
    }

    /// A success without warnings is the JSON older clients know, and that JSON still
    /// decodes: `warnings` is absent from it.
    #[test]
    fn a_plain_success_is_the_json_older_clients_know() {
        let json = r#"{"status":"success","hash":"sha256:abc","message":"ok"}"#;
        let decoded: IngestResult = serde_json::from_str(json).unwrap();
        match &decoded {
            IngestResult::Success {
                hash,
                message,
                warnings,
            } => {
                assert_eq!(hash.as_ref().unwrap().as_str(), "sha256:abc");
                assert_eq!(message, "ok");
                assert!(warnings.is_empty());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(serde_json::to_string(&decoded).unwrap(), json);
    }

    #[test]
    fn success_warnings_are_typed_on_the_wire() {
        let result = IngestResult::Success {
            hash: None,
            message: "File ingested with warnings".into(),
            warnings: vec![
                IngestWarning::TagsUnreadable {
                    detail: "no SSND".into(),
                },
                IngestWarning::StoredAsAiff {
                    reason: "float or compressed audio".into(),
                },
            ],
        };
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(
            json,
            r#"{"status":"success","hash":null,"message":"File ingested with warnings","warnings":[{"kind":"tags_unreadable","detail":"no SSND"},{"kind":"stored_as_aiff","reason":"float or compressed audio"}]}"#
        );
        let decoded: IngestResult = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            decoded,
            IngestResult::Success { warnings, .. } if warnings.len() == 2
        ));
    }

    /// An older client reads the new success JSON: it ignores the field it does not
    /// know (this is the shape of the old enum variant).
    #[test]
    fn an_older_client_ignores_the_warnings_field() {
        #[derive(Debug, Deserialize)]
        #[serde(tag = "status", rename_all = "snake_case")]
        enum OldIngestResult {
            Success {
                #[allow(dead_code)]
                hash: Option<ContentHash>,
                message: String,
            },
            #[allow(dead_code)]
            Failure { message: String },
        }
        let json = serde_json::to_string(&IngestResult::Success {
            hash: None,
            message: "m".into(),
            warnings: vec![IngestWarning::StoredAsAiff { reason: "r".into() }],
        })
        .unwrap();
        let old: OldIngestResult = serde_json::from_str(&json).unwrap();
        assert!(matches!(old, OldIngestResult::Success { message, .. } if message == "m"));
    }

    #[test]
    fn ingest_result_pending_golden_json() {
        let result = IngestResult::Pending {
            message: "Converting to FLAC in the background".into(),
        };
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(
            json,
            r#"{"status":"pending","message":"Converting to FLAC in the background"}"#
        );
        assert!(matches!(
            serde_json::from_str::<IngestResult>(&json).unwrap(),
            IngestResult::Pending { .. }
        ));
    }

    #[test]
    fn service_status_conversions_golden_json_and_old_nodes() {
        let status = ServiceStatus {
            version: "1".into(),
            tracks_indexed: 1,
            facts_count: 2,
            inbox_queue_size: 3,
            uptime_seconds: 4,
            unparseable_lines: 0,
            newer_kinds: 0,
            conversions: vec![
                InboxConversion {
                    path: InboxPath::new("a.aiff").unwrap(),
                    state: ConversionState::Queued,
                },
                InboxConversion {
                    path: InboxPath::new("b.aiff").unwrap(),
                    state: ConversionState::Converting,
                },
                InboxConversion {
                    path: InboxPath::new("c.aiff").unwrap(),
                    state: ConversionState::Retrying {
                        attempt: 2,
                        last_error: "no flac".into(),
                    },
                },
                InboxConversion {
                    path: InboxPath::new("d.aiff").unwrap(),
                    state: ConversionState::Failed {
                        message: "gave up".into(),
                    },
                },
                InboxConversion {
                    path: InboxPath::new("e.aiff").unwrap(),
                    state: ConversionState::Done {
                        hash: ContentHash::new("sha256:abc"),
                        warnings: vec![IngestWarning::StoredAsAiff { reason: "r".into() }],
                        already_in_library: false,
                    },
                },
            ],
        };
        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains(
            r#""conversions":[{"path":"a.aiff","state":{"state":"queued"}},{"path":"b.aiff","state":{"state":"converting"}},{"path":"c.aiff","state":{"state":"retrying","attempt":2,"last_error":"no flac"}},{"path":"d.aiff","state":{"state":"failed","message":"gave up"}},{"path":"e.aiff","state":{"state":"done","hash":"sha256:abc","warnings":[{"kind":"stored_as_aiff","reason":"r"}]}}]"#
        ), "{json}");
        let back: ServiceStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back.conversions, status.conversions);

        // A node that predates the field sends none.
        let old: ServiceStatus = serde_json::from_str(
            r#"{"version":"1","tracks_indexed":1,"facts_count":2,"inbox_queue_size":0,"uptime_seconds":3}"#,
        )
        .unwrap();
        assert!(old.conversions.is_empty());
    }

    #[test]
    fn a_status_with_a_state_from_a_newer_node_still_decodes() {
        let status: ServiceStatus = serde_json::from_str(
            r#"{"version":"1","tracks_indexed":1,"facts_count":2,"inbox_queue_size":0,"uptime_seconds":3,
                "conversions":[{"path":"a.aiff","state":{"state":"hashing","pct":4}}]}"#,
        )
        .unwrap();
        assert_eq!(status.conversions[0].state, ConversionState::Unknown);
        assert_eq!(
            ConversionState::Unknown.to_string(),
            "unknown state (upgrade the CLI)"
        );
    }

    #[test]
    fn a_done_conversion_reads_without_warnings_and_shows_them() {
        let done: ConversionState =
            serde_json::from_str(r#"{"state":"done","hash":"sha256:abc"}"#).unwrap();
        assert_eq!(
            done,
            ConversionState::Done {
                hash: ContentHash::new("sha256:abc"),
                warnings: Vec::new(),
                already_in_library: false,
            }
        );
        assert_eq!(done.to_string(), "done");
        // A duplicate says so; the flag is on the wire only when set, and a node that
        // predates it reads as not a duplicate.
        let known = ConversionState::Done {
            hash: ContentHash::new("sha256:abc"),
            warnings: Vec::new(),
            already_in_library: true,
        };
        assert_eq!(
            serde_json::to_string(&known).unwrap(),
            r#"{"state":"done","hash":"sha256:abc","warnings":[],"already_in_library":true}"#
        );
        assert_eq!(
            known.to_string(),
            "done, already in the library (inbox copy removed)"
        );
        let warned = ConversionState::Done {
            hash: ContentHash::new("sha256:abc"),
            warnings: vec![IngestWarning::StoredAsAiff { reason: "r".into() }],
            already_in_library: false,
        };
        assert_eq!(
            warned.to_string(),
            "done, not converted to FLAC, kept in its original format (r)"
        );
    }

    #[test]
    fn ingest_result_failure_serialization() {
        let result = IngestResult::Failure {
            message: "something failed".to_string(),
        };
        let json = serde_json::to_string(&result).unwrap();
        let decoded: IngestResult = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, IngestResult::Failure { .. }));
        if let IngestResult::Failure { message } = decoded {
            assert_eq!(message, "something failed");
        }
    }

    #[test]
    fn track_info_roundtrip() {
        let track = TrackInfo {
            title: Some("Test Track".to_string()),
            artist: Some("Test Artist".to_string()),
            duration: Some(DurationSeconds::new(180)),
            audio: AudioProperties {
                duration_ms: Some(DurationMs::new(180_250)),
                bitrate: Some(Bitrate::new(320)),
                sample_rate: Some(SampleRate::new(48000)),
                file_size: Some(storage_primitives::ByteSize::new(9_000_000)),
                bit_depth: Some(BitDepth::new(16)),
                channels: Some(Channels::new(2)),
            },
            bpm: Some(Bpm::from_u32(128).unwrap()),
            blob_path: Some("ab/abc123.flac".to_string()),
            marks: vec![Mark::Default, "banger".parse().unwrap()],
            ..TrackInfo::new(ContentHash::new("sha256:abc123"))
        };

        let json = serde_json::to_string(&track).unwrap();
        let parsed: TrackInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.title, track.title);
        assert_eq!(parsed.content_hash.as_str(), track.content_hash.as_str());
        assert_eq!(parsed.memory_cues, track.memory_cues);
        assert_eq!(parsed.beat_grid, track.beat_grid);
        assert_eq!(parsed.marks, track.marks);
        assert_eq!(parsed.audio, track.audio);
    }

    /// A track from a node that predates the tag fields (year, recording year, comment,
    /// album artist, ISRC, full genre) still decodes, with none of them.
    #[test]
    fn a_track_without_the_tag_fields_still_decodes() {
        let mut json =
            serde_json::to_value(TrackInfo::new(ContentHash::new("sha256:abc123"))).unwrap();
        let object = json.as_object_mut().unwrap();
        for field in [
            "year",
            "recording_year",
            "comment",
            "album_artist",
            "isrc",
            "full_genre",
        ] {
            assert!(!object.contains_key(field), "{field} is skipped when none");
            object.remove(field);
        }
        let parsed: TrackInfo = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.year, None);
        assert_eq!(parsed.recording_year, None);
        assert_eq!(parsed.comment, None);
        assert_eq!(parsed.album_artist, None);
        assert_eq!(parsed.isrc, None);
        assert_eq!(parsed.full_genre, None);
    }

    /// The audio properties are embedded flat: on the wire `duration_ms` is a
    /// top-level key of the track, not nested under `audio`.
    #[test]
    fn audio_properties_stay_flat_on_the_wire() {
        let track = TrackInfo {
            audio: AudioProperties {
                duration_ms: Some(DurationMs::new(367_123)),
                bitrate: Some(Bitrate::new(1411)),
                sample_rate: Some(SampleRate::new(44100)),
                file_size: Some(storage_primitives::ByteSize::new(52_000_000)),
                bit_depth: Some(BitDepth::new(24)),
                channels: Some(Channels::new(2)),
            },
            ..TrackInfo::new(ContentHash::new("sha256:abc123"))
        };
        let json = serde_json::to_value(&track).unwrap();
        assert_eq!(json["bit_depth"], serde_json::json!(24));
        assert_eq!(json["channels"], serde_json::json!(2));
        assert_eq!(json["file_size"], serde_json::json!(52_000_000));
        assert_eq!(json["duration_ms"], serde_json::json!(367_123));
        assert_eq!(json["bitrate"], serde_json::json!(1411));
        assert_eq!(json["sample_rate"], serde_json::json!(44100));
        assert!(json.get("audio").is_none(), "{json}");
        assert_eq!(
            serde_json::to_value(TrackInfo::new(ContentHash::new("sha256:abc123"))).unwrap()
                ["duration_ms"],
            serde_json::Value::Null
        );
        // unknown bit depth and channels are left out, as a node from before them sends them
        let unknown =
            serde_json::to_value(TrackInfo::new(ContentHash::new("sha256:abc123"))).unwrap();
        assert!(unknown.get("bit_depth").is_none() && unknown.get("channels").is_none());
        let parsed: TrackInfo = serde_json::from_value(unknown).unwrap();
        assert_eq!(
            (parsed.audio.bit_depth, parsed.audio.channels),
            (None, None)
        );
    }

    /// A node that predates `marks` sends none: the track decodes as unmarked.
    #[test]
    fn track_info_marks_are_optional_on_the_wire() {
        let old = r#"{"content_hash":"sha256:abc123","title":null,"artist":null,"album":null,
            "duration":null,"bpm":null,"key":null,"blob_path":null,"cover_art_path":null,
            "track_number":null,"disc_number":null,"added":null}"#;
        let decoded: TrackInfo = serde_json::from_str(old).unwrap();
        assert_eq!(decoded.marks, Vec::<Mark>::new());
    }

    /// A node that predates `user_cues_on_beat` sends none: unknown, not zero. A node that
    /// counts sends its count, zero included, and it reads back as known.
    #[test]
    fn track_info_user_cues_on_beat_is_unknown_when_absent_and_known_when_zero() {
        let old = r#"{"content_hash":"sha256:abc123","title":null,"artist":null,"album":null,
            "duration":null,"bpm":null,"key":null,"blob_path":null,"cover_art_path":null,
            "track_number":null,"disc_number":null,"added":null}"#;
        let decoded: TrackInfo = serde_json::from_str(old).unwrap();
        assert_eq!(decoded.user_cues_on_beat, None);
        for count in [0, 3] {
            let mut info = decoded.clone();
            info.user_cues_on_beat = Some(count);
            let back: TrackInfo =
                serde_json::from_str(&serde_json::to_string(&info).unwrap()).unwrap();
            assert_eq!(back.user_cues_on_beat, Some(count));
        }
    }

    /// A node that predates `duration_ms` sends no such field: the track still
    /// decodes, with no exact duration. A node that sends it is read back exactly.
    #[test]
    fn track_info_duration_ms_is_optional_on_the_wire() {
        let old = r#"{"content_hash":"sha256:abc123","title":null,"artist":null,"album":null,
            "duration":367,"bpm":null,"key":null,"blob_path":null,"cover_art_path":null,
            "track_number":null,"disc_number":null,"added":null}"#;
        let decoded: TrackInfo = serde_json::from_str(old).unwrap();
        assert_eq!(decoded.audio.duration_ms, None);

        let new = old.replace(r#""added":null"#, r#""added":null,"duration_ms":367123"#);
        let decoded: TrackInfo = serde_json::from_str(&new).unwrap();
        assert_eq!(decoded.audio.duration_ms, Some(DurationMs::new(367_123)));
        assert_eq!(decoded.length_ms(), Some(367_123));
    }

    #[test]
    fn length_ms_prefers_the_exact_duration_then_the_seconds() {
        let json = r#"{"content_hash":"sha256:abc123","title":null,"artist":null,"album":null,
            "duration":5,"bpm":null,"key":null,"blob_path":null,"cover_art_path":null,
            "track_number":null,"disc_number":null,"added":null}"#;
        let mut t: TrackInfo = serde_json::from_str(json).unwrap();
        assert_eq!(t.length_ms(), Some(5_000));
        t.audio.duration_ms = Some(DurationMs::new(4_050));
        assert_eq!(t.length_ms(), Some(4_050));
        t.duration = None;
        t.audio.duration_ms = None;
        assert_eq!(t.length_ms(), None);
    }

    /// A node that predates `genre` sends no such field: the track still decodes,
    /// with no genre. And a node that sends it is read by a client that has it.
    #[test]
    fn track_info_genre_is_optional_on_the_wire() {
        let old = r#"{"content_hash":"sha256:abc123","title":null,"artist":null,"album":null,
            "duration":null,"bpm":null,"key":null,"blob_path":null,"cover_art_path":null,
            "track_number":null,"disc_number":null,"added":null}"#;
        let decoded: TrackInfo = serde_json::from_str(old).unwrap();
        assert_eq!(decoded.genre, None);

        let with_genre = r#"{"content_hash":"sha256:abc123","title":null,"artist":null,
            "album":null,"duration":null,"bpm":null,"key":null,"blob_path":null,
            "cover_art_path":null,"track_number":null,"disc_number":null,"added":null,
            "genre":"Techno"}"#;
        let decoded: TrackInfo = serde_json::from_str(with_genre).unwrap();
        assert_eq!(decoded.genre.as_deref(), Some("Techno"));
    }

    #[test]
    fn track_info_with_cues_and_grid_roundtrip() {
        let track = TrackInfo {
            title: Some("Cued Track".to_string()),
            memory_cues: vec![
                CueInfo {
                    position_ms: 5500,
                    kind: CueKind::Memory,
                    label: Some("Intro".to_string()),
                    index: None,
                },
                CueInfo {
                    position_ms: 62000,
                    kind: CueKind::Hot,
                    label: Some("Drop".to_string()),
                    index: Some(0),
                },
            ],
            beat_grid: Some(BeatGridInfo::new(250, Bpm::from_u32(128).unwrap(), 4)),
            ..TrackInfo::new(ContentHash::new("sha256:cuegrid01"))
        };

        let json = serde_json::to_string(&track).unwrap();
        let parsed: TrackInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.memory_cues, track.memory_cues);
        assert_eq!(parsed.beat_grid, track.beat_grid);
        assert_eq!(parsed.memory_cues.len(), 2);
        assert_eq!(parsed.memory_cues[0].position_ms, 5500);
        assert!(matches!(parsed.memory_cues[1].kind, CueKind::Hot));
        assert_eq!(parsed.beat_grid.as_ref().unwrap().first_beat_ms, 250);
    }

    /// Old JSON without memory_cues/beat_grid fields must deserialise to empty defaults.
    #[test]
    fn track_info_backward_compat_missing_cue_fields() {
        let json = r#"{"content_hash":"sha256:old","title":null,"artist":null,"album":null,
            "duration":null,"bpm":null,"key":null,"blob_path":null,"cover_art_path":null,
            "track_number":null,"disc_number":null,"added":null,"started":null,"stopped":null}"#;
        let parsed: TrackInfo = serde_json::from_str(json).unwrap();
        assert!(
            parsed.memory_cues.is_empty(),
            "missing field must default to empty vec"
        );
        assert!(
            parsed.beat_grid.is_none(),
            "missing field must default to None"
        );
    }
}

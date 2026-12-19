//! Unified Source Protocol
//!
//! All music sources (Bandcamp, Beatport, etc.) implement this protocol.
//! Authentication is an internal concern of each source. Its configuration
//! goes through `GetConfig` and `SetConfig`, described by its `ConfigPage`.

pub use capture_protocol::{CaptureError, CaptureRequest, CaptureResponse};
pub use library_ipc_protocol::LayerName;
use library_ipc_protocol::{PlaylistName, PlaylistVersion, StoredPlaylist};
pub use playback_primitives::SourceName;
pub use recordings_protocol::{RecordingsRequest, RecordingsResponse};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thiserror::Error;
pub use usb_protocol::{DevicesRequest, DevicesResponse, ImportRequest, ImportResponse};

// ============================================================================
// DownloadId newtype
// ============================================================================

/// Identifies a specific download task.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DownloadId(String);

impl DownloadId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DownloadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A source's own id for one of its playlists.
///
/// Deliberately a String: the source owns the id's meaning (a number, a
/// slug, anything). Consumers only compare ids for equality; the newtype
/// stops them from joining a URL or slug in its place by mistake.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourcePlaylistId(String);

impl SourcePlaylistId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// ============================================================================
// Request Types
// ============================================================================

/// Requests that can be sent to any music source service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SourceRequest {
    /// Check if service is alive.
    Ping,

    /// Get the download queue's status. Needs `Capability::Purchases`.
    GetQueueStatus,

    /// Start syncing the user's collection. Source handles auth internally.
    Sync,

    /// List current downloads (active + queued + recent).
    ListDownloads,

    /// Cancel a specific download.
    CancelDownload { id: DownloadId },

    /// Pause all downloads.
    PauseAll,

    /// Resume downloads.
    ResumeAll,

    /// Force re-sync of a specific source item by identifier.
    ResyncItem { identifier: String },

    /// Check if a single item is stale by fetching current details and
    /// comparing track count against the library.
    CheckItem { identifier: String },

    /// List the user's playlists on this source.
    /// Answer with `SourceResponse::Playlists`.
    ListPlaylists,

    /// Fetch one playlist. `playlist` is a slug or a URL.
    /// Answer with `SourceResponse::Playlist`.
    GetPlaylist { playlist: String },

    /// Start a background job importing a playlist into the library.
    /// `playlist` is a slug or a URL; `name` overrides the target playlist
    /// name. Answer with `SourceResponse::ImportStarted`, or
    /// `SourceError::ImportInProgress` if a job is running.
    ImportPlaylist {
        playlist: String,
        name: Option<String>,
        dry_run: bool,
    },

    /// Get the current or last import job.
    /// Answer with `SourceResponse::ImportStatus`.
    GetImportStatus,

    /// Start a background job checking the given items for staleness. The
    /// source fetches its collection once and spaces its upstream requests.
    /// Answer with `SourceResponse::CheckStarted`, or
    /// `SourceError::CheckInProgress` if a job is running.
    CheckUpdates { item_ids: Vec<String> },

    /// Get the current or last check-updates job.
    /// Answer with `SourceResponse::CheckStatus`.
    GetCheckStatus,

    /// Link the local playlist `local` to a source playlist (a slug or a URL).
    /// A link always starts fresh, without a base, pending items or match
    /// cache: the next sync is a first sync, which only adds what is missing
    /// (ADR-032 §7, §8, amendment 2026-11-19). Answer with
    /// `SourceResponse::PlaylistLinked`.
    LinkPlaylist { local: PlaylistName, source: String },

    /// Drop the link of `local`, with its base. Needs no confirmation:
    /// linking again is a first sync. Answer with
    /// `SourceResponse::PlaylistLinkUpdated` (`changed` is false when `local`
    /// had no link).
    UnlinkPlaylist { local: PlaylistName },

    /// Start a background job that three-way syncs the linked local playlist
    /// with its source playlist (ADR-032). Answer with
    /// `SourceResponse::PlaylistSyncStarted`. Only two refusals are answered
    /// up front: `SourceError::PlaylistNotLinked` when `local` is not linked and
    /// `SourceError::SyncInProgress` if a job is running. Anything else, such
    /// as a local playlist that does not exist, ends the job as
    /// `PlaylistSyncPhase::Failed { message }`.
    SyncPlaylist { local: PlaylistName },

    /// Get the current or last playlist sync job.
    /// Answer with `SourceResponse::PlaylistSyncStatus`.
    GetPlaylistSyncStatus,

    /// List the playlist links with their pending items.
    /// Answer with `SourceResponse::PlaylistLinks`.
    ListPlaylistLinks,

    /// Ask what this source is and can do (ADR-038 §6.5). Always allowed.
    /// Answer with `SourceResponse::Description`. A source that predates it
    /// answers `SourceError::Unsupported`.
    Describe,

    /// Get the current config. Secrets and files are never echoed back.
    /// Answer with `SourceResponse::Config`.
    GetConfig,

    /// Store new config values. The source validates, stores and reloads its
    /// own config. Answer with `SourceResponse::ConfigSaved`, or
    /// `SourceError::InvalidRequest` naming what is wrong with the values.
    SetConfig {
        values: BTreeMap<ConfigKey, ConfigValue>,
    },

    /// A request about the removable media attached to the node (ADR-039 §4.3). Needs
    /// `Capability::Devices`. Answer with `SourceResponse::Devices`.
    Devices(DevicesRequest),

    /// A request about importing a recorder's card (ADR-039 §8). Needs
    /// `Capability::Recordings`. Answer with `SourceResponse::Recordings`.
    Recordings(RecordingsRequest),

    /// A request about recording a live input on the node (#177). Needs `Capability::Capture`.
    /// Answer with `SourceResponse::Capture`.
    Capture(CaptureRequest),

    /// A request about importing the music of a drive (ADR-048). Needs `Capability::Import`.
    /// Answer with `SourceResponse::Import`.
    Import(ImportRequest),
}

/// What a `SourceRequest` is, without its arguments.
///
/// One per `SourceRequest` variant (`SourceRequest::kind` is exhaustive), so
/// adding a request cannot skip the capability question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Describe,
    Ping,
    GetQueueStatus,
    Sync,
    ListDownloads,
    CancelDownload,
    PauseAll,
    ResumeAll,
    ResyncItem,
    CheckItem,
    CheckUpdates,
    GetCheckStatus,
    ListPlaylists,
    GetPlaylist,
    ImportPlaylist,
    GetImportStatus,
    LinkPlaylist,
    UnlinkPlaylist,
    SyncPlaylist,
    GetPlaylistSyncStatus,
    ListPlaylistLinks,
    GetConfig,
    SetConfig,
    Devices,
    Recordings,
    Capture,
    Import,
}

impl RequestKind {
    /// Every kind, in declaration order.
    pub const ALL: [RequestKind; 27] = [
        RequestKind::Describe,
        RequestKind::Ping,
        RequestKind::GetQueueStatus,
        RequestKind::Sync,
        RequestKind::ListDownloads,
        RequestKind::CancelDownload,
        RequestKind::PauseAll,
        RequestKind::ResumeAll,
        RequestKind::ResyncItem,
        RequestKind::CheckItem,
        RequestKind::CheckUpdates,
        RequestKind::GetCheckStatus,
        RequestKind::ListPlaylists,
        RequestKind::GetPlaylist,
        RequestKind::ImportPlaylist,
        RequestKind::GetImportStatus,
        RequestKind::LinkPlaylist,
        RequestKind::UnlinkPlaylist,
        RequestKind::SyncPlaylist,
        RequestKind::GetPlaylistSyncStatus,
        RequestKind::ListPlaylistLinks,
        RequestKind::GetConfig,
        RequestKind::SetConfig,
        RequestKind::Devices,
        RequestKind::Recordings,
        RequestKind::Capture,
        RequestKind::Import,
    ];

    /// Requests every source answers whatever its capabilities: describing and
    /// liveness. They belong to no capability.
    pub fn is_core(self) -> bool {
        matches!(self, RequestKind::Describe | RequestKind::Ping)
    }
}

impl SourceRequest {
    /// The kind of this request.
    pub fn kind(&self) -> RequestKind {
        match self {
            SourceRequest::Describe => RequestKind::Describe,
            SourceRequest::Ping => RequestKind::Ping,
            SourceRequest::GetQueueStatus => RequestKind::GetQueueStatus,
            SourceRequest::Sync => RequestKind::Sync,
            SourceRequest::ListDownloads => RequestKind::ListDownloads,
            SourceRequest::CancelDownload { .. } => RequestKind::CancelDownload,
            SourceRequest::PauseAll => RequestKind::PauseAll,
            SourceRequest::ResumeAll => RequestKind::ResumeAll,
            SourceRequest::ResyncItem { .. } => RequestKind::ResyncItem,
            SourceRequest::CheckItem { .. } => RequestKind::CheckItem,
            SourceRequest::CheckUpdates { .. } => RequestKind::CheckUpdates,
            SourceRequest::GetCheckStatus => RequestKind::GetCheckStatus,
            SourceRequest::ListPlaylists => RequestKind::ListPlaylists,
            SourceRequest::GetPlaylist { .. } => RequestKind::GetPlaylist,
            SourceRequest::ImportPlaylist { .. } => RequestKind::ImportPlaylist,
            SourceRequest::GetImportStatus => RequestKind::GetImportStatus,
            SourceRequest::LinkPlaylist { .. } => RequestKind::LinkPlaylist,
            SourceRequest::UnlinkPlaylist { .. } => RequestKind::UnlinkPlaylist,
            SourceRequest::SyncPlaylist { .. } => RequestKind::SyncPlaylist,
            SourceRequest::GetPlaylistSyncStatus => RequestKind::GetPlaylistSyncStatus,
            SourceRequest::ListPlaylistLinks => RequestKind::ListPlaylistLinks,
            SourceRequest::GetConfig => RequestKind::GetConfig,
            SourceRequest::SetConfig { .. } => RequestKind::SetConfig,
            SourceRequest::Devices(_) => RequestKind::Devices,
            SourceRequest::Recordings(_) => RequestKind::Recordings,
            SourceRequest::Capture(_) => RequestKind::Capture,
            SourceRequest::Import(_) => RequestKind::Import,
        }
    }
}

// ============================================================================
// Describe (ADR-038 §6.5)
// ============================================================================

/// Current version of the description payload.
pub const DESCRIBE_PROTO: u32 = 1;

/// What a source can do. Closed, but a capability this build does not know
/// deserializes to `Unknown`, so a newer source cannot break an older client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Collection sync and downloads.
    Purchases,
    /// Importing the source's playlists.
    PlaylistImport,
    /// Linking and syncing playlists with the source.
    PlaylistSync,
    /// A config page (`GetConfig`, `SetConfig`).
    Config,
    /// Reserved: requests defined by the explore fetch/playback ADR.
    Resolve,
    /// Reserved, as `Resolve`.
    Search,
    /// Reserved, as `Resolve`.
    Fetch,
    /// The removable media attached to the node (`SourceRequest::Devices`).
    Devices,
    /// Importing a recorder's card (`SourceRequest::Recordings`).
    Recordings,
    /// Recording a live input on the node (`SourceRequest::Capture`).
    Capture,
    /// Importing the music of a drive (`SourceRequest::Import`).
    Import,
    /// A capability this build does not know.
    #[serde(other)]
    Unknown,
}

impl Capability {
    /// Every capability this build knows. Not `Unknown`: that is what a build does not know.
    pub const ALL: [Capability; 11] = [
        Capability::Purchases,
        Capability::PlaylistImport,
        Capability::PlaylistSync,
        Capability::Config,
        Capability::Resolve,
        Capability::Search,
        Capability::Fetch,
        Capability::Devices,
        Capability::Recordings,
        Capability::Capture,
        Capability::Import,
    ];

    /// The name this capability has on the wire (its snake_case serialization).
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Purchases => "purchases",
            Capability::PlaylistImport => "playlist_import",
            Capability::PlaylistSync => "playlist_sync",
            Capability::Config => "config",
            Capability::Resolve => "resolve",
            Capability::Search => "search",
            Capability::Fetch => "fetch",
            Capability::Devices => "devices",
            Capability::Recordings => "recordings",
            Capability::Capture => "capture",
            Capability::Import => "import",
            Capability::Unknown => "unknown",
        }
    }

    /// The requests this capability allows. The only definition of that mapping.
    pub fn requests(self) -> &'static [RequestKind] {
        match self {
            Capability::Purchases => &[
                RequestKind::GetQueueStatus,
                RequestKind::Sync,
                RequestKind::ListDownloads,
                RequestKind::CancelDownload,
                RequestKind::PauseAll,
                RequestKind::ResumeAll,
                RequestKind::ResyncItem,
                RequestKind::CheckItem,
                RequestKind::CheckUpdates,
                RequestKind::GetCheckStatus,
            ],
            Capability::PlaylistImport => &[
                RequestKind::ListPlaylists,
                RequestKind::GetPlaylist,
                RequestKind::ImportPlaylist,
                RequestKind::GetImportStatus,
            ],
            Capability::PlaylistSync => &[
                RequestKind::LinkPlaylist,
                RequestKind::UnlinkPlaylist,
                RequestKind::SyncPlaylist,
                RequestKind::GetPlaylistSyncStatus,
                RequestKind::ListPlaylistLinks,
            ],
            Capability::Config => &[RequestKind::GetConfig, RequestKind::SetConfig],
            Capability::Devices => &[RequestKind::Devices],
            Capability::Recordings => &[RequestKind::Recordings],
            Capability::Capture => &[RequestKind::Capture],
            Capability::Import => &[RequestKind::Import],
            // Their requests are defined by a follow-up ADR.
            Capability::Resolve | Capability::Search | Capability::Fetch => &[],
            Capability::Unknown => &[],
        }
    }
}

/// What a source answers to `Describe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDescription {
    pub name: SourceName,
    pub version: String,
    /// Version of this payload (`DESCRIBE_PROTO`).
    pub proto: u32,
    pub capabilities: BTreeSet<Capability>,
    /// The layers the source writes its facts to; may be empty.
    pub writes: BTreeSet<LayerName>,
    /// The form for the source's config; `None` when it has none.
    pub config: Option<ConfigPage>,
}

impl SourceDescription {
    /// Whether the source's capabilities allow `request`.
    pub fn allows(&self, request: &SourceRequest) -> bool {
        self.allows_kind(request.kind())
    }

    /// Whether the source's capabilities allow requests of `kind`.
    pub fn allows_kind(&self, kind: RequestKind) -> bool {
        kind.is_core()
            || self
                .capabilities
                .iter()
                .any(|capability| capability.requests().contains(&kind))
    }

    /// The required config fields `config` has no value for: `ConfigPage::missing` of the
    /// source's page, and nothing for a source with no page. Every client asks this, so a
    /// source is configured the same way everywhere: `missing(config).is_empty()`.
    pub fn missing(&self, config: &SourceConfig) -> Vec<&ConfigField> {
        self.config
            .as_ref()
            .map(|page| page.missing(config))
            .unwrap_or_default()
    }
}

/// A config form: what to ask for, nothing more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigPage {
    pub title: String,
    pub fields: Vec<ConfigField>,
}

impl ConfigPage {
    /// The required fields `config` does not have a value for, in page order.
    ///
    /// This is the only definition of "configured": a source is configured
    /// when `missing()` is empty. A required field is missing unless its state
    /// is `Text(_)` or `Set`; `Unset`, `Unknown` and a key absent from
    /// `config.values` all count as missing. Optional fields never are.
    pub fn missing(&self, config: &SourceConfig) -> Vec<&ConfigField> {
        self.fields
            .iter()
            .filter(|field| {
                field.required
                    && !matches!(
                        config.values.get(&field.key),
                        Some(ConfigFieldState::Text(_) | ConfigFieldState::Set)
                    )
            })
            .collect()
    }
}

/// One field of a config form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigField {
    pub key: ConfigKey,
    pub label: String,
    pub kind: ConfigFieldKind,
    pub required: bool,
}

/// What a config field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigFieldKind {
    /// Plain text, shown back by `GetConfig`.
    Text,
    /// Text that is never shown back.
    Secret,
    /// An uploaded file that is never shown back.
    File,
    /// A kind this build does not know; a client cannot render it.
    #[serde(other)]
    Unknown,
}

/// Why a string is not a config key.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigKeyError {
    #[error("config key is empty")]
    Empty,
    #[error("config key {0:?} must be lowercase letters, digits and underscores")]
    InvalidChar(String),
}

/// Names a config field: lowercase ASCII letters, digits and underscores.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ConfigKey(String);

impl ConfigKey {
    pub fn new(key: impl Into<String>) -> Result<Self, ConfigKeyError> {
        let key = key.into();
        if key.is_empty() {
            return Err(ConfigKeyError::Empty);
        }
        if !key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(ConfigKeyError::InvalidChar(key));
        }
        Ok(Self(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ConfigKey {
    type Error = ConfigKeyError;

    fn try_from(key: String) -> Result<Self, Self::Error> {
        Self::new(key)
    }
}

impl From<ConfigKey> for String {
    fn from(key: ConfigKey) -> Self {
        key.0
    }
}

impl fmt::Display for ConfigKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A value sent with `SetConfig`. One variant per `ConfigFieldKind`.
///
/// `Debug` is written by hand: a secret or a file must never reach a log, and
/// services log their requests.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ConfigValue {
    /// The value of a `Text` field.
    Text(String),
    /// The value of a `Secret` field.
    Secret(String),
    /// The bytes of a `File` field. JSON numbers, which is fine for the small
    /// files a config takes (cookies, tokens).
    File(Vec<u8>),
}

impl fmt::Debug for ConfigValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigValue::Text(text) => f.debug_tuple("Text").field(text).finish(),
            ConfigValue::Secret(_) => f.write_str("Secret(<redacted>)"),
            ConfigValue::File(bytes) => write!(f, "File(<{} bytes>)", bytes.len()),
        }
    }
}

/// What `GetConfig` says about one field. Only text is shown; a secret or a
/// file is reported as set or not.
///
/// Deserializing is lenient: a state this build does not know, with or without
/// data, becomes `Unknown`, so one new state cannot make a whole `GetConfig`
/// reply unreadable. A malformed known state (say `text` without data) also
/// becomes `Unknown`; that is acceptable for state that is only displayed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(from = "WireState")]
pub enum ConfigFieldState {
    Text(String),
    Set,
    Unset,
    /// A state this build does not know, from a newer source.
    Unknown,
}

/// The states this build knows, as they are on the wire.
#[derive(Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum KnownState {
    Text(String),
    Set,
    Unset,
}

/// What `ConfigFieldState` is read as: a known state, or anything else.
#[derive(Deserialize)]
#[serde(untagged)]
enum WireState {
    Known(KnownState),
    Other(serde::de::IgnoredAny),
}

impl From<WireState> for ConfigFieldState {
    fn from(wire: WireState) -> Self {
        match wire {
            WireState::Known(KnownState::Text(text)) => ConfigFieldState::Text(text),
            WireState::Known(KnownState::Set) => ConfigFieldState::Set,
            WireState::Known(KnownState::Unset) => ConfigFieldState::Unset,
            WireState::Other(_) => ConfigFieldState::Unknown,
        }
    }
}

/// The most bytes a source should accept for one config value.
///
/// It limits disk use, not request memory: the transport's receive limit does
/// that. A `File` is JSON-encoded as an array of numbers, up to about 4 bytes
/// per byte of file, so this cap must stay well under NNG's 1 MiB default
/// receive size.
pub const MAX_CONFIG_VALUE_BYTES: usize = 64 * 1024;

/// The current config of a source, by field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceConfig {
    pub values: BTreeMap<ConfigKey, ConfigFieldState>,
}

// ============================================================================
// Response Types
// ============================================================================

/// Responses from a music source service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum SourceResponse {
    /// Pong response to Ping.
    Pong,

    /// The download queue (answer to `GetQueueStatus`).
    QueueStatus(QueueStatus),

    /// Sync started.
    SyncStarted {
        total_items: usize,
        new_items: usize,
    },

    /// List of current downloads.
    Downloads(Vec<DownloadStatus>),

    /// Download cancelled.
    Cancelled { id: DownloadId },

    /// Downloads paused.
    Paused,

    /// Downloads resumed.
    Resumed,

    /// Resync queued for a specific source item.
    ResyncQueued {
        identifier: String,
        tracks_queued: usize,
    },

    /// Result of a CheckItem request.
    ItemChecked {
        identifier: String,
        live_track_count: usize,
        stored_track_count: usize,
        stale: bool,
    },

    /// Result of a ListPlaylists request.
    Playlists(Vec<SourcePlaylistSummary>),

    /// Result of a GetPlaylist request.
    Playlist(SourcePlaylist),

    /// An import job was started.
    ImportStarted { job_id: u64 },

    /// Result of a GetImportStatus request: the current or last job, if any.
    ImportStatus(Option<ImportJobStatus>),

    /// A check-updates job was started.
    CheckStarted { job_id: u64 },

    /// Result of a GetCheckStatus request: the current or last job, if any.
    CheckStatus(Option<CheckJobStatus>),

    /// A playlist was linked.
    PlaylistLinked(PlaylistLinkInfo),

    /// A playlist sync job was started.
    PlaylistSyncStarted { job_id: u64 },

    /// Result of a GetPlaylistSyncStatus request: the current or last job, if any.
    PlaylistSyncStatus(Option<PlaylistSyncJobStatus>),

    /// Result of a ListPlaylistLinks request.
    PlaylistLinks(Vec<PlaylistLinkInfo>),

    /// Result of an unlink: whether a link was dropped.
    PlaylistLinkUpdated { changed: bool },

    /// Result of a Describe request.
    Description(SourceDescription),

    /// Result of a GetConfig request.
    Config(SourceConfig),

    /// The config was stored.
    ConfigSaved,

    /// Result of a `Devices` request.
    Devices(DevicesResponse),

    /// Result of a `Recordings` request.
    Recordings(RecordingsResponse),

    /// Result of a `Capture` request.
    Capture(CaptureResponse),

    /// Result of an `Import` request.
    Import(ImportResponse),

    /// Error response.
    Error(SourceError),
}

// ============================================================================
// Data Types
// ============================================================================

/// Queue state of a source service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum QueueState {
    Active,
    Paused,
}

/// The download queue of a source with the `Purchases` capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueStatus {
    /// Downloads in flight: started and not yet finished.
    pub active: usize,
    /// Downloads waiting for their turn.
    pub queued: usize,
    /// Downloads that finished successfully since the service started.
    /// Cancelled downloads count in neither this nor `failed`.
    pub completed: usize,
    /// Downloads that failed since the service started.
    pub failed: usize,
    /// Whether queued downloads are started (`Active`) or held (`Paused`).
    /// Pausing does not stop new items being queued or a running download
    /// finishing. Says nothing about whether anything is running; see `active`.
    pub state: QueueState,
}

/// Download status for a single item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadStatus {
    pub id: DownloadId,
    pub artist: String,
    pub title: String,
    pub state: DownloadState,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// State of a download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadState {
    /// Waiting to be downloaded.
    Queued,
    /// Currently downloading.
    Downloading,
    /// Processing (extracting, converting, etc.).
    Processing,
    /// Successfully completed.
    Completed,
    /// Failed with error.
    Failed { message: String },
    /// Cancelled by user.
    Cancelled,
}

impl std::fmt::Display for DownloadState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadState::Queued => write!(f, "queued"),
            DownloadState::Downloading => write!(f, "downloading"),
            DownloadState::Processing => write!(f, "processing"),
            DownloadState::Completed => write!(f, "completed"),
            DownloadState::Failed { message } => write!(f, "failed: {}", message),
            DownloadState::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// Summary of a playlist on a source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourcePlaylistSummary {
    pub id: SourcePlaylistId,
    pub title: String,
    pub url: String,
    pub slug: String,
    pub track_count: u32,
    pub is_private: bool,
}

/// A full playlist from a source, tracks in source order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourcePlaylist {
    pub id: SourcePlaylistId,
    pub title: String,
    pub url: String,
    pub total_count: u32,
    pub tracks: Vec<SourcePlaylistTrack>,
}

/// A single track within a source playlist.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourcePlaylistTrack {
    pub position: u32,
    pub source_track_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: f64,
    pub owned: bool,
}

/// Phase of a server-side playlist import job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportPhase {
    /// Fetching the playlist from the source.
    Fetching,
    /// Matching playlist tracks against the library.
    Matching,
    /// Syncing the collection and waiting for queued downloads.
    Syncing,
    /// Matching again after downloads finished.
    Rematching,
    /// Writing the playlist.
    Writing,
    /// Finished successfully, with what the job did.
    Done(ImportResult),
    /// Aborted with an error.
    Failed { message: String },
}

/// How a finished import job ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportResult {
    /// The playlist was written.
    Written(ImportWritten),
    /// Dry run: this many tracks would have been written. Never zero; a dry
    /// run without matches is `NothingMatched`.
    DryRun { would_write: u32 },
    /// No track matched definitively, so nothing was written (an existing
    /// playlist is never replaced with an empty one).
    NothingMatched,
}

/// Progress of the downloads queued by the sync an import job triggered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSyncProgress {
    pub queued: u32,
    pub completed: u32,
    pub failed: u32,
    /// Why the wait for the downloads ended; `None` while still waiting.
    pub ended: Option<SyncWaitEnd>,
}

/// Why an import stopped waiting for its downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncWaitEnd {
    /// Every download completed, failed or was cancelled.
    AllFinished,
    /// Downloads were paused, so the rest were not fetched.
    Paused,
    /// The time limit passed first.
    TimedOut,
}

/// Result of matching one playlist track against the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ImportTrackOutcome {
    /// Exactly one library track matched.
    Matched { hash: String },
    /// Several library tracks matched; every candidate is written, side by
    /// side, for the user to prune.
    Ambiguous { candidates: Vec<String> },
    /// Artist and title match but the duration is outside tolerance
    /// (probably a different version); never written.
    DurationMismatch {
        hash: String,
        library_secs: u32,
        source_secs: u32,
    },
    /// No library match. `not_owned` is true when the user does not own
    /// the track on the source, so a sync cannot fetch it.
    Missing { not_owned: bool },
}

/// Match report line for one playlist track, in source order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportTrackReport {
    pub position: u32,
    pub artist: String,
    pub title: String,
    pub outcome: ImportTrackOutcome,
}

/// Outcome of writing the playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportWritten {
    /// False when an existing playlist was replaced.
    pub created: bool,
    pub tracks: u32,
}

/// Status of a playlist import job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportJobStatus {
    pub job_id: u64,
    /// Request metadata: whether the job was asked not to write. The outcome
    /// is in `phase` (`ImportPhase::Done`).
    pub dry_run: bool,
    pub playlist_title: Option<String>,
    pub target_name: Option<String>,
    pub total_count: Option<u32>,
    pub phase: ImportPhase,
    pub tracks: Vec<ImportTrackReport>,
    pub sync: Option<ImportSyncProgress>,
}

/// Phase of a check-updates job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckPhase {
    /// Fetching the source collection (once per job).
    FetchingCollection,
    /// Checking the items one by one.
    Checking,
    /// Every item has a result.
    Done,
    /// Aborted before every item was checked.
    Failed { message: String },
}

/// How checking one item ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemCheckOutcome {
    /// The library has as many tracks as the source.
    UpToDate { track_count: usize },
    /// The source has more tracks than the library.
    Stale {
        live_track_count: usize,
        stored_track_count: usize,
    },
    /// The item is not in this source's collection.
    NotInCollection,
    /// The item could not be checked (never reported as up to date).
    Failed { reason: String },
}

/// The result for one item of a check-updates job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCheckResult {
    pub identifier: String,
    pub outcome: ItemCheckOutcome,
}

/// Status of a check-updates job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckJobStatus {
    pub job_id: u64,
    /// How many items the job was asked to check.
    pub total: usize,
    pub phase: CheckPhase,
    /// Results so far, in request order.
    pub results: Vec<ItemCheckResult>,
}

/// A source playlist item the library cannot match yet (ADR-032 §4): waiting
/// to be added once it resolves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPlaylistTrack {
    pub source_track_id: String,
    pub title: String,
    pub artist: String,
}

/// A link between a local playlist and a source playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistLinkInfo {
    pub local: PlaylistName,
    /// The source playlist as linked: a slug or a URL.
    pub source: String,
    /// Items of the source playlist the library cannot match yet, in source order.
    pub pending: Vec<PendingPlaylistTrack>,
    /// Unix seconds of the last completed sync; `None` before the first.
    pub last_synced: Option<u64>,
    /// The source playlist's stable id, which a listing carries as the
    /// summary's `id` whatever spelling the URL has. `None` for a link made
    /// before ids were kept, until its next link or sync.
    #[serde(default)]
    pub source_id: Option<SourcePlaylistId>,
}

/// What it takes to undo a sync with `PlaylistRevert` (ADR-027).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistUndo {
    /// The version the sync left the playlist at.
    pub version: PlaylistVersion,
    /// The playlist as it was before the sync.
    pub previous: StoredPlaylist,
}

/// What one sync did to the local playlist, in counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSyncReport {
    pub local: PlaylistName,
    pub added: u32,
    pub removed: u32,
    pub moved: u32,
    /// Source items still unmatched after the sync.
    pub pending: u32,
    /// Present exactly when the sync wrote the playlist.
    pub undo: Option<PlaylistUndo>,
}

/// Phase of a playlist sync job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaylistSyncPhase {
    /// Fetching the playlist from the source.
    Fetching,
    /// Matching its tracks against the library.
    Matching,
    /// Syncing the collection and waiting for queued downloads.
    Syncing,
    /// Matching again after downloads finished.
    Rematching,
    /// Merging into the local playlist.
    Merging,
    /// Finished successfully, with what the sync did.
    Done(PlaylistSyncReport),
    /// Aborted with an error.
    Failed { message: String },
}

impl PlaylistSyncPhase {
    /// Whether the job has ended (Done or Failed).
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            PlaylistSyncPhase::Done(_) | PlaylistSyncPhase::Failed { .. }
        )
    }
}

/// Status of a playlist sync job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSyncJobStatus {
    pub job_id: u64,
    pub local: PlaylistName,
    pub phase: PlaylistSyncPhase,
    /// Progress of the downloads the sync waits for, as in an import.
    pub sync: Option<ImportSyncProgress>,
}

impl CheckPhase {
    /// Whether the job has ended (Done or Failed).
    pub fn is_finished(&self) -> bool {
        matches!(self, CheckPhase::Done | CheckPhase::Failed { .. })
    }
}

// ============================================================================
// Error Types
// ============================================================================

/// Typed errors returned by a source service.
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
pub enum SourceError {
    #[error("not authenticated: {message}")]
    NotAuthenticated { message: String },

    #[error("sync failed: {message}")]
    SyncFailed { message: String },

    #[error("download failed: {id} - {message}")]
    DownloadFailed { id: DownloadId, message: String },

    #[error("rate limited, retry after {retry_after_secs} seconds")]
    RateLimited { retry_after_secs: u64 },

    #[error("internal error: {message}")]
    Internal { message: String },

    #[error("item not found: {identifier}")]
    ItemNotFound { identifier: String },

    #[error("check failed for {identifier}: {reason}")]
    CheckFailed { identifier: String, reason: String },

    /// The source does not support the requested operation.
    #[error("unsupported request: {request}")]
    Unsupported { request: String },

    /// The request is understood but its arguments are invalid
    /// (for example an unusable playlist name).
    #[error("invalid request: {message}")]
    InvalidRequest { message: String },

    /// A playlist import job is already running.
    #[error("import already running: job {job_id}")]
    ImportInProgress { job_id: u64 },

    /// A check-updates job is already running.
    #[error("check already running: job {job_id}")]
    CheckInProgress { job_id: u64 },

    /// A playlist sync job is already running.
    #[error("playlist sync already running: job {job_id}")]
    SyncInProgress { job_id: u64 },

    /// The local playlist is not linked to a source playlist (ADR-032 §8).
    #[error("playlist {name} is not linked")]
    PlaylistNotLinked { name: PlaylistName },
}

impl SourceError {
    /// Build an `Unsupported` error naming the request.
    pub fn unsupported(request: impl Into<String>) -> Self {
        Self::Unsupported {
            request: request.into(),
        }
    }
}

// ============================================================================
// Refusals (ADR-049 §7.2)
// ============================================================================

/// What kind of "no" a refusal is, whatever protocol said it. Closed; a kind this build does not
/// know reads as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    /// The request's values cannot be used.
    Invalid,
    /// What the request names does not exist.
    NotFound,
    /// The node's state does not allow it now; something must change first.
    Conflict,
    /// A job holds what the request needs; the same request later may work.
    Busy,
    /// Something the source needs is not there (the library, a service). A missing card or
    /// device is `Conflict`: a person must act, retrying won't help.
    Unavailable,
    /// Not allowed.
    Forbidden,
    /// The request is too big.
    TooLarge,
    /// The node's storage is too full.
    NoSpace,
    /// The source's login is missing or expired.
    Unauthenticated,
    /// Asked too often (upstream).
    RateLimited,
    /// The source failed.
    Failed,
    #[serde(other)]
    Unknown,
}

/// A refused request, as every client sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub kind: RefusalKind,
    /// The protocol error's `Display`.
    pub message: String,
    /// The protocol error as it serializes. Always an object: an error that does not serialize
    /// to one (or at all) is `{}`.
    pub detail: serde_json::Value,
    /// How long to wait before asking again, when the refusal says.
    pub retry_after: Option<std::time::Duration>,
}

impl Refusal {
    fn of(kind: RefusalKind, error: &(impl fmt::Display + Serialize)) -> Self {
        let detail = match serde_json::to_value(error) {
            Ok(detail @ serde_json::Value::Object(_)) => detail,
            _ => serde_json::json!({}),
        };
        Refusal {
            kind,
            message: error.to_string(),
            detail,
            retry_after: None,
        }
    }
}

impl SourceResponse {
    /// The refusal this answer is, or `None` for anything else. A job that ended badly (a status
    /// whose phase is `Failed`) is a status read successfully, not a refusal: the request was
    /// carried out.
    ///
    /// One exhaustive `match` over every answer and over every error enum an answer carries (no
    /// `_` arm), so a new answer or error variant does not compile until it is classified.
    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            SourceResponse::Error(error) => Some(error.refusal()),
            SourceResponse::Devices(response) => match response {
                DevicesResponse::Error { error } => Some(Refusal::of(devices_kind(error), error)),
                DevicesResponse::Devices { .. }
                | DevicesResponse::DeviceStatus { .. }
                | DevicesResponse::Registered { .. }
                | DevicesResponse::Ejected { .. } => None,
            },
            SourceResponse::Import(response) => match response {
                ImportResponse::Refused { error } => Some(Refusal::of(import_kind(error), error)),
                ImportResponse::Status { .. } | ImportResponse::Page { .. } => None,
            },
            SourceResponse::Capture(response) => match response {
                CaptureResponse::Error { error } => Some(Refusal::of(capture_kind(error), error)),
                CaptureResponse::Status { .. }
                | CaptureResponse::Stopped { .. }
                | CaptureResponse::Inputs { .. } => None,
            },
            SourceResponse::Recordings(response) => match response {
                RecordingsResponse::Error { error } => {
                    Some(Refusal::of(recordings_import_kind(error), error))
                }
                RecordingsResponse::MetadataRefused { error } => {
                    Some(Refusal::of(metadata_kind(error), error))
                }
                RecordingsResponse::BinRefused { error } => {
                    Some(Refusal::of(bin_kind(error), error))
                }
                RecordingsResponse::RenderRefused { error } => {
                    Some(Refusal::of(render_kind(error), error))
                }
                RecordingsResponse::AdoptRefused { error } => {
                    Some(Refusal::of(adopt_kind(error), error))
                }
                RecordingsResponse::ImportStatus { .. }
                | RecordingsResponse::MetadataSet { .. }
                | RecordingsResponse::Binned { .. }
                | RecordingsResponse::Restored { .. }
                | RecordingsResponse::Purged { .. }
                | RecordingsResponse::BinEmptied { .. }
                | RecordingsResponse::RenderStatus { .. }
                | RecordingsResponse::CaptureAdopting { .. }
                | RecordingsResponse::PendingCaptures { .. } => None,
            },
            SourceResponse::Pong
            | SourceResponse::QueueStatus(_)
            | SourceResponse::SyncStarted { .. }
            | SourceResponse::Downloads(_)
            | SourceResponse::Cancelled { .. }
            | SourceResponse::Paused
            | SourceResponse::Resumed
            | SourceResponse::ResyncQueued { .. }
            | SourceResponse::ItemChecked { .. }
            | SourceResponse::Playlists(_)
            | SourceResponse::Playlist(_)
            | SourceResponse::ImportStarted { .. }
            | SourceResponse::ImportStatus(_)
            | SourceResponse::CheckStarted { .. }
            | SourceResponse::CheckStatus(_)
            | SourceResponse::PlaylistLinked(_)
            | SourceResponse::PlaylistSyncStarted { .. }
            | SourceResponse::PlaylistSyncStatus(_)
            | SourceResponse::PlaylistLinks(_)
            | SourceResponse::PlaylistLinkUpdated { .. }
            | SourceResponse::Description(_)
            | SourceResponse::Config(_)
            | SourceResponse::ConfigSaved => None,
        }
    }
}

impl SourceError {
    /// This error as a refusal: its kind, sentence and serialization, and for a rate limit how
    /// long to wait.
    pub fn refusal(&self) -> Refusal {
        use RefusalKind as K;
        let kind = match self {
            SourceError::NotAuthenticated { .. } => K::Unauthenticated,
            SourceError::RateLimited { .. } => K::RateLimited,
            SourceError::ItemNotFound { .. } => K::NotFound,
            SourceError::InvalidRequest { .. } => K::Invalid,
            SourceError::ImportInProgress { .. }
            | SourceError::CheckInProgress { .. }
            | SourceError::SyncInProgress { .. } => K::Busy,
            SourceError::PlaylistNotLinked { .. } => K::Conflict,
            SourceError::SyncFailed { .. }
            | SourceError::DownloadFailed { .. }
            | SourceError::Internal { .. }
            | SourceError::CheckFailed { .. }
            | SourceError::Unsupported { .. } => K::Failed,
        };
        let mut refusal = Refusal::of(kind, self);
        if let SourceError::RateLimited { retry_after_secs } = self {
            refusal.retry_after = Some(std::time::Duration::from_secs(*retry_after_secs));
        }
        refusal
    }
}

fn devices_kind(error: &usb_protocol::DevicesError) -> RefusalKind {
    use usb_protocol::DevicesError as E;
    use RefusalKind as K;
    match error {
        E::NotFound { .. } => K::NotFound,
        E::Ambiguous { .. } | E::Unreadable { .. } | E::NotRegistrable { .. } => K::Invalid,
        E::Conflict { .. } | E::AlreadyRegistered { .. } => K::Conflict,
        E::Busy { .. } => K::Busy,
        E::MarkerNotWritten { .. } | E::RegistryNotSaved { .. } | E::EjectFailed { .. } => {
            K::Failed
        }
    }
}

fn import_kind(error: &usb_protocol::ImportRefusal) -> RefusalKind {
    use usb_protocol::ImportRefusal as E;
    use RefusalKind as K;
    match error {
        E::Device { cause } => devices_kind(cause),
        E::Busy { .. } | E::NotReady => K::Busy,
        E::Unusable { .. } => K::Invalid,
        E::NoPlan | E::Stale { .. } | E::NotRekordbox => K::Conflict,
        E::Unsupported { .. } => K::Unavailable,
        E::UnknownPlaylist { .. } => K::NotFound,
        E::Unknown => K::Unknown,
    }
}

fn capture_kind(error: &capture_protocol::CaptureError) -> RefusalKind {
    use capture_protocol::CaptureError as E;
    use RefusalKind as K;
    match error {
        E::AlreadyRecording | E::NotRecording | E::SinkAtOtherRate { .. } => K::Conflict,
        E::NoInput
        | E::SeveralInputs { .. }
        | E::NoSuchInput { .. }
        | E::UnsupportedFormat { .. } => K::Invalid,
        E::NotEnoughSpace { .. } => K::NoSpace,
        E::Failed { .. } => K::Failed,
    }
}

fn recordings_import_kind(error: &recordings_protocol::ImportError) -> RefusalKind {
    use recordings_protocol::ImportError as E;
    use RefusalKind as K;
    match error {
        // The node's state: attach or register a card first.
        E::NoRecorderAttached
        | E::NotRegistered { .. }
        | E::CardRemoved
        | E::MediumChanged
        | E::MarkerMismatch
        | E::RestorePartsMissing { .. }
        | E::NotPurged { .. } => K::Conflict,
        E::SeveralRecordersAttached { .. } => K::Invalid,
        E::AlreadyRunning | E::RenderRunning | E::BinBusy => K::Busy,
        E::TakeNotOnCard { .. } => K::NotFound,
        E::NotEnoughSpace { .. } => K::NoSpace,
        E::ReadFailed { .. }
        | E::CopyMismatch { .. }
        | E::NotRestored { .. }
        | E::Environment { .. } => K::Failed,
        E::Library { .. } => K::Unavailable,
        E::Unknown => K::Unknown,
    }
}

fn metadata_kind(error: &recordings_protocol::MetadataError) -> RefusalKind {
    use recordings_protocol::MetadataError as E;
    use RefusalKind as K;
    match error {
        E::RecordingNotFound { .. } | E::CoverNotFound { .. } => K::NotFound,
        E::NothingToSet => K::Invalid,
        E::Library { .. } => K::Unavailable,
    }
}

fn bin_kind(error: &recordings_protocol::BinError) -> RefusalKind {
    use recordings_protocol::BinError as E;
    use RefusalKind as K;
    match error {
        E::NotFound { .. } => K::NotFound,
        E::NotBinned { .. } | E::PurgedNeedsCard { .. } => K::Conflict,
        E::JobRunning => K::Busy,
        E::PurgeFailed { .. } => K::Failed,
        E::Library { .. } => K::Unavailable,
        E::Unknown => K::Unknown,
    }
}

fn render_kind(error: &recordings_protocol::RenderError) -> RefusalKind {
    use recordings_protocol::RenderError as E;
    use RefusalKind as K;
    match error {
        E::AlreadyRunning | E::ImportRunning | E::BinBusy => K::Busy,
        E::RecordingNotFound { .. } => K::NotFound,
        // A recording that is there names a cover the node does not hold: the node is
        // inconsistent, not the request wrong (unlike `MetadataError::CoverNotFound`, where the
        // caller names the cover).
        E::CoverNotFound { .. } => K::Failed,
        // `TooLarge` is a limit of the output format, not a request that is too big.
        E::NoParts
        | E::PartNotReady { .. }
        | E::CoverUnsupported { .. }
        | E::TooLarge { .. }
        | E::Unrenderable { .. } => K::Invalid,
        E::Library { .. } => K::Unavailable,
        E::Environment { .. } => K::Failed,
    }
}

fn adopt_kind(error: &recordings_protocol::AdoptError) -> RefusalKind {
    use recordings_protocol::AdoptError as E;
    use RefusalKind as K;
    match error {
        E::NotFound { .. } => K::NotFound,
        E::StillRecording { .. } | E::AlreadyAdopted { .. } => K::Conflict,
        E::JobRunning => K::Busy,
        E::Failed { .. } => K::Failed,
        E::LibraryUnavailable { .. } => K::Unavailable,
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};
    use std::time::Duration;

    const ID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";
    const HASH: &str = "sha256:0101010101010101010101010101010101010101010101010101010101010101";

    fn answer(value: Value) -> SourceResponse {
        serde_json::from_value(value).unwrap_or_else(|e| panic!("not an answer: {e}"))
    }

    fn source(error: Value) -> Value {
        json!({"type": "Error", "data": error})
    }

    fn devices(error: Value) -> Value {
        json!({"type": "Devices", "data": {"op": "Error", "error": error}})
    }

    fn import(error: Value) -> Value {
        json!({"type": "Import", "data": {"op": "Refused", "error": error}})
    }

    fn capture(error: Value) -> Value {
        json!({"type": "Capture", "data": {"op": "Error", "error": error}})
    }

    fn recordings(op: &str, error: Value) -> Value {
        json!({"type": "Recordings", "data": {"op": op, "error": error}})
    }

    fn message(text: &str) -> Value {
        json!({ "message": text })
    }

    /// Every error variant of every protocol an answer carries, with the kind it is.
    fn table() -> Vec<(Value, RefusalKind)> {
        use RefusalKind::*;
        let session = json!("session-1");
        let take = json!("260302_0090.wav");
        let mut rows: Vec<(Value, RefusalKind)> = vec![
            // SourceError
            (
                source(json!({"NotAuthenticated": message("x")})),
                Unauthenticated,
            ),
            (source(json!({"SyncFailed": message("x")})), Failed),
            (
                source(json!({"DownloadFailed": {"id": "p1", "message": "x"}})),
                Failed,
            ),
            (
                source(json!({"RateLimited": {"retry_after_secs": 60}})),
                RateLimited,
            ),
            (source(json!({"Internal": message("x")})), Failed),
            (
                source(json!({"ItemNotFound": {"identifier": "p1"}})),
                NotFound,
            ),
            (
                source(json!({"CheckFailed": {"identifier": "p1", "reason": "x"}})),
                Failed,
            ),
            (source(json!({"Unsupported": {"request": "x"}})), Failed),
            (source(json!({"InvalidRequest": message("x")})), Invalid),
            (source(json!({"ImportInProgress": {"job_id": 1}})), Busy),
            (source(json!({"CheckInProgress": {"job_id": 1}})), Busy),
            (source(json!({"SyncInProgress": {"job_id": 1}})), Busy),
            (
                source(json!({"PlaylistNotLinked": {"name": "friday"}})),
                Conflict,
            ),
            // DevicesError
            (
                devices(json!({"error": "not_found", "device": "sda1"})),
                NotFound,
            ),
            (
                devices(
                    json!({"error": "ambiguous", "device": "usb", "candidates": ["sda1", "sdb1"]}),
                ),
                Invalid,
            ),
            (
                devices(
                    json!({"error": "unreadable", "device": "sda1", "cause": {"cause": "no_medium"}}),
                ),
                Invalid,
            ),
            (
                devices(
                    json!({"error": "not_registrable", "device": "sda1", "content": "rekordbox_stick"}),
                ),
                Invalid,
            ),
            (
                devices(json!({"error": "conflict", "device": "sda1", "id": ID})),
                Conflict,
            ),
            (
                devices(json!({
                    "error": "already_registered", "device": "sda1", "id": ID,
                    "name": "DR-40X", "role": {"role": "recordings"}
                })),
                Conflict,
            ),
            (
                devices(json!({"error": "marker_not_written", "device": "sda1", "message": "x"})),
                Failed,
            ),
            (
                devices(json!({"error": "registry_not_saved", "message": "x"})),
                Failed,
            ),
            (
                devices(json!({"error": "busy", "device": "sda1", "what": "an import"})),
                Busy,
            ),
            (
                devices(json!({"error": "eject_failed", "device": "sda1", "message": "x"})),
                Failed,
            ),
            // ImportRefusal
            (
                import(
                    json!({"error": "device", "cause": {"error": "not_found", "device": "sda1"}}),
                ),
                NotFound,
            ),
            (
                import(
                    json!({"error": "device", "cause": {"error": "busy", "device": "sda1", "what": "x"}}),
                ),
                Busy,
            ),
            (
                import(
                    json!({"error": "device", "cause": {"error": "registry_not_saved", "message": "x"}}),
                ),
                Failed,
            ),
            (
                import(
                    json!({"error": "device", "cause": {"error": "not_registrable", "device": "sda1", "content": "rekordbox_stick"}}),
                ),
                Invalid,
            ),
            (
                import(json!({"error": "busy", "running": "a render"})),
                Busy,
            ),
            (
                import(json!({"error": "unusable", "message": "x"})),
                Invalid,
            ),
            (import(json!({"error": "no_plan"})), Conflict),
            (import(json!({"error": "not_ready"})), Busy),
            (import(json!({"error": "stale", "message": "x"})), Conflict),
            // CaptureError
            (capture(json!({"kind": "already_recording"})), Conflict),
            (capture(json!({"kind": "not_recording"})), Conflict),
            (capture(json!({"kind": "no_input"})), Invalid),
            (
                capture(json!({"kind": "several_inputs", "names": ["a", "b"]})),
                Invalid,
            ),
            (
                capture(json!({"kind": "no_such_input", "name": "a"})),
                Invalid,
            ),
            (
                capture(json!({"kind": "unsupported_format", "message": "x"})),
                Invalid,
            ),
            (
                capture(json!({"kind": "not_enough_space", "free": 1, "needed": 2})),
                NoSpace,
            ),
            (
                capture(
                    json!({"kind": "sink_at_other_rate", "sink": "s", "sink_rate": 44100, "rate": 96000}),
                ),
                Conflict,
            ),
            (capture(json!({"kind": "failed", "message": "x"})), Failed),
        ];
        let mut recordings_rows = |op: &str, cases: Vec<(Value, RefusalKind)>| {
            rows.extend(
                cases
                    .into_iter()
                    .map(|(error, kind)| (recordings(op, error), kind)),
            );
        };
        // ImportError
        recordings_rows(
            "Error",
            vec![
                (json!({"error": "no_recorder_attached"}), Conflict),
                (
                    json!({"error": "several_recorders_attached", "devices": ["sda1", "sdb1"]}),
                    Invalid,
                ),
                (
                    json!({"error": "not_registered", "device": "sda1"}),
                    Conflict,
                ),
                (json!({"error": "already_running"}), Busy),
                (json!({"error": "render_running"}), Busy),
                (json!({"error": "bin_busy"}), Busy),
                (json!({"error": "take_not_on_card", "take": take}), NotFound),
                (
                    json!({"error": "not_enough_space", "need": 2, "free": 1}),
                    NoSpace,
                ),
                (json!({"error": "card_removed"}), Conflict),
                (json!({"error": "medium_changed"}), Conflict),
                (json!({"error": "marker_mismatch"}), Conflict),
                (
                    json!({"error": "read_failed", "name": "a.wav", "cause": "x"}),
                    Failed,
                ),
                (json!({"error": "copy_mismatch", "name": "a.wav"}), Failed),
                (
                    json!({"error": "restore_parts_missing", "recording": ID, "missing": ["a.wav"]}),
                    Conflict,
                ),
                (
                    json!({"error": "not_restored", "recording": ID, "causes": ["x"]}),
                    Failed,
                ),
                (json!({"error": "not_purged", "recording": ID}), Conflict),
                (json!({"error": "library", "message": "x"}), Unavailable),
                (json!({"error": "environment", "message": "x"}), Failed),
                (json!({"error": "from_the_future"}), Unknown),
            ],
        );
        // MetadataError
        recordings_rows(
            "MetadataRefused",
            vec![
                (json!({"error": "recording_not_found", "id": ID}), NotFound),
                (json!({"error": "nothing_to_set"}), Invalid),
                (json!({"error": "cover_not_found", "hash": HASH}), NotFound),
                (json!({"error": "library", "message": "x"}), Unavailable),
            ],
        );
        // BinError
        recordings_rows(
            "BinRefused",
            vec![
                (json!({"error": "not_found", "id": ID}), NotFound),
                (json!({"error": "not_binned", "id": ID}), Conflict),
                (json!({"error": "job_running"}), Busy),
                (json!({"error": "purged_needs_card", "id": ID}), Conflict),
                (
                    json!({"error": "purge_failed", "recording": ID, "message": "x"}),
                    Failed,
                ),
                (json!({"error": "library", "message": "x"}), Unavailable),
                (json!({"error": "from_the_future"}), Unknown),
            ],
        );
        // RenderError
        recordings_rows(
            "RenderRefused",
            vec![
                (json!({"error": "already_running"}), Busy),
                (json!({"error": "import_running"}), Busy),
                (json!({"error": "bin_busy"}), Busy),
                (json!({"error": "recording_not_found", "id": ID}), NotFound),
                (json!({"error": "no_parts"}), Invalid),
                (
                    json!({"error": "part_not_ready", "take": HASH, "reason": "x"}),
                    Invalid,
                ),
                // The recording is there but its cover is not: the node's own inconsistency.
                (json!({"error": "cover_not_found", "hash": HASH}), Failed),
                (
                    json!({"error": "cover_unsupported", "format": "wav"}),
                    Invalid,
                ),
                (
                    json!({"error": "too_large", "format": "wav", "size": 5_000_000_000u64}),
                    Invalid,
                ),
                (json!({"error": "unrenderable", "message": "x"}), Invalid),
                (json!({"error": "library", "message": "x"}), Unavailable),
                (json!({"error": "environment", "message": "x"}), Failed),
            ],
        );
        // AdoptError
        recordings_rows(
            "AdoptRefused",
            vec![
                (json!({"error": "not_found", "session": session}), NotFound),
                (
                    json!({"error": "still_recording", "session": session}),
                    Conflict,
                ),
                (
                    json!({"error": "already_adopted", "session": session, "recording": ID}),
                    Conflict,
                ),
                (json!({"error": "job_running"}), Busy),
                (json!({"error": "failed", "message": "x"}), Failed),
                (
                    json!({"error": "library_unavailable", "message": "x"}),
                    Unavailable,
                ),
            ],
        );
        rows
    }

    #[test]
    fn every_error_variant_of_every_protocol_has_its_kind() {
        let rows = table();
        // 13 source + 10 devices + 9 import (one per cause kind it forwards) + 9 capture + 19 + 4
        // + 7 + 12 + 6 recordings.
        assert_eq!(rows.len(), 89);
        for (value, kind) in rows {
            let refusal = answer(value.clone())
                .refusal()
                .unwrap_or_else(|| panic!("{value} is a refusal"));
            assert_eq!(refusal.kind, kind, "{value}");
        }
    }

    #[test]
    fn detail_is_the_error_as_it_serializes_and_message_is_its_sentence() {
        let error = json!({"error": "busy", "device": "sda1", "what": "an import"});
        let refusal = answer(devices(error.clone())).refusal().unwrap();
        assert_eq!(refusal.detail, error);
        assert_eq!(
            refusal.message,
            "cannot eject sda1 now: an import is still running; try again in a moment"
        );
        assert_eq!(refusal.retry_after, None);

        // A device cause is wrapped by the import refusal, which is what serializes.
        let error = json!({"error": "device", "cause": {"error": "not_found", "device": "sda1"}});
        let refusal = answer(import(error.clone())).refusal().unwrap();
        assert_eq!(refusal.detail, error);
        assert_eq!(refusal.message, "no attached device is named sda1");
        assert_eq!(refusal.kind, RefusalKind::NotFound);
    }

    #[test]
    fn rekordbox_import_refusals_have_their_kind_and_sentence() {
        let cases = [
            (
                json!({"error": "unsupported", "what": "read a stick"}),
                RefusalKind::Unavailable,
                "this node cannot read a stick yet",
            ),
            (
                json!({"error": "not_rekordbox"}),
                RefusalKind::Conflict,
                "that plan is not a rekordbox plan",
            ),
            (
                json!({"error": "unknown_playlist", "id": ["Sets", "Warm"]}),
                RefusalKind::NotFound,
                "the plan has no playlist Sets/Warm",
            ),
            (
                json!({"error": "from_a_newer_node"}),
                RefusalKind::Unknown,
                "the node refused the request",
            ),
        ];
        for (error, kind, sentence) in cases {
            let refusal = answer(import(error.clone()))
                .refusal()
                .unwrap_or_else(|| panic!("{error} is a refusal"));
            assert_eq!(refusal.kind, kind, "{error}");
            assert_eq!(refusal.message, sentence, "{error}");
        }
    }

    #[test]
    fn a_plan_page_is_not_a_refusal() {
        let page = SourceResponse::Import(usb_protocol::ImportResponse::Page {
            plan_id: usb_protocol::PlanId::new(1),
            section: usb_protocol::PlanSection::Orphaned,
            offset: 0,
            rows: usb_protocol::PlanRows::Orphaned(usb_protocol::Page {
                total: 0,
                items: vec![],
            }),
        });
        assert_eq!(page.refusal(), None);
    }

    #[test]
    fn a_rate_limit_carries_its_retry_after() {
        let refusal = SourceResponse::Error(SourceError::RateLimited {
            retry_after_secs: 60,
        })
        .refusal()
        .unwrap();
        assert_eq!(refusal.kind, RefusalKind::RateLimited);
        assert_eq!(refusal.retry_after, Some(Duration::from_secs(60)));
        assert_eq!(
            refusal.detail,
            json!({"RateLimited": {"retry_after_secs": 60}})
        );
    }

    #[test]
    fn a_success_is_not_a_refusal() {
        let successes = [
            json!({"type": "Pong"}),
            json!({"type": "Paused"}),
            json!({"type": "Resumed"}),
            json!({"type": "ConfigSaved"}),
            json!({"type": "SyncStarted", "data": {"total_items": 1, "new_items": 1}}),
            json!({"type": "ImportStarted", "data": {"job_id": 1}}),
            json!({"type": "ImportStatus", "data": null}),
            json!({"type": "Devices", "data": {"op": "Devices", "devices": []}}),
            json!({"type": "Devices", "data": {"op": "Ejected", "device": "sda1", "name": "M"}}),
            json!({"type": "Import", "data": {"op": "Status", "status": null}}),
            json!({"type": "Capture", "data": {"op": "Inputs", "inputs": []}}),
            json!({"type": "Recordings", "data": {"op": "Binned", "id": ID}}),
            json!({"type": "Recordings", "data": {"op": "MetadataSet", "id": ID}}),
            json!({"type": "Recordings", "data": {"op": "CaptureAdopting", "session": "s1"}}),
            json!({"type": "Recordings", "data": {"op": "ImportStatus", "status": {"state": "idle"}}}),
            json!({"type": "Recordings", "data": {"op": "RenderStatus", "status": {"state": "idle"}}}),
        ];
        for value in successes {
            assert_eq!(answer(value.clone()).refusal(), None, "{value}");
        }
    }

    #[test]
    fn a_job_that_ended_badly_is_a_status_not_a_refusal() {
        let progress = json!({
            "files_done": 0, "files_total": 0, "bytes_done": 0, "bytes_total": 0,
            "bytes_per_sec": 0, "current": null, "converting": 0, "cache_hits": 0
        });
        let failed = [
            json!({"type": "ImportStatus", "data": {
                "job_id": 1, "dry_run": false, "playlist_title": null, "target_name": null,
                "total_count": null, "phase": {"Failed": {"message": "x"}},
                "tracks": [], "sync": null
            }}),
            json!({"type": "CheckStatus", "data": {
                "job_id": 1, "total": 1, "phase": {"Failed": {"message": "x"}}, "results": []
            }}),
            json!({"type": "PlaylistSyncStatus", "data": {
                "job_id": 1, "local": "friday", "phase": {"Failed": {"message": "x"}}, "sync": null
            }}),
            json!({"type": "Import", "data": {"op": "Status", "status": {
                "phase": "failed", "device": "sda2", "label": "MUSIC", "note": null,
                "plan_id": null, "progress": progress, "plan": null, "imported": 0,
                "failed": 0, "failures": [], "error": "x"
            }}}),
            json!({"type": "Recordings", "data": {"op": "ImportStatus", "status": {
                "state": "failed", "error": {"error": "card_removed"}, "progress": null
            }}}),
            json!({"type": "Recordings", "data": {"op": "RenderStatus", "status": {
                "state": "failed", "error": {"error": "no_parts"}, "progress": null
            }}}),
        ];
        for value in failed {
            assert_eq!(answer(value.clone()).refusal(), None, "{value}");
        }
    }

    #[test]
    fn a_kind_this_build_does_not_know_reads_as_unknown() {
        let kind: RefusalKind = serde_json::from_value(json!("from_the_future")).unwrap();
        assert_eq!(kind, RefusalKind::Unknown);
        assert_eq!(
            serde_json::to_value(RefusalKind::RateLimited).unwrap(),
            json!("rate_limited")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_capability_names_itself_as_it_serializes() {
        for capability in Capability::ALL.into_iter().chain([Capability::Unknown]) {
            assert_eq!(
                serde_json::to_value(capability).unwrap(),
                serde_json::json!(capability.as_str())
            );
        }
    }

    #[test]
    fn allows_kind_is_what_allows_asks() {
        let description = SourceDescription {
            name: SourceName::new("x").unwrap(),
            version: "1".into(),
            proto: DESCRIBE_PROTO,
            capabilities: [Capability::Config].into(),
            writes: [LayerName::Library].into(),
            config: None,
        };
        for kind in RequestKind::ALL {
            let expected = kind.is_core() || Capability::Config.requests().contains(&kind);
            assert_eq!(description.allows_kind(kind), expected, "{kind:?}");
        }
        assert!(description.allows(&SourceRequest::GetConfig));
        assert!(!description.allows(&SourceRequest::Sync));
    }

    #[test]
    fn request_kinds_are_snake_case_names() {
        assert_eq!(
            serde_json::to_value(RequestKind::ListPlaylistLinks).unwrap(),
            serde_json::json!("list_playlist_links")
        );
        assert_eq!(
            serde_json::to_value(RequestKind::Sync).unwrap(),
            serde_json::json!("sync")
        );
    }

    #[test]
    fn request_ping_roundtrip() {
        let req = SourceRequest::Ping;
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("Ping"));
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, SourceRequest::Ping));
    }

    #[test]
    fn request_sync_roundtrip() {
        let req = SourceRequest::Sync;
        let json = serde_json::to_string(&req).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, SourceRequest::Sync));
    }

    #[test]
    fn download_id_newtype_roundtrip() {
        let id = DownloadId::new("p123456");
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"p123456\"");
        let parsed: DownloadId = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, id);
        assert_eq!(parsed.as_str(), "p123456");
        assert_eq!(parsed.to_string(), "p123456");
    }

    #[test]
    fn request_cancel_download_roundtrip() {
        let req = SourceRequest::CancelDownload {
            id: DownloadId::new("p123456"),
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceRequest::CancelDownload { id } => assert_eq!(id, DownloadId::new("p123456")),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_pong_roundtrip() {
        let resp = SourceResponse::Pong;
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, SourceResponse::Pong));
    }

    #[test]
    fn response_sync_started_roundtrip() {
        let resp = SourceResponse::SyncStarted {
            total_items: 100,
            new_items: 5,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::SyncStarted {
                total_items,
                new_items,
            } => {
                assert_eq!(total_items, 100);
                assert_eq!(new_items, 5);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn queue_status_roundtrip() {
        let status = QueueStatus {
            active: 1,
            queued: 5,
            completed: 10,
            failed: 2,
            state: QueueState::Paused,
        };

        let json = serde_json::to_string(&SourceResponse::QueueStatus(status.clone())).unwrap();
        match serde_json::from_str::<SourceResponse>(&json).unwrap() {
            SourceResponse::QueueStatus(parsed) => assert_eq!(parsed, status),
            other => panic!("wrong variant: {other:?}"),
        }
        let req = serde_json::to_string(&SourceRequest::GetQueueStatus).unwrap();
        assert!(matches!(
            serde_json::from_str::<SourceRequest>(&req).unwrap(),
            SourceRequest::GetQueueStatus
        ));
    }

    #[test]
    fn the_queue_status_is_a_purchases_request() {
        let described = |capabilities: &[Capability]| SourceDescription {
            name: SourceName::new("x").unwrap(),
            version: "1".into(),
            proto: DESCRIBE_PROTO,
            capabilities: capabilities.iter().copied().collect(),
            writes: [LayerName::Library].into(),
            config: None,
        };
        assert!(described(&[Capability::Purchases]).allows(&SourceRequest::GetQueueStatus));
        assert!(!described(&[Capability::Config]).allows(&SourceRequest::GetQueueStatus));
        assert!(!described(&[]).allows(&SourceRequest::GetQueueStatus));
    }

    #[test]
    fn download_status_roundtrip() {
        let status = DownloadStatus {
            id: DownloadId::new("p123456"),
            artist: "Test Artist".to_string(),
            title: "Test Album".to_string(),
            state: DownloadState::Downloading,
            downloaded_bytes: 1024,
            total_bytes: Some(10240),
        };

        let json = serde_json::to_string(&status).unwrap();
        let parsed: DownloadStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.id, DownloadId::new("p123456"));
        assert_eq!(parsed.state, DownloadState::Downloading);
    }

    #[test]
    fn download_state_failed_roundtrip() {
        let state = DownloadState::Failed {
            message: "disk full".to_string(),
        };
        let json = serde_json::to_string(&state).unwrap();
        let parsed: DownloadState = serde_json::from_str(&json).unwrap();
        match parsed {
            DownloadState::Failed { message } => assert_eq!(message, "disk full"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn source_error_roundtrip() {
        let err = SourceError::NotAuthenticated {
            message: "cookies expired".to_string(),
        };
        let json = serde_json::to_string(&err).unwrap();
        let parsed: SourceError = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceError::NotAuthenticated { message } => assert_eq!(message, "cookies expired"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_error_roundtrip() {
        let resp = SourceResponse::Error(SourceError::RateLimited {
            retry_after_secs: 60,
        });
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::Error(SourceError::RateLimited { retry_after_secs }) => {
                assert_eq!(retry_after_secs, 60);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn request_resync_item_roundtrip() {
        let req = SourceRequest::ResyncItem {
            identifier: "p123456".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceRequest::ResyncItem { identifier } => assert_eq!(identifier, "p123456"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_resync_queued_roundtrip() {
        let resp = SourceResponse::ResyncQueued {
            identifier: "p123456".to_string(),
            tracks_queued: 7,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::ResyncQueued {
                identifier,
                tracks_queued,
            } => {
                assert_eq!(identifier, "p123456");
                assert_eq!(tracks_queued, 7);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn source_error_item_not_found_roundtrip() {
        let err = SourceError::ItemNotFound {
            identifier: "p999".to_string(),
        };
        let json = serde_json::to_string(&err).unwrap();
        let parsed: SourceError = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceError::ItemNotFound { identifier } => assert_eq!(identifier, "p999"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn request_check_item_roundtrip() {
        let req = SourceRequest::CheckItem {
            identifier: "p123456".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceRequest::CheckItem { identifier } => assert_eq!(identifier, "p123456"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_item_checked_stale_roundtrip() {
        let resp = SourceResponse::ItemChecked {
            identifier: "p123456".to_string(),
            live_track_count: 7,
            stored_track_count: 2,
            stale: true,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::ItemChecked {
                identifier,
                live_track_count,
                stored_track_count,
                stale,
            } => {
                assert_eq!(identifier, "p123456");
                assert_eq!(live_track_count, 7);
                assert_eq!(stored_track_count, 2);
                assert!(stale);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_item_checked_fresh_roundtrip() {
        let resp = SourceResponse::ItemChecked {
            identifier: "p999".to_string(),
            live_track_count: 5,
            stored_track_count: 5,
            stale: false,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::ItemChecked { stale, .. } => assert!(!stale),
            _ => panic!("wrong variant"),
        }
    }

    fn sample_playlist() -> SourcePlaylist {
        SourcePlaylist {
            id: SourcePlaylistId::new("pl1"),
            title: "Friday Set".to_string(),
            url: "https://bandcamp.com/u/x/playlists/friday".to_string(),
            total_count: 2,
            tracks: vec![
                SourcePlaylistTrack {
                    position: 1,
                    source_track_id: "t1".to_string(),
                    title: "One".to_string(),
                    artist: "A".to_string(),
                    album: Some("Alb".to_string()),
                    duration_secs: 301.5,
                    owned: true,
                },
                SourcePlaylistTrack {
                    position: 2,
                    source_track_id: "t2".to_string(),
                    title: "Two".to_string(),
                    artist: "B".to_string(),
                    album: None,
                    duration_secs: 200.0,
                    owned: false,
                },
            ],
        }
    }

    #[test]
    fn request_list_playlists_roundtrip() {
        let json = serde_json::to_string(&SourceRequest::ListPlaylists).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, SourceRequest::ListPlaylists));
    }

    #[test]
    fn request_get_playlist_roundtrip() {
        let req = SourceRequest::GetPlaylist {
            playlist: "friday".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceRequest::GetPlaylist { playlist } => assert_eq!(playlist, "friday"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_playlists_roundtrip() {
        let summary = SourcePlaylistSummary {
            id: SourcePlaylistId::new("pl1"),
            title: "Friday Set".to_string(),
            url: "https://example/friday".to_string(),
            slug: "friday".to_string(),
            track_count: 12,
            is_private: true,
        };
        let resp = SourceResponse::Playlists(vec![summary.clone()]);
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::Playlists(v) => assert_eq!(v, vec![summary]),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_playlist_roundtrip() {
        let pl = sample_playlist();
        let json = serde_json::to_string(&SourceResponse::Playlist(pl.clone())).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::Playlist(p) => assert_eq!(p, pl),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn source_error_unsupported_roundtrip() {
        let resp = SourceResponse::Error(SourceError::unsupported("ListPlaylists"));
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::Error(e @ SourceError::Unsupported { .. }) => {
                assert_eq!(e.to_string(), "unsupported request: ListPlaylists");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn request_import_playlist_roundtrip() {
        let req = SourceRequest::ImportPlaylist {
            playlist: "friday".to_string(),
            name: Some("Friday Import".to_string()),
            dry_run: true,
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceRequest::ImportPlaylist {
                playlist,
                name,
                dry_run,
            } => {
                assert_eq!(playlist, "friday");
                assert_eq!(name.as_deref(), Some("Friday Import"));
                assert!(dry_run);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn request_get_import_status_roundtrip() {
        let json = serde_json::to_string(&SourceRequest::GetImportStatus).unwrap();
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, SourceRequest::GetImportStatus));
    }

    #[test]
    fn response_import_started_roundtrip() {
        let json = serde_json::to_string(&SourceResponse::ImportStarted { job_id: 7 }).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SourceResponse::ImportStarted { job_id: 7 }
        ));
    }

    #[test]
    fn response_import_status_none_roundtrip() {
        let json = serde_json::to_string(&SourceResponse::ImportStatus(None)).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, SourceResponse::ImportStatus(None)));
    }

    fn sample_import_status() -> ImportJobStatus {
        ImportJobStatus {
            job_id: 3,
            dry_run: false,
            playlist_title: Some("Friday Set".to_string()),
            target_name: Some("Friday Set".to_string()),
            total_count: Some(5),
            phase: ImportPhase::Syncing,
            tracks: vec![
                ImportTrackReport {
                    position: 1,
                    artist: "A".to_string(),
                    title: "One".to_string(),
                    outcome: ImportTrackOutcome::Matched {
                        hash: "1111111111111111".to_string(),
                    },
                },
                ImportTrackReport {
                    position: 2,
                    artist: "B".to_string(),
                    title: "Two".to_string(),
                    outcome: ImportTrackOutcome::Ambiguous {
                        candidates: vec!["22".to_string(), "33".to_string()],
                    },
                },
                ImportTrackReport {
                    position: 3,
                    artist: "C".to_string(),
                    title: "Three".to_string(),
                    outcome: ImportTrackOutcome::DurationMismatch {
                        hash: "44".to_string(),
                        library_secs: 210,
                        source_secs: 545,
                    },
                },
                ImportTrackReport {
                    position: 4,
                    artist: "D".to_string(),
                    title: "Four".to_string(),
                    outcome: ImportTrackOutcome::Missing { not_owned: true },
                },
            ],
            sync: Some(ImportSyncProgress {
                queued: 4,
                completed: 2,
                failed: 1,
                ended: Some(SyncWaitEnd::Paused),
            }),
        }
    }

    #[test]
    fn sync_wait_end_roundtrip() {
        for end in [
            SyncWaitEnd::AllFinished,
            SyncWaitEnd::Paused,
            SyncWaitEnd::TimedOut,
        ] {
            let progress = ImportSyncProgress {
                queued: 3,
                completed: 1,
                failed: 0,
                ended: Some(end),
            };
            let json = serde_json::to_string(&progress).unwrap();
            let parsed: ImportSyncProgress = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, progress);
        }
        let waiting = ImportSyncProgress {
            queued: 3,
            completed: 1,
            failed: 0,
            ended: None,
        };
        let parsed: ImportSyncProgress =
            serde_json::from_str(&serde_json::to_string(&waiting).unwrap()).unwrap();
        assert_eq!(parsed, waiting);
    }

    #[test]
    fn import_phase_done_variants_roundtrip() {
        for result in [
            ImportResult::Written(ImportWritten {
                created: false,
                tracks: 3,
            }),
            ImportResult::DryRun { would_write: 2 },
            ImportResult::NothingMatched,
        ] {
            let phase = ImportPhase::Done(result);
            let json = serde_json::to_string(&phase).unwrap();
            let parsed: ImportPhase = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, phase);
        }
    }

    #[test]
    fn duration_mismatch_is_whole_seconds_on_the_wire() {
        let outcome = ImportTrackOutcome::DurationMismatch {
            hash: "44".to_string(),
            library_secs: 210,
            source_secs: 545,
        };
        let json = serde_json::to_string(&outcome).unwrap();
        assert!(json.contains("\"library_secs\":210"), "got: {json}");
        assert!(!json.contains("210."), "got: {json}");
        let parsed: ImportTrackOutcome = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, outcome);
    }

    #[test]
    fn a_link_without_an_id_still_parses() {
        let old = r#"{"local":"friday","source":"s","pending":[],"last_synced":null}"#;
        let info: PlaylistLinkInfo = serde_json::from_str(old).unwrap();
        assert_eq!(info.source_id, None);
    }

    #[test]
    fn a_source_playlist_id_is_a_bare_string_on_the_wire() {
        let id = SourcePlaylistId::new("PLx9");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"PLx9\"");
        let parsed: SourcePlaylistId = serde_json::from_str("\"PLx9\"").unwrap();
        assert_eq!(parsed.as_str(), "PLx9");
    }

    #[test]
    fn source_error_invalid_request_roundtrip() {
        let resp = SourceResponse::Error(SourceError::InvalidRequest {
            message: "bad name".to_string(),
        });
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::Error(e @ SourceError::InvalidRequest { .. }) => {
                assert_eq!(e.to_string(), "invalid request: bad name");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn response_import_status_roundtrip() {
        let status = sample_import_status();
        let resp = SourceResponse::ImportStatus(Some(status.clone()));
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::ImportStatus(Some(s)) => assert_eq!(s, status),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn import_phase_failed_roundtrip() {
        let phase = ImportPhase::Failed {
            message: "boom".to_string(),
        };
        let json = serde_json::to_string(&phase).unwrap();
        let parsed: ImportPhase = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, phase);
    }

    #[test]
    fn source_error_import_in_progress_roundtrip() {
        let resp = SourceResponse::Error(SourceError::ImportInProgress { job_id: 9 });
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceResponse::Error(e @ SourceError::ImportInProgress { .. }) => {
                assert_eq!(e.to_string(), "import already running: job 9");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn check_updates_request_and_status_roundtrip() {
        let req = SourceRequest::CheckUpdates {
            item_ids: vec!["p1".to_string(), "p2".to_string()],
        };
        let parsed: SourceRequest =
            serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        match parsed {
            SourceRequest::CheckUpdates { item_ids } => assert_eq!(item_ids, vec!["p1", "p2"]),
            _ => panic!("wrong variant"),
        }
        let json = serde_json::to_string(&SourceRequest::GetCheckStatus).unwrap();
        assert!(matches!(
            serde_json::from_str::<SourceRequest>(&json).unwrap(),
            SourceRequest::GetCheckStatus
        ));

        let status = CheckJobStatus {
            job_id: 4,
            total: 3,
            phase: CheckPhase::Failed {
                message: "boom".to_string(),
            },
            results: vec![
                ItemCheckResult {
                    identifier: "p1".to_string(),
                    outcome: ItemCheckOutcome::Stale {
                        live_track_count: 7,
                        stored_track_count: 2,
                    },
                },
                ItemCheckResult {
                    identifier: "p2".to_string(),
                    outcome: ItemCheckOutcome::UpToDate { track_count: 5 },
                },
                ItemCheckResult {
                    identifier: "p3".to_string(),
                    outcome: ItemCheckOutcome::Failed {
                        reason: "rate limited".to_string(),
                    },
                },
                ItemCheckResult {
                    identifier: "p4".to_string(),
                    outcome: ItemCheckOutcome::NotInCollection,
                },
            ],
        };
        let resp = SourceResponse::CheckStatus(Some(status.clone()));
        let parsed: SourceResponse =
            serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
        match parsed {
            SourceResponse::CheckStatus(Some(s)) => assert_eq!(s, status),
            _ => panic!("wrong variant"),
        }
        assert!(status.phase.is_finished());
        assert!(!CheckPhase::Checking.is_finished());
    }

    #[test]
    fn source_error_check_in_progress_roundtrip() {
        let resp = SourceResponse::Error(SourceError::CheckInProgress { job_id: 2 });
        let parsed: SourceResponse =
            serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
        match parsed {
            SourceResponse::Error(e @ SourceError::CheckInProgress { .. }) => {
                assert_eq!(e.to_string(), "check already running: job 2");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn playlist_link_requests_and_responses_roundtrip() {
        let local = PlaylistName::new("friday").unwrap();
        for req in [
            SourceRequest::LinkPlaylist {
                local: local.clone(),
                source: "friday-set".to_string(),
            },
            SourceRequest::SyncPlaylist {
                local: local.clone(),
            },
            SourceRequest::GetPlaylistSyncStatus,
            SourceRequest::ListPlaylistLinks,
            SourceRequest::UnlinkPlaylist {
                local: local.clone(),
            },
        ] {
            let json = serde_json::to_string(&req).unwrap();
            let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{parsed:?}"), format!("{req:?}"));
        }

        let info = PlaylistLinkInfo {
            local: local.clone(),
            source: "friday-set".to_string(),
            pending: vec![PendingPlaylistTrack {
                source_track_id: "9".to_string(),
                title: "Nine".to_string(),
                artist: "N".to_string(),
            }],
            last_synced: Some(1_700_000_000),
            source_id: Some(SourcePlaylistId::new("982341")),
        };
        let report = PlaylistSyncReport {
            local,
            added: 2,
            removed: 1,
            moved: 3,
            pending: 1,
            undo: Some(PlaylistUndo {
                version: PlaylistVersion::of(b"after"),
                previous: StoredPlaylist::new("before"),
            }),
        };
        let status = |phase| PlaylistSyncJobStatus {
            job_id: 5,
            local: PlaylistName::new("friday").unwrap(),
            phase,
            sync: Some(ImportSyncProgress {
                queued: 2,
                completed: 1,
                failed: 0,
                ended: None,
            }),
        };
        assert!(!PlaylistSyncPhase::Syncing.is_finished());
        assert!(PlaylistSyncPhase::Done(report.clone()).is_finished());
        assert!(PlaylistSyncPhase::Failed {
            message: "x".to_string()
        }
        .is_finished());
        for resp in [
            SourceResponse::PlaylistLinked(info.clone()),
            SourceResponse::PlaylistSyncStarted { job_id: 5 },
            SourceResponse::PlaylistSyncStatus(None),
            SourceResponse::PlaylistSyncStatus(Some(status(PlaylistSyncPhase::Done(report)))),
            SourceResponse::PlaylistSyncStatus(Some(status(PlaylistSyncPhase::Rematching))),
            SourceResponse::PlaylistLinks(vec![info]),
            SourceResponse::PlaylistLinkUpdated { changed: true },
            SourceResponse::Error(SourceError::SyncInProgress { job_id: 5 }),
            SourceResponse::Error(SourceError::PlaylistNotLinked {
                name: PlaylistName::new("friday").unwrap(),
            }),
        ] {
            let json = serde_json::to_string(&resp).unwrap();
            let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{parsed:?}"), format!("{resp:?}"));
        }
    }

    fn sample_description() -> SourceDescription {
        SourceDescription {
            name: SourceName::new("bandcamp").unwrap(),
            version: "0.30.0".to_string(),
            proto: DESCRIBE_PROTO,
            capabilities: BTreeSet::from([Capability::Purchases, Capability::Config]),
            writes: [LayerName::Library].into(),
            config: Some(ConfigPage {
                title: "Bandcamp".to_string(),
                fields: vec![
                    ConfigField {
                        key: ConfigKey::new("username").unwrap(),
                        label: "Username".to_string(),
                        kind: ConfigFieldKind::Text,
                        required: true,
                    },
                    ConfigField {
                        key: ConfigKey::new("cookies").unwrap(),
                        label: "Cookies".to_string(),
                        kind: ConfigFieldKind::File,
                        required: false,
                    },
                ],
            }),
        }
    }

    /// A page of a required `req` and an optional `opt`, given `req`'s state
    /// (`None` leaves the key out of the values) and `opt` as `Unset`.
    fn missing_keys(req: Option<ConfigFieldState>, opt: Option<ConfigFieldState>) -> Vec<String> {
        let field = |key: &str, required| ConfigField {
            key: ConfigKey::new(key).unwrap(),
            label: key.to_string(),
            kind: ConfigFieldKind::Text,
            required,
        };
        let page = ConfigPage {
            title: "t".to_string(),
            fields: vec![field("req", true), field("opt", false)],
        };
        let mut values = BTreeMap::new();
        if let Some(state) = req {
            values.insert(ConfigKey::new("req").unwrap(), state);
        }
        if let Some(state) = opt {
            values.insert(ConfigKey::new("opt").unwrap(), state);
        }
        page.missing(&SourceConfig { values })
            .iter()
            .map(|f| f.key.to_string())
            .collect()
    }

    #[test]
    fn a_source_with_no_config_page_has_nothing_missing() {
        let mut description = sample_description();
        let config = SourceConfig {
            values: BTreeMap::new(),
        };
        assert_eq!(
            description.missing(&config).len(),
            1,
            "username is required"
        );
        description.config = None;
        assert!(description.missing(&config).is_empty());
    }

    #[test]
    fn a_required_field_with_text_or_set_is_not_missing() {
        let text = Some(ConfigFieldState::Text("x".into()));
        assert!(missing_keys(text, None).is_empty());
        assert!(missing_keys(Some(ConfigFieldState::Set), None).is_empty());
    }

    #[test]
    fn a_required_field_unset_unknown_or_absent_is_missing() {
        assert_eq!(missing_keys(Some(ConfigFieldState::Unset), None), ["req"]);
        assert_eq!(missing_keys(Some(ConfigFieldState::Unknown), None), ["req"]);
        assert_eq!(missing_keys(None, None), ["req"]);
    }

    #[test]
    fn an_optional_field_is_never_missing() {
        let set = Some(ConfigFieldState::Set);
        assert!(missing_keys(set.clone(), Some(ConfigFieldState::Unset)).is_empty());
        assert!(missing_keys(set.clone(), Some(ConfigFieldState::Unknown)).is_empty());
        assert!(missing_keys(set, None).is_empty());
    }

    #[test]
    fn describe_requests_and_responses_roundtrip() {
        let values = BTreeMap::from([
            (
                ConfigKey::new("username").unwrap(),
                ConfigValue::Text("johlyroger".to_string()),
            ),
            (
                ConfigKey::new("cookies").unwrap(),
                ConfigValue::File(vec![0, 1, 255]),
            ),
        ]);
        for req in [
            SourceRequest::Describe,
            SourceRequest::GetConfig,
            SourceRequest::SetConfig {
                values: values.clone(),
            },
        ] {
            let json = serde_json::to_string(&req).unwrap();
            let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{parsed:?}"), format!("{req:?}"));
        }

        let state = SourceConfig {
            values: BTreeMap::from([
                (
                    ConfigKey::new("username").unwrap(),
                    ConfigFieldState::Text("johlyroger".to_string()),
                ),
                (ConfigKey::new("cookies").unwrap(), ConfigFieldState::Set),
                (ConfigKey::new("token").unwrap(), ConfigFieldState::Unset),
            ]),
        };
        for resp in [
            SourceResponse::Description(sample_description()),
            SourceResponse::Config(state),
            SourceResponse::ConfigSaved,
        ] {
            let json = serde_json::to_string(&resp).unwrap();
            let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{parsed:?}"), format!("{resp:?}"));
        }
    }

    #[test]
    fn description_roundtrips_and_names_capabilities_on_the_wire() {
        let description = sample_description();
        let json = serde_json::to_string(&description).unwrap();
        assert!(json.contains("\"writes\":[\"library\"]"), "got: {json}");
        assert!(json.contains("\"capabilities\":[\"purchases\",\"config\"]"));
        assert!(json.contains("\"kind\":\"text\""), "got: {json}");
        let parsed: SourceDescription = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, description);
    }

    #[test]
    fn writes_roundtrips_empty_and_with_two_layers() {
        let mut description = sample_description();
        for (writes, wire) in [
            (BTreeSet::new(), "\"writes\":[]"),
            (
                BTreeSet::from([LayerName::Recordings, LayerName::Library]),
                "\"writes\":[\"library\",\"recordings\"]",
            ),
        ] {
            description.writes = writes;
            let json = serde_json::to_string(&description).unwrap();
            assert!(json.contains(wire), "got: {json}");
            let parsed: SourceDescription = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, description);
        }
    }

    #[test]
    fn an_unknown_capability_deserializes_to_unknown() {
        let json = r#"{"name":"x","version":"1","proto":1,
            "capabilities":["purchases","teleport"],"writes":["explore"],"config":null}"#;
        let parsed: SourceDescription = serde_json::from_str(json).unwrap();
        assert_eq!(
            parsed.capabilities,
            BTreeSet::from([Capability::Purchases, Capability::Unknown])
        );
        assert_eq!(parsed.writes, BTreeSet::from([LayerName::Explore]));
        assert_eq!(parsed.config, None);
        assert!(Capability::Unknown.requests().is_empty());
    }

    #[test]
    fn an_unknown_field_state_deserializes_to_unknown() {
        for json in [
            r#"{"type":"hologram"}"#,
            r#"{"type":"invalid","data":{"message":"x"}}"#,
            r#"{"type":"text"}"#,
        ] {
            let state: ConfigFieldState = serde_json::from_str(json).unwrap();
            assert_eq!(state, ConfigFieldState::Unknown, "{json}");
        }
        for (state, wire) in [
            (ConfigFieldState::Set, r#"{"type":"set"}"#),
            (ConfigFieldState::Unset, r#"{"type":"unset"}"#),
            (
                ConfigFieldState::Text("a".into()),
                r#"{"type":"text","data":"a"}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&state).unwrap(), wire);
            assert_eq!(
                serde_json::from_str::<ConfigFieldState>(wire).unwrap(),
                state
            );
        }
        let config: SourceConfig = serde_json::from_str(
            r#"{"values":{"username":{"type":"text","data":"a"},
                "cookies":{"type":"invalid","data":{"message":"x"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            config.values.get(&ConfigKey::new("cookies").unwrap()),
            Some(&ConfigFieldState::Unknown)
        );
        assert_eq!(
            config.values.get(&ConfigKey::new("username").unwrap()),
            Some(&ConfigFieldState::Text("a".to_string()))
        );
        let text: ConfigFieldState = serde_json::from_str(r#"{"type":"text","data":"a"}"#).unwrap();
        assert_eq!(text, ConfigFieldState::Text("a".to_string()));
    }

    #[test]
    fn an_unknown_field_kind_deserializes_to_unknown() {
        let json = r#"{"key":"x","label":"X","kind":"hologram","required":false}"#;
        let field: ConfigField = serde_json::from_str(json).unwrap();
        assert_eq!(field.kind, ConfigFieldKind::Unknown);
        for (kind, wire) in [
            (ConfigFieldKind::Text, "\"text\""),
            (ConfigFieldKind::Secret, "\"secret\""),
            (ConfigFieldKind::File, "\"file\""),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), wire);
        }
    }

    #[test]
    fn debug_of_a_set_config_request_leaks_no_secret_or_file() {
        let request = SourceRequest::SetConfig {
            values: BTreeMap::from([
                (
                    ConfigKey::new("password").unwrap(),
                    ConfigValue::Secret("hunter2-needle".to_string()),
                ),
                (
                    ConfigKey::new("cookies").unwrap(),
                    ConfigValue::File(b"sessionid=needle".to_vec()),
                ),
                (
                    ConfigKey::new("username").unwrap(),
                    ConfigValue::Text("johlyroger".to_string()),
                ),
            ]),
        };
        let shown = format!("{request:?}");
        assert!(!shown.contains("needle"), "{shown}");
        assert!(!shown.contains("115"), "file bytes leaked: {shown}");
        assert!(shown.contains("<redacted>") && shown.contains("<16 bytes>"));
        assert!(shown.contains("johlyroger"));
        // Redacting only affects Debug: the wire still carries the value.
        assert!(serde_json::to_string(&request)
            .unwrap()
            .contains("hunter2-needle"));
    }

    #[test]
    fn config_keys_are_validated() {
        assert!(ConfigKey::new("username").is_ok());
        assert!(ConfigKey::new("cookie_file2").is_ok());
        for bad in ["", "Has Space", "UPPER", "a/b", "../x"] {
            assert!(ConfigKey::new(bad).is_err(), "{bad:?} accepted");
        }
        assert!(serde_json::from_str::<ConfigKey>("\"a b\"").is_err());
        assert_eq!(
            serde_json::to_string(&ConfigKey::new("user").unwrap()).unwrap(),
            "\"user\""
        );
    }

    #[test]
    fn capabilities_allow_exactly_their_requests() {
        let description = SourceDescription {
            capabilities: BTreeSet::from([Capability::PlaylistImport]),
            ..sample_description()
        };
        assert!(description.allows(&SourceRequest::Describe));
        assert!(description.allows(&SourceRequest::Ping));
        assert!(description.allows(&SourceRequest::ListPlaylists));
        assert!(!description.allows(&SourceRequest::Sync));
        assert!(!description.allows(&SourceRequest::GetConfig));
    }

    /// Position of each kind in `RequestKind::ALL`. Exhaustive on purpose: a new
    /// kind does not compile until it is placed here, and then it must be in
    /// `ALL` too.
    fn position(kind: RequestKind) -> usize {
        use RequestKind::*;
        match kind {
            Describe => 0,
            Ping => 1,
            GetQueueStatus => 2,
            Sync => 3,
            ListDownloads => 4,
            CancelDownload => 5,
            PauseAll => 6,
            ResumeAll => 7,
            ResyncItem => 8,
            CheckItem => 9,
            CheckUpdates => 10,
            GetCheckStatus => 11,
            ListPlaylists => 12,
            GetPlaylist => 13,
            ImportPlaylist => 14,
            GetImportStatus => 15,
            LinkPlaylist => 16,
            UnlinkPlaylist => 17,
            SyncPlaylist => 18,
            GetPlaylistSyncStatus => 19,
            ListPlaylistLinks => 20,
            GetConfig => 21,
            SetConfig => 22,
            Devices => 23,
            Recordings => 24,
            Capture => 25,
            Import => 26,
        }
    }

    #[test]
    fn every_kind_is_listed_once_in_all() {
        for (i, kind) in RequestKind::ALL.iter().enumerate() {
            assert_eq!(position(*kind), i, "{kind:?} is out of place in ALL");
        }
        let highest = RequestKind::ALL.iter().map(|k| position(*k)).max().unwrap();
        assert_eq!(RequestKind::ALL.len(), highest + 1);
    }

    #[test]
    fn every_request_kind_but_the_core_ones_belongs_to_exactly_one_capability() {
        for kind in RequestKind::ALL {
            let owners: Vec<_> = Capability::ALL
                .iter()
                .filter(|c| c.requests().contains(&kind))
                .collect();
            if kind.is_core() {
                assert!(owners.is_empty(), "core {kind:?} is also in {owners:?}");
            } else {
                assert_eq!(owners.len(), 1, "{kind:?} is in {owners:?}");
            }
        }
        assert!(RequestKind::Describe.is_core());
    }

    #[test]
    fn capability_all_lists_every_capability() {
        // Exhaustive: a new capability does not compile until it is counted here.
        let count = |c: Capability| match c {
            Capability::Purchases
            | Capability::PlaylistImport
            | Capability::PlaylistSync
            | Capability::Config
            | Capability::Resolve
            | Capability::Search
            | Capability::Fetch
            | Capability::Devices
            | Capability::Recordings
            | Capability::Capture
            | Capability::Import => 1,
            // Not listed: it stands for what this build does not know.
            Capability::Unknown => 0,
        };
        assert_eq!(Capability::ALL.iter().map(|c| count(*c)).sum::<usize>(), 11);
        assert!(!Capability::ALL.contains(&Capability::Unknown));
        let distinct: BTreeSet<_> = Capability::ALL.iter().collect();
        assert_eq!(distinct.len(), Capability::ALL.len());
    }

    #[test]
    fn reserved_capabilities_allow_nothing_yet() {
        for c in [Capability::Resolve, Capability::Search, Capability::Fetch] {
            assert!(c.requests().is_empty(), "{c:?}");
        }
    }

    #[test]
    fn every_request_maps_to_its_kind() {
        let local = || PlaylistName::new("friday").unwrap();
        let requests = [
            SourceRequest::Describe,
            SourceRequest::Ping,
            SourceRequest::GetQueueStatus,
            SourceRequest::Sync,
            SourceRequest::ListDownloads,
            SourceRequest::CancelDownload {
                id: DownloadId::new("d"),
            },
            SourceRequest::PauseAll,
            SourceRequest::ResumeAll,
            SourceRequest::ResyncItem {
                identifier: "i".to_string(),
            },
            SourceRequest::CheckItem {
                identifier: "i".to_string(),
            },
            SourceRequest::CheckUpdates { item_ids: vec![] },
            SourceRequest::GetCheckStatus,
            SourceRequest::ListPlaylists,
            SourceRequest::GetPlaylist {
                playlist: "p".to_string(),
            },
            SourceRequest::ImportPlaylist {
                playlist: "p".to_string(),
                name: None,
                dry_run: false,
            },
            SourceRequest::GetImportStatus,
            SourceRequest::LinkPlaylist {
                local: local(),
                source: "s".to_string(),
            },
            SourceRequest::UnlinkPlaylist { local: local() },
            SourceRequest::SyncPlaylist { local: local() },
            SourceRequest::GetPlaylistSyncStatus,
            SourceRequest::ListPlaylistLinks,
            SourceRequest::GetConfig,
            SourceRequest::SetConfig {
                values: BTreeMap::new(),
            },
            SourceRequest::Devices(DevicesRequest::ListDevices),
            SourceRequest::Recordings(RecordingsRequest::GetImportStatus),
            SourceRequest::Capture(CaptureRequest::Status),
            SourceRequest::Import(ImportRequest::Status),
        ];
        // The variant name is the Debug text up to its first non-letter.
        let variant_name = |request: &SourceRequest| {
            format!("{request:?}")
                .chars()
                .take_while(|c| c.is_alphanumeric())
                .collect::<String>()
        };
        for request in &requests {
            assert_eq!(
                format!("{:?}", request.kind()),
                variant_name(request),
                "kind() mislabels {request:?}"
            );
        }
        // One sample per kind: the list above cannot lag behind `RequestKind`.
        let kinds: BTreeSet<_> = requests.iter().map(|r| position(r.kind())).collect();
        assert_eq!(kinds.len(), RequestKind::ALL.len());
    }

    #[test]
    fn a_devices_request_travels_in_the_source_envelope_and_needs_the_devices_capability() {
        let request = SourceRequest::Devices(DevicesRequest::ListDevices);
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"type":"Devices","op":"ListDevices"}"#);
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SourceRequest::Devices(DevicesRequest::ListDevices)
        ));

        let with = |capabilities: &[Capability]| SourceDescription {
            capabilities: capabilities.iter().copied().collect(),
            ..sample_description()
        };
        assert!(with(&[Capability::Devices]).allows(&request));
        assert!(!with(&[Capability::Config]).allows(&request));
        assert!(!with(&[]).allows(&request));
        assert_eq!(
            serde_json::to_value(Capability::Devices).unwrap(),
            serde_json::json!("devices")
        );
    }

    #[test]
    fn a_recordings_request_travels_in_the_source_envelope_and_needs_the_recordings_capability() {
        let request = SourceRequest::Recordings(RecordingsRequest::StartImport { device: None });
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r#"{"type":"Recordings","op":"StartImport","device":null}"#
        );
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SourceRequest::Recordings(RecordingsRequest::StartImport { device: None })
        ));
        let status = SourceRequest::Recordings(RecordingsRequest::GetImportStatus);
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"type":"Recordings","op":"GetImportStatus"}"#
        );

        let with = |capabilities: &[Capability]| SourceDescription {
            capabilities: capabilities.iter().copied().collect(),
            ..sample_description()
        };
        assert!(with(&[Capability::Recordings]).allows(&request));
        assert!(!with(&[Capability::Devices]).allows(&request));
        assert!(!with(&[]).allows(&request));
        assert!(!with(&[Capability::Recordings]).allows(&SourceRequest::GetImportStatus));
        assert_eq!(
            serde_json::to_value(Capability::Recordings).unwrap(),
            serde_json::json!("recordings")
        );
    }

    #[test]
    fn a_capture_request_travels_in_the_source_envelope_and_needs_the_capture_capability() {
        let request = SourceRequest::Capture(CaptureRequest::Status);
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"type":"Capture","op":"Status"}"#);
        let parsed: SourceRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SourceRequest::Capture(CaptureRequest::Status)
        ));

        let with = |capabilities: &[Capability]| SourceDescription {
            capabilities: capabilities.iter().copied().collect(),
            ..sample_description()
        };
        assert!(with(&[Capability::Capture]).allows(&request));
        assert!(!with(&[Capability::Recordings, Capability::Devices]).allows(&request));
        assert!(!with(&[]).allows(&request));
        assert_eq!(
            serde_json::to_value(Capability::Capture).unwrap(),
            serde_json::json!("capture")
        );
    }

    #[test]
    fn the_capture_capability_allows_only_capture_requests() {
        assert_eq!(Capability::Capture.requests(), [RequestKind::Capture]);
        for other in Capability::ALL {
            if other != Capability::Capture {
                assert!(
                    !other.requests().contains(&RequestKind::Capture),
                    "{other:?}"
                );
            }
        }
        let description = SourceDescription {
            capabilities: [Capability::Capture].into(),
            ..sample_description()
        };
        for kind in RequestKind::ALL {
            let expected = kind.is_core() || kind == RequestKind::Capture;
            assert_eq!(description.allows_kind(kind), expected, "{kind:?}");
        }
    }

    #[test]
    fn a_capture_response_roundtrips_in_the_source_envelope() {
        let response = SourceResponse::Capture(CaptureResponse::Status {
            status: capture_protocol::CaptureStatus::Idle { last: None },
            lines: vec!["Not recording".to_string()],
        });
        let json = serde_json::to_string(&response).unwrap();
        assert_eq!(
            json,
            r#"{"type":"Capture","data":{"op":"Status","status":{"state":"idle","last":null},"lines":["Not recording"]}}"#
        );
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SourceResponse::Capture(CaptureResponse::Status {
                status: capture_protocol::CaptureStatus::Idle { last: None },
                ..
            })
        ));
    }

    #[test]
    fn a_recordings_response_roundtrips_in_the_source_envelope() {
        let response = SourceResponse::Recordings(RecordingsResponse::ImportStatus {
            status: recordings_protocol::ImportStatus::Idle,
        });
        let json = serde_json::to_string(&response).unwrap();
        assert_eq!(
            json,
            r#"{"type":"Recordings","data":{"op":"ImportStatus","status":{"state":"idle"}}}"#
        );
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SourceResponse::Recordings(RecordingsResponse::ImportStatus {
                status: recordings_protocol::ImportStatus::Idle
            })
        ));
    }

    #[test]
    fn a_devices_response_roundtrips_in_the_source_envelope() {
        let response = SourceResponse::Devices(DevicesResponse::Devices { devices: vec![] });
        let json = serde_json::to_string(&response).unwrap();
        assert_eq!(
            json,
            r#"{"type":"Devices","data":{"op":"Devices","devices":[]}}"#
        );
        let parsed: SourceResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SourceResponse::Devices(DevicesResponse::Devices { devices }) if devices.is_empty()
        ));
    }

    #[test]
    fn source_error_check_failed_roundtrip() {
        let err = SourceError::CheckFailed {
            identifier: "p111".to_string(),
            reason: "HTTP 403 Forbidden".to_string(),
        };
        let json = serde_json::to_string(&err).unwrap();
        let parsed: SourceError = serde_json::from_str(&json).unwrap();
        match parsed {
            SourceError::CheckFailed { identifier, reason } => {
                assert_eq!(identifier, "p111");
                assert_eq!(reason, "HTTP 403 Forbidden");
            }
            _ => panic!("wrong variant"),
        }
    }
}

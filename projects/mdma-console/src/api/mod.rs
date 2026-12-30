//! JSON API for the new web UI. Each submodule registers its own routes here.

use crate::AppState;
use axum::{
    extract::DefaultBodyLimit,
    http::StatusCode,
    response::{IntoResponse, Json, Response},
    routing::{delete, get, patch, post, put},
    Router,
};
use gateway_client::Response as PlaybackResponse;
use gateway_client::{Command, GatewayClient, LibraryRequest, LibraryResponse};
use library_ipc_client::{CanonicalHash, ClientError, ContentHash, ProtocolError, ResolveError};
use mdma_client::{map_gw_to_lib_error, LibraryBackend};
use media_protocol::{ResponseData, SourceName};
use serde::Serialize;
use std::sync::Arc;

pub mod bin;
pub mod duplicates;
pub mod energy;
pub mod grid;
pub mod history;
pub mod inbox;
pub mod inbox_files;
pub mod library;
pub mod marks;
pub mod player;
pub mod playlists;
pub mod recordings;
pub mod refusal;
pub mod settings;
pub use refusal::refusal_status;
pub mod source_request;
pub mod sources;
pub mod system;
pub mod timeline;
pub mod track_bin;
pub mod track_waveform;
pub mod waveform;

/// All `/api/...` routes.
///
/// The rule: nothing static may sit directly under `/api/playlists/`, because `:name` there is a
/// user's playlist name and a static segment would shadow the playlist of that name. Routes
/// about no one playlist live elsewhere (`/api/bandcamp/...`, `/api/bin`); routes about one
/// playlist are `/api/playlists/:name/...`.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/tracks", get(library::tracks))
        .route("/api/keys", get(library::keys))
        .route("/api/tracks/match", get(library::tracks_match))
        .route("/api/tracks/:hash", delete(track_bin::bin))
        .route("/api/tracks/:hash/timeline", get(timeline::timeline))
        .route("/api/tracks/:hash/grid", post(grid::grid))
        .route("/api/tracks/:hash/cue", post(grid::cue))
        .route("/api/tracks/:hash/sections", post(grid::sections))
        .route(
            "/api/tracks/:hash/waveform",
            post(track_waveform::prioritise),
        )
        .route("/api/library/match", get(library::library_match))
        .route("/api/library/duplicates", get(duplicates::list))
        .route("/api/library/duplicates/merge", post(duplicates::merge))
        .route(
            "/api/library/duplicates/merge-automatic",
            post(duplicates::merge_automatic),
        )
        .route("/api/history", get(history::list))
        .route("/api/waveform/profiles", get(waveform::profiles))
        .route("/api/marks", post(marks::marks))
        .route("/api/marks/config", get(marks::config))
        .route("/api/energy", post(energy::energy))
        .route(
            "/api/playlists",
            get(library::playlists).post(playlists::create),
        )
        .route(
            "/api/playlists/:name",
            get(library::playlist).delete(playlists::delete),
        )
        // Generic source routes (ADR-038 §6.5), guarded by the source's description. The
        // `/api/bandcamp/...` routes below and `/bandcamp/...` call into the same handlers.
        // The generic forwarder for console extensions (ADR-049 §7.1).
        .route(
            "/api/source-request",
            post(source_request::forward).layer(DefaultBodyLimit::max(source_request::BODY_LIMIT)),
        )
        .route("/api/sources", get(sources::list))
        .route("/api/sources/:name/queue", get(sources::queue))
        .route("/api/sources/:name/sync", post(sources::sync))
        .route("/api/sources/:name/downloads", get(sources::downloads))
        .route("/api/sources/:name/pause", post(sources::pause))
        .route("/api/sources/:name/resume", post(sources::resume))
        .route(
            "/api/sources/:name/config",
            get(sources::get_config)
                .put(sources::put_config)
                .layer(DefaultBodyLimit::max(sources::CONFIG_BODY_LIMIT)),
        )
        .route("/api/sources/:name/playlists", get(sources::playlists))
        .route(
            "/api/sources/:name/import",
            get(sources::import_status).post(sources::import),
        )
        .route("/api/sources/:name/links", get(sources::links))
        .route(
            "/api/sources/:name/links/:local",
            post(sources::link).delete(sources::unlink),
        )
        .route(
            "/api/sources/:name/links/:local/sync",
            post(sources::sync_link),
        )
        .route("/api/sources/:name/link-sync", get(sources::link_sync))
        .route(
            "/api/bandcamp/playlists",
            get(playlists::bandcamp_playlists),
        )
        .route("/api/bandcamp/playlist-links", get(playlists::links))
        .route("/api/bandcamp/playlist-sync", get(playlists::sync_job))
        .route(
            "/api/playlists/:name/link",
            post(playlists::link).delete(playlists::unlink),
        )
        .route("/api/playlists/:name/sync", post(playlists::sync))
        // A recording's cover image (ADR-039): about no one recording until it is stated as a fact.
        .route(
            "/api/recordings/covers",
            put(recordings::put_cover).layer(DefaultBodyLimit::max(recordings::COVER_MAX_BYTES)),
        )
        // The recordings view's reads: the list, the bin, and the export presets. Static
        // segments, so they sit beside `/api/recordings/:id/...` without shadowing it.
        .route("/api/recordings", get(recordings::list))
        .route(
            "/api/recordings/bin",
            get(recordings::bin).delete(recordings::empty_bin),
        )
        .route("/api/recordings/bin/:id", delete(recordings::purge))
        .route("/api/recordings/import", get(recordings::import_status))
        .route("/api/recordings/presets", get(recordings::presets))
        .route("/api/recordings/pending", get(recordings::pending))
        // The recordings view's writes, which state facts about one recording through the node's
        // recordings source: its words, and its cover (the image is held, then its hash stated).
        .route(
            "/api/recordings/:id",
            patch(recordings::patch).delete(recordings::bin_recording),
        )
        .route("/api/recordings/:id/restore", post(recordings::restore))
        .route(
            "/api/recordings/:id/cover",
            put(recordings::put_recording_cover)
                .layer(DefaultBodyLimit::max(recordings::COVER_MAX_BYTES)),
        )
        // Starting an export of one recording (a preset) and following the node's render job.
        .route(
            "/api/recordings/:id/export",
            post(recordings::start_export).get(recordings::export_status),
        )
        // The file of a finished render, by the key its status gave (ADR-039 §9.1).
        .route(
            "/api/recordings/:id/renders/:key",
            get(recordings::download_render),
        )
        // Listening without exporting: the parts to play, and each part's take with `Range`.
        .route("/api/recordings/:id/listen", get(recordings::listen))
        .route("/api/recordings/:id/parts/:n", get(recordings::part))
        .route("/api/inbox", get(system::inbox))
        // The node's ingest settings, which the library keeps (ADR-074).
        .route(
            "/api/settings/ingest",
            get(settings::get_ingest).put(settings::put_ingest),
        )
        .route("/api/inbox/delete", post(inbox::delete))
        .route("/api/inbox/ingest", post(inbox::ingest))
        // One audio file into the inbox, streamed (ADR-046 §5). The body is never extracted, so
        // the default body limit does not apply; the route's own cap does.
        .route(
            &format!("{}/*rel", inbox_files::UPLOAD_ROUTE),
            put(inbox_files::put_file),
        )
        .route("/api/packages", get(system::packages))
        .route("/api/update-status", get(system::update_status))
        .route("/api/plugins", get(system::plugins))
        .route("/api/plugins/:name/install", post(system::install_plugin))
        .route("/api/bin", get(bin::list).delete(bin::empty))
        .route("/api/bin/:id", delete(bin::purge))
        .route("/api/bin/:id/restore", post(bin::restore))
        // The track bin (ADR-055): static `tracks` beside the playlist bin's `:id` (a bin id
        // always has a `.`, so no playlist entry can be called `tracks`).
        .route(
            "/api/bin/tracks",
            get(track_bin::list).delete(track_bin::empty),
        )
        .route("/api/bin/tracks/:hash", delete(track_bin::purge))
        .route("/api/bin/tracks/:hash/restore", post(track_bin::restore))
        .route("/api/playlists/:name/edit", post(playlists::edit))
        .route("/api/playlists/:name/revert", post(playlists::revert))
        .route("/api/playlists/:name/queue", post(player::playlist_queue))
        .route("/api/player", get(player::player))
        .route("/api/pause", post(player::pause))
        .route("/api/resume", post(player::resume))
        .route("/api/mute", post(player::mute))
        .route("/api/preview", post(player::preview))
        .route("/api/preview/back", post(player::preview_back))
        .route("/api/seek", post(player::seek))
        .route("/api/queue", post(player::queue))
        .route("/api/queue/edit", post(player::queue_edit))
        .route("/api/start", post(player::start))
}

/// Status and JSON body of a reply, built on a blocking thread and turned into a response after.
pub type Reply = (StatusCode, serde_json::Value);

/// Turn a built reply (or the gateway-unavailable response) into a response.
pub fn respond(reply: Result<Reply, Response>) -> Response {
    match reply {
        Ok((status, body)) => (status, Json(body)).into_response(),
        Err(response) => response,
    }
}

/// The one source of error JSON: `{"error": message}`.
pub fn error_reply(status: StatusCode, message: impl Into<String>) -> Reply {
    (status, serde_json::json!({ "error": message.into() }))
}

/// The one source of JSON for a refusal a service states as an enum tagged `error` (a
/// `BinError`, a `MetadataError`): `{error: <its sentence>, reason: <its tag, snake_case>,
/// ...its fields}`. The tag moves to `reason` because `error` is, everywhere in this API, the
/// sentence a person reads. What does not serialize to an object has no reason or fields and is
/// answered with its sentence alone. The tag overrides any variant field named `reason`; that
/// field's text is still in the sentence.
pub fn refusal_reply(status: StatusCode, refusal: &(impl Serialize + std::fmt::Display)) -> Reply {
    refusal_reply_tagged(status, refusal, "error")
}

/// [`refusal_reply`] for a refusal whose serde tag is `tag` (the library's `MergeRefusal` is
/// tagged `kind`): the tag moves to `reason` the same way.
pub fn refusal_reply_tagged(
    status: StatusCode,
    refusal: &(impl Serialize + std::fmt::Display),
    tag: &str,
) -> Reply {
    let mut body = match serde_json::to_value(refusal) {
        Ok(serde_json::Value::Object(fields)) => fields,
        _ => serde_json::Map::new(),
    };
    if let Some(reason) = body.remove(tag) {
        body.insert("reason".to_string(), reason);
    }
    body.insert(
        "error".to_string(),
        serde_json::Value::String(refusal.to_string()),
    );
    (status, serde_json::Value::Object(body))
}

/// A JSON error response: `{"error": message}`.
pub fn fail(status: StatusCode, message: String) -> Response {
    respond(Ok(error_reply(status, message)))
}

/// The status of a failed package operation: 422 when the helper refused the request (the reason
/// is the message), 500 for anything else.
pub fn package_status(e: &crate::packages::PackageError) -> StatusCode {
    match e {
        crate::packages::PackageError::Refused(_) => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// `{error: <what went wrong>}` with the status of `package_status`.
pub fn package_failure(e: &crate::packages::PackageError) -> Response {
    fail(package_status(e), e.to_string())
}

/// The status and words for a gateway that cannot be reached: the one place they are said.
pub const GATEWAY_UNAVAILABLE: (StatusCode, &str) =
    (StatusCode::SERVICE_UNAVAILABLE, "Gateway not available");

/// 503 `{error: "Gateway not available"}`: the JSON reply for a gateway that cannot be reached
/// ([`GATEWAY_UNAVAILABLE`]).
pub fn gateway_unavailable() -> Reply {
    let (status, words) = GATEWAY_UNAVAILABLE;
    error_reply(status, words)
}

/// Why a playback command did not give its answer.
#[derive(Debug)]
pub enum PlaybackFailure {
    /// The call failed on the way: the gateway or the playback service behind it could not be
    /// reached, or the answer could not be read ([`transport_status`] says which).
    Unreachable(gateway_client::ClientError),
    /// The playback service refused the command.
    Refused(String),
    /// The gateway answered with an error, or the answer was not the one asked for (an old node).
    Unexpected(String),
}

impl std::fmt::Display for PlaybackFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlaybackFailure::Unreachable(e) => write!(f, "{e}"),
            PlaybackFailure::Refused(message) | PlaybackFailure::Unexpected(message) => {
                f.write_str(message)
            }
        }
    }
}

impl From<gateway_client::ClientError> for PlaybackFailure {
    fn from(e: gateway_client::ClientError) -> Self {
        match e {
            gateway_client::ClientError::Service(message) => PlaybackFailure::Unexpected(message),
            gateway_client::ClientError::Refused(message) => PlaybackFailure::Refused(message),
            other => PlaybackFailure::Unreachable(other),
        }
    }
}

/// The one policy for a playback command that failed, shared by every route (ADR-031 §S3):
/// - the playback service cannot answer for now: [`transport_status`] (503, or 504 timed out);
/// - it refused the command: [`playback_refusal_status`];
/// - it answered something unexpected (an old node, the wrong answer): 502, a lasting fault.
pub fn playback_failure_status(failure: &PlaybackFailure) -> StatusCode {
    match failure {
        PlaybackFailure::Unreachable(e) => transport_status(e),
        PlaybackFailure::Refused(message) => playback_refusal_status(message),
        PlaybackFailure::Unexpected(_) => StatusCode::BAD_GATEWAY,
    }
}

/// A playback service that said no: 409 with its words (ADR-031 §S3), except one too old to know
/// the command ([`gateway_client::is_unsupported_request`]), a lasting fault: 502 (ADR-016 §5).
pub fn playback_refusal_status(message: &str) -> StatusCode {
    refusal_status(playback_refusal_kind(message))
}

/// The kind of a playback refusal ([`playback_refusal_status`]).
fn playback_refusal_kind(message: &str) -> source_protocol::RefusalKind {
    if gateway_client::is_unsupported_request(message) {
        source_protocol::RefusalKind::Failed
    } else {
        source_protocol::RefusalKind::Conflict
    }
}

/// The one classification of a call over NNG that failed, whichever service it was for, by its
/// cause, so that a page can tell whether waiting can help:
/// - can't answer for now (`unavailable`): the gateway, or the service behind it
///   (`ServiceUnreachable`), cannot be reached, or the console gave up waiting;
/// - the service refused the request ([`playback_refusal_status`]: `conflict`);
/// - a lasting fault (`failed`): the gateway answered with an error of its own (an old node, a
///   service's answer it could not read), or its answer could not be read here.
pub fn transport_kind(error: &nng_transport::NngClientError) -> source_protocol::RefusalKind {
    use nng_transport::NngClientError as E;
    use source_protocol::RefusalKind as K;
    match error {
        E::Connection(_) | E::Nng(_) | E::ServiceUnreachable(_) => K::Unavailable,
        E::Refused(message) => playback_refusal_kind(message),
        E::Service(_) | E::Serialization(_) => K::Failed,
    }
}

/// Whether the console gave up waiting, dialling or for the reply: the one rule for timeouts.
fn timed_out(error: &nng_transport::NngClientError) -> bool {
    use nng_transport::{ConnectionError, NngClientError as E};
    matches!(
        error,
        E::Nng(nng::Error::TimedOut)
            | E::Connection(
                ConnectionError::Nng(nng::Error::TimedOut)
                    | ConnectionError::Dial {
                        cause: nng::Error::TimedOut,
                        ..
                    }
            )
    )
}

/// The status of a call over NNG that failed: its kind's ([`transport_kind`], by
/// [`refusal_status`]: 503, 409 or 502; ADR-049 §7.2 keeps 502 for a lasting fault behind the
/// console, 500 for the console's own bugs), or 504 when the console gave up waiting, which no
/// kind says.
pub fn transport_status(error: &nng_transport::NngClientError) -> StatusCode {
    if timed_out(error) {
        StatusCode::GATEWAY_TIMEOUT
    } else {
        refusal_status(transport_kind(error))
    }
}

/// The one policy for a source request that failed in transit: a source the gateway has no socket
/// for is 404 (the route exists; the source it fronts does not, ADR-038 §6.3); any other failure
/// is the gateway's ([`transport_status`]).
pub fn source_request_failure_status(error: &gateway_client::SourceRequestError) -> StatusCode {
    use gateway_client::SourceRequestError as E;
    match error {
        E::NotInstalled(_) => StatusCode::NOT_FOUND,
        E::Client(e) => transport_status(e),
    }
}

/// A `SourceError`'s refusal kind, by [`refusal_status`]: the one policy for every source route.
pub fn source_failure_status(error: &source_protocol::SourceError) -> StatusCode {
    refusal_status(error.refusal().kind)
}

/// A playback or library call that failed; each is classified by its own policy.
#[derive(Debug)]
pub enum Failure {
    Playback(PlaybackFailure),
    Library(ClientError),
}

impl From<PlaybackFailure> for Failure {
    fn from(f: PlaybackFailure) -> Self {
        Failure::Playback(f)
    }
}

impl From<ClientError> for Failure {
    fn from(e: ClientError) -> Self {
        Failure::Library(e)
    }
}

impl Failure {
    /// The status and `{error}` body this failure answers with.
    pub fn reply(&self) -> Reply {
        match self {
            Failure::Playback(f) => playback_failed(f),
            Failure::Library(e) => library_failed(e),
        }
    }
}

/// What a person reads of a playback failure: its own words, except a node that did not
/// understand the command (an old gateway or playback, [`gateway_client::is_unsupported_request`]),
/// which is told to upgrade (ADR-016 §5).
pub fn playback_failure_text(failure: &PlaybackFailure) -> String {
    match failure {
        PlaybackFailure::Refused(message) | PlaybackFailure::Unexpected(message)
            if gateway_client::is_unsupported_request(message) =>
        {
            mdma_client::upgrade_node_text("console")
        }
        other => other.to_string(),
    }
}

/// The reply for a playback command that failed ([`playback_failure_status`]).
pub fn playback_failed(failure: &PlaybackFailure) -> Reply {
    error_reply(
        playback_failure_status(failure),
        playback_failure_text(failure),
    )
}

/// The reply for a library call that failed ([`library_failure_status`]). A typed merge refusal
/// also says its `reason` (the refusal's `kind`) and its fields ([`refusal_reply_tagged`]).
pub fn library_failed(error: &ClientError) -> Reply {
    let status = library_failure_status(error);
    match error {
        ClientError::Protocol(ProtocolError::MergeRefused(refusal)) => {
            refusal_reply_tagged(status, refusal, "kind")
        }
        _ => error_reply(status, error.to_string()),
    }
}

/// The reply for a library call that failed on a track the request's path named: a track the
/// library does not know is a 404 (the path named it), anything else as [`library_failed`].
pub fn track_path_failed(error: &ClientError) -> Reply {
    let (status, body) = library_failed(error);
    match error {
        ClientError::Protocol(ProtocolError::TrackNotFound { .. }) => (StatusCode::NOT_FOUND, body),
        _ => (status, body),
    }
}

/// A failed call as a response, for the handlers that answer with a `Response`.
pub fn failure_response(failure: impl Into<Failure>) -> Response {
    reply_response(failure.into().reply())
}

/// 200 with `value` as JSON; a failed playback or library call is answered by its classifier
/// ([`Failure::reply`]); an unreachable gateway is the response `gw` already built.
pub fn json_or_failure<T: Serialize, E: Into<Failure>>(
    reply: Result<Result<T, E>, Response>,
) -> Response {
    match reply {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(failure)) => failure_response(failure),
        Err(response) => response,
    }
}

/// Connect with `connect` and run `f` against the connection, on a blocking thread so the NNG
/// round trips do not hold up an async worker. A connection that cannot be made is the reply
/// `connect` gives.
#[allow(clippy::result_large_err)]
async fn blocking<C: 'static, T, F>(
    state: &Arc<AppState>,
    connect: impl FnOnce(&AppState) -> Result<C, Reply> + Send + 'static,
    f: F,
) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce(&C) -> T + Send + 'static,
{
    let state = Arc::clone(state);
    match tokio::task::spawn_blocking(move || connect(&state).map(|c| f(&c))).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(reply)) => Err(reply_response(reply)),
        Err(e) => Err(fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

/// Run `f` against a fresh gateway connection. 503 when the gateway cannot be reached.
#[allow(clippy::result_large_err)]
pub async fn gw<T, F>(state: &Arc<AppState>, f: F) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce(&GatewayClient) -> T + Send + 'static,
{
    blocking(
        state,
        |s| s.gateway_client().ok_or_else(gateway_unavailable),
        f,
    )
    .await
}

/// [`gw`], for a request that is slow by nature: a reply may take `timeout` instead of the
/// transport's default (a write the node answers after its own work, like `SET_TIMEOUT`).
/// The dial waits as in `gw`, so an unreachable gateway is still a 503 at once.
#[allow(clippy::result_large_err)]
pub async fn gw_with<T, F>(
    state: &Arc<AppState>,
    timeout: std::time::Duration,
    f: F,
) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce(&GatewayClient) -> T + Send + 'static,
{
    blocking(
        state,
        move |s| {
            s.gateway_client_with_timeout(timeout)
                .ok_or_else(gateway_unavailable)
        },
        f,
    )
    .await
}

/// Run `f` against the library as [`library_backend`] reaches it. 503 when the gateway cannot be
/// reached.
#[allow(clippy::result_large_err)]
pub async fn lib<T, F>(state: &Arc<AppState>, f: F) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce(&LibraryBackend) -> T + Send + 'static,
{
    blocking(state, library_backend, f).await
}

/// One playback command; the playback service's answer, or why there is none.
pub fn send(
    client: &GatewayClient,
    command: &Command,
) -> Result<Option<ResponseData>, PlaybackFailure> {
    match client.playback_command(command)? {
        PlaybackResponse::Ok { data } => Ok(data),
        PlaybackResponse::Err { message } => Err(PlaybackFailure::Refused(message)),
    }
}

/// A reply as a response (for the handlers that answer with a `Response`).
pub fn reply_response(reply: Reply) -> Response {
    respond(Ok(reply))
}

/// The library, reached through the gateway by mdma_client's one gateway path (so a gateway that
/// rejects a request maps the same here as in the CLI). A gateway that cannot be reached is a 503.
pub fn library_backend(state: &AppState) -> Result<LibraryBackend, Reply> {
    LibraryBackend::connect_gateway(&state.gateway).map_err(|_| gateway_unavailable())
}

/// The one policy for a library call that failed, shared by every route:
/// - transport ([`transport_status`]: the gateway or the library behind it cannot be reached:
///   503, or 504 timed out; an answer that cannot be read: 502);
/// - no such playlist, bin entry or recording, or a layer that is not installed: 404;
/// - a grid, a cue or a phrase start that changed under the edit (`GridChanged`, `CueChanged`,
///   `SectionsChanged`): 409;
/// - a playlist that already exists, a track holding a fact from a newer mdma that a merge
///   cannot retire, or a fact of a kind from a newer mdma that the library cannot take (the
///   node is older than the data, or the state of the node conflicts with the request): 409;
/// - input the library refused (an unknown or ambiguous hash, a malformed or oversize fact
///   (ADR-053), a merge with nothing to merge or of a copy into itself, ...): 422;
/// - a merge whose copies are not (or no longer) one duplicate group: 409, as for a purged
///   track;
/// - a spectrum backfill the node's disk has no room for: 507;
/// - anything else (`InvalidRequest` from an old node, `Internal` such as a full disk, a failed
///   ingestion): 502, a lasting fault behind the console.
pub fn library_failure_status(error: &ClientError) -> StatusCode {
    match error {
        ClientError::Transport(e) => transport_status(e),
        ClientError::Protocol(
            ProtocolError::PlaylistNotFound { .. }
            | ProtocolError::BinEntryNotFound { .. }
            | ProtocolError::LayerAbsent { .. }
            | ProtocolError::RecordingNotFound { .. },
        ) => StatusCode::NOT_FOUND,
        ClientError::Protocol(
            ProtocolError::AmbiguousHash { .. }
            | ProtocolError::HashNotCanonical { .. }
            | ProtocolError::TrackNotFound { .. }
            | ProtocolError::InboxFileNotFound { .. }
            | ProtocolError::InvalidPlaylistName { .. }
            | ProtocolError::InvalidEdit { .. }
            | ProtocolError::ServiceFactsToOwnedLayer
            | ProtocolError::RecordingOutsideRecordings { .. }
            | ProtocolError::InvalidFact { .. }
            | ProtocolError::NoGrid
            | ProtocolError::NoCueHere
            | ProtocolError::EmptyLoop
            | ProtocolError::NothingBeneath
            | ProtocolError::NothingToUndo
            | ProtocolError::NothingToRedo
            | ProtocolError::NothingToAdopt
            | ProtocolError::NotRekordbox
            | ProtocolError::NotAdopted
            | ProtocolError::WouldCross
            | ProtocolError::NoNextStart
            | ProtocolError::NoPhrase
            | ProtocolError::NoLength,
        ) => StatusCode::UNPROCESSABLE_ENTITY,
        ClientError::Protocol(
            ProtocolError::PlaylistAlreadyExists { .. }
            | ProtocolError::GridChanged(_)
            | ProtocolError::CueChanged(_)
            | ProtocolError::SectionsChanged(_)
            | ProtocolError::FactKindTooNew { .. }
            | ProtocolError::UnknownFactKind { .. }
            | ProtocolError::TrackNotBinned { .. }
            | ProtocolError::TrackPurged { .. }
            | ProtocolError::BinBusy,
        ) => StatusCode::CONFLICT,
        ClientError::Protocol(ProtocolError::TrackPurgeFailed { .. }) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
        ClientError::Protocol(ProtocolError::InsufficientSpace { .. }) => {
            StatusCode::INSUFFICIENT_STORAGE
        }
        ClientError::Protocol(ProtocolError::MergeRefused(refusal)) if refusal.is_bad_request() => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        ClientError::Protocol(ProtocolError::MergeRefused(_)) => StatusCode::CONFLICT,
        ClientError::Protocol(
            ProtocolError::IngestionFailed { .. }
            | ProtocolError::Internal { .. }
            | ProtocolError::InvalidRequest { .. },
        ) => StatusCode::BAD_GATEWAY,
    }
}

/// The reply for a hash that did not resolve: a library lookup that failed is classified by
/// [`library_failure_status`]; any other refusal (not in the queue, ambiguous in or across the
/// queue and library, not full) is a 422.
pub fn resolve_failed(e: ResolveError) -> Reply {
    let status = match e.library_failure() {
        Some(source) => library_failure_status(source),
        None => StatusCode::UNPROCESSABLE_ENTITY,
    };
    error_reply(status, e.to_string())
}

/// The hashes of a request as given, or the 400 response for none.
#[allow(clippy::result_large_err)]
pub fn parse_hashes(hashes: Vec<String>) -> Result<Vec<ContentHash>, Response> {
    if hashes.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "no hashes given".to_string()));
    }
    Ok(hashes.into_iter().map(ContentHash::new).collect())
}

/// The canonical hash of each of `hashes`, for adding to the queue: the one resolver for
/// everything bound for playback (ADR-026). Every hash is looked up in the library, full ones
/// too; the first it cannot resolve fails the lot with `{error}` naming it ([`resolve_failed`]),
/// before anything is sent.
pub fn resolve_for_playback(
    state: &AppState,
    hashes: &[ContentHash],
) -> Result<Vec<CanonicalHash>, Reply> {
    library_backend(state)?
        .resolve_for_playback(hashes)
        .map_err(resolve_failed)
}

/// Like [`resolve_for_playback`], for making `hashes` the whole `queue` (an edit or a replace):
/// entries the queue holds stay even when their track has left the library, new ones must exist
/// in it. The library is asked in batches; a debug line gives the row count and how many
/// requests that took, so a log shows the batch path ran.
pub fn resolve_for_queue_replace(
    state: &AppState,
    queue: &[ContentHash],
    hashes: &[ContentHash],
) -> Result<Vec<CanonicalHash>, Reply> {
    let resolved = library_backend(state)?
        .resolve_for_queue_replace(queue, hashes)
        .map_err(resolve_failed)?;
    tracing::debug!(
        rows = hashes.len(),
        library_requests = resolved.library_requests,
        "queue edit resolved"
    );
    Ok(resolved.hashes)
}

/// Queue entries for resolved `hashes`, all from the audio source.
pub fn queue_entries(hashes: Vec<CanonicalHash>) -> Vec<(ContentHash, SourceName)> {
    hashes
        .into_iter()
        .map(|h| (h.into(), SourceName::audio()))
        .collect()
}

/// One library request, mapped as mdma_client maps it everywhere: the library's own error
/// answer is a protocol error, a gateway that rejects the request is one too, and only a failed
/// transport is a transport error.
pub fn library(
    client: &GatewayClient,
    request: &LibraryRequest,
) -> Result<LibraryResponse, ClientError> {
    match client
        .library_request(request)
        .map_err(map_gw_to_lib_error)?
    {
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        response => Ok(response),
    }
}

/// How a write's answer becomes a reply: `None` for an answer that is not one of the write's
/// outcomes.
pub type Interpret = fn(LibraryResponse) -> Option<Reply>;

/// Send `request` and say what the library answered, as `interpret` reads it. Any other answer
/// is a 502, as is every library failure ([`library_failed`]).
pub fn written(client: &GatewayClient, request: &LibraryRequest, interpret: Interpret) -> Reply {
    match library(client, request) {
        Ok(response) => {
            interpret(response).unwrap_or_else(|| library_failed(&unexpected_library_response()))
        }
        Err(e) => library_failed(&e),
    }
}

/// Send `request` over one gateway connection and answer as `interpret` reads the library's
/// answer. 503 when the gateway cannot be reached.
pub async fn forward(
    state: &Arc<AppState>,
    request: LibraryRequest,
    interpret: Interpret,
) -> Response {
    respond(gw(state, move |client| written(client, &request, interpret)).await)
}

/// [`forward`] for a request that is slow by nature: the answer may take `timeout` ([`gw_with`]).
pub async fn forward_with(
    state: &Arc<AppState>,
    timeout: std::time::Duration,
    request: LibraryRequest,
    interpret: Interpret,
) -> Response {
    respond(
        gw_with(state, timeout, move |client| {
            written(client, &request, interpret)
        })
        .await,
    )
}

/// The library answered with something other than the answer to the request.
pub fn unexpected_library_response() -> ClientError {
    ClientError::Protocol(ProtocolError::Internal {
        message: "Unexpected library response".to_string(),
    })
}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// A refusal as the services state them: an enum tagged `error`, with a sentence of its own.
    #[derive(Debug, serde::Serialize, thiserror::Error)]
    #[serde(tag = "error", rename_all = "snake_case")]
    enum Refusal {
        #[error("no thing has the id {id}")]
        NoThing { id: u32 },
        #[error("try again later")]
        NotNow,
    }

    #[test]
    fn a_refusal_is_its_sentence_its_reason_and_its_fields() {
        assert_eq!(
            refusal_reply(StatusCode::NOT_FOUND, &Refusal::NoThing { id: 7 }),
            (
                StatusCode::NOT_FOUND,
                json!({"error": "no thing has the id 7", "reason": "no_thing", "id": 7})
            )
        );
    }

    #[test]
    fn a_refusal_without_fields_is_the_sentence_and_the_reason() {
        assert_eq!(
            refusal_reply(StatusCode::CONFLICT, &Refusal::NotNow),
            (
                StatusCode::CONFLICT,
                json!({"error": "try again later", "reason": "not_now"})
            )
        );
    }

    /// Something that cannot be a JSON object still answers with its sentence.
    #[test]
    fn a_refusal_that_is_not_an_object_is_still_answered_with_its_sentence() {
        #[derive(serde::Serialize, thiserror::Error, Debug)]
        #[error("plain")]
        struct Plain;
        assert_eq!(
            refusal_reply(StatusCode::BAD_GATEWAY, &Plain),
            (StatusCode::BAD_GATEWAY, json!({"error": "plain"}))
        );
    }
}

/// Each failure has the status of its cause, so that a page can tell "can't answer for now"
/// (503, 504: waiting can help) from a refusal (4xx) and a lasting fault (502).
#[cfg(test)]
mod failure_status_tests {
    use super::*;
    use nng_transport::{ConnectionError, NngClientError as E};
    use pretty_assertions::assert_eq;

    /// The gateway's own words for a service it could not reach.
    fn words(service: &str) -> String {
        match gateway_client::GatewayResponse::service_unreachable(
            service,
            "recv failed: Timed out",
        ) {
            gateway_client::GatewayResponse::Error { message } => message,
            other => panic!("not an error: {other:?}"),
        }
    }

    /// That answer as gateway_client reads it.
    fn unreachable(service: &str) -> E {
        gateway_client::gateway_error(words(service))
    }

    fn unreadable() -> serde_json::Error {
        serde_json::from_str::<u8>("x").unwrap_err()
    }

    #[test]
    fn a_call_that_cannot_answer_for_now_is_503_or_504_when_the_console_gave_up_waiting() {
        let cases = [
            (E::Nng(nng::Error::TimedOut), StatusCode::GATEWAY_TIMEOUT),
            (
                E::Connection(ConnectionError::Nng(nng::Error::TimedOut)),
                StatusCode::GATEWAY_TIMEOUT,
            ),
            (
                E::Connection(ConnectionError::Dial {
                    address: "tcp://node:5555".into(),
                    cause: nng::Error::TimedOut,
                }),
                StatusCode::GATEWAY_TIMEOUT,
            ),
            (
                E::Connection(ConnectionError::Dial {
                    address: "tcp://node:5555".into(),
                    cause: nng::Error::ConnectionRefused,
                }),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                E::Nng(nng::Error::ConnectionRefused),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (E::Nng(nng::Error::Closed), StatusCode::SERVICE_UNAVAILABLE),
            (
                E::Connection(ConnectionError::DnsResolution("no host".into())),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (unreachable("library"), StatusCode::SERVICE_UNAVAILABLE),
            (unreachable("playback"), StatusCode::SERVICE_UNAVAILABLE),
            (
                unreachable("source 'bandcamp'"),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(transport_status(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn a_refusal_is_409_and_a_lasting_fault_behind_the_console_is_502() {
        let cases = [
            (E::Refused("no such device".into()), StatusCode::CONFLICT),
            (
                E::Refused("invalid command: unknown variant `x`".into()),
                StatusCode::BAD_GATEWAY,
            ),
            (
                E::Service("library response parse error: expected value".into()),
                StatusCode::BAD_GATEWAY,
            ),
            (
                E::Service("Invalid request: unknown variant `x`".into()),
                StatusCode::BAD_GATEWAY,
            ),
            // An answer this console cannot read is the node's lasting fault, as the gateway's
            // own parse error is.
            (E::Serialization(unreadable()), StatusCode::BAD_GATEWAY),
        ];
        for (error, expected) in cases {
            assert_eq!(transport_status(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn a_playback_command_is_409_refused_502_old_or_unexpected_503_or_504_unreachable() {
        let status = |e: E| playback_failure_status(&PlaybackFailure::from(e));
        assert_eq!(
            status(E::Refused("no such device".into())),
            StatusCode::CONFLICT
        );
        assert_eq!(
            status(E::Refused("invalid command: unknown variant `x`".into())),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            status(E::Service("Unexpected response".into())),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            status(unreachable("playback")),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            status(E::Nng(nng::Error::TimedOut)),
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(
            status(E::Nng(nng::Error::ConnectionRefused)),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    /// The words of an unreachable playback service stay the gateway's own.
    #[test]
    fn an_unreachable_playback_service_keeps_the_gateways_words() {
        let failure = PlaybackFailure::from(unreachable("playback"));
        assert!(
            matches!(failure, PlaybackFailure::Unreachable(_)),
            "{failure:?}"
        );
        assert_eq!(playback_failed(&failure).1["error"], words("playback"));
    }

    #[test]
    fn a_library_that_cannot_answer_for_now_is_503_or_504() {
        let via_gateway = |e: E| library_failure_status(&map_gw_to_lib_error(e));
        assert_eq!(
            via_gateway(unreachable("library")),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            via_gateway(E::Nng(nng::Error::TimedOut)),
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(
            via_gateway(E::Nng(nng::Error::ConnectionRefused)),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[test]
    fn a_lasting_fault_in_the_library_is_502() {
        let internal = |m: &str| {
            library_failure_status(&ClientError::Protocol(ProtocolError::Internal {
                message: m.into(),
            }))
        };
        assert_eq!(internal("disk full"), StatusCode::BAD_GATEWAY);
        assert_eq!(
            internal("No space left on device (os error 28)"),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            library_failure_status(&map_gw_to_lib_error(E::Service(
                "Invalid request: unknown variant `x`".into()
            ))),
            StatusCode::BAD_GATEWAY
        );
    }
}

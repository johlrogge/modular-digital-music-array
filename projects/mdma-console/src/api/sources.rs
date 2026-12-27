//! Generic source routes (ADR-038 §6.5): `GET /api/sources` and `/api/sources/:name/...`.
//!
//! Nothing here knows a source by name. A request to `/api/sources/:name/...` is guarded by what
//! the source says it is (`Describe`, through the gateway's `DescribeSources`):
//!
//! - 400: `:name` is not a source name (the gateway is not asked);
//! - 404: no such source (no socket: not installed, or it has stopped);
//! - 503: the source has a socket but could not be described; `{error, cause}`, the cause being
//!   the gateway's (`timed_out`, `unsupported`, `gateway_too_old`, ...);
//! - 403: the source is described but its capabilities do not allow the request
//!   (`SourceDescription::allows_kind`); `{error, request, capability}`. 403 rather than 405: the
//!   method is fine, this source has not got the capability;
//! - 422: the source refused a value (`SourceError::InvalidRequest`), or a config value does not
//!   fit the source's `ConfigPage` (or is given twice); 413: a config value over
//!   `MAX_CONFIG_VALUE_BYTES`;
//! - every other refusal by `source_failure_status`, every failure of the gateway by
//!   `gateway_failure_status`; 502 for an answer that is not the one asked for.
//!
//! Descriptions are cached for [`SOURCES_CACHE_TTL`], because a hung source adds up to the
//! gateway's probe timeout to every `DescribeSources` (§6.5.3). A source the cached answer does
//! not describe is looked up once more, so a source that was just installed or has recovered is
//! found, but only when that answer is older than [`MISS_REFRESH_AFTER`] (a page that polls a
//! missing source must not make the gateway probe on every poll), and concurrent refreshes share
//! one gateway call.
//!
//! No HTTP route on purpose, because nothing in the UI uses them yet: `CheckUpdates`,
//! `GetCheckStatus`, `CancelDownload`, `ResyncItem`, `CheckItem` and `GetPlaylist`.
//!
//! The old `/bandcamp/*` and `/api/bandcamp/*` routes call the handlers here with the console's
//! `--source-name` ([`console_source`]).

use super::library::playlist_name;
use super::{
    error_reply, fail, gateway_failure_status, gw, reply_response, respond, source_failure_status,
    source_request_failure_status, Reply,
};
use crate::AppState;
use axum::{
    extract::{Multipart, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use gateway_client::{GatewayClient, SourceEntry, SourceName, SourceRequest, SourceResponse};
use playlist_import::default_import_name;
use serde::{Deserialize, Serialize};
use source_protocol::{
    Capability, ConfigFieldKind, ConfigKey, ConfigPage, ConfigValue, DownloadState,
    ImportJobStatus, ImportPhase, ImportResult, PlaylistLinkInfo, PlaylistSyncJobStatus,
    PlaylistSyncPhase, QueueStatus, RequestKind, SourceConfig, SourceDescription,
    SourcePlaylistSummary, MAX_CONFIG_VALUE_BYTES,
};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long the descriptions of the sources are kept. Short: a source that is installed or
/// removed shows up within seconds; long enough that a page that asks on every load does not make
/// the gateway probe every source each time.
pub const SOURCES_CACHE_TTL: Duration = Duration::from_secs(5);

/// The default of `SourcesCache::miss_refresh_after`: a cached answer older than this is asked
/// again when it lacks the source a request names. Short, but it bounds the gateway probes a
/// poller of a missing or hung source causes to about one a second.
pub const MISS_REFRESH_AFTER: Duration = Duration::from_secs(1);

/// The body limit of a config upload (a cookie file and a username fit in far less; the cap on
/// one value is `MAX_CONFIG_VALUE_BYTES`).
pub const CONFIG_BODY_LIMIT: usize = 1024 * 1024;

/// What asking the gateway to describe the sources came to: the entries, or the reply that says
/// why not.
type Attempt = Result<Vec<SourceEntry>, Reply>;

/// The last answer of `DescribeSources`, kept for [`SOURCES_CACHE_TTL`].
pub struct SourcesCache {
    slot: Mutex<Option<(Instant, Vec<SourceEntry>)>>,
    /// The last attempt to ask the gateway, failed or not, and when it ended.
    last_attempt: Mutex<Option<(Instant, Attempt)>>,
    /// Held while the gateway is asked, so concurrent refreshes make one call.
    flight: tokio::sync::Mutex<()>,
    /// See [`MISS_REFRESH_AFTER`].
    miss_refresh_after: Duration,
}

impl Default for SourcesCache {
    fn default() -> Self {
        Self::with_miss_refresh_after(MISS_REFRESH_AFTER)
    }
}

impl SourcesCache {
    /// A cache that asks again for a missing source when its answer is older than
    /// `miss_refresh_after`.
    pub fn with_miss_refresh_after(miss_refresh_after: Duration) -> Self {
        Self {
            slot: Mutex::default(),
            last_attempt: Mutex::default(),
            flight: tokio::sync::Mutex::default(),
            miss_refresh_after,
        }
    }

    fn last_attempt(&self) -> Option<(Instant, Attempt)> {
        self.last_attempt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn record(&self, attempt: &Attempt) -> Instant {
        let at = match attempt {
            Ok(entries) => self.put(entries.clone()),
            Err(_) => Instant::now(),
        };
        *self
            .last_attempt
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((at, attempt.clone()));
        at
    }

    /// The cached answer and when it was fetched, if it is younger than [`SOURCES_CACHE_TTL`].
    fn get(&self) -> Option<(Instant, Vec<SourceEntry>)> {
        self.get_within(SOURCES_CACHE_TTL)
    }

    fn get_within(&self, ttl: Duration) -> Option<(Instant, Vec<SourceEntry>)> {
        self.latest().filter(|(at, _)| at.elapsed() < ttl)
    }

    /// The last answer, however old.
    fn latest(&self) -> Option<(Instant, Vec<SourceEntry>)> {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn put(&self, entries: Vec<SourceEntry>) -> Instant {
        let at = Instant::now();
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((at, entries));
        at
    }
}

/// What `describe` found, and when the gateway was asked for it.
struct Found {
    entries: Vec<SourceEntry>,
    fetched_at: Instant,
}

/// The entries of `DescribeSources` as cached, asked for again once when `wanted` finds what the
/// caller looks for missing and the cached answer is older than the miss-refresh window: a source
/// that was just installed or has recovered is found, but a poller of a missing one does not make
/// the gateway probe on every poll.
async fn describe_until(
    state: &Arc<AppState>,
    wanted: impl Fn(&[SourceEntry]) -> bool,
) -> Result<Found, Lookup> {
    let found = describe(state, false).await?;
    if !wanted(&found.entries) && found.fetched_at.elapsed() >= state.sources.miss_refresh_after {
        return refresh(state).await;
    }
    Ok(found)
}

/// Why a source could not be looked up or asked, until the HTTP edge turns it into a response.
#[derive(Debug)]
pub enum Lookup {
    /// The gateway cannot be reached (503 "Gateway not available").
    Unavailable,
    /// Any other failure, as the reply to send (404, 503 `{error, cause}`, 403, 502, ...).
    Refused(Reply),
}

impl From<Reply> for Lookup {
    fn from(reply: Reply) -> Self {
        Lookup::Refused(reply)
    }
}

impl From<Lookup> for Response {
    fn from(lookup: Lookup) -> Self {
        reply_response(match lookup {
            Lookup::Unavailable => super::gateway_unavailable(),
            Lookup::Refused(reply) => reply,
        })
    }
}

/// Run `f` against a fresh gateway connection, on a blocking thread. [`Lookup::Unavailable`] when
/// the gateway cannot be reached.
async fn with_gateway<T, F>(state: &Arc<AppState>, f: F) -> Result<T, Lookup>
where
    T: Send + 'static,
    F: FnOnce(&GatewayClient) -> T + Send + 'static,
{
    let state = Arc::clone(state);
    match tokio::task::spawn_blocking(move || state.gateway_client().map(|client| f(&client))).await
    {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Err(Lookup::Unavailable),
        Err(e) => Err(Lookup::Refused(error_reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        ))),
    }
}

/// The entries of `DescribeSources`: the cached ones unless `fresh`, else asked of the gateway
/// (and cached). A gateway that cannot be reached or that fails is why not.
async fn describe(state: &Arc<AppState>, fresh: bool) -> Result<Found, Lookup> {
    if !fresh {
        if let Some((fetched_at, entries)) = state.sources.get() {
            return Ok(Found {
                entries,
                fetched_at,
            });
        }
    }
    refresh(state).await
}

/// Ask the gateway to describe the sources and cache the answer. A refresh that began while
/// another was in flight takes that one's outcome, a failure too, instead of asking again.
async fn refresh(state: &Arc<AppState>) -> Result<Found, Lookup> {
    let wanted_at = Instant::now();
    let _flight = state.sources.flight.lock().await;
    let attempt = match state.sources.last_attempt() {
        Some((at, attempt)) if at >= wanted_at => (at, attempt),
        _ => {
            let attempt: Attempt = with_gateway(state, |client| client.describe_sources())
                .await?
                .map_err(|e| error_reply(gateway_failure_status(&e), e.to_string()));
            (state.sources.record(&attempt), attempt)
        }
    };
    match attempt {
        (fetched_at, Ok(entries)) => Ok(Found {
            entries,
            fetched_at,
        }),
        (_, Err(reply)) => Err(Lookup::Refused(reply)),
    }
}

/// 404: the source has no socket.
fn not_installed(name: &SourceName) -> Reply {
    error_reply(
        StatusCode::NOT_FOUND,
        format!("source '{name}' is not installed"),
    )
}

/// The description of `name`, or why there is none: 404 for a source with no socket, 503
/// `{error, cause}` for one that could not be described.
async fn describe_source(
    state: &Arc<AppState>,
    name: &SourceName,
) -> Result<SourceDescription, Lookup> {
    let found = describe_until(state, |entries| {
        entries
            .iter()
            .any(|e| matches!(e, SourceEntry::Described(d) if &d.name == name))
    })
    .await?;
    match found.entries.into_iter().find(|e| e.name() == name) {
        Some(SourceEntry::Described(description)) => Ok(description),
        Some(SourceEntry::Undescribed { cause, .. }) => Err(Lookup::Refused((
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({
                "error": format!("source '{name}' is unavailable: {cause}"),
                "cause": cause,
            }),
        ))),
        None => Err(Lookup::Refused(not_installed(name))),
    }
}

/// The one source whose description has `capability`, by the descriptions the gateway last gave
/// (cached, and asked again once when none has it, see [`describe_until`]): clients address what a
/// source can do, not what it is called. `None` for no such source, for several, and when the
/// gateway cannot be asked.
pub async fn source_with(state: &Arc<AppState>, capability: Capability) -> Option<SourceName> {
    let found = describe_until(state, |entries| {
        entries
            .iter()
            .any(|e| matches!(e, SourceEntry::Described(d) if d.capabilities.contains(&capability)))
    })
    .await
    .ok()?;
    let mut having = found.entries.into_iter().filter_map(|entry| match entry {
        SourceEntry::Described(d) if d.capabilities.contains(&capability) => Some(d.name),
        _ => None,
    });
    match (having.next(), having.next()) {
        (Some(name), None) => Some(name),
        _ => None,
    }
}

/// The capability that allows requests of `kind`, if one does.
pub fn capability_for(kind: RequestKind) -> Option<Capability> {
    Capability::ALL
        .into_iter()
        .find(|capability| capability.requests().contains(&kind))
}

/// 403 `{error, request, capability}` unless the source's capabilities allow requests of `kind`.
fn require(
    description: &SourceDescription,
    name: &SourceName,
    kind: RequestKind,
) -> Result<(), Reply> {
    if description.allows_kind(kind) {
        return Ok(());
    }
    let request = serde_json::to_value(kind).unwrap_or_default();
    let capability = capability_for(kind).map(Capability::as_str);
    let needs = capability.map_or(String::new(), |c| format!(" (capability '{c}')"));
    Err((
        StatusCode::FORBIDDEN,
        serde_json::json!({
            "error": format!(
                "source '{name}' cannot do '{}'{needs}",
                request.as_str().unwrap_or_default()
            ),
            "request": request,
            "capability": capability,
        }),
    ))
}

/// The description of `name` if it allows requests of `kind`, or why not (404, 503 or 403).
async fn lookup(
    state: &Arc<AppState>,
    name: &SourceName,
    kind: RequestKind,
) -> Result<SourceDescription, Lookup> {
    let description = describe_source(state, name).await?;
    require(&description, name, kind)?;
    Ok(description)
}

/// [`lookup`] as the guard of every route: the response that says why not.
#[allow(clippy::result_large_err)]
async fn guarded(
    state: &Arc<AppState>,
    name: &SourceName,
    kind: RequestKind,
) -> Result<SourceDescription, Response> {
    lookup(state, name, kind).await.map_err(Response::from)
}

/// The path segment that names the console's own source (`--source-name`), for the legacy routes
/// that call the generic handlers.
pub fn console_source(state: &AppState) -> Path<String> {
    Path(state.source_name.to_string())
}

/// `:name` of a path as a source name, or the 400 response.
#[allow(clippy::result_large_err)]
fn parse_name(name: &str) -> Result<SourceName, Response> {
    SourceName::new(name).map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))
}

/// Run `route` for the source named by `name`, or answer 400 for a name no source can have.
async fn named<Fut: Future<Output = Response>>(
    name: &str,
    route: impl FnOnce(SourceName) -> Fut,
) -> Response {
    match parse_name(name) {
        Ok(name) => route(name).await,
        Err(response) => response,
    }
}

/// How the source's answer becomes a reply: `None` for an answer that is not the one asked for.
type SourceInterpret = fn(SourceResponse) -> Option<Reply>;

/// One request to the source: what `read` makes of its answer, or the reply that says why there is
/// none (a refusal by `source_failure_status`, a failure by `source_request_failure_status`, 502
/// for an answer that is not the one asked for).
pub(super) fn ask_source<T>(
    client: &GatewayClient,
    source: &SourceName,
    request: &SourceRequest,
    read: impl FnOnce(SourceResponse) -> Option<T>,
) -> Result<T, Reply> {
    match client.source_request(source, request) {
        Ok(SourceResponse::Error(e)) => Err(error_reply(source_failure_status(&e), e.to_string())),
        Ok(answer) => read(answer)
            .ok_or_else(|| error_reply(StatusCode::BAD_GATEWAY, "Unexpected response from source")),
        Err(e) => Err(error_reply(
            source_request_failure_status(&e),
            e.to_string(),
        )),
    }
}

/// Send `request` to the source over one gateway connection and answer as `interpret` reads its
/// answer. The source has been described and `request` allowed by then.
async fn send(
    state: &Arc<AppState>,
    name: SourceName,
    request: SourceRequest,
    interpret: SourceInterpret,
) -> Response {
    respond(
        gw(state, move |client| {
            ask_source(client, &name, &request, interpret).unwrap_or_else(|reply| reply)
        })
        .await,
    )
}

/// The guarded call: describe the source, check that it allows `request`, send it.
async fn call(
    state: &Arc<AppState>,
    name: SourceName,
    request: SourceRequest,
    interpret: SourceInterpret,
) -> Response {
    if let Err(response) = guarded(state, &name, request.kind()).await {
        return response;
    }
    send(state, name, request, interpret).await
}

/// `value` as the body of a reply with `status`.
fn json_reply<T: Serialize>(status: StatusCode, value: &T) -> Reply {
    match serde_json::to_value(value) {
        Ok(body) => (status, body),
        Err(e) => error_reply(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn success() -> Reply {
    (StatusCode::OK, serde_json::json!({ "success": true }))
}

// ---- GET /api/sources ----

#[derive(Debug, Deserialize)]
pub struct ListParams {
    /// `?fresh=1` asks the gateway instead of the cache (`0` and `false` do not).
    fresh: Option<String>,
}

impl ListParams {
    fn wants_fresh(&self) -> bool {
        self.fresh
            .as_deref()
            .is_some_and(|v| !matches!(v, "0" | "false"))
    }
}

/// `GET /api/sources[?fresh=1]`: what `DescribeSources` answered, as it is: an array of
/// `{type: "described", data: {...}}` and `{type: "undescribed", data: {name, cause}}`. A source
/// with no socket is not in it. Cached for [`SOURCES_CACHE_TTL`]; `fresh` asks again.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Query(params): Query<ListParams>,
) -> Response {
    match describe(&state, params.wants_fresh()).await {
        Ok(found) => Json(found.entries).into_response(),
        Err(lookup) => lookup.into(),
    }
}

// ---- purchases ----

/// The queue in the answer to `GetQueueStatus`.
fn as_queue(answer: SourceResponse) -> Option<QueueStatus> {
    match answer {
        SourceResponse::QueueStatus(queue) => Some(queue),
        _ => None,
    }
}

/// The config in the answer to `GetConfig`.
fn as_config(answer: SourceResponse) -> Option<SourceConfig> {
    match answer {
        SourceResponse::Config(config) => Some(config),
        _ => None,
    }
}

fn queue_answer(answer: SourceResponse) -> Option<Reply> {
    as_queue(answer).map(|queue| json_reply(StatusCode::OK, &queue))
}

/// `GET /api/sources/:name/queue`: the source's download queue as `GetQueueStatus` says it:
/// `{active, queued, completed, failed, state}`. 403 for a source without `Purchases`.
pub async fn queue(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| {
        call(&state, name, SourceRequest::GetQueueStatus, queue_answer)
    })
    .await
}

/// A source's queue and config as the legacy `/bandcamp/status` view needs them.
pub struct QueueAndConfig {
    pub queue: QueueStatus,
    pub config: SourceConfig,
    /// The keys of the required fields with no value (`SourceDescription::missing`): the source
    /// is configured when there are none.
    pub missing: Vec<ConfigKey>,
}

/// The keys of the required fields of `description` that `config` has no value for.
fn missing_keys(description: &SourceDescription, config: &SourceConfig) -> Vec<ConfigKey> {
    description
        .missing(config)
        .into_iter()
        .map(|field| field.key.clone())
        .collect()
}

/// The queue and the config of `name` (`GetQueueStatus` and `GetConfig`, one gateway connection)
/// for a source that has both `Purchases` and `Config`. Otherwise why not: [`Lookup::Unavailable`]
/// for a gateway that cannot be reached, else the reply (404, 503, 403 or the source's failure).
pub async fn queue_and_config(
    state: &Arc<AppState>,
    name: SourceName,
) -> Result<QueueAndConfig, Lookup> {
    let description = lookup(state, &name, RequestKind::GetQueueStatus).await?;
    require(&description, &name, RequestKind::GetConfig)?;
    with_gateway(state, move |client| {
        let queue = ask_source(client, &name, &SourceRequest::GetQueueStatus, as_queue)?;
        let config = ask_source(client, &name, &SourceRequest::GetConfig, as_config)?;
        let missing = missing_keys(&description, &config);
        Ok(QueueAndConfig {
            queue,
            config,
            missing,
        })
    })
    .await?
    .map_err(Lookup::Refused)
}

fn sync_answer(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::SyncStarted {
            total_items,
            new_items,
        } => Some((
            StatusCode::OK,
            serde_json::json!({
                "success": true,
                "total_items": total_items,
                "new_items": new_items,
            }),
        )),
        _ => None,
    }
}

/// `POST /api/sources/:name/sync`: start syncing the collection. 200 `{success, total_items,
/// new_items}`.
pub async fn sync(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| {
        call(&state, name, SourceRequest::Sync, sync_answer)
    })
    .await
}

#[derive(Serialize)]
struct DownloadJson {
    id: String,
    artist: String,
    title: String,
    state: String,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    error: Option<String>,
}

fn downloads_answer(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::Downloads(downloads) => {
            let body: Vec<DownloadJson> = downloads
                .into_iter()
                .map(|d| {
                    let error = match &d.state {
                        DownloadState::Failed { message } => Some(message.clone()),
                        _ => None,
                    };
                    DownloadJson {
                        id: d.id.to_string(),
                        artist: d.artist,
                        title: d.title,
                        state: d.state.to_string(),
                        downloaded_bytes: d.downloaded_bytes,
                        total_bytes: d.total_bytes,
                        error,
                    }
                })
                .collect();
            Some(json_reply(StatusCode::OK, &body))
        }
        _ => None,
    }
}

/// `GET /api/sources/:name/downloads`: `[{id, artist, title, state, downloaded_bytes,
/// total_bytes, error}]`.
pub async fn downloads(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| {
        call(&state, name, SourceRequest::ListDownloads, downloads_answer)
    })
    .await
}

fn paused(answer: SourceResponse) -> Option<Reply> {
    matches!(answer, SourceResponse::Paused).then(success)
}

fn resumed(answer: SourceResponse) -> Option<Reply> {
    matches!(answer, SourceResponse::Resumed).then(success)
}

/// `POST /api/sources/:name/pause`: pause the downloads. 200 `{success}`.
pub async fn pause(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| {
        call(&state, name, SourceRequest::PauseAll, paused)
    })
    .await
}

/// `POST /api/sources/:name/resume`: resume the downloads. 200 `{success}`.
pub async fn resume(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| {
        call(&state, name, SourceRequest::ResumeAll, resumed)
    })
    .await
}

// ---- config ----

/// `GET /api/sources/:name/config`: the source's config as `GetConfig` says it:
/// `{values: {key: {type: "text", data} | {type: "set"} | {type: "unset"}}, missing: [key]}`.
/// Secrets and files are never in it. `missing` is the keys of the required fields of the
/// source's `ConfigPage` that have no value (`SourceDescription::missing`, the one definition of
/// "configured"); empty when the source has no `ConfigPage`.
pub async fn get_config(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| async move {
        let description = match guarded(&state, &name, RequestKind::GetConfig).await {
            Ok(description) => description,
            Err(response) => return response,
        };
        respond(
            gw(&state, move |client| {
                ask_source(client, &name, &SourceRequest::GetConfig, as_config)
                    .map(|config| {
                        let missing = missing_keys(&description, &config);
                        let mut body = serde_json::to_value(&config).unwrap_or_default();
                        body["missing"] = serde_json::json!(missing);
                        (StatusCode::OK, body)
                    })
                    .unwrap_or_else(|reply| reply)
            })
            .await,
        )
    })
    .await
}

fn config_saved(answer: SourceResponse) -> Option<Reply> {
    matches!(answer, SourceResponse::ConfigSaved).then(success)
}

/// The answer to a config field over the cap (ADR-038 §6.5.2), sent before anything is asked of
/// the gateway.
fn config_value_too_large(field: &str) -> Response {
    fail(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("{field} is too large: over {MAX_CONFIG_VALUE_BYTES} bytes"),
    )
}

/// The response for a config form that cannot be read: the status of the error, and for a body
/// over `CONFIG_BODY_LIMIT` (413) a message that says so.
fn form_error(what: &str, e: &axum::extract::multipart::MultipartError) -> Response {
    let status = e.status();
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        return fail(
            status,
            format!("{what} is too large: over {CONFIG_BODY_LIMIT} bytes"),
        );
    }
    fail(status, format!("could not read {what}: {}", e.body_text()))
}

/// The non-empty fields of a config form, by name, with their bytes. A field left empty is not
/// given: the source keeps its saved value (`SetConfig` is a merge). A field over the cap is a
/// 413, answered as soon as a chunk takes it over, so no more than the cap is buffered; a field
/// given twice is a 422; a form that cannot be read is the status of the error (413 for a body
/// over `CONFIG_BODY_LIMIT`).
#[allow(clippy::result_large_err)]
async fn read_config_fields(mut multipart: Multipart) -> Result<Vec<(String, Vec<u8>)>, Response> {
    let mut fields: Vec<(String, Vec<u8>)> = Vec::new();
    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => return Ok(fields),
            Err(e) => return Err(form_error("the form", &e)),
        };
        let Some(name) = field.name().map(str::to_string) else {
            continue;
        };
        let mut bytes = Vec::new();
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() > MAX_CONFIG_VALUE_BYTES => {
                    return Err(config_value_too_large(&name));
                }
                Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(e) => return Err(form_error(&name, &e)),
            }
        }
        if bytes.is_empty() {
            continue;
        }
        if fields.iter().any(|(given, _)| *given == name) {
            return Err(fail(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("config field '{name}' is given more than once"),
            ));
        }
        fields.push((name, bytes));
    }
}

/// The `SetConfig` values for the form's fields, checked against the source's `ConfigPage` and
/// nothing else: a field the page does not have is a 422, and so is a value that does not fit
/// its kind (text that is not UTF-8, a kind this console cannot send). The kind of a value is the
/// field's, so a file upload and a text input are told apart by the page, not by the browser.
/// What a value means is for the source to say (`InvalidRequest`).
fn config_values(
    page: Option<&ConfigPage>,
    fields: Vec<(String, Vec<u8>)>,
) -> Result<BTreeMap<ConfigKey, ConfigValue>, Reply> {
    let invalid = |message: String| error_reply(StatusCode::UNPROCESSABLE_ENTITY, message);
    let text = |name: &str, bytes: Vec<u8>| {
        String::from_utf8(bytes).map_err(|_| invalid(format!("{name} must be text")))
    };
    let mut values = BTreeMap::new();
    for (name, bytes) in fields {
        let field = page
            .and_then(|page| page.fields.iter().find(|f| f.key.as_str() == name))
            .ok_or_else(|| invalid(format!("unknown config field '{name}'")))?;
        let value = match field.kind {
            ConfigFieldKind::Text => ConfigValue::Text(text(&name, bytes)?),
            ConfigFieldKind::Secret => ConfigValue::Secret(text(&name, bytes)?),
            ConfigFieldKind::File => ConfigValue::File(bytes),
            ConfigFieldKind::Unknown => {
                return Err(invalid(format!(
                    "config field '{name}' is of a kind this console cannot send"
                )))
            }
        };
        values.insert(field.key.clone(), value);
    }
    Ok(values)
}

/// `PUT /api/sources/:name/config`: store config values. A multipart form, one part per field
/// named by its key (a file input is a part like any other: the field's kind in the source's
/// `ConfigPage` says what it is). Checked, in this order: a part over `MAX_CONFIG_VALUE_BYTES`
/// is 413; a form with no non-empty part is 400 (nothing is asked of the gateway for either);
/// then the source is described and must allow `SetConfig`; a part the `ConfigPage` does not
/// fit is 422. The source validates, stores and applies the values (`SetConfig`): its refusal is
/// 422 with its message. 200 `{success}`.
pub async fn put_config(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    multipart: Multipart,
) -> Response {
    named(&name, |name| async move {
        let fields = match read_config_fields(multipart).await {
            Ok(fields) if fields.is_empty() => {
                return fail(
                    StatusCode::BAD_REQUEST,
                    "give at least one config value".to_string(),
                )
            }
            Ok(fields) => fields,
            Err(response) => return response,
        };
        let description = match guarded(&state, &name, RequestKind::SetConfig).await {
            Ok(description) => description,
            Err(response) => return response,
        };
        match config_values(description.config.as_ref(), fields) {
            Ok(values) => {
                send(
                    &state,
                    name,
                    SourceRequest::SetConfig { values },
                    config_saved,
                )
                .await
            }
            Err(reply) => reply_response(reply),
        }
    })
    .await
}

// ---- playlists: import, link and sync (ADR-032 §4.4, §8) ----

/// `GET /api/sources/:name/playlists`: the fan's playlists on the source, for the pickers:
/// `[{source, title, name, track_count, visibility, linked_to}]`. `source` is the playlist's
/// address, what `link` takes; `name` is the local playlist name the import job proposes for it
/// (the one naming rule, `default_import_name`); `linked_to` is the local playlist it is linked
/// to (from the source's links: the one record of links), null when it is not linked, or when the
/// source cannot link. A link is joined to a playlist by the playlist's id, never by URL, which
/// has several spellings; a link made before ids were kept joins nothing until its next link or
/// sync.
pub async fn playlists(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| async move {
        let description = match guarded(&state, &name, RequestKind::ListPlaylists).await {
            Ok(description) => description,
            Err(response) => return response,
        };
        let with_links = description.allows_kind(RequestKind::ListPlaylistLinks);
        respond(
            gw(&state, move |client| {
                let listed =
                    ask_source(client, &name, &SourceRequest::ListPlaylists, |a| match a {
                        SourceResponse::Playlists(p) => Some(p),
                        _ => None,
                    })?;
                let links = if with_links {
                    ask_source(
                        client,
                        &name,
                        &SourceRequest::ListPlaylistLinks,
                        |a| match a {
                            SourceResponse::PlaylistLinks(l) => Some(l),
                            _ => None,
                        },
                    )?
                } else {
                    Vec::new()
                };
                let body: Vec<_> = listed
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "source": p.url,
                            "title": p.title,
                            "name": default_import_name(&p.title, &p.url),
                            "track_count": p.track_count,
                            "visibility": if p.is_private { "private" } else { "public" },
                            "linked_to": linked_to(p, &links),
                        })
                    })
                    .collect();
                Ok::<Reply, Reply>((StatusCode::OK, serde_json::Value::Array(body)))
            })
            .await
            .map(|reply| reply.unwrap_or_else(|reply| reply)),
        )
    })
    .await
}

/// The local playlist `summary` is linked to, by the playlist's id (never its URL, which has
/// several spellings). The id is opaque: equality only. A link without an id (made before ids
/// were kept) joins nothing.
fn linked_to<'a>(
    summary: &SourcePlaylistSummary,
    links: &'a [PlaylistLinkInfo],
) -> Option<&'a str> {
    links
        .iter()
        .find(|link| link.source_id.as_ref() == Some(&summary.id))
        .map(|link| link.local.as_str())
}

#[derive(Debug, Deserialize)]
pub struct ImportRequest {
    /// The source's playlist: a slug or a URL.
    playlist: String,
    /// The local playlist name; the source proposes one when it is not given.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

fn import_started(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::ImportStarted { job_id } => Some((
            StatusCode::ACCEPTED,
            serde_json::json!({ "job_id": job_id }),
        )),
        _ => None,
    }
}

/// `POST /api/sources/:name/import {playlist, name?, dry_run?}`: start the import job. 202
/// `{job_id}`; 409 when a job is running.
pub async fn import(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<ImportRequest>,
) -> Response {
    named(&name, |name| {
        let request = SourceRequest::ImportPlaylist {
            playlist: req.playlist,
            name: req.name,
            dry_run: req.dry_run,
        };
        call(&state, name, request, import_started)
    })
    .await
}

/// An import job as the browser polls it, like `job_json` is a sync job: `{job_id, dry_run,
/// playlist, target, total, phase, downloads, tracks}` with the lowercase phase, plus `report`
/// when done (`{result: "written"|"dry_run"|"nothing_matched", ..}`) or `message` when failed.
fn import_job_json(job: &ImportJobStatus) -> serde_json::Value {
    let phase = match &job.phase {
        ImportPhase::Fetching => "fetching",
        ImportPhase::Matching => "matching",
        ImportPhase::Syncing => "syncing",
        ImportPhase::Rematching => "rematching",
        ImportPhase::Writing => "writing",
        ImportPhase::Done(_) => "done",
        ImportPhase::Failed { .. } => "failed",
    };
    let mut body = serde_json::json!({
        "job_id": job.job_id,
        "dry_run": job.dry_run,
        "playlist": job.playlist_title,
        "target": job.target_name,
        "total": job.total_count,
        "phase": phase,
        "downloads": job.sync,
        "tracks": job.tracks,
    });
    match &job.phase {
        ImportPhase::Done(result) => {
            body["report"] = match result {
                ImportResult::Written(w) => serde_json::json!({
                    "result": "written", "created": w.created, "tracks": w.tracks,
                }),
                ImportResult::DryRun { would_write } => serde_json::json!({
                    "result": "dry_run", "would_write": would_write,
                }),
                ImportResult::NothingMatched => serde_json::json!({ "result": "nothing_matched" }),
            };
        }
        ImportPhase::Failed { message } => body["message"] = serde_json::json!(message),
        _ => {}
    }
    body
}

fn import_status_answer(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::ImportStatus(job) => Some((
            StatusCode::OK,
            job.as_ref()
                .map_or_else(|| serde_json::json!({ "phase": "none" }), import_job_json),
        )),
        _ => None,
    }
}

/// `GET /api/sources/:name/import`: the current or last import job ([`import_job_json`]);
/// `{phase: "none"}` before the first, as for the sync job.
pub async fn import_status(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Response {
    named(&name, |name| {
        call(
            &state,
            name,
            SourceRequest::GetImportStatus,
            import_status_answer,
        )
    })
    .await
}

fn link_json(link: &PlaylistLinkInfo) -> serde_json::Value {
    serde_json::json!({
        "local": link.local.as_str(),
        "source": link.source,
        "last_synced": link.last_synced,
        "pending": link.pending,
    })
}

fn linked(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::PlaylistLinked(link) => Some((StatusCode::OK, link_json(&link))),
        _ => None,
    }
}

fn listed_links(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::PlaylistLinks(links) => {
            let body: Vec<_> = links.iter().map(link_json).collect();
            Some((StatusCode::OK, serde_json::Value::Array(body)))
        }
        _ => None,
    }
}

fn unlinked(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::PlaylistLinkUpdated { changed } => {
            Some((StatusCode::OK, serde_json::json!({ "unlinked": changed })))
        }
        _ => None,
    }
}

fn sync_started(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::PlaylistSyncStarted { job_id } => Some((
            StatusCode::ACCEPTED,
            serde_json::json!({ "job_id": job_id }),
        )),
        _ => None,
    }
}

/// A job as the browser polls it: `{job_id, local, phase, downloads}`, plus `report` when done
/// (counts and `undo`, which is `null` when the sync wrote nothing) or `message` when failed.
fn job_json(job: &PlaylistSyncJobStatus) -> serde_json::Value {
    let phase = match &job.phase {
        PlaylistSyncPhase::Fetching => "fetching",
        PlaylistSyncPhase::Matching => "matching",
        PlaylistSyncPhase::Syncing => "syncing",
        PlaylistSyncPhase::Rematching => "rematching",
        PlaylistSyncPhase::Merging => "merging",
        PlaylistSyncPhase::Done(_) => "done",
        PlaylistSyncPhase::Failed { .. } => "failed",
    };
    let mut body = serde_json::json!({
        "job_id": job.job_id,
        "local": job.local.as_str(),
        "phase": phase,
        "downloads": job.sync,
    });
    match &job.phase {
        PlaylistSyncPhase::Done(report) => {
            body["report"] = serde_json::json!({
                "added": report.added,
                "removed": report.removed,
                "moved": report.moved,
                "pending": report.pending,
                "undo": report.undo,
            });
        }
        PlaylistSyncPhase::Failed { message } => body["message"] = serde_json::json!(message),
        _ => {}
    }
    body
}

fn sync_status(answer: SourceResponse) -> Option<Reply> {
    match answer {
        SourceResponse::PlaylistSyncStatus(job) => Some((
            StatusCode::OK,
            job.as_ref()
                .map_or_else(|| serde_json::json!({ "phase": "none" }), job_json),
        )),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
pub struct LinkRequest {
    /// The source's playlist: a slug or a URL.
    pub source: String,
}

/// `POST /api/sources/:name/links/:local {source}`: link the local playlist to a playlist of the
/// source (ADR-032 §8). 200 with the link. 400 for a local name no playlist can have.
pub async fn link(
    State(state): State<Arc<AppState>>,
    Path((name, local)): Path<(String, String)>,
    Json(req): Json<LinkRequest>,
) -> Response {
    named(&name, |name| async move {
        match playlist_name(&local) {
            Ok(local) => {
                let request = SourceRequest::LinkPlaylist {
                    local,
                    source: req.source,
                };
                call(&state, name, request, linked).await
            }
            Err(response) => response,
        }
    })
    .await
}

/// `DELETE /api/sources/:name/links/:local`: drop the link and its base. 200 `{unlinked}`, false
/// when the playlist had no link. No confirmation: linking again is a first sync, which only adds
/// what is missing.
pub async fn unlink(
    State(state): State<Arc<AppState>>,
    Path((name, local)): Path<(String, String)>,
) -> Response {
    named(&name, |name| async move {
        match playlist_name(&local) {
            Ok(local) => {
                call(
                    &state,
                    name,
                    SourceRequest::UnlinkPlaylist { local },
                    unlinked,
                )
                .await
            }
            Err(response) => response,
        }
    })
    .await
}

/// `GET /api/sources/:name/links`: every link with its pending items.
pub async fn links(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| {
        call(&state, name, SourceRequest::ListPlaylistLinks, listed_links)
    })
    .await
}

/// `POST /api/sources/:name/links/:local/sync`: start the sync job. 202 `{job_id}`; 409 for a
/// playlist that is not linked or a sync that is running.
pub async fn sync_link(
    State(state): State<Arc<AppState>>,
    Path((name, local)): Path<(String, String)>,
) -> Response {
    named(&name, |name| async move {
        match playlist_name(&local) {
            Ok(local) => {
                call(
                    &state,
                    name,
                    SourceRequest::SyncPlaylist { local },
                    sync_started,
                )
                .await
            }
            Err(response) => response,
        }
    })
    .await
}

/// `GET /api/sources/:name/link-sync`: the current or last sync job (the source keeps one), for
/// the browser to follow by the `job_id` it was given. `{phase: "none"}` before the first.
pub async fn link_sync(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    named(&name, |name| {
        call(
            &state,
            name,
            SourceRequest::GetPlaylistSyncStatus,
            sync_status,
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        bandcamp_description, bandcamp_gateway, body_json, send_json, send_multipart, source_name,
        sources_gateway, test_app_with, FakeGateway, TEST_MISS_REFRESH_AFTER,
    };
    use gateway_client::{GatewayRequest, GatewayResponse, UndescribedCause};
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};
    use source_protocol::{ConfigFieldState, SourceError, SourcePlaylistId};

    fn described() -> SourceEntry {
        SourceEntry::Described(bandcamp_description())
    }

    fn undescribed(name: &str, cause: UndescribedCause) -> SourceEntry {
        SourceEntry::Undescribed {
            name: source_name(name),
            cause,
        }
    }

    /// A source `name` that has only `capabilities`.
    fn with_capabilities(name: &str, capabilities: &[Capability]) -> SourceEntry {
        let mut description = bandcamp_description();
        description.name = source_name(name);
        description.capabilities = capabilities.iter().copied().collect();
        SourceEntry::Described(description)
    }

    async fn get(app: axum::Router, path: &str) -> axum::response::Response {
        send_json(app, "GET", path, None).await
    }

    async fn error_of(res: axum::response::Response) -> String {
        body_json(res).await["error"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    // ---- GET /api/sources ----

    #[tokio::test]
    async fn the_sources_are_what_describe_sources_answered() {
        let entries = vec![
            described(),
            undescribed("slow", UndescribedCause::TimedOut),
            undescribed("old", UndescribedCause::Unsupported),
        ];
        let gw = sources_gateway(entries.clone(), |_| SourceResponse::Pong);
        let res = get(test_app_with(gw.addr()), "/api/sources").await;
        assert_eq!(res.status(), StatusCode::OK);
        // Passed straight through: the wire shape of `SourceEntry`.
        assert_eq!(
            body_json(res).await,
            serde_json::to_value(&entries).unwrap()
        );
    }

    #[tokio::test]
    async fn the_sources_are_cached_and_fresh_asks_again() {
        let gw = sources_gateway(vec![described()], |_| SourceResponse::Pong);
        let app = test_app_with(gw.addr());
        for _ in 0..3 {
            let res = get(app.clone(), "/api/sources").await;
            assert_eq!(res.status(), StatusCode::OK);
        }
        assert_eq!(gw.describe_count(), 1, "later calls come from the cache");
        get(app.clone(), "/api/sources?fresh=1").await;
        assert_eq!(gw.describe_count(), 2, "?fresh=1 asks the gateway");
        get(app.clone(), "/api/sources?fresh=0").await;
        assert_eq!(gw.describe_count(), 2, "?fresh=0 does not");
        get(app, "/api/sources").await;
        assert_eq!(gw.describe_count(), 2, "and the fresh answer was cached");
    }

    #[test]
    fn a_cached_description_expires_after_its_ttl() {
        let cache = SourcesCache::default();
        assert!(cache.get().is_none());
        cache.put(vec![described()]);
        assert_eq!(cache.get().map(|(_, e)| e.len()), Some(1));
        assert!(cache.get_within(Duration::ZERO).is_none());
    }

    /// ADR-038 §6.5.8: a gateway that answers `Invalid request` cannot describe anything, so
    /// every source it lists is undescribed. Never a guess that it is Bandcamp.
    #[tokio::test]
    async fn an_old_gateway_makes_every_source_undescribed() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::ListSources => GatewayResponse::Sources {
                names: vec![source_name("bandcamp"), source_name("ytdlp")],
            },
            _ => GatewayResponse::invalid_request("unknown variant `describe_sources`"),
        });
        let res = get(test_app_with(gw.addr()), "/api/sources").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!([
                {"type": "undescribed",
                 "data": {"name": "bandcamp", "cause": {"type": "gateway_too_old"}}},
                {"type": "undescribed",
                 "data": {"name": "ytdlp", "cause": {"type": "gateway_too_old"}}},
            ])
        );
        // And nothing can be done to such a source.
        let res = get(test_app_with(gw.addr()), "/api/sources/bandcamp/queue").await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(res).await["cause"],
            json!({"type": "gateway_too_old"})
        );
        assert!(gw
            .requests()
            .iter()
            .all(|r| !matches!(r, GatewayRequest::Source { .. })));
    }

    #[tokio::test]
    async fn listing_without_a_gateway_is_503_and_with_a_failing_one_502() {
        let res = get(crate::test_support::test_app(), "/api/sources").await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        let failing = FakeGateway::start(|_| GatewayResponse::Error {
            message: "boom".into(),
        });
        let res = get(test_app_with(failing.addr()), "/api/sources").await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    // ---- the guard ----

    #[tokio::test]
    async fn a_name_no_source_can_have_is_400_and_the_gateway_is_not_asked() {
        let gw = bandcamp_gateway(SourceResponse::Pong);
        for path in [
            "/api/sources/Bad%20Name/queue",
            "/api/sources/..%2Fx/config",
            "/api/sources/%20/links",
        ] {
            let res = get(test_app_with(gw.addr()), path).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{path}");
            assert!(error_of(res).await.len() > 2, "{path}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_source_with_no_socket_is_404() {
        let gw = sources_gateway(vec![], |_| SourceResponse::Pong);
        let res = get(test_app_with(gw.addr()), "/api/sources/ytdlp/queue").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(error_of(res).await, "source 'ytdlp' is not installed");
        assert!(gw.source_requests().is_empty());
    }

    #[tokio::test]
    async fn a_source_that_could_not_be_described_is_503_with_its_cause() {
        let gw = sources_gateway(
            vec![undescribed("slow", UndescribedCause::TimedOut)],
            |_| SourceResponse::Pong,
        );
        let res = get(test_app_with(gw.addr()), "/api/sources/slow/queue").await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = body_json(res).await;
        assert_eq!(body["cause"], json!({"type": "timed_out"}));
        assert!(body["error"]
            .as_str()
            .unwrap()
            .contains("did not answer in time"));
        assert!(gw.source_requests().is_empty());
    }

    #[tokio::test]
    async fn a_request_the_capabilities_do_not_allow_is_403_and_not_forwarded() {
        let gw = sources_gateway(
            vec![with_capabilities("search", &[Capability::Config])],
            |_| SourceResponse::Pong,
        );
        let app = test_app_with(gw.addr());
        for (method, path) in [
            ("POST", "/api/sources/search/sync"),
            ("GET", "/api/sources/search/downloads"),
            ("POST", "/api/sources/search/pause"),
            ("GET", "/api/sources/search/playlists"),
            ("GET", "/api/sources/search/links"),
            ("POST", "/api/sources/search/links/friday/sync"),
        ] {
            let res = send_json(app.clone(), method, path, None).await;
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{path}");
            assert!(error_of(res).await.contains("capability"), "{path}");
        }
        // The body names the request and the capability that would allow it, in snake_case.
        let res = send_json(app.clone(), "POST", "/api/sources/search/sync", None).await;
        let body = body_json(res).await;
        assert_eq!(body["request"], "sync");
        assert_eq!(body["capability"], "purchases");
        assert_eq!(
            body["error"],
            "source 'search' cannot do 'sync' (capability 'purchases')"
        );
        let res = send_json(app.clone(), "GET", "/api/sources/search/links", None).await;
        let body = body_json(res).await;
        assert_eq!(body["request"], "list_playlist_links");
        assert_eq!(body["capability"], "playlist_sync");
        // The queue is a Purchases request: a source without it gets 403.
        let res = get(app.clone(), "/api/sources/search/queue").await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(body_json(res).await["request"], "get_queue_status");
        // What it can do is allowed: Config.
        let res = get(app, "/api/sources/search/config").await;
        assert_ne!(res.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn an_allowed_request_is_forwarded_to_the_named_source() {
        let gw = sources_gateway(
            vec![
                described(),
                with_capabilities("other", &[Capability::Purchases]),
            ],
            |_| SourceResponse::SyncStarted {
                total_items: 5,
                new_items: 2,
            },
        );
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/sources/other/sync",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({"success": true, "total_items": 5, "new_items": 2})
        );
        match &gw.source_requests()[..] {
            [(name, SourceRequest::Sync)] => assert_eq!(name.as_str(), "other"),
            other => panic!("{other:?}"),
        }
    }

    /// A source that was installed after the cache was filled is found by asking once more.
    #[tokio::test]
    async fn a_source_the_cache_lacks_is_looked_up_again_once() {
        let mut calls = 0;
        let gw = FakeGateway::start(move |req| match req {
            GatewayRequest::DescribeSources => {
                calls += 1;
                GatewayResponse::source_entries(if calls == 1 {
                    vec![]
                } else {
                    vec![described()]
                })
            }
            GatewayRequest::Source { name, .. } => {
                GatewayResponse::source(name.clone(), &SourceResponse::Paused)
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let app = test_app_with(gw.addr());
        let res = send_json(app.clone(), "POST", "/api/sources/bandcamp/pause", None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(gw.describe_count(), 1);
        // Misses within the window are answered from the answer already had: a poller of a
        // missing source does not make the gateway probe each time.
        for _ in 0..3 {
            let res = send_json(app.clone(), "POST", "/api/sources/bandcamp/pause", None).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
        }
        assert_eq!(gw.describe_count(), 1, "misses within the window ask once");
        tokio::time::sleep(TEST_MISS_REFRESH_AFTER + Duration::from_millis(50)).await;
        let res = send_json(app.clone(), "POST", "/api/sources/bandcamp/pause", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(gw.describe_count(), 2, "a miss after the window asks again");
        // Now it is cached as described: no more asking.
        send_json(app, "POST", "/api/sources/bandcamp/pause", None).await;
        assert_eq!(gw.describe_count(), 2);
    }

    /// Requests that miss together make one gateway call between them.
    #[tokio::test]
    async fn concurrent_refreshes_share_one_gateway_call() {
        let mut calls = 0;
        let gw = FakeGateway::start(move |req| match req {
            GatewayRequest::DescribeSources => {
                calls += 1;
                GatewayResponse::source_entries(if calls == 1 {
                    vec![]
                } else {
                    vec![described()]
                })
            }
            GatewayRequest::Source { name, .. } => {
                GatewayResponse::source(name.clone(), &SourceResponse::Paused)
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let app = test_app_with(gw.addr());
        let pause = || send_json(app.clone(), "POST", "/api/sources/bandcamp/pause", None);
        assert_eq!(pause().await.status(), StatusCode::NOT_FOUND);
        tokio::time::sleep(TEST_MISS_REFRESH_AFTER + Duration::from_millis(50)).await;
        let (a, b, c, d) = tokio::join!(pause(), pause(), pause(), pause());
        for res in [a, b, c, d] {
            assert_eq!(res.status(), StatusCode::OK);
        }
        assert_eq!(gw.describe_count(), 2, "one refresh for the four");
    }

    /// A refresh that fails is shared too: the requests queued behind it take its failure
    /// instead of each calling the failing gateway in turn.
    #[tokio::test]
    async fn concurrent_requests_share_one_failed_gateway_call() {
        let gw = FakeGateway::start(|_| {
            // Long enough for every request to queue behind the first.
            std::thread::sleep(Duration::from_millis(200));
            GatewayResponse::Error {
                message: "gateway broke".into(),
            }
        });
        let app = test_app_with(gw.addr());
        let status = || send_json(app.clone(), "POST", "/api/sources/bandcamp/pause", None);
        let (a, b, c, d, e) = tokio::join!(status(), status(), status(), status(), status());
        for res in [a, b, c, d, e] {
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        }
        assert_eq!(gw.describe_count(), 1, "one gateway call for the five");
    }

    #[tokio::test]
    async fn the_queue_status_is_passed_through() {
        let status = QueueStatus {
            active: 1,
            queued: 2,
            completed: 3,
            failed: 4,
            state: source_protocol::QueueState::Active,
        };
        let gw = bandcamp_gateway(SourceResponse::QueueStatus(status.clone()));
        let res = get(test_app_with(gw.addr()), "/api/sources/bandcamp/queue").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, serde_json::to_value(&status).unwrap());
    }

    #[test]
    fn a_source_that_is_not_installed_is_404_and_other_failures_are_the_gateways() {
        use gateway_client::{ClientError, SourceRequestError as E};
        assert_eq!(
            source_request_failure_status(&E::NotInstalled(source_name("x"))),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            source_request_failure_status(&E::Client(ClientError::Service("x".into()))),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            source_request_failure_status(&E::Client(ClientError::Nng(nng::Error::TimedOut))),
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(
            source_request_failure_status(&E::Client(ClientError::Nng(nng::Error::Closed))),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    /// The source went away between the description and the request: the gateway says so.
    #[tokio::test]
    async fn a_source_that_vanishes_after_being_described_is_404() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::DescribeSources => GatewayResponse::source_entries(vec![described()]),
            GatewayRequest::Source { name, .. } => {
                GatewayResponse::SourceNotInstalled { name: name.clone() }
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/sources/bandcamp/pause",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_source_refusals_have_their_statuses_and_a_wrong_answer_is_502() {
        let refusal = |e: SourceError| bandcamp_gateway(SourceResponse::Error(e));
        let gw = refusal(SourceError::NotAuthenticated {
            message: "no".into(),
        });
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/sources/bandcamp/sync",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let gw = bandcamp_gateway(SourceResponse::Pong);
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/sources/bandcamp/sync",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    // ---- config ----

    const COOKIES: &[u8] = br#"[{"name":"identity","value":"abc","domain":".bandcamp.com"}]"#;

    async fn put(app: axum::Router, fields: &[(&str, &[u8])]) -> axum::response::Response {
        send_multipart(app, "PUT", "/api/sources/bandcamp/config", fields).await
    }

    #[tokio::test]
    async fn the_config_is_what_get_config_says_as_it_is() {
        let config = SourceConfig {
            values: [
                (
                    ConfigKey::new("username").unwrap(),
                    ConfigFieldState::Text("johlyroger".into()),
                ),
                (ConfigKey::new("cookies").unwrap(), ConfigFieldState::Set),
            ]
            .into(),
        };
        let gw = bandcamp_gateway(SourceResponse::Config(config.clone()));
        let res = get(test_app_with(gw.addr()), "/api/sources/bandcamp/config").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({"values": {
                "cookies": {"type": "set"},
                "username": {"type": "text", "data": "johlyroger"},
            }, "missing": []})
        );
    }

    #[tokio::test]
    async fn a_required_field_without_a_value_is_listed_as_missing() {
        let config = SourceConfig {
            values: [
                (
                    ConfigKey::new("username").unwrap(),
                    ConfigFieldState::Text("johlyroger".into()),
                ),
                (ConfigKey::new("cookies").unwrap(), ConfigFieldState::Unset),
            ]
            .into(),
        };
        let gw = bandcamp_gateway(SourceResponse::Config(config));
        let res = get(test_app_with(gw.addr()), "/api/sources/bandcamp/config").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["missing"], json!(["cookies"]));

        // A source with no config page has nothing missing.
        let mut description = bandcamp_description();
        description.config = None;
        let gw = sources_gateway(vec![SourceEntry::Described(description)], |_| {
            SourceResponse::Config(SourceConfig {
                values: Default::default(),
            })
        });
        let res = get(test_app_with(gw.addr()), "/api/sources/bandcamp/config").await;
        assert_eq!(body_json(res).await["missing"], json!([]));
    }

    #[tokio::test]
    async fn config_is_sent_as_the_page_says_each_field_is() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let res = put(
            test_app_with(gw.addr()),
            &[("username", b"johlyroger"), ("cookies", COOKIES)],
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!({"success": true}));
        match &gw.source_requests()[..] {
            [(name, SourceRequest::SetConfig { values })] => {
                assert_eq!(name.as_str(), "bandcamp");
                assert_eq!(
                    values,
                    &[
                        (
                            ConfigKey::new("cookies").unwrap(),
                            ConfigValue::File(COOKIES.to_vec())
                        ),
                        (
                            ConfigKey::new("username").unwrap(),
                            ConfigValue::Text("johlyroger".into())
                        ),
                    ]
                    .into()
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_secret_field_is_sent_as_a_secret() {
        let mut description = bandcamp_description();
        description.config = Some(ConfigPage {
            title: "Token".into(),
            fields: vec![source_protocol::ConfigField {
                key: ConfigKey::new("token").unwrap(),
                label: "Token".into(),
                kind: ConfigFieldKind::Secret,
                required: true,
            }],
        });
        let gw = sources_gateway(vec![SourceEntry::Described(description)], |_| {
            SourceResponse::ConfigSaved
        });
        let res = put(test_app_with(gw.addr()), &[("token", b"s3cr3t")]).await;
        assert_eq!(res.status(), StatusCode::OK);
        match &gw.source_requests()[..] {
            [(_, SourceRequest::SetConfig { values })] => {
                assert_eq!(
                    values.values().collect::<Vec<_>>(),
                    [&ConfigValue::Secret("s3cr3t".into())]
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_field_the_config_page_lacks_is_422_and_nothing_is_sent() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let res = put(
            test_app_with(gw.addr()),
            &[("username", b"x"), ("password", b"y")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(error_of(res)
            .await
            .contains("unknown config field 'password'"));
        assert!(gw.source_requests().is_empty());

        // A source with no config page has no fields at all.
        let mut description = bandcamp_description();
        description.config = None;
        let gw = sources_gateway(vec![SourceEntry::Described(description)], |_| {
            SourceResponse::ConfigSaved
        });
        let res = put(test_app_with(gw.addr()), &[("username", b"x")]).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn a_value_that_does_not_fit_its_fields_kind_is_422() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        // `username` is text.
        let res = put(
            test_app_with(gw.addr()),
            &[("username", &[0xff, 0xfe, 0x00])],
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(error_of(res).await.contains("username must be text"));
        assert!(gw.source_requests().is_empty());

        // A kind this console does not know cannot be sent.
        let mut description = bandcamp_description();
        description.config.as_mut().unwrap().fields[0].kind = ConfigFieldKind::Unknown;
        let gw = sources_gateway(vec![SourceEntry::Described(description)], |_| {
            SourceResponse::ConfigSaved
        });
        let res = put(test_app_with(gw.addr()), &[("username", b"x")]).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(gw.source_requests().is_empty());
    }

    /// A file is any bytes: the kind decides, not whether the bytes are text.
    #[tokio::test]
    async fn a_file_field_takes_bytes_that_are_not_text() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let res = put(test_app_with(gw.addr()), &[("cookies", &[0xff, 0xfe])]).await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    /// The cap is checked before the gateway is asked anything (it is dead in this test).
    #[tokio::test]
    async fn a_value_over_the_cap_is_413_and_one_at_the_cap_is_not() {
        let over = vec![b'a'; MAX_CONFIG_VALUE_BYTES + 1];
        for field in ["cookies", "username"] {
            let res = put(crate::test_support::test_app(), &[(field, &over)]).await;
            assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE, "{field}");
        }
        let at_cap = vec![b'a'; MAX_CONFIG_VALUE_BYTES];
        let res = put(crate::test_support::test_app(), &[("cookies", &at_cap)]).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// A part far over the cap (and over the body limit) is 413 too, not a 400 for a broken form.
    #[tokio::test]
    async fn a_part_over_the_body_limit_is_413() {
        let huge = vec![b'a'; 2 * 1024 * 1024];
        let res = put(crate::test_support::test_app(), &[("cookies", &huge)]).await;
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let message = error_of(res).await;
        assert!(message.contains("bytes"), "{message}");
    }

    #[tokio::test]
    async fn a_field_given_twice_is_422_and_nothing_is_sent() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let res = put(
            test_app_with(gw.addr()),
            &[("username", b"a"), ("username", b"b")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(error_of(res).await.contains("more than once"));
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_form_without_values_is_400_and_empty_fields_are_not_sent() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let res = put(
            test_app_with(gw.addr()),
            &[("username", b""), ("cookies", b"")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(gw.requests().is_empty());

        let res = put(
            test_app_with(gw.addr()),
            &[("username", b"x"), ("cookies", b"")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        match &gw.source_requests()[..] {
            [(_, SourceRequest::SetConfig { values })] => assert_eq!(values.len(), 1),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn the_sources_own_refusal_of_a_config_value_is_422_with_its_message() {
        let gw = bandcamp_gateway(SourceResponse::Error(SourceError::InvalidRequest {
            message: "username is not a Bandcamp username".into(),
        }));
        let res = put(test_app_with(gw.addr()), &[("username", b"no way")]).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(error_of(res)
            .await
            .contains("username is not a Bandcamp username"));
        let gw = bandcamp_gateway(SourceResponse::Error(SourceError::Internal {
            message: "disk".into(),
        }));
        let res = put(test_app_with(gw.addr()), &[("username", b"x")]).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn config_is_guarded_like_everything_else() {
        let gw = sources_gateway(
            vec![with_capabilities("plain", &[Capability::Purchases])],
            |_| SourceResponse::ConfigSaved,
        );
        let res = send_multipart(
            test_app_with(gw.addr()),
            "PUT",
            "/api/sources/plain/config",
            &[("username", b"x")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        let res = send_multipart(
            test_app_with(gw.addr()),
            "PUT",
            "/api/sources/nothing/config",
            &[("username", b"x")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let res = send_multipart(
            test_app_with(gw.addr()),
            "PUT",
            "/api/sources/Bad%20Name/config",
            &[("username", b"x")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(gw.source_requests().is_empty());
    }

    // ---- playlists ----

    #[tokio::test]
    async fn a_source_that_cannot_link_lists_its_playlists_without_links() {
        let gw = sources_gateway(
            vec![with_capabilities("tunes", &[Capability::PlaylistImport])],
            |request| match request {
                SourceRequest::ListPlaylists => {
                    SourceResponse::Playlists(vec![source_protocol::SourcePlaylistSummary {
                        id: source_protocol::SourcePlaylistId::new("9"),
                        title: "November".into(),
                        url: "https://tunes.example/p/9".into(),
                        slug: "november".into(),
                        track_count: 3,
                        is_private: false,
                    }])
                }
                other => SourceResponse::Error(SourceError::InvalidRequest {
                    message: format!("unexpected {other:?}"),
                }),
            },
        );
        let res = get(test_app_with(gw.addr()), "/api/sources/tunes/playlists").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body[0]["linked_to"], Value::Null);
        assert_eq!(body[0]["title"], "November");
        assert!(matches!(
            &gw.source_requests()[..],
            [(_, SourceRequest::ListPlaylists)]
        ));
    }

    #[tokio::test]
    async fn linking_goes_to_the_named_source_and_checks_both_names() {
        let gw = bandcamp_gateway(SourceResponse::PlaylistLinkUpdated { changed: true });
        let res = send_json(
            test_app_with(gw.addr()),
            "DELETE",
            "/api/sources/bandcamp/links/friday",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!({"unlinked": true}));
        let res = send_json(
            test_app_with(gw.addr()),
            "DELETE",
            "/api/sources/bandcamp/links/bad%20name",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(gw.source_requests().len(), 1);
    }

    #[tokio::test]
    async fn the_import_is_started_and_followed() {
        let gw = bandcamp_gateway(SourceResponse::ImportStarted { job_id: 4 });
        let res = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/sources/bandcamp/import",
            Some(&json!({"playlist": "november", "dry_run": true})),
        )
        .await;
        assert_eq!(res.status(), StatusCode::ACCEPTED);
        assert_eq!(body_json(res).await, json!({"job_id": 4}));
        match &gw.source_requests()[..] {
            [(
                _,
                SourceRequest::ImportPlaylist {
                    playlist,
                    name,
                    dry_run,
                },
            )] => {
                assert_eq!(playlist, "november");
                assert_eq!(name, &None);
                assert!(dry_run);
            }
            other => panic!("{other:?}"),
        }
        let gw = bandcamp_gateway(SourceResponse::ImportStatus(None));
        let res = get(test_app_with(gw.addr()), "/api/sources/bandcamp/import").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!({"phase": "none"}));
    }

    fn import_job(phase: ImportPhase) -> SourceResponse {
        SourceResponse::ImportStatus(Some(ImportJobStatus {
            job_id: 3,
            dry_run: false,
            playlist_title: Some("November".into()),
            target_name: Some("November".into()),
            total_count: Some(12),
            phase,
            tracks: vec![],
            sync: None,
        }))
    }

    #[tokio::test]
    async fn an_import_job_is_shown_like_a_sync_job() {
        let status = |phase| async move {
            let gw = bandcamp_gateway(import_job(phase));
            let res = get(test_app_with(gw.addr()), "/api/sources/bandcamp/import").await;
            assert_eq!(res.status(), StatusCode::OK);
            body_json(res).await
        };
        let running = status(ImportPhase::Matching).await;
        assert_eq!(running["phase"], "matching");
        assert_eq!(running["job_id"], 3);
        assert_eq!(running["playlist"], "November");
        assert_eq!(running["total"], 12);
        assert!(running.get("report").is_none());

        let done = status(ImportPhase::Done(ImportResult::Written(
            source_protocol::ImportWritten {
                created: true,
                tracks: 9,
            },
        )))
        .await;
        assert_eq!(done["phase"], "done");
        assert_eq!(
            done["report"],
            json!({"result": "written", "created": true, "tracks": 9})
        );
        let dry = status(ImportPhase::Done(ImportResult::DryRun { would_write: 4 })).await;
        assert_eq!(
            dry["report"],
            json!({"result": "dry_run", "would_write": 4})
        );
        let none = status(ImportPhase::Done(ImportResult::NothingMatched)).await;
        assert_eq!(none["report"], json!({"result": "nothing_matched"}));
        let failed = status(ImportPhase::Failed {
            message: "no such playlist".into(),
        })
        .await;
        assert_eq!(failed["phase"], "failed");
        assert_eq!(failed["message"], "no such playlist");
    }

    fn summary(id: &str) -> SourcePlaylistSummary {
        SourcePlaylistSummary {
            id: SourcePlaylistId::new(id),
            title: "t".into(),
            url: "https://x/9".into(),
            slug: "t".into(),
            track_count: 1,
            is_private: false,
        }
    }

    fn link_to(local: &str, id: Option<&str>) -> PlaylistLinkInfo {
        PlaylistLinkInfo {
            local: library_ipc_client::PlaylistName::new(local).unwrap(),
            source: "s".into(),
            pending: vec![],
            last_synced: None,
            source_id: id.map(SourcePlaylistId::new),
        }
    }

    #[test]
    fn a_playlist_joins_the_link_with_its_opaque_id_and_nothing_else() {
        let links = [
            link_to("one", Some("9")),
            link_to("three", Some("PLx9")),
            link_to("two", None),
        ];
        assert_eq!(linked_to(&summary("9"), &links), Some("one"));
        assert_eq!(linked_to(&summary("PLx9"), &links), Some("three"));
        assert_eq!(linked_to(&summary("10"), &links), None);
        // An id no link has joins nothing, not even a link that has no id.
        assert_eq!(linked_to(&summary("my-slug"), &links), None);
        assert_eq!(linked_to(&summary(""), &links), None);
        assert_eq!(linked_to(&summary("9"), &[]), None);
    }

    #[tokio::test]
    async fn the_legacy_link_and_picker_routes_are_the_generic_ones() {
        let gw = bandcamp_gateway(SourceResponse::PlaylistSyncStarted { job_id: 8 });
        let legacy = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/playlists/friday/sync",
            None,
        )
        .await;
        let generic = send_json(
            test_app_with(gw.addr()),
            "POST",
            "/api/sources/bandcamp/links/friday/sync",
            None,
        )
        .await;
        assert_eq!(legacy.status(), StatusCode::ACCEPTED);
        assert_eq!(generic.status(), StatusCode::ACCEPTED);
        assert_eq!(body_json(legacy).await, body_json(generic).await);
        let requests = gw.source_requests();
        assert_eq!(format!("{:?}", requests[0]), format!("{:?}", requests[1]));
    }
}

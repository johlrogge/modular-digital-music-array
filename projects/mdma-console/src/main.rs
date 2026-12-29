//! MDMA Console - Web interface for package, inbox, and bandcamp management

use askama::Template;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    response::{Html, IntoResponse, Json, Redirect, Response},
    routing::{get, post},
    Router,
};
use clap::Parser;
use color_eyre::Result;
use futures::stream::Stream;
use gateway_client::{Command, GatewayClient, SourceName};
use library_ipc_client::{
    ContentHash, FactSource, FileIdentity, FileMatch, LibraryClient, MusicValue, PcmHash,
};
use media_protocol::{AudioSinkInfo, ResponseData};
use nng::options::Options;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::compression::CompressionLayer;

mod api;
mod assets;
mod csp;
mod extensions;
mod immutable;
mod packages;
mod play_now;
mod spectra;
#[cfg(test)]
mod test_support;
mod types;

use packages::{AvailableUpdate, InstalledPackage};

// =============================================================================
// CLI
// =============================================================================

/// The gateway's event publisher on the node itself: the one that carries playback's and ACID's
/// events (playback's own events.sock has no ACID event, #285).
const GATEWAY_EVENTS: &str = "tcp://127.0.0.1:5556";

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "MDMA Console - Web interface for music management"
)]
struct Args {
    /// Port to listen on
    #[arg(short, long, default_value = "3000")]
    port: u16,

    /// Library IPC socket address
    #[arg(long, default_value = "ipc:///run/mdma/library.sock")]
    library_socket: String,

    /// Gateway address (routes source requests through the gateway)
    #[arg(
        long,
        env = "MDMA_GATEWAY",
        default_value = "ipc:///run/mdma/gateway.sock"
    )]
    gateway: String,

    /// Source name to use for bandcamp operations (checked at startup)
    #[arg(long, default_value = "bandcamp")]
    source_name: SourceName,

    /// The gateway's event publisher, which the SSE bridge subscribes to (playback and ACID)
    #[arg(long, default_value = GATEWAY_EVENTS)]
    event_socket: String,

    /// Root path of the music library on the filesystem
    #[arg(long, default_value = "/music")]
    music_root: std::path::PathBuf,

    /// Where plugins install their console parts (ADR-049 §5)
    #[arg(long, default_value = extensions::DEFAULT_DIR)]
    extensions_dir: std::path::PathBuf,
}

// =============================================================================
// App State
// =============================================================================

struct AppState {
    /// Cached list of installed packages
    packages: Mutex<Vec<InstalledPackage>>,
    /// Cached list of available updates
    updates: Mutex<Vec<AvailableUpdate>>,
    /// Library socket address
    library_socket: String,
    /// Gateway address
    gateway: String,
    /// Source name for bandcamp operations
    source_name: SourceName,
    /// The last description of the sources (ADR-038 §6.5.3)
    sources: api::sources::SourcesCache,
    /// Broadcast channel for SSE events
    event_tx: broadcast::Sender<String>,
    /// Root path of the music library
    music_root: std::path::PathBuf,
    /// The console extensions found on disk (ADR-049 §5)
    extensions: extensions::Registry,
    /// The inbox files being uploaded now (ADR-046 §5)
    uploads: Arc<api::inbox_files::InFlight>,
    /// The most bytes one uploaded file may have (a field so a test can lower it)
    upload_max_bytes: u64,
    /// The spectra read lately, decoded (ADR-054 §4.6)
    spectra: spectra::Cache,
}

impl AppState {
    fn new(
        library_socket: String,
        gateway: String,
        source_name: SourceName,
        event_tx: broadcast::Sender<String>,
        music_root: std::path::PathBuf,
        extensions_dir: std::path::PathBuf,
    ) -> Self {
        Self {
            packages: Mutex::new(Vec::new()),
            updates: Mutex::new(Vec::new()),
            library_socket,
            gateway,
            source_name,
            sources: api::sources::SourcesCache::default(),
            event_tx,
            music_root,
            extensions: extensions::Registry::new(extensions_dir),
            uploads: Arc::default(),
            upload_max_bytes: inbox_utils::UPLOAD_MAX_BYTES,
            spectra: spectra::Cache::default(),
        }
    }

    /// Get library client (creates new connection each time)
    fn library_client(&self) -> Option<LibraryClient> {
        LibraryClient::connect(&self.library_socket).ok()
    }

    /// Get gateway client (creates new connection each time)
    fn gateway_client(&self) -> Option<GatewayClient> {
        GatewayClient::connect(&self.gateway).ok()
    }

    /// Like [`Self::gateway_client`], with a reply allowed to take `timeout`.
    fn gateway_client_with_timeout(&self, timeout: std::time::Duration) -> Option<GatewayClient> {
        GatewayClient::connect_with_request_timeout(&self.gateway, timeout).ok()
    }
}

// =============================================================================
// Templates
// =============================================================================

/// Package view for template and `/api/packages` (includes pre-computed update info)
#[derive(serde::Serialize)]
struct PackageView {
    name: String,
    version: String,
    update_version: Option<String>,
    /// Tagged `mdma-plugin`: not part of provisioning, installed from the Updates page.
    optional: bool,
}

impl PackageView {
    /// An update only counts when it is a different version from the installed one: a cached
    /// update that has been installed since is no update.
    fn from_installed(pkg: &InstalledPackage, updates: &[AvailableUpdate]) -> Self {
        let update = updates
            .iter()
            .find(|u| u.name == pkg.name && u.new_version != pkg.version);
        Self {
            name: pkg.name.to_string(),
            version: pkg.version.clone(),
            update_version: update.map(|u| u.new_version.clone()),
            optional: pkg.optional,
        }
    }
}

/// Bandcamp status view for template
#[derive(serde::Serialize)]
struct BandcampView {
    connected: bool,
    authenticated: bool,
    downloads_active: usize,
    downloads_queued: usize,
    downloads_completed: usize,
    downloads_failed: usize,
    paused: bool,
    /// Configured Bandcamp username (empty string if not set)
    configured_username: String,
    /// Whether the source has usable cookies (`GetConfig` says `cookies` is set); `null` when the
    /// source could not be asked, so the page does not call the cookies expired.
    cookies_valid: Option<bool>,
}

impl BandcampView {
    fn disconnected() -> Self {
        Self {
            connected: false,
            authenticated: false,
            downloads_active: 0,
            downloads_queued: 0,
            downloads_completed: 0,
            downloads_failed: 0,
            paused: false,
            configured_username: String::new(),
            cookies_valid: None,
        }
    }

    /// The one mapping from what the source says to the view. `authenticated` is "configured" as
    /// `SourceDescription::missing` defines it (nothing missing); the username and cookies come
    /// from `GetConfig`, never from files.
    fn from_source(source: api::sources::QueueAndConfig) -> Self {
        use source_protocol::{ConfigFieldState, ConfigKey, QueueState};
        let state = |key: &str| {
            ConfigKey::new(key)
                .ok()
                .and_then(|key| source.config.values.get(&key))
        };
        let configured_username = match state("username") {
            Some(ConfigFieldState::Text(username)) => username.clone(),
            _ => String::new(),
        };
        Self {
            connected: true,
            authenticated: source.missing.is_empty(),
            downloads_active: source.queue.active,
            downloads_queued: source.queue.queued,
            downloads_completed: source.queue.completed,
            downloads_failed: source.queue.failed,
            paused: source.queue.state == QueueState::Paused,
            configured_username,
            cookies_valid: Some(matches!(state("cookies"), Some(ConfigFieldState::Set))),
        }
    }
}

// =============================================================================
// Handlers
// =============================================================================

async fn health() -> &'static str {
    "ok"
}

/// `POST /check-updates`: sync the index and list the updates. A failure is a 500 `{"error": ...}`
/// with what the helper said; it is never answered as "no updates".
async fn check_updates(State(state): State<Arc<AppState>>) -> Response {
    match packages::check_updates().await {
        Ok(updates) => {
            let count = updates.len();
            *state.updates.lock().await = updates;
            tracing::info!(count, "Checked for updates");
            StatusCode::OK.into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "Failed to check updates");
            api::package_failure(&e)
        }
    }
}

/// `POST /update-all`: start updating every installed MDMA package in one transaction and answer
/// 202 at once. It takes no input: the helper lists the packages itself (ADR-004: the MDMA
/// packages are deployed together).
///
/// The update runs detached from this process (see `packages::update_all`) and each package's
/// INSTALL script restarts its service, so updating `mdma-console` restarts this very process
/// after the answer. The client polls `/api/packages` and `/api/update-status` to see it finish.
/// A second request while one runs is refused with the reason.
async fn update_all() -> Response {
    match packages::update_all().await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => {
            if matches!(e, packages::PackageError::UpdateRunning) {
                tracing::warn!("Update refused: one is already running");
            } else {
                tracing::error!(error = %e, "Failed to start the update");
            }
            api::package_failure(&e)
        }
    }
}

// =============================================================================
// Shared helpers
// =============================================================================

#[allow(clippy::result_large_err)]
fn require_gateway(state: &AppState) -> Result<GatewayClient, axum::response::Response> {
    state
        .gateway_client()
        .ok_or_else(|| api::reply_response(api::gateway_unavailable()))
}

fn playback_success_or_error(
    client: &GatewayClient,
    command: &Command,
) -> axum::response::Response {
    match api::send(client, command) {
        Ok(_) => Json(serde_json::json!({"success": true})).into_response(),
        Err(failure) => api::failure_response(failure),
    }
}

// =============================================================================
// Bandcamp Handlers
// =============================================================================
//
// Each legacy route is the generic source route (`api::sources`) for the source the console was
// started with (`--source-name`), except the status view, which is made of the source's queue and
// config. S3b of ADR-038 §6.5 moves the front end over and deletes them.

/// `GET /bandcamp/status`: `{connected, authenticated, downloads_*, paused, configured_username,
/// cookies_valid}`, from `GetQueueStatus` and `GetConfig`. A gateway that cannot be reached is a
/// view that is not connected (`cookies_valid` null); any other failure is the generic route's.
async fn bandcamp_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match api::sources::queue_and_config(&state, state.source_name.clone()).await {
        Ok(source) => Json(BandcampView::from_source(source)).into_response(),
        Err(api::sources::Lookup::Unavailable) => {
            Json(BandcampView::disconnected()).into_response()
        }
        Err(refused) => refused.into(),
    }
}

#[derive(serde::Deserialize)]
struct SyncRequest {
    // accepted for backward compatibility but ignored;
    // the source service handles authentication internally
    #[allow(dead_code)]
    username: Option<String>,
}

/// `POST /bandcamp/sync`: `POST /api/sources/:name/sync`.
async fn bandcamp_sync(
    State(state): State<Arc<AppState>>,
    Json(_req): Json<SyncRequest>,
) -> impl IntoResponse {
    let name = api::sources::console_source(&state);
    api::sources::sync(State(state), name).await
}

/// `GET /bandcamp/downloads`: `GET /api/sources/:name/downloads`.
async fn bandcamp_downloads(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let name = api::sources::console_source(&state);
    api::sources::downloads(State(state), name).await
}

/// `POST /bandcamp/pause`: `POST /api/sources/:name/pause`.
async fn bandcamp_pause(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let name = api::sources::console_source(&state);
    api::sources::pause(State(state), name).await
}

/// `POST /bandcamp/resume`: `POST /api/sources/:name/resume`.
async fn bandcamp_resume(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let name = api::sources::console_source(&state);
    api::sources::resume(State(state), name).await
}

/// `POST /bandcamp/configure`: `PUT /api/sources/:name/config`, the same multipart form (a
/// `cookies` file and a `username`). The size cap, the check against the source's `ConfigPage`
/// and the `SetConfig` are the generic route's; the Bandcamp service validates the values
/// itself (cookies need `identity`, the username its pattern) and a refusal is a 422 with its
/// message. A field that was not given keeps its saved value.
async fn bandcamp_configure(
    State(state): State<Arc<AppState>>,
    multipart: Multipart,
) -> impl IntoResponse {
    let name = api::sources::console_source(&state);
    api::sources::put_config(State(state), name, multipart).await
}

// =============================================================================
// Player Types
// =============================================================================

#[derive(serde::Deserialize)]
struct SetAudioOutputRequest {
    device_name: String,
}

// =============================================================================
// Player Handlers
// =============================================================================

/// Skip: atomically stop the current track and advance to the next in the queue.
async fn player_skip(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let client = match require_gateway(&state) {
        Ok(c) => c,
        Err(e) => return e,
    };

    playback_success_or_error(&client, &Command::Skip)
}

async fn player_audio_outputs(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let client = match require_gateway(&state) {
        Ok(c) => c,
        Err(e) => return e,
    };

    match api::send(&client, &Command::ListAudioOutputs) {
        Ok(Some(ResponseData::AudioOutputs(sinks))) => Json(sinks).into_response(),
        Ok(_) => Json(Vec::<AudioSinkInfo>::new()).into_response(),
        Err(failure) => api::failure_response(failure),
    }
}

async fn player_audio_output(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let client = match require_gateway(&state) {
        Ok(c) => c,
        Err(e) => return e,
    };

    match api::send(&client, &Command::GetAudioOutput) {
        Ok(Some(ResponseData::AudioOutput(config))) => Json(config).into_response(),
        Ok(_) => api::failure_response(api::PlaybackFailure::Unexpected(
            "Unexpected response".to_string(),
        )),
        Err(failure) => api::failure_response(failure),
    }
}

async fn player_set_audio_output(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetAudioOutputRequest>,
) -> impl IntoResponse {
    let client = match require_gateway(&state) {
        Ok(c) => c,
        Err(e) => return e,
    };

    playback_success_or_error(
        &client,
        &Command::SetAudioOutput {
            device_name: req.device_name,
        },
    )
}

async fn player_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut rx = state.event_tx.subscribe();
    let stream = async_stream::stream! {
        yield Ok(Event::default().data(r#"{"type":"Connected"}"#));
        loop {
            match rx.recv().await {
                Ok(json) => yield Ok(Event::default().data(json)),
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(skipped = n, "SSE client lagged");
                    yield Ok(Event::default().data(format!(r#"{{"type":"Lagged","skipped":{n}}}"#)));
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}

// =============================================================================
// Admin Handlers
// =============================================================================

#[derive(Template)]
#[template(path = "admin.html")]
struct AdminTemplate {
    version: String,
    boot_order: String,
    service_mode_armed: bool,
    pcie_probe: String,
    error: Option<String>,
    asset_tag: String,
}

async fn admin_page(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    use gateway_client::{AdminRequest, AdminResponse};

    let (boot_order, service_mode_armed, pcie_probe, error) = match state.gateway_client() {
        None => (
            String::new(),
            false,
            String::new(),
            Some("Admin service not available".to_string()),
        ),
        Some(client) => match client.admin_request(&AdminRequest::ServiceModeStatus) {
            Ok(AdminResponse::Status {
                boot_order,
                service_mode_armed,
                pcie_probe,
            }) => (boot_order, service_mode_armed, pcie_probe, None),
            Ok(AdminResponse::Error { message }) => {
                (String::new(), false, String::new(), Some(message))
            }
            Ok(_) => (
                String::new(),
                false,
                String::new(),
                Some("Unexpected response from admin service".to_string()),
            ),
            Err(e) => (String::new(), false, String::new(), Some(e.to_string())),
        },
    };

    let template = AdminTemplate {
        version: env!("CARGO_PKG_VERSION").to_string(),
        boot_order,
        service_mode_armed,
        pcie_probe,
        error,
        asset_tag: assets::ASSET_TAG.clone(),
    };
    match template.render() {
        // Never cached: it carries the asset tag, like the shell
        Ok(html) => (
            [(axum::http::header::CACHE_CONTROL, "no-cache")],
            Html(html),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, "Admin template render failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "Template error").into_response()
        }
    }
}

async fn admin_service_mode_enable(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    use axum::response::Redirect;
    use gateway_client::{AdminRequest, AdminResponse};

    let result = state
        .gateway_client()
        .ok_or_else(|| "Admin service not available".to_string())
        .and_then(|client| {
            client
                .admin_request(&AdminRequest::ServiceModeEnable)
                .map_err(|e| e.to_string())
        });

    match result {
        Ok(AdminResponse::Ok) => Redirect::to("/admin").into_response(),
        Ok(AdminResponse::Error { message }) => {
            tracing::warn!(message, "service-mode enable refused");
            Redirect::to("/admin?error=enable_refused").into_response()
        }
        Ok(_) => Redirect::to("/admin").into_response(),
        Err(e) => {
            tracing::error!(error = %e, "service-mode enable failed");
            Redirect::to("/admin").into_response()
        }
    }
}

async fn admin_service_mode_disable(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    use axum::response::Redirect;
    use gateway_client::{AdminRequest, AdminResponse};

    let result = state
        .gateway_client()
        .ok_or_else(|| "Admin service not available".to_string())
        .and_then(|client| {
            client
                .admin_request(&AdminRequest::ServiceModeDisable)
                .map_err(|e| e.to_string())
        });

    match result {
        Ok(AdminResponse::Ok) => Redirect::to("/admin").into_response(),
        Ok(AdminResponse::Error { message }) => {
            tracing::warn!(message, "service-mode disable refused");
            Redirect::to("/admin").into_response()
        }
        Ok(_) => Redirect::to("/admin").into_response(),
        Err(e) => {
            tracing::error!(error = %e, "service-mode disable failed");
            Redirect::to("/admin").into_response()
        }
    }
}

async fn admin_reboot(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    use gateway_client::{AdminRequest, AdminResponse};

    let Some(client) = state.gateway_client() else {
        return api::GATEWAY_UNAVAILABLE.into_response();
    };

    match client.admin_request(&AdminRequest::Reboot { force: false }) {
        Ok(AdminResponse::Ok) => {
            let template = AdminRebootingTemplate {
                version: env!("CARGO_PKG_VERSION").to_string(),
            };
            match template.render() {
                Ok(html) => Html(html).into_response(),
                Err(_) => Html("<p>Rebooting…</p>").into_response(),
            }
        }
        // Plain text bodies: the messages come from other services and must
        // not be interpreted as HTML.
        Ok(AdminResponse::Error { message }) => {
            tracing::warn!(message, "reboot refused");
            (reboot_error_status(&message), message).into_response()
        }
        Ok(other) => {
            tracing::error!(?other, "unexpected admin response to reboot");
            (
                StatusCode::BAD_GATEWAY,
                format!("Unexpected response from admin service: {other:?}"),
            )
                .into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "reboot failed");
            reboot_failure(&e).into_response()
        }
    }
}

/// A reboot the gateway did not confirm: its status by cause ([`api::transport_status`]: 503
/// while the admin service can't be reached, 504 when the console gave up waiting, 502 for a
/// fault behind it), in words that say so.
fn reboot_failure(error: &gateway_client::ClientError) -> (StatusCode, String) {
    (
        api::transport_status(error),
        format!("Reboot not confirmed: {error}"),
    )
}

/// A boot-health refusal is a conflict (409), any other admin-side failure a lasting fault
/// behind the console (502), by [`api::refusal_status`].
fn reboot_error_status(message: &str) -> StatusCode {
    use source_protocol::RefusalKind;
    api::refusal_status(if admin_ipc_protocol::is_reboot_refusal(message) {
        RefusalKind::Conflict
    } else {
        RefusalKind::Failed
    })
}

#[cfg(test)]
mod download_tests {
    use super::*;
    use audio_transcoder::TranscoderError;
    use axum::body::Body;
    use axum::http::{header, HeaderMap, Request};
    use std::io::Write;
    use tower::ServiceExt;

    const BLOB_LEN: usize = 200_000;

    fn blob_bytes() -> Vec<u8> {
        (0..BLOB_LEN).map(|i| (i % 251) as u8).collect()
    }

    async fn body_bytes(res: Response) -> Vec<u8> {
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    const ETAG: &str = "\"abc-200000-1\"";

    /// The direct route's handler over a blob file, behind the app's gzip layer.
    fn direct_app(path: std::path::PathBuf) -> Router {
        direct_app_named(path, "Artist - Title.flac")
    }

    fn direct_app_named(path: std::path::PathBuf, filename: &'static str) -> Router {
        Router::new()
            .route(
                "/dl",
                get(move |headers: HeaderMap| {
                    let path = path.clone();
                    async move {
                        serve_file_download(&path, "audio/flac", filename, Some(ETAG), &headers)
                            .await
                    }
                }),
            )
            .layer(compression())
    }

    fn blob_file() -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(&blob_bytes()).unwrap();
        f
    }

    async fn get_dl(app: Router, range: Option<&str>) -> Response {
        get_dl_if_range(app, range, None).await
    }

    async fn get_dl_if_range(app: Router, range: Option<&str>, if_range: Option<&str>) -> Response {
        let mut req = Request::get("/dl").header(header::ACCEPT_ENCODING, "gzip");
        if let Some(r) = range {
            req = req.header(header::RANGE, r);
        }
        if let Some(v) = if_range {
            req = req.header(header::IF_RANGE, v);
        }
        app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
    }

    #[tokio::test]
    async fn direct_route_sends_the_etag() {
        let blob = blob_file();
        let res = get_dl(direct_app(blob.path().to_path_buf()), None).await;
        assert_eq!(res.headers()[header::ETAG], ETAG);
    }

    #[tokio::test]
    async fn a_matching_if_range_gets_the_206() {
        let blob = blob_file();
        let app = direct_app(blob.path().to_path_buf());
        let res = get_dl_if_range(app, Some("bytes=150000-"), Some(ETAG)).await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.headers()[header::ETAG], ETAG);
        assert_eq!(body_bytes(res).await, blob_bytes()[150_000..]);
    }

    #[tokio::test]
    async fn a_stale_or_date_if_range_gets_the_whole_file_with_200() {
        let blob = blob_file();
        for stale in ["\"old\"", "Wed, 21 Oct 2015 07:28:00 GMT"] {
            let app = direct_app(blob.path().to_path_buf());
            let res = get_dl_if_range(app, Some("bytes=150000-"), Some(stale)).await;
            assert_eq!(res.status(), StatusCode::OK, "{stale}");
            assert!(res.headers().get(header::CONTENT_RANGE).is_none());
            assert_eq!(body_bytes(res).await, blob_bytes(), "{stale}");
        }
    }

    #[tokio::test]
    async fn if_range_without_an_etag_to_compare_gets_a_200() {
        let blob = blob_file();
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, "bytes=150000-".parse().unwrap());
        headers.insert(header::IF_RANGE, ETAG.parse().unwrap());
        let res = serve_file_download(blob.path(), "audio/flac", "a.flac", None, &headers).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers().get(header::ETAG).is_none());
    }

    #[test]
    fn the_blob_etag_is_quoted_hash_size_and_mtime() {
        let blob = blob_file();
        let meta = std::fs::metadata(blob.path()).unwrap();
        let mtime = meta
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(
            blob_etag("deadbeef", &meta),
            format!("\"deadbeef-{BLOB_LEN}-{mtime}\"")
        );
    }

    const BJORK: &str = "Björk – Jóga.flac";

    fn assert_utf8_disposition(res: &Response) {
        let disposition = res.headers()[header::CONTENT_DISPOSITION].to_str().unwrap();
        assert_eq!(
            disposition,
            "attachment; filename=\"Bj_rk _ J_ga.flac\"; \
             filename*=UTF-8''Bj%C3%B6rk%20%E2%80%93%20J%C3%B3ga.flac"
        );
    }

    #[tokio::test]
    async fn direct_route_names_a_non_ascii_file_in_both_forms() {
        let blob = blob_file();
        let res = get_dl(direct_app_named(blob.path().to_path_buf(), BJORK), None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "audio/flac");
        assert_utf8_disposition(&res);
    }

    #[tokio::test]
    async fn transcoded_route_names_a_non_ascii_file_in_both_forms() {
        let res = transcoded_response(blob_file(), "audio/flac", BJORK)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_utf8_disposition(&res);
    }

    #[tokio::test]
    async fn direct_route_serves_whole_file_with_download_headers() {
        let blob = blob_file();
        let res = get_dl(direct_app(blob.path().to_path_buf()), None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "audio/flac");
        assert_eq!(
            res.headers()[header::CONTENT_DISPOSITION],
            "attachment; filename=\"Artist - Title.flac\"; filename*=UTF-8''Artist%20-%20Title.flac"
        );
        assert_eq!(res.headers()[header::ACCEPT_RANGES], "bytes");
        assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(body_bytes(res).await, blob_bytes());
    }

    #[tokio::test]
    async fn direct_route_answers_a_range_with_206_and_content_range() {
        let blob = blob_file();
        let res = get_dl(direct_app(blob.path().to_path_buf()), Some("bytes=150000-")).await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            res.headers()[header::CONTENT_RANGE],
            format!("bytes 150000-{}/{}", BLOB_LEN - 1, BLOB_LEN)
        );
        assert_eq!(res.headers()[header::CONTENT_TYPE], "audio/flac");
        assert_eq!(body_bytes(res).await, blob_bytes()[150_000..]);
    }

    #[tokio::test]
    async fn direct_route_missing_file_is_404() {
        let res = get_dl(direct_app("/nonexistent/blob.flac".into()), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn transcoded_route_streams_the_unlinked_temp_file() {
        let tmp = blob_file();
        let path = tmp.path().to_path_buf();
        let res = transcoded_response(tmp, "audio/flac", "x.flac")
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "audio/flac");
        assert_eq!(
            res.headers()[header::CONTENT_LENGTH],
            BLOB_LEN.to_string().as_str()
        );
        assert!(!path.exists(), "nothing is left on disk to clean up");
        assert_eq!(body_bytes(res).await, blob_bytes());
    }

    #[tokio::test]
    async fn transcoder_errors_map_to_their_status_codes() {
        let too_large = TranscoderError::TooLarge {
            format: "wav",
            size: storage_primitives::ByteSize::from_gb(5),
        };
        let cover = TranscoderError::CoverUnsupported("wav");
        let cases = [
            (too_large, StatusCode::UNPROCESSABLE_ENTITY),
            (cover, StatusCode::UNPROCESSABLE_ENTITY),
            // The console's own install lacks ffmpeg: waiting won't fix it (#286).
            (
                TranscoderError::FfmpegNotFound,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                TranscoderError::FfmpegFailed("boom".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                TranscoderError::Io(std::io::Error::other("disk")),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (error, status) in cases {
            let res = transcoder_error_response(&error);
            assert_eq!(res.status(), status, "{error}");
            if status == StatusCode::UNPROCESSABLE_ENTITY {
                assert_eq!(body_bytes(res).await, error.to_string().into_bytes());
            }
        }
    }

    #[tokio::test]
    async fn a_missing_ffmpeg_says_to_install_it() {
        let res = transcoder_error_response(&TranscoderError::FfmpegNotFound);
        let body = String::from_utf8(body_bytes(res).await).unwrap();
        assert!(body.contains("install ffmpeg"), "{body}");
    }
}

#[cfg(test)]
mod compression_tests {
    use super::compress_predicate;
    use crate::test_support::get_with_encoding;
    use axum::body::Body;
    use axum::http::{header, Response};
    use tower_http::compression::predicate::Predicate;

    fn response(content_type: &str, len: usize) -> Response<Body> {
        Response::builder()
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(vec![b'x'; len]))
            .unwrap()
    }

    #[test]
    fn predicate_compresses_text_but_not_streams_or_downloads() {
        let p = compress_predicate();
        assert!(p.should_compress(&response("text/css", 100)));
        assert!(p.should_compress(&response("application/json", 100)));
        assert!(!p.should_compress(&response("text/event-stream", 100)));
        assert!(!p.should_compress(&response("audio/wav", 100_000)));
        assert!(!p.should_compress(&response("audio/flac", 100_000)));
        assert!(!p.should_compress(&response("application/octet-stream", 100_000)));
        assert!(
            !p.should_compress(&response("text/css", 10)),
            "tiny bodies stay plain"
        );
    }

    #[tokio::test]
    async fn sse_stream_is_never_compressed() {
        let res = get_with_encoding("/player/events", Some("gzip")).await;
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/event-stream"
        );
        assert!(
            res.headers().get(header::CONTENT_ENCODING).is_none(),
            "gzip would buffer server-sent events"
        );
    }
}

#[cfg(test)]
mod reboot_status_tests {
    use super::*;
    use crate::test_support::{body_text, send_json, test_app_with, FakeGateway};
    use gateway_client::GatewayResponse;

    #[test]
    fn refusal_maps_to_conflict_other_errors_to_bad_gateway() {
        assert_eq!(
            reboot_error_status("reboot refused: /boot is not the vfat boot partition"),
            StatusCode::CONFLICT
        );
        assert_eq!(
            reboot_error_status("failed to spawn"),
            StatusCode::BAD_GATEWAY
        );
    }

    /// A reboot the gateway could not pass on answers by cause (#286), as every NNG call does.
    #[test]
    fn reboot_transport_failures_answer_by_cause() {
        use gateway_client::{ClientError as E, GatewayResponse};
        let unreachable = match GatewayResponse::service_unreachable("admin", "send failed: Closed")
        {
            GatewayResponse::Error { message } => gateway_client::gateway_error(message),
            other => panic!("{other:?}"),
        };
        let cases = [
            (unreachable, StatusCode::SERVICE_UNAVAILABLE),
            (E::Nng(nng::Error::Closed), StatusCode::SERVICE_UNAVAILABLE),
            (E::Nng(nng::Error::TimedOut), StatusCode::GATEWAY_TIMEOUT),
            (E::Service("disk full".into()), StatusCode::BAD_GATEWAY),
        ];
        for (error, status) in cases {
            let (got, text) = reboot_failure(&error);
            assert_eq!(got, status, "{error}");
            assert_eq!(text, format!("Reboot not confirmed: {error}"));
        }
    }

    async fn reboot_with(gateway: GatewayResponse) -> (StatusCode, String) {
        let gw = FakeGateway::start(move |_| gateway.clone());
        let res = send_json(test_app_with(gw.addr()), "POST", "/admin/reboot", None).await;
        (res.status(), body_text(res).await)
    }

    #[tokio::test]
    async fn reboot_without_a_gateway_is_503_in_the_gateways_words() {
        let state = crate::test_support::test_state("ipc:///nonexistent/gateway.sock");
        assert!(state.gateway_client().is_none(), "no gateway client");
        let res = send_json(crate::app(state), "POST", "/admin/reboot", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body_text(res).await, "Gateway not available");
    }

    #[tokio::test]
    async fn reboot_route_is_503_for_an_unreachable_admin_and_502_for_a_fault() {
        let (status, text) = reboot_with(GatewayResponse::service_unreachable(
            "admin",
            "send failed: Closed",
        ))
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            text,
            "Reboot not confirmed: admin service unreachable: send failed: Closed"
        );

        let (status, text) = reboot_with(GatewayResponse::Error {
            message: "boom".into(),
        })
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(text, "Reboot not confirmed: service error: boom");
    }
}

#[derive(Template)]
#[template(path = "admin_rebooting.html")]
struct AdminRebootingTemplate {
    version: String,
}

// =============================================================================
// Event Bridge
// =============================================================================

/// The JSON the page's event stream carries for one bus message: a playback event, else
/// an ACID event as ACID serialised it (so a non-owned log's event names its `log`, and
/// an owned one has none). `None` for a message that is neither.
fn relay_json(bytes: &[u8]) -> Option<String> {
    use event_protocol::{acid_event_from_topic_message, from_topic_message, PlaybackEvent};
    // An ACID event, or a playback event newer than this console, decodes as
    // `PlaybackEvent::Unknown`: not one to relay as a playback event.
    if let Some((_topic, event)) = from_topic_message(bytes)
        .ok()
        .filter(|(_, e)| *e != PlaybackEvent::Unknown)
    {
        serde_json::to_string(&event).ok()
    } else if let Ok((_topic, acid_event)) = acid_event_from_topic_message(bytes) {
        serde_json::to_string(&acid_event).ok()
    } else {
        None
    }
}

/// What the page's event stream says when the bridge joined its publisher again (a gateway
/// restart): events published in the gap are lost, so the page fetches the player and the
/// catalogue again (core.js `handleServerEvent`).
const RESYNC_EVENT: &str = r#"{"type":"Resync"}"#;

/// A subscription to playback's and ACID's topics on the publisher at `address`. On a node that
/// is the gateway's ([`GATEWAY_EVENTS`]), the one publisher that carries both: playback's own
/// `events.sock` has no ACID event, so a page fed from it never hears a Facts event.
///
/// nng dials again by itself when the publisher goes away; every join after the bridge's
/// first is logged and tells the pages to resync ([`RESYNC_EVENT`]) over `event_tx`.
/// `joined_before` is the bridge's, shared by every socket it builds: a new socket's first
/// join after an earlier one's is a re-join too, with its own gap.
fn subscribe_events(
    address: &str,
    event_tx: broadcast::Sender<String>,
    joined_before: Arc<AtomicBool>,
) -> Result<nng::Socket> {
    use event_protocol::{TOPIC_ACID, TOPIC_PLAYBACK};
    use nng::options::protocol::pubsub::Subscribe;
    let sub = nng::Socket::new(nng::Protocol::Sub0)?;
    sub.set_opt::<Subscribe>(TOPIC_PLAYBACK.as_bytes().to_vec())?;
    sub.set_opt::<Subscribe>(TOPIC_ACID.as_bytes().to_vec())?;
    let publisher = address.to_string();
    sub.pipe_notify(move |_, event| {
        if event == nng::PipeEvent::AddPost && joined_before.swap(true, Ordering::SeqCst) {
            tracing::info!(
                address = %publisher,
                pages = event_tx.receiver_count(),
                "Event bridge joined its publisher again; telling the pages to resync"
            );
            // No page open means nobody to tell, which is no fault.
            let _ = event_tx.send(RESYNC_EVENT.to_string());
        }
    })?;
    sub.dial(&nng_transport::resolve_tcp_hostname(address)?)?;
    Ok(sub)
}

/// Hands every event `sub` hears to the page's event stream (`event_tx`) until it can hear no
/// more, and returns why. Each ACID event is logged at debug level: what shows the Facts path ran.
fn forward_events(sub: &nng::Socket, event_tx: &broadcast::Sender<String>) -> nng::Error {
    let acid = event_protocol::TOPIC_ACID.as_bytes();
    loop {
        let msg = match sub.recv() {
            Ok(msg) => msg,
            Err(e) => return e,
        };
        let Some(json) = relay_json(msg.as_slice()) else {
            continue;
        };
        if msg.as_slice().starts_with(acid) {
            tracing::debug!(
                event = %json,
                pages = event_tx.receiver_count(),
                "Event bridge forwarded an ACID event"
            );
        }
        // No page open means nobody to tell, which is no fault.
        let _ = event_tx.send(json);
    }
}

fn spawn_event_bridge(event_socket: String, event_tx: broadcast::Sender<String>) {
    use event_protocol::{TOPIC_ACID, TOPIC_PLAYBACK};
    let joined_before = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || loop {
        let sub = match subscribe_events(&event_socket, event_tx.clone(), joined_before.clone()) {
            Ok(sub) => sub,
            Err(e) => {
                tracing::error!(error = %e, addr = %event_socket, "SSE: subscribe failed, retrying in 5s");
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
        };
        tracing::info!(
            address = %event_socket,
            topics = %format!("{TOPIC_PLAYBACK} {TOPIC_ACID}"),
            "Event bridge subscribed"
        );
        let e = forward_events(&sub, &event_tx);
        tracing::warn!(error = %e, "SSE recv error, reconnecting in 5s");
        std::thread::sleep(std::time::Duration::from_secs(5));
    });
}

// =============================================================================
// Main
// =============================================================================

#[tokio::main]
async fn main() -> Result<()> {
    color_eyre::install()?;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mdma_console=info,tower_http=info".into()),
        )
        .init();

    let args = Args::parse();

    let (event_tx, _) = broadcast::channel::<String>(64);
    let state = Arc::new(AppState::new(
        args.library_socket,
        args.gateway,
        args.source_name,
        event_tx.clone(),
        args.music_root,
        args.extensions_dir,
    ));
    spawn_event_bridge(args.event_socket, event_tx);

    // Initial package list and pending updates, in the background so the server comes up at once
    // even while xbps holds the package database lock in the middle of a transaction. The pending
    // updates come from the local index, not from memory: after the console updated itself (and
    // restarted) the other packages' updates are still pending.
    let startup = state.clone();
    tokio::spawn(async move {
        if let Ok(pkgs) = packages::list_installed().await {
            *startup.packages.lock().await = pkgs;
        }
        match packages::list_updates().await {
            Ok(updates) => *startup.updates.lock().await = updates,
            Err(e) => tracing::warn!(error = %e, "Failed to list pending updates"),
        }
    });

    let app = app(state);

    tracing::info!(
        "MDMA Console listening on http://[::]:{} (dual-stack)",
        args.port
    );
    http_server::serve(app, &http_server::HttpServerConfig { port: args.port }).await?;

    Ok(())
}

/// What gets gzipped: the defaults (over 32 B, not images or gRPC), but never server-sent
/// events (they must not be buffered) and never audio downloads (`/export/:hash`).
fn compress_predicate() -> impl Predicate {
    DefaultPredicate::new()
        .and(NotForContentType::const_new("text/event-stream"))
        .and(NotForContentType::const_new("audio/"))
        .and(NotForContentType::const_new("application/octet-stream"))
}

fn compression() -> CompressionLayer<impl Predicate> {
    CompressionLayer::new().compress_when(compress_predicate())
}

/// The whole HTTP application: every route, with state and middleware applied.
fn app(state: Arc<AppState>) -> Router {
    Router::new()
        // `/` is the UI shell (assets::routes); the old `/classic` address redirects there
        .route("/classic", get(|| async { Redirect::permanent("/") }))
        .route("/health", get(health))
        .route("/check-updates", post(check_updates))
        .route("/update-all", post(update_all))
        .route("/ingest-all", post(api::inbox::ingest_all))
        // Bandcamp routes
        .route("/bandcamp/status", get(bandcamp_status))
        .route("/bandcamp/sync", post(bandcamp_sync))
        .route("/bandcamp/downloads", get(bandcamp_downloads))
        .route("/bandcamp/pause", post(bandcamp_pause))
        .route("/bandcamp/resume", post(bandcamp_resume))
        .route(
            "/bandcamp/configure",
            post(bandcamp_configure).layer(DefaultBodyLimit::max(api::sources::CONFIG_BODY_LIMIT)),
        )
        // Player routes
        .route("/player/skip", post(player_skip))
        .route("/player/audio-outputs", get(player_audio_outputs))
        .route(
            "/player/audio-output",
            get(player_audio_output).post(player_set_audio_output),
        )
        .route("/player/events", get(player_events))
        // Cover art
        .route("/cover/:hash", get(cover_art))
        .route("/covers/:hash", get(cover_by_hash))
        // Spectra (ADR-054 §4.6)
        .route(
            &format!("{}/:hex/meta", spectra::BASE),
            get(spectra::spectrum_meta),
        )
        .route(
            &format!("{}/:hex/:level/:tile", spectra::BASE),
            get(spectra::spectrum_tile),
        )
        // Export
        .route("/export/:hash", get(export_track))
        // Admin routes
        .route("/admin", get(admin_page))
        .route(
            "/admin/service-mode/enable",
            post(admin_service_mode_enable),
        )
        .route(
            "/admin/service-mode/disable",
            post(admin_service_mode_disable),
        )
        .route("/admin/reboot", post(admin_reboot))
        // New web UI: JSON API, embedded assets and the app shell
        .merge(api::routes())
        .merge(extensions::routes())
        .merge(assets::routes())
        .with_state(state)
        .layer(compression())
        // Outermost: every response, errors and 404s included, carries the CSP (ADR-049, E5)
        .layer(axum::middleware::from_fn(csp::apply))
}

// =============================================================================
// Export
// =============================================================================

/// Export format query parameter.
///
/// `original` serves the blob file without any transcoding (default).
/// `aiff` and `wav` transcode the source to the requested format.
#[derive(serde::Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
enum ExportFormatParam {
    /// Serve the source file as-is without transcoding (default)
    #[default]
    Original,
    Aiff,
    Wav,
}

impl ExportFormatParam {
    /// Return the file extension for converted formats, or `None` for `Original`.
    ///
    /// For `Original`, the extension must be derived from the blob path.
    fn extension(&self) -> Option<&'static str> {
        match self {
            Self::Original => None,
            Self::Aiff | Self::Wav => Some(self.to_transcoder_format().extension()),
        }
    }

    /// Return the MIME content type for converted formats, or `None` for `Original`.
    ///
    /// For `Original`, the content type must be derived from the blob path.
    fn content_type(&self) -> Option<&'static str> {
        match self {
            Self::Original => None,
            Self::Aiff | Self::Wav => Some(self.to_transcoder_format().content_type()),
        }
    }

    /// Returns `true` when the format should be served as a direct blob passthrough
    /// without any transcoding.
    fn is_passthrough(&self) -> bool {
        matches!(self, Self::Original)
    }

    fn to_transcoder_format(&self) -> audio_transcoder::ExportFormat {
        match self {
            Self::Original => unreachable!("Original format must be handled via passthrough"),
            // tracks are exported CDJ-safe: at most 48 kHz, 16 or 24 bits
            Self::Aiff => audio_transcoder::ExportFormat::Aiff(audio_transcoder::PcmQuality::CDJ),
            Self::Wav => audio_transcoder::ExportFormat::Wav(audio_transcoder::PcmQuality::CDJ),
        }
    }
}

/// Detect format of a blob file from its extension.
fn blob_extension(blob_path: &str) -> Option<&str> {
    std::path::Path::new(blob_path)
        .extension()
        .and_then(|e| e.to_str())
}

/// Build a safe download filename from track metadata.
fn export_filename(artist: Option<&str>, title: Option<&str>, ext: &str) -> String {
    let artist = artist.unwrap_or("Unknown Artist");
    let title = title.unwrap_or("Unknown Title");
    let base = format!("{} - {}", artist, title);
    // Remove characters unsafe in filenames
    let safe: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    format!("{}.{}", safe, ext)
}

/// How a blob is exported: the extension and content type of the download, and
/// whether the blob is served unchanged.
#[derive(Debug, PartialEq, Eq)]
struct ExportPlan {
    ext: String,
    content_type: String,
    serve_directly: bool,
}

use audio_transcoder::{content_type_for_ext, describe_source, ExportSource};

/// Decide the export of a blob with extension `source_ext` as `req_format`.
/// `source` is `None` for `original` (nothing was read from the file) and
/// describes the blob for the converted formats.
///
/// `original` always serves the blob unchanged. A PCM export format (`aiff`,
/// `wav`) serves it unchanged only when it already is what the export would
/// produce: the same canonical extension, plain PCM, and its rate and depth are
/// ones the export keeps (`SourceAudio::is_export_ready` under the CDJ quality, the
/// transcoder's own rule). Everything else is transcoded.
fn export_plan(
    req_format: &ExportFormatParam,
    source_ext: &str,
    source: Option<&ExportSource>,
) -> ExportPlan {
    let (ext, content_type) = if req_format.is_passthrough() {
        (source_ext, content_type_for_ext(source_ext))
    } else {
        (
            req_format.extension().unwrap_or("bin"),
            req_format
                .content_type()
                .unwrap_or("application/octet-stream"),
        )
    };
    let serve_directly = match req_format {
        ExportFormatParam::Original => true,
        // PCM exports resample and re-depth: only a blob that needs neither is served
        ExportFormatParam::Aiff | ExportFormatParam::Wav => {
            let format = req_format.to_transcoder_format();
            source.is_some_and(|s| s.plain_pcm && s.audio.is_export_ready(&format))
        }
    };
    ExportPlan {
        ext: ext.to_string(),
        content_type: content_type.to_string(),
        serve_directly,
    }
}

#[derive(serde::Deserialize)]
struct ExportParams {
    #[serde(default)]
    format: ExportFormatParam,
}

async fn export_track(
    State(state): State<Arc<AppState>>,
    Path(hash): Path<String>,
    Query(params): Query<ExportParams>,
    request_headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let content_hash = ContentHash::new(hash);

    // Resolve track metadata from library
    let lib_client = match state.library_client() {
        Some(c) => c,
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Library service not available",
            )
                .into_response()
        }
    };

    let track = match lib_client.get_track(&content_hash) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(hash = %content_hash.as_str(), error = %e, "Track not found for export");
            return (StatusCode::NOT_FOUND, format!("Track not found: {}", e)).into_response();
        }
    };

    let blob_rel = match &track.blob_path {
        Some(p) => p.clone(),
        None => {
            return (StatusCode::UNPROCESSABLE_ENTITY, "Track has no blob path").into_response()
        }
    };

    let blob_path = state.music_root.join(&blob_rel);

    // One look at the blob up front: a missing file is a 404 whatever the format,
    // and its size and mtime make the ETag of the direct download.
    let blob_meta = match tokio::fs::metadata(&blob_path).await {
        Ok(meta) => meta,
        Err(e) => {
            tracing::warn!(path = %blob_path.display(), error = %e, "Blob not readable for export");
            return (StatusCode::NOT_FOUND, "Blob file not found").into_response();
        }
    };
    let etag = blob_etag(content_hash.as_str(), &blob_meta);

    let req_format = &params.format;

    // Determine actual extension and content-type.
    // For Original, derive from blob_path; for others use fixed values.
    let source_ext = blob_extension(&blob_rel).unwrap_or("bin").to_lowercase();
    // `original` needs nothing from the file; a converted format reads its properties.
    let source = if req_format.is_passthrough() {
        None
    } else {
        let (path, ext) = (blob_path.clone(), source_ext.clone());
        match tokio::task::spawn_blocking(move || describe_source(&path, &ext)).await {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::error!(error = %e, "Describing the export source failed");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Export failed").into_response();
            }
        }
    };
    let ExportPlan {
        ext,
        content_type: content_type_str,
        serve_directly,
    } = export_plan(req_format, &source_ext, source.as_ref());

    let filename = export_filename(track.artist.as_deref(), track.title.as_deref(), &ext);

    if serve_directly {
        return serve_file_download(
            &blob_path,
            &content_type_str,
            &filename,
            Some(&etag),
            &request_headers,
        )
        .await;
    }

    // Transcode: ffmpeg reads the source directly and writes to a temp file.
    // This is blocking CPU/IO work so we run it in spawn_blocking.
    let transcode_format = req_format.to_transcoder_format();
    // only `original` has no description, and it never transcodes
    let source_audio = source.map(|s| s.audio).unwrap_or_default();

    let metadata = audio_transcoder::ExportMetadata::of_tags(
        track.title.as_deref(),
        track.artist.as_deref(),
        track.album.as_deref(),
        track.bpm,
        track.key,
    );

    let transcode_result = tokio::task::spawn_blocking(move || {
        let ext_suffix = transcode_format.suffix();
        let tmp = tempfile::Builder::new()
            .suffix(ext_suffix)
            .tempfile()
            .map_err(audio_transcoder::TranscoderError::Io)?;
        // `source` describes the blob so the transcoder can downsample for CDJs,
        // keep 16-bit sources 16-bit and trim AAC padding. Unreadable metadata
        // means an unknown source: exported as-is.
        audio_transcoder::transcode(
            &blob_path,
            tmp.path(),
            &transcode_format,
            &metadata,
            &source_audio,
            &audio_transcoder::Cover::FromSource,
        )?;
        // What the export's samples hash to, so a copy handed back later is recognised
        // (ADR-057 amendment 2026-12-14). Failing to hash never fails the download.
        let produced = export_identity(tmp.path());
        Ok::<_, audio_transcoder::TranscoderError>((tmp, produced))
    })
    .await;

    let tmp = match transcode_result {
        Ok(Ok((tmp, produced))) => {
            if let Some(produced) = produced {
                // Recorded in the background: the download never waits on the library.
                let (state, track) = (Arc::clone(&state), track.content_hash.clone());
                tokio::task::spawn_blocking(move || record_export_alias(&state, &track, produced));
            }
            tmp
        }
        Ok(Err(e)) => {
            tracing::error!(error = %e, "Transcode failed");
            return transcoder_error_response(&e);
        }
        Err(e) => {
            tracing::error!(error = %e, "Blocking task panicked during transcode");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal transcode error",
            )
                .into_response();
        }
    };

    match transcoded_response(tmp, &content_type_str, &filename).await {
        Ok(res) => res,
        Err(e) => {
            tracing::error!(error = %e, "Failed to open the transcoded file");
            (StatusCode::INTERNAL_SERVER_ERROR, "Transcode failed").into_response()
        }
    }
}

/// What the library knows of the exported file, in one read of it: its hashes. `None`
/// (with a warning) when it cannot be read or has no PcmHash: it is then not recognised
/// when handed back, and the download goes on.
fn export_identity(path: &std::path::Path) -> Option<FileIdentity> {
    let hashes = match std::fs::File::open(path).and_then(audio_hash::file_hashes_reader) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(error = %e, "Could not hash the export; it will not be recognised when handed back");
            return None;
        }
    };
    let pcm = match hashes.pcm {
        Some(Ok(pcm)) => pcm,
        _ => {
            tracing::warn!("The export has no PcmHash; it will not be recognised when handed back");
            return None;
        }
    };
    Some(FileIdentity {
        content: hashes.content.into(),
        audio: hashes.audio.ok(),
        pcm: Some(pcm),
    })
}

/// The fact that records an export of `track`: the produced PcmHash as an `ExportedPcm`,
/// unless the library already knows the produced file as this track, by any tier
/// (`answer` is its `KnownFiles` answer): its own samples, or an earlier recorded export.
fn export_alias(track: &ContentHash, answer: &FileMatch, produced: PcmHash) -> Option<MusicValue> {
    match answer {
        FileMatch::Known { entity, .. } if entity == track => None,
        _ => Some(MusicValue::ExportedPcm(produced)),
    }
}

/// Record that the node exported `track` as the file `produced`, so rekordbox's copy is
/// recognised when it comes back (`ExportedPcm`). Best effort: a failure is logged.
fn record_export_alias(state: &AppState, track: &ContentHash, produced: FileIdentity) {
    let Some(pcm) = produced.pcm.clone() else {
        return;
    };
    let Some(lib_client) = state.library_client() else {
        tracing::warn!("Library not available to record the export");
        return;
    };
    let recorded = lib_client
        .known_files(&[produced])
        .and_then(|answers| match answers.first() {
            Some(answer) => match export_alias(track, answer, pcm) {
                Some(alias) => {
                    let source =
                        FactSource::new("mdma-console", env!("CARGO_PKG_VERSION"), "Export");
                    lib_client.write_fact_as(track, alias, &source)
                }
                None => Ok(()),
            },
            None => Ok(()),
        });
    if let Err(e) = recorded {
        tracing::warn!(hash = %track.as_str(), error = %e, "Could not record the export's PcmHash");
    }
}

/// The HTTP answer to a failed transcode: an export the format cannot hold is
/// 422 with the reason; a missing ffmpeg is 500 with its words, a fault of the
/// console's own install that waiting won't fix (#286); anything else 500.
fn transcoder_error_response(e: &audio_transcoder::TranscoderError) -> Response {
    use audio_transcoder::TranscoderError;
    match e {
        TranscoderError::TooLarge { .. } | TranscoderError::CoverUnsupported(_) => {
            (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response()
        }
        TranscoderError::FfmpegNotFound => {
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Transcode failed: {}", e),
        )
            .into_response(),
    }
}

/// The `Content-Type` and `Content-Disposition` of a download. The file name goes
/// out twice (RFC 6266, RFC 8187): `filename` in ASCII for old clients, and
/// `filename*` as percent-encoded UTF-8, so a title such as "Björk – Jóga" survives.
fn download_headers(content_type: &str, filename: &str) -> axum::http::HeaderMap {
    use axum::http::{header, HeaderMap, HeaderValue};

    let fallback: String = filename
        .chars()
        .map(|c| match c {
            '"' | '\\' => '_',
            c if c.is_ascii() && !c.is_ascii_control() => c,
            _ => '_',
        })
        .collect();
    let mut encoded = String::new();
    for byte in filename.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'!'
            | b'#'
            | b'$'
            | b'&'
            | b'+'
            | b'-'
            | b'.'
            | b'^'
            | b'_'
            | b'`'
            | b'|'
            | b'~' => encoded.push(byte as char),
            _ => encoded.push_str(&format!("%{:02X}", byte)),
        }
    }
    let disposition = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}");

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    // ASCII by construction, so this holds; the fallback keeps the download alive anyway
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition)
            .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
    );
    headers
}

/// The strong ETag of a blob: its hash, size and modification time, quoted.
fn blob_etag(content_hash: &str, meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    format!("\"{}-{}-{}\"", content_hash, meta.len(), mtime)
}

/// Serve the file at `path` as a download, with range requests answered from the
/// file (`ServeFile`), never read into memory.
///
/// `etag` (strong, quoted) is sent as the `ETag`. tower-http's `ServeFile` sends
/// no ETag and ignores `If-Range`, so that is done here (RFC 9110 §13.1.5): a
/// `Range` goes through only when `If-Range` is absent or is exactly this ETag;
/// otherwise (stale ETag, a date, or no ETag to compare) the whole file is
/// answered with a 200.
async fn serve_file_download(
    path: &std::path::Path,
    content_type: &str,
    filename: &str,
    etag: Option<&str>,
    request_headers: &axum::http::HeaderMap,
) -> Response {
    use axum::http::header;
    use tower::ServiceExt;

    let mut forwarded = request_headers.clone();
    if let Some(if_range) = forwarded.remove(header::IF_RANGE) {
        if etag.map(str::as_bytes) != Some(if_range.as_bytes()) {
            forwarded.remove(header::RANGE);
        }
    }
    let mut request = axum::http::Request::new(axum::body::Body::empty());
    *request.headers_mut() = forwarded;
    let mut res = match tower_http::services::ServeFile::new(path)
        .oneshot(request)
        .await
    {
        Ok(res) => res.into_response(),
        Err(infallible) => match infallible {},
    };
    if res.status().is_success() {
        res.headers_mut()
            .extend(download_headers(content_type, filename));
        if let Some(value) = etag.and_then(|e| header::HeaderValue::from_str(e).ok()) {
            res.headers_mut().insert(header::ETAG, value);
        }
    }
    res
}

/// A download that streams the transcoded temp file. The file is opened and then
/// unlinked: the open handle keeps the data readable until the stream ends or the
/// client goes away, and then the data is gone with nothing left to clean up.
async fn transcoded_response(
    tmp: tempfile::NamedTempFile,
    content_type: &str,
    filename: &str,
) -> std::io::Result<Response> {
    use axum::http::header;

    let file = tokio::fs::File::open(tmp.path()).await?;
    let len = file.metadata().await?.len();
    drop(tmp);
    let mut res =
        axum::body::Body::from_stream(tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024))
            .into_response();
    res.headers_mut()
        .extend(download_headers(content_type, filename));
    res.headers_mut().insert(header::CONTENT_LENGTH, len.into());
    Ok(res)
}

// =============================================================================
// Cover Art Handler
// =============================================================================

/// Detect MIME type from cover art file extension.
fn cover_art_content_type(path: &str) -> &'static str {
    match std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "application/octet-stream",
    }
}

async fn cover_art(
    State(state): State<Arc<AppState>>,
    Path(hash): Path<String>,
) -> impl IntoResponse {
    use axum::http::header;

    let content_hash = ContentHash::new(hash);

    // The library round trip blocks on NNG; keep it off the async workers.
    let lookup = {
        let state = Arc::clone(&state);
        tokio::task::spawn_blocking(move || {
            state
                .library_client()
                .map(|client| client.get_track(&content_hash))
        })
        .await
    };
    let track = match lookup {
        Ok(Some(Ok(t))) => t,
        Ok(Some(Err(_))) => {
            return (StatusCode::NOT_FOUND, "Track not found").into_response();
        }
        Ok(None) => {
            return (StatusCode::SERVICE_UNAVAILABLE, "Library not available").into_response();
        }
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
    };

    let cover_rel = match track.cover_art_path {
        Some(p) => p,
        None => {
            return (StatusCode::NOT_FOUND, "No cover art").into_response();
        }
    };

    let cover_path = state.music_root.join(&cover_rel);
    let content_type = cover_art_content_type(&cover_rel);

    match tokio::fs::read(&cover_path).await {
        Ok(data) => (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "public, max-age=86400"),
            ],
            data,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Cover art file not found").into_response(),
    }
}

/// `GET /covers/:hash`: the image in the cover store (ADR-042) whose bytes have this SHA-256,
/// given as its 64 lowercase hex digits. The name is the hash of the bytes, so the same URL is
/// always the same image (immutable cache). The type is the one the store's file is of
/// (`CoverKind::media_type`), not a guess from a name. Images are never gzipped (the
/// default predicate leaves them out).
async fn cover_by_hash(State(state): State<Arc<AppState>>, Path(hex): Path<String>) -> Response {
    use axum::http::header;

    let Ok(hash) = format!("sha256:{hex}").parse::<cover_store::CoverHash>() else {
        return (StatusCode::BAD_REQUEST, "Not a cover hash").into_response();
    };
    let store = cover_store::CoverStore::under_music(&state.music_root);
    // Opened without following a symlink, and checked to be a regular file, in one step.
    let opened = match tokio::task::spawn_blocking(move || store.open(&hash)).await {
        Ok(opened) => opened,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let Some((kind, file)) = opened else {
        return (StatusCode::NOT_FOUND, "Cover not found").into_response();
    };
    let len = file.metadata().map(|meta| meta.len()).ok();
    let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
        tokio::fs::File::from_std(file),
        64 * 1024,
    ));
    let mut res = immutable::immutable(body.into_response());
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static(kind.media_type()),
    );
    if let Some(len) = len {
        headers.insert(header::CONTENT_LENGTH, len.into());
    }
    res
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod cover_by_hash_tests {
    use crate::test_support::{body_text, send_get, test_app_in};
    use axum::http::{header, StatusCode};
    use cover_store::{CoverKind, CoverStore};

    fn jpeg() -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
        bytes.extend(std::iter::repeat_n(7, 200));
        bytes
    }

    fn gif() -> Vec<u8> {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend(std::iter::repeat_n(1, 200));
        bytes
    }

    #[tokio::test]
    async fn a_stored_cover_is_served_with_its_own_type_and_an_immutable_cache() {
        let music = tempfile::tempdir().unwrap();
        let stored = CoverStore::under_music(music.path()).put(&jpeg()).unwrap();
        let path = format!("/covers/{}", stored.hash.hex());

        let res = send_get(test_app_in(music.path()), &path, Some("gzip")).await;

        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(
            res.headers()[header::CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        assert!(
            res.headers().get(header::CONTENT_ENCODING).is_none(),
            "an image is not gzipped"
        );
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes.to_vec(), jpeg());
    }

    #[tokio::test]
    async fn the_type_is_the_kind_of_the_file_not_a_guess() {
        let music = tempfile::tempdir().unwrap();
        let stored = CoverStore::under_music(music.path()).put(&gif()).unwrap();
        assert_eq!(stored.kind, CoverKind::Gif);

        let res = send_get(
            test_app_in(music.path()),
            &format!("/covers/{}", stored.hash.hex()),
            None,
        )
        .await;

        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/gif");
    }

    #[tokio::test]
    async fn an_unknown_hash_is_not_found() {
        let music = tempfile::tempdir().unwrap();
        CoverStore::under_music(music.path()).put(&jpeg()).unwrap();

        let res = send_get(
            test_app_in(music.path()),
            &format!("/covers/{}", "ab".repeat(32)),
            None,
        )
        .await;

        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_hash_that_is_short_or_not_lowercase_hex_is_a_bad_request() {
        let music = tempfile::tempdir().unwrap();
        let short = "ab".repeat(31);
        let upper = "AB".repeat(32);
        let prefixed = format!("sha256:{}", "ab".repeat(32));
        let not_hex = "zz".repeat(32);
        for bad in ["abc", short.as_str(), &upper, &prefixed, &not_hex] {
            let res = send_get(test_app_in(music.path()), &format!("/covers/{bad}"), None).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
            assert_eq!(body_text(res).await, "Not a cover hash");
        }
    }

    #[tokio::test]
    async fn a_symlink_in_the_store_is_not_served() {
        let music = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(music.path());
        let stored = store.put(&jpeg()).unwrap();
        let path = store.path(&stored.hash, CoverKind::Jpeg);
        let secret = music.path().join("secret.jpg");
        std::fs::write(&secret, jpeg()).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&secret, &path).unwrap();

        let res = send_get(
            test_app_in(music.path()),
            &format!("/covers/{}", stored.hash.hex()),
            None,
        )
        .await;

        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gateway_client::SourceEntry;

    fn pcm(n: u8) -> PcmHash {
        PcmHash::from_sha256_v1([n; 32])
    }

    #[test]
    fn an_export_is_recorded_unless_the_library_knows_it_as_this_track() {
        use library_ipc_client::{KnownTier, TrackState};
        let track = ContentHash::new("sha256:track");
        let known = |entity: &str, by: KnownTier| FileMatch::Known {
            entity: ContentHash::new(entity),
            by,
            state: TrackState::Live,
            others: 0,
        };
        let alias = Some(MusicValue::ExportedPcm(pcm(2)));
        for (answer, expected) in [
            (known("sha256:track", KnownTier::Pcm), None),
            (known("sha256:track", KnownTier::Exported), None),
            (known("sha256:other", KnownTier::Pcm), alias.clone()),
            (FileMatch::New, alias),
        ] {
            assert_eq!(
                export_alias(&track, &answer, pcm(2)),
                expected,
                "{answer:?}"
            );
        }
    }

    /// An ACID event message as it is on the bus: topic, a NUL, the JSON.
    fn acid_message(json: &str) -> Vec<u8> {
        let mut bytes = event_protocol::TOPIC_ACID_FACTS_ASSERTED
            .as_bytes()
            .to_vec();
        bytes.push(0);
        bytes.extend_from_slice(json.as_bytes());
        bytes
    }

    #[test]
    fn relay_keeps_the_log_of_a_non_owned_event() {
        let json = relay_json(&acid_message(
            r#"{"type":"FactsAsserted","log":"recordings","entity":"e","count":1,"cursor":"line:1"}"#,
        ))
        .expect("an ACID event is relayed");
        assert!(json.contains(r#""log":"recordings""#), "{json}");
    }

    #[test]
    fn relay_leaves_no_log_on_an_owned_event() {
        let json = relay_json(&acid_message(
            r#"{"type":"FactsAsserted","entity":"e","count":1,"cursor":"line:1"}"#,
        ))
        .expect("an ACID event is relayed");
        assert!(!json.contains("log"), "{json}");
    }

    #[test]
    fn relay_drops_what_is_no_event() {
        assert_eq!(relay_json(b"no separator"), None);
        assert_eq!(
            relay_json(b"playback/new\0{\"type\":\"SomethingNew\"}"),
            None,
            "a newer playback's event is not relayed"
        );
    }

    /// The SSE stream of `app`'s `/player/events`, as the text of each event in turn.
    async fn page_events(app: Router) -> impl futures::Stream<Item = String> {
        use futures::StreamExt;
        let res = crate::test_support::send_get(app, "/player/events", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        res.into_body()
            .into_data_stream()
            .map(|frame| String::from_utf8(frame.expect("an SSE frame").to_vec()).unwrap())
    }

    /// A publisher on an in-memory bus, a page's event stream, and the console's bridge between
    /// them, joined: what is published now reaches the bridge.
    struct Bridged {
        publisher: nng::Socket,
        /// The publisher's side of each pipe that joined it, in turn.
        joins: std::sync::mpsc::Receiver<nng::Pipe>,
        /// The publisher's side of the bridge's first pipe.
        first: nng::Pipe,
        page: std::pin::Pin<Box<dyn futures::Stream<Item = String> + Send>>,
        bridge: nng::Socket,
        forwarding: std::thread::JoinHandle<nng::Error>,
        bus: String,
        event_tx: broadcast::Sender<String>,
        /// The bridge's, shared by every socket it builds (spawn_event_bridge).
        joined_before: Arc<AtomicBool>,
    }

    /// A bridge socket on `bus` forwarding to `event_tx`: the socket (to close it) and its thread.
    fn bridge_on(
        bus: &str,
        event_tx: &broadcast::Sender<String>,
        joined_before: &Arc<AtomicBool>,
    ) -> (nng::Socket, std::thread::JoinHandle<nng::Error>) {
        let sub = subscribe_events(bus, event_tx.clone(), joined_before.clone())
            .expect("the bridge subscribes");
        let bridge = sub.clone();
        let event_tx = event_tx.clone();
        (
            bridge,
            std::thread::spawn(move || forward_events(&sub, &event_tx)),
        )
    }

    impl Bridged {
        async fn new() -> Self {
            use futures::StreamExt;
            let bus = nng_transport::unique_inproc("console-events");
            let publisher = nng::Socket::new(nng::Protocol::Pub0).unwrap();
            // The publisher sends only to the pipes it has: wait for the bridge's before publishing.
            let (joined, joins) = std::sync::mpsc::channel();
            publisher
                .pipe_notify(move |pipe, event| {
                    if event == nng::PipeEvent::AddPost {
                        let _ = joined.send(pipe);
                    }
                })
                .unwrap();
            publisher.listen(&bus).unwrap();
            let state = crate::test_support::test_state("ipc:///nonexistent/gateway.sock");
            let mut page: std::pin::Pin<Box<dyn futures::Stream<Item = String> + Send>> =
                Box::pin(page_events(app(state.clone())).await);
            assert_eq!(
                page.next().await.unwrap(),
                "data: {\"type\":\"Connected\"}\n\n"
            );
            let event_tx = state.event_tx.clone();
            let joined_before = Arc::new(AtomicBool::new(false));
            let (bridge, forwarding) = bridge_on(&bus, &event_tx, &joined_before);
            let first = next_join(&joins);
            Bridged {
                publisher,
                joins,
                first,
                page,
                bridge,
                forwarding,
                bus,
                event_tx,
                joined_before,
            }
        }

        /// The bridge's socket stops, and the bridge builds a new one, as spawn_event_bridge does
        /// after an error; returns once the new one joined the publisher.
        fn rebuild(&mut self) {
            self.bridge.close();
            let (bridge, forwarding) = bridge_on(&self.bus, &self.event_tx, &self.joined_before);
            self.bridge = bridge;
            let old = std::mem::replace(&mut self.forwarding, forwarding);
            assert_eq!(old.join().unwrap(), nng::Error::Closed);
            next_join(&self.joins);
        }

        fn publish_facts(&self, json: &str) {
            self.publisher
                .send(nng::Message::from(&acid_message(json)[..]))
                .unwrap();
        }

        /// The next event the page hears.
        async fn heard(&mut self) -> String {
            use futures::StreamExt;
            tokio::time::timeout(std::time::Duration::from_secs(10), self.page.next())
                .await
                .expect("an event reaches the page")
                .unwrap()
        }

        fn stop(self) {
            self.bridge.close();
            assert_eq!(
                self.forwarding.join().unwrap(),
                nng::Error::Closed,
                "says why it stopped"
            );
        }
    }

    /// The publisher's side of the next pipe to join it.
    fn next_join(joins: &std::sync::mpsc::Receiver<nng::Pipe>) -> nng::Pipe {
        joins
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the bridge's pipe joins the publisher")
    }

    /// The SSE frame of a Facts event as the console relays `json`.
    fn facts_frame(json: &str) -> String {
        let event = event_protocol::acid_event_from_topic_message(&acid_message(json))
            .unwrap()
            .1;
        format!("data: {}\n\n", serde_json::to_string(&event).unwrap())
    }

    const FACTS: &str = r#"{"type":"FactsAsserted","entity":"e","count":2,"cursor":"line:7"}"#;

    #[tokio::test]
    async fn a_facts_event_on_the_bus_reaches_the_page_event_stream() {
        let mut bridged = Bridged::new().await;
        bridged.publish_facts(FACTS);
        // The first join is no resync: the Facts event is the next thing the page hears.
        assert_eq!(bridged.heard().await, facts_frame(FACTS));
        bridged.stop();
    }

    #[tokio::test]
    async fn a_bridge_that_joins_its_publisher_again_tells_the_page_to_resync_once() {
        let mut bridged = Bridged::new().await;
        // The pipe goes, as when the gateway restarts; nng dials again by itself.
        bridged.first.close();
        next_join(&bridged.joins);
        assert_eq!(bridged.heard().await, format!("data: {RESYNC_EVENT}\n\n"));
        bridged.publish_facts(FACTS);
        assert_eq!(
            bridged.heard().await,
            facts_frame(FACTS),
            "one resync per join"
        );
        bridged.stop();
    }

    #[tokio::test]
    async fn a_new_bridge_socket_after_an_error_tells_the_page_to_resync() {
        let mut bridged = Bridged::new().await;
        bridged.rebuild();
        // The new socket's first join is a re-join of the bridge's: its gap is announced too.
        assert_eq!(bridged.heard().await, format!("data: {RESYNC_EVENT}\n\n"));
        bridged.publish_facts(FACTS);
        assert_eq!(bridged.heard().await, facts_frame(FACTS));
        bridged.stop();
    }

    #[test]
    fn the_node_feeds_the_page_from_the_gateways_publisher() {
        // Playback's own events.sock carries no ACID event (#285): the gateway's publisher has both.
        let run =
            include_str!("../../../void-packages/srcpkgs/mdma-console/files/mdma-console/run");
        let command = run
            .split("exec chpst -u mdma ")
            .nth(1)
            .expect("the run script starts the console as mdma");
        let args: Vec<&str> = command
            .split_whitespace()
            .filter(|word| *word != "\\")
            .collect();
        assert_eq!(args.first(), Some(&"/usr/bin/mdma-console"));
        let parsed = Args::try_parse_from(&args).expect("the run script's arguments parse");
        assert_eq!(parsed.event_socket, GATEWAY_EVENTS);
        assert_eq!(GATEWAY_EVENTS, "tcp://127.0.0.1:5556");
    }
    use pretty_assertions::assert_eq;
    use source_protocol::{
        ConfigFieldState, ConfigKey, QueueState, QueueStatus, SourceConfig, SourceRequest,
        SourceResponse,
    };

    /// POST a multipart form with one text field to `/bandcamp/configure`.
    async fn post_configure_field(name: &str, value: &str) -> axum::response::Response {
        post_configure(crate::test_support::test_app(), &[(name, value)]).await
    }

    /// POST a multipart form of text fields to `/bandcamp/configure` on `app`.
    async fn post_configure(
        app: axum::Router,
        fields: &[(&str, &str)],
    ) -> axum::response::Response {
        let fields: Vec<(&str, &[u8])> = fields.iter().map(|(n, v)| (*n, v.as_bytes())).collect();
        crate::test_support::send_multipart(app, "POST", "/bandcamp/configure", &fields).await
    }

    const COOKIES: &str = r#"[{"name":"identity","value":"abc","domain":".bandcamp.com"}]"#;

    use crate::test_support::bandcamp_gateway;

    /// The `SetConfig` values the gateway was sent, keys as text.
    fn sent_values(gw: &crate::test_support::FakeGateway) -> Vec<Vec<String>> {
        gw.source_requests()
            .into_iter()
            .map(|(_, request)| match request {
                SourceRequest::SetConfig { values } => {
                    values.keys().map(|k| k.as_str().to_string()).collect()
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[tokio::test]
    async fn bandcamp_configure_sends_set_config_and_reports_saved() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let app = crate::test_support::test_app_with(gw.addr());
        let response =
            post_configure(app, &[("cookies", COOKIES), ("username", "johlyroger")]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(sent_values(&gw), vec![vec!["cookies", "username"]]);
    }

    #[tokio::test]
    async fn bandcamp_configure_sends_only_the_fields_given() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let app = crate::test_support::test_app_with(gw.addr());
        let response = post_configure(app, &[("cookies", ""), ("username", "johlyroger")]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(sent_values(&gw), vec![vec!["username"]]);
    }

    #[tokio::test]
    async fn bandcamp_configure_with_no_fields_is_refused_without_asking_the_source() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let app = crate::test_support::test_app_with(gw.addr());
        let response = post_configure(app, &[("username", "")]).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(gw.requests().is_empty());
    }

    /// The legacy route is the generic one: the file field is sent as the file the source's
    /// `ConfigPage` says it is, the username as text.
    #[tokio::test]
    async fn bandcamp_configure_sends_the_values_as_the_config_page_says() {
        let gw = bandcamp_gateway(SourceResponse::ConfigSaved);
        let app = crate::test_support::test_app_with(gw.addr());
        post_configure(app, &[("cookies", COOKIES), ("username", "johlyroger")]).await;
        match &gw.source_requests()[..] {
            [(name, SourceRequest::SetConfig { values })] => {
                assert_eq!(name.as_str(), "bandcamp");
                let get =
                    |key: &str| values[&source_protocol::ConfigKey::new(key).unwrap()].clone();
                assert_eq!(
                    get("cookies"),
                    source_protocol::ConfigValue::File(COOKIES.as_bytes().to_vec())
                );
                assert_eq!(
                    get("username"),
                    source_protocol::ConfigValue::Text("johlyroger".to_string())
                );
            }
            other => panic!("{other:?}"),
        }
    }

    /// The legacy sync, downloads, pause and resume are the generic routes, guarded the same.
    #[tokio::test]
    async fn the_legacy_purchase_routes_go_through_the_generic_handlers() {
        use crate::test_support::{body_json, send_json, test_app_with};
        let gw = bandcamp_gateway(SourceResponse::Paused);
        let res = send_json(test_app_with(gw.addr()), "POST", "/bandcamp/pause", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, serde_json::json!({"success": true}));
        assert_eq!(gw.describe_count(), 1);
        assert!(matches!(
            &gw.source_requests()[..],
            [(_, SourceRequest::PauseAll)]
        ));

        // No Bandcamp source: not installed, 404 as the generic route says.
        let none = crate::test_support::sources_gateway(vec![], |_| SourceResponse::Pong);
        let res = send_json(
            test_app_with(none.addr()),
            "GET",
            "/bandcamp/downloads",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(none.source_requests().is_empty());
    }

    #[tokio::test]
    async fn bandcamp_configure_maps_a_source_refusal_to_422_with_its_message() {
        let gw = bandcamp_gateway(SourceResponse::Error(
            source_protocol::SourceError::InvalidRequest {
                message: "nope".into(),
            },
        ));
        let app = crate::test_support::test_app_with(gw.addr());
        let response = post_configure(app, &[("username", "johlyroger")]).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert!(String::from_utf8(body.to_vec()).unwrap().contains("nope"));
    }

    /// ADR-038 §6.5.2: an upload over the cap is refused before anything else
    /// (the request never reaches the gateway, which is dead in this test).
    #[tokio::test]
    async fn bandcamp_configure_rejects_a_value_over_the_cap() {
        let over = "a".repeat(source_protocol::MAX_CONFIG_VALUE_BYTES + 1);
        for field in ["cookies", "username"] {
            let response = post_configure_field(field, &over).await;
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{field}");
        }
    }

    #[tokio::test]
    async fn bandcamp_configure_at_the_cap_gets_past_the_size_check() {
        let at_cap = "a".repeat(source_protocol::MAX_CONFIG_VALUE_BYTES);
        let response = post_configure_field("cookies", &at_cap).await;
        assert_ne!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// The cookie check is the Bandcamp service's (it needs `identity`): the console has none of
    /// its own, and the service's refusal is a 422 with its message.
    #[tokio::test]
    async fn bandcamp_configure_shows_the_services_refusal_of_cookies_without_identity() {
        let gw = bandcamp_gateway(SourceResponse::Error(
            source_protocol::SourceError::InvalidRequest {
                message: "cookies need identity: log in to bandcamp.com".into(),
            },
        ));
        let app = crate::test_support::test_app_with(gw.addr());
        let response = post_configure(app, &[("cookies", "[]")]).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = crate::test_support::body_text(response).await;
        assert!(body.contains("log in to bandcamp.com"), "{body}");
    }

    #[test]
    fn library_failures_are_classified_by_one_policy() {
        use library_ipc_client::{ClientError, ProtocolError};
        let protocol = |e: ProtocolError| api::library_failure_status(&ClientError::Protocol(e));
        assert_eq!(
            protocol(ProtocolError::PlaylistNotFound { name: "x".into() }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            protocol(ProtocolError::ambiguous_hash("ab", ["abc", "abd"])),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            protocol(ProtocolError::TrackNotFound { hash: "x".into() }),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            protocol(ProtocolError::HashNotCanonical {
                hash: "9f".into(),
                found: "9fb4105e".into()
            }),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            protocol(ProtocolError::LayerAbsent {
                layer: library_ipc_client::LayerName::Recordings
            }),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            protocol(ProtocolError::RecordingNotFound {
                id: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
            }),
            StatusCode::NOT_FOUND
        );
        // A refused service-fact write is input the library refused.
        assert_eq!(
            protocol(ProtocolError::ServiceFactsToOwnedLayer),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            protocol(ProtocolError::RecordingOutsideRecordings {
                layer: library_ipc_client::LayerName::Explore
            }),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        // A fact of a kind from a newer mdma is the node being older than the data: a
        // conflict like FactKindTooNew, never a 200.
        assert_eq!(
            protocol(ProtocolError::UnknownFactKind {
                kind: "FileTag".into()
            }),
            StatusCode::CONFLICT
        );
        // A malformed or oversize fact is client input the library refused: 422, not 502.
        assert_eq!(
            protocol(ProtocolError::InvalidFact {
                reason: "too large".into()
            }),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        // A merge refused for a fact kind from a newer mdma is a state conflict, never a 200.
        assert_eq!(
            protocol(ProtocolError::FactKindTooNew {
                hash: "sha256:abc".into(),
                kind: "FileTag".into()
            }),
            StatusCode::CONFLICT
        );
        assert_eq!(
            protocol(ProtocolError::InvalidRequest {
                message: "x".into()
            }),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            protocol(ProtocolError::Internal {
                message: "x".into()
            }),
            StatusCode::BAD_GATEWAY
        );
    }

    fn config_of(username: ConfigFieldState, cookies: ConfigFieldState) -> SourceConfig {
        SourceConfig {
            values: [
                (ConfigKey::new("username").unwrap(), username),
                (ConfigKey::new("cookies").unwrap(), cookies),
            ]
            .into(),
        }
    }

    fn source_with(config: SourceConfig) -> api::sources::QueueAndConfig {
        let missing = crate::test_support::bandcamp_description()
            .missing(&config)
            .into_iter()
            .map(|field| field.key.clone())
            .collect();
        api::sources::QueueAndConfig {
            queue: QueueStatus {
                active: 2,
                queued: 3,
                completed: 10,
                failed: 1,
                state: QueueState::Active,
            },
            config,
            missing,
        }
    }

    #[test]
    fn the_disconnected_view_knows_nothing_about_the_cookies() {
        let view = BandcampView::disconnected();
        assert!(!view.connected);
        assert!(!view.authenticated);
        assert_eq!(view.downloads_active, 0);
        assert_eq!(view.downloads_queued, 0);
        assert_eq!(view.downloads_completed, 0);
        assert_eq!(view.downloads_failed, 0);
        assert!(!view.paused);
        assert_eq!(view.configured_username, "");
        assert_eq!(view.cookies_valid, None);
        assert_eq!(
            serde_json::to_value(&view).unwrap()["cookies_valid"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn bandcamp_view_maps_the_queue_and_a_configured_source() {
        let config = config_of(
            ConfigFieldState::Text("johlyroger".into()),
            ConfigFieldState::Set,
        );
        let view = BandcampView::from_source(source_with(config));
        assert!(view.connected);
        assert!(view.authenticated);
        assert_eq!(view.downloads_active, 2);
        assert_eq!(view.downloads_queued, 3);
        assert_eq!(view.downloads_completed, 10);
        assert_eq!(view.downloads_failed, 1);
        assert!(!view.paused);
        assert_eq!(view.configured_username, "johlyroger");
        assert_eq!(view.cookies_valid, Some(true));
    }

    /// "Authenticated" is "nothing missing" on the config page: a source without cookies is
    /// connected but not authenticated, and still shows its username.
    #[test]
    fn bandcamp_view_is_not_authenticated_while_a_required_field_is_missing() {
        let config = config_of(
            ConfigFieldState::Text("johlyroger".into()),
            ConfigFieldState::Unset,
        );
        let view = BandcampView::from_source(source_with(config));
        assert!(view.connected);
        assert!(!view.authenticated);
        assert_eq!(view.configured_username, "johlyroger");
        assert_eq!(view.cookies_valid, Some(false));
    }

    /// The legacy status needs both Purchases and Config: a source with only Purchases is a 403
    /// naming `get_config`, and one that is not installed is a 404.
    #[tokio::test]
    async fn bandcamp_status_is_guarded_like_the_generic_routes() {
        use crate::test_support::{body_json, send_json, sources_gateway, test_app_with};
        let mut description = crate::test_support::bandcamp_description();
        description.capabilities = [source_protocol::Capability::Purchases].into();
        let gw = sources_gateway(vec![SourceEntry::Described(description)], |_| {
            SourceResponse::Pong
        });
        let res = send_json(test_app_with(gw.addr()), "GET", "/bandcamp/status", None).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(body_json(res).await["request"], "get_config");
        assert!(gw.source_requests().is_empty());

        let none = sources_gateway(vec![], |_| SourceResponse::Pong);
        let res = send_json(test_app_with(none.addr()), "GET", "/bandcamp/status", None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(none.source_requests().is_empty());
    }

    #[tokio::test]
    async fn bandcamp_status_keeps_its_json_shape_and_comes_from_the_source() {
        use crate::test_support::{body_json, send_json, test_app_with};
        let gw = crate::test_support::sources_gateway(
            vec![SourceEntry::Described(
                crate::test_support::bandcamp_description(),
            )],
            |request| match request {
                SourceRequest::GetQueueStatus => SourceResponse::QueueStatus(QueueStatus {
                    active: 1,
                    queued: 2,
                    completed: 3,
                    failed: 4,
                    state: QueueState::Paused,
                }),
                SourceRequest::GetConfig => SourceResponse::Config(config_of(
                    ConfigFieldState::Text("johlyroger".into()),
                    ConfigFieldState::Set,
                )),
                other => panic!("unexpected {other:?}"),
            },
        );
        let res = send_json(test_app_with(gw.addr()), "GET", "/bandcamp/status", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            serde_json::json!({
                "connected": true,
                "authenticated": true,
                "downloads_active": 1,
                "downloads_queued": 2,
                "downloads_completed": 3,
                "downloads_failed": 4,
                "paused": true,
                "configured_username": "johlyroger",
                "cookies_valid": true,
            })
        );
    }

    #[tokio::test]
    async fn bandcamp_status_without_a_gateway_is_not_connected() {
        use crate::test_support::{body_json, send_json, test_app};
        let res = send_json(test_app(), "GET", "/bandcamp/status", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["connected"], false);
        assert_eq!(body["cookies_valid"], serde_json::Value::Null);
    }

    /// Only an unreachable gateway is "not connected": a gateway that answers with a failure is
    /// that failure (502), as on the generic routes.
    #[tokio::test]
    async fn bandcamp_status_with_a_failing_gateway_is_not_a_disconnected_view() {
        use crate::test_support::{send_json, test_app_with, FakeGateway};
        let failing = FakeGateway::start(|_| gateway_client::GatewayResponse::Error {
            message: "boom".into(),
        });
        let res = send_json(
            test_app_with(failing.addr()),
            "GET",
            "/bandcamp/status",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    /// The Speakers switch: a device playback does not have is its refusal (409, its words), a
    /// playback service the gateway cannot reach is "not now" (503): only waiting helps that.
    #[tokio::test]
    async fn switching_speakers_is_409_for_a_refusal_and_503_for_an_unreachable_playback() {
        use crate::test_support::{
            body_json, playback_err, send_post_json, test_app_with, FakeGateway,
        };
        let refusing = FakeGateway::start(|_| playback_err("no such device: hdmi-1"));
        let res = send_post_json(
            test_app_with(refusing.addr()),
            "/player/audio-output",
            &serde_json::json!({"device_name": "hdmi-1"}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["error"], "no such device: hdmi-1");

        let down = FakeGateway::start(|_| {
            gateway_client::GatewayResponse::service_unreachable("playback", "send failed: Closed")
        });
        let res = send_post_json(
            test_app_with(down.addr()),
            "/player/audio-output",
            &serde_json::json!({"device_name": "hdmi-1"}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(res).await["error"],
            "playback service unreachable: send failed: Closed"
        );
    }

    fn name(n: &str) -> crate::types::PackageName {
        crate::types::PackageName::new(n).unwrap()
    }

    #[test]
    fn package_view_without_update() {
        let pkg = InstalledPackage {
            name: name("mdma-console"),
            version: "0.1.0".to_string(),
            optional: false,
        };
        let view = PackageView::from_installed(&pkg, &[]);
        assert_eq!(view.name, "mdma-console");
        assert_eq!(view.version, "0.1.0");
        assert!(view.update_version.is_none());
        assert!(!view.optional);
    }

    #[test]
    fn package_view_carries_optional() {
        let pkg = InstalledPackage {
            name: name("mdma-usb"),
            version: "0.1.0".to_string(),
            optional: true,
        };
        let view = PackageView::from_installed(&pkg, &[]);
        assert_eq!(serde_json::to_value(&view).unwrap()["optional"], true);
    }

    #[test]
    fn package_view_with_update() {
        let pkg = InstalledPackage {
            name: name("mdma-console"),
            version: "0.1.0".to_string(),
            optional: false,
        };
        let updates = vec![AvailableUpdate {
            name: name("mdma-console"),
            current_version: "0.1.0".to_string(),
            new_version: "0.2.0".to_string(),
        }];
        let view = PackageView::from_installed(&pkg, &updates);
        assert_eq!(view.update_version, Some("0.2.0".to_string()));
    }

    #[test]
    fn package_view_an_update_to_the_installed_version_is_no_update() {
        let pkg = InstalledPackage {
            name: name("mdma-console"),
            version: "0.2.0".to_string(),
            optional: false,
        };
        let updates = vec![AvailableUpdate {
            name: name("mdma-console"),
            current_version: "0.1.0".to_string(),
            new_version: "0.2.0".to_string(),
        }];
        let view = PackageView::from_installed(&pkg, &updates);
        assert_eq!(view.update_version, None);
    }

    // ── Export helpers ────────────────────────────────────────────────────────

    #[test]
    fn export_format_defaults_to_original() {
        let default = ExportFormatParam::default();
        assert_eq!(default, ExportFormatParam::Original);
    }

    #[test]
    fn export_format_extensions() {
        assert_eq!(ExportFormatParam::Aiff.extension(), Some("aiff"));
        assert_eq!(ExportFormatParam::Wav.extension(), Some("wav"));
        // Original has no fixed extension
        assert_eq!(ExportFormatParam::Original.extension(), None);
    }

    #[test]
    fn export_format_content_types() {
        assert_eq!(ExportFormatParam::Aiff.content_type(), Some("audio/aiff"));
        assert_eq!(ExportFormatParam::Wav.content_type(), Some("audio/wav"));
        // Original defers content type to the blob
        assert_eq!(ExportFormatParam::Original.content_type(), None);
    }

    #[test]
    fn export_format_original_is_passthrough() {
        // Original must always take the direct-serve path (is_passthrough returns true)
        assert!(ExportFormatParam::Original.is_passthrough());
        assert!(!ExportFormatParam::Aiff.is_passthrough());
        assert!(!ExportFormatParam::Wav.is_passthrough());
    }

    #[test]
    fn export_filename_with_artist_and_title() {
        let name = export_filename(Some("DJ Artist"), Some("Track Title"), "aiff");
        assert_eq!(name, "DJ Artist - Track Title.aiff");
    }

    #[test]
    fn export_filename_with_missing_artist() {
        let name = export_filename(None, Some("Track Title"), "wav");
        assert_eq!(name, "Unknown Artist - Track Title.wav");
    }

    #[test]
    fn export_filename_with_missing_title() {
        let name = export_filename(Some("DJ Artist"), None, "flac");
        assert_eq!(name, "DJ Artist - Unknown Title.flac");
    }

    #[test]
    fn export_filename_sanitizes_unsafe_chars() {
        let name = export_filename(Some("Artist/Name"), Some("Track: The \"Remix\""), "aiff");
        assert_eq!(name, "Artist_Name - Track_ The _Remix_.aiff");
    }

    #[test]
    fn blob_extension_detects_flac() {
        assert_eq!(blob_extension("blobs/ab/abc123.flac"), Some("flac"));
    }

    #[test]
    fn blob_extension_detects_mp3() {
        assert_eq!(blob_extension("blobs/ab/abc123.mp3"), Some("mp3"));
    }

    #[test]
    fn blob_extension_missing() {
        assert_eq!(blob_extension("blobs/ab/noext"), None);
    }

    // ── Cover art content type ─────────────────────────────────────────────

    #[test]
    fn cover_art_content_type_jpeg() {
        assert_eq!(cover_art_content_type("cover-art/abc.jpg"), "image/jpeg");
        assert_eq!(cover_art_content_type("cover-art/abc.jpeg"), "image/jpeg");
    }

    #[test]
    fn cover_art_content_type_png() {
        assert_eq!(cover_art_content_type("cover-art/abc.png"), "image/png");
    }

    #[test]
    fn cover_art_content_type_webp() {
        assert_eq!(cover_art_content_type("cover-art/abc.webp"), "image/webp");
    }

    #[test]
    fn cover_art_content_type_unknown_defaults_to_octet_stream() {
        assert_eq!(
            cover_art_content_type("cover-art/abc.bmp"),
            "application/octet-stream"
        );
        assert_eq!(
            cover_art_content_type("cover-art/noext"),
            "application/octet-stream"
        );
    }

    #[test]
    fn cover_art_content_type_case_insensitive() {
        assert_eq!(cover_art_content_type("cover-art/abc.JPG"), "image/jpeg");
        assert_eq!(cover_art_content_type("cover-art/abc.PNG"), "image/png");
    }

    fn src(rate: Option<u32>, depth: Option<u8>, plain_pcm: bool) -> ExportSource {
        ExportSource {
            audio: audio_transcoder::SourceAudio {
                sample_rate: rate,
                bit_depth: depth,
                ..Default::default()
            },
            plain_pcm,
        }
    }

    /// `describe_source` records the blob's extension in the description; so does this.
    fn plan(fmt: &ExportFormatParam, ext: &str, source: &ExportSource) -> ExportPlan {
        let described = ExportSource {
            audio: audio_transcoder::SourceAudio {
                ext: ext.to_string(),
                ..source.audio.clone()
            },
            plain_pcm: source.plain_pcm,
        };
        export_plan(fmt, ext, Some(&described))
    }

    #[test]
    fn canonical_ext_maps_aif_to_aiff_only() {
        use audio_transcoder::canonical_ext;
        assert_eq!(canonical_ext("aif"), "aiff");
        assert_eq!(canonical_ext("aiff"), "aiff");
        assert_eq!(canonical_ext("flac"), "flac");
    }

    #[test]
    fn original_always_passes_an_aiff_blob_through() {
        // ADR-037: whatever the AIFF blob is, `original` serves it as it is.
        // `original` reads nothing from the file, so it has no description
        for ext in ["aiff", "aif"] {
            let plan = export_plan(&ExportFormatParam::Original, ext, None);
            assert!(plan.serve_directly);
            assert_eq!(plan.content_type, "audio/aiff");
            assert_eq!(plan.ext, ext);
        }
    }

    #[test]
    fn plain_aiff_within_the_limits_is_served_for_format_aiff() {
        for ext in ["aiff", "aif"] {
            for (rate, depth) in [(44_100, 16), (48_000, 24), (44_100, 24)] {
                let source = src(Some(rate), Some(depth), true);
                let plan = plan(&ExportFormatParam::Aiff, ext, &source);
                assert!(plan.serve_directly, "{ext} {rate} {depth}");
                // named .aiff even for an .aif blob
                assert_eq!(plan.ext, "aiff");
                assert_eq!(plan.content_type, "audio/aiff");
            }
        }
    }

    #[test]
    fn blobs_outside_the_export_rules_are_transcoded_for_the_pcm_formats() {
        let cases = [
            (
                "AIFF-C or codec",
                "aiff",
                src(Some(44_100), Some(16), false),
            ),
            ("above 48 kHz", "aiff", src(Some(96_000), Some(24), true)),
            ("32-bit", "aiff", src(Some(44_100), Some(32), true)),
            ("20-bit", "aiff", src(Some(44_100), Some(20), true)),
            ("8-bit", "aiff", src(Some(44_100), Some(8), true)),
            ("unknown properties", "aiff", src(None, None, true)),
            ("flac blob", "flac", src(Some(44_100), Some(16), true)),
        ];
        for (what, ext, source) in cases {
            assert!(
                !plan(&ExportFormatParam::Aiff, ext, &source).serve_directly,
                "{what}"
            );
        }
    }

    #[test]
    fn wav_follows_the_same_rule_as_aiff() {
        let wav = |source: &ExportSource| plan(&ExportFormatParam::Wav, "wav", source);
        assert!(wav(&src(Some(44_100), Some(16), true)).serve_directly);
        assert!(wav(&src(Some(48_000), Some(24), true)).serve_directly);
        assert!(!wav(&src(Some(96_000), Some(24), true)).serve_directly);
        assert!(!wav(&src(Some(44_100), Some(32), true)).serve_directly);
        assert!(!wav(&src(None, None, true)).serve_directly);
        assert!(!wav(&src(Some(44_100), Some(16), false)).serve_directly);
    }

    #[test]
    fn a_blob_of_another_format_is_transcoded_to_wav() {
        let aiff = src(Some(44_100), Some(16), true);
        let p = plan(&ExportFormatParam::Wav, "aiff", &aiff);
        assert!(!p.serve_directly);
        assert_eq!(
            (p.ext.as_str(), p.content_type.as_str()),
            ("wav", "audio/wav")
        );
    }

    #[test]
    fn aif_source_treated_as_aiff_for_passthrough() {
        let source_ext = blob_extension("blobs/ab/track.aif").unwrap().to_lowercase();
        let fmt = ExportFormatParam::Aiff;
        assert!(
            Some(source_ext.as_str()) == fmt.extension()
                || (source_ext == "aif" && fmt.extension() == Some("aiff"))
        );
    }
}

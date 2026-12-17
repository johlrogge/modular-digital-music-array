//! Shared helpers for handler tests: the real `app()` on an `AppState`, optionally wired to a
//! fake gateway that answers from a script and records everything it was asked.

use crate::AppState;
use axum::{body::Body, http::Request, response::Response, Router};
use gateway_client::{
    Command, GatewayRequest, GatewayResponse, SourceEntry, SourceName, SourceRequest,
    SourceResponse,
};
use nng::options::{Options, RecvTimeout};
use source_protocol::{
    Capability, ConfigField, ConfigFieldKind, ConfigKey, ConfigPage, LayerName, SourceDescription,
    DESCRIBE_PROTO,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tower::ServiceExt;

const DEAD_GATEWAY: &str = "ipc:///nonexistent/gateway.sock";

/// The whole application with a dead gateway. Fine for routes that never call it.
pub fn test_app() -> Router {
    test_app_with(DEAD_GATEWAY)
}

/// The app state with its gateway client pointed at `gateway_addr`.
pub fn test_state(gateway_addr: &str) -> Arc<AppState> {
    test_state_in(gateway_addr, std::path::PathBuf::from("/nonexistent"))
}

/// As [`test_state`], with the music library at `music_root`.
pub fn test_state_in(gateway_addr: &str, music_root: std::path::PathBuf) -> Arc<AppState> {
    test_state_full(
        gateway_addr,
        music_root,
        std::path::PathBuf::from("/nonexistent/extensions"),
    )
}

/// As [`test_state`], with the console extensions in `extensions_dir`.
pub fn test_state_extensions(
    gateway_addr: &str,
    extensions_dir: &std::path::Path,
) -> Arc<AppState> {
    test_state_full(
        gateway_addr,
        std::path::PathBuf::from("/nonexistent"),
        extensions_dir.to_path_buf(),
    )
}

/// The whole application with its gateway at `gateway_addr` and the console extensions in
/// `extensions_dir`.
pub fn test_app_extensions(gateway_addr: &str, extensions_dir: &std::path::Path) -> Router {
    crate::app(test_state_extensions(gateway_addr, extensions_dir))
}

/// A source `name` that describes itself with exactly `capabilities`.
pub fn described_with(name: &str, capabilities: &[Capability]) -> SourceEntry {
    let mut description = bandcamp_description();
    description.name = source_name(name);
    description.capabilities = capabilities.iter().copied().collect();
    SourceEntry::Described(description)
}

fn test_state_full(
    gateway_addr: &str,
    music_root: std::path::PathBuf,
    extensions_dir: std::path::PathBuf,
) -> Arc<AppState> {
    let (tx, _) = tokio::sync::broadcast::channel(4);
    let mut state = AppState::new(
        "ipc:///nonexistent/library.sock".into(),
        gateway_addr.into(),
        SourceName::new("bandcamp").unwrap(),
        tx,
        music_root,
        extensions_dir,
    );
    state.sources =
        crate::api::sources::SourcesCache::with_miss_refresh_after(TEST_MISS_REFRESH_AFTER);
    Arc::new(state)
}

/// The window after which a cached answer is asked again for a missing source, in tests: short,
/// so a test can wait it out, long enough for a few requests to fit in it.
pub const TEST_MISS_REFRESH_AFTER: Duration = Duration::from_millis(100);

/// The whole application with its gateway client pointed at `gateway_addr`.
pub fn test_app_with(gateway_addr: &str) -> Router {
    crate::app(test_state(gateway_addr))
}

/// The whole application with a dead gateway and the music library at `music_root`.
pub fn test_app_in(music_root: &std::path::Path) -> Router {
    crate::app(test_state_in(DEAD_GATEWAY, music_root.to_path_buf()))
}

/// PUT `body` to `path` on `app`.
pub async fn send_put_bytes(app: Router, path: &str, body: Vec<u8>) -> Response {
    let request = Request::builder()
        .method("PUT")
        .uri(path)
        .body(Body::from(body))
        .unwrap();
    app.oneshot(request).await.unwrap()
}

/// GET `path` on `app`, optionally asking for an encoding (e.g. "gzip").
pub async fn send_get(app: Router, path: &str, accept_encoding: Option<&str>) -> Response {
    let mut req = Request::get(path);
    if let Some(enc) = accept_encoding {
        req = req.header("accept-encoding", enc);
    }
    app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
}

/// Send `method` to `path` on `app`, with `json` as the body when given.
pub async fn send_json(
    app: Router,
    method: &str,
    path: &str,
    json: Option<&serde_json::Value>,
) -> Response {
    let req = Request::builder().method(method).uri(path);
    let req = match json {
        Some(json) => req
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(json).unwrap())),
        None => req.body(Body::empty()),
    };
    app.oneshot(req.unwrap()).await.unwrap()
}

/// POST a JSON body to `path` on `app`.
pub async fn send_post_json(app: Router, path: &str, json: &serde_json::Value) -> Response {
    send_json(app, "POST", path, Some(json)).await
}

/// Parsed JSON body of a response.
pub async fn body_json(res: Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Body of a response as text.
pub async fn body_text(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// A successful playback answer carrying `data`.
pub fn playback_ok(data: Option<media_protocol::ResponseData>) -> GatewayResponse {
    GatewayResponse::Playback {
        response: gateway_client::Response::Ok { data },
    }
}

/// A playback service error.
pub fn playback_err(message: &str) -> GatewayResponse {
    GatewayResponse::Playback {
        response: gateway_client::Response::Err {
            message: message.to_string(),
        },
    }
}

/// A library answer.
pub fn library_ok(response: gateway_client::LibraryResponse) -> GatewayResponse {
    GatewayResponse::Library { response }
}

/// A track with `hash` and nothing else set.
pub fn bare_track(hash: &str) -> library_ipc_client::TrackInfo {
    library_ipc_client::TrackInfo::new(media_protocol::ContentHash::new(hash))
}

/// A library answer to `GetTrack`: a track whose full hash is `full`.
pub fn track_ok(full: &str) -> GatewayResponse {
    library_ok(gateway_client::LibraryResponse::Track(Box::new(
        bare_track(full),
    )))
}

/// A library answer to `GetTrack` for a hash it does not know.
pub fn track_not_found(hash: &str) -> GatewayResponse {
    library_ok(gateway_client::LibraryResponse::Error(
        library_ipc_client::ProtocolError::TrackNotFound {
            hash: hash.to_string(),
        },
    ))
}

/// PUT/POST a multipart form of `fields` (name, bytes) to `path` on `app`.
pub async fn send_multipart(
    app: Router,
    method: &str,
    path: &str,
    fields: &[(&str, &[u8])],
) -> Response {
    let boundary = "XBOUNDARYX";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(value);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    app.oneshot(request).await.unwrap()
}

pub fn source_name(name: &str) -> SourceName {
    SourceName::new(name).unwrap()
}

fn config_field(key: &str, kind: ConfigFieldKind) -> ConfigField {
    ConfigField {
        key: ConfigKey::new(key).unwrap(),
        label: key.to_string(),
        kind,
        required: true,
    }
}

/// What the Bandcamp source describes itself as: every capability it has, and a config page of
/// a text `username` and a `cookies` file.
pub fn bandcamp_description() -> SourceDescription {
    SourceDescription {
        name: source_name("bandcamp"),
        version: "1".to_string(),
        proto: DESCRIBE_PROTO,
        capabilities: [
            Capability::Purchases,
            Capability::PlaylistImport,
            Capability::PlaylistSync,
            Capability::Config,
        ]
        .into(),
        writes: [LayerName::Library].into(),
        config: Some(ConfigPage {
            title: "Bandcamp".to_string(),
            fields: vec![
                config_field("username", ConfigFieldKind::Text),
                config_field("cookies", ConfigFieldKind::File),
            ],
        }),
    }
}

/// A gateway that describes `entries` and answers each source request with `answer`'s reply, as
/// the real one does: a source that is in no entry is not installed.
pub fn sources_gateway<F>(entries: Vec<SourceEntry>, mut answer: F) -> FakeGateway
where
    F: FnMut(&SourceRequest) -> SourceResponse + Send + 'static,
{
    FakeGateway::start(move |req| match req {
        GatewayRequest::DescribeSources => GatewayResponse::source_entries(entries.clone()),
        GatewayRequest::Source { name, request, .. } => {
            if entries.iter().any(|e| e.name() == name) {
                let request = serde_json::from_value(request.clone())
                    .expect("the console sends a request the fake source can read");
                GatewayResponse::source(name.clone(), &answer(&request))
            } else {
                GatewayResponse::SourceNotInstalled { name: name.clone() }
            }
        }
        other => GatewayResponse::Error {
            message: format!("unexpected {other:?}"),
        },
    })
}

/// A gateway with the Bandcamp source, which answers every request with `answer`.
pub fn bandcamp_gateway(answer: SourceResponse) -> FakeGateway {
    sources_gateway(
        vec![SourceEntry::Described(bandcamp_description())],
        move |_| answer.clone(),
    )
}

/// Short form of a playback command for asserting on recorded traffic: `now`, `list`,
/// `next <hash>`, `append <hash>`, `insert_next <hash>,<hash>`, `insert_last <hash>,<hash>`, `play`, `replace <hash>,<hash>`, `play_now <hash>,<hash>` (keeping Up next) or `play_now_replace <hash>,<hash>`; anything else as `{:?}`.
pub fn describe(command: &Command) -> String {
    match command {
        Command::NowPlaying => "now".into(),
        Command::QueueList => "list".into(),
        Command::PlayQueue => "play".into(),
        Command::QueueNext { hash, .. } => format!("next {}", hash.as_str()),
        Command::QueueAppend { hash, .. } => format!("append {}", hash.as_str()),
        Command::QueueInsert { at, entries } => format!(
            "{} {}",
            match at {
                media_protocol::QueuePlace::Next { .. } => "insert_next",
                media_protocol::QueuePlace::Last => "insert_last",
            },
            entries
                .iter()
                .map(|(h, _)| h.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ),
        Command::QueueReplace { entries } => format!(
            "replace {}",
            entries
                .iter()
                .map(|(h, _)| h.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ),
        Command::QueueNow {
            entries, up_next, ..
        } => format!(
            "{} {}",
            match up_next {
                media_protocol::UpNext::Keep => "play_now",
                media_protocol::UpNext::Replace => "play_now_replace",
            },
            entries
                .iter()
                .map(|(h, _)| h.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => format!("{other:?}"),
    }
}

/// `describe` of every playback command a fake gateway received.
pub fn described(gw: &FakeGateway) -> Vec<String> {
    gw.commands().iter().map(describe).collect()
}

pub async fn get_with_encoding(path: &str, accept_encoding: Option<&str>) -> Response {
    send_get(test_app(), path, accept_encoding).await
}

pub async fn get(path: &str) -> Response {
    get_with_encoding(path, None).await
}

/// A gateway on a temporary IPC socket. Answers every request with the script's response and
/// records the request. Stops and removes its socket when dropped.
pub struct FakeGateway {
    addr: String,
    recorded: Arc<Mutex<Vec<GatewayRequest>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl FakeGateway {
    /// Bind the socket and start answering. The socket is listening when this returns.
    pub fn start<F>(script: F) -> Self
    where
        F: FnMut(&GatewayRequest) -> GatewayResponse + Send + 'static,
    {
        Self::start_unreadable_when(|_| false, script)
    }

    /// As [`start`](Self::start), but a request `unreadable` accepts is answered with bytes that
    /// are not a gateway response at all: what a client sees as a transport failure.
    pub fn start_unreadable_when<U, F>(mut unreadable: U, mut script: F) -> Self
    where
        U: FnMut(&GatewayRequest) -> bool + Send + 'static,
        F: FnMut(&GatewayRequest) -> GatewayResponse + Send + 'static,
    {
        let dir = nng_transport::test_support::socket_dir("console");
        let addr = format!("ipc://{}/gw.sock", dir.path().display());
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket
            .set_opt::<RecvTimeout>(Some(Duration::from_millis(50)))
            .unwrap();
        socket.listen(&addr).unwrap();

        let recorded = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let recorded = Arc::clone(&recorded);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let msg = match socket.recv() {
                        Ok(m) => m,
                        Err(_) => continue, // timed out: check the stop flag
                    };
                    let bytes = match serde_json::from_slice::<GatewayRequest>(&msg) {
                        Ok(req) if unreadable(&req) => {
                            recorded.lock().unwrap().push(req);
                            b"not a response".to_vec()
                        }
                        Ok(req) => {
                            let response = script(&req);
                            recorded.lock().unwrap().push(req);
                            serde_json::to_vec(&response).unwrap()
                        }
                        Err(e) => serde_json::to_vec(&GatewayResponse::invalid_request(e)).unwrap(),
                    };
                    let _ = socket.send(nng::Message::from(&bytes[..]));
                }
            })
        };
        Self {
            addr,
            recorded,
            stop,
            thread: Some(thread),
            _dir: dir,
        }
    }

    /// Address to give `test_app_with`.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Every request received so far, in order.
    pub fn requests(&self) -> Vec<GatewayRequest> {
        self.recorded.lock().unwrap().clone()
    }

    /// The requests to sources received so far, in order (not the `DescribeSources` that guard
    /// them).
    pub fn source_requests(&self) -> Vec<(SourceName, SourceRequest)> {
        self.requests()
            .into_iter()
            .filter_map(|r| match r {
                GatewayRequest::Source { name, request, .. } => Some((
                    name,
                    serde_json::from_value(request)
                        .expect("the console sends a request the fake source can read"),
                )),
                _ => None,
            })
            .collect()
    }

    /// How many times the gateway was asked to describe the sources.
    pub fn describe_count(&self) -> usize {
        self.requests()
            .iter()
            .filter(|r| matches!(r, GatewayRequest::DescribeSources))
            .count()
    }

    /// The playback commands received so far, in order.
    pub fn commands(&self) -> Vec<Command> {
        self.requests()
            .into_iter()
            .filter_map(|r| match r {
                GatewayRequest::Playback { request } => Some(request),
                _ => None,
            })
            .collect()
    }
}

impl Drop for FakeGateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use gateway_client::Response as PlaybackResponse;

    #[tokio::test]
    async fn fake_gateway_answers_from_script_and_records_commands() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::GetAudioOutput,
            } => GatewayResponse::Playback {
                response: PlaybackResponse::Ok { data: None },
            },
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });

        let res = send_get(test_app_with(gw.addr()), "/player/audio-output", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);

        let commands = gw.commands();
        assert_eq!(commands.len(), 1);
        assert!(matches!(commands[0], Command::GetAudioOutput));
    }
}

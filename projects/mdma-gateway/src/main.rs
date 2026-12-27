use acid_protocol::{AcidRequest, AcidResponse};
use admin_ipc_protocol::{AdminRequest, AdminResponse};
use clap::Parser;
use color_eyre::Result;
use gateway_protocol::{
    GatewayRequest, GatewayResponse, NodeIdentity, RawSourceEntry, ReplyBudget, SourceName,
    UndescribedCause, IDENTITY_PROTO, MAX_SOURCE_REPLY,
};
use nng::options::Options;
use nng_transport::{BlockingContext, ExchangeError, ReqSlot};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
// Polylith: explicitly names the `service` base crate selected for this binary.
// In Rust 2018+ the `service::` path prefix already works without this statement,
// but the bare `use` makes the polylith base selection visible at a glance and
// is the project convention for documenting which base backs this project.
#[allow(clippy::single_component_path_imports)]
use service;
use source_protocol::{SourceError, SourceRequest};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "MDMA Gateway - Single API gateway for all services"
)]
struct Args {
    /// TCP listen address
    #[arg(long, default_value = "tcp://0.0.0.0:5555")]
    listen: String,

    /// Library service IPC socket
    #[arg(long, default_value = "ipc:///run/mdma/library.sock")]
    library_socket: String,

    /// Playback service IPC socket
    #[arg(long, default_value = "ipc:///run/mdma/playback.sock")]
    playback_socket: String,

    /// ACID service IPC socket
    #[arg(long, default_value = "ipc:///run/mdma/acid.sock")]
    acid_socket: String,

    /// Admin service IPC socket
    #[arg(long, default_value = "ipc:///run/mdma/admin.sock")]
    admin_socket: String,

    /// Directory containing source service sockets
    #[arg(long, default_value = "/run/mdma/sources")]
    sources_dir: PathBuf,

    /// TCP listen address for event publishing (Pub0)
    #[arg(long, default_value = "tcp://0.0.0.0:5556")]
    event_listen: String,

    /// Local event source to subscribe to (Sub0)
    #[arg(long, default_value = "ipc:///run/mdma/events.sock")]
    event_source: String,

    /// ACID event source to subscribe to (Sub0)
    #[arg(long, default_value = "ipc:///run/mdma/acid-events.sock")]
    acid_event_source: String,

    /// Node id reported to clients (the hostname set at provisioning)
    #[arg(long, env = "MDMA_NODE_ID")]
    node_id: Option<String>,

    /// Node name reported to clients
    #[arg(long, env = "MDMA_NODE_NAME")]
    node_name: Option<String>,
}

/// Build the identity answered to `GatewayRequest::Identify`.
/// Missing (or empty) id/name stay `None`: "not configured".
fn build_identity(node_id: Option<&str>, node_name: Option<&str>) -> NodeIdentity {
    let non_empty = |s: &str| (!s.is_empty()).then(|| s.to_string());
    NodeIdentity {
        id: node_id.and_then(non_empty),
        name: node_name.and_then(non_empty),
        version: env!("CARGO_PKG_VERSION").to_string(),
        proto: IDENTITY_PROTO,
    }
}

/// How long a request to a backend may wait to be sent: that is, to find a
/// connection. Shorter than the clients' 5s request timeout, so the gateway can
/// replace a dead socket and retry once before a client gives up.
const BACKEND_SEND_TIMEOUT: Duration = Duration::from_secs(1);

/// How long a reply to a client may wait to be sent, so a client that never
/// accepts its reply cannot hold a worker.
const FRONTEND_SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// How long `ListSources` (a ping) and `DescribeSources` wait for a source to
/// answer. Short, so a hung source cannot stall the answer for its full 60s
/// request timeout.
///
/// Budget: the worst case is a send that fails (up to `BACKEND_SEND_TIMEOUT`),
/// then the one retry on a fresh socket: its send wait plus this reply wait. That
/// is 1s + 1s + 2s = 4s, under the clients' 5s request timeout (see
/// `probe_fits_the_client_timeout`).
const SOURCE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Stack size of a worker thread: they only parse JSON and block on NNG.
const WORKER_STACK_SIZE: usize = 256 * 1024;

/// How long the gateway waits for a reply from the library, playback, ACID and admin.
const SERVICE_RECV_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the gateway waits for a reply from a source when the client states no
/// budget; sources do slow work (downloads, scans) and the CLI allows them 60s. A
/// client that states one (`reply_within_ms`) is waited for up to `MAX_SOURCE_REPLY`.
const SOURCE_RECV_TIMEOUT: Duration = Duration::from_secs(60);

/// How many requests the gateway serves at the same time.
///
/// Each slot is one Rep0 context on the frontend plus one thread that blocks while
/// its request is in flight. A slow source call (60s by default, up to
/// `MAX_SOURCE_REPLY` when the client asks) occupies one slot, so the limit is how
/// many such calls can overlap before further clients queue inside NNG. A node has
/// a handful of clients (TUI, CLI, web console, sync jobs), so 16 leaves ample
/// headroom while bounding threads and contexts on the Pi.
const MAX_CONCURRENT_REQUESTS: usize = 16;

/// The connection to one backend service: a [`ReqSlot`] with the gateway's
/// timeouts. `main` warms the core slots at startup.
struct BackendSlot(ReqSlot);

impl std::ops::Deref for BackendSlot {
    type Target = ReqSlot;

    fn deref(&self) -> &ReqSlot {
        &self.0
    }
}

impl BackendSlot {
    fn new(address: &str, send_timeout: Duration, recv_timeout: Duration) -> Self {
        Self(ReqSlot::new(address, send_timeout, recv_timeout))
    }

    /// A slot for a core service, with the standard timeouts.
    fn service(address: &str) -> Self {
        Self::new(address, BACKEND_SEND_TIMEOUT, SERVICE_RECV_TIMEOUT)
    }

    /// A slot for a source, which may take long to answer.
    fn source(address: &str) -> Self {
        Self::new(address, BACKEND_SEND_TIMEOUT, SOURCE_RECV_TIMEOUT)
    }
}

/// How long the gateway waits for a source's reply: what the client `requested`,
/// or `default` when it stated nothing, never more than `cap`.
fn source_reply_budget(
    requested: Option<ReplyBudget>,
    default: Duration,
    cap: Duration,
) -> Duration {
    requested.map_or(default, ReplyBudget::duration).min(cap)
}

/// Serialize a request, forward it through `slot` (waiting `recv_timeout` for the
/// reply), and wrap the typed response with `wrap`. A failure becomes the error
/// envelope for the client. The one forwarding path for every backend.
fn forward_via<Req, Resp>(
    slot: &BackendSlot,
    request: &Req,
    service_name: &str,
    recv_timeout: Duration,
    wrap: impl FnOnce(Resp) -> GatewayResponse,
) -> GatewayResponse
where
    Req: Serialize,
    Resp: DeserializeOwned,
{
    let request_bytes = serde_json::to_vec(request)
        .expect("request serialization must not fail for well-formed protocol types");

    let resp_bytes = match slot.exchange_within(&request_bytes, recv_timeout) {
        Ok(reply) => reply,
        Err(e) => return GatewayResponse::service_unreachable(service_name, e),
    };

    match serde_json::from_slice(resp_bytes.as_slice()) {
        Ok(response) => wrap(response),
        Err(e) => GatewayResponse::Error {
            message: format!("{} response parse error: {}", service_name, e),
        },
    }
}

/// Connections to source services, made on demand and shared by all workers.
type SourceCache = Mutex<HashMap<String, Arc<BackendSlot>>>;

/// Where to dial a source. Discovery (which sources exist) is the sources
/// directory; addressing (where one is dialled) is this function, so a test can
/// serve its sources in memory (ADR-056).
type SourceAddress = Box<dyn Fn(&SourceName) -> String + Send + Sync>;

/// The socket file of a source in the sources directory. A `SourceName` cannot
/// name a path outside it.
fn source_socket_path(sources_dir: &Path, name: &SourceName) -> PathBuf {
    sources_dir.join(format!("{}.sock", name))
}

/// Production addressing: the source's socket in the sources directory.
fn ipc_source_address(sources_dir: PathBuf) -> SourceAddress {
    Box::new(move |name| format!("ipc://{}", source_socket_path(&sources_dir, name).display()))
}

/// Get or create the connection slot of a source service. `None`: no socket, so
/// the source is not installed (or has stopped).
fn get_or_connect_source(
    sources_dir: &Path,
    source_address: &SourceAddress,
    name: &SourceName,
    cache: &SourceCache,
) -> Option<Arc<BackendSlot>> {
    // The lock is held only for the lookup/insert, never while talking to a source.
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());

    // A source whose socket file is gone has stopped: evict its slot.
    if !source_socket_path(sources_dir, name).exists() {
        cache.remove(name.as_str());
        return None;
    }

    if let Some(slot) = cache.get(name.as_str()) {
        return Some(Arc::clone(slot));
    }

    let slot = Arc::new(BackendSlot::source(&source_address(name)));
    cache.insert(name.to_string(), Arc::clone(&slot));
    Some(slot)
}

/// Scan the sources directory for available source sockets, by name. A socket
/// file whose name is not a valid source name is not a source.
fn list_sources(sources_dir: &Path) -> Vec<SourceName> {
    let entries = match std::fs::read_dir(sources_dir) {
        Ok(entries) => entries,
        Err(_) => return vec![],
    };

    let mut names: Vec<SourceName> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            if path.extension()?.to_str()? == "sock" {
                SourceName::new(path.file_stem()?.to_str()?).ok()
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

/// How asking one source one question ended.
#[derive(Debug, PartialEq, Eq)]
enum Probe {
    /// The socket is gone: not installed, or it stopped meanwhile.
    NotInstalled,
    /// The source answered with these bytes.
    Reply(Vec<u8>),
    /// It did not answer within the probe timeout.
    TimedOut,
    /// The request could not be delivered, or the connection broke.
    Unreachable(String),
}

/// Run `f` for each name on its own thread, all at once. `None`: the thread could
/// not be started or panicked, so there is no answer for that name.
fn fan_out<T: Send>(names: &[SourceName], f: impl Fn(&SourceName) -> T + Sync) -> Vec<Option<T>> {
    std::thread::scope(|scope| {
        let f = &f;
        let started: Vec<_> = names
            .iter()
            .map(|name| {
                std::thread::Builder::new()
                    .stack_size(WORKER_STACK_SIZE)
                    .spawn_scoped(scope, move || f(name))
                    .ok()
            })
            .collect();
        started
            .into_iter()
            .map(|thread| thread.and_then(|thread| thread.join().ok()))
            .collect()
    })
}

/// A source's entry for a probe of `Describe`. `None` for a source whose socket
/// vanished since the scan: it is gone, not unavailable.
fn entry_from_probe(name: &SourceName, probe: Probe) -> Option<RawSourceEntry> {
    let undescribed = |cause| RawSourceEntry::undescribed(name.clone(), cause);
    match probe {
        Probe::NotInstalled => None,
        Probe::Reply(reply) => Some(entry_from_describe_reply(name, &reply)),
        Probe::TimedOut => Some(undescribed(UndescribedCause::TimedOut)),
        Probe::Unreachable(message) => Some(undescribed(UndescribedCause::Unreachable { message })),
    }
}

/// What the gateway reads of a source's reply to `Describe`: that it is a
/// description, and under which name. The description itself stays the source's own
/// JSON, so a capability this build does not know still reaches the client
/// (ADR-039 §14). Any other reply is only classified.
#[derive(Deserialize)]
#[serde(tag = "type", content = "data")]
enum DescribeReply {
    Description(serde_json::Value),
    Error(serde_json::Value),
    #[serde(other)]
    Other,
}

/// Read a source's reply to `Describe` as its entry. `name` is the socket name,
/// the one requests are routed by, so a source that describes itself under
/// another name is not trusted.
fn entry_from_describe_reply(name: &SourceName, reply: &[u8]) -> RawSourceEntry {
    let undescribed = |cause| RawSourceEntry::undescribed(name.clone(), cause);
    let failed = |message: String| undescribed(UndescribedCause::Failed { message });
    match serde_json::from_slice::<DescribeReply>(reply) {
        Ok(DescribeReply::Description(description)) => {
            match description.get("name").and_then(|n| n.as_str()) {
                Some(described_as) if described_as == name.as_str() => {
                    RawSourceEntry::Described(description)
                }
                Some(described_as) => failed(format!(
                    "described itself as '{described_as}', not '{name}'"
                )),
                None => failed("described itself without a name".to_string()),
            }
        }
        Ok(DescribeReply::Error(error)) => match SourceError::deserialize(&error) {
            Ok(SourceError::Unsupported { .. }) => undescribed(UndescribedCause::Unsupported),
            Ok(known) => failed(known.to_string()),
            // A newer source's error: the cause is its text, not "unparseable".
            Err(_) => failed(error.to_string()),
        },
        Ok(DescribeReply::Other) => failed("unexpected reply to Describe".to_string()),
        Err(e) => failed(format!("unparseable reply to Describe: {e}")),
    }
}

/// Spawn a background thread that subscribes to an IPC Pub0 source and
/// re-publishes every message on the shared TCP `event_pub` socket.
///
/// All topics are forwarded — the Pub0 wire format already contains the topic
/// prefix so downstream TCP subscribers can filter by topic themselves.
fn spawn_event_bridge(event_pub: Arc<nng::Socket>, source_addr: String) {
    std::thread::spawn(move || {
        let event_sub = match nng::Socket::new(nng::Protocol::Sub0) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(error = %e, source = %source_addr, "Failed to create Sub0 socket for event bridge");
                return;
            }
        };

        // Subscribe to all topics (empty prefix = wildcard)
        if let Err(e) = event_sub.set_opt::<nng::options::protocol::pubsub::Subscribe>(vec![]) {
            tracing::error!(error = %e, "Failed to set subscription filter");
            return;
        }

        if let Err(e) = event_sub.dial_async(&source_addr) {
            tracing::error!(address = %source_addr, error = %e, "Failed to connect to event source");
            return;
        }

        tracing::info!(address = %source_addr, "Event bridge connected to source");

        loop {
            match event_sub.recv() {
                Ok(msg) => {
                    if let Err((_, e)) = event_pub.send(nng::Message::from(msg.as_slice())) {
                        tracing::warn!(error = %e, "Failed to re-publish event");
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, source = %source_addr, "Event bridge recv error, retrying...");
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    });
}

/// A core service's slot, connected now so a misconfigured address fails at startup.
fn core_slot(name: &str, address: &str) -> Result<BackendSlot> {
    let slot = BackendSlot::service(address);
    slot.connect()
        .map_err(|e| color_eyre::eyre::eyre!("Failed to connect to {}: {}", name, e))?;
    tracing::info!(address = %address, "Connected to {} backend", name);
    Ok(slot)
}

fn main() -> Result<()> {
    color_eyre::install()?;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mdma_gateway=info".into()),
        )
        .init();

    let args = Args::parse();

    tracing::info!(
        listen = %args.listen,
        library = %args.library_socket,
        playback = %args.playback_socket,
        sources_dir = %args.sources_dir.display(),
        "Starting MDMA Gateway"
    );

    if args.node_id.is_none() || args.node_name.is_none() {
        tracing::warn!("MDMA_NODE_ID/MDMA_NODE_NAME not set; node identity is unconfigured");
    }
    let identity = build_identity(args.node_id.as_deref(), args.node_name.as_deref());
    tracing::info!(id = ?identity.id, name = ?identity.name, "Node identity");

    // Create sources directory if it doesn't exist
    std::fs::create_dir_all(&args.sources_dir)?;

    // Create frontend (Rep0) and event (Pub0) sockets via the service base.
    let sockets = service::create_sockets(&service::ServiceConfig {
        socket_address: args.listen.clone(),
        event_address: Some(args.event_listen.clone()),
    })?;
    let frontend = sockets.rep_socket;
    let event_pub = Arc::new(sockets.event_socket.expect("event socket always created"));
    tracing::info!(address = %args.listen, "Gateway listening");
    tracing::info!(address = %args.event_listen, "Event publishing on TCP");

    // Bridge playback events (playback/ topic)
    spawn_event_bridge(Arc::clone(&event_pub), args.event_source.clone());

    // Bridge ACID events (acid/ topic)
    spawn_event_bridge(Arc::clone(&event_pub), args.acid_event_source.clone());

    let gateway = Arc::new(Gateway {
        identity,
        library: core_slot("library", &args.library_socket)?,
        playback: core_slot("playback", &args.playback_socket)?,
        acid: core_slot("acid", &args.acid_socket)?,
        admin: core_slot("admin", &args.admin_socket)?,
        sources_dir: args.sources_dir.clone(),
        source_address: ipc_source_address(args.sources_dir.clone()),
        source_cache: Mutex::new(HashMap::new()),
        probe_timeout: SOURCE_PROBE_TIMEOUT,
    });

    tracing::info!(workers = MAX_CONCURRENT_REQUESTS, "Gateway ready");

    for worker in serve(&frontend, &gateway, MAX_CONCURRENT_REQUESTS)? {
        let _ = worker.join();
    }
    Ok(())
}

/// Everything needed to answer a request: backends, source discovery and identity.
struct Gateway {
    identity: NodeIdentity,
    library: BackendSlot,
    playback: BackendSlot,
    acid: BackendSlot,
    admin: BackendSlot,
    sources_dir: PathBuf,
    source_address: SourceAddress,
    source_cache: SourceCache,
    /// How long a probe waits for a source (`SOURCE_PROBE_TIMEOUT`; a test injects its own).
    probe_timeout: Duration,
}

impl Gateway {
    /// The connection slot of the named source; `None` when it is not installed.
    fn source_slot(&self, name: &SourceName) -> Option<Arc<BackendSlot>> {
        get_or_connect_source(
            &self.sources_dir,
            &self.source_address,
            name,
            &self.source_cache,
        )
    }

    /// Ask the named source `request`, waiting at most `probe_timeout` for
    /// the reply. The one short, bounded question to a source, for liveness
    /// (`ListSources`) and for `DescribeSources`.
    fn probe_source(&self, name: &SourceName, request: &SourceRequest) -> Probe {
        let Some(slot) = self.source_slot(name) else {
            return Probe::NotInstalled;
        };
        let bytes = serde_json::to_vec(request)
            .expect("request serialization must not fail for well-formed protocol types");
        match slot.exchange_within(&bytes, self.probe_timeout) {
            Ok(reply) => Probe::Reply(reply.as_slice().to_vec()),
            Err(ExchangeError::Recv(nng::Error::TimedOut)) => Probe::TimedOut,
            Err(e) => Probe::Unreachable(e.to_string()),
        }
    }

    /// Ask every source with a socket `request`, all at once, ordered by name.
    fn probe_sources(&self, request: &SourceRequest) -> Vec<(SourceName, Probe)> {
        let names = list_sources(&self.sources_dir);
        let probes = fan_out(&names, |name| self.probe_source(name, request));
        names
            .into_iter()
            .zip(probes)
            .map(|(name, probe)| {
                let probe = probe.unwrap_or_else(|| {
                    Probe::Unreachable("the probe did not complete".to_string())
                });
                (name, probe)
            })
            .collect()
    }

    /// Answer one request envelope. Blocks while waiting for the backend, so it
    /// is called from a worker that has its own frontend context.
    fn handle(&self, request_bytes: &[u8]) -> GatewayResponse {
        let envelope: GatewayRequest = match serde_json::from_slice(request_bytes) {
            Ok(e) => e,
            Err(e) => return GatewayResponse::invalid_request(e),
        };

        match envelope {
            GatewayRequest::Library { request } => forward_via(
                &self.library,
                &request,
                "library",
                SERVICE_RECV_TIMEOUT,
                |response| GatewayResponse::Library { response },
            ),

            GatewayRequest::Playback { request } => forward_via(
                &self.playback,
                &request,
                "playback",
                SERVICE_RECV_TIMEOUT,
                |response| GatewayResponse::Playback { response },
            ),

            // The payload and the reply are relayed as JSON, never read (ADR-039 §14).
            // The client states how long it waits; the gateway only clamps it.
            GatewayRequest::Source {
                name,
                request,
                reply_within,
            } => match self.source_slot(&name) {
                Some(slot) => {
                    let svc = format!("source '{}'", name);
                    let budget =
                        source_reply_budget(reply_within, SOURCE_RECV_TIMEOUT, MAX_SOURCE_REPLY);
                    forward_via::<_, serde_json::Value>(&slot, &request, &svc, budget, |response| {
                        GatewayResponse::Source { name, response }
                    })
                }
                None => GatewayResponse::SourceNotInstalled { name },
            },

            GatewayRequest::DescribeSources => GatewayResponse::SourceEntries {
                entries: self
                    .probe_sources(&SourceRequest::Describe)
                    .into_iter()
                    .filter_map(|(name, probe)| entry_from_probe(&name, probe))
                    .collect(),
            },

            GatewayRequest::Acid { request } => guard_acid(&request, |req| {
                forward_via(&self.acid, req, "acid", SERVICE_RECV_TIMEOUT, |response| {
                    GatewayResponse::Acid { response }
                })
            }),

            GatewayRequest::Admin { request } => guard_admin(&request, |req| {
                forward_via(
                    &self.admin,
                    req,
                    "admin",
                    SERVICE_RECV_TIMEOUT,
                    |response| GatewayResponse::Admin { response },
                )
            }),

            GatewayRequest::Identify => GatewayResponse::Identity {
                identity: self.identity.clone(),
            },

            GatewayRequest::ListSources => {
                // Ping all sources at once, briefly, and keep those that answer.
                let names = self
                    .probe_sources(&SourceRequest::Ping)
                    .into_iter()
                    .filter(|(_, probe)| matches!(probe, Probe::Reply(_)))
                    .map(|(name, _)| name)
                    .collect();
                GatewayResponse::Sources { names }
            }
        }
    }
}

/// Start `workers` threads, each serving requests on its own Rep0 context of
/// `frontend`. A slow request occupies one worker; the others keep answering.
fn serve(
    frontend: &nng::Socket,
    gateway: &Arc<Gateway>,
    workers: usize,
) -> Result<Vec<std::thread::JoinHandle<()>>, nng::Error> {
    (0..workers)
        .map(|i| {
            let io = BlockingContext::new(frontend)?;
            let gateway = Arc::clone(gateway);
            std::thread::Builder::new()
                .name(format!("gw-{i}"))
                .stack_size(WORKER_STACK_SIZE)
                .spawn(move || worker_loop(&gateway, &io))
                .map_err(|_| nng::Error::OutOfMemory)
        })
        .collect()
}

fn worker_loop(gateway: &Gateway, io: &BlockingContext) {
    loop {
        let msg = match io.recv(None) {
            Ok(m) => m,
            Err(nng::Error::Closed) => return,
            Err(e) => {
                tracing::error!(error = %e, "Failed to receive request");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };

        let response = gateway.handle(&msg);
        let data =
            serde_json::to_vec(&response).expect("GatewayResponse serialization must not fail");
        if let Err(e) = io.send(nng::Message::from(&data[..]), Some(FRONTEND_SEND_TIMEOUT)) {
            tracing::error!(error = %e, "Failed to send response");
        }
    }
}

/// Message returned when a mutating ACID request arrives over the gateway.
const ACID_WRITE_REJECTED: &str =
    "acid writes are not accepted over the gateway; write via the library service";

/// Whether an ACID request may be forwarded from the network.
///
/// Exhaustive on purpose: a new `AcidRequest` variant must be classified here.
fn acid_allowed(request: &AcidRequest) -> bool {
    match request {
        AcidRequest::Ping => true,
        AcidRequest::ReadStream { .. } => true,
        AcidRequest::ReadEntity { .. } => true,
        AcidRequest::WriteFacts { .. } => false,
        AcidRequest::RetractFacts { .. } => false,
    }
}

/// Variant name only, so rejections can be logged without the payload.
fn acid_variant_name(request: &AcidRequest) -> &'static str {
    match request {
        AcidRequest::Ping => "Ping",
        AcidRequest::WriteFacts { .. } => "WriteFacts",
        AcidRequest::ReadStream { .. } => "ReadStream",
        AcidRequest::RetractFacts { .. } => "RetractFacts",
        AcidRequest::ReadEntity { .. } => "ReadEntity",
    }
}

/// Forward allowed ACID requests via `forward`; reject everything else
/// without calling it.
fn guard_acid(
    request: &AcidRequest,
    forward: impl FnOnce(&AcidRequest) -> GatewayResponse,
) -> GatewayResponse {
    if acid_allowed(request) {
        forward(request)
    } else {
        tracing::warn!(
            request = acid_variant_name(request),
            "Rejected acid request over gateway"
        );
        GatewayResponse::Acid {
            response: AcidResponse::Error {
                message: ACID_WRITE_REJECTED.to_string(),
            },
        }
    }
}

/// Message returned when a removable-media admin request arrives over the gateway.
const ADMIN_LOCAL_ONLY: &str = "local-only; removable media is managed by mdma-usb on the node";

/// Whether an admin request may be forwarded from the network.
///
/// Exhaustive on purpose: a new `AdminRequest` variant must be classified here. Removable media
/// is mounted and written by mdma-usb over the local admin socket, never by a client of port 5555
/// (ADR-039 §3, ADR-048).
fn admin_allowed(request: &AdminRequest) -> bool {
    match request {
        AdminRequest::Ping
        | AdminRequest::ServiceModeStatus
        | AdminRequest::ServiceModeEnable
        | AdminRequest::ServiceModeDisable
        | AdminRequest::BootHealth
        | AdminRequest::Reboot { .. } => true,
        AdminRequest::ListRemovable
        | AdminRequest::Mount { .. }
        | AdminRequest::MountForImport { .. }
        | AdminRequest::Unmount { .. }
        | AdminRequest::WriteMarker { .. }
        | AdminRequest::PowerOff { .. } => false,
    }
}

/// Variant name only, so rejections can be logged without the payload.
fn admin_variant_name(request: &AdminRequest) -> &'static str {
    match request {
        AdminRequest::Ping => "Ping",
        AdminRequest::ServiceModeStatus => "ServiceModeStatus",
        AdminRequest::ServiceModeEnable => "ServiceModeEnable",
        AdminRequest::ServiceModeDisable => "ServiceModeDisable",
        AdminRequest::BootHealth => "BootHealth",
        AdminRequest::Reboot { .. } => "Reboot",
        AdminRequest::ListRemovable => "ListRemovable",
        AdminRequest::Mount { .. } => "Mount",
        AdminRequest::MountForImport { .. } => "MountForImport",
        AdminRequest::Unmount { .. } => "Unmount",
        AdminRequest::WriteMarker { .. } => "WriteMarker",
        AdminRequest::PowerOff { .. } => "PowerOff",
    }
}

/// Forward allowed admin requests via `forward`; reject everything else without calling it.
fn guard_admin(
    request: &AdminRequest,
    forward: impl FnOnce(&AdminRequest) -> GatewayResponse,
) -> GatewayResponse {
    if admin_allowed(request) {
        forward(request)
    } else {
        tracing::warn!(
            request = admin_variant_name(request),
            "Rejected removable-media admin request over gateway"
        );
        GatewayResponse::Admin {
            response: AdminResponse::Error {
                message: ADMIN_LOCAL_ONLY.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acid_protocol::FactEntry;
    use gateway_protocol::SourceEntry;
    use source_protocol::{
        Capability, LayerName, SourceDescription, SourceResponse, DESCRIBE_PROTO,
    };
    use std::sync::mpsc;

    fn fact() -> FactEntry {
        FactEntry {
            value_json: "1".to_string(),
            source_json: "{}".to_string(),
        }
    }

    fn forwarded_marker() -> GatewayResponse {
        GatewayResponse::Acid {
            response: AcidResponse::Pong,
        }
    }

    #[test]
    fn read_variants_are_forwarded() {
        let reads = [
            AcidRequest::Ping,
            AcidRequest::ReadStream {
                log: acid_protocol::LogName::library(),
                cursor: None,
                limit: 10,
                expect: None,
            },
            AcidRequest::ReadStream {
                log: acid_protocol::LogName::new("recordings").unwrap(),
                cursor: None,
                limit: 10,
                expect: None,
            },
            AcidRequest::ReadEntity {
                log: acid_protocol::LogName::library(),
                entity: "e".to_string(),
            },
        ];
        for req in &reads {
            let mut called = false;
            let resp = guard_acid(req, |_| {
                called = true;
                forwarded_marker()
            });
            assert!(called, "{} should be forwarded", acid_variant_name(req));
            assert!(matches!(
                resp,
                GatewayResponse::Acid {
                    response: AcidResponse::Pong
                }
            ));
        }
    }

    #[test]
    fn write_variants_are_rejected_and_never_reach_backend() {
        let writes = [
            AcidRequest::WriteFacts {
                log: acid_protocol::LogName::library(),
                entity: "e".to_string(),
                facts: vec![fact()],
            },
            AcidRequest::WriteFacts {
                log: acid_protocol::LogName::new("recordings").unwrap(),
                entity: "e".to_string(),
                facts: vec![fact()],
            },
            AcidRequest::RetractFacts {
                log: acid_protocol::LogName::library(),
                entity: "e".to_string(),
                facts: vec![fact()],
            },
        ];
        for req in &writes {
            let mut called = false;
            let resp = guard_acid(req, |_| {
                called = true;
                forwarded_marker()
            });
            assert!(!called, "{} must not reach backend", acid_variant_name(req));
            match resp {
                GatewayResponse::Acid {
                    response: AcidResponse::Error { message },
                } => assert_eq!(message, ACID_WRITE_REJECTED),
                other => panic!("expected acid error, got {other:?}"),
            }
        }
    }

    fn removable_requests() -> Vec<AdminRequest> {
        // As they arrive on the wire.
        [
            r#"{"type":"ListRemovable"}"#,
            r#"{"type":"Mount","device":"sda1","mode":"read_only"}"#,
            r#"{"type":"MountForImport","device":"sda1"}"#,
            r#"{"type":"Unmount","device":"sda1"}"#,
            r#"{"type":"WriteMarker","device":"sda1","device_id":"67e55044-10b1-426f-9247-bb680e5fe0c8","diskseq":7}"#,
            r#"{"type":"PowerOff","disk":"sda","diskseq":7}"#,
        ]
        .into_iter()
        .map(|json| serde_json::from_str(json).expect("an admin request"))
        .collect()
    }

    #[test]
    fn removable_media_requests_are_refused_and_never_forwarded() {
        for req in &removable_requests() {
            let mut called = false;
            let resp = guard_admin(req, |_| {
                called = true;
                GatewayResponse::Admin {
                    response: AdminResponse::Pong,
                }
            });
            assert!(!called, "{req:?} must not reach the admin service");
            match resp {
                GatewayResponse::Admin {
                    response: AdminResponse::Error { message },
                } => assert_eq!(message, ADMIN_LOCAL_ONLY),
                other => panic!("expected an admin error, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_other_admin_requests_are_forwarded() {
        for req in [
            AdminRequest::Ping,
            AdminRequest::ServiceModeStatus,
            AdminRequest::ServiceModeEnable,
            AdminRequest::ServiceModeDisable,
            AdminRequest::BootHealth,
            AdminRequest::Reboot { force: false },
        ] {
            let mut called = false;
            guard_admin(&req, |_| {
                called = true;
                GatewayResponse::Admin {
                    response: AdminResponse::Pong,
                }
            });
            assert!(called, "{req:?} should be forwarded");
        }
    }

    // --- concurrency ---

    /// Counts the requests a fake source holds and keeps them until opened.
    struct Gate {
        state: Mutex<GateState>,
        changed: std::sync::Condvar,
    }

    struct GateState {
        in_flight: usize,
        open: bool,
    }

    /// Only a safety net: the tests proceed as soon as their condition holds.
    const SAFETY_TIMEOUT: Duration = Duration::from_secs(5);

    impl Gate {
        fn new(open: bool) -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(GateState { in_flight: 0, open }),
                changed: std::sync::Condvar::new(),
            })
        }

        /// Called by a fake source: announce a request, hold it until opened.
        fn hold_request(&self) {
            let mut state = self.state.lock().unwrap();
            state.in_flight += 1;
            self.changed.notify_all();
            let (mut state, _) = self
                .changed
                .wait_timeout_while(state, TEST_DEADLINE / 2, |s| !s.open)
                .unwrap();
            state.in_flight -= 1;
        }

        /// Wait until `n` requests are being held at the same time.
        fn wait_in_flight(&self, n: usize) {
            let state = self.state.lock().unwrap();
            let (state, _) = self
                .changed
                .wait_timeout_while(state, SAFETY_TIMEOUT, |s| s.in_flight < n)
                .unwrap();
            assert!(
                state.in_flight >= n,
                "only {} requests in flight",
                state.in_flight
            );
        }

        fn open(&self) {
            self.state.lock().unwrap().open = true;
            self.changed.notify_all();
        }
    }

    /// How long a test that talks over NNG may run before it counts as deadlocked.
    /// Every such test finishes in well under a second; this only bounds a hang.
    const TEST_DEADLINE: Duration = Duration::from_secs(20);

    /// Fails a hung test fast instead of hanging CI (#113). Hold one for the whole
    /// test: if it is still alive after `TEST_DEADLINE`, the test binary exits
    /// naming the test (a panic on another thread could not fail the test).
    struct Deadline {
        _finished: mpsc::Sender<()>,
    }

    impl Deadline {
        fn start() -> Self {
            let test = std::thread::current().name().unwrap_or("?").to_string();
            let (finished, ended) = mpsc::channel::<()>();
            std::thread::spawn(move || {
                // Dropping the guard disconnects the channel: the test ended.
                if let Err(mpsc::RecvTimeoutError::Timeout) = ended.recv_timeout(TEST_DEADLINE) {
                    eprintln!("DEADLOCK: test {test} still running after {TEST_DEADLINE:?}");
                    // Not `exit`: its atexit handlers (nng teardown) could hang too.
                    std::process::abort();
                }
            });
            Deadline {
                _finished: finished,
            }
        }
    }

    /// Regression for #113: creating, using and dropping many `BlockingContext`s
    /// from many threads must not lose NNG callback threads. If the last `Aio`
    /// handle drops on a callback thread, that thread is lost for good; once all
    /// are gone every NNG operation in the process hangs (the Deadline trips).
    #[test]
    fn dropping_contexts_never_loses_nng_callback_threads() {
        const THREADS: usize = 32;
        const CYCLES: usize = 300;
        let _deadline = Deadline::start();

        let rep = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        rep.listen("inproc://mdma-gw-stress-113").unwrap();
        let peer = rep.clone();
        std::thread::spawn(move || {
            while let Ok(msg) = peer.recv() {
                if peer.send(msg).is_err() {
                    break;
                }
            }
        });
        let req = nng::Socket::new(nng::Protocol::Req0).unwrap();
        req.dial("inproc://mdma-gw-stress-113").unwrap();

        let timeout = Some(Duration::from_secs(10));
        let clients: Vec<_> = (0..THREADS)
            .map(|_| {
                let req = req.clone();
                std::thread::spawn(move || {
                    for _ in 0..CYCLES {
                        let io = BlockingContext::new(&req).unwrap();
                        io.send(nng::Message::from(&b"ping"[..]), timeout).unwrap();
                        let reply = io.recv(timeout).unwrap();
                        assert_eq!(reply.as_slice(), b"ping");
                    }
                })
            })
            .collect();
        for client in clients {
            client.join().unwrap();
        }
    }

    /// An address nobody listens on, in memory.
    fn unused_address() -> String {
        nng_transport::unique_inproc("gw-unused")
    }

    /// The sources a test gateway discovers, and where they are dialled. Discovery
    /// is the real thing, a directory of `<name>.sock` files; addressing is in
    /// memory (ADR-056): [`TestSources::install`] leaves an empty marker file in
    /// the directory and returns the inproc address the source listens on.
    /// A directory is made only for a test that installs sources; it is removed
    /// when dropped, also when the test panics.
    struct TestSources {
        dir: PathBuf,
        /// The inproc address of a source is this, then `-<name>`.
        prefix: String,
        _root: Option<tempfile::TempDir>,
    }

    impl TestSources {
        /// No sources: the directory does not exist, so none is found.
        fn none() -> Self {
            Self {
                dir: PathBuf::from("/nonexistent-mdma-sources"),
                prefix: nng_transport::unique_inproc("gw-src"),
                _root: None,
            }
        }

        /// An empty sources directory, for sources to be installed in.
        fn new() -> Self {
            let root = nng_transport::test_support::socket_dir("gw");
            let dir = root.path().join("sources");
            std::fs::create_dir(&dir).unwrap();
            Self {
                dir,
                prefix: nng_transport::unique_inproc("gw-src"),
                _root: Some(root),
            }
        }

        fn address(&self, name: &str) -> String {
            inproc_source(&self.prefix, name)
        }

        /// Make `name` discoverable and return the address to listen on.
        fn install(&self, name: &str) -> String {
            std::fs::write(self.dir.join(format!("{name}.sock")), b"").unwrap();
            self.address(name)
        }

        /// The addressing of this test's gateway.
        fn source_address(&self) -> SourceAddress {
            let prefix = self.prefix.clone();
            Box::new(move |name| inproc_source(&prefix, name.as_str()))
        }
    }

    /// The inproc address of source `name` among the sources of one test.
    fn inproc_source(prefix: &str, name: &str) -> String {
        format!("{prefix}-{name}")
    }

    /// A gateway over `sources_dir`, dialling sources at `source_address`.
    fn test_gateway(
        sources_dir: PathBuf,
        source_address: SourceAddress,
        library: BackendSlot,
        playback: BackendSlot,
        probe_timeout: Duration,
    ) -> Arc<Gateway> {
        Arc::new(Gateway {
            identity: build_identity(Some("test"), None),
            library,
            playback,
            acid: BackendSlot::service(&unused_address()),
            admin: BackendSlot::service(&unused_address()),
            sources_dir,
            source_address,
            source_cache: Mutex::new(HashMap::new()),
            probe_timeout,
        })
    }

    /// A fake source answering every request with `Pong` once `gate` lets it,
    /// serving up to `slots` requests at once.
    fn spawn_fake_source(sources: &TestSources, name: &str, gate: &Arc<Gate>, slots: usize) {
        let pong = serde_json::to_vec(&SourceResponse::Pong).unwrap();
        spawn_fake_source_replying(sources, name, gate, slots, pong);
    }

    /// Like [`spawn_fake_source`], answering every request with the bytes `reply`.
    fn spawn_fake_source_replying(
        sources: &TestSources,
        name: &str,
        gate: &Arc<Gate>,
        slots: usize,
        reply: Vec<u8>,
    ) {
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let slots: Vec<_> = (0..slots)
            .map(|_| BlockingContext::new(&socket).unwrap())
            .collect();
        socket.listen(&sources.install(name)).unwrap();
        for io in slots {
            // Keep the socket alive as long as any slot thread runs.
            let socket = socket.clone();
            let gate = Arc::clone(gate);
            let reply = reply.clone();
            std::thread::spawn(move || {
                let _socket = socket;
                while io.recv(None).is_ok() {
                    gate.hold_request();
                    let _ = io.send(nng::Message::from(&reply[..]), None);
                }
            });
        }
    }

    /// Start a gateway on a fresh frontend; returns its address.
    fn start_gateway(sources: &TestSources) -> String {
        start_gateway_with(sources, BackendSlot::service(&unused_address())).0
    }

    /// Like [`start_gateway`], with playback at `playback_address`, and no sources.
    fn start_gateway_with_playback(playback_address: &str) -> String {
        let playback = BackendSlot::service(playback_address);
        start_gateway_with(&TestSources::none(), playback).0
    }

    /// Like [`start_gateway`], with `playback` as the playback backend; also
    /// returns the gateway, so a test can reach its slots.
    fn start_gateway_with(sources: &TestSources, playback: BackendSlot) -> (String, Arc<Gateway>) {
        start_gateway_probing(sources, playback, SOURCE_PROBE_TIMEOUT)
    }

    /// Like [`start_gateway_with`], with sources probed for at most `probe_timeout`.
    fn start_gateway_probing(
        sources: &TestSources,
        playback: BackendSlot,
        probe_timeout: Duration,
    ) -> (String, Arc<Gateway>) {
        start_gateway_with_backends(
            sources,
            BackendSlot::service(&unused_address()),
            playback,
            probe_timeout,
        )
    }

    /// Like [`start_gateway_with`], with `library` as the library backend too.
    fn start_gateway_with_backends(
        sources: &TestSources,
        library: BackendSlot,
        playback: BackendSlot,
        probe_timeout: Duration,
    ) -> (String, Arc<Gateway>) {
        let gateway = test_gateway(
            sources.dir.clone(),
            sources.source_address(),
            library,
            playback,
            probe_timeout,
        );
        serve_on_inproc(gateway)
    }

    /// Serve `gateway` on a fresh in-memory frontend; returns its address.
    fn serve_on_inproc(gateway: Arc<Gateway>) -> (String, Arc<Gateway>) {
        let address = nng_transport::unique_inproc("gw-frontend");
        serve_on(gateway, address)
    }

    /// Serve `gateway` on the frontend `address`.
    fn serve_on(gateway: Arc<Gateway>, address: String) -> (String, Arc<Gateway>) {
        let frontend = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let workers = serve(&frontend, &gateway, MAX_CONCURRENT_REQUESTS).unwrap();
        frontend.listen(&address).unwrap();
        std::thread::spawn(move || {
            let _frontend = frontend;
            for w in workers {
                let _ = w.join();
            }
        });
        (address, gateway)
    }

    /// Send `request` through the gateway as a separate client.
    fn ask(address: &str, request: &GatewayRequest) -> GatewayResponse {
        let client = nng::Socket::new(nng::Protocol::Req0).unwrap();
        client
            .set_opt::<nng::options::RecvTimeout>(Some(TEST_DEADLINE / 2))
            .unwrap();
        client
            .set_opt::<nng::options::SendTimeout>(Some(TEST_DEADLINE / 2))
            .unwrap();
        client.dial(address).unwrap();
        client
            .send(nng::Message::from(
                &serde_json::to_vec(request).unwrap()[..],
            ))
            .map_err(|(_, e)| e)
            .unwrap();
        serde_json::from_slice(&client.recv().unwrap()).unwrap()
    }

    /// Ping source `name` through the gateway; returns the name the reply is for.
    fn ping_source(address: &str, name: &str) -> String {
        let request = GatewayRequest::source(SourceName::new(name).unwrap(), &SourceRequest::Ping);
        match ask(address, &request) {
            GatewayResponse::Source { name, response }
                if response == serde_json::to_value(SourceResponse::Pong).unwrap() =>
            {
                name.as_str().to_string()
            }
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    /// A running fake playback service; `stop` closes it, like a restarting service.
    struct FakePlayback {
        address: String,
        commands: std::sync::mpsc::Receiver<media_protocol::Command>,
        socket: nng::Socket,
        thread: std::thread::JoinHandle<()>,
    }

    impl FakePlayback {
        /// Close the socket (so the service's recv returns `Closed`) and wait for it.
        fn stop(self) {
            self.socket.close();
            self.thread.join().unwrap();
        }
    }

    /// The recording the fake playback says is audible.
    const RECORDING: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";

    /// A playback service that records the commands it parses and answers
    /// `GetTransport` with a fixed status, `NowPlaying` with a recording held as
    /// a listen, and everything else with `Ok`.
    fn spawn_fake_playback(address: &str) -> FakePlayback {
        use media_protocol::{
            Command, PositionMs, Response, ResponseData, Transport, TransportStatus,
        };
        let address = address.to_string();
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&address).unwrap();
        let (seen, commands) = std::sync::mpsc::channel();
        let served = socket.clone();
        let thread = std::thread::spawn(move || {
            while let Ok(msg) = served.recv() {
                let command: Command = serde_json::from_slice(&msg).unwrap();
                let response = match &command {
                    Command::GetTransport { .. } | Command::Seek { .. } => Response::Ok {
                        data: Some(ResponseData::Transport(TransportStatus::Loaded {
                            transport: Transport::Playing,
                            now: media_protocol::PlayRef::Track(
                                media_protocol::ContentHash::new(format!(
                                    "sha256:{}",
                                    "ab".repeat(32)
                                ))
                                .try_into()
                                .unwrap(),
                            ),
                            position_ms: Some(PositionMs::new(90_000)),
                            duration_ms: Some(PositionMs::new(240_000)),
                            preview: None,
                        })),
                    },
                    Command::NowPlaying => Response::Ok {
                        data: Some(ResponseData::NowPlaying(Some(
                            media_protocol::PlayRef::Recording(RECORDING.parse().unwrap()),
                        ))),
                    },
                    _ => Response::Ok { data: None },
                };
                seen.send(command).unwrap();
                let _ = served.send(serde_json::to_vec(&response).unwrap().as_slice());
            }
        });
        FakePlayback {
            address,
            commands,
            socket,
            thread,
        }
    }

    /// A playback request any fake answers with `Ok`.
    fn ask_playback(address: &str) -> GatewayResponse {
        ask(
            address,
            &GatewayRequest::Playback {
                request: media_protocol::Command::GetTransport {
                    deck: media_protocol::Deck::A,
                },
            },
        )
    }

    /// A playback slot with short timeouts, so a test does not wait out the real ones.
    fn quick_playback_slot(address: &str) -> BackendSlot {
        BackendSlot::new(address, Duration::from_millis(300), Duration::from_secs(2))
    }

    fn assert_playback_ok(reply: GatewayResponse) {
        assert!(
            matches!(
                reply,
                GatewayResponse::Playback {
                    response: media_protocol::Response::Ok { .. }
                }
            ),
            "{reply:?}"
        );
    }

    /// A playback that reads one request, reports it and closes without replying.
    fn spawn_fake_playback_dropping_request(
    ) -> (String, std::sync::mpsc::Receiver<media_protocol::Command>) {
        let address = nng_transport::unique_inproc("gw-playback");
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&address).unwrap();
        let (seen, commands) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let msg = socket.recv().unwrap();
            seen.send(serde_json::from_slice(&msg).unwrap()).unwrap();
            socket.close();
        });
        (address, commands)
    }

    /// Safety invariant: a request that reached the service is never resent, so a
    /// failed receive is reported and the service sees the command exactly once.
    #[test]
    fn a_request_the_service_took_is_not_retried_after_a_recv_failure() {
        let _deadline = Deadline::start();
        let (address, commands) = spawn_fake_playback_dropping_request();
        let slot = BackendSlot::new(
            &address,
            Duration::from_millis(300),
            Duration::from_millis(500),
        );
        let (gateway_address, _gateway) = start_gateway_with(&TestSources::none(), slot);

        match ask_playback(&gateway_address) {
            GatewayResponse::Error { message } => assert!(
                message.starts_with("playback service unreachable: recv failed:")
                    && gateway_protocol::is_service_unreachable(&message),
                "{message}"
            ),
            other => panic!("unexpected reply: {other:?}"),
        }
        commands.recv().unwrap();
        assert!(commands.try_recv().is_err(), "the request was resent");
    }

    /// ADR-053 §5: the gateway decodes the typed library request, and a fact of a kind it
    /// does not know (a service's dotted kind) must reach the library as the JSON the
    /// client sent, for every field that carries a fact value.
    #[test]
    fn a_service_fact_passes_through_the_gateway_to_the_library_unchanged() {
        use library_ipc_protocol::{LibraryRequest, LibraryResponse};
        let _deadline = Deadline::start();
        let address = nng_transport::unique_inproc("gw-library");
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&address).unwrap();
        let (seen, received) = mpsc::channel();
        let served = socket.clone();
        std::thread::spawn(move || {
            while let Ok(msg) = served.recv() {
                let value: serde_json::Value = serde_json::from_slice(&msg).unwrap();
                seen.send(value).unwrap();
                let reply = serde_json::to_vec(&LibraryResponse::FactWritten).unwrap();
                let _ = served.send(reply.as_slice());
            }
        });
        let slot = BackendSlot::new(&address, Duration::from_millis(300), Duration::from_secs(5));
        let (gateway_address, _gateway) = start_gateway_with_backends(
            &TestSources::none(),
            slot,
            BackendSlot::service(&unused_address()),
            SOURCE_PROBE_TIMEOUT,
        );

        let source = r#"{"tool":"mdma-usb","version":"1.0.0","origin":{"type":"Import"}}"#;
        let unknown = r#"{"t":"recordings.take","v":{"n":1,"tags":["a","b"],"nested":{"z":null}}}"#;
        for sent in [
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
            let request: LibraryRequest = serde_json::from_str(&sent).unwrap();
            let reply = ask(&gateway_address, &GatewayRequest::Library { request });
            assert!(
                matches!(
                    reply,
                    GatewayResponse::Library {
                        response: LibraryResponse::FactWritten
                    }
                ),
                "{reply:?}"
            );
            assert_eq!(
                received.recv_timeout(TEST_DEADLINE / 2).unwrap(),
                serde_json::from_str::<serde_json::Value>(&sent).unwrap(),
                "{sent}"
            );
        }
    }

    /// The other direction: the gateway decodes the library's typed reply, and a leftover
    /// fact of a kind it does not know (with a long float, and `1` apart from `1.0`)
    /// reaches the client as it came.
    #[test]
    fn an_unknown_leftover_fact_in_a_library_reply_passes_through_the_gateway_unchanged() {
        use library_ipc_protocol::{DedupScanReport, LibraryRequest, LibraryResponse};
        let _deadline = Deadline::start();
        let address = nng_transport::unique_inproc("gw-library");
        let leftover =
            r#"{"t":"recordings.take","v":{"x":0.12345678901234568,"one":1,"one_f":1.0}}"#;
        let source = r#"{"tool":"mdma-usb","version":"1.0.0","origin":{"type":"Import"}}"#;
        // A scan report with one unfinished merge, its leftover as written out here.
        let reply = serde_json::json!({
            "type": "DedupScan",
            "data": {
                "groups": [],
                "applied": null,
                "unfinished": [{
                    "loser": "sha256:aaaa",
                    "winner": null,
                    "leftovers": [serde_json::from_str::<serde_json::Value>(&format!(
                        r#"{{"value":{leftover},"source":{source}}}"#
                    )).unwrap()],
                }],
            },
        });
        let reply_bytes = serde_json::to_vec(&reply).unwrap();
        let typed: LibraryResponse = serde_json::from_slice(&reply_bytes).unwrap();
        assert!(matches!(
            typed,
            LibraryResponse::DedupScan(DedupScanReport { .. })
        ));

        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&address).unwrap();
        let served = socket.clone();
        std::thread::spawn(move || {
            while let Ok(_msg) = served.recv() {
                let _ = served.send(reply_bytes.as_slice());
            }
        });
        let slot = BackendSlot::new(&address, Duration::from_millis(300), Duration::from_secs(5));
        let (gateway_address, _gateway) = start_gateway_with_backends(
            &TestSources::none(),
            slot,
            BackendSlot::service(&unused_address()),
            SOURCE_PROBE_TIMEOUT,
        );

        let reply_through = ask(
            &gateway_address,
            &GatewayRequest::Library {
                request: LibraryRequest::DedupScan { apply: false },
            },
        );
        let GatewayResponse::Library { response } = reply_through else {
            panic!("{reply_through:?}");
        };
        let sent = serde_json::to_value(&response).unwrap();
        assert_eq!(sent, reply);
        assert!(serde_json::to_string(&response)
            .unwrap()
            .contains(r#""one":1,"one_f":1.0"#));
    }

    /// A source whose socket file is gone is no longer found, and its slot is evicted.
    #[test]
    fn a_source_whose_socket_file_is_gone_is_evicted() {
        let sources = TestSources::new();
        sources.install("gone");
        let cache: SourceCache = Mutex::new(HashMap::new());
        let gone = SourceName::new("gone").unwrap();
        let address = sources.source_address();
        assert!(get_or_connect_source(&sources.dir, &address, &gone, &cache).is_some());
        assert!(cache.lock().unwrap().contains_key("gone"));

        std::fs::remove_file(sources.dir.join("gone.sock")).unwrap();
        assert!(get_or_connect_source(&sources.dir, &address, &gone, &cache).is_none());
        assert!(cache.lock().unwrap().is_empty());
    }

    #[test]
    fn list_sources_names_valid_sockets_in_order_and_skips_other_files() {
        let sources = TestSources::new();
        for file in ["b.sock", "a.sock", "Bad Name.sock", "notes.txt"] {
            std::fs::write(sources.dir.join(file), b"").unwrap();
        }
        let names: Vec<_> = list_sources(&sources.dir)
            .iter()
            .map(|n| n.to_string())
            .collect();
        assert_eq!(names, ["a", "b"]);
    }

    /// The one real-transport smoke test (ADR-056): a source found by listing the
    /// sources directory and dialled at its production ipc address, through a
    /// gateway listening on ipc.
    #[test]
    fn a_source_is_discovered_and_dialled_over_real_ipc() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let production = ipc_source_address(sources.dir.clone());
        let source_address = production(&SourceName::new("usb").unwrap());
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&source_address).unwrap();
        let pong = serde_json::to_vec(&SourceResponse::Pong).unwrap();
        let served = socket.clone();
        std::thread::spawn(move || {
            while let Ok(_request) = served.recv() {
                let _ = served.send(&pong[..]);
            }
            served.close();
        });

        let gateway = test_gateway(
            sources.dir.clone(),
            production,
            BackendSlot::service(&unused_address()),
            BackendSlot::service(&unused_address()),
            SOURCE_PROBE_TIMEOUT,
        );
        // Beside the sources directory, not in it, or it would be discovered as a source.
        let frontend = format!(
            "ipc://{}/gateway.sock",
            sources.dir.parent().expect("a parent").display()
        );
        let (address, _gateway) = serve_on(gateway, frontend);

        assert_eq!(ping_source(&address, "usb"), "usb");
        match ask(&address, &GatewayRequest::ListSources) {
            GatewayResponse::Sources { names } => {
                let names: Vec<_> = names.iter().map(|n| n.as_str()).collect();
                assert_eq!(names, ["usb"]);
            }
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    #[test]
    fn production_addressing_is_the_socket_in_the_sources_directory() {
        let address = ipc_source_address(PathBuf::from("/run/mdma/sources"));
        assert_eq!(
            address(&SourceName::new("usb").unwrap()),
            "ipc:///run/mdma/sources/usb.sock"
        );
    }

    #[test]
    fn fan_out_answers_every_name_in_order() {
        let names: Vec<_> = ["a", "b", "c"]
            .into_iter()
            .map(|n| SourceName::new(n).unwrap())
            .collect();
        let answers = fan_out(&names, |name| name.to_string().repeat(2));
        assert_eq!(
            answers,
            [
                Some("aa".to_string()),
                Some("bb".to_string()),
                Some("cc".to_string())
            ]
        );
    }

    #[test]
    fn probe_fits_the_client_timeout() {
        // A failed send, then the retry's send and the reply wait.
        let worst = BACKEND_SEND_TIMEOUT * 2 + SOURCE_PROBE_TIMEOUT;
        assert!(worst < Duration::from_secs(5), "{worst:?}");
    }

    #[test]
    fn a_probe_becomes_its_describe_entry() {
        let name = SourceName::new("src").unwrap();
        // The socket vanished since the scan: gone, not unavailable.
        assert_eq!(entry_from_probe(&name, Probe::NotInstalled), None);
        let timed_out = entry_from_probe(&name, Probe::TimedOut).unwrap();
        assert_eq!(cause_of(&timed_out), &UndescribedCause::TimedOut);
        let unreachable =
            entry_from_probe(&name, Probe::Unreachable("send failed".into())).unwrap();
        assert_eq!(
            cause_of(&unreachable),
            &UndescribedCause::Unreachable {
                message: "send failed".to_string()
            }
        );
        let described = entry_from_probe(&name, Probe::Reply(describe_reply("src"))).unwrap();
        assert!(matches!(described, SourceEntry::Described(_)));
    }

    /// A socket file nobody listens on: the request cannot be delivered.
    #[test]
    fn a_stale_socket_is_unreachable_not_failed() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        sources.install("stale");
        let address = start_gateway(&sources);
        match ask(&address, &GatewayRequest::DescribeSources) {
            GatewayResponse::SourceEntries { entries } => {
                assert_eq!(entries.len(), 1);
                assert!(
                    matches!(cause_of(&entries[0]), UndescribedCause::Unreachable { .. }),
                    "{entries:?}"
                );
            }
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    /// Send raw `bytes` as one request through the gateway; returns the raw reply.
    fn ask_bytes(address: &str, bytes: &[u8]) -> Vec<u8> {
        let client = nng::Socket::new(nng::Protocol::Req0).unwrap();
        client
            .set_opt::<nng::options::RecvTimeout>(Some(TEST_DEADLINE / 2))
            .unwrap();
        client.dial(address).unwrap();
        client
            .send(nng::Message::from(bytes))
            .map_err(|(_, e)| e)
            .unwrap();
        client.recv().unwrap().as_slice().to_vec()
    }

    /// A source that records the bytes of each request and answers with `reply`.
    fn spawn_recording_source(
        sources: &TestSources,
        name: &str,
        reply: Vec<u8>,
    ) -> mpsc::Receiver<Vec<u8>> {
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&sources.install(name)).unwrap();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(msg) = socket.recv() {
                let _ = seen.send(msg.as_slice().to_vec());
                let _ = socket.send(nng::Message::from(&reply[..]));
            }
        });
        requests
    }

    fn json(bytes: &[u8]) -> serde_json::Value {
        serde_json::from_slice(bytes).unwrap()
    }

    /// ADR-039 §14: the gateway does not understand source payloads. A request
    /// this build's `SourceRequest` does not know reaches the source as sent, and
    /// the source's reply (a shape this build does not know either) comes back as is.
    #[test]
    fn an_unknown_source_request_and_its_reply_are_relayed_unchanged() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let reply = br#"{"type":"Recordings","data":{"future":[1,2.5,{"x":null}]}}"#.to_vec();
        let requests = spawn_recording_source(&sources, "usb", reply.clone());
        let address = start_gateway(&sources);

        let request = r#"{"type":"QuantumFlux","filter":{"device":"d1","limit":3}}"#;
        let envelope = format!(r#"{{"service":"source","name":"usb","request":{request}}}"#);
        let answer = json(&ask_bytes(&address, envelope.as_bytes()));

        let relayed = requests
            .recv_timeout(Duration::from_secs(1))
            .expect("relayed");
        assert_eq!(json(&relayed), json(request.as_bytes()));
        assert_eq!(answer["service"], "source");
        assert_eq!(answer["name"], "usb");
        assert_eq!(answer["response"], json(&reply));
    }

    /// A newer source's capability reaches the client: the gateway does not
    /// read the description (it would turn the capability into `Unknown`).
    #[test]
    fn a_description_with_an_unknown_capability_survives_the_gateway() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let description = serde_json::json!({
            "name": "usb",
            "version": "9.9.9",
            "proto": 99,
            "capabilities": ["purchases", "hologram"],
            "writes": ["library"],
            "future_field": {"a": 1}
        });
        let reply =
            serde_json::to_vec(&serde_json::json!({"type": "Description", "data": description}))
                .unwrap();
        let _requests = spawn_recording_source(&sources, "usb", reply);
        let address = start_gateway(&sources);

        let answer = json(&ask_bytes(&address, br#"{"service":"describe_sources"}"#));
        let entry = &answer["entries"][0];
        assert_eq!(entry["type"], "described");
        assert_eq!(entry["data"], description);
    }

    /// An invalid source name is the gateway's own answer; the source is not asked.
    #[test]
    fn an_invalid_source_name_is_an_invalid_request() {
        let _deadline = Deadline::start();
        let address = start_gateway(&TestSources::none());
        let envelope = br#"{"service":"source","name":"../etc","request":{"type":"Ping"}}"#;
        match serde_json::from_slice::<GatewayResponse>(&ask_bytes(&address, envelope)).unwrap() {
            GatewayResponse::Error { message } => {
                assert!(
                    gateway_protocol::is_unsupported_request(&message),
                    "{message}"
                )
            }
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    /// A request to a source with no socket is answered at once with a typed
    /// answer, not after a timeout.
    #[test]
    fn a_request_to_a_source_without_a_socket_is_answered_not_installed_at_once() {
        let _deadline = Deadline::start();
        let address = start_gateway(&TestSources::none());

        let started = std::time::Instant::now();
        let reply = ask(
            &address,
            &GatewayRequest::source(SourceName::new("ytdlp").unwrap(), &SourceRequest::Describe),
        );
        match reply {
            GatewayResponse::SourceNotInstalled { name } => assert_eq!(name.as_str(), "ytdlp"),
            other => panic!("unexpected reply: {other:?}"),
        }
        assert!(started.elapsed() < BACKEND_SEND_TIMEOUT);
    }

    fn describe_reply(name: &str) -> Vec<u8> {
        serde_json::to_vec(&SourceResponse::Description(SourceDescription {
            name: SourceName::new(name).unwrap(),
            version: "1.0.0".to_string(),
            proto: DESCRIBE_PROTO,
            capabilities: [Capability::Purchases].into(),
            writes: [LayerName::Library].into(),
            config: None,
        }))
        .unwrap()
    }

    fn cause_of<D: std::fmt::Debug>(entry: &SourceEntry<D>) -> &UndescribedCause {
        match entry {
            SourceEntry::Undescribed { cause, .. } => cause,
            other => panic!("expected undescribed, got {other:?}"),
        }
    }

    #[test]
    fn a_describe_reply_becomes_the_entry_of_its_source() {
        let name = SourceName::new("good").unwrap();
        match entry_from_describe_reply(&name, &describe_reply("good")) {
            SourceEntry::Described(d) => assert_eq!(d["name"], "good"),
            other => panic!("unexpected entry: {other:?}"),
        }
    }

    #[test]
    fn unsupported_is_how_an_old_source_answers_describe() {
        // What mdma-bandcamp before Describe replies to a request it cannot parse.
        let old = serde_json::to_vec(&SourceResponse::Error(SourceError::unsupported(
            "unparseable request: unknown variant `Describe`",
        )))
        .unwrap();
        let entry = entry_from_describe_reply(&SourceName::new("old").unwrap(), &old);
        assert_eq!(cause_of(&entry), &UndescribedCause::Unsupported);
    }

    #[test]
    fn other_replies_to_describe_are_undescribed_with_a_message() {
        let name = SourceName::new("odd").unwrap();
        let other_error = serde_json::to_vec(&SourceResponse::Error(SourceError::Internal {
            message: "disk on fire".to_string(),
        }))
        .unwrap();
        let pong = serde_json::to_vec(&SourceResponse::Pong).unwrap();
        for (reply, expected) in [
            (other_error, "internal error: disk on fire"),
            (pong, "unexpected reply to Describe"),
            (
                describe_reply("liar"),
                "described itself as 'liar', not 'odd'",
            ),
        ] {
            let entry = entry_from_describe_reply(&name, &reply);
            assert_eq!(
                cause_of(&entry),
                &UndescribedCause::Failed {
                    message: expected.to_string()
                }
            );
        }
        let entry = entry_from_describe_reply(&name, b"not json");
        assert!(matches!(
            cause_of(&entry),
            UndescribedCause::Failed { message } if message.starts_with("unparseable reply")
        ));
    }

    /// A newer source's error this build does not know is still an answer: the
    /// source is undescribed with the error as the cause, not "unparseable".
    #[test]
    fn an_unknown_error_variant_in_a_describe_reply_is_failed_with_its_text() {
        let name = SourceName::new("usb").unwrap();
        let reply = br#"{"type":"Error","data":{"DeviceGone":{"device":"d1"}}}"#;
        let entry = entry_from_describe_reply(&name, reply);
        match cause_of(&entry) {
            UndescribedCause::Failed { message } => {
                assert!(message.contains("DeviceGone"), "{message}");
                assert!(!message.contains("unparseable"), "{message}");
            }
            other => panic!("unexpected cause: {other:?}"),
        }
    }

    /// A known error reads as its message.
    #[test]
    fn a_known_error_in_a_describe_reply_reads_as_its_message() {
        let name = SourceName::new("usb").unwrap();
        let reply = serde_json::to_vec(&SourceResponse::Error(SourceError::Internal {
            message: "disk on fire".to_string(),
        }))
        .unwrap();
        assert_eq!(
            cause_of(&entry_from_describe_reply(&name, &reply)),
            &UndescribedCause::Failed {
                message: "internal error: disk on fire".to_string()
            }
        );
    }

    /// Ask `DescribeSources` of a gateway probing for `probe_timeout`; `during`
    /// runs while the request is outstanding. Returns the entries by name.
    fn describe_sources_with(
        sources: &TestSources,
        probe_timeout: Duration,
        during: impl FnOnce(),
    ) -> Vec<SourceEntry> {
        let (address, _gateway) = start_gateway_probing(
            sources,
            BackendSlot::service(&unused_address()),
            probe_timeout,
        );
        let asker = std::thread::spawn(move || ask(&address, &GatewayRequest::DescribeSources));
        during();
        let GatewayResponse::SourceEntries { entries } = asker.join().unwrap() else {
            panic!("unexpected reply");
        };
        entries
            .into_iter()
            .filter_map(RawSourceEntry::read)
            .collect()
    }

    /// Every socket is asked at the same time, and the answers come back ordered
    /// by name. The sources answer only once the test has seen all of them asked,
    /// so a gateway asking one socket at a time would never get the later requests
    /// in flight (the wait would fail). The probe timeout is long: nothing here
    /// depends on how fast the machine is.
    #[test]
    fn describe_sources_asks_all_sockets_in_parallel_and_orders_the_answers() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let gate = Gate::new(false);
        spawn_fake_source_replying(&sources, "good", &gate, 1, describe_reply("good"));
        let old =
            serde_json::to_vec(&SourceResponse::Error(SourceError::unsupported("x"))).unwrap();
        spawn_fake_source_replying(&sources, "old", &gate, 1, old);
        spawn_fake_source_replying(&sources, "garbled", &gate, 1, b"not json".to_vec());

        let entries = describe_sources_with(&sources, Duration::from_secs(30), || {
            gate.wait_in_flight(3);
            gate.open();
        });

        let names: Vec<_> = entries.iter().map(|e| e.name().as_str()).collect();
        assert_eq!(names, ["garbled", "good", "old"]);
        assert!(matches!(
            cause_of(&entries[0]),
            UndescribedCause::Failed { .. }
        ));
        assert!(matches!(entries[1], SourceEntry::Described(_)));
        assert_eq!(cause_of(&entries[2]), &UndescribedCause::Unsupported);
    }

    /// Sources that never answer are reported as timed out, each, within the
    /// injected (short) timeout. They are released only after the reply is back,
    /// so a timeout is the only way they can be reported as anything.
    #[test]
    fn describe_sources_reports_the_sources_that_do_not_answer_as_timed_out() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let hung = Gate::new(false);
        spawn_fake_source_replying(&sources, "hung1", &hung, 1, describe_reply("hung1"));
        spawn_fake_source_replying(&sources, "hung2", &hung, 1, describe_reply("hung2"));

        let entries = describe_sources_with(&sources, Duration::from_millis(100), || {
            hung.wait_in_flight(2);
        });
        hung.open();

        let names: Vec<_> = entries.iter().map(|e| e.name().as_str()).collect();
        assert_eq!(names, ["hung1", "hung2"]);
        assert_eq!(cause_of(&entries[0]), &UndescribedCause::TimedOut);
        assert_eq!(cause_of(&entries[1]), &UndescribedCause::TimedOut);
    }

    #[test]
    fn describe_sources_without_any_socket_is_an_empty_list() {
        let _deadline = Deadline::start();
        let address = start_gateway(&TestSources::none());
        match ask(&address, &GatewayRequest::DescribeSources) {
            GatewayResponse::SourceEntries { entries } => assert!(entries.is_empty()),
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    #[test]
    fn a_playback_that_is_down_is_reported_unreachable_with_the_failed_phase() {
        let _deadline = Deadline::start();
        let address = unused_address();
        let (gateway, _) = start_gateway_with(&TestSources::none(), quick_playback_slot(&address));

        match ask_playback(&gateway) {
            GatewayResponse::Error { message } => assert!(
                message.starts_with("playback service unreachable: send failed:")
                    && gateway_protocol::is_service_unreachable(&message),
                "{message}"
            ),
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    #[test]
    fn a_playback_that_starts_after_the_gateway_is_found() {
        let _deadline = Deadline::start();
        let address = unused_address();
        let (gateway, _) = start_gateway_with(&TestSources::none(), quick_playback_slot(&address));

        let late = spawn_fake_playback(&address);
        assert_playback_ok(ask_playback(&gateway));
        late.stop();
    }

    #[test]
    fn a_core_slot_needs_a_valid_address_but_not_a_running_service() {
        let _deadline = Deadline::start();
        assert!(core_slot("playback", &unused_address()).is_ok());

        let error = core_slot("playback", "not an address")
            .err()
            .expect("the address cannot be dialled");
        assert!(
            error
                .to_string()
                .starts_with("Failed to connect to playback"),
            "{error}"
        );
    }

    #[test]
    fn the_slot_of_a_source_is_shared_by_every_request() {
        let sources = TestSources::new();
        sources.install("shared");
        let cache: SourceCache = Mutex::new(HashMap::new());
        let name = SourceName::new("shared").unwrap();
        let address = sources.source_address();

        let first = get_or_connect_source(&sources.dir, &address, &name, &cache).unwrap();
        let second = get_or_connect_source(&sources.dir, &address, &name, &cache).unwrap();

        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn service_and_source_slots_differ_only_in_how_long_they_wait_for_a_reply() {
        assert!(SOURCE_RECV_TIMEOUT > SERVICE_RECV_TIMEOUT);
        // Both fit a failed send, its retry and the reply wait in the budget the
        // service timeout documents.
        assert!(BACKEND_SEND_TIMEOUT * 2 < SERVICE_RECV_TIMEOUT);
    }

    /// Regression guard for a clean restart between requests. The proof for #111
    /// is `a_dead_dialer_is_replaced_and_the_exchange_retried` in `nng_transport`.
    #[test]
    fn playback_restart_between_requests_still_answers() {
        let _deadline = Deadline::start();
        let playback = nng_transport::unique_inproc("gw-playback");
        let first = spawn_fake_playback(&playback);
        let (address, _gateway) =
            start_gateway_with(&TestSources::none(), quick_playback_slot(&first.address));
        assert_playback_ok(ask_playback(&address));

        first.stop();
        let _second = spawn_fake_playback(&playback);
        assert_playback_ok(ask_playback(&address));
    }

    /// ADR-017: the gateway parses and re-serialises `Command`, so a variant
    /// it does not know (or knows differently) is dropped on the way.
    #[test]
    fn seek_and_get_transport_pass_through_the_gateway() {
        use media_protocol::{
            Command, Deck, PositionMs, Response, ResponseData, Transport, TransportStatus,
        };
        let _deadline = Deadline::start();
        let FakePlayback {
            address: playback,
            commands,
            ..
        } = spawn_fake_playback(&nng_transport::unique_inproc("gw-playback"));
        let address = start_gateway_with_playback(&playback);

        let seek = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::Seek {
                    deck: Deck::A,
                    position_ms: PositionMs::new(90_000),
                },
            },
        );
        assert!(
            matches!(
                seek,
                GatewayResponse::Playback {
                    response: Response::Ok {
                        data: Some(ResponseData::Transport(TransportStatus::Loaded { .. }))
                    }
                }
            ),
            "{seek:?}"
        );
        assert!(matches!(
            commands.recv().unwrap(),
            Command::Seek {
                deck: Deck::A,
                position_ms
            } if position_ms == PositionMs::new(90_000)
        ));

        let transport = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::GetTransport { deck: Deck::A },
            },
        );
        let GatewayResponse::Playback {
            response:
                Response::Ok {
                    data: Some(ResponseData::Transport(status)),
                },
        } = transport
        else {
            panic!("unexpected reply: {transport:?}");
        };
        assert!(matches!(
            status,
            TransportStatus::Loaded {
                transport: Transport::Playing,
                position_ms: Some(position),
                duration_ms: Some(duration),
                ..
            } if position == PositionMs::new(90_000) && duration == PositionMs::new(240_000)
        ));
        assert!(matches!(
            commands.recv().unwrap(),
            Command::GetTransport { deck: Deck::A }
        ));
    }

    /// ADR-031: `Preview` and `EndPreview` are new variants, so an old
    /// gateway would drop them as unknown.
    #[test]
    fn preview_and_end_preview_pass_through_the_gateway() {
        use media_protocol::{Command, ContentHash, Deck, Response};
        let _deadline = Deadline::start();
        let FakePlayback {
            address: playback,
            commands,
            ..
        } = spawn_fake_playback(&nng_transport::unique_inproc("gw-playback"));
        let address = start_gateway_with_playback(&playback);
        let hash = ContentHash::new(format!("sha256:{}", "b".repeat(64)));

        let preview = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::Preview {
                    deck: Deck::A,
                    hash: hash.clone(),
                    from_ms: None,
                    click: None,
                },
            },
        );
        assert!(
            matches!(
                preview,
                GatewayResponse::Playback {
                    response: Response::Ok { .. }
                }
            ),
            "{preview:?}"
        );
        assert!(matches!(
            commands.recv().unwrap(),
            Command::Preview { deck: Deck::A, hash: h, from_ms: None, click: None } if h == hash
        ));

        let end = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::EndPreview { deck: Deck::A },
            },
        );
        assert!(
            matches!(
                end,
                GatewayResponse::Playback {
                    response: Response::Ok { .. }
                }
            ),
            "{end:?}"
        );
        assert!(matches!(
            commands.recv().unwrap(),
            Command::EndPreview { deck: Deck::A }
        ));
    }

    /// ADR-065: `PreviewRecording` is a new variant, and a recording's `now` a
    /// new shape, so an old gateway would drop the one and fail on the other.
    #[test]
    fn preview_recording_and_a_recordings_now_pass_through_the_gateway() {
        use media_protocol::{Command, Deck, PlayRef, RecordingId, Response, ResponseData};
        let _deadline = Deadline::start();
        let FakePlayback {
            address: playback,
            commands,
            ..
        } = spawn_fake_playback(&nng_transport::unique_inproc("gw-playback"));
        let address = start_gateway_with_playback(&playback);
        let recording: RecordingId = RECORDING.parse().unwrap();

        let preview = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::PreviewRecording {
                    deck: Deck::A,
                    recording,
                },
            },
        );
        assert!(
            matches!(
                preview,
                GatewayResponse::Playback {
                    response: Response::Ok { .. }
                }
            ),
            "{preview:?}"
        );
        assert!(matches!(
            commands.recv().unwrap(),
            Command::PreviewRecording { deck: Deck::A, recording: r } if r == recording
        ));

        let now = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::NowPlaying,
            },
        );
        assert!(
            matches!(
                &now,
                GatewayResponse::Playback {
                    response: Response::Ok {
                        data: Some(ResponseData::NowPlaying(Some(PlayRef::Recording(r))))
                    }
                } if *r == recording
            ),
            "{now:?}"
        );
    }

    /// A preview's start position crosses the gateway to playback unchanged.
    #[test]
    fn a_preview_start_position_passes_through_the_gateway() {
        use media_protocol::{Command, ContentHash, Deck, PositionMs, Response};
        let _deadline = Deadline::start();
        let FakePlayback {
            address: playback,
            commands,
            ..
        } = spawn_fake_playback(&nng_transport::unique_inproc("gw-playback"));
        let address = start_gateway_with_playback(&playback);
        let hash = ContentHash::new(format!("sha256:{}", "b".repeat(64)));

        let preview = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::Preview {
                    deck: Deck::A,
                    hash: hash.clone(),
                    from_ms: Some(PositionMs::new(30_000)),
                    click: None,
                },
            },
        );
        assert!(
            matches!(
                preview,
                GatewayResponse::Playback {
                    response: Response::Ok { .. }
                }
            ),
            "{preview:?}"
        );
        assert!(matches!(
            commands.recv().unwrap(),
            Command::Preview { deck: Deck::A, hash: h, from_ms: Some(p), click: None }
                if h == hash && p == PositionMs::new(30_000)
        ));
    }

    /// A preview's click crosses the gateway to playback unchanged.
    #[test]
    fn a_preview_click_passes_through_the_gateway() {
        use media_protocol::{Click, Command, ContentHash, Deck, Response};
        let _deadline = Deadline::start();
        let FakePlayback {
            address: playback,
            commands,
            ..
        } = spawn_fake_playback(&nng_transport::unique_inproc("gw-playback"));
        let address = start_gateway_with_playback(&playback);
        let hash = ContentHash::new(format!("sha256:{}", "b".repeat(64)));
        let click = Click::try_new(250, 12_800, 4).unwrap();

        let preview = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::Preview {
                    deck: Deck::A,
                    hash: hash.clone(),
                    from_ms: None,
                    click: Some(click),
                },
            },
        );
        assert!(
            matches!(
                preview,
                GatewayResponse::Playback {
                    response: Response::Ok { .. }
                }
            ),
            "{preview:?}"
        );
        assert!(matches!(
            commands.recv().unwrap(),
            Command::Preview { deck: Deck::A, hash: h, click: Some(c), .. }
                if h == hash && c == click
        ));
    }

    /// `QueueInsert` is a new variant: an old gateway would drop it as
    /// unknown, so deploy the gateway before the console and CLI.
    #[test]
    fn queue_insert_passes_through_the_gateway() {
        use media_protocol::{Command, ContentHash, Deck, QueuePlace, Response, SourceName};
        let _deadline = Deadline::start();
        let FakePlayback {
            address: playback,
            commands,
            ..
        } = spawn_fake_playback(&nng_transport::unique_inproc("gw-playback"));
        let address = start_gateway_with_playback(&playback);
        let a = ContentHash::new(format!("sha256:{}", "a".repeat(64)));
        let b = ContentHash::new(format!("sha256:{}", "b".repeat(64)));

        let reply = ask(
            &address,
            &GatewayRequest::Playback {
                request: Command::QueueInsert {
                    at: QueuePlace::Next { deck: Deck::B },
                    entries: vec![
                        (a.clone(), SourceName::audio()),
                        (b.clone(), SourceName::audio()),
                    ],
                },
            },
        );
        assert!(
            matches!(
                reply,
                GatewayResponse::Playback {
                    response: Response::Ok { .. }
                }
            ),
            "{reply:?}"
        );
        let Command::QueueInsert { at, entries } = commands.recv().unwrap() else {
            panic!("expected the QueueInsert to arrive");
        };
        assert_eq!(at, QueuePlace::Next { deck: Deck::B });
        assert_eq!(
            entries.into_iter().map(|(h, _)| h).collect::<Vec<_>>(),
            vec![a, b]
        );
    }

    #[test]
    fn slow_source_does_not_delay_a_fast_one() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let slow_gate = Gate::new(false);
        spawn_fake_source(&sources, "slow", &slow_gate, 1);
        spawn_fake_source(&sources, "fast", &Gate::new(true), 1);
        let address = start_gateway(&sources);

        let slow_address = address.clone();
        let slow = std::thread::spawn(move || ping_source(&slow_address, "slow"));
        slow_gate.wait_in_flight(1);

        // The slow request is held at its source, yet the fast one is answered.
        assert_eq!(ping_source(&address, "fast"), "fast");
        assert!(!slow.is_finished(), "slow request finished before release");

        slow_gate.open();
        assert_eq!(slow.join().unwrap(), "slow");
    }

    #[test]
    fn concurrent_requests_to_one_backend_run_in_parallel_and_reach_their_requesters() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let gate = Gate::new(false);
        spawn_fake_source(&sources, "a", &gate, 8);
        spawn_fake_source(&sources, "b", &gate, 8);
        let address = start_gateway(&sources);

        let clients: Vec<_> = ["a", "b", "a", "b", "a", "b"]
            .into_iter()
            .map(|name| {
                let address = address.clone();
                std::thread::spawn(move || (name, ping_source(&address, name)))
            })
            .collect();
        // All six are held at the sources at the same time: none waits for another.
        gate.wait_in_flight(6);
        gate.open();
        for client in clients {
            let (asked, answered) = client.join().unwrap();
            assert_eq!(asked, answered, "reply went to the wrong requester");
        }
    }

    #[test]
    fn list_sources_omits_a_hung_source_after_the_short_ping_timeout() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let hung_gate = Gate::new(false);
        spawn_fake_source(&sources, "hung", &hung_gate, 1);
        spawn_fake_source(&sources, "live", &Gate::new(true), 1);
        let address = start_gateway(&sources);

        let started = std::time::Instant::now();
        let reply = ask(&address, &GatewayRequest::ListSources);
        hung_gate.open();

        match reply {
            GatewayResponse::Sources { names } => {
                let names: Vec<_> = names.iter().map(|n| n.as_str().to_string()).collect();
                assert_eq!(names, ["live"]);
            }
            other => panic!("unexpected reply: {other:?}"),
        }
        // Waiting out the 60s source timeout instead of the ping timeout would blow this.
        assert!(started.elapsed() < SOURCE_RECV_TIMEOUT / 2);
    }

    #[test]
    fn a_source_reply_budget_is_the_request_clamped_or_the_default_when_unstated() {
        let secs = Duration::from_secs;
        let stated = |s| Some(ReplyBudget::new(secs(s)));
        let (default, cap) = (secs(60), secs(600));
        assert_eq!(source_reply_budget(None, default, cap), default);
        assert_eq!(source_reply_budget(stated(5), default, cap), secs(5));
        assert_eq!(source_reply_budget(stated(300), default, cap), secs(300));
        assert_eq!(source_reply_budget(stated(9_000), default, cap), cap);
    }

    #[test]
    fn the_default_source_wait_is_within_the_cap() {
        assert!(SOURCE_RECV_TIMEOUT <= MAX_SOURCE_REPLY);
    }

    /// A client that states a short budget is answered with an error at that budget,
    /// not after the gateway's default wait.
    #[test]
    fn a_stated_budget_bounds_the_wait_for_a_source_that_never_answers() {
        let _deadline = Deadline::start();
        let sources = TestSources::new();
        let gate = Gate::new(false);
        spawn_fake_source(&sources, "silent", &gate, 1);
        let address = start_gateway(&sources);

        let request = GatewayRequest::source_within(
            SourceName::new("silent").unwrap(),
            &SourceRequest::Ping,
            Duration::from_millis(50),
        );
        let started = std::time::Instant::now();
        let reply = ask(&address, &request);
        gate.open();

        match reply {
            GatewayResponse::Error { message } => {
                assert!(message.contains("source 'silent'"), "{message}")
            }
            other => panic!("unexpected reply: {other:?}"),
        }
        assert!(started.elapsed() < SOURCE_RECV_TIMEOUT / 2);
    }

    #[test]
    fn identity_uses_given_id_and_name() {
        let id = build_identity(Some("mdma-stage"), Some("Stage Pi"));
        assert_eq!(id.id.as_deref(), Some("mdma-stage"));
        assert_eq!(id.name.as_deref(), Some("Stage Pi"));
        assert_eq!(id.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(id.proto, IDENTITY_PROTO);
    }

    #[test]
    fn identity_is_none_when_not_configured() {
        let id = build_identity(None, None);
        assert_eq!(id.id, None);
        assert_eq!(id.name, None);
        let id = build_identity(Some(""), Some(""));
        assert_eq!(id.id, None);
        assert_eq!(id.name, None);
    }

    // A flag wins over the variable, so the environment cannot change this. What the
    // variables give is tested on the real binary, in `tests/node_identity_env.rs`.
    #[test]
    fn args_parse_node_flags() {
        let args = Args::parse_from(["mdma-gateway", "--node-id", "a", "--node-name", "b"]);
        assert_eq!(args.node_id.as_deref(), Some("a"));
        assert_eq!(args.node_name.as_deref(), Some("b"));
    }
}

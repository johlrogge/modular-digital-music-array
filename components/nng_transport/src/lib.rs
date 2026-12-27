//! NNG Transport utilities
//!
//! Shared NNG connection logic with hostname resolution for mDNS (.local) support.

mod req_slot;

pub use req_slot::{BlockingContext, ReqSlot};

use std::path::PathBuf;
use std::time::Duration;
use thiserror::Error;

use nng::options::protocol::reqrep::ResendTime;
use nng::options::{Options, RecvTimeout, SendTimeout};

/// Default send/receive timeout for NNG Req0 client sockets.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors that can occur during connection.
#[derive(Debug, Error)]
pub enum ConnectionError {
    #[error("NNG error: {0}")]
    Nng(#[from] nng::Error),

    /// Dialing `address` failed. The Display text carries the cause, so the
    /// variant deliberately has no `#[source]`: a chain walker (hicli joins the
    /// eyre chain with ": ") would otherwise print the cause twice.
    #[error("{address}: {cause}")]
    Dial { address: String, cause: nng::Error },

    /// Setting a socket timeout option (`send` or `recv`) failed.
    #[error("failed to set socket {option} timeout: {cause}")]
    SocketOption {
        option: &'static str,
        cause: nng::Error,
    },

    #[error("DNS resolution failed: {0}")]
    DnsResolution(String),
}

/// Connect to an NNG address with hostname resolution.
///
/// Supports both IPC (`ipc:///path/to/socket`) and TCP (`tcp://host:port`).
/// For TCP addresses with hostnames, resolves to IPv4 using:
/// - avahi D-Bus (`org.freedesktop.Avahi.Server.ResolveHostName`) for mDNS (.local) hostnames
/// - Standard DNS for other hostnames
///
/// # Examples
///
/// ```no_run
/// use nng_transport::connect;
///
/// // IPC connection
/// let socket = connect("ipc:///run/mdma/library.sock")?;
///
/// // TCP with mDNS hostname
/// let socket = connect("tcp://mdma-909.local:5555")?;
///
/// // TCP with IP address
/// let socket = connect("tcp://192.168.0.171:5555")?;
/// # Ok::<(), nng_transport::ConnectionError>(())
/// ```
pub fn connect(address: &str) -> Result<nng::Socket, ConnectionError> {
    let socket = new_req_socket(Some(DEFAULT_TIMEOUT))?;
    dial(&socket, address, false)?;
    Ok(socket)
}

/// Like [`connect`], but the dial does not wait for the connection.
///
/// The dial happens in the background and every later request is bounded by
/// `timeout`: sending fails with a timeout if no connection is up in time, and
/// so does waiting for the reply. Use it to probe whether a node answers.
///
/// Only an IP address (or IPC path) keeps this call free of waiting: a
/// hostname in a `tcp://` address is still resolved synchronously first, which
/// can block.
pub fn connect_with_timeout(
    address: &str,
    timeout: Duration,
) -> Result<nng::Socket, ConnectionError> {
    let socket = new_req_socket(Some(timeout))?;
    dial(&socket, address, true)?;
    Ok(socket)
}

/// Like [`connect`] (the dial waits, so an unreachable address fails here at once), but a reply
/// may take `request_timeout` instead of [`DEFAULT_TIMEOUT`]. Sending keeps the default: it is
/// the wait for a connection, which a slow operation does not lengthen.
pub fn connect_with_request_timeout(
    address: &str,
    request_timeout: Duration,
) -> Result<nng::Socket, ConnectionError> {
    let socket = connect(address)?;
    socket
        .set_opt::<RecvTimeout>(Some(request_timeout))
        .map_err(|cause| ConnectionError::SocketOption {
            option: "recv",
            cause,
        })?;
    Ok(socket)
}

/// The constructor of Req0 sockets for [`connect`] and [`connect_with_timeout`]
/// (a [`ReqSlot`] adds its own options on top). `timeout` bounds send and receive
/// on the socket itself; `None` leaves them to the caller (a slot sets them per
/// operation on an `Aio`).
pub(crate) fn new_req_socket(timeout: Option<Duration>) -> Result<nng::Socket, ConnectionError> {
    let socket = bare_req_socket()?;
    if let Some(timeout) = timeout {
        socket
            .set_opt::<SendTimeout>(Some(timeout))
            .map_err(|cause| ConnectionError::SocketOption {
                option: "send",
                cause,
            })?;
        socket
            .set_opt::<RecvTimeout>(Some(timeout))
            .map_err(|cause| ConnectionError::SocketOption {
                option: "recv",
                cause,
            })?;
    }
    Ok(socket)
}

/// A Req0 socket that never resends: NNG would resend an unanswered request
/// after 60s, and a slow operation could then run twice. Failure is reported
/// through the timeout of whoever sends.
pub(crate) fn bare_req_socket() -> Result<nng::Socket, nng::Error> {
    let socket = nng::Socket::new(nng::Protocol::Req0)?;
    socket.set_opt::<ResendTime>(None)?;
    Ok(socket)
}

fn dial(socket: &nng::Socket, address: &str, background: bool) -> Result<(), ConnectionError> {
    let resolved_address = resolve_tcp_hostname(address)?;
    let result = if background {
        socket.dial_async(&resolved_address)
    } else {
        socket.dial(&resolved_address)
    };
    result.map_err(|cause| ConnectionError::Dial {
        address: address.to_string(),
        cause,
    })
}

/// Resolve `host` to an IPv4 address string using the project's resolution
/// order: avahi-resolve subprocess for `.local` hostnames, std resolver
/// otherwise, with disk-backed cache.
///
/// If `host` already looks like an IPv4 address (digits and dots only), it is
/// returned unchanged.
///
/// # Errors
///
/// Returns [`ConnectionError::DnsResolution`] when neither avahi nor std
/// resolver can find the host and there is no cached result.
pub fn resolve_hostname_to_ipv4(host: &str) -> Result<String, ConnectionError> {
    resolve_hostname_to_ipv4_fresh(host).or_else(|e| read_cached_ip(host).ok_or(e))
}

/// Like [`resolve_hostname_to_ipv4`] but never falls back to the disk cache.
///
/// Use this to check whether a name still resolves, where a stale cached
/// address would hide a dead one. A successful lookup still refreshes the cache.
///
/// # Errors
///
/// Returns [`ConnectionError::DnsResolution`] when neither avahi nor the std
/// resolver can find the host.
pub fn resolve_hostname_to_ipv4_fresh(host: &str) -> Result<String, ConnectionError> {
    // If host already looks like an IP address, pass through
    if host.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Ok(host.to_string());
    }

    // For .local hostnames, use avahi D-Bus for mDNS (Linux) or fall through to std (macOS)
    let resolved = if host.ends_with(".local") {
        avahi_platform::resolve(host).or_else(|| resolve_with_std(host))
    } else {
        resolve_with_std(host)
    };

    match resolved {
        Some(ip) => {
            write_cached_ip(host, &ip);
            Ok(ip)
        }
        None => Err(ConnectionError::DnsResolution(format!(
            "No IPv4 address found for {}",
            host
        ))),
    }
}

/// Resolve hostname in TCP addresses to IPv4.
///
/// NNG doesn't handle DNS resolution, so we need to resolve hostnames
/// before passing the address to NNG.
///
/// Transforms `tcp://hostname:port` to `tcp://ip:port`.
/// IPC addresses are passed through unchanged.
pub fn resolve_tcp_hostname(address: &str) -> Result<String, ConnectionError> {
    // Only process TCP addresses
    let Some(rest) = address.strip_prefix("tcp://") else {
        return Ok(address.to_string());
    };

    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, p),
        None => return Ok(address.to_string()),
    };

    let ip = resolve_hostname_to_ipv4(host)?;
    Ok(format!("tcp://{}:{}", ip, port))
}

fn cache_path() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("mdma").join("dns-cache"))
}

fn read_cached_ip(host: &str) -> Option<String> {
    read_cached_ip_from(host, cache_path()?)
}

fn read_cached_ip_from(host: &str, path: PathBuf) -> Option<String> {
    let content = std::fs::read_to_string(&path).ok()?;
    content.lines().find_map(|line| {
        let (h, ip) = line.split_once('\t')?;
        if h == host {
            Some(ip.to_string())
        } else {
            None
        }
    })
}

fn write_cached_ip(host: &str, ip: &str) {
    let Some(path) = cache_path() else { return };
    write_cached_ip_to(host, ip, path);
}

fn write_cached_ip_to(host: &str, ip: &str, path: PathBuf) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut entries: Vec<(String, String)> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (h, i) = line.split_once('\t')?;
            Some((h.to_string(), i.to_string()))
        })
        .filter(|(h, _)| h != host)
        .collect();
    entries.push((host.to_string(), ip.to_string()));
    let content: String = entries
        .iter()
        .map(|(h, i)| format!("{}\t{}", h, i))
        .collect::<Vec<_>>()
        .join("\n");
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, &content).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Platform-specific avahi resolution via D-Bus (Linux) or no-op stub (other).
#[cfg(target_os = "linux")]
mod avahi_platform {
    use zbus::blocking::Connection;
    use zbus::proxy;

    /// Avahi D-Bus interface constants.
    /// AVAHI_IF_UNSPEC = -1, AVAHI_PROTO_UNSPEC = -1, AVAHI_PROTO_INET = 0
    const IF_UNSPEC: i32 = -1;
    const PROTO_UNSPEC: i32 = -1;
    const PROTO_INET: i32 = 0;
    const FLAGS_NONE: u32 = 0;

    #[proxy(
        interface = "org.freedesktop.Avahi.Server",
        default_service = "org.freedesktop.Avahi",
        default_path = "/"
    )]
    trait AvahiServer {
        /// ResolveHostName(interface i, protocol i, name s, aprotocol i, flags u)
        /// Returns: (interface i, protocol i, name s, aprotocol i, address s, flags u)
        ///
        /// Signature confirmed from avahi D-Bus specification:
        /// https://avahi.org/doxygen/html/
        /// and `dbus-send --system --print-reply --dest=org.freedesktop.Avahi /
        ///   org.freedesktop.DBus.Introspectable.Introspect`
        fn resolve_host_name(
            &self,
            interface: i32,
            protocol: i32,
            name: &str,
            aprotocol: i32,
            flags: u32,
        ) -> zbus::Result<(i32, i32, String, i32, String, u32)>;
    }

    /// Resolve a `.local` hostname via the avahi-daemon D-Bus service.
    ///
    /// Returns the IPv4 address string on success, or `None` if:
    /// - avahi-daemon is not running
    /// - the hostname cannot be resolved
    /// - any D-Bus error occurs
    pub fn resolve(host: &str) -> Option<String> {
        let conn = Connection::system().ok()?;
        let proxy = AvahiServerProxyBlocking::new(&conn).ok()?;
        let resp = proxy
            .resolve_host_name(IF_UNSPEC, PROTO_UNSPEC, host, PROTO_INET, FLAGS_NONE)
            .ok()?;
        // The 5th field (index 4) of the returned tuple is the resolved address.
        Some(resp.4)
    }
}

#[cfg(not(target_os = "linux"))]
mod avahi_platform {
    /// On non-Linux platforms (macOS, etc.), avahi is not available.
    /// `.local` resolution falls through to the standard library, which
    /// works natively via mDNSResponder on macOS.
    pub fn resolve(_host: &str) -> Option<String> {
        None
    }
}

/// Resolve using standard library (for regular DNS)
fn resolve_with_std(host: &str) -> Option<String> {
    use std::net::ToSocketAddrs;

    let socket_addr = format!("{}:0", host);
    socket_addr
        .to_socket_addrs()
        .ok()?
        .find(|addr| addr.is_ipv4())
        .map(|addr| addr.ip().to_string())
}

/// A fresh in-process address for a test (ADR-056): `inproc://<tag>-<n>`, where `n` counts
/// up across the whole process. inproc names are global to the process, so every test
/// takes its own; `tag` only makes a failing test's address readable.
#[cfg(any(test, feature = "test-support"))]
pub fn unique_inproc(tag: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("inproc://{tag}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Where on-disk test sockets live (ADR-056). Every test that keeps a real ipc socket on
/// disk takes its directory from here, so the sockets end up in one place that only MDMA
/// tests write to and that a run can sweep of the leftovers of dead runs at its start
/// (`scripts/ci/socket-sweep.ts`).
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::path::PathBuf;

    /// The root of all test socket dirs: `$TMPDIR/mdma-ts-<uid>` (`/tmp` without
    /// `TMPDIR`). Kept short: a unix socket path may only be about 107 bytes. The name
    /// is mirrored in `scripts/ci/socket-sweep.ts`.
    pub fn socket_root() -> PathBuf {
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        std::env::temp_dir().join(format!("mdma-ts-{uid}"))
    }

    /// A fresh directory for a test's ipc sockets, `<root>/<pid>-<tag>-<random>/`, removed
    /// when dropped (also on unwind). The pid tells the sweeper a live run from a dead
    /// one. `tag` only makes a leftover readable; keep it short.
    pub fn socket_dir(tag: &str) -> tempfile::TempDir {
        let root = socket_root();
        std::fs::create_dir_all(&root).expect("create the test socket root");
        tempfile::Builder::new()
            .prefix(&format!("{}-{tag}-", std::process::id()))
            .rand_bytes(4)
            .tempdir_in(&root)
            .expect("create a test socket dir")
    }
}

/// Send a request and receive a response over an existing NNG socket.
///
/// This is the shared serialize→send→recv→deserialize pattern used by all NNG clients.
/// The caller is responsible for connecting the socket with [`connect`].
///
/// # Errors
///
/// Returns [`NngClientError`] on serialization failure, NNG send/recv error,
/// or deserialization failure.
///
/// # Examples
///
/// ```no_run
/// use nng_transport::{connect, request_response, NngClientError};
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Serialize)]
/// struct Ping;
///
/// #[derive(Deserialize)]
/// struct Pong;
///
/// let socket = connect("ipc:///run/mdma/library.sock")?;
/// let _pong: Pong = request_response(&socket, &Ping)?;
/// # Ok::<(), NngClientError>(())
/// ```
pub fn request_response<Req, Resp>(
    socket: &nng::Socket,
    request: &Req,
) -> Result<Resp, NngClientError>
where
    Req: serde::Serialize,
    Resp: serde::de::DeserializeOwned,
{
    let data = serde_json::to_vec(request)?;
    let msg = nng::Message::from(&data[..]);
    socket.send(msg).map_err(|(_, e)| NngClientError::Nng(e))?;
    let response_msg = socket.recv()?;
    let response: Resp = serde_json::from_slice(&response_msg)?;
    Ok(response)
}

/// A connected socket that clones share.
///
/// A Req0 socket has one request in flight: a second `send` cancels the first,
/// so two threads on one socket can receive each other's replies. The lock is
/// held from send to receive, so a clone is as safe to use from another thread
/// as the original.
///
/// The socket also remembers, for all its clones, that a request found the node
/// unreachable (see [`NngClientError::is_unreachable`]). That is where the
/// transport says so: whoever holds the connection (the `Node`) asks with
/// [`SharedSocket::take_unreachable`] and stops using a connection that went dead.
#[derive(Clone)]
pub struct SharedSocket {
    socket: std::sync::Arc<std::sync::Mutex<nng::Socket>>,
    /// Why the last request that found the node unreachable failed, until taken.
    unreachable: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

impl SharedSocket {
    pub fn new(socket: nng::Socket) -> Self {
        Self {
            socket: std::sync::Arc::new(std::sync::Mutex::new(socket)),
            unreachable: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// [`connect`], shared.
    pub fn connect(address: &str) -> Result<Self, ConnectionError> {
        connect(address).map(Self::new)
    }

    /// [`connect_with_timeout`], shared.
    pub fn connect_with_timeout(address: &str, timeout: Duration) -> Result<Self, ConnectionError> {
        connect_with_timeout(address, timeout).map(Self::new)
    }

    /// [`connect_with_request_timeout`], shared.
    pub fn connect_with_request_timeout(
        address: &str,
        request_timeout: Duration,
    ) -> Result<Self, ConnectionError> {
        connect_with_request_timeout(address, request_timeout).map(Self::new)
    }

    /// [`request_response`] with the socket locked from send to receive.
    pub fn request_response<Req, Resp>(&self, request: &Req) -> Result<Resp, NngClientError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        // A panic while holding the lock leaves at most an unanswered request,
        // which the next send cancels.
        let socket = self.socket.lock().unwrap_or_else(|p| p.into_inner());
        let result = request_response(&socket, request);
        if let Err(error) = &result {
            if error.is_unreachable() {
                *self.unreachable.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(error.to_string());
            }
        }
        result
    }

    /// [`SharedSocket::request_response`], waiting `recv_timeout` for this one reply
    /// instead of the socket's own. The socket's reply timeout is back as it was
    /// afterwards, for every clone.
    pub fn request_response_within<Req, Resp>(
        &self,
        request: &Req,
        recv_timeout: Duration,
    ) -> Result<Resp, NngClientError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let socket = self.socket.lock().unwrap_or_else(|p| p.into_inner());
        let own = socket.get_opt::<RecvTimeout>()?;
        socket.set_opt::<RecvTimeout>(Some(recv_timeout))?;
        let result = request_response(&socket, request);
        socket.set_opt::<RecvTimeout>(own)?;
        if let Err(error) = &result {
            if error.is_unreachable() {
                *self.unreachable.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(error.to_string());
            }
        }
        result
    }

    /// Why a request found the node unreachable since this was last asked, if one
    /// did. Asking clears it: the caller is expected to act on it (drop the
    /// connection), so it is told once.
    pub fn take_unreachable(&self) -> Option<String> {
        self.unreachable
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// Whether `other` is a clone of this socket.
    pub fn is_same_socket(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.socket, &other.socket)
    }
}

/// Shared NNG client error type for use across all NNG-based clients.
///
/// Covers the common error cases: failed connection, NNG transport errors,
/// JSON serialization errors, and service-level errors (e.g. command rejected).
#[derive(Debug, thiserror::Error)]
pub enum NngClientError {
    #[error(transparent)]
    Connection(#[from] ConnectionError),

    #[error("nng error: {0}")]
    Nng(#[from] nng::Error),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("service error: {0}")]
    Service(String),

    /// The gateway is reachable but could not reach the service behind it, for now (it is down,
    /// restarting or did not reply in time): the gateway's own words. A transport failure of the
    /// service, not a fault in it; nothing about the node itself, so not [`Self::is_unreachable`].
    #[error("{0}")]
    ServiceUnreachable(String),

    /// The service understood the command and said no (a playback `Response::Err`), as opposed
    /// to `Service`: a gateway that did not understand it, or an answer of the wrong kind.
    #[error("service error: {0}")]
    Refused(String),
}

impl NngClientError {
    /// Whether the node could not be reached: the request timed out, or the
    /// connection was refused, reset or closed. The one classification of
    /// "unreachable" for every client; a service's own refusal or a request that
    /// could not be serialised says nothing about the node.
    pub fn is_unreachable(&self) -> bool {
        let unreachable = |cause: &nng::Error| {
            matches!(
                cause,
                nng::Error::TimedOut
                    | nng::Error::ConnectionRefused
                    | nng::Error::ConnectionReset
                    | nng::Error::Closed
            )
        };
        match self {
            NngClientError::Nng(cause) => unreachable(cause),
            NngClientError::Connection(ConnectionError::Nng(cause))
            | NngClientError::Connection(ConnectionError::Dial { cause, .. }) => unreachable(cause),
            NngClientError::Connection(_)
            | NngClientError::Serialization(_)
            | NngClientError::Service(_)
            | NngClientError::ServiceUnreachable(_)
            | NngClientError::Refused(_) => false,
        }
    }
}

/// Why a [`ReqSlot`] exchange failed: the request was not taken, or its reply
/// did not come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExchangeError {
    Send(nng::Error),
    Recv(nng::Error),
}

impl ExchangeError {
    /// Whether the connection itself looks broken, so a [`ReqSlot`] must
    /// *replace* it. A reply that merely took too long (`TimedOut`) says nothing
    /// about the connection; any failed send does.
    ///
    /// Not the same question as [`NngClientError::is_unreachable`], which decides
    /// what to *report*: there a timeout counts, because the caller got no answer.
    pub fn is_connection_failure(&self) -> bool {
        matches!(
            self,
            ExchangeError::Send(_)
                | ExchangeError::Recv(nng::Error::Closed | nng::Error::ConnectionReset)
        )
    }

    /// The NNG error underneath.
    pub fn cause(&self) -> nng::Error {
        match self {
            ExchangeError::Send(cause) | ExchangeError::Recv(cause) => *cause,
        }
    }
}

impl std::fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExchangeError::Send(e) => write!(f, "send failed: {}", e),
            ExchangeError::Recv(e) => write!(f, "recv failed: {}", e),
        }
    }
}

impl std::error::Error for ExchangeError {}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;
    use std::time::Instant;

    fn temp_cache_path(dir: &std::path::Path) -> PathBuf {
        dir.join("mdma").join("dns-cache")
    }

    #[test]
    fn unique_inproc_addresses_differ_across_threads() {
        let threads: Vec<_> = (0..8)
            .map(|_| std::thread::spawn(|| (0..50).map(|_| unique_inproc("t")).collect::<Vec<_>>()))
            .collect();
        let all: Vec<String> = threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect();
        let distinct: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(distinct.len(), all.len());
        assert!(all.iter().all(|a| a.starts_with("inproc://t-")));
    }

    #[test]
    fn a_req_rep_pair_works_over_a_unique_inproc_address() {
        let addr = unique_inproc("echo");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();
        let echo = std::thread::spawn(move || {
            let request = server.recv().unwrap();
            server.send(request).map_err(|(_, e)| e).unwrap();
            server
        });

        let client = connect(&addr).unwrap();
        let reply: String = request_response(&client, &"ping".to_string()).unwrap();

        assert_eq!(reply, "ping");
        let _server = echo.join().unwrap();
    }

    #[test]
    fn a_socket_dir_is_made_under_the_socket_root_and_named_after_the_pid_and_tag() {
        let dir = test_support::socket_dir("probe");
        let root = test_support::socket_root();
        assert_eq!(dir.path().parent().unwrap(), root);
        let name = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            name.starts_with(&format!("{}-probe-", std::process::id())),
            "{name}"
        );
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("mdma-ts-"));
    }

    /// Unix socket paths hold about 107 bytes: under the leak guard's TMPDIR (about 20
    /// bytes) a socket dir and a typical socket name must stay well below that.
    #[test]
    fn a_socket_path_stays_well_under_the_unix_limit_under_a_20_byte_tmpdir() {
        let dir = test_support::socket_dir("gw-src");
        let root = test_support::socket_root();
        let under_root = dir.path().strip_prefix(root.parent().unwrap()).unwrap();
        let path = format!(
            "/tmp/mdma-tl.AbCdEf/{}/{}",
            under_root.display(),
            "x".repeat(20)
        );
        assert!(path.len() < 90, "{} bytes: {path}", path.len());
    }

    #[test]
    fn a_socket_dir_is_removed_when_dropped() {
        let dir = test_support::socket_dir("drop");
        let path = dir.path().to_path_buf();
        assert!(path.is_dir());
        drop(dir);
        assert!(!path.exists());
    }

    /// The transport contract over a real ipc socket (everything else runs inproc).
    #[test]
    fn a_req_rep_pair_works_over_a_real_ipc_socket() {
        let dir = test_support::socket_dir("smoke");
        let addr = format!("ipc://{}/smoke.sock", dir.path().display());
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();
        let echo = std::thread::spawn(move || {
            let request = server.recv().unwrap();
            server.send(request).map_err(|(_, e)| e).unwrap();
            server
        });

        let client = connect(&addr).unwrap();
        let reply: String = request_response(&client, &"ping".to_string()).unwrap();

        assert_eq!(reply, "ping");
        let _server = echo.join().unwrap();
    }

    #[test]
    fn req_sockets_never_resend_requests() {
        let socket = new_req_socket(Some(Duration::from_secs(60))).unwrap();
        assert_eq!(socket.get_opt::<ResendTime>().unwrap(), None);
    }

    #[test]
    fn clones_of_a_shared_socket_get_their_own_replies() {
        let addr = unique_inproc("echo-clones");
        // Echoes each request after a delay that makes the replies overlap.
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();
        let echo = std::thread::spawn(move || {
            for _ in 0..2 {
                let request = server.recv().unwrap();
                std::thread::sleep(Duration::from_millis(150));
                server.send(request).map_err(|(_, e)| e).unwrap();
            }
            // Handed back to the test: nng_close discards replies still queued,
            // so the socket must outlive the askers' receive.
            server
        });

        let client = SharedSocket::connect(&addr).unwrap();
        let askers: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|word| {
                let client = client.clone();
                std::thread::spawn(move || {
                    let reply: String = client.request_response(&word.to_string()).unwrap();
                    (word, reply)
                })
            })
            .collect();
        for asker in askers {
            let (word, reply) = asker.join().unwrap();
            assert_eq!(reply, word);
        }
        let _server = echo.join().unwrap();
        assert!(client.is_same_socket(&client.clone()));
    }

    #[test]
    fn nng_client_error_from_connection_error() {
        let conn_err = ConnectionError::Dial {
            address: "ipc:///run/x.sock".to_string(),
            cause: nng::Error::ConnectionRefused,
        };
        let client_err: NngClientError = conn_err.into();
        assert_eq!(
            client_err.to_string(),
            "ipc:///run/x.sock: Connection refused"
        );
    }

    #[test]
    fn dial_failure_reports_the_cause_once() {
        use std::error::Error;
        let addr = unique_inproc("none");
        let err = connect(&addr).unwrap_err();
        assert!(matches!(err, ConnectionError::Dial { .. }));
        assert_eq!(err.to_string(), format!("{addr}: Connection refused"));
        assert!(err.source().is_none(), "the cause is in the Display text");
    }

    #[test]
    fn timeouts_refusals_resets_and_closes_are_unreachable_and_nothing_else_is() {
        for cause in [
            nng::Error::TimedOut,
            nng::Error::ConnectionRefused,
            nng::Error::ConnectionReset,
            nng::Error::Closed,
        ] {
            assert!(NngClientError::Nng(cause).is_unreachable(), "{cause:?}");
        }
        let dial = ConnectionError::Dial {
            address: "tcp://x:1".to_string(),
            cause: nng::Error::ConnectionRefused,
        };
        assert!(NngClientError::from(dial).is_unreachable());

        let not_json = serde_json::from_str::<u8>("x").unwrap_err();
        assert!(!NngClientError::Serialization(not_json).is_unreachable());
        assert!(!NngClientError::Service("no".to_string()).is_unreachable());
        // The gateway answered: the node is there, only a service behind it is not.
        let behind = "library service unreachable: recv failed: Timed out".to_string();
        assert!(!NngClientError::ServiceUnreachable(behind).is_unreachable());
        assert!(!NngClientError::Nng(nng::Error::Canceled).is_unreachable());
    }

    /// A request that times out is remembered by every clone, once.
    #[test]
    fn a_timed_out_request_is_recorded_for_the_clones_and_taken_once() {
        let addr = unique_inproc("sticky");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();
        let socket = SharedSocket::connect_with_timeout(&addr, Duration::from_millis(150)).unwrap();
        let clone = socket.clone();
        assert_eq!(clone.take_unreachable(), None, "nothing has failed yet");

        let reply: Result<String, _> = socket.request_response(&"ping".to_string());

        assert!(reply
            .expect_err("the server never answers")
            .is_unreachable());
        assert!(clone.take_unreachable().is_some());
        assert_eq!(socket.take_unreachable(), None, "told once");
        drop(server);
    }

    #[test]
    fn nng_client_error_service_variant() {
        let err = NngClientError::Service("rejected".to_string());
        assert!(err.to_string().contains("rejected"));
    }

    #[test]
    fn resolve_ipv4_address_passes_through() {
        let ip = "192.168.0.1";
        assert_eq!(resolve_hostname_to_ipv4(ip).unwrap(), ip);
    }

    #[test]
    fn connect_with_timeout_gives_up_on_dead_address() {
        let started = Instant::now();
        let socket = connect_with_timeout("tcp://127.0.0.1:1", Duration::from_millis(300)).unwrap();
        let sent = socket.send(nng::Message::from(&b"ping"[..]));
        assert!(sent.is_err(), "nothing listens on port 1");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn connect_with_timeout_bounds_waiting_for_a_reply() {
        let addr = unique_inproc("silent");
        // A server that accepts requests and never answers.
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();

        let socket = connect_with_timeout(&addr, Duration::from_millis(200)).unwrap();
        socket
            .send(nng::Message::from(&b"ping"[..]))
            .expect("request is accepted by the silent server");
        let started = Instant::now();
        assert!(socket.recv().is_err(), "no reply was ever sent");
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(server);
    }

    #[test]
    fn a_request_within_a_budget_gives_up_at_the_budget_and_restores_the_socket_timeout() {
        let addr = unique_inproc("within");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();

        let own = Duration::from_secs(120);
        let shared = SharedSocket::connect_with_request_timeout(&addr, own).unwrap();
        let started = Instant::now();
        let result: Result<serde_json::Value, _> =
            shared.request_response_within(&"ping", Duration::from_millis(100));
        assert!(
            matches!(result, Err(NngClientError::Nng(nng::Error::TimedOut))),
            "{result:?}"
        );
        assert!(started.elapsed() < own / 2);
        let restored = shared
            .socket
            .lock()
            .unwrap()
            .get_opt::<RecvTimeout>()
            .unwrap();
        assert_eq!(restored, Some(own));
        drop(server);
    }

    #[test]
    fn fresh_resolve_ipv4_address_passes_through() {
        assert_eq!(
            resolve_hostname_to_ipv4_fresh("192.168.0.1").unwrap(),
            "192.168.0.1"
        );
    }

    #[test]
    fn fresh_resolve_localhost_returns_loopback() {
        let result = resolve_hostname_to_ipv4_fresh("localhost").unwrap();
        assert!(result.starts_with("127."), "got {}", result);
    }

    #[test]
    fn fresh_resolve_unknown_host_is_an_error() {
        // `.invalid` never resolves (RFC 2606), whatever the cache holds.
        assert!(resolve_hostname_to_ipv4_fresh("no-such-node.invalid").is_err());
    }

    #[test]
    fn resolve_localhost_returns_loopback() {
        let result = resolve_hostname_to_ipv4("localhost").unwrap();
        assert!(
            result.starts_with("127."),
            "expected loopback, got {}",
            result
        );
    }

    #[test]
    fn ipc_address_unchanged() {
        let addr = "ipc:///run/mdma/test.sock";
        assert_eq!(resolve_tcp_hostname(addr).unwrap(), addr);
    }

    #[test]
    fn tcp_ip_address_unchanged() {
        let addr = "tcp://192.168.0.1:5555";
        assert_eq!(resolve_tcp_hostname(addr).unwrap(), addr);
    }

    #[test]
    fn tcp_localhost_resolved() {
        let addr = "tcp://localhost:5555";
        let resolved = resolve_tcp_hostname(addr).unwrap();
        assert!(resolved.starts_with("tcp://127."));
    }

    #[test]
    fn cache_write_and_read_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = temp_cache_path(tmp.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        write_cached_ip_to("myhost.local", "192.168.1.42", path.clone());
        let result = read_cached_ip_from("myhost.local", path);
        assert_eq!(result, Some("192.168.1.42".to_string()));
    }

    #[test]
    fn cache_miss_returns_none() {
        let tmp = tempfile::tempdir().unwrap();
        let path = temp_cache_path(tmp.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        write_cached_ip_to("other.local", "10.0.0.1", path.clone());
        let result = read_cached_ip_from("missing.local", path);
        assert_eq!(result, None);
    }

    #[test]
    fn cache_overwrite_same_host() {
        let tmp = tempfile::tempdir().unwrap();
        let path = temp_cache_path(tmp.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        write_cached_ip_to("myhost.local", "192.168.1.1", path.clone());
        write_cached_ip_to("myhost.local", "192.168.1.99", path.clone());
        let result = read_cached_ip_from("myhost.local", path);
        assert_eq!(result, Some("192.168.1.99".to_string()));
    }

    #[test]
    fn connect_configures_send_and_recv_timeouts() {
        // Bind a Rep0 server so connect()'s blocking dial() can succeed.
        let addr = unique_inproc("timeouts");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();

        let client = connect(&addr).expect("should connect to local server");

        // Verify connect() configured both timeout options.
        let send_timeout = client.get_opt::<SendTimeout>().unwrap();
        let recv_timeout = client.get_opt::<RecvTimeout>().unwrap();
        assert_eq!(send_timeout, Some(DEFAULT_TIMEOUT));
        assert_eq!(recv_timeout, Some(DEFAULT_TIMEOUT));
    }

    #[test]
    fn connect_with_request_timeout_waits_to_dial_and_bounds_the_reply() {
        let addr = unique_inproc("request-timeout");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();

        let request_timeout = Duration::from_secs(120);
        let client = connect_with_request_timeout(&addr, request_timeout)
            .expect("should connect to local server");

        assert_eq!(
            client.get_opt::<RecvTimeout>().unwrap(),
            Some(request_timeout)
        );
        assert_eq!(
            client.get_opt::<SendTimeout>().unwrap(),
            Some(DEFAULT_TIMEOUT)
        );
    }

    #[test]
    fn connect_with_request_timeout_to_nothing_fails_at_once_like_connect() {
        let addr = unique_inproc("nobody-listens");
        let result = connect_with_request_timeout(&addr, Duration::from_secs(120));
        assert!(matches!(result, Err(ConnectionError::Dial { .. })));
    }

    /// Integration test: requires avahi-daemon running and mdma-909.local reachable.
    /// Run manually with: cargo test -p nng-transport -- --ignored
    #[test]
    #[ignore]
    fn resolve_via_avahi_returns_some_for_known_local_host() {
        let result = avahi_platform::resolve("mdma-909.local");
        assert!(
            result.is_some(),
            "expected avahi to resolve mdma-909.local, got None"
        );
        let ip = result.unwrap();
        // Should look like an IPv4 address
        assert!(
            ip.split('.').count() == 4 && ip.chars().all(|c| c.is_ascii_digit() || c == '.'),
            "expected IPv4 address, got: {}",
            ip
        );
    }

    /// Integration test: requires avahi-daemon running.
    /// Run manually with: cargo test -p nng-transport -- --ignored
    #[test]
    #[ignore]
    fn resolve_via_avahi_returns_none_for_nonexistent() {
        let result = avahi_platform::resolve("nonexistent-mdma-host.local");
        assert!(
            result.is_none(),
            "expected None for nonexistent host, got: {:?}",
            result
        );
    }

    #[test]
    fn recv_on_unresponsive_server_times_out() {
        // Server accepts connection but never replies.
        let addr = unique_inproc("timeout-fires");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&addr).unwrap();

        let client = connect(&addr).expect("should connect to local server");
        // Short timeout so the test doesn't take 5 seconds.
        client
            .set_opt::<RecvTimeout>(Some(Duration::from_millis(100)))
            .unwrap();

        // Send a request — succeeds (goes into IPC buffer).
        let msg = nng::Message::new();
        client.send(msg).expect("send should succeed");
        // Server never reads and never replies.

        // Recv blocks until RecvTimeout fires.
        let start = Instant::now();
        let result = client.recv();
        let elapsed = start.elapsed();

        assert!(result.is_err(), "expected recv to time out");
        assert!(
            elapsed < Duration::from_millis(500),
            "timed out in {:?}",
            elapsed
        );
    }
}

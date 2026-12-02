//! The long-lived Req0 client of a service that may restart.
//!
//! NNG's dialer is not trusted to reconnect for good: it stops for good after a
//! connect that ends in `Closed`, which a listener restart leaves behind. A
//! [`ReqSlot`] therefore replaces the whole socket after a connection failure
//! (ADR-030, the #111 amendment).

use crate::{bare_req_socket, ExchangeError};
use nng::options::Options;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

/// The socket of a slot connection: never resends, and redials quickly (100 ms,
/// backing off to 5 s) while the service is down. Only slots get these reconnect
/// options; the sockets of [`crate::connect`] keep NNG's defaults.
fn new_slot_socket() -> Result<nng::Socket, nng::Error> {
    let socket = bare_req_socket()?;
    socket.set_opt::<nng::options::ReconnectMinTime>(Some(Duration::from_millis(100)))?;
    socket.set_opt::<nng::options::ReconnectMaxTime>(Some(Duration::from_secs(5)))?;
    Ok(socket)
}

/// A Req0 socket dialled to a service.
///
/// Every request uses its own Req0 context on the socket, so concurrent requests
/// to the same service do not serialise and each reply reaches the request that
/// asked.
#[derive(Clone)]
struct Connection {
    socket: nng::Socket,
    /// Lets a test kill the dialer, the state a restarting listener can leave behind.
    #[cfg(test)]
    dialer: nng::Dialer,
}

impl Connection {
    /// Dial `address` in the background (the service need not be listening yet).
    /// The address is dialled as is: no hostname resolution.
    fn open(address: &str) -> Result<Self, nng::Error> {
        let socket = new_slot_socket()?;
        let _dialer = nng::Dialer::new(&socket, address, true)?;
        Ok(Self {
            socket,
            #[cfg(test)]
            dialer: _dialer,
        })
    }

    /// One exchange on a fresh Req0 context: other requests on the same
    /// connection run alongside. Waits at most `send_timeout` to send and
    /// `recv_timeout` for the reply.
    fn exchange(
        &self,
        request: &[u8],
        send_timeout: Duration,
        recv_timeout: Duration,
    ) -> Result<nng::Message, ExchangeError> {
        let io = BlockingContext::new(&self.socket).map_err(ExchangeError::Send)?;
        io.send(nng::Message::from(request), Some(send_timeout))
            .map_err(ExchangeError::Send)?;
        io.recv(Some(recv_timeout)).map_err(ExchangeError::Recv)
    }
}

/// The connection to one service, made on first use and replaced after a
/// connection failure, with the timeouts that apply to it.
///
/// The lock is held only to clone or swap the connection, never during I/O, so
/// requests to one service still run alongside each other.
pub struct ReqSlot {
    address: String,
    send_timeout: Duration,
    recv_timeout: Duration,
    current: Mutex<Option<Connection>>,
}

impl ReqSlot {
    /// A slot for the service at `address`. `send_timeout` bounds finding a
    /// connection to send on, `recv_timeout` the wait for a reply. Nothing is
    /// dialled until the first use (or [`connect`](Self::connect)).
    pub fn new(address: &str, send_timeout: Duration, recv_timeout: Duration) -> Self {
        Self {
            address: address.to_string(),
            send_timeout,
            recv_timeout,
            current: Mutex::new(None),
        }
    }

    /// Dial now, so a malformed address fails here. The service need not be up.
    pub fn connect(&self) -> Result<(), nng::Error> {
        self.get().map(|_| ())
    }

    /// The current connection, made now if there is none.
    fn get(&self) -> Result<Connection, nng::Error> {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = current.as_ref() {
            return Ok(connection.clone());
        }
        let connection = Connection::open(&self.address)?;
        *current = Some(connection.clone());
        Ok(connection)
    }

    /// Drop `connection`, unless another worker has already replaced it with a
    /// newer one.
    fn forget(&self, connection: &Connection) {
        let dropped = {
            let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
            if current
                .as_ref()
                .is_some_and(|held| held.socket == connection.socket)
            {
                current.take()
            } else {
                None
            }
        };
        // Dropped after the lock is released: closing a socket may block.
        drop(dropped);
    }

    /// One attempt: exchange on the current connection, forgetting it if it
    /// looks broken.
    fn attempt(
        &self,
        request: &[u8],
        recv_timeout: Duration,
    ) -> Result<nng::Message, ExchangeError> {
        let connection = self.get().map_err(ExchangeError::Send)?;
        let result = connection.exchange(request, self.send_timeout, recv_timeout);
        if result
            .as_ref()
            .is_err_and(ExchangeError::is_connection_failure)
        {
            self.forget(&connection);
        }
        result
    }

    /// Send `request` and return the reply, waiting at most `recv_timeout` for it.
    ///
    /// A `Send` failure is safe to resend once on a fresh socket: in nng 1.4 req0 a
    /// send completes only when the message is assigned to a pipe
    /// (`req0_run_send_queue`), and a send that fails was withdrawn from the queue
    /// (`req0_ctx_cancel_send`), so the service never saw it. A `Recv` failure is
    /// never retried: the service may have acted on the request.
    pub fn exchange_within(
        &self,
        request: &[u8],
        recv_timeout: Duration,
    ) -> Result<nng::Message, ExchangeError> {
        match self.attempt(request, recv_timeout) {
            Err(ExchangeError::Send(_)) => self.attempt(request, recv_timeout),
            result => result,
        }
    }

    /// [`exchange_within`](Self::exchange_within) the slot's own reply timeout.
    pub fn exchange(&self, request: &[u8]) -> Result<nng::Message, ExchangeError> {
        self.exchange_within(request, self.recv_timeout)
    }

    /// [`exchange`](Self::exchange) with JSON in both directions: the typed
    /// counterpart of [`request_response`](crate::request_response).
    pub fn request_response<Req, Resp>(&self, request: &Req) -> Result<Resp, crate::NngClientError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let bytes = serde_json::to_vec(request)?;
        let reply = self
            .exchange(&bytes)
            .map_err(|e| crate::NngClientError::Nng(e.cause()))?;
        Ok(serde_json::from_slice(reply.as_slice())?)
    }

    /// Kill the dialer of the current connection (the dead-dialer state).
    #[cfg(test)]
    fn close_dialer(&self) {
        self.get().unwrap().dialer.close();
    }
}

/// An NNG context with its own `Aio`, driven synchronously by one thread.
///
/// The `Aio` callback only hands the result to a channel, so the owning thread can
/// block on one operation at a time while the socket serves many such contexts.
/// Timeouts live on the `Aio`, so they apply per operation, not per socket.
///
/// Invariant: never let the last `Aio` handle drop on an NNG callback thread.
/// The callback sends its result before the nng crate's trampoline releases its
/// own handle, so an owner that only waited for the result could drop its handle
/// first. The trampoline's would then be last, and its drop (`nng_aio_stop`) would
/// wait on NNG's own callback thread for that thread's own task, losing the thread
/// for good (#113). Hence `finish` and `Drop` both `Aio::wait`.
pub struct BlockingContext {
    ctx: nng::Context,
    aio: nng::Aio,
    results: mpsc::Receiver<nng::AioResult>,
}

impl BlockingContext {
    pub fn new(socket: &nng::Socket) -> Result<Self, nng::Error> {
        let (tx, results) = mpsc::channel();
        let aio = nng::Aio::new(move |_aio, result| {
            let _ = tx.send(result);
        })?;
        let ctx = nng::Context::new(socket)?;
        Ok(Self { ctx, aio, results })
    }

    pub fn recv(&self, timeout: Option<Duration>) -> Result<nng::Message, nng::Error> {
        self.aio.set_timeout(timeout)?;
        self.ctx.recv(&self.aio)?;
        match self.finish()? {
            nng::AioResult::Recv(result) => result,
            _ => Err(nng::Error::IncorrectState),
        }
    }

    pub fn send(&self, msg: nng::Message, timeout: Option<Duration>) -> Result<(), nng::Error> {
        self.aio.set_timeout(timeout)?;
        self.ctx.send(&self.aio, msg).map_err(|(_, e)| e)?;
        match self.finish()? {
            nng::AioResult::Send(result) => result.map_err(|(_, e)| e),
            _ => Err(nng::Error::IncorrectState),
        }
    }

    /// Wait for the started operation to complete. The Aio's own timeout bounds
    /// every operation that has one.
    ///
    /// Every wait for a completion goes through here: after the result arrives,
    /// `Aio::wait` returns only once the callback has returned, and so once the
    /// nng crate's trampoline has released its own `Aio` handle (see the
    /// invariant on [`BlockingContext`]).
    fn finish(&self) -> Result<nng::AioResult, nng::Error> {
        let outcome = self.results.recv().map_err(|_| nng::Error::Closed);
        self.aio.wait();
        outcome
    }
}

impl Drop for BlockingContext {
    /// Guards a panic in the middle of an operation, and future edits: the
    /// operation must be over before the handle can drop.
    fn drop(&mut self) {
        self.aio.cancel();
        self.aio.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::JoinHandle;

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn unique_addr() -> String {
        format!(
            "ipc://{}/nng-transport-slot-{}-{}.sock",
            std::env::temp_dir().display(),
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )
    }

    const SHORT: Duration = Duration::from_millis(300);
    const REPLY: Duration = Duration::from_secs(5);

    /// An echoing Rep0 server, and the thread that runs it until it is closed.
    struct Echo {
        socket: nng::Socket,
        thread: JoinHandle<()>,
    }

    impl Echo {
        fn listen(addr: &str) -> Self {
            let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
            socket.listen(addr).unwrap();
            let served = socket.clone();
            let thread = std::thread::spawn(move || {
                while let Ok(msg) = served.recv() {
                    if served.send(msg).is_err() {
                        break;
                    }
                }
            });
            Self { socket, thread }
        }

        /// Close the socket and wait for the server thread to end.
        fn stop(self) {
            self.socket.close();
            self.thread.join().unwrap();
        }
    }

    fn assert_echoed(slot: &ReqSlot, word: &[u8]) {
        let reply = slot.exchange(word).expect("the exchange succeeds");
        assert_eq!(reply.as_slice(), word);
    }

    #[test]
    fn connection_failures_are_send_errors_and_closed_but_not_reply_timeouts() {
        assert!(ExchangeError::Send(nng::Error::TimedOut).is_connection_failure());
        assert!(ExchangeError::Recv(nng::Error::Closed).is_connection_failure());
        assert!(ExchangeError::Recv(nng::Error::ConnectionReset).is_connection_failure());
        assert!(!ExchangeError::Recv(nng::Error::TimedOut).is_connection_failure());
    }

    #[test]
    fn an_exchange_error_names_the_phase_and_keeps_the_cause() {
        let send = ExchangeError::Send(nng::Error::TimedOut);
        let recv = ExchangeError::Recv(nng::Error::Closed);
        assert_eq!(
            send.to_string(),
            format!("send failed: {}", nng::Error::TimedOut)
        );
        assert_eq!(
            recv.to_string(),
            format!("recv failed: {}", nng::Error::Closed)
        );
        assert_eq!(send.cause(), nng::Error::TimedOut);
        assert_eq!(recv.cause(), nng::Error::Closed);
    }

    #[test]
    fn a_slot_never_resends_requests() {
        let slot = ReqSlot::new(&unique_addr(), SHORT, REPLY);
        let connection = slot.get().unwrap();
        assert_eq!(
            connection
                .socket
                .get_opt::<nng::options::protocol::reqrep::ResendTime>()
                .unwrap(),
            None
        );
    }

    #[test]
    fn an_exchange_waits_for_a_service_that_starts_late() {
        let addr = unique_addr();
        let slot = ReqSlot::new(&addr, REPLY, REPLY);
        slot.connect().expect("dialling needs no listener");

        let echo = Echo::listen(&addr);
        assert_echoed(&slot, b"late");
        echo.stop();
    }

    #[test]
    fn an_exchange_with_nobody_listening_fails_to_send_after_one_retry() {
        let slot = ReqSlot::new(&unique_addr(), Duration::from_millis(50), REPLY);
        let error = slot.exchange(b"x").expect_err("nobody listens");
        assert!(matches!(error, ExchangeError::Send(_)), "{error}");
    }

    #[test]
    fn a_malformed_address_fails_to_connect() {
        let slot = ReqSlot::new("not an address", SHORT, REPLY);
        assert!(slot.connect().is_err());
        assert!(matches!(slot.exchange(b"x"), Err(ExchangeError::Send(_))));
    }

    /// #111: NNG's dialer can die for good. The next exchange must replace the
    /// socket and retry once.
    #[test]
    fn a_dead_dialer_is_replaced_and_the_exchange_retried() {
        let addr = unique_addr();
        let echo = Echo::listen(&addr);
        let slot = ReqSlot::new(&addr, SHORT, REPLY);
        assert_echoed(&slot, b"first");
        let before = slot.get().unwrap().socket;

        slot.close_dialer();

        assert_echoed(&slot, b"second");
        assert!(
            slot.get().unwrap().socket != before,
            "the dead socket was kept"
        );
        echo.stop();
    }

    #[test]
    fn a_restarted_service_is_found_again() {
        let addr = unique_addr();
        let first = Echo::listen(&addr);
        let slot = ReqSlot::new(&addr, SHORT, REPLY);
        assert_echoed(&slot, b"before");
        first.stop();

        let second = Echo::listen(&addr);
        assert_echoed(&slot, b"after");
        second.stop();
    }

    /// Safety invariant: a request that reached the service is never resent, so a
    /// failed receive is reported and the service sees the request exactly once.
    #[test]
    fn a_request_the_service_took_is_not_retried_after_a_recv_failure() {
        let addr = unique_addr();
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&addr).unwrap();
        let (seen, requests) = mpsc::channel();
        let server = std::thread::spawn(move || {
            while let Ok(msg) = socket.recv() {
                seen.send(msg.as_slice().to_vec()).unwrap();
                // Closes without replying.
                socket.close();
            }
        });
        let slot = ReqSlot::new(&addr, SHORT, Duration::from_millis(500));

        let error = slot.exchange(b"once").expect_err("no reply comes");

        assert!(matches!(error, ExchangeError::Recv(_)), "{error}");
        server.join().unwrap();
        assert_eq!(requests.recv().unwrap(), b"once");
        assert!(requests.try_recv().is_err(), "the request was resent");
    }

    #[test]
    fn forget_drops_only_the_connection_it_was_given() {
        let slot = ReqSlot::new(&unique_addr(), SHORT, REPLY);
        let a = slot.get().unwrap();
        slot.forget(&a);
        let b = slot.get().unwrap();
        assert!(a.socket != b.socket);

        slot.forget(&a);
        assert!(
            slot.get().unwrap().socket == b.socket,
            "B was dropped by A's forget"
        );
    }

    #[test]
    fn request_response_carries_json_and_classifies_failures() {
        let addr = unique_addr();
        let echo = Echo::listen(&addr);
        let slot = ReqSlot::new(&addr, SHORT, REPLY);
        let reply: Vec<u32> = slot.request_response(&vec![1u32, 2]).unwrap();
        assert_eq!(reply, [1, 2]);

        // The echo is not a `String`: a parse failure is not "unreachable".
        let wrong: Result<String, _> = slot.request_response(&vec![1u32]);
        assert!(!wrong.expect_err("not a string").is_unreachable());
        echo.stop();

        let down = ReqSlot::new(&unique_addr(), Duration::from_millis(50), REPLY);
        let failed: Result<Vec<u32>, _> = down.request_response(&vec![1u32]);
        assert!(failed.expect_err("nobody listens").is_unreachable());
    }

    #[test]
    fn a_blocking_context_round_trips_through_a_socket() {
        let addr = unique_addr();
        let echo = Echo::listen(&addr);
        let req = nng::Socket::new(nng::Protocol::Req0).unwrap();
        req.dial(&addr).unwrap();

        let io = BlockingContext::new(&req).unwrap();
        io.send(nng::Message::from(&b"ping"[..]), Some(REPLY))
            .unwrap();
        assert_eq!(io.recv(Some(REPLY)).unwrap().as_slice(), b"ping");
        drop(io);
        echo.stop();
    }
}

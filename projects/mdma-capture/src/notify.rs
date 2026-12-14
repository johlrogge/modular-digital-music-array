//! Asking for the adoption of a finished session (ADR-044 §8).
//!
//! mdma-capture states no facts. When a session's final manifest is written it tells the
//! recordings source (mdma-usb, the only writer of the layer) to adopt it, and does not wait for
//! the answer: the request goes out on a thread of its own, bounded by a timeout. A source that
//! is down, slow or not allowed to be reached costs a line in the log and nothing else; the
//! source finds the session itself when it looks at the spool.
//!
//! The one connection is dialled once and kept: nothing here dials and drops (#168).

use capture_protocol::SessionId;
use nng_transport::{ConnectionError, SharedSocket};
use recordings_protocol::{AdoptError, RecordingsRequest, RecordingsResponse};
use source_protocol::{SourceRequest, SourceResponse};
use std::thread::JoinHandle;
use std::time::Duration;

/// How long the request may wait for a connection, and then for the answer. The answer is
/// quick (the adoption runs on in the background), so this is only the bound of a source that
/// does not answer.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The recordings source's socket on the node.
pub const RECORDINGS_SOCKET: &str = "ipc:///run/mdma/sources/usb.sock";

#[derive(Clone)]
pub struct Notifier {
    socket: SharedSocket,
}

impl Notifier {
    /// A notifier of the source at `address`. The dial does not wait for the source: it may
    /// start after this service, and a request made before it is up fails and is logged.
    pub fn connect(address: &str) -> Result<Self, ConnectionError> {
        Self::connect_within(address, TIMEOUT)
    }

    fn connect_within(address: &str, timeout: Duration) -> Result<Self, ConnectionError> {
        Ok(Self {
            socket: SharedSocket::connect_with_timeout(address, timeout)?,
        })
    }

    /// Ask for the adoption of `session`. Returns at once, with the thread that asks (none if
    /// it could not be started, which is logged). Dropping it lets the request run on unwatched;
    /// joining it waits until the answer, or the failure, has been logged.
    pub fn adopt(&self, session: SessionId) -> Option<JoinHandle<()>> {
        let socket = self.socket.clone();
        let spawned = std::thread::Builder::new()
            .name("capture-adopt-notify".into())
            .spawn(move || ask(&socket, session));
        if let Err(error) = &spawned {
            tracing::warn!(%error, "cannot ask for the adoption; the source will find the session");
        }
        spawned.ok()
    }
}

/// Send the request and say what the source answered.
fn ask(socket: &SharedSocket, session: SessionId) {
    let request = SourceRequest::Recordings(RecordingsRequest::AdoptCapture {
        session: session.clone(),
    });
    match socket.request_response::<_, SourceResponse>(&request) {
        Ok(SourceResponse::Recordings(RecordingsResponse::CaptureAdopting { .. })) => {
            tracing::info!(%session, "the adoption of the session has started");
        }
        Ok(SourceResponse::Recordings(RecordingsResponse::AdoptRefused { error })) => match error {
            // Not wrong: the source is busy (it looks again), or has the session already.
            AdoptError::JobRunning | AdoptError::AlreadyAdopted { .. } => {
                tracing::info!(%session, %error, "the adoption was not started now")
            }
            error => tracing::warn!(%session, %error, "the adoption was refused"),
        },
        Ok(other) => tracing::warn!(%session, ?other, "unexpected answer to the adoption request"),
        Err(error) => tracing::warn!(
            %session, %error,
            "cannot ask for the adoption; the source will find the session when it looks"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nng::options::{Options, RecvTimeout};
    use pretty_assertions::assert_eq;

    fn listener(dir: &tempfile::TempDir) -> (nng::Socket, String) {
        // `dir` comes from `socket_dir` (ADR-056).
        let address = format!("ipc://{}/usb.sock", dir.path().display());
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        // A bound answer that never comes must fail the test, not hang it.
        socket
            .set_opt::<RecvTimeout>(Some(Duration::from_secs(30)))
            .unwrap();
        socket.listen(&address).unwrap();
        (socket, address)
    }

    #[test]
    fn the_adoption_is_asked_of_the_recordings_source_by_session() {
        let dir = nng_transport::test_support::socket_dir("capture");
        let (source, address) = listener(&dir);
        let notifier = Notifier::connect(&address).unwrap();
        let session: SessionId = "20261205T101500Z".parse().unwrap();

        let asking = notifier.adopt(session.clone()).unwrap();

        let message = source.recv().unwrap();
        let request: SourceRequest = serde_json::from_slice(&message).unwrap();
        let SourceRequest::Recordings(RecordingsRequest::AdoptCapture { session: asked }) = request
        else {
            panic!("not an adoption request: {request:?}");
        };
        assert_eq!(asked, session);
        // The answer is read and logged, and changes nothing.
        let reply = serde_json::to_vec(&SourceResponse::Recordings(
            RecordingsResponse::CaptureAdopting {
                session: "20261205T101500Z".parse().unwrap(),
            },
        ))
        .unwrap();
        source.send(nng::Message::from(&reply[..])).unwrap();
        // Wait for the answer to be read: the test ends with the request handled, not racing
        // the end of the test binary (#220).
        asking.join().unwrap();
    }

    #[test]
    fn a_source_that_is_not_there_never_blocks_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let address = format!("ipc://{}/nobody.sock", dir.path().display());
        // A dial that waits for nobody, and a request that returns before it is answered.
        let notifier = Notifier::connect_within(&address, Duration::from_millis(50)).unwrap();
        let first = notifier.adopt("20261205T101500Z".parse().unwrap()).unwrap();
        let second = notifier.adopt("20261205T101600Z".parse().unwrap()).unwrap();
        // Both returned before anyone answered; each request then fails on its own thread, and
        // the test waits for those failures to be logged (#220).
        first.join().unwrap();
        second.join().unwrap();
    }
}

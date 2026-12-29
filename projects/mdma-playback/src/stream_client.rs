use media_protocol::{ContentHash, RecordingId};
use nng_transport::{ExchangeError, ReqSlot};
use playback_primitives::PositionMs;
use std::time::Duration;
use stream_source_protocol::{
    AudioOutputConfig, AudioSinkInfo, Click, OutputHealth, StreamCommand, StreamResponse,
    StreamTrackInfo,
};

use crate::error::ServerError;

/// A `Loaded` answer: what is audible, the output's health and whether it is
/// muted.
pub type LoadedReport = (Option<StreamTrackInfo>, Option<OutputHealth>, Option<bool>);

/// How long a command may wait to be sent: to find a connection to the source.
/// Short, so a dead socket is replaced and the command retried once quickly.
const SEND_TIMEOUT: Duration = Duration::from_secs(1);

/// How long the source may take to answer a command.
///
/// Budget: the worst case is a send that fails (up to `SEND_TIMEOUT`), then the
/// one retry on a fresh socket: its send wait plus this reply wait. That is
/// 1s + 1s + 5s = 7s, under the gateway's 10s reply timeout for playback (see
/// `exchange_fits_the_gateway_timeout`), so the gateway still gets an answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

pub struct StreamClient {
    slot: ReqSlot,
    address: String,
}

impl StreamClient {
    /// Dial the source in the background: the source need not be listening yet.
    /// The slot replaces the socket after a connection failure (ADR-030), so a
    /// source that restarts is found again. A request made while the source is
    /// down fails with [`ServerError::Unreachable`].
    pub fn connect(addr: &str) -> Result<Self, ServerError> {
        Self::with_timeouts(addr, SEND_TIMEOUT, REPLY_TIMEOUT)
    }

    fn with_timeouts(
        addr: &str,
        send_timeout: Duration,
        reply_timeout: Duration,
    ) -> Result<Self, ServerError> {
        let slot = ReqSlot::new(addr, send_timeout, reply_timeout);
        slot.connect().map_err(|cause| ServerError::BadAddress {
            address: addr.to_string(),
            cause: cause.to_string(),
        })?;
        Ok(Self {
            slot,
            address: addr.to_string(),
        })
    }

    fn send(&self, cmd: &StreamCommand) -> Result<StreamResponse, ServerError> {
        let bytes = serde_json::to_vec(cmd).map_err(ServerError::from_json)?;
        let reply = self
            .slot
            .exchange(&bytes)
            .map_err(|cause| unreachable(&self.address, cause))?;
        serde_json::from_slice(reply.as_slice()).map_err(ServerError::from_json)
    }

    /// Send a command and take the reply `pick` accepts (it hands back what it
    /// does not). The source's own `Error` is its refusal, in its own words;
    /// any other reply is not the protocol.
    fn expect<T>(
        &self,
        cmd: &StreamCommand,
        pick: impl FnOnce(StreamResponse) -> Result<T, Box<StreamResponse>>,
    ) -> Result<T, ServerError> {
        match pick(self.send(cmd)?) {
            Ok(value) => Ok(value),
            Err(reply) => match *reply {
                StreamResponse::Error { message } => Err(ServerError::Refused(message)),
                other => Err(ServerError::stream(format!("unexpected: {other:?}"))),
            },
        }
    }

    /// Send a command whose only valid success reply is `Ok`.
    fn expect_ok(&self, cmd: &StreamCommand) -> Result<(), ServerError> {
        self.expect(cmd, |reply| match reply {
            StreamResponse::Ok => Ok(()),
            other => Err(Box::new(other)),
        })
    }

    /// Send a command whose only valid success reply is `Output`.
    fn expect_output(&self, cmd: &StreamCommand) -> Result<AudioOutputConfig, ServerError> {
        self.expect(cmd, |reply| match reply {
            StreamResponse::Output { config } => Ok(config),
            other => Err(Box::new(other)),
        })
    }

    pub fn load(&self, content_hash: ContentHash) -> Result<(), ServerError> {
        self.load_with_click(content_hash, None)
    }

    /// Load `content_hash`, ticking along `click` while it plays. Every load sets the click, so
    /// one without clears an earlier one.
    pub fn load_with_click(
        &self,
        content_hash: ContentHash,
        click: Option<Click>,
    ) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::Load {
            content_hash,
            click,
        })
    }

    /// Load `recording` as one item, paused at its start (ADR-065 §2). A
    /// recording the source cannot play is its refusal, in its own words.
    pub fn load_recording(&self, recording: RecordingId) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::LoadRecording { recording })
    }

    pub fn preload(&self, content_hash: ContentHash) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::Preload { content_hash })
    }

    pub fn clear_preload(&self) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::ClearPreload)
    }

    pub fn play(&self) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::Play)
    }

    /// Move the audible track; its play state is unchanged. An older source
    /// answers "invalid command", surfaced as a stream error.
    pub fn seek(&self, position: PositionMs) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::Seek {
            position_ms: position,
        })
    }

    pub fn stop(&self) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::Stop)
    }

    pub fn pause(&self) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::Pause)
    }

    pub fn loaded(&self) -> Result<Option<StreamTrackInfo>, ServerError> {
        self.loaded_with_output().map(|(info, _, _)| info)
    }

    /// `Loaded` with the source's output health and mute (each `None` from a
    /// source too old to report it).
    pub fn loaded_with_output(&self) -> Result<LoadedReport, ServerError> {
        self.expect(&StreamCommand::Loaded, |reply| match reply {
            StreamResponse::Loaded {
                info,
                output,
                muted,
            } => Ok((info, output, muted)),
            other => Err(Box::new(other)),
        })
    }

    /// Mute or unmute the source's output (ADR-064).
    pub fn set_mute(&self, muted: bool) -> Result<(), ServerError> {
        self.expect_ok(&StreamCommand::SetMute { muted })
    }

    pub fn list_outputs(&self) -> Result<Vec<AudioSinkInfo>, ServerError> {
        self.expect(&StreamCommand::ListOutputs, |reply| match reply {
            StreamResponse::Outputs { sinks } => Ok(sinks),
            other => Err(Box::new(other)),
        })
    }

    pub fn set_output(&self, device_name: String) -> Result<AudioOutputConfig, ServerError> {
        self.expect_output(&StreamCommand::SetOutput { device_name })
    }

    pub fn get_output(&self) -> Result<AudioOutputConfig, ServerError> {
        self.expect_output(&StreamCommand::GetOutput)
    }
}

/// A request the source did not take is `Unreachable`; one it took and did
/// not answer is `NoAnswer`: what it did is unknown.
fn unreachable(address: &str, cause: ExchangeError) -> ServerError {
    let (address, cause_text) = (address.to_string(), cause.to_string());
    match cause {
        ExchangeError::Send(_) => ServerError::Unreachable {
            address,
            cause: cause_text,
        },
        ExchangeError::Recv(_) => ServerError::NoAnswer {
            address,
            cause: cause_text,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_addr() -> String {
        nng_transport::unique_inproc("stream-client")
    }

    /// A source that answers every command with `Loaded` (nothing loaded), until
    /// it is stopped.
    struct Source {
        socket: nng::Socket,
        thread: std::thread::JoinHandle<()>,
    }

    impl Source {
        fn listen(addr: &str) -> Self {
            let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
            socket.listen(addr).unwrap();
            let served = socket.clone();
            let thread = std::thread::spawn(move || {
                let reply = StreamResponse::Loaded {
                    info: None,
                    output: None,
                    muted: None,
                };
                let reply = serde_json::to_vec(&reply).unwrap();
                while served.recv().is_ok() {
                    if served.send(reply.as_slice()).is_err() {
                        break;
                    }
                }
            });
            Self { socket, thread }
        }

        /// Close the socket, as a stopping service does, and wait for its thread.
        fn stop(self) {
            self.socket.close();
            self.thread.join().unwrap();
        }
    }

    #[test]
    fn startup_succeeds_and_requests_work_once_the_source_appears() {
        let addr = unique_addr();

        // Nothing listens yet: the startup path must still complete.
        let client = StreamClient::connect(&addr).expect("connect must not need the source");

        let source = Source::listen(&addr);
        let loaded = client.loaded().expect("request after the source appeared");
        assert!(loaded.is_none());
        source.stop();
    }

    #[test]
    fn requests_work_again_after_the_source_restarts() {
        let addr = unique_addr();
        let client = StreamClient::connect(&addr).unwrap();
        let first = Source::listen(&addr);
        client.loaded().expect("the first source answers");
        first.stop();

        let second = Source::listen(&addr);
        client
            .loaded()
            .expect("the client finds the restarted source");
        second.stop();
    }

    #[test]
    fn request_while_the_source_is_down_names_the_source() {
        let addr = unique_addr();
        let client = StreamClient::with_timeouts(
            &addr,
            Duration::from_millis(50),
            Duration::from_millis(50),
        )
        .expect("connect must not need the source");

        let error = client.loaded().expect_err("nobody is listening");

        assert!(matches!(error, ServerError::Unreachable { .. }), "{error}");
        let text = error.to_string();
        assert!(text.contains(&addr), "{text}");
        assert!(text.contains("is mdma-audio running?"), "{text}");
    }

    /// It takes the load and never answers: what it did is unknown, so it is
    /// no answer, not a source that never got the request.
    #[test]
    fn a_load_the_source_takes_and_never_answers_is_no_answer() {
        let addr = unique_addr();
        let source = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        source.listen(&addr).unwrap();
        let client =
            StreamClient::with_timeouts(&addr, Duration::from_secs(5), Duration::from_millis(50))
                .expect("connect");

        let error = client
            .load(ContentHash::new(format!("sha256:{:0<64}", "ab")))
            .expect_err("the source never answers");

        let taken = source.recv().expect("the source took the load");
        let command: StreamCommand = serde_json::from_slice(&taken).unwrap();
        assert!(matches!(command, StreamCommand::Load { .. }), "{command:?}");
        assert!(matches!(error, ServerError::NoAnswer { .. }), "{error}");
        assert!(error.to_string().contains(&addr), "{error}");
    }

    #[test]
    fn a_malformed_address_is_a_configuration_error() {
        let error = StreamClient::connect("not an address")
            .err()
            .expect("the address cannot be dialled");
        assert!(matches!(error, ServerError::BadAddress { .. }), "{error}");
        assert!(!error.to_string().contains("mdma-audio running"), "{error}");
    }

    /// The gateway waits 10s for playback's reply (`SERVICE_RECV_TIMEOUT` in
    /// mdma-gateway); a command to the source must be answered, or fail, before.
    #[test]
    fn exchange_fits_the_gateway_timeout() {
        const GATEWAY_REPLY_TIMEOUT: Duration = Duration::from_secs(10);
        // A failed send, then the retry's send and the reply wait.
        let worst = SEND_TIMEOUT * 2 + REPLY_TIMEOUT;
        assert!(worst < GATEWAY_REPLY_TIMEOUT, "{worst:?}");
    }
}

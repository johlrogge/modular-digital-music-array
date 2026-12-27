//! IPC Client for mdma-playback
//!
//! NNG client wrapper for connecting to the playback service.
//! Used by mdma-cli.

pub use media_protocol::{
    AudioOutputConfig, AudioSinkInfo, Command, ContentHash, Deck, Held, PlayRef, PreviewStatus,
    QueuePlace, RateConversion, RecordingId, Response, ResponseData, SourceName, Transport,
    TransportStatus, UpNext,
};
pub use playback_primitives::{PositionMs, Volume};

use std::path::PathBuf;

/// The transport in a response's data, for the commands that answer one
/// (`GetTransport` and `Seek`).
pub fn into_transport(data: ResponseData) -> Option<TransportStatus> {
    match data {
        ResponseData::Transport(status) => Some(status),
        _ => None,
    }
}

/// What is audible in a response's data, for the commands that answer it
/// (`NowPlaying` and `EndPreview`).
pub fn into_now_playing(data: ResponseData) -> Option<Option<PlayRef>> {
    match data {
        ResponseData::NowPlaying(hash) => Some(hash),
        _ => None,
    }
}

/// Errors that can occur when communicating with the playback service.
///
/// This is an alias for [`nng_transport::NngClientError`]. The `Service` variant
/// carries command-level error messages.
pub type ClientError = nng_transport::NngClientError;

/// A clone shares the socket.
#[derive(Clone)]
pub struct MediaClient {
    socket: nng_transport::SharedSocket,
}

impl MediaClient {
    /// Connect to the playback service at the given address.
    ///
    /// Supports both IPC (`ipc:///path/to/socket`) and TCP (`tcp://host:port`).
    /// For TCP addresses, hostnames are resolved to IPv4 addresses.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use media_client::MediaClient;
    ///
    /// let client = MediaClient::connect("ipc:///run/mdma/playback.sock")?;
    /// let client = MediaClient::connect("tcp://mdma-909.local:5557")?;
    /// # Ok::<(), media_client::ClientError>(())
    /// ```
    pub fn connect(url: &str) -> Result<Self, ClientError> {
        let socket = nng_transport::SharedSocket::connect(url)?;
        Ok(Self { socket })
    }

    /// Whether `other` is a clone of this client, on the same connection.
    pub fn is_same_connection(&self, other: &Self) -> bool {
        self.socket.is_same_socket(&other.socket)
    }

    /// Why a request found the node unreachable since this was last asked, if one
    /// did; see [`nng_transport::SharedSocket::take_unreachable`].
    pub fn take_unreachable(&self) -> Option<String> {
        self.socket.take_unreachable()
    }

    pub fn load_track(&self, path: PathBuf, deck: Deck) -> Result<(), ClientError> {
        let cmd = Command::LoadTrack { path, deck };
        self.send_command(cmd)
    }

    pub fn stop(&self, deck: Deck) -> Result<(), ClientError> {
        let cmd = Command::Stop { deck };
        self.send_command(cmd)
    }

    pub fn pause(&self, deck: Deck) -> Result<(), ClientError> {
        let cmd = Command::Pause { deck };
        self.send_command(cmd)
    }

    pub fn resume(&self, deck: Deck) -> Result<(), ClientError> {
        let cmd = Command::Resume { deck };
        self.send_command(cmd)
    }

    pub fn set_volume(&self, deck: Deck, volume: Volume) -> Result<(), ClientError> {
        let cmd = Command::SetVolume { deck, volume };
        self.send_command(cmd)
    }

    pub fn unload_track(&self, deck: Deck) -> Result<(), ClientError> {
        let cmd = Command::Unload { deck };
        self.send_command(cmd)
    }

    pub fn play(&self, deck: Deck) -> Result<(), ClientError> {
        tracing::debug!("Sending Play command for deck {:?}", deck);
        let cmd = Command::Play { deck };
        let result = self.send_command(cmd);
        tracing::debug!("Play command result: {:?}", result);
        result
    }

    /// Move the audible track to `position` (kept within the track); playing
    /// stays playing, paused stays paused. Answers where the track is now.
    pub fn seek(&self, deck: Deck, position: PositionMs) -> Result<TransportStatus, ClientError> {
        self.send_command_with_response(
            Command::Seek {
                deck,
                position_ms: position,
            },
            into_transport,
        )
    }

    /// Play `hash` (a full one) at once, holding what is audible to go back to
    /// (ADR-031). Previewing again replaces the preview.
    pub fn preview(&self, deck: Deck, hash: ContentHash) -> Result<(), ClientError> {
        self.send_command(Command::Preview {
            deck,
            hash,
            from_ms: None,
            click: None,
        })
    }

    /// End the preview and go back to what it held; nothing happens when no
    /// preview runs. Answers the track that is audible afterwards (`None`:
    /// nothing was held, so playback is idle).
    /// Play `recording` at once as a held listen (ADR-065), like a preview.
    pub fn preview_recording(&self, deck: Deck, recording: RecordingId) -> Result<(), ClientError> {
        self.send_command(Command::PreviewRecording { deck, recording })
    }

    pub fn end_preview(&self, deck: Deck) -> Result<Option<PlayRef>, ClientError> {
        self.send_command_with_response(Command::EndPreview { deck }, into_now_playing)
    }

    /// Transport state, audible track, position and duration of `deck`.
    pub fn get_transport(&self, deck: Deck) -> Result<TransportStatus, ClientError> {
        self.send_command_with_response(Command::GetTransport { deck }, into_transport)
    }

    pub fn get_length(&self, deck: Deck) -> Result<usize, ClientError> {
        let cmd = Command::GetLength { deck };
        self.send_command_with_response(cmd, |data| {
            if let ResponseData::Length(len) = data {
                Some(len)
            } else {
                None
            }
        })
    }

    /// Put `entries` into Up next as one block, in the order given, atomically:
    /// a refused entry changes nothing.
    pub fn queue_insert(
        &self,
        at: QueuePlace,
        entries: Vec<(ContentHash, SourceName)>,
    ) -> Result<(), ClientError> {
        self.send_command(Command::QueueInsert { at, entries })
    }

    /// Play `entries` now on `deck`, in the order given, in one atomic request;
    /// `up_next` says whether Up next is kept behind them or replaced.
    pub fn queue_now(
        &self,
        deck: Deck,
        entries: Vec<(ContentHash, SourceName)>,
        up_next: UpNext,
    ) -> Result<(), ClientError> {
        self.send_command(Command::QueueNow {
            deck,
            entries,
            up_next,
        })
    }

    pub fn queue_list(&self) -> Result<Vec<ContentHash>, ClientError> {
        self.send_command_with_response(Command::QueueList, |data| {
            if let ResponseData::Queue(hashes) = data {
                Some(hashes)
            } else {
                None
            }
        })
    }

    pub fn queue_clear(&self) -> Result<(), ClientError> {
        self.send_command(Command::QueueClear)
    }

    pub fn queue_replace(
        &self,
        entries: Vec<(ContentHash, SourceName)>,
    ) -> Result<(), ClientError> {
        self.send_command(Command::QueueReplace { entries })
    }

    pub fn queue_remove(&self, hashes: Vec<ContentHash>) -> Result<usize, ClientError> {
        self.send_command_with_response(Command::QueueRemove { hashes }, |data| {
            if let ResponseData::Count(n) = data {
                Some(n)
            } else {
                None
            }
        })
    }

    pub fn now_playing(&self) -> Result<Option<PlayRef>, ClientError> {
        self.send_command_with_response(Command::NowPlaying, into_now_playing)
    }

    pub fn play_queue(&self) -> Result<(), ClientError> {
        self.send_command(Command::PlayQueue)
    }

    pub fn skip(&self) -> Result<(), ClientError> {
        self.send_command(Command::Skip)
    }

    pub fn get_session(&self) -> Result<Option<String>, ClientError> {
        self.send_command_with_response(Command::GetSession, |data| {
            if let ResponseData::Session(id) = data {
                Some(id)
            } else {
                None
            }
        })
    }

    pub fn list_audio_outputs(&self) -> Result<Vec<AudioSinkInfo>, ClientError> {
        self.send_command_with_response(Command::ListAudioOutputs, |data| {
            if let ResponseData::AudioOutputs(sinks) = data {
                Some(sinks)
            } else {
                None
            }
        })
    }

    pub fn set_audio_output(&self, device_name: String) -> Result<AudioOutputConfig, ClientError> {
        self.send_command_with_response(Command::SetAudioOutput { device_name }, |data| {
            if let ResponseData::AudioOutput(cfg) = data {
                Some(cfg)
            } else {
                None
            }
        })
    }

    /// Mute or unmute the node (ADR-064); answers the mute the node now has.
    pub fn set_mute(&self, muted: bool) -> Result<bool, ClientError> {
        self.send_command_with_response(Command::SetMute { muted }, muted_of)
    }

    pub fn get_audio_output(&self) -> Result<AudioOutputConfig, ClientError> {
        self.send_command_with_response(Command::GetAudioOutput, |data| {
            if let ResponseData::AudioOutput(cfg) = data {
                Some(cfg)
            } else {
                None
            }
        })
    }

    fn send_command(&self, cmd: Command) -> Result<(), ClientError> {
        tracing::debug!("Serializing command: {:?}", cmd);
        tracing::debug!("Sending command to server");
        let response: Response = self.socket.request_response(&cmd)?;
        tracing::debug!("Received response");

        match response {
            Response::Ok { .. } => Ok(()),
            Response::Err { message } => Err(ClientError::Refused(message)),
        }
    }

    fn send_command_with_response<T>(
        &self,
        cmd: Command,
        extract: fn(ResponseData) -> Option<T>,
    ) -> Result<T, ClientError> {
        let response: Response = self.socket.request_response(&cmd)?;
        answer(response, extract)
    }
}

/// The data of a response to a command that answers one: `extract` picks it out of
/// [`ResponseData`] (see [`into_transport`]). For callers that send the command on a
/// connection of their own.
pub fn answer<T>(
    response: Response,
    extract: fn(ResponseData) -> Option<T>,
) -> Result<T, ClientError> {
    match response {
        Response::Err { message } => Err(ClientError::Refused(message)),
        Response::Ok { data: Some(data) } => extract(data)
            .ok_or_else(|| ClientError::Service("Unexpected response data type".to_string())),
        Response::Ok { data: None } => {
            Err(ClientError::Service("Missing response data".to_string()))
        }
    }
}

/// The mute a `Muted` answer reports; anything else (or a node that has not
/// reported one) is no answer.
pub fn muted_of(data: ResponseData) -> Option<bool> {
    match data {
        ResponseData::Muted(muted) => muted,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::JoinHandle;

    /// The fake node of a test. It keeps its socket open until the test is done
    /// with it (`request` or drop): `send` on a Rep0 socket returns once the reply
    /// is queued, not once the client has it, and closing the socket in between
    /// resets the pipe under the client's pending request (`Nng(ConnectionReset)`).
    struct Node {
        release: std::sync::mpsc::Sender<()>,
        handle: JoinHandle<String>,
    }

    impl Node {
        /// The request the node got, as JSON. Call it after the client has its answer.
        fn request(self) -> String {
            drop(self.release);
            self.handle.join().unwrap()
        }
    }

    /// A node on an in-process address that answers one request with `response`.
    /// Keep the returned [`Node`] alive until the client's call has returned.
    fn node_answering(response: Response) -> (MediaClient, Node) {
        let address = nng_transport::unique_inproc("media-client");
        let server = nng::Socket::new(nng::Protocol::Rep0).expect("server socket");
        server.listen(&address).expect("listen");
        let client = MediaClient::connect(&address).expect("connect");
        let (release, released) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let request = server.recv().expect("request");
            let request = String::from_utf8(request.to_vec()).expect("utf8 request");
            let reply = serde_json::to_vec(&response).expect("serialize response");
            server
                .send(nng::Message::from(&reply[..]))
                .map_err(|(_, e)| e)
                .expect("reply");
            // Only the sender's drop wakes this: the client is done by then.
            let _ = released.recv();
            request
        });
        (client, Node { release, handle })
    }

    #[test]
    fn set_mute_sends_the_mute_and_answers_the_nodes_mute() {
        let (client, node) = node_answering(Response::Ok {
            data: Some(ResponseData::Muted(Some(true))),
        });
        assert!(client.set_mute(true).unwrap());
        assert_eq!(node.request(), r#"{"set_mute":{"muted":true}}"#);
    }

    #[test]
    fn set_mute_off_answers_false() {
        let (client, node) = node_answering(Response::Ok {
            data: Some(ResponseData::Muted(Some(false))),
        });
        assert!(!client.set_mute(false).unwrap());
        assert_eq!(node.request(), r#"{"set_mute":{"muted":false}}"#);
    }

    #[test]
    fn set_mute_without_a_reported_mute_is_an_unexpected_answer() {
        let (client, _request) = node_answering(Response::Ok {
            data: Some(ResponseData::Muted(None)),
        });
        assert!(matches!(
            client.set_mute(true),
            Err(ClientError::Service(message)) if message == "Unexpected response data type"
        ));
    }

    #[test]
    fn set_mute_refused_is_an_error_with_the_nodes_message() {
        let (client, _request) = node_answering(Response::Err {
            message: "no output".to_string(),
        });
        assert!(matches!(
            client.set_mute(true),
            Err(ClientError::Refused(message)) if message == "no output"
        ));
    }

    #[test]
    fn muted_of_reads_only_a_muted_answer() {
        assert_eq!(muted_of(ResponseData::Muted(Some(true))), Some(true));
        assert_eq!(muted_of(ResponseData::Muted(Some(false))), Some(false));
        assert_eq!(muted_of(ResponseData::Muted(None)), None);
        assert_eq!(muted_of(ResponseData::Length(3)), None);
    }
}

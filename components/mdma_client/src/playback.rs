//! Playback backend abstraction — works in both gateway and direct mode.

use media_client::{
    into_now_playing, into_transport, muted_of, AudioOutputConfig, AudioSinkInfo, ClientError,
    Command, ContentHash, Deck, MediaClient, PlayRef, PositionMs, QueuePlace, RecordingId,
    Response, ResponseData, SourceName, TransportStatus, UpNext,
};

/// Abstraction for playback commands, works in both gateway and direct mode.
/// A clone shares the connection.
#[derive(Clone)]
pub enum PlaybackBackend {
    Direct(MediaClient),
    Gateway(gateway_client::GatewayClient),
}

impl PlaybackBackend {
    /// Connect directly to the playback IPC socket.
    pub fn connect_direct(socket: &str) -> Result<Self, ClientError> {
        let client = MediaClient::connect(socket)?;
        Ok(PlaybackBackend::Direct(client))
    }

    /// Connect to playback via gateway.
    pub fn connect_gateway(gateway: &str) -> Result<Self, ClientError> {
        let gw = gateway_client::GatewayClient::connect(gateway)?;
        Ok(PlaybackBackend::Gateway(gw))
    }

    /// Connect using gateway if provided, otherwise direct.
    pub fn connect(gateway: Option<&str>, socket: &str) -> Result<Self, ClientError> {
        match gateway {
            Some(gw) => Self::connect_gateway(gw),
            None => Self::connect_direct(socket),
        }
    }

    /// Why a request on this connection found the node unreachable since this was
    /// last asked, if one did. The `Node` asks, and drops a connection that went dead.
    pub fn take_unreachable(&self) -> Option<String> {
        match self {
            PlaybackBackend::Direct(c) => c.take_unreachable(),
            PlaybackBackend::Gateway(gw) => gw.take_unreachable(),
        }
    }

    pub fn play_queue(&self) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.play_queue(),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::PlayQueue),
        }
    }

    pub fn skip(&self) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.skip(),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::Skip),
        }
    }

    pub fn stop(&self, deck: Deck) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.stop(deck),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::Stop { deck }),
        }
    }

    pub fn pause(&self, deck: Deck) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.pause(deck),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::Pause { deck }),
        }
    }

    pub fn resume(&self, deck: Deck) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.resume(deck),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::Resume { deck }),
        }
    }

    /// Move the audible track to `position` (kept within the track); playing
    /// stays playing, paused stays paused. Refused with "nothing loaded" when
    /// idle. Answers where the track is now.
    pub fn seek(&self, deck: Deck, position: PositionMs) -> Result<TransportStatus, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.seek(deck, position),
            PlaybackBackend::Gateway(gw) => gw_extract(
                gw,
                Command::Seek {
                    deck,
                    position_ms: position,
                },
                into_transport,
            ),
        }
    }

    /// Play `hash` (a full one) at once, holding what is audible to go back to
    /// (ADR-031). Previewing again replaces the preview.
    pub fn preview(&self, deck: Deck, hash: ContentHash) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.preview(deck, hash),
            PlaybackBackend::Gateway(gw) => gw_command(
                gw,
                Command::Preview {
                    deck,
                    hash,
                    from_ms: None,
                    click: None,
                },
            ),
        }
    }

    /// Play `recording` at once as a held listen (ADR-065): what is audible is
    /// held, and playback goes back to it when the recording ends. Never
    /// queued, never a play. A recording the node cannot play is refused.
    pub fn preview_recording(&self, deck: Deck, recording: RecordingId) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.preview_recording(deck, recording),
            PlaybackBackend::Gateway(gw) => {
                gw_command(gw, Command::PreviewRecording { deck, recording })
            }
        }
    }

    /// End the preview and go back to what it held; nothing happens when no
    /// preview runs. Answers what is audible afterwards (`None`: nothing was
    /// held, so playback is idle).
    pub fn end_preview(&self, deck: Deck) -> Result<Option<PlayRef>, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.end_preview(deck),
            PlaybackBackend::Gateway(gw) => {
                gw_extract(gw, Command::EndPreview { deck }, into_now_playing)
            }
        }
    }

    /// Transport state, audible track, position and duration of `deck`.
    pub fn get_transport(&self, deck: Deck) -> Result<TransportStatus, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.get_transport(deck),
            PlaybackBackend::Gateway(gw) => {
                gw_extract(gw, Command::GetTransport { deck }, into_transport)
            }
        }
    }

    /// What is audible: a track, or a recording held as a listen.
    pub fn now_playing(&self) -> Result<Option<PlayRef>, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.now_playing(),
            PlaybackBackend::Gateway(gw) => gw_extract(gw, Command::NowPlaying, into_now_playing),
        }
    }

    /// Put `entries` into Up next as one block, in the order given, atomically:
    /// a refused entry changes nothing.
    pub fn queue_insert(
        &self,
        at: QueuePlace,
        entries: Vec<(ContentHash, SourceName)>,
    ) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.queue_insert(at, entries),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::QueueInsert { at, entries }),
        }
    }

    /// Play `entries` now on `deck`, in the order given, in one atomic request;
    /// `up_next` says whether Up next is kept behind them or replaced.
    pub fn queue_now(
        &self,
        deck: Deck,
        entries: Vec<(ContentHash, SourceName)>,
        up_next: UpNext,
    ) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.queue_now(deck, entries, up_next),
            PlaybackBackend::Gateway(gw) => gw_command(
                gw,
                Command::QueueNow {
                    deck,
                    entries,
                    up_next,
                },
            ),
        }
    }

    pub fn queue_list(&self) -> Result<Vec<ContentHash>, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.queue_list(),
            PlaybackBackend::Gateway(gw) => gw_extract(gw, Command::QueueList, |data| {
                if let ResponseData::Queue(hashes) = data {
                    Some(hashes)
                } else {
                    None
                }
            }),
        }
    }

    pub fn queue_clear(&self) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.queue_clear(),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::QueueClear),
        }
    }

    pub fn queue_replace(
        &self,
        entries: Vec<(ContentHash, SourceName)>,
    ) -> Result<(), ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.queue_replace(entries),
            PlaybackBackend::Gateway(gw) => gw_command(gw, Command::QueueReplace { entries }),
        }
    }

    pub fn queue_remove(&self, hashes: Vec<ContentHash>) -> Result<usize, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.queue_remove(hashes),
            PlaybackBackend::Gateway(gw) => {
                gw_extract(gw, Command::QueueRemove { hashes }, |data| {
                    if let ResponseData::Count(n) = data {
                        Some(n)
                    } else {
                        None
                    }
                })
            }
        }
    }

    pub fn session(&self) -> Result<Option<String>, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.get_session(),
            PlaybackBackend::Gateway(gw) => gw_extract(gw, Command::GetSession, |data| {
                if let ResponseData::Session(id) = data {
                    Some(id)
                } else {
                    None
                }
            }),
        }
    }

    pub fn list_audio_outputs(&self) -> Result<Vec<AudioSinkInfo>, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.list_audio_outputs(),
            PlaybackBackend::Gateway(gw) => gw_extract(gw, Command::ListAudioOutputs, |data| {
                if let ResponseData::AudioOutputs(sinks) = data {
                    Some(sinks)
                } else {
                    None
                }
            }),
        }
    }

    pub fn set_audio_output(&self, device_name: String) -> Result<AudioOutputConfig, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.set_audio_output(device_name),
            PlaybackBackend::Gateway(gw) => {
                gw_extract(gw, Command::SetAudioOutput { device_name }, |data| {
                    if let ResponseData::AudioOutput(cfg) = data {
                        Some(cfg)
                    } else {
                        None
                    }
                })
            }
        }
    }

    /// Mute or unmute the node (ADR-064): it plays on with its clock, health
    /// and plays unchanged, and renders silence. Answers the mute it now has.
    pub fn set_mute(&self, muted: bool) -> Result<bool, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.set_mute(muted),
            PlaybackBackend::Gateway(gw) => gw_extract(gw, Command::SetMute { muted }, muted_of),
        }
    }

    pub fn get_audio_output(&self) -> Result<AudioOutputConfig, ClientError> {
        match self {
            PlaybackBackend::Direct(c) => c.get_audio_output(),
            PlaybackBackend::Gateway(gw) => gw_extract(gw, Command::GetAudioOutput, |data| {
                if let ResponseData::AudioOutput(cfg) = data {
                    Some(cfg)
                } else {
                    None
                }
            }),
        }
    }
}

fn gw_command(gw: &gateway_client::GatewayClient, cmd: Command) -> Result<(), ClientError> {
    match gw.playback_command(&cmd)? {
        Response::Ok { .. } => Ok(()),
        Response::Err { message } => Err(ClientError::Refused(message)),
    }
}

fn gw_extract<T>(
    gw: &gateway_client::GatewayClient,
    cmd: Command,
    extract: fn(ResponseData) -> Option<T>,
) -> Result<T, ClientError> {
    match gw.playback_command(&cmd)? {
        Response::Err { message } => Err(ClientError::Refused(message)),
        Response::Ok { data: Some(data) } => extract(data)
            .ok_or_else(|| ClientError::Service("Unexpected response data type".to_string())),
        Response::Ok { data: None } => {
            Err(ClientError::Service("Missing response data".to_string()))
        }
    }
}

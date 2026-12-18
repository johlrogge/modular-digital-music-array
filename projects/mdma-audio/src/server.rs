use library_ipc_client::LibraryClient;
use music_primitives::ContentHash;
use playback_engine::{PlaybackEngine, TrackId};
use playback_primitives::{AudioSinkInfo, Click, PositionMs, RateConversion};
use std::collections::HashMap;
use std::path::PathBuf;
use stream_source_protocol::{
    AudioOutputConfig, StreamCommand, StreamPlaybackState, StreamResponse, StreamTrackInfo,
};
use tracing::{debug, info, warn};

/// Commands that only read state. They are polled frequently (mdma-playback
/// asks `Loaded` every 200 ms), so they are logged at debug, not info.
fn is_read_only(command: &StreamCommand) -> bool {
    matches!(
        command,
        StreamCommand::Loaded
            | StreamCommand::Ping
            | StreamCommand::ListOutputs
            | StreamCommand::GetOutput
    )
}

fn engine_audio_config_to_protocol(
    c: playback_engine::AudioOutputConfig,
    status: &playback_engine::EngineStatus,
) -> AudioOutputConfig {
    AudioOutputConfig {
        device_name: c.device_name,
        sample_rate: status.output_rate,
        channels: None,
        conversion: status.conversion.map(conversion_to_protocol),
    }
}

fn conversion_to_protocol(c: playback_engine::Conversion) -> RateConversion {
    match c {
        playback_engine::Conversion::BitPerfect => RateConversion::BitPerfect,
        playback_engine::Conversion::Resampled { from, to } => RateConversion::Resampled {
            from: from.get(),
            to: to.get(),
        },
        playback_engine::Conversion::Unchecked => RateConversion::Unchecked,
    }
}

fn engine_sink_to_protocol(s: playback_engine::AudioSink) -> AudioSinkInfo {
    AudioSinkInfo {
        name: s.name,
        description: Some(s.description),
        max_sample_rate: Some(s.max_sample_rate),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadedState {
    Playing,
    Paused,
}

/// Library metadata for a track known to the engine.
struct LoadedTrack {
    content_hash: ContentHash,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
}

/// A track resolved through the library: where it lives plus its metadata.
struct ResolvedTrack {
    path: PathBuf,
    meta: LoadedTrack,
}

/// Drop metadata for ids the engine no longer owns. The engine is the single
/// owner of track lifetime: a track can be live while neither audible nor
/// reported as next (around a commit), so liveness is the only safe criterion.
fn prune_tracks(tracks: &mut HashMap<TrackId, LoadedTrack>, is_live: impl Fn(TrackId) -> bool) {
    tracks.retain(|id, _| is_live(*id));
}

/// Move the metadata of track `from` to the id `to` it now has (a seek makes
/// the engine restart the track under a new id). Nothing to move for an
/// unknown id.
fn carry_meta(tracks: &mut HashMap<TrackId, LoadedTrack>, from: TrackId, to: TrackId) {
    if let Some(meta) = tracks.remove(&from) {
        tracks.insert(to, meta);
    }
}

/// Build the Loaded response payload describing the audible track and the
/// track that plays next (`preloaded` in the protocol).
fn build_loaded_info(
    tracks: &HashMap<TrackId, LoadedTrack>,
    audible: Option<TrackId>,
    preloaded: Option<TrackId>,
    play_state: LoadedState,
    finished: bool,
    position_ms: Option<u64>,
    duration_ms: Option<u64>,
) -> Option<StreamTrackInfo> {
    let current = tracks.get(&audible?)?;
    let state = if finished {
        StreamPlaybackState::Finished
    } else if play_state == LoadedState::Playing {
        StreamPlaybackState::Playing
    } else {
        StreamPlaybackState::Paused
    };
    Some(StreamTrackInfo {
        state,
        content_hash: Some(current.content_hash.clone()),
        title: current.title.clone(),
        artist: current.artist.clone(),
        album: current.album.clone(),
        position_ms,
        duration_ms,
        preloaded: preloaded
            .and_then(|id| tracks.get(&id))
            .map(|t| t.content_hash.clone()),
    })
}

pub struct Server {
    engine: PlaybackEngine,
    socket: nng::Socket,
    library_socket: String,
    music_dir: PathBuf,
    tracks: HashMap<TrackId, LoadedTrack>,
    play_state: LoadedState,
}

impl Server {
    pub fn new(
        engine: PlaybackEngine,
        socket: nng::Socket,
        library_socket: String,
        music_dir: PathBuf,
    ) -> Self {
        Self {
            engine,
            socket,
            library_socket,
            music_dir,
            tracks: HashMap::new(),
            play_state: LoadedState::Paused,
        }
    }

    /// Drop metadata for tracks the engine no longer owns.
    fn prune(&mut self) {
        let engine = &self.engine;
        prune_tracks(&mut self.tracks, |id| engine.is_live(id));
    }

    pub async fn run(&mut self) -> color_eyre::Result<()> {
        info!("mdma-audio server starting...");
        loop {
            let msg = self.socket.recv()?;
            let response = self.handle_message(&msg).await;
            let bytes = serde_json::to_vec(&response)?;
            self.socket
                .send(bytes.as_slice())
                .map_err(|(_, e)| color_eyre::eyre::eyre!("nng send error: {}", e))?;
        }
    }

    /// Parse one request and answer it. A message that is not a valid
    /// command (unknown command, bad JSON) gets an `Error` response; it must
    /// never end the serve loop.
    async fn handle_message(&mut self, msg: &[u8]) -> StreamResponse {
        match serde_json::from_slice::<StreamCommand>(msg) {
            Ok(command) => {
                // Read-only queries are polled several times a second; keep
                // them out of the info log so it does not rotate away history.
                let read_only = is_read_only(&command);
                if read_only {
                    debug!("Received command: {:?}", command);
                } else {
                    info!("Received command: {:?}", command);
                }
                let response = self.handle_command(command).await;
                if read_only && !matches!(response, StreamResponse::Error { .. }) {
                    debug!("Sending response: {:?}", response);
                } else {
                    info!("Sending response: {:?}", response);
                }
                response
            }
            Err(e) => {
                warn!("Invalid command: {}", e);
                StreamResponse::Error {
                    message: format!("invalid command: {e}"),
                }
            }
        }
    }

    async fn handle_command(&mut self, command: StreamCommand) -> StreamResponse {
        match command {
            StreamCommand::Load {
                content_hash,
                click,
            } => self.handle_load(content_hash, click).await,
            StreamCommand::Preload { content_hash } => self.handle_preload(content_hash),
            StreamCommand::ClearPreload => self.handle_clear_preload(),
            StreamCommand::Play => self.handle_play(),
            StreamCommand::Pause => self.handle_pause(),
            StreamCommand::Stop => self.handle_stop(),
            StreamCommand::Seek { position_ms } => self.handle_seek(position_ms),
            StreamCommand::Loaded => self.handle_loaded(),
            StreamCommand::ListOutputs => self.handle_list_outputs(),
            StreamCommand::SetOutput { device_name } => self.handle_set_output(device_name),
            StreamCommand::GetOutput => self.handle_get_output(),
            StreamCommand::SetMute { muted } => self.handle_set_mute(muted),
            StreamCommand::Ping => StreamResponse::Pong,
        }
    }

    /// Look up a track in the library and compute its full path.
    fn resolve_path(&self, content_hash: &ContentHash) -> Result<ResolvedTrack, String> {
        let client = LibraryClient::connect(&self.library_socket).map_err(|e| {
            warn!("Failed to connect to library: {}", e);
            format!("Failed to connect to library: {}", e)
        })?;

        let track_info = client.get_track(content_hash).map_err(|e| {
            warn!("Failed to get track {}: {}", content_hash.as_str(), e);
            format!("Track not found: {}", e)
        })?;

        let blob_path = track_info
            .blob_path
            .clone()
            .ok_or_else(|| "Track has no blob path".to_string())?;

        Ok(ResolvedTrack {
            path: self.music_dir.join(blob_path),
            meta: LoadedTrack {
                content_hash: content_hash.clone(),
                title: track_info.title,
                artist: track_info.artist,
                album: track_info.album,
            },
        })
    }

    /// The click (the editor's metronome) belongs to the track loaded with it: a load without
    /// one is a plain track, so only a track loaded with a click ever ticks.
    async fn handle_load(
        &mut self,
        content_hash: ContentHash,
        click: Option<Click>,
    ) -> StreamResponse {
        let resolved = match self.resolve_path(&content_hash) {
            Ok(r) => r,
            Err(message) => return StreamResponse::Error { message },
        };
        info!("Loading track from {:?}", resolved.path);

        // If the hash is the preloaded track the engine reuses it (same id).
        if let Err(e) = self.engine.load_track(&resolved.path, click).await {
            warn!("Failed to load track: {}", e);
            return StreamResponse::Error {
                message: format!("Failed to load track: {}", e),
            };
        }

        self.play_state = LoadedState::Paused;
        self.prune();
        if let Some(id) = self.engine.audible_track_id() {
            self.tracks.insert(id, resolved.meta);
        }

        StreamResponse::Ok
    }

    fn handle_preload(&mut self, content_hash: ContentHash) -> StreamResponse {
        // `next` is the committed (promoted) track if there is one; asking
        // for that same track again is a no-op.
        let already_preloaded = self
            .engine
            .next_track_id()
            .and_then(|id| self.tracks.get(&id))
            .is_some_and(|t| t.content_hash == content_hash);
        if already_preloaded {
            return StreamResponse::Ok;
        }

        let resolved = match self.resolve_path(&content_hash) {
            Ok(r) => r,
            Err(message) => return StreamResponse::Error { message },
        };
        info!("Preloading track from {:?}", resolved.path);

        match self.engine.preload_track(&resolved.path) {
            Ok(id) => {
                self.prune();
                self.tracks.insert(id, resolved.meta);
                StreamResponse::Ok
            }
            Err(e) => {
                warn!("Failed to preload track: {}", e);
                StreamResponse::Error {
                    message: format!("Failed to preload track: {}", e),
                }
            }
        }
    }

    fn handle_clear_preload(&mut self) -> StreamResponse {
        self.engine.clear_preload();
        self.prune();
        StreamResponse::Ok
    }

    fn handle_play(&mut self) -> StreamResponse {
        if self.engine.audible_track_id().is_none() {
            return StreamResponse::Error {
                message: "nothing loaded".to_string(),
            };
        }

        if let Err(e) = self.engine.play() {
            warn!("Play failed: {}", e);
            return StreamResponse::Error {
                message: format!("Play failed: {}", e),
            };
        }

        self.play_state = LoadedState::Playing;
        StreamResponse::Ok
    }

    fn handle_pause(&mut self) -> StreamResponse {
        if self.engine.audible_track_id().is_none() {
            return StreamResponse::Ok;
        }

        if let Err(e) = self.engine.stop() {
            warn!("Pause (stop) failed: {}", e);
        }
        self.play_state = LoadedState::Paused;
        StreamResponse::Ok
    }

    fn handle_stop(&mut self) -> StreamResponse {
        if self.engine.audible_track_id().is_some() {
            if let Err(e) = self.engine.stop() {
                warn!("Stop failed: {}", e);
            }
            if let Err(e) = self.engine.unload_track() {
                warn!("Unload failed: {}", e);
            }
            // The stream stays active: stop/unload pause the engine, whose
            // output callback keeps running (emitting silence) so the next
            // load_track flush is serviced promptly. Unloading also drops
            // any preload.
            self.play_state = LoadedState::Paused;
        }
        self.prune();
        StreamResponse::Ok
    }

    /// Seek the audible track. The engine leaves the track stopped, so a
    /// track that was playing is resumed: the play state stays as it was.
    /// The engine also dropped any preload; the queue manager re-issues it.
    fn handle_seek(&mut self, position: PositionMs) -> StreamResponse {
        let Some(before) = self.engine.audible_track_id() else {
            return StreamResponse::Error {
                message: "nothing loaded".to_string(),
            };
        };
        if let Err(e) = self.engine.seek_ms(position) {
            warn!("Seek failed: {}", e);
            return StreamResponse::Error {
                message: format!("Seek failed: {}", e),
            };
        }
        self.carry_meta(Some(before));
        match self.resume() {
            Ok(()) => StreamResponse::Ok,
            Err(message) => StreamResponse::Error { message },
        }
    }

    /// Bring the metadata along after the engine restarted the audible track
    /// (`before` is its id, if there was one): a seek or an output switch
    /// gives it a new id, and `Loaded` would report nothing without it.
    fn carry_meta(&mut self, before: Option<TrackId>) {
        if let (Some(before), Some(after)) = (before, self.engine.audible_track_id()) {
            carry_meta(&mut self.tracks, before, after);
        }
        self.prune();
    }

    /// Play again a track that was playing: the engine leaves a seeked track
    /// stopped. An output switch needs no resume, the engine keeps the
    /// transport state there ([`PlaybackEngine::set_output`]).
    fn resume(&mut self) -> Result<(), String> {
        if self.play_state == LoadedState::Playing && self.engine.audible_track_id().is_some() {
            if let Err(e) = self.engine.play() {
                warn!("Resume after restart failed: {}", e);
                return Err(format!("Resume after restart failed: {}", e));
            }
        }
        Ok(())
    }

    fn handle_loaded(&mut self) -> StreamResponse {
        // Commit observed promotions before reporting.
        self.engine.reconcile();
        // A speaker that stopped pulling while something is loaded: the node
        // plays on silently and muted (ADR-064 section 6). The track restarts
        // under a new id, as in an output switch.
        let before = self.engine.audible_track_id();
        match self.engine.silence_if_stalled() {
            Ok(true) => self.carry_meta(before),
            Ok(false) => {}
            Err(e) => warn!("Falling back to the silent output failed: {}", e),
        }
        self.prune();

        // One observation for every field.
        let status = self.engine.status();
        StreamResponse::Loaded {
            info: build_loaded_info(
                &self.tracks,
                status.audible,
                status.next,
                self.play_state,
                status.finished,
                status.position_ms,
                status.duration_ms,
            ),
            output: Some(status.output),
            muted: Some(status.muted),
        }
    }

    /// Mute or unmute: the engine renders silence and plays on (ADR-064).
    /// Unmuting a node that plays silently tries the speaker again, which
    /// restarts the track under a new id; if the speaker is listed but still
    /// fails to open, the node is muted again and the request answered Ok:
    /// `Loaded` and the mute events carry the state the node ended in. A
    /// speaker that is not there at all is refused as an error, and nothing
    /// changes.
    fn handle_set_mute(&mut self, muted: bool) -> StreamResponse {
        let before = self.engine.audible_track_id();
        let result = self.engine.set_muted(muted);
        self.carry_meta(before);
        match result {
            Ok(_) => StreamResponse::Ok,
            Err(e) => StreamResponse::Error {
                message: e.to_string(),
            },
        }
    }

    fn handle_list_outputs(&self) -> StreamResponse {
        match self.engine.list_outputs() {
            Ok(sinks) => StreamResponse::Outputs {
                sinks: sinks.into_iter().map(engine_sink_to_protocol).collect(),
            },
            Err(e) => StreamResponse::Error {
                message: e.to_string(),
            },
        }
    }

    fn handle_set_output(&mut self, device_name: String) -> StreamResponse {
        // The engine restarts the audible track on the new output, under a
        // new id.
        let before = self.engine.audible_track_id();
        match self.engine.set_output(device_name) {
            Ok(config) => {
                self.carry_meta(before);
                StreamResponse::Output {
                    config: engine_audio_config_to_protocol(config, &self.engine.status()),
                }
            }
            Err(e) => StreamResponse::Error {
                message: e.to_string(),
            },
        }
    }

    fn handle_get_output(&self) -> StreamResponse {
        let config = self.engine.get_output().clone();
        StreamResponse::Output {
            config: engine_audio_config_to_protocol(config, &self.engine.status()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn polling_commands_are_read_only_and_state_changes_are_not() {
        assert!(is_read_only(&StreamCommand::Loaded));
        assert!(is_read_only(&StreamCommand::Ping));
        assert!(!is_read_only(&StreamCommand::Play));
        assert!(!is_read_only(&StreamCommand::Pause));
        assert!(!is_read_only(&StreamCommand::Stop));
        assert!(!is_read_only(&StreamCommand::ClearPreload));
    }

    /// A [`Server`] plus the directory holding its engine config. The directory
    /// outlives the engine and is removed on drop, also when a test panics.
    struct TestServer {
        server: Server,
        _dir: tempfile::TempDir,
    }

    impl std::ops::Deref for TestServer {
        type Target = Server;
        fn deref(&self) -> &Server {
            &self.server
        }
    }

    impl std::ops::DerefMut for TestServer {
        fn deref_mut(&mut self) -> &mut Server {
            &mut self.server
        }
    }

    fn make_server() -> TestServer {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("audio_config.json");

        // No audio output: CI has no sound server, and nothing here is heard.
        let engine = PlaybackEngine::new_headless(config_path).unwrap();
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let server = Server::new(
            engine,
            socket,
            nng_transport::unique_inproc("audio-lib"),
            PathBuf::from("/music"),
        );
        TestServer { server, _dir: dir }
    }

    /// Ping → Pong serialization roundtrip.
    #[tokio::test]
    async fn ping_returns_pong() {
        let mut server = make_server();
        let response = server.handle_command(StreamCommand::Ping).await;
        assert!(matches!(response, StreamResponse::Pong));
    }

    /// Serialized Ping deserializes and produces a serializable Pong.
    #[test]
    fn ping_pong_serde_roundtrip() {
        // Deserialize command
        let cmd: StreamCommand = serde_json::from_str(r#"{"cmd":"ping"}"#).unwrap();
        assert!(matches!(cmd, StreamCommand::Ping));

        // Serialize response
        let resp = StreamResponse::Pong;
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(json, r#"{"status":"pong"}"#);
    }

    /// Play with nothing loaded returns error.
    #[tokio::test]
    async fn play_nothing_loaded_returns_error() {
        let mut server = make_server();
        let response = server.handle_command(StreamCommand::Play).await;
        assert!(matches!(response, StreamResponse::Error { .. }));
        if let StreamResponse::Error { message } = response {
            assert_eq!(message, "nothing loaded");
        }
    }

    /// Seek with nothing loaded returns error, like Play.
    #[tokio::test]
    async fn seek_nothing_loaded_returns_error() {
        let mut server = make_server();
        let response = server
            .handle_command(StreamCommand::Seek {
                position_ms: PositionMs::new(1_000),
            })
            .await;
        let StreamResponse::Error { message } = response else {
            panic!("expected error");
        };
        assert_eq!(message, "nothing loaded");
    }

    /// Seek is a state change, so it is logged at info like Play.
    #[test]
    fn seek_is_not_read_only() {
        assert!(!is_read_only(&StreamCommand::Seek {
            position_ms: PositionMs::START
        }));
    }

    #[test]
    fn carry_meta_moves_the_metadata_to_the_new_id() {
        let mut t = tracks(&[(1, "a"), (2, "b")]);
        carry_meta(&mut t, 1, 7);
        let mut ids: Vec<_> = t.keys().copied().collect();
        ids.sort();
        assert_eq!(ids, vec![2, 7]);
        assert_eq!(t[&7].content_hash, ContentHash::new("a"));
    }

    #[test]
    fn carry_meta_for_an_unknown_id_changes_nothing() {
        let mut t = tracks(&[(1, "a")]);
        carry_meta(&mut t, 5, 7);
        assert_eq!(t.keys().copied().collect::<Vec<_>>(), vec![1]);
    }

    /// The real engine restarts a seeked track under a new id. A fake source
    /// cannot show that, so this loads a real file through the real decoder,
    /// engine and seek path (the engine has no audio output here).
    #[tokio::test]
    async fn loaded_still_describes_the_track_after_a_seek() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/ascending.flac");
        assert!(path.exists(), "fixture missing: {}", path.display());
        let mut server = make_server();
        server
            .engine
            .load_track(&path, None)
            .await
            .expect("load the fixture");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));
        server.play_state = LoadedState::Paused;

        let response = server
            .handle_command(StreamCommand::Seek {
                position_ms: PositionMs::new(100),
            })
            .await;
        assert!(matches!(response, StreamResponse::Ok), "{response:?}");

        let StreamResponse::Loaded {
            info: Some(info), ..
        } = server.handle_loaded()
        else {
            panic!("Loaded lost the track after a seek");
        };
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
        assert_eq!(info.state, StreamPlaybackState::Paused);
    }

    /// Consume samples as the output would until `Loaded` satisfies `done`;
    /// returns that `Loaded`. The engine is driven by hand (nothing runs in the
    /// background), so this counts pulls instead of waiting.
    fn pull_until_loaded(
        server: &mut Server,
        what: &str,
        done: impl Fn(&StreamTrackInfo) -> bool,
    ) -> StreamTrackInfo {
        for _ in 0..playback_engine::PULL_LIMIT {
            server
                .engine
                .pull_for_test(playback_engine::PULL_BLOCK_SAMPLES);
            let StreamResponse::Loaded {
                info: Some(info), ..
            } = server.handle_loaded()
            else {
                panic!("Loaded lost the track while waiting for {what}");
            };
            if done(&info) {
                return info;
            }
        }
        panic!("never reached {what}");
    }

    /// A seek while playing must leave the track playing: position moves on
    /// past the target, the hash stays, and the track finishes when played out.
    #[tokio::test]
    async fn a_seek_while_playing_keeps_the_track_playing_to_its_end() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/medium.flac");
        let mut server = make_server();
        server
            .engine
            .load_track(&path, None)
            .await
            .expect("load the fixture");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));
        let played = server.handle_command(StreamCommand::Play).await;
        assert!(matches!(played, StreamResponse::Ok), "{played:?}");

        let seek = |ms| StreamCommand::Seek {
            position_ms: PositionMs::new(ms),
        };
        let response = server.handle_command(seek(10_000)).await;
        assert!(matches!(response, StreamResponse::Ok), "{response:?}");
        let info = pull_until_loaded(&mut server, "the position to pass the target", |i| {
            i.position_ms.is_some_and(|p| p >= 11_000)
        });
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
        assert_eq!(info.state, StreamPlaybackState::Playing);

        let duration = info.duration_ms.expect("a duration");
        let response = server.handle_command(seek(duration - 300)).await;
        assert!(matches!(response, StreamResponse::Ok), "{response:?}");
        let info = pull_until_loaded(&mut server, "the track to finish", |i| {
            i.state == StreamPlaybackState::Finished
        });
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
    }

    /// How playback restores a held track: Load (the source is Paused), Seek
    /// while not playing, then Play. The track must play on from the target.
    #[tokio::test]
    async fn load_then_seek_while_paused_then_play_plays_from_the_target() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/medium.flac");
        let mut server = make_server();
        // What `handle_load` does once the library has resolved the path.
        server
            .engine
            .load_track(&path, None)
            .await
            .expect("load the fixture");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));
        server.play_state = LoadedState::Paused;

        let seek = server
            .handle_command(StreamCommand::Seek {
                position_ms: PositionMs::new(10_000),
            })
            .await;
        assert!(matches!(seek, StreamResponse::Ok), "{seek:?}");
        let play = server.handle_command(StreamCommand::Play).await;
        assert!(matches!(play, StreamResponse::Ok), "{play:?}");

        let info = pull_until_loaded(&mut server, "the position to pass the target", |i| {
            i.position_ms.is_some_and(|p| p >= 11_000)
        });
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
        assert_eq!(info.state, StreamPlaybackState::Playing);
    }

    /// One source of truth for the stream rates: the PipeWire drop-in the
    /// package ships allows exactly the rates the engine plans with.
    #[test]
    fn the_shipped_pipewire_rates_are_the_engines_standard_rates() {
        let conf = include_str!(
            "../../../void-packages/srcpkgs/mdma-audio/files/rootfs/usr/share/pipewire/pipewire.conf.d/10-mdma-rates.conf"
        );
        let list = conf
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .find_map(|line| line.split_once("default.clock.allowed-rates"))
            .map(|(_, rest)| rest)
            .and_then(|rest| rest.split_once('[')?.1.split_once(']'))
            .map(|(rates, _)| rates)
            .expect("an allowed-rates list");
        let rates: Vec<u32> = list
            .split_whitespace()
            .map(|r| r.parse().expect("a rate"))
            .collect();
        assert_eq!(rates, playback_engine::stream_rate::STANDARD_RATES);
    }

    /// Switching output restarts the audible track under a new id, like a
    /// seek: the metadata must follow it and a playing track must play on.
    #[tokio::test]
    async fn a_track_playing_through_an_output_switch_keeps_its_metadata_and_plays_on() {
        use playback_engine::stream_rate::SinkRates;

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/medium.flac");
        let mut server = make_server();
        server
            .engine
            .load_track(&path, None)
            .await
            .expect("load the fixture");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));
        let played = server.handle_command(StreamCommand::Play).await;
        assert!(matches!(played, StreamResponse::Ok), "{played:?}");
        pull_until_loaded(&mut server, "the start to play", |i| {
            i.position_ms.is_some_and(|p| p >= 500)
        });

        let before = server.engine.audible_track_id();
        server
            .engine
            .apply_output_for_test("hi-res-dac".to_string(), SinkRates::discrete(&[96_000]))
            .expect("switch output");
        server.carry_meta(before);

        let info = pull_until_loaded(&mut server, "the track to play on", |i| {
            i.position_ms.is_some_and(|p| p >= 1_500)
        });
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
        assert_eq!(info.state, StreamPlaybackState::Playing);
    }

    fn output_of(response: StreamResponse) -> AudioOutputConfig {
        match response {
            StreamResponse::Output { config } => config,
            other => panic!("expected Output, got {other:?}"),
        }
    }

    /// Mute goes to the engine, and `Loaded` reports it next to the health.
    #[tokio::test]
    async fn set_mute_mutes_the_engine_and_loaded_reports_it() {
        let mut server = make_server();
        let StreamResponse::Loaded { muted, .. } = server.handle_loaded() else {
            panic!("a Loaded answer");
        };
        assert_eq!(muted, Some(false));

        let response = server
            .handle_command(StreamCommand::SetMute { muted: true })
            .await;

        assert!(matches!(response, StreamResponse::Ok), "{response:?}");
        assert!(server.engine.is_muted());
        let StreamResponse::Loaded { muted, .. } = server.handle_loaded() else {
            panic!("a Loaded answer");
        };
        assert_eq!(muted, Some(true));
    }

    /// A node whose speaker cannot be opened still plays: silently, and
    /// `Loaded` says it is muted while the speaker is absent (ADR-064 section 6).
    #[tokio::test]
    async fn loaded_after_the_fall_back_to_silent_reports_muted_and_an_absent_speaker() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/medium.flac");
        let mut server = make_server();
        let broken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        server.engine.break_speaker_for_test(broken);
        server
            .engine
            .load_track(&path, None)
            .await
            .expect("a track loads without a speaker");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));
        let played = server.handle_command(StreamCommand::Play).await;
        assert!(matches!(played, StreamResponse::Ok), "{played:?}");

        let StreamResponse::Loaded {
            info: Some(info),
            output,
            muted,
        } = server.handle_loaded()
        else {
            panic!("a Loaded answer with a track");
        };

        assert_eq!(muted, Some(true));
        assert_eq!(output, Some(stream_source_protocol::OutputHealth::Absent));
        assert_eq!(info.state, StreamPlaybackState::Playing);
    }

    /// Unmuting a node that plays silently tries the speaker; if it still
    /// fails the request is answered Ok and `Loaded` shows the node muted.
    #[tokio::test]
    async fn unmuting_with_a_speaker_that_still_fails_answers_ok_and_loaded_reports_muted() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/medium.flac");
        let mut server = make_server();
        let broken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        server.engine.break_speaker_for_test(broken.clone());
        server.engine.list_speaker_for_test(std::sync::Arc::new(
            std::sync::atomic::AtomicBool::new(true),
        ));
        server.engine.load_track(&path, None).await.expect("load");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));

        let response = server
            .handle_command(StreamCommand::SetMute { muted: false })
            .await;

        assert!(matches!(response, StreamResponse::Ok), "{response:?}");
        let StreamResponse::Loaded {
            info: Some(info),
            muted,
            ..
        } = server.handle_loaded()
        else {
            panic!("a Loaded answer with a track");
        };
        assert_eq!(muted, Some(true));
        assert_eq!(
            info.content_hash,
            Some(ContentHash::new("a")),
            "the track keeps its metadata through the restart"
        );

        broken.store(false, std::sync::atomic::Ordering::Release);
        let response = server
            .handle_command(StreamCommand::SetMute { muted: false })
            .await;
        assert!(matches!(response, StreamResponse::Ok), "{response:?}");
        let StreamResponse::Loaded { muted, .. } = server.handle_loaded() else {
            panic!("a Loaded answer");
        };
        assert_eq!(muted, Some(false), "a working speaker unmutes");
    }

    /// Unmuting a node whose speaker is not there is refused, not answered
    /// Ok: the node stays silent and muted, and says why.
    #[tokio::test]
    async fn unmuting_with_the_speaker_missing_is_an_error_and_the_node_stays_muted() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/medium.flac");
        let mut server = make_server();
        let broken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let listed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        server.engine.break_speaker_for_test(broken);
        server.engine.list_speaker_for_test(listed);
        server.engine.load_track(&path, None).await.expect("load");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));

        let response = server
            .handle_command(StreamCommand::SetMute { muted: false })
            .await;

        let StreamResponse::Error { message } = response else {
            panic!("expected an error, got {response:?}");
        };
        assert_eq!(message, "No speaker connected");
        let StreamResponse::Loaded {
            info: Some(info),
            muted,
            ..
        } = server.handle_loaded()
        else {
            panic!("a Loaded answer with a track");
        };
        assert_eq!(muted, Some(true), "no flash of unmuted");
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
    }

    /// The stream rate in the output config is the rate the stream runs at
    /// now, not the retired configured rate, and says how the track got there.
    #[tokio::test]
    async fn the_output_config_reports_the_stream_rate_and_how_the_track_gets_there() {
        use playback_engine::stream_rate::SinkRates;
        use playback_primitives::RateConversion;

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data/medium.flac");
        let mut server = make_server();
        assert_eq!(
            output_of(server.handle_get_output()).sample_rate,
            None,
            "no output yet"
        );
        server
            .engine
            .load_track(&path, None)
            .await
            .expect("load the fixture");

        let config = output_of(server.handle_get_output());
        assert_eq!(config.sample_rate, Some(48_000));
        assert_eq!(config.conversion, Some(RateConversion::Unchecked));

        server
            .engine
            .apply_output_for_test("wide".to_string(), SinkRates::range(44_100, 768_000))
            .expect("switch output");
        let config = output_of(server.handle_get_output());
        assert_eq!(config.device_name.as_deref(), Some("wide"));
        assert_eq!(config.sample_rate, Some(48_000));
        assert_eq!(config.conversion, Some(RateConversion::BitPerfect));

        server
            .engine
            .apply_output_for_test("hi-res-dac".to_string(), SinkRates::discrete(&[96_000]))
            .expect("switch output");
        let config = output_of(server.handle_get_output());
        assert_eq!(config.sample_rate, Some(96_000));
        assert_eq!(
            config.conversion,
            Some(RateConversion::Resampled {
                from: 48_000,
                to: 96_000
            })
        );
    }

    /// Loaded with nothing loaded returns Loaded { info: None }.
    #[tokio::test]
    async fn loaded_when_nothing_loaded_returns_none() {
        let mut server = make_server();
        let response = server.handle_command(StreamCommand::Loaded).await;
        assert!(matches!(
            response,
            StreamResponse::Loaded { info: None, .. }
        ));
    }

    /// With no output created yet the source reports it as absent.
    #[tokio::test]
    async fn loaded_reports_absent_output_before_any_load() {
        let mut server = make_server();
        let response = server.handle_command(StreamCommand::Loaded).await;
        let StreamResponse::Loaded { output, .. } = response else {
            panic!("expected Loaded");
        };
        assert_eq!(output, Some(stream_source_protocol::OutputHealth::Absent));
    }

    /// Stop with nothing loaded is a no-op returning Ok.
    #[tokio::test]
    async fn stop_nothing_loaded_returns_ok() {
        let mut server = make_server();
        let response = server.handle_command(StreamCommand::Stop).await;
        assert!(matches!(response, StreamResponse::Ok));
    }

    /// Pause with nothing loaded is a no-op returning Ok.
    #[tokio::test]
    async fn pause_nothing_loaded_returns_ok() {
        let mut server = make_server();
        let response = server.handle_command(StreamCommand::Pause).await;
        assert!(matches!(response, StreamResponse::Ok));
    }

    fn track(hash: &str) -> LoadedTrack {
        LoadedTrack {
            content_hash: ContentHash::new(hash),
            title: Some(format!("title-{hash}")),
            artist: None,
            album: None,
        }
    }

    fn tracks(entries: &[(TrackId, &str)]) -> HashMap<TrackId, LoadedTrack> {
        entries.iter().map(|(id, h)| (*id, track(h))).collect()
    }

    fn info(
        tracks: &HashMap<TrackId, LoadedTrack>,
        audible: Option<TrackId>,
        preloaded: Option<TrackId>,
        play_state: LoadedState,
        finished: bool,
    ) -> Option<StreamTrackInfo> {
        build_loaded_info(
            tracks,
            audible,
            preloaded,
            play_state,
            finished,
            Some(10),
            Some(100),
        )
    }

    /// Preloading an unknown hash is an error (not the old placeholder).
    #[tokio::test]
    async fn preload_unknown_hash_returns_error() {
        let mut server = make_server();
        let response = server
            .handle_command(StreamCommand::Preload {
                content_hash: ContentHash::new("nope"),
            })
            .await;
        match response {
            StreamResponse::Error { message } => assert_ne!(message, "preload unsupported"),
            other => panic!("expected error, got {other:?}"),
        }
    }

    /// ClearPreload with nothing preloaded is Ok.
    #[tokio::test]
    async fn clear_preload_returns_ok() {
        let mut server = make_server();
        let response = server.handle_command(StreamCommand::ClearPreload).await;
        assert!(matches!(response, StreamResponse::Ok));
    }

    #[test]
    fn info_none_without_audible_track() {
        let t = tracks(&[(1, "a")]);
        assert!(info(&t, None, None, LoadedState::Paused, false).is_none());
    }

    #[test]
    fn info_reports_playing_and_paused() {
        let t = tracks(&[(1, "a")]);
        let playing = info(&t, Some(1), None, LoadedState::Playing, false).unwrap();
        assert_eq!(playing.state, StreamPlaybackState::Playing);
        let paused = info(&t, Some(1), None, LoadedState::Paused, false).unwrap();
        assert_eq!(paused.state, StreamPlaybackState::Paused);
    }

    #[test]
    fn info_finished_overrides_play_state() {
        let t = tracks(&[(1, "a")]);
        let i = info(&t, Some(1), None, LoadedState::Playing, true).unwrap();
        assert_eq!(i.state, StreamPlaybackState::Finished);
    }

    #[test]
    fn info_reports_audible_and_preloaded_hashes() {
        let t = tracks(&[(1, "a"), (2, "b")]);
        let i = info(&t, Some(1), Some(2), LoadedState::Playing, false).unwrap();
        assert_eq!(i.content_hash, Some(ContentHash::new("a")));
        assert_eq!(i.title.as_deref(), Some("title-a"));
        assert_eq!(i.preloaded, Some(ContentHash::new("b")));
        assert_eq!(i.position_ms, Some(10));
        assert_eq!(i.duration_ms, Some(100));
    }

    #[test]
    fn info_preloaded_none_when_no_preload() {
        let t = tracks(&[(1, "a")]);
        let i = info(&t, Some(1), None, LoadedState::Paused, false).unwrap();
        assert_eq!(i.preloaded, None);
    }

    /// Metadata lives exactly as long as the engine keeps the track alive.
    #[test]
    fn prune_drops_ids_the_engine_no_longer_has() {
        let mut t = tracks(&[(1, "a"), (2, "b"), (3, "c")]);
        prune_tracks(&mut t, |id| id == 2 || id == 3);
        let mut ids: Vec<_> = t.keys().copied().collect();
        ids.sort();
        assert_eq!(ids, vec![2, 3]);
        let i = info(&t, Some(2), Some(3), LoadedState::Playing, false).unwrap();
        assert_eq!(i.content_hash, Some(ContentHash::new("b")));
        assert_eq!(i.preloaded, Some(ContentHash::new("c")));
    }

    #[test]
    fn prune_everything_when_engine_empty() {
        let mut t = tracks(&[(1, "a"), (2, "b")]);
        prune_tracks(&mut t, |_| false);
        assert!(t.is_empty());
    }

    /// B1: during the commit window the engine has promoted B (live, reported
    /// as next) while A is still audible. B's metadata must survive pruning so
    /// that it is still there when B becomes audible.
    #[test]
    fn promoted_track_metadata_survives_until_it_is_audible() {
        let mut t = tracks(&[(1, "a"), (2, "b")]);
        // Engine: audible = A, next = B (promoted), both live.
        prune_tracks(&mut t, |id| id == 1 || id == 2);
        let before = info(&t, Some(1), Some(2), LoadedState::Playing, false).unwrap();
        assert_eq!(before.content_hash, Some(ContentHash::new("a")));
        assert_eq!(before.preloaded, Some(ContentHash::new("b")));
        // Boundary consumed: audible = B, A no longer live.
        prune_tracks(&mut t, |id| id == 2);
        let after = info(&t, Some(2), None, LoadedState::Playing, false).unwrap();
        assert_eq!(after.content_hash, Some(ContentHash::new("b")));
        assert_eq!(after.preloaded, None);
    }

    /// M3: an unparseable message gets an Error response and the server
    /// keeps serving.
    #[tokio::test]
    async fn unknown_command_gets_error_response_and_server_continues() {
        let mut server = make_server();
        let response = server.handle_message(br#"{"cmd":"bogus"}"#).await;
        assert!(matches!(response, StreamResponse::Error { .. }));
        let response = server.handle_message(b"not json at all").await;
        assert!(matches!(response, StreamResponse::Error { .. }));
        let response = server.handle_message(br#"{"cmd":"ping"}"#).await;
        assert!(matches!(response, StreamResponse::Pong));
    }
}

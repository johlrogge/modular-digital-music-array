use crate::part_plan::PartPlan;
use library_ipc_client::{LibraryClient, RecordingInfo};
use music_primitives::{ContentHash, RecordingId};
use playback_engine::{EngineStatus, PlaybackEngine, TrackId};
use playback_primitives::{AudioSinkInfo, Click, PositionMs, RateConversion};
use recordings_facts::TakeLayout;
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

/// What is loaded: tracks, whose metadata is in `Server::tracks`, or one recording played as
/// one item (ADR-065 §2).
enum Loaded {
    Track,
    Recording(LoadedRecording),
}

/// A recording loaded as one item: the files and the clock of its parts, and which engine track
/// plays which part. Its parts own the engine's preload slot while it is loaded.
struct LoadedRecording {
    id: RecordingId,
    title: Option<String>,
    artist: Option<String>,
    plan: PartPlan,
    /// The take file of each part, in chain order.
    paths: Vec<PathBuf>,
    /// The part each live engine track plays.
    part_of: HashMap<TrackId, usize>,
    /// The part last seen audible, so that a change is logged once.
    audible_part: usize,
    /// A part that could not be preloaded: it is not tried again until the part before it
    /// ends, when it is loaded at once (or the recording ends there).
    unpreloadable: Option<usize>,
    /// Where on the global clock the recording ended because a part could not be loaded once
    /// the one before it ended. The engine holds nothing then, so `Loaded` reports the
    /// recording `Finished` there, and playback goes back instead of waiting for ever.
    ended_at: Option<u64>,
}

impl LoadedRecording {
    /// The recording `info` names, with its parts under `music_dir`; why not when it cannot be
    /// heard (`RecordingInfo::playable`, in the listen route's words).
    fn from_info(info: &RecordingInfo, music_dir: &std::path::Path) -> Result<Self, String> {
        let playable = info.playable().map_err(|why| why.to_string())?;
        let layout = TakeLayout::under_music(music_dir);
        let paths = playable
            .parts
            .iter()
            .map(|part| layout.take(&part.take, part.stored))
            .collect();
        let plan = PartPlan::new(&playable);
        Ok(Self {
            id: playable.id,
            title: info.metadata.title.as_ref().map(ToString::to_string),
            artist: info.metadata.artist.as_ref().map(ToString::to_string),
            plan,
            paths,
            part_of: HashMap::new(),
            audible_part: 0,
            unpreloadable: None,
            ended_at: None,
        })
    }

    /// The part engine track `id` plays, as last known when it is not one of them.
    fn part(&self, id: Option<TrackId>) -> usize {
        id.and_then(|id| self.part_of.get(&id))
            .copied()
            .unwrap_or(self.audible_part)
    }

    /// What `Loaded` says of the recording: the global clock, and `Finished` only after the
    /// last part, or where it ended because a part could not be loaded.
    fn info(&self, status: &EngineStatus, play_state: LoadedState) -> Option<StreamTrackInfo> {
        let (state, position_ms) = match self.ended_at {
            Some(at) => (StreamPlaybackState::Finished, Some(at)),
            None => {
                status.audible?;
                let part = self.part(status.audible);
                let last = self.plan.next(part).is_none();
                (
                    stream_state(status.finished && last, play_state),
                    status.position_ms.map(|p| self.plan.global(part, p)),
                )
            }
        };
        Some(StreamTrackInfo {
            state,
            content_hash: None,
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: None,
            position_ms,
            duration_ms: Some(self.plan.total()),
            preloaded: None,
            recording: Some(self.id),
        })
    }
}

/// The protocol's state of what is loaded.
fn stream_state(finished: bool, play_state: LoadedState) -> StreamPlaybackState {
    if finished {
        StreamPlaybackState::Finished
    } else if play_state == LoadedState::Playing {
        StreamPlaybackState::Playing
    } else {
        StreamPlaybackState::Paused
    }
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
    Some(StreamTrackInfo {
        state: stream_state(finished, play_state),
        content_hash: Some(current.content_hash.clone()),
        title: current.title.clone(),
        artist: current.artist.clone(),
        album: current.album.clone(),
        position_ms,
        duration_ms,
        preloaded: preloaded
            .and_then(|id| tracks.get(&id))
            .map(|t| t.content_hash.clone()),
        recording: None,
    })
}

pub struct Server {
    engine: PlaybackEngine,
    socket: nng::Socket,
    library_socket: String,
    music_dir: PathBuf,
    tracks: HashMap<TrackId, LoadedTrack>,
    play_state: LoadedState,
    loaded: Loaded,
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
            loaded: Loaded::Track,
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

    /// Answer `command`, then move a loaded recording on to its next part
    /// ([`Self::advance_recording`]); `Loaded` (polled every 200 ms) moves it on
    /// first, so that what it says is up to date.
    async fn handle_command(&mut self, command: StreamCommand) -> StreamResponse {
        if command == StreamCommand::Loaded {
            self.advance_recording().await;
            return self.handle_loaded();
        }
        let response = self.handle_change(command).await;
        self.advance_recording().await;
        response
    }

    async fn handle_change(&mut self, command: StreamCommand) -> StreamResponse {
        match command {
            StreamCommand::Load {
                content_hash,
                click,
            } => self.handle_load(content_hash, click).await,
            StreamCommand::LoadRecording { recording } => {
                self.handle_load_recording(recording).await
            }
            StreamCommand::Preload { content_hash } => self.handle_preload(content_hash),
            StreamCommand::ClearPreload => self.handle_clear_preload(),
            StreamCommand::Play => self.handle_play(),
            StreamCommand::Pause => self.handle_pause(),
            StreamCommand::Stop => self.handle_stop(),
            StreamCommand::Seek { position_ms } => self.handle_seek(position_ms).await,
            StreamCommand::Loaded => self.handle_loaded(),
            StreamCommand::ListOutputs => self.handle_list_outputs(),
            StreamCommand::SetOutput { device_name } => self.handle_set_output(device_name),
            StreamCommand::GetOutput => self.handle_get_output(),
            StreamCommand::SetMute { muted } => self.handle_set_mute(muted),
            StreamCommand::Ping => StreamResponse::Pong,
        }
    }

    fn library(&self) -> Result<LibraryClient, String> {
        LibraryClient::connect(&self.library_socket).map_err(|e| {
            warn!("Failed to connect to library: {}", e);
            format!("Failed to connect to library: {}", e)
        })
    }

    /// Look up a track in the library and compute its full path.
    fn resolve_path(&self, content_hash: &ContentHash) -> Result<ResolvedTrack, String> {
        let client = self.library()?;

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
        self.load_resolved(resolved, click).await
    }

    /// Load a resolved track. A recording that was loaded is left first: its
    /// part preload is cleared, or the engine would switch on its own into the
    /// recording's next part when this track ends (going back to a held track).
    async fn load_resolved(
        &mut self,
        resolved: ResolvedTrack,
        click: Option<Click>,
    ) -> StreamResponse {
        info!("Loading track from {:?}", resolved.path);

        // If the hash is the preloaded track the engine reuses it (same id).
        if let Err(e) = self.engine.load_track(&resolved.path, click).await {
            // The engine logged why. A refusal changed nothing (#294): what
            // was loaded plays on, a recording with its part preload and its
            // gapless join. A lost output (`OutputGone`) or a preload the
            // mixer did not take (`NotPromoted`) is no refusal; the error
            // says what was lost.
            return StreamResponse::Error {
                message: format!("Failed to load track: {}", e),
            };
        }
        if let Loaded::Recording(recording) = std::mem::replace(&mut self.loaded, Loaded::Track) {
            info!("Left recording {}: clearing its part preload", recording.id);
            self.engine.clear_preload();
        }

        self.play_state = LoadedState::Paused;
        self.prune();
        if let Some(id) = self.engine.audible_track_id() {
            self.tracks.insert(id, resolved.meta);
        }

        StreamResponse::Ok
    }

    /// Load recording `id` as one item, paused at its start, if it can be heard.
    async fn handle_load_recording(&mut self, id: RecordingId) -> StreamResponse {
        let recording = self.library().and_then(|client| {
            let info = client.get_recording(&id).map_err(|e| {
                warn!("Failed to get recording {}: {}", id, e);
                format!("Recording not found: {}", e)
            })?;
            LoadedRecording::from_info(&info, &self.music_dir)
        });
        match recording {
            Ok(recording) => self.start_recording(recording).await,
            Err(message) => {
                warn!("Cannot play recording {}: {}", id, message);
                StreamResponse::Error { message }
            }
        }
    }

    /// Load the first part of `recording`, paused; its next part is preloaded
    /// once it is audible ([`Self::advance_recording`]).
    async fn start_recording(&mut self, mut recording: LoadedRecording) -> StreamResponse {
        info!(
            "Loading recording {} part 0/{} from {:?}",
            recording.id,
            recording.plan.parts(),
            recording.paths[0]
        );
        if let Err(e) = self.engine.load_track(&recording.paths[0], None).await {
            // The engine logged why. A refusal changed nothing (#294); a lost
            // output is no refusal, and the error says so.
            return StreamResponse::Error {
                message: format!("Failed to load the recording: {}", e),
            };
        }
        self.play_state = LoadedState::Paused;
        self.prune();
        if let Some(id) = self.engine.audible_track_id() {
            recording.part_of.insert(id, 0);
        }
        self.loaded = Loaded::Recording(recording);
        StreamResponse::Ok
    }

    /// Keep a loaded recording going: log a part that became audible, preload
    /// the next part while one plays, and load the next part at once if the
    /// one before ended without it (which is logged as a warning: the join was
    /// not gapless). Nothing for a track.
    async fn advance_recording(&mut self) {
        let Self {
            engine,
            loaded,
            play_state,
            ..
        } = self;
        let Loaded::Recording(recording) = loaded else {
            return;
        };
        engine.reconcile();
        recording.part_of.retain(|id, _| engine.is_live(*id));
        let status = engine.status();
        let Some(audible) = status.audible else {
            return;
        };
        let Some(&part) = recording.part_of.get(&audible) else {
            warn!(
                "Recording {}: the audible track {} is none of its parts",
                recording.id, audible
            );
            return;
        };
        if part != recording.audible_part {
            recording.audible_part = part;
            info!(
                "Recording {} part {} audible at {} ms",
                recording.id,
                part,
                recording.plan.global(part, status.position_ms.unwrap_or(0))
            );
        }
        let Some(next) = recording.plan.next(part) else {
            return;
        };
        if status.finished {
            warn!(
                "Recording {}: part {} finished before part {} was preloaded; loading it now",
                recording.id, part, next
            );
            let loaded_next = engine.load_track(&recording.paths[next], None).await;
            let played = match loaded_next {
                Ok(()) if *play_state == LoadedState::Playing => engine.play(),
                other => other,
            };
            match (played, engine.audible_track_id()) {
                (Ok(()), Some(id)) => {
                    recording.part_of.insert(id, next);
                    recording.audible_part = next;
                    info!(
                        "Recording {} part {} audible at {} ms",
                        recording.id,
                        next,
                        recording.plan.global(next, 0)
                    );
                }
                (result, _) => {
                    let at = recording.plan.global(next, 0);
                    tracing::error!(
                        "Recording {}: part {} could not be loaded ({:?}); it ends here, at {} ms",
                        recording.id,
                        next,
                        result.err(),
                        at
                    );
                    recording.ended_at = Some(at);
                    // A refused load keeps the engine's track (#294), but this
                    // one has played out: nothing is left to hear, and the next
                    // poll must not try the part again.
                    if let Err(e) = engine.unload_track() {
                        warn!(
                            "Recording {}: could not unload its ended part: {}",
                            recording.id, e
                        );
                    }
                }
            }
        } else if status.next.is_none() && recording.unpreloadable != Some(next) {
            info!("Preloading part {} of recording {}", next, recording.id);
            match engine.preload_track(&recording.paths[next]) {
                Ok(id) => {
                    recording.part_of.insert(id, next);
                }
                Err(e) => {
                    warn!(
                        "Failed to preload part {} of recording {}: {}",
                        next, recording.id, e
                    );
                    recording.unpreloadable = Some(next);
                }
            }
        }
    }

    fn handle_preload(&mut self, content_hash: ContentHash) -> StreamResponse {
        if matches!(self.loaded, Loaded::Recording(_)) {
            return StreamResponse::Error {
                message: "a recording is loaded: its parts hold the preload".to_string(),
            };
        }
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

    /// The part preload of a recording is the recording's own: left alone.
    fn handle_clear_preload(&mut self) -> StreamResponse {
        if matches!(self.loaded, Loaded::Recording(_)) {
            return StreamResponse::Ok;
        }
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
        self.loaded = Loaded::Track;
        self.prune();
        StreamResponse::Ok
    }

    /// Seek the audible track. The engine leaves the track stopped, so a
    /// track that was playing is resumed: the play state stays as it was.
    /// The engine also dropped any preload; the queue manager re-issues it
    /// (for a recording, its next part is preloaded again).
    ///
    /// A recording's `position` is on its global clock: it is found in a
    /// part, which is loaded if it is not the audible one.
    async fn handle_seek(&mut self, position: PositionMs) -> StreamResponse {
        let Some(before) = self.engine.audible_track_id() else {
            return StreamResponse::Error {
                message: "nothing loaded".to_string(),
            };
        };
        let position = match self.seek_into_recording(before, position).await {
            Ok(position) => position,
            Err(message) => return StreamResponse::Error { message },
        };
        // A seek into another part of a recording loaded it under a new id.
        let before = self.engine.audible_track_id();
        if let Err(e) = self.engine.seek_ms(position) {
            warn!("Seek failed: {}", e);
            return StreamResponse::Error {
                message: format!("Seek failed: {}", e),
            };
        }
        self.carry_meta(before);
        match self.resume() {
            Ok(()) => StreamResponse::Ok,
            Err(message) => StreamResponse::Error { message },
        }
    }

    /// Where to seek in the audible file for `position`: a track's own; for
    /// a recording, the offset into the part it falls in, after loading that
    /// part if another is audible (`before` is the audible id). The part the
    /// seek lands in is the audible part from then on.
    async fn seek_into_recording(
        &mut self,
        before: TrackId,
        position: PositionMs,
    ) -> Result<PositionMs, String> {
        let Loaded::Recording(recording) = &mut self.loaded else {
            return Ok(position);
        };
        let (part, offset) = recording.plan.locate(position.as_millis());
        if recording.part(Some(before)) != part {
            info!(
                "Seeking recording {} into part {}/{}",
                recording.id,
                part,
                recording.plan.parts()
            );
            self.engine
                .load_track(&recording.paths[part], None)
                .await
                .map_err(|e| {
                    warn!("Failed to load part {} for a seek: {}", part, e);
                    format!("Seek failed: {}", e)
                })?;
            if let Some(id) = self.engine.audible_track_id() {
                recording.part_of.insert(id, part);
            }
        }
        recording.audible_part = part;
        Ok(PositionMs::new(offset))
    }

    /// Bring the metadata along after the engine restarted the audible track
    /// (`before` is its id, if there was one): a seek or an output switch
    /// gives it a new id, and `Loaded` would report nothing without it. A
    /// recording's part goes along the same way.
    fn carry_meta(&mut self, before: Option<TrackId>) {
        if let (Some(before), Some(after)) = (before, self.engine.audible_track_id()) {
            carry_meta(&mut self.tracks, before, after);
            if let Loaded::Recording(recording) = &mut self.loaded {
                if let Some(part) = recording.part_of.remove(&before) {
                    recording.part_of.insert(after, part);
                }
            }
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
        let info = match &self.loaded {
            Loaded::Track => build_loaded_info(
                &self.tracks,
                status.audible,
                status.next,
                self.play_state,
                status.finished,
                status.position_ms,
                status.duration_ms,
            ),
            Loaded::Recording(recording) => recording.info(&status, self.play_state),
        };
        StreamResponse::Loaded {
            info,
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

    // -------------------------------------------------------------------------
    // A recording as one item (ADR-065 §2), on the real engine without output
    // -------------------------------------------------------------------------

    use library_ipc_client::{
        CanonicalHash, LibraryRequest, LibraryResponse, PartInfo, ProtocolError, RecordingMetadata,
        RecordingState, StoredAs,
    };

    fn rec_id() -> RecordingId {
        "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
    }

    fn take(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", byte.repeat(32)))).unwrap()
    }

    fn fixture(name: &str) -> PathBuf {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../components/audio_decoder/benches/test_data")
            .join(name);
        assert!(path.exists(), "fixture missing: {}", path.display());
        path
    }

    fn recording_of(parts: Vec<PartInfo>) -> RecordingInfo {
        RecordingInfo {
            id: rec_id(),
            recorded: None,
            origin: None,
            parts,
            duration_ms: None,
            continuation_missing: false,
            metadata: RecordingMetadata::default(),
            measurements: None,
            state: RecordingState::Active,
        }
    }

    fn part(byte: &str, stored: Option<StoredAs>, duration_ms: u64) -> PartInfo {
        PartInfo {
            take: take(byte),
            original_name: None,
            duration_ms: Some(duration_ms),
            stored,
            stored_bytes: None,
            format: None,
            pcm_hash: None,
        }
    }

    /// A library at `address` that knows `recording` and nothing else.
    fn fake_library(address: &str, recording: RecordingInfo) {
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(address).unwrap();
        std::thread::spawn(move || {
            while let Ok(msg) = socket.recv() {
                let response = match serde_json::from_slice::<LibraryRequest>(&msg) {
                    Ok(LibraryRequest::GetRecording { id }) if id == recording.id => {
                        LibraryResponse::Recording {
                            recording: recording.clone(),
                        }
                    }
                    Ok(LibraryRequest::GetRecording { id }) => {
                        LibraryResponse::Error(ProtocolError::RecordingNotFound { id })
                    }
                    _ => LibraryResponse::Error(ProtocolError::Internal {
                        message: "not in this fake".to_string(),
                    }),
                };
                if socket
                    .send(serde_json::to_vec(&response).unwrap().as_slice())
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    /// A server whose music dir (a `TempDir`) holds a two-part recording: two
    /// takes, each a copy of the 5 s fixture, stored as FLAC, with the length
    /// the engine reads from them. Returns it with that length.
    struct RecordingNode {
        server: TestServer,
        part_ms: u64,
        _music: tempfile::TempDir,
    }

    fn node_with_a_two_part_recording() -> RecordingNode {
        node_with_takes(&["ab", "cd"])
    }

    /// [`node_with_a_two_part_recording`] whose music dir holds only the takes `copied`.
    fn node_with_takes(copied: &[&str]) -> RecordingNode {
        let music = tempfile::tempdir().unwrap();
        let layout = TakeLayout::under_music(music.path());
        std::fs::create_dir_all(layout.takes()).unwrap();
        for byte in copied {
            std::fs::copy(
                fixture("short.flac"),
                layout.take(&take(byte), StoredAs::Flac),
            )
            .unwrap();
        }
        let mut server = make_server();
        server.music_dir = music.path().to_path_buf();
        let part_ms = part_length(&mut server, &layout.take(&take("ab"), StoredAs::Flac));
        fake_library(
            &server.library_socket.clone(),
            recording_of(vec![
                part("ab", Some(StoredAs::Flac), part_ms),
                part("cd", Some(StoredAs::Flac), part_ms),
            ]),
        );
        RecordingNode {
            server,
            part_ms,
            _music: music,
        }
    }

    /// How long the engine says the file at `path` is (the library's length of a take is that).
    fn part_length(server: &mut Server, path: &std::path::Path) -> u64 {
        futures_block_on(server.engine.load_track(path, None)).expect("load the fixture");
        let length = server.engine.status().duration_ms.expect("a length");
        server.engine.unload_track().unwrap();
        assert!(length > 1_000, "{length}");
        length
    }

    /// The tests are already on a runtime; the engine's load does not await anything that needs one.
    fn futures_block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
    }

    async fn ok(server: &mut Server, command: StreamCommand) {
        let response = server.handle_command(command).await;
        assert!(matches!(response, StreamResponse::Ok), "{response:?}");
    }

    fn seek(ms: u64) -> StreamCommand {
        StreamCommand::Seek {
            position_ms: PositionMs::new(ms),
        }
    }

    async fn loaded_info(server: &mut Server) -> StreamTrackInfo {
        match server.handle_command(StreamCommand::Loaded).await {
            StreamResponse::Loaded {
                info: Some(info), ..
            } => info,
            other => panic!("Loaded lost the recording: {other:?}"),
        }
    }

    /// Consume samples as the output would, asking `Loaded` (as playback's poll
    /// does) after each block, until `done`; every answer on the way, in order.
    async fn poll_until(
        server: &mut Server,
        what: &str,
        done: impl Fn(&StreamTrackInfo) -> bool,
    ) -> Vec<StreamTrackInfo> {
        let mut seen = Vec::new();
        for _ in 0..playback_engine::PULL_LIMIT {
            server
                .engine
                .pull_for_test(playback_engine::PULL_BLOCK_SAMPLES);
            let info = loaded_info(server).await;
            let reached = done(&info);
            seen.push(info);
            if reached {
                return seen;
            }
        }
        panic!("never reached {what}");
    }

    fn the_part_of(server: &Server, id: Option<TrackId>) -> Option<usize> {
        let Loaded::Recording(recording) = &server.loaded else {
            panic!("no recording is loaded");
        };
        id.and_then(|id| recording.part_of.get(&id).copied())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_recording_loads_paused_at_its_start_as_one_item_with_its_next_part_preloaded() {
        let RecordingNode {
            mut server,
            part_ms,
            _music,
        } = node_with_a_two_part_recording();

        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;

        let info = loaded_info(&mut server).await;
        assert_eq!(info.recording, Some(rec_id()));
        assert_eq!(info.content_hash, None);
        assert_eq!(info.preloaded, None, "a part is not a track to switch to");
        assert_eq!(info.state, StreamPlaybackState::Paused);
        assert_eq!(info.position_ms, Some(0));
        assert_eq!(info.duration_ms, Some(2 * part_ms));
        assert_eq!(
            the_part_of(&server, server.engine.next_track_id()),
            Some(1),
            "part 1 is preloaded once part 0 is audible"
        );
    }

    /// The join is the engine's gapless switch to the preloaded part (the same
    /// engine track, not a load after the end), and the clock keeps rising
    /// across it without a `Finished`.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_parts_join_gaplessly_on_one_rising_clock() {
        let RecordingNode {
            mut server,
            part_ms,
            _music,
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        ok(&mut server, StreamCommand::Play).await;
        ok(&mut server, seek(part_ms - 300)).await;
        let preloaded = server
            .engine
            .next_track_id()
            .expect("part 1 preloaded again after the seek");
        assert_eq!(the_part_of(&server, Some(preloaded)), Some(1));

        let before = loaded_info(&mut server).await;

        // The engine alone, with nothing to load the next part late: it must
        // switch to the preloaded part by itself, and never finish part 0.
        server
            .engine
            .pull_until_for_test("the switch to part 1", |status| {
                assert!(
                    !status.finished,
                    "part 0 finished: the join was not gapless"
                );
                status.audible == Some(preloaded)
            });
        let mut seen = vec![before];
        seen.extend(
            poll_until(&mut server, "300 ms into part 1", |i| {
                i.position_ms.is_some_and(|p| p >= part_ms + 300)
            })
            .await,
        );

        assert_eq!(server.engine.audible_track_id(), Some(preloaded));
        let positions: Vec<u64> = seen.iter().filter_map(|i| i.position_ms).collect();
        assert!(
            positions.windows(2).all(|w| w[0] <= w[1]),
            "the clock never runs back: {positions:?}"
        );
        assert!(positions.first().is_some_and(|p| *p < part_ms));
        assert!(seen
            .iter()
            .all(|i| i.state == StreamPlaybackState::Playing && i.recording == Some(rec_id())));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_seek_into_the_second_part_lands_there_and_back_into_the_first() {
        let RecordingNode {
            mut server,
            part_ms,
            _music,
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        ok(&mut server, StreamCommand::Play).await;

        ok(&mut server, seek(part_ms + 1_000)).await;

        let info = loaded_info(&mut server).await;
        assert_eq!(info.position_ms, Some(part_ms + 1_000));
        assert_eq!(
            the_part_of(&server, server.engine.audible_track_id()),
            Some(1)
        );
        assert_eq!(
            server.engine.next_track_id(),
            None,
            "nothing follows the last part"
        );
        let info = poll_until(&mut server, "it to play on", |i| {
            i.position_ms.is_some_and(|p| p >= part_ms + 1_500)
        })
        .await;
        assert_eq!(info.last().unwrap().state, StreamPlaybackState::Playing);

        ok(&mut server, seek(1_000)).await;

        let info = loaded_info(&mut server).await;
        assert_eq!(info.position_ms, Some(1_000));
        assert_eq!(
            the_part_of(&server, server.engine.audible_track_id()),
            Some(0)
        );
        assert_eq!(the_part_of(&server, server.engine.next_track_id()), Some(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finished_comes_once_and_only_after_the_last_part() {
        let RecordingNode {
            mut server,
            part_ms,
            _music,
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        ok(&mut server, StreamCommand::Play).await;
        ok(&mut server, seek(part_ms - 300)).await;

        let mut seen = poll_until(&mut server, "the end", |i| {
            i.state == StreamPlaybackState::Finished
        })
        .await;
        for _ in 0..3 {
            seen.push(loaded_info(&mut server).await);
        }

        let finished_from = seen
            .iter()
            .position(|i| i.state == StreamPlaybackState::Finished)
            .unwrap();
        assert!(
            seen[finished_from..]
                .iter()
                .all(|i| i.state == StreamPlaybackState::Finished),
            "it stays finished"
        );
        assert!(
            seen[..finished_from]
                .iter()
                .any(|i| i.position_ms.is_some_and(|p| p > part_ms)),
            "it played into part 1 before it finished"
        );
        assert_eq!(
            the_part_of(&server, server.engine.audible_track_id()),
            Some(1)
        );
        // Where it says it finished is the engine's: without an output, it counts as drained
        // as soon as the last samples are mixed, a ring's length before they would be heard.
    }

    /// A part that ends before its next was preloaded (here the preload is
    /// dropped behind the server's back) is followed by the next part at once,
    /// and the recording is not over.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_part_that_ends_without_its_next_preloaded_is_followed_at_once() {
        let RecordingNode {
            mut server,
            part_ms,
            _music,
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        ok(&mut server, StreamCommand::Play).await;
        ok(&mut server, seek(part_ms - 300)).await;
        server.engine.clear_preload();
        server
            .engine
            .pull_until_for_test("part 0 to end", |status| status.finished);

        let info = loaded_info(&mut server).await;

        assert_eq!(info.state, StreamPlaybackState::Playing);
        assert_eq!(info.position_ms, Some(part_ms));
        assert_eq!(
            the_part_of(&server, server.engine.audible_track_id()),
            Some(1)
        );
        let info = poll_until(&mut server, "part 1 to play", |i| {
            i.position_ms.is_some_and(|p| p >= part_ms + 300)
        })
        .await;
        assert_eq!(info.last().unwrap().state, StreamPlaybackState::Playing);
    }

    /// The hazard: going back to the held track must not leave the recording's
    /// next part preloaded, or the engine would play it when the track ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_track_loaded_after_a_recording_has_no_part_to_play_next() {
        let RecordingNode {
            mut server, _music, ..
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        assert!(server.engine.next_track_id().is_some(), "part 1 preloaded");

        let response = server
            .load_resolved(
                ResolvedTrack {
                    path: fixture("medium.flac"),
                    meta: track("a"),
                },
                None,
            )
            .await;
        assert!(matches!(response, StreamResponse::Ok), "{response:?}");
        server.advance_recording().await;

        assert_eq!(server.engine.next_track_id(), None);
        let info = loaded_info(&mut server).await;
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
        assert_eq!(info.recording, None);
        assert_eq!(info.preloaded, None);
        assert_eq!(
            server.engine.next_track_id(),
            None,
            "still none after a poll"
        );
    }

    /// #294: a track whose file is gone is refused, and the track that was
    /// playing plays on as the loaded one.
    #[tokio::test]
    async fn a_load_whose_file_is_gone_is_refused_and_the_track_plays_on() {
        let music = tempfile::tempdir().expect("tempdir");
        let mut server = make_server();
        server
            .engine
            .load_track(&fixture("medium.flac"), None)
            .await
            .expect("load the fixture");
        let id = server.engine.audible_track_id().expect("a loaded track");
        server.tracks.insert(id, track("a"));
        ok(&mut server, StreamCommand::Play).await;
        let before = pull_until_loaded(&mut server, "the track to play", |i| {
            i.position_ms.is_some_and(|p| p >= 500)
        });

        let response = server
            .load_resolved(
                ResolvedTrack {
                    path: music.path().join("gone.flac"),
                    meta: track("b"),
                },
                None,
            )
            .await;

        assert!(
            matches!(response, StreamResponse::Error { .. }),
            "{response:?}"
        );
        let at = before.position_ms.unwrap();
        let info = pull_until_loaded(&mut server, "the track to play on", |i| {
            i.position_ms.is_some_and(|p| p >= at + 500)
        });
        assert_eq!(info.content_hash, Some(ContentHash::new("a")));
        assert_eq!(info.state, StreamPlaybackState::Playing);
    }

    /// A refused track leaves a playing recording loaded: it keeps its parts,
    /// its next part stays preloaded, and it goes on into it gaplessly.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_load_whose_file_is_gone_leaves_the_recording_playing() {
        let RecordingNode {
            mut server,
            part_ms,
            _music: music,
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        ok(&mut server, StreamCommand::Play).await;
        ok(&mut server, seek(part_ms - 300)).await;
        loaded_info(&mut server).await;
        let next = server.engine.next_track_id();
        assert_eq!(the_part_of(&server, next), Some(1), "part 1 is preloaded");

        let response = server
            .load_resolved(
                ResolvedTrack {
                    path: music.path().join("gone.flac"),
                    meta: track("b"),
                },
                None,
            )
            .await;

        assert!(
            matches!(response, StreamResponse::Error { .. }),
            "{response:?}"
        );
        assert_eq!(
            server.engine.next_track_id(),
            next,
            "part 1 stays preloaded"
        );
        let seen = poll_until(&mut server, "part 1 to play", |i| {
            i.position_ms.is_some_and(|p| p >= part_ms + 300)
        })
        .await;
        for info in &seen {
            assert_eq!(info.recording, Some(rec_id()));
            assert_eq!(info.state, StreamPlaybackState::Playing);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn while_a_recording_plays_preload_is_refused_and_clear_preload_keeps_its_part() {
        let RecordingNode {
            mut server, _music, ..
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        let next = server.engine.next_track_id();

        let response = server
            .handle_command(StreamCommand::Preload {
                content_hash: ContentHash::new("a"),
            })
            .await;
        assert!(
            matches!(response, StreamResponse::Error { .. }),
            "{response:?}"
        );
        ok(&mut server, StreamCommand::ClearPreload).await;

        assert_eq!(server.engine.next_track_id(), next);
        assert!(next.is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_recording_that_cannot_be_heard_is_refused_with_why_and_nothing_changes() {
        let mut server = make_server();
        fake_library(
            &server.library_socket.clone(),
            recording_of(vec![
                part("ab", Some(StoredAs::Flac), 1_000),
                part("cd", None, 1_000),
            ]),
        );

        let response = server
            .handle_command(StreamCommand::LoadRecording {
                recording: rec_id(),
            })
            .await;

        let StreamResponse::Error { message } = response else {
            panic!("expected a refusal, got {response:?}");
        };
        assert_eq!(message, "the audio of that recording is not on the node");
        assert!(matches!(server.loaded, Loaded::Track));
        assert!(matches!(
            server.handle_command(StreamCommand::Loaded).await,
            StreamResponse::Loaded { info: None, .. }
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_leaves_the_recording() {
        let RecordingNode {
            mut server, _music, ..
        } = node_with_a_two_part_recording();
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;

        ok(&mut server, StreamCommand::Stop).await;

        assert!(matches!(server.loaded, Loaded::Track));
        assert_eq!(server.engine.next_track_id(), None);
    }

    /// What a tracing subscriber wrote.
    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The second take is gone from the store: once part 0 ends, the
    /// recording ends there, says so once, and `Loaded` reports it finished
    /// (playback then goes back) although the engine holds nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_part_whose_take_is_gone_ends_the_recording_where_it_begins() {
        let captured = Captured::default();
        let writer = captured.clone();
        let _logs = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(move || writer.clone())
                .with_ansi(false)
                .finish(),
        );
        let RecordingNode {
            mut server,
            part_ms,
            _music,
        } = node_with_takes(&["ab"]);
        ok(
            &mut server,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        )
        .await;
        ok(&mut server, StreamCommand::Play).await;
        ok(&mut server, seek(part_ms - 300)).await;
        assert_eq!(
            server.engine.next_track_id(),
            None,
            "part 1 cannot be preloaded"
        );
        server
            .engine
            .pull_until_for_test("part 0 to end", |status| status.finished);

        let mut seen = vec![loaded_info(&mut server).await];
        for _ in 0..3 {
            seen.push(loaded_info(&mut server).await);
        }

        assert_eq!(server.engine.audible_track_id(), None);
        for info in &seen {
            assert_eq!(info.state, StreamPlaybackState::Finished);
            assert_eq!(info.recording, Some(rec_id()));
            assert_eq!(info.position_ms, Some(part_ms));
            assert_eq!(info.duration_ms, Some(2 * part_ms));
        }
        let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert_eq!(
            logs.matches("part 1 could not be loaded").count(),
            1,
            "{logs}"
        );
        assert_eq!(
            logs.matches("Failed to preload part 1").count(),
            1,
            "a part that cannot be preloaded is not tried at every poll: {logs}"
        );
    }
}

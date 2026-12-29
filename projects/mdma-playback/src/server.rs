use crate::error::ServerError;
use crate::playback_state::{
    BackTo, LoadItem, Observed, PlaybackEffect, PlaybackState, PlaybackStateMachine, Refusal,
};
use acid_client::AcidClient;
use color_eyre::Result;
use event_protocol::{to_topic_message, PlaybackEvent};
use library_ipc_client::{resolve_full_hash, ClientError, LibraryClient, ResolveError, TrackInfo};
use media_protocol::{
    require_canonical, CanonicalHash, Command, ContentHash, Held, PlayRef, PreviewStatus,
    QueuePlace, Response, ResponseData, SourceName, Transport, TransportStatus, UpNext,
};
use music_facts::{FactSource, MusicValue};
use nng::Socket;
use playback_primitives::{Deck, PositionMs};
use retry::{retry_while, Backoff, Clock, RealClock};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use stream_source_protocol::{OutputHealth, StreamPlaybackState, StreamTrackInfo};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use crate::stream_client::StreamClient;

/// Commands that only read state. Clients poll them, so they are logged at
/// debug rather than info.
fn is_read_only(command: &Command) -> bool {
    matches!(
        command,
        Command::GetLength { .. }
            | Command::QueueList
            | Command::NowPlaying
            | Command::GetSession
            | Command::ListAudioOutputs
            | Command::GetAudioOutput
            | Command::GetOutputStatus
            | Command::GetMute
            | Command::GetTransport { .. }
    )
}

/// A queued track. Playback holds only canonical hashes (ADR-026): resolving
/// a prefix is the library's job, done by the client before it sends.
struct QueueEntry {
    hash: CanonicalHash,
    source: SourceName,
}

fn write_fact(acid_client: &AcidClient, hash: &CanonicalHash, value: MusicValue) {
    let source = FactSource::new("mdma-playback", env!("CARGO_PKG_VERSION"), "Unknown");
    if let Err(e) = acid_client.write_music_facts(hash.as_content_hash(), &[(value, source)]) {
        warn!("Failed to write fact via ACID: {}", e);
    }
}

/// Serializable form of a queue entry for persistence.
///
/// `source` is read as a plain string and parsed per entry in `restore_queue`:
/// `SourceName` validates on deserialize, so as a field it would make one bad
/// entry fail the whole file. The wire form is the same either way.
#[derive(Serialize, Deserialize)]
struct PersistEntry {
    hash: String,
    source: String,
}

pub struct Server {
    audio: Arc<Mutex<StreamClient>>,
    socket: Socket,
    queue: Arc<Mutex<VecDeque<QueueEntry>>>,
    /// State machine that owns the canonical playback state (replaces the old
    /// `current_hash` and `is_paused` boolean flags).
    state: Arc<Mutex<PlaybackStateMachine>>,
    queue_file: PathBuf,
    event_pub: Socket,
    acid_client: Arc<AcidClient>,
    /// Latest output health reported by the audio source; written by the
    /// poll task, read by `GetOutputStatus`.
    output: Arc<Mutex<Option<OutputHealth>>>,
    /// Whether the audio source's output is muted, as it last reported or
    /// was told (ADR-064); read by `GetMute`.
    muted: Arc<Mutex<Option<bool>>>,
    /// Bumped by every seek, watched by the poll task (see [`SeekEpoch`]).
    seek_epoch: SeekEpoch,
}

/// How long one library request may take before it counts as unreachable.
pub const LIBRARY_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// The queue read from the queue file at startup; see [`restore`].
#[derive(Default)]
pub struct RestoredQueue(VecDeque<QueueEntry>);

/// Read the persisted queue, resolving entries written as prefixes through the
/// library (ADR-026, amendment 2026-11-18). Blocks, possibly for a minute, so
/// run it before the command socket is bound: a
/// request that arrived meanwhile would be served after its client gave up.
pub fn restore(queue_file: &Path, library: &LibraryClient) -> RestoredQueue {
    RestoredQueue(restore_queue(
        queue_file,
        &|hash| library.get_track(hash),
        &ResolveRetry::startup(),
    ))
}

/// How long and how often [`restore_queue`] asks an unreachable library again,
/// on which clock. One clock for the whole restore: the deadline covers it all.
struct ResolveRetry {
    backoff: Backoff,
    clock: Box<dyn Clock>,
}

impl ResolveRetry {
    /// At startup the library may be up but not answering yet: 0.5, 1, 2, 4,
    /// 8 s, then every 8 s, for at most 60 s (a request that is still running at
    /// the end counts: it may take `LIBRARY_REQUEST_TIMEOUT`).
    fn startup() -> Self {
        Self {
            backoff: Backoff {
                initial: [500, 1000, 2000, 4000]
                    .into_iter()
                    .map(Duration::from_millis)
                    .collect(),
                steady: Duration::from_secs(8),
                attempt_budget: LIBRARY_REQUEST_TIMEOUT,
                deadline: Duration::from_secs(60),
            },
            clock: Box::new(RealClock::start()),
        }
    }
}

/// Where the original of a queue file is kept when it could not be restored as
/// written.
fn rejected_path(queue_file: &Path) -> PathBuf {
    let mut name = queue_file.as_os_str().to_owned();
    name.push(".rejected");
    PathBuf::from(name)
}

/// Resolve `prefix` through the library's resolver, asking again while the
/// library cannot be reached and `retry` allows it. Stops at the first answer
/// that is not a transport failure.
fn resolve_with_retry(
    prefix: &ContentHash,
    resolve: &dyn Fn(&ContentHash) -> Result<TrackInfo, ClientError>,
    retry: &ResolveRetry,
) -> Result<CanonicalHash, ResolveError> {
    retry_while(
        &retry.backoff,
        retry.clock.as_ref(),
        ResolveError::is_transport,
        |_, delay| warn!("Library unreachable resolving {prefix}; retrying in {delay:?}"),
        || resolve_full_hash(prefix, resolve),
    )
}

/// Write `data` to `rejected` unless it exists: the first original is kept,
/// and a later one never replaces it. An existing file counts as success.
fn keep_original(data: &[u8], rejected: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(rejected)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    };
    let written = file.write_all(data).and_then(|()| file.sync_all());
    if written.is_err() {
        // Do not leave half a copy that would stop the next try.
        let _ = std::fs::remove_file(rejected);
    }
    written
}

/// Read the persisted queue. Entries that are not canonical (written as
/// prefixes by playback up to 0.38) are resolved through the library, in file
/// order, so a mixed file keeps its order. Entries the library cannot resolve
/// are dropped with a warning.
///
/// A file with any such entry is first copied to `<file>.rejected`, and a
/// corrupt file is moved to it, so the original is never lost. An existing
/// `.rejected` is never overwritten: the first original wins. This runs
/// before anything can persist the queue again.
fn restore_queue(
    queue_file: &Path,
    resolve: &dyn Fn(&ContentHash) -> Result<TrackInfo, ClientError>,
    retry: &ResolveRetry,
) -> VecDeque<QueueEntry> {
    let data = match std::fs::read(queue_file) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return VecDeque::new();
        }
        Err(e) => {
            warn!("Failed to read queue file {:?}: {}", queue_file, e);
            return VecDeque::new();
        }
    };
    let rejected = rejected_path(queue_file);

    let entries: Vec<PersistEntry> = match serde_json::from_slice(&data) {
        Ok(e) => e,
        Err(e) => {
            // Remove the original only once its copy is safe. If a `.rejected`
            // already exists, the earlier original wins and this file's bytes
            // are discarded.
            match keep_original(&data, &rejected) {
                Ok(()) => {
                    warn!("Queue file corrupt ({e}); original kept at {rejected:?}");
                    if let Err(e) = std::fs::remove_file(queue_file) {
                        warn!("Failed to remove the corrupt queue file: {e}");
                    }
                }
                Err(keep) => {
                    warn!("Queue file corrupt ({e}); failed to keep it at {rejected:?}: {keep}")
                }
            }
            return VecDeque::new();
        }
    };

    // An entry with a source that is not a valid name is dropped, like a hash
    // that cannot be resolved; the rest of the queue restores.
    let mut dropped = 0usize;
    let entries: Vec<_> = entries
        .into_iter()
        .filter_map(|e| match SourceName::new(e.source) {
            Ok(source) => {
                let hash = ContentHash::new(e.hash);
                Some((CanonicalHash::try_from(hash).map_err(|n| n.0), source))
            }
            Err(error) => {
                dropped += 1;
                warn!(hash = %e.hash, %error, "Dropping persisted queue entry with an invalid source");
                None
            }
        })
        .collect();
    // Resolving loses nothing; only a later persist does. So a failed copy is
    // a warning, and the restore goes on as usual.
    if dropped > 0 || entries.iter().any(|(hash, _)| hash.is_err()) {
        if let Err(e) = keep_original(&data, &rejected) {
            warn!("Failed to keep the original queue file at {rejected:?}: {e}");
        }
    }

    // Set once the library has not answered in time, so that each remaining
    // prefix does not cost another request timeout.
    let mut unreachable = false;
    let mut queue = VecDeque::new();
    for (hash, source) in entries {
        let hash = match hash {
            Ok(hash) => hash,
            Err(_) if unreachable => {
                dropped += 1;
                continue;
            }
            Err(prefix) => match resolve_with_retry(&prefix, resolve, retry) {
                Ok(hash) => hash,
                Err(e) => {
                    dropped += 1;
                    if e.is_transport() {
                        unreachable = true;
                        warn!(
                            "Library unreachable; original kept at {:?}: {}",
                            rejected, e
                        );
                    } else {
                        warn!(
                            hash = %prefix,
                            error = %e,
                            "Dropping persisted queue entry"
                        );
                    }
                    continue;
                }
            },
        };
        queue.push_back(QueueEntry { hash, source });
    }
    info!(
        "Restored {} track(s) from queue file, dropped {}",
        queue.len(),
        dropped
    );
    queue
}

impl Server {
    pub fn new(
        audio: Arc<Mutex<StreamClient>>,
        socket: Socket,
        queue_file: PathBuf,
        event_pub: Socket,
        acid_client: Arc<AcidClient>,
        restored: RestoredQueue,
    ) -> Self {
        Self {
            audio,
            socket,
            queue: Arc::new(Mutex::new(restored.0)),
            state: Arc::new(Mutex::new(PlaybackStateMachine::new())),
            queue_file,
            event_pub,
            acid_client,
            output: Arc::new(Mutex::new(None)),
            muted: Arc::new(Mutex::new(None)),
            seek_epoch: SeekEpoch::default(),
        }
    }

    /// What the poll task shares with this server.
    fn poll_task(&self) -> PollTask {
        PollTask {
            audio: self.audio.clone(),
            queue: self.queue.clone(),
            state: self.state.clone(),
            event_pub: self.event_pub.clone(),
            acid_client: self.acid_client.clone(),
            queue_file: self.queue_file.clone(),
            output_cache: self.output.clone(),
            mute_cache: self.muted.clone(),
            seek_epoch: self.seek_epoch.clone(),
        }
    }

    /// Persist the queue and announce the change (call after every queue edit).
    fn queue_changed(&self, queue: &VecDeque<QueueEntry>) {
        persist_and_publish(&self.queue_file, &self.event_pub, queue);
    }

    /// Offer the queue front to a transition of the state machine; see
    /// [`offer_front`]. The state is locked before the queue, as the poll task
    /// does. Persists and announces the queue if it lost its front.
    async fn offer_front(
        &self,
        transition: impl FnOnce(
            &mut PlaybackStateMachine,
            Option<(CanonicalHash, SourceName)>,
        ) -> Result<Vec<PlaybackEffect>, Refusal>,
    ) -> Result<Vec<PlaybackEffect>, Refusal> {
        let mut sm = self.state.lock().await;
        let mut queue = self.queue.lock().await;
        let (effects, popped) = offer_front(&mut sm, &mut queue, transition)?;
        if popped.is_some() {
            self.queue_changed(&queue);
        }
        Ok(effects)
    }

    /// Move playback along the queue with `transition` (skip, play the front)
    /// and run its effects; a refusal answers the command and changes nothing.
    async fn advance_queue(
        &self,
        transition: impl FnOnce(
            &mut PlaybackStateMachine,
            Option<(CanonicalHash, SourceName)>,
        ) -> Result<Vec<PlaybackEffect>, Refusal>,
    ) -> Response {
        match self.offer_front(transition).await {
            Err(refusal) => refusal_response(refusal),
            Ok(effects) => {
                let result =
                    execute_effects(effects, &self.audio, &self.event_pub, &self.acid_client).await;
                self.create_response(result, None)
            }
        }
    }

    pub async fn run(&self) -> Result<(), ServerError> {
        info!("Playback server starting...");

        // Background task: auto-advance to next queued track when current track finishes.
        tokio::spawn(auto_advance_task(self.poll_task()));

        loop {
            // Receive command
            let msg = self.socket.recv().map_err(ServerError::from)?;
            let response = self.handle_message(&msg).await;
            let response_data = serde_json::to_vec(&response)?;
            self.socket
                .send(&response_data)
                .map_err(ServerError::from)?;
            debug!("sent response");
        }
    }

    /// Parse one request and answer it. A message that is not a valid
    /// command gets an error response; it must never end the serve loop.
    async fn handle_message(&self, msg: &[u8]) -> Response {
        let command: Command = match serde_json::from_slice(msg) {
            Ok(command) => command,
            Err(e) => {
                warn!("Invalid command: {}", e);
                return Response::Err {
                    message: format!("invalid command: {e}"),
                };
            }
        };

        // Read-only queries are polled by UIs; keep them out of the info log.
        let read_only = is_read_only(&command);
        if read_only {
            debug!("Received command: {:?}", command);
        } else {
            info!("Received command: {:?}", command);
        }

        let response = self.handle_command(command).await;

        if read_only && !matches!(response, Response::Err { .. }) {
            debug!("Handled command, response {:?}", response);
        } else {
            info!("Handled command, response {:?}", response);
        }
        response
    }

    async fn handle_command(&self, command: Command) -> Response {
        // A command carrying a prefix is refused whole before anything runs.
        if let Err(refusal) = command.check_canonical() {
            return refusal;
        }
        match command {
            // ---------------------------------------------------------------
            // Deprecated low-level deck commands — not supported in split-architecture mode.
            // ---------------------------------------------------------------
            Command::LoadTrack { .. } | Command::SetVolume { .. } | Command::Unload { .. } => {
                Response::Err {
                    message: "This command is not supported in split-architecture mode".into(),
                }
            }
            Command::Seek {
                deck: _,
                position_ms,
            } => self.seek(position_ms).await,
            Command::GetTransport { deck: _ } => {
                let state = self.state.lock().await.state().clone();
                let info = self.ask_source(&state).await;
                Response::Ok {
                    data: Some(ResponseData::Transport(transport_status(
                        &state,
                        info.as_ref(),
                    ))),
                }
            }
            Command::Play { deck: _ } => {
                info!("Play command");
                // Resumes a paused track or preview; otherwise a no-op.
                let (effects, idle) = {
                    let mut sm = self.state.lock().await;
                    (sm.resume(), matches!(sm.state(), PlaybackState::Idle))
                };
                if idle {
                    warn!("Play command received while Idle: nothing to resume");
                }
                self.run_resume(effects).await
            }
            Command::Preview {
                deck: _,
                hash,
                from_ms,
                click,
            } => {
                let hash = match require_canonical(hash) {
                    Ok(hash) => hash,
                    Err(refusal) => return refusal,
                };
                info!(
                    "Preview {} from {:?}{}",
                    hash,
                    from_ms,
                    if click.is_some() { " with a click" } else { "" }
                );
                self.preview(LoadItem::Track { hash, click }, from_ms).await
            }
            Command::PreviewRecording { deck: _, recording } => {
                info!("Preview recording {}", recording);
                self.preview(LoadItem::Recording(recording), None).await
            }
            Command::EndPreview { deck: _ } => {
                info!("Ending preview");
                let effects = self.state.lock().await.end_preview();
                let response = self.run_preview_effects(effects).await;
                // Say what is audible afterwards: the track that was held, or
                // nothing.
                match response {
                    Response::Ok { .. } => {
                        let now = self.state.lock().await.audible();
                        Response::Ok {
                            data: Some(ResponseData::NowPlaying(now)),
                        }
                    }
                    err => err,
                }
            }
            // ---------------------------------------------------------------
            // State-machine-backed commands
            // ---------------------------------------------------------------
            Command::Stop { deck: _ } => {
                info!("Stopping playback");
                let effects = self.state.lock().await.stop();
                let result =
                    execute_effects(effects, &self.audio, &self.event_pub, &self.acid_client).await;
                self.create_response(result, None)
            }
            Command::Pause { deck: _ } => {
                info!("Pausing playback");
                let effects = self.state.lock().await.pause();
                let result =
                    execute_effects(effects, &self.audio, &self.event_pub, &self.acid_client).await;
                self.create_response(result, None)
            }
            Command::Resume { deck: _ } => {
                info!("Resuming playback");
                let effects = self.state.lock().await.resume();
                self.run_resume(effects).await
            }
            Command::GetLength { deck: _ } => {
                debug!("Getting length");
                match self.audio.lock().await.loaded() {
                    Ok(Some(info)) => Response::Ok {
                        data: info.duration_ms.map(|d| ResponseData::Length(d as usize)),
                    },
                    Ok(None) => Response::Ok { data: None },
                    Err(e) => Response::Err {
                        message: e.to_string(),
                    },
                }
            }
            // Deprecated, for old clients (ADR-017 amendment 2026-12-17): one-entry inserts.
            Command::QueueNext { hash, source } => {
                self.queue_insert(QueuePlace::Next { deck: Deck::A }, vec![(hash, source)])
                    .await
            }
            Command::QueueAppend { hash, source } => {
                self.queue_insert(QueuePlace::Last, vec![(hash, source)])
                    .await
            }
            Command::QueueInsert { at, entries } => self.queue_insert(at, entries).await,
            Command::QueueList => {
                let hashes: Vec<ContentHash> = self
                    .queue
                    .lock()
                    .await
                    .iter()
                    .map(|e| e.hash.clone().into())
                    .collect();
                debug!("Queue list: {} items", hashes.len());
                Response::Ok {
                    data: Some(ResponseData::Queue(hashes)),
                }
            }
            Command::QueueClear => {
                let mut queue = self.queue.lock().await;
                queue.clear();
                self.queue_changed(&queue);
                info!("Queue cleared");
                self.ok_response()
            }
            Command::QueueRemove { hashes } => {
                let hashes = match hashes
                    .into_iter()
                    .map(require_canonical)
                    .collect::<Result<Vec<_>, _>>()
                {
                    Ok(hashes) => hashes,
                    Err(refusal) => return refusal,
                };
                let mut queue = self.queue.lock().await;
                let before = queue.len();
                queue.retain(|e| !hashes.contains(&e.hash));
                let removed = before - queue.len();
                self.queue_changed(&queue);
                info!("Removed {}/{} hash(es) from queue", removed, hashes.len());
                Response::Ok {
                    data: Some(ResponseData::Count(removed)),
                }
            }
            Command::QueueReplace { entries } => {
                // All or nothing: one prefix keeps the old queue.
                let entries = match canonical_entries(entries) {
                    Ok(entries) => entries,
                    Err(refusal) => return refusal,
                };
                let mut queue = self.queue.lock().await;
                replace_queue(&mut queue, entries);
                self.queue_changed(&queue);
                info!("Queue replaced with {} entries", queue.len());
                self.ok_response()
            }
            Command::QueueNow {
                deck: _,
                entries,
                up_next,
            } => {
                info!(
                    "Queue now: {} entries, up next {:?}",
                    entries.len(),
                    up_next
                );
                self.queue_now(entries, up_next).await
            }
            Command::PlayQueue => {
                info!("Play from queue");

                // If currently paused, resume the paused track instead of
                // popping from the queue.
                if let Some(effects) = self.try_resume().await {
                    info!("PlayQueue: state is Paused — resuming instead of popping queue");
                    return self.run_resume(effects).await;
                }

                self.advance_queue(|sm, next| sm.play_queue(next)).await
            }
            Command::NowPlaying => {
                let now = self.state.lock().await.audible();
                debug!("Now playing: {:?}", now);
                Response::Ok {
                    data: Some(ResponseData::NowPlaying(now)),
                }
            }
            Command::Skip => {
                info!("Skip: stopping current track and advancing queue");
                self.advance_queue(|sm, next| sm.skip(next)).await
            }
            Command::GetSession => {
                let session_id = self
                    .state
                    .lock()
                    .await
                    .session_id()
                    .map(|id| id.as_str().to_owned());
                debug!("GetSession: {:?}", session_id);
                Response::Ok {
                    data: Some(ResponseData::Session(session_id)),
                }
            }
            Command::ListAudioOutputs => {
                debug!("Listing audio outputs");
                match self.audio.lock().await.list_outputs() {
                    Ok(sinks) => Response::Ok {
                        data: Some(ResponseData::AudioOutputs(sinks)),
                    },
                    Err(e) => Response::Err {
                        message: e.to_string(),
                    },
                }
            }
            Command::SetAudioOutput { device_name } => {
                info!("Setting audio output to {:?}", device_name);
                match self.audio.lock().await.set_output(device_name) {
                    Ok(config) => {
                        // The source restarted the track on the new output,
                        // which dropped its preload: tell the poll loop, after
                        // the source's acknowledgement, as `seek` does.
                        self.seek_epoch.bump();
                        Response::Ok {
                            data: Some(ResponseData::AudioOutput(config)),
                        }
                    }
                    Err(e) => Response::Err {
                        message: e.to_string(),
                    },
                }
            }
            Command::GetOutputStatus => Response::Ok {
                data: Some(ResponseData::OutputStatus(*self.output.lock().await)),
            },
            Command::SetMute { muted } => {
                info!("{} the output", if muted { "Muting" } else { "Unmuting" });
                // The source's lock is held until the cache is updated, as the
                // poll does: a poll's answer from before this mute can then
                // never be folded in after it (see `refresh_output`).
                let audio = self.audio.lock().await;
                match audio.set_mute(muted) {
                    Ok(()) => {
                        if let Some(muted) = fold_report(&mut *self.muted.lock().await, Some(muted))
                        {
                            publish_event_on_socket(
                                &self.event_pub,
                                &PlaybackEvent::MuteChanged { muted },
                            );
                        }
                        drop(audio);
                        Response::Ok {
                            data: Some(ResponseData::Muted(Some(muted))),
                        }
                    }
                    Err(e) => Response::Err {
                        message: e.to_string(),
                    },
                }
            }
            Command::GetMute => Response::Ok {
                data: Some(ResponseData::Muted(*self.muted.lock().await)),
            },
            Command::GetAudioOutput => {
                debug!("Getting current audio output");
                match self.audio.lock().await.get_output() {
                    Ok(config) => Response::Ok {
                        data: Some(ResponseData::AudioOutput(config)),
                    },
                    Err(e) => Response::Err {
                        message: e.to_string(),
                    },
                }
            }
        }
    }

    /// Put `entries` into Up next as one block ([`QueuePlace::place`]). Every entry is validated
    /// first, and an empty set is refused: a refusal changes nothing. One queue lock for the whole
    /// block, so concurrent inserts never interleave, and one write of the queue file. The deck of
    /// `Next` is not used yet: there is one deck today (ADR-017 §1.8 once deck B exists).
    async fn queue_insert(
        &self,
        at: QueuePlace,
        entries: Vec<(ContentHash, SourceName)>,
    ) -> Response {
        info!("Queue insert {:?}: {} entries", at, entries.len());
        let entries = match canonical_entries(entries) {
            Ok(entries) if entries.is_empty() => {
                return Response::Err {
                    message: "nothing to queue".to_string(),
                };
            }
            Ok(entries) => entries,
            Err(refusal) => return refusal,
        };
        let mut queue = self.queue.lock().await;
        at.place(&mut queue, entries);
        self.queue_changed(&queue);
        self.ok_response()
    }

    /// Play `entries` now, whatever is going on. Under the state and queue
    /// locks, in one request: [`PlaybackStateMachine::play_now`] the first
    /// entry (ending a preview without going back, cutting off what is loaded)
    /// and put the rest in front of Up next, which `up_next` keeps or replaces
    /// (the rest of the set is then all of Up next, and a new play session
    /// starts). One queue write, one publish. An empty set or a prefix is
    /// refused before anything changes.
    async fn queue_now(
        &self,
        entries: Vec<(ContentHash, SourceName)>,
        up_next: UpNext,
    ) -> Response {
        let entries = match canonical_entries(entries) {
            Ok(entries) if entries.is_empty() => {
                return Response::Err {
                    message: "nothing to play".to_string(),
                };
            }
            Ok(entries) => entries,
            Err(refusal) => return refusal,
        };

        // Validated above; from here on nothing can refuse.
        let mut entries = entries.into_iter();
        let first = entries.next().expect("the set is not empty");
        let (effects, previewed) = {
            let mut sm = self.state.lock().await;
            let mut queue = self.queue.lock().await;
            let previewed = matches!(sm.state(), PlaybackState::Previewing { .. });
            let effects = sm.play_now((first.hash, first.source), up_next);
            let rest: Vec<QueueEntry> = entries.collect();
            up_next.place(sm.deck(), &mut queue, rest);
            self.queue_changed(&queue);
            (effects, previewed)
        };

        let result =
            execute_effects(effects, &self.audio, &self.event_pub, &self.acid_client).await;
        if previewed {
            // The preview's load dropped the source's preload; see `run_preview_effects`.
            self.seek_epoch.bump();
        }
        self.create_response(result, None)
    }

    /// Seek the audible track. The transport is not touched: the source keeps
    /// its play state across a seek, so playing stays playing and paused stays
    /// paused. Idle has nothing to seek.
    ///
    /// Answers where the track is now, which is not always where it was asked
    /// to go: the source keeps a position within the track.
    async fn seek(&self, position: PositionMs) -> Response {
        let (state, deck) = {
            let sm = self.state.lock().await;
            (sm.state().clone(), sm.deck())
        };
        let Some(item) = state_item(&state) else {
            return Response::Err {
                message: "nothing loaded".to_string(),
            };
        };
        info!("Seek to {position}");
        if let Err(e) = self.audio.lock().await.seek(position) {
            warn!("Seek failed: {e}");
            return Response::Err {
                message: e.to_string(),
            };
        }
        // The source dropped its preload; tell the poll loop. After the
        // source's acknowledgement, so a preload the loop sent in between is
        // not mistaken for one that survived.
        self.seek_epoch.bump();
        // Let UIs rebase their clocks now rather than at the next tick.
        let info = self.ask_source(&state).await;
        if let Some(event) = info.as_ref().and_then(|i| position_update(deck, &item, i)) {
            publish_event_on_socket(&self.event_pub, &event);
        }
        Response::Ok {
            data: Some(ResponseData::Transport(transport_status(
                &state,
                info.as_ref(),
            ))),
        }
    }

    /// Preview `item` (a track, or a recording as a held listen) over what is
    /// audible. The track and position to come back to are asked of the
    /// source now: the state machine does not track them, and refuses the
    /// preview when they are missing or are not the track it has as audible
    /// (a gapless switch in between, an unreadable position, a source that
    /// could not be asked).
    ///
    /// When the source then refuses the preview's load (a missing file, an
    /// unreadable part) it changed nothing, and nor does playback
    /// ([`PlaybackStateMachine::preview_refused`]). Any other failure is
    /// not tried again: the preview stands, paused
    /// ([`PlaybackStateMachine::preview_failed`]). Either answers the
    /// source's error.
    async fn preview(&self, item: LoadItem, from: Option<PositionMs>) -> Response {
        let state = self.state.lock().await.state().clone();
        let observed = self
            .ask_source(&state)
            .await
            .as_ref()
            .and_then(observed_position);
        let audible = item.play_ref();
        let (planned, before) = {
            let mut sm = self.state.lock().await;
            let before = sm.state().clone();
            (sm.preview_at(item, observed, from), before)
        };
        let effects = match planned {
            Err(refusal) => return refusal_response(refusal),
            Ok(effects) => effects,
        };
        let result =
            execute_effects(effects, &self.audio, &self.event_pub, &self.acid_client).await;
        let Err(error) = result else {
            // The load may have dropped the source's preload; see `run_preview_effects`.
            self.seek_epoch.bump();
            return self.create_response(Ok(()), None);
        };
        if changed_nothing(&error) {
            warn!("The source refused the preview of {audible}: {error}; nothing changed");
            self.state.lock().await.preview_refused(&audible, before);
        } else {
            warn!("The preview of {audible} failed: {error}; it stands, paused");
            for event in self.state.lock().await.preview_failed(&audible) {
                publish_event_on_socket(&self.event_pub, &event);
            }
            // The load may have dropped the source's preload.
            self.seek_epoch.bump();
        }
        Response::Err {
            message: error.to_string(),
        }
    }

    /// Run what a preview transition asked for. Loading drops the source's
    /// preload, which the poll loop is told like after a seek (see
    /// [`SeekEpoch`]), after the source has done it. The bump is
    /// unconditional on purpose: after a no-op `EndPreview` it costs one
    /// preload that the source treats as already held.
    async fn run_preview_effects(&self, effects: Vec<PlaybackEffect>) -> Response {
        let result =
            execute_effects(effects, &self.audio, &self.event_pub, &self.acid_client).await;
        self.seek_epoch.bump();
        self.create_response(result, None)
    }

    /// Run what a resume asked for and answer the command. A play the source
    /// refused or never took changed nothing: what was resumed is paused
    /// again, and the command answers the source's words (#310).
    async fn run_resume(&self, effects: Vec<PlaybackEffect>) -> Response {
        let resumed = self.state.lock().await.audible();
        let result =
            execute_effects(effects, &self.audio, &self.event_pub, &self.acid_client).await;
        if let (Err(e), Some(item)) = (&result, &resumed) {
            if changed_nothing(e) {
                self.state.lock().await.resume_refused(item);
            }
        }
        self.create_response(result, None)
    }

    /// What the source says about its track; nothing while `state` is idle
    /// (there is nobody to ask) or when it cannot be asked.
    async fn ask_source(&self, state: &PlaybackState) -> Option<StreamTrackInfo> {
        state_item(state)?;
        self.audio.lock().await.loaded().unwrap_or_else(|e| {
            warn!("Could not ask the source where it is: {e}");
            None
        })
    }

    /// If the state machine is Paused, resume it and return the effects.
    /// Returns None if not paused (Idle or Playing).
    async fn try_resume(&self) -> Option<Vec<PlaybackEffect>> {
        let mut sm = self.state.lock().await;
        if matches!(sm.state(), PlaybackState::Paused { .. }) {
            Some(sm.resume())
        } else {
            None
        }
    }

    fn ok_response(&self) -> Response {
        Response::Ok { data: None }
    }

    fn create_response(
        &self,
        result: Result<(), ServerError>,
        data: Option<ResponseData>,
    ) -> Response {
        match result {
            Ok(()) => {
                info!("Command completed successfully");
                Response::Ok { data }
            }
            Err(e) => {
                warn!("Command failed: {}", e);
                Response::Err {
                    message: e.to_string(),
                }
            }
        }
    }
}

/// Execute a list of effects produced by the state machine.
async fn execute_effects(
    effects: Vec<PlaybackEffect>,
    audio: &Arc<Mutex<StreamClient>>,
    event_pub: &nng::Socket,
    acid_client: &AcidClient,
) -> Result<(), ServerError> {
    for effect in effects {
        match effect {
            PlaybackEffect::StopEngine => {
                let guard = audio.lock().await;
                if let Err(e) = guard.stop() {
                    warn!("Failed to stop audio: {e}");
                }
            }
            PlaybackEffect::PauseEngine => {
                if let Err(e) = audio.lock().await.pause() {
                    warn!("Failed to pause audio: {e}");
                }
            }
            PlaybackEffect::PlayEngine => {
                audio.lock().await.play().inspect_err(|e| {
                    warn!("Failed to play audio: {e}");
                })?;
            }
            PlaybackEffect::LoadAndPlay { hash, source: _ } => {
                // Phase 4: single source, always route to mdma-audio
                let client = audio.lock().await;
                client.load(hash.clone().into()).inspect_err(|e| {
                    warn!("Failed to load {}: {}", hash, e);
                })?;
                client.play().inspect_err(|e| {
                    warn!("Failed to play after load: {}", e);
                })?;
            }
            PlaybackEffect::LoadAt { item, at, then } => {
                // Load, seek, then play if it was playing: the same seek as
                // `Command::Seek`, which leaves the play state as it was. The
                // caller logs a failure; one after the load is `AfterLoad`.
                let client = audio.lock().await;
                match item {
                    LoadItem::Track { hash, click } => client.load_with_click(hash.into(), click),
                    LoadItem::Recording(id) => client.load_recording(id),
                }?;
                client
                    .seek(at)
                    .and_then(|()| match then {
                        Transport::Playing => client.play(),
                        Transport::Paused => Ok(()),
                    })
                    .map_err(|e| ServerError::AfterLoad(Box::new(e)))?;
            }
            PlaybackEffect::EmitEvent(event) => {
                publish_event_on_socket(event_pub, &event);
            }
            PlaybackEffect::WriteFact { hash, value } => {
                write_fact(acid_client, &hash, value);
            }
        }
    }
    Ok(())
}

/// Whether `error` answers a load the source refused or never took, which
/// changed nothing (#294). A seek or play after the load (`AfterLoad`), and a
/// request with no answer or a garbled one, leave the outcome unknown.
fn changed_nothing(error: &ServerError) -> bool {
    matches!(
        error,
        ServerError::Refused(_) | ServerError::Unreachable { .. }
    )
}

fn publish_event_on_socket(socket: &nng::Socket, event: &PlaybackEvent) {
    let msg = to_topic_message(event);
    if let Err(e) = socket.send(&msg) {
        warn!("Failed to publish event: {:?}", e);
    }
}

/// The entries of a command as queue entries, all or nothing: the first hash that is not a full
/// one refuses the whole set (the error response to send back).
fn canonical_entries(entries: Vec<(ContentHash, SourceName)>) -> Result<Vec<QueueEntry>, Response> {
    entries
        .into_iter()
        .map(|(hash, source)| require_canonical(hash).map(|hash| QueueEntry { hash, source }))
        .collect()
}

/// Swap out the whole of Up next for `entries`: the one replace, for `QueueReplace` and a
/// replacing `QueueNow`.
fn replace_queue(queue: &mut VecDeque<QueueEntry>, entries: Vec<QueueEntry>) {
    queue.clear();
    queue.extend(entries);
}

/// Persist queue to disk (free function for use in auto_advance_task).
fn persist_queue_to_file(queue_file: &Path, queue: &VecDeque<QueueEntry>) {
    let entries: Vec<PersistEntry> = queue
        .iter()
        .map(|e| PersistEntry {
            hash: e.hash.as_str().to_owned(),
            source: e.source.as_str().to_owned(),
        })
        .collect();

    let json = match serde_json::to_string_pretty(&entries) {
        Ok(j) => j,
        Err(e) => {
            warn!("Failed to serialize queue: {}", e);
            return;
        }
    };

    let tmp = queue_file.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, &json) {
        warn!("Failed to write queue temp file {:?}: {}", tmp, e);
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, queue_file) {
        warn!("Failed to rename queue file: {}", e);
    }
}

/// Persist the queue and publish `QueueChanged` with its new length.
fn persist_and_publish(queue_file: &Path, event_pub: &Socket, queue: &VecDeque<QueueEntry>) {
    persist_queue_to_file(queue_file, queue);
    publish_event_on_socket(
        event_pub,
        &PlaybackEvent::QueueChanged {
            length: queue.len(),
        },
    );
}

/// The track the audio source should have preloaded: the front of the queue
/// while a track is Playing or Paused, nothing otherwise (a preview is not
/// followed by the queue: playback goes back to what it held).
///
/// The same track twice in a row is not preloaded: a gapless switch from `a`
/// to `a` is invisible to the poll (audible == current), so that case goes
/// through the normal finished -> load path instead.
fn desired_preload(state: &PlaybackState, queue: &VecDeque<QueueEntry>) -> Option<CanonicalHash> {
    match state {
        PlaybackState::Playing { hash } | PlaybackState::Paused { hash } => queue
            .front()
            .filter(|e| e.hash != *hash)
            .map(|e| e.hash.clone()),
        PlaybackState::Idle | PlaybackState::Previewing { .. } => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PreloadAction {
    Preload(CanonicalHash),
    Clear,
}

/// What to send to the audio source so its preload matches `desired`, given
/// the last value we sent. `None` when already in sync.
fn preload_action(
    desired: Option<&CanonicalHash>,
    last_sent: Option<&CanonicalHash>,
) -> Option<PreloadAction> {
    if desired == last_sent {
        return None;
    }
    Some(match desired {
        Some(h) => PreloadAction::Preload(h.clone()),
        None => PreloadAction::Clear,
    })
}

/// Fold a value a source `reported` (its output health, its mute) into the
/// cache `last`: the new value when it moved, and `last` is updated exactly
/// then. Nothing when unchanged, and nothing when the source reports none (an
/// old source): absence is not a change, so a cache is never cleared once a
/// source has reported; the last known value stays until a new one replaces
/// it.
fn fold_report<T: Copy + PartialEq>(last: &mut Option<T>, reported: Option<T>) -> Option<T> {
    let now = reported?;
    (*last != reported).then(|| {
        *last = reported;
        now
    })
}

/// Poll the source with `Loaded`; publish an `OutputChanged` and refresh the
/// `GetOutputStatus` cache when its health moved, and a `MuteChanged` and the
/// `GetMute` cache when its mute did. Returns the poll result so the caller
/// can reuse it.
///
/// The source's lock is held until both caches are updated. `SetMute` updates
/// the mute cache under the same lock, so a poll answered before a mute can
/// never overwrite it with the old value afterwards.
async fn refresh_output(
    audio: &Mutex<StreamClient>,
    event_pub: &nng::Socket,
    health_cache: &Mutex<Option<OutputHealth>>,
    mute_cache: &Mutex<Option<bool>>,
) -> Result<(Option<StreamTrackInfo>, Option<OutputHealth>), ServerError> {
    let source = audio.lock().await;
    let polled = source.loaded_with_output();
    if let Ok((_, health, muted)) = &polled {
        if let Some(health) = fold_report(&mut *health_cache.lock().await, *health) {
            publish_event_on_socket(event_pub, &PlaybackEvent::OutputChanged { health });
        }
        if let Some(muted) = fold_report(&mut *mute_cache.lock().await, *muted) {
            publish_event_on_socket(event_pub, &PlaybackEvent::MuteChanged { muted });
        }
    }
    drop(source);
    polled.map(|(info, health, _)| (info, health))
}

#[derive(Debug, Clone, PartialEq)]
enum PollAction {
    Nothing,
    /// The audio source switched to the preloaded track by itself (gapless).
    Advanced(CanonicalHash),
    /// The track finished with no switch; fall back to load-and-play.
    Finished,
}

/// Classify a `Loaded` poll while Playing.
///
/// `heard` is the audible track reported by the source, `known_next` every
/// hash the source may legitimately switch to while `current` plays (what we
/// sent as a preload plus what the source reported as its next track, see
/// `remember_next`), `current` the state machine's track.
///
/// The set matters because the source commits to its next track about 3 s
/// before it is audible; a queue edit in that window changes what we last
/// sent, but the committed track still becomes audible.
/// A switch wins over `Finished`: the next tick sees the new track's state.
fn classify_poll(
    finished: bool,
    heard: Option<&CanonicalHash>,
    known_next: &[CanonicalHash],
    current: &CanonicalHash,
) -> PollAction {
    match heard {
        Some(h) if h != current && known_next.contains(h) => PollAction::Advanced(h.clone()),
        _ if finished => PollAction::Finished,
        _ => PollAction::Nothing,
    }
}

/// Record a hash the source may switch to next (no-op for `None` or a known hash).
fn remember_next(known_next: &mut Vec<CanonicalHash>, hash: Option<&CanonicalHash>) {
    let Some(h) = hash else {
        return;
    };
    if !known_next.contains(h) {
        known_next.push(h.clone());
    }
}

/// Remove the first queue entry with `hash`. Returns whether one was removed.
fn remove_first(queue: &mut VecDeque<QueueEntry>, hash: &CanonicalHash) -> bool {
    match queue.iter().position(|e| &e.hash == hash) {
        Some(i) => {
            queue.remove(i);
            true
        }
        None => false,
    }
}

/// Gapless advance: ask the state machine first and only touch the queue if it
/// actually transitioned (its guard may reject a stale observation).
///
/// The heard track is removed from wherever it first sits in the queue: after
/// a queue edit inside the commit window it is no longer at the front, and
/// leaving it would play it twice. Returns the effects and whether the queue
/// changed.
fn advance_and_dequeue(
    sm: &mut PlaybackStateMachine,
    queue: &mut VecDeque<QueueEntry>,
    current: &CanonicalHash,
    heard: CanonicalHash,
) -> (Vec<PlaybackEffect>, bool) {
    let effects = sm.track_advanced(current, heard.clone());
    if effects.is_empty() {
        return (effects, false);
    }
    let removed = remove_first(queue, &heard);
    if !removed {
        warn!("Gapless switch to {:?} but it is not in the queue", heard);
    }
    (effects, removed)
}

/// Offer the queue front to a transition of the state machine and pop it only
/// if the transition took it: one that did nothing (a stale observation, no
/// effects) or refused (`Err`, while previewing) leaves the queue as it was.
/// Returns the effects and the popped entry, if any.
fn offer_front<E>(
    sm: &mut PlaybackStateMachine,
    queue: &mut VecDeque<QueueEntry>,
    transition: impl FnOnce(
        &mut PlaybackStateMachine,
        Option<(CanonicalHash, SourceName)>,
    ) -> Result<Vec<PlaybackEffect>, E>,
) -> Result<(Vec<PlaybackEffect>, Option<QueueEntry>), E> {
    let next = queue.front().map(|e| (e.hash.clone(), e.source.clone()));
    let effects = transition(sm, next)?;
    if effects.is_empty() {
        return Ok((effects, None));
    }
    Ok((effects, queue.pop_front()))
}

/// Track finished without a switch: offer the queue front to the state machine
/// and pop it only if the state machine transitioned.
fn finish_and_dequeue(
    sm: &mut PlaybackStateMachine,
    queue: &mut VecDeque<QueueEntry>,
    finished: &CanonicalHash,
) -> (Vec<PlaybackEffect>, Option<QueueEntry>) {
    let Ok(taken) = offer_front::<std::convert::Infallible>(sm, queue, |sm, next| {
        Ok(sm.track_ended(finished, next))
    });
    taken
}

/// The answer to a command the state machine refused.
fn refusal_response(refusal: Refusal) -> Response {
    Response::Err {
        message: refusal.to_string(),
    }
}

/// Send Preload/ClearPreload if the queue front differs from the last value sent.
/// `last_sent` is only updated when the source accepted the command; an
/// accepted preload is also remembered in `known_next`.
async fn reconcile_preload(
    audio: &Arc<Mutex<StreamClient>>,
    queue: &Arc<Mutex<VecDeque<QueueEntry>>>,
    state: &PlaybackState,
    book: &mut PreloadBook,
) {
    let desired = {
        let q = queue.lock().await;
        desired_preload(state, &q)
    };
    let Some(action) = preload_action(desired.as_ref(), book.last_sent.as_ref()) else {
        return;
    };
    let client = audio.lock().await;
    match action {
        PreloadAction::Preload(hash) => match client.preload(hash.clone().into()) {
            Ok(()) => {
                remember_next(&mut book.known, Some(&hash));
                book.last_sent = Some(hash);
            }
            Err(e) => warn!("Failed to preload {}: {}", hash, e),
        },
        PreloadAction::Clear => match client.clear_preload() {
            Ok(()) => book.last_sent = None,
            Err(e) => warn!("Failed to clear preload: {}", e),
        },
    }
}

/// Counts the seeks. The audio source drops its preload on a seek, but the
/// poll loop only re-sends a preload when it believes the source has none:
/// that belief is reset when the track changes, and, through this counter,
/// when a seek happened. Without it gapless silently breaks after any seek.
#[derive(Debug, Clone, Default)]
struct SeekEpoch(Arc<AtomicU64>);

impl SeekEpoch {
    /// Record that a seek completed. Call after the source acknowledged it:
    /// a poll that sent a preload before the seek must still see the change.
    fn bump(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }

    fn current(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

/// What the poll loop believes about the source's preload.
#[derive(Default)]
struct PreloadBook {
    /// What was audible when the beliefs below were made.
    last_current: Option<PlayRef>,
    /// Last preload value the source accepted.
    last_sent: Option<CanonicalHash>,
    /// Hashes the source may switch to while `last_current` plays (see `classify_poll`).
    known: Vec<CanonicalHash>,
    /// The seek epoch the beliefs were made in.
    seen_epoch: u64,
}

impl PreloadBook {
    /// Stopped: the source dropped its preload and the track.
    fn idle(&mut self) {
        self.last_current = None;
        self.last_sent = None;
        self.known.clear();
    }

    /// Note which track plays and in which seek epoch.
    ///
    /// A new track means everything remembered was for the old one. A seek
    /// only means the source dropped its preload, so what was sent is sent
    /// again; `known` is kept. It is the set of hashes the source may still
    /// switch to, and clearing it would let a switch the source already
    /// committed to look like an unknown track (and be played a second time).
    ///
    /// Remaining window: [`Server::seek`] takes the hash it reports from the
    /// state machine while the source seeks whatever is audible. If a gapless
    /// switch lands between the two, the position update names the old track.
    /// The next poll sees the switch and corrects the state.
    fn observe(&mut self, current: &PlayRef, epoch: u64) {
        if self.last_current.as_ref() != Some(current) {
            self.last_current = Some(current.clone());
            self.last_sent = None;
            self.known.clear();
        }
        if self.seen_epoch != epoch {
            self.seen_epoch = epoch;
            self.last_sent = None;
        }
    }
}

/// What a state has as audible; nothing while idle.
fn state_item(state: &PlaybackState) -> Option<PlayRef> {
    match state {
        PlaybackState::Idle => None,
        PlaybackState::Playing { hash } | PlaybackState::Paused { hash } => {
            Some(PlayRef::Track(hash.clone()))
        }
        PlaybackState::Previewing { item, .. } => Some(item.clone()),
    }
}

/// What is audible while it plays, a preview too; nothing when paused or idle.
fn playing_item(state: &PlaybackState) -> Option<PlayRef> {
    match state {
        PlaybackState::Playing { hash } => Some(PlayRef::Track(hash.clone())),
        PlaybackState::Previewing {
            item,
            transport: Transport::Playing,
            ..
        } => Some(item.clone()),
        PlaybackState::Idle | PlaybackState::Paused { .. } | PlaybackState::Previewing { .. } => {
            None
        }
    }
}

/// What the source says is audible: a track by a full hash, or a recording. A
/// hash that is not a full one is not one playback sent, so it is as good as
/// not reported.
fn heard_of(info: &StreamTrackInfo) -> Option<PlayRef> {
    match (&info.content_hash, info.recording) {
        (Some(hash), _) => CanonicalHash::try_from(hash.clone())
            .ok()
            .map(PlayRef::Track),
        (None, Some(recording)) => Some(PlayRef::Recording(recording)),
        (None, None) => None,
    }
}

/// Which track the source says is audible and where, when it says both.
fn observed_position(info: &StreamTrackInfo) -> Option<Observed> {
    Some(Observed {
        hash: CanonicalHash::try_from(info.content_hash.clone()?).ok()?,
        at: PositionMs::new(info.position_ms?),
    })
}

/// Whether a poll's `Finished` is about `current`: only what the state
/// machine has as audible can have finished. A late `Finished` for what was
/// audible before (a preview that just ended) is not this one's.
fn finished_current(finished: bool, heard: Option<&PlayRef>, current: &PlayRef) -> bool {
    finished && heard == Some(current)
}

/// The `PositionUpdate` for `item` from what the source reported, if it
/// reported both position and duration.
fn position_update(deck: Deck, item: &PlayRef, info: &StreamTrackInfo) -> Option<PlaybackEvent> {
    Some(PlaybackEvent::PositionUpdate {
        hash: item.clone(),
        position_ms: info.position_ms?,
        duration_ms: info.duration_ms?,
        deck,
    })
}

/// Ask the source where it is and publish one `PositionUpdate` for `item` on `deck`.
async fn publish_position(
    audio: &Mutex<StreamClient>,
    event_pub: &nng::Socket,
    deck: Deck,
    item: &PlayRef,
) {
    if let Ok(Some(info)) = audio.lock().await.loaded() {
        if let Some(event) = position_update(deck, item, &info) {
            publish_event_on_socket(event_pub, &event);
        }
    }
}

/// The answer to `GetTransport` and `Seek` from the state machine's state and
/// what the source reported (`None` when idle, or when the source could not be
/// asked).
fn transport_status(state: &PlaybackState, info: Option<&StreamTrackInfo>) -> TransportStatus {
    let (transport, now, preview) = match state {
        PlaybackState::Idle => return TransportStatus::Idle,
        PlaybackState::Playing { hash } => (Transport::Playing, PlayRef::Track(hash.clone()), None),
        PlaybackState::Paused { hash } => (Transport::Paused, PlayRef::Track(hash.clone()), None),
        PlaybackState::Previewing {
            item,
            transport,
            back_to,
        } => (
            *transport,
            item.clone(),
            Some(PreviewStatus {
                back_to: match back_to {
                    BackTo::Nothing => None,
                    BackTo::Track {
                        hash,
                        at,
                        transport,
                    } => Some(Held {
                        hash: hash.into(),
                        at: *at,
                        transport: *transport,
                    }),
                },
            }),
        ),
    };
    TransportStatus::Loaded {
        transport,
        now,
        position_ms: info.and_then(|i| i.position_ms).map(PositionMs::new),
        duration_ms: info.and_then(|i| i.duration_ms).map(PositionMs::new),
        preview,
    }
}

/// What the poll task shares with the server.
struct PollTask {
    audio: Arc<Mutex<StreamClient>>,
    queue: Arc<Mutex<VecDeque<QueueEntry>>>,
    state: Arc<Mutex<PlaybackStateMachine>>,
    event_pub: nng::Socket,
    acid_client: Arc<AcidClient>,
    queue_file: PathBuf,
    output_cache: Arc<Mutex<Option<OutputHealth>>>,
    mute_cache: Arc<Mutex<Option<bool>>>,
    seek_epoch: SeekEpoch,
}

/// Polls the audio source every 200 ms.
///
/// * While Playing or Paused, keeps the source's preload in sync with the
///   queue front (`desired_preload`), sending `Preload`/`ClearPreload` only
///   when it differs from the last value sent. The "last sent" value is reset
///   whenever the state machine's track changes or goes Idle, so it is re-sent.
/// * Gapless switch: the source reports the audible track. The source commits
///   to its next track once its mixer promoted it (~3 s before it is audible)
///   and can no longer replace it, so the queue may change in that window.
///   Per current track we therefore remember every hash we sent as a preload
///   plus every `preloaded` hash the source reported. When the audible track
///   is one of those and not the state machine's track, the source switched on
///   its own and the state machine is advanced via `track_advanced` (no engine
///   effect), recording the heard track. Only if the state machine accepted
///   the advance is the heard track's first queue occurrence removed (it may
///   no longer be at the front after a queue edit; the edit is kept).
/// * `Finished` with no switch (end of queue, or the source parked the preload
///   after a sample-rate change) falls back to `track_ended` -> LoadAndPlay
///   (the source reuses a parked preload); the queue front is popped only if
///   the state machine accepted it.
/// * Both transitions carry the track the poll observed, so a poll that raced
///   with a user command (e.g. Skip) cannot act on stale state.
///
/// Auto-advance is suppressed while paused.
/// Every 5th poll iteration (~1 s) broadcasts a `PositionUpdate` event while playing.
async fn auto_advance_task(task: PollTask) {
    let mut state = PollState::default();
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        poll_once(&task, &mut state).await;
    }
}

/// What the poll task remembers between ticks.
#[derive(Default)]
struct PollState {
    tick: u8,
    /// What we sent the source as a preload, and for which track.
    book: PreloadBook,
    /// What the source last said it holds and where (see [`LostTrack`]).
    lost: LostTrack,
}

/// What the poll knows to tell that the source lost its track (#310): it
/// restarted, and holds nothing, while playback holds a track it had there.
#[derive(Default)]
struct LostTrack {
    /// The track the source last reported, and where in it.
    seen: Option<Observed>,
    /// A track that was loaded again and not yet reported back: losing it
    /// again leaves playback idle, so a reload is sent once.
    reloaded: Option<CanonicalHash>,
}

impl LostTrack {
    /// The source answered: `info` is what it holds, if anything.
    fn reported(&mut self, info: Option<&StreamTrackInfo>) {
        if let Some(info) = info {
            self.seen = observed_position(info);
            self.reloaded = None;
        }
    }
}

/// The source answered that it holds nothing while playback holds `snapshot`.
/// A track it had (`lost.seen`) is loaded again where it was, paused (#310).
/// A track that was already loaded again and lost once more, or a reload the
/// source refuses, leaves playback idle, and the log says why. A reload the
/// source did not take (it went down again) is sent again once it answers.
/// Returns whether it acted.
async fn reload_lost_track(
    task: &PollTask,
    snapshot: &PlaybackState,
    lost: &mut LostTrack,
) -> bool {
    let (PlaybackState::Playing { hash } | PlaybackState::Paused { hash }) = snapshot else {
        return false;
    };
    if lost.reloaded.as_ref() == Some(hash) {
        warn!("The audio source lost {hash} again after it was loaded again: playback is idle");
        lost.reloaded = None;
        return go_idle(task, hash).await;
    }
    let Some(at) = lost.seen.as_ref().filter(|o| o.hash == *hash).map(|o| o.at) else {
        // Never heard there: it may be loading.
        return false;
    };
    let effects = task.state.lock().await.reload_paused(hash, at);
    if effects.is_empty() {
        return false;
    }
    warn!("The audio source lost {hash} (did it restart?): loading it again at {at}, paused");
    match execute_effects(effects, &task.audio, &task.event_pub, &task.acid_client).await {
        Ok(()) => lost.reloaded = Some(hash.clone()),
        Err(e @ ServerError::Refused(_)) => {
            warn!("The audio source refused to load {hash} again: {e}; playback is idle");
            go_idle(task, hash).await;
        }
        Err(e @ ServerError::Unreachable { .. }) => {
            warn!("Could not load {hash} again: {e}; trying again once the source answers");
        }
        Err(e) => {
            // The source may hold it: the next poll tells.
            warn!("Loading {hash} again may have failed: {e}");
            lost.reloaded = Some(hash.clone());
        }
    }
    // A load drops the source's preload: send it again.
    task.seek_epoch.bump();
    true
}

/// The source lost `hash` for good: playback is idle and announces it.
async fn go_idle(task: &PollTask, hash: &CanonicalHash) -> bool {
    let effects = task.state.lock().await.track_lost(hash);
    if effects.is_empty() {
        return false;
    }
    if let Err(e) = execute_effects(effects, &task.audio, &task.event_pub, &task.acid_client).await
    {
        warn!("Announcing that {hash} was lost failed: {e}");
    }
    true
}

/// One tick of the poll task (see [`auto_advance_task`]); a function of its
/// own so a test drives exactly what the task runs.
async fn poll_once(task: &PollTask, poll: &mut PollState) {
    let PollTask {
        audio,
        queue,
        state,
        event_pub,
        acid_client,
        queue_file,
        output_cache,
        mute_cache,
        seek_epoch,
    } = task;
    let PollState { tick, book, lost } = poll;
    *tick = tick.wrapping_add(1);

    // Every 5th tick (~1 s) broadcast a position update while playing, a
    // preview too.
    if tick.is_multiple_of(5) {
        let current_state = state.lock().await;
        if let Some(h) = playing_item(current_state.state()) {
            let deck = current_state.deck();
            drop(current_state);
            publish_position(audio, event_pub, deck, &h).await;
        }
    }

    let snapshot = state.lock().await.state().clone();
    let Some(current) = state_item(&snapshot) else {
        // Stopped: the source dropped its preload; make sure we re-send later.
        book.idle();
        // Nothing to lose: what the source held is history.
        *lost = LostTrack::default();
        // The output keeps running while Idle, so its health stays
        // meaningful: keep watching it (~1 s).
        if tick.is_multiple_of(5) {
            let _ = refresh_output(audio, event_pub, output_cache, mute_cache).await;
        }
        return;
    };
    let is_playing = playing_item(&snapshot).is_some();
    // A new track (manual load, skip, advance) or a seek: the source's
    // preload is gone, so re-send it.
    book.observe(&current, seek_epoch.current());

    let polled = refresh_output(audio, event_pub, output_cache, mute_cache).await;
    let report = polled.map(|(info, _)| info);
    if let Ok(info) = &report {
        lost.reported(info.as_ref());
    }
    // The source answered that it holds nothing: it may have lost the track.
    // One that does not answer is restarting: wait for it.
    if matches!(report, Ok(None)) && reload_lost_track(task, &snapshot, lost).await {
        return;
    }
    let (finished, heard, reported_next, position_ms, duration_ms) = match report {
        Ok(Some(ref info)) => (
            matches!(info.state, StreamPlaybackState::Finished),
            heard_of(info),
            // A hash the source reports that is not canonical is not one
            // we queued, so it is as good as not reported.
            info.preloaded
                .clone()
                .and_then(|h| CanonicalHash::try_from(h).ok()),
            info.position_ms,
            info.duration_ms,
        ),
        Ok(None) => (false, None, None, None, None),
        Err(e) => {
            warn!("Failed to poll audio source: {e}");
            (false, None, None, None, None)
        }
    };
    remember_next(&mut book.known, reported_next.as_ref());
    // Both branches below act on `finished` for the audible track only.
    let finished = finished_current(finished, heard.as_ref(), &current);

    if !is_playing {
        // Paused: no advancing, but keep the preload in sync.
        reconcile_preload(audio, queue, &snapshot, book).await;
        return;
    }

    // The snapshot predates the poll; a command (e.g. Skip) may have moved
    // the state since. Drop this observation rather than act on it.
    if state.lock().await.audible().as_ref() != Some(&current) {
        return;
    }

    if matches!(snapshot, PlaybackState::Previewing { .. }) {
        // No preload while previewing (`desired_preload` is none). The preview
        // ended by itself: go back, whatever the queue holds.
        reconcile_preload(audio, queue, &snapshot, book).await;
        if finished {
            let effects = state.lock().await.preview_finished(&current);
            if effects.is_empty() {
                return;
            }
            info!("Preview finished: {}", current);
            if let Err(e) = execute_effects(effects, audio, event_pub, acid_client).await {
                warn!("Going back after a preview failed: {}", e);
            }
            // The source dropped its preload when it loaded the held track.
            seek_epoch.bump();
        }
        return;
    }

    // Playing holds a track: only a preview holds a recording.
    let PlayRef::Track(current_hash) = current else {
        return;
    };
    let heard = heard.as_ref().and_then(PlayRef::track);
    match classify_poll(finished, heard, &book.known, &current_hash) {
        PollAction::Nothing => {
            reconcile_preload(audio, queue, &snapshot, book).await;
            return;
        }
        PollAction::Advanced(heard_hash) => {
            let effects = {
                let mut sm = state.lock().await;
                let mut q = queue.lock().await;
                let (effects, removed) =
                    advance_and_dequeue(&mut sm, &mut q, &current_hash, heard_hash.clone());
                if removed {
                    persist_and_publish(queue_file, event_pub, &q);
                }
                effects
            };
            if effects.is_empty() {
                return;
            }
            info!("Gapless advance: {:?} -> {:?}", current_hash, heard_hash);
            if let Err(e) = execute_effects(effects, audio, event_pub, acid_client).await {
                warn!("Gapless advance bookkeeping failed: {}", e);
            }
            // The source consumed its preload; new track resets via last_current.
            return;
        }
        PollAction::Finished => {}
    }
    let finished_hash = current_hash;

    // Track ended — drive the state machine; the queue front is popped only
    // if it actually transitioned.
    let (effects, next) = {
        let mut sm = state.lock().await;
        let mut q = queue.lock().await;
        let (effects, popped) = finish_and_dequeue(&mut sm, &mut q, &finished_hash);
        if popped.is_some() {
            persist_and_publish(queue_file, event_pub, &q);
        }
        (effects, popped)
    };
    if effects.is_empty() {
        return;
    }

    info!(
        "Track finished: {:?}, next: {}, position_ms={:?} duration_ms={:?}",
        finished_hash,
        next.as_ref()
            .map_or_else(|| "end of queue".to_string(), |e| format!("{:?}", e.hash)),
        position_ms,
        duration_ms,
    );

    if let Err(e) = execute_effects(effects, audio, event_pub, acid_client).await {
        warn!("Auto-advance failed: {}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acid_client::AcidClient;
    use library_ipc_client::ProtocolError;
    use media_protocol::Click;
    use stream_source_protocol::{StreamCommand, StreamResponse};

    fn make_server() -> TestServer {
        make_harness(|_| StreamResponse::Ok).server
    }

    /// A [`Server`] together with the directory holding its queue file (the stub
    /// sockets are inproc). The directory is removed on drop (also when a test
    /// panics), after the server is gone.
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

    /// A server over stubs, with what the audio stub was sent and where its
    /// events are published.
    struct Harness {
        server: TestServer,
        /// Every command the audio stub received, in order.
        sent: Arc<std::sync::Mutex<Vec<StreamCommand>>>,
        event_addr: String,
        /// One message per pipe the event publisher has added. A test must call
        /// `subscribe()` once per dial of the event address.
        subscribed: std::sync::mpsc::Receiver<()>,
    }

    impl Harness {
        fn sent(&self) -> Vec<StreamCommand> {
            self.sent.lock().unwrap().clone()
        }

        fn sent_preloads(&self) -> Vec<ContentHash> {
            self.sent()
                .into_iter()
                .filter_map(|c| match c {
                    StreamCommand::Preload { content_hash } => Some(content_hash),
                    _ => None,
                })
                .collect()
        }

        /// A subscriber to the server's events, connected before returning.
        fn subscribe(&self) -> nng::Socket {
            use nng::options::{protocol::pubsub::Subscribe, Options, RecvTimeout};
            let sub = nng::Socket::new(nng::Protocol::Sub0).unwrap();
            sub.set_opt::<Subscribe>(vec![]).unwrap();
            sub.set_opt::<RecvTimeout>(Some(Duration::from_secs(2)))
                .unwrap();
            sub.dial(&self.event_addr).unwrap();
            // A publisher drops what it sends before the pipe is up: wait for
            // the publisher to report the pipe (the timeout only guards failure).
            self.subscribed
                .recv_timeout(Duration::from_secs(5))
                .expect("publisher never saw the subscriber's pipe");
            sub
        }
    }

    fn make_harness(reply: impl Fn(&StreamCommand) -> StreamResponse + Send + 'static) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let event_pub = nng::Socket::new(nng::Protocol::Pub0).unwrap();
        let event_addr = nng_transport::unique_inproc("playback-events");
        let (pipe_added, subscribed) = std::sync::mpsc::channel();
        event_pub
            .pipe_notify(move |_, event| {
                if matches!(event, nng::PipeEvent::AddPost) {
                    let _ = pipe_added.send(());
                }
            })
            .unwrap();
        event_pub.listen(&event_addr).unwrap();
        // Create a dummy ACID listener so the client can connect.
        let acid_listen = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let acid_addr = nng_transport::unique_inproc("playback-acid");
        acid_listen.listen(&acid_addr).unwrap();
        let acid_client = Arc::new(AcidClient::connect(&acid_addr).unwrap());
        std::mem::forget(acid_listen);

        // Create a dummy audio source (Rep0 stub) that auto-replies with Ok so that
        // tests which trigger NNG effects don't block waiting for a timeout.
        let audio_stub = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let audio_addr = nng_transport::unique_inproc("playback-audio");
        audio_stub.listen(&audio_addr).unwrap();

        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = sent.clone();
        std::thread::spawn(move || {
            while let Ok(msg) = audio_stub.recv() {
                let command: StreamCommand = serde_json::from_slice(&msg).unwrap();
                let response = reply(&command);
                log.lock().unwrap().push(command);
                let _ = audio_stub.send(serde_json::to_vec(&response).unwrap().as_slice());
            }
        });

        let audio_client = StreamClient::connect(&audio_addr).unwrap();
        let audio = Arc::new(tokio::sync::Mutex::new(audio_client));

        let server = Server::new(
            audio,
            socket,
            dir.path().join("queue.json"),
            event_pub,
            acid_client,
            RestoredQueue::default(),
        );
        Harness {
            server: TestServer { server, _dir: dir },
            sent,
            event_addr,
            subscribed,
        }
    }

    /// PlayQueue while Paused must resume the paused track, not pop from the queue.
    #[tokio::test]
    async fn play_queue_while_paused_resumes_not_pops() {
        let server = make_server();

        // Put something in the queue so we can verify it is NOT popped.
        {
            let mut q = server.queue.lock().await;
            q.push_back(QueueEntry {
                hash: h("queued"),
                source: SourceName::audio(),
            });
        }

        // Drive state machine to Paused.
        {
            let mut sm = server.state.lock().await;
            sm.play_queue(Some((h("paused_track"), SourceName::audio())))
                .unwrap();
            sm.pause();
        }

        assert!(
            matches!(
                server.state.lock().await.state(),
                PlaybackState::Paused { .. }
            ),
            "Expected Paused before PlayQueue"
        );

        // Issue PlayQueue via handle_command.
        let response = server.handle_command(Command::PlayQueue).await;

        // Must succeed.
        assert!(
            matches!(response, Response::Ok { .. }),
            "Expected Ok response, got {:?}",
            response
        );

        // State must be Playing (resumed), not Idle.
        assert!(
            matches!(
                server.state.lock().await.state(),
                PlaybackState::Playing { .. }
            ),
            "Expected Playing after PlayQueue from Paused"
        );

        // The queued track must still be in the queue (not popped).
        let queue_len = server.queue.lock().await.len();
        assert_eq!(
            queue_len, 1,
            "Queue should still have 1 entry after resume, got {}",
            queue_len
        );
    }

    /// After pause -> skip, the state machine must be in Idle (not Paused).
    /// This is the regression test for the original bug where Skip didn't clear
    /// `is_paused`.
    #[tokio::test]
    async fn skip_after_pause_state_is_not_paused() {
        let server = make_server();

        // Drive the state machine directly into Paused.
        {
            let mut sm = server.state.lock().await;
            sm.play_queue(Some((h("test"), SourceName::audio())))
                .unwrap();
            sm.pause();
        }

        assert!(
            matches!(
                server.state.lock().await.state(),
                PlaybackState::Paused { .. }
            ),
            "Expected Paused state before Skip"
        );

        // Issue Skip directly on the state machine.
        // We skip effects execution entirely — the audio stub doesn't respond,
        // and we only care about the state transition here.
        let _effects = server.state.lock().await.skip(None).unwrap();

        assert!(
            matches!(server.state.lock().await.state(), PlaybackState::Idle),
            "Expected Idle after Skip from Paused"
        );
    }

    // -------------------------------------------------------------------------
    // Gapless pure helpers
    // -------------------------------------------------------------------------

    /// The full hash a test names by `label`: its bytes in hex, zero-padded.
    fn full(label: &str) -> ContentHash {
        let hex: String = label.bytes().map(|b| format!("{b:02x}")).collect();
        ContentHash::new(format!("sha256:{hex:0<64}"))
    }

    fn h(label: &str) -> CanonicalHash {
        CanonicalHash::try_from(full(label)).unwrap()
    }

    /// A prefix, as the CLI used to send (12 hex).
    /// The track `label` as what is audible.
    fn item(label: &str) -> PlayRef {
        PlayRef::Track(h(label))
    }

    fn short() -> ContentHash {
        ContentHash::new("9fb4105e0a1b")
    }

    async fn queued(server: &Server) -> Vec<ContentHash> {
        match server.handle_command(Command::QueueList).await {
            Response::Ok {
                data: Some(ResponseData::Queue(hashes)),
            } => hashes,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn assert_refused(response: Response) {
        match response {
            Response::Err { message } => {
                assert!(message.contains("not a full content hash"), "{message}");
                assert!(message.contains("9fb4105e0a1b"), "{message}");
                assert!(
                    message.contains("resolve it through the library"),
                    "{message}"
                );
            }
            other => panic!("expected Err, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn queue_next_refuses_a_short_hash_and_leaves_the_queue() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("a"));
        let response = server
            .handle_command(Command::QueueNext {
                hash: short(),
                source: SourceName::audio(),
            })
            .await;
        assert_refused(response);
        assert_eq!(queued(&server).await, vec![full("a")]);
    }

    #[tokio::test]
    async fn queue_append_refuses_a_short_hash_and_leaves_the_queue() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("a"));
        let response = server
            .handle_command(Command::QueueAppend {
                hash: short(),
                source: SourceName::audio(),
            })
            .await;
        assert_refused(response);
        assert_eq!(queued(&server).await, vec![full("a")]);
    }

    #[tokio::test]
    async fn queue_replace_refuses_a_short_hash_and_leaves_the_queue() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("a"));
        let response = server
            .handle_command(Command::QueueReplace {
                entries: vec![(short(), SourceName::audio())],
            })
            .await;
        assert_refused(response);
        assert_eq!(queued(&server).await, vec![full("a")]);
    }

    #[tokio::test]
    async fn queue_replace_is_all_or_nothing() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("a"));
        let response = server
            .handle_command(Command::QueueReplace {
                entries: vec![
                    (full("b"), SourceName::audio()),
                    (short(), SourceName::audio()),
                ],
            })
            .await;
        assert_refused(response);
        assert_eq!(queued(&server).await, vec![full("a")]);
    }

    #[tokio::test]
    async fn queue_remove_refuses_a_short_hash_and_removes_nothing() {
        let server = make_server();
        server.queue.lock().await.extend([entry("a"), entry("b")]);
        let response = server
            .handle_command(Command::QueueRemove {
                hashes: vec![full("a"), short()],
            })
            .await;
        assert_refused(response);
        assert_eq!(queued(&server).await, vec![full("a"), full("b")]);
    }

    #[tokio::test]
    async fn full_hashes_are_accepted_by_every_queue_command() {
        let server = make_server();
        let ok =
            |response: Response| assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        ok(server
            .handle_command(Command::QueueAppend {
                hash: full("b"),
                source: SourceName::audio(),
            })
            .await);
        ok(server
            .handle_command(Command::QueueNext {
                hash: full("a"),
                source: SourceName::audio(),
            })
            .await);
        assert_eq!(queued(&server).await, vec![full("a"), full("b")]);
        ok(server
            .handle_command(Command::QueueReplace {
                entries: vec![
                    (full("c"), SourceName::audio()),
                    (full("d"), SourceName::audio()),
                ],
            })
            .await);
        assert_eq!(queued(&server).await, vec![full("c"), full("d")]);
        let response = server
            .handle_command(Command::QueueRemove {
                hashes: vec![full("c")],
            })
            .await;
        assert!(matches!(
            response,
            Response::Ok {
                data: Some(ResponseData::Count(1))
            }
        ));
        assert_eq!(queued(&server).await, vec![full("d")]);
    }

    type LibraryAnswer = Result<TrackInfo, ClientError>;

    fn track_with(hash: ContentHash) -> TrackInfo {
        TrackInfo::new(hash)
    }

    /// The full hash a fake library answers for a prefix.
    fn expanded(prefix: &str) -> ContentHash {
        ContentHash::new(format!("sha256:{prefix:0<64}"))
    }

    fn canonical(prefix: &str) -> CanonicalHash {
        CanonicalHash::try_from(expanded(prefix)).unwrap()
    }

    /// A fake library that knows every prefix.
    fn knows_all(hash: &ContentHash) -> LibraryAnswer {
        Ok(track_with(expanded(hash.as_str())))
    }

    fn unreachable_library() -> ClientError {
        ClientError::from(nng::Error::TimedOut)
    }

    /// Retries on a fake clock: nothing waits, and a library that never answers
    /// is given up on after a bounded number of asks.
    fn quick_retry() -> ResolveRetry {
        ResolveRetry {
            backoff: Backoff {
                initial: vec![],
                steady: Duration::from_millis(1),
                attempt_budget: Duration::ZERO,
                deadline: Duration::from_secs(5),
            },
            clock: Box::new(retry::FakeClock::default()),
        }
    }

    fn persisted_json(hashes: &[&str]) -> Vec<u8> {
        let entries: Vec<_> = hashes
            .iter()
            .map(|hash| PersistEntry {
                hash: (*hash).to_string(),
                source: SourceName::audio().as_str().to_owned(),
            })
            .collect();
        serde_json::to_vec(&entries).unwrap()
    }

    fn restored_hashes(queue: &VecDeque<QueueEntry>) -> Vec<CanonicalHash> {
        queue.iter().map(|e| e.hash.clone()).collect()
    }

    /// Restore a queue file holding `data` with `resolve`; returns the queue
    /// and the file's path (the directory lives as long as the guard).
    fn restore_from(
        data: &[u8],
        resolve: &dyn Fn(&ContentHash) -> LibraryAnswer,
        retry: &ResolveRetry,
    ) -> (VecDeque<QueueEntry>, PathBuf, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("queue.json");
        std::fs::write(&file, data).unwrap();
        let queue = restore_queue(&file, resolve, retry);
        (queue, file, dir)
    }

    #[test]
    fn restore_queue_migrates_a_queue_written_by_0_38() {
        let fixture = include_bytes!("../tests/fixtures/queue-0.38.json");
        let (queue, file, _dir) = restore_from(fixture, &knows_all, &quick_retry());
        assert_eq!(
            restored_hashes(&queue),
            vec![
                canonical("c7ef816a7705"),
                canonical("0123456789ab"),
                canonical("fedcba987654"),
            ]
        );
        assert_eq!(std::fs::read(rejected_path(&file)).unwrap(), fixture);
    }

    #[test]
    fn restore_queue_keeps_the_order_of_a_mixed_file() {
        let data = persisted_json(&[
            expanded("a1").as_str(),
            "9fb4105e0a1b",
            expanded("b2").as_str(),
        ]);
        let (queue, _file, _dir) = restore_from(&data, &knows_all, &quick_retry());
        assert_eq!(
            restored_hashes(&queue),
            vec![canonical("a1"), canonical("9fb4105e0a1b"), canonical("b2")]
        );
    }

    #[test]
    fn restore_queue_drops_unknown_and_ambiguous_prefixes_and_keeps_the_original() {
        let resolve = |hash: &ContentHash| -> LibraryAnswer {
            match hash.as_str() {
                "aaaaaaaaaaaa" => Err(ClientError::Protocol(ProtocolError::TrackNotFound {
                    hash: hash.to_string(),
                })),
                "bbbbbbbbbbbb" => Err(ClientError::Protocol(ProtocolError::AmbiguousHash {
                    hash: hash.to_string(),
                    candidates: vec![expanded("b1").to_string(), expanded("b2").to_string()],
                })),
                _ => knows_all(hash),
            }
        };
        let data = persisted_json(&[
            "aaaaaaaaaaaa",
            expanded("d1").as_str(),
            "bbbbbbbbbbbb",
            "cccccccccccc",
        ]);
        let (queue, file, _dir) = restore_from(&data, &resolve, &quick_retry());
        assert_eq!(
            restored_hashes(&queue),
            vec![canonical("d1"), canonical("cccccccccccc")]
        );
        assert_eq!(std::fs::read(rejected_path(&file)).unwrap(), data);
    }

    /// Written as text, not through `PersistEntry`, so a change of the wire
    /// format breaks it.
    #[test]
    fn restore_queue_reads_literal_json() {
        let data = format!(
            r#"[{{"hash":"{}","source":"audio"}},{{"hash":"{}","source":"bandcamp"}}]"#,
            expanded("a1"),
            expanded("b2")
        );
        let (queue, file, _dir) = restore_from(data.as_bytes(), &knows_all, &quick_retry());
        assert_eq!(
            queue
                .iter()
                .map(|e| (e.hash.clone(), e.source.as_str().to_string()))
                .collect::<Vec<_>>(),
            vec![
                (canonical("a1"), "audio".to_string()),
                (canonical("b2"), "bandcamp".to_string()),
            ]
        );
        assert!(!rejected_path(&file).exists());
    }

    #[test]
    fn restore_queue_drops_entries_with_an_invalid_source_and_keeps_the_rest() {
        let data = format!(
            r#"[{{"hash":"{a}","source":"audio"}},
                {{"hash":"{b}","source":"Not A Source!"}},
                {{"hash":"{c}","source":""}},
                {{"hash":"{d}","source":"audio"}}]"#,
            a = expanded("a1"),
            b = expanded("b2"),
            c = expanded("c3"),
            d = expanded("d4"),
        );
        let (queue, file, _dir) = restore_from(data.as_bytes(), &knows_all, &quick_retry());
        assert_eq!(
            restored_hashes(&queue),
            vec![canonical("a1"), canonical("d4")]
        );
        // The file is not rejected as corrupt: it is still there, and its
        // original is kept because entries were dropped.
        assert!(file.exists());
        assert_eq!(
            std::fs::read(rejected_path(&file)).unwrap(),
            data.as_bytes()
        );
    }

    #[test]
    fn restore_queue_retries_while_the_library_is_unreachable() {
        let asked = std::cell::Cell::new(0);
        let resolve = |hash: &ContentHash| -> LibraryAnswer {
            asked.set(asked.get() + 1);
            if asked.get() <= 2 {
                Err(unreachable_library())
            } else {
                knows_all(hash)
            }
        };
        let data = persisted_json(&["c7ef816a7705", "0123456789ab"]);
        let (queue, _file, _dir) = restore_from(&data, &resolve, &quick_retry());
        assert_eq!(
            restored_hashes(&queue),
            vec![canonical("c7ef816a7705"), canonical("0123456789ab")]
        );
        assert_eq!(asked.get(), 4);
    }

    #[test]
    fn restore_queue_gives_up_within_the_deadline_and_keeps_canonical_entries() {
        let asked = std::cell::Cell::new(0);
        let resolve = |_: &ContentHash| -> LibraryAnswer {
            asked.set(asked.get() + 1);
            Err(unreachable_library())
        };
        let retry = ResolveRetry {
            backoff: Backoff {
                initial: vec![],
                steady: Duration::from_millis(10),
                attempt_budget: Duration::from_millis(20),
                deadline: Duration::from_millis(100),
            },
            clock: Box::new(retry::FakeClock::default()),
        };
        let data = persisted_json(&[
            expanded("a1").as_str(),
            "c7ef816a7705",
            expanded("b2").as_str(),
            "0123456789ab",
        ]);
        let (queue, file, _dir) = restore_from(&data, &resolve, &retry);
        // The first prefix is asked at 0, 10, .. 80 ms: after the last, another
        // wait and request (10 + 20 ms) would end after 100 ms. The other prefix
        // is not asked at all.
        assert_eq!(asked.get(), 9);
        assert_eq!(
            restored_hashes(&queue),
            vec![canonical("a1"), canonical("b2")]
        );
        assert_eq!(std::fs::read(rejected_path(&file)).unwrap(), data);
    }

    #[test]
    fn restore_queue_of_canonical_entries_writes_no_copy_and_asks_nothing() {
        let asked = std::cell::Cell::new(0);
        let resolve = |hash: &ContentHash| -> LibraryAnswer {
            asked.set(asked.get() + 1);
            knows_all(hash)
        };
        let data = persisted_json(&[expanded("a1").as_str(), expanded("b2").as_str()]);
        let (queue, file, _dir) = restore_from(&data, &resolve, &quick_retry());
        assert_eq!(
            restored_hashes(&queue),
            vec![canonical("a1"), canonical("b2")]
        );
        assert_eq!(asked.get(), 0);
        assert!(!rejected_path(&file).exists());
    }

    #[test]
    fn restore_queue_moves_a_corrupt_file_instead_of_deleting_it() {
        let (queue, file, _dir) = restore_from(b"not json", &knows_all, &quick_retry());
        assert!(queue.is_empty());
        assert!(!file.exists());
        assert_eq!(std::fs::read(rejected_path(&file)).unwrap(), b"not json");
    }

    #[test]
    fn restore_queue_never_overwrites_an_existing_rejected_file_for_corrupt_json() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("queue.json");
        std::fs::write(rejected_path(&file), b"the first original").unwrap();
        std::fs::write(&file, b"not json").unwrap();
        let queue = restore_queue(&file, &knows_all, &quick_retry());
        assert!(queue.is_empty());
        assert!(!file.exists());
        assert_eq!(
            std::fs::read(rejected_path(&file)).unwrap(),
            b"the first original"
        );
    }

    #[test]
    fn restore_queue_keeps_the_original_through_a_persist_and_a_second_restore() {
        let fixture = include_bytes!("../tests/fixtures/queue-0.38.json");
        let (queue, file, _dir) = restore_from(fixture, &knows_all, &quick_retry());
        persist_queue_to_file(&file, &queue);
        let again = restore_queue(&file, &knows_all, &quick_retry());
        assert_eq!(restored_hashes(&again), restored_hashes(&queue));
        assert_eq!(std::fs::read(rejected_path(&file)).unwrap(), fixture);
    }

    #[test]
    fn restore_queue_still_resolves_when_the_original_cannot_be_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("queue.json");
        let data = persisted_json(&[expanded("a1").as_str(), "c7ef816a7705"]);
        std::fs::write(&file, &data).unwrap();
        // A read-only directory makes creating the copy fail with an error
        // other than AlreadyExists.
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = |mode| {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        dir_mode(0o555);
        let asked = std::cell::Cell::new(0);
        let resolve = |hash: &ContentHash| -> LibraryAnswer {
            asked.set(asked.get() + 1);
            knows_all(hash)
        };
        let queue = restore_queue(&file, &resolve, &quick_retry());
        dir_mode(0o755);
        assert_eq!(
            restored_hashes(&queue),
            vec![canonical("a1"), canonical("c7ef816a7705")]
        );
        assert_eq!(asked.get(), 1);
        assert!(!rejected_path(&file).exists());
    }

    #[test]
    fn restore_queue_of_a_missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let queue = restore_queue(&dir.path().join("queue.json"), &knows_all, &quick_retry());
        assert!(queue.is_empty());
    }

    fn entry(s: &str) -> QueueEntry {
        QueueEntry {
            hash: h(s),
            source: SourceName::audio(),
        }
    }

    #[test]
    fn desired_preload_empty_queue_is_none() {
        let q = VecDeque::new();
        assert_eq!(
            desired_preload(&PlaybackState::Playing { hash: h("a") }, &q),
            None
        );
    }

    #[test]
    fn desired_preload_playing_and_paused_is_queue_front() {
        let q: VecDeque<_> = [entry("b"), entry("c")].into();
        assert_eq!(
            desired_preload(&PlaybackState::Playing { hash: h("a") }, &q),
            Some(h("b"))
        );
        assert_eq!(
            desired_preload(&PlaybackState::Paused { hash: h("a") }, &q),
            Some(h("b"))
        );
    }

    #[test]
    fn desired_preload_idle_is_none() {
        let q: VecDeque<_> = [entry("b")].into();
        assert_eq!(desired_preload(&PlaybackState::Idle, &q), None);
    }

    #[test]
    fn desired_preload_follows_queue_changes() {
        let state = PlaybackState::Playing { hash: h("a") };
        let mut q: VecDeque<_> = [entry("b")].into();
        assert_eq!(desired_preload(&state, &q), Some(h("b")));
        q.push_front(entry("x"));
        assert_eq!(desired_preload(&state, &q), Some(h("x")));
        q.clear();
        assert_eq!(desired_preload(&state, &q), None);
    }

    #[test]
    fn preload_action_cases() {
        // unchanged
        assert_eq!(preload_action(Some(&h("b")), Some(&h("b"))), None);
        assert_eq!(preload_action(None, None), None);
        // new / changed
        assert_eq!(
            preload_action(Some(&h("b")), None),
            Some(PreloadAction::Preload(h("b")))
        );
        assert_eq!(
            preload_action(Some(&h("c")), Some(&h("b"))),
            Some(PreloadAction::Preload(h("c")))
        );
        // queue emptied
        assert_eq!(
            preload_action(None, Some(&h("b"))),
            Some(PreloadAction::Clear)
        );
    }

    #[test]
    fn desired_preload_is_none_when_front_is_the_current_track() {
        // Gapless A -> A would be invisible to the poll (heard == current),
        // so the same track twice in a row goes through the load path.
        let q: VecDeque<_> = [entry("a"), entry("c")].into();
        assert_eq!(
            desired_preload(&PlaybackState::Playing { hash: h("a") }, &q),
            None
        );
        assert_eq!(
            desired_preload(&PlaybackState::Paused { hash: h("a") }, &q),
            None
        );
    }

    #[test]
    fn a_report_is_news_only_when_it_moves() {
        let mut last = None;
        assert_eq!(
            fold_report(&mut last, Some(OutputHealth::Starting)),
            Some(OutputHealth::Starting),
            "the first report is news"
        );
        assert_eq!(fold_report(&mut last, Some(OutputHealth::Starting)), None);
        assert_eq!(
            fold_report(&mut last, Some(OutputHealth::Stalled)),
            Some(OutputHealth::Stalled)
        );
        assert_eq!(last, Some(OutputHealth::Stalled));
    }

    #[test]
    fn an_old_source_reporting_nothing_never_clears_what_was_known() {
        let mut none: Option<bool> = None;
        assert_eq!(fold_report(&mut none, None), None);
        assert_eq!(none, None);
        let mut last = Some(true);
        assert_eq!(fold_report(&mut last, None), None);
        assert_eq!(last, Some(true));
    }

    #[test]
    fn get_output_status_is_read_only() {
        assert!(is_read_only(&Command::GetOutputStatus));
    }

    #[test]
    fn classify_poll_gapless_switch() {
        let action = classify_poll(false, Some(&h("b")), &[h("b")], &h("a"));
        assert_eq!(action, PollAction::Advanced(h("b")));
    }

    #[test]
    fn classify_poll_switch_wins_over_finished() {
        let action = classify_poll(true, Some(&h("b")), &[h("b")], &h("a"));
        assert_eq!(action, PollAction::Advanced(h("b")));
    }

    #[test]
    fn classify_poll_same_track_playing_is_nothing() {
        assert_eq!(
            classify_poll(false, Some(&h("a")), &[h("b")], &h("a")),
            PollAction::Nothing
        );
    }

    #[test]
    fn classify_poll_finished_without_switch() {
        assert_eq!(
            classify_poll(true, Some(&h("a")), &[h("b")], &h("a")),
            PollAction::Finished
        );
        assert_eq!(
            classify_poll(true, Some(&h("a")), &[], &h("a")),
            PollAction::Finished
        );
        assert_eq!(
            classify_poll(true, None, &[], &h("a")),
            PollAction::Finished
        );
    }

    #[test]
    fn classify_poll_unrelated_hash_is_not_a_switch() {
        // Neither preloaded by us nor reported by the source (e.g. stale poll
        // around a manual load).
        assert_eq!(
            classify_poll(false, Some(&h("z")), &[h("b")], &h("a")),
            PollAction::Nothing
        );
        assert_eq!(
            classify_poll(false, Some(&h("b")), &[], &h("a")),
            PollAction::Nothing
        );
    }

    #[test]
    fn classify_poll_detects_switch_to_committed_track_after_preload_was_replaced() {
        // We sent b, the source committed b, then we replaced the preload with x.
        // When b becomes audible it must still be detected.
        let mut known = Vec::new();
        remember_next(&mut known, Some(&h("b"))); // sent
        remember_next(&mut known, Some(&h("b"))); // reported by the source (committed)
        remember_next(&mut known, Some(&h("x"))); // sent after the queue edit
        assert_eq!(
            classify_poll(false, Some(&h("b")), &known, &h("a")),
            PollAction::Advanced(h("b"))
        );
    }

    #[test]
    fn classify_poll_detects_switch_to_committed_track_after_preload_was_cleared() {
        // Queue cleared after commit: nothing is sent any more, but the source
        // reported b as its next track in an earlier poll.
        let mut known = Vec::new();
        remember_next(&mut known, Some(&h("b")));
        remember_next(&mut known, None);
        assert_eq!(
            classify_poll(true, Some(&h("b")), &known, &h("a")),
            PollAction::Advanced(h("b"))
        );
    }

    #[test]
    fn remember_next_ignores_none_and_duplicates() {
        let mut known = Vec::new();
        remember_next(&mut known, None);
        remember_next(&mut known, Some(&h("b")));
        remember_next(&mut known, Some(&h("b")));
        assert_eq!(known, vec![h("b")]);
    }

    // -------------------------------------------------------------------------
    // Auto-advance scenarios through the pure functions
    // -------------------------------------------------------------------------

    #[test]
    fn scenario_queue_edited_inside_commit_window_records_heard_and_keeps_edit() {
        // Playing a; queue [b, c]; b sent and committed; user does QueueNext x.
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        let mut q: VecDeque<_> = [entry("x"), entry("b"), entry("c")].into();
        let known = vec![h("b"), h("x")];

        let action = classify_poll(false, Some(&h("b")), &known, &h("a"));
        assert_eq!(action, PollAction::Advanced(h("b")));
        let PollAction::Advanced(heard) = action else {
            unreachable!()
        };
        // b is not at the front: it is removed from where it is, the edit stays.
        let (effects, removed) = advance_and_dequeue(&mut sm, &mut q, &h("a"), heard);
        assert!(!effects.is_empty());
        assert!(removed);
        assert_eq!(sm.audible(), Some(item("b")));
        let hashes: Vec<_> = q.iter().map(|e| e.hash.clone()).collect();
        assert_eq!(hashes, vec![h("x"), h("c")]);
    }

    #[test]
    fn advance_rejected_by_state_machine_leaves_queue_untouched() {
        // A Pause landed between the poll and the advance: the guard rejects.
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        sm.pause();
        let mut q: VecDeque<_> = [entry("b"), entry("c")].into();

        let (effects, removed) = advance_and_dequeue(&mut sm, &mut q, &h("a"), h("b"));
        assert!(effects.is_empty());
        assert!(!removed);
        assert_eq!(q.len(), 2);
        assert!(matches!(sm.state(), PlaybackState::Paused { .. }));
    }

    #[test]
    fn finish_rejected_by_state_machine_leaves_queue_untouched() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        sm.pause();
        let mut q: VecDeque<_> = [entry("b")].into();

        let (effects, popped) = finish_and_dequeue(&mut sm, &mut q, &h("a"));
        assert!(effects.is_empty());
        assert!(popped.is_none());
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn finish_pops_front_when_state_machine_transitions() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        let mut q: VecDeque<_> = [entry("b"), entry("c")].into();

        let (effects, popped) = finish_and_dequeue(&mut sm, &mut q, &h("a"));
        assert!(!effects.is_empty());
        assert_eq!(popped.map(|e| e.hash), Some(h("b")));
        assert_eq!(q.len(), 1);
        assert_eq!(sm.audible(), Some(item("b")));
    }

    #[test]
    fn finish_with_empty_queue_goes_idle() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        let mut q: VecDeque<QueueEntry> = VecDeque::new();

        let (effects, popped) = finish_and_dequeue(&mut sm, &mut q, &h("a"));
        assert!(!effects.is_empty());
        assert!(popped.is_none());
        assert_eq!(sm.state(), &PlaybackState::Idle);
    }

    #[test]
    fn scenario_parked_preload_finished_falls_back_to_load_path() {
        // The source parked the preload (sample-rate change): a finishes with
        // no switch, so the queue front is popped and loaded explicitly.
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        let mut q: VecDeque<_> = [entry("b")].into();

        let action = classify_poll(true, Some(&h("a")), &[h("b")], &h("a"));
        assert_eq!(action, PollAction::Finished);
        let next = q.pop_front().map(|e| (e.hash, e.source));
        let effects = sm.track_ended(&h("a"), next);
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { hash, .. } if *hash == h("b"))));
        assert_eq!(sm.audible(), Some(item("b")));
    }

    #[test]
    fn scenario_end_of_queue_goes_idle() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        let q: VecDeque<QueueEntry> = VecDeque::new();

        assert_eq!(
            desired_preload(sm.state(), &q),
            None,
            "nothing to preload at the end of the queue"
        );
        assert_eq!(
            classify_poll(true, Some(&h("a")), &[], &h("a")),
            PollAction::Finished
        );
        sm.track_ended(&h("a"), None);
        assert_eq!(sm.state(), &PlaybackState::Idle);
    }

    #[test]
    fn scenario_same_track_twice_plays_twice() {
        let mut sm = PlaybackStateMachine::new();
        sm.play_queue(Some((h("a"), SourceName::audio()))).unwrap();
        let mut q: VecDeque<_> = [entry("a")].into();

        // No preload for a duplicate of the current track.
        assert_eq!(desired_preload(sm.state(), &q), None);
        assert_eq!(
            classify_poll(true, Some(&h("a")), &[], &h("a")),
            PollAction::Finished
        );
        let next = q.pop_front().map(|e| (e.hash, e.source));
        let effects = sm.track_ended(&h("a"), next);
        assert!(effects
            .iter()
            .any(|e| matches!(e, PlaybackEffect::LoadAndPlay { hash, .. } if *hash == h("a"))));
        assert!(q.is_empty());
    }

    // -------------------------------------------------------------------------
    // Seek and GetTransport
    // -------------------------------------------------------------------------

    fn loaded(hash: &str, state: StreamPlaybackState) -> StreamResponse {
        StreamResponse::Loaded {
            info: Some(StreamTrackInfo {
                state,
                content_hash: Some(full(hash)),
                title: None,
                artist: None,
                album: None,
                position_ms: Some(90_000),
                duration_ms: Some(240_000),
                preloaded: None,
                recording: None,
            }),
            output: None,
            muted: None,
        }
    }

    /// A source that accepts everything and reports `a` at 1:30 of 4:00.
    fn source_playing_a(command: &StreamCommand) -> StreamResponse {
        match command {
            StreamCommand::Loaded => loaded("a", StreamPlaybackState::Playing),
            _ => StreamResponse::Ok,
        }
    }

    fn seek_to(position_ms: u64) -> Command {
        Command::Seek {
            deck: media_protocol::Deck::A,
            position_ms: PositionMs::new(position_ms),
        }
    }

    fn transport_of(response: Response) -> TransportStatus {
        match response {
            Response::Ok {
                data: Some(ResponseData::Transport(status)),
            } => status,
            other => panic!("expected Transport, got {other:?}"),
        }
    }

    async fn start(server: &Server, label: &str) {
        server
            .state
            .lock()
            .await
            .play_queue(Some((h(label), SourceName::audio())))
            .unwrap();
    }

    #[tokio::test]
    async fn seek_while_playing_sends_the_position_and_stays_playing() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;

        let response = harness.server.handle_command(seek_to(90_000)).await;

        let status = transport_of(response);
        assert_eq!(
            status,
            TransportStatus::Loaded {
                transport: Transport::Playing,
                now: item("a"),
                position_ms: Some(PositionMs::new(90_000)),
                duration_ms: Some(PositionMs::new(240_000)),
                preview: None,
            }
        );
        assert_eq!(
            harness.sent(),
            vec![
                StreamCommand::Seek {
                    position_ms: PositionMs::new(90_000)
                },
                // The follow-up for the PositionUpdate and the answer.
                StreamCommand::Loaded,
            ]
        );
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
    }

    /// The source keeps a seek within the track; the answer is where the
    /// track is, not what was asked for.
    #[tokio::test]
    async fn the_answer_to_a_seek_is_where_the_source_says_the_track_is() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;

        // 99:00 into a 4:00 track; the stub source reports 1:30.
        let status = transport_of(harness.server.handle_command(seek_to(5_940_000)).await);

        assert_eq!(status.position(), Some(PositionMs::new(90_000)));
    }

    #[tokio::test]
    async fn seek_while_paused_stays_paused_and_never_plays() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.state.lock().await.pause();

        let response = harness.server.handle_command(seek_to(5_000)).await;

        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(harness
            .sent()
            .iter()
            .all(|c| !matches!(c, StreamCommand::Play)));
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Paused { hash: h("a") }
        );
    }

    #[tokio::test]
    async fn seek_while_idle_says_nothing_is_loaded_and_asks_no_one() {
        let harness = make_harness(source_playing_a);

        let response = harness.server.handle_command(seek_to(1_000)).await;

        let Response::Err { message } = response else {
            panic!("expected Err, got {response:?}");
        };
        assert_eq!(message, "nothing loaded");
        assert!(harness.sent().is_empty());
        assert_eq!(harness.server.seek_epoch.current(), 0);
    }

    /// An older source does not know `seek` and answers "invalid command".
    #[tokio::test]
    async fn seek_on_an_old_source_is_refused_and_changes_nothing() {
        let harness = make_harness(|command| match command {
            StreamCommand::Seek { .. } => StreamResponse::Error {
                message: "invalid command: unknown variant `seek`".to_string(),
            },
            other => source_playing_a(other),
        });
        start(&harness.server, "a").await;

        let response = harness.server.handle_command(seek_to(1_000)).await;

        let Response::Err { message } = response else {
            panic!("expected Err, got {response:?}");
        };
        assert!(message.contains("invalid command"), "{message}");
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
        assert_eq!(
            harness.server.seek_epoch.current(),
            0,
            "the source kept its preload, so the loop keeps its belief"
        );
    }

    fn set_output_to(device_name: &str) -> Command {
        Command::SetAudioOutput {
            device_name: device_name.to_string(),
        }
    }

    #[tokio::test]
    async fn muting_tells_the_source_answers_the_mute_and_announces_it_once() {
        let harness = make_harness(|command: &StreamCommand| match command {
            StreamCommand::SetMute { .. } => StreamResponse::Ok,
            other => source_playing_a(other),
        });
        start(&harness.server, "a").await;
        let events = harness.subscribe();

        let response = harness
            .server
            .handle_command(Command::SetMute { muted: true })
            .await;

        assert!(
            matches!(
                response,
                Response::Ok {
                    data: Some(ResponseData::Muted(Some(true)))
                }
            ),
            "{response:?}"
        );
        let msg = events.recv().expect("an event");
        let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
        assert_eq!(event, PlaybackEvent::MuteChanged { muted: true });
        let response = harness.server.handle_command(Command::GetMute).await;
        assert!(
            matches!(
                response,
                Response::Ok {
                    data: Some(ResponseData::Muted(Some(true)))
                }
            ),
            "{response:?}"
        );
        assert_eq!(
            harness.server.seek_epoch.current(),
            0,
            "muting leaves the source's preload alone"
        );
    }

    /// The race the source lock closes: a poll answered "unmuted" just before
    /// a mute must not fold that answer in after the mute. The poll's answer
    /// is held back while the mute is asked for; whichever order the two then
    /// take, the node ends muted and says so last.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_poll_answered_before_a_mute_cannot_undo_it() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;
        let (release, held) = mpsc::channel::<()>();
        let (asked, poll_asked) = mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let asked = std::sync::Mutex::new(asked);
        let muted_now = Arc::new(AtomicBool::new(false));
        let source_muted = muted_now.clone();
        let harness = make_harness(move |command: &StreamCommand| match command {
            StreamCommand::Loaded => {
                let answer = source_muted.load(Ordering::SeqCst);
                let _ = asked.lock().unwrap().send(());
                // Held until released; later polls pass (the sender is gone).
                let _ = held.lock().unwrap().recv();
                StreamResponse::Loaded {
                    info: None,
                    output: None,
                    muted: Some(answer),
                }
            }
            StreamCommand::SetMute { muted } => {
                source_muted.store(*muted, Ordering::SeqCst);
                StreamResponse::Ok
            }
            other => source_playing_a(other),
        });
        let (audio, event_pub) = (
            harness.server.audio.clone(),
            harness.server.event_pub.clone(),
        );
        let (health, mute) = (harness.server.output.clone(), harness.server.muted.clone());
        let poll = tokio::spawn(async move {
            let _ = refresh_output(&audio, &event_pub, &health, &mute).await;
        });
        tokio::task::spawn_blocking(move || poll_asked.recv())
            .await
            .unwrap()
            .expect("the poll reached the source");

        let mute = harness
            .server
            .handle_command(Command::SetMute { muted: true });
        let answer_the_poll = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            release.send(()).unwrap();
            drop(release);
        };
        let (response, ()) = tokio::join!(mute, answer_the_poll);
        poll.await.unwrap();

        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(muted_now.load(Ordering::SeqCst));
        assert_eq!(*harness.server.muted.lock().await, Some(true));
    }

    #[tokio::test]
    async fn a_refused_mute_is_an_error_and_the_mute_stays_unknown() {
        let harness = make_harness(|command: &StreamCommand| match command {
            StreamCommand::SetMute { .. } => StreamResponse::Error {
                message: "invalid command".to_string(),
            },
            other => source_playing_a(other),
        });
        start(&harness.server, "a").await;

        let response = harness
            .server
            .handle_command(Command::SetMute { muted: true })
            .await;

        assert!(matches!(response, Response::Err { .. }), "{response:?}");
        assert!(matches!(
            harness.server.handle_command(Command::GetMute).await,
            Response::Ok {
                data: Some(ResponseData::Muted(None))
            }
        ));
    }

    #[tokio::test]
    async fn a_source_refusing_an_unmute_has_its_own_words_passed_on() {
        let harness = make_harness(|command: &StreamCommand| match command {
            StreamCommand::SetMute { .. } => StreamResponse::Error {
                message: "No speaker connected".to_string(),
            },
            other => source_playing_a(other),
        });
        start(&harness.server, "a").await;

        let response = harness
            .server
            .handle_command(Command::SetMute { muted: false })
            .await;

        let Response::Err { message } = response else {
            panic!("expected a refusal, got {response:?}");
        };
        assert_eq!(message, "No speaker connected");
    }

    /// A source that accepts everything but answers `SetOutput` with `reply`.
    fn source_answering_set_output(
        reply: StreamResponse,
    ) -> impl Fn(&StreamCommand) -> StreamResponse + Send + 'static {
        move |command| match command {
            StreamCommand::SetOutput { .. } => reply.clone(),
            other => source_playing_a(other),
        }
    }

    fn output_config(device: &str) -> playback_primitives::AudioOutputConfig {
        playback_primitives::AudioOutputConfig {
            device_name: Some(device.to_string()),
            sample_rate: Some(96_000),
            channels: None,
            conversion: None,
        }
    }

    /// Switching output restarts the track in the source, which drops its
    /// preload: the poll loop must be told, as after a seek.
    #[tokio::test]
    async fn switching_output_tells_the_poll_loop_the_preload_is_gone() {
        let harness = make_harness(source_answering_set_output(StreamResponse::Output {
            config: output_config("dac"),
        }));
        start(&harness.server, "a").await;
        assert_eq!(harness.server.seek_epoch.current(), 0);

        let response = harness.server.handle_command(set_output_to("dac")).await;

        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert_eq!(harness.server.seek_epoch.current(), 1);
    }

    #[tokio::test]
    async fn a_refused_output_switch_keeps_the_poll_loops_belief() {
        let harness = make_harness(source_answering_set_output(StreamResponse::Error {
            message: "Audio device not found: dac".to_string(),
        }));
        start(&harness.server, "a").await;

        let response = harness.server.handle_command(set_output_to("dac")).await;

        assert!(matches!(response, Response::Err { .. }), "{response:?}");
        assert_eq!(harness.server.seek_epoch.current(), 0);
    }

    #[tokio::test]
    async fn a_position_update_follows_a_seek() {
        let harness = make_harness(source_playing_a);
        let events = harness.subscribe();
        start(&harness.server, "a").await;

        harness.server.handle_command(seek_to(90_000)).await;

        let msg = events.recv().expect("an event after the seek");
        let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
        assert_eq!(
            event,
            PlaybackEvent::PositionUpdate {
                hash: item("a"),
                position_ms: 90_000,
                duration_ms: 240_000,
                deck: Deck::A,
            }
        );
    }

    #[tokio::test]
    async fn get_transport_while_idle_has_no_track() {
        let harness = make_harness(source_playing_a);

        let response = harness
            .server
            .handle_command(Command::GetTransport {
                deck: media_protocol::Deck::A,
            })
            .await;

        assert_eq!(transport_of(response), TransportStatus::Idle);
        assert!(harness.sent().is_empty(), "idle needs no source");
    }

    #[tokio::test]
    async fn get_transport_reports_state_track_position_and_duration() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.state.lock().await.pause();

        let response = harness
            .server
            .handle_command(Command::GetTransport {
                deck: media_protocol::Deck::A,
            })
            .await;

        assert_eq!(
            transport_of(response),
            TransportStatus::Loaded {
                transport: Transport::Paused,
                now: item("a"),
                position_ms: Some(PositionMs::new(90_000)),
                duration_ms: Some(PositionMs::new(240_000)),
                preview: None,
            }
        );
    }

    #[test]
    fn get_transport_is_read_only_and_seek_is_not() {
        assert!(is_read_only(&Command::GetTransport {
            deck: media_protocol::Deck::A
        }));
        assert!(!is_read_only(&seek_to(0)));
    }

    // -------------------------------------------------------------------------
    // Preview hold (ADR-031)
    // -------------------------------------------------------------------------

    fn preview_command(label: &str) -> Command {
        Command::Preview {
            deck: media_protocol::Deck::A,
            hash: full(label),
            from_ms: None,
            click: None,
        }
    }

    fn end_preview_command() -> Command {
        Command::EndPreview {
            deck: media_protocol::Deck::A,
        }
    }

    fn get_transport_command() -> Command {
        Command::GetTransport {
            deck: media_protocol::Deck::A,
        }
    }

    fn load_of(label: &str) -> StreamCommand {
        StreamCommand::Load {
            content_hash: full(label),
            click: None,
        }
    }

    fn assert_ok(response: Response) {
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
    }

    fn held_a_at_1_30(transport: Transport) -> crate::playback_state::BackTo {
        crate::playback_state::BackTo::Track {
            hash: h("a"),
            at: PositionMs::new(90_000),
            transport,
        }
    }

    /// `a` plays at 1:30 and `b` is previewed over it.
    async fn previewing_b_over_a(harness: &Harness) {
        start(&harness.server, "a").await;
        assert_ok(harness.server.handle_command(preview_command("b")).await);
    }

    #[tokio::test]
    async fn a_preview_holds_where_the_source_says_the_audible_track_is() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;

        assert_ok(harness.server.handle_command(preview_command("b")).await);

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Previewing {
                item: item("b"),
                transport: Transport::Playing,
                back_to: held_a_at_1_30(Transport::Playing),
            }
        );
        assert_eq!(
            harness.sent(),
            vec![
                StreamCommand::Loaded,
                load_of("b"),
                StreamCommand::Seek {
                    position_ms: PositionMs::START
                },
                StreamCommand::Play
            ]
        );
    }

    #[tokio::test]
    async fn a_preview_from_idle_asks_no_one_and_holds_nothing() {
        let harness = make_harness(source_playing_a);

        assert_ok(harness.server.handle_command(preview_command("b")).await);

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Previewing {
                item: item("b"),
                transport: Transport::Playing,
                back_to: crate::playback_state::BackTo::Nothing,
            }
        );
        assert_eq!(
            harness.sent(),
            vec![
                load_of("b"),
                StreamCommand::Seek {
                    position_ms: PositionMs::START
                },
                StreamCommand::Play
            ]
        );
    }

    #[tokio::test]
    async fn a_preview_from_a_position_loads_and_seeks_before_it_plays() {
        let harness = make_harness(source_playing_a);

        assert_ok(
            harness
                .server
                .handle_command(Command::Preview {
                    deck: media_protocol::Deck::A,
                    hash: full("b"),
                    from_ms: Some(PositionMs::new(30_000)),
                    click: None,
                })
                .await,
        );

        assert_eq!(
            harness.sent(),
            vec![
                load_of("b"),
                StreamCommand::Seek {
                    position_ms: PositionMs::new(30_000)
                },
                StreamCommand::Play
            ]
        );
    }

    #[tokio::test]
    async fn a_preview_with_a_click_hands_the_click_to_the_source_on_the_load() {
        let harness = make_harness(source_playing_a);
        let click = Click::try_new(250, 12_800, 4).unwrap();

        assert_ok(
            harness
                .server
                .handle_command(Command::Preview {
                    deck: media_protocol::Deck::A,
                    hash: full("b"),
                    from_ms: Some(PositionMs::new(30_000)),
                    click: Some(click),
                })
                .await,
        );

        assert_eq!(
            harness.sent(),
            vec![
                StreamCommand::Load {
                    content_hash: full("b"),
                    click: Some(click),
                },
                StreamCommand::Seek {
                    position_ms: PositionMs::new(30_000)
                },
                StreamCommand::Play
            ]
        );
    }

    #[tokio::test]
    async fn a_preview_refuses_a_prefix_and_changes_nothing() {
        let harness = make_harness(source_playing_a);

        let response = harness
            .server
            .handle_command(Command::Preview {
                deck: media_protocol::Deck::A,
                hash: short(),
                from_ms: None,
                click: None,
            })
            .await;

        assert_refused(response);
        assert!(harness.sent().is_empty());
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Idle
        );
    }

    /// A preview over a playing `a` whose source answers `Loaded` with `reply`
    /// is refused, and nothing is loaded or changed.
    async fn assert_preview_refused_when_source_says(reply: StreamResponse) {
        let harness = make_harness(move |command| match command {
            StreamCommand::Loaded => reply.clone(),
            _ => StreamResponse::Ok,
        });
        start(&harness.server, "a").await;

        let response = harness.server.handle_command(preview_command("b")).await;

        let Response::Err { message } = response else {
            panic!("expected a refusal, got {response:?}");
        };
        assert_eq!(
            message,
            "Cannot preview: the source does not say where the playing track is"
        );
        assert_eq!(harness.sent(), vec![StreamCommand::Loaded]);
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
        assert_eq!(harness.server.seek_epoch.current(), 0);
    }

    #[tokio::test]
    async fn a_preview_is_refused_when_the_source_does_not_say_the_position() {
        assert_preview_refused_when_source_says(StreamResponse::Loaded {
            info: Some(StreamTrackInfo {
                state: StreamPlaybackState::Playing,
                content_hash: Some(full("a")),
                title: None,
                artist: None,
                album: None,
                position_ms: None,
                duration_ms: None,
                preloaded: None,
                recording: None,
            }),
            output: None,
            muted: None,
        })
        .await;
    }

    #[tokio::test]
    async fn a_preview_is_refused_when_the_source_cannot_be_asked() {
        assert_preview_refused_when_source_says(StreamResponse::Error {
            message: "busy".to_string(),
        })
        .await;
    }

    /// A gapless switch landed: the source says `x`, playback still has `a`.
    #[tokio::test]
    async fn a_preview_is_refused_when_the_source_speaks_of_another_track() {
        assert_preview_refused_when_source_says(loaded("x", StreamPlaybackState::Playing)).await;
    }

    #[tokio::test]
    async fn play_queue_while_previewing_is_refused_even_with_an_empty_queue() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;

        let response = harness.server.handle_command(Command::PlayQueue).await;

        let Response::Err { message } = response else {
            panic!("expected a refusal, got {response:?}");
        };
        assert_eq!(message, "Previewing: go back first");
    }

    #[tokio::test]
    async fn play_queue_with_an_empty_queue_says_so() {
        let harness = make_harness(source_playing_a);

        let response = harness.server.handle_command(Command::PlayQueue).await;

        let Response::Err { message } = response else {
            panic!("expected an error, got {response:?}");
        };
        assert_eq!(message, "Queue is empty");
    }

    #[tokio::test]
    async fn play_queue_on_a_paused_track_resumes_it_and_keeps_the_queue() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.state.lock().await.pause();
        harness.server.queue.lock().await.push_back(entry("c"));

        assert_ok(harness.server.handle_command(Command::PlayQueue).await);

        assert_eq!(queued(&harness.server).await, vec![full("c")]);
        assert_eq!(harness.sent(), vec![StreamCommand::Play]);
    }

    #[tokio::test]
    async fn play_resumes_a_paused_preview() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;
        harness.server.state.lock().await.pause();
        let before = harness.sent().len();

        assert_ok(
            harness
                .server
                .handle_command(Command::Play {
                    deck: media_protocol::Deck::A,
                })
                .await,
        );

        assert_eq!(harness.sent()[before..], [StreamCommand::Play]);
    }

    #[tokio::test]
    async fn end_preview_says_which_track_is_audible_afterwards() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;

        let response = harness.server.handle_command(end_preview_command()).await;

        assert!(matches!(
            response,
            Response::Ok { data: Some(ResponseData::NowPlaying(Some(now))) } if now == item("a")
        ));
    }

    #[tokio::test]
    async fn back_to_nothing_says_nothing_is_audible() {
        let harness = make_harness(source_playing_a);
        assert_ok(harness.server.handle_command(preview_command("b")).await);

        let response = harness.server.handle_command(end_preview_command()).await;

        assert!(matches!(
            response,
            Response::Ok {
                data: Some(ResponseData::NowPlaying(None))
            }
        ));
    }

    #[tokio::test]
    async fn back_loads_the_held_track_seeks_to_where_it_was_and_plays() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;
        let before = harness.sent().len();

        assert_ok(harness.server.handle_command(end_preview_command()).await);

        assert_eq!(
            harness.sent()[before..],
            [
                load_of("a"),
                StreamCommand::Seek {
                    position_ms: PositionMs::new(90_000)
                },
                StreamCommand::Play
            ]
        );
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
    }

    #[tokio::test]
    async fn back_to_a_paused_track_does_not_play() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.state.lock().await.pause();
        assert_ok(harness.server.handle_command(preview_command("b")).await);
        let before = harness.sent().len();

        assert_ok(harness.server.handle_command(end_preview_command()).await);

        assert_eq!(
            harness.sent()[before..],
            [
                load_of("a"),
                StreamCommand::Seek {
                    position_ms: PositionMs::new(90_000)
                }
            ]
        );
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Paused { hash: h("a") }
        );
    }

    #[tokio::test]
    async fn end_preview_with_no_preview_is_ok_and_asks_no_one() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;

        assert_ok(harness.server.handle_command(end_preview_command()).await);

        assert!(harness.sent().is_empty());
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
    }

    #[tokio::test]
    async fn skip_and_play_queue_are_refused_while_previewing_and_the_queue_is_kept() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;
        harness.server.queue.lock().await.push_back(entry("c"));
        let before = harness.sent().len();

        for command in [Command::Skip, Command::PlayQueue] {
            let Response::Err { message } = harness.server.handle_command(command).await else {
                panic!("expected a refusal");
            };
            assert_eq!(message, "Previewing: go back first");
        }

        assert_eq!(queued(&harness.server).await, vec![full("c")]);
        assert_eq!(harness.sent().len(), before, "the source is not touched");
        assert!(matches!(
            harness.server.state.lock().await.state(),
            PlaybackState::Previewing { item: i, .. } if *i == item("b")
        ));
    }

    #[tokio::test]
    async fn queue_edits_are_allowed_while_previewing() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;

        assert_ok(
            harness
                .server
                .handle_command(Command::QueueAppend {
                    hash: full("c"),
                    source: SourceName::audio(),
                })
                .await,
        );

        assert_eq!(queued(&harness.server).await, vec![full("c")]);
    }

    // -------------------------------------------------------------------------
    // QueueNow: play now, whatever is going on
    // -------------------------------------------------------------------------

    fn queue_now(labels: &[&str]) -> Command {
        queue_now_with(UpNext::Keep, labels)
    }

    fn queue_now_with(up_next: UpNext, labels: &[&str]) -> Command {
        Command::QueueNow {
            deck: media_protocol::Deck::A,
            entries: labels
                .iter()
                .map(|l| (full(l), SourceName::audio()))
                .collect(),
            up_next,
        }
    }

    /// Every event the subscriber gets until it has been quiet for a moment.
    fn drain_events(events: &nng::Socket) -> Vec<PlaybackEvent> {
        use nng::options::{Options, RecvTimeout};
        events
            .set_opt::<RecvTimeout>(Some(Duration::from_millis(200)))
            .unwrap();
        std::iter::from_fn(|| events.recv().ok())
            .map(|msg| {
                event_protocol::from_topic_message(msg.as_slice())
                    .unwrap()
                    .1
            })
            .collect()
    }

    #[tokio::test]
    async fn queue_now_replacing_makes_up_next_the_rest_of_the_set() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness
            .server
            .queue
            .lock()
            .await
            .extend([entry("z"), entry("w")]);
        let events = harness.subscribe();

        assert_ok(
            harness
                .server
                .handle_command(queue_now_with(UpNext::Replace, &["x", "y", "v"]))
                .await,
        );

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("x") }
        );
        assert_eq!(queued(&harness.server).await, vec![full("y"), full("v")]);
        assert!(harness.sent().contains(&load_of("x")));
        let file = std::fs::read_to_string(&harness.server.queue_file).unwrap();
        assert_eq!(file.matches("\"hash\"").count(), 2, "{file}");
        let events = drain_events(&events);
        let count = |f: fn(&PlaybackEvent) -> bool| events.iter().filter(|e| f(e)).count();
        assert_eq!(
            count(|e| matches!(e, PlaybackEvent::QueueChanged { .. })),
            1,
            "{events:?}"
        );
        assert_eq!(
            count(|e| matches!(e, PlaybackEvent::SessionEnded { .. })),
            1,
            "{events:?}"
        );
        assert_eq!(
            count(|e| matches!(e, PlaybackEvent::SessionStarted { .. })),
            1,
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn queue_now_replacing_with_one_track_empties_up_next() {
        let harness = make_harness(source_playing_a);
        harness.server.queue.lock().await.push_back(entry("z"));

        assert_ok(
            harness
                .server
                .handle_command(queue_now_with(UpNext::Replace, &["x"]))
                .await,
        );

        assert_eq!(queued(&harness.server).await, Vec::<ContentHash>::new());
    }

    #[tokio::test]
    async fn queue_now_replacing_over_a_preview_plays_the_set_without_going_back() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;
        harness.server.queue.lock().await.push_back(entry("z"));

        assert_ok(
            harness
                .server
                .handle_command(queue_now_with(UpNext::Replace, &["x", "y"]))
                .await,
        );

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("x") }
        );
        assert_eq!(queued(&harness.server).await, vec![full("y")]);
        assert!(!harness.sent().contains(&load_of("a")));
    }

    #[tokio::test]
    async fn queue_now_replacing_refuses_a_prefix_and_keeps_up_next() {
        let harness = make_harness(source_playing_a);
        harness.server.queue.lock().await.push_back(entry("z"));

        let response = harness
            .server
            .handle_command(Command::QueueNow {
                deck: media_protocol::Deck::A,
                entries: vec![(short(), SourceName::audio())],
                up_next: UpNext::Replace,
            })
            .await;

        assert_refused(response);
        assert_eq!(queued(&harness.server).await, vec![full("z")]);
    }

    #[tokio::test]
    async fn queue_now_from_an_old_client_keeps_up_next() {
        let harness = make_harness(source_playing_a);
        harness.server.queue.lock().await.push_back(entry("z"));
        // What an old client sends: the same command without the field.
        let mut wire = serde_json::to_value(queue_now_with(UpNext::Replace, &["x", "y"])).unwrap();
        wire["queue_now"]
            .as_object_mut()
            .unwrap()
            .remove("up_next")
            .expect("the field is on the wire");
        let command: Command = serde_json::from_value(wire).unwrap();

        assert_ok(harness.server.handle_command(command).await);

        assert_eq!(queued(&harness.server).await, vec![full("y"), full("z")]);
    }

    #[tokio::test]
    async fn queue_now_while_playing_cuts_to_the_set_and_keeps_up_next() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("z"));

        assert_ok(harness.server.handle_command(queue_now(&["x", "y"])).await);

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("x") }
        );
        assert_eq!(queued(&harness.server).await, vec![full("y"), full("z")]);
        assert!(harness.sent().contains(&load_of("x")));
    }

    #[tokio::test]
    async fn queue_now_while_paused_plays_the_set() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.state.lock().await.pause();
        harness.server.queue.lock().await.push_back(entry("z"));

        assert_ok(harness.server.handle_command(queue_now(&["x"])).await);

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("x") }
        );
        assert_eq!(queued(&harness.server).await, vec![full("z")]);
    }

    #[tokio::test]
    async fn queue_now_while_idle_plays_the_set() {
        let harness = make_harness(source_playing_a);
        harness.server.queue.lock().await.push_back(entry("z"));

        assert_ok(harness.server.handle_command(queue_now(&["x", "y"])).await);

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("x") }
        );
        assert_eq!(queued(&harness.server).await, vec![full("y"), full("z")]);
        assert!(harness.sent().contains(&load_of("x")));
    }

    #[tokio::test]
    async fn queue_now_while_previewing_ends_the_preview_and_plays_the_set() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;
        harness.server.queue.lock().await.push_back(entry("z"));

        assert_ok(harness.server.handle_command(queue_now(&["x"])).await);

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("x") }
        );
        assert_eq!(queued(&harness.server).await, vec![full("z")]);
        assert!(harness.sent().contains(&load_of("x")));
        // The held track is never loaded: the preview does not go back first.
        assert!(
            !harness.sent().contains(&load_of("a")),
            "{:?}",
            harness.sent()
        );
    }

    #[tokio::test]
    async fn queue_now_with_nothing_to_play_changes_nothing() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;
        harness.server.queue.lock().await.push_back(entry("z"));
        let before = harness.sent().len();

        let response = harness.server.handle_command(queue_now(&[])).await;

        assert!(matches!(response, Response::Err { .. }), "{response:?}");
        assert_eq!(harness.sent().len(), before, "the source is not touched");
        assert_eq!(queued(&harness.server).await, vec![full("z")]);
        assert!(matches!(
            harness.server.state.lock().await.state(),
            PlaybackState::Previewing { item: i, .. } if *i == item("b")
        ));
    }

    #[tokio::test]
    async fn queue_now_refuses_a_prefix_and_changes_nothing() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("z"));

        let response = harness
            .server
            .handle_command(Command::QueueNow {
                deck: media_protocol::Deck::A,
                entries: vec![
                    (full("x"), SourceName::audio()),
                    (short(), SourceName::audio()),
                ],
                up_next: UpNext::Keep,
            })
            .await;

        assert_refused(response);
        assert_eq!(queued(&harness.server).await, vec![full("z")]);
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
    }

    // -------------------------------------------------------------------------
    // QueueInsert: a block into Up next, all or nothing
    // -------------------------------------------------------------------------

    fn queue_insert(at: media_protocol::QueuePlace, labels: &[&str]) -> Command {
        Command::QueueInsert {
            at,
            entries: labels
                .iter()
                .map(|l| (full(l), SourceName::audio()))
                .collect(),
        }
    }

    const NEXT: media_protocol::QueuePlace = media_protocol::QueuePlace::Next {
        deck: media_protocol::Deck::A,
    };

    #[tokio::test]
    async fn queue_insert_with_nothing_to_queue_is_refused_and_changes_nothing() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("z"));

        for at in [NEXT, media_protocol::QueuePlace::Last] {
            let response = server.handle_command(queue_insert(at, &[])).await;
            assert!(matches!(response, Response::Err { .. }), "{response:?}");
            assert_eq!(queued(&server).await, vec![full("z")]);
        }
    }

    #[tokio::test]
    async fn the_legacy_commands_are_one_entry_inserts() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("z"));
        assert_ok(
            server
                .handle_command(Command::QueueNext {
                    hash: full("x"),
                    source: SourceName::audio(),
                })
                .await,
        );
        assert_ok(
            server
                .handle_command(Command::QueueAppend {
                    hash: full("y"),
                    source: SourceName::audio(),
                })
                .await,
        );
        assert_eq!(queued(&server).await, vec![full("x"), full("z"), full("y")]);
    }

    #[tokio::test]
    async fn queue_insert_next_puts_the_block_in_front_in_order() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("z"));

        assert_ok(server.handle_command(queue_insert(NEXT, &["x", "y"])).await);

        assert_eq!(queued(&server).await, vec![full("x"), full("y"), full("z")]);
    }

    #[tokio::test]
    async fn queue_insert_last_puts_the_block_after_in_order() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("z"));

        assert_ok(
            server
                .handle_command(queue_insert(media_protocol::QueuePlace::Last, &["x", "y"]))
                .await,
        );

        assert_eq!(queued(&server).await, vec![full("z"), full("x"), full("y")]);
    }

    #[tokio::test]
    async fn queue_insert_with_a_refused_entry_changes_nothing() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("z"));

        for at in [NEXT, media_protocol::QueuePlace::Last] {
            let response = server
                .handle_command(Command::QueueInsert {
                    at,
                    entries: vec![
                        (full("x"), SourceName::audio()),
                        (short(), SourceName::audio()),
                    ],
                })
                .await;
            assert_refused(response);
            assert_eq!(queued(&server).await, vec![full("z")]);
        }
    }

    #[tokio::test]
    async fn two_concurrent_inserts_each_land_as_a_contiguous_block() {
        let server = make_server();
        server.queue.lock().await.push_back(entry("z"));

        let (a, b) = tokio::join!(
            server.handle_command(queue_insert(
                media_protocol::QueuePlace::Last,
                &["a1", "a2", "a3"]
            )),
            server.handle_command(queue_insert(
                media_protocol::QueuePlace::Last,
                &["b1", "b2", "b3"]
            )),
        );
        assert_ok(a);
        assert_ok(b);

        let queue = queued(&server).await;
        let a_block = [full("a1"), full("a2"), full("a3")];
        let b_block = [full("b1"), full("b2"), full("b3")];
        let expected_ab: Vec<_> = [full("z")]
            .into_iter()
            .chain(a_block.clone())
            .chain(b_block.clone())
            .collect();
        let expected_ba: Vec<_> = [full("z")]
            .into_iter()
            .chain(b_block)
            .chain(a_block)
            .collect();
        assert!(queue == expected_ab || queue == expected_ba, "{queue:?}");
    }

    #[tokio::test]
    async fn queue_insert_persists_and_announces_once() {
        let harness = make_harness(source_playing_a);
        let events = harness.subscribe();
        {
            use nng::options::{Options, RecvTimeout};
            events
                .set_opt::<RecvTimeout>(Some(Duration::from_millis(200)))
                .unwrap();
        }

        assert_ok(
            harness
                .server
                .handle_command(queue_insert(
                    media_protocol::QueuePlace::Last,
                    &["x", "y", "z"],
                ))
                .await,
        );

        let msg = events.recv().expect("one queue event");
        let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
        assert_eq!(event, PlaybackEvent::QueueChanged { length: 3 });
        assert!(events.recv().is_err(), "the queue is announced once");
        let file = std::fs::read_to_string(&harness.server.queue_file).unwrap();
        assert_eq!(file.matches("\"hash\"").count(), 3, "{file}");
    }

    #[tokio::test]
    async fn stop_while_previewing_ends_everything() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;

        let response = harness
            .server
            .handle_command(Command::Stop {
                deck: media_protocol::Deck::A,
            })
            .await;

        assert_ok(response);
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Idle
        );
        assert_eq!(harness.sent().last(), Some(&StreamCommand::Stop));
    }

    #[tokio::test]
    async fn pause_resume_and_seek_act_on_the_preview() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;
        let before = harness.sent().len();

        assert_ok(
            harness
                .server
                .handle_command(Command::Pause {
                    deck: media_protocol::Deck::A,
                })
                .await,
        );
        let seeked = transport_of(harness.server.handle_command(seek_to(5_000)).await);
        assert_ok(
            harness
                .server
                .handle_command(Command::Resume {
                    deck: media_protocol::Deck::A,
                })
                .await,
        );

        let sent = harness.sent();
        assert_eq!(sent[before], StreamCommand::Pause);
        assert_eq!(
            sent[before + 1],
            StreamCommand::Seek {
                position_ms: PositionMs::new(5_000)
            }
        );
        assert_eq!(sent.last(), Some(&StreamCommand::Play));
        // The seek answers about the preview, not the held track.
        assert!(matches!(
            seeked,
            TransportStatus::Loaded { transport: Transport::Paused, now, .. } if now == item("b")
        ));
        assert!(matches!(
            harness.server.state.lock().await.state(),
            PlaybackState::Previewing { transport: Transport::Playing, back_to, .. }
                if *back_to == held_a_at_1_30(Transport::Playing)
        ));
    }

    #[tokio::test]
    async fn get_transport_shows_the_preview_and_where_it_goes_back_to() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;

        let status = transport_of(harness.server.handle_command(get_transport_command()).await);

        assert_eq!(
            status,
            TransportStatus::Loaded {
                transport: Transport::Playing,
                now: item("b"),
                position_ms: Some(PositionMs::new(90_000)),
                duration_ms: Some(PositionMs::new(240_000)),
                preview: Some(media_protocol::PreviewStatus {
                    back_to: Some(Held {
                        hash: full("a"),
                        at: PositionMs::new(90_000),
                        transport: Transport::Playing,
                    }),
                }),
            }
        );
    }

    #[tokio::test]
    async fn get_transport_of_a_preview_over_nothing_goes_back_to_nothing() {
        let harness = make_harness(source_playing_a);
        assert_ok(harness.server.handle_command(preview_command("b")).await);

        let status = transport_of(harness.server.handle_command(get_transport_command()).await);

        assert!(matches!(
            status,
            TransportStatus::Loaded {
                preview: Some(media_protocol::PreviewStatus { back_to: None }),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn now_playing_names_the_preview_while_it_runs() {
        let harness = make_harness(source_playing_a);
        previewing_b_over_a(&harness).await;

        let response = harness.server.handle_command(Command::NowPlaying).await;

        assert!(matches!(
            response,
            Response::Ok { data: Some(ResponseData::NowPlaying(Some(now))) } if now == item("b")
        ));
    }

    /// The source dropped its preload when it loaded the preview, and the
    /// poll loop must neither send one nor believe it still has one.
    #[tokio::test]
    async fn no_preload_while_previewing_and_it_comes_back_after_the_pop() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("c"));
        let task = harness.server.poll_task();
        let mut poll = PollState::default();
        poll_once(&task, &mut poll).await;
        assert_eq!(harness.sent_preloads(), vec![full("c")]);

        assert_ok(harness.server.handle_command(preview_command("b")).await);
        for _ in 0..3 {
            poll_once(&task, &mut poll).await;
        }
        assert_eq!(
            harness.sent_preloads(),
            vec![full("c")],
            "nothing is preloaded while previewing"
        );

        assert_ok(harness.server.handle_command(end_preview_command()).await);
        poll_once(&task, &mut poll).await;
        assert_eq!(harness.sent_preloads(), vec![full("c"), full("c")]);
    }

    #[tokio::test]
    async fn position_updates_name_the_preview_while_it_plays() {
        let harness = make_harness(source_playing_a);
        let events = harness.subscribe();
        previewing_b_over_a(&harness).await;
        let task = harness.server.poll_task();
        let mut poll = PollState::default();

        for _ in 0..5 {
            poll_once(&task, &mut poll).await;
        }

        let mut seen = Vec::new();
        while let Ok(msg) = events.recv() {
            let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
            if let PlaybackEvent::PositionUpdate { hash, .. } = event {
                assert_eq!(hash, item("b"));
                return;
            }
            seen.push(event);
        }
        panic!("no PositionUpdate, saw {seen:?}");
    }

    /// A source that reports `a` playing until it is told to load anything,
    /// and from then on `b` as finished, whatever it loaded: a preview of `b`
    /// that ended, and a source that is late to report what is audible.
    fn source_whose_preview_b_finishes(
    ) -> impl Fn(&StreamCommand) -> StreamResponse + Send + 'static {
        let loaded_any = std::sync::atomic::AtomicBool::new(false);
        move |command| match command {
            StreamCommand::Load { .. } => {
                loaded_any.store(true, Ordering::SeqCst);
                StreamResponse::Ok
            }
            StreamCommand::Loaded if loaded_any.load(Ordering::SeqCst) => {
                loaded("b", StreamPlaybackState::Finished)
            }
            other => source_playing_a(other),
        }
    }

    /// A late `Finished` for the preview, after Back, is not the end of the
    /// restored track.
    #[tokio::test]
    async fn a_late_finished_for_the_old_preview_does_not_end_the_restored_track() {
        let harness = make_harness(source_whose_preview_b_finishes());
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("c"));
        assert_ok(harness.server.handle_command(preview_command("b")).await);
        let task = harness.server.poll_task();
        let mut poll = PollState::default();
        poll_once(&task, &mut poll).await;
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
        let before = harness.sent().len();

        // The source still says `b` finished.
        poll_once(&task, &mut poll).await;

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
        assert_eq!(queued(&harness.server).await, vec![full("c")]);
        assert!(
            harness.sent()[before..]
                .iter()
                .all(|c| !matches!(c, StreamCommand::Load { .. })),
            "nothing is loaded over the restored track"
        );
    }

    /// The preview played to its end: the poll loop sends playback back by
    /// itself, and the queue is not advanced.
    #[tokio::test]
    async fn a_preview_that_finishes_goes_back_and_does_not_pop_the_queue() {
        let harness = make_harness(source_whose_preview_b_finishes());
        let events = harness.subscribe();
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("c"));
        assert_ok(harness.server.handle_command(preview_command("b")).await);
        let before = harness.sent().len();
        let task = harness.server.poll_task();
        let mut poll = PollState::default();

        poll_once(&task, &mut poll).await;

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
        assert_eq!(
            harness.sent()[before..]
                .iter()
                .filter(|c| !matches!(c, StreamCommand::Loaded))
                .cloned()
                .collect::<Vec<_>>(),
            vec![
                load_of("a"),
                StreamCommand::Seek {
                    position_ms: PositionMs::new(90_000)
                },
                StreamCommand::Play
            ]
        );
        assert_eq!(queued(&harness.server).await, vec![full("c")]);
        let mut seen = Vec::new();
        while let Ok(msg) = events.recv() {
            let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
            if let PlaybackEvent::PreviewEnded { hash, resumed, .. } = event {
                assert_eq!((hash, resumed), (item("b"), Some(full("a"))));
                return;
            }
            seen.push(event);
        }
        panic!("no PreviewEnded, saw {seen:?}");
    }

    // -------------------------------------------------------------------------
    // The trap: a seek drops the source's preload
    // -------------------------------------------------------------------------

    #[tokio::test]
    async fn the_preload_is_sent_once_while_nothing_changes() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("b"));
        let task = harness.server.poll_task();
        let mut poll = PollState::default();

        for _ in 0..3 {
            poll_once(&task, &mut poll).await;
        }

        assert_eq!(harness.sent_preloads(), vec![full("b")]);
    }

    /// Regression: the engine drops the preload on seek, so the loop must send
    /// it again even though the track (and the queue front) did not change.
    #[tokio::test]
    async fn the_preload_is_resent_after_a_seek() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("b"));
        let task = harness.server.poll_task();
        let mut poll = PollState::default();
        poll_once(&task, &mut poll).await;
        poll_once(&task, &mut poll).await;
        assert_eq!(harness.sent_preloads(), vec![full("b")]);

        harness.server.handle_command(seek_to(90_000)).await;
        poll_once(&task, &mut poll).await;

        assert_eq!(harness.sent_preloads(), vec![full("b"), full("b")]);
        poll_once(&task, &mut poll).await;
        assert_eq!(harness.sent_preloads().len(), 2, "and only once per seek");
    }

    /// A seek means the source dropped its preload, so it is sent again. What
    /// the source may still switch to stays known: clearing it would let a
    /// switch the source already committed to look like an unknown track.
    #[test]
    fn a_seek_makes_the_book_send_the_preload_again_but_keeps_what_is_known() {
        let mut book = PreloadBook::default();
        book.observe(&item("a"), 0);
        book.last_sent = Some(h("b"));
        book.known.push(h("b"));

        book.observe(&item("a"), 0);
        assert_eq!(book.last_sent, Some(h("b")));

        book.observe(&item("a"), 1);
        assert_eq!(book.last_sent, None);
        assert_eq!(book.known, vec![h("b")]);
    }

    #[test]
    fn a_new_track_makes_the_book_forget_everything() {
        let mut book = PreloadBook::default();
        book.observe(&item("a"), 0);
        book.last_sent = Some(h("b"));
        book.known.push(h("b"));

        book.observe(&item("b"), 0);
        assert_eq!(book.last_sent, None);
        assert!(book.known.is_empty());
    }

    #[test]
    fn transport_status_of_a_playing_track_without_source_info_has_no_position() {
        let status = transport_status(&PlaybackState::Playing { hash: h("a") }, None);
        assert_eq!(
            status,
            TransportStatus::Loaded {
                transport: Transport::Playing,
                now: item("a"),
                position_ms: None,
                duration_ms: None,
                preview: None,
            }
        );
    }

    #[test]
    fn transport_status_while_idle_is_idle_whatever_the_source_says() {
        let StreamResponse::Loaded { info, .. } = loaded("a", StreamPlaybackState::Playing) else {
            unreachable!()
        };
        assert_eq!(
            transport_status(&PlaybackState::Idle, info.as_ref()),
            TransportStatus::Idle
        );
    }

    #[test]
    fn remove_first_removes_first_occurrence_only() {
        let mut q: VecDeque<_> = [entry("b"), entry("c"), entry("b")].into();
        assert!(remove_first(&mut q, &h("c")));
        assert_eq!(q.len(), 2);
        assert!(remove_first(&mut q, &h("b")));
        assert_eq!(q.len(), 1);
        assert_eq!(q.front().unwrap().hash, h("b"));
        assert!(!remove_first(&mut q, &h("z")));
        let mut empty = VecDeque::new();
        assert!(!remove_first(&mut empty, &h("b")));
    }

    /// Verify state machine transitions work for stop/resume without involving audio.
    #[tokio::test]
    async fn stop_from_idle_is_noop_at_server_level() {
        let server = make_server();
        // State starts Idle; stop from Idle should produce no effects and remain Idle.
        let effects = server.state.lock().await.stop();
        assert!(
            effects.is_empty(),
            "Stop from Idle should produce no effects"
        );
        assert!(
            matches!(server.state.lock().await.state(), PlaybackState::Idle),
            "Expected Idle after Stop from Idle"
        );
    }

    #[tokio::test]
    async fn invalid_message_gets_error_response_and_server_continues() {
        let server = make_server();
        let response = server.handle_message(b"not json at all").await;
        assert!(matches!(response, Response::Err { .. }));
        let response = server.handle_message(br#"{"cmd":"bogus"}"#).await;
        assert!(matches!(response, Response::Err { .. }));
        let valid = serde_json::to_vec(&Command::QueueList).unwrap();
        let response = server.handle_message(&valid).await;
        assert!(matches!(response, Response::Ok { .. }));
    }

    // -------------------------------------------------------------------------
    // A recording as a held listen (ADR-065)
    // -------------------------------------------------------------------------

    fn rec_id() -> media_protocol::RecordingId {
        "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
    }

    fn preview_recording_command() -> Command {
        Command::PreviewRecording {
            deck: media_protocol::Deck::A,
            recording: rec_id(),
        }
    }

    /// What a source says of the recording: audible at 1:01 of an hour.
    fn loaded_recording(state: StreamPlaybackState) -> StreamResponse {
        StreamResponse::Loaded {
            info: Some(StreamTrackInfo {
                state,
                content_hash: None,
                title: None,
                artist: None,
                album: None,
                position_ms: Some(61_000),
                duration_ms: Some(3_600_000),
                preloaded: None,
                recording: Some(rec_id()),
            }),
            output: None,
            muted: None,
        }
    }

    /// A source that reports `a` playing until it loads the recording, and
    /// from then on the recording in `state` (until a track is loaded).
    fn source_playing_the_recording(
        state: StreamPlaybackState,
    ) -> impl Fn(&StreamCommand) -> StreamResponse + Send + 'static {
        let loaded_it = std::sync::atomic::AtomicBool::new(false);
        move |command| match command {
            StreamCommand::LoadRecording { .. } => {
                loaded_it.store(true, Ordering::SeqCst);
                StreamResponse::Ok
            }
            StreamCommand::Load { .. } => {
                loaded_it.store(false, Ordering::SeqCst);
                StreamResponse::Ok
            }
            StreamCommand::Loaded if loaded_it.load(Ordering::SeqCst) => {
                loaded_recording(state.clone())
            }
            other => source_playing_a(other),
        }
    }

    #[tokio::test]
    async fn previewing_a_recording_loads_it_from_its_start_and_holds_the_track() {
        let harness = make_harness(source_playing_a);
        start(&harness.server, "a").await;

        assert_ok(
            harness
                .server
                .handle_command(preview_recording_command())
                .await,
        );

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Previewing {
                item: PlayRef::Recording(rec_id()),
                transport: Transport::Playing,
                back_to: held_a_at_1_30(Transport::Playing),
            }
        );
        assert_eq!(
            harness.sent(),
            vec![
                StreamCommand::Loaded,
                StreamCommand::LoadRecording {
                    recording: rec_id()
                },
                StreamCommand::Seek {
                    position_ms: PositionMs::START
                },
                StreamCommand::Play,
            ]
        );
    }

    #[tokio::test]
    async fn a_recording_the_source_refuses_is_an_error_in_its_words() {
        let harness = make_harness(|command| match command {
            StreamCommand::LoadRecording { .. } => StreamResponse::Error {
                message: "the audio of that recording is not on the node".to_string(),
            },
            other => source_playing_a(other),
        });

        let response = harness
            .server
            .handle_command(preview_recording_command())
            .await;

        let Response::Err { message } = response else {
            panic!("expected a refusal, got {response:?}");
        };
        assert!(
            message.contains("the audio of that recording is not on the node"),
            "{message}"
        );
    }

    // -------------------------------------------------------------------------
    // A preview the source refuses (#293, #294)
    // -------------------------------------------------------------------------

    const REFUSED: &str = "Failed to load track: no such file";

    fn refused() -> StreamResponse {
        StreamResponse::Error {
            message: REFUSED.to_string(),
        }
    }

    /// A source that plays `a` at 1:30 until it takes a load, and then says it
    /// plays what it took (at 1:30 too). `refuses` answers what it refuses,
    /// given what it holds.
    fn source_holding(
        refuses: fn(&StreamCommand, &ContentHash) -> Option<StreamResponse>,
    ) -> impl Fn(&StreamCommand) -> StreamResponse + Send + 'static {
        let holds = std::sync::Mutex::new(full("a"));
        move |command| {
            let mut holds = holds.lock().unwrap();
            if let Some(answer) = refuses(command, &holds) {
                return answer;
            }
            match command {
                StreamCommand::Load { content_hash, .. } => {
                    *holds = content_hash.clone();
                    StreamResponse::Ok
                }
                StreamCommand::Loaded => match loaded("a", StreamPlaybackState::Playing) {
                    StreamResponse::Loaded {
                        info: Some(info),
                        output,
                        muted,
                    } => StreamResponse::Loaded {
                        info: Some(StreamTrackInfo {
                            content_hash: Some(holds.clone()),
                            ..info
                        }),
                        output,
                        muted,
                    },
                    other => other,
                },
                _ => StreamResponse::Ok,
            }
        }
    }

    /// It refuses to load `b` or the recording (the file is not there) and
    /// plays on what it held, as mdma-audio does (#294).
    fn refusing_b_and_the_recording(
        command: &StreamCommand,
        _holds: &ContentHash,
    ) -> Option<StreamResponse> {
        match command {
            StreamCommand::LoadRecording { .. } => Some(refused()),
            StreamCommand::Load { content_hash, .. } if *content_hash == full("b") => {
                Some(refused())
            }
            _ => None,
        }
    }

    fn source_refusing_b_and_the_recording(
    ) -> impl Fn(&StreamCommand) -> StreamResponse + Send + 'static {
        source_holding(refusing_b_and_the_recording)
    }

    /// Send `refused` (a preview the source refuses), then check that the
    /// caller got the source's words, that the state is `before`, that the
    /// source was sent `sent`, and that the poll loop was not told its
    /// preload is gone (the source kept it). No event was published for the
    /// refusal: the first one after it is that of a preview of `c` that the
    /// source takes, which goes back to `held`.
    async fn assert_preview_refused(
        harness: &Harness,
        refused: Command,
        before: PlaybackState,
        sent: Vec<StreamCommand>,
        held: Option<&str>,
    ) {
        let events = harness.subscribe();
        let epoch = harness.server.seek_epoch.current();

        let response = harness.server.handle_command(refused).await;

        let Response::Err { message } = response else {
            panic!("expected the source's refusal, got {response:?}");
        };
        assert!(message.contains(REFUSED), "{message}");
        assert_eq!(harness.server.state.lock().await.state(), &before);
        assert_eq!(harness.sent(), sent);
        assert_eq!(
            harness.server.seek_epoch.current(),
            epoch,
            "the source kept its preload"
        );

        assert_ok(harness.server.handle_command(preview_command("c")).await);
        let msg = events.recv().expect("an event");
        let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
        assert_eq!(
            event,
            PlaybackEvent::PreviewStarted {
                hash: item("c"),
                back_to: held.map(|label| h(label).into()),
                deck: media_protocol::Deck::A,
            },
            "nothing was announced for the refused preview"
        );
    }

    /// The source refused to load `b` and plays on `a` (#294): `a` stays the
    /// current track, and nothing else is sent.
    #[tokio::test]
    async fn a_track_preview_the_source_refuses_changes_nothing() {
        let harness = make_harness(source_refusing_b_and_the_recording());
        start(&harness.server, "a").await;

        assert_preview_refused(
            &harness,
            preview_command("b"),
            PlaybackState::Playing { hash: h("a") },
            vec![StreamCommand::Loaded, load_of("b")],
            Some("a"),
        )
        .await;
    }

    #[tokio::test]
    async fn a_recording_the_source_refuses_changes_nothing() {
        let harness = make_harness(source_refusing_b_and_the_recording());
        start(&harness.server, "a").await;

        assert_preview_refused(
            &harness,
            preview_recording_command(),
            PlaybackState::Playing { hash: h("a") },
            vec![
                StreamCommand::Loaded,
                StreamCommand::LoadRecording {
                    recording: rec_id(),
                },
            ],
            Some("a"),
        )
        .await;
    }

    /// Once it has loaded `b` it cannot seek it: the load went through, so
    /// it plays `b`, not `a`.
    fn failing_to_seek_b(command: &StreamCommand, holds: &ContentHash) -> Option<StreamResponse> {
        match command {
            StreamCommand::Seek { .. } if *holds == full("b") => Some(refused()),
            _ => None,
        }
    }

    /// Preview `b` with a source that fails it other than by refusing its
    /// load: the caller gets the error, nothing is tried again (the source
    /// was sent `sent`), and the preview of `b` stands, paused over `a`,
    /// announced as such.
    async fn assert_preview_stands_paused(harness: &Harness, sent: Vec<StreamCommand>) {
        let events = harness.subscribe();

        let response = harness.server.handle_command(preview_command("b")).await;

        assert!(matches!(response, Response::Err { .. }), "{response:?}");
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Previewing {
                item: item("b"),
                transport: Transport::Paused,
                back_to: crate::playback_state::BackTo::Track {
                    hash: h("a"),
                    at: PositionMs::new(90_000),
                    transport: Transport::Playing,
                },
            }
        );
        assert_eq!(harness.sent(), sent);
        let next_event = || {
            let msg = events.recv().expect("an event");
            event_protocol::from_topic_message(msg.as_slice())
                .unwrap()
                .1
        };
        assert_eq!(
            next_event(),
            PlaybackEvent::PreviewStarted {
                hash: item("b"),
                back_to: Some(h("a").into()),
                deck: media_protocol::Deck::A,
            }
        );
        assert_eq!(
            next_event(),
            PlaybackEvent::TrackPaused {
                hash: item("b"),
                deck: media_protocol::Deck::A,
            }
        );
    }

    /// The source loaded `b` and then failed to seek it: it holds `b`.
    #[tokio::test]
    async fn a_preview_that_fails_after_its_load_stands_paused() {
        let harness = make_harness(source_holding(failing_to_seek_b));
        start(&harness.server, "a").await;

        assert_preview_stands_paused(
            &harness,
            vec![
                StreamCommand::Loaded,
                load_of("b"),
                StreamCommand::Seek {
                    position_ms: PositionMs::START,
                },
            ],
        )
        .await;
    }

    /// Only a refusal, or a request never taken, changed nothing; a load
    /// taken and not answered, a failure after the load or a garbled answer
    /// leave the outcome unknown.
    #[test]
    fn only_a_refused_or_untaken_load_changed_nothing() {
        let address = "inproc://source".to_string();
        let cause = "timed out".to_string();
        assert!(changed_nothing(&ServerError::Refused("no".into())));
        assert!(changed_nothing(&ServerError::Unreachable {
            address: address.clone(),
            cause: cause.clone(),
        }));
        assert!(!changed_nothing(&ServerError::NoAnswer { address, cause }));
        assert!(!changed_nothing(&ServerError::AfterLoad(Box::new(
            ServerError::Refused("no".into())
        ))));
        assert!(!changed_nothing(&ServerError::stream("unexpected: Pong")));
    }

    /// It answers the load of `b` with something that is not the protocol.
    fn garbling_the_load_of_b(
        command: &StreamCommand,
        _holds: &ContentHash,
    ) -> Option<StreamResponse> {
        match command {
            StreamCommand::Load { content_hash, .. } if *content_hash == full("b") => {
                Some(StreamResponse::Pong)
            }
            _ => None,
        }
    }

    /// An answer that is no refusal says nothing of whether the load went
    /// through: nothing is tried again, and the preview stands, paused.
    #[tokio::test]
    async fn a_preview_whose_load_has_an_unknown_outcome_stands_paused() {
        let harness = make_harness(source_holding(garbling_the_load_of_b));
        start(&harness.server, "a").await;

        assert_preview_stands_paused(&harness, vec![StreamCommand::Loaded, load_of("b")]).await;
    }

    /// The refused recording was to replace the preview of `c`, which the
    /// source still plays: `c` is previewed on, over `a`, and does not end.
    #[tokio::test]
    async fn a_refused_load_that_was_to_replace_a_preview_keeps_that_preview() {
        let harness = make_harness(source_refusing_b_and_the_recording());
        start(&harness.server, "a").await;
        assert_ok(harness.server.handle_command(preview_command("c")).await);
        let previewing_c = harness.server.state.lock().await.state().clone();
        let mut sent = harness.sent();
        sent.extend([
            StreamCommand::Loaded,
            StreamCommand::LoadRecording {
                recording: rec_id(),
            },
        ]);

        assert_preview_refused(
            &harness,
            preview_recording_command(),
            previewing_c,
            sent,
            Some("a"),
        )
        .await;
    }

    #[tokio::test]
    async fn a_preview_the_source_refuses_over_nothing_leaves_playback_idle() {
        let harness = make_harness(source_refusing_b_and_the_recording());

        assert_preview_refused(
            &harness,
            preview_command("b"),
            PlaybackState::Idle,
            vec![load_of("b")],
            None,
        )
        .await;
    }

    #[tokio::test]
    async fn now_playing_and_the_transport_name_the_recording_and_what_it_goes_back_to() {
        let harness = make_harness(source_playing_the_recording(StreamPlaybackState::Playing));
        start(&harness.server, "a").await;
        assert_ok(
            harness
                .server
                .handle_command(preview_recording_command())
                .await,
        );

        let now = harness.server.handle_command(Command::NowPlaying).await;
        assert!(matches!(
            now,
            Response::Ok { data: Some(ResponseData::NowPlaying(Some(PlayRef::Recording(id)))) } if id == rec_id()
        ));
        assert_eq!(
            transport_of(harness.server.handle_command(get_transport_command()).await),
            TransportStatus::Loaded {
                transport: Transport::Playing,
                now: PlayRef::Recording(rec_id()),
                position_ms: Some(PositionMs::new(61_000)),
                duration_ms: Some(PositionMs::new(3_600_000)),
                preview: Some(PreviewStatus {
                    back_to: Some(Held {
                        hash: full("a"),
                        at: PositionMs::new(90_000),
                        transport: Transport::Playing,
                    }),
                }),
            }
        );
    }

    /// While the recording plays: no preload, the queue stays as it is, and
    /// the position updates name the recording.
    #[tokio::test]
    async fn a_playing_recording_preloads_nothing_keeps_the_queue_and_names_itself() {
        let harness = make_harness(source_playing_the_recording(StreamPlaybackState::Playing));
        let events = harness.subscribe();
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("c"));
        assert_ok(
            harness
                .server
                .handle_command(preview_recording_command())
                .await,
        );
        let task = harness.server.poll_task();
        let mut poll = PollState::default();

        for _ in 0..5 {
            poll_once(&task, &mut poll).await;
        }

        assert_eq!(harness.sent_preloads(), Vec::<ContentHash>::new());
        assert_eq!(queued(&harness.server).await, vec![full("c")]);
        assert!(matches!(
            harness.server.state.lock().await.state(),
            PlaybackState::Previewing { .. }
        ));
        let mut seen = Vec::new();
        while let Ok(msg) = events.recv() {
            let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
            if let PlaybackEvent::PositionUpdate {
                hash, position_ms, ..
            } = event
            {
                assert_eq!((hash, position_ms), (PlayRef::Recording(rec_id()), 61_000));
                return;
            }
            seen.push(event);
        }
        panic!("no PositionUpdate, saw {seen:?}");
    }

    /// The recording played to its end: playback goes back to the held track
    /// by itself, writes nothing and leaves the queue alone.
    #[tokio::test]
    async fn a_recording_that_finishes_goes_back_and_does_not_pop_the_queue() {
        let harness = make_harness(source_playing_the_recording(StreamPlaybackState::Finished));
        let events = harness.subscribe();
        start(&harness.server, "a").await;
        harness.server.queue.lock().await.push_back(entry("c"));
        assert_ok(
            harness
                .server
                .handle_command(preview_recording_command())
                .await,
        );
        let before = harness.sent().len();
        let task = harness.server.poll_task();
        let mut poll = PollState::default();

        poll_once(&task, &mut poll).await;

        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
        assert_eq!(
            harness.sent()[before..]
                .iter()
                .filter(|c| !matches!(c, StreamCommand::Loaded))
                .cloned()
                .collect::<Vec<_>>(),
            vec![
                load_of("a"),
                StreamCommand::Seek {
                    position_ms: PositionMs::new(90_000)
                },
                StreamCommand::Play
            ]
        );
        assert_eq!(queued(&harness.server).await, vec![full("c")]);
        let mut seen = Vec::new();
        while let Ok(msg) = events.recv() {
            let (_, event) = event_protocol::from_topic_message(msg.as_slice()).unwrap();
            if let PlaybackEvent::PreviewEnded { hash, resumed, .. } = event {
                assert_eq!(
                    (hash, resumed),
                    (PlayRef::Recording(rec_id()), Some(full("a")))
                );
                return;
            }
            seen.push(event);
        }
        panic!("no PreviewEnded, saw {seen:?}");
    }

    /// A late `Finished` that names the track the recording replaced is not
    /// the end of the recording.
    #[tokio::test]
    async fn a_finished_track_is_not_the_end_of_the_recording() {
        let loaded_it = std::sync::atomic::AtomicBool::new(false);
        let harness = make_harness(move |command| match command {
            StreamCommand::LoadRecording { .. } => {
                loaded_it.store(true, Ordering::SeqCst);
                StreamResponse::Ok
            }
            StreamCommand::Loaded if loaded_it.load(Ordering::SeqCst) => {
                loaded("a", StreamPlaybackState::Finished)
            }
            other => source_playing_a(other),
        });
        start(&harness.server, "a").await;
        assert_ok(
            harness
                .server
                .handle_command(preview_recording_command())
                .await,
        );
        let task = harness.server.poll_task();
        let mut poll = PollState::default();

        poll_once(&task, &mut poll).await;

        assert!(matches!(
            harness.server.state.lock().await.state(),
            PlaybackState::Previewing {
                item: PlayRef::Recording(_),
                ..
            }
        ));
    }

    #[test]
    fn the_source_hears_a_track_by_a_full_hash_or_a_recording() {
        let info = |content_hash: Option<ContentHash>, recording| StreamTrackInfo {
            state: StreamPlaybackState::Playing,
            content_hash,
            title: None,
            artist: None,
            album: None,
            position_ms: None,
            duration_ms: None,
            preloaded: None,
            recording,
        };
        assert_eq!(heard_of(&info(Some(full("a")), None)), Some(item("a")));
        assert_eq!(
            heard_of(&info(None, Some(rec_id()))),
            Some(PlayRef::Recording(rec_id()))
        );
        assert_eq!(heard_of(&info(Some(short()), None)), None);
        assert_eq!(heard_of(&info(None, None)), None);
    }

    // -------------------------------------------------------------------------
    // A source that restarts under playback (#310)
    // -------------------------------------------------------------------------

    /// What a [`FakeSource`] holds and how it behaves.
    #[derive(Default)]
    struct FakeSourceState {
        /// The track it holds and where in it; nothing after a restart.
        holds: Option<(ContentHash, u64)>,
        /// It is restarting: every request fails.
        down: bool,
        /// It refuses every load, in its own words.
        refuses_loads: Option<&'static str>,
        /// It answers a load `Ok` and still holds nothing.
        forgets_loads: bool,
    }

    /// A source with a memory, as mdma-audio: a load holds the track paused at
    /// its start, a seek moves it, and Play with nothing loaded is refused.
    #[derive(Clone, Default)]
    struct FakeSource(Arc<std::sync::Mutex<FakeSourceState>>);

    impl FakeSource {
        fn holding(label: &str, at_ms: u64) -> Self {
            let source = Self::default();
            source.with(|s| s.holds = Some((full(label), at_ms)));
            source
        }

        /// The source restarts: it is down and has forgotten its track.
        fn restart(&self) {
            self.with(|s| {
                s.holds = None;
                s.down = true;
            });
        }

        fn come_up(&self) {
            self.with(|s| s.down = false);
        }

        fn with(&self, change: impl FnOnce(&mut FakeSourceState)) {
            change(&mut self.0.lock().unwrap());
        }

        fn reply(&self, command: &StreamCommand) -> StreamResponse {
            let refused = |message: &str| StreamResponse::Error {
                message: message.to_string(),
            };
            let mut state = self.0.lock().unwrap();
            if state.down {
                return refused("restarting");
            }
            match command {
                StreamCommand::Loaded => StreamResponse::Loaded {
                    info: state.holds.clone().map(|(hash, at)| StreamTrackInfo {
                        state: StreamPlaybackState::Playing,
                        content_hash: Some(hash),
                        title: None,
                        artist: None,
                        album: None,
                        position_ms: Some(at),
                        duration_ms: Some(240_000),
                        preloaded: None,
                        recording: None,
                    }),
                    output: None,
                    muted: None,
                },
                StreamCommand::Load { content_hash, .. } => match state.refuses_loads {
                    Some(message) => refused(message),
                    None => {
                        if !state.forgets_loads {
                            state.holds = Some((content_hash.clone(), 0));
                        }
                        StreamResponse::Ok
                    }
                },
                StreamCommand::Seek { position_ms } => match state.holds.as_mut() {
                    Some((_, at)) => {
                        *at = position_ms.as_millis();
                        StreamResponse::Ok
                    }
                    None => refused("nothing loaded"),
                },
                StreamCommand::Play => match state.holds {
                    Some(_) => StreamResponse::Ok,
                    None => refused("nothing loaded"),
                },
                _ => StreamResponse::Ok,
            }
        }
    }

    fn harness_over(source: &FakeSource) -> Harness {
        let source = source.clone();
        make_harness(move |command| source.reply(command))
    }

    /// The loads, seeks and plays the source was sent.
    fn transport_sent(harness: &Harness) -> Vec<StreamCommand> {
        harness
            .sent()
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    StreamCommand::Load { .. } | StreamCommand::Seek { .. } | StreamCommand::Play
                )
            })
            .collect()
    }

    /// `a` at 1:30 in the source, and playback holding it playing, or paused
    /// when `paused`, after one poll has seen it there.
    async fn a_at_1_30_seen(paused: bool) -> (FakeSource, Harness, PollTask, PollState) {
        let source = FakeSource::holding("a", 90_000);
        let harness = harness_over(&source);
        start(&harness.server, "a").await;
        if paused {
            harness.server.state.lock().await.pause();
        }
        let task = harness.server.poll_task();
        let mut poll = PollState::default();
        poll_once(&task, &mut poll).await;
        (source, harness, task, poll)
    }

    /// While the source restarts nobody can tell what it holds: playback waits.
    /// Once it answers that it holds nothing, the track is loaded again where
    /// it was, paused, and only once.
    async fn a_restart_reloads_a_at_its_position_paused(paused: bool) {
        let (source, harness, task, mut poll) = a_at_1_30_seen(paused).await;
        let events = harness.subscribe();

        source.restart();
        poll_once(&task, &mut poll).await;
        assert_eq!(
            transport_sent(&harness),
            vec![],
            "nothing is sent while it is down"
        );

        source.come_up();
        for _ in 0..3 {
            poll_once(&task, &mut poll).await;
        }

        assert_eq!(
            transport_sent(&harness),
            vec![
                load_of("a"),
                StreamCommand::Seek {
                    position_ms: PositionMs::new(90_000)
                }
            ],
            "a is loaded again at 1:30, not played, and only once"
        );
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Paused { hash: h("a") }
        );
        let paused_events: Vec<_> = drain_events(&events)
            .into_iter()
            .filter(|e| matches!(e, PlaybackEvent::TrackPaused { .. }))
            .collect();
        assert_eq!(
            paused_events.len(),
            usize::from(!paused),
            "a playing track is announced paused: {paused_events:?}"
        );
    }

    #[tokio::test]
    async fn a_source_restarted_under_a_playing_track_gets_it_back_at_its_position_paused() {
        a_restart_reloads_a_at_its_position_paused(false).await;
    }

    #[tokio::test]
    async fn a_source_restarted_under_a_paused_track_gets_it_back_at_its_position_paused() {
        a_restart_reloads_a_at_its_position_paused(true).await;
    }

    /// The source refuses the reload: playback is idle and says so, and does
    /// not ask again.
    #[tokio::test]
    async fn a_reload_the_restarted_source_refuses_ends_idle_and_is_not_retried() {
        let (source, harness, task, mut poll) = a_at_1_30_seen(false).await;
        let events = harness.subscribe();
        source.restart();
        source.with(|s| s.refuses_loads = Some("no output"));
        source.come_up();

        for _ in 0..3 {
            poll_once(&task, &mut poll).await;
        }

        assert_eq!(transport_sent(&harness), vec![load_of("a")]);
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Idle
        );
        assert!(
            drain_events(&events).iter().any(
                |e| matches!(e, PlaybackEvent::TrackStopped { hash, .. } if *hash == full("a"))
            ),
            "the end of a is announced"
        );
    }

    /// A source that takes the reload and still holds nothing gets one reload:
    /// then playback is idle, no reload storm.
    #[tokio::test]
    async fn a_source_that_loses_the_reloaded_track_again_leaves_playback_idle() {
        let (source, harness, task, mut poll) = a_at_1_30_seen(false).await;
        source.restart();
        source.with(|s| s.forgets_loads = true);
        source.come_up();

        for _ in 0..4 {
            poll_once(&task, &mut poll).await;
        }

        let loads = transport_sent(&harness)
            .into_iter()
            .filter(|c| matches!(c, StreamCommand::Load { .. }))
            .count();
        assert_eq!(loads, 1);
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Idle
        );
    }

    /// A track the source never reported is not lost: it may be loading.
    #[tokio::test]
    async fn a_track_the_source_never_held_is_not_reloaded() {
        let source = FakeSource::default();
        let harness = harness_over(&source);
        start(&harness.server, "a").await;
        let task = harness.server.poll_task();
        let mut poll = PollState::default();

        poll_once(&task, &mut poll).await;

        assert_eq!(transport_sent(&harness), vec![]);
        assert_eq!(
            harness.server.state.lock().await.state(),
            &PlaybackState::Playing { hash: h("a") }
        );
    }

    /// Resume, Play and PlayQueue on a paused track the source no longer
    /// holds answer the source's refusal, and the track stays paused.
    #[tokio::test]
    async fn a_resume_the_source_refuses_is_an_error_and_the_track_stays_paused() {
        for command in [
            Command::Resume {
                deck: media_protocol::Deck::A,
            },
            Command::Play {
                deck: media_protocol::Deck::A,
            },
            Command::PlayQueue,
        ] {
            let source = FakeSource::default();
            let harness = harness_over(&source);
            start(&harness.server, "a").await;
            harness.server.state.lock().await.pause();
            let name = format!("{command:?}");

            let response = harness.server.handle_command(command).await;

            assert!(
                matches!(&response, Response::Err { message } if message == "nothing loaded"),
                "{name}: {response:?}"
            );
            assert_eq!(
                harness.server.state.lock().await.state(),
                &PlaybackState::Paused { hash: h("a") },
                "{name}"
            );
        }
    }
}

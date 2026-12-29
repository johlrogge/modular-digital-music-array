//! Player wire types for the new web UI.
//!
//! `ApiPlayer` is the shape of `GET /api/player` and the `{queue}` every `/api/queue/*`
//! mutation returns. `static/js/core.js` reads exactly these keys. It is built from the playback
//! service's `GetTransport`, so what is playing, paused or previewed is the node's word, never a
//! guess from events.
//!
//! Every playback command sent here targets deck A (the console has one) or is queue-level,
//! which the protocol routes to deck A and which carries no `deck` field yet (ADR-017 phase 1).

use super::library::playlist_name;
use super::recordings::ApiRecording;
use super::{
    error_reply, fail, gw, library, library_backend, library_failed, parse_hashes, playback_failed,
    playback_failure_status, playback_failure_text, queue_entries, refusal_reply,
    resolve_for_playback, resolve_for_queue_replace, respond, send, PlaybackFailure, Reply,
};
use crate::play_now::{queue_insert_command, require_idle, start_command, Busy};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Json, Response},
};
use gateway_client::{Command, GatewayClient, LibraryRequest};
use library_ipc_client::{
    entries_for_playback, interpret_playlist_entries, CanonicalHash, PlayableEntries, PlaylistName,
    RecordingId,
};
use mdma_client::{
    seek_to, skip_beats, LibraryBackend, NodeError, Placement, PlaybackBackend, SeekError,
};
use media_protocol::{
    Click, ContentHash, Deck, OutputHealth, PlayRef, PositionMs, PreviewStatus, QueuePlace,
    ResponseData, Transport, TransportStatus, UpNext,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Transport state. `idle` means nothing is loaded; paused counts as busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerState {
    Idle,
    Playing,
    Paused,
}

impl From<Transport> for PlayerState {
    fn from(transport: Transport) -> Self {
        match transport {
            Transport::Playing => PlayerState::Playing,
            Transport::Paused => PlayerState::Paused,
        }
    }
}

/// What a running preview goes back to. All three are null when the preview started over nothing
/// (going back stops playback); otherwise the held track, where in it, and whether it played.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiPreview {
    pub back_to: Option<String>,
    pub back_at_ms: Option<u64>,
    pub back_transport: Option<PlayerState>,
}

impl From<PreviewStatus> for ApiPreview {
    fn from(preview: PreviewStatus) -> Self {
        match preview.back_to {
            Some(held) => Self {
                back_to: Some(held.hash.as_str().to_owned()),
                back_at_ms: Some(held.at.as_millis()),
                back_transport: Some(held.transport.into()),
            },
            None => Self {
                back_to: None,
                back_at_ms: None,
                back_transport: None,
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ApiPlayer {
    pub state: PlayerState,
    /// What is audible (the preview, while one runs), or null when idle: a track is its bare
    /// hash, a recording `{"recording": "<uuid>"}` (ADR-065 §4).
    pub now: Option<PlayRef>,
    /// Hashes in Up next, next track first.
    pub queue: Vec<String>,
    /// Audio output health (`absent|starting|running|stalled`), or null when the node cannot
    /// say (an old node). Reported next to the transport state, never folded into it (ADR-028).
    pub output: Option<OutputHealth>,
    /// The node renders silence on its output (ADR-064), or null when it cannot say (an old
    /// node). Independent of the transport and the health: a muted node plays on.
    pub muted: Option<bool>,
    /// Where the audible track is, or null when idle or the source cannot say.
    pub position_ms: Option<u64>,
    /// How long the audible track is, or null when idle or the source cannot say.
    pub duration_ms: Option<u64>,
    /// Null unless the audible track is a preview.
    pub preview: Option<ApiPreview>,
    /// The recordings row (as `GET /api/recordings` has it) while a recording is audible, else
    /// null: what the bar names it by.
    pub recording: Option<ApiRecording>,
    /// The library's words when a recording is audible and its row could not be read (then
    /// `recording` is null), else null. The transport facts above stand either way.
    pub recording_error: Option<String>,
}

/// What one read of the player found.
struct Snapshot {
    transport: TransportStatus,
    queue: Vec<ContentHash>,
    output: Option<OutputHealth>,
    muted: Option<bool>,
    /// The audible recording's row: `Ok(None)` unless one is audible, `Err` with the library's
    /// words when its row could not be read.
    recording: Result<Option<ApiRecording>, String>,
}

/// Whether the node is muted. Never fails, as [`output_of`]: an old node reads as unknown.
fn muted_of(client: &GatewayClient) -> Option<bool> {
    match send(client, &Command::GetMute) {
        Ok(Some(ResponseData::Muted(muted))) => muted,
        _ => None,
    }
}

/// The audio output health. Never fails: an old node, an old gateway or an answer that is not
/// an `OutputStatus` all read as unknown (null), so the player itself never turns into a 500.
fn output_of(client: &GatewayClient) -> Option<OutputHealth> {
    match send(client, &Command::GetOutputStatus) {
        Ok(Some(ResponseData::OutputStatus(health))) => health,
        _ => None,
    }
}

/// The loaded track. An answer that is not a `NowPlaying` is an error, never "idle": the idle
/// guard must not pass on a reply it does not understand.
fn now_of(client: &GatewayClient) -> Result<Option<PlayRef>, PlaybackFailure> {
    match send(client, &Command::NowPlaying)? {
        Some(ResponseData::NowPlaying(now)) => Ok(now),
        other => Err(PlaybackFailure::Unexpected(format!(
            "Unexpected NowPlaying response: {other:?}"
        ))),
    }
}

/// The transport of deck A. An answer that is not a `Transport` (an old node) is an error, never
/// "idle".
fn transport_of(client: &GatewayClient) -> Result<TransportStatus, PlaybackFailure> {
    match send(client, &Command::GetTransport { deck: Deck::A })? {
        Some(ResponseData::Transport(transport)) => Ok(transport),
        other => Err(PlaybackFailure::Unexpected(format!(
            "Unexpected GetTransport response: {other:?}"
        ))),
    }
}

pub fn queue_of(client: &GatewayClient) -> Result<Vec<ContentHash>, PlaybackFailure> {
    match send(client, &Command::QueueList)? {
        Some(ResponseData::Queue(queue)) => Ok(queue),
        other => Err(PlaybackFailure::Unexpected(format!(
            "Unexpected QueueList response: {other:?}"
        ))),
    }
}

fn strings(hashes: &[ContentHash]) -> Vec<String> {
    hashes.iter().map(|h| h.as_str().to_owned()).collect()
}

/// Report `queued` insertions and the queue as it now is. No failure: 200 `{queued, queue}`.
/// A failure: its status ([`playback_failure_status`]) with `{error, queued: 0}`; every queue
/// change is one atomic command, so a failure changed nothing.
fn batch_reply(client: &GatewayClient, queued: usize, failure: Option<PlaybackFailure>) -> Reply {
    match failure {
        None => match queue_of(client) {
            Ok(queue) => (
                StatusCode::OK,
                serde_json::json!({ "queued": queued, "queue": strings(&queue) }),
            ),
            Err(failure) => playback_failed(&failure),
        },
        Some(failure) => (
            playback_failure_status(&failure),
            serde_json::json!({ "error": playback_failure_text(&failure), "queued": 0 }),
        ),
    }
}

/// The player as `GET /api/player` reports it.
fn api_player(snapshot: Snapshot) -> ApiPlayer {
    let queue = strings(&snapshot.queue);
    let output = snapshot.output;
    let muted = snapshot.muted;
    let (recording, recording_error) = match snapshot.recording {
        Ok(row) => (row, None),
        Err(words) => (None, Some(words)),
    };
    match snapshot.transport {
        TransportStatus::Idle => ApiPlayer {
            state: PlayerState::Idle,
            now: None,
            queue,
            output,
            muted,
            position_ms: None,
            duration_ms: None,
            preview: None,
            recording: None,
            recording_error: None,
        },
        TransportStatus::Loaded {
            transport,
            now,
            position_ms,
            duration_ms,
            preview,
        } => ApiPlayer {
            state: transport.into(),
            now: Some(now),
            queue,
            output,
            muted,
            position_ms: position_ms.map(|p| p.as_millis()),
            duration_ms: duration_ms.map(|p| p.as_millis()),
            preview: preview.map(ApiPreview::from),
            recording,
            recording_error,
        },
    }
}

/// The row of the recording `transport` says is audible, read from the library; `Ok(None)`
/// without asking it when a track is audible or nothing is. A library that cannot answer is
/// `Err` with its words, logged: the player still answers with what playback said (a pause that
/// took effect is never reported as failed), and says why the row is missing.
fn audible_recording(
    client: &GatewayClient,
    transport: &TransportStatus,
) -> Result<Option<ApiRecording>, String> {
    let TransportStatus::Loaded {
        now: PlayRef::Recording(id),
        ..
    } = transport
    else {
        return Ok(None);
    };
    LibraryBackend::Gateway(client.clone())
        .get_recording(id)
        .map(|info| Some(ApiRecording::from(&info)))
        .map_err(|error| {
            tracing::warn!(recording = %id, %error, "Could not read the audible recording");
            error.to_string()
        })
}

fn snapshot(client: &GatewayClient) -> Result<Snapshot, PlaybackFailure> {
    let transport = transport_of(client)?;
    let recording = audible_recording(client, &transport);
    Ok(Snapshot {
        transport,
        queue: queue_of(client)?,
        output: output_of(client),
        muted: muted_of(client),
        recording,
    })
}

/// The reply of `GET /api/player`: `{state, now, queue, output, muted, position_ms,
/// duration_ms, preview, recording, recording_error}`, the one answer every transport route
/// ends with.
fn player_reply(client: &GatewayClient) -> Reply {
    match snapshot(client) {
        Ok(snap) => (
            StatusCode::OK,
            serde_json::to_value(api_player(snap)).unwrap_or_default(),
        ),
        Err(failure) => playback_failed(&failure),
    }
}

/// Send `command`, then answer like `GET /api/player`. A command that fails answers with
/// `failed`.
fn then_player(client: &GatewayClient, command: &Command) -> Reply {
    match send(client, command) {
        Ok(_) => player_reply(client),
        Err(failure) => playback_failed(&failure),
    }
}

/// `command` to deck A, answered like `GET /api/player`; a failure by the one playback policy
/// ([`playback_failure_status`]: a refusal is a 409 with playback's words).
async fn deck_a(state: &Arc<AppState>, command: Command) -> Response {
    respond(gw(state, move |client| then_player(client, &command)).await)
}

/// `GET /api/player`.
pub async fn player(State(state): State<Arc<AppState>>) -> Response {
    respond(gw(&state, player_reply).await)
}

/// `POST /api/pause`: pause deck A (the preview, while one runs), then answer like
/// `GET /api/player`.
pub async fn pause(State(state): State<Arc<AppState>>) -> Response {
    deck_a(&state, Command::Pause { deck: Deck::A }).await
}

/// `POST /api/resume`: resume deck A (the preview, while one runs), then answer like
/// `GET /api/player`.
pub async fn resume(State(state): State<Arc<AppState>>) -> Response {
    deck_a(&state, Command::Resume { deck: Deck::A }).await
}

#[derive(Debug, Deserialize)]
pub struct MuteRequest {
    muted: bool,
}

/// `POST /api/mute` `{muted}`: mute or unmute the node (deckless, ADR-064), then answer like
/// `GET /api/player`. The node plays on either way.
pub async fn mute(State(state): State<Arc<AppState>>, Json(req): Json<MuteRequest>) -> Response {
    let command = Command::SetMute { muted: req.muted };
    respond(gw(&state, move |client| then_player(client, &command)).await)
}

#[derive(Debug, Deserialize)]
pub struct PreviewRequest {
    /// The track to preview; exactly one of `hash` and `recording`.
    hash: Option<String>,
    /// The recording to play as a held listen (ADR-065); exactly one of `hash` and `recording`.
    recording: Option<RecordingId>,
    /// Where the preview starts (ms into the track); absent, at the start.
    from_ms: Option<u64>,
    /// Tick along the track's beat grid (the editor's metronome); absent, no click.
    #[serde(default)]
    click: bool,
}

/// What a preview plays: a track (from where, with a click or not) or a recording.
enum PreviewTarget {
    Track {
        hashes: Vec<ContentHash>,
        from_ms: Option<PositionMs>,
        click: bool,
    },
    Recording(RecordingId),
}

impl PreviewRequest {
    /// What the request asks to preview, or the 400 that says why it is not one thing: neither or
    /// both of `hash` and `recording`, or a recording with a start or a click (it plays from its
    /// start and has no grid; never silently dropped).
    #[allow(clippy::result_large_err)]
    fn target(self) -> Result<PreviewTarget, Response> {
        let bad = |message: &str| fail(StatusCode::BAD_REQUEST, message.to_string());
        match (self.hash, self.recording) {
            (Some(_), Some(_)) => Err(bad("give a hash or a recording, not both")),
            (None, Some(_)) if self.from_ms.is_some() || self.click => {
                Err(bad("a recording plays from its start, without a click"))
            }
            (None, Some(recording)) => Ok(PreviewTarget::Recording(recording)),
            (None, None) => Err(bad("give a hash or a recording")),
            (Some(hash), None) => Ok(PreviewTarget::Track {
                hashes: vec![ContentHash::new(hash)],
                from_ms: self.from_ms.map(PositionMs::new),
                click: self.click,
            }),
        }
    }
}

/// The click of `hash`'s beat grid, read from the library. A track without a usable grid has
/// nothing to click along with: 422, never a click at a guessed tempo.
fn click_of(state: &AppState, hash: &ContentHash) -> Result<Click, Reply> {
    let track = library_backend(state)?
        .get_track(hash)
        .map_err(|e| library_failed(&e))?;
    track
        .beat_grid
        .as_ref()
        .and_then(|info| info.grid())
        .map(Click::from)
        .ok_or_else(|| {
            error_reply(
                StatusCode::UNPROCESSABLE_ENTITY,
                "the track has no beat grid to click along with",
            )
        })
}

/// Preview the track `hashes` names (resolved like every hash bound for playback), from
/// `from_ms`, with its grid's click when `want_click`, and answer like `GET /api/player`.
fn preview_track(
    state: &AppState,
    client: &GatewayClient,
    hashes: &[ContentHash],
    from_ms: Option<PositionMs>,
    want_click: bool,
) -> Reply {
    let hash: ContentHash = match resolve_for_playback(state, hashes) {
        Ok(mut resolved) => resolved.remove(0).into(),
        Err(reply) => return reply,
    };
    let click = if want_click {
        match click_of(state, &hash) {
            Ok(click) => Some(click),
            Err(reply) => return reply,
        }
    } else {
        None
    };
    let command = Command::Preview {
        deck: Deck::A,
        hash,
        from_ms,
        click,
    };
    then_player(client, &command)
}

/// Play the recording `id` as a held listen, and answer like `GET /api/player`. It is checked
/// first by the one rule of what can be heard (`RecordingInfo::playable`): one that cannot is a
/// 404 in the words `GET /api/recordings/:id/listen` uses, and nothing is sent.
fn preview_recording(client: &GatewayClient, id: RecordingId) -> Reply {
    let info = match LibraryBackend::Gateway(client.clone()).get_recording(&id) {
        Ok(info) => info,
        Err(error) => return library_failed(&error),
    };
    if let Err(why) = info.playable() {
        return error_reply(StatusCode::NOT_FOUND, why.to_string());
    }
    let command = Command::PreviewRecording {
        deck: Deck::A,
        recording: id,
    };
    let reply = then_player(client, &command);
    if reply.0.is_success() {
        // Shows on the node that a recording was asked for, not only that it plays.
        tracing::info!(recording = %id, "PreviewRecording sent");
    }
    reply
}

/// `POST /api/preview {hash, from_ms?, click?}` or `{recording}`: play the track or the recording
/// at once on deck A, holding what is audible to go back to (ADR-031, ADR-065), and answer like
/// `GET /api/player`.
///
/// A track starts at `from_ms` (a seek before any audio; absent, from the start); its hash is
/// resolved like every hash bound for playback. With `click: true` the preview ticks along the
/// track's beat grid, which is read from the library here (playback never learns about grids).
/// A recording plays from its start, its parts joined by the node.
///
/// Replies: 400 without exactly one of `hash` and `recording`, or for a recording with a start
/// or a click; 422 for a hash the library does not know or, with a click, a track without a
/// beat grid; 404 for a recording the library does not know or that cannot be heard (nothing is
/// sent); 409 with playback's words when it refuses (for example when the source does not say
/// where the playing track is, or refuses the recording); 502/503 per
/// [`playback_failure_status`].
pub async fn preview(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PreviewRequest>,
) -> Response {
    let target = match req.target() {
        Ok(target) => target,
        Err(response) => return response,
    };
    let resolver = Arc::clone(&state);
    respond(
        gw(&state, move |client| match target {
            PreviewTarget::Track {
                hashes,
                from_ms,
                click,
            } => preview_track(&resolver, client, &hashes, from_ms, click),
            PreviewTarget::Recording(id) => preview_recording(client, id),
        })
        .await,
    )
}

/// `POST /api/preview/back`: end the preview and go back to what it held (a no-op when none
/// runs), then answer like `GET /api/player`.
pub async fn preview_back(State(state): State<Arc<AppState>>) -> Response {
    deck_a(&state, Command::EndPreview { deck: Deck::A }).await
}

/// How a requested time is placed (see [`Placement`]); the rule is the node's, the browser only
/// says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeekPlacement {
    Snap,
    Free,
}

impl From<SeekPlacement> for Placement {
    fn from(placement: SeekPlacement) -> Self {
        match placement {
            SeekPlacement::Snap => Placement::Snap,
            SeekPlacement::Free => Placement::Free,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeekTo {
    to_ms: u64,
    placement: SeekPlacement,
    /// The item the browser means (ADR-031 amendment A3): a track's full hash or
    /// `{"recording": "<uuid>"}`; see [`SeekRequest`].
    hash: Option<PlayRef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeekBy {
    by_beats: i32,
    /// The item the browser means; see [`SeekRequest`].
    hash: Option<PlayRef>,
}

/// Where to seek: to a time (placed as asked), or by beats (negative goes back). Either form may
/// name the item it means (`hash`, a track or a recording as `now` names it): when another is
/// audible by then (a preview ended and the held track came back) nothing moves and the answer
/// is 409.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum SeekRequest {
    To(SeekTo),
    By(SeekBy),
}

/// The reply for a seek that could not be made.
fn seek_failed(error: SeekError) -> Reply {
    match error {
        SeekError::NothingLoaded | SeekError::NoPosition | SeekError::TrackChanged => {
            error_reply(StatusCode::CONFLICT, error.to_string())
        }
        SeekError::NoBeatGrid => error_reply(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()),
        SeekError::Playback(e) => playback_failed(&e.into()),
        SeekError::Library(e) => library_failed(&e),
        SeekError::Node(e) => error_reply(StatusCode::SERVICE_UNAVAILABLE, e.to_string()),
    }
}

/// `POST /api/seek {to_ms, placement: "snap"|"free", hash?}` or `{by_beats, hash?}`: move the
/// audible track or recording of deck A (the preview, while one runs) and answer like `GET /api/player`.
/// Snapping and beat steps are mdma_client's rules (`seek_to`, `skip_beats`); playing stays
/// playing and paused stays paused.
/// Replies: 409 when nothing is loaded, when `hash` names another item than the audible one
/// (nothing is sent), or when playback refuses, 422 for a beat step on a track with
/// no beat grid (or on a recording), a body that is neither form or a `hash` that is no full hash
/// or recording, 502/503 per the library's and playback's policy.
pub async fn seek(State(state): State<Arc<AppState>>, Json(req): Json<SeekRequest>) -> Response {
    let gateway = state.gateway.clone();
    respond(
        gw(&state, move |client| {
            let playback = PlaybackBackend::Gateway(client.clone());
            let library = || {
                LibraryBackend::connect_gateway(&gateway)
                    .map_err(|e| NodeError::Connect(e.to_string()))
            };
            let moved = match req {
                SeekRequest::To(SeekTo {
                    to_ms,
                    placement,
                    hash,
                }) => seek_to(
                    &playback,
                    library,
                    Deck::A,
                    PositionMs::new(to_ms),
                    placement.into(),
                    hash.as_ref(),
                ),
                SeekRequest::By(SeekBy { by_beats, hash }) => {
                    skip_beats(&playback, library, Deck::A, by_beats, hash.as_ref())
                }
            };
            match moved {
                Ok(_) => player_reply(client),
                Err(error) => seek_failed(error),
            }
        })
        .await,
    )
}

/// The console's own refusal of a start: something is already loaded. Typed, so a page tells it
/// by its `reason` from a refusal in playback's words (also a 409).
#[derive(Debug, Serialize, thiserror::Error)]
#[serde(tag = "error", rename_all = "snake_case")]
enum StartRefusal {
    #[error("busy")]
    Busy,
}

/// 409 `{error: "busy", reason: "busy"}` ([`StartRefusal::Busy`]).
fn busy_reply() -> Reply {
    refusal_reply(StatusCode::CONFLICT, &StartRefusal::Busy)
}

/// The full hashes of the tracks a queue request names: never empty, so no queue action can run
/// on nothing (an empty set never changes Up next).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackSet(Vec<CanonicalHash>);

impl TrackSet {
    /// The set of `hashes`, or `None` when there are none.
    pub fn new(hashes: Vec<CanonicalHash>) -> Option<Self> {
        (!hashes.is_empty()).then_some(Self(hashes))
    }

    pub fn as_slice(&self) -> &[CanonicalHash] {
        &self.0
    }
}

/// The tracks a queue request names, resolved, or the reply that says why not.
type Resolved = Result<TrackSet, Reply>;

/// The set of `hashes`, which resolution made from a non-empty list ([`parse_hashes`], the one
/// 400 for an empty request, which comes before any player check): one full hash per hash asked
/// for, so it cannot be empty.
fn resolved_set(hashes: Vec<CanonicalHash>) -> TrackSet {
    debug_assert!(!hashes.is_empty());
    TrackSet(hashes)
}

/// Run `then` on the resolved set, or answer with why it did not resolve (nothing sent).
fn resolved(resolve: impl FnOnce() -> Resolved, then: impl FnOnce(&TrackSet) -> Reply) -> Reply {
    match resolve() {
        Ok(set) => then(&set),
        Err(reply) => reply,
    }
}

/// `reply` with `key` set to `value` in its body (every reply body is an object).
fn with_field((status, mut body): Reply, key: &str, value: impl serde::Serialize) -> Reply {
    body[key] = serde_json::to_value(value).unwrap_or_default();
    (status, body)
}

/// Run `then`, which changes Up next, and add `previous` to its reply: Up next as it was just
/// before (read here, so it is the queue `then` replaced, not what the browser last saw). It is
/// what Undo puts back. Between the read and the change the queue can still move: a change by
/// someone else in that window is not in `previous` (ADR-027, amendment 2026-11-17). Only a reply
/// of success carries it: a change that did not happen has nothing to undo.
fn changing(client: &GatewayClient, then: impl FnOnce() -> Reply) -> Reply {
    match queue_of(client) {
        Ok(previous) => {
            let reply = then();
            if reply.0.is_success() {
                with_field(reply, "previous", strings(&previous))
            } else {
                reply
            }
        }
        Err(failure) => playback_failed(&failure),
    }
}

/// Send one atomic command that carries the whole set, so a refusal leaves Up next as it was, and
/// report it: `n` queued, or the failure with none.
fn send_set_reply(client: &GatewayClient, command: &Command, n: usize) -> Reply {
    match send(client, command) {
        Ok(_) => batch_reply(client, n, None),
        Err(failure) => batch_reply(client, 0, Some(failure)),
    }
}

/// One `QueueInsert` with the set at `at`; playback applies it all or nothing.
fn insert_reply(client: &GatewayClient, at: QueuePlace, set: &TrackSet) -> Reply {
    let command = queue_insert_command(at, set.as_slice());
    send_set_reply(client, &command, set.as_slice().len())
}

/// `QueueReplace` with the set. What plays is not touched: the playback service replaces its
/// queue only, and nothing here stops or starts a track.
fn replace_reply(client: &GatewayClient, set: &TrackSet) -> Reply {
    let command = Command::QueueReplace {
        entries: queue_entries(set.as_slice().to_vec()),
    };
    send_set_reply(client, &command, set.as_slice().len())
}

/// Play the set now, whatever is going on: one `QueueNow`, which playback runs atomically (ends a
/// preview, cuts to the set or starts). A deliberate Play now is never refused for what is
/// playing. One track slips in and keeps Up next; a set of several replaces it and starts a new
/// play session (ADR-017 amendment 2026-12-17, [`UpNext::for_set_of`]), and then the reply carries
/// `previous`, Up next as it was, for Restore. A single track loses nothing, so it has none. An
/// Undo cannot un-cut a track: Restore puts the old entries back after the set. See [`queue`] for
/// the replies.
///
/// `previous` is attached only when the node really replaced Up next: its answer is the set's tail
/// (an old playback or gateway keeps Up next, and then there is nothing to restore). If Up next
/// cannot be read first, the play is still sent (a deliberate Play now is never held back), just
/// without `previous`.
fn play_now_reply(client: &GatewayClient, set: &TrackSet) -> Reply {
    let tracks = set.as_slice();
    let up_next = UpNext::for_set_of(tracks.len());
    let previous = match up_next {
        UpNext::Keep => None,
        UpNext::Replace => queue_of(client).ok(),
    };
    let command = Command::QueueNow {
        deck: Deck::A,
        entries: queue_entries(tracks.to_vec()),
        up_next,
    };
    let reply = send_set_reply(client, &command, tracks.len());
    let tail: Vec<String> = tracks[1..].iter().map(|h| h.to_string()).collect();
    match previous {
        Some(previous) if reply.0.is_success() && reply.1["queue"] == serde_json::json!(tail) => {
            with_field(reply, "previous", strings(&previous))
        }
        _ => reply,
    }
}

/// What a queue request does with the tracks it names: the one list of queue actions, whether
/// the tracks come as hashes or as a playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueAction {
    /// The set goes to the front of Up next, in the order given.
    Next,
    /// The set goes to the end of Up next, in the order given.
    Last,
    /// The set becomes the whole of Up next; what plays keeps playing.
    Replace,
    /// The set goes to the front and plays now, whatever is loaded or previewing.
    Now,
}

impl QueueAction {
    /// Do the action to the tracks `resolve` gives, over `client`. A set that does not resolve is
    /// answered, and nothing is sent. The set is never empty ([`TrackSet`]), so Up next is never
    /// changed by nothing. A change that can be undone (not `now`) answers with `previous`
    /// ([`changing`]).
    fn run(self, client: &GatewayClient, resolve: impl FnOnce() -> Resolved) -> Reply {
        match self {
            QueueAction::Next => resolved(resolve, |set| {
                changing(client, || {
                    insert_reply(client, QueuePlace::Next { deck: Deck::A }, set)
                })
            }),
            QueueAction::Last => resolved(resolve, |set| {
                changing(client, || insert_reply(client, QueuePlace::Last, set))
            }),
            QueueAction::Replace => resolved(resolve, |set| {
                changing(client, || replace_reply(client, set))
            }),
            QueueAction::Now => resolved(resolve, |set| play_now_reply(client, set)),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct QueueRequest {
    action: QueueAction,
    hashes: Vec<String>,
}

/// `POST /api/queue {action: "next"|"last"|"replace"|"now", hashes}`: the one route of every queue
/// action on a list of tracks. Every hash is resolved against the library's add set (any track the
/// library has, ADR-027 amendment 2026-11-17) before anything is sent.
/// - next: the set goes to the front of Up next, in the order given, in one atomic `QueueInsert`;
/// - last: the set goes to the end of Up next, in the order given, in one atomic `QueueInsert`;
/// - replace: the set becomes the whole of Up next, unconditionally (`/api/queue/edit` is the
///   guarded edit), in one atomic `QueueReplace`; the track that plays keeps playing;
/// - now: the set plays now, in one atomic `QueueNow`, whatever is loaded or previewing: a
///   deliberate click is honoured. One track keeps Up next; several tracks replace it and start a
///   new play session (ADR-017 amendment 2026-12-17).
///
/// Replies: 200 `{queued, queue}`, with `previous` (Up next as it was just before, for Undo) for
/// next, last and replace, and for `now` of several tracks (Restore; the cut track stays cut);
/// `now` of one track has none, it loses nothing; the
/// failure's status (409 refused, 502 an old node, 503/504 unreachable) with `{error, queued: 0}`
/// when playback refuses or cannot be reached
/// (every action is one atomic command, so Up next is then as it was; no 207); 422/503
/// when a hash can't be resolved (nothing sent); 400 without hashes; 422 for an unknown action.
pub async fn queue(State(state): State<Arc<AppState>>, Json(req): Json<QueueRequest>) -> Response {
    let hashes = match parse_hashes(req.hashes) {
        Ok(h) => h,
        Err(response) => return response,
    };
    let action = req.action;
    let resolver = Arc::clone(&state);
    respond(
        gw(&state, move |client| {
            action.run(client, || {
                resolve_for_playback(&resolver, &hashes).map(resolved_set)
            })
        })
        .await,
    )
}

#[derive(Debug, Deserialize)]
pub struct PlaylistQueueRequest {
    action: QueueAction,
}

/// 200 `{queued: 0, queue}`: there was nothing to queue, so Up next is as it was.
fn nothing_queued(client: &GatewayClient) -> Reply {
    batch_reply(client, 0, None)
}

/// The playlist `name` queued by `action` ([`entries_for_playback`], ADR-027 §10): its playable
/// entries get the action's treatment, as for a list of hashes; its unavailable entries are
/// skipped and reported (`skipped: [{position, error}]`, positions 0-based among the playlist's
/// entries; the browser adds 1 to show one), never failed on. With nothing playable nothing is
/// sent and the answer is 200 `{queued: 0, queue, skipped}`, whatever the action.
pub fn queue_playlist(client: &GatewayClient, name: &PlaylistName, action: QueueAction) -> Reply {
    let entries = match library(
        client,
        &LibraryRequest::PlaylistEntries { name: name.clone() },
    )
    .and_then(interpret_playlist_entries)
    {
        Ok(entries) => entries,
        Err(e) => return library_failed(&e),
    };
    let PlayableEntries { hashes, skipped } = entries_for_playback(&entries);
    let reply = match TrackSet::new(hashes) {
        Some(set) => action.run(client, || Ok(set)),
        None => nothing_queued(client),
    };
    with_field(reply, "skipped", skipped)
}

/// `POST /api/playlists/{name}/queue {action}`: [`queue_playlist`]. Replies are `POST /api/queue`'s
/// with `skipped` added. 404 for a missing playlist; 400 for a name no playlist can have (nothing
/// is sent); 422 for an unknown action.
pub async fn playlist_queue(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<PlaylistQueueRequest>,
) -> Response {
    queue_named_playlist(&state, &name, req.action).await
}

/// `action` on the playlist called `name` (from a path), over a blocking gateway connection:
/// what every route that queues a playlist answers with.
pub async fn queue_named_playlist(
    state: &Arc<AppState>,
    name: &str,
    action: QueueAction,
) -> Response {
    let name = match playlist_name(name) {
        Ok(n) => n,
        Err(response) => return response,
    };
    respond(gw(state, move |client| queue_playlist(client, &name, action)).await)
}

/// `POST /api/start`: start the queue, only when nothing is loaded; 409 otherwise.
pub async fn start(State(state): State<Arc<AppState>>) -> Response {
    respond(
        gw(&state, |client| {
            let now = match now_of(client) {
                Ok(now) => now,
                Err(failure) => return playback_failed(&failure),
            };
            match require_idle(now) {
                Ok(idle) => send_set_reply(client, &start_command(idle), 1),
                Err(Busy::Loaded(_)) => busy_reply(),
            }
        })
        .await,
    )
}

#[derive(Debug, Deserialize)]
pub struct EditRequest {
    /// The queue the caller's change was computed from.
    expect: Vec<String>,
    /// The queue to install.
    queue: Vec<String>,
}

/// `POST /api/queue/edit {expect, queue}`: replace Up next with `queue` if it still equals
/// `expect`; otherwise 409 `{error, queue: current}` and nothing is touched. A change answers 200
/// `{queue, previous}` (the queue it replaced, for Undo); an edit that leaves the queue as it is,
/// once the hashes are resolved, sends nothing and answers `{queue}` with no `previous`.
pub async fn queue_edit(
    State(state): State<Arc<AppState>>,
    Json(req): Json<EditRequest>,
) -> Response {
    let resolver = Arc::clone(&state);
    respond(
        gw(&state, move |client| {
            let queue = match queue_of(client) {
                Ok(q) => q,
                Err(failure) => return playback_failed(&failure),
            };
            let current = strings(&queue);
            if current != req.expect {
                return (
                    StatusCode::CONFLICT,
                    serde_json::json!({ "error": "stale", "queue": current }),
                );
            }
            let requested: Vec<ContentHash> = req.queue.into_iter().map(ContentHash::new).collect();
            let full = match resolve_for_queue_replace(&resolver, &queue, &requested) {
                Ok(full) => full,
                Err(reply) => return reply,
            };
            // Compared after resolution, so a short hash naming the same track is no change. An
            // edit that changes nothing writes nothing and has no `previous`: nothing to undo.
            let resolved: Vec<ContentHash> = full.iter().cloned().map(Into::into).collect();
            if resolved == queue {
                return (StatusCode::OK, serde_json::json!({ "queue": current }));
            }
            let entries = queue_entries(full);
            if let Err(failure) = send(client, &Command::QueueReplace { entries }) {
                return playback_failed(&failure);
            }
            match queue_of(client) {
                Ok(queue) => (
                    StatusCode::OK,
                    serde_json::json!({ "queue": strings(&queue), "previous": current }),
                ),
                Err(failure) => playback_failed(&failure),
            }
        })
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys_of(json: &serde_json::Value) -> Vec<String> {
        let mut keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }

    fn full_a() -> PlayRef {
        PlayRef::Track(
            CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", "a".repeat(64))))
                .unwrap(),
        )
    }

    /// Golden: `now` of a track is its bare hash, as before recordings could play; of a
    /// recording, the object naming it, passed through as playback said it (ADR-065 §4).
    #[test]
    fn now_is_the_bare_hash_of_a_track_and_names_a_recording() {
        let player = |now| ApiPlayer {
            state: PlayerState::Playing,
            now: Some(now),
            queue: vec![],
            output: None,
            muted: None,
            position_ms: None,
            duration_ms: None,
            preview: None,
            recording: None,
            recording_error: None,
        };
        let json = serde_json::to_value(player(full_a())).unwrap();
        assert_eq!(json["now"], json!(format!("sha256:{}", "a".repeat(64))));
        let recording = PlayRef::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap());
        let json = serde_json::to_value(player(recording)).unwrap();
        assert_eq!(
            json["now"],
            json!({"recording": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9"})
        );
    }

    #[test]
    fn player_json_has_exactly_the_documented_keys() {
        let p = ApiPlayer {
            state: PlayerState::Paused,
            now: Some(full_a()),
            queue: vec!["sha256:b".into()],
            output: Some(OutputHealth::Running),
            muted: Some(true),
            position_ms: Some(1500),
            duration_ms: Some(200_000),
            preview: Some(ApiPreview {
                back_to: Some("sha256:c".into()),
                back_at_ms: Some(151_000),
                back_transport: Some(PlayerState::Playing),
            }),
            recording: None,
            recording_error: None,
        };
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(
            keys_of(&json),
            [
                "duration_ms",
                "muted",
                "now",
                "output",
                "position_ms",
                "preview",
                "queue",
                "recording",
                "recording_error",
                "state"
            ]
        );
        assert_eq!(json["state"], "paused");
        assert_eq!(json["queue"][0], "sha256:b");
        assert_eq!(json["output"], "running");
        assert_eq!(json["muted"], true);
        assert_eq!(json["position_ms"], 1500);
        assert_eq!(
            keys_of(&json["preview"]),
            ["back_at_ms", "back_to", "back_transport"]
        );
        assert_eq!(json["preview"]["back_transport"], "playing");
    }

    #[test]
    fn a_preview_over_nothing_goes_back_to_nothing() {
        let status = PreviewStatus { back_to: None };
        let json = serde_json::to_value(ApiPreview::from(status)).unwrap();
        assert_eq!(
            json,
            json!({"back_to": null, "back_at_ms": null, "back_transport": null})
        );
    }

    #[test]
    fn idle_player_has_null_now_and_every_state_is_lowercase() {
        let p = ApiPlayer {
            state: PlayerState::Idle,
            now: None,
            queue: vec![],
            output: None,
            muted: None,
            position_ms: None,
            duration_ms: None,
            preview: None,
            recording: None,
            recording_error: None,
        };
        let json = serde_json::to_value(&p).unwrap();
        assert!(json["now"].is_null());
        assert!(json["preview"].is_null());
        for (s, want) in [
            (PlayerState::Idle, "idle"),
            (PlayerState::Playing, "playing"),
            (PlayerState::Paused, "paused"),
        ] {
            assert_eq!(serde_json::to_value(s).unwrap(), want);
        }
    }

    fn hash(s: &str) -> ContentHash {
        ContentHash::new(s)
    }

    /// The track `s` (a full hash) as what is audible.
    fn item(s: &str) -> PlayRef {
        PlayRef::Track(CanonicalHash::try_from(hash(s)).unwrap())
    }

    // ---- handlers, against a fake gateway ----

    use crate::test_support::{
        body_json, described, library_ok, playback_err, playback_ok, send_get, send_post_json,
        test_app_with, track_not_found, track_ok, FakeGateway,
    };
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{CanonicalHash, EntryError, PlaylistEntry};
    use media_protocol::{Held, PositionMs, Transport};
    use serde_json::json;

    fn track_entry(full: &str) -> PlaylistEntry {
        PlaylistEntry::Track {
            hash: CanonicalHash::try_from(ContentHash::new(full)).unwrap(),
        }
    }

    fn unresolved_entry(token: &str) -> PlaylistEntry {
        PlaylistEntry::Unresolved {
            error: EntryError::Unknown {
                hash: ContentHash::new(token),
            },
        }
    }

    // Playback holds only full hashes, so the handlers are given full ones.
    const A: &str = concat!(
        "sha256:",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    const B: &str = concat!(
        "sha256:",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
    );
    const C: &str = concat!(
        "sha256:",
        "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
    );
    const X: &str = concat!(
        "sha256:",
        "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
    );
    /// The fake library knows `A`, `B` and `C` (and `SHORT_A`), not `X`. A prefix it resolves to
    /// `A`:
    const SHORT_A: &str = "sha256:aaaa";

    #[test]
    fn the_test_hashes_are_canonical() {
        for h in [A, B, C, X, STALE_A] {
            assert!(
                library_ipc_client::CanonicalHash::try_from(ContentHash::new(h)).is_ok(),
                "{h}"
            );
        }
    }

    /// `now` audible at 1 s of a 200 s track, `transport` playing or paused, and `preview` if it
    /// is a preview.
    fn loaded(now: &str, transport: Transport, preview: Option<PreviewStatus>) -> TransportStatus {
        TransportStatus::Loaded {
            transport,
            now: item(now),
            position_ms: Some(PositionMs::new(1_000)),
            duration_ms: Some(PositionMs::new(200_000)),
            preview,
        }
    }

    /// A playback service with `now` loaded and `queue` queued; everything else succeeds, except
    /// commands for which `fails` returns true. Its library knows `SHORT_A` (it is `A`) and
    /// nothing else; the output answers unknown.
    fn playback_script(
        now: Option<&'static str>,
        queue: &'static [&'static str],
        fails: fn(&Command) -> bool,
    ) -> FakeGateway {
        playback_script_with_output(now, queue, fails, None)
    }

    /// As `playback_script`, with `GetOutputStatus` answering `output`.
    fn playback_script_with_output(
        now: Option<&'static str>,
        queue: &'static [&'static str],
        fails: fn(&Command) -> bool,
        output: Option<OutputHealth>,
    ) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Playback { request } if fails(request) => playback_err("boom"),
            GatewayRequest::Playback {
                request: Command::NowPlaying,
            } => playback_ok(Some(ResponseData::NowPlaying(now.map(item)))),
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_ok(Some(ResponseData::Transport(
                now.map_or(TransportStatus::Idle, |now| {
                    loaded(now, Transport::Playing, None)
                }),
            ))),
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(
                queue.iter().map(|h| hash(h)).collect(),
            ))),
            GatewayRequest::Playback {
                request: Command::GetOutputStatus,
            } => playback_ok(Some(ResponseData::OutputStatus(output))),
            GatewayRequest::Playback {
                request: Command::SetMute { muted },
            } => playback_ok(Some(ResponseData::Muted(Some(*muted)))),
            GatewayRequest::Playback { .. } => playback_ok(None),
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistEntries { name },
            } => library_ok(match name.as_str() {
                "set" => LibraryResponse::PlaylistEntries(vec![
                    track_entry(A),
                    unresolved_entry("dead"),
                    track_entry(B),
                ]),
                "holes" => LibraryResponse::PlaylistEntries(vec![
                    unresolved_entry("dead"),
                    track_entry(A),
                    unresolved_entry("beef"),
                    track_entry(B),
                ]),
                "gone" => LibraryResponse::PlaylistEntries(vec![unresolved_entry("dead")]),
                other => {
                    LibraryResponse::Error(library_ipc_client::ProtocolError::PlaylistNotFound {
                        name: other.to_owned(),
                    })
                }
            }),
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => match known_track(hash) {
                Some(full) => track_ok(full),
                None => track_not_found(hash.as_str()),
            },
            GatewayRequest::Library {
                request: LibraryRequest::ResolveTracks { hashes },
            } => library_ok(LibraryResponse::TracksResolved(
                hashes
                    .iter()
                    .map(|hash| match known_track(hash) {
                        Some(full) => track_entry(full),
                        None => unresolved_entry(hash.as_str()),
                    })
                    .collect(),
            )),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    /// The full hash of the track the fake library knows as `hash`: `SHORT_A` is `A`; `A`, `B`
    /// and `C` are themselves.
    fn known_track(hash: &ContentHash) -> Option<&'static str> {
        match hash.as_str() {
            SHORT_A => Some(A),
            h => [A, B, C].into_iter().find(|known| *known == h),
        }
    }

    fn never(_: &Command) -> bool {
        false
    }

    /// `action` ("next", "last", "replace" or "now") on `hashes`, through `POST /api/queue`.
    async fn queue_call(
        gw: &FakeGateway,
        action: &str,
        hashes: serde_json::Value,
    ) -> axum::response::Response {
        send_post_json(
            test_app_with(gw.addr()),
            "/api/queue",
            &json!({"action": action, "hashes": hashes}),
        )
        .await
    }

    /// A playback whose Up next is `before` until a `QueueNow` arrives and `after` from then on;
    /// the first `QueueList` is refused when `first_list_fails`.
    fn playback_playing_now(
        before: &'static [&'static str],
        after: &'static [&'static str],
        first_list_fails: bool,
    ) -> FakeGateway {
        let (mut played, mut failed_once) = (false, false);
        FakeGateway::start(move |req| match req {
            GatewayRequest::Playback {
                request: Command::QueueNow { .. },
            } => {
                played = true;
                playback_ok(None)
            }
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => {
                if first_list_fails && !std::mem::replace(&mut failed_once, true) {
                    return playback_err("boom");
                }
                let queue = if played { after } else { before };
                playback_ok(Some(ResponseData::Queue(
                    queue.iter().map(|h| hash(h)).collect(),
                )))
            }
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => track_ok(hash.as_str()),
            _ => playback_ok(None),
        })
    }

    #[tokio::test]
    async fn play_now_of_a_set_replaces_up_next_in_one_command_and_answers_what_it_replaced() {
        let gw = playback_playing_now(&[A, B, C], &[B], false);
        let res = queue_call(&gw, "now", json!([A, B])).await;
        assert_eq!(res.status(), StatusCode::OK);
        // `previous` is Up next as it was, read just before, for Restore.
        assert_eq!(
            body_json(res).await,
            json!({"queued": 2, "queue": [B], "previous": [A, B, C]})
        );
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("play_now_replace {A},{B}"),
                "list".into()
            ]
        );
    }

    #[tokio::test]
    async fn play_now_that_an_old_playback_answered_by_keeping_up_next_has_no_previous() {
        // The old node kept Up next (A, B, C) behind the set: nothing was replaced.
        let gw = playback_playing_now(&[C], &[B, C], false);
        let res = queue_call(&gw, "now", json!([A, B])).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queue"], json!([B, C]));
        assert!(body.get("previous").is_none(), "{body}");
    }

    #[tokio::test]
    async fn play_now_of_a_set_is_sent_even_when_up_next_cannot_be_read_first() {
        let gw = playback_playing_now(&[C], &[B], true);
        let res = queue_call(&gw, "now", json!([A, B])).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queue"], json!([B]));
        assert!(body.get("previous").is_none(), "{body}");
        assert!(described(&gw)
            .iter()
            .any(|c| c == &format!("play_now_replace {A},{B}")));
    }

    #[tokio::test]
    async fn play_now_of_a_single_track_keeps_up_next_and_has_no_previous() {
        let gw = playback_script(Some(X), &[B, C], never);
        let res = queue_call(&gw, "now", json!([A])).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(body_json(res).await.get("previous").is_none());
        assert_eq!(described(&gw), [format!("play_now {A}"), "list".into()]);
    }

    #[tokio::test]
    async fn play_now_of_a_set_that_playback_refuses_has_no_previous() {
        let gw = playback_script(Some(X), &[C], |c| matches!(c, Command::QueueNow { .. }));
        let res = queue_call(&gw, "now", json!([A, B])).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert!(body_json(res).await.get("previous").is_none());
    }

    #[tokio::test]
    async fn play_now_while_previewing_plays_the_set() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_ok(Some(ResponseData::Transport(loaded(
                X,
                Transport::Playing,
                Some(PreviewStatus { back_to: None }),
            )))),
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(vec![hash(B)]))),
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => track_ok(hash.as_str()),
            _ => playback_ok(None),
        });
        let res = queue_call(&gw, "now", json!([A])).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(described(&gw), [format!("play_now {A}"), "list".into()]);
    }

    #[tokio::test]
    async fn start_while_something_is_loaded_is_409_and_sends_nothing_else() {
        let gw = playback_script(Some(X), &[A], never);
        let res = send_post_json(test_app_with(gw.addr()), "/api/start", &json!({})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_json(res).await,
            json!({"error": "busy", "reason": "busy"})
        );
        assert_eq!(described(&gw), ["now"]);
    }

    #[tokio::test]
    async fn an_unintelligible_now_playing_answer_does_not_pass_the_guard() {
        let gw = FakeGateway::start(|_| playback_ok(None));
        let res = send_post_json(test_app_with(gw.addr()), "/api/start", &json!({})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(described(&gw), ["now"]);
    }

    #[tokio::test]
    async fn play_now_when_idle_sends_the_set_in_one_command() {
        let gw = playback_playing_now(&[], &[B, C], false);
        let res = queue_call(&gw, "now", json!([A, B, C])).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queue"], json!([B, C]));
        assert_eq!(body["previous"], json!([]));
        assert_eq!(body["queued"], 3);
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("play_now_replace {A},{B},{C}"),
                "list".into()
            ]
        );
    }

    #[tokio::test]
    async fn play_now_that_playback_refuses_is_409_and_changes_nothing() {
        let gw = playback_script(None, &[A], |c| matches!(c, Command::QueueNow { .. }));
        let res = queue_call(&gw, "now", json!([A])).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await, json!({"error": "boom", "queued": 0}));
    }

    #[tokio::test]
    async fn pause_sends_pause_and_answers_with_what_the_transport_says() {
        let gw = playback_script(Some(X), &[A], never);
        let res = send_post_json(test_app_with(gw.addr()), "/api/pause", &json!({})).await;
        assert_eq!(res.status(), StatusCode::OK);
        // The fake transport says playing whatever was sent: the console reports the node's
        // answer and keeps no memory of its own.
        assert_eq!(
            body_json(res).await,
            json!({
                "state": "playing", "now": X, "queue": [A], "output": null, "muted": null,
                "position_ms": 1000, "duration_ms": 200_000, "preview": null, "recording": null,
                "recording_error": null
            })
        );
        assert!(gw
            .commands()
            .iter()
            .any(|c| matches!(c, Command::Pause { deck: Deck::A })));
    }

    #[tokio::test]
    async fn resume_sends_resume() {
        let gw = playback_script(Some(X), &[], never);
        let res = send_post_json(test_app_with(gw.addr()), "/api/resume", &json!({})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(gw
            .commands()
            .iter()
            .any(|c| matches!(c, Command::Resume { deck: Deck::A })));
    }

    #[tokio::test]
    async fn a_refused_pause_is_409_with_playbacks_words() {
        let gw = playback_script(Some(X), &[], |c| matches!(c, Command::Pause { .. }));
        let res = send_post_json(test_app_with(gw.addr()), "/api/pause", &json!({})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await, json!({"error": "boom"}));
    }

    /// A resume the audio source refused reaches the page as playback's refusal (#310).
    #[tokio::test]
    async fn a_refused_resume_is_409_with_playbacks_words() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::Resume { .. },
            } => playback_err("nothing loaded"),
            _ => playback_ok(None),
        });
        let res = send_post_json(test_app_with(gw.addr()), "/api/resume", &json!({})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await, json!({"error": "nothing loaded"}));
    }

    #[tokio::test]
    async fn an_unreadable_pause_answer_is_502() {
        let gw = FakeGateway::start_unreadable_when(
            |req| {
                matches!(
                    req,
                    GatewayRequest::Playback {
                        request: Command::Pause { .. }
                    }
                )
            },
            |_| playback_ok(None),
        );
        let res = send_post_json(test_app_with(gw.addr()), "/api/pause", &json!({})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn start_when_idle_sends_play_queue() {
        let gw = playback_script(None, &[A], never);
        let res = send_post_json(test_app_with(gw.addr()), "/api/start", &json!({})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(described(&gw), ["now", "play", "list"]);
    }

    #[tokio::test]
    async fn queue_next_sends_the_set_in_one_command() {
        let gw = playback_script(Some(X), &[A, B], never);
        let res = queue_call(&gw, "next", json!([A, B])).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queue"], json!([A, B]));
        assert_eq!(
            described(&gw),
            ["list", &format!("insert_next {A},{B}"), "list"]
        );
        // Every hash is resolved by the library, full ones too (no pass-through).
        let looked_up: Vec<String> = gw
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                GatewayRequest::Library {
                    request: LibraryRequest::GetTrack { hash },
                } => Some(hash.as_str().to_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(looked_up, [A, B]);
    }

    #[tokio::test]
    async fn a_full_hash_the_library_does_not_know_is_422_and_nothing_is_sent() {
        // X is a well-formed full hash, but the library has no such track.
        let gw = playback_script(Some(X), &[], never);
        let res = queue_call(&gw, "next", json!([A, X])).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body_json(res).await["error"].as_str().unwrap().contains(X));
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn queue_next_resolves_a_short_hash_and_sends_the_full_one() {
        let gw = playback_script(Some(X), &[A], never);
        let res = queue_call(&gw, "next", json!([SHORT_A])).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            described(&gw),
            ["list", &format!("insert_next {A}"), "list"]
        );
    }

    #[tokio::test]
    async fn every_action_resolves_short_hashes() {
        let gw = playback_script(None, &[A], never);
        for action in ["last", "now", "replace"] {
            let res = queue_call(&gw, action, json!([SHORT_A])).await;
            assert_eq!(res.status(), StatusCode::OK, "{action}");
        }
        let sent: Vec<String> = described(&gw)
            .into_iter()
            .filter(|c| {
                ["insert_last", "play_now", "replace"]
                    .iter()
                    .any(|verb| c.starts_with(verb))
            })
            .collect();
        assert_eq!(
            sent,
            [
                format!("insert_last {A}"),
                format!("play_now {A}"),
                format!("replace {A}")
            ]
        );
    }

    #[tokio::test]
    async fn an_unknown_hash_is_422_naming_it_and_nothing_is_sent() {
        // The unknown hash sits in the middle, so every route (including the reversed ones)
        // would have sent a resolved neighbour before reaching it if it did not resolve first.
        for (action, playback) in [
            ("next", Vec::<String>::new()),
            ("last", vec![]),
            ("replace", vec![]),
            ("now", vec![]),
        ] {
            let gw = playback_script(None, &[], never);
            let res = queue_call(&gw, action, json!([A, "sha256:dead", B])).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{action}");
            let body = body_json(res).await;
            assert!(
                body["error"].as_str().unwrap().contains("sha256:dead"),
                "{action}: {body}"
            );
            assert_eq!(described(&gw), playback, "{action}");
        }
    }

    #[tokio::test]
    async fn a_library_failing_behind_the_gateway_is_502_on_an_api_route_and_nothing_is_sent() {
        // A gateway error other than its "library service unreachable" is a lasting fault: 502,
        // the one policy of `library_failure_status`.
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library { .. } => GatewayResponse::Error {
                message: "library unavailable".into(),
            },
            _ => playback_ok(None),
        });
        let res = queue_call(&gw, "next", json!([SHORT_A])).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn an_unreadable_library_answer_is_502_on_an_api_route_and_nothing_is_sent() {
        let gw = FakeGateway::start_unreadable_when(
            |req| matches!(req, GatewayRequest::Library { .. }),
            |_| playback_ok(None),
        );
        let res = queue_call(&gw, "next", json!([SHORT_A])).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn a_refused_queue_insert_is_409_with_nothing_queued_and_never_207() {
        // One command for the whole set: a refusal changes nothing, so there is no partial path.
        for action in ["next", "last"] {
            let gw = playback_script(None, &[], |c| matches!(c, Command::QueueInsert { .. }));
            let res = queue_call(&gw, action, json!([A, B, C])).await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{action}");
            let body = body_json(res).await;
            assert_eq!(body["queued"], 0, "{action}");
            assert_eq!(body["error"], "boom", "{action}");
            assert_eq!(gw.commands().len(), 2, "{action}: list, then one insert");
        }
    }

    #[tokio::test]
    async fn an_old_node_that_does_not_know_queue_insert_is_told_to_upgrade_never_retried() {
        // An old gateway drops the variant at its envelope; an old playback behind a new gateway
        // refuses it as an invalid command. Both are the ADR-016 §5 upgrade message, 502.
        for answer in [
            GatewayResponse::Error {
                message: "Invalid request: unknown variant `queue_insert`, expected one of".into(),
            },
            playback_err("invalid command: unknown variant `queue_insert`, expected one of"),
        ] {
            let gw = FakeGateway::start(move |req| match req {
                GatewayRequest::Playback {
                    request: Command::QueueList,
                } => playback_ok(Some(ResponseData::Queue(vec![]))),
                GatewayRequest::Playback { .. } => answer.clone(),
                GatewayRequest::Library {
                    request: LibraryRequest::GetTrack { hash },
                } => track_ok(hash.as_str()),
                other => GatewayResponse::Error {
                    message: format!("unexpected {other:?}"),
                },
            });
            let res = queue_call(&gw, "last", json!([A])).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
            let body = body_json(res).await;
            assert_eq!(
                body["error"],
                mdma_client::upgrade_node_text("console"),
                "{body}"
            );
            assert_eq!(body["queued"], 0);
            assert_eq!(
                described(&gw),
                ["list", &format!("insert_last {A}")],
                "no fallback to the old commands"
            );
        }
    }

    #[tokio::test]
    async fn queue_last_appends_in_order_in_one_command() {
        let gw = playback_script(Some(X), &[A, B], never);
        let res = queue_call(&gw, "last", json!([A, B])).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            described(&gw),
            ["list", &format!("insert_last {A},{B}"), "list"]
        );
    }

    #[tokio::test]
    async fn an_empty_set_is_a_400_and_sends_nothing() {
        // Idle or loaded alike.
        for now in [None, Some(X)] {
            let gw = playback_script(now, &[], never);
            for action in ["next", "last", "replace", "now"] {
                let res = queue_call(&gw, action, json!([])).await;
                assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{action} {now:?}");
            }
            assert!(gw.commands().is_empty(), "{now:?}");
        }
    }

    #[tokio::test]
    async fn an_unknown_action_is_422_and_sends_nothing() {
        let gw = playback_script(None, &[], never);
        let res = queue_call(&gw, "explode", json!([A])).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn undo_gets_the_queue_read_just_before_the_change() {
        // The queue the console reads is the queue the change replaced, whatever the browser held.
        // (A play now of one track has none: it loses nothing.)
        for action in ["next", "last", "replace"] {
            let gw = playback_script(None, &[C], never);
            let res = queue_call(&gw, action, json!([A])).await;
            assert_eq!(res.status(), StatusCode::OK, "{action}");
            assert_eq!(body_json(res).await["previous"], json!([C]), "{action}");
            let sent = described(&gw);
            let first_change = sent
                .iter()
                .position(|c| {
                    ["insert_next", "insert_last", "replace"]
                        .iter()
                        .any(|v| c.starts_with(v))
                })
                .unwrap();
            assert_eq!(sent[first_change - 1], "list", "{action}: {sent:?}");
        }
    }

    #[tokio::test]
    async fn queue_edit_with_a_stale_expectation_is_409_and_replaces_nothing() {
        let gw = playback_script(Some(X), &[B], never);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [A, B], "queue": [B, A]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["queue"], json!([B]));
        assert_eq!(described(&gw), ["list"]);
    }

    #[tokio::test]
    async fn queue_edit_with_a_matching_expectation_replaces_the_queue() {
        let gw = playback_script(Some(X), &[A, B], never);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [A, B], "queue": [B]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(described(&gw), ["list", &format!("replace {B}"), "list"]);
        // The fake playback lists the same scripted queue after the replace; `previous` is the
        // queue the edit replaced.
        assert_eq!(
            body_json(res).await,
            json!({"queue": [A, B], "previous": [A, B]})
        );
    }

    #[tokio::test]
    async fn an_identity_queue_edit_sends_no_replace_and_has_no_previous() {
        // The second case names the same track by a short hash: equal after resolution.
        for requested in [json!([A, B]), json!([SHORT_A, B])] {
            let gw = playback_script(Some(X), &[A, B], never);
            let res = send_post_json(
                test_app_with(gw.addr()),
                "/api/queue/edit",
                &json!({"expect": [A, B], "queue": requested.clone()}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::OK);
            assert_eq!(body_json(res).await, json!({"queue": [A, B]}));
            assert_eq!(described(&gw), ["list"], "{requested}");
        }
    }

    #[tokio::test]
    async fn queue_edit_resolves_a_short_hash() {
        let gw = playback_script(Some(X), &[B], never);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [B], "queue": [SHORT_A, B]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            described(&gw),
            ["list", &format!("replace {A},{B}"), "list"]
        );
    }

    #[tokio::test]
    async fn queue_edit_with_an_unknown_hash_is_422_and_replaces_nothing() {
        let gw = playback_script(Some(X), &[B], never);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [B], "queue": [B, "sha256:dead"]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body_json(res).await["error"]
            .as_str()
            .unwrap()
            .contains("sha256:dead"));
        assert_eq!(described(&gw), ["list"]);
    }

    /// The queue holds an entry the library does not know (`X`): it may stay, a new unknown one
    /// may not. The edit resolves against the live queue, not an empty one.
    #[tokio::test]
    async fn queue_edit_keeps_a_queued_entry_the_library_does_not_know() {
        let gw = playback_script(Some(A), &[X], never);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [X], "queue": [X, A]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            described(&gw),
            ["list", &format!("replace {X},{A}"), "list"]
        );
    }

    /// A queued entry that starts like `SHORT_A` but is another track than the library's `A`.
    const STALE_A: &str = concat!(
        "sha256:",
        "aaaabbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
    );

    #[tokio::test]
    async fn queue_edit_with_a_prefix_naming_different_tracks_in_queue_and_library_is_422() {
        let gw = playback_script(Some(X), &[STALE_A], never);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [STALE_A], "queue": [SHORT_A]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(described(&gw), ["list"]);
    }

    #[tokio::test]
    async fn queue_edit_whose_replace_playback_refuses_is_409() {
        let gw = playback_script(Some(X), &[A], |c| matches!(c, Command::QueueReplace { .. }));
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [A], "queue": [B]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await, json!({"error": "boom"}));
    }

    #[tokio::test]
    async fn queue_edit_with_an_unreadable_queue_read_is_502_and_sends_nothing() {
        let gw = FakeGateway::start_unreadable_when(
            |req| {
                matches!(
                    req,
                    GatewayRequest::Playback {
                        request: Command::QueueList
                    }
                )
            },
            |_| playback_ok(None),
        );
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": [A], "queue": [B]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        // Only the read that could not be understood.
        assert_eq!(described(&gw), ["list"]);
    }

    /// The library requests `gw` received.
    fn library_requests(gw: &FakeGateway) -> Vec<LibraryRequest> {
        gw.requests()
            .into_iter()
            .filter_map(|req| match req {
                GatewayRequest::Library { request } => Some(request),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn moving_one_row_of_a_967_row_queue_asks_the_library_once() {
        let queue: Vec<String> = (0..967).map(|i| format!("sha256:{i:064x}")).collect();
        let listed = queue.clone();
        let gw = FakeGateway::start(move |req| match req {
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(
                listed.iter().map(|h| hash(h)).collect(),
            ))),
            GatewayRequest::Library {
                request: LibraryRequest::ResolveTracks { hashes },
            } => library_ok(LibraryResponse::TracksResolved(
                hashes.iter().map(|h| track_entry(h.as_str())).collect(),
            )),
            GatewayRequest::Playback { .. } => playback_ok(None),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let mut moved = queue.clone();
        let row = moved.remove(500);
        moved.insert(3, row);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/queue/edit",
            &json!({"expect": queue, "queue": moved}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let asked = library_requests(&gw);
        assert_eq!(asked.len(), 1, "one library request, not one per row");
        assert!(
            matches!(&asked[0], LibraryRequest::ResolveTracks { hashes } if hashes.len() == 967),
            "{:?}",
            asked[0]
        );
        assert_eq!(
            described(&gw),
            ["list", &format!("replace {}", moved.join(",")), "list"]
        );
    }

    /// A node that predates `ResolveTracks` refuses it, through the gateway or the library: the
    /// edit fails as a 502, replaces nothing, and never falls back to a lookup per row.
    #[tokio::test]
    async fn queue_edit_against_a_node_without_resolve_tracks_is_502_with_no_fallback() {
        let refusals: [fn() -> GatewayResponse; 2] = [
            || GatewayResponse::invalid_request("unknown variant `ResolveTracks`"),
            || {
                library_ok(LibraryResponse::Error(
                    library_ipc_client::ProtocolError::InvalidRequest {
                        message: "unknown variant `ResolveTracks`".to_string(),
                    },
                ))
            },
        ];
        for refusal in refusals {
            let gw = FakeGateway::start(move |req| match req {
                GatewayRequest::Playback {
                    request: Command::QueueList,
                } => playback_ok(Some(ResponseData::Queue(vec![hash(A)]))),
                GatewayRequest::Library {
                    request: LibraryRequest::GetTrack { hash },
                } => track_ok(hash.as_str()),
                GatewayRequest::Library { .. } => refusal(),
                _ => playback_ok(None),
            });
            let res = send_post_json(
                test_app_with(gw.addr()),
                "/api/queue/edit",
                &json!({"expect": [A], "queue": [B, A]}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
            let asked = library_requests(&gw);
            assert_eq!(asked.len(), 1, "{asked:?}");
            assert!(matches!(asked[0], LibraryRequest::ResolveTracks { .. }));
            assert_eq!(described(&gw), ["list"]);
        }
    }

    #[tokio::test]
    async fn player_reports_state_now_and_queue() {
        let gw = playback_script(Some(X), &[A], never);
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "state": "playing", "now": X, "queue": [A], "output": null, "muted": null,
                "position_ms": 1000, "duration_ms": 200_000, "preview": null, "recording": null,
                "recording_error": null
            })
        );

        let idle = playback_script(None, &[], never);
        let res = send_get(test_app_with(idle.addr()), "/api/player", None).await;
        assert_eq!(
            body_json(res).await,
            json!({
                "state": "idle", "now": null, "queue": [], "output": null, "muted": null,
                "position_ms": null, "duration_ms": null, "preview": null, "recording": null,
                "recording_error": null
            })
        );
    }

    /// A playback service whose transport is `transport`, and nothing queued.
    fn transport_script(transport: TransportStatus) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_ok(Some(ResponseData::Transport(transport.clone()))),
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(vec![]))),
            _ => playback_ok(None),
        })
    }

    #[tokio::test]
    async fn a_paused_track_is_reported_paused_by_the_transport_not_guessed() {
        let gw = transport_script(loaded(A, Transport::Paused, None));
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(body_json(res).await["state"], "paused");
    }

    #[tokio::test]
    async fn a_preview_is_reported_with_what_it_goes_back_to() {
        let held = Held {
            hash: hash(B),
            at: PositionMs::new(151_000),
            transport: Transport::Paused,
        };
        let gw = transport_script(loaded(
            A,
            Transport::Playing,
            Some(PreviewStatus {
                back_to: Some(held),
            }),
        ));
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        let body = body_json(res).await;
        assert_eq!(body["now"], A);
        assert_eq!(
            body["preview"],
            json!({"back_to": B, "back_at_ms": 151_000, "back_transport": "paused"})
        );
    }

    #[tokio::test]
    async fn a_preview_over_nothing_has_no_back_to() {
        let gw = transport_script(loaded(
            A,
            Transport::Playing,
            Some(PreviewStatus { back_to: None }),
        ));
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(
            body_json(res).await["preview"],
            json!({"back_to": null, "back_at_ms": null, "back_transport": null})
        );
    }

    #[tokio::test]
    async fn a_position_the_source_cannot_say_is_null() {
        let gw = transport_script(TransportStatus::Loaded {
            transport: Transport::Playing,
            now: item(A),
            position_ms: None,
            duration_ms: None,
            preview: None,
        });
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        let body = body_json(res).await;
        assert!(body["position_ms"].is_null());
        assert!(body["duration_ms"].is_null());
    }

    #[tokio::test]
    async fn a_node_that_does_not_know_get_transport_is_502() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_err("invalid command: unknown variant `get_transport`, expected one of"),
            _ => playback_ok(None),
        });
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn a_get_transport_that_playback_refuses_is_409() {
        let gw = playback_script(Some(X), &[], |c| matches!(c, Command::GetTransport { .. }));
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
    }

    // ---- preview ----

    /// `POST /api/preview` with `body`.
    async fn preview_call(gw: &FakeGateway, body: serde_json::Value) -> axum::response::Response {
        send_post_json(test_app_with(gw.addr()), "/api/preview", &body).await
    }

    #[tokio::test]
    async fn previewing_resolves_the_hash_sends_preview_on_deck_a_and_answers_like_the_player() {
        let gw = playback_script(Some(A), &[B], never);
        let res = preview_call(&gw, json!({"hash": SHORT_A})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["now"], A);
        assert_eq!(body["queue"], json!([B]));
        let previews: Vec<_> = gw
            .commands()
            .into_iter()
            .filter(|c| matches!(c, Command::Preview { .. }))
            .collect();
        assert!(
            matches!(&previews[..], [Command::Preview { deck: Deck::A, hash, from_ms: None, click: None }] if hash.as_str() == A),
            "{previews:?}"
        );
    }

    #[tokio::test]
    async fn previewing_from_a_position_sends_it_with_the_preview() {
        let gw = playback_script(Some(A), &[], never);
        let res = preview_call(&gw, json!({"hash": SHORT_A, "from_ms": 30_000})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let previews: Vec<_> = gw
            .commands()
            .into_iter()
            .filter(|c| matches!(c, Command::Preview { .. }))
            .collect();
        assert!(
            matches!(&previews[..], [Command::Preview { from_ms: Some(p), .. }] if *p == PositionMs::new(30_000)),
            "{previews:?}"
        );
    }

    /// The `Preview` commands the node received.
    fn previews(gw: &FakeGateway) -> Vec<Command> {
        gw.commands()
            .into_iter()
            .filter(|c| matches!(c, Command::Preview { .. }))
            .collect()
    }

    #[tokio::test]
    async fn previewing_with_a_click_sends_the_tracks_grid_with_the_preview() {
        // 120 BPM from 100 ms, in 4/4.
        let gw = seek_script(true, Some(grid()));
        let res = preview_call(&gw, json!({"hash": A, "from_ms": 30_000, "click": true})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let sent = previews(&gw);
        assert!(
            matches!(
                &sent[..],
                [Command::Preview { click: Some(c), from_ms: Some(_), .. }]
                    if *c == Click::try_new(100, 12_000, 4).unwrap()
            ),
            "{sent:?}"
        );
    }

    #[tokio::test]
    async fn previewing_with_a_click_on_a_track_without_a_grid_is_422_and_sends_nothing() {
        let gw = seek_script(true, None);
        let res = preview_call(&gw, json!({"hash": A, "click": true})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body_json(res).await["error"]
            .as_str()
            .unwrap()
            .contains("beat grid"));
        assert!(previews(&gw).is_empty());
    }

    #[tokio::test]
    async fn previewing_without_asking_for_a_click_sends_none_whatever_the_grid() {
        let gw = seek_script(true, Some(grid()));
        for body in [json!({"hash": A}), json!({"hash": A, "click": false})] {
            let res = preview_call(&gw, body).await;
            assert_eq!(res.status(), StatusCode::OK);
        }
        let sent = previews(&gw);
        assert_eq!(sent.len(), 2);
        assert!(
            sent.iter()
                .all(|c| matches!(c, Command::Preview { click: None, .. })),
            "{sent:?}"
        );
    }

    #[tokio::test]
    async fn a_click_that_is_not_a_boolean_is_refused_and_sends_nothing() {
        let gw = seek_script(true, Some(grid()));
        let res = preview_call(&gw, json!({"hash": A, "click": "yes"})).await;
        assert!(res.status().is_client_error(), "{}", res.status());
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn a_start_that_is_no_position_is_refused_and_sends_nothing() {
        let gw = playback_script(Some(A), &[], never);
        for from_ms in [json!(-1), json!("soon"), json!(1.5)] {
            let res = preview_call(&gw, json!({"hash": SHORT_A, "from_ms": from_ms})).await;
            assert!(
                res.status().is_client_error(),
                "{from_ms}: {}",
                res.status()
            );
        }
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn previewing_without_a_hash_is_400_and_sends_nothing() {
        let gw = playback_script(Some(X), &[], never);
        for body in [json!({}), json!({"hash": null})] {
            let res = preview_call(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(
                body_json(res).await["error"],
                "give a hash or a recording",
                "{body}"
            );
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn previewing_an_unknown_hash_is_422_and_sends_nothing_to_playback() {
        let gw = playback_script(Some(A), &[], never);
        let res = preview_call(&gw, json!({"hash": X})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body_json(res).await["error"].as_str().unwrap().contains(X));
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn a_preview_playback_refuses_is_409_with_its_words() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::Preview { .. },
            } => playback_err("Cannot preview: the source does not say where the playing track is"),
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => track_ok(hash.as_str()),
            _ => playback_ok(None),
        });
        let res = preview_call(&gw, json!({"hash": A})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_json(res).await,
            json!({"error": "Cannot preview: the source does not say where the playing track is"})
        );
    }

    #[tokio::test]
    async fn a_gateway_that_does_not_know_preview_is_502() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::Preview { .. },
            } => GatewayResponse::Error {
                message: "unknown command".into(),
            },
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => track_ok(hash.as_str()),
            _ => playback_ok(None),
        });
        let res = preview_call(&gw, json!({"hash": A})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn a_preview_answer_that_cannot_be_read_is_502() {
        let gw = FakeGateway::start_unreadable_when(
            |req| {
                matches!(
                    req,
                    GatewayRequest::Playback {
                        request: Command::Preview { .. }
                    }
                )
            },
            |req| match req {
                GatewayRequest::Library {
                    request: LibraryRequest::GetTrack { hash },
                } => track_ok(hash.as_str()),
                _ => playback_ok(None),
            },
        );
        let res = preview_call(&gw, json!({"hash": A})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn previewing_with_no_gateway_is_503() {
        let res = send_post_json(
            crate::test_support::test_app(),
            "/api/preview",
            &json!({"hash": A}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    // ---- a recording, as a held listen (ADR-065) ----

    use crate::api::recordings::test_data::{recording, recording_id};
    use library_ipc_client::{ProtocolError, RecordingInfo};

    /// Recording 7 as the audible item, held over `B` at 151 s.
    fn recording_loaded() -> TransportStatus {
        TransportStatus::Loaded {
            transport: Transport::Playing,
            now: PlayRef::Recording(recording_id(7)),
            position_ms: Some(PositionMs::new(61_000)),
            duration_ms: Some(PositionMs::new(3_726_000)),
            preview: Some(PreviewStatus {
                back_to: Some(Held {
                    hash: hash(B),
                    at: PositionMs::new(151_000),
                    transport: Transport::Playing,
                }),
            }),
        }
    }

    /// A node whose library has recording 7 as `found` says, whose playback answers a
    /// `PreviewRecording` with `preview` and whose transport is `transport`.
    fn recording_script(
        found: Result<RecordingInfo, ProtocolError>,
        preview: fn() -> GatewayResponse,
        transport: TransportStatus,
    ) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetRecording { .. },
            } => library_ok(match &found {
                Ok(info) => LibraryResponse::Recording {
                    recording: info.clone(),
                },
                Err(e) => LibraryResponse::Error(e.clone()),
            }),
            GatewayRequest::Playback {
                request: Command::PreviewRecording { .. },
            } => preview(),
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_ok(Some(ResponseData::Transport(transport.clone()))),
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(vec![hash(C)]))),
            GatewayRequest::Playback { .. } => playback_ok(None),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    /// Recording 7, titled "Friday night", one stored part of known length.
    fn friday() -> RecordingInfo {
        recording(7, json!({"metadata": {"title": "Friday night"}}))
    }

    fn accepted() -> GatewayResponse {
        playback_ok(None)
    }

    /// The `PreviewRecording` commands the node received.
    fn recording_previews(gw: &FakeGateway) -> Vec<Command> {
        gw.commands()
            .into_iter()
            .filter(|c| matches!(c, Command::PreviewRecording { .. }))
            .collect()
    }

    fn library_asked(gw: &FakeGateway) -> bool {
        gw.requests()
            .iter()
            .any(|r| matches!(r, GatewayRequest::Library { .. }))
    }

    #[tokio::test]
    async fn previewing_a_recording_sends_preview_recording_on_deck_a_and_answers_with_its_row() {
        let gw = recording_script(Ok(friday()), accepted, recording_loaded());
        let res = preview_call(&gw, json!({"recording": recording_id(7)})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["now"], json!({"recording": recording_id(7)}));
        assert_eq!(body["recording"]["id"], json!(recording_id(7)));
        assert_eq!(body["recording"]["title"], "Friday night");
        assert_eq!(body["recording"]["length"], "1h02m");
        assert!(body["recording"].get("cover_url").is_some(), "{body}");
        assert_eq!(body["preview"]["back_to"], B);
        assert_eq!(body["queue"], json!([C]));
        let sent = recording_previews(&gw);
        assert!(
            matches!(&sent[..], [Command::PreviewRecording { deck: Deck::A, recording }] if *recording == recording_id(7)),
            "{sent:?}"
        );
        assert!(previews(&gw).is_empty(), "no track preview");
    }

    #[tokio::test]
    async fn a_preview_names_exactly_one_of_a_hash_and_a_recording_else_400_and_nothing_is_asked() {
        let gw = recording_script(Ok(friday()), accepted, recording_loaded());
        let id = recording_id(7);
        for body in [
            json!({}),
            json!({"hash": null, "recording": null}),
            json!({"hash": A, "recording": id}),
            json!({"recording": id, "from_ms": 1000}),
            json!({"recording": id, "click": true}),
        ] {
            let res = preview_call(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{body}");
            assert!(body_json(res).await["error"].is_string(), "{body}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_recording_id_that_is_not_one_is_refused_and_nothing_is_asked() {
        let gw = recording_script(Ok(friday()), accepted, recording_loaded());
        for id in [json!("nope"), json!(7), json!({"recording": "x"})] {
            let res = preview_call(&gw, json!({ "recording": id })).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{id}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_recording_that_cannot_be_heard_is_404_in_listens_words_and_nothing_is_sent() {
        for (extra, words) in [
            (
                json!({"state": "purged"}),
                "the audio of that recording is no longer on the node",
            ),
            (
                json!({"parts": [{"take": format!("sha256:{}", "ab".repeat(32)), "duration_ms": 1000}]}),
                "the audio of that recording is not on the node",
            ),
            (
                json!({"parts": [{"take": format!("sha256:{}", "ab".repeat(32)), "duration_ms": null, "stored": "flac"}]}),
                "the length of a part of that recording is not known",
            ),
        ] {
            let gw = recording_script(Ok(recording(7, extra)), accepted, recording_loaded());
            let res = preview_call(&gw, json!({"recording": recording_id(7)})).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{words}");
            assert_eq!(body_json(res).await["error"], words);
            assert!(gw.commands().is_empty(), "{words}");
        }
    }

    #[tokio::test]
    async fn a_recording_the_library_does_not_know_is_404_and_nothing_is_sent() {
        let gw = recording_script(
            Err(ProtocolError::RecordingNotFound {
                id: recording_id(7),
            }),
            accepted,
            recording_loaded(),
        );
        let res = preview_call(&gw, json!({"recording": recording_id(7)})).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn a_recording_playback_refuses_is_409_with_its_words_never_a_player() {
        let gw = recording_script(
            Ok(friday()),
            || playback_err("Cannot preview: the source refused the recording"),
            loaded(B, Transport::Playing, None),
        );
        let res = preview_call(&gw, json!({"recording": recording_id(7)})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_json(res).await,
            json!({"error": "Cannot preview: the source refused the recording"})
        );
    }

    #[tokio::test]
    async fn the_player_carries_the_recordings_row_while_one_is_audible() {
        let gw = recording_script(Ok(friday()), accepted, recording_loaded());
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["now"], json!({"recording": recording_id(7)}));
        assert_eq!(body["recording"]["title"], "Friday night");
        assert_eq!(body["position_ms"], 61_000);
        assert_eq!(body["duration_ms"], 3_726_000);
    }

    #[tokio::test]
    async fn the_player_has_no_row_and_asks_the_library_nothing_while_a_track_or_nothing_plays() {
        for transport in [loaded(A, Transport::Playing, None), TransportStatus::Idle] {
            let gw = recording_script(Ok(friday()), accepted, transport);
            let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
            assert_eq!(res.status(), StatusCode::OK);
            assert!(body_json(res).await["recording"].is_null());
            assert!(!library_asked(&gw));
        }
    }

    /// Recording 7, `transport`, on a node whose library answers every request with `library`.
    fn library_failing(transport: Transport, library: fn() -> GatewayResponse) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => {
                let TransportStatus::Loaded {
                    now,
                    position_ms,
                    duration_ms,
                    preview,
                    ..
                } = recording_loaded()
                else {
                    unreachable!()
                };
                playback_ok(Some(ResponseData::Transport(TransportStatus::Loaded {
                    transport,
                    now,
                    position_ms,
                    duration_ms,
                    preview,
                })))
            }
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(vec![]))),
            GatewayRequest::Library { .. } => library(),
            _ => playback_ok(None),
        })
    }

    fn library_down() -> GatewayResponse {
        GatewayResponse::Error {
            message: "library unavailable".into(),
        }
    }

    #[tokio::test]
    async fn a_player_whose_recording_the_library_cannot_read_answers_the_transport_and_why() {
        let gw = library_failing(Transport::Playing, library_down);
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["state"], "playing");
        assert_eq!(body["now"], json!({"recording": recording_id(7)}));
        assert_eq!(body["position_ms"], 61_000);
        assert_eq!(body["preview"]["back_to"], B);
        assert!(body["recording"].is_null(), "{body}");
        let words = body["recording_error"].as_str().unwrap_or_default();
        assert!(words.contains("library unavailable"), "{body}");
    }

    #[tokio::test]
    async fn a_player_whose_recording_is_gone_from_the_library_is_still_a_200() {
        let gw = library_failing(Transport::Playing, || {
            library_ok(LibraryResponse::Error(ProtocolError::RecordingNotFound {
                id: recording_id(7),
            }))
        });
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert!(body["recording"].is_null(), "{body}");
        assert!(body["recording_error"].is_string(), "{body}");
    }

    #[tokio::test]
    async fn a_pause_while_a_recording_plays_and_the_library_fails_answers_the_paused_player() {
        let gw = library_failing(Transport::Paused, library_down);
        let res = send_post_json(test_app_with(gw.addr()), "/api/pause", &json!({})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["state"], "paused");
        assert!(body["recording_error"].is_string(), "{body}");
        assert!(gw
            .commands()
            .iter()
            .any(|c| matches!(c, Command::Pause { deck: Deck::A })));
    }

    #[tokio::test]
    async fn the_player_has_no_recording_error_while_the_row_reads() {
        let gw = recording_script(Ok(friday()), accepted, recording_loaded());
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert!(body_json(res).await["recording_error"].is_null());
    }

    // ---- back ----

    #[tokio::test]
    async fn back_sends_end_preview_on_deck_a_and_answers_like_the_player() {
        let gw = playback_script(Some(B), &[A], never);
        let res = send_post_json(test_app_with(gw.addr()), "/api/preview/back", &json!({})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["now"], B);
        assert!(gw
            .commands()
            .iter()
            .any(|c| matches!(c, Command::EndPreview { deck: Deck::A })));
    }

    #[tokio::test]
    async fn a_refused_back_is_409_and_a_dead_one_503() {
        let gw = playback_script(Some(B), &[], |c| matches!(c, Command::EndPreview { .. }));
        let res = send_post_json(test_app_with(gw.addr()), "/api/preview/back", &json!({})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await, json!({"error": "boom"}));

        let res = send_post_json(
            crate::test_support::test_app(),
            "/api/preview/back",
            &json!({}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    // ---- seek ----

    use library_ipc_client::{BeatGridInfo, Bpm};

    /// 120 BPM: a beat every 500 ms from 100 ms.
    fn grid() -> BeatGridInfo {
        BeatGridInfo::new(100, Bpm::from_u32(120).unwrap(), 4)
    }

    /// A node on which `A` plays at 1 s of 200 s (or nothing does), whose library holds `A` with
    /// `grid`. `Seek` answers the transport at the position it was sent.
    fn seek_script(playing: bool, grid: Option<BeatGridInfo>) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_ok(Some(ResponseData::Transport(if playing {
                loaded(A, Transport::Playing, None)
            } else {
                TransportStatus::Idle
            }))),
            GatewayRequest::Playback {
                request: Command::Seek { position_ms, .. },
            } if playing => playback_ok(Some(ResponseData::Transport(TransportStatus::Loaded {
                transport: Transport::Playing,
                now: item(A),
                position_ms: Some(*position_ms),
                duration_ms: Some(PositionMs::new(200_000)),
                preview: None,
            }))),
            GatewayRequest::Playback {
                request: Command::Seek { .. },
            } => playback_err("nothing loaded"),
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(vec![]))),
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => {
                let mut track = crate::test_support::bare_track(hash.as_str());
                track.beat_grid = grid;
                library_ok(LibraryResponse::Track(Box::new(track)))
            }
            _ => playback_ok(None),
        })
    }

    async fn seek_call(gw: &FakeGateway, body: serde_json::Value) -> axum::response::Response {
        send_post_json(test_app_with(gw.addr()), "/api/seek", &body).await
    }

    /// The positions of the `Seek` commands the node received.
    fn seeks(gw: &FakeGateway) -> Vec<u64> {
        gw.commands()
            .into_iter()
            .filter_map(|c| match c {
                Command::Seek { position_ms, .. } => Some(position_ms.as_millis()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_free_seek_goes_where_asked_without_asking_the_library() {
        let gw = seek_script(true, Some(grid()));
        let res = seek_call(&gw, json!({"to_ms": 1230, "placement": "free"})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(seeks(&gw), [1230]);
        assert!(gw
            .requests()
            .iter()
            .all(|r| !matches!(r, GatewayRequest::Library { .. })));
        assert_eq!(body_json(res).await["now"], A);
    }

    #[tokio::test]
    async fn a_snapped_seek_goes_to_the_nearest_beat() {
        let gw = seek_script(true, Some(grid()));
        let res = seek_call(&gw, json!({"to_ms": 1230, "placement": "snap"})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(seeks(&gw), [1100]);
    }

    #[tokio::test]
    async fn a_snapped_seek_on_a_track_without_a_grid_goes_where_asked() {
        let gw = seek_script(true, None);
        let res = seek_call(&gw, json!({"to_ms": 1230, "placement": "snap"})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(seeks(&gw), [1230]);
    }

    #[tokio::test]
    async fn a_beat_step_snaps_steps_and_seeks() {
        // At 1000 ms the nearest beat is 1100; one beat on is 1600.
        let gw = seek_script(true, Some(grid()));
        let res = seek_call(&gw, json!({"by_beats": 1})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(seeks(&gw), [1600]);
        let res = seek_call(&gw, json!({"by_beats": -1})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(seeks(&gw), [1600, 600]);
    }

    #[tokio::test]
    async fn a_beat_step_without_a_grid_is_422_and_seeks_nothing() {
        let gw = seek_script(true, None);
        let res = seek_call(&gw, json!({"by_beats": 4})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body_json(res).await["error"]
            .as_str()
            .unwrap()
            .contains("beat grid"));
        assert!(seeks(&gw).is_empty());
    }

    #[tokio::test]
    async fn seeking_while_idle_is_409_whatever_the_request() {
        let gw = seek_script(false, Some(grid()));
        for body in [
            json!({"to_ms": 5000, "placement": "free"}),
            json!({"to_ms": 5000, "placement": "snap"}),
            json!({"by_beats": 4}),
        ] {
            let res = seek_call(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{body}");
        }
    }

    /// Every form of seek, each naming the track it means (`A`, `B` or whatever `hash` says).
    fn seek_bodies_naming(hash: &str) -> [serde_json::Value; 3] {
        [
            json!({"to_ms": 1230, "placement": "free", "hash": hash}),
            json!({"to_ms": 1230, "placement": "snap", "hash": hash}),
            json!({"by_beats": 1, "hash": hash}),
        ]
    }

    #[tokio::test]
    async fn a_seek_that_names_another_track_than_the_audible_one_is_409_and_seeks_nothing() {
        // A plays: a seek meant for B (a preview that just ended) must not move A.
        let gw = seek_script(true, Some(grid()));
        for body in seek_bodies_naming(B) {
            let res = seek_call(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{body}");
            assert_eq!(body_json(res).await["error"], "the track changed", "{body}");
        }
        assert!(seeks(&gw).is_empty());
    }

    #[tokio::test]
    async fn a_seek_that_names_the_audible_track_proceeds() {
        let gw = seek_script(true, Some(grid()));
        for body in seek_bodies_naming(A) {
            let res = seek_call(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::OK, "{body}");
        }
        assert_eq!(seeks(&gw), [1230, 1100, 1600]);
    }

    /// A node on which recording 7 plays (held over `B`); `Seek` answers the transport.
    fn recording_seek_script() -> FakeGateway {
        FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            }
            | GatewayRequest::Playback {
                request: Command::Seek { .. },
            } => playback_ok(Some(ResponseData::Transport(recording_loaded()))),
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(vec![]))),
            GatewayRequest::Library {
                request: LibraryRequest::GetRecording { .. },
            } => library_ok(LibraryResponse::Recording {
                recording: friday(),
            }),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    #[tokio::test]
    async fn a_seek_that_names_the_audible_recording_proceeds() {
        let gw = recording_seek_script();
        let res = seek_call(
            &gw,
            json!({"to_ms": 120_000, "placement": "free", "hash": {"recording": recording_id(7)}}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(seeks(&gw), [120_000]);
    }

    #[tokio::test]
    async fn a_seek_that_names_the_held_track_while_a_recording_plays_is_409_and_seeks_nothing() {
        let gw = recording_seek_script();
        let other = "2b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
        for body in [
            json!({"to_ms": 120_000, "placement": "free", "hash": B}),
            json!({"to_ms": 120_000, "placement": "free", "hash": {"recording": other}}),
        ] {
            let res = seek_call(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{body}");
        }
        assert!(seeks(&gw).is_empty());
    }

    #[tokio::test]
    async fn a_seek_naming_something_that_is_no_item_is_422_and_sends_nothing() {
        let gw = recording_seek_script();
        for hash in [json!("sha256:aaaa"), json!({"recording": "x"}), json!(7)] {
            let res = seek_call(&gw, json!({"to_ms": 1, "placement": "free", "hash": hash})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{hash}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_seek_that_names_a_track_never_asks_the_library_for_a_free_time() {
        // The guard reads the transport, not the library.
        let gw = seek_script(true, Some(grid()));
        let res = seek_call(&gw, seek_bodies_naming(A)[0].clone()).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(gw
            .requests()
            .iter()
            .all(|r| !matches!(r, GatewayRequest::Library { .. })));
    }

    #[tokio::test]
    async fn a_seek_that_names_neither_a_time_nor_beats_is_422_and_sends_nothing() {
        let gw = seek_script(true, Some(grid()));
        for body in [
            json!({}),
            json!({"to_ms": 5000}),
            json!({"to_ms": 5000, "placement": "sideways"}),
            json!({"to_ms": 5000, "placement": "free", "by_beats": 1}),
        ] {
            let res = seek_call(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_gateway_that_does_not_know_seek_is_502_not_409() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::Seek { .. },
            } => GatewayResponse::Error {
                message: "unknown command".into(),
            },
            _ => playback_ok(None),
        });
        let res = seek_call(&gw, json!({"to_ms": 5000, "placement": "free"})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn seeking_with_no_gateway_is_503() {
        let res = send_post_json(
            crate::test_support::test_app(),
            "/api/seek",
            &json!({"to_ms": 5000, "placement": "free"}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn a_seek_through_a_library_that_is_down_is_502() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_ok(Some(ResponseData::Transport(loaded(
                A,
                Transport::Playing,
                None,
            )))),
            GatewayRequest::Library { .. } => GatewayResponse::Error {
                message: "library unavailable".into(),
            },
            _ => playback_ok(None),
        });
        let res = seek_call(&gw, json!({"by_beats": 1})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(seeks(&gw).is_empty());
    }

    #[tokio::test]
    async fn player_reports_output_from_get_output_status() {
        let gw = playback_script_with_output(Some(X), &[], never, Some(OutputHealth::Stalled));
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["output"], "stalled");
    }

    #[tokio::test]
    async fn player_on_an_old_node_has_null_output() {
        // An old node answers the unknown command with an error: still a 200.
        let gw = playback_script(Some(X), &[A], |c| matches!(c, Command::GetOutputStatus));
        let res = send_get(test_app_with(gw.addr()), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert!(body["output"].is_null());
        assert_eq!(body["now"], X);
    }

    #[tokio::test]
    async fn mute_is_sent_deckless_and_the_reply_is_the_player() {
        let gw = playback_script(Some(X), &[], never);
        let res = send_post_json(
            test_app_with(gw.addr()),
            "/api/mute",
            &json!({"muted": true}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await["state"],
            "playing",
            "the node plays on"
        );
        assert!(gw
            .commands()
            .iter()
            .any(|c| matches!(c, Command::SetMute { muted: true })));
    }

    #[tokio::test]
    async fn the_player_reports_the_mute_and_null_from_an_old_node() {
        let muted = FakeGateway::start(|req| match req {
            GatewayRequest::Playback {
                request: Command::GetMute,
            } => playback_ok(Some(ResponseData::Muted(Some(true)))),
            GatewayRequest::Playback {
                request: Command::GetTransport { .. },
            } => playback_ok(Some(ResponseData::Transport(TransportStatus::Idle))),
            GatewayRequest::Playback {
                request: Command::QueueList,
            } => playback_ok(Some(ResponseData::Queue(vec![]))),
            _ => playback_ok(None),
        });
        let res = send_get(test_app_with(muted.addr()), "/api/player", None).await;
        assert_eq!(body_json(res).await["muted"], true);

        let old = playback_script(None, &[], |c| matches!(c, Command::GetMute));
        let res = send_get(test_app_with(old.addr()), "/api/player", None).await;
        assert!(body_json(res).await["muted"].is_null());
    }

    #[tokio::test]
    async fn pause_and_resume_replies_carry_the_output() {
        let gw = playback_script_with_output(Some(X), &[], never, Some(OutputHealth::Running));
        let app = test_app_with(gw.addr());
        for path in ["/api/pause", "/api/resume"] {
            let res = send_post_json(app.clone(), path, &json!({})).await;
            assert_eq!(body_json(res).await["output"], "running", "{path}");
        }
    }

    #[tokio::test]
    async fn player_without_a_gateway_is_503() {
        let res = send_get(crate::test_support::test_app(), "/api/player", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    // ---- replace ----

    #[tokio::test]
    async fn queue_replace_replaces_up_next_without_touching_what_plays() {
        let gw = playback_script(Some(X), &[C], never);
        let res = queue_call(&gw, "replace", json!([A, B])).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queued"], 2);
        assert_eq!(body["previous"], json!([C]));
        // The read for `previous`, one atomic replace and the read of the result: no stop, no
        // play, no idle check.
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("replace {A},{B}"),
                "list".into()
            ]
        );
    }

    #[tokio::test]
    async fn queue_replace_that_playback_refuses_is_409_and_queued_nothing() {
        let gw = playback_script(Some(X), &[C], |c| matches!(c, Command::QueueReplace { .. }));
        let res = queue_call(&gw, "replace", json!([A])).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        // A change that did not happen has nothing to undo: no `previous`.
        assert_eq!(body_json(res).await, json!({"error": "boom", "queued": 0}));
    }

    // ---- /api/playlists/:name/queue ----

    async fn queue_playlist(
        gw: &FakeGateway,
        name: &str,
        action: &str,
    ) -> axum::response::Response {
        send_post_json(
            test_app_with(gw.addr()),
            &format!("/api/playlists/{name}/queue"),
            &json!({ "action": action }),
        )
        .await
    }

    /// The `skipped` of "set": its one unavailable line, the second (0-based position 1).
    fn set_skipped() -> serde_json::Value {
        json!([{"position": 1, "error": {"Unknown": {"hash": "dead"}}}])
    }

    #[tokio::test]
    async fn queueing_a_playlist_next_sends_its_playable_entries_in_one_insert_and_reports_the_rest(
    ) {
        let gw = playback_script(Some(X), &[A, B], never);
        let res = queue_playlist(&gw, "set", "next").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queued"], 2);
        assert_eq!(body["skipped"], set_skipped());
        assert_eq!(body["queue"], json!([A, B]));
        assert_eq!(body["previous"], json!([A, B]));
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("insert_next {A},{B}"),
                "list".into()
            ]
        );
    }

    #[tokio::test]
    async fn queueing_a_playlist_last_appends_after_what_is_queued_and_never_clears() {
        let gw = playback_script(Some(X), &[C], never);
        let res = queue_playlist(&gw, "set", "last").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queued"], 2);
        assert_eq!(body["skipped"], set_skipped());
        assert_eq!(body["previous"], json!([C]));
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("insert_last {A},{B}"),
                "list".into()
            ]
        );
    }

    #[tokio::test]
    async fn replacing_the_queue_with_a_playlist_is_one_atomic_replace_that_leaves_playback_alone()
    {
        let gw = playback_script(Some(X), &[C], never);
        let res = queue_playlist(&gw, "set", "replace").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queued"], 2);
        assert_eq!(body["skipped"], set_skipped());
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("replace {A},{B}"),
                "list".into()
            ]
        );
    }

    #[tokio::test]
    async fn a_playlist_replace_that_playback_refuses_queued_nothing() {
        let gw = playback_script(Some(X), &[C], |c| matches!(c, Command::QueueReplace { .. }));
        let res = queue_playlist(&gw, "set", "replace").await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["queued"], 0);
        assert_eq!(body["skipped"], set_skipped());
        assert_eq!(
            described(&gw),
            ["list".to_string(), format!("replace {A},{B}")]
        );
    }

    #[tokio::test]
    async fn playing_a_playlist_now_sends_the_playable_entries_in_one_command() {
        let gw = playback_script(None, &[B], never);
        let res = queue_playlist(&gw, "set", "now").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queued"], 2);
        assert_eq!(body["skipped"], set_skipped());
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("play_now_replace {A},{B}"),
                "list".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn playing_a_playlist_now_while_something_plays_replaces_up_next() {
        // The scripted queue is the set's tail both before and after: what the node answers.
        let gw = playback_script(Some(X), &[B], never);
        let res = queue_playlist(&gw, "set", "now").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["previous"], json!([B]));
        assert_eq!(
            described(&gw),
            [
                "list".to_string(),
                format!("play_now_replace {A},{B}"),
                "list".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn skipped_positions_are_zero_based_among_all_the_playlists_entries() {
        let gw = playback_script(Some(X), &[], never);
        let res = queue_playlist(&gw, "holes", "last").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["queued"], 2);
        assert_eq!(
            body["skipped"],
            json!([
                {"position": 0, "error": {"Unknown": {"hash": "dead"}}},
                {"position": 2, "error": {"Unknown": {"hash": "beef"}}},
            ])
        );
    }

    #[tokio::test]
    async fn an_empty_set_never_changes_up_next_whatever_the_action_or_the_player() {
        // Idle and busy: a `now` on nothing must not start what is already queued either.
        for now in [None, Some(X)] {
            for action in ["next", "last", "replace", "now"] {
                let gw = playback_script(now, &[C], never);
                let res = queue_playlist(&gw, "gone", action).await;
                assert_eq!(res.status(), StatusCode::OK, "{action} {now:?}");
                assert_eq!(
                    body_json(res).await,
                    json!({
                        "queued": 0,
                        "queue": [C],
                        "skipped": [{"position": 0, "error": {"Unknown": {"hash": "dead"}}}],
                    }),
                    "{action} {now:?}"
                );
                // Only the read that says what Up next is: nothing changed, nothing started.
                assert_eq!(described(&gw), ["list"], "{action} {now:?}");
            }
        }
    }

    #[tokio::test]
    async fn queueing_a_missing_playlist_is_404_and_sends_nothing() {
        let gw = playback_script(Some(X), &[], never);
        let res = queue_playlist(&gw, "nope", "last").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(gw.commands().is_empty());
    }

    #[tokio::test]
    async fn queueing_with_an_unknown_action_or_a_bad_name_is_refused_and_sends_nothing() {
        let gw = playback_script(Some(X), &[], never);
        let res = queue_playlist(&gw, "set", "explode").await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let res = queue_playlist(&gw, "bad%20name", "last").await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn queueing_a_playlist_with_the_library_down_sends_nothing() {
        let refusing = FakeGateway::start(|req| match req {
            GatewayRequest::Library { .. } => GatewayResponse::Error {
                message: "library unavailable".into(),
            },
            _ => playback_ok(None),
        });
        for action in ["next", "last", "replace", "now"] {
            let res = queue_playlist(&refusing, "set", action).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "{action}");
        }
        assert!(refusing.commands().is_empty());

        let down = FakeGateway::start(|req| match req {
            GatewayRequest::Library { .. } => {
                GatewayResponse::service_unreachable("library", "send failed: Closed")
            }
            _ => playback_ok(None),
        });
        let res = queue_playlist(&down, "set", "replace").await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(down.commands().is_empty());
    }

    #[tokio::test]
    async fn queueing_a_playlist_with_no_gateway_is_503() {
        let res = send_post_json(
            crate::test_support::test_app(),
            "/api/playlists/set/queue",
            &json!({"action": "last"}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

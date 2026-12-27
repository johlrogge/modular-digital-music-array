# ADR-065: Recordings play on the node as a held listen

## Status

Accepted, 2026-12-14. Joakim chose "held listen": like preview, it holds the current track, returns at the end, is never queued and writes no plays.

- **Amends:**
  - ADR-026 C1: `PlayRef` only for audible and held-listen items, never `QueueEntry`.
  - ADR-026 C3 and ADR-039 §10.4: recordings write no plays, for now.
  - ADR-039 §10.1: recordings are not queued.
  - ADR-039 §10.2 stands: gapless parts, implemented in mdma-audio.
  - ADR-031 A1: preview generalised to a held listen of a `PlayRef`.
- **Builds on:** ADR-026 (playback holds only canonical content hashes), ADR-031 (preview hold and seek), ADR-039 §10 (recordings), ADR-017 (one deck maps to one source instance), ADR-038 (recordings are not library tracks), ADR-040 (view models built in Rust), ADR-044 (captures in progress).
- **Works with:** ADR-064 (listen along on this device; its S5 makes the recordings button the node's Play).

## Context

- **The recordings-on-the-node plan was already proposed but is not built.** ADR-026 Amendment C and ADR-039 §10 propose `PlayRef::{Owned, Recording}` in playback's queue and play facts. None of it exists in code (no `PlayRef` or `ResolveRecording` anywhere).
- The library already answers `get_recording` (parts, take hash, stored format), and `TakeLayout` builds the take paths. mdma-audio can resolve a recording with what it already has.
- **Every play action already goes through one place.** All play, preview and transport actions go through core.js `actions` (`playNow`, `preview`, `back`, `pause`, `resume`, `seek`).
- Today a recording plays only in the browser: recordings.js has its own player with two `<audio>` elements for gapless parts.
- The choice was between a held listen that returns to the held track when it ends, with no queue and no plays, and a recording that cuts like Play now, with Up next continuing afterwards. The second would bring back ADR-026's queued `PlayRef` and recording plays.

## Decision

A hybrid of options (i) and (ii), without a new process and without a library track.

### 1. Playback holds a recording only inside the preview hold

- Playback learns one new kind of audible item, and only inside the preview hold: `PlaybackState::Previewing { item: PlayRef, transport, back_to }`.
- `Playing` and `Paused` keep `CanonicalHash`. So do `QueueEntry`, `BackTo::Track` and the play facts.
- So by type a recording can never be queued, never be held, and never write a play. ADR-026's invariant stays whole for everything that persists.

### 2. mdma-audio makes a recording look like one continuous item

mdma-audio (which speaks stream_source_protocol):

- resolves it with `LibraryClient::get_recording` and `TakeLayout::under_music(music_dir).take(take, stored)`;
- loads part 0 and preloads part n+1 into the engine's preload slot when part n becomes audible. Playback sends no preload while previewing (ADR-031 S2), so the slot is free;
- reports position and duration over the whole recording (the global clock);
- maps Seek to a part and an offset, then `seek_ms`;
- reports `Finished` only after the last part.

### 3. Semantics (ADR-031 rules, reused as they are)

- It holds what was audible, returns automatically at the end, and Back returns early.
- Skip and PlayQueue are refused. Play now ends it without going back.
- Pause, Resume and Seek act on the recording. Seek "snap" places freely (a recording has no grid).
- Previewing a track while a recording plays replaces the recording: one held slot, so the place in the recording is lost.
- It is not a play: no `TrackStarted`, `TrackStopped` or session.
- User-facing copy says "Playing recording · Back to X", not "Previewing".
- Only stored recordings can play: Active or Binned, with every part stored. A purged recording, or a capture still in progress (ADR-044), is refused with 409 or 404 and the console route's words.
- Gain is 0 dB (bit-perfect) at first. ADR-039 §10.3's per-item normalize gain comes later.

### 4. Wire

One shared type, `PlayRef::{Track(CanonicalHash), Recording(RecordingId)}`, in playback_primitives (RecordingId and CanonicalHash live in music_primitives).

- It is serde-untagged. A track stays a bare hash string, so the JSON for tracks does not change. A recording is `{"recording": "<uuid>"}`.
- It is used for: `TransportStatus::Loaded.now`, `PreviewStarted`, `PositionUpdate`, `TrackPaused`/`TrackResumed` (the audible item), and the `expect` of seek.
- New `Command::PreviewRecording { deck, recording }`, so `Preview { deck, hash }` stays unchanged.
- New `StreamCommand::LoadRecording { recording }`.
- `StreamTrackInfo` gains `#[serde(default)] recording: Option<RecordingId>`, with `content_hash` set to `None`.
- Older clients fail to parse only while a recording is audible. Upgrade node and CLI together, as now.

> Amended (build plan #237): `ResponseData::NowPlaying` carries `Option<PlayRef>`. The console's `ApiPlayer.now` passes the PlayRef through unchanged, and its `recording` field carries the recordings row while one is audible. A recording is playable only when it is Active or Binned and every part is stored with a known duration: `RecordingInfo::playable()`, the one rule for the node and the browser. mdma-audio clears its part preload on any track `Load`.

## Alternatives considered

- **A library track for the recording (option iii).** Rejected per ADR-038.
- **A separate source process (pure option ii).** Rejected: a second engine on the same DAC, and ADR-017 maps one deck to one source instance.
- **Cut like Play now, with Up next continuing afterwards.** Not chosen (Joakim, 2026-12-14). It would bring back ADR-026's queued `PlayRef` and recording plays.

## Consequences

- ADR-026's invariant stays whole for everything that persists: the queue, the held track and the play facts keep `CanonicalHash`.
- A recording can be heard on the node's speakers, and through ADR-064's listen-along on any browser.
- Previewing a track during a recording loses the place in the recording.
- Recordings write no plays, for now.
- Older clients fail to parse only while a recording is audible.
- Deploy: playback, mdma-audio and the gateway together; then the console, CLI and TUI.

## Slices

- **B1: types and playback.**
  - Crates: playback_primitives (`PlayRef`), media_protocol (`PreviewRecording`, `now: PlayRef`, events), stream_source_protocol (`LoadRecording`, `recording`), mdma-playback.
  - State machine: `preview(item: PlayRef, observed)`. The "late `Finished`" and "observed position" checks compare `PlayRef`.
  - Tests: a recording is held and returned; Play now ends it with no recording fact; Skip is refused; the queue is untouched.
  - mdma-gateway passthrough test.
- **B2: mdma-audio.**
  - A pure `PartPlan` (durations, `locate`, `global`, next part to preload) with unit tests. The browser's twin of `PartPlan` lives in ADR-064's `gaplessChain.js` (`partLengths`/`globalPosition`).
  - Resolve and refuse; advance parts on each handled command, including the 200 ms `Loaded` poll. Seek across parts; `Finished` only after the last part.
  - One real-engine test with two short fixture FLACs (needs PipeWire, the existing pattern).
- **B3: console.**
  - `POST /api/preview {recording}` with ADR-031's status policy, or `POST /api/recordings/:id/play`.
  - `ApiPlayer` gets a view model for the audible item (title, artist and cover of a recording), built in Rust per ADR-040.
  - The bar renders "Playing recording" with Back. The recordings row's Play calls this node route. Listening on the device is ADR-064's listen-along (its S5 makes it follow recordings).
- **B4 (small):** CLI `mdma playback preview --recording ID`; the TUI shows the recording's title.
- **B5 (later):** per-item gain (ADR-039 §10.3, `PlaybackNormalize`).
- **Deploy:** playback, mdma-audio and the gateway together; then the console, CLI and TUI.

## Related

ADR-017, ADR-026, ADR-031, ADR-038, ADR-039, ADR-040, ADR-044, ADR-064.

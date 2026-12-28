<!-- The architect's build plan for #237 (2026-12-27). Read-only investigation of develop. Decisions: ADR-065 (accepted), ADR-064 S5. -->

# #237 build plan: recordings play on the node (ADR-065 B1–B4, ADR-064 S5)

## What exists, and what doesn't

None of B1–B4 is built: `PlayRef`, `PreviewRecording`, `LoadRecording` and `PartPlan` appear nowhere in the code.

Reusable:
- **Playback:** the preview hold (`playback_state.rs` `preview_at`/`end_preview`/`preview_finished`, `BackTo`); the poll loop's "late Finished" and "observed" guards in `server.rs` (`finished_current`, `observed_position`, `PreloadBook`); `desired_preload` is already `None` while previewing.
- **mdma-audio:** already holds a `LibraryClient` and `music_dir`; tracks are resolved in `resolve_path`. The engine tests run headless (`new_headless` plus `pull_until_loaded`), so the "real-engine test" needs no PipeWire, despite ADR-065.
- **Library side:** `LibraryClient::get_recording` returns `RecordingInfo` (parts with take, `stored`, `duration_ms`, `state`). `recordings_facts::TakeLayout::under_music(..).take(hash, stored)` builds the take paths.
- **Console:** the "can this be heard" rule lives only in `projects/mdma-console/src/api/recordings/listen.rs` (`audio_is_kept` plus "every part stored"). The browser player is `recordings.js` `listen()` (about 200 lines, two `<audio>` elements), with `partLengths`/`globalPosition` in `recordingsLogic.js`.
- **ADR-064:** S1/S2 are built (`listen.js`, `localSound.js`); S3 is not (no `gaplessChain.js`).
- **#262 D5** (Ludwig 1421): Recordings go on utsikt after #237.

## Slices

**Slice 1: the node plays a recording, from the CLI (B1 + B2 + the CLI half of B4).** Rust, one branch.

- Types:
  - `PlayRef::{Track(CanonicalHash), Recording(RecordingId)}`, serde-untagged, in `components/playback_primitives`. Field names stay `hash`/`now`, so track JSON stays byte-identical; golden-JSON tests pin both shapes.
  - `media_protocol`: `Command::PreviewRecording { deck, recording }`; `TransportStatus::Loaded.now: PlayRef`; `ResponseData::NowPlaying(Option<PlayRef>)`.
  - `event_protocol`: `TrackPaused`, `TrackResumed`, `PositionUpdate` and `PreviewStarted` carry `hash: PlayRef`; `PreviewEnded.hash` becomes a `PlayRef` (its `resumed`/`back_to` stay tracks).
  - `stream_source_protocol`: `StreamCommand::LoadRecording { recording }`; `StreamTrackInfo.recording: Option<RecordingId>` (`#[serde(default)]`).
- **One rule, one place:** `RecordingInfo::playable() -> Result<PlayablePlan, NotPlayable>` in `components/library_ipc_protocol`. A recording is playable when it is Active or Binned, has at least one part, every part is stored, and every duration is known. `listen.rs` switches to it, and keeps its 404 words.
- **mdma-playback** (`playback_state.rs`, `server.rs`):
  - `Previewing { item: PlayRef, .. }`, with `preview_at(item, ..)`.
  - `LoadAt` carries `LoadItem::{Track { hash, click }, Recording(id)}`, so a click on a recording can't be built.
  - `audible() -> Option<PlayRef>` replaces `current_hash`.
  - `PreloadBook`, `finished_current`, `state_hash`/`playing_hash` and `transport_status` work in `PlayRef`; `Observed` and `BackTo` stay `CanonicalHash`.
  - `stream_client.rs` gains `load_recording`.
- **mdma-audio** (`server.rs`, new `part_plan.rs`):
  - `PartPlan` is pure: durations, `locate(global) -> (part, offset)`, `global(part, offset)`, `total`, and the next part to preload.
  - `Loaded::{Track, Recording { plan, part_of }}`.
  - After every handled command (including the 200 ms `Loaded` poll), it preloads part n+1 once part n is audible.
  - If part n finishes before n+1 is preloaded: it loads n+1, plays on, and logs `warn!`, never Finished.
  - Seek maps to a part and an offset; Finished comes only after the last part.
  - While a recording is loaded, `Preload` is refused and `ClearPreload` leaves the part preload alone.
  - **A track `Load` clears the part preload first.** Otherwise Back would switch on its own into part n+1 when the held track ends. This is the one real hazard found.
- **Clients:**
  - `mdma_client` gains `preview_recording`. `seek.rs`'s `Audible::of` skips the library for a recording (no grid; `by_beats` answers `NoBeatGrid`).
  - The CLI's `PreviewTarget::Recording(RecordingId)`, as `mdma playback preview --recording ID` (read hicli's QUICKREF first).
  - Console, TUI and CLI subscribe get only what they need to compile (`ApiPlayer.now: Option<PlayRef>`; the TUI shows the id).
- **Tests, in memory:**
  - The state machine:
    - a recording is held, and goes back at its end and on Back;
    - Play now ends it with `PreviewEnded{resumed:None}`, writes no fact for the recording, and leaves the queue untouched;
    - Skip and PlayQueue are refused;
    - a track preview replaces it;
    - a stale Finished does nothing.
  - `PartPlan` units, including the joins and the last millisecond.
  - `playable()` tables.
  - The headless engine with two short FLACs in a `TempDir`:
    - the join is gapless and the global clock keeps rising;
    - a seek into part 2 lands there;
    - Finished comes once;
    - a track after a recording leaves `next_track_id() == None`.
  - Gateway passthrough (the pattern at `main.rs:2117`).
- **On stage2:**
  - With a track playing, `mdma playback preview --recording <a recording of at least 2 parts>`. Sound comes from the speakers, and the transport says "back to" the track.
  - mdma-audio's log shows "Loading recording <id> part 0/N", "Preloading part 1" and "part 1 audible at <ms>", and no warning.
  - Seek to the total minus 5 s: playback logs "Preview finished", and the track resumes.
- About +600 lines of Rust.
- **Deploys** playback, mdma-audio and the gateway together, which stops the music; the console too, to parse a recording's `now`.

**Slice 2: Play on the node from the console (B3).** Rust in the console, plus JS.
- **API:**
  - `POST /api/preview {recording}`: exactly one of `hash` and `recording`, else 400. A `playable()` preflight gives a 404 with listen's words. A playback refusal is a 409.
  - `ApiPlayer.recording: Option<ApiRecording>` (the row `list.rs` builds), read with `get_recording` only while a recording is audible.
  - The seek route takes the expected item as a `PlayRef`.
- **JS:**
  - `itemKey(ref)` in `logic.js` makes one string key where `now` and `PositionUpdate.hash` enter (`core.js` `applyPlayer` and the position event). `store.player.ref` keeps the raw value for seek.
  - `actions.playRecording(id, title)` toasts "Playing recording “X”" with Back.
  - `player.js` shows "Playing recording · Back to X".
  - Each recordings row gets a node **Play**; "Play on this device" stays until slice 3.
- **Tests:** route tests with `FakeGateway` (400/404/409, the player answer carries the row); deno tests for `itemKey` and the bar text.
- **On stage2:** press Play. It sounds from the speakers, the bar says "Playing recording · Back to <track>", and at the end the track returns. This meets the issue's Done-when.
- Deploys the console only.

**Slice 3: listen-along follows recordings (ADR-064 S3 + S5).** JS only.
- Extract `gaplessChain.js` from `recordings.js` `listen()`.
- `listen.js` resolves a recording through `GET /api/recordings/:id/listen`.
- Delete the local player and "Play on this device", plus `localSound.js` and listenLogic's held state.
- **Tests:** the chain, and listenLogic for a recording.
- **On stage2:** with listen-along in a phone browser, a recording played on the node is heard in sync across a part join.
- About −250 lines net.
- *Since slice 2:* until this slice, listen-along loads `recording:<uuid>` as a track's export, gets a 404, and says "That track's file is gone from the node": wrong words, no retry. This slice replaces that path.
- *As built (feature/listen-recordings, 2026-12-28):*
  - `gaplessChain.js` holds the two-element chain from `recordings.js` `listen()` with `locate`, `globalPosition`, `nextPart`, `preloadPart` and `handoffDelay` (moved out of `recordingsLogic.js`). It looks like one element: a global `ms`, `paused`, `ended` (after the last part), `readyState`, `play`, `pause`, `seek`, `load(parts, atMs)`. Elements and timers are injected for tests.
  - listen-along plays **every** item through the chain: a track is one part of unknown (unbounded) length, a recording the parts of its listen answer. The chain uses the library's part lengths, as the node's `PartPlan` does, not the files' metadata, so global positions agree across a join. listenLogic's reconcile is unchanged in global ms.
  - listenLogic: a `load` action carries `parts` (was `src`). A new `resolve` action asks `GET /api/recordings/:id/listen` once, when `isRecordingRef(store.player.ref)` and the parts aren't known. It is asked as soon as the recording is audible, before its position or a press arrives. `resolved`/`unresolved` are pure. A 404 refuses the item with the route's own words; anything else shows why beside the toggle (the node's words, else errors.js's wording of a lost connection or `errorText`'s of the status) with " (trying again)" and is asked again at the next store event, once. The request gives up after `LISTEN_TIMEOUT_MS` (10 s, through `api()`'s new `signal` option), so a hung fetch never blocks the next try. The follower keeps the parts (`source`), so Back to the track and returning to the recording need no new request.
  - The part's own `error` uses `failure(..., recording)`: "That recording's file is gone from the node", never "track".
  - Deleted: the local player and "Play locally" in `recordings.js`, `localSound.js`, listenLogic's held state (`onHold`/`onFree`, "Paused: a recording is playing here"), `partLengths`, `clock` and `progressText` in `recordingsLogic.js`, and the `.local-strip` CSS.
  - Not done: ADR-064 S3's "preload `queue[0]` when less than 20 s are left" (track to track stays a reload). It was outside this brief; filed as #295.
  - *Since #295 (feature/listen-preload-next):* the chain has one preload rule, `PRELOAD_MS`, raised from 15 s to 20 s (ADR-064 S3's figure). It applies to a recording's next part and to the track queued next alike. `listenRecording.test.ts` is now `listen.test.ts` and covers tracks too.
  - Tests: `gaplessChain.test.js` (fake elements and clock), the recording cases in `listenLogic.test.js`, `listenRecording.test.ts` (listen.js on a fake page, each test on its own: refused words; load, the join, a resync in part 1, back to the track; a 5xx and a hung answer said and retried; a part whose file is gone) and `recordingsPage.test.ts` (no local player).
  - Hand check for devops: with listen-along on in a phone browser, play a recording of at least 2 parts on the node and seek to about 20 s before part 0's end. The phone loads `/api/recordings/<id>/parts/1` ahead (DevTools network), and plays across the join in step with the speakers. An unplayable recording shows the route's words beside the toggle.

**Slice 4: the TUI shows the recording's title (rest of B4).** Small Rust, any time after slice 1.

**Later:** B5, per-item gain (ADR-039 §10.3).

## Order

1 → 2 → 3 → #262 S5.6. Slices 1, 2 and 4 are Rust, one at a time; slice 3 can run beside a Rust branch once slice 2 is in.

Contracts:
- 1 → 2: the PlayRef JSON (a bare hash, or `{"recording":"<uuid>"}`), and `ApiPlayer.now` carrying it unchanged.
- 2 → 3: `store.player.now` holds the key and `store.player.ref` the raw value; `/listen` is unchanged.

**Console vs S5.6:** build B3 on the DOM page, then slice 3, then S5.6. That follows D5. Slice 2 touches about 15 lines of `recordings.js`, and slice 3 removes the two-`<audio>` player, so S5.6 moves a page with no player.

## Choices (recommendations taken, Ludwig 1484)

1. `NowPlaying` answers `Option<PlayRef>`: same redeploy, and track JSON is unchanged.
2. Extend `POST /api/preview` with `{recording}`: one status policy, one player reply.
3. `ApiPlayer.now` carries the raw PlayRef; the key is made only in JS (`itemKey`).
4. Refuse a part whose duration is unknown; first count on stage2 how many recordings have a null `duration_ms` (if any, probe the header instead).
5. Keep "Play on this device" between slices 2 and 3.
6. `RecordingInfo::playable()` in `library_ipc_protocol`, used by the console and mdma-audio.

## Decision record

No new ADR. An amendment to ADR-065 §4:

> Amended (build plan #237): `ResponseData::NowPlaying` carries `Option<PlayRef>`. The console's `ApiPlayer.now` passes the PlayRef through unchanged, and its `recording` field carries the recordings row while one is audible. A recording is playable only when it is Active or Binned and every part is stored with a known duration: `RecordingInfo::playable()`, the one rule for the node and the browser. mdma-audio clears its part preload on any track `Load`.

## Slice 1 on stage2 (2026-12-28, develop 2e0ce303)

Deployed playback, audio, gateway, console and the CLI. 15 recordings, 29 parts, none of unknown length.
- `mdma playback preview --recording 3447b40a` (2 parts, 3726396 + 515088 ms) over a held track: `now` printed the recording; PipeWire ERR 0 into the iFi DAC.
- The join: "Loading recording … part 0/2", "Preloading part 1", "part 1 audible at 3726485 ms" (89 ms after part 0's nominal end, as seen by the 200 ms poll), no late-load warning.
- Seeking to the end: "Preview finished: recording:3447b40a…", and the held track resumed at 164783 ms.
- Back from a second recording returned to the track.
- `/api/player` answers `"now":{"recording":"…"}` (no `recording` row until slice 2).

Notes for later: "Preloading part 1" is logged three times for one recording (after the load, after it completes, and after a seek); harmless, maybe a repeat open. A playback restart drops the current track (the queue survives), and an audio restart loses the speaker (#291).

## Slice 2 on stage2 (2026-12-28, develop 984b44b7)

Console deployed. `POST /api/preview {"recording":"3447b40a…"}` answered 200 with `now: {"recording":…}`, the recordings row, `recording_error: null` and `preview.back_to` the held track; the console logged "PreviewRecording sent". A seek to near the end through `/api/seek` with the recording as the expected item ended the preview ("Preview finished"), and the held track came back as it was (paused). The refusals answered 400 (both; a recording with `from_ms`), 422 (a malformed id) and 404 (an unknown id), and nothing reached playback. Not checked by devops: the browser (the Play button, the bar's text) and the sound, which need Joakim's hands (the node is muted).

Note: an empty body answers 400 "no hashes given"; "give a hash or a recording" would say it better.

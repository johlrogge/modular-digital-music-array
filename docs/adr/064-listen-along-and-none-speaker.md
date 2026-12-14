# ADR-064: Listen along on this device; a "None" speaker on the node

## Status

Proposed, 2026-12-14. Points marked **Decided** are Joakim's (2026-12-14); the rest is the architect's proposal.
Replaces the "Play locally" feature merged in 59cd7af1 (feat(console): play a track locally on this device).
Builds on ADR-028 (output health), ADR-031 (preview hold and seek), ADR-040 (pure view logic), ADR-041 (stream rate), ADR-056 (tests in memory). Works with ADR-065 (recordings play on the node as a held listen).

## Context

- "Play locally" (59cd7af1) gave the browser a second, separate player. It had its own transport and no queue, Up next, preview or play facts. That makes two experiences and two code paths.
- **Decided:** "I want the same experience as the node. If 'play locally' is just 'also stream to the browser' it will be just fine. If you don't want sound from the node then turn down the volume on the amplifier, maybe set the speaker to 'none'."
- **Decided:** queue next/last/Replace work the same as playing on the node, through the same code path.
- What the console already has:
  - It learns about the node from SSE `/player/events`. `PositionUpdate` arrives about once a second and also right after every seek. `Track*`, `Preview*` and `QueueChanged` re-fetch `/api/player`.
  - `store.player` holds `{state, now, queue, output, position, preview}`.
  - The file of any track is served Range-seekable at `GET /export/<hash>`.
- The node's position is the number of samples its output has pulled (`consumed_total`). Playing with no sound still needs an output that pulls at real-time pace.

## Decision

### 1. The node always plays; the browser can follow it

- Every play action goes to the node (play now, queue next or last, Replace, preview, Back, seek, pause, skip). The browser never runs its own transport.
- "Listen on this device" is a toggle (headphones) in the player bar, right next to the speaker icon, and in the full player. It is stored per browser in `localStorage` (`mdma.listen = on|off`). While it is on, the browser plays the node's **audible item**: `store.player.now` at `store.player.position`, playing or paused as `store.player.state` says. This includes a preview, and the held track after Back (ADR-031).
- Volume stays in the browser: element volume, stored in `localStorage`. On phones it is the hardware keys. It never reaches the node.
- Listening is not cueing. There is no beat-accurate sync. The target is "the same moment, give or take a quarter of a second".

### 2. One follow rule, no special cases

The rules are pure, in `listenLogic.js` (ADR-040 §4); `listen.js` owns the `<audio>` elements. Every observation goes through one reconcile step:

- **The node's clock** is one pure clock in `logic.js`, used by both the progress bar (player.js) and listen-along (each keeps its own instance). It holds the last position of the playing item, runs only while `clockRuns(store.player)` is true and the position advances (two equal positions a tick apart are a stall, as in player.js), extrapolates at most 1500 ms past the last update (`EXTRAPOLATE_CAP_MS`), and is rebased when it starts or stops (a resume counts from the resume, since `applyPlayer` emits `player` before `position`).
- **Desired** = `{ item: now, parts: listenSource(now), state, nodeMs }`, with `nodeMs` read from that clock.
- **Not following:** when the node is idle, or its clock does not run (paused, the output not running, or the position not advancing), the browser pauses. It does not try to guess where the node is. Offline is not "not following": see the offline rule below.
- **Item:** when the element is not playing `now`, load `now` at `nodeMs + lead`. The same rule covers a track change, a preview, Back, Replace and "a different track than I preloaded". A late position tick of the previous track is no position at all.
- **State:** paused on the node means `pause()`. Playing on the node while the element is paused means "play from `nodeMs + lead`": one start rule for a resume, a seek while paused, a pause that overshot, and the press after "Tap to start listening here".
- **The element ended** on the item the node still plays: do nothing, the node's next item arrives as an item change (unless the node jumped back, which plays from there).
- **Node jumps** are told apart from local drift. At each position update of the same item, the clock says where the node should be (`last position + elapsed while running`, not capped). Off by more than **250 ms** (and not a repeat of the same position, which is a stall) means the node jumped: a seek, or Back on the same track. Resync at once, replacing any request in flight, past any back-off, and not counted as a resync of the element. ±100 ms of update jitter is no jump.
- **Element drift** = local media position − `nodeMs`, measured at each position update while no request is pending and the element has data.
  - Resync when the **median of the last 3** drifts is above **250 ms**, at most once every **3 s**.
  - Resync at once when a single drift is above **1500 ms**.
  - Never change `playbackRate`. Pitch-preserving rate changes are audible, and two quartz clocks drift by about 100 ppm, which is about 250 ms in 40 minutes. Normal track changes reload long before that.
- **Lead** (how far ahead a load, start or resync lands) covers the time from the request to playback running.
  - Measure it as the time from the request to `playing`, or to `seeked` while playing with enough data (`readyState >= 3`): a seek inside the buffer plays on without a `playing`.
  - Keep a moving average (EWMA) starting at 150 ms, clamped to 0–1000 ms.
- **Stalls:** while the element should play but has too little data (`!paused && readyState < 3`, read at each observation) the browser does not chase. Once it plays again, the drift rule decides.
  - Three element resyncs within 10 s mean the network cannot keep up. Show "Can't keep up" on the toggle, back off to one try every 10 s, and keep playing. Node jumps are not counted and not backed off.
- **Offline (SSE lost):** play out what is already loaded (current and preloaded), with no corrections. On `Connected`, `refreshPlayer()` brings a new observation and the rules resync.
- **Failures:** one path, the element's `error`. The node is then asked about the file (a `HEAD`, unless the connection was lost). The item is refused (not tried again until the node plays another) only when the file is gone (404) or this browser cannot decode it. A passing failure (a 503, a lost connection, no answer) is tried again at the next position update.

### 3. Gapless, with the node's queue as the hint

- Two elements take turns, like `recordings.js` today. That code moves into a shared `gaplessChain.js` ("an ordered list of parts with lengths; play across the joins with a few ms of gap"). Recordings and listen-along both use it.
- An item is its parts:
  - A track is one part, `/export/<hash>`.
  - A recording's parts come from its listen answer (ADR-065). `globalPosition` maps node ms to part and offset.
- Preload hint: `store.player.queue[0]`, which is what the node preloads (`desired_preload` is the front of the queue). The spare element loads it when the current item has less than 20 s left. The chain switches locally at the end. The node's `TrackStarted` then confirms it through §2 (the same item, so only the drift check runs). A queue edit inside the window is corrected by the item rule.

### 4. "None": an engine silent output, not a PipeWire null sink

- New output target in `playback_primitives`:
  - `OutputTarget { Default, Sink(name), Silent }`.
  - It is persisted in the audio config. Old files read as `Sink` or `Default`.
  - It goes on the wire as `StreamCommand::SetOutputTarget { target }`. `SetOutput { device_name }` stays as the `Sink` form.
  - `AudioOutputConfig` gains `target`.
  - mdma-playback publishes a deckless `OutputSelected { target }` on success, so every console redraws. Old decoders skip unknown variants (ADR-028 §3).
- `SilentOutput` in `components/audio_output`, next to `PipewireOutput`:
  - A thread paced by a monotonic deadline calls the **same render function** as the PipeWire callback (so the heartbeat, pause handling and `consumed_total` all behave the same) and throws the samples away.
  - Its period is one quantum (1024 frames at the planned rate). The pacing is a pure `Pacer::due(now) -> frames`, tested with synthetic `Instant`s.
  - Catch-up after a starved thread is capped at 200 ms.
  - It keeps the same `new() -> Result<_, StartError { consumer }>` and `shutdown() -> Option<consumer>` contract.
- The engine holds `enum Output { PipeWire(PipewireOutput), Silent(SilentOutput) }`. This is a runtime choice, so it is an enum, not a trait. `ensure_output`, `close_output` and `open_output_on` match on it.
- ADR-028: the silent output's render calls bump the heartbeat, so its health is `Running`. It is never `Stalled` while the thread lives.
- ADR-041: the silent target's rates are every rate in `STANDARD_RATES`. `plan_stream` picks the track's rate (`BitPerfect`), and gapless preloads always match.
- In the console, Speakers shows a last row "None (no sound)", pressed when the target is `Silent`. The player bar shows a "No speaker" chip while it is selected, so nobody hunts for a broken DAC.
- In the CLI: `mdma output none`.
- The choice persists across restarts like any other speaker choice (see Decided 1 below).

### 5. What happens to "Play locally"

- Remove the track menu item "Play locally", the "On this device" strip, `localPlayer.js` and its tests. `formatOf`, `mimeOf`, `refused` and their tests move to `listenLogic.js`.
- `claimLocal`/`releaseLocal`/`onLocalFree` live in `localSound.js` ("one sound on this device at a time"). It stays separate from `gaplessChain.js` (§3): one is who may sound, the other is how parts join. A new recording claims the device before the old one stops, so listen-along does not come back in between.
- The recordings "Play locally" button stays until ADR-065 lands. It then becomes the node's Play (held listen), and the listen toggle covers listening on the device.
- Until then, a recording played locally claims the device, which pauses listen-along. The toggle shows "Paused: a recording is playing here". When the recording stops, listen-along carries on. Turning listen-along on stops the recording.
- `/export/<hash>` stays for downloads.

## Alternatives considered

- **Keep a separate local player** (59cd7af1). Rejected by Joakim: two experiences, two code paths.
- **PipeWire null sink** (`support.null-audio-sink` shipped as a `pipewire.conf.d` drop-in). Rejected:
  - WirePlumber makes it the default sink when the DAC is unplugged. The default output then reports `Running` into nothing, which defeats ADR-028's "no sound" signal.
  - Its rates come from the PipeWire graph config, not a device, so ADR-041 planning may resample or pin the graph.
  - It needs packaging plus a PipeWire restart, and it cannot be tested in memory (ADR-056).
- **Engine "discard" with no output at all** (headless drive). Rejected: nothing pulls `consumed_total`, so the position stops.
- **Drift correction with `playbackRate`.** Rejected: audible, and not needed at listening accuracy.
- **Sample-accurate sync** (Web Audio API scheduling, clock offset estimation). Rejected for now: listening, not cueing. Multi-GB FLAC rules out decoding into Web Audio.

## Consequences

- One experience. Whatever plays on the node can be heard on any browser that turns the toggle on. Several browsers can listen at once.
- With speaker "None" the node behaves like a headless server for headphone listening. Play facts, queue, Up next and preview all work unchanged.
- Two listeners in one room hear up to 250 ms of offset. That is accepted.
- A browser that cannot decode a format (old Safari with some FLAC) says so once per item and stays silent until the next item. The node is unaffected.
- `recordings.js` loses its private chain code to `gaplessChain.js` (less duplication).
- Future multi-deck mixing (ADR-017): listen-along follows the master output, as ADR-028's health already does.

## Slices

**S1. "None" speaker (engine silent output). Effort M, about 1.5 days. Runs in parallel with S2.**
- `playback_primitives`: add `OutputTarget`.
- `audio_output`: add `SilentOutput` and a pure `Pacer`. Extract the PipeWire render body into a shared `render_into(buf, &shared, &mut consumer)` if it is still inside the closure.
- `playback_engine`: add the `Output` enum and target-aware `set_output_target`. Silent rates are every rate in `STANDARD_RATES`. Persist `target` with backward-compatible config reading.
- `stream_source_protocol`: add `SetOutputTarget`.
- mdma-audio and mdma-playback: route the command and publish `OutputSelected`.
- Console: Speakers "None (no sound)" row and the player-bar "No speaker" chip.
- CLI: `mdma output none`.
- Tests:
  - `Pacer` with synthetic instants.
  - Engine with a silent output: health `Running`, the position advances, plan is `BitPerfect` at 44.1 and 96 kHz, gapless preload is accepted.
  - Config round-trip, including old files.
- Hardware check on stage2 only: a track plays, the console position advances, skip and gapless work, and switching to "None" and back to the DAC resumes where it was heard.

**S2. Listen-along core, one element. Effort M, about 1.5 days.**
- `listenLogic.js` (pure) holds the reconcile step of §2:
  - input: `{ store.player snapshot, receivedAt, element observation }`;
  - output: actions `load | seek | play | pause | none`;
  - also the median-of-3 / 250 ms / 3 s / 1500 ms rules, the lead EWMA and the "can't keep up" backoff.
- `listen.js`: the toggle in the player bar and full player, `localStorage` for on/off and volume, subscriptions to `player`, `position` and `queue`, `clockRuns` reused from player.js (export it).
- Track changes reload in this slice; gapless comes in S3.
- Deno tests drive the pure rules through every case:
  - preview, Back, seek jump, pause and resume;
  - node idle, offline, output stalled;
  - stall storm;
  - a late tick of the previous track (ignored, as in player.js).

**S3. Gapless chain shared with recordings. Effort S–M, about 1 day.**
- Extract `gaplessChain.js` from `recordings.js` `listen()`: two elements, the swap timer with the `ended` fallback, `partLengths` and `globalPosition`. `claimLocal`/`releaseLocal` stay in `localSound.js` (§5).
- `recordings.js` and `listen.js` both use it.
- Listen-along preloads `queue[0]` when less than 20 s are left.
- The existing recordings tests must stay green, with new chain tests.

**S4. Remove Play locally. Effort S, about 0.5 day. Lands in the same release as S2.**
- Delete the menu item (`lists.js:96`), `localPlayer.js`, the strip CSS (`app.css` around line 208) and the "Play locally" cases in `playnow.test.js` and `localPlayerLogic.test.js`.
- Move `formatOf`, `mimeOf` and `refused` (with their tests) to `listenLogic.js`.
- The recordings button keeps working through `localSound.js` and pauses listen-along while it plays.

**S5. Recordings follow (after ADR-065's node playback slice). Effort S, about 0.5 day.**
- `listenSource(now)` resolves a recording item to its parts through the ADR-065 listen answer.
- The recordings button becomes node Play (held listen).
- Remove the last local-only path.

**S6 (optional). Media Session. Effort S, about 0.5 day.**
- While listening, set `navigator.mediaSession` metadata and cover art.
- Lock-screen and headset play/pause/next call the node's actions (the same code path as the bar buttons).

Order: S1 runs in parallel with S2. Then S3, S4 in the same release as S2, S5 after ADR-065, and S6 any time after S2.

## Decided (Joakim, 2026-12-14)

1. **"None" survives a node restart.** Proposed default, accepted: yes, like any speaker choice. The "No speaker" chip in the player bar keeps it visible.
2. **Lock-screen and headset buttons control the node while you listen (S6).** Proposed default, accepted: yes. Pause on your earbuds pauses the node, which is the same experience as the node.

## Decided in the S2 review (2026-12-14)

1. **Offline plays out.** With the event stream lost, the browser keeps playing what it has and corrects nothing; it does not pause (§2).
2. **Node jumps are not element drift.** A seek or Back on the node resyncs at once, is not counted toward "Can't keep up" and is not backed off; only the element's own drift goes through median-of-3, 1500 ms and the back-off (§2).
3. **`seeked` counts as started** for the lead, but only while playing with enough data (`readyState >= 3`) (§2).
4. **"Tap to start listening here".** A browser that refuses to play without a gesture (after a reload with listening on) shows this note, in the player bar too (it takes the subtitle's place while shown, so touch screens see it, not only a tooltip), and the next press on the toggle starts playback instead of turning it off.
5. **The toggle while a recording holds the device** turns listening off. The toggle's accessible name is always "Listen on this device"; pressed says it is on, and the note is its description.

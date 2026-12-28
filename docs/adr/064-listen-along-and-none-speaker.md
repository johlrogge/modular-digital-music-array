# ADR-064: Listen along on this device; mute on the node

## Status

Proposed, 2026-12-14. Points marked **Decided** are Joakim's (2026-12-14); the rest is the architect's proposal.
Amended 2026-12-14 (Joakim): the "None" speaker (an engine silent output) became **mute**. The node keeps its selected speaker and renders silence (§4); the silent output and the null sink are rejected below as more than needed.
Amended 2026-12-15 (Joakim): a node with no usable speaker still plays. When the selected output cannot be opened, or stops pulling while something is loaded, the engine switches to a silent output paced by a monotonic clock and mutes the node (§6). This reverses part of the 'None speaker' rejection: the silent output is a fallback, never a speaker you choose.
Amended 2026-12-16 (Joakim): unmuting, or choosing a speaker, while the node plays silently first asks PipeWire whether the sink is there. If it is not listed, or PipeWire cannot say, the request is refused (`NoSpeaker`, "No speaker connected"): the node stays on the silent output and muted, the saved mute is not touched, and no unmuted state is ever reported (§6). Loading a track still opens the device when its sink is not listed yet, so a DAC that appears after boot is not shut out.
Amended 2026-12-28 (#237 slice 3, with ADR-065): recordings play on the node, and listen along follows them through `gaplessChain.js`. The browser's own recording player is gone, and with it `localSound.js` and the **held** mode ("Paused: a recording is playing here"): nothing else sounds on this device, so there is nothing to hold for. This supersedes, below: the `claimLocal`/`releaseLocal`/`onLocalFree` point of §5 (line 95), "`claimLocal`/`releaseLocal` stay in `localSound.js`" in S3 (line 154), "the recordings button keeps working through `localSound.js`" in S4 (line 162), the `held` row of the states table (line 218), and the "Not covered" note on a recording in one tab and listening along in another (line 237). Those were lines 94, 153, 161, 217 and 236 before this note. The `held` row of the transitions table (line 227) goes too. A recording the listen route refuses shows the route's words beside the toggle; one it can't answer for now says why while it lasts and is asked again at the next update.
Replaces the "Play locally" feature merged in 59cd7af1 (feat(console): play a track locally on this device).
Builds on ADR-028 (output health), ADR-031 (preview hold and seek), ADR-040 (pure view logic), ADR-041 (stream rate), ADR-056 (tests in memory). Works with ADR-065 (recordings play on the node as a held listen).

## Context

- "Play locally" (59cd7af1) gave the browser a second, separate player. It had its own transport and no queue, Up next, preview or play facts. That makes two experiences and two code paths.
- **Decided:** "I want the same experience as the node. If 'play locally' is just 'also stream to the browser' it will be just fine. If you don't want sound from the node then turn down the volume on the amplifier, maybe set the speaker to 'none'." Simplified the same day: not a "none" device, a mute.
- **Decided:** queue next/last/Replace work the same as playing on the node, through the same code path.
- What the console already has:
  - It learns about the node from SSE `/player/events`. `PositionUpdate` arrives about once a second and also right after every seek. `Track*`, `Preview*` and `QueueChanged` re-fetch `/api/player`.
  - `store.player` holds `{state, now, queue, output, position, preview}`.
  - The file of any track is served Range-seekable at `GET /export/<hash>`.
- The node's position is the number of samples its output has pulled (`consumed_total`). Playing with no sound still needs an output that pulls at real-time pace. The selected speaker already does: only what it is fed has to be silence.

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
- **Not following:** when the node is idle, or its clock does not run (paused, or the position not advancing), the browser pauses. It does not try to guess where the node is. Offline is not "not following": see the offline rule below.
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

### 4. Mute: the node keeps its selected output and renders silence

Clock, health and plays are unchanged.

- The node stays on its selected speaker or DAC. That output's callbacks keep pulling at the device's real-time pace, so `consumed_total`, positions, gapless switches and play facts run as they do unmuted. ADR-028 health stays honest: it is the real device's heartbeat, and a pulled DAC is still `Stalled` (until §6 falls back).
- The mute flag `muted` lives in the engine-owned `OutputShared`, next to `paused` and `gain`. The output callback's one `render` path heads for gain 0 while it is set:
  - samples are still popped and counted;
  - the next callback ramps down to 0 (no click), and every later one renders exact zeros;
  - unmuting ramps back up, and unity gain is bit-perfect again from the callback after.
  - Decode, resampling (ADR-041 planning) and the mixer are untouched, so muting changes no stream rate and re-creates no output.
- Node-wide and deckless (ADR-017 §2.5, like output selection). It survives track changes, gapless switches, previews, seeks and output re-creation, because `OutputShared` survives them.
- It is persisted in the audio config (`muted`, default `false`), so it survives a restart. Files written before mute read as unmuted.
- Wire:
  - `StreamCommand::SetMute { muted }`, answered `Ok`. `StreamResponse::Loaded` gains an optional `muted` next to `output`.
  - `Command::SetMute { muted }` (answers `Muted`) and `Command::GetMute`, answering `ResponseData::Muted(Option<bool>)` from mdma-playback's cache. `None` means the source has not reported a mute (an old source).
  - mdma-playback folds the source's reported mute into that cache on every `Loaded` poll, as it does health. It publishes a deckless `PlaybackEvent::MuteChanged { muted }` (topic `playback/mute`) when the mute moves, and on a successful `SetMute`.
  - Decoders built before this slice do not know `MuteChanged`. They get a decode error and carry on with the next message: the console relay drops it, the TUI shows it as malformed, the CLI prints "Failed to parse event".
  - From this slice on, `PlaybackEvent` has a `#[serde(other)] Unknown` variant, so a newer event decodes as `Unknown` and every consumer ignores it. The console relay treats `Unknown` as "not a playback event", so ACID events, which share the bus, are still relayed.
  - mdma-playback folds the health and the mute with one rule (`fold_report`: news only when the value moves; a source that reports none clears nothing), each into a single cache. The poll and `SetMute` both hold the source's lock until their cache is updated, so a poll answered before a mute cannot undo it.
  - Follow-up, once nodes older than this slice are gone: one deckless `GetNodeOutput` → `{ health, muted }` replaces the two reads (`GetOutputStatus`, `GetMute`) behind `GET /api/player`.
- Console:
  - `GET /api/player` gains `muted` (null from an old node), so a console knows on connect.
  - `POST /api/mute {muted}` answers like `GET /api/player`.
  - The speaker icon in the player bar and the full player toggles mute. Its accessible name is always "Mute" and `aria-pressed` says it is muted (no "Unmute" double negative); the tooltip says what a press does ("Mute speaker" / "Unmute speaker"). While muted it shows a crossed-out speaker. It is disabled for an old node and while offline. The headphones toggle (listen along, §1) sits right after it.
  - **Decided:** on phones mute lives in the full player. The phone bar keeps only like, play/pause and next.
  - The bar's speaker icon used to link to Settings → Speakers. That link now sits in the warning: when the output is down, the bar's subtitle "No audio output · choose a speaker" links to `#/settings/speakers`. Settings → Speakers is otherwise unchanged.
- CLI: `mdma playback mute` and `mdma playback unmute`, next to `set-output` and `get-output`. `mdma subscribe` prints the change.

### 5. What happens to "Play locally"

- Remove the track menu item "Play locally", the "On this device" strip, `localPlayer.js` and its tests. `formatOf`, `mimeOf`, `refused` and their tests move to `listenLogic.js`.
- `claimLocal`/`releaseLocal`/`onLocalFree` live in `localSound.js` ("one sound on this device at a time"). It stays separate from `gaplessChain.js` (§3): one is who may sound, the other is how parts join. A new recording claims the device before the old one stops, so listen-along does not come back in between.
- The recordings "Play locally" button stays until ADR-065 lands. It then becomes the node's Play (held listen), and the listen toggle covers listening on the device.
- Until then, a recording played locally claims the device, which pauses listen-along. The toggle shows "Paused: a recording is playing here". When the recording stops, listen-along carries on. Turning listen-along on stops the recording.
- `/export/<hash>` stays for downloads.

### 6. No speaker: the node plays silently, muted

The engine has two outputs behind one `Output`: the PipeWire stream and a silent output. Both run the same `render`, so pause, flush, drain, `consumed_total`, gapless switches and play facts are unchanged, and plays count as they do under mute. The silent output renders one quantum at a time toward a deadline (`start + frames / rate`) on a monotonic clock and throws the result away. It accepts every rate, so tracks play at their own rate (ADR-041). The fallback happens when the device fails to open, or when its heartbeat stalls (ADR-028) while something is loaded. A stall switches through the output-switch seek path, so the position carries on where it was heard. The fallback mutes the node through §4's mute, which is persisted. The node never returns to a speaker by itself. Unmuting, choosing a speaker or restarting tries the device again. Choosing a speaker keeps the mute. A restart plays muted, because the mute is persisted. Unmuting tries the device and unmutes; if the sink is listed but the device still fails to open, the node falls back and is muted again. If the sink is not listed at all (the DAC is switched off or unplugged), unmuting is refused before anything changes: the node stays silent and muted, the persisted mute stays, the engine answers `NoSpeaker`, mdma-audio answers `Error`, mdma-playback refuses and the console toasts the node's words and keeps showing the speaker muted. Choosing a speaker that is not listed is refused the same way. A sink that is listed but does not play, or that vanishes between the lookup and the open, still falls back through the open-failure and stall paths above. Nothing turns loud on its own. Health describes the speaker: `absent` while the silent output plays. No new health value is added. The console's clock runs while the node plays and its position advances (§2).

## Alternatives considered

- **Keep a separate local player** (59cd7af1). Rejected by Joakim: two experiences, two code paths.
- **A "None" speaker as an engine silent output** (`OutputTarget::Silent`; a `SilentOutput` thread paced by a monotonic deadline that runs the same render and discards; an `Output` enum in the engine; every standard rate as its rates). It was the first version of this ADR. Rejected as more than needed: a second clock to pace, test and keep honest, a new output kind through every layer, and a "No speaker" state that hides the real device's health. Mute gets the same result from the speaker that is already there. Revisited 2026-12-15: kept rejected as a speaker you choose, adopted as an automatic fallback presented as mute (§6).
- **PipeWire null sink** (`support.null-audio-sink` shipped as a `pipewire.conf.d` drop-in). Rejected as more than needed, and:
  - WirePlumber makes it the default sink when the DAC is unplugged. The default output then reports `Running` into nothing, which defeats ADR-028's "no sound" signal.
  - Its rates come from the PipeWire graph config, not a device, so ADR-041 planning may resample or pin the graph.
  - It needs packaging plus a PipeWire restart, and it cannot be tested in memory (ADR-056).
- **Engine "discard" with no output at all** (headless drive). Rejected: nothing pulls `consumed_total`, so the position stops.
- **Drift correction with `playbackRate`.** Rejected: audible, and not needed at listening accuracy.
- **Sample-accurate sync** (Web Audio API scheduling, clock offset estimation). Rejected for now: listening, not cueing. Multi-GB FLAC rules out decoding into Web Audio.

## Consequences

- One experience. Whatever plays on the node can be heard on any browser that turns the toggle on. Several browsers can listen at once.
- Muted, the node behaves like a headless server for headphone listening. Play facts, queue, Up next and preview all work unchanged. With no working speaker the node plays silently and shows as muted (§6). Unmute or choose a speaker to try the device again.
- Two listeners in one room hear up to 250 ms of offset. That is accepted.
- A browser that cannot decode a format (old Safari with some FLAC) says so once per item and stays silent until the next item. The node is unaffected.
- `recordings.js` loses its private chain code to `gaplessChain.js` (less duplication).
- Future multi-deck mixing (ADR-017): listen-along follows the master output, as ADR-028's health already does.

## Slices

**S1. Mute on the node. Effort S, about 0.5–1 day. Runs in parallel with S2.**
- `audio_output`: `OutputShared.muted`; `render` heads for gain 0 while it is set (ramped, then exact zeros).
- `playback_engine`: `set_muted`/`is_muted`, `EngineStatus.muted`, `muted` persisted in the audio config (old files read unmuted). Headless test pulls go through the output's `render`.
- `stream_source_protocol`: `SetMute`, and `muted` on `Loaded`. `media_protocol`: `SetMute`, `GetMute`, `ResponseData::Muted`. `event_protocol`: `MuteChanged`.
- mdma-audio routes `SetMute` and reports `muted`. mdma-playback caches it from the poll, answers `GetMute` and publishes `MuteChanged`.
- Console: `muted` on `/api/player`, `POST /api/mute`, and the speaker icon in the player bar and the full player as the mute toggle.
- CLI: `mdma playback mute` and `mdma playback unmute`.
- Tests:
  - render: ramp to 0, ending on `+0.0`, then exact zeros; consumed and heartbeat unchanged; ramp back up; an output created while muted is silent from its first callback; pause → mute → resume renders only zeros.
  - engine (in memory): muted pulls are zeros while the position advances; the mute holds across a new track, a seek, a gapless switch and an output switch; it persists across a restart.
  - Config: old files read unmuted. Protocol serde and old-source tolerance. Console JS logic for the icon.
- Hardware check on stage2 only: mute while a track plays on the DAC. The DAC goes silent within a quantum with no click, the console position keeps advancing, health stays `running`, gapless and skip work, unmute brings the sound back where the node is, the mute survives restarting mdma-audio, pause → mute → resume makes no sound at all, and the mute holds across a rate change (a 44.1 kHz track followed by a 96 kHz one, which re-creates the output).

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

**S7. Silent output fallback in the engine (§6). Effort M.**
- `audio_output`: `SilentOutput` (same surface as `PipewireOutput`, paced by a deadline on a monotonic clock) and the `Output` enum.
- `playback_engine`: `OutputSpec` records the kind (device or silent); device opening is injectable; fall back when the device fails to open or stalls (`silence_if_stalled`, called from mdma-audio's `Loaded` poll); unmute and choosing a speaker try the device again; `EngineStatus.silent` (logs only, not on the wire).
- mdma-audio: the `Loaded` poll runs the stall check; `SetMute` still answers `Ok`, and `Loaded` reports the mute the node ended in.

**S8. Console clock follows the position (§2).**
- The clock runs while the node plays and its position advances; it no longer looks at the output's health.

**S9 (optional). "Playing silently" on the wire.** A wire flag so a console can say why the node is muted. Not needed: the node shows as muted and its speaker as absent.

Order: S1 runs in parallel with S2. Then S3, S4 in the same release as S2, S5 after ADR-065, and S6 any time after S2.

## Decided (Joakim, 2026-12-14)

1. **Mute survives a node restart.** (First decided for the "None" speaker; it carries over to mute.) Yes, persisted with the audio config. The crossed-out speaker in the player bar keeps it visible.
2. **Lock-screen and headset buttons control the node while you listen (S6).** Proposed default, accepted: yes. Pause on your earbuds pauses the node, which is the same experience as the node.

## Decided in the S2 review (2026-12-14)

1. **Offline plays out.** With the event stream lost, the browser keeps playing what it has and corrects nothing; it does not pause (§2).
2. **Node jumps are not element drift.** A seek or Back on the node resyncs at once, is not counted toward "Can't keep up" and is not backed off; only the element's own drift goes through median-of-3, 1500 ms and the back-off (§2).
3. **`seeked` counts as started** for the lead, but only while playing with enough data (`readyState >= 3`) (§2).
4. **"Tap to start listening here".** A tab that has not played yet shows this note: one loaded with a saved "on" (it never plays on its own, see "Amendment: one follower per browser"), or a browser that refuses to play without a gesture. It shows in the player bar too (it takes the subtitle's place while shown, so touch screens see it, not only a tooltip), and the next press on the toggle starts playback instead of turning it off.
5. **The toggle while a recording holds the device** turns listening off. The toggle's accessible name is always "Listen on this device"; pressed says it is on, and the note is its description.

## Amendment: one estimate of the node's position (issue #233)

Measuring updates against a clock extrapolated to when they were handled made late and bunched position updates look like node jumps, and a jump seeks at once: on a loaded laptop a few hundred ms of audio replayed about once a second. §2 now reads:

- **One estimate** serves jump detection, drift and the seek target. Each position update of the track is a lower bound of where the node is: its position plus the time since it arrived (delivery only makes it older). The estimate is the largest bound over the last **3** updates; the window stops it ratcheting forward. A late or bunched update never moves it backwards. A clock that does not run (stall, pause) restarts the window.
- **A node jump** is an update that is more than **250 ms behind the last position the node reported**, or more than **2000 ms ahead of the estimate** (clearly more than a tick plus jitter). It restarts the window. It resyncs at once, past a request in flight and the back-off, but only when the element is actually off (the tolerance below): a false alarm seeks nothing.
- **Element drift** = element position − estimate, with an asymmetric tolerance: an element **behind** by more than 250 ms, or **ahead** by more than **700 ms**, is off (median of 3, at most once per 3 s; a single drift over 1500 ms at once). The estimate lags the truth by the delivery latency, which reads as the element being ahead; replaying audio is worse than starting late. Up to 700 ms of steady delivery latency is therefore tolerated, at the price that a node seek backwards by less than 700 ms is not followed.
- Node seeks smaller than the jump thresholds (for example 0.5 s forward, 0.8 s backward) are not jumps; the drift rule finds them within a few updates and they count toward "Can't keep up" like any element resync.

## Amendment: one follower per browser

The on/off choice is kept in `localStorage` (`mdma.listen`), shared by every tab and window of the origin, and every page restored a saved "on" by playing at once (Chrome allows that autoplay on a site with high media engagement). Nothing told the tabs about each other: a background tab played on its own while the tab in front showed "off"; pressing there started a second element, and pressing again stopped only that tab's own. The listener heard the DAC plus two browser streams and could not get just the DAC. Since the node's output may be dead and listening still follows, this could go on unnoticed. Listening along is now **one switch per browser, shown the same in every tab**, and loading a page never makes sound.

**States of a tab** (`listenLogic.js`; every transition is pure and returns `{ mode, follower, say }`, `listen.js` only applies the side effects):

| State | Meaning | Shown |
|---|---|---|
| off | listening along is off | not pressed |
| waiting | restored from a saved "on", never claimed | pressed, "Tap to start listening here" |
| on | this tab listens: it claimed. `blocked` only means the browser refused to play | pressed (refused: "Tap to start listening here") |
| held | this tab listens, a recording plays here (localSound.js) | pressed, "Paused: a recording is playing here" |
| elsewhere | another tab listens | pressed, "Playing in another tab" |

| State | Press | Hears claim | Hears off | Hears left | Hears query |
|---|---|---|---|---|---|
| off | on, says claim | elsewhere | off | waiting | none |
| waiting | on, says claim | elsewhere | off | waiting | none |
| on | off, says off | elsewhere\* | off\* | waiting\* | says claim |
| on, refused | plays again, says claim | elsewhere\* | off\* | waiting\* | says claim |
| held | off, says off | elsewhere\* | off\* | waiting\* | says claim |
| elsewhere | off, says off | elsewhere | off | waiting | none |

\* only when the message is newer than the tab's own claim; an older one is ignored.

- **Messages** go over a `BroadcastChannel` ("mdma.listen") as `{ kind, tab, at }`: `tab` is a random id per page, `at` is `Date.now()`. A **claim** says "I listen" (from a press, or in answer to a query, carrying the tab's own claim stamp). **off** says nobody listens (a press that turns it off, in any tab, turns every tab off; the stream is not moved: to move it, press off and then on in the tab you want). **left** says the tab that listened went away: the saved "on" stays, so every tab shows "Tap to start" and the next press anywhere claims. **query** is asked by a page that loads: a tab that listens answers with a claim, so the new tab shows "Playing in another tab" instead of "Tap to start"; no answer leaves it waiting (saved "on") or off.
- **Tie-break.** Two presses before either message arrives would leave two tabs sounding. A tab that sounds yields only to a claim, off or left **newer than its own claim**, ordered by (`at`, `tab`); an older message is ignored. Exactly one tab keeps sounding, the one with the later claim, and the other shows "elsewhere". The clock and the id are injected into the transitions, so this is tested without timers.
- **No autoplay on load.** A saved "on" restores to waiting: nothing is loaded, nothing plays, nothing is claimed from a tab that sounds. Only a press claims. The press loads and plays inside the gesture, exactly like a press in an off tab, and at the node's true position: **every tab keeps the node's clock** (`watch`: the position estimate and its samples, updated on every event whatever the tab shows), **only the tab that listens acts** (`decide`: load, seek, play, pause). A tab that is off, waiting or showing elsewhere therefore never starts from a stale or unknown position, and the press needs no wait for the next position update (which would fall outside the gesture on iOS). The node is observed once per event: `reconcile` is `watch` then `decide`. A follower the browser refused (`blocked`) does not load a new item either, until the press.
- **pagehide and pageshow.** On `pagehide` the tab that sounds says left, and every tab goes to the state a reload would give it (waiting for a saved "on", else off), letting go of the file and the device. On `pageshow` with `persisted` (back/forward cache) the page restores the same way from the storage and asks who sounds. Init, pagehide and pageshow share one restore transition.
- **Without `BroadcastChannel`** (an old browser) the tab talks to a channel that sends and hears nothing, through the same interface, so it behaves as a single tab: the saved "on" still waits for a press and never plays on load.
- **Not covered:** a recording played in one tab and listening along in another still overlap (localSound.js is per page).

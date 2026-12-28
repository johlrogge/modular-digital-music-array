// @ts-check
// Listen along on this device (ADR-064), as pure rules (ADR-040 section 4). No page, no network, no timers;
// listen.js owns the gapless chain (gaplessChain.js) the item plays through, and the toggle.
//
// The node always plays. Listening along makes THIS browser play the same item too, following the node's
// transport: it never sends a playback command, never touches a deck, the queue or the play facts.
//
// One step, reconcile(), compares what the node plays (the player snapshot, through the follower's own
// node clock from logic.js) with what the element does, and answers ONE action:
// load | join | seek | play | pause | none.
//
//   - Nothing to follow (the node is idle, paused, or its position not
//     advancing): pause, don't guess.
//   - Offline (the event stream is lost): play out what is there, no corrections. The next observation
//     after Connected resyncs.
//   - Another item than the element holds: load it at the node's position plus the lead.
//   - Playing on the node while the element is paused: play from the node's position plus the lead (one
//     rule for a resume, a seek while paused, a pause that overshot, and a press after "Tap to start").
//   - The element ended on the item the node still plays: wait for the node's next item.
//   - ONE estimate of the node's position (ADR-064 amendment): the largest lower bound (position + time
//     since arrival) over the last SAMPLE_WINDOW updates. Jump detection, drift and the seek target use it.
//   - The NODE jumped (a seek, Back on the same track): an update more than DRIFT_MS behind the last
//     reported position, or JUMP_FORWARD_MS ahead of the estimate. Resync at once (not counted as a
//     resync, whatever is pending or backed off), but only if the element is off (offBeyondTolerance).
//     Smaller node seeks are found by the drift rule, and count toward the storm.
//   - The ELEMENT drifts (element minus the estimate, at each position update): resync when the median
//     of the last 3 is beyond tolerance (at most once per RESYNC_GAP_MS), at once when one is over
//     JUMP_MS. Behind: DRIFT_MS; ahead: BACK_SEEK_MS (latency makes the estimate lag; no replays).
//     playbackRate is never touched.
//   - The lead is how long a request takes to sound: an EWMA of request -> `playing`, clamped.
//   - A stall (the element plays but has too little data) is not chased; once it plays again the drift
//     rule decides. STORM_COUNT element resyncs within STORM_WINDOW_MS is "Can't keep up": one try per
//     BACKOFF_MS, keep playing.
//   - A late position tick of the previous track is no position at all (as player.js does).
//   - A file that is gone, or a format this browser can't decode, is not tried again for that item.
//   - An item is its parts (gaplessChain.js): a track is its file; a recording's parts come from its
//     listen answer, asked for once (resolve) before it can load. A recording the listen route refuses
//     is refused in the route's words.
//   - The next track (#295, ADR-064 S3): queue[0] is offered to the chain (nextOf), which loads it
//     ahead by its own preload rule and starts it at the track's end. When the node switches to the
//     track the chain follows into, that is a join (no load, no request to time); anything else is the
//     normal load. A switch before the chain started it (a Skip) stops the old track at once.
import { clockRuns, nodeClock, clockMs, clockExpected, clockTick, clockSync, isRecordingRef } from "./logic.js";
import { isNetwork, nodeSaid, plainNodeWords } from "./errors.js";

/**
 * @typedef {import("./logic.js").NodeClock} NodeClock
 * @typedef {{ hash: string, ms: number, at: number }} Sample a position update: the node's position `ms` when it arrived at `at`
 * @typedef {{ hash: string, position_ms: number, duration_ms?: number | null }} Position
 * @typedef {{
 *   state: string,
 *   now: string | null,
 *   ref?: import("../../types/api.d.ts").PlayRef | null,
 *   offline?: boolean,
 *   output?: string | null,
 *   position?: Position | null,
 *   queue?: string[],
 *   preview?: unknown,
 * }} Snapshot
 * @typedef {{ item: string | null, ms: number, paused: boolean, ended: boolean, waiting: boolean, next?: string | null, nextPlays?: boolean }} Observation
 *   `next`: the item the chain follows into (gaplessChain's `following`); `nextPlays`: it plays already (`followingPlays`)
 * @typedef {{ item: string, notice: string }} Refusal
 * @typedef {import("./gaplessChain.js").Part} Part
 * @typedef {{ item: string, parts: Part[] }} Source a recording's parts, as its listen answer gave them
 * @typedef {{
 *   clock: NodeClock,
 *   samples: Sample[],
 *   lead: number,
 *   drifts: number[],
 *   resyncs: number[],
 *   lastResync: number,
 *   struggling: boolean,
 *   requestedAt: number | null,
 *   refused: Refusal | null,
 *   trouble: Refusal | null,
 *   source: Source | null,
 *   resolving: string | null,
 *   blocked: boolean,
 *   claimed: { at: number, tab: string } | null,
 * }} Follower
 * @typedef {{ type: "load", item: string, parts: Part[], atMs: number, play: boolean }
 *   | { type: "join", item: string, parts: Part[], atMs: number, play: boolean }
 *   | { type: "resolve", item: string, recording: string }
 *   | { type: "seek", atMs: number }
 *   | { type: "play", atMs: number | null }
 *   | { type: "pause" }
 *   | { type: "none" }} Action
 * @typedef {{ player: Snapshot, now: number, element: Observation, tick?: boolean }} Input
 */

/** The toggle's name (its aria-label, always) and its tooltip while on. */
export const LISTEN_HERE = "Listen on this device";
export const LISTENING_HERE = "Listening on this device";
/** The notes beside the toggle. */
export const CANT_KEEP_UP = "Can't keep up";
export const TAP_TO_LISTEN = "Tap to start listening here";
/** The note while a recording's listen answer can't be had for now. */
export const CANT_LOAD_RECORDING = "Couldn't load that recording";
export const PLAYING_ELSEWHERE = "Playing in another tab";

/** The lead before anything was measured, and its bounds (ms). */
export const LEAD_START_MS = 150;
export const LEAD_MAX_MS = 1000;
/** The weight of a new measurement in the lead's moving average. */
export const LEAD_ALPHA = 0.3;
/** Drift (ms) of an element behind the node whose median over the last 3 updates asks for a resync; also how far back an update must go to be a jump. */
export const DRIFT_MS = 250;
/** A position update this far (ms) ahead of the estimate is a seek on the node: clearly more than a tick plus jitter. */
export const JUMP_FORWARD_MS = 2000;
/** An element ahead of the node must be this far (ms) ahead to seek back: delivery latency reads as ahead. */
export const BACK_SEEK_MS = 700;
/** How many position updates the estimate looks back over: the window that stops it ratcheting forward. */
export const SAMPLE_WINDOW = 3;
/** One element drift this large (ms) resyncs at once. */
export const JUMP_MS = 1500;
/** The least time (ms) between two resyncs by the median rule. */
export const RESYNC_GAP_MS = 3000;
/** STORM_COUNT element resyncs within STORM_WINDOW_MS: "Can't keep up". */
export const STORM_COUNT = 3;
export const STORM_WINDOW_MS = 10000;
/** While it can't keep up: one try this often (ms). */
export const BACKOFF_MS = 10000;
/** How long (ms) the listen answer of a recording may take before the request is given up and asked again. */
export const LISTEN_TIMEOUT_MS = 10000;
/** A request with no `playing` after this long (ms) no longer holds the drift rule back. */
export const REQUEST_TIMEOUT_MS = 5000;

/** The address the element plays: the file as stored (format=original is the route's default). @param {string} hash */
export const sourceOf = (hash) => "/export/" + encodeURIComponent(hash);

/** The address of a recording's listen answer (GET /api/recordings/:id/listen). @param {string} recording */
export const listenOf = (recording) => "/api/recordings/" + encodeURIComponent(recording) + "/listen";

/**
 * The parts the audible item plays, in order: a track is one part, its file (length unknown until its
 * metadata); a recording is the parts of its listen answer, null until that came.
 * @param {Pick<Snapshot, "now" | "ref">} player
 * @param {Source | null} source
 * @returns {Part[] | null}
 */
export function partsOf(player, source) {
  if (!player.now) return null;
  if (isRecordingRef(player.ref)) return source && source.item === player.now ? source.parts : null;
  return [{ url: sourceOf(player.now), duration_ms: null }];
}

/**
 * The track the node plays after this one, for the chain to load ahead (when, is the chain's preload
 * rule) and start where this one ends: queue[0], else null. Not while a preview or a recording plays
 * (the node goes back to the held track then, not on), not with the length unknown, and not for the
 * same track again (the node does not switch items then: it starts it over).
 * @param {Snapshot} player
 * @returns {import("./gaplessChain.js").Next | null}
 */
export function nextOf(player) {
  const next = player.queue && player.queue[0];
  const pos = player.position;
  if (player.state === "idle" || !player.now || !next || next === player.now || player.preview || isRecordingRef(player.ref)) return null;
  if (!pos || pos.hash !== player.now || pos.duration_ms == null) return null;
  const parts = /** @type {Part[]} */ (partsOf({ now: next, ref: next }, null));
  return { key: next, part: parts[0], at: pos.duration_ms };
}

/** Nothing measured, nothing requested, no position known. @returns {Follower} */
export const initial = () => ({
  clock: nodeClock(),
  samples: [],
  lead: LEAD_START_MS,
  drifts: [],
  resyncs: [],
  lastResync: -Infinity,
  struggling: false,
  requestedAt: null,
  refused: null,
  trouble: null,
  source: null,
  resolving: null,
  blocked: false,
  claimed: null,
});

/**
 * Forget what belongs to the item and the session (a stopped listen), keep the lead (it is the device's)
 * and the node's clock with its samples (they are the node's).
 * @param {Follower} f
 * @returns {Follower}
 */
export const restart = (f) => ({ ...initial(), lead: f.lead, clock: f.clock, samples: f.samples });

/** @param {number} n @param {number} lo @param {number} hi */
const clamp = (n, lo, hi) => Math.max(lo, Math.min(hi, n));

/** @param {number[]} xs */
export function median(xs) {
  const s = xs.slice().sort((a, b) => a - b);
  const m = s.length >> 1;
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}

/**
 * The estimate: the largest of the samples' lower bounds at `now`.
 * @param {Sample[]} samples at least one
 * @param {number} now
 */
const lowerBound = (samples, now) => Math.max(...samples.map((s) => s.ms + Math.max(0, now - s.at)));

/**
 * Whether a drift (element minus node, ms) is worth a resync: behind > DRIFT_MS, ahead > BACK_SEEK_MS.
 * @param {number} drift
 */
const offBeyondTolerance = (drift) => (drift < 0 ? -drift > DRIFT_MS : drift > BACK_SEEK_MS);

/**
 * The clock and samples after this observation, and whether the node jumped (see the header). A position
 * update (`tick`) of the playing track sets the clock to the estimate; a late tick of the previous track
 * is no tick. Other observations only start, stop or reset the clock (clockSync, dropping the samples).
 * @param {NodeClock} c
 * @param {Snapshot} p
 * @param {number} now
 * @param {boolean} tick
 * @param {Sample[]} [samples]
 * @returns {{ clock: NodeClock, samples: Sample[], jumped: boolean, tick: boolean }}
 */
export function observeNode(c, p, now, tick, samples = []) {
  const runs = clockRuns(p);
  const pos = p.position;
  if (!tick || !pos || !p.now || pos.hash !== p.now) {
    const next = clockSync(c, p.now, now, runs);
    return { clock: next, samples: next.hash === c.hash && next.running === c.running ? samples : [], jumped: false, tick: false };
  }
  const known = c.hash === pos.hash && c.ms !== null;
  const held = samples.filter((s) => s.hash === pos.hash);
  const prior = held.length ? held : known && c.running ? [{ hash: pos.hash, ms: /** @type {number} */ (c.ms), at: c.at }] : [];
  const before = prior.length ? lowerBound(prior, now) : known ? clockExpected(c, now) : null;
  const reported = c.last && c.last.hash === pos.hash ? c.last.ms : c.ms;
  const jumped = known && before !== null && reported !== null && (pos.position_ms < reported - DRIFT_MS || pos.position_ms > before + JUMP_FORWARD_MS);
  const ticked = clockTick(c, pos, now, runs);
  const kept = jumped || !ticked.running ? [] : prior;
  const next = [...kept, { hash: pos.hash, ms: pos.position_ms, at: now }].slice(-SAMPLE_WINDOW);
  return { clock: { ...ticked, ms: ticked.running ? lowerBound(next, now) : pos.position_ms }, samples: ticked.running ? next : [], jumped, tick: true };
}

const NONE = /** @type {Action} */ ({ type: "none" });
const PAUSE = /** @type {Action} */ ({ type: "pause" });

/** Pause if the element plays, else nothing. @param {Observation} e @returns {Action} */
const stopped = (e) => (e.paused ? NONE : PAUSE);

/**
 * @typedef {{ follower: Follower, seen: ReturnType<typeof observeNode> }} Watched what an observation of the node made of the follower, and what it saw
 */

/**
 * Watch the node: every tab keeps the node's clock (position estimate, samples) up to date on every
 * event, whatever it does with the element, so a press can start at the true position inside the gesture.
 * Call it ONCE per event, then `decide` on its result: a second observation would consume the tick and
 * lose the jump. `tick` is true when the call comes from a position update.
 * @param {Follower} before
 * @param {{ player: Snapshot, now: number, tick?: boolean }} input
 * @returns {Watched}
 */
export function watch(before, { player, now, tick = false }) {
  const seen = observeNode(before.clock, player, now, tick, before.samples);
  return { follower: { ...before, clock: seen.clock, samples: seen.samples }, seen };
}

/**
 * One reconcile step: the action that brings the element towards the node, and the follower after it.
 * Only the tab that listens decides. The drift is measured only on a position update (the tick of `watch`).
 * @param {Watched} watched
 * @param {Observation} element
 * @param {Snapshot} player
 * @param {number} now
 * @returns {{ follower: Follower, action: Action }}
 */
export function decide({ follower: f, seen }, element, player, now) {
  const c = seen.clock;
  if (player.offline) return { follower: f, action: NONE };
  const item = player.state === "idle" ? null : player.now;
  if (!item) return { follower: f, action: stopped(element) };
  if (f.refused && f.refused.item === item) return { follower: f, action: stopped(element) };
  const nodeMs = c.hash === item ? clockMs(c, now) : null;
  const playing = c.hash === item && c.running;
  const ahead = (/** @type {number} */ ms) => Math.round(ms + f.lead);

  if (element.item !== item) {
    const parts = partsOf(player, f.source);
    const fresh = { ...f, drifts: [], resyncs: [], struggling: false, lastResync: -Infinity, refused: null };
    // The track the chain follows into: once the node's position on it comes, it is joined. Until then a
    // chain that started it at the track's end plays on; one that has not (the node switched first: a
    // Skip) stops the old track, keeping the spare. Only a chain that plays it already has nothing to
    // time: a join that starts it (from the spare, or loaded when the spare had none) is a request.
    if (parts && element.next === item && !f.blocked) {
      if (nodeMs === null) return { follower: f, action: element.nextPlays ? NONE : stopped(element) };
      return { follower: { ...fresh, requestedAt: playing && !element.nextPlays ? now : null }, action: { type: "join", item, parts, atMs: playing ? ahead(nodeMs) : Math.round(nodeMs), play: playing } };
    }
    // A recording's parts are asked for once, as soon as it is audible (also before its position, or a
    // press, comes); the element stops meanwhile. A passing failure asks again at the next update.
    if (!parts) {
      if (f.resolving === item || !isRecordingRef(player.ref)) return { follower: f, action: stopped(element) };
      return { follower: { ...f, resolving: item }, action: { type: "resolve", item, recording: player.ref.recording } };
    }
    // Where the new item is not known yet (its position has not come): the old one must not play on.
    if (nodeMs === null) return { follower: f, action: stopped(element) };
    // A browser that refused: nothing is loaded until the press, which loads and plays inside the gesture.
    if (f.blocked) return { follower: f, action: stopped(element) };
    return {
      follower: { ...fresh, requestedAt: playing ? now : null },
      action: { type: "load", item, parts, atMs: playing ? ahead(nodeMs) : Math.round(nodeMs), play: playing },
    };
  }

  if (!playing) return { follower: { ...f, drifts: [] }, action: stopped(element) };
  // The node jumped and this element is off: follow at once, replacing whatever was in flight.
  if (seen.jumped && nodeMs !== null && !element.paused && offBeyondTolerance(element.ms - nodeMs)) {
    return { follower: { ...f, drifts: [], requestedAt: now }, action: { type: "seek", atMs: ahead(nodeMs) } };
  }
  // Played to its end before the node: the node's next item comes as an item change. (An ended element
  // is paused; a node that jumped back is followed by the play below.)
  if (element.ended && !seen.jumped) return { follower: f, action: NONE };
  if (element.paused) {
    // A browser that wants a gesture first: wait for it, don't ask again on every update.
    if (f.blocked) return { follower: f, action: NONE };
    return { follower: { ...f, requestedAt: now, drifts: [] }, action: { type: "play", atMs: nodeMs === null ? null : ahead(nodeMs) } };
  }

  // Playing: measure the drift on a position update, unless a request or a stall is still settling.
  const pending = f.requestedAt !== null && now - f.requestedAt < REQUEST_TIMEOUT_MS;
  if (!seen.tick || pending || element.waiting || nodeMs === null) return { follower: f, action: NONE };
  const drift = element.ms - nodeMs;
  const drifts = [...f.drifts, drift].slice(-3);
  const since = now - f.lastResync;
  if (f.struggling && since < BACKOFF_MS) return { follower: { ...f, drifts }, action: NONE };
  const jump = Math.abs(drift) > JUMP_MS;
  const steady = drifts.length === 3 && offBeyondTolerance(median(drifts)) && since >= RESYNC_GAP_MS;
  if (jump || steady) {
    const resyncs = [...f.resyncs.filter((t) => now - t < STORM_WINDOW_MS), now];
    return {
      follower: { ...f, drifts: [], resyncs, lastResync: now, requestedAt: now, struggling: f.struggling || resyncs.length >= STORM_COUNT },
      action: { type: "seek", atMs: ahead(nodeMs) },
    };
  }
  // Kept up for a whole back-off period: no longer struggling.
  return { follower: { ...f, drifts, struggling: f.struggling && since < BACKOFF_MS }, action: NONE };
}

/**
 * Watch, then decide: one step for a follower that listens.
 * @param {Follower} before
 * @param {Input} input
 * @returns {{ follower: Follower, action: Action }}
 */
export const reconcile = (before, { player, now, element, tick = false }) => decide(watch(before, { player, now, tick }), element, player, now);

/**
 * The element started sounding (`playing`, or `seeked` while playing with enough data): the time since
 * the request feeds the lead. A `playing` after a stall has no request and changes nothing but `blocked`.
 * @param {Follower} f
 * @param {number} now
 * @returns {Follower}
 */
export function started(f, now) {
  if (f.requestedAt === null) return f.blocked ? { ...f, blocked: false } : f;
  const took = now - f.requestedAt;
  return { ...f, lead: clamp(f.lead + LEAD_ALPHA * (took - f.lead), 0, LEAD_MAX_MS), requestedAt: null, blocked: false };
}

/**
 * The browser refused to start without a gesture: wait for one.
 * @param {Follower} f
 * @returns {Follower}
 */
export const blocked = (f) => ({ ...f, blocked: true, requestedAt: null });

/**
 * The listener pressed the toggle (a gesture): the browser may play now.
 * @param {Follower} f
 * @returns {Follower}
 */
export const unblocked = (f) => ({ ...f, blocked: false });

/**
 * This device can't play `item`: it is not tried again until the node plays something else.
 * @param {Follower} f
 * @param {string} item
 * @param {string} notice
 * @returns {Follower}
 */
export const refuse = (f, item, notice) => ({ ...f, refused: { item, notice }, requestedAt: null });

/**
 * The listen answer of recording `item` came: its parts are known, the next step loads them. An answer
 * for a request this follower no longer waits for (it started over) changes nothing.
 * @param {Follower} f
 * @param {string} item
 * @param {import("../../types/api.d.ts").ListenAnswer} answer
 * @returns {Follower}
 */
export const resolved = (f, item, answer) => (f.resolving === item ? { ...f, resolving: null, trouble: null, source: { item, parts: answer.parts } } : f);

/**
 * Asking for recording `item`'s listen answer failed with `e` (core.js's ApiError: status 0 when no
 * answer came, or it was given up). A 404 is a recording that can't be heard: refused, in the route's
 * own words. Anything passing is asked again at the next update (one try per store event), and the
 * toggle says why it is not heard meanwhile (`trouble`), never an empty note: the node's words, else
 * the console's for a lost connection (errors.js) or the HTTP status (errorText).
 * @param {Follower} f
 * @param {string} item
 * @param {import("./errors.js").Failure} e
 * @returns {Follower}
 */
export function unresolved(f, item, e) {
  if (f.resolving !== item) return f;
  const asked = { ...f, resolving: null };
  const said = isNetwork(e) ? null : nodeSaid(e);
  if (e.status === 404) return refuse(asked, item, said || errorText({ status: 404, recording: true }));
  const why = said ? CANT_LOAD_RECORDING + ": " + said : isNetwork(e) ? plainNodeWords(e) : errorText({ status: e.status, recording: true });
  return { ...asked, trouble: { item, notice: why + " (trying again)" } };
}

/* ------------------------------------------------------------ one follower per browser */

// The toggle is ONE switch per browser, shown the same in every tab. Every tab of the origin shares the
// saved on/off, and the tabs tell each other (a BroadcastChannel); at most one sounds. A tab is:
//   off        listening along is off
//   waiting    restored from a saved on, never claimed: "Tap to start listening here"
//   on         this tab listens (it claimed); `blocked` only means the browser refused to play: a press retries
//   elsewhere  another tab listens: shown pressed, "Playing in another tab"
// Only a press claims the stream; loading a page never does. Every transition returns the whole next
// state and the messages to say: { mode, follower, say }; listen.js only applies the side effects.
//
//   state       press                      hears claim  hears off  hears left  hears query
//   off         on, says claim             elsewhere    off        waiting     -
//   waiting     on, says claim             elsewhere    off        waiting     -
//   on          off, says off              elsewhere*   off*       waiting*    answers claim
//   on, refused on (unblocked), says claim elsewhere*   off*       waiting*    answers claim
//   elsewhere   off, says off              elsewhere    off        waiting     -
//   (* only when the message is newer than this tab's own claim, ordered by (at, tab); older is ignored)
//   pagehide: the tab that sounds says left; every tab goes where a reload would put it (restore).
//   restore:  a saved on is waiting, anything else is off; it says query, and a tab that sounds answers claim.
// Every tab keeps the node's clock (watch, on every event); only the tab that listens acts (decide).
/** What a tab says: it starts sounding, turns off, leaves, or (just loaded) asks who sounds. */
export const LISTEN_CLAIM = "claim";
export const LISTEN_OFF = "off";
export const LISTEN_LEFT = "left";
export const LISTEN_QUERY = "query";

/**
 * @typedef {"off" | "waiting" | "on" | "elsewhere"} Mode
 * @typedef {{ tab: string, at: number }} Env this page's id (random, one per page) and the time (ms)
 * @typedef {{ kind: string, tab: string, at: number }} Message
 * @typedef {{ mode: Mode, follower: Follower, say: Message[] }} Next
 */

/** Whether this tab is the one that listens: it claimed (playing, or refused by the browser). @param {Mode} mode */
export const sounds = (mode) => mode === "on";

/** @param {string} kind @param {Env} env @returns {Message} */
const message = (kind, env) => ({ kind, tab: env.tab, at: env.at });

/** Whether `m` is later than the claim `c`: ordered by (at, tab). @param {Env} m @param {Env} c */
const newer = (m, c) => (m.at !== c.at ? m.at > c.at : m.tab > c.tab);

/** What a tab becomes when it hears of another that listens, nobody, or that one leaving. */
const HEARD = new Map([[LISTEN_CLAIM, /** @type {Mode} */ ("elsewhere")], [LISTEN_OFF, /** @type {Mode} */ ("off")], [LISTEN_LEFT, /** @type {Mode} */ ("waiting")]]);

/**
 * The press on the toggle. A tab that is off or waiting starts (a fresh follower: the press is the
 * gesture) and claims; one the browser refused plays again and claims anew; every other state turns
 * listening off everywhere.
 * @param {Mode} mode
 * @param {Follower} f
 * @param {Env} env
 * @returns {Next}
 */
export function onPress(mode, f, env) {
  const claimed = { at: env.at, tab: env.tab };
  if (mode === "on" && f.blocked) return { mode: "on", follower: { ...unblocked(f), claimed }, say: [message(LISTEN_CLAIM, env)] };
  if (sounds(mode) || mode === "elsewhere") return { mode: "off", follower: restart(f), say: [message(LISTEN_OFF, env)] };
  return { mode: "on", follower: { ...restart(f), claimed }, say: [message(LISTEN_CLAIM, env)] };
}

/**
 * Another tab said `m`. A claim means it listens (this one shows elsewhere), an off means nobody does, a
 * left means it went but the saved on stays (waiting). A tab that sounds yields only to a message newer
 * than its own claim. A query is answered with a claim by the tab that sounds.
 * @param {Mode} mode
 * @param {Follower} f
 * @param {Message} m
 * @param {Env} env
 * @returns {Next}
 */
export function onHear(mode, f, m, env) {
  const claimed = /** @type {Env} */ (f.claimed); // a tab that sounds always has claimed
  const say = m.kind === LISTEN_QUERY && sounds(mode) ? [message(LISTEN_CLAIM, claimed)] : [];
  const to = HEARD.get(m.kind);
  if (!to || (sounds(mode) && !newer(m, claimed))) return { mode, follower: f, say };
  return { mode: to, follower: restart(f), say };
}

/**
 * A page loaded or came back from the back/forward cache, with `saved` ("on" | "off" | null) in the
 * shared storage: an "on" is waiting for a press, never claimed, and no sound starts. It asks who sounds.
 * @param {string | null} saved
 * @param {Follower} f
 * @param {Env} env
 * @returns {Next}
 */
export const onRestore = (saved, f, env) => ({ mode: saved === "on" ? "waiting" : "off", follower: restart(f), say: [message(LISTEN_QUERY, env)] });

/**
 * The page is going away (it may be kept and shown again): the tab that sounds says left, and every tab
 * goes where a reload would put it (what the shared storage says: on unless this tab was off).
 * @param {Mode} mode
 * @param {Follower} f
 * @param {Env} env
 * @returns {Next}
 */
export function onLeave(mode, f, env) {
  const back = onRestore(mode === "off" ? "off" : "on", f, env);
  return { ...back, say: sounds(mode) ? [message(LISTEN_LEFT, env)] : [] };
}

/**
 * What the toggle shows: pressed or not, its tooltip, and the note beside it ("" for none). Its
 * accessible name is always LISTEN_HERE; pressed says whether it is on, the note describes it.
 * `mode`: off; waiting (a saved on, tap to start); on (following); elsewhere (another tab listens).
 * @param {Mode} mode
 * @param {Follower} f
 * @param {Snapshot} p
 */
export function view(mode, f, p) {
  if (mode === "off") return { pressed: false, tooltip: LISTEN_HERE, note: "" };
  let note = "";
  if (mode === "elsewhere") note = PLAYING_ELSEWHERE;
  else if (mode === "waiting") note = TAP_TO_LISTEN;
  else if (f.refused && f.refused.item === p.now) note = f.refused.notice;
  else if (f.trouble && f.trouble.item === p.now) note = f.trouble.notice;
  else if (f.blocked) note = TAP_TO_LISTEN;
  else if (f.struggling) note = CANT_KEEP_UP;
  return { pressed: true, tooltip: note ? LISTENING_HERE + ": " + note : LISTENING_HERE, note };
}

/* ------------------------------------------------------------ failures and formats */

/** The element's MediaError codes (HTMLMediaElement). */
export const MEDIA_ERR_ABORTED = 1;
export const MEDIA_ERR_NETWORK = 2;
export const MEDIA_ERR_DECODE = 3;
export const MEDIA_ERR_SRC_NOT_SUPPORTED = 4;

/**
 * What a failed load means. `code` is the element's error, and after it the node was asked about the
 * file (a HEAD): `reached` whether it answered, `status` its failing status (null when ok) and `format`
 * the file's. Refuse the item (not tried again until the node plays another) only when the file is gone
 * (404) or this browser can't decode it; anything passing (a lost connection, a 503, no answer, an
 * abort) is tried again at the next update. `recording` says the item is a recording (its words).
 * @param {{ code: number | null, reached: boolean, status?: number | null, format?: string | null, recording?: boolean }} f
 * @returns {{ refuse: string } | { retry: true }}
 */
export function failure({ code, reached, status = null, format = null, recording = false }) {
  if (status === 404) return { refuse: errorText({ status, recording }) };
  if (!reached || (status && status >= 400) || code === MEDIA_ERR_NETWORK) return { retry: true };
  if (code === MEDIA_ERR_DECODE || code === MEDIA_ERR_SRC_NOT_SUPPORTED) return { refuse: errorText({ format }) };
  return { retry: true };
}

/**
 * The note for a failure. A known HTTP failure of the file says that; a network error says the
 * connection; anything else is the device refusing the format, named when it is known. A recording
 * (`recording`) is named as one.
 * @param {{ format?: string | null, status?: number | null, code?: number | null, recording?: boolean }} f
 */
export function errorText({ format, status, code, recording = false }) {
  const that = recording ? "recording" : "track";
  if (status === 404) return "That " + that + "'s file is gone from the node";
  if (status && status >= 400) return "Couldn't load that " + that + " (HTTP " + status + ")";
  if (code === MEDIA_ERR_NETWORK) return "Lost the connection while loading that " + that;
  return "This device can't play this file" + (format ? " (" + format + ")" : "");
}

/** MIME types for the formats the library holds, by file extension, for canPlayType. */
const MIME = {
  FLAC: "audio/flac",
  MP3: "audio/mpeg",
  AIFF: "audio/aiff",
  AIF: "audio/aiff",
  WAV: "audio/wav",
  OGG: "audio/ogg",
  OPUS: "audio/ogg; codecs=opus",
  M4A: "audio/mp4",
  AAC: "audio/aac",
};

/** The MIME type to ask canPlayType about, or null when unknown (then only playing it tells). @param {string | null} format */
export const mimeOf = (format) => (format && /** @type {Record<string, string>} */ (MIME)[format]) || null;

/**
 * The format of the download, upper case ("FLAC", "AIFF"), from its headers: the extension of the
 * filename in Content-Disposition (the node names it after the stored file), else the Content-Type's
 * subtype. null when neither says.
 * @param {string | null} contentType
 * @param {string | null} disposition
 */
export function formatOf(contentType, disposition) {
  const name = disposition && /filename="([^"]*)"/i.exec(disposition);
  const ext = name && /\.([A-Za-z0-9]{1,5})$/.exec(name[1]);
  if (ext) return ext[1].toUpperCase();
  const sub = contentType && /^audio\/(?:x-)?([a-z0-9]+)/i.exec(contentType.trim());
  if (!sub) return null;
  const s = sub[1].toUpperCase();
  return s === "MPEG" ? "MP3" : s;
}

/**
 * Whether to give up before playing: only when the type is known and the browser says outright it
 * can't ("" from canPlayType). "maybe" and "probably" are tried; an unknown type is tried too.
 * @param {string | null} mime
 * @param {string} answer canPlayType's answer for `mime`
 */
export const refused = (mime, answer) => !!mime && answer === "";

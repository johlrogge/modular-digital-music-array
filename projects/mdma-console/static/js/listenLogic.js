// @ts-check
// Listen along on this device (ADR-064), as pure rules (ADR-040 section 4). No page, no network, no timers;
// listen.js owns the one <audio> element and the toggle.
//
// The node always plays. Listening along makes THIS browser play the same item too, following the node's
// transport: it never sends a playback command, never touches a deck, the queue or the play facts.
//
// One step, reconcile(), compares what the node plays (the player snapshot, through the follower's own
// node clock from logic.js) with what the element does, and answers ONE action:
// load | seek | play | pause | none.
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
import { clockRuns, nodeClock, clockMs, clockExpected, clockTick, clockSync } from "./logic.js";

/**
 * @typedef {import("./logic.js").NodeClock} NodeClock
 * @typedef {{ hash: string, ms: number, at: number }} Sample a position update: the node's position `ms` when it arrived at `at`
 * @typedef {{ hash: string, position_ms: number, duration_ms?: number | null }} Position
 * @typedef {{
 *   state: string,
 *   now: string | null,
 *   offline?: boolean,
 *   output?: string | null,
 *   position?: Position | null,
 * }} Snapshot
 * @typedef {{ item: string | null, ms: number, paused: boolean, ended: boolean, waiting: boolean }} Observation
 * @typedef {{ item: string, notice: string }} Refusal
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
 *   blocked: boolean,
 * }} Follower
 * @typedef {{ type: "load", item: string, src: string, atMs: number, play: boolean }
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
export const HELD_BY_RECORDING = "Paused: a recording is playing here";
export const TAP_TO_LISTEN = "Tap to start listening here";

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
/** A request with no `playing` after this long (ms) no longer holds the drift rule back. */
export const REQUEST_TIMEOUT_MS = 5000;

/** The address the element plays: the file as stored (format=original is the route's default). @param {string} hash */
export const sourceOf = (hash) => "/export/" + encodeURIComponent(hash);

/** The parts an item plays, in order. A track is one part; a recording's parts come in a later slice. @param {string} item */
export const partsOf = (item) => [sourceOf(item)];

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
  blocked: false,
});

/**
 * Forget what belongs to the item and the session (a stopped listen), keep the lead (it is the device's)
 * and the node's clock (it is the node's).
 * @param {Follower} f
 * @returns {Follower}
 */
export const restart = (f) => ({ ...initial(), lead: f.lead, clock: f.clock });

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
 * One reconcile step: the action that brings the element towards the node, and the follower after it.
 * `tick` is true when the call comes from a position update: only then can the node jump or the
 * element's drift be measured.
 * @param {Follower} before
 * @param {Input} input
 * @returns {{ follower: Follower, action: Action }}
 */
export function reconcile(before, { player, now, element, tick = false }) {
  const seen = observeNode(before.clock, player, now, tick, before.samples);
  const f = { ...before, clock: seen.clock, samples: seen.samples };
  const c = seen.clock;
  if (player.offline) return { follower: f, action: NONE };
  const item = player.state === "idle" ? null : player.now;
  if (!item) return { follower: f, action: stopped(element) };
  if (f.refused && f.refused.item === item) return { follower: f, action: stopped(element) };
  const nodeMs = c.hash === item ? clockMs(c, now) : null;
  const playing = c.hash === item && c.running;
  const ahead = (/** @type {number} */ ms) => Math.round(ms + f.lead);

  if (element.item !== item) {
    // Where the new item is not known yet (its position has not come): the old one must not play on.
    if (nodeMs === null) return { follower: f, action: stopped(element) };
    const fresh = { ...f, drifts: [], resyncs: [], struggling: false, lastResync: -Infinity, refused: null };
    return {
      follower: { ...fresh, requestedAt: playing ? now : null },
      action: { type: "load", item, src: partsOf(item)[0], atMs: playing ? ahead(nodeMs) : Math.round(nodeMs), play: playing },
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
 * What the toggle shows: pressed or not, its tooltip, and the note beside it ("" for none). Its
 * accessible name is always LISTEN_HERE; pressed says whether it is on, the note describes it.
 * `mode`: off; on (following); held (a recording plays on this device).
 * @param {"off" | "on" | "held"} mode
 * @param {Follower} f
 * @param {Snapshot} p
 */
export function view(mode, f, p) {
  if (mode === "off") return { pressed: false, tooltip: LISTEN_HERE, note: "" };
  let note = "";
  if (mode === "held") note = HELD_BY_RECORDING;
  else if (f.refused && f.refused.item === p.now) note = f.refused.notice;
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
 * abort) is tried again at the next update.
 * @param {{ code: number | null, reached: boolean, status?: number | null, format?: string | null }} f
 * @returns {{ refuse: string } | { retry: true }}
 */
export function failure({ code, reached, status = null, format = null }) {
  if (status === 404) return { refuse: errorText({ status }) };
  if (!reached || (status && status >= 400) || code === MEDIA_ERR_NETWORK) return { retry: true };
  if (code === MEDIA_ERR_DECODE || code === MEDIA_ERR_SRC_NOT_SUPPORTED) return { refuse: errorText({ format }) };
  return { retry: true };
}

/**
 * The note for a failure. A known HTTP failure of the file says that; a network error says the
 * connection; anything else is the device refusing the format, named when it is known.
 * @param {{ format?: string | null, status?: number | null, code?: number | null }} f
 */
export function errorText({ format, status, code }) {
  if (status === 404) return "That track's file is gone from the node";
  if (status && status >= 400) return "Couldn't load that track (HTTP " + status + ")";
  if (code === MEDIA_ERR_NETWORK) return "Lost the connection while loading that track";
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

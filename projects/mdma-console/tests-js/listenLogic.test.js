// Listen along on this device (ADR-064): one reconcile step through every case, the node jump rule, the
// element drift rules, the lead, failures and formats, and the toggle's words. No page, no network, no timers.
import {
  reconcile,
  observeNode,
  started,
  blocked,
  unblocked,
  refuse,
  resolved,
  unresolved,
  restart,
  initial,
  view,
  median,
  sourceOf,
  listenOf,
  partsOf,
  nextOf,
  failure,
  errorText,
  formatOf,
  mimeOf,
  refused,
  onPress,
  onHear,
  onLeave,
  onRestore,
  watch,
  sounds,
  PLAYING_ELSEWHERE,
  LISTEN_QUERY,
  LISTEN_CLAIM,
  LISTEN_OFF,
  LISTEN_LEFT,
  LEAD_START_MS,
  LEAD_MAX_MS,
  BACKOFF_MS,
  RESYNC_GAP_MS,
  REQUEST_TIMEOUT_MS,
  LISTEN_HERE,
  LISTENING_HERE,
  CANT_KEEP_UP,
  CANT_LOAD_RECORDING,
  TAP_TO_LISTEN,
  MEDIA_ERR_ABORTED,
  MEDIA_ERR_NETWORK,
  MEDIA_ERR_DECODE,
  MEDIA_ERR_SRC_NOT_SUPPORTED,
} from "../static/js/listenLogic.js";
import { nodeClock, clockTick, STALL_MS } from "../static/js/logic.js";
import { api, ApiError } from "../static/js/core.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const A = "sha256:aa";
const B = "sha256:bb";
const PV = "sha256:pv";
const T = 100000; // the time of the follower's last position update
const L = LEAD_START_MS;

const pos = (ms, hash = A) => ({ hash, position_ms: ms });
/** The parts of track `hash` as a load carries them: its file, length unknown. */
const track = (hash) => partsOf({ now: hash, ref: hash }, null);

/** The node plays A at `ms`, the output running. */
const node = (ms = 10000, over = {}) => ({ state: "playing", now: A, offline: false, output: "running", position: pos(ms), preview: null, ...over });
/** The element plays A at `ms`. */
const element = (ms = 10000, over = {}) => ({ item: A, ms, paused: false, ended: false, waiting: false, ...over });
/** A follower whose clock saw A at `ms` at time T, running (or not), with `over`. */
const following = (over = {}, ms = 10000, running = true) => ({ ...initial(), clock: clockTick(nodeClock(), pos(ms), T, running), ...over });

/** An observation that is not a position update, at `now`. */
const look = (f, player, el, now = T) => reconcile(f, { player, now, element: el });
/** A position update `player.position` arriving at `now`. */
const tick = (f, player, el, now) => reconcile(f, { player, now, element: el, tick: true });

/** Steady playback: the i-th update after T, the node at 10 s + i s, the element `off` ms from it. */
const steady = (f, i, off = 0, over = {}) => tick(f, node(10000 + 1000 * i), element(10000 + 1000 * i + off, over), T + 1000 * i);

/* ------------------------------------------------------------ what to play */

Deno.test("node idle: the element pauses, and a paused one is left alone", () => {
  const idle = node(0, { state: "idle", now: null, position: null });
  eq(look(following(), idle, element()).action, { type: "pause" });
  eq(look(following(), idle, element(0, { paused: true })).action, { type: "none" });
});

Deno.test("the first update of an item the element does not hold: load at the node's position plus the lead, and play", () => {
  const r = tick(initial(), node(), element(0, { item: null, paused: true }), T);
  eq(r.action, { type: "load", item: A, parts: [{ url: "/export/sha256%3Aaa", duration_ms: null }], atMs: 10000 + L, play: true });
  eq(r.follower.requestedAt, T); // the lead is measured from here
});

Deno.test("between updates the node's position runs on: a load 200 ms later lands 200 ms further", () => {
  eq(look(following(), node(), element(0, { item: B }), T + 200).action.atMs, 10000 + 200 + L);
});

Deno.test("the extrapolation stops EXTRAPOLATE_CAP_MS (1500 ms) past the last update", () => {
  eq(look(following(), node(), element(0, { item: B }), T + 9000).action.atMs, 10000 + 1500 + L);
});

Deno.test("node paused on another item: load it where the node stands, paused, no lead and no request", () => {
  const r = tick(initial(), node(10000, { state: "paused" }), element(0, { item: B }), T);
  eq(r.action, { type: "load", item: A, parts: track(A), atMs: 10000, play: false });
  eq(r.follower.requestedAt, null);
});

Deno.test("preview: the node previews another track, the element loads it like any other item", () => {
  const pv = node(30000, { now: PV, position: pos(30000, PV), preview: { back_to: A, back_at_ms: 42000 } });
  const r = tick(following(), pv, element(), T + 500);
  eq(r.action, { type: "load", item: PV, parts: track(PV), atMs: 30000 + L, play: true });
});

Deno.test("Back: the node returns to the held track where it was, the element follows by the same rule", () => {
  const f = { ...initial(), clock: clockTick(nodeClock(), pos(31000, PV), T, true) };
  eq(tick(f, node(42000), element(31500, { item: PV }), T + 500).action, { type: "load", item: A, parts: track(A), atMs: 42000 + L, play: true });
});

Deno.test("a new item whose position has not come yet: the old one stops, nothing is guessed", () => {
  const fresh = node(0, { now: B, position: null });
  eq(look(following(), fresh, element()).action, { type: "pause" });
  eq(look(following(), fresh, element(10000, { paused: true })).action, { type: "none" });
});

Deno.test("a late position tick of the previous track is no position: no load at it, no drift from it", () => {
  const late = node(179000, { now: B, position: pos(179000, A) });
  eq(tick(following(), late, element(), T + 1000).action, { type: "pause" }); // not a load of B at A's position
  const onB = { ...initial(), clock: clockTick(nodeClock(), pos(500, B), T, true), drifts: [10, 20] };
  const r = tick(onB, late, element(400, { item: B }), T + 1000);
  eq([r.action, r.follower.drifts, r.follower.clock.ms], [{ type: "none" }, [10, 20], 500]);
});

Deno.test("a track is one part: its file as stored, the hash encoded", () => {
  eq(partsOf({ now: "sha256:ab/c", ref: "sha256:ab/c" }, null), [{ url: "/export/sha256%3Aab%2Fc", duration_ms: null }]);
  eq(sourceOf("sha256:ab/c"), "/export/sha256%3Aab%2Fc");
});

/* ------------------------------------------------------------ transport */

Deno.test("pause: the node pauses, the element pauses", () => {
  eq(look(following(), node(10000, { state: "paused" }), element(), T + 300).action, { type: "pause" });
});

Deno.test("resume: play from where the node paused plus the lead; the paused time does not count", () => {
  const paused = look(following(), node(10000, { state: "paused" }), element(10300), T + 300).follower; // frozen at 10300
  const r = look(paused, node(10000), element(10300, { paused: true }), T + 60000);
  eq([r.action, r.follower.requestedAt], [{ type: "play", atMs: 10300 + L }, T + 60000]);
});

Deno.test("a pause that overshot: the resume puts the element back where the node is", () => {
  const paused = following({}, 10000, false);
  eq(look(paused, node(10000), element(10600, { paused: true }), T + 5000).action, { type: "play", atMs: 10000 + L });
});

Deno.test("seek while paused, then resume: the element starts at the new place", () => {
  let f = following({}, 10000, false);
  const sought = tick(f, node(60000, { state: "paused" }), element(10000, { paused: true }), T + 2000);
  eq(sought.action, { type: "none" });
  f = sought.follower;
  eq(look(f, node(60000), element(10000, { paused: true }), T + 9000).action, { type: "play", atMs: 60000 + L });
});

Deno.test("a browser that wants a gesture: no play asked again until the toggle is pressed, then from the node's place", () => {
  const f = blocked(following({ requestedAt: 5 }));
  eq([f.blocked, f.requestedAt], [true, null]);
  eq(look(f, node(), element(0, { paused: true }), T + 100).action, { type: "none" });
  eq(look(unblocked(f), node(), element(0, { paused: true }), T + 100).action, { type: "play", atMs: 10000 + 100 + L });
  eq(started(f, 10).blocked, false); // it played after all
});

Deno.test("output stalled, starting or absent: the position decides; an advancing one is followed, a repeated one pauses", () => {
  for (const output of ["stalled", "starting", "absent"]) {
    const adv = tick(following(), node(11000, { output }), element(11000), T + 1000);
    eq(adv.action, { type: "none" });
    const rep = tick(following(), node(10000, { output }), element(10900), T + STALL_MS);
    eq(rep.action, { type: "pause" });
  }
  eq(tick(initial(), node(10000, { output: null }), element(0, { paused: true }), T).action.type, "play");
});

Deno.test("the node's position stops advancing (equal positions a tick apart): the element pauses", () => {
  const same = tick(following(), node(10000), element(10900), T + 1000);
  eq([same.action, same.follower.clock.running], [{ type: "pause" }, false]);
});

Deno.test("offline: play out what is there, no corrections, no load, no drift", () => {
  const off = node(10000, { offline: true });
  for (const el of [element(99999), element(0, { item: B }), element(0, { paused: true })]) {
    const r = tick(following({ drifts: [1, 2] }), off, el, T + 1000);
    eq([r.action, r.follower.drifts], [{ type: "none" }, [1, 2]]);
  }
});

Deno.test("back online (Connected): the first update after resyncs a big drift at once", () => {
  const r = tick(following(), node(60000), element(40000), T + 50000);
  eq(r.action, { type: "seek", atMs: 60000 + L });
});

/* ------------------------------------------------------------ the end of an item */

Deno.test("the element ended on the item the node still plays: wait for the node's next item", () => {
  const ended = element(180000, { paused: true, ended: true });
  eq(tick(following({}, 179000), node(179800), ended, T + 800).action, { type: "none" });
  const next = node(0, { now: B, position: pos(0, B) });
  eq(tick(following({}, 179000), next, ended, T + 1000).action.type, "load");
});

Deno.test("the element ended but the node jumped back: it plays again from there", () => {
  eq(tick(following({}, 179000), node(30000), element(180000, { paused: true, ended: true }), T + 1000).action, { type: "play", atMs: 30000 + L });
});

/* ------------------------------------------------------------ the node jumps */

Deno.test("node jump: a seek on the node resyncs at once and is not counted as a resync", () => {
  const r = tick(following(), node(90000), element(11000), T + 1000);
  eq(r.action, { type: "seek", atMs: 90000 + L });
  eq([r.follower.resyncs, r.follower.struggling, r.follower.requestedAt], [[], false, T + 1000]);
});

Deno.test("node jump: three quick seeks are no storm", () => {
  let f = following();
  for (const [i, to] of [[1, 50000], [2, 90000], [3, 20000]]) {
    const r = tick(f, node(to), element(10000 + i * 1000), T + i * 1000);
    eq(r.action, { type: "seek", atMs: to + L });
    f = r.follower;
  }
  eq([f.resyncs, f.struggling], [[], false]);
});

Deno.test("node jump: a seek during the back-off resyncs at once", () => {
  const f = following({ struggling: true, lastResync: T - 100, resyncs: [T - 2000, T - 1000, T - 100] });
  eq(tick(f, node(90000), element(11000), T + 1000).action, { type: "seek", atMs: 90000 + L });
});

Deno.test("node jump: a seek during a pending request replaces it", () => {
  const f = following({ requestedAt: T + 900 });
  const r = tick(f, node(90000), element(11000), T + 1000);
  eq([r.action, r.follower.requestedAt], [{ type: "seek", atMs: 90000 + L }, T + 1000]);
});

Deno.test("node jump: jitter, late and bunched updates are no jump; a seek back or far ahead is", () => {
  for (const [ms, at] of [[11100, T + 1000], [10900, T + 1000], [11000, T + 1100], [11000, T + 900], [11000, T + 1300], [13000, T + 1000]]) {
    eq(observeNode(following().clock, node(ms), at, true).jumped, false);
  }
  eq(observeNode(following().clock, node(13100), T + 1000, true).jumped, true);
  eq(observeNode(following().clock, node(9000), T + 1000, true).jumped, true);
});

/** Feed updates `[position, arrival, element position]` to a follower; the actions' types, and the follower. */
function feed(updates, f = following()) {
  const types = [];
  for (const [ms, at, el] of updates) {
    const r = tick(f, node(ms), element(el), at);
    types.push(r.action.type);
    f = r.follower;
  }
  return { types, f };
}

/** The element is where the node truly is: 10 s at T, running on. */
const truly = (at) => 10000 + (at - T);

Deno.test("late update (handled 300 ms late): no seek, the element is not replayed", () => {
  eq(feed([[11000, T + 1300, truly(T + 1300)]]).types, ["none"]);
});

Deno.test("bunched updates (the second right after the first, 1 s further on): no seek", () => {
  eq(feed([[11000, T + 1000, truly(T + 1000)], [12000, T + 1010, truly(T + 1010)]]).types, ["none", "none"]);
});

Deno.test("a bunched pair with 1050 ms between its positions is no jump", () => {
  const a = observeNode(following().clock, node(11000), T + 1000, true);
  eq(observeNode(a.clock, node(12050), T + 1010, true, a.samples).jumped, false);
});

Deno.test("repeated bunching (two ticks arrive together every 2 s): no seek in 8 ticks", () => {
  const updates = [];
  for (let m = 1; m <= 4; m++) {
    const at = T + 2000 * m;
    updates.push([10000 + 2000 * m - 1000, at, truly(at)], [10000 + 2000 * m, at + 5, truly(at + 5)]);
  }
  eq(feed(updates).types, Array(8).fill("none"));
});

Deno.test("steady delivery latency of 300 and of 600 ms: never a seek, however long it lasts", () => {
  for (const latency of [300, 600]) {
    const updates = [];
    for (let i = 1; i <= 12; i++) updates.push([10000 + 1000 * i, T + 1000 * i + latency, truly(T + 1000 * i + latency)]);
    eq(feed(updates).types, Array(12).fill("none"));
  }
});

Deno.test("a small element lead (under BACK_SEEK_MS) is not replayed; a larger one is resynced", () => {
  eq(feed([1, 2, 3, 4, 5].map((i) => [10000 + 1000 * i, T + 1000 * i, truly(T + 1000 * i) + 600])).types, Array(5).fill("none"));
  eq(feed([1, 2, 3].map((i) => [10000 + 1000 * i, T + 1000 * i, truly(T + 1000 * i) + 900])).types, ["none", "none", "seek"]);
});

/** Updates 1..n at 1 s steps; from tick 3 the node's position is shifted by `shift`, the element is not. */
const seekedOnNode = (shift, n) => [...Array(n).keys()].map((k) => [10000 + 1000 * (k + 1) + (k + 1 >= 3 ? shift : 0), T + 1000 * (k + 1), truly(T + 1000 * (k + 1))]);

Deno.test("a 0.5 s forward seek on the node is no jump, but the drift rule catches it", () => {
  const { types } = feed(seekedOnNode(500, 6));
  eq(types.slice(0, 3), ["none", "none", "none"]);
  eq(types.includes("seek"), true);
  eq(types.filter((t) => t === "seek").length, 1);
});

Deno.test("a 0.8 s backward seek on the node is no jump, but the drift rule catches it", () => {
  const { types } = feed(seekedOnNode(-800, 9));
  eq(types.slice(0, 4), ["none", "none", "none", "none"]);
  eq(types.filter((t) => t === "seek").length, 1);
});

Deno.test("a real seek back on the node is followed once, at once", () => {
  const r = tick(following(), node(5000), element(11000), T + 1000);
  eq(r.action, { type: "seek", atMs: 5000 + L });
  eq(tick(r.follower, node(6000), element(5000 + L), T + 2000).action, { type: "none" });
});

Deno.test("a real forward jump of several seconds is followed once, at once", () => {
  const r = tick(following(), node(40000), element(11000), T + 1000);
  eq(r.action, { type: "seek", atMs: 40000 + L });
  eq(tick(r.follower, node(41000), element(40000 + L), T + 2000).action, { type: "none" });
});

Deno.test("a false alarm (the element is where the node is) seeks nothing", () => {
  eq(tick(following(), node(40000), element(40000), T + 1000).action, { type: "none" });
});

Deno.test("pause and resume with a late first update: no jump", () => {
  // Paused 1.5 s after the last update: the clock's base overshoots the node's own 11200.
  const paused = look(following(), node(11200, { state: "paused" }), element(11200, { paused: true }), T + 1500).follower;
  const resumed = look(paused, node(11200), element(11200, { paused: true }), T + 5000).follower;
  eq(observeNode(resumed.clock, node(11200), T + 5100, true, resumed.samples).jumped, false);
});

Deno.test("node jump: a repeated position is a stall, not a jump", () => {
  eq(observeNode(following().clock, node(10000), T + 1000, true).jumped, false);
});

/* ------------------------------------------------------------ the element drifts */

Deno.test("element drift over JUMP_MS while the node runs steadily: resync at once, counted", () => {
  const r = steady(following(), 1, -2000);
  eq(r.action, { type: "seek", atMs: 11000 + L });
  eq(r.follower.resyncs, [T + 1000]);
});

Deno.test("median of 3: two drifts over 250 ms wait, the third resyncs", () => {
  let f = following();
  for (const i of [1, 2]) {
    const r = steady(f, i, -400);
    eq(r.action, { type: "none" });
    f = r.follower;
  }
  eq(f.drifts, [-400, -400]);
  eq(steady(f, 3, -400).action, { type: "seek", atMs: 13000 + L });
});

Deno.test("median of 3: one stray drift among small ones does not resync; behind counts like ahead", () => {
  eq(steady(following({ drifts: [50, 900] }), 1, 80).action, { type: "none" }); // median 80
  eq(steady(following({ drifts: [-300, -400] }), 1, -300).action.type, "seek");
  eq(median([3, 1, 2]), 2);
  eq(median([4, 1, 2, 3]), 2.5);
});

Deno.test("median of 3: at most one resync per RESYNC_GAP_MS", () => {
  const near = following({ drifts: [-400, -400], lastResync: T + 1000 - RESYNC_GAP_MS + 1 });
  eq(steady(near, 1, -400).action, { type: "none" });
  eq(steady({ ...near, lastResync: T + 1000 - RESYNC_GAP_MS }, 1, -400).action.type, "seek");
});

Deno.test("the drift is measured only on a position update, not on other events", () => {
  const r = look(following(), node(), element(50000), T + 100);
  eq([r.action, r.follower.drifts], [{ type: "none" }, []]);
});

Deno.test("a pending request is not chased; one older than REQUEST_TIMEOUT_MS no longer holds back", () => {
  eq(steady(following({ requestedAt: T + 900 }), 1, 5000).action, { type: "none" });
  eq(steady(following({ requestedAt: T + 1000 - REQUEST_TIMEOUT_MS }), 1, 5000).action.type, "seek");
});

/* ------------------------------------------------------------ stalls on this device */

Deno.test("the element waits for data: not chased; once it plays again the drift rule decides", () => {
  const r = steady(following(), 1, -4000, { waiting: true });
  eq([r.action, r.follower.drifts], [{ type: "none" }, []]);
  eq(steady(r.follower, 2, -4000).action.type, "seek");
});

Deno.test("stall storm: 3 element resyncs within 10 s is Can't keep up; then one try per 10 s, still playing", () => {
  let f = following();
  for (const i of [1, 4, 7]) {
    const r = steady({ ...f, requestedAt: null }, i, -2000);
    eq(r.action.type, "seek");
    f = { ...r.follower, requestedAt: null };
  }
  eq(f.struggling, true);
  eq(view("on", f, node()).note, CANT_KEEP_UP);
  // Within the back-off: nothing, not even a big drift, and no pause either.
  eq(steady(f, 16, -2000).action, { type: "none" });
  // After it: one try.
  eq(steady(f, 17, -2000).action.type, "seek");
  // Kept up for a whole back-off period: no longer struggling.
  const calm = steady(f, 17, 0).follower;
  eq([calm.struggling, view("on", calm, node()).note], [false, ""]);
});

Deno.test("element resyncs further apart than 10 s are not a storm", () => {
  let f = following();
  for (const i of [1, 7, 13]) f = { ...steady(f, i, -2000).follower, requestedAt: null };
  eq([f.struggling, f.resyncs], [false, [T + 7000, T + 13000]]);
});

Deno.test("a new item starts over: no drifts, no storm, no refusal", () => {
  const f = following({ drifts: [1, 2], resyncs: [1, 2, 3], struggling: true, refused: { item: B, notice: "x" } });
  const r = look(f, node(), element(0, { item: B }), T + 10);
  eq([r.follower.drifts, r.follower.resyncs, r.follower.struggling, r.follower.refused], [[], [], false, null]);
});

/* ------------------------------------------------------------ lead */

Deno.test("lead: an EWMA of request to `playing`, starting at 150 ms; the next load starts that much further ahead", () => {
  eq(initial().lead, LEAD_START_MS);
  const f = started(following({ requestedAt: 1000 }), 1450); // took 450
  eq([f.lead, f.requestedAt], [150 + 0.3 * 300, null]);
  eq(look(f, node(), element(0, { item: null }), T).action.atMs, 10000 + 240);
});

Deno.test("lead: clamped to 0..1000 ms; a `playing` with no request (after a stall) changes nothing", () => {
  eq(started(following({ lead: 900, requestedAt: 0 }), 60000).lead, LEAD_MAX_MS);
  eq(started(following({ lead: 10, requestedAt: 1000 }), 0).lead, 0);
  const s = following({ lead: 321 });
  eq(started(s, 5000), s);
});

Deno.test("restart keeps the lead (the device's) and the node's clock, and forgets the rest", () => {
  const f = following({ lead: 400, struggling: true, drifts: [1], blocked: true });
  eq(restart(f), { ...initial(), lead: 400, clock: f.clock });
});

/* ------------------------------------------------------------ failures and formats */

Deno.test("format refusal: the refused item is paused and never loaded again; the note says why", () => {
  const f = refuse(following({ requestedAt: 5 }), A, "This device can't play this file (AIFF)");
  eq(f.requestedAt, null);
  eq(look(f, node(), element(), T + 100).action, { type: "pause" });
  eq(look(f, node(), element(0, { item: null, paused: true }), T + 100).action, { type: "none" });
  eq(view("on", f, node()).note, "This device can't play this file (AIFF)");
  // The node moves on: the next item is tried.
  const next = node(0, { now: B, position: pos(0, B) });
  eq(tick(f, next, element(), T + 1000).action.type, "load");
  eq(view("on", f, next).note, "");
});

Deno.test("failure: refuse only a gone file or a format this browser can't decode; the rest is tried again", () => {
  eq(failure({ code: MEDIA_ERR_SRC_NOT_SUPPORTED, reached: true, status: 404 }), { refuse: "That track's file is gone from the node" });
  eq(failure({ code: MEDIA_ERR_SRC_NOT_SUPPORTED, reached: true, format: "AIFF" }), { refuse: "This device can't play this file (AIFF)" });
  eq(failure({ code: MEDIA_ERR_DECODE, reached: true, format: "FLAC" }), { refuse: "This device can't play this file (FLAC)" });
  eq(failure({ code: MEDIA_ERR_SRC_NOT_SUPPORTED, reached: true, status: 503 }), { retry: true });
  eq(failure({ code: MEDIA_ERR_SRC_NOT_SUPPORTED, reached: false }), { retry: true });
  eq(failure({ code: MEDIA_ERR_NETWORK, reached: false }), { retry: true });
  eq(failure({ code: MEDIA_ERR_ABORTED, reached: true }), { retry: true });
  eq(failure({ code: null, reached: true }), { retry: true });
});

Deno.test("format: from the download's filename, else its content type", () => {
  eq(formatOf("audio/flac", 'attachment; filename="Ann - Alpha.flac"; filename*=UTF-8\'\'Ann%20-%20Alpha.flac'), "FLAC");
  eq(formatOf("application/octet-stream", 'attachment; filename="x.m4a"'), "M4A");
  eq(formatOf("audio/aiff", null), "AIFF");
  eq(formatOf("audio/mpeg", null), "MP3");
  eq(formatOf("application/octet-stream", null), null);
  eq(formatOf(null, null), null);
});

Deno.test("canPlayType: only a known type answered with \"\" is refused up front", () => {
  eq(mimeOf("AIFF"), "audio/aiff");
  eq(mimeOf("WEIRD"), null);
  eq(refused("audio/aiff", ""), true);
  eq(refused("audio/flac", "maybe"), false);
  eq(refused("audio/flac", "probably"), false);
  eq(refused(null, ""), false);
});

Deno.test("error texts: a gone file, an HTTP failure, a lost connection, an unknown format", () => {
  eq(errorText({ status: 404 }), "That track's file is gone from the node");
  eq(errorText({ status: 503, format: "FLAC" }), "Couldn't load that track (HTTP 503)");
  eq(errorText({ code: MEDIA_ERR_NETWORK, format: "FLAC" }), "Lost the connection while loading that track");
  eq(errorText({}), "This device can't play this file");
});

/* ------------------------------------------------------------ one follower per browser */

/**
 * A browser's tabs, driven only by the transitions of listenLogic: a transition's `say` goes to a queue,
 * flush() delivers it to the other tabs (as a BroadcastChannel does, never to the sender) and their
 * answers queue behind it. There is no glue of its own: each tab just takes the state a transition
 * returns. Time and tab ids are injected: `at` is the clock, the ids are "t0", "t1"...
 */
function browser(n) {
  let clock = 1000;
  let saved = "off"; // the shared storage
  const tabs = [...Array(n).keys()].map((i) => ({ id: "t" + i, mode: "off", f: initial(), gone: false }));
  const queue = [];
  const env = (i) => ({ tab: tabs[i].id, at: clock });
  const take = (i, next) => {
    tabs[i].mode = next.mode;
    tabs[i].f = next.follower;
    next.say.forEach((m) => queue.push({ from: i, m }));
  };
  return {
    tabs,
    queue,
    /** A press in tab `i` at time `at` (default: a tick later); the storage follows it. */
    press(i, at = clock + 1) {
      clock = at;
      const next = onPress(tabs[i].mode, tabs[i].f, env(i));
      saved = next.mode === "on" ? "on" : "off";
      take(i, next);
    },
    /** Tab `i` loads (or comes back from the bfcache), reading the storage; it hears again. */
    load(i) {
      tabs[i].gone = false;
      take(i, onRestore(saved, tabs[i].f, env(i)));
    },
    /** Tab `i` closes, reloads or goes into the bfcache (pagehide): it hears nothing until it loads. */
    leave(i) {
      take(i, onLeave(tabs[i].mode, tabs[i].f, env(i)));
      tabs[i].gone = true;
    },
    /** Deliver everything said, and what that makes the tabs say. */
    flush() {
      while (queue.length) {
        const { from, m } = /** @type {{ from: number, m: object }} */ (queue.shift());
        tabs.forEach((t, j) => {
          if (j !== from && !t.gone) take(j, onHear(t.mode, t.f, m, env(j)));
        });
      }
    },
    modes: () => tabs.map((t) => t.mode),
    notes: () => tabs.map((t) => view(t.mode, t.f, node()).note),
  };
}

const sum = (n) => [n.mode, n.follower.blocked, n.follower.claimed, n.say];
const at50 = { at: 50, tab: "t0" };
const said50 = (kind) => ({ kind, tab: "t0", at: 50 });
const claim50 = said50(LISTEN_CLAIM);
const off50 = said50(LISTEN_OFF);

Deno.test("onPress: the whole table, one press from each state", () => {
  for (const mode of ["off", "waiting"]) eq(sum(onPress(mode, initial(), at50)), ["on", false, at50, [claim50]]);
  for (const mode of ["on", "elsewhere"]) eq(sum(onPress(mode, initial(), at50)), ["off", false, null, [off50]]);
  // The browser refused: the press is the gesture, it plays again and claims anew.
  eq(sum(onPress("on", blocked(initial()), at50)), ["on", false, at50, [claim50]]);
});

Deno.test("onPress: a start is a fresh follower that keeps the lead and the node's clock", () => {
  const f = following({ lead: 400, struggling: true, drifts: [1] });
  const next = onPress("waiting", f, at50).follower;
  eq(next, { ...restart(f), claimed: at50 });
  eq([next.lead, next.clock, next.struggling], [400, f.clock, false]);
});

const own = { at: 100, tab: "t5" };
const newerOnes = [{ at: 101, tab: "t0" }, { at: 100, tab: "t9" }];
const olderOnes = [{ at: 99, tab: "t9" }, { at: 100, tab: "t1" }];
const heardBy = (mode, kind, from) => onHear(mode, { ...initial(), claimed: mode === "off" ? null : own }, { kind, ...from }, at50);

Deno.test("onHear: a tab that does not sound shows what it hears: claim elsewhere, off off, left waiting", () => {
  for (const mode of ["off", "waiting", "elsewhere"]) {
    for (const [kind, to] of [[LISTEN_CLAIM, "elsewhere"], [LISTEN_OFF, "off"], [LISTEN_LEFT, "waiting"]]) {
      const next = heardBy(mode, kind, olderOnes[0]);
      eq([next.mode, next.follower.claimed, next.say], [to, null, []]);
    }
  }
});

Deno.test("onHear: a tab that sounds yields only to a message newer than its own claim, ordered by (at, tab)", () => {
  for (const mode of ["on"]) {
    for (const [kind, to] of [[LISTEN_CLAIM, "elsewhere"], [LISTEN_OFF, "off"], [LISTEN_LEFT, "waiting"]]) {
      for (const from of newerOnes) eq(heardBy(mode, kind, from).mode, to);
      for (const from of olderOnes) {
        const next = heardBy(mode, kind, from);
        eq([next.mode, next.follower.claimed], [mode, own]); // ignored, nothing changes
      }
    }
  }
});

Deno.test("onHear: a query is answered with a claim, stamped as the tab's own, by the tab that sounds, whatever the browser did; nobody else answers", () => {
  const stamped = { kind: LISTEN_CLAIM, tab: "t5", at: 100 };
  for (const mode of ["on"]) {
    const next = heardBy(mode, LISTEN_QUERY, { tab: "t0", at: 500 });
    eq([next.mode, next.say], [mode, [stamped]]);
  }
  const refused = onHear("on", { ...blocked(initial()), claimed: own }, { kind: LISTEN_QUERY, tab: "t0", at: 500 }, at50);
  eq(refused.say, [stamped]); // refused by the browser, still the tab that listens
  for (const mode of ["off", "waiting", "elsewhere"]) eq(heardBy(mode, LISTEN_QUERY, { tab: "t0", at: 500 }).say, []);
});

Deno.test("onHear: what is not a message of ours changes nothing", () => {
  for (const mode of ["off", "waiting", "on", "elsewhere"]) {
    for (const kind of ["hello", "constructor", undefined]) eq(heardBy(mode, kind, { tab: "t0", at: 999 }).mode, mode);
  }
});

Deno.test("onRestore: a saved on is waiting, anything else is off; it asks, claims nothing, and starts over", () => {
  const query = [said50(LISTEN_QUERY)];
  for (const [saved, mode] of [["on", "waiting"], ["off", "off"], [null, "off"]]) {
    const next = onRestore(saved, { ...initial(), claimed: own, blocked: true }, at50);
    eq([next.mode, next.follower.claimed, next.follower.blocked, next.say], [mode, null, false, query]);
  }
});

Deno.test("onLeave: the tab goes where a reload would put it; only a tab that sounds says left", () => {
  const left = [said50(LISTEN_LEFT)];
  for (const mode of ["on"]) eq([onLeave(mode, initial(), at50).mode, onLeave(mode, initial(), at50).say], ["waiting", left]);
  for (const mode of ["waiting", "elsewhere"]) eq([onLeave(mode, initial(), at50).mode, onLeave(mode, initial(), at50).say], ["waiting", []]);
  eq([onLeave("off", initial(), at50).mode, onLeave("off", initial(), at50).say], ["off", []]);
});

Deno.test("a follower the browser refused loads nothing for a new item; the press loads it and plays inside the gesture", () => {
  const f = blocked(initial());
  eq(tick(f, node(), element(0, { item: null, paused: true }), T).action, { type: "none" });
  eq(tick(f, node(), element(0, { item: B }), T).action, { type: "pause" }); // what was playing stops
  const pressed = onPress("on", f, at50).follower;
  eq(tick(pressed, node(), element(0, { item: null, paused: true }), T).action, { type: "load", item: A, parts: track(A), atMs: 10000 + L, play: true });
  // The same item, already loaded: the press plays it from where the node is.
  eq(look(following({ blocked: false }), node(), element(10000, { paused: true }), T + 100).action, { type: "play", atMs: 10000 + 100 + L });
  eq(look(following({ blocked: true }), node(), element(10000, { paused: true }), T + 100).action, { type: "none" }); // not before the press
});

Deno.test("one browser: a press starts the one stream; the other tabs show it, pressed, playing elsewhere", () => {
  const b = browser(3);
  b.press(0);
  b.flush();
  eq(b.modes(), ["on", "elsewhere", "elsewhere"]);
  eq(b.notes(), ["", PLAYING_ELSEWHERE, PLAYING_ELSEWHERE]);
  eq(view("elsewhere", initial(), node()), { pressed: true, tooltip: LISTENING_HERE + ": " + PLAYING_ELSEWHERE, note: PLAYING_ELSEWHERE });
});

Deno.test("one browser: a press in the sounding tab, or in a tab showing elsewhere, turns it off in every tab", () => {
  const b = browser(3);
  b.press(1);
  b.flush();
  b.press(1);
  b.flush();
  eq(b.modes(), ["off", "off", "off"]);
  b.press(1);
  b.flush();
  b.press(2); // elsewhere: off everywhere, the stream is not moved
  b.flush();
  eq(b.modes(), ["off", "off", "off"]);
});

Deno.test("one browser: to move the stream, press off and then on in the tab you want", () => {
  const b = browser(2);
  b.press(0);
  b.flush();
  b.press(1);
  b.flush();
  b.press(1);
  b.flush();
  eq(b.modes(), ["elsewhere", "on"]);
  eq(b.tabs[1].f.blocked, false);
});

Deno.test("one browser: two presses before either is heard leave exactly one tab sounding, the later claim (at, then tab) wins", () => {
  const b = browser(2);
  b.press(0, 5000);
  b.press(1, 5000); // the same millisecond: the tab id orders them
  b.flush();
  eq(b.modes(), ["elsewhere", "on"]);
  const c = browser(2);
  c.press(0, 5001);
  c.press(1, 5000);
  c.flush();
  eq(c.modes(), ["on", "elsewhere"]);
  eq([c.tabs[0].f.claimed, c.tabs[1].f.claimed], [{ at: 5001, tab: "t0" }, null]);
});

Deno.test("one browser: tabs restored from a saved on wait, never claim, and the first press claims, the second silences all", () => {
  const b = browser(3);
  b.press(0); // the saved on
  b.flush();
  for (const i of [0, 1, 2]) b.leave(i); // the whole browser reloads
  b.flush();
  for (const i of [0, 1, 2]) b.load(i);
  b.flush(); // nobody answers the queries
  eq(b.modes(), ["waiting", "waiting", "waiting"]);
  eq(b.notes(), [TAP_TO_LISTEN, TAP_TO_LISTEN, TAP_TO_LISTEN]);
  eq(b.tabs.map((t) => t.f.claimed), [null, null, null]);
  b.press(2); // plays in tab 2 only
  b.flush();
  eq(b.modes(), ["elsewhere", "elsewhere", "on"]);
  eq(b.tabs[2].f.blocked, false);
  b.press(2);
  b.flush();
  eq(b.modes(), ["off", "off", "off"]);
});

Deno.test("one browser: a tab loaded while another sounds shows elsewhere, not Tap to start; the sounding one is undisturbed", () => {
  const b = browser(2);
  b.press(0);
  b.flush();
  b.load(1); // waiting, asks; the sounding tab answers with a claim
  b.flush();
  eq(b.modes(), ["on", "elsewhere"]);
  eq([b.tabs[0].f.claimed, b.tabs[0].f.blocked], [{ at: 1001, tab: "t0" }, false]);
  eq(b.notes(), ["", PLAYING_ELSEWHERE]);
});

Deno.test("one browser: a query nobody answers leaves a saved on waiting, and a saved off off", () => {
  const on = browser(1);
  on.press(0);
  on.load(0);
  on.flush();
  eq(on.modes(), ["waiting"]);
  const off = browser(1);
  off.load(0);
  off.flush();
  eq(off.modes(), ["off"]);
});

Deno.test("one browser: the sounding tab leaves (pagehide): the others wait too, none is stuck elsewhere; the storage still says on", () => {
  const b = browser(3);
  b.press(0);
  b.flush();
  b.leave(0);
  b.flush();
  eq(b.modes(), ["waiting", "waiting", "waiting"]);
  eq(b.notes(), [TAP_TO_LISTEN, TAP_TO_LISTEN, TAP_TO_LISTEN]);
  b.load(0); // the reload
  b.flush();
  eq(b.modes(), ["waiting", "waiting", "waiting"]);
});

Deno.test("one browser: back from the bfcache while another tab took over, the tab shows elsewhere, not waiting", () => {
  const b = browser(2);
  b.press(0);
  b.flush();
  b.leave(0); // pagehide: into the bfcache, where it hears nothing
  b.flush();
  b.press(1); // meanwhile tab 1 starts
  b.flush();
  eq(b.modes(), ["waiting", "on"]); // tab 0 heard no claim
  b.load(0); // pageshow (persisted): restore and ask; tab 1 answers with a claim
  b.flush();
  eq(b.modes(), ["elsewhere", "on"]);
});

Deno.test("one browser: a tab that only waits or shows elsewhere says nothing when it closes", () => {
  const b = browser(3);
  b.press(0);
  b.flush();
  b.leave(1); // elsewhere
  b.leave(2);
  eq(b.queue, []);
  b.flush();
  eq(b.modes()[0], "on");
});

Deno.test("one browser: a tab whose browser refused to play is still the one that listens: it answers a query", () => {
  const b = browser(2);
  b.press(0);
  b.flush();
  b.tabs[0].f = blocked(b.tabs[0].f); // play() was rejected (NotAllowedError)
  b.load(1);
  b.flush();
  eq(b.modes(), ["on", "elsewhere"]);
  b.press(0); // the press is the gesture: it plays again, and claims anew
  b.flush();
  eq([b.modes(), b.tabs[0].f.blocked], [["on", "elsewhere"], false]);
});

/* ------------------------------------------------------------ every tab keeps the node's clock */

Deno.test("watch: reconcile is watch then decide; a tab that does not listen keeps the clock, and the follower is otherwise untouched", () => {
  const w = watch(following({ lead: 321 }), { player: node(11000), now: T + 1000, tick: true });
  eq([w.follower.lead, w.follower.clock.ms, w.follower.samples.length, w.seen.jumped], [321, w.seen.clock.ms, 2, false]);
});

Deno.test("a waiting tab that watched a few ticks: the press loads inside the gesture, with play, at the estimate plus the lead", () => {
  let f = restart(initial()); // waiting: restored, never acted
  for (const i of [1, 2, 3]) f = watch(f, { player: node(10000 + 1000 * i), now: T + 1000 * i, tick: true }).follower;
  const pressedF = onPress("waiting", f, at50).follower;
  const r = reconcile(pressedF, { player: node(13000), now: T + 3500, element: element(0, { item: null, paused: true }), tick: false });
  eq(r.action, { type: "load", item: A, parts: track(A), atMs: 13500 + L, play: true });
  eq(r.follower.resyncs, []);
});

Deno.test("a tab turned off mid-track while the node paused, resumed and ran on: a later press loads at the true position, no resync counted", () => {
  let f = restart(following()); // turned off at 10 s
  const step = (player, at, tick) => (f = watch(f, { player, now: T + at, tick }).follower);
  step(node(12000, { state: "paused" }), 2000, false); // the node pauses
  step(node(12000), 5000, false); // and resumes
  step(node(13000), 6000, true);
  step(node(14000), 7000, true);
  const r = reconcile(onPress("off", f, at50).follower, { player: node(14500), now: T + 7500, element: element(0, { item: null, paused: true }) });
  eq(r.action, { type: "load", item: A, parts: track(A), atMs: 14500 + L, play: true });
  eq(r.follower.resyncs, []);
  // What a tab that stopped watching would do: load where the node was when it stopped, plus the capped run on.
  const stale = reconcile(onPress("off", restart(following()), at50).follower, { player: node(14500), now: T + 7500, element: element(0, { item: null, paused: true }) });
  eq(stale.action.atMs < 14500, true);
});

Deno.test("the states: off, waiting, on-playing, on-refused and elsewhere each show what they are", () => {
  eq(view("off", initial(), node()).pressed, false);
  eq(view("waiting", initial(), node()), { pressed: true, tooltip: LISTENING_HERE + ": " + TAP_TO_LISTEN, note: TAP_TO_LISTEN });
  eq(view("on", initial(), node()), { pressed: true, tooltip: LISTENING_HERE, note: "" });
  eq(view("on", blocked(initial()), node()).note, TAP_TO_LISTEN);
  eq(view("elsewhere", initial(), node()).pressed, true);
  eq([PLAYING_ELSEWHERE], ["Playing in another tab"]);
  eq([sounds("on"), sounds("off"), sounds("waiting"), sounds("elsewhere")], [true, false, false, false]);
});

/* ------------------------------------------------------------ the toggle */

Deno.test("the toggle: off, following, waiting for a press, can't keep up", () => {
  eq(view("off", initial(), node()), { pressed: false, tooltip: LISTEN_HERE, note: "" });
  eq(view("on", initial(), node()), { pressed: true, tooltip: LISTENING_HERE, note: "" });
  eq(view("on", blocked(initial()), node()).note, TAP_TO_LISTEN);
  eq(view("on", { ...initial(), struggling: true }, node()).note, CANT_KEEP_UP);
  eq([LISTEN_HERE, TAP_TO_LISTEN], ["Listen on this device", "Tap to start listening here"]);
});

Deno.test("the toggle: a refusal outranks the other notes, only for the item it is about", () => {
  const f = refuse(blocked({ ...initial(), struggling: true }), A, "gone");
  eq(view("on", f, node()).note, "gone");
  eq(view("on", f, node(0, { now: B })).note, TAP_TO_LISTEN);
});

/* ------------------------------------------------------------ a recording (#237 slice 3, ADR-064 S5) */

const UUID = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
const REC = "recording:" + UUID; // the key store.player.now holds; store.player.ref holds the node's value
const ANSWER = { parts: [{ url: "/api/recordings/" + UUID + "/parts/0", duration_ms: 60_000 }, { url: "/api/recordings/" + UUID + "/parts/1", duration_ms: 30_000 }], duration_ms: 90_000 };
/** The node plays the recording at global `ms`, held over A. */
const recording = (ms = 59_000, over = {}) => node(ms, { now: REC, ref: { recording: UUID }, position: pos(ms, REC), preview: { back_to: A, back_at_ms: 42000 }, ...over });
/** A follower that has the recording's parts and saw it at `ms` at time T. */
const withParts = (ms = 59_000, over = {}) => ({ ...initial(), clock: clockTick(nodeClock(), pos(ms, REC), T, true), source: { item: REC, parts: ANSWER.parts }, ...over });

Deno.test("a recording: its parts are asked for once, from the listen route, and the old item stops meanwhile", () => {
  const r = tick(following(), recording(), element(), T + 500);
  eq(r.action, { type: "resolve", item: REC, recording: UUID });
  eq(r.follower.resolving, REC);
  // While the answer is out nothing is asked again, and nothing of the old item plays.
  eq(tick(r.follower, recording(60_000), element(), T + 1500).action, { type: "pause" });
  eq(tick(r.follower, recording(60_000), element(0, { item: null, paused: true }), T + 1500).action, { type: "none" });
});

Deno.test("a recording: asked for as soon as it is audible, before its position or a press comes", () => {
  eq(look(initial(), recording(0, { position: null }), element(0, { item: null, paused: true })).action.type, "resolve");
  eq(look(blocked(initial()), recording(0, { position: null }), element(0, { item: null, paused: true })).action.type, "resolve");
});

Deno.test("a recording: once its parts came it loads them at the node's global position plus the lead", () => {
  const asked = tick(initial(), recording(), element(0, { item: null, paused: true }), T).follower;
  const f = resolved(asked, REC, ANSWER);
  eq([f.resolving, f.source], [null, { item: REC, parts: ANSWER.parts }]);
  const r = tick(f, recording(59_100), element(0, { item: null, paused: true }), T + 100);
  eq(r.action, { type: "load", item: REC, parts: ANSWER.parts, atMs: 59_100 + L, play: true });
});

Deno.test("a recording: an answer the follower no longer waits for (it started over) changes nothing", () => {
  const asked = tick(initial(), recording(), element(0, { item: null, paused: true }), T).follower;
  const over = restart(asked);
  eq(resolved(over, REC, ANSWER), over);
  eq(unresolved(over, REC, { status: 404, body: { error: "gone" } }), over);
});

Deno.test("a recording: the element follows the node's global position, across the join of two parts, with no seek", () => {
  // Part 0 is 60 s: the node goes from 58 s to 61 s, through the join; the chain's global position keeps up.
  let f = withParts(58_000);
  for (const [i, ms] of [[1, 59_000], [2, 60_000], [3, 61_000]]) {
    const r = tick(f, recording(ms), element(ms + 40, { item: REC }), T + 1000 * i);
    eq([ms, r.action, r.follower.clock.ms, r.follower.resyncs], [ms, { type: "none" }, ms, []]);
    f = r.follower;
  }
});

Deno.test("a recording: a seek on the node into the second part is followed at once, at the global position", () => {
  const f = withParts(10_000);
  const r = tick(f, recording(75_000), element(11_000, { item: REC }), T + 1000);
  eq(r.action, { type: "seek", atMs: 75_000 + L });
});

Deno.test("a recording: the node goes back to the track: the element loads the track where the node is; back to the recording needs no new request", () => {
  const f = withParts(61_000);
  const back = tick(f, node(42_000), element(61_000, { item: REC }), T + 1000);
  eq(back.action, { type: "load", item: A, parts: track(A), atMs: 42_000 + L, play: true });
  const again = tick(back.follower, recording(0), element(43_000), T + 3000);
  eq(again.action, { type: "load", item: REC, parts: ANSWER.parts, atMs: L, play: true });
});

Deno.test("a recording the listen route refuses: its own words, not tried again until the node plays another", () => {
  const asked = tick(initial(), recording(), element(0, { item: null, paused: true }), T).follower;
  const words = "the audio of that recording is not on the node";
  const f = unresolved(asked, REC, { status: 404, body: { error: words } });
  eq([f.resolving, f.refused], [null, { item: REC, notice: words }]);
  eq(view("on", f, recording()).note, words);
  eq(tick(f, recording(60_000), element(0, { item: null, paused: true }), T + 1000).action, { type: "none" });
  // A 404 without words says what it is about: a recording, never "that track's file".
  eq(unresolved(asked, REC, { status: 404, body: null }).refused.notice, "That recording's file is gone from the node");
  // The node goes back to the track: that plays.
  eq(tick(f, node(42_000), element(0, { item: null, paused: true }), T + 2000).action.type, "load");
});

Deno.test("a recording whose listen answer failed in passing is asked for again at the next update", () => {
  const asked = tick(initial(), recording(), element(0, { item: null, paused: true }), T).follower;
  for (const status of [0, 503, 500]) {
    const f = unresolved(asked, REC, { status, body: { error: "the library: timed out" } });
    eq([f.resolving, f.refused], [null, null]);
    eq(tick(f, recording(60_000), element(0, { item: null, paused: true }), T + 1000).action.type, "resolve");
  }
});

Deno.test("a recording whose listen answer fails in passing says why beside the toggle while it lasts, and the note goes once the answer comes", () => {
  const asked = tick(initial(), recording(), element(0, { item: null, paused: true }), T).follower;
  const timedOut = unresolved(asked, REC, { status: 503, body: { error: "the library: timed out" } });
  eq(view("on", timedOut, recording()).note, CANT_LOAD_RECORDING + ": the library: timed out (trying again)");
  // No words of the node's: the console's wording of a lost connection (errors.js), or errorText's of the status.
  eq(view("on", unresolved(asked, REC, { status: 0, body: { error: "offline" } }), recording()).note, "The node did not answer. (trying again)");
  eq(view("on", unresolved(asked, REC, { status: 502, body: null }), recording()).note, "Couldn't load that recording (HTTP 502) (trying again)");
  // Only about that recording: the node back on the track shows no note.
  eq(view("on", timedOut, node()).note, "");
  // Asked again (one try per store event), and this time it answers: the note goes.
  const again = tick(timedOut, recording(60_000), element(0, { item: null, paused: true }), T + 1000).follower;
  eq(view("on", resolved(again, REC, ANSWER), recording()).note, "");
});

Deno.test("a listen answer given up while its body is read says the node did not answer, not that the file can't play", async () => {
  // The headers came; the 10 s give-up aborts the body read. api() rejects with the ApiError of no answer.
  const saved = globalThis.fetch;
  globalThis.fetch = () => Promise.resolve({ status: 200, ok: true, text: () => Promise.reject(new DOMException("aborted", "AbortError")) });
  let e;
  try {
    await api(listenOf(UUID), { signal: new AbortController().signal });
  } catch (err) {
    e = err;
  } finally {
    globalThis.fetch = saved;
  }
  eq([e instanceof ApiError, e.status], [true, 0]);
  const asked = tick(initial(), recording(), element(0, { item: null, paused: true }), T).follower;
  eq(view("on", unresolved(asked, REC, e), recording()).note, "The node did not answer. (trying again)");
});

Deno.test("a part of a recording that is gone says recording, a track's file says track", () => {
  eq(failure({ code: MEDIA_ERR_SRC_NOT_SUPPORTED, reached: true, status: 404, recording: true }), { refuse: "That recording's file is gone from the node" });
  eq(errorText({ status: 404, recording: true }), "That recording's file is gone from the node");
  eq(errorText({ code: MEDIA_ERR_NETWORK, recording: true }), "Lost the connection while loading that recording");
  eq(failure({ code: MEDIA_ERR_SRC_NOT_SUPPORTED, reached: true, status: 404 }), { refuse: "That track's file is gone from the node" });
});

/* ------------------------------------------------------------ the next track (#295, ADR-064 S3) */

const LENGTH = 300_000; // A's length, as the node says it
/** The node plays A at `ms` of LENGTH, with B then PV queued. */
const ending = (ms, over = {}) => node(ms, { position: { hash: A, position_ms: ms, duration_ms: LENGTH }, queue: [B, PV], ...over });
const offerB = { key: B, part: { url: "/export/sha256%3Abb", duration_ms: null }, at: LENGTH };

Deno.test("next track: queue[0] is offered as one part from where the track ends (the chain decides when to load it)", () => {
  eq(nextOf(ending(10_000)), offerB);
  eq(nextOf(ending(299_000)), offerB);
  eq(nextOf(ending(290_000, { state: "paused" })), offerB);
});

Deno.test("next track: none for a preview or a recording (the node goes back, not on), an empty queue, an unknown length, the same track again, idle, or a late tick of another item", () => {
  const at = (over) => nextOf(ending(290_000, over));
  eq(at({ preview: { back_to: PV, back_at_ms: 1000 } }), null);
  eq(nextOf(recording(80_000, { queue: [B] })), null);
  eq(at({ queue: [] }), null);
  eq(at({ queue: undefined }), null);
  eq(at({ position: { hash: A, position_ms: 290_000, duration_ms: null } }), null);
  eq(at({ queue: [A, B] }), null);
  eq(at({ state: "idle" }), null);
  eq(at({ position: { hash: PV, position_ms: 290_000, duration_ms: LENGTH } }), null);
});

Deno.test("next track: the node switched to the track the chain plays already: a join, no load, and no request to time", () => {
  const onB = node(400, { now: B, position: pos(400, B) });
  const r = tick(following({}, 299_000), onB, element(300_300, { next: B, nextPlays: true }), T + 1000);
  eq(r.action, { type: "join", item: B, parts: track(B), atMs: 400 + L, play: true });
  eq([r.follower.requestedAt, r.follower.drifts, r.follower.refused], [null, [], null]);
  // Not started yet (a Skip): the join starts it, so it is a request, timed for the lead.
  const skipped = tick(following({}, 290_000), onB, element(290_000, { next: B, nextPlays: false, paused: true }), T + 1000);
  eq([skipped.action.type, skipped.follower.requestedAt], ["join", T + 1000]);
  // Paused on the node: joined where it stands, paused.
  const paused = tick(following({}, 299_000), node(400, { now: B, state: "paused", position: pos(400, B) }), element(299_900, { next: B, paused: true }), T + 1000);
  eq(paused.action, { type: "join", item: B, parts: track(B), atMs: 400, play: false });
});

Deno.test("next track: before the switch's position comes, a chain that started the next track at the end plays on", () => {
  eq(look(following({}, 299_000), node(0, { now: B, position: null }), element(300_100, { next: B, nextPlays: true })).action, { type: "none" });
});

Deno.test("next track: a switch before the chain started it (a Skip) stops the old track at once; the spare is kept, and joined at the position", () => {
  const skipped = node(0, { now: B, position: null });
  eq(look(following({}, 290_000), skipped, element(290_000, { next: B, nextPlays: false })).action, { type: "pause" });
  eq(look(following({}, 290_000), skipped, element(290_000, { next: B, nextPlays: false, paused: true })).action, { type: "none" });
  const onB = node(300, { now: B, position: pos(300, B) });
  eq(tick(following({}, 290_000), onB, element(290_000, { next: B, paused: true }), T + 300).action, { type: "join", item: B, parts: track(B), atMs: 300 + L, play: true });
});

Deno.test("next track: the node went somewhere else than the track followed: the normal load", () => {
  const onPV = node(30_000, { now: PV, position: pos(30_000, PV) });
  eq(tick(following({}, 290_000), onPV, element(290_500, { next: B }), T + 500).action, { type: "load", item: PV, parts: track(PV), atMs: 30_000 + L, play: true });
});

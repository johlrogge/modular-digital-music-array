// Listen along on this device (ADR-064): one reconcile step through every case, the node jump rule, the
// element drift rules, the lead, failures and formats, and the toggle's words. No page, no network, no timers.
import {
  reconcile,
  observeNode,
  started,
  blocked,
  unblocked,
  refuse,
  restart,
  initial,
  view,
  median,
  sourceOf,
  partsOf,
  failure,
  errorText,
  formatOf,
  mimeOf,
  refused,
  LEAD_START_MS,
  LEAD_MAX_MS,
  BACKOFF_MS,
  RESYNC_GAP_MS,
  REQUEST_TIMEOUT_MS,
  LISTEN_HERE,
  LISTENING_HERE,
  CANT_KEEP_UP,
  HELD_BY_RECORDING,
  TAP_TO_LISTEN,
  MEDIA_ERR_ABORTED,
  MEDIA_ERR_NETWORK,
  MEDIA_ERR_DECODE,
  MEDIA_ERR_SRC_NOT_SUPPORTED,
} from "../static/js/listenLogic.js";
import { nodeClock, clockTick, STALL_MS } from "../static/js/logic.js";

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
  eq(r.action, { type: "load", item: A, src: "/export/sha256%3Aaa", atMs: 10000 + L, play: true });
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
  eq(r.action, { type: "load", item: A, src: sourceOf(A), atMs: 10000, play: false });
  eq(r.follower.requestedAt, null);
});

Deno.test("preview: the node previews another track, the element loads it like any other item", () => {
  const pv = node(30000, { now: PV, position: pos(30000, PV), preview: { back_to: A, back_at_ms: 42000 } });
  const r = tick(following(), pv, element(), T + 500);
  eq(r.action, { type: "load", item: PV, src: sourceOf(PV), atMs: 30000 + L, play: true });
});

Deno.test("Back: the node returns to the held track where it was, the element follows by the same rule", () => {
  const f = { ...initial(), clock: clockTick(nodeClock(), pos(31000, PV), T, true) };
  eq(tick(f, node(42000), element(31500, { item: PV }), T + 500).action, { type: "load", item: A, src: sourceOf(A), atMs: 42000 + L, play: true });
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
  eq(partsOf("sha256:ab/c"), ["/export/sha256%3Aab%2Fc"]);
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

/* ------------------------------------------------------------ the toggle */

Deno.test("the toggle: off, following, held by a recording, waiting for a press, can't keep up", () => {
  eq(view("off", initial(), node()), { pressed: false, tooltip: LISTEN_HERE, note: "" });
  eq(view("on", initial(), node()), { pressed: true, tooltip: LISTENING_HERE, note: "" });
  eq(view("held", initial(), node()), { pressed: true, tooltip: LISTENING_HERE + ": " + HELD_BY_RECORDING, note: HELD_BY_RECORDING });
  eq(view("on", blocked(initial()), node()).note, TAP_TO_LISTEN);
  eq(view("on", { ...initial(), struggling: true }, node()).note, CANT_KEEP_UP);
  eq([LISTEN_HERE, HELD_BY_RECORDING, TAP_TO_LISTEN], ["Listen on this device", "Paused: a recording is playing here", "Tap to start listening here"]);
});

Deno.test("the toggle: a refusal outranks the other notes, only for the item it is about", () => {
  const f = refuse(blocked({ ...initial(), struggling: true }), A, "gone");
  eq(view("on", f, node()).note, "gone");
  eq(view("on", f, node(0, { now: B })).note, TAP_TO_LISTEN);
});

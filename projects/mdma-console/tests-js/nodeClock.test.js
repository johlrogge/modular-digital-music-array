// The node's clock (logic.js): one pure clock for the progress bar (player.js) and listen along
// (listenLogic.js). Extrapolation and its cap, equal-position stall detection, start/stop/reset on the
// player's changes. No page, no timers.
import { nodeClock, clockMs, clockExpected, clockTick, clockSync, clockAt, clockForget, clockRuns, EXTRAPOLATE_CAP_MS, STALL_MS } from "../static/js/logic.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const A = "sha256:aa";
const B = "sha256:bb";
const pos = (ms, hash = A) => ({ hash, position_ms: ms });
const at1000 = () => clockTick(nodeClock(), pos(10000), 1000, true);

Deno.test("clock: nothing known at first", () => {
  eq([clockMs(nodeClock(), 5), clockExpected(nodeClock(), 5)], [null, null]);
});

Deno.test("clock: runs on from the last update, capped at EXTRAPOLATE_CAP_MS; expected is not capped", () => {
  const c = at1000();
  eq([clockMs(c, 1000), clockMs(c, 1400), clockMs(c, 9000)], [10000, 10400, 10000 + EXTRAPOLATE_CAP_MS]);
  eq(clockExpected(c, 9000), 18000);
});

Deno.test("clock: does not run when clockRuns is false", () => {
  const c = clockTick(nodeClock(), pos(10000), 1000, false);
  eq([c.running, clockMs(c, 5000)], [false, 10000]);
});

Deno.test("clock: an equal position a tick later is a stall; a refresh repeating it between ticks is not", () => {
  const stalled = clockTick(at1000(), pos(10000), 1000 + STALL_MS, true);
  eq([stalled.advancing, stalled.running], [false, false]);
  const refresh = clockTick(at1000(), pos(10000), 1000 + STALL_MS - 1, true);
  eq([refresh.advancing, refresh.running], [true, true]);
  // It moves again: running again.
  eq(clockTick(stalled, pos(11000), 2900, true).running, true);
});

Deno.test("clock: a backward jump is a seek or a restart, not a stall", () => {
  eq(clockTick(at1000(), pos(2000), 2000, true).running, true);
});

Deno.test("clock: the same position of another track is no stall", () => {
  eq(clockTick(at1000(), pos(10000, B), 2000, true).advancing, true);
});

Deno.test("clockSync: a new track knows nothing until its position comes", () => {
  eq(clockSync(at1000(), B, 1500, true), { ...nodeClock(), hash: B });
});

Deno.test("clockSync: a pause freezes the clock where it is; a resume counts from then", () => {
  const paused = clockSync(at1000(), A, 1600, false);
  eq([paused.ms, paused.running, clockMs(paused, 9000)], [10600, false, 10600]);
  const resumed = clockSync(paused, A, 60000, true);
  eq([resumed.ms, resumed.at, clockMs(resumed, 60500)], [10600, 60000, 11100]);
});

Deno.test("clockSync: nothing started or stopped, nothing changes (the cap window is not renewed)", () => {
  const c = at1000();
  eq(clockSync(c, A, 1800, true) === c, true);
});

Deno.test("clockSync: a stalled clock stays stopped on a player change", () => {
  const stalled = clockTick(at1000(), pos(10000), 2000, true);
  eq(clockSync(stalled, A, 2500, true).running, false);
});

Deno.test("clockAt and clockForget: a drag sets the place; a seek forgets the stall", () => {
  const stalled = clockTick(at1000(), pos(10000), 2000, true);
  eq(clockAt(at1000(), A, 30000, 3000, true).ms, 30000);
  const f = clockForget(stalled);
  eq([f.last, f.advancing], [null, true]);
});

Deno.test("clockRuns: playing, online, and an output that runs or is not reported", () => {
  eq(clockRuns({ state: "playing", output: "running" }), true);
  eq(clockRuns({ state: "playing", output: null }), true);
  eq(clockRuns({ state: "playing", output: "stalled" }), false);
  eq(clockRuns({ state: "playing", offline: true, output: "running" }), false);
  eq(clockRuns({ state: "paused", output: "running" }), false);
});

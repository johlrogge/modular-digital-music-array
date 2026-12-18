// flow.js: requestGuard, latest, exclusive, loader, debounce. Timers are a fake env; nothing waits.
import { DROPPED, debounce, exclusive, latest, loader, requestGuard, sequence } from "../static/js/flow.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** A get() answered by hand: each call waits until its resolve or reject is used. */
function pending() {
  const calls = [];
  const get = (arg, previous) => new Promise((resolve, reject) => calls.push({ arg, previous, resolve, reject }));
  return { get, calls };
}

Deno.test("requestGuard: a request is in flight until answered, and held for the settle window after", () => {
  let t = 0;
  const g = requestGuard({ now: () => t, settleMs: 100 });
  same([g.inFlight("a"), g.held("a")], [false, false]);
  g.begin("a");
  same([g.inFlight("a"), g.held("a")], [true, true]);
  g.end("a");
  same([g.inFlight("a"), g.held("a")], [false, true]);
  t = 100;
  same(g.held("a"), false);
  g.begin("a");
  g.reset();
  same(g.held("a"), false);
});

Deno.test("latest: only the newest round is fresh", () => {
  const next = latest();
  const a = next();
  same(a(), true);
  const b = next();
  same([a(), b()], [false, true]);
});

Deno.test("exclusive: a run while busy is dropped without calling fn", async () => {
  const x = exclusive();
  let release;
  const calls = [];
  const first = x.run(() => (calls.push("first"), new Promise((r) => (release = r))));
  same(x.busy(), true);
  same(await x.run(() => calls.push("second")), undefined);
  release("done");
  same(await first, "done");
  same([calls, x.busy()], [["first"], false]);
  await x.run(() => calls.push("third"));
  same(calls, ["first", "third"]);
});

Deno.test("sequence: a throw releases the lane, still sends the one waiting, and goes to its own caller", async () => {
  const lane = sequence();
  let fail;
  const first = lane(() => new Promise((_, reject) => (fail = reject)), { when: "seek" });
  const waiting = lane(() => "next", { when: "control" });
  fail(new Error("boom"));
  let thrown = null;
  try {
    await first;
  } catch (e) {
    thrown = e.message;
  }
  same([thrown, await waiting, await lane(() => "free", { when: "drop" })], ["boom", "next", "free"]);
});

/** A lane with one request out, held until `release()`. */
function busyLane() {
  const lane = sequence();
  const calls = [];
  let release;
  const first = lane(() => (calls.push("first"), new Promise((r) => (release = r))), { when: "seek" });
  return { lane, calls, first, release: (v = true) => release(v) };
}

Deno.test("sequence: drop is refused with DROPPED while one is out or waiting, without calling it", async () => {
  const { lane, calls, first, release } = busyLane();
  same(await lane(() => calls.push("skip"), { when: "drop" }), DROPPED);
  const waiting = lane(() => calls.push("back"), { when: "control" });
  same(await lane(() => calls.push("skip2"), { when: "drop" }), DROPPED); // a waiting one keeps it busy
  release();
  await Promise.all([first, waiting]);
  same(calls, ["first", "back"]);
  same(await lane(() => "idle again", { when: "drop" }), "idle again");
});

Deno.test("sequence: the newest replaces an older one in its own slot; the replaced one answers true, never called", async () => {
  const { lane, calls, first, release } = busyLane();
  const seek1 = lane(() => calls.push("seek1"), { when: "seek" });
  const seek2 = lane(() => calls.push("seek2"), { when: "seek" });
  const pause = lane(() => calls.push("pause"), { when: "control" });
  const resume = lane(() => calls.push("resume"), { when: "control" });
  same([await seek1, await pause], [true, true]);
  release();
  await Promise.all([first, seek2, resume]);
  same(calls, ["first", "resume", "seek2"]);
});

Deno.test("sequence: a seek never replaces a waiting control request", async () => {
  const { lane, calls, first, release } = busyLane();
  const preview = lane(() => calls.push("preview"), { when: "control" });
  const seek = lane(() => calls.push("seek"), { when: "seek" });
  release();
  await Promise.all([first, preview, seek]);
  same(calls, ["first", "preview", "seek"]);
});

Deno.test("sequence: control drains before the seek, and a seek that no longer applies is skipped, answering true", async () => {
  const { lane, calls, first, release } = busyLane();
  let previewing = true;
  const seek = lane(() => calls.push("seek"), { when: "seek", still: () => previewing });
  const back = lane(() => (previewing = false, calls.push("back")), { when: "control" });
  release();
  await first;
  same([await back, await seek], [2, true]);
  same(calls, ["first", "back"]); // the seek's turn came after the back: still() said no
  same(await lane(() => calls.push("sent"), { when: "seek", still: () => true }), 3);
});

Deno.test("exclusive: onChange sees true on entry and false on exit", async () => {
  const seen = [];
  const x = exclusive((busy) => seen.push(busy));
  await x.run(() => Promise.resolve());
  same(seen, [true, false]);
});

Deno.test("exclusive: a throw releases, and goes on to the caller", async () => {
  const seen = [];
  const x = exclusive((busy) => seen.push(busy));
  let thrown = null;
  try {
    await x.run(() => Promise.reject(new Error("boom")));
  } catch (e) {
    thrown = e.message;
  }
  same([thrown, seen, x.busy()], ["boom", [true, false], false]);
  same(await x.run(() => "again"), "again");
});

Deno.test("loader: loading, then ready with the value", async () => {
  const p = pending();
  const changes = [];
  const l = loader(p.get, () => changes.push(l.state().busy));
  same(l.state(), { kind: "loading", value: null, error: null, busy: false, arg: null });
  const run = l.reload("first");
  same(l.state().busy, true);
  same([p.calls[0].arg, p.calls[0].previous], ["first", null]);
  p.calls[0].resolve([1, 2]);
  await run;
  same(l.state(), { kind: "ready", value: [1, 2], error: null, busy: false, arg: "first" });
  same(changes, [true, false]);
});

Deno.test("loader: a stale answer is dropped", async () => {
  const p = pending();
  const l = loader(p.get);
  const first = l.reload();
  const second = l.reload();
  p.calls[1].resolve("new");
  await second;
  p.calls[0].resolve("old");
  await first;
  same(l.state().value, "new");
  same(l.state().busy, false);
});

Deno.test("loader: an older reply that lands last is never drawn, and a reload resolves only after its draw", async () => {
  const p = pending();
  const drawn = [];
  const l = loader(p.get, () => {
    if (!l.state().busy) drawn.push(l.state().value);
  });
  const older = l.reload();
  const newer = l.reload();
  p.calls[1].resolve("new");
  await newer;
  same(drawn, ["new"]); // drawn by the time the reload resolved
  p.calls[0].resolve("old");
  await older;
  same(drawn, ["new"]); // the overtaken answer drew nothing
});

Deno.test("loader: a failure keeps the last value and says why; retry loads again", async () => {
  const p = pending();
  const l = loader(p.get);
  const a = l.reload("a");
  p.calls[0].resolve("one");
  await a;
  const b = l.reload("b");
  const boom = Object.assign(new Error("HTTP 502"), { status: 502 });
  p.calls[1].reject(boom);
  await b;
  same(l.state().error === boom, true); // the error itself, for errors.js to tell
  same([l.state().kind, l.state().value, l.state().busy, l.state().arg], ["failed", "one", false, "b"]);
  const c = l.retry();
  same([p.calls[2].arg, p.calls[2].previous], ["b", "one"]); // the failed reload again, with what is held
  p.calls[2].resolve("two");
  await c;
  same(l.state(), { kind: "ready", value: "two", error: null, busy: false, arg: "b" });
  await l.retry(); // nothing failed: nothing asked
  same(p.calls.length, 3);
});

/** A scheduler by hand. */
function fakeEnv() {
  let t = 0;
  let id = 0;
  const timers = new Map();
  return {
    setTimer: (fn, ms) => (timers.set(++id, { fn, at: t + ms }), id),
    clearTimer: (i) => timers.delete(i),
    hidden: () => false,
    onVisibility: () => () => {},
    advance(ms) {
      t += ms;
      for (const [i, x] of [...timers]) {
        if (x.at <= t) {
          timers.delete(i);
          x.fn();
        }
      }
    },
  };
}

Deno.test("debounce: fn runs once, ms after the last call, with its arguments", () => {
  const env = fakeEnv();
  const got = [];
  const d = debounce((x) => got.push(x), 100, env);
  d(1);
  env.advance(60);
  d(2);
  env.advance(60);
  same(got, []);
  env.advance(40);
  same(got, [2]);
  env.advance(1000);
  same(got, [2]);
});

Deno.test("debounce: cancel drops a waiting call", () => {
  const env = fakeEnv();
  const got = [];
  const d = debounce(() => got.push("ran"), 100, env);
  d();
  d.cancel();
  env.advance(500);
  same(got, []);
});

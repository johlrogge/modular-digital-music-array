// flow.js: requestGuard, latest, exclusive, loader, debounce. Timers are a fake env; nothing waits.
import { debounce, exclusive, latest, latestWins, loader, requestGuard, sequence } from "../static/js/flow.js";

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

Deno.test("latestWins: a run while busy waits, only the newest waiting one is sent when the current settles", async () => {
  const w = latestWins();
  const calls = [];
  let release;
  const first = w.run(() => (calls.push("first"), new Promise((r) => (release = r))));
  same(w.busy(), true);
  const second = w.run(() => (calls.push("second"), "2"));
  const third = w.run(() => (calls.push("third"), "3"));
  same(calls, ["first"]); // nothing is sent while one is out
  same(await second, undefined); // replaced by a newer one: never called
  release("1");
  same([await first, await third], ["1", "3"]);
  same([calls, w.busy()], [["first", "third"], false]);
});

Deno.test("latestWins: what was sent last is the newest asked, whatever came between", async () => {
  const w = latestWins();
  const sent = [];
  let release;
  w.run(() => new Promise((r) => (release = r)));
  const runs = [1, 2, 3, 4, 5].map((n) => w.run(() => sent.push(n)));
  release();
  await Promise.all(runs);
  same(sent, [5]);
});

Deno.test("latestWins: a throw releases and still sends the one waiting; the throw goes to its caller", async () => {
  const w = latestWins();
  let fail;
  const first = w.run(() => new Promise((_, reject) => (fail = reject)));
  const waiting = w.run(() => "next");
  fail(new Error("boom"));
  let thrown = null;
  try {
    await first;
  } catch (e) {
    thrown = e.message;
  }
  same([thrown, await waiting, w.busy()], ["boom", "next", false]);
});

Deno.test("sequence: drop is refused while one is out or waiting; wait takes the one waiting slot, the newest replacing", async () => {
  const lane = sequence();
  const calls = [];
  let release;
  const first = lane(() => (calls.push("seek1"), new Promise((r) => (release = r))), { when: "wait" });
  same(await lane(() => calls.push("pause"), { when: "drop" }), false); // busy: dropped, not called
  const seek2 = lane(() => (calls.push("seek2"), "2"), { when: "wait" });
  const back = lane(() => (calls.push("back"), true), { when: "wait" }); // replaces the waiting seek
  same(await lane(() => calls.push("resume"), { when: "drop" }), false); // a waiting one still keeps it busy
  same(await seek2, true); // replaced: the newer one stands in for it
  release(true);
  same([await first, await back], [true, true]);
  same(calls, ["seek1", "back"]);
  same(await lane(() => "idle again", { when: "drop" }), "idle again");
});

Deno.test("sequence: a request that is no longer true when its turn comes is not sent and answers true", async () => {
  const lane = sequence();
  const calls = [];
  let now = "a";
  let release;
  const first = lane(() => new Promise((r) => (release = r)), { when: "wait" });
  const seek = lane(() => calls.push("seek"), { when: "wait", still: () => now === "a" });
  now = "b";
  release(true);
  await first;
  same([await seek, calls], [true, []]);
  same(await lane(() => calls.push("sent"), { when: "wait", still: () => true }), 1);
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

// The one poller: interval, give up, pause while hidden, and no overlap.
// Time, timers and page visibility are injected, so nothing here waits or needs a page.
import { createPoller, followJob, lifetime } from "../static/js/poll.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** A scheduler by hand, and a page that can be hidden. */
function fakeEnv({ hidden = false } = {}) {
  let t = 0;
  let nextId = 1;
  let isHidden = hidden;
  let listener = null;
  const timers = new Map();
  return {
    setTimer: (fn, ms) => {
      const id = nextId++;
      timers.set(id, { fn, at: t + ms });
      return id;
    },
    clearTimer: (id) => timers.delete(id),
    hidden: () => isHidden,
    onVisibility: (fn) => {
      listener = fn;
      return () => (listener = null);
    },
    /** Milliseconds until each timer that is set. */
    waits: () => [...timers.values()].map((x) => x.at - t),
    listening: () => listener !== null,
    async advance(ms) {
      t += ms;
      for (;;) {
        const due = [...timers.entries()].filter(([, x]) => x.at <= t).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        timers.delete(due[0]);
        due[1].fn();
        await flush();
      }
    },
    async setHidden(v) {
      isHidden = v;
      if (listener) listener();
      await flush();
    },
  };
}

const flush = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

const status = (s) => ({ status: s, body: null, message: "HTTP " + s });

/** A fetch whose calls are answered by hand, in the order they were made. */
function fakeFetch() {
  const calls = [];
  const fn = () =>
    new Promise((resolve, reject) => {
      calls.push({ resolve, reject });
    });
  fn.calls = calls;
  return fn;
}

/** A poller on a fake env that records what it tells. `onResult` returns what `keepGoing` says. */
function rig(policy = {}, { hidden = false } = {}) {
  const env = fakeEnv({ hidden });
  const fetch = fakeFetch();
  const log = { results: [], errors: [], gaveUp: [] };
  const { keepGoing, ...rest } = policy;
  const poller = createPoller({
    fetch,
    onResult: (v) => {
      log.results.push(v);
      return keepGoing ? keepGoing(v) : undefined;
    },
    onError: (e) => log.errors.push(e.status),
    onGiveUp: (e) => log.gaveUp.push(e.status),
    intervalMs: 1000,
    env,
    ...rest,
  });
  return {
    env,
    fetch,
    log,
    poller,
    /** Start, and let the first interval pass so that the first fetch is out. */
    async begin() {
      poller.start();
      await env.advance(1000);
    },
    answer: async (i, v) => (fetch.calls[i].resolve(v), await flush()),
    fail: async (i, s) => (fetch.calls[i].reject(status(s)), await flush()),
  };
}

Deno.test("start: the first fetch is an interval away, and its answer is told", async () => {
  const r = rig();
  r.poller.start();
  same(r.fetch.calls.length, 0);
  same(r.env.waits(), [1000]);
  await r.env.advance(999);
  same(r.fetch.calls.length, 0);
  await r.env.advance(1);
  same(r.fetch.calls.length, 1);
  await r.answer(0, "a");
  same(r.log.results, ["a"]);
});

Deno.test("interval: the next fetch is one interval after the answer", async () => {
  const r = rig();
  await r.begin();
  await r.env.advance(5000); // nothing is scheduled while a fetch is out
  same(r.fetch.calls.length, 1);
  await r.answer(0, "a");
  same(r.env.waits(), [1000]);
  await r.env.advance(999);
  same(r.fetch.calls.length, 1);
  await r.env.advance(1);
  same(r.fetch.calls.length, 2);
});

Deno.test("no overlap: a poke while a fetch is out starts nothing until it answers", async () => {
  const r = rig();
  await r.begin();
  r.poller.poke();
  r.poller.poke();
  same(r.fetch.calls.length, 1);
  await r.answer(0, "stale");
  same(r.fetch.calls.length, 2); // the poke runs once, after
});

Deno.test("no overlap: the answer a poke superseded is dropped", async () => {
  const r = rig();
  await r.begin();
  r.poller.poke();
  await r.answer(0, "stale");
  same(r.log.results, []);
  await r.answer(1, "fresh");
  same(r.log.results, ["fresh"]);
});

Deno.test("no overlap: a failure that a poke superseded is dropped too", async () => {
  const r = rig();
  await r.begin();
  r.poller.poke();
  await r.fail(0, 500);
  same(r.log.errors, []);
  same(r.fetch.calls.length, 2);
});

Deno.test("a failure waits the interval like a success, however many there are", async () => {
  const r = rig();
  await r.begin();
  await r.fail(0, 500);
  same(r.env.waits(), [1000]);
  await r.env.advance(1000);
  await r.fail(1, 500);
  same(r.env.waits(), [1000]);
});

Deno.test("errors: each failure is told, and a success in between is not one", async () => {
  const r = rig();
  await r.begin();
  await r.fail(0, 500);
  await r.env.advance(1000);
  await r.fail(1, 503);
  await r.env.advance(1000);
  await r.answer(2, "ok");
  await r.env.advance(1000);
  await r.fail(3, 404);
  same(r.log.errors, [500, 503, 404]);
  same(r.log.gaveUp, []);
});

Deno.test("maxFails: the poller gives up on the failure that reaches it, and fetches no more", async () => {
  const r = rig({ maxFails: 3 });
  await r.begin();
  await r.fail(0, 500);
  await r.env.advance(1000);
  await r.fail(1, 500);
  await r.env.advance(1000);
  same(r.log.gaveUp, []);
  await r.fail(2, 502);
  same(r.log.gaveUp, [502]);
  same(r.env.waits(), []);
  await r.env.advance(100000);
  same(r.fetch.calls.length, 3);
});

Deno.test("maxFails: a success in between starts the count again", async () => {
  const r = rig({ maxFails: 2 });
  await r.begin();
  await r.fail(0, 500);
  await r.env.advance(1000);
  await r.answer(1, "ok");
  await r.env.advance(1000);
  await r.fail(2, 500);
  same(r.log.gaveUp, []);
});

Deno.test("maxFails: a poke starts the count again", async () => {
  const r = rig({ maxFails: 2 });
  await r.begin();
  await r.fail(0, 500);
  r.poller.poke();
  await r.fail(1, 500);
  same(r.log.gaveUp, []); // the poke reset the count: this is the first failure in a row
});

Deno.test("failFast: a poke gives up on its first failure, whatever came before", async () => {
  const r = rig({ maxFails: 3 });
  await r.begin();
  await r.fail(0, 500);
  r.poller.poke({ failFast: true });
  await r.env.advance(1000); // the poke replaced the wait: no second fetch
  same(r.fetch.calls.length, 2);
  await r.fail(1, 500);
  same(r.log.gaveUp, [500]);
});

Deno.test("give up: a poke from onError makes it not the last failure, so nobody is told it gave up", async () => {
  const env = fakeEnv();
  const fetch = fakeFetch();
  const gaveUp = [];
  const poller = createPoller({
    fetch,
    onResult: () => {},
    onError: () => poller.poke(),
    onGiveUp: (e) => gaveUp.push(e.status),
    intervalMs: 1000,
    maxFails: 1,
    env,
  });
  poller.start();
  await env.advance(1000);
  fetch.calls[0].reject(status(500));
  await flush();
  same(gaveUp, []);
  same(fetch.calls.length, 2); // the poke fetches
});

Deno.test("keep going: an answer that says false ends the polling without a give-up", async () => {
  const r = rig({ keepGoing: (v) => v !== "done" });
  await r.begin();
  await r.answer(0, "busy");
  await r.env.advance(1000);
  await r.answer(1, "done");
  same(r.env.waits(), []);
  same(r.log.gaveUp, []);
  await r.env.advance(100000);
  same(r.fetch.calls.length, 2);
});

Deno.test("poke: wakes a poller at rest, and polling goes on while the answers say so", async () => {
  const r = rig({ keepGoing: (v) => v === "busy" });
  await r.begin();
  await r.answer(0, "idle");
  r.poller.poke();
  same(r.fetch.calls.length, 2);
  await r.answer(1, "busy");
  same(r.env.waits(), [1000]);
});

Deno.test("poke: starts a fetch now and replaces the timer", async () => {
  const r = rig();
  await r.begin();
  await r.answer(0, "a");
  same(r.env.waits(), [1000]);
  r.poller.poke();
  same(r.env.waits(), []);
  same(r.fetch.calls.length, 2);
});

Deno.test("poke: revives a poller that gave up", async () => {
  const r = rig({ maxFails: 1 });
  await r.begin();
  await r.fail(0, 500);
  same(r.env.waits(), []);
  r.poller.poke();
  same(r.fetch.calls.length, 2);
  await r.answer(1, "ok");
  same(r.env.waits(), [1000]);
});

Deno.test("poke: does nothing before start or after stop", async () => {
  const r = rig();
  r.poller.poke();
  same(r.fetch.calls.length, 0);
  r.poller.start();
  r.poller.stop();
  r.poller.poke();
  same(r.fetch.calls.length, 0);
});

Deno.test("hidden: a poller that pauses waits out a hidden page and takes up again when it shows", async () => {
  const r = rig({ pauseWhenHidden: true });
  await r.begin();
  await r.answer(0, "a");
  await r.env.setHidden(true);
  await r.env.advance(1000);
  same(r.fetch.calls.length, 1);
  same(r.env.waits(), []);
  await r.env.advance(60000);
  same(r.fetch.calls.length, 1);
  await r.env.setHidden(false);
  same(r.fetch.calls.length, 2); // at once, not an interval later
});

Deno.test("hidden: a page that starts out hidden fetches nothing until it shows", async () => {
  const r = rig({ pauseWhenHidden: true }, { hidden: true });
  r.poller.start();
  await r.env.advance(100000);
  same(r.fetch.calls.length, 0);
  await r.env.setHidden(false);
  same(r.fetch.calls.length, 1);
});

Deno.test("hidden: an answer that arrives while hidden schedules nothing", async () => {
  const r = rig({ pauseWhenHidden: true });
  await r.begin();
  await r.env.setHidden(true);
  await r.answer(0, "a");
  same(r.log.results, ["a"]);
  same(r.env.waits(), []);
  await r.env.setHidden(false);
  same(r.fetch.calls.length, 2);
});

Deno.test("hidden: showing the page while a fetch is out starts no second one", async () => {
  const r = rig({ pauseWhenHidden: true });
  await r.begin();
  await r.env.setHidden(true);
  await r.env.setHidden(false);
  same(r.fetch.calls.length, 1);
});

Deno.test("hidden: a poller at rest or stopped is not woken by the page showing", async () => {
  const r = rig({ pauseWhenHidden: true, keepGoing: () => false });
  await r.begin();
  await r.answer(0, "a");
  await r.env.setHidden(true);
  await r.env.setHidden(false);
  same(r.fetch.calls.length, 1);
  const s = rig({ pauseWhenHidden: true });
  s.poller.start();
  s.poller.stop();
  await s.env.setHidden(true);
  await s.env.setHidden(false);
  same(s.fetch.calls.length, 0);
});

Deno.test("hidden: a poke fetches even while hidden", async () => {
  const r = rig({ pauseWhenHidden: true }, { hidden: true });
  r.poller.start();
  r.poller.poke();
  same(r.fetch.calls.length, 1);
});

Deno.test("hidden: a poller that does not pause ignores the page, and listens for nothing", async () => {
  const r = rig({}, { hidden: true });
  await r.begin();
  same(r.fetch.calls.length, 1);
  same(r.env.listening(), false);
  await r.answer(0, "a");
  await r.env.advance(1000);
  same(r.fetch.calls.length, 2);
});

Deno.test("stop: clears the timer and fetches no more", async () => {
  const r = rig();
  await r.begin();
  await r.answer(0, "a");
  r.poller.stop();
  same(r.env.waits(), []);
  await r.env.advance(100000);
  same(r.fetch.calls.length, 1);
});

Deno.test("stop: the answer of a fetch that was out is not told", async () => {
  const r = rig();
  await r.begin();
  r.poller.stop();
  await r.answer(0, "late");
  same(r.log.results, []);
  same(r.env.waits(), []);
});

Deno.test("stop: the failure of a fetch that was out is not told", async () => {
  const r = rig({ maxFails: 1 });
  await r.begin();
  r.poller.stop();
  await r.fail(0, 500);
  same([r.log.errors, r.log.gaveUp], [[], []]);
});

Deno.test("stop: stops listening to the page, and a stopped one can start again", async () => {
  const r = rig({ pauseWhenHidden: true });
  r.poller.start();
  same(r.env.listening(), true);
  r.poller.stop();
  same(r.env.listening(), false);
  await r.begin();
  same(r.fetch.calls.length, 1);
});

Deno.test("start: twice does not schedule twice", async () => {
  const r = rig();
  r.poller.start();
  r.poller.start();
  same(r.env.waits(), [1000]);
});

Deno.test("a fetch that throws something that is no ApiError is a failure, not a crash", async () => {
  const env = fakeEnv();
  const seen = [];
  createPoller({
    fetch: () => Promise.reject(new Error("boom")),
    onResult: () => {},
    onError: (e) => seen.push(e.message),
    intervalMs: 10,
    env,
  }).start();
  await env.advance(10);
  same(seen, ["boom"]);
  same(env.waits(), [10]);
});

Deno.test("a fetch that throws at once is a failure too", async () => {
  const env = fakeEnv();
  const seen = [];
  createPoller({
    fetch: () => {
      throw new Error("sync boom");
    },
    onResult: () => {},
    onError: (e) => seen.push(e.message),
    intervalMs: 10,
    env,
  }).start();
  await env.advance(10);
  same(seen, ["sync boom"]);
});

Deno.test("lifetime: gone from the moment it ends, and every cleanup runs once", () => {
  const life = lifetime();
  const ran = [];
  life.onEnd(() => ran.push("a"));
  life.onEnd(() => ran.push("b"));
  same(life.gone, false);
  life.end();
  life.end();
  same([life.gone, ran], [true, ["a", "b"]]);
});

Deno.test("lifetime: a cleanup that throws does not stop the others, and the failure is reported", () => {
  const life = lifetime();
  const ran = [];
  const reported = [];
  const real = console.error;
  console.error = (...a) => reported.push(a.length);
  try {
    life.onEnd(() => ran.push("a"));
    life.onEnd(() => {
      throw new Error("boom");
    });
    life.onEnd(() => ran.push("c"));
    life.end();
    same([life.gone, ran, reported.length], [true, ["a", "c"], 1]);
    life.onEnd(() => {
      throw new Error("late");
    }); // added after the end: runs at once, and may not throw at its caller either
    same(reported.length, 2);
  } finally {
    console.error = real;
  }
});

Deno.test("lifetime: a cleanup added after the end runs at once", () => {
  const life = lifetime();
  life.end();
  const ran = [];
  life.onEnd(() => ran.push("late"));
  same(ran, ["late"]);
});

Deno.test("lifetime: end can be handed to the router as the cleanup", () => {
  const life = lifetime();
  const { end } = life;
  end();
  same(life.gone, true);
});

Deno.test("lifetime: stops a poller that was given to it", async () => {
  const r = rig();
  const life = lifetime();
  life.onEnd(r.poller.stop);
  await r.begin();
  life.end();
  await r.answer(0, "late");
  same(r.log.results, []);
  same(r.env.waits(), []);
});

/** A job followed on a fake env: answers are { id, phase }, job "j1" is ours. Every tell is logged in order. */
function jobRig(extra = {}) {
  const env = fakeEnv();
  const fetch = fakeFetch();
  const clock = { t: 1000 };
  const log = [];
  const handle = followJob({
    fetch,
    classify: (a) => (a.id !== "j1" ? "lost" : a.phase === "done" || a.phase === "failed" ? a.phase : "progress"),
    onProgress: (a) => log.push(["progress", a.phase]),
    onDone: (a) => log.push(["done", a.phase]),
    onFailed: (a) => log.push(["failed", a.reason]),
    onLost: (why) => log.push(["lost", why]),
    onStop: () => log.push(["stop"]),
    intervalMs: 1000,
    now: () => clock.t,
    env,
    ...extra,
  });
  return {
    env,
    fetch,
    log,
    handle,
    clock,
    /** Let `ms` pass, firing what falls due. */
    async wait(ms) {
      clock.t += ms;
      await env.advance(ms);
    },
    answer: async (i, v) => (fetch.calls[i].resolve(v), await flush()),
    fail: async (i, s) => (fetch.calls[i].reject(status(s)), await flush()),
  };
}

Deno.test("followJob: progress is told with each answer, and the job is asked again", async () => {
  const j = jobRig();
  await j.wait(1000);
  await j.answer(0, { id: "j1", phase: "fetching" });
  await j.wait(1000);
  await j.answer(1, { id: "j1", phase: "writing" });
  same(j.log, [["progress", "fetching"], ["progress", "writing"]]);
  same(j.handle.running(), true);
});

Deno.test("followJob: done is told once, and nothing is fetched after it", async () => {
  const j = jobRig();
  await j.wait(1000);
  await j.answer(0, { id: "j1", phase: "done" });
  same(j.log, [["done", "done"]]);
  same([j.handle.running(), j.env.waits()], [false, []]);
  await j.wait(100000);
  same(j.fetch.calls.length, 1);
});

Deno.test("followJob: failed is told with the answer's reason", async () => {
  const j = jobRig();
  await j.wait(1000);
  await j.answer(0, { id: "j1", phase: "failed", reason: "disk full" });
  same(j.log, [["failed", "disk full"]]);
  await j.wait(100000);
  same(j.fetch.calls.length, 1);
});

Deno.test("followJob: an answer of another job means lost, replaced", async () => {
  const j = jobRig();
  await j.wait(1000);
  await j.answer(0, { id: "j2", phase: "running" });
  same(j.log, [["lost", "replaced"]]);
  await j.wait(100000);
  same(j.fetch.calls.length, 1);
});

Deno.test("followJob: a 404 means lost, missing, at once", async () => {
  const j = jobRig({ maxFails: 5 });
  await j.wait(1000);
  await j.fail(0, 404);
  same(j.log, [["lost", "missing"]]);
  await j.wait(100000);
  same(j.fetch.calls.length, 1);
});

Deno.test("followJob: another failure is waited out, not lost", async () => {
  const j = jobRig({ maxFails: 5 });
  await j.wait(1000);
  await j.fail(0, 500);
  same(j.log, []);
  await j.wait(1000);
  same(j.fetch.calls.length, 2);
});

Deno.test("followJob: lostOn can say that a 404 is nothing special", async () => {
  const j = jobRig({ lostOn: () => false, maxFails: 5 });
  await j.wait(1000);
  await j.fail(0, 404);
  same(j.log, []);
  await j.wait(1000);
  same(j.fetch.calls.length, 2);
});

Deno.test("followJob: maxFails failures in a row lose the job as unreachable", async () => {
  const j = jobRig({ maxFails: 3 });
  await j.wait(1000);
  await j.fail(0, 500);
  await j.wait(1000);
  await j.fail(1, 500);
  await j.wait(1000);
  same(j.log, []);
  await j.fail(2, 502);
  same(j.log, [["lost", "unreachable"]]);
  await j.wait(100000);
  same(j.fetch.calls.length, 3);
});

Deno.test("followJob: an answer in between starts the count of failures again", async () => {
  const j = jobRig({ maxFails: 2 });
  await j.wait(1000);
  await j.fail(0, 500);
  await j.wait(1000);
  await j.answer(1, { id: "j1", phase: "busy" });
  await j.wait(1000);
  await j.fail(2, 500);
  same(j.log, [["progress", "busy"]]);
});

Deno.test("followJob: giveUp is asked with the time since the start and since the last progress", async () => {
  const seen = [];
  const j = jobRig({ giveUp: (t) => (seen.push(t), false) });
  await j.wait(1000);
  await j.answer(0, { id: "j1", phase: "a" });
  await j.wait(1000);
  await j.fail(1, 500);
  same(seen, [{ elapsed: 1000, silent: 0 }, { elapsed: 2000, silent: 1000 }]);
});

Deno.test("followJob: giveUp after the silence loses the job as timeout, and fetches no more", async () => {
  const j = jobRig({ giveUp: ({ silent }) => silent > 2500 });
  await j.wait(1000);
  await j.fail(0, 500);
  await j.wait(1000);
  await j.fail(1, 500);
  same(j.log, []);
  await j.wait(1000);
  await j.fail(2, 500);
  same(j.log, [["lost", "timeout"]]);
  await j.wait(100000);
  same(j.fetch.calls.length, 3);
});

Deno.test("followJob: progress renews the silence", async () => {
  const j = jobRig({ giveUp: ({ silent }) => silent > 1500 });
  await j.wait(1000);
  await j.answer(0, { id: "j1", phase: "a" });
  await j.wait(1000);
  await j.fail(1, 500);
  await j.wait(1000);
  await j.answer(2, { id: "j1", phase: "b" });
  same(j.log, [["progress", "a"], ["progress", "b"]]);
});

Deno.test("followJob: stop halts the fetching and is told once", async () => {
  const j = jobRig();
  await j.wait(1000);
  await j.answer(0, { id: "j1", phase: "a" });
  j.handle.stop();
  j.handle.stop();
  same([j.handle.running(), j.env.waits()], [false, []]);
  await j.wait(100000);
  same(j.fetch.calls.length, 1);
  same(j.log, [["progress", "a"], ["stop"]]);
});

Deno.test("followJob: an answer that arrives after stop is not told", async () => {
  const j = jobRig();
  await j.wait(1000);
  j.handle.stop();
  await j.answer(0, { id: "j1", phase: "done" });
  same(j.log, [["stop"]]);
});

Deno.test("followJob: stop after the end tells nothing more", async () => {
  const j = jobRig();
  await j.wait(1000);
  await j.answer(0, { id: "j1", phase: "done" });
  j.handle.stop();
  same(j.log, [["done", "done"]]);
});

Deno.test("followJob: the first fetch is an interval after the start", async () => {
  const j = jobRig();
  same(j.fetch.calls.length, 0);
  await j.wait(999);
  same(j.fetch.calls.length, 0);
  await j.wait(1);
  same(j.fetch.calls.length, 1);
});

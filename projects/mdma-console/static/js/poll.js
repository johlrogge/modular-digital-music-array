// The one poller, and the lifetime of a view. Pure: time, timers and page visibility come in as `env`
// (the browser's by default, read when the poller starts), so the policy runs in Deno without a page.

const browserEnv = () => ({
  setTimer: (fn, ms) => setTimeout(fn, ms),
  clearTimer: (t) => clearTimeout(t),
  hidden: () => document.hidden,
  onVisibility: (fn) => {
    document.addEventListener("visibilitychange", fn);
    return () => document.removeEventListener("visibilitychange", fn);
  },
});

/**
 * Poll `fetch()`, one request at a time: the first an interval after start, then one after each answer.
 * onResult(value): returning false rests the polling until a poke. onError(e): each failure.
 * onGiveUp(e): the failure that makes `maxFails` in a row; the polling ends until a poke.
 * pauseWhenHidden waits out a hidden page and fetches at once when it shows. HTTP-agnostic.
 */
export function createPoller({ fetch, onResult, onError, onGiveUp, intervalMs, maxFails = Infinity, pauseWhenHidden = false, env = null }) {
  let state = "stopped"; // stopped, waiting, inflight, paused (hidden), idle (resting or giving up)
  let timer = null;
  let off = null;
  let gen = 0; // changes on stop: an answer from before it is dropped
  let fails = 0;
  let limit = maxFails;
  let rerun = null; // a poke arrived while a fetch was out: { fast }

  const cancel = () => {
    if (timer !== null) env.clearTimer(timer);
    timer = null;
  };

  function schedule(ms) {
    cancel();
    if (pauseWhenHidden && env.hidden()) state = "paused";
    else {
      state = "waiting";
      timer = env.setTimer(() => ((timer = null), tick()), ms);
    }
  }

  async function tick(force = false, fast = false) {
    if (state === "stopped") return;
    if (state === "inflight") return void (rerun = { fast });
    if (!force && pauseWhenHidden && env.hidden()) return void (state = "paused");
    cancel();
    state = "inflight";
    limit = fast ? 1 : maxFails;
    const mine = gen;
    let value;
    let failed = null;
    try {
      value = await fetch();
    } catch (e) {
      failed = { e };
    }
    if (mine !== gen) return;
    state = "idle";
    if (rerun) {
      const again = rerun;
      rerun = null;
      return tick(true, again.fast); // what a poke superseded is dropped
    }
    if (!failed) {
      fails = 0;
      if (onResult(value) === false || state !== "idle") return; // a callback may have poked or stopped
      return schedule(intervalMs);
    }
    fails++;
    if (onError) onError(failed.e);
    if (state !== "idle") return; // onError poked or stopped: this failure is no longer the last
    if (fails < limit) return schedule(intervalMs);
    if (onGiveUp) onGiveUp(failed.e);
  }

  return {
    start() {
      if (state !== "stopped") return;
      env = env || browserEnv();
      state = "idle";
      fails = 0;
      if (pauseWhenHidden) off = env.onVisibility(() => state === "paused" && tick());
      schedule(intervalMs);
    },
    /** Fetch now, in place of the wait; `failFast` gives up on the first failure. A fetch that is out is let finish and its answer dropped. */
    poke({ failFast = false } = {}) {
      if (state === "stopped") return;
      fails = 0;
      tick(true, failFast);
    },
    stop() {
      gen++;
      state = "stopped";
      rerun = null;
      if (env) cancel();
      if (off) off();
      off = null;
    },
  };
}

/** The life of a view: `gone` once its cleanup has run; `onEnd(fn)` registers what to stop. `end` is the cleanup the router calls. */
export function lifetime() {
  let gone = false;
  const fns = [];
  return {
    get gone() {
      return gone;
    },
    onEnd: (fn) => (gone ? fn() : fns.push(fn)),
    end() {
      if (gone) return;
      gone = true;
      fns.splice(0).forEach((fn) => fn());
    },
  };
}

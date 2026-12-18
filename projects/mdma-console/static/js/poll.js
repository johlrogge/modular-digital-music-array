// @ts-check
// The one poller, and the lifetime of a view. Pure: time, timers and page visibility come in as `env`
// (the browser's by default, read when the poller starts), so the policy runs in Deno without a page.

/** @typedef {{ setTimer: (fn: () => void, ms: number) => unknown, clearTimer: (t: unknown) => void, hidden: () => boolean, onVisibility: (fn: () => void) => () => void }} Env */

/** @returns {Env} */
export const browserEnv = () => ({
  setTimer: (fn, ms) => setTimeout(fn, ms),
  clearTimer: (t) => clearTimeout(/** @type {number} */ (t)),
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
 * @param {{ fetch: () => Promise<any>, onResult: (value: any) => unknown, onError?: (e: any) => void, onGiveUp?: (e: any) => void, intervalMs: number, maxFails?: number, pauseWhenHidden?: boolean, env?: Env | null }} opts
 */
export function createPoller({ fetch, onResult, onError, onGiveUp, intervalMs, maxFails = Infinity, pauseWhenHidden = false, env: given = null }) {
  let state = "stopped"; // stopped, waiting, inflight, paused (hidden), idle (resting or giving up)
  /** @type {unknown} */
  let timer = null;
  /** @type {(() => void) | null} */
  let off = null;
  let gen = 0; // changes on stop: an answer from before it is dropped
  let fails = 0;
  let limit = maxFails;
  /** @type {{ fast: boolean } | null} */
  let rerun = null; // a poke arrived while a fetch was out: { fast }
  let env = /** @type {Env} */ (given); // null until start() fills in the browser's; nothing reads it before

  const cancel = () => {
    if (timer !== null) env.clearTimer(timer);
    timer = null;
  };

  /** @param {number} ms */
  function schedule(ms) {
    cancel();
    if (pauseWhenHidden && env.hidden()) state = "paused";
    else {
      state = "waiting";
      timer = env.setTimer(() => ((timer = null), tick()), ms);
    }
  }

  /**
   * @param {boolean} [force]
   * @param {boolean} [fast]
   * @returns {Promise<void>}
   */
  async function tick(force = false, fast = false) {
    if (state === "stopped") return;
    if (state === "inflight") return void (rerun = { fast });
    if (!force && pauseWhenHidden && env.hidden()) return void (state = "paused");
    cancel();
    state = "inflight";
    limit = fast ? 1 : maxFails;
    const mine = gen;
    /** @type {any} */
    let value;
    /** @type {{ e: any } | null} */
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

/**
 * Follow a server job to its end, on a poller. Exactly one of onDone, onFailed, onLost, onStop is told, once, and nothing is fetched after.
 * classify(answer) says "progress" (onProgress(answer)), "done" (onDone(answer)), "failed" (onFailed(answer)) or "lost"
 * (the answer is of another job: onLost("replaced")). A failing fetch is lost as "missing" when lostOn(e) says so (a 404),
 * and as "unreachable" after `maxFails` in a row. giveUp({ elapsed, silent }) is asked after each progress answer and each
 * failure (silent: ms since the last progress answer, or since the start) and, when true, loses the job as "timeout".
 * @param {{ fetch: () => Promise<any>, classify: (answer: any) => "progress" | "done" | "failed" | "lost", intervalMs: number, maxFails?: number, lostOn?: (e: any) => boolean, giveUp?: (t: { elapsed: number, silent: number }) => boolean, now?: () => number, env?: Env | null, onProgress?: (answer: any) => void, onDone?: (answer: any) => void, onFailed?: (answer: any) => void, onLost?: (why: "replaced" | "missing" | "unreachable" | "timeout") => void, onStop?: () => void }} opts
 * @returns {{ stop: () => void, running: () => boolean }}
 */
export function followJob({ fetch, classify, intervalMs, maxFails = Infinity, lostOn = (e) => !!e && e.status === 404, giveUp, now = () => Date.now(), env = null, onProgress, onDone, onFailed, onLost, onStop }) {
  let over = false;
  const began = now();
  let heard = began;
  /** @param {() => void} tell */
  const end = (tell) => {
    if (over) return;
    over = true;
    poller.stop();
    tell();
  };
  /** @param {"replaced" | "missing" | "unreachable" | "timeout"} why */
  const lose = (why) => end(() => onLost && onLost(why));
  const late = () => {
    const t = now();
    if (giveUp && giveUp({ elapsed: t - began, silent: t - heard })) lose("timeout");
  };
  const poller = createPoller({
    fetch,
    onResult: (answer) => {
      const verdict = classify(answer);
      if (verdict === "done") end(() => onDone && onDone(answer));
      else if (verdict === "failed") end(() => onFailed && onFailed(answer));
      else if (verdict === "lost") lose("replaced");
      else {
        heard = now();
        if (onProgress) onProgress(answer);
        late();
      }
      return !over;
    },
    onError: (e) => {
      if (lostOn(e)) lose("missing");
      else late();
    },
    onGiveUp: () => lose("unreachable"),
    intervalMs,
    maxFails,
    env,
  });
  poller.start();
  return {
    stop: () => end(() => onStop && onStop()),
    running: () => !over,
  };
}

/** The life of a view: `gone` once its cleanup has run; `onEnd(fn)` registers what to stop. `end` is the cleanup the router calls. */
export function lifetime() {
  let gone = false;
  /** @type {(() => void)[]} */
  const fns = [];
  /** Run one cleanup; one that throws is reported and does not keep the others from running. @param {() => void} fn */
  const run = (fn) => {
    try {
      fn();
    } catch (e) {
      console.error("a cleanup failed", e);
    }
  };
  return {
    get gone() {
      return gone;
    },
    /** @param {() => void} fn */
    onEnd: (fn) => void (gone ? run(fn) : fns.push(fn)),
    end() {
      if (gone) return;
      gone = true;
      fns.splice(0).forEach(run);
    },
  };
}

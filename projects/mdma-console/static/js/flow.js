// @ts-check
// The flow of requests, said once: which answer is the newest, which request is out, a value that is
// fetched again and again, a call that waits for quiet. Pure: timers come in as an `env` (poll.js's).
import { browserEnv } from "./poll.js";

/**
 * @typedef {import("./poll.js").Env} Env
 */

/**
 * Which requests are out or only just answered. `inFlight(key)`: waiting for the answer (what the UI
 * shows). `held(key)`: in flight or answered less than `settleMs` ago (what refuses a repeat; the
 * window is an invisible double-click filter). Both are pure reads. `begin` first drops the entries
 * whose window is over, so the map does not grow. `end` starts the window, whatever the outcome.
 * @param {{ now: () => number, settleMs: number }} clock
 */
export function requestGuard({ now, settleMs }) {
  /** @type {Map<string, number | null>} */
  const seen = new Map(); // request key -> null while waiting, else the time it was answered
  /** @param {number | null | undefined} answered */
  const over = (answered) => answered != null && now() - answered >= settleMs;
  return {
    /** @param {string} key */
    inFlight: (key) => seen.get(key) === null,
    /** @param {string} key */
    held: (key) => seen.has(key) && !over(seen.get(key)),
    /** @param {string} key */
    begin(key) {
      for (const [k, answered] of seen) if (over(answered)) seen.delete(k);
      seen.set(key, null);
    },
    /** @param {string} key */
    end: (key) => seen.set(key, now()),
    reset: () => seen.clear(),
  };
}

/**
 * Stale-reply guard. `const next = latest()`; each `const fresh = next()` starts a new round and
 * makes every earlier `fresh()` return false, so a slower earlier reply can be dropped.
 */
export function latest() {
  let n = 0;
  return () => {
    const mine = ++n;
    return () => mine === n;
  };
}

/**
 * One run at a time: `run(fn)` while another is out resolves undefined without calling `fn`, else it
 * resolves what `fn` does. `onChange(true)` fires on entry and `onChange(false)` on exit, also when
 * `fn` throws (the throw goes on to the caller). The single-key sibling of `requestGuard`: no request
 * keys and no settle window after the answer.
 * @param {(busy: boolean) => void} [onChange]
 */
export function exclusive(onChange = () => {}) {
  let busy = false;
  return {
    busy: () => busy,
    /**
     * @template T
     * @param {() => Promise<T> | T} fn
     * @returns {Promise<T | undefined>}
     */
    async run(fn) {
      if (busy) return undefined;
      busy = true;
      onChange(true);
      try {
        return await fn();
      } finally {
        busy = false;
        onChange(false);
      }
    },
  };
}

/**
 * One run at a time, the newest waiting: `run(fn)` while another is out does not call `fn` yet; it waits, and a
 * newer `run` replaces it (the replaced one resolves undefined, never called). When the current run settles the
 * waiting one is sent, so the last thing asked is always what ends up done (a held key's seeks). A throw goes to
 * its own caller and does not stop the one waiting. `busy()` says whether one is out.
 */
export function latestWins() {
  let busy = false;
  /** @type {{ fn: () => any, resolve: (v: any) => void } | null} */
  let waiting = null;
  /**
   * @template T
   * @param {() => Promise<T> | T} fn
   * @returns {Promise<T | undefined>}
   */
  async function run(fn) {
    if (busy) {
      waiting?.resolve(undefined);
      return new Promise((resolve) => (waiting = { fn, resolve }));
    }
    busy = true;
    try {
      return await fn();
    } finally {
      busy = false;
      const next = waiting;
      waiting = null;
      if (next) next.resolve(run(next.fn));
    }
  }
  return { busy: () => busy, run };
}

/**
 * The one lane of requests that must not overlap (the player's POSTs). `lane(run, { when, still })`:
 * - `when: "drop"` (default): refused while one is out or waiting, resolves false without calling `run` (a
 *   double click or a held key sends one).
 * - `when: "wait"`: takes the single waiting slot, replacing an older waiting one (which resolves true: the
 *   newer stands in for it). What was asked last is what is done, and a stop is never lost to a seek.
 * `still()` is asked when the turn comes, right before `run`: false means it no longer applies; `run` is not
 * called and the request resolves true.
 */
export function sequence() {
  const lane = latestWins();
  /**
   * @template T
   * @param {() => Promise<T> | T} run
   * @param {{ when?: "drop" | "wait", still?: () => boolean }} [how]
   * @returns {Promise<T | boolean>}
   */
  return (run, { when = "drop", still = () => true } = {}) => {
    if (when === "drop" && lane.busy()) return Promise.resolve(false);
    return lane.run(() => (still() ? run() : true)).then((answer) => answer ?? true);
  };
}

/**
 * @typedef {{ kind: "loading" | "ready" | "failed", value: any, error: unknown, busy: boolean, arg: any }} LoadState
 *   loading: nothing has answered yet; ready: the last answer is the value; failed: the last try failed
 *   (`error` is what it threw, for errors.js to tell) and `value` is still the last answer, or null.
 *   `arg` is what the last settled `reload(arg)` was given.
 */

/**
 * A value that is fetched, again and again: `get(arg, previous)` resolves it, given what `reload(arg)`
 * was called with and the value held now (null before the first answer). An answer that comes after a
 * newer reload began is dropped, and a failure keeps the last value. `retry()` runs the failed reload
 * again, with its `arg`, and does nothing when nothing failed. `onChange` is called after every change.
 * @param {(arg: any, previous: any) => Promise<any>} get
 * @param {() => void} [onChange]
 */
export function loader(get, onChange = () => {}) {
  const next = latest();
  /** @type {LoadState} */
  let now = { kind: "loading", value: null, error: null, busy: false, arg: null };

  /**
   * @param {any} [arg]
   * @returns {Promise<void>}
   */
  async function reload(arg) {
    const fresh = next();
    now = { ...now, busy: true };
    onChange();
    try {
      const value = await get(arg, now.value);
      if (!fresh()) return;
      now = { kind: "ready", value, error: null, busy: false, arg };
    } catch (e) {
      if (!fresh()) return;
      now = { kind: "failed", value: now.value, error: e, busy: false, arg };
    }
    onChange();
  }

  return {
    /** @returns {LoadState} */
    state: () => now,
    reload,
    retry: () => (now.kind === "failed" ? reload(now.arg) : Promise.resolve()),
  };
}

/**
 * `fn` once `ms` after the last call, with that call's arguments. `.cancel()` drops a call that is
 * waiting. Timers are `env`'s (the browser's by default).
 * @template {any[]} A
 * @param {(...args: A) => void} fn
 * @param {number} ms
 * @param {Env} [env]
 */
export function debounce(fn, ms, env = browserEnv()) {
  /** @type {unknown} */
  let timer = null;
  const cancel = () => {
    if (timer !== null) env.clearTimer(timer);
    timer = null;
  };
  /** @param {A} args */
  const call = (...args) => {
    cancel();
    timer = env.setTimer(() => {
      timer = null;
      fn(...args);
    }, ms);
  };
  call.cancel = cancel;
  return call;
}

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

/** What a "drop" request resolves when it is refused: it was not sent, and nothing stands in for it. */
export const DROPPED = "dropped";

/**
 * The one lane of requests that must not overlap (the player's POSTs). `lane(run, { when, still })`, `when` the
 * policy:
 * - "drop" (default): refused while one is out or waiting, resolves DROPPED without calling `run` (a double click).
 * - "control": waits its turn in the control slot (preview, back, pause, resume, mute); the newest replaces an
 *   older waiting control request.
 * - "seek": waits its turn in the seek slot; the newest replaces an older waiting seek (a held key).
 * A waiting request replaced in its own slot resolves true (the newer stands in for it) and is never called. The
 * slots never replace each other, and when the current one settles control goes first, then the seek. `still()` is
 * asked when the turn comes, right before `run`: false means it no longer applies; `run` is not called and the
 * request resolves true. A throw goes to its own caller and does not stop the ones waiting.
 */
export function sequence() {
  let busy = false;
  /** @type {Record<"control" | "seek", { run: () => any, still: () => boolean, resolve: (v: any) => void } | null>} */
  const slots = { control: null, seek: null };
  /** @param {{ run: () => any, still: () => boolean }} item */
  async function turn({ run, still }) {
    busy = true;
    try {
      return still() ? ((await run()) ?? true) : true;
    } finally {
      busy = false;
      const next = slots.control ?? slots.seek;
      if (next) {
        slots[slots.control ? "control" : "seek"] = null;
        next.resolve(turn(next));
      }
    }
  }
  /**
   * @template T
   * @param {() => Promise<T> | T} run
   * @param {{ when?: "drop" | "control" | "seek", still?: () => boolean }} [how]
   * @returns {Promise<T | boolean | typeof DROPPED>}
   */
  return (run, { when = "drop", still = () => true } = {}) => {
    const item = { run, still };
    if (!busy) return turn(item);
    if (when === "drop") return Promise.resolve(DROPPED);
    return new Promise((resolve) => {
      slots[when]?.resolve(true);
      slots[when] = { ...item, resolve };
    });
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

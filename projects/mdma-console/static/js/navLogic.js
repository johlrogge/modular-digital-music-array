// @ts-check
// The nav slot of console extensions, without a page (ADR-049 section 3.1): checking a plugin's
// `nav.<id>.status()` answer, the words for it, when to announce a change, the dot on the Home tab,
// where entries go, and the poll -> status -> model flow of one entry (the host is injected, so a fake
// one drives it in Deno), and the live region's announcer as an update. navUi.ts draws it. Tested in
// tests-js/navLogic.test.js.
import { byString, isObject } from "./host.js";
import { extHref } from "./extensionsLogic.js";

export const ACTIVITIES = ["idle", "ok", "busy", "waiting", "attention"];
/** Lines kept from a status, and lines drawn before "+N more". */
export const MAX_LINES = 8;
export const SHOWN_LINES = 4;
/** Longest text, detail, key and action label kept. */
export const MAX_TEXT = 60;
/** Longest summary kept (the ADR gives no limit; a sentence or two). */
export const MAX_SUMMARY = 300;
/** The poll interval of an entry whose manifest names none, and the clamp of a plugin's hint. */
export const DEFAULT_POLL_S = 10;
export const MIN_POLL_S = 2;
export const MAX_POLL_S = 60;
/** Failures in a row before the entry says "No answer" (it goes on asking, slowly). */
export const MAX_FAILS = 3;
/** A status() that has not answered in max(this, the interval) is a failure; an action() has this long. */
export const STATUS_MIN_TIMEOUT_MS = 10000;
export const ACTION_TIMEOUT_MS = 30000;
/** The live region sets its text this long after clearing it, so a screen reader notices a repeated text. */
export const ANNOUNCE_DELAY_MS = 50;
export const NO_ANSWER = "No answer";
export const NOT_RUNNING = "Not running";
/** What the Home tab's name gains while it shows the dot: it reads "Home, activity". */
export const HOME_DOT_TEXT = ", activity";
/** The menu entries a plugin may name in `after`; any other name places the entry before Settings. */
export const NAV_ANCHORS = ["home", "library", "queue", "playlists", "recordings", "bin"];
export const END_ANCHOR = "settings";

/**
 * @typedef {"idle" | "ok" | "busy" | "waiting" | "attention"} Activity
 * @typedef {{ id: string, icon: string, label: string }} LineAction
 * @typedef {{ key?: string, text: string, detail?: string, activity: Activity, progress?: number, action?: LineAction }} Line
 * @typedef {{ activity: Activity, progress?: number, lines: Line[], empty?: string, summary?: string, pollS?: number }} Status
 */

/** @param {unknown} v @param {number} max @returns {string | undefined} */
const textOf = (v, max) => (typeof v === "string" && v.trim() !== "" ? v.trim().slice(0, max) : undefined);

/** @param {unknown} v @returns {Activity} */
const activityOf = (v) => (ACTIVITIES.includes(/** @type {string} */ (v)) ? /** @type {Activity} */ (v) : "idle");

/** @param {unknown} v @returns {number | undefined} */
const fraction = (v) => (typeof v === "number" && Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : undefined);

/**
 * Check what a plugin's `nav.<id>.status()` resolved to and return the status the console draws: unknown
 * fields dropped, an unknown activity counted as idle, at most 8 lines (a line needs text), text cut to
 * 60 characters, keys unique (a later line repeating a key loses its action), an action kept only with
 * a key, a valid id and a label, and none at all when the nav part has no action function. Junk is an
 * idle status with no lines.
 * @param {unknown} raw
 * @param {{ hasAction?: boolean }} [opts]
 * @returns {Status}
 */
export function navStatusOf(raw, { hasAction = true } = {}) {
  const r = isObject(raw) ? raw : {};
  /** @type {Set<string>} */
  const seen = new Set();
  /** @type {Line[]} */
  const lines = [];
  for (const l of Array.isArray(r.lines) ? r.lines : []) {
    if (lines.length >= MAX_LINES) break;
    if (!isObject(l)) continue;
    const text = textOf(l.text, MAX_TEXT);
    if (text === undefined) continue;
    /** @type {Line} */
    const line = { text, activity: activityOf(l.activity) };
    const key = typeof l.key === "string" && l.key !== "" && l.key.length <= MAX_TEXT ? l.key : undefined;
    const repeated = key !== undefined && seen.has(key);
    if (key !== undefined) {
      line.key = key;
      seen.add(key);
    }
    const detail = textOf(l.detail, MAX_TEXT);
    if (detail !== undefined) line.detail = detail;
    const progress = fraction(l.progress);
    if (progress !== undefined) line.progress = progress;
    const a = l.action;
    if (hasAction && key !== undefined && !repeated && isObject(a) && typeof a.id === "string" && /^[a-z0-9-]+$/.test(a.id)) {
      const label = textOf(a.label, MAX_TEXT);
      if (label !== undefined) line.action = { id: a.id, icon: typeof a.icon === "string" ? a.icon : "", label };
    }
    lines.push(line);
  }
  /** @type {Status} */
  const status = { activity: activityOf(r.activity), lines };
  const progress = fraction(r.progress);
  if (progress !== undefined) status.progress = progress;
  const empty = textOf(r.empty, MAX_TEXT);
  if (empty !== undefined) status.empty = empty;
  const summary = textOf(r.summary, MAX_SUMMARY);
  if (summary !== undefined) status.summary = summary;
  if (typeof r.poll_s === "number" && Number.isFinite(r.poll_s)) status.pollS = Math.min(MAX_POLL_S, Math.max(MIN_POLL_S, r.poll_s));
  return status;
}

/** The words that stand for a state where colour is not seen. */
const STATE_WORDS = /** @type {Record<Activity, string>} */ ({ idle: "", ok: "connected", busy: "working", waiting: "waiting for you", attention: "needs attention" });

/**
 * The accessible description of an entry: the plugin's `summary`, else "<title>: <state> <text>, <detail>; ..."
 * (the `empty` line when there are no lines).
 * @param {string} title
 * @param {Status} status
 */
export function describeStatus(title, status) {
  if (status.summary) return status.summary;
  const parts = status.lines.map((l) => [STATE_WORDS[l.activity], l.text].filter(Boolean).join(" ") + (l.detail ? ", " + l.detail : ""));
  const body = parts.length ? parts.join("; ") : status.empty || "";
  return body ? title + ": " + body : title;
}

/**
 * What the live region says when an entry's overall activity goes from `prev` (undefined: not known yet,
 * counted as idle) to `next`; null when it stays silent.
 * @param {string} title
 * @param {Activity | undefined} prev
 * @param {Activity} next
 * @returns {string | null}
 */
export function announcement(title, prev, next) {
  const was = prev || "idle";
  if (was === next) return null;
  if (next === "busy") return title + ": busy";
  if (next === "attention") return title + ": needs attention";
  if (next === "waiting") return title + ": waiting for you";
  if (was === "busy" && (next === "ok" || next === "idle")) return title + ": done";
  return null;
}

/**
 * Whether the Home tab shows its dot: any entry is busy, waiting for the person or needs attention (not for ok).
 * @param {Activity[]} activities
 */
export const homeDot = (activities) => activities.some((a) => a === "busy" || a === "waiting" || a === "attention");

/**
 * @typedef {{ pkg: string, id: string, title: string, icon: string, after: string, pollS: number, state: "live" | "not_running", part: { status?: () => Promise<unknown>, action?: (actionId: string, lineKey: string, host?: any) => Promise<unknown> } | null, host: any, ext: any, href: string }} NavInfo
 */

/** An entry's key, "pkg/id": the one way to name it. @param {{ pkg: string, id: string }} i */
export const keyOf = (i) => i.pkg + "/" + i.id;

/**
 * The nav contributions of the live and not running extensions, by package then id.
 * @param {any[]} exts the registry's entries
 * @returns {NavInfo[]}
 */
export function navEntries(exts) {
  return [...exts]
    .sort(byString((e) => e.pkg))
    .filter((e) => e.state === "live" || e.state === "not_running")
    .flatMap((e) =>
      e.contributes
        .filter((/** @type {any} */ c) => c.slot === "nav")
        .sort(byString((/** @type {any} */ c) => c.id))
        .map((/** @type {any} */ c) => ({
          pkg: e.pkg,
          id: c.id,
          title: c.title,
          icon: c.icon,
          after: c.after,
          pollS: typeof c.poll_s === "number" ? c.poll_s : DEFAULT_POLL_S,
          state: e.state,
          part: e.state === "live" && e.parts && isObject(e.parts.nav) && isObject(e.parts.nav[c.id]) ? e.parts.nav[c.id] : null,
          host: e.host,
          ext: e,
          href: extHref(e.pkg, c.id),
        })),
    );
}

/**
 * Which menu anchor an entry goes after: its own when the menu has one of that name, else the end
 * (just before Settings).
 * @param {string} after
 */
export const anchorOf = (after) => (NAV_ANCHORS.includes(after) ? after : END_ANCHOR);

/**
 * The entries of one anchor, in order (the input is already by package, then id).
 * @template {{ after: string }} T
 * @param {T[]} infos
 * @param {string} anchor
 */
export const entriesAfter = (infos, anchor) => infos.filter((i) => anchorOf(i.after) === anchor);

/**
 * Ask the nav entries of extension `pkg` to look now (`host.refreshNav`). `items` are the drawn entries
 * (key to `{ info, entry }`, entry null when not running).
 * @param {Map<string, { info: { pkg: string }, entry: { refresh: () => void } | null }>} items
 * @param {string} pkg
 */
export function refreshNavOf(items, pkg) {
  for (const { info, entry } of items.values()) if (info.pkg === pkg && entry) entry.refresh();
}

/** @typedef {{ status: Status | null, busy: string[] }} NavModel */

/**
 * What the drawing needs for one entry, as plain data (so it can be compared and tested).
 * @param {{ pkg: string, id: string, title: string, icon: string, href: string }} info
 * @param {NavModel | null} model null: no answer yet
 * @param {{ notRunning?: boolean, current?: boolean }} [opts]
 */
export function entryView(info, model, { notRunning = false, current = false } = {}) {
  const base = { id: keyOf(info), href: info.href, title: info.title, icon: info.icon, current };
  if (notRunning) {
    return { ...base, activity: /** @type {Activity} */ ("idle"), progress: undefined, notRunning: true, lines: [{ text: NOT_RUNNING, detail: "", activity: /** @type {Activity} */ ("idle"), progress: undefined, action: null, key: "", fid: "", busy: false }], more: 0, empty: "", description: info.title + ": " + NOT_RUNNING };
  }
  const status = model && model.status ? model.status : { activity: /** @type {Activity} */ ("idle"), lines: [] };
  const busy = new Set(model ? model.busy : []);
  const lines = status.lines.slice(0, SHOWN_LINES).map((l) => ({
    text: l.text,
    detail: l.detail || "",
    activity: l.activity,
    progress: l.progress,
    key: l.key || "",
    fid: lineFid(base.id, l.key || ""),
    action: l.action || null,
    busy: !!l.key && busy.has(l.key),
  }));
  return {
    ...base,
    activity: status.activity,
    progress: status.progress,
    notRunning: false,
    lines,
    more: Math.max(0, status.lines.length - SHOWN_LINES),
    empty: status.lines.length === 0 ? status.empty || "" : "",
    description: describeStatus(info.title, /** @type {Status} */ (status)),
  };
}

/** The wording of a failed line action: the label with a lower case start ("Eject NO NAME" -> "eject NO NAME"). @param {string} label */
export const whatOf = (label) => label.charAt(0).toLowerCase() + label.slice(1);

/** The id of a line's focusable action button (the drawing keeps the focus on it across a redraw). @param {string} entryId @param {string} key */
export const lineFid = (entryId, key) => entryId + ":act:" + key;

/** What a step that ran out of time rejects with; its message is what the failure toast says. */
class TimedOut extends Error {
  constructor() {
    super("it took too long");
  }
}

/**
 * Resolve what `step()` gives, or reject with TimedOut after `ms`. The timer is cleared once the step settles.
 * @param {{ setTimer: (fn: () => void, ms: number) => unknown, clearTimer: (t: unknown) => void }} t
 * @param {number} ms
 * @param {() => unknown} step
 */
function within({ setTimer, clearTimer }, ms, step) {
  return new Promise((resolve, reject) => {
    const timer = setTimer(() => reject(new TimedOut()), ms);
    Promise.resolve()
      .then(step)
      .then(
        (value) => {
          clearTimer(timer);
          resolve(value);
        },
        (e) => {
          clearTimer(timer);
          reject(e);
        },
      );
  });
}

/**
 * @typedef {{ text: string, seq: number }} Announcer the live region's text, and how many texts it was given
 * @typedef {{ type: "say", text: string } | { type: "shown", seq: number, text: string }} AnnouncerAction
 * @typedef {{ type: "wait", seq: number, text: string, ms: number }} AnnouncerEffect
 */

/** The live region before it was given anything. @type {Announcer} */
export const SILENT = { text: "", seq: 0 };

/**
 * The live region's speaker, as an update: `say` clears the text and waits a short delay (so the same words
 * twice in a row are announced twice); `shown` comes back after the wait and sets the text, unless a newer
 * text was said meanwhile, which replaces the one still waiting.
 * @param {Announcer} state
 * @param {AnnouncerAction} action
 * @returns {{ state: Announcer, effects: AnnouncerEffect[] }}
 */
export function announcer(state, action) {
  if (action.type === "say") {
    const seq = state.seq + 1;
    return { state: { text: "", seq }, effects: [{ type: "wait", seq, text: action.text, ms: ANNOUNCE_DELAY_MS }] };
  }
  return { state: action.seq === state.seq ? { ...state, text: action.text } : state, effects: [] };
}

/**
 * What to do to go from the entries kept so far (`prev`: key "pkg/id" to `{ info }`) to the entries the
 * registry has now: `keep` (same extension, state and part), `create` (new, or changed: the old one is in
 * `dispose` too, which is to be done first) and `dispose` (keys no longer wanted or replaced).
 * @param {Map<string, { info: NavInfo }>} prev
 * @param {NavInfo[]} infos
 */
export function reconcile(prev, infos) {
  /** @type {NavInfo[]} */
  const keep = [];
  /** @type {NavInfo[]} */
  const create = [];
  /** @type {string[]} */
  const dispose = [];
  const wanted = new Set();
  for (const info of infos) {
    const key = keyOf(info);
    wanted.add(key);
    const had = prev.get(key);
    if (had && had.info.ext === info.ext && had.info.state === info.state && had.info.part === info.part) keep.push(info);
    else {
      create.push(info);
      if (had) dispose.push(key);
    }
  }
  for (const key of prev.keys()) if (!wanted.has(key)) dispose.push(key);
  return { keep, create, dispose };
}

/**
 * One nav entry's life: polls the plugin's `status()` through the host's poller (so it stops with the
 * extension), keeps the normalised status, counts failures, runs line actions. `onChange(model,
 * announcement)` is told after each change; announcement is the live-region text or null.
 * It never gives up: after MAX_FAILS failures in a row it shows the last lines muted with "No answer"
 * and asks at the slowest rate until an answer comes. A status() has max(10 s, the interval) to answer,
 * an action() 30 s; the time limits are failures.
 * @param {{ info: NavInfo, host: any, onChange: (model: NavModel, said: string | null) => void, setTimer?: (fn: () => void, ms: number) => unknown, clearTimer?: (t: unknown) => void }} p
 */
export function createNavEntry({ info, host, onChange, setTimer = (fn, ms) => setTimeout(fn, ms), clearTimer = (t) => clearTimeout(/** @type {any} */ (t)) }) {
  const limits = { setTimer, clearTimer };
  const part = /** @type {NonNullable<NavInfo["part"]>} */ (info.part || {});
  const hasAction = typeof part.action === "function";
  /** What is shown. @type {Status | null} */
  let status = null;
  /** The last status the plugin gave. @type {Status | null} */
  let good = null;
  /** @type {Set<string>} */
  const busy = new Set();
  let intervalS = info.pollS;
  let fails = 0;
  /** @type {{ start: () => void, poke: (o?: any) => void, stop: () => void } | null} */
  let poller = null;
  let running = false;

  const model = () => ({ status, busy: [...busy] });

  /** The first status is not news, unless it needs attention. @param {Status} next */
  const set = (next) => {
    const said = status === null && next.activity !== "attention" ? null : announcement(info.title, status ? status.activity : undefined, next.activity);
    status = next;
    onChange(model(), said);
  };

  /** The last lines, muted and without actions, then "No answer". @returns {Status} */
  const noAnswer = () => ({
    activity: "attention",
    lines: [
      ...(good ? good.lines.slice(0, MAX_LINES - 1).map((l) => (l.detail ? { text: l.text, detail: l.detail, activity: /** @type {Activity} */ ("idle") } : { text: l.text, activity: /** @type {Activity} */ ("idle") })) : []),
      { text: NO_ANSWER, activity: "attention" },
    ],
  });

  /** Ask at another interval: the poller is replaced (its next ask comes one new interval later). @param {number} seconds */
  function retune(seconds) {
    if (!running || seconds === intervalS) return;
    intervalS = seconds;
    if (poller) poller.stop();
    make();
    /** @type {{ start: () => void }} */ (poller).start();
  }

  function make() {
    poller = host.createPoller({
      fetch: () => within(limits, Math.max(STATUS_MIN_TIMEOUT_MS, intervalS * 1000), () => (typeof part.status === "function" ? part.status() : null)),
      intervalMs: intervalS * 1000,
      pauseWhenHidden: true,
      onResult: (/** @type {unknown} */ raw) => {
        if (!running) return;
        fails = 0;
        const next = navStatusOf(raw, { hasAction });
        good = next;
        set(next);
        retune(next.pollS ?? info.pollS);
      },
      onError: (/** @type {unknown} */ e) => {
        if (!running) return;
        fails++;
        if (fails !== MAX_FAILS) return;
        console.error("nav status of " + keyOf(info) + " does not answer", e);
        set(noAnswer());
        retune(MAX_POLL_S);
      },
    });
  }

  return {
    model,
    /** Begin polling: one status at once, then at the interval. */
    start() {
      if (running) return;
      running = true;
      fails = 0;
      make();
      const p = /** @type {{ start: () => void, poke: () => void }} */ (poller);
      p.start();
      p.poke();
    },
    /** Ask for the status now (a poke of the poller, which coalesces); nothing once stopped. */
    refresh() {
      if (running && poller) poller.poke();
    },
    /** Stop polling (the last status stays). */
    stop() {
      running = false;
      if (poller) poller.stop();
      poller = null;
    },
    /**
     * Run a line's action; the line's button is busy until it settles, then the status is asked again at once.
     * @param {string} actionId
     * @param {string} lineKey
     * @param {string} label the action's label, for the failure toast
     */
    async act(actionId, lineKey, label) {
      if (!hasAction || busy.has(lineKey)) return;
      busy.add(lineKey);
      onChange(model(), null);
      try {
        await within(limits, ACTION_TIMEOUT_MS, () => /** @type {NonNullable<typeof part.action>} */ (part.action)(actionId, lineKey, host));
      } catch (e) {
        host.toast(host.failure(whatOf(label), e));
      } finally {
        busy.delete(lineKey);
        onChange(model(), null);
        if (running && poller) poller.poke();
      }
    },
  };
}

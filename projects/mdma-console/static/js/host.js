// @ts-check
// The host a console extension gets (ADR-049 section 6): a frozen, versioned object made from the
// console's own functions, so a plugin never imports a console file and a test can pass a fake.
// Pure: fetch and every console function come in as arguments, so nothing here touches the page; `h`,
// host v1's DOM builder, makes elements only when a plugin calls it.
import { failure, parseBody, UNREADABLE } from "./errors.js";
import { shown } from "./logic.js";

/** The host API version this console speaks. A manifest's `host_api` must equal it. */
export const HOST_API = 1;

/** Where a source request goes. */
export const SOURCE_REQUEST_PATH = "/api/source-request";

/**
 * A source request that was not carried out, as `host.request` rejects with it (ADR-049 section 7.2).
 * `status` is the HTTP status, 0 when the console could not be reached (then `kind` is "unreachable");
 * `kind` is the refusal kind (`invalid`, `not_found`, `conflict`, `busy`, `unavailable`, `forbidden`,
 * `too_large`, `no_space`, `unauthenticated`, `rate_limited`, `failed`, or `unknown` for one this
 * console does not know); `detail` is the body's detail object; `retryAfter` is seconds, or null.
 */
export class HostRequestError extends Error {
  /** @param {{ status: number, kind: string, message?: string, detail?: Record<string, any>, retryAfter?: number | null }} p */
  constructor({ status, kind, message, detail = {}, retryAfter = null }) {
    super(message || "HTTP " + status);
    this.name = "HostRequestError";
    this.status = status;
    this.kind = kind;
    this.detail = detail;
    this.retryAfter = retryAfter;
    /** Whether `message` is a sentence the node said (else it is only "HTTP <status>"). */
    this.told = !!message;
  }
}

/** The error of a console that did not answer. */
export const unreachable = () => new HostRequestError({ status: 0, kind: "unreachable", message: "The node did not answer." });

/**
 * Whether `v` is a plain JSON object (not null, not an array).
 * @param {unknown} v
 * @returns {v is Record<string, any>}
 */
export const isObject = (v) => typeof v === "object" && v !== null && !Array.isArray(v);

/**
 * A comparator for `sort` that orders by a string key.
 * @template T
 * @param {(x: T) => string} key
 * @returns {(a: T, b: T) => number}
 */
export const byString = (key) => (a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0);

/** The refusal kinds a body may carry (source_protocol::RefusalKind); anything else is "unknown". */
export const REFUSAL_KINDS = ["invalid", "not_found", "conflict", "busy", "unavailable", "forbidden", "too_large", "no_space", "unauthenticated", "rate_limited", "failed"];

/**
 * The error for a non-2xx answer: `body` is its parsed JSON (anything, when it was not JSON) and
 * `retryHeader` its Retry-After header. The body is `{ error, kind, detail, retry_after_secs? }`;
 * what it lacks is `kind` "unknown" (so is a kind this console does not know), `detail` `{}` and no
 * retry. Seconds in the body win over the header; a negative number is no seconds.
 * @param {number} status
 * @param {unknown} body
 * @param {string | null} [retryHeader]
 */
export function requestErrorFrom(status, body, retryHeader = null) {
  const b = isObject(body) ? body : {};
  const header = retryHeader !== null && /^\d+$/.test(retryHeader.trim()) ? Number(retryHeader.trim()) : null;
  const seconds = typeof b.retry_after_secs === "number" && Number.isFinite(b.retry_after_secs) && b.retry_after_secs >= 0 ? b.retry_after_secs : null;
  return new HostRequestError({
    status,
    kind: REFUSAL_KINDS.includes(b.kind) ? b.kind : "unknown",
    message: typeof b.error === "string" && b.error ? b.error : undefined,
    detail: isObject(b.detail) ? b.detail : {},
    retryAfter: seconds ?? header,
  });
}

/** @typedef {{ ok: boolean, status: number, text: () => Promise<string>, headers?: { get: (name: string) => string | null } }} Answer */
/** @typedef {(path: string, init: { method: string, headers: Record<string, string>, body: string }) => Promise<Answer>} Fetch */

/**
 * `host.request`: POST the source request (a `SourceRequest` as JSON) to the console's forwarder.
 * Resolves with the success JSON; rejects with a `HostRequestError`.
 * @param {Fetch} fetchFn
 */
export function createRequest(fetchFn) {
  /**
   * @param {unknown} sourceRequest
   * @param {{ waitMs?: number }} [opts] how long the console may wait for the source (the forwarder caps it)
   * @returns {Promise<any>}
   */
  return async function request(sourceRequest, { waitMs } = {}) {
    /** @type {{ request: unknown, wait_ms?: number }} */
    const body = { request: sourceRequest };
    if (Number.isInteger(waitMs) && /** @type {number} */ (waitMs) > 0) body.wait_ms = waitMs;
    /** @type {Answer} */
    let res;
    try {
      res = await fetchFn(SOURCE_REQUEST_PATH, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    } catch (e) {
      throw unreachable();
    }
    /** @type {string} */
    let text;
    try {
      text = await res.text();
    } catch (e) {
      throw unreachable();
    }
    const parsed = parseBody(text, res.ok);
    if (!res.ok) throw requestErrorFrom(res.status, parsed, res.headers ? res.headers.get("Retry-After") : null);
    if (parsed === undefined) throw new HostRequestError({ status: res.status, kind: "unknown", message: UNREADABLE });
    return parsed;
  };
}

/**
 * `host.failure`: "Couldn't <what>: <why>". A `HostRequestError` the node answered says what the
 * node said (the source's own sentence); anything else gets errors.js's wording.
 * @param {string} what
 * @param {any} e
 */
export function hostFailure(what, e) {
  if (e instanceof HostRequestError) return e.told ? "Couldn't " + what + ": " + e.message : failure(what, { status: e.status });
  return failure(what, e);
}

/**
 * Make an element: host v1's DOM builder, the one the plugins get as `host.h` (#262 S5.10: the console's
 * pages are utsikt views and build none). attrs: `text`, on<event> handlers, else attributes; null,
 * undefined and false are skipped. kids: nodes or text; only null, undefined and false are skipped,
 * everything else (numbers, zero, empty strings) is rendered through String(). `doc` is the page's
 * document unless a test gives its own.
 * @param {string} tag
 * @param {Record<string, any> | null} [attrs]
 * @param {any[] | null} [kids]
 * @param {Document} [doc]
 */
export function h(tag, attrs, kids, doc = document) {
  const e = doc.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === "text") e.textContent = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else e.setAttribute(k, v);
  }
  for (const c of shown(kids)) e.appendChild(typeof c === "object" ? /** @type {Node} */ (c) : doc.createTextNode(String(c)));
  return e;
}

/**
 * @typedef {object} HostCore the console's own functions a host is made of (host.js's h, dom.js, core.js, poll.js, format.js)
 * @property {(...a: any[]) => any} h
 * @property {(...a: any[]) => any} fill
 * @property {(...a: any[]) => any} icon
 * @property {(msg: string) => unknown} toast
 * @property {(title: string, text: string, ok: string, fn: () => unknown, opts?: { onCancel?: () => unknown, destructive?: boolean }) => unknown} confirmDlg
 * @property {() => { gone: boolean, onEnd: (fn: () => void) => unknown, end: () => void }} lifetime
 * @property {(opts: any) => { start: () => void, poke: (o?: any) => void, stop: () => void }} createPoller
 * @property {(opts: any) => { stop: () => void, running: () => boolean }} followJob
 * @property {(n: number) => string} formatBytes
 * @property {(s: number) => string} formatDuration
 * @property {(hash: string) => unknown} navigate
 * @property {(pkg: string) => unknown} refreshNav ask the nav entries of extension `pkg` to poll now (navUi.ts)
 */

/**
 * The frozen v1 host for the extension `pkg`. `life` is the extension's own lifetime: whatever it
 * makes through the host (pollers, jobs, lifetimes) is stopped when the extension is dropped.
 * Items the plugin makes are kept only while they are live: stopping, ending or finishing one
 * forgets it, so a page that is visited again and again leaves nothing behind.
 * @param {{ pkg: string, core: HostCore, fetch: Fetch, life: { onEnd: (fn: () => void) => unknown, gone?: boolean } }} p
 */
export function createHost({ pkg, core, fetch, life }) {
  /** What is still running: each item's stop. @type {Set<() => void>} */
  const live = new Set();
  let over = false;
  life.onEnd(() => {
    over = true;
    for (const stop of [...live]) stop();
    live.clear();
  });
  /**
   * Keep an item's stop until it is called by the plugin; returns the stop that also forgets it.
   * @param {() => void} stopIt
   * @returns {() => void}
   */
  const keep = (stopIt) => {
    /** @type {() => void} */
    const stop = () => {
      live.delete(stop);
      stopIt();
    };
    live.add(stop);
    if (life.gone) stop(); // the extension is already over: nothing may start now
    return stop;
  };
  return Object.freeze({
    api: HOST_API,
    pkg,
    request: createRequest(fetch),
    /**
     * `h` (above, as core.h), without `html`: a plugin's text goes in as text, never as markup.
     * @param {string} tag
     * @param {Record<string, any> | null} [attrs]
     * @param {any} [kids]
     */
    h: (tag, attrs, kids) => {
      if (!attrs) return core.h(tag, attrs, kids);
      const { html: _dropped, ...safe } = attrs;
      return core.h(tag, safe, kids);
    },
    fill: core.fill,
    icon: core.icon,
    /** @param {string} text */
    toast: (text) => core.toast(String(text)),
    /** @param {{ title: string, body: string, confirmLabel: string, destructive?: boolean }} o @returns {Promise<boolean>} */
    confirm: ({ title, body, confirmLabel, destructive = false }) =>
      new Promise((resolve) => core.confirmDlg(title, body, confirmLabel, () => resolve(true), { onCancel: () => resolve(false), destructive })),
    failure: hostFailure,
    lifetime: () => {
      const l = core.lifetime();
      const end = keep(() => l.end());
      return {
        get gone() {
          return l.gone;
        },
        /** @param {() => void} fn */
        onEnd: (fn) => l.onEnd(fn),
        end,
      };
    },
    /** @param {any} opts */
    createPoller: (opts) => {
      const p = core.createPoller(opts);
      const stop = keep(() => p.stop());
      return { start: () => p.start(), poke: (/** @type {any} */ o) => p.poke(o), stop };
    },
    /** @param {any} opts */
    followJob: (opts) => {
      let stop = () => {};
      /** @param {string} name */
      const ending = (name) => (/** @type {any[]} */ ...a) => {
        live.delete(stop); // the job is over: nothing is left to stop
        return opts[name] && opts[name](...a);
      };
      const j = core.followJob({ ...opts, onDone: ending("onDone"), onFailed: ending("onFailed"), onLost: ending("onLost"), onStop: ending("onStop") });
      stop = keep(() => j.stop());
      return { stop, running: () => j.running() };
    },
    formatBytes: core.formatBytes,
    formatDuration: core.formatDuration,
    navigate: core.navigate,
    /** Poll this extension's nav entries now (coalesced by their pollers); nothing once the extension is over. */
    refreshNav: () => {
      if (!over) core.refreshNav(pkg);
    },
  });
}

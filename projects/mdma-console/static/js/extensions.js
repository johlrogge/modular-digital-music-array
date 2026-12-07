// @ts-check
// The extension loader (ADR-049 section 6): fetches the list of extensions, loads each one's module and
// keeps the registry of what they contribute. Loading a module and calling its init() are each guarded
// on their own, and given a time limit, so a broken or hung plugin is marked broken and never breaks
// app.js or another plugin.
//
// This file holds the console's ONE dynamic load, in browserImporter. The asset test in assets.rs pins
// that it is the only one, that the keyword occurs once more than the static lines at the top, and
// that its argument is built from EXT_PREFIX; every other module (and every plugin) goes through the
// strict static scan. Keep that keyword out of comments and names here.
//
// Pure: the list, the importer, the host and the timers are injected, so the policy runs in Deno
// without a page. Loading this module does nothing.
import { lifetime } from "./poll.js";
import { byString, isObject } from "./host.js";

/** Where extension modules are served: `/ext/<pkg>/<tag>/<file>`. */
const EXT_PREFIX = "/ext/";

/**
 * The address of an extension's module. Each part is checked, so a list the console got wrong can
 * only ever name a file under `/ext/`.
 * @param {string} pkg
 * @param {string} tag
 * @param {string} module
 */
export function extUrl(pkg, tag, module) {
  if (!/^mdma-[a-z0-9-]+$/.test(pkg) || !/^[A-Za-z0-9]+$/.test(tag) || !/^[A-Za-z0-9_-]+\.js$/.test(module)) {
    throw new Error("not an extension module: " + pkg + " " + tag + " " + module);
  }
  return EXT_PREFIX + pkg + "/" + tag + "/" + module;
}

/**
 * The real importer: loads the module the browser's way.
 * @param {string} pkg
 * @param {string} tag
 * @param {string} module
 * @returns {Promise<any>}
 */
export function browserImporter(pkg, tag, module) {
  const url = extUrl(pkg, tag, module);
  return import(url);
}

/**
 * @typedef {{ end: () => void, gone: boolean, onEnd: (fn: () => void) => unknown }} Life
 * @typedef {{ pages: Record<string, any>, nav: Record<string, any>, panels: Record<string, any> }} Parts
 * @typedef {{ pkg: string, tag: string, module: string, state: "live" | "not_running" | "broken", contributes: any[], missing: string[], problem: string | null, failed: boolean, parts: Parts, host: any, life: Life }} Entry one extension in the registry; `failed`: it is broken here (its code did not load), whatever the list says
 * @typedef {{ fetchList: () => Promise<any>, importer: (pkg: string, tag: string, module: string) => Promise<any>, makeHost: (pkg: string, life: Life) => any, now?: () => number, setTimer?: (fn: () => void, ms: number) => unknown, clearTimer?: (t: unknown) => void, loadTimeoutMs?: number }} Deps
 */

const STATES = ["live", "not_running", "broken"];

/** How long a module may take to load, and its init() to finish, before the extension is broken. */
export const LOAD_TIMEOUT_MS = 10000;

/** What a load that ran out of time rejects with. */
class TimedOut extends Error {}

const TIMED_OUT = "its code did not finish loading";

/** @param {unknown} e */
const said = (e) => (e instanceof Error ? e.message : String(e));

/** @returns {Parts} */
const noParts = () => ({ pages: {}, nav: {}, panels: {} });

/**
 * What `init` returned, as the three maps; anything that is not an object is left out.
 * @param {unknown} given
 * @returns {Parts}
 */
function partsOf(given) {
  const g = isObject(given) ? given : {};
  return { pages: isObject(g.pages) ? g.pages : {}, nav: isObject(g.nav) ? g.nav : {}, panels: isObject(g.panels) ? g.panels : {} };
}

/**
 * The extension registry. `fetchList()` resolves GET /api/extensions; `importer(pkg, tag, module)`
 * resolves the module; `makeHost(pkg, life)` builds the host `init` gets (`life` is the extension's own
 * lifetime: ended when the extension is dropped).
 * @param {Deps} deps
 */
export function createExtensions({ fetchList, importer, makeHost, now = () => Date.now(), setTimer = (fn, ms) => setTimeout(fn, ms), clearTimer = (t) => clearTimeout(/** @type {number} */ (t)), loadTimeoutMs = LOAD_TIMEOUT_MS }) {
  /** @type {Map<string, Entry>} */
  const entries = new Map();
  /** @type {Set<() => void>} */
  const listeners = new Set();
  /** @type {Promise<void> | null} */
  let inflight = null;
  let lastStart = -Infinity;
  /** @type {() => void} */
  let settle = () => {};
  const ready = new Promise((resolve) => (settle = () => resolve(undefined)));

  const changed = () => {
    for (const fn of [...listeners]) {
      try {
        fn();
      } catch (e) {
        console.error("extension listener failed", e);
      }
    }
  };

  /** @param {Entry} entry */
  function drop(entry) {
    entries.delete(entry.pkg);
    try {
      entry.life.end();
    } catch (e) {
      console.error("stopping extension " + entry.pkg + " failed", e);
    }
  }

  /**
   * @param {Entry} entry
   * @param {string} why
   */
  function breakEntry(entry, why) {
    entry.state = "broken";
    entry.failed = true;
    entry.problem = why;
    entry.parts = noParts();
  }

  /**
   * Resolve what `step()` gives, or reject with TimedOut when `loadTimeoutMs` pass first. A step that
   * throws at once rejects too. The timer is cleared as soon as the step settles.
   * @param {() => unknown} step
   */
  function within(step) {
    return new Promise((resolve, reject) => {
      const timer = setTimer(() => reject(new TimedOut()), loadTimeoutMs);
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

  /** Load the module and call its init, each guarded on its own and on the clock. @param {Entry} entry */
  async function load(entry) {
    if (entry.state === "broken") return;
    /** @type {any} */
    let mod;
    try {
      mod = await within(() => importer(entry.pkg, entry.tag, entry.module));
    } catch (e) {
      return breakEntry(entry, e instanceof TimedOut ? TIMED_OUT : "its code could not be loaded: " + said(e));
    }
    if (!mod || typeof mod.init !== "function") return breakEntry(entry, "its module has no init()");
    /** @type {unknown} */
    let given;
    try {
      given = await within(() => {
        entry.host = makeHost(entry.pkg, entry.life); // kept: the nav slot polls and runs actions through it
        return mod.init(entry.host);
      });
    } catch (e) {
      return breakEntry(entry, e instanceof TimedOut ? TIMED_OUT : "init() failed: " + said(e));
    }
    if (entries.get(entry.pkg) === entry && !entry.failed) entry.parts = partsOf(given);
  }

  /**
   * The same extension (same tag) as before: take over what the list says may change (its state).
   * True when something did.
   * @param {Entry} had
   * @param {any} info
   */
  function adopt(had, info) {
    if (had.failed) return false; // broken here: the list cannot mend it
    const same = had.state === info.state && had.problem === info.problem && JSON.stringify(had.missing) === JSON.stringify(info.missing);
    had.state = info.state;
    had.problem = info.problem;
    had.missing = info.missing;
    return !same;
  }

  /**
   * @param {unknown} raw
   * @returns {{ pkg: string, tag: string, module: string, state: Entry["state"], contributes: any[], missing: string[], problem: string | null } | null}
   */
  function infoOf(raw) {
    if (!isObject(raw) || typeof raw.pkg !== "string" || !STATES.includes(raw.state)) return null;
    return {
      pkg: raw.pkg,
      tag: typeof raw.tag === "string" ? raw.tag : "",
      module: typeof raw.module === "string" ? raw.module : "",
      state: raw.state,
      contributes: Array.isArray(raw.contributes) ? raw.contributes.filter(isObject) : [],
      missing: Array.isArray(raw.missing) ? raw.missing.map(String) : [],
      problem: typeof raw.problem === "string" ? raw.problem : null,
    };
  }

  async function run() {
    /** @type {unknown} */
    let list;
    try {
      list = await fetchList();
    } catch (e) {
      return settle(); // no answer: what is loaded stays, and this was no refresh to wait 30 s after
    }
    lastStart = now();
    if (!Array.isArray(list)) return settle();
    const infos = /** @type {NonNullable<ReturnType<typeof infoOf>>[]} */ (list.map(infoOf).filter(Boolean));
    const listed = new Set(infos.map((i) => i.pkg));
    let touched = false;
    for (const entry of [...entries.values()]) {
      if (!listed.has(entry.pkg)) {
        drop(entry);
        touched = true;
      }
    }
    /** @type {Promise<void>[]} */
    const loads = [];
    for (const info of infos) {
      const had = entries.get(info.pkg);
      const unchanged = had && had.tag === info.tag && (had.failed || (had.state === "broken") === (info.state === "broken"));
      if (had && unchanged) {
        touched = adopt(had, info) || touched;
        continue;
      }
      if (had) drop(had);
      /** @type {Entry} */
      const entry = { ...info, failed: false, parts: noParts(), host: null, life: lifetime() };
      entries.set(entry.pkg, entry);
      loads.push(load(entry));
      touched = true;
    }
    await Promise.all(loads);
    settle();
    if (touched) changed();
  }

  /** A refresh was asked for while one was running: it gets one more run once that is over. */
  let dirty = false;

  async function runAll() {
    do {
      dirty = false;
      await run();
    } while (dirty);
  }

  /**
   * Read the list again: new extensions are loaded, ones no longer listed are dropped (their lifetime
   * ends). A call made while one runs resolves with it and gets one more run after it, so the list it
   * asked about is the list that was read (the running one may have asked before it changed).
   */
  function refresh() {
    if (inflight) {
      dirty = true;
      return inflight;
    }
    inflight = runAll().finally(() => {
      inflight = null;
    });
    return inflight;
  }

  return {
    /** Resolves once the first refresh is over, whatever it found. */
    ready,
    refresh,
    /**
     * Refresh unless one is running (then share it) or one read the list less than `minMs` ago (the
     * router calls this on every route change). A refresh that could not fetch the list does not count.
     * @param {number} [minMs]
     */
    refreshIfStale(minMs = 30000) {
      if (inflight) return inflight;
      return now() - lastStart >= minMs ? refresh() : Promise.resolve();
    },
    /** @param {string} pkg */
    get: (pkg) => entries.get(pkg) || null,
    /** Every extension, by package name. */
    list: () => [...entries.values()].sort(byString((e) => e.pkg)),
    /**
     * Be told when the registry changed: an extension added, dropped, or its state changed. Returns the way to stop.
     * @param {() => void} fn
     */
    subscribe(fn) {
      listeners.add(fn);
      return () => void listeners.delete(fn);
    },
  };
}

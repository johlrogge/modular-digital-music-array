// The narrowing of every narrowed view: narrowedView(), the controller each is built on, around the bar
// (narrowBar.ts, an utsikt root: text field, Sort button, Filters button with a count badge, and
// removable chips for the active filters); the filters sheet's opening and its effects (filtersSheet.ts,
// drawn by the overlay layer); sorting; the match cache; and the persistence. Nothing is matched here or anywhere in the browser: text, BPM, energy, key
// and added all go to the server (GET /api/library/match for the Library, GET /api/tracks/match for Up
// next). See ADR 029.
//
// Narrowing state is per view: store.nb[key] is the text and store.f[key] the filters of the
// view `key`. Clearing one view never touches another. Sort is global; a view opts in to it.
// store.nb, store.f and store.sort persist in sessionStorage (so they are gone when the tab
// closes). Changing the filters of a view emits "filters" with its key; changing the sort emits
// "sort"; typing only asks that view's bar again.
import { store, api, emit, on, keyText, reportFault } from "./core.js";
import { openMenu, openSheet } from "./overlays.js";
import { toast } from "./toast.js";
import { renderRoute } from "./router.js";
import { filterGroups, LIKED, RANGES, rangeOn, bpmParam, migrateBpmRange, keyFromCursor, anyFromCursor, emptyFilters, filterReach, parseKeyFilter } from "./logic.js";
import { relativeParams } from "./relativeLogic.js";
import { failure, reason } from "./errors.js";
import { debounce } from "./flow.js";
import { safeStorage } from "./storage.js";
import { FILTERS_EMPTY_NOTE, searchFailedWords } from "./listViews.js";
import { emptyHost, mountRoot } from "./pageRoots.js";
import { pageFrames, pageWorld } from "./pageFrames.js";
import { answerOf, clearChip, initial, NO_SIDES, update, view } from "./narrowBar.js";
import { init as sheetInit, update as sheetUpdate, view as sheetView } from "./filtersSheet.js";

/** Key of the Library view's narrowing state. */
export const LIBRARY_KEY = "lib";
/** Key of the workbench library's narrowing state: the one view whose filters may take their centre from the cursor. */
export const WORKBENCH_LIB_KEY = "workbench-lib";

/* ============================================================ persistence */

// "mdma-f" held ONE filters object for the whole app; the map per view key was "mdma-f.v2" (tempo as
// a min/max range) and is "mdma-f.v3" (tempo as a centre and tolerance).
const STORE_KEYS = { nb: "mdma-nb", f: "mdma-f.v3", ni: "mdma-ni", sort: "mdma-sort" };
const PREVIOUS_FILTERS = "mdma-f.v2";
const LEGACY_FILTERS = "mdma-f";

// Per tab, and never throwing: what cannot be kept just lasts until reload.
const session = safeStorage(() => sessionStorage);

/** The JSON kept under `key`, or null: nothing kept, storage unavailable, or corrupt (start fresh). */
function kept(key) {
  try {
    const raw = session.get(key);
    return raw ? JSON.parse(raw) : null;
  } catch (e) {
    return null;
  }
}

function restore() {
  for (const k of Object.keys(STORE_KEYS)) Object.assign(store[k], kept(STORE_KEYS[k]));
  // Once: v2 filters move to v3 (their tempo range migrated below), then the v2 entry is gone.
  const v2 = kept(PREVIOUS_FILTERS);
  if (v2) {
    store.f = { ...v2, ...store.f };
    session.remove(PREVIOUS_FILTERS);
  }
  // Once: the old global filters become the Library's, then the old entry is gone.
  const old = kept(LEGACY_FILTERS);
  if (old) {
    if (!store.f[LIBRARY_KEY]) store.f[LIBRARY_KEY] = old;
    session.remove(LEGACY_FILTERS);
  }
  // The "keys that mix well" checkbox became a reach in steps: on meant one step.
  for (const f of Object.values(store.f)) {
    if (f && "compat" in f) {
      if (f.compat && !f.steps) f.steps = 1;
      delete f.compat;
    }
    migrateBpmRange(f); // the tempo range became a centre and a tolerance
  }
}

function persist() {
  for (const k of Object.keys(STORE_KEYS)) session.set(STORE_KEYS[k], JSON.stringify(store[k]));
}

/* ============================================================ filters model */

// The keys the filter sheet offers ([{ musical, camelot, open_key, note, mode }], chip order), asked
// of the server once. The filter stores "<note> <mode>"; keyText says how a key is shown.
let KEYS = [];
let keysState = "idle"; // idle | asking | ready | failed

function loadKeys() {
  if (keysState === "asking" || keysState === "ready") return;
  keysState = "asking";
  api("/api/keys?v=wheel").then( // v names the order, so a changed order is a new URL for the day-long cache
    (keys) => {
      KEYS = keys;
      keysState = "ready";
      // Bars drawn before the answer show a placeholder for an active key: draw them again.
      if (Object.values(store.f).some((f) => f && f.key)) renderRoute();
      openNow()?.tell({ type: "keys", keys: wheelKeys(), failed: false });
    },
    () => {
      keysState = "failed"; // asked again when the sheet next opens
      openNow()?.tell({ type: "keys", keys: [], failed: true });
    },
  );
}

const keyFor = (note, mode) => KEYS.find((k) => k.note === note && k.mode === mode);

// Which keys a reach includes, as the server says (GET /api/keys?reach=): key query -> the camelot
// names, null while asked. Nothing about the wheel is worked out here.
const reachMarks = new Map();

/** Tells the sheet (`tell`, at once when known; else the open sheet at the answer) which keys the reach `query` includes. */
function loadReach(query, tell) {
  const known = reachMarks.get(query);
  if (known) return tell({ type: "reach", query, included: known });
  if (known === null) return; // asked already: its answer tells the open sheet
  reachMarks.set(query, null);
  api("/api/keys?v=wheel&reach=" + encodeURIComponent(query)).then(
    (keys) => {
      const included = keys.filter((k) => k.included).map((k) => k.camelot);
      reachMarks.set(query, included);
      openNow()?.tell({ type: "reach", query, included });
    },
    () => reachMarks.delete(query), // no highlight; asked again at the sheet's next change
  );
}

/** A copy of the filters of view `key` (all off when it has none). Safe to hold and to edit. */
export function filtersOf(key) {
  return { ...emptyFilters(), ...store.f[key] };
}

/** Number of active filter groups (tempo, energy, key, added, mark, unanalysed) of view `key`. */
export function filterCount(key) {
  return filterGroups(filtersOf(key));
}

/**
 * Query string for GET /api/tracks/match: the search text as `q` plus the filters; "" when neither is on.
 * With `near` (the hashes either side of the playlist cursor) the filters that take their centre from the
 * cursor are written centreless and sent with it (GET /api/library/match, relativeLogic.js); without it
 * they are not sent.
 * @param {Record<string, any>} f
 * @param {string} [text]
 * @param {string[]} [near]
 */
export function matchQuery(f, text = "", near = undefined) {
  const p = new URLSearchParams();
  const q = String(text || "").trim();
  if (q) p.set("q", q);
  const bpm = bpmParam(f);
  if (bpm) p.set("bpm", bpm);
  for (const r of RANGES) if (rangeOn(f, r)) p.set(r.param, (f[r.lo] || r.floor) + ".." + (f[r.hi] || r.ceil));
  if (f.key && !keyFromCursor(f)) p.set("key", filterReach(f));
  if (near) for (const [name, value] of relativeParams(f, near)) p.set(name, value);
  if (f.added !== "any") {
    const days = Number(f.added);
    p.set("added", ">" + new Date(Date.now() - days * 864e5).toISOString().slice(0, 10));
  }
  if (f.mark) p.set("mark", f.mark);
  if (f.unanalysed) p.set("unanalysed", "true");
  return p.toString();
}

// The one lookup path for server-side matching: every match request goes through lookup(). Each
// endpoint carries its own parser, so a cached answer is always parsed the way its URL says.
// Answers are cached by the full request string, one entry per narrowing state (about 32, oldest
// evicted) so backspacing is instant; in-flight requests are cached too, so identical asks share
// one request.
const TRACKS_MATCH = { path: "/api/tracks/match", parse: (list) => new Set(list) };
const LIBRARY_MATCH = {
  path: "/api/library/match",
  parse: (body) => ({
    tracks: body.tracks ? new Set(body.tracks) : null, // null with `everything`
    everything: !!body.everything,
    filterTracks: body.filter_tracks ? new Set(body.filter_tracks) : null,
    playlists: body.playlists ? new Set(body.playlists) : null,
    resolved: body.resolved ?? null, // what the relative filters resolved to: only with `near`
  }),
};

const CACHE_MAX = 32;
const cache = new Map(); // "path?qs" -> Promise<parsed answer>

function lookup(endpoint, qs) {
  const url = endpoint.path + "?" + qs;
  const hit = cache.get(url);
  if (hit) {
    cache.delete(url); // LRU: re-insert as the newest
    cache.set(url, hit);
    return hit;
  }
  const promise = api(url).then(endpoint.parse);
  cache.set(url, promise);
  if (cache.size > CACHE_MAX) cache.delete(cache.keys().next().value);
  promise.catch(() => {
    if (cache.get(url) === promise) cache.delete(url); // never keep a failure
  });
  return promise;
}

/**
 * Hashes of the tracks matching the search text and the active filters, as a Set; null when
 * neither is on (everything matches). The server does all matching, the text included.
 * Rejects if the server could not answer; callers must not show unfiltered results then.
 */
export function matchSet(text, f) {
  const qs = matchQuery(f, text);
  return qs ? lookup(TRACKS_MATCH, qs) : Promise.resolve(null);
}

/**
 * Everything the Library view needs for one narrowing state, in one request: null when neither
 * text nor filters are on, else { tracks, filterTracks, playlists }. `tracks`: Set of hashes
 * matching text and filters. `filterTracks`: Set passing the filters alone, null unless text and
 * filters are both on. `playlists`: Set of playlist names the server matched by name, null
 * without text. Rejects when the server could not answer.
 */
export function matchLibrary(text, f) {
  const qs = matchQuery(f, text);
  return qs ? lookup(LIBRARY_MATCH, qs) : Promise.resolve(null);
}

/**
 * The workbench library's lookup: the Set of hashes matching, as matchSet gives it, until a filter takes
 * its centre from the cursor; then one request to GET /api/library/match with the cursor's neighbours
 * `near`, answering { tracks, filterTracks, playlists, resolved } (`near` is part of the cache key). Null
 * when neither text nor filters are on. Rejects when the server could not answer.
 * @param {string} text
 * @param {Record<string, any>} f
 * @param {string[]} near
 */
export function matchRelative(text, f, near) {
  return anyFromCursor(f) ? lookup(LIBRARY_MATCH, matchQuery(f, text, near)) : matchSet(text, f);
}

/** Reset the search text and the filters of view `key` only. Emits "filters" so that view rebuilds. */
export function clearNarrowing(key) {
  store.nb[key] = "";
  store.f[key] = emptyFilters();
  persist();
  emit("filters", key);
}

/**
 * A page of kind `key` is about to show `instance` (an album or artist name). If the narrowing
 * state in store.nb / store.f belongs to another instance, or to none known (store.ni unset, e.g.
 * state left from before), that view's text and filters start over (ADR 029). Never emits: the
 * caller has not built its bar yet. Persisted, so it also holds across a reload.
 */
export function claimNarrowing(key, instance) {
  if (store.ni[key] === instance) return;
  delete store.nb[key];
  delete store.f[key];
  store.ni[key] = instance;
  persist();
}

/* ============================================================ sort */

export const SORTS = [
  ["added", "Recently added", "desc"],
  ["title", "Title A–Z", "asc"],
  ["artist", "Artist A–Z", "asc"],
  ["bpm", "BPM, slow to fast", "asc"],
  ["bpm", "BPM, fast to slow", "desc"],
  ["energy", "Energy, low to high", "asc"],
  ["energy", "Energy, high to low", "desc"],
];

/** Sort by a field. Without `dir`, the same field flips direction and a new one starts natural. */
export function setSort(by, dir) {
  if (!dir) {
    if (store.sort.by === by) dir = store.sort.dir === "asc" ? "desc" : "asc";
    else dir = by === "added" ? "desc" : "asc";
  }
  store.sort = { by, dir };
  persist();
  emit("sort");
}

function sortLabel() {
  const s = SORTS.find((x) => x[0] === store.sort.by && x[2] === store.sort.dir);
  return s ? s[1] : "Sort";
}

/* ============================================================ filters sheet */

// The open filters sheet (filtersSheet.ts, drawn by the overlay layer): the view it edits, and the
// overlay layer's handle on it ({ tell, isOpen }).
let sheet = null;
let opened = 0; // counts the openings: each gives the sheet a new focus token
// What each view's newest answer resolved the cursor's neighbours to (and the neighbours): the sheet's
// wheel previews it, for the view it edits only.
const resolvedOf = new Map();

/** The keys of the wheel, named as the notation shows them now. */
const wheelKeys = () => KEYS.map((k) => ({ note: k.note, mode: k.mode, camelot: k.camelot, name: keyText(k) }));

/** The open sheet's handle, or null; with `key`, only when it edits that view's filters. */
function openNow(key) {
  if (!sheet || !sheet.handle.isOpen()) return null;
  return key === undefined || sheet.key === key ? sheet.handle : null;
}

/** Opens the sheet on a draft of view `key`'s filters; `back` is where the focus goes when it closes (the Filters button). */
function openFilters(key, back) {
  if (keysState === "failed") loadKeys();
  const { resolved, sides } = resolvedOf.get(key) ?? { resolved: null, sides: NO_SIDES };
  const init = sheetInit({
    key,
    relative: key === WORKBENCH_LIB_KEY,
    draft: filtersOf(key),
    keys: wheelKeys(),
    keysFailed: keysState === "failed",
    marks: ["", LIKED, ...store.macros],
    resolved,
    sides,
    opened: ++opened,
  });
  sheet = { key, handle: openSheet({ init, update: sheetUpdate, view: sheetView, run: runSheet, back }) };
}

/** The sheet's effects: Show results keeps the draft for its view and asks it again; a reach is asked of the server. */
function runSheet(effect, tell) {
  switch (effect.type) {
    case "apply":
      store.f[effect.key] = effect.f;
      persist();
      return emit("filters", effect.key);
    case "reach":
      return loadReach(effect.query, tell);
  }
}

/* ============================================================ init */

/** Restore the session's narrowing state, ask for the keys and subscribe the match cache. app.js calls it. */
export function init() {
  restore();
  persist(); // writes the migrated Library filters under the new key
  loadKeys(); // early, so the chips and the active key chip have them by the time they draw
  // The cache listeners are registered by init(), before any view subscribes, and emit() calls
  // listeners in registration order: so the cache is already cleared when a view's own
  // "tracks" / "playlists" handler refreshes and asks again.
  on("tracks", () => cache.clear()); // the catalogue changed: ask again
  on("marks", () => cache.clear()); // a mark facet's answer is stale once a mark changed
  on("playlists", () => {
    // The library answers carry playlist names, so they are stale; plain track answers stay.
    for (const url of [...cache.keys()]) if (url.startsWith(LIBRARY_MATCH.path)) cache.delete(url);
  });
}

/* ============================================================ narrowed view */

/** What a view shows in place of rows when the search failed with `error` (the `error` of a { kind: "failed" } state). */
export const searchFailedNote = (error) => searchFailedWords(reason(error));
export { FILTERS_EMPTY_NOTE };

/** The fixed key filter of `f` as the notation shows it ("Key" until the keys are known). */
function keyNameOf(f) {
  if (!f.key) return "";
  const { note, mode } = parseKeyFilter(f.key);
  return keyText(keyFor(note, mode)) || "Key";
}

/** The Sort menu at `anchor`, the bar's Sort button: the sorts, the one in use checked. */
function sortMenu(anchor) {
  if (!anchor) throw new Error("the bar has no Sort button to open its menu at");
  openMenu(
    anchor,
    SORTS.map(([by, label, dir]) => {
      const on = store.sort.by === by && store.sort.dir === dir;
      return [on ? "check" : "sort", label, () => setSort(by, dir)];
    }),
  );
}

/**
 * The controller of a narrowed view: the narrowing bar (narrowBar.ts, an utsikt root in `el`), which
 * owns the asking, the stale-reply guard, the debounce and the one failure policy. It subscribes to
 * events itself, so the view MUST call dispose() from its cleanup.
 *
 * o.key: view key. o.instance: for pages of one album, artist or the like: the name shown; another
 * name than the one the state belongs to resets this key's text and filters, before the bar is first
 * drawn (see claimNarrowing). o.placeholder, o.hint: each may be a function, evaluated whenever the bar
 * is drawn anew. o.sort: boolean, true shows the Sort button and makes the view follow the global sort; a
 * view that keeps its own order leaves it off and never refreshes on a sort change. o.relative:
 * { sides() -> { before, after } } for a view whose filters may take their centre from the playlist
 * cursor: the chips of those say what the server resolved them to (the `resolved` of an answer, also one
 * that says `everything`), and refreshSoon(opts) is refresh, debounced (the cursor moved). With
 * { keep: true } render keeps scroll and the rows already drawn; a burst of calls asks once, with the last
 * opts. o.env: the debounces' timers (poll.js's Env; the browser's by default).
 * o.fetch(text, f): Promise of the server's answer for the view's text and
 * filters (null when nothing is narrowed). o.render(state, ctx): draw the rows, where `state` is
 *   { kind: "all" }               nothing is narrowed: show everything;
 *   { kind: "matched", data }     the server's answer, as fetch parsed it;
 *   { kind: "failed", error }     the search failed, and why.
 * and ctx is { keep, text, f, narrowed, nFilters }: the state the answer belongs to, taken before
 * the request went out.
 *
 * Failure policy: on { kind: "failed" } the view must show no rows (never the unfiltered ones)
 * and say the search failed (searchFailedNote is the standard wording). The bar toasts
 * once per query state. A reply that is no longer the latest, or arrives after dispose(), is
 * dropped.
 *
 * Returns { el, refresh({ bar, keep }), refreshSoon, focus(), dispose() }. `el` holds the bar: put it in
 * the view. refresh({ bar: true }) draws the bar anew too (badge, chips, text, placeholder); without it
 * the bar is left alone (a field being typed in). The first refresh draws the bar either way: nothing is
 * drawn before it, and o.placeholder and o.hint are first read then. { keep: true } tells render this is the same query with
 * new data, so keep rows and scroll. refresh returns a promise that resolves once the newest refresh has
 * drawn (or the view is gone); a render that throws is reported (core.js reportFault), and the refreshes
 * wait for the next draw that succeeds. focus() puts the focus in the field once the bar is drawn: in the
 * page's frame queue, after the bar's first draw. The controller also refreshes by itself when its key's filters change
 * ("filters") and, with o.sort, on "sort".
 */
export function narrowedView(o) {
  if (o.instance !== undefined) claimNarrowing(o.key, o.instance);
  // Untyped, as the bar's host always was: a page puts it in a browser's element, a test in a fake one.
  const el = /** @type {any} */ (emptyHost(document));
  const val = (v) => (typeof v === "function" ? v() : v);
  const sides = () => (o.relative ? o.relative.sides() : NO_SIDES);
  /** What the bar shows beside the text and filters `f`, read now. */
  const told = (f) => ({ placeholder: val(o.placeholder) || "", hint: val(o.hint) || null, sort: o.sort ? sortLabel() : null, keyName: keyNameOf(f), sides: sides() });
  /** The bar's Filters button while it is on the page: the sheet gives it the focus back. */
  const badge = () => {
    const b = el.querySelector(".filters-btn");
    return b && b.isConnected ? b : null;
  };
  /** The refreshes waiting for the newest answer to be drawn. */
  const waiting = [];
  const drawn = () => {
    for (const resolve of waiting.splice(0)) resolve();
  };
  let gone = false;
  // The bar is told what to show on its first ask, and on each that draws it anew: never before, so a
  // first draw reads the placeholder once (the library's counts the whole catalogue's albums).
  let toldOnce = false;

  function refresh({ bar = false, keep = false } = {}) {
    if (gone) return Promise.resolve();
    const text = store.nb[o.key] || "";
    const f = filtersOf(o.key);
    const done = new Promise((resolve) => waiting.push(resolve));
    const shown = bar || !toldOnce ? told(f) : null;
    toldOnce = true; // only once told(f) returned: a page whose placeholder throws is told again next time
    root.dispatch({ type: "refresh", keep, text, f, qs: matchQuery(f, text), bar: shown });
    return done;
  }
  // The same quiet spell for typing and for the cursor, each its own: a burst asks once.
  const typed = debounce(() => void refresh(), 120, o.env);
  const refreshSoon = debounce((opts) => void refresh(opts), 120, o.env);

  function run(effect, act, at) {
    switch (effect.type) {
      case "fetch": {
        const { n, text, f, qs, ctx } = effect;
        new Promise((resolve) => resolve(o.fetch(text, f)))
          .then(answerOf, (error) => ({ kind: "failed", error }))
          .then((answer) => at.gone() || act({ type: "answered", n, answer, ctx, qs, sides: sides() }))
          .catch(reportFault); // never an unhandled rejection: what the answer's way threw is said
        return;
      }
      case "keep-text":
        store.nb[o.key] = effect.text;
        persist();
        return;
      case "soon":
        return typed();
      case "blur":
        return el.querySelector("input")?.blur();
      case "sort-menu":
        return sortMenu(el.querySelector(".sort-btn"));
      case "filters":
        return openFilters(o.key, { opener: badge(), home: badge });
      case "clear":
        store.f[o.key] = clearChip(filtersOf(o.key), effect.id);
        persist();
        return emit("filters", o.key);
      case "toast":
        return toast(failure("search", effect.error));
      case "answer":
        resolvedOf.set(o.key, { resolved: effect.resolved, sides: effect.sides });
        openNow(o.key)?.tell({ type: "resolved", resolved: effect.resolved, sides: effect.sides }); // the wheel previews the cursor's keys live
        try {
          o.render(effect.answer, effect.ctx);
        } catch (error) {
          // Not drawn: the refreshes keep waiting for a draw that succeeds (or the stop).
          return reportFault(error);
        }
        drawn();
    }
  }

  const root = mountRoot(el, { init: { state: initial(o.key), effects: [] }, update, view }, pageWorld(), run);
  root.onStop(() => {
    gone = true;
    typed.cancel();
    refreshSoon.cancel();
    drawn();
  });
  root.onStop(on("filters", (key) => key === o.key && refresh({ bar: true })));
  if (o.sort) root.onStop(on("sort", () => refresh({ bar: true })));

  /** The field gets the focus after the bar's draws queued before it (pageFrames keeps their order); a bar with no field is a fault. */
  function focus() {
    pageFrames.draw(() => {
      if (gone) return;
      const input = el.querySelector("input");
      if (!input) return reportFault(new Error("the narrowing bar of " + o.key + " has no field to focus"));
      input.focus();
    });
  }

  return { el, refresh, refreshSoon, focus, dispose: root.stop };
}

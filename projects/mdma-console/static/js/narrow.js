// The one narrowing bar: text field, Sort button, Filters button with a count badge, and removable
// chips for the active filters. It also owns the filters sheet (#fsheet in app.html), sorting and
// narrowedView(), the controller every narrowed view is built on. Nothing is matched here or
// anywhere in the browser: text, BPM, energy, key and added all go to the server (GET /api/library/match
// for the Library, GET /api/tracks/match for Up next). See ADR 029.
//
// Narrowing state is per view: store.nb[key] is the text and store.f[key] the filters of the
// view `key`. Clearing one view never touches another. Sort is global; a view opts in to it.
// store.nb, store.f and store.sort persist in sessionStorage (so they are gone when the tab
// closes). Changing the filters of a view emits "filters" with its key; changing the sort emits
// "sort"; typing only calls the bar's onChange.
import { $, $$, h, icon, store, api, emit, on, openMenu, toast, keyText, renderRoute } from "./core.js";
import { filterGroups, isNarrowedBy, LIKED, markLabel, RANGES, rangeOn, bpmParam, bpmChip, BPM_PRESETS, BPM_DEFAULT_TOLERANCE, migrateBpmRange, FROM_CURSOR, bpmFromCursor, keyFromCursor, anyFromCursor, keyReach, reachLabel } from "./logic.js";
import { relativeParams, relativeChips, sideOf, cursorSettings, fixedSettings, clearRelative, chooseSteps, keyPreview } from "./relativeLogic.js";
import { failure, reason } from "./errors.js";
import { lifetime } from "./poll.js";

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

function restore() {
  for (const k of Object.keys(STORE_KEYS)) {
    try {
      const raw = sessionStorage.getItem(STORE_KEYS[k]);
      if (raw) Object.assign(store[k], JSON.parse(raw));
    } catch (e) {
      /* storage unavailable or corrupt: start fresh */
    }
  }
  // Once: v2 filters move to v3 (their tempo range migrated below), then the v2 entry is gone.
  try {
    const v2 = sessionStorage.getItem(PREVIOUS_FILTERS);
    if (v2) {
      store.f = { ...JSON.parse(v2), ...store.f };
      sessionStorage.removeItem(PREVIOUS_FILTERS);
    }
  } catch (e) {
    /* nothing to migrate */
  }
  // Once: the old global filters become the Library's, then the old entry is gone.
  try {
    const old = sessionStorage.getItem(LEGACY_FILTERS);
    if (old) {
      if (!store.f[LIBRARY_KEY]) store.f[LIBRARY_KEY] = JSON.parse(old);
      sessionStorage.removeItem(LEGACY_FILTERS);
    }
  } catch (e) {
    /* nothing to migrate */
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
  for (const k of Object.keys(STORE_KEYS)) {
    try {
      sessionStorage.setItem(STORE_KEYS[k], JSON.stringify(store[k]));
    } catch (e) {
      /* private mode: the state just lasts until reload */
    }
  }
}

/* ============================================================ filters model */

export const ADDED = [
  ["any", "Any time"],
  ["7", "Last 7 days"],
  ["30", "Last 30 days"],
  ["365", "Last 12 months"],
];

// The keys the filter sheet offers ([{ musical, camelot, open_key, note, mode }], chip order), asked
// of the server once. The filter stores "<note> <mode>"; keyText says how a key is shown.
let KEYS = [];
let keysState = "idle"; // idle | asking | ready | failed

/** The one format of a stored key filter: "<note> <mode>" ("A# min"), the note and mode of a /api/keys entry. */
const keyFilter = (note, mode) => note + " " + mode;
const parseKeyFilter = (s) => {
  const [note, mode] = s.split(" ");
  return { note, mode };
};

function loadKeys() {
  if (keysState === "asking" || keysState === "ready") return;
  keysState = "asking";
  api("/api/keys?v=wheel").then( // v names the order, so a changed order is a new URL for the day-long cache
    (keys) => {
      KEYS = keys;
      keysState = "ready";
      // Bars drawn before the answer show a placeholder for an active key: draw them again.
      if (Object.values(store.f).some((f) => f && f.key)) renderRoute();
      if (draft && $("#fsheet").classList.contains("open")) paintFilters();
    },
    () => {
      keysState = "failed"; // asked again when the sheet next opens
      if (draft && $("#fsheet").classList.contains("open")) paintFilters();
    },
  );
}

const keyFor = (note, mode) => KEYS.find((k) => k.note === note && k.mode === mode);

// Which keys a reach includes, as the server says (GET /api/keys?reach=): key query -> Set of
// camelot names, null while asked. Nothing about the wheel is worked out here.
const reachMarks = new Map();
// What the relative filters last resolved to (and the neighbours it was about): the sheet's wheel previews it.
let lastResolved = null;
let lastSides = { before: null, after: null };

function loadReach(query) {
  if (reachMarks.has(query)) return;
  reachMarks.set(query, null);
  api("/api/keys?v=wheel&reach=" + encodeURIComponent(query)).then(
    (keys) => {
      reachMarks.set(query, new Set(keys.filter((k) => k.included).map((k) => k.camelot)));
      if (draft && $("#fsheet").classList.contains("open")) paintFilters();
    },
    () => reachMarks.delete(query), // no highlight; asked again at the next paint
  );
}

// bc, bt, bu: the tempo filter, a centre BPM and a tolerance around it in "bpm" or "%".
// steps: how far round the key wheel mixes well (0 = the key alone), shape "straight" | "any" (any
// path; only means something from 2 steps), jump: also the power jump (seven steps up).
// braw: an old open-ended tempo range kept as the string it was sent as, until it is replaced.
// bmode, kmode: "fixed", or "cursor" (the workbench library only): the tempo's centre / the key's centre
// keys come from the neighbours of the playlist cursor, and bc / key are not used (ADR-062).
// side: "both" | "before" | "after", which neighbour of the cursor the relative filters read (#214).
// stepsBumped: switching the key to the cursor raised steps from 0 to 1; switching back undoes it.
const emptyFilters = () => ({ bmode: "fixed", kmode: "fixed", side: "both", stepsBumped: false, bc: "", bt: BPM_DEFAULT_TOLERANCE, bu: "bpm", braw: "", emin: "", emax: "", key: "", steps: 0, shape: "straight", jump: false, added: "any", mark: "", unanalysed: false });

/** The key query of filters `f` (their key and reach). */
const reachOf = (f) => {
  const { note, mode } = parseKeyFilter(f.key);
  return keyReach(note, mode, f.steps, f.shape, f.jump);
};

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
  if (f.key && !keyFromCursor(f)) p.set("key", reachOf(f));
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

/**
 * Stale-reply guard. `const next = latest()`; each `const fresh = next()` starts a new round and
 * makes every earlier `fresh()` return false, so a slower earlier reply can be dropped.
 */
function latest() {
  let n = 0;
  return () => {
    const mine = ++n;
    return () => mine === n;
  };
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

let draft = null;
let sheetKey = null; // the view whose filters the sheet is editing

function openFilters(key) {
  sheetKey = key;
  draft = filtersOf(key);
  if (keysState === "failed") loadKeys();
  paintFilters();
  $("#fsheet").classList.add("open");
  $("#f-scrim").classList.add("on");
  $("#f-bc").focus({ preventScroll: true });
}

function closeFilters() {
  $("#fsheet").classList.remove("open");
  $("#f-scrim").classList.remove("on");
}

function setValue(el, v) {
  if (el.value !== v) el.value = v; // leave the caret alone while typing
}

function paintFilters() {
  for (const { lo, hi } of RANGES) {
    setValue($("#f-" + lo), draft[lo]);
    setValue($("#f-" + hi), draft[hi]);
  }
  // Fixed or From cursor for the tempo and the key, in the workbench library only (ADR-062 section 3.8).
  // From cursor has no centre to type or pick: the neighbours of the cursor give it.
  const relativeSheet = sheetKey === WORKBENCH_LIB_KEY;
  const bpmCursor = relativeSheet && bpmFromCursor(draft);
  const keyCursor = relativeSheet && keyFromCursor(draft);
  for (const [id, dimension, cursor] of [["#f-bmode", "bpm", bpmCursor], ["#f-kmode", "key", keyCursor]]) {
    const seg = $(id);
    seg.hidden = !relativeSheet;
    seg.querySelectorAll("button").forEach((b) => {
      const toCursor = b.dataset.mode === FROM_CURSOR;
      b.setAttribute("aria-pressed", String(toCursor === cursor));
      b.onclick = () => {
        // A toggle, not a removal: Fixed keeps the centre typed or picked before.
        if (toCursor) cursorSettings(draft, dimension);
        else fixedSettings(draft, dimension);
        paintFilters();
      };
    });
  }
  // Which neighbour of the cursor counts, when any dimension takes its centre from it (#214).
  $("#f-side-group").hidden = !(bpmCursor || keyCursor);
  $$("#f-side button").forEach((b) => {
    b.setAttribute("aria-pressed", String(b.dataset.side === sideOf(draft)));
    b.onclick = () => ((draft.side = b.dataset.side), paintFilters());
  });
  $("#f-bc-field").hidden = $("#f-bc-pm").hidden = bpmCursor;
  $("#f-bpm-presets").hidden = bpmCursor;
  const kept = $("#f-braw");
  kept.hidden = !draft.braw || bpmCursor;
  $("#f-braw-text").textContent = draft.braw ? "Saved range " + draft.braw + " BPM is still applied. " : "";
  $("#f-braw-replace").onclick = () => ((draft.braw = ""), paintFilters(), $("#f-bc").focus());
  setValue($("#f-bc"), draft.bc);
  setValue($("#f-bt"), draft.bt);
  $$("#f-bu button").forEach((b) => {
    b.setAttribute("aria-pressed", String(b.dataset.unit === draft.bu));
    b.onclick = () => ((draft.bu = b.dataset.unit), paintFilters());
  });
  $("#f-jump").checked = draft.jump;
  $$("#f-steps button").forEach((b) => {
    b.setAttribute("aria-pressed", String(Number(b.dataset.steps) === draft.steps));
    b.onclick = () => (chooseSteps(draft, Number(b.dataset.steps)), paintFilters());
  });
  $$("#f-shape button").forEach((b) => {
    b.disabled = draft.steps < 2; // the shapes are the same keys at one step
    b.setAttribute("aria-pressed", String(b.dataset.shape === draft.shape));
    b.onclick = () => ((draft.shape = b.dataset.shape), paintFilters());
  });
  // From cursor previews the keys the reach covers around the neighbours' keys (the resolved centres); fixed, around the picked key.
  const preview = keyCursor ? keyPreview(draft, lastResolved, lastSides) : null;
  const reach = preview ? preview.query : draft.key && !keyCursor && (draft.steps || draft.jump) ? reachOf(draft) : null;
  if (reach) loadReach(reach);
  const included = reach && reachMarks.get(reach);

  const pre = $("#f-bpm-presets");
  pre.innerHTML = "";
  for (const { name, bc, bt } of BPM_PRESETS) {
    const on = draft.bc === bc && draft.bt === bt && draft.bu === "bpm";
    pre.appendChild(
      h(
        "button",
        {
          class: "chip",
          "aria-pressed": String(on),
          onclick: () => {
            draft.bc = on ? "" : bc;
            draft.bt = on ? BPM_DEFAULT_TOLERANCE : bt;
            draft.bu = "bpm";
            draft.braw = "";
            paintFilters();
          },
        },
        [name + " ", h("span", { class: "num", text: bc + " ±" + bt })],
      ),
    );
  }

  const keys = $("#f-keys");
  keys.innerHTML = "";
  if (keysState === "failed") keys.appendChild(h("span", { class: "hint", text: "Keys unavailable" }));
  if (preview && preview.note) keys.appendChild(h("span", { class: "hint", text: preview.note }));
  for (const k of KEYS) { // the server's order: the minor row, then the major row, a relative pair per column
    const val = keyFilter(k.note, k.mode); // what the filter stores and matchQuery turns into the key query, whatever is shown
    const on = draft.key === val;
    keys.appendChild(
      h(
        "button",
        {
          class: "chip",
          "aria-pressed": String(on),
          "aria-label": keyText(k),
          "data-included": !!included && included.has(k.camelot),
          "data-centre": !!preview && preview.centres.includes(k.camelot),
          // From cursor the wheel only shows; the neighbours' keys are the centres.
          disabled: keyCursor,
          onclick: () => {
            draft.key = on ? "" : val;
            paintFilters();
          },
        },
        [keyText(k)],
      ),
    );
  }

  const added = $("#f-added");
  added.innerHTML = "";
  for (const [val, label] of ADDED) {
    added.appendChild(
      h("button", { class: "chip", "aria-pressed": String(draft.added === val), onclick: () => ((draft.added = val), paintFilters()) }, [label]),
    );
  }

  const marks = $("#f-mark");
  marks.innerHTML = "";
  for (const m of ["", LIKED, ...store.macros]) {
    marks.appendChild(h("button", { class: "chip", "aria-pressed": String(draft.mark === m), onclick: () => ((draft.mark = m), paintFilters()) }, [m ? markLabel(m) : "Any"]));
  }

  const analysis = $("#f-unanalysed");
  analysis.innerHTML = "";
  for (const [on, label] of [[false, "Any"], [true, "Unanalysed (no beat grid)"]]) {
    analysis.appendChild(h("button", { class: "chip", "aria-pressed": String(!!draft.unanalysed === on), onclick: () => ((draft.unanalysed = on), paintFilters()) }, [label]));
  }
}

/* ============================================================ init */

/**
 * Restore the session's narrowing state, ask for the keys, subscribe the match cache and wire the
 * filter sheet. app.js calls it.
 */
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
  // A range with a cap (energy: 1 to 10) keeps what is typed inside its scale.
  for (const { lo, hi, cap } of RANGES) {
    for (const field of [lo, hi]) {
      $("#f-" + field).addEventListener("input", (e) => {
        const n = e.target.value.replace(/\D/g, "");
        draft[field] = cap ? (+n ? String(Math.min(cap, n)) : "") : n;
        paintFilters();
      });
    }
  }
  for (const field of ["bc", "bt"]) {
    $("#f-" + field).addEventListener("input", (e) => {
      draft[field] = e.target.value.replace(/[^\d.]/g, "");
      draft.braw = ""; // typing a centre replaces the saved range
      paintFilters();
    });
  }
  $("#f-jump").addEventListener("change", (e) => {
    draft.jump = e.target.checked;
    paintFilters();
  });
  $("#f-scrim").addEventListener("click", closeFilters);
  $("[data-close-filters]").addEventListener("click", closeFilters);
  $("#f-reset").addEventListener("click", () => {
    draft = emptyFilters();
    paintFilters();
  });
  $("#f-apply").addEventListener("click", () => {
    store.f[sheetKey] = draft;
    persist();
    closeFilters();
    emit("filters", sheetKey);
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") closeFilters();
  });
}

/* ============================================================ the bar */

function clearFilter(key, clear) {
  const f = filtersOf(key);
  clear(f);
  store.f[key] = f;
  persist();
  emit("filters", key);
}

/**
 * The narrowing bar for a view.
 * o.key: view key in store.nb and store.f. o.placeholder. o.onChange: called (debounced) when the text changes.
 * o.sort: true to show the Sort button (opens a menu; changing it emits "sort").
 * o.hint: small line under the chips. Returns an element with focusInput() and dispose().
 */
function narrowBar(o) {
  const input = h("input", {
    type: "search",
    placeholder: o.placeholder,
    autocomplete: "off",
    value: store.nb[o.key] || "",
    "aria-label": o.placeholder,
  });
  let timer;
  input.addEventListener("input", () => {
    store.nb[o.key] = input.value;
    persist();
    clearTimeout(timer);
    timer = setTimeout(o.onChange, 120);
  });
  // Esc lets go of the field so row keys like j/k work next. preventDefault: Chromium would clear a search field's text, un-narrowing the list.
  input.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    e.preventDefault();
    input.blur();
  });
  const row = h("div", { class: "search-row" }, [h("label", { class: "search-field" }, [icon("search", "sm"), input])]);
  if (o.sort) {
    const sb = h("button", { class: "btn sort-btn", "aria-label": "Sort" }, [icon("sort", "sm"), h("span", { class: "lbl", text: sortLabel() })]);
    sb.addEventListener("click", (e) => {
      e.stopPropagation();
      openMenu(
        sb,
        SORTS.map(([by, label, dir]) => {
          const on = store.sort.by === by && store.sort.dir === dir;
          return [on ? "check" : "sort", label, () => setSort(by, dir)];
        }),
      );
    });
    row.appendChild(sb);
  }
  const n = filterCount(o.key);
  const fb = h("button", { class: "btn filters-btn", "aria-label": "Filters" + (n ? ", " + n + " on" : ""), "aria-haspopup": "dialog" }, [
    icon("sliders", "sm"),
    h("span", { class: "lbl", text: "Filters" }),
    n ? h("span", { class: "badge", text: String(n) }) : null,
  ]);
  fb.addEventListener("click", () => openFilters(o.key));
  row.appendChild(fb);

  const chips = h("div", { class: "chips" });
  // Returns what rewrites the chip: its text, and whether the dimension it is about was dropped.
  const chip = (label, clear) => {
    const text = h("span", { text: label });
    const el = h("button", { class: "chip", "aria-pressed": "true", "aria-label": "Remove filter " + label, onclick: () => clearFilter(o.key, clear) }, [
      text,
      h("span", { class: "x", "aria-hidden": "true", text: "✕" }),
    ]);
    chips.appendChild(el);
    return (next, dropped = false) => {
      text.textContent = next;
      el.setAttribute("aria-label", "Remove filter " + next);
      el.dataset.dropped = String(dropped);
    };
  };
  const f = filtersOf(o.key);
  // The chips of the filters that take their centre from the cursor say what the server resolved them to
  // (bar.showResolved), once it has answered; until then what was asked for.
  const sides = () => (o.relative ? o.relative.sides() : { before: null, after: null });
  const relative = {};
  const relativeChip = (dimension, clear) => {
    const first = relativeChips(f, null, sides()).find((c) => c.dimension === dimension);
    if (first) relative[dimension] = chip(first.text, clear);
  };
  const tempo = bpmChip(f);
  if (tempo) chip(tempo, (x) => ((x.bc = ""), (x.bt = BPM_DEFAULT_TOLERANCE), (x.bu = "bpm"), (x.braw = "")));
  // Removing a relative chip removes the filter: the fixed value kept behind it (the sheet's Fixed) goes too.
  relativeChip("bpm", (x) => clearRelative(x, "bpm"));
  for (const r of RANGES) {
    if (rangeOn(f, r)) chip(r.pre + (f[r.lo] || "…") + "–" + (f[r.hi] || "…") + r.post, (x) => (x[r.lo] = x[r.hi] = ""));
  }
  relativeChip("key", (x) => clearRelative(x, "key"));
  if (f.key && !keyFromCursor(f)) {
    const { note, mode } = parseKeyFilter(f.key);
    const reach = reachLabel(f.steps, f.shape, f.jump);
    chip((keyText(keyFor(note, mode)) || "Key") + (reach ? " " + reach : ""), (x) => ((x.key = ""), (x.steps = 0), (x.shape = "straight"), (x.jump = false), (x.stepsBumped = false)));
  }
  if (f.added !== "any") {
    const a = ADDED.find((x) => x[0] === f.added);
    chip(a ? a[1] : f.added, (x) => (x.added = "any"));
  }
  if (f.mark) chip(markLabel(f.mark), (x) => (x.mark = ""));
  if (f.unanalysed) chip("Unanalysed", (x) => (x.unanalysed = false));
  const bar = h("div", { class: "nb" }, [row, chips]);
  if (o.hint) bar.appendChild(h("div", { class: "hint", text: o.hint }));
  /** Say what the relative filters resolved to (the `resolved` of an answer; null for none). */
  bar.showResolved = (resolved) => {
    lastResolved = resolved;
    lastSides = sides();
    if (draft && $("#fsheet").classList.contains("open")) paintFilters(); // the wheel previews the cursor's keys live
    for (const c of relativeChips(f, resolved, sides())) if (relative[c.dimension]) relative[c.dimension](c.text, c.dropped);
  };
  bar.focusInput = () => input.focus();
  bar.dispose = () => clearTimeout(timer); // call from the view's cleanup: no stray search after leaving
  return bar;
}

/* ============================================================ narrowed view */

/** What a view shows in place of rows when the search failed with `error` (the `error` of a { kind: "failed" } state). */
export const searchFailedNote = (error) => ["Search unavailable", reason(error) + " Try again in a moment."];
/** What a view shows in place of rows when the filters leave nothing. */
export const FILTERS_EMPTY_NOTE = ["Nothing matches these filters", "Try a wider tempo range or turn on keys that mix well."];

/**
 * The controller of a narrowed view: owns the narrowing bar, the stale-reply guard, the debounce
 * disposal and the one failure policy. It subscribes to events itself, so the view MUST call
 * dispose() from its cleanup.
 *
 * o.key: view key. o.instance: for pages of one album, artist or the like: the name shown; another
 * name than the one the state belongs to resets this key's text and filters, before the first
 * bar is built (see claimNarrowing). o.placeholder, o.hint: as for narrowBar; each may be a function, evaluated
 * whenever the bar is rebuilt. o.sort: boolean, true shows the Sort button and makes the view
 * follow the global sort; a view that keeps its own order leaves it off and never refreshes on
 * a sort change. o.relative: { sides() -> { before, after } } for a view whose filters may take their
 * centre from the playlist cursor: the chips of those say what the server resolved them to
 * (the `resolved` of an answer, also one that says `everything`), and refreshSoon(opts) is refresh,
 * debounced (the cursor moved). With { keep: true } the bar and its text field are left alone (only the
 * relative chips are rewritten from the answer) and render keeps scroll and the rows already drawn;
 * a burst of calls asks once, with the last opts.
 * o.fetch(text, f): Promise of the server's answer for the view's text and
 * filters (null when nothing is narrowed). o.render(state, ctx): draw the rows, where `state` is
 *   { kind: "all" }               nothing is narrowed: show everything;
 *   { kind: "matched", data }     the server's answer, as fetch parsed it;
 *   { kind: "failed", error }     the search failed, and why.
 * and ctx is { keep, text, f, narrowed, nFilters }: the state the answer belongs to, taken before
 * the request went out.
 *
 * Failure policy: on { kind: "failed" } the view must show no rows (never the unfiltered ones)
 * and say the search failed (searchFailedNote is the standard wording). The controller toasts
 * once per query state. A reply that is no longer the latest, or arrives after dispose(), is
 * dropped.
 *
 * Returns { el, refresh({ bar, keep }), focus(), dispose() }. `el` holds the bar: put it in the
 * view. refresh({ bar: true }) rebuilds the bar too (badge, chips, text); { keep: true } tells
 * render this is the same query with new data, so keep rows and scroll. refresh returns a promise
 * that resolves once the newest refresh has drawn. The controller also
 * refreshes by itself when its key's filters change ("filters") and, with o.sort, on "sort".
 */
export function narrowedView(o) {
  if (o.instance !== undefined) claimNarrowing(o.key, o.instance);
  const el = h("div");
  const val = (v) => (typeof v === "function" ? v() : v);
  const next = latest();
  const life = lifetime();
  let barEl = null;
  let toastedFor = null; // the query state whose failure was already toasted

  let last = Promise.resolve(); // the newest run

  /**
   * Resolves when the newest refresh has drawn (or the view is gone): a refresh that a newer one
   * supersedes waits for that one, so what follows it sees the final rows.
   */
  function refresh(opts) {
    const mine = run(opts);
    last = mine;
    const settle = (p) => p.then(() => (last === p ? undefined : settle(last)));
    return settle(mine);
  }

  async function run({ bar = false, keep = false } = {}) {
    if (life.gone) return;
    const fresh = next();
    if (bar || !barEl) {
      if (barEl) barEl.dispose();
      el.innerHTML = "";
      barEl = narrowBar({
        key: o.key,
        placeholder: val(o.placeholder),
        sort: o.sort,
        hint: val(o.hint),
        relative: o.relative,
        onChange: () => refresh(),
      });
      el.appendChild(barEl);
    }
    // Capture the state now: only these values are used after the await below.
    const text = store.nb[o.key] || "";
    const f = filtersOf(o.key);
    const ctx = { keep, text, f, narrowed: isNarrowedBy(text, f), nFilters: filterGroups(f) };
    let state;
    try {
      const data = await o.fetch(text, f);
      // An answer that says `everything` (every relative filter dropped, nothing else on) narrows
      // nothing: it is "all", but still carries the `resolved` the chips are drawn from.
      state = data === null || data === undefined ? { kind: "all" } : data.everything ? { kind: "all", resolved: data.resolved } : { kind: "matched", data };
    } catch (e) {
      state = { kind: "failed", error: e };
    }
    if (life.gone || !fresh()) return;
    if (barEl) barEl.showResolved((state.kind === "matched" ? state.data.resolved : state.kind === "all" ? state.resolved : null) ?? null);
    if (state.kind === "failed") {
      const qs = matchQuery(f, text);
      if (toastedFor !== qs) {
        toastedFor = qs; // once per query state, not on every re-render
        toast(failure("search", state.error));
      }
    } else {
      toastedFor = null;
    }
    o.render(state, ctx);
  }

  // The same debounce as typing: a burst (the cursor stepping through rows, a run of edits) asks once.
  let soonTimer;
  function refreshSoon(opts) {
    clearTimeout(soonTimer);
    soonTimer = setTimeout(() => refresh(opts), 120);
  }

  life.onEnd(on("filters", (key) => key === o.key && refresh({ bar: true })));
  if (o.sort) life.onEnd(on("sort", () => refresh({ bar: true })));
  life.onEnd(() => barEl && barEl.dispose());
  life.onEnd(() => clearTimeout(soonTimer));

  return { el, refresh, refreshSoon, focus: () => barEl && barEl.focusInput(), dispose: life.end };
}

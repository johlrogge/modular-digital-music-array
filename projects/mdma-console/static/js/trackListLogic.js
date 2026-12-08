// The pure side of the unified track list (trackList.js): which columns each list has, how wide
// they are, which of them fit, where a drag drops. No DOM and no storage here (storage is injected
// by the caller as { get, set }); trackList.js is the thin UI over it.

/** Below this container width (px) a list is compact: lead, title and actions only. The single source: trackList.js toggles .compact from it. */
export const COMPACT_PX = 640;
/** Below this container width the actions column shows icons only. trackList.js toggles .icons from it. */
export const ICONS_PX = 900;
/** Column gap and row padding (px), as app.css draws them: what visibleColumns counts. */
const GAP_PX = 12;
const PAD_PX = 16;
/** No column can be dragged (or stored) wider than this. */
export const MAX_PX = 800;

/** Whether a list `containerPx` wide is compact. An unmeasured list (0) is not. */
export const isCompact = (containerPx) => containerPx > 0 && containerPx < COMPACT_PX;

/** Actions column widths: three text buttons and two icons, or five icons. */
const ACTIONS_PX = 236;
const ACTIONS_ICONS_PX = 172;
const HANDLE_PX = 28;

const dateOf = (added) => (added ? String(added).slice(0, 10) : "");

/**
 * The columns. id; label (header text); sortKey (store.sort.by it sorts by, where sortable);
 * align; minPx; defaultPx (fixed) or flex (fr share); priority (lower goes first when narrowing,
 * 99 never goes); text(t, fmt) the cell's text, where fmt = { title(t), bpm(t), key(t.key), dur(secs) }.
 * art, num and title are drawn by trackList.js, whose cells hold more than text.
 */
export const COLUMNS = {
  art: { id: "art", label: "", align: "left", minPx: 44, defaultPx: 44, priority: 99, fixed: true, text: () => "" },
  num: { id: "num", label: "#", align: "right", minPx: 28, defaultPx: 28, priority: 99, fixed: true, text: () => "" },
  title: { id: "title", label: "Title / Artist", sortKey: "title", align: "left", minPx: 160, flex: 2.2, priority: 99, text: (t, f) => f.title(t) },
  album: { id: "album", label: "Album", align: "left", minPx: 100, flex: 1.3, priority: 3, text: (t) => t.album || "" },
  bpm: { id: "bpm", label: "BPM", sortKey: "bpm", align: "left", minPx: 48, defaultPx: 64, priority: 99, text: (t, f) => f.bpm(t) },
  key: { id: "key", label: "Key", align: "left", minPx: 48, defaultPx: 72, priority: 99, text: (t, f) => f.key(t.key) },
  energy: { id: "energy", label: "Energy", sortKey: "energy", align: "left", minPx: 48, defaultPx: 72, priority: 2, text: (t) => (t.energy == null ? "" : String(t.energy)) },
  added: { id: "added", label: "Added", sortKey: "added", align: "left", minPx: 72, defaultPx: 92, priority: 1, text: (t) => dateOf(t.added) },
  duration: { id: "duration", label: "Time", align: "left", minPx: 44, defaultPx: 56, priority: 99, text: (t, f) => (t.duration_secs ? f.dur(t.duration_secs) : "") },
  actions: { id: "actions", label: "", align: "right", minPx: ACTIONS_ICONS_PX, defaultPx: ACTIONS_PX, priority: 99, fixed: true, text: () => "" },
};

const LIBRARY = ["art", "title", "album", "bpm", "key", "energy", "added", "duration", "actions"];
const NUMBERED = ["num", "title", "album", "bpm", "key", "energy", "duration", "actions"];

/** The column ids of each list, by listId. */
export const PRESETS = {
  library: LIBRARY,
  artist: LIBRARY,
  marked: LIBRARY,
  "wb-lib": LIBRARY.filter((id) => id !== "added"),
  queue: ["art", "title", "bpm", "key", "energy", "duration", "actions"],
  playlist: NUMBERED,
  "wb-pl": NUMBERED,
  album: NUMBERED.filter((id) => id !== "album"),
};

/** The columns of list `listId`, an unknown one gets the library's. */
export function columnsFor(listId) {
  return (PRESETS[listId] || PRESETS.library).map((id) => COLUMNS[id]);
}

const widthOf = (c, widths) => Math.min(MAX_PX, Math.max(c.minPx, widths[c.id] ?? c.defaultPx ?? c.minPx));

/** The actions column's width. */
const actionsPx = (icons) => (icons ? ACTIONS_ICONS_PX : ACTIONS_PX);

/**
 * The CSS grid-template-columns of `cols`: stored `widths` (id -> px) win, else a fixed column is
 * its default px and a flex one a share of the rest. A flex column with a stored width keeps its
 * share with that width as its floor, so the rows still fill the list. opts: handle (a drag handle
 * column first), icons (the actions column is narrow).
 */
export function gridTemplate(cols, widths = {}, { handle = false, icons = false } = {}) {
  const parts = cols.map((c) => {
    if (c.id === "actions") return actionsPx(icons) + "px";
    const px = widths[c.id] != null ? widthOf(c, widths) : c.minPx;
    if (c.flex) return "minmax(" + px + "px," + c.flex + "fr)";
    return (widths[c.id] != null ? px : c.defaultPx) + "px";
  });
  return (handle ? [HANDLE_PX + "px", ...parts] : parts).join(" ");
}

/** What `cols` need, in px, with the stored widths (and the handle column, and narrow actions, when asked). */
function needed(cols, widths, { handle = false, icons = false } = {}) {
  const sum = cols.reduce((s, c) => s + (c.id === "actions" ? actionsPx(icons) : widthOf(c, widths)), 0);
  const n = cols.length + (handle ? 1 : 0);
  return sum + (handle ? HANDLE_PX : 0) + GAP_PX * (n - 1) + PAD_PX;
}

/**
 * The columns of `cols` that fit `containerPx`: while they do not, the one that goes first (added,
 * then energy, then album) is dropped. Never drops the others: narrower than that is compact.
 * opts as for gridTemplate.
 */
export function visibleColumns(cols, containerPx, widths = {}, opts = {}) {
  let out = cols.slice();
  while (needed(out, widths, opts) > containerPx) {
    const drop = out.filter((c) => c.priority < 99).sort((a, b) => a.priority - b.priority)[0];
    if (!drop) break;
    out = out.filter((c) => c !== drop);
  }
  return out;
}

/** `widths` with column `id` at `px` (rounded, between its minimum and MAX_PX). An unknown column changes nothing. */
export function resize(widths, id, px) {
  const c = COLUMNS[id];
  if (!c) return { ...widths };
  return { ...widths, [id]: Math.round(Math.max(c.minPx, Math.min(MAX_PX, px))) };
}

/** `widths` without column `id`: it is back to its default. */
export function resetWidth(widths, id) {
  const { [id]: _gone, ...rest } = widths;
  return rest;
}

/** Stored widths as an object. Anything that is not an object of positive numbers is dropped. */
export function parseWidths(raw) {
  let v;
  try {
    v = JSON.parse(raw);
  } catch {
    return {};
  }
  if (!v || typeof v !== "object" || Array.isArray(v)) return {};
  const out = {};
  for (const [id, px] of Object.entries(v)) {
    if (typeof px === "number" && Number.isFinite(px) && px > 0) out[id] = Math.min(MAX_PX, Math.round(px));
  }
  return out;
}

export const serializeWidths = (widths) => JSON.stringify(widths);

/** The storage key of list `listId`'s widths. */
export const widthsKey = (listId) => "mdma.tracklist.widths." + listId;

/** aria-sort of the header for `sortKey`, given store.sort. */
export function ariaSort(sortKey, sort) {
  if (sort.by !== sortKey) return "none";
  return sort.dir === "asc" ? "ascending" : "descending";
}

/**
 * Where a row dragged from index `from` lands when dropped at `pointerY`: the index in the result
 * (logic.reorder's splice semantics). `midpoints` are the vertical centres of all rows, the dragged one too.
 */
export function dropIndex(pointerY, midpoints, from) {
  if (!midpoints.length) return from;
  const slot = midpoints.filter((m) => m < pointerY).length; // the drop goes before row `slot`
  return slot > from ? slot - 1 : slot;
}

/** Whether a list can be reordered now: not while filtered, and not with fewer than two rows. */
export const reorderAllowed = ({ count, filtered }) => count > 1 && !filtered;

/**
 * What a drag or step from row place `from` to row place `to` asks the list's owner for: the rows'
 * own indexes (`at`, their place in the whole list), never the place on screen or the hash (a
 * track may be in a list twice). A row without `at` is at its place.
 */
export const moveTargets = (rows, from, to) => [rows[from]?.at ?? from, rows[to]?.at ?? to];

/** Which edge of row `to` the drop line sits on for a row dragged from `from`: below it going down, above it going up, none for no move. */
export const dropEdge = (from, to) => (to === from ? null : to > from ? "bottom" : "top");

/** The row place Alt+Up (-1) / Alt+Down (1) moves the row at `at` to, or null at the ends of a list of `count`. */
export function stepTarget(at, step, count) {
  const to = at + step;
  return to < 0 || to >= count ? null : to;
}

/** The bpm, key and energy line a compact row shows under the title ("120 · 8A · E7"). */
export function techLine(t, fmt) {
  return [fmt.bpm(t), fmt.key(t.key), t.energy == null ? "" : "E" + t.energy].filter(Boolean).join(" · ");
}

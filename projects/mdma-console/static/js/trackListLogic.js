// The pure side of the unified track list (trackList.js): which columns each list has, how wide
// they are, which of them fit, where a drag drops. No DOM and no storage here (storage is injected
// by the caller as { get, set }); trackList.js is the thin UI over it.

/** Below this container width (px) a list is compact: lead, title and actions only. The single source: trackList.js toggles .compact from it. */
export const COMPACT_PX = 640;
/** Column gap and row padding (px), as app.css draws them: what visibleColumns counts. */
const GAP_PX = 12;
const PAD_PX = 16;
/** No column can be dragged (or stored) wider than this. */
export const MAX_PX = 800;

/** Whether a list `containerPx` wide is compact. An unmeasured list (0) is not. */
export const isCompact = (containerPx) => containerPx > 0 && containerPx < COMPACT_PX;

/**
 * A windowed track row's height (app.css `.trows.windowed > li`), one per layout: its padding (6px above
 * and below) and its lines, in rem at the body's line-height 1.5: the title (1rem), one line wide and two
 * compact, where it may wrap (its clamp), and the sub line (.875rem). Never under the wide row's 60px,
 * `.trow`'s min-height. Made from the root font size (`remPx`), so a larger text size makes taller rows
 * rather than clipped ones: 60px wide and 81px compact at 16px.
 */
const ROW_PAD_PX = 12;
const ROW_MIN_PX = 60;
const TITLE_LINE_REM = 1.5;
const SUB_LINE_REM = 0.875 * 1.5;
/** @param {boolean} compact @param {number} remPx @returns {number} */
export const rowPx = (compact, remPx) => Math.max(ROW_MIN_PX, Math.ceil(ROW_PAD_PX + remPx * ((compact ? 2 : 1) * TITLE_LINE_REM + SUB_LINE_REM)));

/**
 * The actions column's width: room for the buttons a row always shows, 40px each (.more-btn) with a
 * 2px gap: the heart and more, so two. A list whose rows add a button of their own (opts.end, the
 * workbench's tool) has three. The quick buttons and the preview button overlay the title (app.css .qas),
 * they reserve nothing. The one source of the actions column's width.
 */
const BUTTON_PX = 40;
const BUTTON_GAP_PX = 2;
const ALWAYS_BUTTONS = 2;
const actionsWidth = (buttons) => buttons * BUTTON_PX + (buttons - 1) * BUTTON_GAP_PX;
const ACTIONS_PX = actionsWidth(ALWAYS_BUTTONS);
const HANDLE_PX = 28;

/** The actions column's width for rows that add an `end` button (`hasEnd`) or not. */
export const actionsPxFor = (hasEnd) => actionsWidth(ALWAYS_BUTTONS + (hasEnd ? 1 : 0));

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
  title: { id: "title", label: "Title / Artist", sortKey: "title", align: "left", minPx: 160, flex: true, priority: 99, text: (t, f) => f.title(t) },
  album: { id: "album", label: "Album", align: "left", minPx: 100, defaultPx: 140, priority: 3, text: (t) => t.album || "" },
  bpm: { id: "bpm", label: "BPM", sortKey: "bpm", align: "left", minPx: 48, defaultPx: 64, priority: 99, text: (t, f) => f.bpm(t) },
  key: { id: "key", label: "Key", align: "left", minPx: 48, defaultPx: 72, priority: 99, text: (t, f) => f.key(t.key) },
  energy: { id: "energy", label: "Energy", sortKey: "energy", align: "left", minPx: 48, defaultPx: 72, priority: 2, text: (t) => (t.energy == null ? "" : String(t.energy)) },
  added: { id: "added", label: "Added", sortKey: "added", align: "left", minPx: 72, defaultPx: 92, priority: 1, text: (t) => dateOf(t.added) },
  duration: { id: "duration", label: "Time", align: "left", minPx: 44, defaultPx: 56, priority: 99, text: (t, f) => (t.duration_secs ? f.dur(t.duration_secs) : "") },
  actions: { id: "actions", label: "", align: "right", priority: 99, fixed: true, text: () => "" },
};

const LIBRARY = ["art", "title", "album", "bpm", "key", "energy", "added", "duration", "actions"];
/** Up next, and Recently played below it: a track in a list of its own order, with no album or added column. */
const QUEUED = ["art", "title", "bpm", "key", "energy", "duration", "actions"];
const NUMBERED = ["num", "title", "album", "bpm", "key", "energy", "duration", "actions"];

/** The column ids of each list, by listId. */
export const PRESETS = {
  library: LIBRARY,
  artist: LIBRARY,
  marked: LIBRARY,
  "wb-lib": LIBRARY.filter((id) => id !== "added"),
  queue: QUEUED,
  history: QUEUED,
  playlist: NUMBERED,
  "wb-pl": NUMBERED,
  album: NUMBERED.filter((id) => id !== "album"),
};

/** The columns of list `listId`, an unknown one gets the library's. */
export function columnsFor(listId) {
  return (PRESETS[listId] || PRESETS.library).map((id) => COLUMNS[id]);
}

// A flexible column (title) has no stored width: it is what the others leave, never less than minPx.
const widthOf = (c, widths) => (c.flex ? c.minPx : Math.min(MAX_PX, Math.max(c.minPx, widths[c.id] ?? c.defaultPx ?? c.minPx)));

/**
 * The CSS grid-template-columns of `cols`: title is the one flexible track (at least its minimum,
 * it takes all the slack), every other column an exact px width (stored `widths` (id -> px) win,
 * else its default) and actions a fixed one. opts: handle (a drag handle column first), actionsPx
 * (the actions column's width, actionsPxFor(hasEnd)). A share (fr) on any other column made a
 * divider repel or attract: a drag only set the share's floor.
 */
export function gridTemplate(cols, widths = {}, { handle = false, actionsPx = ACTIONS_PX } = {}) {
  const parts = cols.map((c) => {
    if (c.id === "actions") return actionsPx + "px";
    if (c.flex) return "minmax(" + c.minPx + "px,1fr)";
    return widthOf(c, widths) + "px";
  });
  return (handle ? [HANDLE_PX + "px", ...parts] : parts).join(" ");
}

/** What `cols` need, in px, with the stored widths (and the handle column, and the actions width, when asked). */
function needed(cols, widths, { handle = false, actionsPx = ACTIONS_PX } = {}) {
  const sum = cols.reduce((s, c) => s + (c.id === "actions" ? actionsPx : widthOf(c, widths)), 0);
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

/** The column a divider right of `id` trades room with: the next of `cols` (the shown ones), unless it is fixed (art, num, actions) or there is none. */
export function tradePartner(cols, id) {
  const i = cols.findIndex((c) => c.id === id);
  const next = i < 0 ? null : cols[i + 1];
  return next && !next.fixed && next.id !== "actions" ? next.id : null;
}

/**
 * `widths` after dragging the divider between `aId` (left) and `bId` (right) by `dx` px: A gets +dx
 * and B -dx, so the divider follows the pointer 1:1 and nothing else moves. `aPx` and `bPx` are their
 * widths when the drag began (never the current ones: that would accumulate). dx is rounded and
 * clamped so that neither goes below its minimum nor A or B past MAX_PX; the divider then stops.
 * Title is flexible: its width is what is left, so it is never stored, it just gives or takes the room.
 * It is only ever A: it follows art or num, which have no divider (tradePartner never returns it).
 */
export function tradeWidths(widths, aId, aPx, bId, bPx, dx) {
  const [a, b] = [COLUMNS[aId], COLUMNS[bId]];
  if (!a || !b) return { ...widths };
  const lo = Math.max(a.minPx - aPx, bPx - MAX_PX);
  const hi = Math.min((a.flex ? Infinity : MAX_PX) - aPx, bPx - b.minPx);
  const d = lo > hi ? 0 : Math.max(lo, Math.min(hi, Math.round(dx)));
  const out = { ...widths };
  if (!a.flex) out[aId] = aPx + d;
  out[bId] = bPx - d;
  return out;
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
export const widthsKey = (listId) => "mdma.tracklist.widths.v2." + listId; // v2: widths saved by the flex-floor model are not read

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

/**
 * The row place Alt+Up (-1) / Alt+Down (1) moves the row at `at` to: null above the first row, and below
 * the row that is `last`.
 * @param {{ at: number, last: boolean }} row
 * @param {number} step
 */
export function stepTarget({ at, last }, step) {
  if (step < 0 ? at === 0 : last) return null;
  return at + step;
}

/** The bpm, key and energy line a compact row shows under the title ("120 · 8A · E7"). */
export function techLine(t, fmt) {
  return [fmt.bpm(t), fmt.key(t.key), t.energy == null ? "" : "E" + t.energy].filter(Boolean).join(" · ");
}

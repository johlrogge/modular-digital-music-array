// Up next on utsikt (#274, ADR-068, ADR-071): one model with two views. The full player's `[data-queue]`
// panels (S1) and the `#/queue` view (S2) are each a root of it, with its own UI state and its own view
// function (panelView, queueView); their rows are trackRow.ts's, keyed `hash#nth`. A state, a pure update,
// pure views; the edits, the menu, the confirm, the queue and mark requests and the editor are effects,
// as data, and `upNextPanel` and `upNextView` run them. Every edit goes through actions.editQueue(expect,
// next, label): `expect` is the Up next the rows were drawn from (a menu's, the one it was opened on), and
// `next` is made by index (logic.js), since a track may be queued twice. queue.js feeds every mounted root
// from one snapshot of the store on the player, queue, tracks, notation and marks events, and Clear's clicks.
//
// The view narrows (`Narrow`: all, the rows matching a search or filter, or none when the search failed);
// a panel's dispatch type cannot carry a narrowing. While narrowed, reordering is off. A row is found on
// the page by its queue index (`li[data-at]`), never by its order among the drawn rows.
//
// A drag on a row's handle reorders, as utsikt's README "Drag to reorder" does it, but the rows' heights
// are read as the drag begins (and again when the drawn rows change under it), not watched: a watch on
// every row made each new row's first size report a second draw of every edit. The drop place is worked
// out from them and the pointer, never stored; the dragged row is a gesture (Esc cancels it), the panel's
// scroller scrolls near its edges (the view's page, near the window's: utsikt's `scrolls: "page"`), and the
// row moves on letting go.
//
// The drawn rows are in the state, worked out by `update` (rowsOf): a row stays the same object until
// something it shows changes, and the list it is drawn in too (listOf), so a one-row change draws that
// row alone (trackRow's memo, utsikt's "Big lists: keep rows stable").
//
// The header is columnHead.ts's, with its column resizers (utsikt's separator); the widths are kept as
// trackList.js keeps them.
//
// The focus is the state's (utsikt's "Focus from the state"): a row key gives `row-step`, `update` moves
// the Tab stop and counts the ask, and the row it went to carries the count (RowIn.focusAsk), so the draw
// focuses it and scrolls it into view. Only a step's row carries it, so no redraw, and no row taking the
// Tab stop because the one before went away, moves the focus. A step down past the drawn page draws the
// next one and asks once it is drawn, since utsikt focuses no row a draw creates; End goes to the last
// drawn row. Not here yet: windowed rows (S2.3).
import { type Dispatch, start, type Step } from "./ui/app.js";
import { type HostDocument, renderer } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { note, sleeve } from "./listViews.js";
import { MOVE_ITEMS } from "./trackList.js";
import { plural } from "./format.js";
import { isIdle, LIKED, moveToNext, placeholderTrack, removeAt, reorder, trackTitle } from "./logic.js";
import { actionsPxFor, columnsFor, gridTemplate, isCompact, reorderAllowed, serializeWidths, stepTarget, visibleColumns, widthsKey } from "./trackListLogic.js";
import { type ColAct, type Cols, colsUpdate, columnHead, emptyCols } from "./columnHead.js";
import {
  type ListCtx,
  type QuickId,
  type ListAct,
  type RowAct,
  type RowIn,
  type RowKey,
  type RowMarks,
  rowIn,
  rowKeys,
  type RowPlayer,
  type RowStep,
  type Drag,
  dragBegan,
  dropAt,
  type Swipe,
  swipeBegan,
  swipeEnd,
  swipeMoved,
  swipeIsScroll,
  swipeListOn,
  swipeRow,
  swipeScrolls,
  swipeGate,
  swipeShown,
  stable,
  stableRow,
  trackRow,
  withMarks,
} from "./trackRow.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** How many rows are drawn at first, and how many more each time the end of the list comes into view. */
export const PAGE = 60;
/** The list's preset (trackListLogic.js) and the key its column widths are kept under. */
export const LIST_ID = "queue";
/** Over this many songs, Clear asks first. */
export const CLEAR_ASKS_OVER = 5;
const REORDER_HINT = "Reordering is off while filtered";
/** How near the panel's top or bottom a drag scrolls it, in px (trackList.js's drag: 56). */
const AUTOSCROLL_EDGE = 56;
/** Up next's swipe: to the left, it removes the row. */
const QUICK = { label: "Remove", icon: "trash", dir: "left" } as const;

/** What the panel reads from the store: queue.js reads it on each event. */
export interface Synced {
  /** Up next, as the store has it: the rows are drawn from it. The store replaces it on a change, never edits it. */
  readonly queue: readonly string[];
  readonly player: RowPlayer;
  /**
   * The catalogue, as the store has it: a marks event edits it in place, so each sync works the rows out
   * from it again (update). A hash it lacks is drawn as a placeholder.
   */
  readonly tracks: ReadonlyMap<string, ApiTrack>;
  /** The node's macro marks, in key order. */
  readonly macros: readonly string[];
  /** The key notation the Key cells are written in: a change of it draws them anew. */
  readonly notation: string;
}

/** Where a root of Up next is drawn: a full player's panel, or the `#/queue` view. */
export type Place = "panel" | "view";

/**
 * What the view shows of Up next: all of it, the rows whose track is in `set` (the server's answer to
 * the view's search and filters, narrow.js matchSet), or none, when the search failed.
 */
export type Narrow =
  | { readonly kind: "all" }
  | { readonly kind: "matched"; readonly set: ReadonlySet<string> }
  | { readonly kind: "failed" };

const ALL: Narrow = Object.freeze({ kind: "all" });

/** The Narrow of narrow.js's narrowedView state: on failure no rows, never the unnarrowed ones. */
export function narrowOf(state: { readonly kind: string; readonly data?: unknown }): Narrow {
  if (state.kind === "failed") return { kind: "failed" };
  if (state.kind === "matched") return { kind: "matched", set: state.data as ReadonlySet<string> };
  return ALL;
}

/** Whether `a` and `b` show the same rows: the same kind, and for a match, the same answer. */
const sameNarrow = (a: Narrow, b: Narrow) => a.kind === b.kind && (a.kind !== "matched" || a.set === (b as typeof a).set);

/** Whether `s` shows only some of Up next: reordering is off then. */
const narrowed = (s: Pick<State, "narrow">) => s.narrow.kind !== "all";

export interface State extends Synced {
  readonly place: Place;
  /** The list's width, from utsikt's watch; 0 until it is measured (not compact, every column). */
  readonly width: number;
  /** The header's columns: their widths as the user left them, as drawn, and a resize under way. */
  readonly cols: Cols;
  /** What the view shows of Up next; a panel shows all of it. */
  readonly narrow: Narrow;
  /** How many rows are drawn at most. */
  readonly shown: number;
  /**
   * The keys of the drawn rows, in order (withKeys): worked out once for each Up next, narrowing and
   * `shown`. A key counts the copies of its track before it in the whole Up next, so a row keeps its
   * key whatever the narrowing leaves out.
   */
  readonly keys: readonly RowKey[];
  /** The queue index of each drawn row, in the order of `keys`. */
  readonly ats: readonly number[];
  /** How many rows of Up next the narrowing shows, drawn or not: all of them while it is off. */
  readonly matched: number;
  /** The track whose cover failed to load in Now playing: its placeholder is drawn. */
  readonly nowCoverFailed: string | null;
  /** The row in the Tab order; the first one when none, or when it is gone. */
  readonly tabStop: RowKey | null;
  /** The row a key last stepped to, while it is the Tab stop: it alone carries the focus ask. */
  readonly stepped: RowKey | null;
  /** How many times a step asked for the focus: the token the stepped row carries (RowIn.focusAsk). */
  readonly asked: number;
  /** The row whose menu is open. */
  readonly open: RowKey | null;
  /** The quick buttons whose request is out, by row. */
  readonly busy: Readonly<Record<RowKey, readonly QuickId[]>>;
  /** The rows whose cover failed to load: their placeholder is drawn. */
  readonly coverFailed: readonly RowKey[];
  readonly swipe: Swipe | null;
  /** A swipe or a drag just ended: the click the browser may give after it is not a tap, until the next press. */
  readonly settling: boolean;
  /** A drag of a row to a new place, on its handle. */
  readonly drag: Drag | null;
  /** The drawn rows' heights, by key, read as a drag begins and while it lasts (`measure`), for its drop place. */
  readonly heights: Readonly<Record<RowKey, number>>;
  /**
   * The drawn rows, worked out from the rest by `update` (rowsOf): a row is the same object as in the
   * state before unless something it shows changed, so the draw skips it (trackRow's memo).
   */
  readonly rows: readonly RowIn[];
  /** How the rows are drawn (listOf): the same object while nothing in it changed, or every row is drawn anew. */
  readonly ctx: ListCtx;
}

/** A move in a row's menu: an Up next edit, as data. */
export interface MenuEntry {
  readonly icon: string;
  readonly label: string;
  readonly act: Action;
}

/** What the view's root is given and gives, beyond a panel's: the narrowing, the header, Now playing's cover. */
export type ViewAction =
  | Action
  | ColAct
  | { readonly type: "narrowed"; readonly narrow: Narrow }
  /** The filter bar's Show all. */
  | { readonly type: "show-all" }
  | { readonly type: "now-cover-failed"; readonly hash: string };

/** What a panel's root is given: no narrowing. */
export type PanelAction = Action;

export type Action =
  | RowAct
  | ListAct
  | ({ readonly type: "synced" } & Synced)
  | { readonly type: "resized"; readonly width: number }
  | { readonly type: "more" }
  /** The drawn rows' heights (their li's border box), by key, read for a drag. */
  | { readonly type: "rows-measured"; readonly heights: Readonly<Record<RowKey, number>>; readonly when: "now" | "drawn" }
  | { readonly type: "menu-closed"; readonly key: RowKey }
  /** A submenu (Set energy, Add to playlist) opened at the row, in the place of its menu: the row is open again. */
  | { readonly type: "menu-reopened"; readonly key: RowKey }
  | { readonly type: "quick-done"; readonly key: RowKey; readonly quick: QuickId }
  /** The row a step went to is drawn now: its focus is asked for (the `focus-drawn` effect). */
  | { readonly type: "focus-asked" }
  /** The panel scrolled by `by` px under a drag (utsikt's autoscroll). */
  | { readonly type: "drag-scrolled"; readonly by: number }
  /** Clear was pressed, with Up next as it is then. */
  | { readonly type: "clear"; readonly queue: readonly string[] }
  | { readonly type: "clear-confirmed"; readonly queue: readonly string[] }
  /** The edits of a row's menu, on the Up next (`expect`) it was opened on. */
  | { readonly type: "remove"; readonly expect: readonly string[]; readonly at: number }
  | { readonly type: "move-to-next"; readonly expect: readonly string[]; readonly at: number }
  | { readonly type: "move"; readonly expect: readonly string[]; readonly from: number; readonly to: number };

/** What the panel asks of the world: Up next edits, the confirm, the menu, and what a row asks for its track. */
export type Effect =
  | { readonly type: "edit"; readonly expect: readonly string[]; readonly next: readonly string[]; readonly label: string }
  | { readonly type: "confirm"; readonly title: string; readonly text: string; readonly ok: string; readonly yes: Action }
  | { readonly type: "menu"; readonly key: RowKey; readonly at: number; readonly compact: boolean; readonly track: ApiTrack; readonly extra: readonly MenuEntry[] }
  /** A quick button's or a key's Play now, Queue next or Queue last; `busy` when its button shows it waits. */
  | { readonly type: "queue"; readonly key: RowKey; readonly quick: QuickId; readonly track: ApiTrack; readonly busy: boolean }
  | { readonly type: "mark"; readonly track: ApiTrack; readonly mark: string; readonly on: boolean }
  | { readonly type: "preview"; readonly track: ApiTrack }
  | { readonly type: "editor"; readonly key: RowKey; readonly track: ApiTrack }
  /** Ask for the stepped row's focus once the next draw has drawn it (`focus-asked`). */
  | { readonly type: "focus-drawn" }
  /** Read the drawn rows' heights for a drag: `now`, as drawn, or once the next draw has `drawn` the rows the state holds. */
  | { readonly type: "measure"; readonly when: "now" | "drawn" }
  /** Keep the columns' widths (trackListLogic.js widthsKey). */
  | { readonly type: "save-widths"; readonly widths: Readonly<Record<string, number>> }
  /** Clear the view's search and filters. */
  | { readonly type: "show-all" };

export function initial(synced: Synced, widths: Readonly<Record<string, number>>, place: Place = "panel"): Step<State, Effect> {
  const state: Omit<State, "rows" | "ctx"> = withKeys({
    ...synced,
    place,
    width: 0,
    cols: emptyCols(widths),
    narrow: ALL,
    shown: PAGE,
    tabStop: null,
    stepped: null,
    asked: 0,
    open: null,
    busy: {},
    coverFailed: [],
    swipe: null,
    settling: false,
    drag: null,
    heights: {},
    keys: [],
    ats: [],
    matched: 0,
    nowCoverFailed: null,
  });
  return { state: derived({ ...state, rows: [], ctx: listOf(state, null) }, null, true), effects: [] };
}

const none = (state: State): Step<State, Effect> => ({ state, effects: [] });
const doing = (state: State, ...effects: Effect[]): Step<State, Effect> => ({ state, effects });

/** The track drawn for `hash`: the catalogue's, or a placeholder. */
const trackOf = (s: Synced, hash: string): ApiTrack => s.tracks.get(hash) ?? placeholderTrack(hash);
const titleAt = (s: Synced, queue: readonly string[], at: number) => trackTitle(trackOf(s, queue[at]!));

/** The edits of the row at `at` of `queue`, each with the sentence its Undo toast says. */
const removeEdit = (s: Synced, queue: readonly string[], at: number): Effect => ({
  type: "edit",
  expect: queue,
  next: removeAt(queue.slice(), at),
  label: 'Removed "' + titleAt(s, queue, at) + '"',
});
const moveEdit = (s: Synced, queue: readonly string[], from: number, to: number): Effect => ({
  type: "edit",
  expect: queue,
  next: reorder(queue.slice(), from, to),
  label: 'Moved "' + titleAt(s, queue, from) + '"',
});

/** What Clear asks before it clears `count` songs, or null when it clears at once. */
export function clearAsk(count: number): { readonly title: string; readonly text: string; readonly ok: string } | null {
  if (count <= CLEAR_ASKS_OVER) return null;
  return { title: "Clear Up next?", text: "This removes " + plural(count, "song") + " from Up next.", ok: "Clear" };
}

/** An Up next edit, and the sentence its Undo toast says. */
export type Edit = Extract<Effect, { readonly type: "edit" }>;

/** The edit that clears `queue`: the panels' Clear and the queue view's (queue.js). */
export const clearEdit = (queue: readonly string[]): Edit => ({ type: "edit", expect: queue, next: [], label: "Cleared Up next" });

/** The Up next edits a row's menu offers, after the track's own items: Move to next, Remove, and the moves a step up or down. */
export function menuEntries(queue: readonly string[], at: number, filtered: boolean): MenuEntry[] {
  const expect = queue;
  const steps = reorderAllowed({ count: queue.length, filtered })
    ? (MOVE_ITEMS as [number, string, string][]).flatMap(([step, icon, label]) => {
      const to = stepTarget({ at, last: at === queue.length - 1 }, step);
      return to === null ? [] : [{ icon, label, act: { type: "move", expect, from: at, to } as const }];
    })
    : [];
  return [
    ...(at > 0 ? [{ icon: "next-up", label: "Move to next", act: { type: "move-to-next", expect, at } as const }] : []),
    { icon: "trash", label: "Remove from Up next", act: { type: "remove", expect, at } },
    ...steps,
  ];
}

/**
 * What `action` makes of `state`, with the drawn rows and the list worked out again for the new state: each
 * row the same object as before unless what it shows changed.
 */
export function update(state: State, action: ViewAction): Step<State, Effect> {
  const step = act(state, action);
  if (step.state === state) return step;
  // A sync may bring a new catalogue copy of any queued track: every drawn row is worked out from it again.
  const fresh = action.type === "synced";
  return { state: derived(step.state, state, fresh), effects: step.effects };
}

/** The list the rows of `s` are drawn in: `was` while nothing in it changed. */
function listOf(s: Omit<State, "rows" | "ctx">, was: ListCtx | null): ListCtx {
  const n = s.queue.length;
  return stable(was ?? undefined, {
    columns: columnsOf(s).shown.map((c: { id: string }) => c.id),
    compact: isCompact(s.width),
    reorder: { enabled: reorderAllowed({ count: n, filtered: narrowed(s) }), hint: REORDER_HINT },
    previews: false,
    quick: QUICK,
    macros: s.macros,
    dragging: s.drag !== null,
    // What the rows' moves read of the swipe: only the swiped row's changes as the finger moves.
    swipe: swipeGate(s.swipe),
  });
}

/** `next`, or `prev` when it holds the same rows: a state whose rows didn't change keeps its array. */
const sameRows = (prev: readonly RowIn[], next: readonly RowIn[]) =>
  prev.length === next.length && next.every((r, i) => r === prev[i]) ? prev : next;

/**
 * The rows `s` draws, from the rows of `was`, the state before. `fresh`: worked out from the tracks and the
 * player again, as after a sync; otherwise, while the same rows are drawn, only what the list's state marks
 * on them (the Tab stop, the open menu, a swipe, a drag) is. The list's length is in no row but the old
 * and the new last one (RowIn.last), so a song queued last draws only those; a row's index is in its data, so
 * an insert or a remove draws again every drawn row after it.
 */
function rowsOf(s: State, was: State | null, fresh: boolean): readonly RowIn[] {
  const keys = s.keys;
  const drawn = keys.length;
  const stop = s.tabStop !== null && keys.includes(s.tabStop) ? s.tabStop : keys[0];
  const to = s.drag ? landing(keys, s.heights, s.drag) : -1;
  const swiped = swipeRow(s.swipe);
  // `i` is a row's place among the drawn rows; `at`, its queue index (they differ while narrowed).
  const marks = (key: RowKey, i: number): RowMarks => ({
    tabStop: key === stop,
    focusAsk: key === stop && key === s.stepped ? s.asked : null,
    open: s.open === key,
    busy: s.busy[key] ?? [],
    swipe: swiped === key ? swipeShown(s.swipe) : null,
    dragging: s.drag?.key === key,
    drop: i === to,
  });
  const prev = was?.rows ?? [];
  if (!fresh && was && was.keys === s.keys && was.coverFailed === s.coverFailed && prev.length === drawn) {
    return sameRows(prev, prev.map((r, i) => withMarks(r, marks(r.key, i))));
  }
  const before = new Map(prev.map((r) => [r.key, r]));
  const rows = keys.map((key, i) => {
    const at = s.ats[i]!;
    const hash = s.queue[at]!;
    const how = { sub: "artist", markCurrent: false, number: "", last: at === s.queue.length - 1, coverFailed: s.coverFailed.includes(key), ...marks(key, i) } as const;
    return stableRow(before.get(key), rowIn(trackOf(s, hash), key, at, how, s.player, s.tracks.get(hash)));
  });
  return sameRows(prev, rows);
}

/** `s` with its rows and list worked out from the rest of it (`was`, the state before, for the objects to keep). */
function derived(s: State, was: State | null, fresh: boolean): State {
  const ctx = listOf(s, was?.ctx ?? null);
  const rows = rowsOf(s, was, fresh);
  return rows === s.rows && ctx === s.ctx ? s : { ...s, rows, ctx };
}

/** The drag ended: its heights go with it, and, as after a swipe, the click the browser may give after it is ignored until the next press. */
const dragEnded = (s: State): State => ({ ...s, drag: null, settling: true, heights: {} });

/** The drawn rows changed under a drag: they are measured once drawn. */
const MEASURE_DRAWN: Effect = { type: "measure", when: "drawn" };

/** Where the drag lands among the drawn rows `keys` by their heights: where it was until every one is measured. */
function landing(keys: readonly RowKey[], heights: State["heights"], drag: Drag): number {
  return keys.every((k) => heights[k] !== undefined) ? dropAt(keys, heights, drag) : keys.indexOf(drag.key);
}

/** `s` with the next page of rows drawn: PAGE more of those the narrowing shows. */
const nextPage = (s: State): State => withKeys({ ...s, shown: Math.min(s.matched, s.shown) + PAGE });

/**
 * A key's step from the drawn row `from` by `by`, clamped to the drawn rows: Home and End go to the first
 * and the last drawn row (drawing every row up to Up next's last waits for windowed rows, S2.3). A row
 * drawn now takes the Tab stop and the ask at once; a step down from the last drawn row, while the
 * narrowing shows more, draws the next page, and the ask waits for that draw.
 */
function stepTo(state: State, from: RowKey, by: RowStep): Step<State, Effect> {
  const at = state.keys.indexOf(from);
  if (at < 0) return none(state);
  const last = state.keys.length - 1;
  if (by === 1 && at === last && state.matched > state.keys.length) {
    const next = nextPage(state);
    const key = next.keys[at + 1]!;
    const drawn: Effect = { type: "focus-drawn" };
    return doing({ ...next, tabStop: key, stepped: key }, ...(state.drag ? [drawn, MEASURE_DRAWN] : [drawn]));
  }
  const to = by === "first" ? 0 : by === "last" ? last : Math.max(0, Math.min(last, at + by));
  const key = state.keys[to]!;
  return none({ ...state, tabStop: key, stepped: key, asked: state.asked + 1 });
}

type Keyed = Pick<State, "queue" | "shown" | "narrow" | "keys" | "ats" | "matched">;

/**
 * `s` with the rows it draws: the first `shown` of Up next, or while narrowed the first `shown` of those
 * its narrowing shows (a pass over all of Up next, only then), each keyed as in the whole Up next.
 */
function withKeys<S extends Keyed>(s: S): S {
  const n = s.queue.length;
  if (s.narrow.kind === "all") {
    const drawn = Math.min(n, s.shown);
    return { ...s, keys: rowKeys(s.queue.slice(0, drawn)), ats: Array.from({ length: drawn }, (_, i) => i), matched: n };
  }
  if (s.narrow.kind === "failed") return { ...s, keys: [], ats: [], matched: 0 };
  const set = s.narrow.set;
  const all = rowKeys(s.queue);
  const ats: number[] = [];
  s.queue.forEach((hash, at) => set.has(hash) && ats.push(at));
  const drawn = ats.slice(0, s.shown);
  return { ...s, keys: drawn.map((at) => all[at]!), ats: drawn, matched: ats.length };
}

/**
 * `next`, whose drawn rows were worked out anew (withKeys), from `state`: a swipe or a drag of a row that
 * went away is over, and so is a drag once the rows are narrowed; anything else waits for its row to come
 * back or is drawn without it. A drag goes on over the rows drawn now, measured once they are.
 */
function rekeyed(state: State, next: State): Step<State, Effect> {
  const present = new Set(next.keys);
  const swiped = swipeRow(state.swipe);
  const swipe = swiped === null || present.has(swiped) ? state.swipe : null;
  if (!state.drag) return none({ ...next, swipe });
  return present.has(state.drag.key) && !narrowed(next) ? doing({ ...next, swipe }, MEASURE_DRAWN) : none(dragEnded({ ...next, swipe }));
}

function act(state: State, action: ViewAction): Step<State, Effect> {
  // The drawn rows' keys: an action comes from a drawn row, or names one. Its place among them, and its queue index.
  const keys = state.keys;
  const placeOf = (key: RowKey) => keys.indexOf(key);
  const atOf = (key: RowKey) => state.ats[placeOf(key)] ?? -1;
  switch (action.type) {
    case "synced": {
      const { type: _, ...synced } = action;
      return rekeyed(state, withKeys({ ...state, ...synced }));
    }
    case "narrowed":
      return sameNarrow(state.narrow, action.narrow) ? none(state) : rekeyed(state, withKeys({ ...state, narrow: action.narrow }));
    case "show-all":
      return doing(state, { type: "show-all" });
    case "now-cover-failed":
      return none(state.nowCoverFailed === action.hash ? state : { ...state, nowCoverFailed: action.hash });
    case "col-measured":
    case "col-resize-began":
    case "col-resize-moved":
    case "col-resize-ended":
    case "col-stepped":
    case "col-reset": {
      const { cols, save } = colsUpdate(state.cols, action, columnsOf(state).shown);
      if (cols === state.cols) return none(state);
      const next = { ...state, cols };
      return save ? doing(next, { type: "save-widths", widths: cols.widths }) : none(next);
    }
    case "drag-scrolled":
      return none(state.drag ? { ...state, drag: { ...state.drag, scroll: state.drag.scroll + action.by } } : state);
    case "row-drag-began":
      // A second pointer is ignored, and so is a list that can't be reordered now.
      if (state.drag || !reorderAllowed({ count: state.queue.length, filtered: narrowed(state) }) || atOf(action.key) < 0) return none(state);
      // The drop place reads the rows' heights, read now, before a quick release could come.
      return doing({ ...state, drag: dragBegan(action.key, action.pointerId, action.y) }, { type: "measure", when: "now" });
    case "list-pressed":
      return none(state.settling ? { ...state, settling: false } : state);
    case "row-drag-cancelled":
      return none(state.drag?.key === action.key ? dragEnded(state) : state);
    case "row-drag-moved":
    case "row-drag-ended":
    case "row-drag-dropped": {
      // Only the pointer that began the drag moves, drops or ends it.
      const drag = state.drag;
      if (drag?.pointerId !== action.pointerId) return none(state);
      if (action.type === "row-drag-moved") return none({ ...state, drag: { ...drag, y: action.y } });
      const next = dragEnded(state);
      if (action.type === "row-drag-dropped") return none(next);
      // The rows move only now, on letting go: moving a node lets go of its pointer. A drag lasts only while
      // nothing is narrowed, so the drawn rows are Up next's first ones, a row's place its queue index.
      const from = atOf(drag.key);
      const to = landing(keys, state.heights, { ...drag, y: action.y });
      return from < 0 || to < 0 || to === from ? none(next) : doing(next, moveEdit(state, state.queue, from, to));
    }
    case "resized": {
      // Another width may wrap the rows anew, or switch to the compact layout: a drag reads them again once drawn.
      const next = { ...state, width: action.width };
      return state.drag ? doing(next, MEASURE_DRAWN) : none(next);
    }
    case "more": {
      const next = nextPage(state);
      return state.drag ? doing(next, MEASURE_DRAWN) : none(next);
    }
    case "rows-measured": {
      // Heights only for a drag: one told after it ended is not kept.
      if (!state.drag) return none(state);
      const next = { ...state, heights: stable(state.heights, action.heights) };
      // A press may come before the draw of a sync: the rows the state holds are read again once drawn, once.
      const all = keys.every((k) => next.heights[k] !== undefined);
      return all || action.when === "drawn" ? none(next) : doing(next, MEASURE_DRAWN);
    }
    case "menu-reopened":
      return none(state.open === action.key || atOf(action.key) < 0 ? state : { ...state, open: action.key });
    case "menu-closed":
      return none(state.open === action.key ? { ...state, open: null } : state);
    case "quick-done": {
      const left = (state.busy[action.key] ?? []).filter((q) => q !== action.quick);
      const { [action.key]: _, ...rest } = state.busy;
      return none({ ...state, busy: left.length ? { ...rest, [action.key]: left } : rest });
    }
    case "clear": {
      const queue = action.queue;
      if (!queue.length) return none(state);
      const ask = clearAsk(queue.length);
      return ask ? doing(state, { type: "confirm", ...ask, yes: { type: "clear-confirmed", queue } }) : doing(state, clearEdit(queue));
    }
    case "clear-confirmed":
      return doing(state, clearEdit(action.queue));
    case "remove":
      return doing(state, removeEdit(state, action.expect, action.at));
    case "move-to-next":
      return doing(state, {
        type: "edit",
        expect: action.expect,
        next: moveToNext(action.expect.slice(), action.at),
        label: 'Moved "' + titleAt(state, action.expect, action.at) + '" to next',
      });
    case "move":
      return doing(state, moveEdit(state, action.expect, action.from, action.to));
    case "row-focus":
      // A click, or Tab: the Tab stop moves there, and no row carries a step's ask any more.
      return none(state.tabStop === action.key ? state : { ...state, tabStop: action.key, stepped: null });
    case "row-step":
      return stepTo(state, action.key, action.by);
    case "focus-asked":
      return none(state.stepped !== null && state.stepped === state.tabStop && keys.includes(state.stepped) ? { ...state, asked: state.asked + 1 } : state);
    case "row-cover-failed":
      return none(state.coverFailed.includes(action.key) ? state : { ...state, coverFailed: [...state.coverFailed, action.key] });
    case "list-touched":
      // A second finger is ignored until the first is up.
      return none(state.swipe ? state : { ...state, settling: false, swipe: swipeBegan(action.pointerId, action.x, action.y) });
    case "row-swipe-moved": {
      const swipe = state.swipe;
      // Only the finger that began the swipe moves it, only on the row that took it, and never a scroll.
      if (swipe?.pointerId !== action.pointerId || (swipe.by !== null && swipeRow(swipe) !== action.key)) return none(state);
      return none({ ...state, swipe: swipeMoved(swipe, action.key, action.x, action.y, QUICK.dir) });
    }
    case "list-swipe-ended": {
      const swipe = state.swipe;
      if (swipe?.pointerId !== action.pointerId) return none(state);
      const { commit, moved } = swipeEnd(swipe);
      const row = swipeRow(swipe);
      const at = row === null ? -1 : atOf(row);
      const next = { ...state, swipe: null, settling: moved };
      return commit && at >= 0 ? doing(next, removeEdit(state, state.queue, at)) : none(next);
    }
    case "list-swipe-moved": {
      // Nothing has the touch yet: one more down than across is a scroll, and no row takes it later.
      const swipe = state.swipe;
      if (swipe?.pointerId !== action.pointerId || swipe.by !== null) return none(state);
      return none(swipeIsScroll(swipe, action.x, action.y, QUICK.dir) ? { ...state, swipe: swipeScrolls(swipe) } : state);
    }
    case "list-swipe-dropped":
      return none(state.swipe?.pointerId === action.pointerId ? { ...state, swipe: null } : state);
  }
  // The rest act on a row's track.
  const at = atOf(action.key);
  if (at < 0) return none(state); // a row an earlier action drew away
  const track = trackOf(state, state.queue[at]!);
  const open = (): Step<State, Effect> =>
    doing({ ...state, open: action.key }, {
      type: "menu",
      key: action.key,
      at,
      compact: isCompact(state.width),
      track,
      extra: menuEntries(state.queue, at, narrowed(state)),
    });
  const queue = (quick: QuickId, busy: boolean): Step<State, Effect> => {
    const was = state.busy[action.key] ?? [];
    if (busy && was.includes(quick)) return none(state);
    const next = busy ? { ...state, busy: { ...state.busy, [action.key]: [...was, quick] } } : state;
    return doing(next, { type: "queue", key: action.key, quick, track, busy });
  };
  // What the row shows is what the heart and the mark keys act on.
  const flip = (mark: string): Step<State, Effect> => doing(state, { type: "mark", track, mark, on: !(track.marks ?? []).includes(mark) });
  switch (action.type) {
    case "row-open":
      // The click a browser gives after a swipe is the swipe's.
      return state.settling ? none({ ...state, settling: false }) : open();
    case "row-preview":
      return doing(state, { type: "preview", track });
    case "row-quick":
      return queue(action.quick, true);
    case "row-like":
      return flip(LIKED);
    case "row-key": {
      const act = action.act;
      switch (act.type) {
        case "open":
          return open();
        case "play-now":
          return queue("now", false);
        case "queue":
          return queue(act.which, false);
        case "preview":
          return doing(state, { type: "preview", track });
        case "edit":
          return doing(state, { type: "editor", key: action.key, track });
        case "mark":
          return flip(act.mark);
        case "move": // the row gives none while reordering is off; one given before a narrowing was drawn moves nothing
          return narrowed(state) ? none(state) : doing(state, moveEdit(state, state.queue, at, act.to));
        case "preview-step": // a preview row's; Up next has none
        case "repeat": // a held key that plays, previews, edits or marks does nothing again
          return none(state);
      }
    }
  }
  return none(state);
}

/* ------------------------------------------------------------ the view */

const v = viewsOf<ViewAction>();

/** The columns that fit the list, as trackList.js picks them: every one while unmeasured or compact. */
function columnsOf(s: Pick<State, "width" | "cols">) {
  const all = columnsFor(LIST_ID);
  const opts = { handle: true, actionsPx: actionsPxFor(false) };
  const widths = s.cols.widths;
  const shown = !s.width || isCompact(s.width) ? all : visibleColumns(all, s.width, widths, opts);
  return { shown, grid: gridTemplate(shown, widths, opts) as string };
}

/** The list's rows, under the header (hidden while compact), and its foot: the count, or the sentinel that draws more. */
function list(s: State): View<ViewAction> {
  const n = s.matched;
  const { shown, grid } = columnsOf(s);
  const compact = s.ctx.compact;
  const drawn = s.rows.length;
  const rows = s.rows.map((r) => trackRow(r, s.ctx));
  const more = drawn < n
    ? v("div", { key: drawn, class: "loadmore", watch: { shown: { type: "more" } } }, "Showing " + drawn + " of " + n + " · loading more…")
    : v("div", { class: "loadmore" }, plural(n, "track"));
  return v(
    "div",
    {
      class: "tlist has-handle" + (compact ? " compact" : ""),
      "data-list": LIST_ID,
      style: { "--tlist-cols": grid },
      watch: { resized: ({ width }) => (width === s.width ? null : { type: "resized", width }) },
      // The view is in a page that scrolls: a drag near the window's top or bottom scrolls the page
      // (utsikt's `scrolls: "page"`). The panel's scroller scrolls itself (panelView).
      autoscroll: s.place === "view" && s.drag ? { edge: AUTOSCROLL_EDGE, scrolled: (by) => ({ type: "drag-scrolled", by }), scrolls: "page" } : undefined,
    },
    columnHead<ViewAction>(shown, s.cols, { handle: true }),
    // The rows' list hears a swipe's press, moves and end (utsikt v0.18.1's recipe: a ul gives pointer events).
    v("ul", { class: "trows", on: swipeListOn(s.settling, s.swipe) }, rows),
    more,
  );
}

/** How many songs Up next holds: Ready while nothing plays, Next while something does. */
function countLabel(s: State): View<ViewAction> {
  const n = s.queue.length;
  return v("div", { class: "q-label" }, (isIdle(s.player) && n ? "Ready · " : "Next · ") + plural(n, "song"));
}

const nothingQueued = () => note<ViewAction>("Nothing queued", "Open any track and choose Queue next or Queue last.");

/** A full player's Up next: its count and its list, in the panel's scroller. */
export function panelView(s: State): View<ViewAction>[] {
  // The panel's scroller is drawn here (its root, [data-queue], is display:contents), so that it can
  // scroll itself near its edges while a drag lasts.
  const scroller = (...kids: View<ViewAction>[]): View<ViewAction>[] => [
    v("div", {
      class: "q-scroll",
      autoscroll: s.drag ? { edge: AUTOSCROLL_EDGE, scrolled: (by) => ({ type: "drag-scrolled", by }) } : undefined,
    }, ...kids),
  ];
  return scroller(countLabel(s), s.queue.length ? list(s) : nothingQueued());
}

/** What plays, above the view's Up next, while something does. */
function nowPlaying(s: State): View<ViewAction>[] {
  const hash = s.player.now;
  if (isIdle(s.player) || !hash) return [];
  const t = s.tracks.get(hash) ?? null;
  const cover = t?.cover_url && s.nowCoverFailed !== hash ? { src: t.cover_url, failed: { type: "now-cover-failed", hash } as const } : null;
  return [
    v("div", { class: "q-label" }, "Now playing"),
    v(
      "div",
      { class: "qnow" },
      sleeve<ViewAction>(t ? t.album || t.title || "?" : "?", cover),
      v("div", {}, v("div", { class: "t" }, trackTitle(t)), v("div", { class: "m" }, t?.artist ?? "")),
      v("span", { class: "eq", "aria-hidden": "true" }, v("i", {}), v("i", {}), v("i", {})),
    ),
  ];
}

/** The bar that says the view is narrowed, how much it shows, why reordering is off, and clears it. */
function filterBar(s: State): View<ViewAction> {
  return v(
    "div",
    { class: "qfilter", role: "status" },
    v(
      "div",
      { class: "msg" },
      "Showing " + s.matched + " of " + s.queue.length + " · filtered",
      v("span", { class: "sub" }, s.narrow.kind === "failed" ? "Search failed, nothing shown" : REORDER_HINT),
    ),
    v("button", { type: "button", class: "btn ghost", on: { click: { type: "show-all" } } }, "Show all"),
  );
}

/** The `#/queue` view's Up next: Now playing, the count, the filter bar while narrowed, and the rows it shows. */
export function queueView(s: State): View<ViewAction>[] {
  const head = [...nowPlaying(s), countLabel(s)];
  if (!s.queue.length) return [...head, nothingQueued()];
  return [...head, ...(narrowed(s) ? [filterBar(s)] : []), ...(s.keys.length ? [list(s)] : [])];
}

/* ------------------------------------------------------------ the effects */

/** What a row's track and the panel's menu do, outside the panel: core.js's actions and lists.js's menu and editor. */
export interface Node {
  readonly edit: (expect: readonly string[], next: readonly string[], label: string) => Promise<unknown>;
  readonly queue: (quick: QuickId, track: ApiTrack) => Promise<unknown>;
  readonly mark: (track: ApiTrack, mark: string, on: boolean) => unknown;
  readonly preview: (track: ApiTrack) => unknown;
  /** Opens the editor on `track` from its row. */
  readonly editor: (row: HTMLElement, track: ApiTrack) => unknown;
  /**
   * Opens the track's menu at `anchor` with the `extra` items after its own. The row draws the anchor's
   * mark from the state, its one owner: `onOpen` when one of its menus opens again at it (a submenu,
   * such as Set energy, in the place of the menu its item was in), `onClose` when one closes.
   */
  readonly menu: (
    anchor: HTMLElement,
    track: ApiTrack,
    extra: readonly (readonly [string, string, () => unknown])[],
    onOpen: () => unknown,
    onClose: () => unknown,
  ) => unknown;
}

/** What a root needs from around it, so that tests can supply it. */
export interface World {
  readonly doc: HostDocument;
  readonly schedule: (draw: () => void) => void;
  readonly report: (error: unknown) => void;
  /** Asks `title` with `text`, and calls `yes` on `ok`: core.js's confirmDlg. */
  readonly confirm: (title: string, text: string, ok: string, yes: () => unknown) => unknown;
  readonly node: Node;
  /** Where the columns' widths are kept (storage.js's browserStorage). */
  readonly storage: { get(key: string): string | null; set(key: string, value: string): void };
}

/** What the view needs beyond a panel: Show all clears its search and filters (narrow.js clearNarrowing). */
export interface ViewWorld extends World {
  readonly clearNarrowing: () => void;
}

/**
 * The page as a root last drew it: the keys of its rows and their queue indexes. A row is found on the
 * page by the queue index it was drawn at (`li[data-at]`), never by its order among the drawn rows: the
 * state may already hold an Up next, or a narrowing, the last draw hasn't drawn.
 */
type Drawn = Pick<State, "keys" | "ats">;

/** The li drawn in `box` for `key`, and its row: by the queue index the last draw (`drawn`) gave it. */
function drawnLi(box: HTMLElement, drawn: Drawn | null, key: RowKey): { li: HTMLElement; row: HTMLElement } | null {
  const i = drawn ? drawn.keys.indexOf(key) : -1;
  const li = i < 0 ? null : box.querySelector<HTMLElement>('li[data-at="' + drawn!.ats[i] + '"]');
  const row = li?.querySelector<HTMLElement>(".trow[data-mid]");
  return li && row ? { li, row } : null;
}

/** The row drawn in `box` for `key`, and its menu button. */
function drawnRow(box: HTMLElement, drawn: Drawn | null, key: RowKey): { row: HTMLElement; more: HTMLElement } {
  const row = drawnLi(box, drawn, key)?.row;
  const more = row?.querySelector<HTMLElement>('button[aria-haspopup="menu"]');
  if (!row || !more) throw new Error("Up next: no row drawn for " + key);
  return { row, more };
}

/** The heights of the rows drawn in `box`, by key: each li's border box. */
function drawnHeights(box: HTMLElement, drawn: Drawn | null): Record<RowKey, number> {
  return Object.fromEntries((drawn?.keys ?? []).flatMap((key) => {
    const found = drawnLi(box, drawn, key);
    return found ? [[key, found.li.getBoundingClientRect().height]] : [];
  }));
}

/**
 * Runs a root of Up next on `box` from `synced`, drawn by `view`. `stop()` draws nothing in `box` at once
 * (utsikt asks for that when a gesture may be open, before the page empties the box) and drops every
 * action and draw after it.
 */
function mounted(
  box: HTMLElement,
  synced: Synced,
  widths: Readonly<Record<string, number>>,
  world: World & { readonly clearNarrowing?: () => void },
  place: Place,
  view: (s: State) => View<ViewAction>[],
): { dispatch: Dispatch<ViewAction>; stop: () => void } {
  const { node } = world;
  let gone = false;
  let drawn: Drawn | null = null;
  let draw: ((views: View<ViewAction>[]) => void) | null = null;
  const dispatch = start({ init: initial(synced, widths, place), update, view: (s) => ((drawn = s), view(s)) }, {
    mount: (dispatch) => {
      const d = renderer(box, world.doc, (action: ViewAction) => gone || dispatch(action));
      draw = d;
      return (views) => gone || d(views);
    },
    schedule: world.schedule,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: ViewAction) => gone || dispatch(action);
      const fail = (error: unknown) => world.report(error);
      switch (effect.type) {
        case "edit":
          node.edit(effect.expect, effect.next, effect.label).catch(fail);
          break;
        case "confirm": {
          const { yes } = effect;
          world.confirm(effect.title, effect.text, effect.ok, () => act(yes));
          break;
        }
        case "menu": {
          const closed = () => act({ type: "menu-closed", key: effect.key });
          try {
            const { row, more } = drawnRow(box, drawn, effect.key);
            const extra = effect.extra.map((e) => [e.icon, e.label, () => act(e.act)] as const);
            const reopened = () => act({ type: "menu-reopened", key: effect.key });
            node.menu(effect.compact ? row : more, effect.track, extra, reopened, closed);
          } catch (error) {
            // No menu opened: the row isn't marked open, and the fault is said.
            fail(error);
            closed();
          }
          break;
        }
        case "queue": {
          const { key, quick } = effect;
          const done = effect.busy ? () => act({ type: "quick-done", key, quick }) : () => {};
          node.queue(quick, effect.track).catch(fail).finally(done);
          break;
        }
        case "mark":
          node.mark(effect.track, effect.mark, effect.on);
          break;
        case "preview":
          node.preview(effect.track);
          break;
        case "focus-drawn":
          world.schedule(() => act({ type: "focus-asked" })); // after the draw the state asked for, which start() scheduled first
          break;
        case "measure": {
          const { when } = effect;
          const told = () => act({ type: "rows-measured", heights: drawnHeights(box, drawn), when });
          if (effect.when === "now") told();
          else world.schedule(told); // after the draw the state asked for, which start() scheduled first
          break;
        }
        case "editor":
          try {
            node.editor(drawnRow(box, drawn, effect.key).row, effect.track);
          } catch (error) {
            fail(error);
          }
          break;
        case "save-widths":
          world.storage.set(widthsKey(LIST_ID), serializeWidths(effect.widths));
          break;
        case "show-all":
          if (world.clearNarrowing) world.clearNarrowing();
          else fail(new Error("Up next: Show all in a root that narrows nothing"));
          break;
      }
    },
  });
  const stop = () => {
    if (gone) return;
    draw?.([]);
    gone = true;
  };
  return { dispatch, stop };
}

/** Runs a full player's panel on `box` from `synced`; feed it with the dispatch it returns. */
export function upNextPanel(box: HTMLElement, synced: Synced, widths: Readonly<Record<string, number>>, world: World): Dispatch<PanelAction> {
  return mounted(box, synced, widths, world, "panel", panelView).dispatch;
}

/** Runs the `#/queue` view on `box` from `synced`; feed it with the dispatch it returns, and stop it as the route ends. */
export function upNextView(
  box: HTMLElement,
  synced: Synced,
  widths: Readonly<Record<string, number>>,
  world: ViewWorld,
): { dispatch: Dispatch<ViewAction>; stop: () => void } {
  return mounted(box, synced, widths, world, "view", queueView);
}

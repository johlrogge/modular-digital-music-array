// Up next's panel (#274, S1), on utsikt (ADR-068): the full player's `[data-queue]` panel, one utsikt
// root per panel, its rows trackRow.ts's, keyed `hash#nth`. A state, a pure update, a pure view; the
// edits, the menu, the confirm, the queue and mark requests and the editor are effects, as data, and
// `upNextPanel` runs them. Every edit goes through actions.editQueue(expect, next, label): `expect`
// is the Up next the rows were drawn from (a menu's, the one it was opened on), and `next` is made by
// index (logic.js), since a track may be queued twice. queue.js feeds it the store on the player,
// queue, tracks, notation and marks events, and Clear's clicks.
//
// A drag on a row's handle reorders, as utsikt's README "Drag to reorder" does it, but the rows' heights
// are read as the drag begins (and again when the drawn rows change under it), not watched: a watch on
// every row made each new row's first size report a second draw of every edit. The drop place is worked
// out from them and the pointer, never stored; the dragged row is a gesture (Esc cancels it), the panel's
// scroller scrolls near its edges, and the row moves on letting go.
//
// The drawn rows are in the state, worked out by `update` (rowsOf): a row stays the same object until
// something it shows changes, and the list it is drawn in too (listOf), so a one-row change draws that
// row alone (trackRow's memo, utsikt's "Big lists: keep rows stable").
//
// Not here yet: the header's column resizers (utsikt#36, separators: the panel's list is compact at
// its width, where the header is hidden). The `queue` view (S2) still draws queue.js's DOM rows.
import { type Dispatch, start, type Step } from "./ui/app.js";
import { type HostDocument, renderer } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { note } from "./listViews.js";
import { MOVE_ITEMS } from "./trackList.js";
import { plural } from "./format.js";
import { isIdle, LIKED, moveToNext, placeholderTrack, removeAt, reorder, trackTitle } from "./logic.js";
import { actionsPxFor, columnsFor, gridTemplate, isCompact, reorderAllowed, stepTarget, visibleColumns } from "./trackListLogic.js";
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

export interface State extends Synced {
  /** The list's width, from utsikt's watch; 0 until it is measured (not compact, every column). */
  readonly width: number;
  /** The columns' widths as the user left them (trackListLogic.js parseWidths). */
  readonly widths: Readonly<Record<string, number>>;
  /** How many rows are drawn. */
  readonly shown: number;
  /**
   * The keys of the drawn rows, in order (withKeys): worked out once for each Up next and each `shown`, and
   * only for the rows drawn, as a row's key counts only the copies of its track before it.
   */
  readonly keys: readonly RowKey[];
  /** The row in the Tab order; the first one when none, or when it is gone. */
  readonly tabStop: RowKey | null;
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
  /** Read the drawn rows' heights for a drag: `now`, as drawn, or once the next draw has `drawn` the rows the state holds. */
  | { readonly type: "measure"; readonly when: "now" | "drawn" };

export function initial(synced: Synced, widths: Readonly<Record<string, number>>): Step<State, Effect> {
  const state: Omit<State, "rows" | "ctx"> = withKeys({
    ...synced,
    width: 0,
    widths,
    shown: PAGE,
    tabStop: null,
    open: null,
    busy: {},
    coverFailed: [],
    swipe: null,
    settling: false,
    drag: null,
    heights: {},
    keys: [],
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
export function menuEntries(queue: readonly string[], at: number): MenuEntry[] {
  const expect = queue;
  const steps = reorderAllowed({ count: queue.length, filtered: false })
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
export function update(state: State, action: Action): Step<State, Effect> {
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
    reorder: { enabled: reorderAllowed({ count: n, filtered: false }), hint: REORDER_HINT },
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
  const marks = (key: RowKey, at: number): RowMarks => ({
    tabStop: key === stop,
    open: s.open === key,
    busy: s.busy[key] ?? [],
    swipe: swiped === key ? swipeShown(s.swipe) : null,
    dragging: s.drag?.key === key,
    drop: at === to,
  });
  const prev = was?.rows ?? [];
  if (!fresh && was && was.shown === s.shown && was.coverFailed === s.coverFailed && prev.length === drawn) {
    return sameRows(prev, prev.map((r, at) => withMarks(r, marks(r.key, at))));
  }
  const before = new Map(prev.map((r) => [r.key, r]));
  const rows = keys.map((key, at) => {
    const hash = s.queue[at]!;
    const how = { sub: "artist", markCurrent: false, number: "", last: at === s.queue.length - 1, coverFailed: s.coverFailed.includes(key), ...marks(key, at) } as const;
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

/** `s` with the keys of the rows it draws: the first `shown` of Up next. */
function withKeys<S extends Pick<State, "queue" | "shown" | "keys">>(s: S): S {
  return { ...s, keys: rowKeys(s.queue.slice(0, Math.min(s.queue.length, s.shown))) };
}

function act(state: State, action: Action): Step<State, Effect> {
  // The drawn rows' keys: an action comes from a drawn row, or names one.
  const keys = state.keys;
  const atOf = (key: RowKey) => keys.indexOf(key);
  switch (action.type) {
    case "synced": {
      const { type: _, ...synced } = action;
      const next = withKeys({ ...state, ...synced });
      const present = new Set(next.keys);
      // A swipe or a drag of a row that went away is over, and the heights of rows that went go too;
      // anything else waits for its row to come back or is drawn without it.
      const swiped = swipeRow(state.swipe);
      const swipe = swiped === null || present.has(swiped) ? state.swipe : null;
      if (!state.drag) return none({ ...next, swipe });
      // A drag goes on over the rows drawn now, measured once they are.
      return present.has(state.drag.key) ? doing({ ...next, swipe }, MEASURE_DRAWN) : none(dragEnded({ ...next, swipe }));
    }
    case "drag-scrolled":
      return none(state.drag ? { ...state, drag: { ...state.drag, scroll: state.drag.scroll + action.by } } : state);
    case "row-drag-began":
      // A second pointer is ignored, and so is a list that can't be reordered now.
      if (state.drag || !reorderAllowed({ count: state.queue.length, filtered: false }) || atOf(action.key) < 0) return none(state);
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
      // The rows move only now, on letting go: moving a node lets go of its pointer.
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
      const next = withKeys({ ...state, shown: Math.min(state.queue.length, state.shown) + PAGE });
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
      return none(state.tabStop === action.key ? state : { ...state, tabStop: action.key });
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
      extra: menuEntries(state.queue, at),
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
        case "move":
          return doing(state, moveEdit(state, state.queue, at, act.to));
        case "preview-step": // a preview row's; Up next has none
        case "repeat": // a held key that plays, previews, edits or marks does nothing again
          return none(state);
      }
    }
  }
  return none(state);
}

/* ------------------------------------------------------------ the view */

const v = viewsOf<Action>();

/** The columns that fit the list, as trackList.js picks them: every one while unmeasured or compact. */
function columnsOf(s: Pick<State, "width" | "widths">) {
  const all = columnsFor(LIST_ID);
  const opts = { handle: true, actionsPx: actionsPxFor(false) };
  const shown = !s.width || isCompact(s.width) ? all : visibleColumns(all, s.width, s.widths, opts);
  return { shown, grid: gridTemplate(shown, s.widths, opts) as string };
}

function list(s: State): View<Action> {
  const n = s.queue.length;
  const { shown, grid } = columnsOf(s);
  const compact = s.ctx.compact;
  const drawn = s.rows.length;
  const rows = s.rows.map((r) => trackRow(r, s.ctx));
  // The header is hidden while compact; its column resizers come with utsikt#36 (separators).
  const head = v(
    "div",
    { class: "thead", role: "group", "aria-label": "Columns" },
    v("span", { "data-col": "handle" }),
    shown.map((c: { id: string; label: string }) => v("div", { class: "th", "data-col": c.id }, v("span", { class: "lab" }, c.label))),
  );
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
    },
    head,
    // The rows' list hears a swipe's press, moves and end (utsikt v0.18.1's recipe: a ul gives pointer events).
    v("ul", { class: "trows", on: swipeListOn(s.settling, s.swipe) }, rows),
    more,
  );
}

export function view(s: State): View<Action>[] {
  const n = s.queue.length;
  const label = v("div", { class: "q-label" }, (isIdle(s.player) && n ? "Ready · " : "Next · ") + plural(n, "song"));
  // The panel's scroller is drawn here (its root, [data-queue], is display:contents), so that it can
  // scroll itself near its edges while a drag lasts.
  const scroller = (...kids: View<Action>[]): View<Action>[] => [
    v("div", {
      class: "q-scroll",
      autoscroll: s.drag ? { edge: AUTOSCROLL_EDGE, scrolled: (by) => ({ type: "drag-scrolled", by }) } : undefined,
    }, ...kids),
  ];
  if (!n) return scroller(label, note("Nothing queued", "Open any track and choose Queue next or Queue last."));
  return scroller(label, list(s));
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

/** What the panel needs from around it, so that tests can supply it. */
export interface World {
  readonly doc: HostDocument;
  readonly schedule: (draw: () => void) => void;
  readonly report: (error: unknown) => void;
  /** Asks `title` with `text`, and calls `yes` on `ok`: core.js's confirmDlg. */
  readonly confirm: (title: string, text: string, ok: string, yes: () => unknown) => unknown;
  readonly node: Node;
}

/**
 * The row drawn in `box` for `key` (`hash#nth`: the nth drawn row of that track, as lists.js rowsOfKey
 * finds a row), and its menu button. By key, not by index: the state may already hold an Up next the
 * last draw hasn't drawn.
 */
function drawnRow(box: HTMLElement, key: RowKey): { row: HTMLElement; more: HTMLElement } {
  const cut = key.lastIndexOf("#");
  const [hash, nth] = [key.slice(0, cut), Number(key.slice(cut + 1))];
  const row = [...box.querySelectorAll<HTMLElement>(".trow[data-mid]")].filter((r) => r.dataset.mid === hash)[nth];
  const more = row?.querySelector<HTMLElement>('button[aria-haspopup="menu"]');
  if (!row || !more) throw new Error("Up next: no row drawn for " + key);
  return { row, more };
}

/** The heights of the rows drawn in `box`, by key (`hash#nth`, in the order they are drawn): each li's border box. */
function drawnHeights(box: HTMLElement): Record<RowKey, number> {
  const rows = [...box.querySelectorAll<HTMLElement>(".trow[data-mid]")];
  const keys = rowKeys(rows.map((r) => r.dataset.mid ?? ""));
  return Object.fromEntries(rows.map((r, i) => [keys[i]!, (r.closest("li") ?? r).getBoundingClientRect().height]));
}

/** Runs the panel on `box` from `synced`; feed it with the dispatch it returns. */
export function upNextPanel(box: HTMLElement, synced: Synced, widths: Readonly<Record<string, number>>, world: World): Dispatch<Action> {
  const { node } = world;
  return start({ init: initial(synced, widths), update, view }, {
    mount: (dispatch) => renderer(box, world.doc, dispatch),
    schedule: world.schedule,
    report: world.report,
    run(effect, dispatch) {
      const fail = (error: unknown) => world.report(error);
      switch (effect.type) {
        case "edit":
          node.edit(effect.expect, effect.next, effect.label).catch(fail);
          break;
        case "confirm": {
          const { yes } = effect;
          world.confirm(effect.title, effect.text, effect.ok, () => dispatch(yes));
          break;
        }
        case "menu": {
          const closed = () => dispatch({ type: "menu-closed", key: effect.key });
          try {
            const { row, more } = drawnRow(box, effect.key);
            const extra = effect.extra.map((e) => [e.icon, e.label, () => dispatch(e.act)] as const);
            const reopened = () => dispatch({ type: "menu-reopened", key: effect.key });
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
          const done = effect.busy ? () => dispatch({ type: "quick-done", key, quick }) : () => {};
          node.queue(quick, effect.track).catch(fail).finally(done);
          break;
        }
        case "mark":
          node.mark(effect.track, effect.mark, effect.on);
          break;
        case "preview":
          node.preview(effect.track);
          break;
        case "measure": {
          const { when } = effect;
          const told = () => dispatch({ type: "rows-measured", heights: drawnHeights(box), when });
          if (effect.when === "now") told();
          else world.schedule(told); // after the draw the state asked for, which start() scheduled first
          break;
        }
        case "editor":
          try {
            node.editor(drawnRow(box, effect.key).row, effect.track);
          } catch (error) {
            fail(error);
          }
          break;
      }
    },
  });
}

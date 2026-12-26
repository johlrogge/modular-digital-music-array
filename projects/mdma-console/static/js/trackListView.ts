// The one model of every utsikt track list (#274 S3, ADR-072): the rows' UI state, the pure update of
// every row, list and column action, the view of the list (the header, the rows, the foot), and the
// effects every list shares (the menu, the queue and mark requests, the preview, the editor, keeping
// the widths) with their runner. Up next's panels and view (upNext.ts) and Recently played
// (recentlyPlayed.ts) are roots of it; the other lists follow in S3.
//
// A list is data: its items (hashes, plays, or unavailable lines), its kind (ListKind: the preset, the
// sub line, the number and end cells, the quick action, its order, where it scrolls) and its narrowing.
// The state is flat: an owner's state is a ListState with its own fields beside, and its update gives
// the model every action that isn't its own. What only an owner knows how to do comes back as an
// effect, as data (`moved`, `quick`, and `menu`, whose items it may change), never as a callback: the
// owner turns it into its own edit.
//
// The narrowing (`Narrow`: all, the rows matching a search or filter, or none when the search failed)
// filters the items, so a row's `at` stays its index in the whole list; while it narrows, reordering is
// off. A row is found on the page by that index (`li[data-at]`), never by its order among the drawn rows.
//
// A drag on a row's handle reorders, as utsikt's README "Drag to reorder" does it, but the rows' heights
// are read as the drag begins (and again when the drawn rows change under it), not watched: a watch on
// every row made each new row's first size report a second draw of every edit. The drop place is worked
// out from them and the pointer, never stored; the dragged row is a gesture (Esc cancels it), and the
// row moves on letting go.
//
// The drawn rows are in the state, worked out by `listUpdate` (rowsOf): a row stays the same object until
// something it shows changes, and the list it is drawn in too (listOf), so a one-row change draws that
// row alone (trackRow's memo, utsikt's "Big lists: keep rows stable").
//
// The focus is the state's (utsikt's "Focus from the state"): a row key gives `row-step`, the update moves
// the Tab stop and counts the ask, and the row it went to carries the count (RowIn.focusAsk), so the draw
// focuses it and scrolls it into view. Only a step's row carries it. A step down past the drawn page draws
// the next one and asks once it is drawn, since utsikt focuses no row a draw creates; End goes to the last
// drawn row. Not here yet: windowed rows (S3.2).
import { type Dispatch, start, type Step } from "./ui/app.js";
import { type HostDocument, renderer } from "./ui/reconcile.js";
import { type Tagged, type View, viewsOf } from "./ui/view.js";
import { plural } from "./format.js";
import { LIKED, placeholderTrack } from "./logic.js";
import { playedText } from "./historyLogic.js";
import { actionsPxFor, columnsFor, gridTemplate, isCompact, reorderAllowed, serializeWidths, stepTarget, visibleColumns, widthsKey } from "./trackListLogic.js";
import { type ColAct, type Cols, colsUpdate, columnHead, emptyCols } from "./columnHead.js";
import {
  type Drag,
  dragBegan,
  dropAt,
  focusable,
  type ListAct,
  type ListCtx,
  type QuickId,
  type RowAct,
  type RowIn,
  type RowKey,
  rowIn,
  rowKeys,
  type RowMarks,
  type RowPlayer,
  type RowStep,
  stable,
  stableRow,
  type Swipe,
  swipeBegan,
  swipeEnd,
  swipeGate,
  swipeIsScroll,
  swipeListOn,
  swipeMoved,
  swipeRow,
  swipeScrolls,
  swipeShown,
  trackRow,
  unavailableIn,
  withMarks,
} from "./trackRow.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** How many rows are drawn at first, and how many more each time the end of the list comes into view. */
export const PAGE = 60;
/** Why a list that reorders doesn't while narrowed: the handle's hint and the filter bar's. */
export const REORDER_HINT = "Reordering is off while filtered";
/** How near the scroller's top or bottom (the window's, for a list in the page) a drag scrolls it, in px. */
export const AUTOSCROLL_EDGE = 56;
/** The menu's two moves, [step, icon, label] (the keys are lists.js's REORDER_KEYS): trackList.js's rows and this model's. */
export const MOVE_ITEMS: readonly (readonly [number, string, string])[] = [
  [-1, "up", "Move up (Alt+↑)"],
  [1, "down", "Move down (Alt+↓)"],
];

/** What a list holds, in its order: a track's hash (Up next passes its queue as it is), a play, or an unavailable playlist line. */
export type ListItem =
  | string
  | { readonly hash: string; readonly playedAt: number }
  | { readonly token: string; readonly reason: string };

/** A list's order: sorted (it can't be reordered), or its own, which may be. */
export type Order = { readonly kind: "sorted" } | { readonly kind: "own"; readonly reorder: boolean };

/** What a list is, beyond its items: constant for a root. */
export interface ListKind {
  /** The preset (trackListLogic.js PRESETS) and the key its column widths are kept under. */
  readonly listId: string;
  readonly sub: "artist" | "album";
  /** What the num column shows: nothing, the track's number on its album, or the line's number in the list. */
  readonly number: "none" | "track" | "line";
  /** What the end cell shows: nothing, or when the item was played. */
  readonly end: "none" | "played-at";
  /** Whether the row of what plays is marked. */
  readonly markCurrent: boolean;
  /** The swipe's action: Queue last, or the owner's (a `quick` effect). */
  readonly quick: { readonly label: string; readonly icon: string; readonly dir: "left" | "right"; readonly does: "queue-last" | "owner" };
  readonly order: Order;
  /** Where the list scrolls: its own scroller (a panel's), or with the page, whose edges a drag scrolls. */
  readonly scrolls: "self" | "page";
}

/** What a list is drawn from: its owner reads it from the store, on every event that may change a row. */
export interface ListSource {
  /** The items, as the store has them: the rows are drawn from them. Replaced on a change, never edited. */
  readonly items: readonly ListItem[];
  readonly player: RowPlayer;
  /**
   * The catalogue, as the store has it: a marks event edits it in place, so each sync works the rows out
   * from it again. A hash it lacks is drawn as a placeholder.
   */
  readonly tracks: ReadonlyMap<string, ApiTrack>;
  /** The node's macro marks, in key order. */
  readonly macros: readonly string[];
  /** The key notation the Key cells are written in: a change of it draws them anew. */
  readonly notation: string;
  /** When the source was read (ms since the epoch, rowWorld.js rowSource): the played-at cells are told from it. */
  readonly now: number;
}

/**
 * What a list shows of its items: all of them, the rows whose track is in `set` (the server's answer to
 * the search and filters, narrow.js matchSet), or none, when the search failed.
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

/** Whether `s` shows only some of its items: reordering is off then. */
export const narrowed = (s: Pick<ListState, "narrow">) => s.narrow.kind !== "all";

export interface ListState extends ListSource {
  readonly kind: ListKind;
  /** The list's width, from utsikt's watch; 0 until it is measured (not compact, every column). */
  readonly width: number;
  /** The header's columns: their widths as the user left them, as drawn, and a resize under way. */
  readonly cols: Cols;
  readonly narrow: Narrow;
  /** How many rows are drawn at most. */
  readonly shown: number;
  /**
   * The keys of the drawn rows, in order (withKeys): worked out once for each list of items, narrowing
   * and `shown`. A key counts the copies of its track before it in the whole list, so a row keeps its
   * key whatever the narrowing leaves out.
   */
  readonly keys: readonly RowKey[];
  /** The index in the items of each drawn row, in the order of `keys`. */
  readonly ats: readonly number[];
  /** How many rows the narrowing shows, drawn or not: all of them while it is off. */
  readonly matched: number;
  /** The row in the Tab order; the first one that takes the focus when none, or when it is gone. */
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
   * The drawn rows, worked out from the rest by the update (rowsOf): a row is the same object as in the
   * state before unless something it shows changed, so the draw skips it (trackRow's memo).
   */
  readonly rows: readonly RowIn[];
  /** How the rows are drawn (listOf): the same object while nothing in it changed, or every row is drawn anew. */
  readonly ctx: ListCtx;
}

/** An item of a row's menu after the track's own: what it says, and the action it gives. */
export interface MenuEntry<A> {
  readonly icon: string;
  readonly label: string;
  readonly act: A;
}

/** What every list is given beyond what its rows and header give, but a narrowing. */
export type ListBaseAction =
  | RowAct
  | ListAct
  | ({ readonly type: "synced" } & ListSource)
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
  /** The scroller scrolled by `by` px under a drag (utsikt's autoscroll). */
  | { readonly type: "drag-scrolled"; readonly by: number }
  /** A menu's step up or down, on the items (`expect`) it was opened on: the owner's `moved`. */
  | { readonly type: "move"; readonly expect: readonly ListItem[]; readonly from: number; readonly to: number };

/** A new narrowing of the list: the view's, never a panel's. */
export type NarrowAction = { readonly type: "narrowed"; readonly narrow: Narrow };

/** Everything the model takes: the base actions, the header's, and a narrowing. */
export type ListAction = ListBaseAction | ColAct | NarrowAction;

/** What a list asks of the world, and what it asks its owner to do (`moved`, `quick`). */
export type ListEffect<A = ListBaseAction> =
  | { readonly type: "menu"; readonly key: RowKey; readonly at: number; readonly compact: boolean; readonly track: ApiTrack; readonly extra: readonly MenuEntry<A>[] }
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
  /** The owner's: the row at `from` of `expect` goes to `to` (a drop, an Alt-move, a menu's step). */
  | { readonly type: "moved"; readonly expect: readonly ListItem[]; readonly from: number; readonly to: number }
  /** The owner's: a swipe committed the quick action of the row `key`, at `at` (ListKind.quick.does "owner"). */
  | { readonly type: "quick"; readonly key: RowKey; readonly at: number };

/** The list of `source`, drawn as `kind`, with the widths the user left its columns at. */
export function listInitial(source: ListSource, widths: Readonly<Record<string, number>>, kind: ListKind): ListState {
  const state: Omit<ListState, "rows" | "ctx"> = withKeys({
    ...picked(source),
    kind,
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
  });
  return derived({ ...state, rows: [], ctx: listOf(state, null) }, null, true);
}

/** The source's own fields of `s`, and nothing else an owner's action may carry. */
const picked = (s: ListSource): ListSource => ({ items: s.items, player: s.player, tracks: s.tracks, macros: s.macros, notation: s.notation, now: s.now });

const none = <S>(state: S): Step<S, ListEffect> => ({ state, effects: [] });
const doing = <S>(state: S, ...effects: ListEffect[]): Step<S, ListEffect> => ({ state, effects });

/** The track an item names, or null for an unavailable line. */
export const hashOf = (item: ListItem): string | null => (typeof item === "string" ? item : "hash" in item ? item.hash : null);

/** What an unavailable line's key begins with: no hash does. */
const LINE = "~";

/** What a row's key is made of: its track's hash, or an unavailable line's token, apart from any hash. */
const keyBase = (item: ListItem): string => hashOf(item) ?? LINE + (item as { token: string }).token;

/** The track drawn for `hash`: the catalogue's, or a placeholder. */
const trackOf = (s: ListSource, hash: string): ApiTrack => s.tracks.get(hash) ?? placeholderTrack(hash);

/** The track of the item at `at` of `items`, or null for an unavailable line. */
export function trackAt(s: ListSource, items: readonly ListItem[], at: number): ApiTrack | null {
  const hash = hashOf(items[at]!);
  return hash === null ? null : trackOf(s, hash);
}

/** Whether `s` can be reordered now: a list of its own order that reorders, not narrowed, of more than one row. */
const reorders = (s: Pick<ListState, "kind" | "items" | "narrow">) =>
  s.kind.order.kind === "own" && s.kind.order.reorder && reorderAllowed({ count: s.items.length, filtered: narrowed(s) });

/** The menu's steps up and down for the row at `at` of `items`, while `allowed`: the moves with room. */
export function moveEntries(items: readonly ListItem[], at: number, allowed: boolean): MenuEntry<ListBaseAction>[] {
  if (!allowed) return [];
  return MOVE_ITEMS.flatMap(([step, icon, label]) => {
    const to = stepTarget({ at, last: at === items.length - 1 }, step);
    return to === null ? [] : [{ icon, label, act: { type: "move", expect: items, from: at, to } as const }];
  });
}

/**
 * What `action` makes of `state`, with the drawn rows and the list worked out again for the new state:
 * each row the same object as before unless what it shows changed.
 */
export function listUpdate<S extends ListState>(state: S, action: ListAction): Step<S, ListEffect> {
  const step = act(state, action);
  if (step.state === state) return step;
  // A sync may bring a new catalogue copy of any drawn track: every drawn row is worked out from it again.
  return { state: derived(step.state, state, action.type === "synced"), effects: step.effects };
}

/** The list the rows of `s` are drawn in: `was` while nothing in it changed. */
function listOf(s: Omit<ListState, "rows" | "ctx">, was: ListCtx | null): ListCtx {
  const own = s.kind.order.kind === "own" && s.kind.order.reorder;
  return stable(was ?? undefined, {
    columns: columnsOf(s).shown.map((c: { id: string }) => c.id),
    compact: isCompact(s.width),
    reorder: own ? { enabled: reorders(s), hint: REORDER_HINT } : null,
    previews: false,
    quick: { label: s.kind.quick.label, icon: s.kind.quick.icon, dir: s.kind.quick.dir },
    macros: s.macros,
    dragging: s.drag !== null,
    // What the rows' moves read of the swipe: only the swiped row's changes as the finger moves.
    swipe: swipeGate(s.swipe),
  });
}

/** `next`, or `prev` when it holds the same rows: a state whose rows didn't change keeps its array. */
const sameRows = (prev: readonly RowIn[], next: readonly RowIn[]) => prev.length === next.length && next.every((r, i) => r === prev[i]) ? prev : next;

/** What the num column shows for the item at `at` (ListKind.number). */
function numberOf(kind: ListKind, track: ApiTrack | null, at: number): string {
  if (kind.number === "line") return String(at + 1);
  if (kind.number === "track") return track?.track_number == null ? "" : String(track.track_number);
  return "";
}

/** What the end cell shows for `item` (ListKind.end): when it was played, told from the source's `now`. */
function endOf(s: ListState, item: ListItem): string {
  if (s.kind.end === "none" || typeof item === "string" || !("playedAt" in item)) return "";
  return playedText({ playedAt: item.playedAt }, s.now);
}

/**
 * The rows `s` draws, from the rows of `was`, the state before. `fresh`: worked out from the tracks and the
 * player again, as after a sync; otherwise, while the same rows are drawn, only what the list's state marks
 * on them (the Tab stop, the open menu, a swipe, a drag) is. The list's length is in no row but the old
 * and the new last one (RowIn.last), so an item added last draws only those; a row's index is in its data, so
 * an insert or a remove draws again every drawn row after it. The Tab stop is the state's while its row is
 * drawn, else the first row that takes the focus (trackRow.ts focusable), found as the rows are made.
 */
function rowsOf(s: ListState, was: ListState | null, fresh: boolean): readonly RowIn[] {
  const keys = s.keys;
  const drawn = keys.length;
  let stop = s.tabStop !== null && keys.includes(s.tabStop) ? s.tabStop : null;
  /** The Tab stop for the row `key` that can (`can`) take the focus: the first such one when the state has none drawn. */
  const stopAt = (key: RowKey, can: boolean) => (stop === null && can ? (stop = key) : stop);
  const to = s.drag ? landing(keys, s.heights, s.drag) : -1;
  const swiped = swipeRow(s.swipe);
  // `i` is a row's place among the drawn rows; `at`, its index in the items (they differ while narrowed).
  const marks = (key: RowKey, i: number, stop: RowKey | null): RowMarks => ({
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
    return sameRows(prev, prev.map((r, i) => withMarks(r, marks(r.key, i, stopAt(r.key, focusable(r))))));
  }
  const before = new Map(prev.map((r) => [r.key, r]));
  const rows = keys.map((key, i): RowIn => {
    const at = s.ats[i]!;
    const item = s.items[at]!;
    const hash = hashOf(item);
    const track = hash === null ? null : trackOf(s, hash);
    const end = endOf(s, item);
    const how = {
      sub: s.kind.sub,
      markCurrent: s.kind.markCurrent,
      number: numberOf(s.kind, track, at),
      end,
      last: at === s.items.length - 1,
      coverFailed: s.coverFailed.includes(key),
      ...marks(key, i, stopAt(key, focusable({ kind: track === null ? "unavailable" : "track", end }))),
    } as const;
    if (track === null) return stableRow(before.get(key), unavailableIn(item as { token: string; reason: string }, key, at, how));
    return stableRow(before.get(key), rowIn(track, key, at, how, s.player, s.tracks.get(track.hash)));
  });
  return sameRows(prev, rows);
}

/** `s` with its rows and list worked out from the rest of it (`was`, the state before, for the objects to keep). */
function derived<S extends ListState>(s: S, was: ListState | null, fresh: boolean): S {
  const ctx = listOf(s, was?.ctx ?? null);
  const rows = rowsOf(s, was, fresh);
  return rows === s.rows && ctx === s.ctx ? s : { ...s, rows, ctx };
}

/** The drag ended: its heights go with it, and, as after a swipe, the click the browser may give after it is ignored until the next press. */
const dragEnded = <S extends ListState>(s: S): S => ({ ...s, drag: null, settling: true, heights: {} });

/** The drawn rows changed under a drag: they are measured once drawn. */
const MEASURE_DRAWN: ListEffect = { type: "measure", when: "drawn" };

/** Where the drag lands among the drawn rows `keys` by their heights: where it was until every one is measured. */
function landing(keys: readonly RowKey[], heights: ListState["heights"], drag: Drag): number {
  return keys.every((k) => heights[k] !== undefined) ? dropAt(keys, heights, drag) : keys.indexOf(drag.key);
}

/** `s` with the next page of rows drawn: PAGE more of those the narrowing shows. */
const nextPage = <S extends ListState>(s: S): S => withKeys({ ...s, shown: Math.min(s.matched, s.shown) + PAGE });

/** The drawn rows of `s` a key can step to, in order: those that take the focus (trackRow.ts focusable). */
const stops = (s: ListState) => s.rows.filter(focusable).map((r) => r.key);

/**
 * A key's step from the drawn row `from` by `by`, clamped to the drawn rows that take the focus: Home and
 * End go to the first and the last drawn one (drawing every row up to the list's last waits for windowed
 * rows, S3.2). A row drawn now takes the Tab stop and the ask at once; a step down from the last drawn
 * row, while the narrowing shows more, draws the next page, and the ask waits for that draw.
 */
function stepTo<S extends ListState>(state: S, from: RowKey, by: RowStep): Step<S, ListEffect> {
  const order = stops(state);
  const at = order.indexOf(from);
  if (at < 0) return none(state);
  const last = order.length - 1;
  if (by === 1 && at === last && state.matched > state.keys.length) {
    const next = derived(nextPage(state), state, false);
    const key = stops(next)[at + 1];
    if (key === undefined) return none(next);
    const drawn: ListEffect = { type: "focus-drawn" };
    return doing({ ...next, tabStop: key, stepped: key }, ...(state.drag ? [drawn, MEASURE_DRAWN] : [drawn]));
  }
  const to = by === "first" ? 0 : by === "last" ? last : Math.max(0, Math.min(last, at + by));
  const key = order[to]!;
  return none({ ...state, tabStop: key, stepped: key, asked: state.asked + 1 });
}

type Keyed = Pick<ListState, "items" | "shown" | "narrow" | "keys" | "ats" | "matched">;

/**
 * `s` with the rows it draws: the first `shown` of its items, or while narrowed the first `shown` of those
 * its narrowing shows (a pass over all of them, only then), each keyed as in the whole list.
 */
function withKeys<S extends Keyed>(s: S): S {
  const n = s.items.length;
  if (s.narrow.kind === "all") {
    const drawn = Math.min(n, s.shown);
    return { ...s, keys: rowKeys(s.items.slice(0, drawn).map(keyBase)), ats: Array.from({ length: drawn }, (_, i) => i), matched: n };
  }
  if (s.narrow.kind === "failed") return { ...s, keys: [], ats: [], matched: 0 };
  const set = s.narrow.set;
  const all = rowKeys(s.items.map(keyBase));
  const ats: number[] = [];
  s.items.forEach((item, at) => {
    const hash = hashOf(item);
    if (hash !== null && set.has(hash)) ats.push(at);
  });
  const drawn = ats.slice(0, s.shown);
  return { ...s, keys: drawn.map((at) => all[at]!), ats: drawn, matched: ats.length };
}

/**
 * `next`, whose drawn rows were worked out anew (withKeys), from `state`: a swipe or a drag of a row that
 * went away is over, and so is a drag once the rows are narrowed; anything else waits for its row to come
 * back or is drawn without it. A drag goes on over the rows drawn now, measured once they are.
 */
function rekeyed<S extends ListState>(state: S, next: S): Step<S, ListEffect> {
  const present = new Set(next.keys);
  const swiped = swipeRow(state.swipe);
  const swipe = swiped === null || present.has(swiped) ? state.swipe : null;
  if (!state.drag) return none({ ...next, swipe });
  return present.has(state.drag.key) && !narrowed(next) ? doing({ ...next, swipe }, MEASURE_DRAWN) : none(dragEnded({ ...next, swipe }));
}

function act<S extends ListState>(state: S, action: ListAction): Step<S, ListEffect> {
  // The drawn rows' keys: an action comes from a drawn row, or names one. Its place among them, and its index in the items.
  const keys = state.keys;
  const placeOf = (key: RowKey) => keys.indexOf(key);
  const atOf = (key: RowKey) => state.ats[placeOf(key)] ?? -1;
  const quick = state.kind.quick;
  switch (action.type) {
    case "synced":
      return rekeyed(state, withKeys({ ...state, ...picked(action) }));
    case "narrowed":
      return sameNarrow(state.narrow, action.narrow) ? none(state) : rekeyed(state, withKeys({ ...state, narrow: action.narrow }));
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
      if (state.drag || !reorders(state) || atOf(action.key) < 0) return none(state);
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
      // nothing is narrowed, so the drawn rows are the list's first ones, a row's place its index.
      const from = atOf(drag.key);
      const to = landing(keys, state.heights, { ...drag, y: action.y });
      return from < 0 || to < 0 || to === from ? none(next) : doing(next, { type: "moved", expect: state.items, from, to });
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
    case "move":
      return doing(state, { type: "moved", expect: action.expect, from: action.from, to: action.to });
    case "menu-reopened":
      return none(state.open === action.key || atOf(action.key) < 0 ? state : { ...state, open: action.key });
    case "menu-closed":
      return none(state.open === action.key ? { ...state, open: null } : state);
    case "quick-done": {
      const left = (state.busy[action.key] ?? []).filter((q) => q !== action.quick);
      const { [action.key]: _, ...rest } = state.busy;
      return none({ ...state, busy: left.length ? { ...rest, [action.key]: left } : rest });
    }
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
      return none({ ...state, swipe: swipeMoved(swipe, action.key, action.x, action.y, quick.dir) });
    }
    case "list-swipe-ended": {
      const swipe = state.swipe;
      if (swipe?.pointerId !== action.pointerId) return none(state);
      const { commit, moved } = swipeEnd(swipe);
      const row = swipeRow(swipe);
      const at = row === null ? -1 : atOf(row);
      const next = { ...state, swipe: null, settling: moved };
      const track = at < 0 ? null : trackAt(state, state.items, at);
      if (!commit || row === null || track === null) return none(next);
      return doing(next, quick.does === "owner" ? { type: "quick", key: row, at } : { type: "queue", key: row, quick: "last", track, busy: false });
    }
    case "list-swipe-moved": {
      // Nothing has the touch yet: one more down than across is a scroll, and no row takes it later.
      const swipe = state.swipe;
      if (swipe?.pointerId !== action.pointerId || swipe.by !== null) return none(state);
      return none(swipeIsScroll(swipe, action.x, action.y, quick.dir) ? { ...state, swipe: swipeScrolls(swipe) } : state);
    }
    case "list-swipe-dropped":
      return none(state.swipe?.pointerId === action.pointerId ? { ...state, swipe: null } : state);
  }
  // The rest act on a row's track.
  const at = atOf(action.key);
  const track = at < 0 ? null : trackAt(state, state.items, at);
  if (track === null) return none(state); // a row an earlier action drew away, or an unavailable line
  const open = (): Step<S, ListEffect> =>
    doing({ ...state, open: action.key }, {
      type: "menu",
      key: action.key,
      at,
      compact: isCompact(state.width),
      track,
      extra: moveEntries(state.items, at, reorders(state)),
    });
  const queue = (quick: QuickId, busy: boolean): Step<S, ListEffect> => {
    const was = state.busy[action.key] ?? [];
    if (busy && was.includes(quick)) return none(state);
    const next = busy ? { ...state, busy: { ...state.busy, [action.key]: [...was, quick] } } : state;
    return doing(next, { type: "queue", key: action.key, quick, track, busy });
  };
  // What the row shows is what the heart and the mark keys act on.
  const flip = (mark: string): Step<S, ListEffect> => doing(state, { type: "mark", track, mark, on: !(track.marks ?? []).includes(mark) });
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
          return reorders(state) ? doing(state, { type: "moved", expect: state.items, from: at, to: act.to }) : none(state);
        case "preview-step": // a preview row's; none of these lists has one
        case "repeat": // a held key that plays, previews, edits or marks does nothing again
          return none(state);
      }
    }
  }
  return none(state);
}

/* ------------------------------------------------------------ the view */

const v = viewsOf<ListAction>();

/** The columns that fit the list, as trackList.js picks them: every one while unmeasured or compact. */
function columnsOf(s: Pick<ListState, "width" | "cols" | "kind">) {
  const all = columnsFor(s.kind.listId);
  const opts = { handle: s.kind.order.kind === "own" && s.kind.order.reorder, actionsPx: actionsPxFor(s.kind.end !== "none") };
  const widths = s.cols.widths;
  const shown = !s.width || isCompact(s.width) ? all : visibleColumns(all, s.width, widths, opts);
  return { shown, grid: gridTemplate(shown, widths, opts) as string, handle: opts.handle };
}

/**
 * The list: the header (hidden while compact), its rows, each saying its place among the rows the
 * narrowing shows, and its foot: the count, or the sentinel that draws more.
 */
export function listView<A extends Tagged>(s: ListState): View<A | ListAction> {
  const n = s.matched;
  const { shown, grid, handle } = columnsOf(s);
  const compact = s.ctx.compact;
  const drawn = s.rows.length;
  const rows = s.rows.map((r, i) => trackRow(r, s.ctx, { at: i + 1, of: n }));
  const more = drawn < n
    ? v("div", { key: drawn, class: "loadmore", watch: { shown: { type: "more" } } }, "Showing " + drawn + " of " + n + " · loading more…")
    : v("div", { class: "loadmore" }, plural(n, "track"));
  return v(
    "div",
    {
      class: "tlist" + (handle ? " has-handle" : "") + (compact ? " compact" : ""),
      "data-list": s.kind.listId,
      style: { "--tlist-cols": grid },
      watch: { resized: ({ width }) => (width === s.width ? null : { type: "resized", width }) },
      // A list in a page that scrolls: a drag near the window's top or bottom scrolls the page (utsikt's
      // `scrolls: "page"`). A list in a scroller of its own is scrolled by it (upNext.ts panelView).
      autoscroll: s.kind.scrolls === "page" && s.drag ? { edge: AUTOSCROLL_EDGE, scrolled: (by) => ({ type: "drag-scrolled", by }), scrolls: "page" } : undefined,
    },
    columnHead<ListAction>(shown, s.cols, { handle }),
    // The rows' list hears a swipe's press, moves and end (utsikt v0.18.1's recipe: a ul gives pointer events).
    v("ul", { class: "trows", on: swipeListOn(s.settling, s.swipe) }, rows),
    more,
  );
}

/* ------------------------------------------------------------ the effects */

/** What a row's track and its menu do, outside the list: core.js's actions and lists.js's menu and editor. */
export interface RowNode {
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

/** What a list's root needs from around it, so that tests can supply it. */
export interface ListWorld {
  readonly doc: HostDocument;
  readonly schedule: (draw: () => void) => void;
  readonly report: (error: unknown) => void;
  readonly node: RowNode;
  /** Where the columns' widths are kept (storage.js's browserStorage). */
  readonly storage: { get(key: string): string | null; set(key: string, value: string): void };
}

/**
 * The page as a root last drew it: the keys of its rows and their indexes. A row is found on the page by
 * the index it was drawn at (`li[data-at]`), never by its order among the drawn rows: the state may
 * already hold items, or a narrowing, the last draw hasn't drawn.
 */
type Drawn = Pick<ListState, "keys" | "ats">;

/** The li drawn in `box` for `key`, and its row: by the index the last draw (`drawn`) gave it. */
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
  if (!row || !more) throw new Error("track list: no row drawn for " + key);
  return { row, more };
}

/** The heights of the rows drawn in `box`, by key: each li's border box. */
function drawnHeights(box: HTMLElement, drawn: Drawn | null): Record<RowKey, number> {
  return Object.fromEntries((drawn?.keys ?? []).flatMap((key) => {
    const found = drawnLi(box, drawn, key);
    return found ? [[key, found.li.getBoundingClientRect().height]] : [];
  }));
}

/** Where a list's effect runs: its box, what it last drew, its world, its kind, and how to give it an action. */
interface At<A> {
  readonly box: HTMLElement;
  readonly drawn: Drawn | null;
  readonly world: ListWorld;
  readonly listId: string;
  readonly act: (action: A | ListBaseAction) => void;
}

/** Runs the list's effect `e`; an owner's (`moved`, `quick`) that reaches it is a fault, said. */
export function runListEffect<A>(e: ListEffect<A>, at: At<A>): void {
  const { box, drawn, world, act } = at;
  const { node } = world;
  const fail = (error: unknown) => world.report(error);
  switch (e.type) {
    case "menu": {
      const closed = () => act({ type: "menu-closed", key: e.key });
      try {
        const { row, more } = drawnRow(box, drawn, e.key);
        const extra = e.extra.map((m) => [m.icon, m.label, () => act(m.act)] as const);
        const reopened = () => act({ type: "menu-reopened", key: e.key });
        node.menu(e.compact ? row : more, e.track, extra, reopened, closed);
      } catch (error) {
        // No menu opened: the row isn't marked open, and the fault is said.
        fail(error);
        closed();
      }
      break;
    }
    case "queue": {
      const { key, quick } = e;
      const done = e.busy ? () => act({ type: "quick-done", key, quick }) : () => {};
      node.queue(quick, e.track).catch(fail).finally(done);
      break;
    }
    case "mark":
      node.mark(e.track, e.mark, e.on);
      break;
    case "preview":
      node.preview(e.track);
      break;
    case "focus-drawn":
      world.schedule(() => act({ type: "focus-asked" })); // after the draw the state asked for, which start() scheduled first
      break;
    case "measure": {
      const { when } = e;
      const told = () => act({ type: "rows-measured", heights: drawnHeights(box, drawn), when });
      if (when === "now") told();
      else world.schedule(told); // after the draw the state asked for, which start() scheduled first
      break;
    }
    case "editor":
      try {
        node.editor(drawnRow(box, drawn, e.key).row, e.track);
      } catch (error) {
        fail(error);
      }
      break;
    case "save-widths":
      world.storage.set(widthsKey(at.listId), serializeWidths(e.widths));
      break;
    case "moved":
    case "quick":
      fail(new Error("track list " + at.listId + ": its owner took no '" + e.type + "' effect"));
      break;
  }
}

/** A root's app: its first state, its update and its view. */
export interface ListApp<S extends ListState, A extends Tagged, E> {
  readonly init: Step<S, E>;
  readonly update: (state: S, action: A) => Step<S, E>;
  readonly view: (state: S) => View<A>[];
}

/**
 * Runs a list's root on `box`. `own` runs the owner's effects and gives back the list's, which run here.
 * `stop()` draws nothing in `box` at once (utsikt asks for that when a gesture may be open, before the page
 * empties the box) and drops every action and draw after it.
 */
export function mountList<S extends ListState, A extends Tagged, E>(
  box: HTMLElement,
  app: ListApp<S, A, E>,
  world: ListWorld,
  own: (effect: E, act: (action: A) => void) => ListEffect<A> | null,
): { dispatch: Dispatch<A>; stop: () => void } {
  let gone = false;
  let drawn: Drawn | null = null;
  let draw: ((views: View<A>[]) => void) | null = null;
  const dispatch = start({ init: app.init, update: app.update, view: (s: S) => ((drawn = s), app.view(s)) }, {
    mount: (dispatch) => {
      const d = renderer(box, world.doc, (action: A) => gone || dispatch(action));
      draw = d;
      return (views) => gone || d(views);
    },
    schedule: world.schedule,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: A) => gone || dispatch(action);
      const e = own(effect, act);
      // A root's actions hold the list's own (ListBaseAction): its update hands them to listUpdate.
      if (e) runListEffect(e, { box, drawn, world, listId: app.init.state.kind.listId, act: act as (action: A | ListBaseAction) => void });
    },
  });
  const stop = () => {
    if (gone) return;
    draw?.([]);
    gone = true;
  };
  return { dispatch, stop };
}

// The one model of every utsikt track list (#274 S3, ADR-072): the rows' UI state, the pure update of
// every row, list and column action, the view of the list (the header, the rows, the foot), and the
// effects every list shares (the menu, the queue and mark requests, the preview, the editor, keeping
// the widths, the sort) with their runner. Up next's panels and view (upNext.ts), Recently played
// (recentlyPlayed.ts) and the pages' lists (rowPane.ts: the library's Tracks tab, Marked, an album, an artist,
// a playlist) are roots of it, and so are the workbench's two panes (workbenchRows.ts, #274 S4.2, S4.3).
//
// A preview list (ListKind.previews, the workbench's panes) previews where another list opens: a click on
// a row, P, and Shift+Up/Down, which previews the next track row and takes the focus there (`preview-step`).
// Space on one of its rows is the page's play/pause (player.js reads `data-previews`), and PageUp and
// PageDown are the preview timeline's (timeline.js), never a page of rows. A list may draw one tool button
// first in each row's actions cell (ListKind.tool: the library pane's Add, the playlist pane's Remove); a
// click on it is the owner's `tool` effect, and so is Delete or Backspace when the tool takes it (Tool.key).
// A tool on lines (Tool.lines) is drawn on the unavailable lines too, which then take the focus.
//
// Esc on any row lets go of it (`blur`: the focus leaves the row), and from the bare page j, k, g and G enter
// the list last used (`list-enter`, through the world's registry of mounted lists). An owner may feed its list an insertion
// cursor (`insertion`, the workbench's, ADR-062 §2), drawn as a marker on the li of the first row shown at
// its gap or after it, else below the last row shown; and put the Tab stop on a row by its index after an
// edit (`focus-at`), with the focus or without it (OwnerAction: no view gives them).
//
// A sorted list (Order "sorted") is given its items in the store's sort by its owner, and draws a header
// whose labels sort (columnHead.ts): a click gives the `sort` effect, which sorts the store (the world's
// `sort`), and the owner feeds the items sorted anew.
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
// Every list is windowed (#274 S3.2, utsikt's "Long lists"): only the rows near what is seen are drawn,
// with a gap in the place of the rest, every row one height for its layout (trackListLogic.js rowPx: wide,
// or compact at two lines, from the root font size). `windowOf(s)` is the one place the window is worked
// out, from the state alone: the update draws the rows it gives (rowsOf), and the view lays them out with
// utsikt's `windowed`, so both draw the same ones. What is seen comes from where the list scrolls
// (ListKind.scrolls): the window, for a list in a page that scrolls (`watch.viewport`), or the list's own
// `ul`, its height from `watch.resized` and its top from its `scroll`.
//
// A drag on a row's handle reorders, as utsikt's README "Drag to reorder" does it. Every row is one
// height, so the drop place is arithmetic: the dragged row's place moved by how far the pointer went and
// the list scrolled under it (`drag-scrolled`), in rows. It is never stored; the dragged row is a gesture
// (Esc cancels it), and the row moves on letting go.
//
// The drawn rows are in the state, worked out by `listUpdate` (rowsOf): a row stays the same object until
// something it shows changes, and the list it is drawn in too (listOf), so a one-row change draws that
// row alone (trackRow's memo, utsikt's "Big lists: keep rows stable").
//
// The focus is the state's (utsikt's "Focus from the state"): a row key gives `row-step`, the update moves
// the Tab stop and counts the ask, and the row it went to carries the count (RowIn.focusAsk), so the draw
// focuses it and scrolls it into view. Only a step's row carries it. A row a step goes to that isn't
// drawn is drawn by the step, and takes the focus as the draw creates it (utsikt v0.25.0), so Home, End,
// PageUp and PageDown reach the list's real ends and pages. Kept drawn wherever the window is (windowOf):
// the Tab stop, so the focus never leaves the page with a row scrolled away; the dragged row, whose handle
// holds the pointer; the row whose menu is open, the menu's anchor; and the swiped row, which holds the finger.
import { type Dispatch, start, type Step } from "./ui/app.js";
import { type HostDocument, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { type Tagged, type View, viewsOf } from "./ui/view.js";
import { type Window, windowed } from "./ui/windowed.js";
import { plural } from "./format.js";
import { LIKED, placeholderTrack } from "./logic.js";
import { playedText } from "./historyLogic.js";
import { reason } from "./errors.js";
import { actionsPxFor, columnsFor, gridTemplate, isCompact, reorderAllowed, rowPx, serializeWidths, stepTarget, visibleColumns, widthsKey } from "./trackListLogic.js";
import { type ColAct, type Cols, colsUpdate, columnHead, emptyCols, type Sort, type SortAct } from "./columnHead.js";
import {
  type Drag,
  dragBegan,
  focusable,
  type ListAct,
  type ListCtx,
  type QuickId,
  type RowAct,
  type RowIn,
  type RowKey,
  rowIn,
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
  type Tool,
  trackRow,
  unavailableIn,
  withMarks,
} from "./trackRow.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** How far beyond each edge of what is seen rows are drawn, in rows. */
const OVERSCAN_ROWS = 4;
/** Why a list that reorders doesn't while narrowed: the handle's hint and the filter bar's. */
export const REORDER_HINT = "Reordering is off while filtered";
/** How near the scroller's top or bottom (the window's, for a list in the page) a drag scrolls it, in px. */
export const AUTOSCROLL_EDGE = 56;
/** The menu's two moves, [step, icon, label] (the keys are lists.js's REORDER_KEYS). */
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
  /**
   * Where the list scrolls: in its own `ul` (a panel's), which a drag scrolls near its edges, or with
   * the page, whose window a drag scrolls near the viewport's edges.
   */
  readonly scrolls: "self" | "page";
  /** A preview list: a click, P and Shift+Up/Down preview, and PageUp/PageDown stay the preview timeline's. */
  readonly previews: boolean;
  /** The button first in each track row's actions cell, whose click is the owner's `tool` effect; null for none. */
  readonly tool: Tool | null;
}

/**
 * A list in a page of tracks (the library's Tracks tab, Marked, an album, an artist, a playlist): what plays
 * is marked, a swipe to the right queues the track last, nothing is drawn at the end, and it scrolls with
 * the page.
 */
export function pageKind(listId: string, sub: ListKind["sub"], number: ListKind["number"], order: Order): ListKind {
  return Object.freeze<ListKind>({
    listId,
    sub,
    number,
    end: "none",
    markCurrent: true,
    quick: { label: "Queue last", icon: "plus", dir: "right", does: "queue-last" },
    order,
    scrolls: "page",
    previews: false,
    tool: null,
  });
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
  /** The store's sort (core.js store.sort): a sorted list's header shows it; its owner sorted the items by it. */
  readonly sort: Sort;
}

/**
 * What a list shows of its items: all of them, the rows whose track is in `set` (the server's answer to
 * the search and filters, narrow.js matchSet) with how many filter groups were on (`filters`, for the
 * note when none match), or none, when the search failed, and why (errors.js reason).
 */
export type Narrow =
  | { readonly kind: "all" }
  | { readonly kind: "matched"; readonly set: ReadonlySet<string>; readonly filters: number }
  | { readonly kind: "failed"; readonly reason: string };

const ALL: Narrow = Object.freeze({ kind: "all" });

/**
 * The Narrow of narrow.js's narrowedView state and the context it was drawn with: on failure no rows,
 * never the unnarrowed ones. `setOf`: the set of hashes in the server's answer (the answer itself, unless
 * the lookup answers more, as the library's does).
 */
export function narrowOf(
  state: { readonly kind: string; readonly data?: unknown; readonly error?: Parameters<typeof reason>[0] },
  ctx: { readonly nFilters: number },
  setOf: (data: unknown) => ReadonlySet<string> = (data) => data as ReadonlySet<string>,
): Narrow {
  if (state.kind === "failed") return { kind: "failed", reason: reason(state.error) };
  if (state.kind === "matched") return { kind: "matched", set: setOf(state.data), filters: ctx.nFilters };
  return ALL;
}

/** Whether `a` and `b` show the same: the same kind, and the same answer, or the same failure. */
function sameNarrow(a: Narrow, b: Narrow): boolean {
  if (a.kind === "matched") return b.kind === "matched" && a.set === b.set && a.filters === b.filters;
  if (a.kind === "failed") return b.kind === "failed" && a.reason === b.reason;
  return a.kind === b.kind;
}

/**
 * The indexes in `items` of those `narrow` shows, in order: null while it shows them all (no pass over
 * them), none when the search failed. The one place a narrowing is applied: the model's rows and an
 * owner's buttons beside them (the library's bulk bar) read it.
 */
export function shownItems(items: readonly ListItem[], narrow: Narrow): readonly number[] | null {
  if (narrow.kind === "all") return null;
  if (narrow.kind === "failed") return [];
  const matches: number[] = [];
  items.forEach((item, at) => {
    const hash = hashOf(item);
    if (hash !== null && narrow.set.has(hash)) matches.push(at);
  });
  return matches;
}

/** Whether `s` shows only some of its items: reordering is off then. */
export const narrowed = (s: Pick<ListState, "narrow">) => s.narrow.kind !== "all";

/** What is seen of the rows' list: how far the top of what is seen is below the list's top, and how high it is, in px. */
export interface Seen {
  readonly top: number;
  readonly height: number;
}

export interface ListState extends ListSource {
  readonly kind: ListKind;
  /** The list's width, from utsikt's watch; 0 until it is measured (not compact, every column). */
  readonly width: number;
  /** The root font size in px (ListWorld.remPx), read as the list was mounted: the rows' height is made from it. */
  readonly rem: number;
  /** The header's columns: their widths as the user left them, as drawn, and a resize under way. */
  readonly cols: Cols;
  readonly narrow: Narrow;
  /** The indexes in the items of the rows the narrowing shows, in order; null while it shows them all. */
  readonly matches: readonly number[] | null;
  /** How many rows the narrowing shows, drawn or not: all of them while it is off. */
  readonly matched: number;
  /** What is seen of the list, where it scrolls (ListKind.scrolls): nothing, 0 high, until it is told. */
  readonly seen: Seen;
  /** The place of each drawn row among the rows the narrowing shows, in order (windowOf). */
  readonly places: readonly number[];
  /** The index in the items of each drawn row, in the order of `places`. */
  readonly ats: readonly number[];
  /**
   * The keys of the drawn rows, in the order of `places` (keyAt). A key counts the copies of its track
   * before it in the whole list, so a row keeps its key whatever the narrowing leaves out.
   */
  readonly keys: readonly RowKey[];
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
  /**
   * Where the owner's insertion cursor is (the workbench's, ADR-062 §2), drawn as a marker on the rows: a gap
   * in the items (gap i is before item i), "end" after the last, or null for none (every other list).
   */
  readonly insertion: Insertion;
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
  /** Drawn as the menu's primary item (openMenu's "primary"). */
  readonly primary?: true;
}

/** What every list is given beyond what its rows and header give, but a narrowing. */
export type ListBaseAction =
  | RowAct
  | ListAct
  | ({ readonly type: "synced" } & ListSource)
  | { readonly type: "resized"; readonly width: number }
  /** What is seen of the list changed: the window's viewport (both), or the list's own scroll (`top`) or height. */
  | { readonly type: "seen"; readonly top?: number; readonly height?: number }
  | { readonly type: "menu-closed"; readonly key: RowKey }
  /** A submenu (Set energy, Add to playlist) opened at the row, in the place of its menu: the row is open again. */
  | { readonly type: "menu-reopened"; readonly key: RowKey }
  | { readonly type: "quick-done"; readonly key: RowKey; readonly quick: QuickId }
  /** The scroller scrolled by `by` px under a drag (utsikt's autoscroll). */
  | { readonly type: "drag-scrolled"; readonly by: number }
  /** A menu's step up or down, on the items (`expect`) it was opened on: the owner's `moved`. */
  | { readonly type: "move"; readonly expect: readonly ListItem[]; readonly from: number; readonly to: number }
  /** A key on the bare page enters the list (ListWorld.lists): at its Tab stop, its first row or its last. */
  | { readonly type: "list-enter"; readonly by: ListEnter };

/** Where a key on the bare page enters a list: j and k at its Tab stop, g at its first row, G at its last (rowWorld.js). */
export type ListEnter = "stop" | "first" | "last";

/** A new narrowing of the list: the view's, never a panel's. */
export type NarrowAction = { readonly type: "narrowed"; readonly narrow: Narrow };

/** A gap of the items an owner's insertion cursor is at (ListState.insertion): before item i, after the last, or none. */
export type Insertion = number | "end" | null;

/**
 * What only a page's own list is fed by its owner, never a panel's: its insertion cursor (`insertion`), and
 * the Tab stop put on the first row the narrowing shows that takes the focus at index `at` or after it, else
 * on the last one, after an edit (`focus-at`); with `ask`, that row takes the focus too.
 */
export type OwnerAction =
  | { readonly type: "insertion"; readonly at: Insertion }
  | { readonly type: "focus-at"; readonly at: number; readonly ask: boolean };

/** What the model takes from its views: the base actions, the header's (a sorted list's sort among them), and a narrowing; its update takes an owner's too (OwnerAction). */
export type ListAction = ListBaseAction | ColAct | SortAct | NarrowAction;

/** What a list asks of the world, and what it asks its owner to do (`moved`, `quick`, `tool`). */
export type ListEffect<A = ListBaseAction> =
  | { readonly type: "menu"; readonly key: RowKey; readonly at: number; readonly compact: boolean; readonly track: ApiTrack; readonly extra: readonly MenuEntry<A>[] }
  /** A quick button's or a key's Play now, Queue next or Queue last; `busy` when its button shows it waits. */
  | { readonly type: "queue"; readonly key: RowKey; readonly quick: QuickId; readonly track: ApiTrack; readonly busy: boolean }
  | { readonly type: "mark"; readonly track: ApiTrack; readonly mark: string; readonly on: boolean }
  | { readonly type: "preview"; readonly track: ApiTrack }
  | { readonly type: "editor"; readonly key: RowKey; readonly track: ApiTrack }
  /** Keep the columns' widths (trackListLogic.js widthsKey). */
  | { readonly type: "save-widths"; readonly widths: Readonly<Record<string, number>> }
  /** Sort by `by` (narrow.js setSort): a sorted list's header was clicked. */
  | { readonly type: "sort"; readonly by: string }
  /** The owner's: the row at `from` of `expect` goes to `to` (a drop, an Alt-move, a menu's step). */
  | { readonly type: "moved"; readonly expect: readonly ListItem[]; readonly from: number; readonly to: number }
  /** The owner's: a swipe committed the quick action of the row `key`, at `at` (ListKind.quick.does "owner"). */
  | { readonly type: "quick"; readonly key: RowKey; readonly at: number }
  /** The owner's: the tool button (ListKind.tool) of the row `key`, at `at`, was pressed. */
  | { readonly type: "tool"; readonly key: RowKey; readonly at: number }
  /** Esc on the row `key`: whatever in it has the focus lets go of it. */
  | { readonly type: "blur"; readonly key: RowKey };

/**
 * The list of `source`, drawn as `kind`, with the widths the user left its columns at, its rows as high
 * as the root font size `rem` (px, ListWorld.remPx) makes them.
 */
export function listInitial(source: ListSource, widths: Readonly<Record<string, number>>, kind: ListKind, rem: number): ListState {
  const state: Omit<ListState, "rows" | "ctx"> = narrowedTo({
    ...picked(source),
    kind,
    width: 0,
    rem,
    cols: emptyCols(widths),
    narrow: ALL,
    matches: null,
    matched: 0,
    seen: { top: 0, height: 0 },
    places: [],
    ats: [],
    keys: [],
    tabStop: null,
    stepped: null,
    asked: 0,
    open: null,
    busy: {},
    coverFailed: [],
    swipe: null,
    settling: false,
    drag: null,
    insertion: null,
  });
  return derived({ ...state, rows: [], ctx: listOf(state, null) }, null, true);
}

/** The source's own fields of `s`, and nothing else an owner's action may carry. */
const picked = (s: ListSource): ListSource => ({ items: s.items, player: s.player, tracks: s.tracks, macros: s.macros, notation: s.notation, now: s.now, sort: s.sort });

const none = <S>(state: S): Step<S, ListEffect> => ({ state, effects: [] });
const doing = <S>(state: S, ...effects: ListEffect[]): Step<S, ListEffect> => ({ state, effects });

/** The track an item names, or null for an unavailable line. */
export const hashOf = (item: ListItem): string | null => (typeof item === "string" ? item : "hash" in item ? item.hash : null);

/** What an unavailable line's key begins with: no hash does. */
const LINE = "~";

/** What a row's key is made of: its track's hash, or an unavailable line's token, apart from any hash. */
const keyBase = (item: ListItem): string => hashOf(item) ?? LINE + (item as { token: string }).token;

/** The keys of a list of items as far as they were asked for: in order, the copies of each base so far, and each key's index. */
interface Keys {
  readonly keys: RowKey[];
  readonly copies: Map<string, number>;
  readonly at: Map<RowKey, number>;
}

/**
 * The keys of each list of items, worked out from its start only as far as a row was asked for. Items
 * are replaced on a change, never edited, so a list's keys stay right; a draw of the rows near the top
 * reads only those, at 10,000 rows as at 100.
 */
const keysOf = new WeakMap<readonly ListItem[], Keys>();

/**
 * The keys of `items` worked out up to `end`, or until `until` is among them: the nth copy of a base is
 * `base#n`.
 */
function keysTo(items: readonly ListItem[], end: number, until?: RowKey): Keys {
  let k = keysOf.get(items);
  if (!k) keysOf.set(items, k = { keys: [], copies: new Map(), at: new Map() });
  for (let at = k.keys.length; at < end && (until === undefined || !k.at.has(until)); at++) {
    const base = keyBase(items[at]!);
    const nth = k.copies.get(base) ?? 0;
    k.copies.set(base, nth + 1);
    const key = base + "#" + nth;
    k.keys.push(key);
    k.at.set(key, at);
  }
  return k;
}

/** The key of the item at `at` of `items`. */
const keyAt = (items: readonly ListItem[], at: number): RowKey => keysTo(items, at + 1).keys[at]!;
/** The index in `items` of the row keyed `key`, or -1: a key not met yet reads the keys on until it is, or to the end. */
const indexOfKey = (items: readonly ListItem[], key: RowKey): number => keysTo(items, items.length, key).at.get(key) ?? -1;

type Placed = Pick<ListState, "items" | "matches" | "matched">;

/** The index in the items of the row at `place` among those the narrowing shows. */
const atOfPlace = (s: Placed, place: number): number => (s.matches ? s.matches[place]! : place);

/** The place among the rows the narrowing shows of the item at `at`, or -1 when it shows none there. */
function placeOfAt(s: Placed, at: number): number {
  if (!s.matches) return at >= 0 && at < s.items.length ? at : -1;
  let [lo, hi] = [0, s.matches.length - 1];
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const m = s.matches[mid]!;
    if (m === at) return mid;
    if (m < at) lo = mid + 1;
    else hi = mid - 1;
  }
  return -1;
}

/** The place of the row keyed `key` among those the narrowing shows, or -1. */
const placeOfKey = (s: Placed, key: RowKey): number => placeOfAt(s, indexOfKey(s.items, key));

/** Every row's height in `s`, in px: one per layout (trackListLogic.js rowPx). */
const rowHeight = (s: Pick<ListState, "width" | "rem">): number => rowPx(isCompact(s.width), s.rem);

/** How far PageUp and PageDown move the focus, in rows: those seen, less one, and at least one. */
export const page = (s: Pick<ListState, "width" | "rem" | "seen">): number => Math.max(1, Math.floor(s.seen.height / rowHeight(s)) - 1);

type Windowed = Placed & Pick<ListState, "width" | "rem" | "seen" | "tabStop" | "drag" | "open" | "swipe">;

/**
 * The window of `s`: what is seen, the rows' height, the overscan, and the rows kept drawn wherever the
 * window is (the Tab stop, the dragged row, the open menu's row and the swiped row). The update and the
 * view both read it, so they draw the same rows.
 */
export function windowOf(s: Windowed): Window {
  const row = rowHeight(s);
  const kept = [s.tabStop, s.drag?.key ?? null, s.open, swipeRow(s.swipe)];
  const keep = kept.flatMap((key) => (key === null ? [] : [placeOfKey(s, key)]));
  return { top: s.seen.top, height: s.seen.height, row, overscan: OVERSCAN_ROWS * row, keep };
}

/** The places 0 to `n`, as `windowed` takes rows. */
const placesTo = (n: number) => ({ length: n, slice: (start: number, end: number) => Array.from({ length: end - start }, (_, k) => start + k) });

/** The places of the rows `s` draws, in order: `windowed`'s rows, without its gaps. */
const drawnPlaces = (s: Windowed): number[] => windowed(placesTo(s.matched), windowOf(s), (place) => place, () => -1).filter((p) => p >= 0);

/** `next`, or `prev` when it holds the same values: what didn't change keeps its array. */
const sameList = <T>(prev: readonly T[] | undefined, next: readonly T[]): readonly T[] =>
  prev && prev.length === next.length && next.every((x, i) => x === prev[i]) ? prev : next;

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
export function listUpdate<S extends ListState>(state: S, action: ListAction | OwnerAction): Step<S, ListEffect> {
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
    previews: s.kind.previews,
    tool: s.kind.tool,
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
function endOf(s: Pick<ListState, "kind" | "now">, item: ListItem): string {
  if (s.kind.end === "none" || typeof item === "string" || !("playedAt" in item)) return "";
  return playedText({ playedAt: item.playedAt }, s.now);
}

/** Whether the row of `item` takes the focus (trackRow.ts focusable): a track's, or an unavailable line with an end cell or the list's tool. */
const takesFocus = (s: Pick<ListState, "kind" | "now">, item: ListItem) => focusable({ kind: hashOf(item) === null ? "unavailable" : "track", end: endOf(s, item) }, s.kind);

/**
 * The rows `s` draws, from the rows of `was`, the state before. `fresh`: worked out from the tracks and the
 * player again, as after a sync; otherwise, while the same rows are drawn, only what the list's state marks
 * on them (the Tab stop, the open menu, a swipe, a drag) is. The list's length is in no row but the old
 * and the new last one (RowIn.last), so an item added last draws only those; a row's index is in its data, so
 * an insert or a remove draws again every drawn row after it. The Tab stop is the state's while its row is
 * drawn, else the first drawn row that takes the focus (trackRow.ts focusable), found as the rows are made.
 */
function rowsOf(s: ListState, was: ListState | null, fresh: boolean): readonly RowIn[] {
  const keys = s.keys;
  let stop = s.tabStop !== null && keys.includes(s.tabStop) ? s.tabStop : null;
  /** The Tab stop for the row `key` that can (`can`) take the focus: the first such one when the state has none drawn. */
  const stopAt = (key: RowKey, can: boolean) => (stop === null && can ? (stop = key) : stop);
  const to = s.drag ? landing(s, s.drag) : -1;
  const swiped = swipeRow(s.swipe);
  // `place` is a row's place among the rows the narrowing shows; `at`, its index in the items (they differ while narrowed).
  const marks = (key: RowKey, place: number, stop: RowKey | null): RowMarks => ({
    tabStop: key === stop,
    focusAsk: key === stop && key === s.stepped ? s.asked : null,
    open: s.open === key,
    busy: s.busy[key] ?? [],
    swipe: swiped === key ? swipeShown(s.swipe) : null,
    dragging: s.drag?.key === key,
    drop: place === to,
  });
  const prev = was?.rows ?? [];
  if (!fresh && was && was.keys === keys && was.places === s.places && was.coverFailed === s.coverFailed) {
    return sameRows(prev, prev.map((r, i) => withMarks(r, marks(r.key, s.places[i]!, stopAt(r.key, focusable(r, s.kind))))));
  }
  const before = new Map(prev.map((r) => [r.key, r]));
  const rows = keys.map((key, i): RowIn => {
    const at = s.ats[i]!;
    const item = s.items[at]!;
    const hash = hashOf(item);
    const track = hash === null ? null : trackOf(s, hash);
    const how = {
      sub: s.kind.sub,
      markCurrent: s.kind.markCurrent,
      number: numberOf(s.kind, track, at),
      end: endOf(s, item),
      last: at === s.items.length - 1,
      coverFailed: s.coverFailed.includes(key),
      ...marks(key, s.places[i]!, stopAt(key, takesFocus(s, item))),
    } as const;
    if (track === null) return stableRow(before.get(key), unavailableIn(item as { token: string; reason: string }, key, at, how));
    return stableRow(before.get(key), rowIn(track, key, at, how, s.player, s.tracks.get(track.hash)));
  });
  return sameRows(prev, rows);
}

/**
 * `s` with its window's rows (windowOf: their places, indexes and keys), its rows and its list worked out
 * from the rest of it (`was`, the state before, for the objects to keep).
 */
function derived<S extends ListState>(s: S, was: ListState | null, fresh: boolean): S {
  const ctx = listOf(s, was?.ctx ?? null);
  const places = sameList(was?.places, drawnPlaces(s));
  const ats = sameList(was?.ats, places.map((p) => atOfPlace(s, p)));
  const keys = sameList(was?.keys, ats.map((at) => keyAt(s.items, at)));
  const placed = places === s.places && ats === s.ats && keys === s.keys ? s : { ...s, places, ats, keys };
  const rows = rowsOf(placed, was, fresh);
  return rows === placed.rows && ctx === placed.ctx ? placed : { ...placed, rows, ctx };
}

/** The drag ended: as after a swipe, the click the browser may give after it is ignored until the next press. */
const dragEnded = <S extends ListState>(s: S): S => ({ ...s, drag: null, settling: true });

/**
 * Where the drag lands: its row's place, moved by how far the pointer went and the list scrolled under it,
 * in rows, to the nearest, within the list. A drag lasts only while nothing is narrowed, so a place is an
 * index; -1 when its row is gone.
 */
function landing(s: ListState, drag: Drag): number {
  const from = placeOfKey(s, drag.key);
  if (from < 0) return -1;
  const by = Math.round((drag.y - drag.startY + drag.scroll) / rowHeight(s));
  return Math.max(0, Math.min(s.matched - 1, from + by));
}

/** `state` with the row keyed `key` as the Tab stop, which takes the focus: it carries the next ask (RowIn.focusAsk). */
const asking = <S extends ListState>(state: S, key: RowKey): S => ({ ...state, tabStop: key, stepped: key, asked: state.asked + 1 });

/** The key of the row at place `place` among the rows the narrowing shows. */
const keyOfPlace = (s: ListState, place: number): RowKey => keyAt(s.items, atOfPlace(s, place));

/** The place, from `from` on by `dir` and then back the other way, of the nearest row that takes the focus; -1 when none does. */
function stopNear(s: ListState, from: number, dir: 1 | -1): number {
  const takes = (place: number) => takesFocus(s, s.items[atOfPlace(s, place)]!);
  for (let p = from; p >= 0 && p < s.matched; p += dir) if (takes(p)) return p;
  for (let p = from - dir; p >= 0 && p < s.matched; p -= dir) if (takes(p)) return p;
  return -1;
}

/**
 * A key's step from the row `from` by `by`, among the rows the narrowing shows that take the focus, drawn
 * or not: Home and End go to the first and the last of them, PageUp and PageDown a page (`page`) up or
 * down, clamped to the ends. The row it goes to is the Tab stop, and so drawn, and carries the ask.
 */
function stepTo<S extends ListState>(state: S, from: RowKey, by: RowStep): Step<S, ListEffect> {
  const at = placeOfKey(state, from);
  // A row that takes no focus gives no step; one that does may have gone since.
  if (at < 0 || !takesFocus(state, state.items[atOfPlace(state, at)]!)) return none(state);
  const last = state.matched - 1;
  const move = (n: number) => stopNear(state, Math.max(0, Math.min(last, at + n)), n < 0 ? -1 : 1);
  const to = by === "first"
    ? stopNear(state, 0, 1)
    : by === "last"
    ? stopNear(state, last, -1)
    : by === "page-up"
    ? move(-page(state))
    : by === "page-down"
    ? move(page(state))
    : move(by);
  return to < 0 ? none(state) : none(asking(state, keyOfPlace(state, to)));
}

/**
 * Shift+Up/Down on the row at `at` of a preview list: the next track row `step` away among the rows the
 * narrowing shows, past the unavailable lines, drawn or not, takes the Tab stop and the focus, and is
 * previewed. None there, nothing.
 */
function previewStep<S extends ListState>(state: S, at: number, step: number): Step<S, ListEffect> {
  if (!state.kind.previews) return none(state);
  for (let p = placeOfAt(state, at) + step; p >= 0 && p < state.matched; p += step) {
    const to = atOfPlace(state, p);
    const track = trackAt(state, state.items, to);
    if (track === null) continue;
    const key = keyAt(state.items, to);
    return doing(asking(state, key), { type: "preview", track });
  }
  return none(state);
}

/** The place of the first row the narrowing shows at index `at` or after it; `s.matched` when none is. */
function placeFrom(s: Placed, at: number): number {
  if (!s.matches) return Math.max(0, Math.min(at, s.matched));
  let [lo, hi] = [0, s.matches.length];
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (s.matches[mid]! < at) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** The index in the items of the row keyed `key`, while the narrowing shows it; else -1. */
export function atOfKey(s: Placed, key: RowKey): number {
  const place = placeOfKey(s, key);
  return place < 0 ? -1 : atOfPlace(s, place);
}

/** The index in the items of the first row the narrowing shows that takes the focus, drawn or not; null when none does. */
export function firstStop(s: ListState): number | null {
  const place = stopNear(s, 0, 1);
  return place < 0 ? null : atOfPlace(s, place);
}

/**
 * After an owner's edit: the Tab stop goes to the first row the narrowing shows that takes the focus at index `at`
 * or after it, else to the last such row, drawn or not; with `ask`, it takes the focus too (a removed row's next,
 * a moved row), else only the Tab stop moves (an add, while the focus is in another list).
 */
function focusAt<S extends ListState>(state: S, at: number, ask: boolean): Step<S, ListEffect> {
  const from = placeFrom(state, at);
  const to = from < state.matched ? stopNear(state, from, 1) : stopNear(state, state.matched - 1, -1);
  if (to < 0) return none(state);
  const key = keyOfPlace(state, to);
  return none(ask ? asking(state, key) : { ...state, tabStop: key, stepped: null });
}

/**
 * A key on the bare page enters the list: its Tab stop while the narrowing shows it, else its first row that takes
 * the focus ("stop"), or its first or last such row, drawn or not. The row it goes to is the Tab stop, and takes the
 * focus as a step's does; with none that takes it, nothing.
 */
function enter<S extends ListState>(state: S, by: ListEnter): Step<S, ListEffect> {
  const stop = by === "stop" && state.tabStop !== null ? placeOfKey(state, state.tabStop) : -1;
  const to = stop >= 0 ? stop : by === "last" ? stopNear(state, state.matched - 1, -1) : stopNear(state, 0, 1);
  return to < 0 ? none(state) : none(asking(state, keyOfPlace(state, to)));
}

/**
 * Where the insertion marker is drawn (ListState.insertion): a line above the first row the narrowing shows at the
 * gap or after it, else below the last row it shows; none without a cursor or rows.
 */
function insertMark(s: ListState): { readonly place: number; readonly side: "before" | "after" } | null {
  if (s.insertion === null || !s.matched) return null;
  const from = placeFrom(s, s.insertion === "end" ? s.items.length : s.insertion);
  return from < s.matched ? { place: from, side: "before" } : { place: s.matched - 1, side: "after" };
}

type Narrowed = Pick<ListState, "items" | "narrow" | "matches" | "matched" | "seen">;

/**
 * `s` with the rows its narrowing shows: all of them (no pass over the items), those its set holds (a
 * pass), or none. With none, its owner draws no list, so the next one drawn is scrolled to its top: what
 * is seen of it starts there.
 */
function narrowedTo<S extends Narrowed>(s: S): S {
  const matches = shownItems(s.items, s.narrow);
  const matched = matches ? matches.length : s.items.length;
  return { ...s, matches, matched, seen: matched || !s.seen.top ? s.seen : { ...s.seen, top: 0 } };
}

/**
 * `next`, whose items or narrowing are new (narrowedTo), from `state`: a swipe or a drag of a row that
 * went away is over, and so is a drag once the rows are narrowed; anything else waits for its row to come
 * back or is drawn without it.
 */
function rekeyed<S extends ListState>(state: S, next: S): Step<S, ListEffect> {
  const present = (key: RowKey) => placeOfKey(next, key) >= 0;
  const swiped = swipeRow(state.swipe);
  const swipe = swiped === null || present(swiped) ? state.swipe : null;
  if (!state.drag) return none({ ...next, swipe });
  return none(present(state.drag.key) && !narrowed(next) ? { ...next, swipe } : dragEnded({ ...next, swipe }));
}

function act<S extends ListState>(state: S, action: ListAction | OwnerAction): Step<S, ListEffect> {
  // An action comes from a row, drawn or once drawn, or names one: its index in the items, or -1 when the narrowing shows none such.
  const atOf = (key: RowKey) => {
    const place = placeOfKey(state, key);
    return place < 0 ? -1 : atOfPlace(state, place);
  };
  const quick = state.kind.quick;
  switch (action.type) {
    case "synced": {
      // The same items, narrowed the same: the rows shown are those already found (no pass over the items).
      const next = { ...state, ...picked(action) };
      return rekeyed(state, action.items === state.items ? next : narrowedTo(next));
    }
    case "col-sort":
      return doing(state, { type: "sort", by: action.by });
    case "narrowed":
      return sameNarrow(state.narrow, action.narrow) ? none(state) : rekeyed(state, narrowedTo({ ...state, narrow: action.narrow }));
    case "seen": {
      const seen = { top: action.top ?? state.seen.top, height: action.height ?? state.seen.height };
      if (seen.top === state.seen.top && seen.height === state.seen.height) return none(state);
      // A scroll that draws the same rows draws nothing: the state keeps what was seen when they were drawn.
      // Otherwise listUpdate works the new rows out, once.
      const next = { ...state, seen };
      return none(seen.height === state.seen.height && sameList(state.places, drawnPlaces(next)) === state.places ? state : next);
    }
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
      return none({ ...state, drag: dragBegan(action.key, action.pointerId, action.y) });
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
      // nothing is narrowed, so a row's place is its index.
      const from = atOf(drag.key);
      const to = landing(state, { ...drag, y: action.y });
      return from < 0 || to < 0 || to === from ? none(next) : doing(next, { type: "moved", expect: state.items, from, to });
    }
    case "resized":
      // Another width may switch to the compact layout, whose rows are taller: the window follows (derived).
      return none({ ...state, width: action.width });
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
    case "insertion":
      return none(state.insertion === action.at ? state : { ...state, insertion: action.at });
    case "focus-at":
      return focusAt(state, action.at, action.ask);
    case "row-step":
      return stepTo(state, action.key, action.by);
    case "list-enter":
      return enter(state, action.by);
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
  // A line's tool and keys act on any line, an unavailable one too (Tool.lines).
  if (action.type === "row-tool" || (action.type === "row-key" && action.act.type === "delete")) {
    const at = atOf(action.key);
    const tool = state.kind.tool;
    const takes = action.type === "row-tool" || tool?.key === "Delete";
    return at >= 0 && tool && takes ? doing(state, { type: "tool", key: action.key, at }) : none(state);
  }
  if (action.type === "row-key" && action.act.type === "let-go") return doing(state, { type: "blur", key: action.key });
  // The rest act on a row's track.
  const at = atOf(action.key);
  const track = at < 0 ? null : trackAt(state, state.items, at);
  if (track === null) return none(state); // a row an earlier action took away, or an unavailable line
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
        case "preview-step":
          return previewStep(state, at, act.step);
        case "repeat": // a held key that plays, previews, edits or marks does nothing again
          return none(state);
      }
    }
  }
  return none(state);
}

/* ------------------------------------------------------------ the view */

const v = viewsOf<ListAction>();

/** The columns that fit the list: every one while unmeasured or compact. */
function columnsOf(s: Pick<ListState, "width" | "cols" | "kind">) {
  const all = columnsFor(s.kind.listId);
  const opts = { handle: s.kind.order.kind === "own" && s.kind.order.reorder, actionsPx: actionsPxFor(s.kind.end !== "none" || s.kind.tool !== null) };
  const widths = s.cols.widths;
  const shown = !s.width || isCompact(s.width) ? all : visibleColumns(all, s.width, widths, opts);
  return { shown, grid: gridTemplate(shown, widths, opts) as string, handle: opts.handle };
}

/** A gap in the place of the rows not drawn before the row at `before` (utsikt's `windowed`). */
const gap = (height: number, before: number) =>
  v("li", { key: "gap " + before, class: "gap", "aria-hidden": "true", style: { "--height": height + "px" } });

/**
 * What is seen of the rows' list, told by the `ul`: the window's viewport for a list in a page that
 * scrolls; the list's own height and scroll for one that scrolls itself.
 */
function seenBy(s: ListState) {
  const list = swipeListOn(s.settling, s.swipe);
  if (s.kind.scrolls === "page") {
    return { on: list, watch: { viewport: ({ top, height }: Seen) => ({ type: "seen", top, height }) as const } };
  }
  return {
    on: { ...list, scroll: (e: { readonly currentTarget: { readonly scrollTop: number } }) => ({ type: "seen", top: e.currentTarget.scrollTop }) as const },
    watch: { resized: ({ height }: { readonly height: number }) => (height === s.seen.height ? null : { type: "seen", height } as const) },
  };
}

/**
 * The list: the header (hidden while compact), the rows of its window, each saying its place among the
 * rows the narrowing shows, with gaps in the place of the rest, and its foot, the count.
 */
export function listView<A extends Tagged>(s: ListState): View<A | ListAction> {
  const n = s.matched;
  const { shown, grid, handle } = columnsOf(s);
  const compact = s.ctx.compact;
  const win = windowOf(s);
  const drawn = new Map(s.places.map((place, i) => [place, s.rows[i]!]));
  const rowAt = (place: number): RowIn => {
    const r = drawn.get(place);
    if (!r) throw new Error("track list " + s.kind.listId + ": its window draws place " + place + ", which its update didn't");
    return r;
  };
  const mark = insertMark(s);
  const rows = windowed(
    { length: n, slice: (start) => [rowAt(start)] },
    win,
    (r, place) => trackRow(r, s.ctx, { at: place + 1, of: n, insert: mark?.place === place ? mark.side : null }),
    gap,
  );
  return v(
    "div",
    {
      class: "tlist" + (handle ? " has-handle" : "") + (compact ? " compact" : "") + (s.kind.scrolls === "self" ? " scrolls" : ""),
      "data-list": s.kind.listId,
      style: { "--tlist-cols": grid },
      watch: { resized: ({ width }) => (width === s.width ? null : { type: "resized", width }) },
    },
    columnHead<ListAction>(shown, s.cols, { handle, sort: s.kind.order.kind === "sorted" ? s.sort : null }),
    // The rows' list hears a swipe's press, moves and end (utsikt v0.18.1's recipe: a ul gives pointer
    // events), and tells what is seen of it. A drag near the edges of where it scrolls (its own, or the
    // window's) scrolls that (utsikt's autoscroll).
    v("ul", {
      class: "trows windowed",
      style: { "--row": win.row + "px" },
      ...seenBy(s),
      autoscroll: s.drag ? { edge: AUTOSCROLL_EDGE, scrolled: (by) => ({ type: "drag-scrolled", by }), scrolls: s.kind.scrolls } : undefined,
    }, rows),
    v("div", { class: "loadmore" }, plural(n, "track")),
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
    extra: readonly (readonly [string, string, () => unknown, "primary"?])[],
    onOpen: () => unknown,
    onClose: () => unknown,
  ) => unknown;
}

/** What a list's root needs from around it, so that tests can supply it. */
export interface ListWorld {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  readonly report: (error: unknown) => void;
  readonly node: RowNode;
  /** Where the columns' widths are kept (storage.js's browserStorage). */
  readonly storage: { get(key: string): string | null; set(key: string, value: string): void };
  /** The root font size in px, which the rows' height is made from (trackListLogic.js rowPx). */
  readonly remPx: () => number;
  /** Sorts by `by` (narrow.js setSort): the store's sort, which every sorted list follows. */
  readonly sort: (by: string) => unknown;
  /** The lists mounted on the page, which the bare page's keys enter (rowWorld.js): mountList adds each, and its stop drops it. */
  readonly lists: ListRegistry;
}

/** Where a mounted list says the bare page's keys may enter it: `add` gives how (`enter`), and returns how to drop it. */
export interface ListRegistry {
  readonly add: (box: HTMLElement, enter: (by: ListEnter) => void) => () => void;
}

/**
 * The page as a root last drew it: the keys of its rows and their indexes. A row is found on the page by
 * the index it was drawn at (`li[data-at]`), never by its order among the drawn rows: the state may
 * already hold items, or a narrowing, the last draw hasn't drawn.
 */
type Drawn = Pick<ListState, "keys" | "ats">;

/** The li drawn in `box` for `key`, found by the index the last draw (`drawn`) gave it; null when it drew none. */
function drawnLi(box: HTMLElement, drawn: Drawn | null, key: RowKey): HTMLElement | null {
  const i = drawn ? drawn.keys.indexOf(key) : -1;
  return i < 0 ? null : box.querySelector<HTMLElement>('li[data-at="' + drawn!.ats[i] + '"]');
}

/** The row drawn in `box` for `key`, and its menu button: found by the index the last draw (`drawn`) gave it. */
function drawnRow(box: HTMLElement, drawn: Drawn | null, key: RowKey): { row: HTMLElement; more: HTMLElement } {
  const li = drawnLi(box, drawn, key);
  const row = li?.querySelector<HTMLElement>(".trow[data-mid]");
  const more = row?.querySelector<HTMLElement>('button[aria-haspopup="menu"]');
  if (!row || !more) throw new Error("track list: no row drawn for " + key);
  return { row, more };
}

/** Where a list's effect runs: its box, what it last drew, its world, its kind, and how to give it an action. */
interface At<A> {
  readonly box: HTMLElement;
  readonly drawn: Drawn | null;
  readonly world: ListWorld;
  readonly listId: string;
  readonly act: (action: A | ListBaseAction) => void;
}

/** Runs the list's effect `e`; an owner's (`moved`, `quick`, `tool`) that reaches it is a fault, said. */
export function runListEffect<A>(e: ListEffect<A>, at: At<A>): void {
  const { box, drawn, world, act } = at;
  const { node } = world;
  const fail = (error: unknown) => world.report(error);
  switch (e.type) {
    case "menu": {
      const closed = () => act({ type: "menu-closed", key: e.key });
      try {
        const { row, more } = drawnRow(box, drawn, e.key);
        const extra = e.extra.map((m) => (m.primary ? [m.icon, m.label, () => act(m.act), "primary"] as const : [m.icon, m.label, () => act(m.act)] as const));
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
    case "sort":
      world.sort(e.by);
      break;
    case "blur": {
      // The row, or a button in it, lets go of the focus; one the focus already left keeps what has it now.
      const li = drawnLi(box, drawn, e.key);
      const active = world.doc.activeElement as unknown as HTMLElement | null;
      if (li && active && li.contains(active)) active.blur();
      break;
    }
    case "moved":
    case "quick":
    case "tool":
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
 * The list is in the world's registry (ListWorld.lists) while it runs, for the bare page's keys.
 * `stop()` draws nothing in `box` at once (utsikt asks for that when a gesture may be open, before the page
 * empties the box), drops the list from the registry, and every action and draw after it.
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
  // An action whose update keeps the state, such as a place told that draws the same rows, gives the
  // same screen, which utsikt draws as nothing and measures nothing after (v0.26.0): else a list that
  // moves under the window (the view's entrance fade) would be drawn and measured each frame.
  const view = (s: S) => ({ state: s, views: app.view(s) });
  const dispatch = start<S, A, E, ReturnType<typeof view>>({ init: app.init, update: app.update, view }, {
    mount: (dispatch) => {
      const d = renderer(box, world.doc, (action: A) => gone || dispatch(action), { frames: world.frames });
      draw = d;
      return (screen) => {
        if (gone) return;
        d(screen.views);
        // Drawn only once the draw ended: one that threw is drawn again by the next action (ui/app.ts).
        drawn = screen.state;
      };
    },
    schedule: world.frames.draw,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: A) => gone || dispatch(action);
      const e = own(effect, act);
      // A root's actions hold the list's own (ListBaseAction): its update hands them to listUpdate.
      if (e) runListEffect(e, { box, drawn, world, listId: app.init.state.kind.listId, act: act as (action: A | ListBaseAction) => void });
    },
  });
  // The bare page's keys enter the list while it runs; a root's actions hold the list's own, as above.
  const drop = world.lists.add(box, (by) => gone || (dispatch as Dispatch<A | ListBaseAction>)({ type: "list-enter", by }));
  const stop = () => {
    if (gone) return;
    drop();
    draw?.([]);
    gone = true;
  };
  return { dispatch, stop };
}

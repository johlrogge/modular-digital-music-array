// The track row as an utsikt view (#274, S1): what lists.js's trackRow draws as DOM nodes, drawn from
// plain data. The utsikt lists (trackListView.ts: Up next, Recently played) draw their rows with it; the other lists still draw lists.js's,
// and the tests draw a track both ways and compare (trackRow.test.ts).
// What both ways read is in one place: the cell texts (CELL_FMT, COLUMNS, techLine), the preview rule
// (previewAction), the keys (rowKeyAction, the key lists) and the menu (trackMenuItems, which the page
// opens on a row-open action).
//
// Deliberate differences from the DOM row (approved, Ludwig questions 789 and 794): a cell that does not
// fit is left out, not `hidden`; a busy quick button is dimmed by the CSS (`.qa[aria-busy="true"]`), not
// by an inline opacity. The li's position and the title cell's min-width are app.css rules too, since
// utsikt takes no inline style. The li says its place among the rows the list shows (aria-posinset, aria-setsize,
// #274 S3.1), which the DOM row doesn't. An unavailable playlist line is a row of its own kind (UnavailableIn).
// A row moves the focus a page on PageUp and PageDown (#274 S3.2), which a DOM row leaves to the browser; a
// preview row leaves them too, to the preview timeline (#274 S4.2). A row may draw a tool button first in its
// actions cell (ListCtx.tool, the workbench's Add or Remove), as the DOM row draws its `end` buttons; a tool on
// Delete takes Delete and Backspace too, and a tool on lines is drawn on the unavailable lines, which then take
// the focus (#274 S4.3). Esc on a row lets go of it (`let-go`), as the DOM rows' rowNav does. The insertion
// marker is the li's class (`ins-before`, `ins-after`), outside the row's memo.
import { type Element as ViewOf, memo, type View, viewsOf } from "./ui/view.js";
import { glyph, sleeve } from "./listViews.js";
import {
  actionsLabel,
  CELL_FMT,
  handleTitle,
  keyPlace,
  ownsKey,
  PAGE_KEYS,
  PLAY_NOW_QUICK,
  previewAction,
  QUEUE_LAST_QUICK,
  QUEUE_NEXT_QUICK,
  REORDER_KEYS,
  ROW_ACTION_KEYS,
  ROW_KEYS,
  DELETE_KEYS,
  lineKeyAction,
  rowKeyAction,
  rowLabel,
  rowStepAction,
  SWIPE_THRESHOLD,
} from "./lists.js";
import { COLUMNS, techLine } from "./trackListLogic.js";
import { lockAxis, shouldCommit } from "./swipeLogic.js";
import { isIdle, LIKED, likeView, markLabel, trackTitle } from "./logic.js";
import type { ApiPlayer, ApiTrack } from "../../types/api.d.ts";

/** A row's identity in its list: the track's hash and which copy of it, `hash#nth` (a list may hold a track twice; trackListView.ts rowKeys). */
export type RowKey = string;

/** A row's quick buttons: Play now, Queue next, Queue last. */
export type QuickId = "now" | "next" | "last";

/** What a key in a row does: lists.js's rowKeyAction. */
export type RowKeyAct = NonNullable<ReturnType<typeof rowKeyAction>>;

/** Where a row key moves the focus: a row up or down, a page up or down, or the list's first or last row (lists.js rowStepAction). */
export type RowStep = NonNullable<ReturnType<typeof rowStepAction>>;

/** What a row gives. The page runs them: the menu (trackMenuItems), the queue actions, the editor. */
export type RowAct =
  | { readonly type: "row-open"; readonly key: RowKey; readonly anchor: "row" | "more" }
  | { readonly type: "row-preview"; readonly key: RowKey }
  | { readonly type: "row-quick"; readonly key: RowKey; readonly quick: QuickId }
  | { readonly type: "row-like"; readonly key: RowKey }
  /** The row's tool button (ListCtx.tool) was pressed. */
  | { readonly type: "row-tool"; readonly key: RowKey }
  | { readonly type: "row-key"; readonly key: RowKey; readonly act: RowKeyAct }
  | { readonly type: "row-focus"; readonly key: RowKey }
  /** A key moves the focus from the row `key` (Up/Down, j/k, PageUp/PageDown, Home/End, g/G): the page's state names the row it goes to. */
  | { readonly type: "row-step"; readonly key: RowKey; readonly by: RowStep }
  | { readonly type: "row-cover-failed"; readonly key: RowKey }
  /**
   * A touch moved on the row while the list's swipe is under way, and the row takes it (takesSwipe):
   * where it is now, not how far it went, so a move that comes before the draw loses nothing.
   */
  | { readonly type: "row-swipe-moved"; readonly key: RowKey; readonly pointerId: number; readonly x: number; readonly y: number }
  /** A press of the main button on the row's handle: a drag begins, the pointer at `y`. */
  | { readonly type: "row-drag-began"; readonly key: RowKey; readonly pointerId: number; readonly y: number }
  | { readonly type: "row-drag-moved"; readonly key: RowKey; readonly pointerId: number; readonly y: number }
  /** Let go at `y`: the row moves to where it was dropped. */
  | { readonly type: "row-drag-ended"; readonly key: RowKey; readonly pointerId: number; readonly y: number }
  /** The browser took the pointer, or the handle lost it: the drag ends with no move. */
  | { readonly type: "row-drag-dropped"; readonly key: RowKey; readonly pointerId: number }
  /** Esc: the drag ends with no move. */
  | { readonly type: "row-drag-cancelled"; readonly key: RowKey };

/** What the element holding a list's rows gives (swipeListOn): it hears a swipe's press and end, and captures nothing. */
export type ListAct =
  /** A touch came down in the list, not on a handle: a swipe may begin, once a row takes it. */
  | { readonly type: "list-touched"; readonly pointerId: number; readonly x: number; readonly y: number }
  /** Any other press while a gesture settles: the next click is a click again. */
  | { readonly type: "list-pressed" }
  /** The touch moved while no row has taken it: a move more down than across makes it a scroll for good. */
  | { readonly type: "list-swipe-moved"; readonly pointerId: number; readonly x: number; readonly y: number }
  | { readonly type: "list-swipe-ended"; readonly pointerId: number }
  /** The browser took the touch (a scroll): the swipe is dropped. */
  | { readonly type: "list-swipe-dropped"; readonly pointerId: number };

/** A swipe on a row, from the page's state: how far it is (px, in the swipe's direction), and whether letting go commits. */
export interface RowSwipe {
  readonly dx: number;
  readonly armed: boolean;
}

/**
 * A swipe under way, as the page's state holds it (utsikt's README "Swipe to remove"): what has the touch
 * (`by`: nothing yet, the row that took it, or a scroll for good, which no row takes after that), where it
 * began, how far it went along the swipe's direction (`mx`, negative the wrong way) and down (`my`), and the
 * axis it locked to (swipeLogic.js). A scroll stays the gesture until its finger is up, so a second finger
 * meanwhile starts nothing.
 */
export interface Swipe {
  readonly by: { readonly row: RowKey } | "scroll" | null;
  readonly pointerId: number;
  readonly x0: number;
  readonly y0: number;
  readonly mx: number;
  readonly my: number;
  readonly axis: "x" | "y" | null;
}

/** The row that has the touch of `s`, if one has. */
export const swipeRow = (s: Swipe | null): RowKey | null => (s?.by && s.by !== "scroll" ? s.by.row : null);

/** How far a row follows the finger, in px. */
export const SWIPE_MAX = 160;

/** A touch went down in the list at (x, y): no row has taken it yet. */
export const swipeBegan = (pointerId: number, x: number, y: number): Swipe =>
  Object.freeze({ by: null, pointerId, x0: x, y0: y, mx: 0, my: 0, axis: null });

const travel = (s: Swipe, x: number, y: number, dir: "left" | "right") => ({ mx: (x - s.x0) * (dir === "left" ? -1 : 1), my: y - s.y0 });

/**
 * Whether the row `key` takes the touch `pointerId` at (x, y) of the swipe `s`: it took it already, or
 * nothing has it and the finger went past the slop (swipeLogic.js AXIS_LOCK_PX) more across than down, the
 * swipe's way. Short of that a touch captures nothing, so a tap on a button in the row stays its click; a
 * scroll no row takes.
 */
export function takesSwipe(s: Swipe | null, key: RowKey, pointerId: number, x: number, y: number, dir: "left" | "right"): boolean {
  if (!s || s.pointerId !== pointerId) return false;
  if (s.by !== null) return swipeRow(s) === key;
  const { mx, my } = travel(s, x, y, dir);
  return lockAxis(null, mx, my) === "x" && mx > 0;
}

/** Whether the touch at (x, y) makes the swipe `s` a scroll: past the slop, more down than across. */
export function swipeIsScroll(s: Swipe, x: number, y: number, dir: "left" | "right"): boolean {
  const { mx, my } = travel(s, x, y, dir);
  return lockAxis(s.axis, mx, my) === "y";
}

/** The swipe taken by the row `key`, the touch at (x, y), for a swipe to `dir`; a scroll for good once it locks down. */
export function swipeMoved(s: Swipe, key: RowKey, x: number, y: number, dir: "left" | "right"): Swipe {
  const { mx, my } = travel(s, x, y, dir);
  const axis: Swipe["axis"] = lockAxis(s.axis, mx, my);
  return Object.freeze({ ...s, by: axis === "y" ? "scroll" : { row: key }, mx, my, axis });
}

/**
 * What a row's moves read of the list's swipe `s` (takesSwipe): all of it while nothing has the touch, and
 * then only its finger and what has it, so that a swipe's moves change it for no row but the one swiped.
 */
export function swipeGate(s: Swipe | null): Swipe | null {
  return s && s.by !== null ? Object.freeze({ ...s, x0: 0, y0: 0, mx: 0, my: 0, axis: null }) : s;
}

/** The swipe `s` as a scroll for good: no row takes it after this. */
export const swipeScrolls = (s: Swipe): Swipe => Object.freeze({ ...s, by: "scroll" });

/** What the row shows of a swipe: nothing until it locked across, then the distance (at most SWIPE_MAX) and whether letting go commits. */
export function swipeShown(s: Swipe | null): RowSwipe | null {
  if (!s || s.axis !== "x") return null;
  const dx = Math.max(0, Math.min(SWIPE_MAX, s.mx));
  return Object.freeze({ dx, armed: dx >= SWIPE_THRESHOLD });
}

/** What letting go does: `commit` runs the row's quick action; `moved` says the browser's click after it is the swipe's, not a tap. */
export function swipeEnd(s: Swipe): { readonly commit: boolean; readonly moved: boolean } {
  return { commit: swipeRow(s) !== null && shouldCommit(s.axis, s.mx, s.my, SWIPE_THRESHOLD), moved: (swipeShown(s)?.dx ?? 0) > 8 };
}

/** Whether a pointer event began on a drag handle: the handle's, not a swipe's. */
function onHandle(event: Event): boolean {
  const target = event.target as Element | null;
  return !!target?.closest?.(".handle");
}

/**
 * The `on` of the element that holds a list's rows, as utsikt's swipe recipe has it: it hears the press
 * and the end, and captures nothing. `settling`: a swipe or a drag just ended, so a press that isn't a
 * touch says it is over. While the page's `swipe` waits for a row to take it, the list hears its moves
 * too, so that a scroll ends it.
 */
export function swipeListOn(settling: boolean, swipe: Swipe | null) {
  const waiting = swipe !== null && swipe.by === null;
  return {
    ...(waiting
      ? {
        pointermove: (event: PointerEvent): ListAct | null =>
          event.pointerType === "touch" ? { type: "list-swipe-moved", pointerId: event.pointerId, x: event.clientX, y: event.clientY } : null,
      }
      : {}),
    pointerdown: (event: PointerEvent): ListAct | null =>
      event.pointerType === "touch" && !onHandle(event)
        ? { type: "list-touched", pointerId: event.pointerId, x: event.clientX, y: event.clientY }
        : settling
        ? { type: "list-pressed" }
        : null,
    pointerup: (event: PointerEvent): ListAct | null => (event.pointerType === "touch" ? { type: "list-swipe-ended", pointerId: event.pointerId } : null),
    pointercancel: (event: PointerEvent): ListAct => ({ type: "list-swipe-dropped", pointerId: event.pointerId }),
  };
}

/** A drag under way, as the page's state holds it: the row, where the pointer began and is, and how far the list scrolled since. */
export interface Drag {
  readonly key: RowKey;
  readonly pointerId: number;
  readonly startY: number;
  readonly y: number;
  readonly scroll: number;
}

/** A press on the handle of the row `key` at `y`. */
export const dragBegan = (key: RowKey, pointerId: number, y: number): Drag => Object.freeze({ key, pointerId, startY: y, y, scroll: 0 });

/** The preview button and the preview row's words: previewAction without its run. */
export interface RowPreview {
  readonly previewing: boolean;
  readonly icon: string;
  readonly verb: string;
  readonly label: string;
}

/**
 * What every row has, a track's or an unavailable line's: its place in the list, its number and end
 * cells, and what the list's state marks on it. Plain frozen data: no function in it, so an unchanged
 * row can be the same object from one draw to the next (stableRow), and utsikt's memo skips drawing it
 * (trackRow).
 */
interface RowAt {
  readonly key: RowKey;
  /**
   * The row's index in its list's rows (Up next: its queue index), `data-at`, and what Alt+Up and Alt+Down
   * move it by: an insert or a remove changes it for every row after, so those rows are drawn again.
   */
  readonly at: number;
  /** It is the list's last row: Alt+Down moves it nowhere. Only the old and the new last row change when the list grows. */
  readonly last: boolean;
  /** What the num column shows (a playlist's line number, an album's track number). */
  readonly number: string;
  /** The text first in the actions cell (Recently played: when it was played); "" for none. */
  readonly end: string;
  /** The quick buttons whose request is out. */
  readonly busy: readonly QuickId[];
  /** The list's one row in the Tab order (the roving tabindex). */
  readonly tabStop: boolean;
  /**
   * The page's token for asking the focus to this row (utsikt's `focus: { when }`), on the row a key
   * stepped to; null on the others. A draw that keeps the row and finds the token changed focuses it and
   * scrolls it into view; one with the same token asks nothing, so a redraw leaves the focus where it is.
   */
  readonly focusAsk: number | null;
  /** Its menu is open (`.sel`). */
  readonly open: boolean;
  /** The swipe on it, from the page's state (utsikt's pointer events); null at rest. */
  readonly swipe: RowSwipe | null;
  /** It is being dragged to a new place (`.dragging`), from the page's state. */
  readonly dragging: boolean;
  /** A drag would land it here (`.drop`: the line on its side the dragged row comes from). */
  readonly drop: boolean;
}

/** A track's row. */
export interface TrackIn extends RowAt {
  readonly kind: "track";
  readonly hash: string;
  readonly title: string;
  readonly artist: string;
  /** The line under the title: the artist or the album. */
  readonly sub: string;
  /** BPM, key and energy under the title of a compact row. */
  readonly tech: string;
  /** The text of each text column (album, bpm, key, energy, added, duration), by column id. */
  readonly cells: Readonly<Record<string, string>>;
  /** The name the placeholder sleeve is drawn from. */
  readonly art: string;
  /** The cover's URL; null for none, or once it failed to load. */
  readonly cover: string | null;
  /** The marks as the catalogue has them: the heart and the chips. */
  readonly marks: readonly string[];
  /** It is what plays (the ▶ and the accent). */
  readonly current: boolean;
  readonly preview: RowPreview;
  /** The player plays (a preview row says it would pause). */
  readonly playing: boolean;
}

/**
 * A playlist line the library could not resolve, in its place (lists.js's unavailableRow): dimmed, the
 * reason under the usual fallback title, no actions but its end cell. Only with an end cell can it take
 * the focus; without one it has no tabindex, and a key's step goes past it (focusable).
 */
export interface UnavailableIn extends RowAt {
  readonly kind: "unavailable";
  readonly token: string;
  readonly title: string;
  readonly reason: string;
}

/** One row of a list: a track's, or an unavailable line's. */
export type RowIn = TrackIn | UnavailableIn;

/**
 * Whether a key or a click can focus `r` in a list drawn as `c`: a track's row, or an unavailable line with an end
 * cell or with the list's tool (Tool.lines: the workbench's Remove).
 */
export const focusable = (r: Pick<RowIn, "kind" | "end">, c: Pick<ListCtx, "tool">): boolean => r.kind === "track" || r.end !== "" || !!c.tool?.lines;

/**
 * Where a row is among the rows its list shows, drawn or not (while narrowed, those the narrowing shows):
 * `aria-posinset`, from 1, and `aria-setsize`, drawn on the li, outside the row's memo.
 */
export interface RowPos {
  readonly at: number;
  readonly of: number;
  /** The insertion marker on the row (the workbench's cursor, ADR-062 §2): a line above it or below it, or none. */
  readonly insert?: "before" | "after" | null;
}

/** How a list draws its rows, the same for each of them: plain data too. */
export interface ListCtx {
  /** The ids of the columns that fit, in order (trackListLogic: columnsFor, visibleColumns). */
  readonly columns: readonly string[];
  /** A narrow list: the menu opens at the row, not at the more button. */
  readonly compact: boolean;
  /** A drag handle first, dimmed with `hint` while the list can't be reordered. */
  readonly reorder: { readonly enabled: boolean; readonly hint: string } | null;
  /**
   * The workbench's preview rows: a click previews, Shift+Up/Down previews the next track row, Space is the
   * page's play/pause (`data-previews`, which player.js reads), and PageUp/PageDown are the timeline's.
   */
  readonly previews: boolean;
  /** The button first in the actions cell (the workbench's Add). */
  readonly tool: Tool | null;
  /** The swipe's action (Up next: Remove, to the left). */
  readonly quick: { readonly label: string; readonly icon: string; readonly dir: "left" | "right" };
  /** The node's macro marks, in key order (Shift+1, ...). */
  readonly macros: readonly string[];
  /** A drag is under way in the list: no handle starts another (a second pointer captures nothing). */
  readonly dragging: boolean;
  /** The list's swipe under way, from the page's state: a row's moves say whether it takes it (takesSwipe). */
  readonly swipe: Swipe | null;
}

/**
 * A row's tool button: its icon, and what it does, which its label says with the track's title after it ("Add
 * “title”"); `key`, the key that does it too (Delete, which Backspace does as well: the workbench's Remove), or
 * null; and `lines`, whether unavailable lines have it too, which then take the focus.
 */
export interface Tool {
  readonly icon: string;
  readonly label: string;
  readonly key: "Delete" | null;
  readonly lines: boolean;
}

/** The player as the console keeps it: the node's, with the preview it is in, if any. */
export type RowPlayer = ApiPlayer & { readonly preview?: unknown };

/** What the list knows of a row that the track doesn't say. */
export interface RowHow {
  readonly sub: "artist" | "album";
  /** Whether the row of what plays is marked (Up next doesn't). */
  readonly markCurrent: boolean;
  readonly number: string;
  /** The end cell's text (RowAt.end). */
  readonly end: string;
  /** It is the list's last row (RowIn.last). */
  readonly last: boolean;
  readonly tabStop: boolean;
  readonly focusAsk: number | null;
  readonly open: boolean;
  readonly busy: readonly QuickId[];
  readonly coverFailed: boolean;
  readonly swipe: RowSwipe | null;
  readonly dragging: boolean;
  readonly drop: boolean;
}

/** The columns whose text is the column registry's. */
const TEXT_COLUMNS = Object.values(COLUMNS).filter((c) => !["art", "num", "title", "actions"].includes(c.id));

/**
 * The row of `t` at `at`, keyed `key`, from the player and the catalogue's copy of the track
 * (`catalogued`): the energy and the marks are the catalogue's, as lists.js repaints them on a marks event.
 */
export function rowIn(
  t: ApiTrack,
  key: RowKey,
  at: number,
  how: RowHow,
  player: RowPlayer,
  catalogued: ApiTrack | undefined,
): TrackIn {
  const title = trackTitle(t);
  const now = catalogued ?? t;
  const pa = previewAction(t, player);
  const cells: Record<string, string> = {};
  for (const c of TEXT_COLUMNS) cells[c.id] = c.text(c.id === "energy" ? now : t, CELL_FMT);
  return Object.freeze({
    kind: "track",
    key,
    at,
    last: how.last,
    hash: t.hash,
    title,
    artist: t.artist || "",
    sub: (how.sub === "album" ? t.album : t.artist) || "",
    tech: techLine(t, CELL_FMT),
    cells: Object.freeze(cells),
    number: how.number,
    end: how.end,
    art: t.album || title,
    cover: how.coverFailed ? null : t.cover_url,
    marks: Object.freeze([...(now.marks || [])]),
    current: how.markCurrent && player.now === t.hash && !isIdle(player),
    preview: Object.freeze({ previewing: pa.previewing, icon: pa.icon, verb: pa.verb, label: pa.label }),
    playing: player.state === "playing",
    ...marksOf(how),
  });
}

/** The row of the unavailable line `line` at `at`, keyed `key`. */
export function unavailableIn(line: { readonly token: string; readonly reason: string }, key: RowKey, at: number, how: RowHow): UnavailableIn {
  return Object.freeze({
    kind: "unavailable",
    key,
    at,
    last: how.last,
    number: how.number,
    end: how.end,
    token: line.token,
    title: trackTitle(null),
    reason: line.reason,
    ...marksOf(how),
  });
}

function same(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  const [ka, kb] = [Object.keys(a), Object.keys(b)];
  return ka.length === kb.length && ka.every((k) => same((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]));
}

/** `next`, or `prev` when it holds the same plain data: what a draw compares by reference stays the same object. */
export function stable<T>(prev: T | undefined, next: T): T {
  return prev !== undefined && same(prev, next) ? prev : next;
}

/** `next`, or `prev` when nothing in it changed: an unchanged row stays the same object from draw to draw. */
export const stableRow = <R extends RowIn>(prev: RowIn | undefined, next: R): R => stable(prev as R | undefined, next);

/** What a row shows of the list's state, as against its track's: what changes without a track or player change. */
export type RowMarks = Pick<RowHow, "tabStop" | "focusAsk" | "open" | "busy" | "swipe" | "dragging" | "drop">;

/** `r` with the list's marks of `marks`; `r` itself when they are the ones it has. */
export function withMarks<R extends RowIn>(r: R, marks: RowMarks): R {
  const next: R = { ...r, ...marksOf(marks) };
  return stableRow(r, Object.freeze(next) as R);
}

/** What `how` marks on a row, as frozen data. */
function marksOf(how: RowMarks) {
  return {
    busy: Object.freeze([...how.busy]),
    tabStop: how.tabStop,
    focusAsk: how.focusAsk,
    open: how.open,
    swipe: how.swipe ? Object.freeze({ dx: how.swipe.dx, armed: how.swipe.armed }) : null,
    dragging: how.dragging,
    drop: how.drop,
  };
}

const v = viewsOf<RowAct>();

/** Whether a click on the row came from one of its buttons or its handle, which have their own. */
function fromControl(event: Event): boolean {
  const target = event.target as Element | null;
  const control = target && target.closest ? target.closest("button, .handle") : null;
  return !!control && control !== event.currentTarget && (event.currentTarget as Element).contains(control);
}

const icon = (id: string, cls = "sm") => glyph<RowAct>(id, "i " + cls);

/** A quick button: what it says, its hint and its icon; aria-busy and aria-disabled while its request is out. */
function quickButton(r: TrackIn, quick: QuickId, cls: string, iconId: string, iconCls: string, label: string, hint: string): View<RowAct> {
  const busy = r.busy.includes(quick);
  return v("button", {
    type: "button",
    class: cls,
    title: hint,
    "aria-label": label,
    tabindex: "-1",
    ...(busy ? { "aria-busy": "true" as const, "aria-disabled": "true" as const } : {}),
    on: { click: busy ? () => null : { type: "row-quick", key: r.key, quick } },
  }, icon(iconId, iconCls), v("span", { class: "lbl" }, label));
}

/** The end cell's text, first in the actions cell, as lists.js draws opts.end's. */
const endText = (r: RowIn): View<RowAct> | null => (r.end ? v("span", { class: "sub played-at" }, r.end) : null);

/** The row's tool button (ListCtx.tool): "Add “title”", or "Remove “title” (Del)" with its key, in the place of the DOM row's first `end` button. */
function toolButton(r: RowIn, tool: Tool): View<RowAct> {
  const label = tool.label + " “" + r.title + "”" + (tool.key ? " (Del)" : "");
  return v("button", { type: "button", class: "icon-btn more-btn", title: label, "aria-label": label, tabindex: "-1", on: { click: { type: "row-tool", key: r.key } } }, icon(tool.icon));
}

function cell(r: TrackIn, id: string, compact: boolean, tool: ListCtx["tool"]): View<RowAct> {
  const key = r.key;
  switch (id) {
    case "num":
      return v("span", { class: "no", "data-col": "num" }, r.current ? "▶" : r.number);
    case "art":
      return sleeve<RowAct>(r.art, r.cover ? { src: r.cover, failed: { type: "row-cover-failed", key } } : null, { "data-col": "art" });
    case "title": {
      const pv = r.preview.previewing
        ? v("button", { type: "button", class: "icon-btn more-btn pv-btn on", "aria-label": r.preview.verb, title: r.preview.label, tabindex: "-1", on: { click: { type: "row-preview", key } } }, icon(r.preview.icon, "fill sm"))
        : null;
      return v(
        "div",
        { "data-col": "title" },
        v("div", { class: "t", title: r.title }, r.title),
        v(
          "div",
          { class: "m", title: r.sub },
          r.sub,
          r.tech ? v("span", { class: "tech" }, r.tech) : null,
          v("span", { class: "mks" }, r.marks.filter((m) => m !== LIKED).map((m) => v("span", { class: "mk" }, markLabel(m)))),
        ),
        v(
          "span",
          { class: "qas" },
          pv,
          quickButton(r, "now", "qa play-now", "play", "fill sm", PLAY_NOW_QUICK.label, PLAY_NOW_QUICK.title),
          quickButton(r, "next", "qa", "next-up", "sm", QUEUE_NEXT_QUICK.label, QUEUE_NEXT_QUICK.title),
          quickButton(r, "last", "qa", "plus", "sm", QUEUE_LAST_QUICK.label, QUEUE_LAST_QUICK.title),
        ),
      );
    }
    case "actions": {
      const like = likeView(r.marks.includes(LIKED), r.title);
      return v(
        "div",
        { class: "end", "data-col": "actions" },
        tool ? toolButton(r, tool) : null,
        endText(r),
        v("button", {
          type: "button",
          class: "icon-btn more-btn heart-btn" + (like.pressed ? " on" : ""),
          tabindex: "-1",
          "aria-pressed": like.pressed ? "true" : "false",
          "aria-label": like.label,
          title: like.title,
          "aria-keyshortcuts": like.keys,
          on: { click: { type: "row-like", key } },
        }, icon(like.icon)),
        v("button", {
          type: "button",
          // A wide list's menu is placed next to this button while it is open: the anchor class overlays.ts gives
          // its anchor, drawn here too, since utsikt writes the class it draws.
          class: "icon-btn more-btn" + (r.open && !compact ? " opening" : ""),
          "aria-label": actionsLabel(r.title),
          "aria-haspopup": "menu",
          tabindex: "-1",
          on: { click: { type: "row-open", key, anchor: "more" } },
        }, icon("more")),
      );
    }
    default: {
      const text = r.cells[id] ?? "";
      return v("span", { class: id === "album" ? "c" : "c num", "data-col": id, ...(id === "album" ? { title: text } : {}) }, text);
    }
  }
}

/**
 * The drag handle (utsikt's "Drag to reorder"): a press of the main button on it, while the list can be
 * reordered and no drag is under way, captures the pointer and begins a drag of the row; only the
 * dragged row's handle hears the rest. A touch on it never scrolls (`touch-action: none`, app.css).
 */
function handle(r: RowIn, c: ListCtx, reorder: { readonly enabled: boolean; readonly hint: string }): View<RowAct> {
  const key = r.key;
  return v(
    "span",
    {
      class: "handle" + (reorder.enabled ? "" : " off"),
      "data-col": "handle",
      "aria-hidden": "true",
      title: handleTitle(reorder.enabled, reorder.hint),
      capture: "pointer",
      on: {
        pointerdown: ({ button, pointerId, clientY }) =>
          reorder.enabled && !c.dragging && button === 0 ? { type: "row-drag-began", key, pointerId, y: clientY } : null,
        // The moves only once the drag is drawn. Its end is heard at every handle, since a quick press is let
        // go before the draw that would add it, and a drag no handle ends would hold the list: the page acts
        // only on the end of the pointer that began its drag.
        ...(r.dragging ? { pointermove: ({ pointerId, clientY }) => ({ type: "row-drag-moved", key, pointerId, y: clientY }) as const } : {}),
        pointerup: ({ pointerId, clientY }) => ({ type: "row-drag-ended", key, pointerId, y: clientY }),
        pointercancel: ({ pointerId }) => ({ type: "row-drag-dropped", key, pointerId }),
        lostpointercapture: ({ pointerId }) => ({ type: "row-drag-dropped", key, pointerId }),
      },
    },
    icon("drag"),
  );
}

/** What a row's content is drawn from: the row and its list, one object while both stay the same (drawnOf). */
interface Drawn<R extends RowIn = TrackIn> {
  readonly r: R;
  readonly c: ListCtx;
}

/** The last Drawn of each row object: the same row in the same list is the same Drawn, so its memo skips it. */
const drawnRows = new WeakMap<RowIn, Drawn<RowIn>>();

function drawnOf<R extends RowIn>(r: R, c: ListCtx): Drawn<R> {
  const was = drawnRows.get(r);
  if (was?.c === c) return was as Drawn<R>;
  const d = Object.freeze({ r, c });
  drawnRows.set(r, d);
  return d;
}

/** The hint under a row that a swipe uncovers: what letting go does, armed past the threshold. */
const swipeHint = ({ r, c }: Drawn): ViewOf<RowAct, "div"> =>
  v(
    "div",
    { key: "swipe", class: "swipe" + (c.quick.dir === "left" ? " left" : "") + (r.swipe?.armed ? " armed" : ""), "aria-hidden": "true" },
    icon(c.quick.icon),
    c.quick.label,
  );

/** A row's content: the handle, the cells, and what a press, a key and a swipe on it do. */
function rowContent({ r, c }: Drawn): ViewOf<RowAct, "div"> {
  const key = r.key;
  const open: RowAct = { type: "row-open", key, anchor: c.compact ? "row" : "more" };
  const press: RowAct = c.previews ? { type: "row-preview", key } : open;
  const reorders = !!c.reorder && c.reorder.enabled;
  // A preview row leaves PageUp and PageDown to the preview timeline (timeline.js), which takes them from
  // the document while a preview is on, and to the browser's scroll while none is.
  const deletes = c.tool?.key === "Delete";
  const keys = ROW_KEYS + (c.previews ? "" : " " + PAGE_KEYS) + " " + ROW_ACTION_KEYS + (reorders ? " " + REORDER_KEYS : "") + (deletes ? " " + DELETE_KEYS : "");
  return v(
    "div",
    {
      key: "row",
      // A compact list's menu is placed at the row (`opening`, as at the more button); `swiping` while a swipe moves it.
      class: "trow" + (r.current ? " current" : "") + (r.preview.previewing ? " previewing" : "") + (r.open ? " sel" : "") +
        (r.open && c.compact ? " opening" : "") + (r.swipe ? " swiping" : ""),
      "data-mid": r.hash,
      tabindex: r.tabStop ? "0" : "-1",
      focus: r.focusAsk === null ? undefined : { when: r.focusAsk },
      role: "button",
      keys: "own",
      "aria-keyshortcuts": keys,
      ...(c.previews ? { "data-previews": "" } : { "aria-haspopup": "menu" as const }),
      "aria-label": rowLabel({ title: r.title, artist: r.artist, previews: c.previews, previewing: r.preview.previewing, playing: r.playing }),
      // Where a swipe has the row, signed, for the CSS to translate it by (the gesture slice adds that rule).
      ...(r.swipe ? { style: { "--swipe-dx": (c.quick.dir === "left" ? -r.swipe.dx : r.swipe.dx) + "px" } } : {}),
      // The row takes the list's swipe once the finger goes past the slop across, from anywhere in it, its
      // buttons too, and captures the finger then (utsikt captures on that move); a tap captures nothing, so
      // it stays its button's click. The list hears the press and the end (swipeListOn). A mouse gives nothing.
      // When the row takes the finger, the button's lostpointercapture bubbles here, and nothing hears it.
      capture: "pointer",
      on: {
        pointermove: ({ pointerType, pointerId, clientX: x, clientY: y }) =>
          pointerType === "touch" && takesSwipe(c.swipe, key, pointerId, x, y, c.quick.dir)
            ? { type: "row-swipe-moved", key, pointerId, x, y }
            : null,
        click: (event) => (fromControl(event) ? null : press),
        // The row owns the keys it acts on (utsikt stops their default, so lists.js's rowNav leaves them);
        // a key it gives null for, such as Alt+Up on the first row, stays the browser's.
        keydown: (event) => {
          const place = keyPlace(event.target, event.currentTarget);
          const act = rowKeyAction(event, { place, previews: c.previews, reorder: reorders ? { at: r.at, last: r.last } : null, macros: c.macros, deletes });
          if (act) return { type: "row-key", key, act };
          const by = ownsKey(place, event.key) ? rowStepAction(event) : null;
          return by === null || (c.previews && (by === "page-up" || by === "page-down")) ? null : { type: "row-step", key, by };
        },
        focusin: { type: "row-focus", key },
      },
    },
    c.reorder ? handle(r, c, c.reorder) : null,
    c.columns.map((id) => cell(r, id, c.compact, c.tool)),
  );
}

/**
 * An unavailable line's content (lists.js's unavailableRow): its cells, the reason under the title, and
 * with an end cell or the list's tool (Tool.lines) the focus, the steps and the line keys of a row (Esc, and
 * the tool's Delete); without either, nothing that takes the focus.
 */
function unavailableContent({ r, c }: Drawn<UnavailableIn>): ViewOf<RowAct, "div"> {
  const key = r.key;
  const tool = c.tool?.lines ? c.tool : null;
  const deletes = tool?.key === "Delete";
  const cellOf = (id: string): View<RowAct> => {
    switch (id) {
      case "num":
        return v("span", { class: "no", "data-col": "num" }, r.number);
      case "title":
        return v("div", { "data-col": "title" }, v("div", { class: "t", title: r.title }, r.title), v("div", { class: "m", title: r.reason }, r.reason));
      case "actions":
        return v("div", { class: "end", "data-col": "actions" }, tool ? toolButton(r, tool) : null, endText(r));
      default:
        return v("span", { class: id === "art" ? "" : "c", "data-col": id });
    }
  };
  const focus = focusable(r, c)
    ? {
      tabindex: r.tabStop ? "0" as const : "-1" as const,
      focus: r.focusAsk === null ? undefined : { when: r.focusAsk },
      keys: "own" as const,
      ...(deletes ? { "aria-keyshortcuts": ROW_KEYS + " " + DELETE_KEYS } : {}),
      on: {
        keydown: (event: KeyboardEvent): RowAct | null => {
          const place = keyPlace(event.target, event.currentTarget);
          const act = lineKeyAction(event, { place, deletes });
          if (act) return { type: "row-key", key, act };
          const by = ownsKey(place, event.key) ? rowStepAction(event) : null;
          return by === null ? null : { type: "row-step", key, by };
        },
        focusin: { type: "row-focus", key } as const,
      },
    }
    : {};
  return v(
    "div",
    { key: "row", class: "trow unavailable", "data-token": r.token, "aria-label": r.title + ", unavailable. " + r.reason, ...focus },
    c.reorder ? handle(r, c, c.reorder) : null,
    c.columns.map(cellOf),
  );
}

/**
 * One row as an li of a ul.trows: lists.js's trackRow, a track's or an unavailable line's. The li is
 * drawn each time; its content is utsikt's memo of the row and the list (utsikt v0.20.0), so a row whose
 * object and list are the ones of the last draw is skipped, nothing under it read or written. The drag's
 * gesture is on the li, outside the memo, as utsikt asks of an overlay, and so is `pos`, the row's place
 * among the rows its list shows: in the memo, a list growing by one would draw every row again. So is the
 * insertion marker (`pos.insert`, `ins-before` or `ins-after`): a cursor step draws two li classes, no row.
 */
export function trackRow(r: RowIn, c: ListCtx, pos: RowPos): ViewOf<RowAct, "li"> {
  const key = r.key;
  const cls = [r.dragging && "dragging", r.drop && "drop", pos.insert && "ins-" + pos.insert].filter(Boolean).join(" ");
  return v(
    "li",
    {
      key,
      "data-at": String(r.at),
      "aria-posinset": pos.at,
      "aria-setsize": pos.of,
      ...(cls ? { class: cls } : {}),
      // Esc cancels the drag: the dragged row is a gesture on utsikt's overlay stack, which keeps its node.
      overlay: r.dragging ? { kind: "gesture", close: { type: "row-drag-cancelled", key } } : undefined,
    },
    ...(r.kind === "track"
      ? [memo("div", "swipe", swipeHint, drawnOf(r, c)), memo("div", "row", rowContent, drawnOf(r, c))]
      : [memo("div", "row", unavailableContent, drawnOf(r, c))]),
  );
}

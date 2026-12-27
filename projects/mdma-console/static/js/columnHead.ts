// The track list header on utsikt (#274, S2; ADR-071): the column labels and their resizers, for every
// list drawn with trackRow.ts (Up next's panel and view now, the other lists in S3). It follows utsikt's
// "Column resizer": a pure state, a pure update and a pure view. The pointer and the keys give data; the
// update trades width with the next column (trackListLogic.js tradeWidths, as trackList.js's DOM resizer
// did before #274 S4.4 deleted it) and clamps it there, in one place.
//
// Deliberate differences from that resizer (Joakim, #274 S2): the divider is utsikt's `div`,
// not a `span`; there is no double-click reset (Enter resets); no `aria-valuetext`. A column with no
// partner to trade with draws no divider (left out, not hidden).
//
// A sorted list's header (#274 S3.3) draws a button in the place of the label of each column that sorts
// (`sortKey`), with the DOM header's `data-sort` and label: a click gives `col-sort`, which the list's owner
// turns into the store's sort (narrow.js setSort). The sort is the store's, drawn as it is told.
import { type Tagged, type View, viewsOf } from "./ui/view.js";
import { ariaSort, MAX_PX, resetWidth, tradePartner, tradeWidths } from "./trackListLogic.js";

/** How far Left and Right move a divider, in px (as the DOM resizer's did). */
export const KEY_STEP = 8;

/** A column as trackListLogic.js's COLUMNS describes it: what the header reads of it. */
export interface Column {
  readonly id: string;
  readonly label: string;
  readonly minPx?: number;
  readonly fixed?: boolean;
  /** What a click on its label sorts by (store.sort.by), in a sorted list. */
  readonly sortKey?: string;
}

/** A list's sort as the store holds it (core.js store.sort). */
export interface Sort {
  readonly by: string;
  readonly dir: "asc" | "desc";
}

/** A click on a sorting column's label: sort by `by` (by the same again, the other way). */
export type SortAct = { readonly type: "col-sort"; readonly by: string };

export type ColAct =
  /** A header cell's width, as drawn (utsikt's `resized`). */
  | { readonly type: "col-measured"; readonly id: string; readonly px: number }
  /** A press of the main button on the divider after column `id`. */
  | { readonly type: "col-resize-began"; readonly id: string; readonly pointerId: number; readonly x: number }
  | { readonly type: "col-resize-moved"; readonly pointerId: number; readonly x: number }
  | { readonly type: "col-resize-ended"; readonly pointerId: number }
  /** Left or Right on a divider. */
  | { readonly type: "col-stepped"; readonly id: string; readonly by: number }
  /** Enter on a divider: the column goes back to its default. */
  | { readonly type: "col-reset"; readonly id: string };

/** A resize under way: the divider after `id`, traded with `partner`, both as wide as when it began. */
export interface ColResize {
  readonly id: string;
  readonly partner: string;
  readonly pointerId: number;
  readonly startX: number;
  readonly aPx: number;
  readonly bPx: number;
}

export interface Cols {
  /** The widths as the user left them (trackListLogic.js parseWidths): what is kept. */
  readonly widths: Readonly<Record<string, number>>;
  /** Each header cell's width as last drawn, by column id. */
  readonly px: Readonly<Record<string, number>>;
  readonly resize: ColResize | null;
}

/** The header's state before anything is measured, from the kept `widths`. */
export const emptyCols = (widths: Readonly<Record<string, number>>): Cols => ({ widths, px: {}, resize: null });

const unchanged = (cols: Cols) => ({ cols, save: false });

/**
 * What `a` makes of `c`, with the columns `shown` (the ones that fit, in order): `save` when the widths
 * are to be kept (a resize let go of, a step, a reset).
 */
export function colsUpdate(c: Cols, a: ColAct, shown: readonly Column[]): { cols: Cols; save: boolean } {
  switch (a.type) {
    case "col-measured": {
      const px = Math.round(a.px); // whole px: a zoomed page measures fractions, which must not be stored
      return c.px[a.id] === px ? unchanged(c) : unchanged({ ...c, px: { ...c.px, [a.id]: px } });
    }
    case "col-resize-began": {
      const partner = tradePartner(shown, a.id);
      const [aPx, bPx] = [c.px[a.id], partner === null ? undefined : c.px[partner]];
      if (c.resize || partner === null || !aPx || !bPx) return unchanged(c);
      return unchanged({ ...c, resize: { id: a.id, partner, pointerId: a.pointerId, startX: a.x, aPx, bPx } });
    }
    case "col-stepped": {
      const partner = tradePartner(shown, a.id);
      const [aPx, bPx] = [c.px[a.id], partner === null ? undefined : c.px[partner]];
      if (partner === null || !aPx || !bPx) return unchanged(c);
      const widths = tradeWidths(c.widths, a.id, aPx, partner, bPx, a.by);
      // The cells as the step leaves them: a second press before the next measure counts from there.
      const d = bPx - widths[partner];
      return { cols: { ...c, widths, px: { ...c.px, [a.id]: aPx + d, [partner]: bPx - d } }, save: true };
    }
    case "col-reset":
      return a.id in c.widths ? { cols: { ...c, widths: resetWidth(c.widths, a.id) }, save: true } : unchanged(c);
  }
  // Only the pointer that began the resize moves or ends it.
  const r = c.resize;
  if (r?.pointerId !== a.pointerId) return unchanged(c);
  if (a.type === "col-resize-ended") return { cols: { ...c, resize: null }, save: true };
  return unchanged({ ...c, widths: tradeWidths(c.widths, r.id, r.aPx, r.partner, r.bPx, a.x - r.startX) });
}

const v = viewsOf<ColAct | SortAct>();

/** What each key on a divider does; any other key stays the browser's. */
const keyed = (id: string): Readonly<Record<string, ColAct>> => ({
  ArrowLeft: { type: "col-stepped", id, by: -KEY_STEP },
  ArrowRight: { type: "col-stepped", id, by: KEY_STEP },
  Enter: { type: "col-reset", id },
});

/** The divider after column `col`, which trades width with the next one. */
function divider(col: Column, c: Cols): View<ColAct | SortAct> {
  const id = col.id;
  const keys = keyed(id);
  const ended = ({ pointerId }: PointerEvent): ColAct => ({ type: "col-resize-ended", pointerId });
  return v("div", {
    class: "rz",
    role: "separator",
    "data-col": id,
    "aria-orientation": "vertical",
    "aria-label": "Resize " + col.label + " column",
    tabindex: "0",
    "aria-valuenow": Math.round(c.px[id] ?? 0),
    "aria-valuemin": col.minPx ?? 0,
    "aria-valuemax": MAX_PX,
    capture: "pointer",
    owns: ["keydown"],
    on: {
      pointerdown: ({ button, pointerId, clientX: x }) => (c.resize || button !== 0 ? null : { type: "col-resize-began", id, pointerId, x }),
      // Only the resize's pointer moves it: a hover, or another pointer, gives nothing and so captures nothing.
      pointermove: ({ pointerId, clientX: x }) => (c.resize?.pointerId === pointerId ? { type: "col-resize-moved", pointerId, x } : null),
      pointerup: ended,
      pointercancel: ended,
      lostpointercapture: ended,
      keydown: ({ key }) => keys[key] ?? null,
    },
  });
}

/**
 * The label of `col`: while `sort` is the list's and the column sorts, a button that sorts by it, saying
 * how it sorts now (`data-sort`, and the label says it); otherwise its text.
 */
function label(col: Column, sort: Sort | null): View<SortAct | ColAct> {
  const by = col.sortKey;
  if (sort === null || by === undefined) return v("span", { class: "lab" }, col.label);
  const now: string = ariaSort(by, sort);
  return v(
    "button",
    { type: "button", "data-sort": now, "aria-label": now === "none" ? col.label : col.label + ", sorted " + now, on: { click: { type: "col-sort", by } } },
    col.label,
  );
}

/**
 * The header of a list showing the columns `shown`: a label per column, each cell telling its width, and
 * a divider after each column that has a partner to trade with. `handle`: the list has a drag handle
 * column first. `sort`: a sorted list's sort, which its columns' labels change; null for a list in its
 * own order. The header is a group of controls, not a table row: the rows are not a table either.
 */
export function columnHead<A extends Tagged>(
  shown: readonly Column[],
  c: Cols,
  o: { readonly handle: boolean; readonly sort: Sort | null },
): View<A | ColAct | SortAct> {
  return v(
    "div",
    { class: "thead", role: "group", "aria-label": "Columns" },
    o.handle ? v("span", { "data-col": "handle" }) : null,
    shown.map((col) =>
      v(
        "div",
        {
          key: col.id,
          class: "th",
          "data-col": col.id,
          watch: { resized: ({ width }) => (Math.round(width) === c.px[col.id] ? null : { type: "col-measured", id: col.id, px: width }) },
        },
        label(col, o.sort),
        !col.fixed && tradePartner(shown, col.id) !== null ? divider(col, c) : null,
      )
    ),
  );
}

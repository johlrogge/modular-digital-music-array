// Marked on utsikt (#262 S5.4, ADR-073): `#/marked/:mark?`, a page of two parts. The head, a root: the back
// link, the title, and a chip per mark with how many tracks carry it (All · Liked · one per macro mark, and
// the mark in the address if it is another). Then narrow.js's bar over the list (rowPane.ts narrowedRows).
// The chips count the catalogue, not the rows shown, so the head is a sibling root, told the counts when a
// mark changes or the catalogue comes; the pane reads its tracks again itself.
import type { Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import type { HostElement } from "./ui/reconcile.js";
import { pageFrames } from "./pageFrames.js";
import { domPart, mountPage, mountRoot, type Part, type RootWorld } from "./pageRoots.js";
import { catalogue, enc, onView, reportFault, store } from "./core.js";
import { LIKED, markLabel } from "./logic.js";
import { narrowedRows } from "./rowPane.js";
import { pageKind } from "./trackListView.js";
import { NONE } from "./collections.js";
import { backLink, topbar } from "./listViews.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** Marked as a list in its page (rowPane.ts): in the store's sort. */
const MARKED_KIND = pageKind("marked", "artist", "none", { kind: "sorted" });
const NOTHING_MARKED = ["Nothing marked yet", "Press M on any track, or use the heart, to like it."] as const;

/** A chip: its mark ("" for All) and how many tracks carry it. */
export type Chip = readonly [string, number];

/** The head's state: the chips, and the mark in the address. */
export interface MarkedHead {
  readonly chips: readonly Chip[];
  readonly mark: string;
}

export type MarkedAction = { readonly type: "counted"; readonly chips: readonly Chip[] };

/** Whether `t` carries the mark `m`, or any live mark for "All" (""). The marks are the catalogue's (ApiTrack.marks). */
const carries = (m: string) => (t: ApiTrack): boolean => (m ? t.marks.includes(m) : t.marks.length > 0);

/** The chips for `mark` in the address, counted in `tracks`: All, Liked, the macro marks, and `mark` if it is another. */
export function chipsOf(mark: string, macros: readonly string[], tracks: readonly ApiTrack[]): Chip[] {
  const marks = [LIKED, ...macros];
  const shown = ["", ...marks, ...(!mark || marks.includes(mark) ? [] : [mark])];
  return shown.map((m) => [m, tracks.filter(carries(m)).length]);
}

const sameChips = (a: readonly Chip[], b: readonly Chip[]): boolean =>
  a.length === b.length && a.every(([m, n], i) => m === b[i]![0] && n === b[i]![1]);

/** New counts replace the chips only when they changed: the same ones draw nothing. */
export const markedUpdate = (s: MarkedHead, a: MarkedAction): Step<MarkedHead, never> => ({
  state: sameChips(s.chips, a.chips) ? s : { ...s, chips: a.chips },
  effects: [],
});

/** The current chip says so: utsikt's `a` takes no aria-current, so it is cast in this one place (a possible utsikt ask). */
const CURRENT = { "aria-current": "page" } as Record<never, never>;

const v = viewsOf<never>();

export const markedView = (s: MarkedHead): View<never>[] => [
  backLink<never>({ href: "#/library/tracks", text: "Library" }),
  topbar<never>("Marked", ""),
  v(
    "div",
    { class: "chips mk-chips", role: "group", "aria-label": "Mark" },
    s.chips.map(([m, n]) =>
      v(
        "a",
        { key: m, class: "chip", href: "#/marked" + (m ? "/" + enc(m) : ""), ...(m === s.mark ? CURRENT : {}) },
        m ? markLabel(m) : "All",
        v("span", { class: "num" }, String(n)),
      )
    ),
  ),
];

/** The chips as the store has them now. */
const chipsNow = (mark: string): Chip[] => chipsOf(mark, store.macros as string[], catalogue() as ApiTrack[]);

/** The head: told the counts again on a marks or tracks event, until the route leaves. */
function headPart(mark: string, world: RootWorld): Part {
  return (host) => {
    const root = mountRoot<MarkedHead, MarkedAction, never>(
      host,
      { init: { state: { chips: chipsNow(mark), mark }, effects: [] }, update: markedUpdate, view: markedView },
      world,
      () => {},
    );
    const count = () => root.dispatch({ type: "counted", chips: chipsNow(mark) });
    onView("marks", count);
    onView("tracks", count);
    return root.stop;
  };
}

/**
 * The tracks carrying marks, narrowed under the view key "marked" (ADR 029), with the global sort. A heart
 * pressed here leaves the list at once; "All" means any live mark. The router calls what it returns when
 * the page is left.
 */
export function viewMarked(root: HTMLElement, params: { mark?: string }): () => void {
  const mark = params.mark || "";
  const world: RootWorld = { doc: document, frames: pageFrames, report: reportFault };
  const pane = narrowedRows({
    key: "marked",
    kind: MARKED_KIND,
    placeholder: "Filter marked tracks",
    rows: { order: "sorted", keep: carries(mark) },
    empty: { missing: () => NOTHING_MARKED, none: NONE },
  });
  return mountPage(root as unknown as HostElement, [headPart(mark, world), domPart(pane.el, () => pane.dispose())], world.doc);
}

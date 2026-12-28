// The workbench's frame on utsikt (#262 S5.9, ADR-072 as far as the frame goes, ADR-073): the head (the way
// back, the title and the tip), the note while the playlist loads or when it can't, and, once it has, the
// bar (the pane tabs, Undo and Redo) and the playlist pane's head (its count, where an add goes, and why it
// can't reorder). Each is a root; the panes' lists are roots of their own (workbenchRows.ts) in the same
// sections. The bar and the pane's head share one state, which the page tells as it changes: what the
// pane shows (rowPane.ts `onChange`, the pane's answer), the history's lengths, whether a request is out,
// and the status line. What a press does (show a pane, Undo, Redo) is an effect, run by the page.
import type { Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import { backLink, iconButton, type NoteLink, note } from "./listViews.js";
import type { Note } from "./rowPane.js";

/** The two panes, as `data-pane` names them: below 1024px one shows at a time. */
export type PaneId = "lib" | "pl";

export interface FrameState {
  /** The pane shown below 1024px. */
  readonly show: PaneId;
  /** A request is out: no Undo or Redo till it answers. */
  readonly busy: boolean;
  /** The lengths of the history's stacks. */
  readonly undo: number;
  readonly redo: number;
  /** How many lines the playlist has, and whether its pane is narrowed (it can't reorder then). */
  readonly count: number;
  readonly narrowed: boolean;
  /** Where an add goes, and whether a screen reader hears it (not when the focus moved there: it says so). */
  readonly status: string;
  readonly announce: boolean;
}

export type FrameAction =
  | { readonly type: "show"; readonly pane: PaneId }
  | { readonly type: "undo" }
  | { readonly type: "redo" }
  | { readonly type: "busy"; readonly on: boolean }
  | { readonly type: "history"; readonly undo: number; readonly redo: number }
  | { readonly type: "shown"; readonly count: number; readonly narrowed: boolean }
  | { readonly type: "status"; readonly text: string; readonly announce: boolean };

/** Show a pane (the page marks the panes' box), mark the panes busy or not, Undo, Redo. */
export type FrameEffect =
  | { readonly type: "show"; readonly pane: PaneId }
  | { readonly type: "busy"; readonly on: boolean }
  | { readonly type: "undo" }
  | { readonly type: "redo" };

export const frameInitial = (o: Partial<FrameState> = {}): FrameState => ({
  show: "lib",
  busy: false,
  undo: 0,
  redo: 0,
  count: 0,
  narrowed: false,
  status: "",
  announce: false,
  ...o,
});

export function frameUpdate(s: FrameState, a: FrameAction): Step<FrameState, FrameEffect> {
  const same = { state: s, effects: [] };
  switch (a.type) {
    case "show":
      return a.pane === s.show ? same : { state: { ...s, show: a.pane }, effects: [{ type: "show", pane: a.pane }] };
    case "undo":
    case "redo":
      return s.busy || s[a.type] === 0 ? same : { state: s, effects: [{ type: a.type }] };
    case "busy":
      return a.on === s.busy ? same : { state: { ...s, busy: a.on }, effects: [{ type: "busy", on: a.on }] };
    case "history":
      return a.undo === s.undo && a.redo === s.redo ? same : { state: { ...s, undo: a.undo, redo: a.redo }, effects: [] };
    case "shown":
      return a.count === s.count && a.narrowed === s.narrowed ? same : { state: { ...s, count: a.count, narrowed: a.narrowed }, effects: [] };
    case "status":
      return a.text === s.status && a.announce === s.announce ? same : { state: { ...s, status: a.text, announce: a.announce }, effects: [] };
  }
}

const v = viewsOf<FrameAction>();

/** The page's head: the way back to the playlist, "Editing playlist" over its name, and the tip. */
export function wbHeadViews(back: NoteLink, name: string): View<never>[] {
  const h = viewsOf<never>();
  return [
    backLink(back),
    h("div", { class: "wb-head" }, h("span", { class: "kicker" }, "Editing playlist"), h("h1", {}, name)),
    h("div", { class: "kicker wb-tip" }, "Click a track to preview · click again to pause · Back returns to what was playing"),
  ];
}

/** The preview deck's head: what is previewed ("" while nothing is: the deck is hidden then), and the deck's height in CSS px. */
export interface DeckState {
  readonly said: string;
  readonly height: number | null;
}

export type DeckAction = { readonly type: "said"; readonly said: string } | { readonly type: "sized"; readonly height: number };

/** The page keeps a focused row clear of the deck by its height (`--wb-deck-h`). */
export type DeckEffect = { readonly type: "height"; readonly px: number };

export const deckInitial: DeckState = { said: "", height: null };

export function deckUpdate(s: DeckState, a: DeckAction): Step<DeckState, DeckEffect> {
  if (a.type === "said") return a.said === s.said ? { state: s, effects: [] } : { state: { ...s, said: a.said }, effects: [] };
  return a.height === s.height ? { state: s, effects: [] } : { state: { ...s, height: a.height }, effects: [{ type: "height", px: a.height }] };
}

/**
 * The deck's head, and a box over the whole deck (the CSS lays it over the section, which no root draws) whose size
 * tells the deck's height.
 */
export const deckHeadViews = (s: DeckState): View<DeckAction>[] => [
  viewsOf<DeckAction>()("div", { class: "kicker wb-deck-head" }, s.said),
  viewsOf<DeckAction>()("div", { class: "wb-deck-size", "aria-hidden": "true", watch: { resized: ({ height }) => ({ type: "sized", height }) } }),
];

/** The library pane's head. */
export const libHeadViews = (): View<never>[] => [viewsOf<never>()("h2", {}, "Library")];

/** The note in place of the panes: while the playlist loads, or when it can't (null once it has). */
export const noteViews = (n: Note | null): View<never>[] => (n ? [note(n[0], n[1], n[2])] : []);

const historyLabel = (name: string, n: number) => name + (n ? " · " + n : "");

/** The bar: the pane tabs (below 1024px), the playlist's with its count, then Undo and Redo, held while their stack is empty or a request is out. */
export function barView(s: FrameState): View<FrameAction>[] {
  const tab = (id: PaneId, label: string, n: string | null) =>
    v("button", { key: id, type: "button", "data-pane": id, "aria-pressed": id === s.show ? "true" : "false", on: { click: { type: "show", pane: id } } }, label, n === null ? null : v("span", { class: "n" }, n));
  return [
    v(
      "div",
      { class: "wb-bar" },
      v("div", { class: "seg", role: "group", "aria-label": "Pane" }, tab("lib", "Library", null), tab("pl", "Playlist", String(s.count))),
      iconButton("left", historyLabel("Undo", s.undo), "", { type: "undo" }, { held: s.busy || s.undo === 0 }),
      iconButton("right", historyLabel("Redo", s.redo), "", { type: "redo" }, { held: s.busy || s.redo === 0 }),
    ),
  ];
}

// An attribute utsikt's views don't type, cast in one place (a possible utsikt ask).
/** The status line is a live region, silent while the focus moving says the same. */
const live = (on: boolean) => ({ "aria-live": on ? "polite" : "off" }) as Record<never, never>;

/** The playlist pane's head: "In the playlist" and its count, where an add goes, and, while narrowed, why it can't reorder. */
export function plHeadView(s: FrameState): View<FrameAction>[] {
  return [
    v("h2", {}, "In the playlist", v("span", { class: "kicker" }, String(s.count))),
    v("div", { class: "kicker wb-cursor", role: "status", ...live(s.announce) }, s.status),
    ...(s.narrowed ? [v("div", { class: "idle-note" }, "Clear the filter to reorder")] : []),
  ];
}

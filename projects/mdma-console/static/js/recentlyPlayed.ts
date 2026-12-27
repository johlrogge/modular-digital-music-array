// Recently played on utsikt (#274 S3.1, ADR-017 §2.10, ADR-072): the section below Up next on `#/queue`,
// a root of the track list model (trackListView.ts). Its rows are ordinary track rows (the same menu),
// newest first, each saying when it was played; a swipe to the right queues the track last. The pages of
// the history (historyLogic.js historyLoader, 50 at a time) are queue.js's, which feeds this root with
// them and the store on every event that may change a row; More (or Retry, after a failure) asks it for
// the next page, as an effect. Its rows are windowed in the page that scrolls (#274 S3.2), as Up next's
// view above it is: each watches its own list.
import { type Dispatch, type Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import { disabledWhen, note } from "./listViews.js";
import { stable } from "./trackRow.js";
import {
  type ListAction,
  type ListEffect,
  listInitial,
  type ListKind,
  type ListSource,
  type ListState,
  listUpdate,
  listView,
  type ListWorld,
  mountList,
} from "./trackListView.js";

/** The list's preset (trackListLogic.js) and the key its column widths are kept under. */
export const HISTORY_ID = "history";

/** Recently played as a list: in the order played, which no one reorders; a swipe to the right queues the track last. */
const KIND: ListKind = Object.freeze<ListKind>({
  listId: HISTORY_ID,
  sub: "artist",
  number: "none",
  end: "played-at",
  markCurrent: false,
  quick: { label: "Queue last", icon: "plus", dir: "right", does: "queue-last" },
  order: { kind: "own", reorder: false },
  scrolls: "page",
  previews: false,
  tool: null,
});

/** A play, as GET /api/history lists it. */
export interface Play {
  readonly hash: string;
  readonly at_ms: number;
}

/** How the history's pages stand (historyLoader's state), its error told in words (errors.js reason). */
export interface Pages {
  readonly loaded: boolean;
  readonly busy: boolean;
  readonly error: string | null;
  /** What failed, for Retry to run again: the first page or a start over, or More. */
  readonly failed: "reload" | "more" | null;
  /** The node has older plays: More fetches them. */
  readonly more: boolean;
}

/** What the root is fed: the plays loaded so far, newest first, how the pages stand, and the store with the time it was read. */
export type Source = Omit<ListSource, "items"> & { readonly plays: readonly Play[]; readonly pages: Pages };

export type State = ListState & { readonly plays: readonly Play[]; readonly pages: Pages };

export type Action =
  | ListAction
  | ({ readonly type: "history-synced" } & Source)
  /** More, or Retry after a failure. */
  | { readonly type: "history-page" };

export type Effect = ListEffect<Action> | { readonly type: "load"; readonly op: "more" | "retry" };

/** The plays as the list's items. */
const itemsOf = (plays: readonly Play[]) => plays.map((p) => ({ hash: p.hash, playedAt: p.at_ms }));

/** The list's source of `s`: the plays become its items, unless they are the ones `was` holds already. */
const sourceOf = (s: Source, was: State | null): ListSource => ({
  items: was && was.plays === s.plays ? was.items : itemsOf(s.plays),
  player: s.player,
  tracks: s.tracks,
  macros: s.macros,
  notation: s.notation,
  sort: s.sort,
  now: s.now,
});

/** The section fed `source`, its rows as high as the root font size `rem` (px) makes them. */
export function initial(source: Source, widths: Readonly<Record<string, number>>, rem: number): Step<State, Effect> {
  return { state: { ...listInitial(sourceOf(source, null), widths, KIND, rem), plays: source.plays, pages: source.pages }, effects: [] };
}

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "history-synced": {
      const step = listUpdate(state, { type: "synced", ...sourceOf(action, state) });
      const pages = stable(state.pages, action.pages);
      const same = step.state === state && pages === state.pages && action.plays === state.plays;
      return { state: same ? state : { ...step.state, plays: action.plays, pages }, effects: step.effects };
    }
    case "history-page": {
      const p = state.pages;
      if (p.busy || (!p.failed && !p.more)) return { state, effects: [] };
      return { state, effects: [{ type: "load", op: p.failed ? "retry" : "more" }] };
    }
  }
  return listUpdate(state, action);
}

const v = viewsOf<Action>();

/** The section: its label, the rows or the note that none were played, a failure, and More or Retry. */
export function historyView(s: State): View<Action>[] {
  const p = s.pages;
  // Retry runs what failed (the first page, a start over, or More); else More continues the list.
  const page = p.failed ? "Retry" : p.more ? "More" : null;
  return [
    v("div", { class: "q-label" }, "Recently played"),
    ...(p.loaded && !s.items.length ? [note<Action>("Nothing played yet", "Tracks you play show up here.")] : []),
    ...(s.items.length ? [listView<Action>(s)] : []),
    ...(p.error === null ? [] : [v("div", { class: "empty", role: "status" }, v("b", {}, "Could not read the history"), p.error)]),
    ...(page === null
      ? []
      : [v("button", { type: "button", class: "btn ghost more-history", disabled: disabledWhen(p.busy), on: { click: { type: "history-page" } } }, p.busy ? "Loading…" : page)]),
  ];
}

/** What the root needs beyond a list's: the history's next page (`more`), or what failed again (`retry`). */
export interface HistoryWorld extends ListWorld {
  readonly load: (op: "more" | "retry") => unknown;
}

/** Runs Recently played on `box` from `source`; feed it with the dispatch it returns, and stop it as the route ends. */
export function recentlyPlayed(
  box: HTMLElement,
  source: Source,
  widths: Readonly<Record<string, number>>,
  world: HistoryWorld,
): { dispatch: Dispatch<Action>; stop: () => void } {
  return mountList<State, Action, Effect>(box, { init: initial(source, widths, world.remPx()), update, view: historyView }, world, (effect) => {
    if (effect.type !== "load") return effect;
    world.load(effect.op);
    return null;
  });
}

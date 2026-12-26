// The library's Tracks tab on utsikt (#274 S3.3, ADR-072): `#/library/tracks`, which is also the search
// (Home's search opens it narrowed). A root of the track list model (trackListView.ts): the whole
// catalogue in the store's sort, windowed in the page that scrolls, with a header whose labels sort it.
// What is the page's stays views.js's DOM: the tabs, the narrowing bar (narrow.js) and the bulk bar.
//
// views.js feeds it: `sourced` with the catalogue's hashes sorted (it sorts only when the catalogue or the
// sort is new) and the store, on every event that may change a row (the player, the marks, the notation,
// the catalogue, the sort), and `narrowed` with the bar's answer. A player event so changes only the
// cells it affects, never the rows around them. The notes in the place of rows are drawn from the state:
// the search failed, there is no music, or nothing matches (the filters', or the words').
import { type Dispatch, type Step } from "./ui/app.js";
import { type View } from "./ui/view.js";
import { FILTERS_EMPTY_NOTE, note, searchFailedWords } from "./listViews.js";
import { listInitial, type ListAction, type ListEffect, type ListKind, type ListSource, type ListState, listUpdate, listView, type ListWorld, mountList } from "./trackListView.js";

/** The list's preset (trackListLogic.js) and the key its column widths are kept under. */
export const LIBRARY_ID = "library";

/** What the library shows with no catalogue: none yet, or still loading. */
export const NO_MUSIC_NOTE: readonly [string, string] = ["No music yet", "Your library is empty or still loading."];
/** What a tab shows when the words match none of its kind. */
export const NO_MATCHES_NOTE: readonly [string, string] = ["No matches", "Check the spelling, or try another tab: the counts show where your words were found."];

/** The library as a list: sorted, so it can't be reordered; what plays is marked; a swipe to the right queues the track last. */
const KIND: ListKind = Object.freeze<ListKind>({
  listId: LIBRARY_ID,
  sub: "artist",
  number: "none",
  end: "none",
  markCurrent: true,
  quick: { label: "Queue last", icon: "plus", dir: "right", does: "queue-last" },
  order: { kind: "sorted" },
  scrolls: "page",
});

/** What the root is fed: the catalogue's hashes in the store's sort, and the store. */
export type Source = ListSource & { readonly items: readonly string[] };

export type State = ListState;

export type Action = ListAction | ({ readonly type: "sourced" } & Source);

export type Effect = ListEffect;

/** The tab fed `source`, its rows as high as the root font size `rem` (px) makes them. */
export function initial(source: Source, widths: Readonly<Record<string, number>>, rem: number): Step<State, Effect> {
  return { state: listInitial(source, widths, KIND, rem), effects: [] };
}

export function update(state: State, action: Action): Step<State, Effect> {
  if (action.type === "sourced") return listUpdate(state, { ...action, type: "synced" });
  return listUpdate(state, action);
}

/** The note in the place of the rows `s` shows none of, or null while it shows some. */
function emptyOf(s: State): readonly [string, string] | null {
  if (s.narrow.kind === "failed") return searchFailedWords(s.narrow.reason);
  if (!s.items.length) return NO_MUSIC_NOTE;
  if (s.matched) return null;
  return s.narrow.kind === "matched" && s.narrow.filters ? FILTERS_EMPTY_NOTE : NO_MATCHES_NOTE;
}

/** The tab: its rows, or the note in their place. */
export function libraryView(s: State): View<Action>[] {
  const empty = emptyOf(s);
  return [empty ? note<Action>(...empty) : listView<Action>(s)];
}

/** Runs the Tracks tab on `box` from `source`; feed it with the dispatch it returns, and stop it as the route ends. */
export function libraryTracks(
  box: HTMLElement,
  source: Source,
  widths: Readonly<Record<string, number>>,
  world: ListWorld,
): { dispatch: Dispatch<Action>; stop: () => void } {
  return mountList<State, Action, Effect>(box, { init: initial(source, widths, world.remPx()), update, view: libraryView }, world, (effect) => effect);
}

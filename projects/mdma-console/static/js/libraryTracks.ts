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

/** What a library tab shows, as its empty note reads it: why the search failed, if it did, whether there is a catalogue, how much the tab shows, and how many filter groups are on. */
export interface Shown {
  readonly failed: string | null;
  readonly catalogue: boolean;
  readonly shown: number;
  readonly filters: number;
}

/**
 * The note a library tab (the Tracks tab's rows, or views.js's grids) shows in the place of what it shows
 * none of, as [title, text]; null while it shows some. A failed search says so first, then a missing
 * catalogue, then nothing matching: the filters', when any are on, else the words'.
 */
export function libraryNote(t: Shown): readonly [string, string] | null {
  if (t.failed !== null) return searchFailedWords(t.failed);
  if (!t.catalogue) return NO_MUSIC_NOTE;
  if (t.shown) return null;
  return t.filters ? FILTERS_EMPTY_NOTE : NO_MATCHES_NOTE;
}

/** What the Tracks tab `s` shows, for its note. */
const shownOf = (s: State): Shown => ({
  failed: s.narrow.kind === "failed" ? s.narrow.reason : null,
  catalogue: s.items.length > 0,
  shown: s.matched,
  filters: s.narrow.kind === "matched" ? s.narrow.filters : 0,
});

/** The tab: its rows, or the note in their place. */
export function libraryView(s: State): View<Action>[] {
  const empty = libraryNote(shownOf(s));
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

// A page's track list on utsikt (#274 S3, ADR-072): a root of the track list model (trackListView.ts)
// under narrow.js's bar, for the library's Tracks tab (views.js), Marked, and the album, artist and
// playlist pages (collections.js, playlist.js), and the workbench's library pane, whose owner
// (workbenchRows.ts) mounts its root (`mount`) and asks the bar its own way (`fetch`, `relative`). It is what
// trackList.js's narrowedTracks is for the workbench's playlist pane, less the DOM rows' hooks.
// `narrowedRows(o)` is the bar and the pane; `rowPane(o, view)` is the pane under a bar the page draws
// itself (the library's, which its grid tabs share).
//
// The items: a sorted list's are the catalogue's hashes in the store's sort that the page keeps
// (`keep`), sorted only when the catalogue or the sort is new, or a track's sort key changed (sortedHashes,
// one sort for every sorted page); a list in its own order's are the tracks the page gives (`tracks()`):
// a track's hash, or an unavailable playlist line. The root is fed `sourced` on every event that may
// change a row and `narrowed` with each answer of the bar. A player or notation event feeds the same
// items, so it changes only the cells it affects; a marks event reads the items again (a track may leave
// Marked, or move in the sort), and asks the bar again only while narrowed, as a mark filter's or an
// energy range's answer changes with it. While the items read the same, the root keeps
// them, and the page's DOM around the rows is left alone.
//
// The notes in the place of rows are drawn from the root's state by one rule (listNote): a failed search,
// then the page's note for no tracks (its own: an album not found, an empty playlist, no music yet), then
// nothing matching (the filters' own words for the answer when the page has them, `filtersNote`, else the
// filters' note, or the page's words). What the page draws above the rows (the artist's
// albums, the library's bulk bar) and beside them (a collection's header, from `onChange`) stays its DOM;
// utsikt reads the list's place again after each draw of the root (v0.25.0), so a grid above that changes
// height with the narrowing moves the window with it.
import { type Dispatch, type Step } from "./ui/app.js";
import { type View } from "./ui/view.js";
import { FILTERS_EMPTY_NOTE, note, type NoteLink, searchFailedWords } from "./listViews.js";
import {
  listInitial,
  type ListAction,
  type ListEffect,
  type ListItem,
  type ListKind,
  type ListSource,
  type ListState,
  listUpdate,
  listView,
  type ListWorld,
  mountList,
  type Narrow,
  narrowOf,
  shownItems,
} from "./trackListView.js";
import { h, onView, store } from "./core.js";
import { sortKeyOf, sortTracks } from "./logic.js";
import { matchSet, narrowedView } from "./narrow.js";
import { keptWidths, rowSource, world } from "./rowWorld.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** A note in the place of rows: its title, its text, and a link after it when there is one. */
export type Note = readonly [string, string, NoteLink?];

/**
 * What a list says with no items (`missing`), when the words match none of them (`none`), and when the
 * filters leave none, in words of their own for the answer (`filters`, the workbench's relative filters),
 * else the filters' note.
 */
export interface Notes {
  readonly missing: Note;
  readonly none: Note;
  readonly filters?: Note | null;
}

/** What a list shows, as its note reads it: why the search failed, if it did, whether it has items, how many it shows, and how many filter groups are on. */
export interface Shown {
  readonly failed: string | null;
  /** It has any items: the page's tracks, or the library's catalogue. */
  readonly catalogue: boolean;
  readonly shown: number;
  readonly filters: number;
}

/**
 * The note a list (a pane's rows, or the library's grids) shows in the place of what it shows none of,
 * or null while it shows some. A failed search says so first, then a list with no items, then nothing
 * matching: the filters', when any are on, else the list's words.
 */
export function listNote(t: Shown, notes: Notes): Note | null {
  if (t.failed !== null) return searchFailedWords(t.failed);
  if (!t.catalogue) return notes.missing;
  if (t.shown) return null;
  return t.filters ? notes.filters ?? FILTERS_EMPTY_NOTE : notes.none;
}

/* ------------------------------------------------------------ the root */

/**
 * What the root is fed: the items and the store, the page's note for when it has no items, and what the
 * filters say when they leave none, in words of their own for the bar's last answer (null: the filters' note).
 */
export type Source = ListSource & { readonly missing: Note; readonly filters: Note | null };

export type State = ListState & {
  /** What the page says when it has no items (an album not found, an empty playlist, no music yet). */
  readonly missing: Note;
  /** What the page says when the search's words match none. */
  readonly none: Note;
  /** What the filters say when they leave none, for the bar's last answer; null for the filters' note. */
  readonly filters: Note | null;
};

export type Action = ListAction | ({ readonly type: "sourced" } & Source);

export type Effect = ListEffect;

const sameNote = (a: Note, b: Note): boolean =>
  a[0] === b[0] && a[1] === b[1] && a[2]?.href === b[2]?.href && a[2]?.text === b[2]?.text;

/** The pane fed `source`, drawn as `kind`, saying `none` when the words match nothing; rows as high as `rem` (px) makes them. */
export function initial(source: Source, none: Note, widths: Readonly<Record<string, number>>, kind: ListKind, rem: number): Step<State, Effect> {
  return { state: { ...listInitial(source, widths, kind, rem), missing: source.missing, none, filters: source.filters }, effects: [] };
}

const sameNotes = (a: Note | null, b: Note | null): boolean => (a === null || b === null ? a === b : sameNote(a, b));

export function update(state: State, action: Action): Step<State, Effect> {
  if (action.type !== "sourced") return listUpdate(state, action);
  const step = listUpdate(state, { ...action, type: "synced" });
  if (sameNote(step.state.missing, action.missing) && sameNotes(step.state.filters, action.filters)) return step;
  return { ...step, state: { ...step.state, missing: action.missing, filters: action.filters } };
}

/** What `s` shows, for its note. */
const shownOf = (s: State): Shown => ({
  failed: s.narrow.kind === "failed" ? s.narrow.reason : null,
  catalogue: s.items.length > 0,
  shown: s.matched,
  filters: s.narrow.kind === "matched" ? s.narrow.filters : 0,
});

/** The note `s` draws in the place of its rows, or null while it shows some. */
export const paneNote = (s: State): Note | null => listNote(shownOf(s), s);

/** The pane's rows, or the note in their place. */
export function paneView(s: State): View<Action>[] {
  const empty = paneNote(s);
  return [empty ? note<Action>(empty[0], empty[1], empty[2]) : listView<Action>(s)];
}

/** Runs a pane's root on `box` from `source`; feed it with the dispatch it returns, and stop it as the page ends. */
export type PaneMount = (box: HTMLElement, source: Source, none: Note, kind: ListKind, world: ListWorld) => { dispatch: Dispatch<Action>; stop: () => void };

/**
 * Runs a pane's root on `box`, with an owner's update (`ownUpdate`, which hands the pane's actions to
 * `update`) and its effect runner (`own`, which gives back the list's effects): the one place a pane's
 * root is made, for the pane's own (mountPane) and its owners' (workbenchRows.ts).
 */
export function mountOwned<A extends { readonly type: string }, E>(
  box: HTMLElement,
  source: Source,
  none: Note,
  kind: ListKind,
  world: ListWorld,
  ownUpdate: (state: State, action: A) => Step<State, E>,
  own: (effect: E, act: (action: A) => void) => ListEffect<A> | null,
): { dispatch: Dispatch<A>; stop: () => void } {
  const init: Step<State, E> = { state: initial(source, none, keptWidths(kind.listId), kind, world.remPx()).state, effects: [] };
  // An owner's actions hold the pane's (Action), so the pane's view gives only actions its update takes.
  return mountList<State, A, E>(box, { init, update: ownUpdate, view: paneView as (s: State) => View<A>[] }, world, own);
}

/** The pane's own root, with no owner: every effect is the list's. */
export const mountPane: PaneMount = (box, source, none, kind, world) => mountOwned<Action, Effect>(box, source, none, kind, world, update, (effect) => effect);

/* ------------------------------------------------------------ the catalogue sorted */

/**
 * The catalogue's hashes in the store's sort, what they were sorted from (`order`, `sort`), and each
 * track's sort key as sorted (`keys`). One for every sorted page: sorted again only when the catalogue or
 * the sort is new, or a track's key changed (sortKeysMoved).
 */
let sorted: { order: unknown; sort: unknown; hashes: readonly string[]; keys: Map<string, unknown> } = { order: null, sort: null, hashes: [], keys: new Map() };

/** The catalogue's hashes in the store's sort: the same array until it is sorted again. */
export function sortedHashes(): readonly string[] {
  if (sorted.order !== store.order || sorted.sort !== store.sort) {
    const tracks = sortTracks(store.order.map((hash: string) => store.tracks.get(hash)).filter(Boolean), store.sort.by, store.sort.dir) as ApiTrack[];
    const key = sortKeyOf(store.sort.by);
    sorted = { order: store.order, sort: store.sort, hashes: tracks.map((t) => t.hash), keys: new Map(tracks.map((t) => [t.hash, key(t)])) };
  }
  return sorted.hashes;
}

/**
 * A marks event: core.js put the node's copies of the `changed` tracks in the catalogue (a mark, or Set
 * energy). One whose sort key is no longer the one it was sorted by puts the hashes out of order: the
 * next sortedHashes sorts them again. A change that moves no key sorts nothing.
 */
function sortKeysMoved(changed: readonly string[] | undefined): void {
  const key = sortKeyOf(store.sort.by);
  const moved = (changed || []).some((hash) => sorted.keys.has(hash) && store.tracks.has(hash) && key(store.tracks.get(hash)) !== sorted.keys.get(hash));
  if (moved) sorted = { ...sorted, order: null };
}

/* ------------------------------------------------------------ the page's side */

/** A track as a page has it: the catalogue's, or a playlist's line (logic.js playlistRows), which may be unresolved. */
export interface PaneTrack {
  readonly hash?: string;
  readonly kind?: string;
  readonly token?: string;
  readonly reason?: string;
}

/** What the page is told of what the pane shows, after each answer of the bar and each change of its items. */
export interface Told<T> {
  /** Every track the page has, in the order drawn. */
  readonly all: readonly T[];
  /** The tracks shown, in the order drawn: what the buttons beside the pane act on. */
  readonly rows: readonly T[];
  /** The rows are a subset of all. */
  readonly narrowed: boolean;
  readonly failed: boolean;
}

/** Where a pane's items come from: the catalogue sorted, the tracks the page keeps (all, without `keep`), or the page's own tracks in its order. */
export type PaneRows<T> =
  | { readonly order: "sorted"; readonly keep?: (t: ApiTrack) => boolean }
  | { readonly order: "own"; readonly tracks: () => readonly T[] };

/** What a page asks of its pane. */
export interface PaneOptions<T extends PaneTrack> {
  /** The list's kind: its order must be the rows' (a sorted kind for sorted rows). */
  readonly kind: ListKind;
  readonly rows: PaneRows<T>;
  /** The notes when the page has no items, and when the words match none. */
  readonly empty: { readonly missing: () => Note; readonly none: Note };
  /** What goes between the bar and the rows while some are shown, from the rows shown and whether they are narrowed: a node, or null. */
  readonly above?: (rows: readonly T[], narrowed: boolean) => HTMLElement | null;
  readonly onChange?: (told: Told<T>) => void;
  /** The set of hashes in the bar's answer, when its lookup answers more than the set (the library's matchLibrary). */
  readonly setOf?: (data: unknown) => ReadonlySet<string>;
  /**
   * What the filters say when they leave nothing, in words of their own for the bar's answer `state` (the
   * workbench's: which relative filter was dropped, relativeLogic.js emptyHint), or null for the filters' note.
   */
  readonly filtersNote?: (state: unknown, ctx: FiltersCtx) => string | null;
  /** How the pane's root is mounted: its owner's (workbenchRows.ts), or the pane's own (mountPane). */
  readonly mount?: PaneMount;
}

/** What the bar's answer was asked with: its words, its filters and how many filter groups are on (narrow.js narrowedView). */
export interface FiltersCtx {
  readonly text: string;
  readonly f: unknown;
  readonly nFilters: number;
}

/** What the bar tells with each answer (narrow.js narrowedView's render). */
export type AnswerCtx = FiltersCtx & { readonly narrowed: boolean };

/** The bar a pane is under: narrow.js's narrowedView. */
interface Bar {
  readonly el: HTMLElement;
  readonly refresh: (opts?: { bar?: boolean; keep?: boolean }) => unknown;
}

/** The item of `t`: its hash, or an unavailable line. */
const itemOf = (t: PaneTrack): ListItem => (t.kind === "unresolved" ? Object.freeze({ token: t.token!, reason: t.reason! }) : t.hash!);

const sameItem = (a: ListItem, b: ListItem): boolean =>
  a === b || (typeof a === "object" && typeof b === "object" && "token" in a && "token" in b && a.token === b.token && a.reason === b.reason);

/** `next`, or `prev` while it holds the same items: the root then keeps the rows it found. */
const sameItems = (prev: readonly ListItem[], next: readonly ListItem[]) =>
  prev.length === next.length && next.every((x, i) => sameItem(x, prev[i]!)) ? prev : next;

/** A new catalogue asks the bar `view` again: its answer may be another. The bar is left alone while it is typed in. */
export const catalogueRefresh = (view: Bar) => () => view.refresh({ bar: !view.el.contains(document.activeElement), keep: true });

/**
 * The pane of `o` under the page's bar `view()`: the rows, and what the page draws above them. Give it
 * each answer of the bar (`answer`); it hears the catalogue, the player, the marks and the notation
 * itself. Call `dispose()` from the page's cleanup.
 */
export function rowPane<T extends PaneTrack>(o: PaneOptions<T>, view: () => Bar): { el: HTMLElement; answer: (state: unknown, ctx: AnswerCtx) => void; dispose: () => void } {
  if ((o.kind.order.kind === "sorted") !== (o.rows.order === "sorted")) throw new Error("track list " + o.kind.listId + ": its kind's order is not its rows'");
  const rows = o.rows;
  const above = h("div");
  const box = h("div");
  const el = h("div", {}, [above, box]);
  let root: { dispatch: Dispatch<Action>; stop: () => void } | null = null;
  /** The page's tracks as last read, in the order drawn (own order), and the items. */
  let own: readonly T[] = [];
  let items: readonly ListItem[] = [];
  let narrow: Narrow = { kind: "all" };
  let narrowedBy = false;
  /** What the filters say when they leave nothing, for the last answer (filtersNote); null for the filters' note. */
  let filters: Note | null = null;
  let told: { items: readonly ListItem[]; narrow: Narrow; narrowed: boolean } | null = null;

  function read(): void {
    if (rows.order === "own") {
      own = rows.tracks();
      items = sameItems(items, own.map(itemOf));
      return;
    }
    const hashes = sortedHashes();
    const keep = rows.keep;
    items = keep ? sameItems(items, hashes.filter((hash) => keep(store.tracks.get(hash)))) : hashes;
  }
  /** The track of the item at `at`: the page's own, or the catalogue's copy now. */
  const trackAt = (at: number): T => (rows.order === "own" ? own[at]! : store.tracks.get(items[at] as string));
  const source = (): Source => ({ ...(rowSource() as unknown as ListSource), items, missing: o.empty.missing(), filters });
  const feed = () => root?.dispatch({ type: "sourced", ...source() });

  /** The page is told what the pane shows, when it changed (`fresh`: a new answer, or a new catalogue, always). */
  function tell(fresh: boolean): void {
    const failed = narrow.kind === "failed";
    const now = { items, narrow, narrowed: narrowedBy && !failed };
    if (!fresh && told && told.items === items && told.narrow === narrow && told.narrowed === now.narrowed) return;
    told = now;
    if (!o.above && !o.onChange) return;
    const shown = shownItems(items, narrow);
    const all = items.map((_, at) => trackAt(at));
    const showing = shown ? shown.map((at) => all[at]!) : all;
    const node = o.above && showing.length ? o.above(showing, now.narrowed) : null;
    above.replaceChildren(...(node ? [node] : []));
    o.onChange?.({ all, rows: showing, narrowed: now.narrowed, failed });
  }

  function answer(state: unknown, ctx: AnswerCtx): void {
    read();
    narrow = narrowOf(state as Parameters<typeof narrowOf>[0], ctx, o.setOf);
    narrowedBy = ctx.narrowed;
    const words = ctx.nFilters && o.filtersNote ? o.filtersNote(state, ctx) : null;
    filters = words ? [FILTERS_EMPTY_NOTE[0], words] : null;
    if (root) feed();
    else root = (o.mount ?? mountPane)(box, source(), o.empty.none, o.kind, world() as ListWorld);
    root.dispatch({ type: "narrowed", narrow });
    tell(true);
  }

  /**
   * A marks event. While narrowed, the bar is asked again: its answer may hang on the marks or the energy
   * (a mark filter, an energy range; narrow.js empties its answers on "marks"), and the answer reads the
   * items. Unnarrowed, the items are read and fed, and the page told if they changed. Either way a sorted
   * list is sorted again only if a key moved.
   */
  function marked(changed?: readonly string[]): void {
    if (rows.order === "sorted") sortKeysMoved(changed);
    if (narrow.kind !== "all") {
      view().refresh({ keep: true });
      return;
    }
    read();
    feed();
    tell(false);
  }

  const offs = [
    onView("tracks", () => catalogueRefresh(view())()),
    onView("marks", marked),
    onView("player", feed),
    onView("notation", feed),
  ];

  return {
    el,
    answer,
    dispose() {
      for (const off of offs) off();
      root?.stop();
    },
  };
}

/** What a page asks of its bar and pane: the pane's options, and the bar's view key, name and placeholder. */
export interface NarrowedOptions<T extends PaneTrack> extends PaneOptions<T> {
  /** The view key its narrowing is kept under (narrow.js), and the name shown (a new one resets the narrowing). */
  readonly key: string;
  readonly instance?: string;
  readonly placeholder: string;
  /** The bar's lookup, for its words and filters, in the place of narrow.js matchSet (the workbench's matchRelative). */
  readonly fetch?: (text: string, f: unknown) => Promise<unknown>;
  /** The neighbours a relative filter takes its centre from (narrow.js narrowedView's `relative`). */
  readonly relative?: { readonly sides: () => unknown };
}

/**
 * narrow.js's bar over the pane of `o`, with no page chrome; hidden while the page has no tracks, as there
 * is nothing to narrow. `refreshSoon(opts)` asks the bar again, debounced (the workbench's cursor moved to
 * other neighbours). Call `dispose()` from the page's cleanup.
 */
export function narrowedRows<T extends PaneTrack>(o: NarrowedOptions<T>): { el: HTMLElement; refreshSoon: (opts?: { keep?: boolean }) => void; dispose: () => void } {
  const pane = rowPane<T>({
    ...o,
    onChange: (told) => {
      view.el.hidden = told.all.length === 0;
      o.onChange?.(told);
    },
  }, () => view);
  const view = narrowedView({
    key: o.key,
    instance: o.instance,
    placeholder: o.placeholder,
    sort: o.kind.order.kind === "sorted",
    fetch: o.fetch ?? matchSet,
    relative: o.relative,
    render: pane.answer,
  });
  const el = h("div", {}, [view.el, pane.el]);
  view.refresh({ bar: true });
  return {
    el,
    refreshSoon: (opts) => void view.refreshSoon(opts),
    dispose() {
      view.dispose();
      pane.dispose();
    },
  };
}

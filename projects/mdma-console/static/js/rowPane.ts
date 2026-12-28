// A page's track list on utsikt (#274 S3, ADR-072): a root of the track list model (trackListView.ts)
// under narrow.js's bar, for the library's Tracks tab (library.ts), Marked, and the album, artist and
// playlist pages (collections.js, playlist.js), and the workbench's two panes, whose owner
// (workbenchRows.ts) mounts their roots (`mount`, mountOwned: an owner's state, actions and effects beside the
// pane's), and whose library pane asks the bar its own way (`fetch`, `relative`). The page reaches an owned
// root through the pane (PaneHandle): `reread` after its own snapshot, `act` for the owner's actions, and
// `told`, what the pane last told it. `narrowedRows(o)` is the bar and the pane; `rowPane(o, view)` is the
// pane under a bar the page draws itself (the library's, which its grid tabs share).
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
// filters' note, or the page's words). What goes above the rows (the artist's albums, the library's bulk
// bar: rowsAbove.ts) is drawn in the same root by its owner (PaneOwner.above, ADR-073), from the rows the
// state shows, so a grid above that changes height with the narrowing moves the window in the same draw.
// What the page shows of the rows elsewhere (a collection's head, a sibling root above the bar: collections.js;
// the workbench's counts) it is told through `onChange`, the one way out of the pane's answer.
import { type Dispatch, type Step } from "./ui/app.js";
import { type Tagged, type View } from "./ui/view.js";
import { FILTERS_EMPTY_NOTE, note, type NoteLink, searchFailedWords } from "./listViews.js";
import {
  listInitial,
  type ListAction,
  type OwnerAction,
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
import { store } from "./core.js";
import { emptyHost } from "./pageRoots.js";
import { onView } from "./router.js";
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

export type Action = ListAction | OwnerAction | ({ readonly type: "sourced" } & Source);

export type Effect = ListEffect;

const sameNote = (a: Note, b: Note): boolean =>
  a[0] === b[0] && a[1] === b[1] && a[2]?.href === b[2]?.href && a[2]?.text === b[2]?.text;

/** The pane fed `source`, drawn as `kind`, saying `none` when the words match nothing; rows as high as `rem` (px) makes them. */
export function initial(source: Source, none: Note, widths: Readonly<Record<string, number>>, kind: ListKind, rem: number): Step<State, Effect> {
  return { state: { ...listInitial(source, widths, kind, rem), missing: source.missing, none, filters: source.filters }, effects: [] };
}

const sameNotes = (a: Note | null, b: Note | null): boolean => (a === null || b === null ? a === b : sameNote(a, b));

export function update<S extends State>(state: S, action: Action): Step<S, Effect> {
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

/** The pane's rows, or the note in their place: a view whose actions are the pane's, for any root that takes them (an owner's, `X` beside). */
export function paneView<X extends Tagged = never>(s: State): View<Action | X>[] {
  const empty = paneNote(s);
  return [empty ? note<Action | X>(empty[0], empty[1], empty[2]) : listView<Action | X>(s)];
}

/** A pane's root as it runs: give it the pane's actions, or its owner's (`X`), and stop it as the page ends. */
export interface PaneRoot<X = never> {
  readonly dispatch: Dispatch<Action | X>;
  readonly stop: () => void;
}

/** Runs a pane's root on `box` from `source`; feed it with the dispatch it returns, and stop it as the page ends. */
export type PaneMount<X = never> = (box: HTMLElement, source: Source, none: Note, kind: ListKind, world: ListWorld) => PaneRoot<X>;

/**
 * An owner of a pane's root (workbenchRows.ts, rowsAbove.ts): its state, the pane's with its own fields (`init`),
 * its update of its own actions (`X`), which hands the pane's to `update`, and its effect runner (`run`), which
 * gives back the list's effects; `box` is the root's host, to find a button a menu opens at. `above` is what it
 * draws above the rows, in the same root (ADR-073: what depends on the rows shown, or changes height right above
 * a windowed list, is drawn in the list's root): an element keyed apart from the rows, or null.
 */
export interface PaneOwner<S extends State, X extends Tagged, E> {
  readonly init: (state: State) => S;
  readonly update: (state: S, action: Action | X) => Step<S, E>;
  readonly run: (effect: E, act: (action: Action | X) => void, box: HTMLElement) => ListEffect<Action | X> | null;
  readonly above?: (state: S) => View<Action | X> | null;
}

/** Runs a pane's root on `box` for its owner: the one place a pane's root is made, for the pane's own (mountPane) and its owners'. */
export function mountOwned<S extends State, X extends Tagged, E>(
  box: HTMLElement,
  source: Source,
  none: Note,
  kind: ListKind,
  world: ListWorld,
  owner: PaneOwner<S, X, E>,
): PaneRoot<X> {
  const init: Step<S, E> = { state: owner.init(initial(source, none, keptWidths(kind.listId), kind, world.remPx()).state), effects: [] };
  const above = owner.above;
  const view = above
    ? (s: S): View<Action | X>[] => {
      const over = above(s);
      return over ? [over, ...paneView<X>(s)] : paneView<X>(s);
    }
    : paneView<X>;
  return mountList<S, Action | X, E>(box, { init, update: owner.update, view }, world, (effect, act) => owner.run(effect, act, box));
}

/**
 * The tracks `s` shows, in the order drawn: every item's track while nothing narrows, else those the narrowing
 * leaves (State.matches). A placeholder line has no track and is left out. What an owner's buttons above the
 * rows act on, and what its view counts.
 */
export function shownTracks(s: State): readonly ApiTrack[] {
  const ats = s.matches ?? s.items.map((_, at) => at);
  const out: ApiTrack[] = [];
  for (const at of ats) {
    const item = s.items[at];
    const t = typeof item === "string" ? s.tracks.get(item) : undefined;
    if (t) out.push(t);
  }
  return out;
}

/** The pane's own root, with no owner: every effect is the list's. */
export const mountPane: PaneMount = (box, source, none, kind, world) =>
  mountOwned<State, never, Effect>(box, source, none, kind, world, { init: (s) => s, update, run: (effect) => effect });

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
  /**
   * Told what the pane shows, after each answer and each change of its items: the one way out of the pane's
   * answer (a collection's head, which it is dispatched to; the workbench's counts; narrowedRows hides its bar by it).
   */
  readonly onChange?: (told: Told<T>) => void;
  /** The set of hashes in the bar's answer, when its lookup answers more than the set (the library's matchLibrary). */
  readonly setOf?: (data: unknown) => ReadonlySet<string>;
  /**
   * What the filters say when they leave nothing, in words of their own for the bar's answer `state` (the
   * workbench's: which relative filter was dropped, relativeLogic.js emptyHint), or null for the filters' note.
   */
  readonly filtersNote?: (state: unknown, ctx: FiltersCtx) => string | null;
}

/** How the root of a pane with an owner (workbenchRows.ts) is mounted: the owner's, which takes its actions `X`. */
export interface Owned<X> {
  readonly mount: PaneMount<X>;
}

/** A pane with no owner says no mount: its root is the pane's own (mountPane), which takes no owner's actions. */
export interface Unowned {
  readonly mount?: undefined;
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

/** What a pane gives its page beyond its node: its owner's ways in (the workbench's playlist pane's). */
export interface PaneHandle<T, X> {
  /** Reads the items again and feeds them, with no new ask of the bar: the page has a new snapshot. */
  readonly reread: () => void;
  /** Gives the root an owner's action (`X`) or the pane's; none before the bar's first answer mounts it. */
  readonly act: (action: Action | X) => void;
  /** What the page was last told (`onChange`): the rows shown and whether they are narrowed; null before the first answer. */
  readonly told: () => Told<T> | null;
}

/** A pane as its page has it: its ways in (PaneHandle), its node, the bar's answers, and its end. */
export type Pane<T, X> = PaneHandle<T, X> & { el: HTMLElement; answer: (state: unknown, ctx: AnswerCtx) => void; dispose: () => void };

/**
 * The pane of `o` under the page's bar `view()`: the rows, and what the page draws above them. Give it
 * each answer of the bar (`answer`); it hears the catalogue, the player, the marks and the notation
 * itself. Call `dispose()` from the page's cleanup. A pane with an owner gives its mount; one with none
 * takes no owner's actions.
 */
export function rowPane<T extends PaneTrack, X>(o: PaneOptions<T> & Owned<X>, view: () => Bar): Pane<T, X>;
export function rowPane<T extends PaneTrack>(o: PaneOptions<T> & Unowned, view: () => Bar): Pane<T, never>;
export function rowPane<T extends PaneTrack, X>(o: PaneOptions<T> & Partial<Owned<X>>, view: () => Bar): Pane<T, X> | Pane<T, never> {
  return o.mount ? paneOf(o, o.mount, view) : paneOf<T, never>(o, mountPane, view);
}

/** rowPane, its root mounted by `mount`. */
function paneOf<T extends PaneTrack, X>(o: PaneOptions<T>, mount: PaneMount<X>, view: () => Bar): Pane<T, X> {
  if ((o.kind.order.kind === "sorted") !== (o.rows.order === "sorted")) throw new Error("track list " + o.kind.listId + ": its kind's order is not its rows'");
  const rows = o.rows;
  const box = emptyHost(document);
  let root: PaneRoot<X> | null = null;
  /** The page's tracks as last read, in the order drawn (own order), and the items. */
  let own: readonly T[] = [];
  let items: readonly ListItem[] = [];
  let narrow: Narrow = { kind: "all" };
  let narrowedBy = false;
  /** What the filters say when they leave nothing, for the last answer (filtersNote); null for the filters' note. */
  let filters: Note | null = null;
  let said: { items: readonly ListItem[]; narrow: Narrow; narrowed: boolean } | null = null;
  let told: Told<T> | null = null;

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
    if (!fresh && said && said.items === items && said.narrow === narrow && said.narrowed === now.narrowed) return;
    said = now;
    if (!o.onChange) return;
    const shown = shownItems(items, narrow);
    const all = items.map((_, at) => trackAt(at));
    told = { all, rows: shown ? shown.map((at) => all[at]!) : all, narrowed: now.narrowed, failed };
    o.onChange(told);
  }

  function answer(state: unknown, ctx: AnswerCtx): void {
    read();
    narrow = narrowOf(state as Parameters<typeof narrowOf>[0], ctx, o.setOf);
    narrowedBy = ctx.narrowed;
    const words = ctx.nFilters && o.filtersNote ? o.filtersNote(state, ctx) : null;
    filters = words ? [FILTERS_EMPTY_NOTE[0], words] : null;
    if (root) feed();
    else root = mount(box, source(), o.empty.none, o.kind, world() as ListWorld);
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
    el: box,
    answer,
    reread() {
      read();
      feed();
      tell(false);
    },
    act: (action) => root?.dispatch(action),
    told: () => told,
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

/** narrowedRows's pane as its page has it: the pane's ways in, its node with the bar's, the bar asked again debounced, and its end. */
export type NarrowedPane<T, X> = PaneHandle<T, X> & { el: HTMLElement; refreshSoon: (opts?: { keep?: boolean }) => void; dispose: () => void };

/**
 * narrow.js's bar over the pane of `o`, with no page chrome; hidden while the page has no tracks, as there
 * is nothing to narrow. `refreshSoon(opts)` asks the bar again, debounced (the workbench's cursor moved to
 * other neighbours); `reread`, `act` and `told` are the pane's (PaneHandle). Call `dispose()` from the page's cleanup.
 * A pane with an owner gives its mount, as rowPane's.
 */
export function narrowedRows<T extends PaneTrack, X>(o: NarrowedOptions<T> & Owned<X>): NarrowedPane<T, X>;
export function narrowedRows<T extends PaneTrack>(o: NarrowedOptions<T> & Unowned): NarrowedPane<T, never>;
export function narrowedRows<T extends PaneTrack, X>(o: NarrowedOptions<T> & Partial<Owned<X>>): NarrowedPane<T, X> | NarrowedPane<T, never> {
  return o.mount ? narrowedOf(o, o.mount) : narrowedOf<T, never>(o, mountPane);
}

/** narrowedRows, its root mounted by `mount`. */
function narrowedOf<T extends PaneTrack, X>(o: NarrowedOptions<T>, mount: PaneMount<X>): NarrowedPane<T, X> {
  const pane = paneOf<T, X>({
    ...o,
    onChange: (told) => {
      view.el.hidden = told.all.length === 0;
      o.onChange?.(told);
    },
  }, mount, () => view);
  const view = narrowedView({
    key: o.key,
    instance: o.instance,
    placeholder: o.placeholder,
    sort: o.kind.order.kind === "sorted",
    fetch: o.fetch ?? matchSet,
    relative: o.relative,
    render: pane.answer,
  });
  const el = emptyHost(document);
  el.append(view.el, pane.el);
  view.refresh({ bar: true });
  return {
    el,
    refreshSoon: (opts) => void view.refreshSoon(opts),
    reread: pane.reread,
    act: pane.act,
    told: pane.told,
    dispose() {
      view.dispose();
      pane.dispose();
    },
  };
}

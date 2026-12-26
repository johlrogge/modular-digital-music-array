// A page's narrowed track list on utsikt (#274 S3.4, ADR-072): narrow.js's bar over a root of the track
// list model (trackListView.ts), for Marked (views.js) and the album, artist and playlist pages
// (collections.js, playlist.js). It is what trackList.js's narrowedTracks is for the workbench, less the
// DOM rows' hooks.
//
// The page gives the tracks it shows (`tracks()`, in its own order, or sorted by the store's sort), and
// the pane gives the root their items: a track's hash, or an unavailable playlist line. The root is fed
// `sourced` on every event that may change a row (the player, the marks, the notation, the catalogue) and
// `narrowed` with each answer of the bar, so a player event changes only the cells it affects. Only the
// catalogue, the marks, the sort and the bar's answers read the tracks again; while they read the same,
// the root keeps its items.
//
// The notes in the place of rows are drawn from the root's state: the page's own when it has no tracks
// (no bar then, as there is nothing to narrow), else libraryTracks.ts libraryNote, the one rule for a
// failed search and for nothing matching. What the page draws above the rows (the artist's albums) and
// beside them (a collection's header, from `onChange`) stays its DOM; utsikt reads the list's place again
// after each draw of the root (v0.25.0), so a grid above that changes height with the narrowing moves
// the window with it.
import { type Dispatch, type Step } from "./ui/app.js";
import { type View } from "./ui/view.js";
import { note, type NoteLink } from "./listViews.js";
import { libraryNote, shownOf } from "./libraryTracks.js";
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
import { sortTracks } from "./logic.js";
import { matchSet, narrowedView } from "./narrow.js";
import { keptWidths, rowSource, world } from "./rowWorld.js";

/** A note in the place of rows: its title, its text, and a link after it when there is one. */
export type Note = readonly [string, string, NoteLink?];

/** What the root is fed: the items and the store, and the page's note for when it has no tracks. */
export type Source = ListSource & { readonly missing: Note };

export type State = ListState & {
  /** What the page says when it has no tracks (an album not found, an empty playlist, no music yet). */
  readonly missing: Note;
  /** What the page says when the search's words leave none. */
  readonly none: readonly [string, string];
};

export type Action = ListAction | ({ readonly type: "sourced" } & Source);

export type Effect = ListEffect;

const sameNote = (a: Note, b: Note): boolean =>
  a[0] === b[0] && a[1] === b[1] && a[2]?.href === b[2]?.href && a[2]?.text === b[2]?.text;

/** The pane fed `source`, drawn as `kind`, saying `none` when the words match nothing; rows as high as `rem` (px) makes them. */
export function initial(
  source: Source,
  none: readonly [string, string],
  widths: Readonly<Record<string, number>>,
  kind: ListKind,
  rem: number,
): Step<State, Effect> {
  return { state: { ...listInitial(source, widths, kind, rem), missing: source.missing, none }, effects: [] };
}

export function update(state: State, action: Action): Step<State, Effect> {
  if (action.type !== "sourced") return listUpdate(state, action);
  const step = listUpdate(state, { ...action, type: "synced" });
  return sameNote(step.state.missing, action.missing) ? step : { ...step, state: { ...step.state, missing: action.missing } };
}

/** The note `s` draws in the place of its rows, or null while it shows some. */
export function paneNote(s: State): Note | null {
  if (!s.items.length) return s.missing;
  return libraryNote(shownOf(s), s.none);
}

/** The pane's rows, or the note in their place. */
export function paneView(s: State): View<Action>[] {
  const empty = paneNote(s);
  return [empty ? note<Action>(empty[0], empty[1], empty[2]) : listView<Action>(s)];
}

/** Runs the pane's root on `box` from `source`; feed it with the dispatch it returns, and stop it as the page ends. */
export function mountPane(
  box: HTMLElement,
  source: Source,
  none: readonly [string, string],
  kind: ListKind,
  world: ListWorld,
): { dispatch: Dispatch<Action>; stop: () => void } {
  const app = { init: initial(source, none, keptWidths(kind.listId), kind, world.remPx()), update, view: paneView };
  return mountList<State, Action, Effect>(box, app, world, (effect) => effect);
}

/* ------------------------------------------------------------ the page's side */

/** A track as a page has it: the catalogue's, or a playlist's line (logic.js playlistRows), which may be unresolved. */
export interface PaneTrack {
  readonly hash?: string;
  readonly kind?: string;
  readonly token?: string;
  readonly reason?: string;
}

/** What the page tells of what the pane shows, after each answer of the bar and each change of its tracks. */
export interface Shown<T> {
  /** Every track the page has, in the order drawn. */
  readonly all: readonly T[];
  /** The tracks shown, in the order drawn: what the buttons beside the pane act on. */
  readonly rows: readonly T[];
  /** The rows are a subset of all. */
  readonly narrowed: boolean;
  readonly failed: boolean;
}

/** What a page asks of its pane. */
export interface PaneOptions<T extends PaneTrack> {
  /** The view key its narrowing is kept under (narrow.js), and the name shown (a new one resets the narrowing). */
  readonly key: string;
  readonly instance?: string;
  readonly kind: ListKind;
  readonly placeholder: string;
  /** The tracks, in the page's order (a sorted kind sorts them by the store's sort); none when unknown or the catalogue isn't loaded. */
  readonly tracks: () => readonly T[];
  readonly empty: { readonly missing: () => Note; readonly none: readonly [string, string] };
  /** What goes between the bar and the rows while some are shown, from the rows shown: a node, or null. */
  readonly above?: (rows: readonly T[]) => HTMLElement | null;
  readonly onChange?: (shown: Shown<T>) => void;
}

/** The item of `t`: its hash, or an unavailable line. */
const itemOf = (t: PaneTrack): ListItem =>
  t.kind === "unresolved" ? Object.freeze({ token: t.token!, reason: t.reason! }) : t.hash!;

const sameItem = (a: ListItem, b: ListItem): boolean =>
  a === b || (typeof a === "object" && typeof b === "object" && "token" in a && "token" in b && a.token === b.token && a.reason === b.reason);

/** `next`, or `prev` while it holds the same items: the root then keeps the rows it found. */
const sameItems = (prev: readonly ListItem[], next: readonly ListItem[]) =>
  prev.length === next.length && next.every((x, i) => sameItem(x, prev[i]!)) ? prev : next;

const sameList = <T>(a: readonly T[], b: readonly T[]) => a.length === b.length && a.every((x, i) => x === b[i]);

/**
 * The bar and the rows of `o`, with no page chrome. It hears the catalogue, the player, the marks and the
 * notation itself; call `dispose()` from the page's cleanup.
 */
export function narrowedRows<T extends PaneTrack>(o: PaneOptions<T>): { el: HTMLElement; dispose: () => void } {
  const sorted = o.kind.order.kind === "sorted";
  const el = h("div");
  const above = h("div");
  const box = h("div");
  let root: { dispatch: Dispatch<Action>; stop: () => void } | null = null;
  /** The page's tracks as last read, in the order drawn, and their items. */
  let all: readonly T[] = [];
  let items: readonly ListItem[] = [];
  let narrow: Narrow = { kind: "all" };
  let told: Shown<T> | null = null;

  function read(): void {
    const tracks = o.tracks();
    // logic.js sortTracks takes its own Track type: a sorted page's tracks are the catalogue's.
    all = sorted ? (sortTracks([...tracks] as never, store.sort.by, store.sort.dir) as unknown as readonly T[]) : tracks;
    items = sameItems(items, all.map(itemOf));
  }
  const source = (): Source => ({ ...(rowSource() as unknown as ListSource), items, missing: o.empty.missing() });
  const feed = () => root?.dispatch({ type: "sourced", ...source() });

  /** The page is told what the pane shows when it changed: the rows above it and the header beside it are drawn from it. */
  function tell(narrowedBy: boolean): void {
    const shown = shownItems(items, narrow);
    const rows = shown ? shown.map((at) => all[at]!) : all;
    const failed = narrow.kind === "failed";
    const now = { all, rows, narrowed: narrowedBy && !failed, failed };
    if (told && sameList(told.all, all) && sameList(told.rows, rows) && told.narrowed === now.narrowed && told.failed === failed) return;
    told = now;
    view.el.hidden = items.length === 0;
    const node = o.above && rows.length ? o.above(rows) : null;
    above.replaceChildren(...(node ? [node] : []));
    o.onChange?.(now);
  }

  function render(state: { kind: string; data?: unknown; error?: unknown }, ctx: { narrowed: boolean; nFilters: number }): void {
    read();
    narrow = narrowOf(state as Parameters<typeof narrowOf>[0], ctx);
    if (root) feed();
    else root = mountPane(box, source(), o.empty.none, o.kind, world() as ListWorld);
    root.dispatch({ type: "narrowed", narrow });
    tell(ctx.narrowed);
  }

  const view = narrowedView({ key: o.key, instance: o.instance, placeholder: o.placeholder, sort: sorted, fetch: matchSet, render });
  el.append(view.el, above, box);
  view.refresh({ bar: true });

  // The catalogue may come after the page opens, or lose its tracks; a mark may take a track out of the
  // page (Marked), and its facet's answer is stale: the bar's answer is asked again, and the tracks read
  // again. Same state: the bar is left alone while typed in. The player and the notation change cells alone.
  const offs = [
    onView("tracks", () => view.refresh({ bar: !view.el.contains(document.activeElement), keep: true })),
    onView("marks", () => view.refresh({ keep: true })),
    onView("player", feed),
    onView("notation", feed),
  ];

  return {
    el,
    dispose() {
      for (const off of offs) off();
      view.dispose();
      root?.stop();
    },
  };
}


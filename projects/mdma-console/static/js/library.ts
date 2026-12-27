// The library on utsikt (ADR-073, #262 S5.2): `#/library/:tab`, a page of parts. The head (a root: the title
// and the links to Recordings, Marked and Manage), narrow.js's bar (a root in its own host, narrowBar.ts), the tabs (a root:
// Tracks / Albums / Artists / Playlists, with their counts while narrowed), on the Playlists tab the
// new-playlist bar (a root, and the slot its name is asked in: askText.ts), and the region: the Tracks
// tab's pane (rowPane.ts, libraryTracks.ts: the bulk bar is drawn in its root, rowsAbove.ts) or a grid of
// cards (a root). Each answer of the bar is worked out once (libraryShown) and handed to the tabs and the
// grid. The grid follows the bar's answers, so a new catalogue (asked again, and the bar left alone while it
// is typed in: rowPane.ts catalogueRefresh) and the playlists, never the player: a card's play button is
// always one (D7), so a track change draws nothing, and the page keeps its scroll and the focus. A card's
// play gives a reference; the effect reads its tracks from the store when it runs.
import type { Step } from "./ui/app.js";
import type { HostElement } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { pageFrames } from "./pageFrames.js";
import { classed, domPart, mountPage, mountRoot, type Part, type Root, type RootWorld } from "./pageRoots.js";
import { askSlot } from "./askText.js";
import { plural, reportFault } from "./core.js";
import { onView } from "./router.js";
import { groupAlbums, groupArtists, playlistsByName, visiblePlaylists } from "./logic.js";
import { type AnswerCtx, catalogueRefresh, type Note, rowPane } from "./rowPane.js";
import { filterCount, LIBRARY_KEY, matchLibrary, narrowedView } from "./narrow.js";
import { narrowOf } from "./trackListView.js";
import { LIBRARY_KIND, libraryNote, NO_MATCHES_NOTE, NO_MUSIC_NOTE } from "./libraryTracks.js";
import { askNewPlaylist } from "./playlist.js";
import { aboveMount, bulkAbove } from "./rowsAbove.js";
import {
  type Album,
  albumCard,
  type Artist,
  artistCard,
  type CardAction,
  cardActs,
  type CardEffect,
  cardUpdate,
  type Library,
  libraryNow,
  iconButton,
  linkButton,
  note,
  playCard,
  playlistCard,
  segmentedLinks,
  topbar,
} from "./listViews.js";
import type { ApiPlaylist } from "../../types/api.d.ts";

/** At most this many cards in a grid: the rest are found by narrowing (no windowed grid). */
export const GRID_LIMIT = 120;

export type Tab = "tracks" | "albums" | "artists" | "playlists";

export const TABS: readonly (readonly [Tab, string])[] = [
  ["tracks", "Tracks"],
  ["albums", "Albums"],
  ["artists", "Artists"],
  ["playlists", "Playlists"],
];

/** How many of each a narrowed library shows: the tabs' counts. */
export type Counts = Readonly<Record<Tab, number>>;

/** What narrow.js's library lookup answers (matchLibrary): the tracks matching, the playlists matched by name, and the tracks the filters alone keep. */
interface LibraryMatch {
  readonly tracks: ReadonlySet<string>;
  readonly playlists?: ReadonlySet<string> | null;
  readonly filterTracks?: ReadonlySet<string> | null;
}

/** An answer of the bar (narrow.js narrowedView's render). */
export type BarState =
  | { readonly kind: "all" }
  | { readonly kind: "matched"; readonly data: LibraryMatch }
  | { readonly kind: "failed"; readonly error: unknown };

/** A grid tab's cards, at most GRID_LIMIT of them, of `total`; or the note in their place. */
export type Grid =
  & { readonly total: number; readonly note: Note | null }
  & (
    | { readonly tab: "albums"; readonly items: readonly Album[] }
    | { readonly tab: "artists"; readonly items: readonly Artist[] }
    | { readonly tab: "playlists"; readonly items: readonly ApiPlaylist[] }
  );

/** One answer of the bar, worked out for the tab `tab`: the tabs' counts while narrowed, and on a grid tab its grid. */
export interface Shown {
  readonly counts: Counts | null;
  readonly grid: Grid | null;
}

/**
 * What the answer `state` shows of `library` on `tab`. The server's set already covers the text, tempo, key
 * and added; a failed search shows nothing, never the unnarrowed library. The albums and artists are grouped
 * here, not in library_projection: a separate issue (the design's D7).
 */
export function libraryShown(
  state: BarState,
  ctx: AnswerCtx,
  library: Library,
  tab: Tab,
): Shown {
  if (tab === "tracks" && !ctx.narrowed) return { counts: null, grid: null };
  const failed = state.kind === "failed";
  const data = state.kind === "matched" ? state.data : null;
  const set = data && data.tracks;
  const tracks = failed ? [] : set ? library.tracks.filter((t) => set.has(t.hash)) : library.tracks;
  const matched = new Set(tracks.map((t) => t.hash));
  const playlists: readonly ApiPlaylist[] = visiblePlaylists(
    library.playlists,
    {
      narrowed: ctx.narrowed,
      matched,
      names: data?.playlists ?? null,
      filterOnly: data?.filterTracks ?? null,
    },
  );
  const albums: readonly Album[] = tab === "albums" || ctx.narrowed ? groupAlbums(tracks) : [];
  const artists: readonly Artist[] = tab === "artists" || ctx.narrowed ? groupArtists(tracks) : [];
  const counts: Counts = {
    tracks: tracks.length,
    albums: albums.length,
    artists: artists.length,
    playlists: playlists.length,
  };
  if (tab === "tracks") return { counts, grid: null };
  const narrow = narrowOf(
    state as Parameters<typeof narrowOf>[0],
    ctx,
    (d) => (d as LibraryMatch).tracks,
  );
  const shownNote = libraryNote({
    failed: narrow.kind === "failed" ? narrow.reason : null,
    catalogue: library.tracks.length > 0,
    shown: counts[tab],
    filters: ctx.nFilters,
  });
  const top = { total: counts[tab], note: shownNote };
  const grid: Grid = tab === "albums"
    ? { ...top, tab, items: albums.slice(0, GRID_LIMIT) }
    : tab === "artists"
    ? { ...top, tab, items: artists.slice(0, GRID_LIMIT) }
    : {
      ...top,
      tab,
      items: playlistsByName(playlists).slice(
        0,
        GRID_LIMIT,
      ),
    };
  return { counts: ctx.narrowed ? counts : null, grid };
}

/* ------------------------------------------------------------ the tabs */

export interface TabsState {
  readonly tab: Tab;
  readonly counts: Counts | null;
}

export type TabsAction = {
  readonly type: "counts";
  readonly counts: Counts | null;
};

export function tabsUpdate(s: TabsState, a: TabsAction): Step<TabsState, never> {
  return sameCounts(s.counts, a.counts) ? { state: s, effects: [] } : { state: { ...s, counts: a.counts }, effects: [] };
}

const sameCounts = (a: Counts | null, b: Counts | null) => a === b || (!!a && !!b && TABS.every(([id]) => a[id] === b[id]));

/**
 * The tabs: links to `#/library/:tab`, the current tab the page, each with its count while narrowed. A tab
 * is a page of its own, so it is a link the browser follows (and opens in a new tab), not a toggle.
 */
export function tabsView(s: TabsState): View<TabsAction>[] {
  const tabs = segmentedLinks<TabsAction, Tab>("Library", TABS, s.tab, (tab) => "#/library/" + tab, s.counts);
  return [viewsOf<TabsAction>()("div", { class: "seg-scroll" }, tabs)];
}

/* ------------------------------------------------------------ the grid */

export interface GridState {
  readonly grid: Grid | null;
  readonly library: Library;
  /** The covers that failed to load: their placeholder shows. */
  readonly broken: readonly string[];
}

export type GridAction =
  | {
    readonly type: "shown";
    readonly grid: Grid | null;
    readonly library: Library;
  }
  | CardAction;

export function gridUpdate(s: GridState, a: GridAction): Step<GridState, CardEffect> {
  if (a.type === "shown") return { state: { ...s, grid: a.grid, library: a.library }, effects: [] };
  return cardUpdate(s, a, s.broken, (st, broken) => ({ ...st, broken }));
}

const gv = viewsOf<GridAction>();

/** The cards of `grid`, sorted, and "Showing 120 of N" when it has more; or its note. Nothing before the bar's first answer. */
export function gridView(
  { grid, library, broken }: GridState,
): View<GridAction>[] {
  if (!grid) return [];
  const acts = cardActs(broken);
  const cards = grid.tab === "albums"
    ? grid.items.map((a) => albumCard<GridAction>(a, acts))
    : grid.tab === "artists"
    ? grid.items.map((a) => artistCard<GridAction>(a, acts))
    : grid.items.map((pl) => playlistCard<GridAction>(pl, library, acts));
  return [
    gv(
      "div",
      { class: "section lib-region" },
      grid.note ? note<GridAction>(grid.note[0], grid.note[1], grid.note[2]) : gv("div", { key: "grid", class: "grid" }, cards),
      !grid.note && grid.total > GRID_LIMIT
        ? gv(
          "div",
          { key: "more", class: "loadmore" },
          "Showing " + GRID_LIMIT + " of " + grid.total +
            " · narrow to find more",
        )
        : null,
    ),
  ];
}

/* ------------------------------------------------------------ the page */

/** The roots' world: the page's document, its frame queue and the fault report. */
const roots = (): RootWorld => ({
  doc: document,
  frames: pageFrames,
  report: reportFault,
});

/** The head: the title and the links to the library's other pages (on a narrow phone, icons named by their text). */
function headPart(world: RootWorld): Part {
  // Recordings has no tab on a phone: it is reached from here, like Marked and Manage.
  const views = [
    topbar<never>("Library", "", [
      linkButton("#/recordings", "disc", "Recordings", { short: true }),
      linkButton("#/marked", "heart", "Marked", { short: true }),
      linkButton("#/manage", "wrench", "Manage", { short: true }),
    ]),
  ];
  return (host) =>
    mountRoot<null, never, never>(
      host,
      {
        init: { state: null, effects: [] },
        update: (state) => ({ state, effects: [] }),
        view: () => views,
      },
      world,
      () => {},
    ).stop;
}

type BarAction = { readonly type: "new" } | { readonly type: "asking"; readonly open: boolean };

/**
 * The new-playlist bar: New playlist and the Bin (a root, whether the name's field is open as its state),
 * and the slot the name is asked for in (askText.ts), in one row. What is typed survives every redraw.
 */
function newPlaylistBar(world: RootWorld): Part {
  let slot: HostElement | null = null;
  const buttons: Part = (host) =>
    mountRoot<boolean, BarAction, "new">(
      host,
      {
        init: { state: false, effects: [] },
        update: (asking, a) => (a.type === "new" ? { state: asking, effects: ["new"] } : { state: a.open, effects: [] }),
        view: (asking) => [
          iconButton<BarAction>("plus", "New playlist", "", { type: "new" }, { expanded: asking }),
          linkButton<BarAction>("#/bin", "trash", "Bin"),
        ],
      },
      world,
      (_new, act) => {
        const opener = (host as unknown as ParentNode).querySelector("button")!;
        askNewPlaylist(slot, opener, (open: boolean) => act({ type: "asking", open }));
      },
    ).stop;
  return classed("newpl-bar", (bar) => mountPage(bar, [buttons, askSlot((s) => (slot = s))], world.doc));
}

/** The library at `#/library/:tab`; the router calls what it returns when the page is left. */
export function viewLibrary(
  root: HTMLElement,
  params: { tab?: string },
  query: { focus?: unknown },
): () => void {
  const tab: Tab = TABS.find(([id]) => id === params.tab)?.[0] ?? "tracks";
  const world = roots();
  let tabs: Root<TabsAction> | null = null;
  let grid: Root<GridAction> | null = null;

  /** The Tracks tab's rows under the bar: the catalogue in the store's sort, the bulk bar over them while narrowed. */
  const tracksPane = tab === "tracks"
    ? rowPane({
      kind: LIBRARY_KIND,
      rows: { order: "sorted" },
      empty: { missing: () => NO_MUSIC_NOTE, none: NO_MATCHES_NOTE },
      setOf: (data) => (data as LibraryMatch).tracks,
      mount: aboveMount(bulkAbove),
    }, () => view)
    : null;

  function placeholder(): string {
    if (tab === "playlists") return "Filter playlists";
    const library = libraryNow();
    const n = tab === "tracks" ? library.tracks.length : tab === "albums" ? groupAlbums(library.tracks).length : groupArtists(library.tracks).length;
    return "Filter " + plural(n, tab.slice(0, -1));
  }

  /** An answer of the bar: worked out once, for the tabs and the grid, or handed to the Tracks tab's pane. */
  function render(state: BarState, ctx: AnswerCtx): void {
    const library = libraryNow();
    const shown = libraryShown(state, ctx, library, tab);
    tabs?.dispatch({ type: "counts", counts: shown.counts });
    if (tracksPane) tracksPane.answer(state, ctx);
    else grid?.dispatch({ type: "shown", grid: shown.grid, library });
  }

  // The bar owns the stale guard and the failure policy; it also asks again on a filter or sort change
  // (drawing the bar anew: badge, chips, sort label). The library follows the global sort on its Tracks tab.
  const view = narrowedView({
    key: LIBRARY_KEY,
    placeholder,
    sort: tab === "tracks",
    hint: () => (tab !== "tracks" && filterCount(LIBRARY_KEY) ? "Showing " + tab + " with at least one matching track" : null),
    fetch: matchLibrary,
    render,
  });

  const tabsPart: Part = (host) => {
    const r = mountRoot<TabsState, TabsAction, never>(
      host,
      {
        init: { state: { tab, counts: null }, effects: [] },
        update: tabsUpdate,
        view: tabsView,
      },
      world,
      () => {},
    );
    tabs = r;
    return r.stop;
  };
  const gridPart: Part = (host) => {
    const r = mountRoot<GridState, GridAction, CardEffect>(
      host,
      {
        init: {
          state: { grid: null, library: libraryNow(), broken: [] },
          effects: [],
        },
        update: gridUpdate,
        view: gridView,
      },
      world,
      (effect) => {
        playCard(effect.of);
      },
    );
    grid = r;
    return r.stop;
  };
  const region: Part = tracksPane
    ? classed("section lib-region", domPart(tracksPane.el, tracksPane.dispose))
    : gridPart;

  const stop = mountPage(root as unknown as HostElement, [
    headPart(world),
    domPart(view.el, view.dispose),
    tabsPart,
    ...(tab === "playlists" ? [newPlaylistBar(world)] : []),
    region,
  ], world.doc);

  view.refresh({ bar: true });
  if (query.focus) view.focus();

  // The Tracks tab's pane hears the catalogue, the player, the marks and the notation itself (rowPane.ts). A
  // grid is told each answer: a new catalogue asks the bar again, and so does a playlists event. No player.
  onView("playlists", () => view.refresh({ keep: true }));
  if (!tracksPane) onView("tracks", catalogueRefresh(view));
  return stop;
}

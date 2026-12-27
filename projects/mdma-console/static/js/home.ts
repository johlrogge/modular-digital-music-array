// Home, on utsikt (ADR-073, #262 S5.1): a page of three parts. The head (the greeting and the node), the
// plugins' "On this node" group (navUi.js's DOM, in a host of its own until S5.7), and the home root: the
// search link, the quick tiles, the playlists and the recently added albums. The root follows the
// catalogue and the playlists, never the player: a card's play button is always one (D7), so a track
// change draws nothing, and the rows keep their scroll and the focus. A card's play gives a reference;
// the effect reads its tracks from the library when it runs, not from the draw.
import { type Step } from "./ui/app.js";
import { type HostElement } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { pageFrames } from "./pageFrames.js";
import { mountPage, mountRoot, type RootWorld } from "./pageRoots.js";
import { actions, appInfo, on, reportFault, setOf } from "./core.js";
import { greeting, untilNextHour } from "./format.js";
import { cardTracks, recentAlbums } from "./logic.js";
import { mountHomeNav } from "./navUi.js";
import {
  albumCard,
  albumTile,
  type CardActs,
  type CardRef,
  glyph,
  type Library,
  libraryNow,
  playlistCard,
  playlistTile,
  sectionHead,
  topbar,
} from "./listViews.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** How many albums "Recently added" shows, and how many of each kind the quick tiles. */
const RECENT = 10;
const QUICK = 4;

export interface State {
  readonly library: Library;
  /** The covers that failed to load: their placeholder shows. */
  readonly broken: readonly string[];
}

export type Action =
  | { readonly type: "library"; readonly library: Library }
  | { readonly type: "play"; readonly of: CardRef }
  | { readonly type: "coverFailed"; readonly src: string };

export type Effect = { readonly type: "play"; readonly of: CardRef };

export const init = (library: Library): Step<State, Effect> => ({ state: { library, broken: [] }, effects: [] });

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "library":
      return { state: { ...state, library: action.library }, effects: [] };
    case "play":
      return { state, effects: [{ type: "play", of: action.of }] };
    case "coverFailed":
      return state.broken.includes(action.src) ? { state, effects: [] } : { state: { ...state, broken: [...state.broken, action.src] }, effects: [] };
  }
}

const v = viewsOf<Action>();

/** A section of cards in a row that scrolls sideways, with "Show all" to `href`; `key` keeps its row, and the row's scroll. */
const row = (key: string, title: string, href: string, cards: View<Action>[]): View<Action> =>
  v("div", { key, class: "section" }, sectionHead<Action>(title, cards.length, { link: { href, text: "Show all" } }), v("div", { class: "row-scroll" }, cards));

export function view({ library, broken }: State): View<Action>[] {
  const search = v("a", { key: "search", class: "home-search", href: "#/library/tracks?focus" }, glyph<Action>("search", "i sm"), "Search tracks, albums, artists");
  if (!library.tracks.length) {
    return [
      search,
      v(
        "div",
        { key: "empty", class: "hero-empty" },
        v("h2", {}, "Nothing here yet"),
        v("p", { class: "empty" }, "Your library is empty or still loading. Add music from Settings."),
      ),
    ];
  }
  const acts: CardActs<Action> = { play: (of) => ({ type: "play", of }), coverFailed: (src) => ({ type: "coverFailed", src }), broken };
  // The albums are counted here, not in library_projection: a separate issue (the design's D7).
  const albums = recentAlbums([...library.tracks]);
  const { playlists } = library;
  return [
    search,
    v(
      "div",
      { key: "quick", class: "quick hello" },
      ...playlists.slice(0, QUICK).map((pl) => playlistTile(pl, library, acts)),
      ...albums.slice(0, QUICK).map((a) => albumTile(a, acts)),
    ),
    playlists.length ? row("playlists", "Your playlists", "#/library/playlists", playlists.map((pl) => playlistCard(pl, library, acts))) : null,
    row("recent", "Recently added", "#/library/tracks", albums.slice(0, RECENT).map((a) => albumCard(a, acts))),
  ].filter((x): x is View<Action> => x !== null);
}

/** What Home needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** The time now: the greeting is its hour's. */
  readonly now: () => Date;
  /** Calls `then` once `ms` have passed, unless the function it returns is called first (setTimeout). */
  readonly later: (ms: number, then: () => void) => () => void;
  /** The node's name, under the greeting. */
  readonly node: string;
  /** The library as it is now (core.js's store). */
  readonly library: () => Library;
  /** Hears "tracks" or "playlists" (core.js `on`) until the function it returns is called. */
  readonly listen: (event: "tracks" | "playlists", heard: () => void) => () => void;
  /** Plays `tracks` now (core.js actions.playNow), named `subject` in the toast. */
  readonly playNow: (tracks: readonly ApiTrack[], subject: string) => void;
  /** The plugins' "On this node" group (navUi.js mountHomeNav): its element, and how to let it go. */
  readonly nav: () => { readonly el: HostElement; readonly unmount: () => void };
}

/** What the head hears: the hour now, at its turn. Its state is the hour the greeting is drawn for. */
type HeadAction = { readonly type: "hour"; readonly hour: number };

/**
 * The head: the greeting and the node. The greeting follows the clock: at each hour's turn the hour is read
 * again, so a page left open past noon says "Good afternoon" (a draw only when the words change).
 */
function headPart(world: World) {
  return (host: HostElement) => {
    const view = (hour: number) => [topbar<never>(greeting(hour), world.node)];
    const update = (hour: number, a: HeadAction): Step<number, never> => ({ state: greeting(a.hour) === greeting(hour) ? hour : a.hour, effects: [] });
    const root = mountRoot<number, HeadAction, never>(host, { init: { state: world.now().getHours(), effects: [] }, update, view }, world, () => {});
    let cancel = () => {};
    const atTheHour = () => {
      cancel = world.later(untilNextHour(world.now()), () => {
        root.dispatch({ type: "hour", hour: world.now().getHours() });
        atTheHour();
      });
    };
    atTheHour();
    root.onStop(() => cancel());
    return root.stop;
  };
}

/** The plugins' group: navUi.js's DOM in its own host, which no root draws. */
function navPart(world: World) {
  return (host: HostElement) => {
    const nav = world.nav();
    host.insertBefore(nav.el, null);
    return nav.unmount;
  };
}

/** The home root: it follows the catalogue and the playlists; a play reads the tracks when it runs. */
function homePart(world: World) {
  return (host: HostElement) => {
    const root = mountRoot(host, { init: init(world.library()), update, view }, world, (effect) => {
      switch (effect.type) {
        case "play":
          world.playNow(cardTracks(effect.of, world.library()), effect.of.name);
          break;
      }
    });
    const heard = () => root.dispatch({ type: "library", library: world.library() });
    root.onStop(world.listen("tracks", heard));
    root.onStop(world.listen("playlists", heard));
    return root.stop;
  };
}

/** Home on `view`, until the returned function is called. */
export function homePage(view: HostElement, world: World): () => void {
  return mountPage(view, [headPart(world), navPart(world), homePart(world)], world.doc);
}

/** Home at #/home, and for an address no route has; the router calls what it returns when the page is left. */
export function viewHome(root: HTMLElement): () => void {
  return homePage(root, {
    doc: document,
    frames: pageFrames,
    report: reportFault,
    now: () => new Date(),
    later: (ms, then) => {
      const timer = setTimeout(then, ms);
      return () => clearTimeout(timer);
    },
    node: appInfo().node || "",
    library: libraryNow,
    listen: on,
    playNow: (tracks, subject) => void actions.playNow(setOf(tracks), subject),
    nav: mountHomeNav,
  });
}

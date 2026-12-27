// The desktop rail's Playlists list and its "New playlist" button (ADR-073, #262 S5.2). The list is a root on
// the template's `#rail-playlists`: a tile per playlist, by name, each one cover (listViews.ts playlistTile,
// never a mosaic), drawn again for a "playlists" or "tracks" event (the covers need the catalogue). The
// address marks the playlist it shows (its page or its workbench). The rail is the shell's: the root runs
// for the page's life.
import type { Step } from "./ui/app.js";
import type { HostElement } from "./ui/reconcile.js";
import type { View } from "./ui/view.js";
import { pageFrames } from "./pageFrames.js";
import { mountRoot, type RootWorld } from "./pageRoots.js";
import { $, on, reportFault } from "./core.js";
import { parseHash } from "./routeMatch.js";
import { collate } from "./logic.js";
import { type CoverActs, type Library, libraryNow, playlistTile } from "./listViews.js";
import { askNewPlaylist } from "./playlist.js";

export interface State {
  readonly library: Library;
  /** The playlist the address shows, or null. */
  readonly current: string | null;
  /** The covers that failed to load: their placeholder shows. */
  readonly broken: readonly string[];
}

export type Action =
  | { readonly type: "library"; readonly library: Library }
  | { readonly type: "at"; readonly current: string | null }
  | { readonly type: "cover-failed"; readonly src: string };

export function update(s: State, a: Action): Step<State, never> {
  switch (a.type) {
    case "library":
      return { state: { ...s, library: a.library }, effects: [] };
    case "at":
      return a.current === s.current ? { state: s, effects: [] } : { state: { ...s, current: a.current }, effects: [] };
    case "cover-failed":
      return s.broken.includes(a.src) ? { state: s, effects: [] } : { state: { ...s, broken: [...s.broken, a.src] }, effects: [] };
  }
}

/** The tiles, by name, the one the address shows marked. */
export function view({ library, current, broken }: State): View<Action>[] {
  const acts: CoverActs<Action> = {
    coverFailed: (src) => ({ type: "cover-failed", src }),
    broken,
  };
  return library.playlists.slice().sort((a, b) => collate(a.name, b.name)).map((
    pl,
  ) =>
    playlistTile(pl, library, acts, {
      mosaic: false,
      current: pl.name === current,
    })
  );
}

/** The name of the playlist `hash` shows (its page or its workbench), or null. */
export function playlistAt(hash: string): string | null {
  const { parts } = parseHash(hash);
  return parts[0] === "playlist" ? parts[1] ?? null : null;
}

/** What the rail's list needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** The library as it is now (core.js's store). */
  readonly library: () => Library;
  /** The address now (location.hash). */
  readonly hash: () => string;
  /** Hears "tracks" or "playlists" (core.js `on`). */
  readonly listen: (
    event: "tracks" | "playlists",
    heard: () => void,
  ) => () => void;
  /** Hears the address change (window's hashchange). */
  readonly moved: (heard: () => void) => () => void;
}

/** The rail's list on `host`, until the returned function is called. */
export function railPlaylists(host: HostElement, world: World): () => void {
  const root = mountRoot(
    host,
    {
      init: {
        state: {
          library: world.library(),
          current: playlistAt(world.hash()),
          broken: [],
        },
        effects: [],
      },
      update,
      view,
    },
    world,
    () => {},
  );
  const heard = () => root.dispatch({ type: "library", library: world.library() });
  root.onStop(world.listen("playlists", heard));
  root.onStop(world.listen("tracks", heard));
  root.onStop(
    world.moved(() => root.dispatch({ type: "at", current: playlistAt(world.hash()) })),
  );
  return root.stop;
}

/** Wire New playlist, and run the list. app.js calls it. */
export function init(): void {
  const opener = $("#rail-new");
  if (opener) {
    opener.addEventListener(
      "click",
      () => askNewPlaylist($("#rail-new-ask"), opener),
    );
  }
  const list = $("#rail-playlists");
  if (!list) return;
  railPlaylists(list, {
    doc: document,
    frames: pageFrames,
    report: reportFault,
    library: libraryNow,
    hash: () => location.hash,
    listen: on,
    moved: (heard) => {
      addEventListener("hashchange", heard);
      return () => removeEventListener("hashchange", heard);
    },
  });
}

// Album, artist and playlist pages. A collection page is a stack of parts (ADR-073): its head, a root
// (collectionHead.ts: the back link, and the header with the art, title, buttons), then the track pane
// (rowPane.ts narrowedRows: the narrowing bar and the rows, a root of the track list model). The pane hands
// the head what it shows as an action, with each answer of the bar and each change of its items.
// collectionPage() composes them; the album and artist pages are configurations of it, and so is the
// playlist page (playlist.js). Browsing never changes playback; only Play now does. NO_MUSIC and missing()
// are the notes shared by every page that needs the catalogue (playlist.js too).
import { store, catalogue, plural, setOf, reportFault } from "./core.js";
import { route } from "./router.js";
import { fmtTotal } from "./format.js";
import { albumOrder, groupAlbums, coverOf } from "./logic.js";
import { backLink, pageHead } from "./lists.js";
import { narrowedRows } from "./rowPane.js";
import { aboveMount, artistAbove } from "./rowsAbove.js";
import { pageKind } from "./trackListView.js";
import { NO_MUSIC_NOTE } from "./libraryTracks.js";
import { SETTINGS_LINK } from "./links.js";
import { pageFrames } from "./pageFrames.js";
import { domPart, mountPage } from "./pageRoots.js";
import { albumByline, headPart } from "./collectionHead.js";

export const LIBRARY_LINK = { href: "#/library", text: "Back to Library" };

export { SETTINGS_LINK, backLink, pageHead }; // defined in links.js and lists.js; the pages keep importing them from here

/**
 * A collection page drawn into `root`: its head (collectionHead.ts HeadSpec `o.head`), then `o.slot` when
 * the page has one (a DOM element for core.js askText, which can't sit inside a root until #262 S5.8), then
 * the pane (narrowedRows options `o.pane`). `o.side` is the page's side when the head starts (a playlist's;
 * null for an album or an artist). Returns the router's cleanup (`stop`), the head's root (`head()`, which
 * the page gives its side as it changes), and the pane's `reread` (the page has new rows).
 */
/** What the pane told, as the head takes it: with whether the catalogue is loaded, read here, with the answer. */
const shownOf = ({ all, rows, narrowed }) => ({ all, rows, narrowed, catalogue: store.order.length > 0 });

export function collectionPage(root, o) {
  /** @type {import("./pageRoots.ts").Root<import("./collectionHead.ts").HeadAction> | null} */
  let head = null;
  const pane = narrowedRows({
    ...o.pane,
    // What the pane shows, handed to the head as an action: never a closure the head reads.
    onChange: (told) => head?.dispatch({ type: "shown", ...shownOf(told) }),
  });
  const world = { doc: document, frames: pageFrames, report: reportFault };
  return {
    head: () => head,
    reread: pane.reread,
    stop: mountPage(root, [
      headPart(o.head, world, () => ({ shown: pane.told() && shownOf(pane.told()), side: o.side ?? null }), (r) => (head = r)),
      ...(o.slot ? [domPart(o.slot)] : []),
      domPart(pane.el, () => pane.dispose()),
    ], world.doc),
  };
}

/** The library's "No music yet" (libraryTracks.ts), with the way back to it. */
export const NO_MUSIC = [NO_MUSIC_NOTE[0], NO_MUSIC_NOTE[1] + " ", LIBRARY_LINK];

/** The note for a page whose name the library does not have (or whose catalogue is not loaded yet). */
export const missing = (noun, name) => () =>
  store.order.length ? [noun + " not found", "There is no " + noun.toLowerCase() + " called “" + name + "” in your library. ", LIBRARY_LINK] : NO_MUSIC;

/** @type {readonly [string, string]} */
export const NONE = ["Nothing here matches", "Clear the text or the filters to see everything again."];

/* ============================================================ album */

/** An album's list: in its own order (disc, then track), with the track numbers. */
const ALBUM_KIND = pageKind("album", "artist", "track", { kind: "own", reorder: false });

const albumTracks = (name) => catalogue().filter((t) => t.album === name).sort(albumOrder);

function viewAlbum(root, params) {
  const name = params.name;
  return collectionPage(root, {
    head: {
      back: { href: "#/library/albums", text: "Library" },
      label: "Album",
      binnable: true,
      name,
      covers: (all) => [coverOf(all)],
      byline: albumByline,
      stats: (all) => plural(all.length, "song") + " · " + fmtTotal(all),
      queueSet: setOf,
    },
    pane: {
      key: "album",
      kind: ALBUM_KIND,
      instance: name,
      placeholder: "Filter this album",
      rows: { order: "own", tracks: () => albumTracks(name) },
      empty: { missing: missing("Album", name), none: NONE },
    },
  }).stop;
}

/* ============================================================ artist */

/** An artist's list: in the store's sort, the album under each title. */
const ARTIST_KIND = pageKind("artist", "album", "none", { kind: "sorted" });

function viewArtist(root, params) {
  const name = params.name;
  return collectionPage(root, {
    head: {
      back: { href: "#/library/artists", text: "Library" },
      label: "Artist",
      binnable: true,
      name,
      round: true,
      covers: () => [],
      queueSet: setOf,
      stats: (all) => plural(groupAlbums(all).length, "album") + " · " + plural(all.length, "song"),
    },
    pane: {
      key: "artist",
      kind: ARTIST_KIND,
      instance: name,
      placeholder: "Filter this artist",
      rows: { order: "sorted", keep: (t) => t.artist === name },
      // The albums of the rows shown, as cards, and the "Tracks N" heading, drawn in the rows' root.
      mount: aboveMount(artistAbove),
      empty: { missing: missing("Artist", name), none: NONE },
    },
  }).stop;
}

// The playlist page is playlist.js: a collectionPage too, with its own route.

/** Register the album and artist views. app.js calls it. */
export function init() {
  route("album/:name", viewAlbum, { nav: "library" });
  route("artist/:name", viewArtist, { nav: "library" });
}

// Album, artist and playlist pages. A collection page is three parts: a back link, a header
// (collectionHeader: art, title, buttons) and a track pane (rowPane.ts narrowedRows: the narrowing
// bar and the rows, a root of the track list model). collectionPage() composes them; the album and
// artist pages are configurations of it, and so is the playlist page (playlist.js). Browsing never
// changes playback; only Play now does. The buttons come from lists.js queueButtons. NO_MUSIC and
// missing() are the notes shared by every page that needs the catalogue (playlist.js too).
import { h, route, store, catalogue, artistHref, plural, setOf } from "./core.js";
import { exclusive } from "./flow.js";
import { fmtTotal } from "./format.js";
import { art } from "./art.js";
import { albumOrder, groupAlbums, coverOf } from "./logic.js";
import { queueButtons, btn, sectionHead, albumCard, backLink, pageHead, moveSetToBin } from "./lists.js";
import { narrowedRows } from "./rowPane.js";
import { pageKind } from "./trackListView.js";
import { NO_MUSIC_NOTE } from "./libraryTracks.js";
import { SETTINGS_LINK } from "./links.js";

export const LIBRARY_LINK = { href: "#/library", text: "Back to Library" };

/**
 * Header of a collection page.
 * cfg: { label (kicker), name, art: { round, cover(all) -> cover url|null, covers(all) -> [cover url] (a mosaic when enough) }, byline(all) -> node|text|null,
 * stats(all) -> text, queueSet(rows, narrowed) -> set, actions() -> fresh buttons that end the button row, binnable (adds "Move N songs to bin" for the displayed rows) }. `all`: every track of the collection (for
 * the facts). `rows`: the tracks displayed, in displayed order. `narrowed`: rows are a subset.
 * The buttons act on `queueSet(rows, narrowed)`, by default exactly the displayed rows.
 */
export function collectionHeader(cfg, all, rows, narrowed) {
  const subject = narrowed ? plural(rows.length, "song") + " from " + cfg.name : cfg.name;
  const set = (cfg.queueSet || setOf)(rows, narrowed);
  const btns = rows.length ? queueButtons(set, subject, { suffix: narrowed ? " · " + rows.length : "" }) : h("div", { class: "btn-row" });
  for (const a of cfg.actions ? cfg.actions() : []) btns.appendChild(a);
  // A set of tracks can go to the bin (one Undo restores it); a playlist's lines are not the tracks' to bin.
  if (cfg.binnable && rows.length) {
    // The moves go one track at a time: a second click would start them again.
    const moving = exclusive((on) => (move.disabled = on));
    const move = btn("bin", "Move " + plural(rows.length, "song") + " to bin", { onclick: () => moving.run(() => moveSetToBin(rows)) });
    btns.appendChild(move);
  }
  const byline = cfg.byline ? cfg.byline(all) : null;
  return h("div", { class: "coll" }, [
    art(cfg.name, { round: cfg.art && cfg.art.round, cover: cfg.art && cfg.art.cover ? cfg.art.cover(all) : null, covers: cfg.art && cfg.art.covers ? cfg.art.covers(all) : null }),
    h("div", { style: "min-width:0" }, [
      h("span", { class: "kicker", text: cfg.label }),
      h("h1", { text: cfg.name }),
      h("div", { class: "sub" }, [byline, byline ? " · " : null, cfg.stats(all)]),
      btns,
    ]),
  ]);
}

export { SETTINGS_LINK, backLink, pageHead }; // defined in links.js and lists.js; the pages keep importing them from here

/**
 * A collection page drawn into `root`: back link, header, pane. Returns the router's cleanup.
 * o.back: { href, text }. o.header: collectionHeader's cfg. o.headerWhenEmpty(): true to draw the
 * header for a collection with no tracks (its actions are still needed). o.pane: narrowedRows
 * options (the page adds onChange, which redraws the header from the pane's displayed rows).
 */
export function collectionPage(root, o) {
  root.appendChild(h("div", { class: "coll-bar" }, [backLink(o.back.href, o.back.text)]));
  const head = h("div");
  root.appendChild(head);
  const pane = narrowedRows({
    ...o.pane,
    onChange: ({ all, rows, narrowed }) => {
      head.innerHTML = "";
      if (all.length || (o.headerWhenEmpty && o.headerWhenEmpty())) head.appendChild(collectionHeader(o.header, all, rows, narrowed));
    },
  });
  root.appendChild(pane.el);
  return () => pane.dispose();
}

/** The library's "No music yet" (libraryTracks.ts), with the way back to it. */
export const NO_MUSIC = [NO_MUSIC_NOTE[0], NO_MUSIC_NOTE[1] + " ", LIBRARY_LINK];

/** The note for a page whose name the library does not have (or whose catalogue is not loaded yet). */
export const missing = (noun, name) => () =>
  store.order.length ? [noun + " not found", "There is no " + noun.toLowerCase() + " called “" + name + "” in your library. ", LIBRARY_LINK] : NO_MUSIC;

export const NONE = ["Nothing here matches", "Clear the text or the filters to see everything again."];

/* ============================================================ album */

/** An album's list: in its own order (disc, then track), with the track numbers. */
const ALBUM_KIND = pageKind("album", "artist", "track", { kind: "own", reorder: false });

const albumTracks = (name) => catalogue().filter((t) => t.album === name).sort(albumOrder);

function albumByline(all) {
  const artists = [...new Set(all.map((t) => t.artist).filter(Boolean))];
  if (artists.length > 1) return "Various artists";
  return artists.length ? h("a", { href: artistHref(artists[0]), text: artists[0] }) : null;
}

function viewAlbum(root, params) {
  const name = params.name;
  return collectionPage(root, {
    back: { href: "#/library/albums", text: "Library" },
    header: {
      label: "Album",
      binnable: true,
      name,
      art: { round: false, cover: coverOf },
      byline: albumByline,
      stats: (all) => plural(all.length, "song") + " · " + fmtTotal(all),
    },
    pane: {
      key: "album",
      kind: ALBUM_KIND,
      instance: name,
      placeholder: "Filter this album",
      rows: { order: "own", tracks: () => albumTracks(name) },
      empty: { missing: missing("Album", name), none: NONE },
    },
  });
}

/* ============================================================ artist */

/** An artist's list: in the store's sort, the album under each title. */
const ARTIST_KIND = pageKind("artist", "album", "none", { kind: "sorted" });

/** The artist's albums as cards, then the "Tracks N" heading. An album shows when any of its tracks is among `rows`. */
function artistAbove(rows) {
  const albums = groupAlbums(rows);
  const box = h("div", { class: "section", style: "margin-top:var(--s-3)" });
  if (albums.length) {
    const grid = h("div", { class: "grid" });
    for (const a of albums) grid.appendChild(albumCard(a));
    box.appendChild(sectionHead("Albums", { count: albums.length }));
    box.appendChild(grid);
  }
  box.appendChild(sectionHead("Tracks", { count: rows.length, style: "margin-top:var(--s-4)" }));
  return box;
}

function viewArtist(root, params) {
  const name = params.name;
  return collectionPage(root, {
    back: { href: "#/library/artists", text: "Library" },
    header: {
      label: "Artist",
      binnable: true,
      name,
      art: { round: true },
      stats: (all) => plural(groupAlbums(all).length, "album") + " · " + plural(all.length, "song"),
    },
    pane: {
      key: "artist",
      kind: ARTIST_KIND,
      instance: name,
      placeholder: "Filter this artist",
      rows: { order: "sorted", keep: (t) => t.artist === name },
      above: artistAbove,
      empty: { missing: missing("Artist", name), none: NONE },
    },
  });
}

// The playlist page is playlist.js: a collectionPage too, with its own route.

/** Register the album and artist views. app.js calls it. */
export function init() {
  route("album/:name", viewAlbum, { nav: "library" });
  route("artist/:name", viewArtist, { nav: "library" });
}

// Album, artist and playlist pages. A collection page is three parts: a back link, a header
// (collectionHeader: art, title, buttons) and a track pane (lists.js narrowedTracks: the narrowing
// bar and the rows). collectionPage() composes them; the album and artist pages are
// configurations of it, and so is the playlist page (playlist.js). Browsing never changes playback;
// only Play now does. The buttons come from lists.js queueButtons. NO_MUSIC and
// missing() are the notes shared by every page that needs the catalogue (playlist.js too).
import { h, icon, route, store, catalogue, enc, plural, setOf } from "./core.js";
import { fmtTotal } from "./format.js";
import { art } from "./art.js";
import { albumOrder, groupAlbums, coverOf } from "./logic.js";
import { queueButtons, albumCard, topbar, moveSetToBin } from "./lists.js";
import { narrowedTracks } from "./trackList.js";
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
    const move = h("button", { class: "btn" }, [icon("bin", "sm"), "Move " + plural(rows.length, "song") + " to bin"]);
    move.onclick = async () => {
      move.disabled = true; // the moves go one track at a time: a second click would start them again
      try {
        await moveSetToBin(rows);
      } finally {
        move.disabled = false;
      }
    };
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

/** The link back to the page this one belongs to. */
export const backLink = (href, text) => h("a", { class: "back", href }, [icon("left", "sm"), text]);

export { SETTINGS_LINK }; // defined in links.js with the other back links; the pages keep importing it from here

/** A sub page's head: a back link to `back` ({ href, text }), then the title. Returns the topbar. */
export function pageHead(root, back, title) {
  const top = topbar(title);
  root.append(h("div", { class: "coll-bar" }, [backLink(back.href, back.text)]), top);
  return top;
}

/**
 * A collection page drawn into `root`: back link, header, pane. Returns the router's cleanup.
 * o.back: { href, text }. o.header: collectionHeader's cfg. o.headerWhenEmpty(): true to draw the
 * header for a collection with no tracks (its actions are still needed). o.pane: narrowedTracks'
 * options (the page adds onChange, which redraws the header from the pane's displayed rows).
 */
export function collectionPage(root, o) {
  root.appendChild(h("div", { class: "coll-bar" }, [backLink(o.back.href, o.back.text)]));
  const head = h("div");
  root.appendChild(head);
  const pane = narrowedTracks({
    ...o.pane,
    onChange: ({ all, rows, narrowed }) => {
      head.innerHTML = "";
      if (all.length || (o.headerWhenEmpty && o.headerWhenEmpty())) head.appendChild(collectionHeader(o.header, all, rows, narrowed));
    },
  });
  root.appendChild(pane.el);
  return () => pane.dispose();
}

export const NO_MUSIC = ["No music yet", "Your library is empty or still loading. ", LIBRARY_LINK];

/** The note for a page whose name the library does not have (or whose catalogue is not loaded yet). */
export const missing = (noun, name) => () =>
  store.order.length ? [noun + " not found", "There is no " + noun.toLowerCase() + " called “" + name + "” in your library. ", LIBRARY_LINK] : NO_MUSIC;

export const NONE = ["Nothing here matches", "Clear the text or the filters to see everything again."];

/* ============================================================ album */

const albumTracks = (name) => catalogue().filter((t) => t.album === name).sort(albumOrder);

function albumByline(all) {
  const artists = [...new Set(all.map((t) => t.artist).filter(Boolean))];
  if (artists.length > 1) return "Various artists";
  return artists.length ? h("a", { href: "#/artist/" + enc(artists[0]), text: artists[0] }) : null;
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
      listId: "album",
      instance: name,
      placeholder: "Filter this album",
      tracks: () => albumTracks(name),
      order: "natural",
      row: { number: (t) => t.track_number || "", sub: "artist" },
      empty: { missing: missing("Album", name), none: NONE },
    },
  });
}

/* ============================================================ artist */

/** The artist's albums as cards, then the "Tracks N" heading. An album shows when any of its tracks is among `rows`. */
function artistAbove(rows) {
  const albums = groupAlbums(rows);
  const box = h("div", { class: "section", style: "margin-top:var(--s-3)" });
  if (albums.length) {
    const grid = h("div", { class: "grid" });
    for (const a of albums) grid.appendChild(albumCard(a));
    box.appendChild(h("div", { class: "section-head" }, [h("h2", {}, ["Albums ", h("span", { class: "kicker", text: String(albums.length) })])]));
    box.appendChild(grid);
  }
  box.appendChild(h("div", { class: "section-head", style: "margin-top:var(--s-4)" }, [h("h2", {}, ["Tracks ", h("span", { class: "kicker", text: String(rows.length) })])]));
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
      listId: "artist",
      instance: name,
      placeholder: "Filter this artist",
      tracks: () => catalogue().filter((t) => t.artist === name),
      order: "global",
      row: { sub: "album" },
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

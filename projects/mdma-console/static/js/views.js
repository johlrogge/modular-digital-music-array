// The Library and Marked views, and the routes of Home (home.ts). Library has the tabs Tracks / Albums /
// Artists / Playlists; only Tracks is fully built here, the other tabs show a plain card grid that the
// browsing phase replaces. lists.js and narrow.js supply the cards and the narrowing bar; the Tracks tab's
// rows are a pane of rowPane.ts under this page's bar (libraryTracks.ts, #274 S3.3), and so is Marked's list.
import { h, route, routeFallback, store, catalogue, onView, enc, plural } from "./core.js";
import { groupAlbums, groupArtists, collate, visiblePlaylists, LIKED, markLabel } from "./logic.js";
import { topbar, bulkBar, emptyNote, btn, linkBtn, albumCard, artistCard, playlistCard } from "./lists.js";
import { catalogueRefresh, narrowedRows, rowPane } from "./rowPane.js";
import { narrowedView, matchLibrary, filterCount, LIBRARY_KEY } from "./narrow.js";
import { narrowOf, pageKind } from "./trackListView.js";
import { LIBRARY_KIND, libraryNote, NO_MATCHES_NOTE, NO_MUSIC_NOTE } from "./libraryTracks.js";
import { backLink, NONE } from "./collections.js";
import { askNewPlaylist } from "./playlist.js";
import { viewHome } from "./home.js";

const GRID_LIMIT = 120;

/* ============================================================ library */

const TABS = [
  ["tracks", "Tracks"],
  ["albums", "Albums"],
  ["artists", "Artists"],
  ["playlists", "Playlists"],
];
const KEY = LIBRARY_KEY;

function viewLibrary(root, params, query) {
  const tab = TABS.some((t) => t[0] === params.tab) ? params.tab : "tracks";
  // Recordings has no tab on a phone: it is reached from here, like Marked and Manage. On a
  // narrow phone the links are icons with their name as the label (.tl hides the text).
  const link = (href, ico, text) => linkBtn(href, ico, h("span", { class: "tl", text }), "ghost", { "aria-label": text });
  const links = h("div", { style: "display:flex;gap:4px" }, [
    link("#/recordings", "disc", "Recordings"),
    link("#/marked", "heart", "Marked"),
    link("#/manage", "wrench", "Manage"),
  ]);
  root.appendChild(topbar("Library", "", links));
  const segWrap = h("div", { class: "seg-scroll" });
  const region = h("div");

  /**
   * The Tracks tab's rows (rowPane.ts, libraryTracks.ts), under this page's bar: the catalogue in the
   * store's sort, and the bulk bar over the rows shown while narrowed. Null on the other tabs.
   */
  const tracksPane = tab === "tracks"
    ? rowPane({
      kind: LIBRARY_KIND,
      rows: { order: "sorted" },
      empty: { missing: () => NO_MUSIC_NOTE, none: NO_MATCHES_NOTE },
      setOf: (data) => data.tracks,
      above: (rows, narrowed) => (narrowed ? bulkBar(rows) : null),
    }, () => view)
    : null;
  if (tracksPane) region.appendChild(h("div", { class: "section", style: "margin-top:var(--s-4)" }, [tracksPane.el]));

  function placeholder() {
    const n = { tracks: store.order.length, albums: groupAlbums(catalogue()).length, artists: groupArtists(catalogue()).length };
    if (tab === "playlists") return "Filter playlists";
    return "Filter " + plural(n[tab], tab.slice(0, -1));
  }

  /** Draw tabs and list for the server's answer. `keep`: a re-render for the same query, so keep the scroll. */
  function draw(state, ctx) {
    const { keep, narrowed, nFilters } = ctx;
    const failed = state.kind === "failed";
    const data = state.kind === "matched" ? state.data : null;
    const set = data && data.tracks;
    const names = data && data.playlists;
    const filterOnly = data && data.filterTracks;

    // The server's set already covers text, tempo, key and added.
    const tracks = failed ? [] : catalogue().filter((t) => !set || set.has(t.hash));
    const matched = new Set(tracks.map((t) => t.hash));
    const playlists = visiblePlaylists(store.playlists, { narrowed, matched, names, filterOnly });
    const albums = tab === "albums" || narrowed ? groupAlbums(tracks) : [];
    const artists = tab === "artists" || narrowed ? groupArtists(tracks) : [];
    const counts = { tracks: tracks.length, albums: albums.length, artists: artists.length, playlists: playlists.length };

    const seg = h("div", { class: "seg", role: "tablist", "aria-label": "Library" });
    for (const [id, label] of TABS) {
      seg.appendChild(
        h("button", { role: "tab", "aria-pressed": String(id === tab), "aria-selected": String(id === tab), onclick: () => (location.hash = "#/library/" + id) }, [
          label,
          narrowed ? h("span", { class: "n", text: String(counts[id]) }) : null,
        ]),
      );
    }
    segWrap.innerHTML = "";
    segWrap.appendChild(seg);

    if (tracksPane) return tracksPane.answer(state, ctx);
    const narrow = narrowOf(state, ctx, (data) => data.tracks);
    const empty = libraryNote({ failed: narrow.kind === "failed" ? narrow.reason : null, catalogue: store.order.length > 0, shown: counts[tab], filters: nFilters });
    // The grid is drawn anew; a redraw for the same query (`keep`) puts the scroll back after it.
    const scrollY = window.scrollY;
    const box = h("div", { class: "section", style: "margin-top:var(--s-4)" });
    region.replaceChildren(box);
    if (empty) {
      box.appendChild(emptyNote(...empty));
    } else {
      const grid = h("div", { class: "grid" });
      const items = tab === "albums" ? albums : tab === "artists" ? artists : playlists.slice().sort((a, b) => collate(a.name, b.name));
      for (const it of items.slice(0, GRID_LIMIT)) grid.appendChild(tab === "albums" ? albumCard(it) : tab === "artists" ? artistCard(it) : playlistCard(it));
      box.appendChild(grid);
      if (items.length > GRID_LIMIT) box.appendChild(h("div", { class: "loadmore", text: "Showing " + GRID_LIMIT + " of " + items.length + " · narrow to find more" }));
    }
    if (keep) window.scrollTo(0, scrollY);
  }

  // The controller owns the bar, the stale guard and the failure policy; it also refreshes on
  // filter or sort changes (rebuilding the bar: badge, chips, sort label). The Library follows
  // the global sort on its Tracks tab.
  const view = narrowedView({
    key: KEY,
    placeholder,
    sort: tab === "tracks",
    hint: () => (tab !== "tracks" && filterCount(KEY) ? "Showing " + tab + " with at least one matching track" : null),
    fetch: matchLibrary,
    render: draw,
  });
  root.appendChild(view.el);
  root.appendChild(segWrap);
  if (tab === "playlists") {
    // Outside draw(), so the name being typed survives the redraws a player or playlists event brings.
    const ask = h("div");
    const opener = btn("plus", "New playlist", { "aria-expanded": "false", onclick: () => askNewPlaylist(ask, opener) });
    root.appendChild(h("div", { class: "newpl-bar" }, [opener, linkBtn("#/bin", "trash", "Bin"), ask]));
  }
  root.appendChild(region);

  view.refresh({ bar: true });
  if (query.focus) setTimeout(view.focus, 60);

  // Same query, different data or Play now visibility: keep the scroll, and keep typing intact. The
  // Tracks tab's pane hears the catalogue, the player, the marks and the notation itself (rowPane.ts):
  // only the cells those change are drawn again. The grids are drawn again for a new catalogue, and for
  // the player (a card's play button shows only while idle).
  onView("playlists", () => view.refresh({ keep: true }));
  if (!tracksPane) {
    onView("tracks", catalogueRefresh(view));
    onView("player", () => view.refresh({ keep: true }));
  }

  return () => {
    view.dispose();
    if (tracksPane) tracksPane.dispose();
  };
}

/* ============================================================ marked */

/** Marked as a list in its page (rowPane.ts): in the store's sort. */
const MARKED_KIND = pageKind("marked", "artist", "none", { kind: "sorted" });
const NOTHING_MARKED = ["Nothing marked yet", "Press M on any track, or use the heart, to like it."];

/**
 * The tracks carrying marks: `#/marked/:mark?`, chips All · Liked · one per macro mark (and the
 * mark in the address if it is another). The marks are the catalogue's (ApiTrack.marks), so a
 * heart pressed here leaves the list at once; "All" means any live mark. Narrowed under the view
 * key "marked" (ADR 029), with the global sort.
 */
function viewMarked(root, params) {
  const mark = params.mark || "";
  const marks = () => {
    const all = [LIKED, ...store.macros];
    return !mark || all.includes(mark) ? all : [...all, mark];
  };
  /** Whether `t` carries the mark `m`, or any live mark for "All". */
  const marked = (m) => (t) => (m ? t.marks.includes(m) : t.marks.length > 0);
  const pool = (m) => catalogue().filter(marked(m));

  root.appendChild(backLink("#/library/tracks", "Library"));
  root.appendChild(topbar("Marked"));
  const chips = h("div", { class: "chips mk-chips", role: "group", "aria-label": "Mark" });
  function drawChips() {
    chips.replaceChildren(
      ...["", ...marks()].map((m) =>
        h("a", { class: "chip", href: "#/marked" + (m ? "/" + enc(m) : ""), "aria-current": m === mark ? "page" : null }, [m ? markLabel(m) : "All", h("span", { class: "num", text: String(pool(m).length) })]),
      ),
    );
  }
  drawChips();
  root.appendChild(chips);

  const pane = narrowedRows({
    key: "marked",
    kind: MARKED_KIND,
    placeholder: "Filter marked tracks",
    rows: { order: "sorted", keep: marked(mark) },
    empty: { missing: () => NOTHING_MARKED, none: NONE },
  });
  root.appendChild(pane.el);

  // A mark changed or the catalogue came: the counts change (the pane reads its tracks again itself).
  onView("marks", drawChips);
  onView("tracks", drawChips);
  return () => pane.dispose();
}

/** Register home, Library and Marked, and home as the fallback. app.js calls it. */
export function init() {
  route("home", viewHome, { nav: "home" });
  route("library/:tab?", viewLibrary, { nav: "library" });
  route("marked/:mark?", viewMarked, { nav: "library" });
  routeFallback(viewHome, { nav: "home" });
}

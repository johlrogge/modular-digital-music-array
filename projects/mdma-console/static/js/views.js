// Home and Library views. Library has the tabs Tracks / Albums / Artists / Playlists; only Tracks
// is fully built here, the other tabs show a plain card grid that the browsing phase replaces.
// lists.js and narrow.js supply the cards and the narrowing bar; the Tracks tab's rows are a root of
// the track list model on utsikt (libraryTracks.ts, #274 S3.3), fed from here.
import { h, icon, route, routeFallback, appInfo, store, catalogue, onView, albumHref, enc, plural } from "./core.js";
import { greeting } from "./format.js";
import { art } from "./art.js";
import { groupAlbums, groupArtists, sortTracks, sortKeyOf, collate, visiblePlaylists, LIKED, markLabel } from "./logic.js";
import { topbar, bulkBar, emptyNote, sectionHead, btn, linkBtn, albumCard, artistCard, playlistCard, playlistTile, recentAlbums } from "./lists.js";
import { redrawList } from "./trackList.js";
import { narrowedRows } from "./rowPane.js";
import { narrowedView, matchLibrary, filterCount, LIBRARY_KEY } from "./narrow.js";
import { narrowOf, pageKind, shownItems } from "./trackListView.js";
import { LIBRARY_ID, libraryNote, libraryTracks } from "./libraryTracks.js";
import { keptWidths, rowSource, world } from "./rowWorld.js";
import { backLink, NONE } from "./collections.js";
import { askNewPlaylist } from "./playlist.js";
import { mountHomeNav } from "./navUi.js";

const GRID_LIMIT = 120;

function section(title, count, href, row) {
  return h("div", { class: "section" }, [sectionHead(title, { count, link: h("a", { class: "link", href, text: "Show all" }) }), row]);
}

/* ============================================================ home */

function viewHome(root) {
  /** The plugins' "On this node" group (phone width): made once per view, put in the page by each draw. */
  const nav = mountHomeNav();
  function draw() {
    root.innerHTML = "";
    const info = appInfo();
    root.appendChild(topbar(greeting(new Date().getHours()), info.node || ""));
    root.appendChild(nav.el);
    root.appendChild(h("a", { class: "home-search", href: "#/library/tracks?focus" }, [icon("search", "sm"), "Search tracks, albums, artists"]));

    const tracks = catalogue();
    if (!tracks.length) {
      root.appendChild(
        h("div", { class: "hero-empty" }, [
          h("h2", { text: "Nothing here yet" }),
          h("p", { class: "empty", text: "Your library is empty or still loading. Add music from Settings." }),
        ]),
      );
      return;
    }

    const albums = recentAlbums(tracks);
    const playlists = store.playlists;
    const quick = h("div", { class: "quick hello", style: "margin-top:var(--s-4)" });
    for (const p of playlists.slice(0, 4)) {
      quick.appendChild(playlistTile(p, { style: "text-decoration:none;color:inherit" }));
    }
    for (const a of albums.slice(0, 4)) {
      quick.appendChild(h("a", { href: albumHref(a.name), style: "text-decoration:none;color:inherit" }, [art(a.name, { cover: a.cover }), h("span", { text: a.name })]));
    }
    root.appendChild(quick);

    if (playlists.length) {
      const row = h("div", { class: "row-scroll" });
      for (const p of playlists) row.appendChild(playlistCard(p));
      root.appendChild(section("Your playlists", playlists.length, "#/library/playlists", row));
    }
    const recent = albums.slice(0, 10);
    const row = h("div", { class: "row-scroll" });
    for (const a of recent) row.appendChild(albumCard(a));
    root.appendChild(section("Recently added", recent.length, "#/library/tracks", row));
  }
  draw();
  // Cards show a play button only while idle, so they follow the player too.
  onView("tracks", draw);
  onView("playlists", draw);
  onView("player", draw);
  return nav.unmount;
}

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
   * The Tracks tab's rows (libraryTracks.ts), mounted at the bar's first answer so that a narrowing kept
   * from before draws narrowed at once; null until then, and on the other tabs.
   */
  let tracksRoot = null;
  /** The bulk bar's place, above the rows: it acts on the rows shown, while narrowed. */
  const bulk = h("div");
  /**
   * The catalogue's hashes in the store's sort, what they were sorted from, and each track's sort key as
   * it was sorted (`keys`): sorted again only when the catalogue or the sort is new, or a track's key changed.
   */
  let sorted = { order: null, sort: null, items: [], keys: new Map() };
  function sortedItems() {
    if (sorted.order !== store.order || sorted.sort !== store.sort) {
      const tracks = sortTracks(catalogue(), store.sort.by, store.sort.dir);
      const key = sortKeyOf(store.sort.by);
      sorted = { order: store.order, sort: store.sort, items: tracks.map((t) => t.hash), keys: new Map(tracks.map((t) => [t.hash, key(t)])) };
    }
    return sorted.items;
  }
  const source = () => ({ ...rowSource(), items: sortedItems() });
  /** The Tracks tab is told of the store: the rows whose cells changed are drawn again, and nothing else. */
  const feed = () => tracksRoot && tracksRoot.dispatch({ type: "sourced", ...source() });
  /**
   * A marks event: core.js put the node's copies of the `changed` tracks in the catalogue (a mark, or Set
   * energy). One whose sort key is no longer the one it was sorted by puts the rows out of order: they are
   * sorted again, and the bar's answer drawn again (the bulk bar acts on the rows in their order). Otherwise
   * the rows are fed, and only the cells that changed are drawn.
   */
  function marked(changed) {
    const key = sortKeyOf(store.sort.by);
    const moved = (changed || []).some((hash) => sorted.keys.has(hash) && store.tracks.has(hash) && key(store.tracks.get(hash)) !== sorted.keys.get(hash));
    if (!moved) return feed();
    sorted = { ...sorted, order: null };
    view.refresh({ keep: true });
  }

  /** The Tracks tab, for the bar's answer: the rows (fed and narrowed), and the bulk bar over the rows shown while narrowed. */
  function drawTracks(state, ctx) {
    const narrow = narrowOf(state, ctx, (data) => data.tracks);
    if (tracksRoot) feed();
    else {
      const box = h("div");
      region.appendChild(h("div", { class: "section", style: "margin-top:var(--s-4)" }, [bulk, box]));
      tracksRoot = libraryTracks(box, source(), keptWidths(LIBRARY_ID), world());
    }
    tracksRoot.dispatch({ type: "narrowed", narrow });
    const items = sortedItems();
    const shown = ctx.narrowed ? shownItems(items, narrow) : null;
    const bar = ctx.narrowed ? bulkBar((shown ? shown.map((at) => items[at]) : items).map((hash) => store.tracks.get(hash))) : null;
    bulk.replaceChildren(...(bar ? [bar] : []));
  }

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

    if (tab === "tracks") return drawTracks(state, ctx);
    const narrow = narrowOf(state, ctx, (data) => data.tracks);
    const empty = libraryNote({ failed: narrow.kind === "failed" ? narrow.reason : null, catalogue: store.order.length > 0, shown: counts[tab], filters: nFilters });
    redrawList(region, null, keep, () => {
      const box = h("div", { class: "section", style: "margin-top:var(--s-4)" });
      region.appendChild(box);
      if (empty) {
        box.appendChild(emptyNote(...empty));
      } else {
        const grid = h("div", { class: "grid" });
        const items = tab === "albums" ? albums : tab === "artists" ? artists : playlists.slice().sort((a, b) => collate(a.name, b.name));
        for (const it of items.slice(0, GRID_LIMIT)) grid.appendChild(tab === "albums" ? albumCard(it) : tab === "artists" ? artistCard(it) : playlistCard(it));
        box.appendChild(grid);
        if (items.length > GRID_LIMIT) box.appendChild(h("div", { class: "loadmore", text: "Showing " + GRID_LIMIT + " of " + items.length + " · narrow to find more" }));
      }
      return null;
    });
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
  // Tracks tab's rows are told of the player, the marks and the notation without a refresh: only the
  // cells those change are drawn again. A new catalogue is a new answer (and sorted again) either way.
  onView("tracks", () => view.refresh({ bar: !view.el.contains(document.activeElement), keep: true }));
  onView("playlists", () => view.refresh({ keep: true }));
  onView("player", () => (tab === "tracks" ? feed() : view.refresh({ keep: true })));
  onView("marks", marked);
  onView("notation", feed);

  return () => {
    view.dispose();
    if (tracksRoot) tracksRoot.stop();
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
  const pool = (m) => catalogue().filter((t) => (m ? t.marks.includes(m) : t.marks.length > 0));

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
    tracks: () => pool(mark),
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

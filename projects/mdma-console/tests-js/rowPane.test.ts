/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The pages' track lists on utsikt (#274 S3.4): Marked (views.js), an album and an artist
// (collections.js) and a playlist (playlist.js), each narrow.js's bar over a root of rowPane.ts, on an
// in-memory page (fakeBrowser.ts) behind a faked node. Everything happens through the page's own wiring:
// the router, the player, tracks and marks events, the bar's answers, clicks and keys. The rows are
// found as the library harness (measure/library.ts) finds them.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";
import type { ApiTrack } from "../types/api.d.ts";

const doc = new Browser();
install(doc);
const viewRoot = doc.el("section", { id: "view" });
doc.body.append(
  viewRoot,
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })),
);
let hash = "#/settings";
(globalThis as Record<string, unknown>).location = {
  get hash() {
    return hash;
  },
  set hash(to: string) {
    hash = to;
  },
};

const A = "sha256:a", B = "sha256:b", C = "sha256:c", D = "sha256:d";
const node = fakeNode({});

const core = await import("../static/js/core.js");
const lists = await import("../static/js/lists.js");
const views = await import("../static/js/views.js");
const collections = await import("../static/js/collections.js");
const playlist = await import("../static/js/playlist.js");
const { placeholderTrack } = await import("../static/js/logic.js");
const { paneNote, rowPane, sortedHashes } = await import("../static/js/rowPane.ts");
type PaneTrack = import("../static/js/rowPane.ts").PaneTrack;
const narrow = await import("../static/js/narrow.js");
core.init();
// As app.js: narrow.js empties its answers on "tracks" and "marks" before any page hears them.
narrow.init();
lists.init();
views.init();
collections.init();
playlist.init();
core.route("settings", (root: El) => root.append(doc.el("h1")));
const store = core.store as unknown as {
  nb: Record<string, string>;
  f: Record<string, unknown>;
  sort: { by: string; dir: string };
  order: string[];
  tracks: Map<string, ApiTrack>;
  player: { state: string; now: string | null };
};

/** A track titled `title` on `album`, its number `n` there, added on day `n` of 2026, marked `marks`. */
const track = (h: string, title: string, n: number, album = "Album", marks: string[] = []): ApiTrack => ({
  ...placeholderTrack(h),
  title,
  artist: "Artist",
  album,
  track_number: n,
  added: "2026-01-" + String(1 + (n % 28)).padStart(2, "0") + "T00:00:00Z",
  marks,
});
/** Four tracks of one album, in its order A B C D, by title D C B A; A and C liked. */
const FOUR = [track(A, "Delta", 1, "Album", ["liked"]), track(B, "Charlie", 2), track(C, "Bravo", 3, "Album", ["liked"]), track(D, "Alpha", 4)];

/** The catalogue is `tracks`. */
function catalogue(tracks: ApiTrack[]): void {
  store.tracks = new Map(tracks.map((t) => [t.hash, t]));
  store.order = tracks.map((t) => t.hash);
}

/** What the page has to do settled, and its frames drawn, with what the window shows of the list told. */
async function drawn(): Promise<void> {
  await settle();
  doc.animate();
  doc.tick();
  doc.animate();
}

/** The route at `to` drawn, as the router draws it on a hashchange. */
async function go(to: string): Promise<void> {
  hash = to;
  core.renderRoute();
  await drawn();
}

/** The rows, as the harness finds them: [index, track] of each. */
const rows = () => viewRoot.querySelectorAll("#view ul.trows li[data-at] .trow[data-mid]").map((r) => [r.closest("li")!.dataset.at, r.dataset.mid]);
const rowOf = (h: string) => viewRoot.querySelector('.trow[data-mid="' + h + '"]')!;
const note = () => viewRoot.querySelector(".empty")?.textContent ?? null;
/** The node the bar's input is in is hidden while the page has nothing to narrow. */
const barHidden = () => viewRoot.querySelector("input")!.closest("[hidden]") !== null;

/**
 * The bar of the view `key` searching for `text`, the server answering `answer` (or failing). narrow.js
 * keeps an answer per query for the module's life, so each test searches for a text of its own.
 */
async function searched(key: string, text: string, answer: Answer): Promise<void> {
  const path = "/api/tracks/match?" + new URLSearchParams({ q: text });
  node.answers["GET " + path] = answer;
  store.nb[key] = text;
  core.emit("filters", key);
  await drawn();
  if (!node.sent.some((s) => s.path === path)) throw new Error("the page did not ask the node for " + path);
}

/** The changes under the page from now: every node changed. */
function recorded(): El[] {
  const changed: El[] = [];
  doc.recorders.add({ target: viewRoot, changed: (n) => void changed.push(n as El) });
  return changed;
}

/** Each test starts with the four tracks, nothing narrowed, sorted by title, the player idle, on another page. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    core.closeMenu();
    doc.recorders.clear();
    for (const key of ["marked", "album", "artist", "playlist", "lib"]) {
      store.nb[key] = "";
      store.f[key] = {};
    }
    store.sort = { by: "title", dir: "asc" };
    Object.assign(store.player, { state: "idle", now: null });
    catalogue(FOUR);
    await go("#/settings");
    node.sent.splice(0);
    doc.activeElement = null;
    await fn();
  });
}

/* ------------------------------------------------------------ Marked */

test("Marked draws the marked tracks in the store's sort, under a header whose labels sort", async () => {
  await go("#/marked");
  assertEquals(
    [rows(), viewRoot.querySelector('[data-col="title"] button[data-sort]')!.getAttribute("aria-label"), barHidden()],
    [[["0", C], ["1", A]], "Title / Artist, sorted ascending", false],
  );
});

test("on Marked a player event changes no node but the rows of what stopped and started playing", async () => {
  await go("#/marked");
  Object.assign(store.player, { state: "playing", now: A });
  core.emit("player");
  await drawn();
  const [list, rowA, rowC] = [viewRoot.querySelector("ul.trows"), rowOf(A), rowOf(C)];
  const changed = recorded();
  core.emit("player");
  await drawn();
  const same = changed.splice(0);
  Object.assign(store.player, { now: C });
  core.emit("player");
  await drawn();
  const moved = [...new Set(changed)];
  assertEquals(
    [same, moved.every((n) => rowA.contains(n) || rowC.contains(n)), moved.some((n) => rowA.contains(n)), rowC.classList.contains("current")],
    [[], true, true, true],
  );
  assertEquals([viewRoot.querySelector("ul.trows") === list, rowOf(A) === rowA, rowOf(C) === rowC], [true, true, true]);
});

test("on Marked a heart pressed takes the track out of the list at once", async () => {
  await go("#/marked");
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [C], tracks: [{ ...FOUR[2]!, marks: [] }] } };
  rowOf(C).querySelector(".heart-btn")!.click();
  await drawn();
  assertEquals([node.posts().map((s) => s.body), rows()], [[{ action: "unmark", hashes: [C], mark: "liked" }], [["0", A]]]);
});

test("with nothing marked, Marked says so in the rows' place, with no bar to narrow nothing", async () => {
  catalogue(FOUR.map((t) => ({ ...t, marks: [] })));
  await go("#/marked");
  assertEquals([note(), rows().length, barHidden()], ["Nothing marked yetPress M on any track, or use the heart, to like it.", 0, true]);
});

test("a search on Marked narrows to the server's answer; words that match nothing say so, and a failure says why", async () => {
  await go("#/marked");
  await searched("marked", "markedone", { status: 200, body: [A] });
  const one = rows();
  await searched("marked", "markednone", { status: 200, body: [] });
  const none = [note(), rows().length];
  await searched("marked", "markedfails", { status: 502, body: {} });
  assertEquals([one, none, note(), rows().length], [
    [["1", A]],
    ["Nothing here matchesClear the text or the filters to see everything again.", 0],
    "Search unavailableThe node hit a problem.",
    0,
  ]);
});

/* ------------------------------------------------------------ album */

test("an album draws its tracks in its own order with their numbers, and no sort in its header", async () => {
  await go("#/album/Album");
  const nums = viewRoot.querySelectorAll('ul.trows .trow [data-col="num"]').map((n) => n.textContent);
  assertEquals([rows(), nums, viewRoot.querySelector("button[data-sort]")], [[["0", A], ["1", B], ["2", C], ["3", D]], ["1", "2", "3", "4"], null]);
});

test("a narrowed album's header acts on the rows shown, and a player event leaves the header alone", async () => {
  await go("#/album/Album");
  await searched("album", "albumtwo", { status: 200, body: [B, D] });
  const head = viewRoot.querySelector(".coll")!;
  const play = head.querySelectorAll("button").find((b) => b.textContent.startsWith("Play now"))!.textContent;
  const changed = recorded();
  Object.assign(store.player, { state: "playing", now: B });
  core.emit("player");
  await drawn();
  assertEquals([rows(), play, changed.some((n) => head.contains(n)), viewRoot.querySelector(".coll") === head], [[["1", B], ["3", D]], "Play now · 2", false, true]);
});

test("an album the library lacks says so with a link back, with no bar", async () => {
  await go("#/album/Nowhere");
  const link = viewRoot.querySelector(".empty a.link")!;
  assertEquals([note(), link.getAttribute("href"), barHidden()], ["Album not foundThere is no album called “Nowhere” in your library. Back to Library", "#/library", true]);
});

test("a mark on an album's row repaints its heart in place: the same button, pressed", async () => {
  await go("#/album/Album");
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [B], tracks: [{ ...FOUR[1]!, marks: ["liked"] }] } };
  const heart = rowOf(B).querySelector(".heart-btn")!;
  const before = heart.classList.contains("on");
  const changed = recorded();
  heart.click();
  await drawn();
  const rowB = rowOf(B);
  assertEquals(
    [before, rowB.querySelector(".heart-btn") === heart, heart.classList.contains("on"), changed.filter((n) => viewRoot.querySelector("ul.trows")!.contains(n)).every((n) => rowB.contains(n))],
    [false, true, true, true],
  );
});

test("End on an album of 3,000 tracks focuses the last one after a gap; Home the first", async () => {
  const many = Array.from({ length: 3000 }, (_, i) => track("sha256:" + i.toString(16).padStart(4, "0"), "Song " + i, i + 1));
  catalogue(many);
  const page = doc.viewport;
  Object.assign(page, { pageHeight: 1e9 });
  page.resize(600);
  try {
    await go("#/album/Album");
    viewRoot.querySelector('li[data-at="0"] .trow')!.focus();
    doc.animate();
    doc.press("End");
    doc.animate();
    const last = viewRoot.querySelector('li[data-at="2999"] .trow');
    const drawnAts = viewRoot.querySelectorAll("li[data-at]").map((li) => Number(li.dataset.at));
    const end = [drawnAts.length < 40, drawnAts.at(-1), last !== null && doc.activeElement === last, viewRoot.querySelector(".loadmore")!.textContent];
    doc.press("Home");
    doc.animate();
    assertEquals([end, doc.activeElement === viewRoot.querySelector('li[data-at="0"] .trow')], [[true, 2999, true, "3000 tracks"], true]);
  } finally {
    page.scrollTo(0, 0);
    page.resize(0);
    Object.assign(page, { pageHeight: Infinity });
  }
});

/* ------------------------------------------------------------ artist */

test("an artist's tracks are sorted, the albums of the rows shown above them", async () => {
  const E = "sha256:e";
  catalogue([A, B, C].map((h) => FOUR.find((t) => t.hash === h)!).concat(track(E, "Echo", 1, "Other")));
  await go("#/artist/Artist");
  const albums = () => viewRoot.querySelectorAll(".grid a").length;
  const all = [rows().map((r) => r[1]), albums()];
  await searched("artist", "artistone", { status: 200, body: [E] });
  assertEquals([all, rows().map((r) => r[1]), albums()], [[[C, B, A, E], 2], [E], 1]);
});

test("an artist's albums are drawn in the rows' root, with the Tracks heading; a player event leaves them alone", async () => {
  const E = "sha256:e";
  catalogue([...FOUR, track(E, "Echo", 1, "Other")]);
  await go("#/artist/Artist");
  const grid = viewRoot.querySelector(".artist-above .grid")!;
  const list = viewRoot.querySelector("ul.trows")!;
  const heads = viewRoot.querySelectorAll(".artist-above .section-head h2").map((h2) => h2.textContent);
  const changed = recorded();
  Object.assign(store.player, { state: "playing", now: A });
  core.emit("player");
  await drawn();
  assertEquals(
    [heads, grid.closest(".artist-above")!.parent!.contains(list), changed.some((n) => grid.contains(n))],
    [["Albums 02", "Tracks 05"], true, false],
  );
});

test("an artist's album card plays the album's tracks as the store has them when it is pressed, not as drawn", async () => {
  await go("#/artist/Artist");
  node.answers["POST /api/queue"] = { status: 200, body: { queue: [], previous: [] } };
  // The album gains a track after the draw, with no event: the press reads the store as it is.
  catalogue([...FOUR, track("sha256:e", "Echo", 5)]);
  const click = viewRoot.querySelector('.grid a.card[href="#/album/Album"] .play-fab')!.click();
  await drawn();
  assertEquals([click.defaultPrevented, node.posts().map((s) => s.body)], [true, [{ action: "now", hashes: [A, B, C, D, "sha256:e"] }]]);
});

test("when the albums above an artist's tracks shrink with a narrowing, the window follows the list up", async () => {
  // 40 albums of 10 tracks: every other album is narrowed away, and the grid above is half as high.
  const many = Array.from({ length: 400 }, (_, i) => track("sha256:" + i.toString(16).padStart(4, "0"), "Song " + String(i).padStart(3, "0"), i % 10 + 1, "Album " + Math.floor(i / 10)));
  catalogue(many);
  const page = doc.viewport;
  Object.assign(page, { pageHeight: 1e9 });
  page.resize(600);
  try {
    await go("#/artist/Artist");
    const list = viewRoot.querySelector("ul.trows")!;
    // As a browser lays it out: the list starts below a grid of 40 albums, 2,000px down. The page is
    // scrolled so that the top of what is seen is 120 rows into the list.
    list.rect = { ...list.rect, y: 2000 };
    page.scroll(2000 + 120 * 60);
    await drawn();
    const before = viewRoot.querySelectorAll("li[data-at]").map((li) => Number(li.dataset.at));
    // The narrowing keeps the even albums: 200 rows, and a grid of 20 albums, 1,000px high. The list moves
    // up with no scroll, so what is seen is 1,000px further into it: row 120 + 1,000 / 60, of those shown.
    const even = many.filter((t) => Number(t.album!.split(" ")[1]) % 2 === 0).map((t) => t.hash);
    node.answers["GET /api/tracks/match?q=evenalbums"] = { status: 200, body: even };
    store.nb.artist = "evenalbums";
    core.emit("filters", "artist");
    await settle();
    list.rect = { ...list.rect, y: 1000 };
    await drawn();
    const places = viewRoot.querySelectorAll("li[data-at]").map((li) => Number(li.getAttribute("aria-posinset")) - 1);
    const seen = Math.floor((2000 + 120 * 60 - 1000) / 60);
    assertEquals(
      [before.includes(120), viewRoot.querySelectorAll(".grid a").length, places.includes(seen) && places.includes(seen + 9), places.includes(116)],
      [true, 20, true, false],
    );
  } finally {
    page.scrollTo(0, 0);
    page.resize(0);
    Object.assign(page, { pageHeight: Infinity });
  }
});

/* ------------------------------------------------------------ playlist */

/** The playlist "Mix" is A, an unavailable line, B, and A again. */
const MIX = {
  version: 7,
  entries: [
    { status: "Track", hash: A },
    { status: "Unresolved", token: "gone.flac", reason: "Not in the library" },
    { status: "Track", hash: B },
    { status: "Track", hash: A },
  ],
};

test("a playlist draws its lines in file order with line numbers, an unavailable one in its place that takes no focus, and steps go past it", async () => {
  node.answers["GET /api/playlists/Mix"] = { status: 200, body: MIX };
  await go("#/playlist/Mix");
  const line = viewRoot.querySelector('li[data-at="1"] .trow')!;
  const nums = viewRoot.querySelectorAll('ul.trows .trow [data-col="num"]').map((n) => n.textContent);
  const first = viewRoot.querySelector('li[data-at="0"] .trow')!;
  first.focus();
  doc.animate();
  doc.press("ArrowDown");
  doc.animate();
  const down = doc.activeElement === viewRoot.querySelector('li[data-at="2"] .trow');
  doc.press("ArrowUp");
  doc.animate();
  assertEquals(
    [rows(), nums, line.classList.contains("unavailable"), line.getAttribute("tabindex"), line.textContent.includes("Not in the library"), down, doc.activeElement === first],
    [[["0", A], ["2", B], ["3", A]], ["1", "2", "3", "4"], true, null, true, true, true],
  );
});

test("a playlist page's header counts the unavailable line, and a player event changes no node but the rows playing", async () => {
  node.answers["GET /api/playlists/Mix"] = { status: 200, body: MIX };
  await go("#/playlist/Mix");
  const head = viewRoot.querySelector(".coll")!;
  const stats = head.querySelector(".sub")!.textContent;
  const changed = recorded();
  Object.assign(store.player, { state: "playing", now: B });
  core.emit("player");
  await drawn();
  const rowB = rowOf(B);
  assertEquals([stats.includes("1 unavailable"), changed.length > 0, changed.every((n) => rowB.contains(n)), rowB.classList.contains("current")], [true, true, true, true]);
});

test("a narrowed playlist shows only lines with a track: an unavailable one matches no search", async () => {
  node.answers["GET /api/playlists/Mix"] = { status: 200, body: MIX };
  await go("#/playlist/Mix");
  await searched("playlist", "mixa", { status: 200, body: [A] });
  assertEquals([rows(), viewRoot.querySelector(".trow.unavailable")], [[["0", A], ["3", A]], null]);
});

test("an empty playlist says so with a link back, and a playlist that fails to load says why", async () => {
  node.answers["GET /api/playlists/Empty"] = { status: 200, body: { version: 1, entries: [] } };
  await go("#/playlist/Empty");
  const empty = note();
  node.answers["GET /api/playlists/Broken"] = { status: 502, body: {} };
  await go("#/playlist/Broken");
  assertEquals([empty, note()], [
    "Empty playlistThis playlist has no songs. Back to Library",
    "Couldn't load this playlistThe node hit a problem. Back to Library",
  ]);
});

Deno.test("a pane's note, as the library's: a failed search first, then the page's own with no tracks, then the filters' (in their own words when it has them) or the page's words", () => {
  const none: readonly [string, string] = ["Nothing here matches", "Clear the text or the filters."];
  const missing = ["Album not found", "There is none.", { href: "#/library", text: "Back" }] as const;
  const own: readonly [string, string] = ["Nothing matches these filters", "No tracks mix with 8A at ±1; widen the key reach."];
  const s = (items: string[], narrow: unknown, matched: number, filters: unknown = null) => ({ items, narrow, matched, missing, none, filters }) as unknown as Parameters<typeof paneNote>[0];
  assertEquals(
    [
      paneNote(s([], { kind: "failed", reason: "The node did not answer." }, 0)),
      paneNote(s([], { kind: "all" }, 0)),
      paneNote(s([A], { kind: "all" }, 1)),
      paneNote(s([A], { kind: "matched", set: new Set(), filters: 0 }, 0)),
      paneNote(s([A], { kind: "matched", set: new Set(), filters: 1 }, 0)),
      paneNote(s([A], { kind: "failed", reason: "The node did not answer." }, 0)),
      paneNote(s([A], { kind: "matched", set: new Set(), filters: 1 }, 0, own)),
      paneNote(s([A], { kind: "matched", set: new Set(), filters: 0 }, 0, own)),
    ],
    [
      ["Search unavailable", "The node did not answer."],
      missing,
      null,
      none,
      ["Nothing matches these filters", "Try a wider tempo range or turn on keys that mix well."],
      ["Search unavailable", "The node did not answer."],
      own,
      none,
    ],
  );
});

/* ------------------------------------------------------------ retry advice, the sort and read-only */

const AGAIN = " Try again in a moment.";

test("a playlist that fails to load advises trying again only when it can help: no answer, 503 and 504, never a lasting fault", async () => {
  const said: Record<string, string | null> = {};
  const answers: Record<string, Answer> = {
    offline: "offline",
    busy: { status: 503, body: { error: "library service unreachable: send failed: Closed" } },
    slow: { status: 504, body: { error: "nng error: Timed out" } },
    broke: { status: 502, body: {} },
    words: { status: 502, body: { error: "Protocol error: disk full" } },
    refused: { status: 400, body: { error: "bad playlist name" } },
    forbidden: { status: 403, body: {} },
  };
  for (const [name, answer] of Object.entries(answers)) {
    node.answers["GET /api/playlists/" + name] = answer;
    await go("#/playlist/" + name);
    said[name] = note();
  }
  const failed = (why: string) => "Couldn't load this playlist" + why + " Back to Library";
  assertEquals(said, {
    offline: failed("The node did not answer." + AGAIN),
    busy: failed("The node can't do that right now." + AGAIN),
    slow: failed("The node can't do that right now." + AGAIN),
    broke: failed("The node hit a problem."),
    words: failed("Protocol error: disk full"),
    refused: failed("bad playlist name"),
    forbidden: failed("The node refused that."),
  });
});

test("a search that fails advises trying again only when it can help, once", async () => {
  await go("#/marked");
  const said: string[] = [];
  const answers: [string, Answer][] = [
    ["retryoffline", "offline"],
    ["retry503", { status: 503, body: {} }],
    ["retry504", { status: 504, body: {} }],
    ["retry502", { status: 502, body: {} }],
    ["retrywords", { status: 502, body: { error: "index locked" } }],
    ["retry400", { status: 400, body: { error: "bad query" } }],
  ];
  for (const [text, answer] of answers) {
    await searched("marked", text, answer);
    said.push(note()!);
  }
  assertEquals(said, [
    "Search unavailableThe node did not answer." + AGAIN,
    "Search unavailableThe node can't do that right now." + AGAIN,
    "Search unavailableThe node can't do that right now." + AGAIN,
    "Search unavailableThe node hit a problem.",
    "Search unavailableindex locked",
    "Search unavailablebad query",
  ]);
});

/** Four tracks by energy A B C D, each liked, on the artist's album. */
const ENERGIES = FOUR.map((t, i) => ({ ...t, energy: i + 1, marks: ["liked"] }));

for (const [page, route] of [["Marked", "#/marked"], ["an artist page", "#/artist/Artist"]]) {
  test("Set energy re-orders " + page + " sorted by energy, and a player event after it changes no node", async () => {
    catalogue(ENERGIES);
    store.sort = { by: "energy", dir: "asc" };
    await go(route!);
    const before = rows().map((r) => r[1]);
    node.answers["POST /api/energy"] = { status: 200, body: { changed: [A], tracks: [{ ...ENERGIES[0]!, energy: 9 }] } };
    await core.actions.setEnergy([ENERGIES[0]!], 9, "Delta");
    await drawn();
    const after = rows().map((r) => r[1]);
    const changed = recorded();
    core.emit("player");
    await drawn();
    assertEquals([before, after, changed], [[A, B, C, D], [B, C, D, A], []]);
  });
}

test("an unnarrowed marks event that moves no sort key sorts nothing and asks the bar nothing: it feeds the root, and only its row is drawn", async () => {
  catalogue(ENERGIES);
  store.sort = { by: "energy", dir: "asc" };
  await go("#/artist/Artist");
  const hashes = sortedHashes();
  const row = rowOf(B);
  const changed = recorded();
  node.sent.splice(0);
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [B], tracks: [{ ...ENERGIES[1]!, marks: [] }] } };
  await core.actions.unmark(B, "Charlie", "liked");
  await drawn();
  const gets = node.sent.filter((s) => s.method === "GET").map((s) => s.path);
  assertEquals(
    [sortedHashes() === hashes, gets, rows().map((r) => r[1]), changed.length > 0, changed.every((n) => row.contains(n))],
    [true, [], [A, B, C, D], true, true],
  );
});

test("a narrowed pane asks the bar again on a marks event: its answer may hang on the marks", async () => {
  catalogue(ENERGIES);
  await go("#/artist/Artist");
  await searched("artist", "markreask", { status: 200, body: [A, B] });
  node.sent.splice(0);
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [B], tracks: [{ ...ENERGIES[1]!, marks: [] }] } };
  await core.actions.unmark(B, "Charlie", "liked");
  await drawn();
  assertEquals(node.sent.filter((s) => s.method === "GET").map((s) => s.path), ["/api/tracks/match?q=markreask"]);
});

test("on Marked, an album, an artist and a playlist the bar's Filters button opens the sheet; Show results keeps the page's filters and narrows its rows, the focus back on the button (#262 S5.3b)", async () => {
  node.answers["GET /api/playlists/Mix"] = { status: 200, body: MIX };
  node.answers["GET /api/tracks/match?unanalysed=true"] = { status: 200, body: [A] };
  const seen: unknown[] = [];
  for (const [to, key] of [["#/marked", "marked"], ["#/album/Album", "album"], ["#/artist/Artist", "artist"], ["#/playlist/Mix", "playlist"]]) {
    await go(to);
    const badge = viewRoot.querySelector(".filters-btn")!;
    badge.focus();
    badge.click();
    await drawn();
    const opened = doc.querySelector("#overlays #fsheet") !== null;
    doc.querySelectorAll("#overlays #f-unanalysed button").find((b) => b.textContent === "Unanalysed (no beat grid)")!.click();
    doc.querySelector("#overlays #f-apply")!.click();
    await drawn();
    seen.push([
      key,
      opened,
      doc.querySelector("#overlays #fsheet"),
      (store.f[key] as { unanalysed: boolean }).unanalysed,
      rows().length > 0 && rows().every(([, h]) => h === A),
      viewRoot.querySelector(".filters-btn .badge")?.textContent,
      doc.activeElement === viewRoot.querySelector(".filters-btn"),
    ]);
  }
  assertEquals(seen, ["marked", "album", "artist", "playlist"].map((key) => [key, true, null, true, true, "1", true]));
});

test("a marks event asks a narrowed Tracks tab again through its bar (#262 S5.3a), and the field keeps its node, the focus and its words", async () => {
  catalogue(ENERGIES);
  await go("#/library/tracks");
  const path = "/api/library/match?q=marksfocus";
  node.answers["GET " + path] = { status: 200, body: { tracks: [A, B], playlists: [] } };
  store.nb.lib = "marksfocus";
  core.emit("filters", "lib");
  await drawn();
  const field = viewRoot.querySelector('#view input[type="search"]')!;
  field.focus();
  const before = rows().map((r) => r[1]);
  node.sent.splice(0);
  node.answers["GET " + path] = { status: 200, body: { tracks: [A], playlists: [] } };
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [B], tracks: [{ ...ENERGIES[1]!, marks: [] }] } };
  await core.actions.unmark(B, "Charlie", "liked");
  await drawn();
  assertEquals(
    [before.sort(), node.sent.filter((s) => s.method === "GET").map((s) => s.path), rows().map((r) => r[1]), viewRoot.querySelector('#view input[type="search"]') === field, doc.activeElement === field, field.value],
    [[A, B], [path], [A], true, true, "marksfocus"],
  );
});

/**
 * The view `key`'s filters set to `f` (no text), the server answering `tracks` for them: the library's
 * lookup (`library`) answers its own shape.
 */
async function filtered(key: string, f: Record<string, string>, tracks: string[], library = false): Promise<void> {
  store.f[key] = f;
  answerFilters(key, tracks, library);
  core.emit("filters", key);
  await drawn();
}
/** The answer to the view `key`'s filters as they are, from now: `tracks`. */
function answerFilters(key: string, tracks: string[], library = false): void {
  const qs = narrow.matchQuery(narrow.filtersOf(key), "");
  node.answers["GET " + (library ? "/api/library/match?" : "/api/tracks/match?") + qs] = { status: 200, body: library ? { tracks, playlists: [] } : tracks };
}

for (const [where, route, key, library] of [["an album", "#/album/Album", "album", false], ["the Tracks tab", "#/library/tracks", "lib", true]] as const) {
  test("under a Liked filter, un-hearting a row on " + where + " takes it out", async () => {
    catalogue(FOUR);
    await go(route);
    await filtered(key, { mark: "liked" }, [A, C], library);
    const before = rows().map((r) => r[1]);
    node.answers["POST /api/marks"] = { status: 200, body: { changed: [C], tracks: [{ ...FOUR[2]!, marks: [] }] } };
    answerFilters(key, [A], library);
    rowOf(C).querySelector(".heart-btn")!.click();
    await drawn();
    assertEquals([before.sort(), rows().map((r) => r[1])], [[A, C], [A]]);
  });

  test("under an energy range, Set energy out of it on " + where + " takes the row out", async () => {
    catalogue(ENERGIES);
    await go(route);
    await filtered(key, { emin: "1", emax: "5" }, [A, B, C, D], library);
    const before = rows().length;
    node.answers["POST /api/energy"] = { status: 200, body: { changed: [A], tracks: [{ ...ENERGIES[0]!, energy: 9 }] } };
    answerFilters(key, [B, C, D], library);
    await core.actions.setEnergy([ENERGIES[0]!], 9, "Delta");
    await drawn();
    assertEquals([before, rows().map((r) => r[1]).includes(A), rows().length], [4, false, 3]);
  });
}

test("the playlist page is read-only: no drag handle, Alt+Down moves nothing, and a swipe to the right queues the line's track last", async () => {
  node.answers["GET /api/playlists/Mix"] = { status: 200, body: MIX };
  node.answers["POST /api/queue"] = { status: 200, body: { queue: [B], previous: [] } };
  await go("#/playlist/Mix");
  const handles = viewRoot.querySelectorAll("ul.trows .handle").length;
  const first = viewRoot.querySelector('li[data-at="0"] .trow')!;
  first.focus();
  doc.animate();
  doc.press("ArrowDown", { altKey: true });
  await drawn();
  const moved = [node.posts().length, rows()];
  const touch = (x: number) => ({ pointerType: "touch", pointerId: 7, clientX: x, clientY: 20 });
  const row = rowOf(B);
  row.pointer("pointerdown", touch(100));
  doc.animate();
  row.pointer("pointermove", touch(150));
  doc.animate();
  row.pointer("pointermove", touch(300));
  doc.animate();
  const hint = row.closest("li")!.querySelector(".swipe")!.textContent;
  row.pointer("pointerup", touch(300));
  await drawn();
  assertEquals(
    [handles, moved, hint, node.posts().map((s) => [s.path, s.body]), rows()],
    [0, [0, [["0", A], ["2", B], ["3", A]]], "Queue last", [["/api/queue", { action: "last", hashes: [B] }]], [["0", A], ["2", B], ["3", A]]],
  );
});

// A type check, made by `just check` (deno check): a pane that takes an owner's actions says the owner's
// mount, or it doesn't type-check; one with none is the pane's own root, which takes no owner's actions.
Deno.test("a pane that takes an owner's actions must say the owner's mount", () => {
  type Own = { readonly type: "own" };
  type Options = import("../static/js/rowPane.ts").PaneOptions<PaneTrack>;
  const bar = () => ({ el: doc.el("div") as unknown as HTMLElement, refresh: () => {} });
  const unowned = (o: Options): import("../static/js/rowPane.ts").Pane<PaneTrack, Own> =>
    // @ts-expect-error: a pane with no mount takes no owner's actions
    rowPane(o, bar);
  // @ts-expect-error: the owner's actions named, and no mount
  const named = (o: Options) => rowPane<PaneTrack, Own>({ ...o }, bar);
  assertEquals([typeof unowned, typeof named], ["function", "function"]);
});


/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The library's Tracks tab (#274 S3.3) on an in-memory page (fakeBrowser.ts) behind a faked node:
// library.ts's route, drawn by router.js, with rowPane.ts's utsikt pane for the rows (libraryTracks.ts),
// narrow.js's bar above them and the bulk bar (rowsAbove.ts) in their root while narrowed. Everything happens through the
// page's own wiring: the router, the player, tracks and marks events, the bar's answers, clicks and keys.
// The rows are found as the library harness (measure/library.ts) finds them.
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
let hash = "#/library/tracks";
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
const router = await import("../static/js/router.js");
const lists = await import("../static/js/lists.js");
const views = await import("../static/js/views.js");
const { placeholderTrack } = await import("../static/js/logic.js");
const { libraryNote } = await import("../static/js/libraryTracks.ts");
core.init();
lists.init();
views.init();
router.route("settings", (root: El) => root.append(doc.el("h1")));
const store = core.store as unknown as {
  nb: Record<string, string>;
  f: Record<string, unknown>;
  sort: { by: string; dir: string };
  order: string[];
  tracks: Map<string, ApiTrack>;
  player: { state: string; now: string | null };
};

/** A track titled `title`, added on day `day` of 2026. */
const track = (h: string, title: string, day: number): ApiTrack => ({ ...placeholderTrack(h), title, artist: "Artist", added: "2026-01-" + String(day).padStart(2, "0") + "T00:00:00Z" });
/** Four tracks: by title A B C D, added newest first D B C A. */
const FOUR = [track(A, "Alpha", 1), track(B, "Bravo", 3), track(C, "Charlie", 2), track(D, "Delta", 4)];

/** The catalogue is `tracks`, said by an event, and drawn. */
async function catalogued(tracks: ApiTrack[]): Promise<void> {
  store.tracks = new Map(tracks.map((t) => [t.hash, t]));
  store.order = tracks.map((t) => t.hash);
  core.emit("tracks");
  await drawn();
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
  router.renderRoute();
  await drawn();
}

/** The rows, as the harness finds them: [place, track] of each. */
const rows = () => viewRoot.querySelectorAll("#view ul.trows li[data-at] .trow[data-mid]").map((r) => [r.closest("li")!.dataset.at, r.dataset.mid]);
const rowOf = (h: string) => viewRoot.querySelector('.trow[data-mid="' + h + '"]')!;
const sortButton = (col: string) => viewRoot.querySelector('[data-col="' + col + '"] button[data-sort]')!;
const note = () => viewRoot.querySelector(".section .empty")?.textContent ?? null;
const bulk = () => viewRoot.querySelector(".bulk");

/**
 * The bar's search: `text` typed into it, the server answering with `matched` (or failing). narrow.js
 * keeps an answer per query for the module's life, so each test searches for a text of its own.
 */
async function searched(text: string, answer: Answer): Promise<void> {
  const path = "/api/library/match?" + new URLSearchParams({ ...(text ? { q: text } : {}), ...(store.f.lib && (store.f.lib as { unanalysed?: boolean }).unanalysed ? { unanalysed: "true" } : {}) });
  node.answers["GET " + path] = answer;
  const before = node.sent.filter((s) => s.path === path).length;
  store.nb.lib = text;
  core.emit("filters", "lib");
  await drawn();
  if (node.sent.filter((s) => s.path === path).length !== before + 1) throw new Error("the tab did not ask the node for " + path);
}

/** The bar's search text taken away, nothing else on: the tab asks nothing and shows every row. */
async function cleared(): Promise<void> {
  store.nb.lib = "";
  core.emit("filters", "lib");
  await drawn();
}

/** Each test starts on a fresh `#/library/tracks`: the four tracks, nothing narrowed, newest first, the player idle. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    core.closeMenu();
    store.nb.lib = "";
    store.f.lib = {}; // every filter at its default (narrow.js filtersOf)
    store.sort = { by: "added", dir: "desc" };
    Object.assign(store.player, { state: "idle", now: null });
    store.tracks = new Map(FOUR.map((t) => [t.hash, t]));
    store.order = FOUR.map((t) => t.hash);
    await go("#/settings");
    await go("#/library/tracks");
    node.sent.splice(0);
    doc.activeElement = null;
    await fn();
  });
}

test("the tab draws the catalogue in the store's sort, a row per track by its place, under a header whose labels sort", () => {
  assertEquals(
    [rows(), sortButton("title").getAttribute("aria-label"), sortButton("added").getAttribute("aria-label"), sortButton("added").getAttribute("data-sort")],
    [[["0", D], ["1", B], ["2", C], ["3", A]], "Title / Artist", "Added, sorted descending", "descending"],
  );
});

test("a click on a column's label sorts by it, and again the other way, saying so in its label", async () => {
  sortButton("title").click();
  await drawn();
  const up = [store.sort, rows().map((r) => r[1]), sortButton("title").getAttribute("aria-label"), sortButton("added").getAttribute("aria-label")];
  sortButton("title").click();
  await drawn();
  assertEquals([up, rows().map((r) => r[1]), sortButton("title").getAttribute("aria-label")], [
    [{ by: "title", dir: "asc" }, [A, B, C, D], "Title / Artist, sorted ascending", "Added"],
    [D, C, B, A],
    "Title / Artist, sorted descending",
  ]);
});

test("a player event changes no node but the rows of what stopped and started playing, and only their class", async () => {
  Object.assign(store.player, { state: "playing", now: A });
  core.emit("player");
  await drawn();
  const changed: El[] = [];
  doc.recorders.add({ target: viewRoot, changed: (n) => void changed.push(n as El) });
  const [list, rowA, rowB] = [viewRoot.querySelector("ul.trows"), rowOf(A), rowOf(B)];
  core.emit("player"); // the same player again
  await drawn();
  const same = changed.splice(0);
  Object.assign(store.player, { now: B });
  core.emit("player");
  await drawn();
  const moved = [...new Set(changed)];
  assertEquals(
    [same, moved.length, moved.includes(rowA) && moved.includes(rowB), rowA.classList.contains("current"), rowB.classList.contains("current")],
    [[], 2, true, false, true],
  );
  // The same nodes: nothing around the rows was built again.
  assertEquals([viewRoot.querySelector("ul.trows") === list, rowOf(A) === rowA, rowOf(B) === rowB], [true, true, true]);
});

test("a search narrows the rows to the server's answer in the sort, with the bulk bar over them and the tabs' counts", async () => {
  await searched("narrows", { status: 200, body: { tracks: [A, B], playlists: [] } });
  assertEquals(
    [rows(), bulk()!.querySelector(".kicker")!.textContent, viewRoot.querySelector(".seg a .n")!.textContent],
    [[["1", B], ["3", A]], "2 tracks match", "2"],
  );
  await cleared();
  assertEquals([rows().length, bulk()], [4, null]);
});

test("a search that matches nothing says so in the rows' place, and with filters on, says the filters do", async () => {
  await searched("nothingatall", { status: 200, body: { tracks: [], playlists: [] } });
  const words = [note(), rows().length, bulk()];
  store.f.lib = { unanalysed: true };
  await searched("nothingfiltered", { status: 200, body: { tracks: [], playlists: [] } });
  assertEquals([words, note()], [
    ["No matchesCheck the spelling, or try another tab: the counts show where your words were found.", 0, null],
    "Nothing matches these filtersTry a wider tempo range or turn on keys that mix well.",
  ]);
});

test("a search that fails shows no rows, never the unnarrowed ones, and says why once: offline, 503, 504 and 502", async () => {
  await searched("failsoffline", "offline");
  const offline = [note(), rows().length, bulk()];
  await searched("fails503", { status: 503, body: {} });
  const busy = note();
  await searched("fails504", { status: 504, body: {} });
  const slow = note();
  await searched("fails502", { status: 502, body: {} });
  assertEquals([offline, busy, slow, note()], [
    ["Search unavailableThe node did not answer. Try again in a moment.", 0, null],
    "Search unavailableThe node can't do that right now. Try again in a moment.",
    "Search unavailableThe node can't do that right now. Try again in a moment.",
    "Search unavailableThe node hit a problem.",
  ]);
});

test("a grid tab draws its notes by the same rule as the Tracks tab: a failed search, then nothing matching", async () => {
  await go("#/library/albums");
  await searched("gridfails", { status: 502, body: {} });
  const failed = note();
  await searched("gridnone", { status: 200, body: { tracks: [], playlists: [] } });
  assertEquals([failed, note()], [
    "Search unavailableThe node hit a problem.",
    "No matchesCheck the spelling, or try another tab: the counts show where your words were found.",
  ]);
});

test("a grid tab keeps the page's scroll for a new catalogue: the grid and its cards stay, nothing is scrolled", async () => {
  await go("#/library/artists");
  const w = (globalThis as unknown as { window: { scrollY: number; scrollTo: (x: number, y: number) => void } }).window;
  const kept = w.scrollTo;
  const scrolls: number[] = [];
  w.scrollTo = (_x, y) => void scrolls.push(y);
  try {
    w.scrollY = 900;
    const grid = viewRoot.querySelector(".grid")!;
    const card = grid.querySelector("a.card")!;
    await catalogued([...FOUR, { ...track("sha256:e", "Echo", 5), artist: "Other" }]);
    const same = [viewRoot.querySelector(".grid") === grid, grid.querySelector("a.card") === card, grid.querySelectorAll("a.card").map((c) => c.querySelector(".t")!.textContent)];
    await searched("gridscroll", { status: 200, body: { tracks: [A], playlists: [] } });
    assertEquals([same, viewRoot.querySelector(".grid") === grid, scrolls, w.scrollY], [[true, true, ["Artist", "Other"]], true, [], 900]);
  } finally {
    w.scrollTo = kept;
    w.scrollY = 0;
  }
});

Deno.test("the library's note: a failed search first, then no catalogue, then nothing shown, the filters' when any are on", () => {
  const shown = { failed: null, catalogue: true, shown: 3, filters: 0 };
  assertEquals(
    [
      libraryNote(shown),
      libraryNote({ ...shown, failed: "The node did not answer. Try again in a moment.", catalogue: false, shown: 0 }),
      libraryNote({ ...shown, catalogue: false, shown: 0, filters: 2 }),
      libraryNote({ ...shown, shown: 0, filters: 2 }),
      libraryNote({ ...shown, shown: 0 }),
    ],
    [
      null,
      ["Search unavailable", "The node did not answer. Try again in a moment."],
      ["No music yet", "Your library is empty or still loading."],
      ["Nothing matches these filters", "Try a wider tempo range or turn on keys that mix well."],
      ["No matches", "Check the spelling, or try another tab: the counts show where your words were found."],
    ],
  );
});

test("with no catalogue the tab says there is no music yet, and draws the rows when the catalogue comes", async () => {
  await catalogued([]);
  const none = note();
  await catalogued(FOUR);
  assertEquals([none, note(), rows().length], ["No music yetYour library is empty or still loading.", null, 4]);
});

test("End on 10,000 rows focuses the last one as the draw creates it, after a gap; Home the first", async () => {
  const many = Array.from({ length: 10000 }, (_, i) => track("sha256:" + i.toString(16).padStart(5, "0"), "Song " + i, 1 + (i % 28)));
  const page = doc.viewport;
  Object.assign(page, { pageHeight: 1e9 });
  page.resize(600);
  try {
    await catalogued(many);
    const first = viewRoot.querySelector('li[data-at="0"] .trow')!;
    first.focus();
    doc.animate();
    doc.press("End");
    doc.animate();
    const last = viewRoot.querySelector('li[data-at="9999"] .trow');
    const drawnAts = viewRoot.querySelectorAll("li[data-at]").map((li) => Number(li.dataset.at));
    const end = [drawnAts.length < 40, drawnAts.at(-1), last !== null && doc.activeElement === last, viewRoot.querySelector(".loadmore")!.textContent];
    doc.press("Home");
    doc.animate();
    assertEquals([end, doc.activeElement === viewRoot.querySelector('li[data-at="0"] .trow')], [[true, 9999, true, "10000 tracks"], true]);
  } finally {
    page.scrollTo(0, 0);
    page.resize(0);
    Object.assign(page, { pageHeight: Infinity });
  }
});

/** Four tracks with every sort key set, A lowest by each, D highest. */
const KEYED = ["a", "b", "c", "d"].map((x, i) => ({
  ...track("sha256:" + x, "Title " + x, i + 1),
  artist: "Artist " + x,
  album: "Album " + x,
  bpm: 100 + i,
  energy: 1 + i,
}));

/** The list sorted by `by` ascending, drawn. */
async function sortedBy(by: string): Promise<void> {
  store.sort = { by, dir: "asc" };
  core.emit("sort");
  await drawn();
}

test("Set energy re-orders a list sorted by energy, and a player event after it still changes no node", async () => {
  await catalogued(KEYED);
  await sortedBy("energy");
  const before = rows().map((r) => r[1]);
  node.answers["POST /api/energy"] = { status: 200, body: { changed: [A], tracks: [{ ...KEYED[0]!, energy: 9 }] } };
  await core.actions.setEnergy([KEYED[0]!], 9, "Title a");
  await drawn();
  const after = rows().map((r) => r[1]);
  const changed: El[] = [];
  doc.recorders.add({ target: viewRoot, changed: (n) => void changed.push(n as El) });
  core.emit("player");
  await drawn();
  assertEquals([before, after, changed], [[A, B, C, D], [B, C, D, A], []]);
});

test("a track the node answers with another value of the sort's key is sorted again, whichever key the list is sorted by", async () => {
  const moved: Record<string, Partial<ApiTrack>> = { title: { title: "Zulu" }, artist: { artist: "Zz" }, album: { album: "Zz" }, bpm: { bpm: 200 }, added: { added: "2027-01-01T00:00:00Z" }, energy: { energy: 10 } };
  const orders: Record<string, unknown> = {};
  for (const [by, change] of Object.entries(moved)) {
    await catalogued(KEYED);
    await sortedBy(by);
    node.answers["POST /api/marks"] = { status: 200, body: { changed: [A], tracks: [{ ...KEYED[0]!, ...change, marks: ["liked"] }] } };
    await core.actions.mark(A, "Title a");
    await drawn();
    orders[by] = rows().map((r) => r[1]);
  }
  assertEquals(orders, Object.fromEntries(Object.keys(moved).map((by) => [by, [B, C, D, A]])));
});

test("a mark that changes no sort key keeps the order and draws only its row again", async () => {
  await catalogued(KEYED);
  await sortedBy("energy");
  const row = rowOf(B);
  const changed: El[] = [];
  doc.recorders.add({ target: viewRoot, changed: (n) => void changed.push(n as El) });
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [B], tracks: [{ ...KEYED[1]!, marks: ["liked"] }] } };
  await core.actions.mark(B, "Title b");
  await drawn();
  assertEquals([rows().map((r) => r[1]), changed.length > 0, changed.every((n) => row.contains(n))], [[A, B, C, D], true, true]);
});

test("a mark repaints the row's heart in place: the same button, pressed", async () => {
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [B], tracks: [{ ...FOUR[1]!, marks: ["liked"] }] } };
  const heart = rowOf(B).querySelector(".heart-btn")!;
  const before = heart.classList.contains("on");
  heart.click();
  await drawn();
  const sent = node.posts().map((s) => [s.path, s.body]);
  assertEquals([before, sent, rowOf(B).querySelector(".heart-btn") === heart, heart.classList.contains("on")], [
    false,
    [["/api/marks", { action: "mark", hashes: [B], mark: "liked" }]],
    true,
    true,
  ]);
});

test("the bulk bar acts on the narrowed rows, in the order they are drawn", async () => {
  await searched("bulk", { status: 200, body: { tracks: [A, D], playlists: [] } });
  node.answers["POST /api/queue"] = { status: 200, body: { queue: [D, A], previous: [] } };
  bulk()!.querySelectorAll("button").find((b) => b.textContent === "Queue last")!.click();
  await drawn();
  assertEquals(node.posts().map((s) => [s.path, s.body]), [["/api/queue", { action: "last", hashes: [D, A] }]]);
});

test("the bulk bar acts on the rows shown when it is pressed: a newer answer's, not the one it was drawn for", async () => {
  await searched("bulknow", { status: 200, body: { tracks: [A, B, D], playlists: [] } });
  const bar = bulk()!;
  await searched("bulklater", { status: 200, body: { tracks: [B], playlists: [] } });
  node.answers["POST /api/queue"] = { status: 200, body: { queue: [B], previous: [] } };
  bulk()!.querySelectorAll("button").find((b) => b.textContent === "Queue next")!.click();
  await drawn();
  assertEquals([bulk() === bar, bulk()!.querySelector(".kicker")!.textContent, node.posts().map((s) => s.body)], [true, "1 track match", [{ action: "next", hashes: [B] }]]);
});

test("a bulk queue button shows it waits while its request is out, and a second press then sends nothing", async () => {
  await searched("bulkbusy", { status: 200, body: { tracks: [A, C], playlists: [] } });
  node.answers["POST /api/queue"] = { status: 200, body: { queue: [C, A], previous: [] } };
  const replace = () => bulk()!.querySelectorAll("button").find((b) => b.textContent === "Replace queue")!;
  replace().click();
  doc.animate();
  const waiting = [replace().getAttribute("aria-busy"), replace().getAttribute("aria-disabled")];
  replace().click();
  await drawn();
  assertEquals([waiting, replace().getAttribute("aria-busy"), node.posts().map((s) => s.body)], [["true", "true"], null, [{ action: "replace", hashes: [C, A] }]]);
});

test("the bulk bar's Add to playlist opens its menu at its button, the playlists by name, and adds the rows shown in their order", async () => {
  (core.store as unknown as { playlists: unknown[] }).playlists = [{ name: "Mix", hashes: [C], unavailable: 0 }, { name: "Calm", hashes: [], unavailable: 0 }];
  await searched("bulkadd", { status: 200, body: { tracks: [D, B], playlists: [] } });
  const button = bulk()!.querySelector('[data-menu="playlist"]')!;
  button.click();
  doc.animate();
  const items = doc.body.querySelectorAll('#overlays [role="menuitem"]');
  node.answers["GET /api/playlists/Mix"] = { status: 200, body: { version: 3, entries: [{ status: "Track", hash: C }] } };
  node.answers["POST /api/playlists/Mix/edit"] = { status: 200, body: { snapshot: { version: 4 }, previous: "C\n", skipped: [] } };
  items.find((b) => b.textContent === "Mix")!.click();
  await drawn();
  const edit = node.posts().find((s) => s.path === "/api/playlists/Mix/edit")!.body as { version: number; ops: { hashes?: string[] }[] };
  assertEquals([button.getAttribute("aria-haspopup"), items.map((b) => b.textContent), edit.version, edit.ops.flatMap((o) => o.hashes ?? [])], ["menu", ["Calm", "Mix"], 3, [D, B]]);
});

test("the bulk bar's Set energy opens its menu at its button, for the rows shown in their order, and sets their energy", async () => {
  await searched("bulkenergy", { status: 200, body: { tracks: [D, B], playlists: [] } });
  const button = bulk()!.querySelector('[data-menu="energy"]')!;
  button.click();
  doc.animate();
  const items = doc.body.querySelectorAll('#overlays [role="menuitem"]');
  node.answers["POST /api/energy"] = { status: 200, body: { changed: [], tracks: [] } };
  items.find((b) => b.textContent.startsWith("Energy 5"))!.click();
  await drawn();
  assertEquals([button.getAttribute("aria-haspopup"), items.length > 9, node.posts().map((s) => [s.path, s.body])], ["menu", true, [["/api/energy", { hashes: [D, B], level: 5 }]]]);
});

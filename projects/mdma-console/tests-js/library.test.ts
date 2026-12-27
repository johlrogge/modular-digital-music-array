/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The library's grid tabs on utsikt (#262 S5.2): library.ts's route drawn by router.js, with
// narrow.js's bar, the tabs and the grid as roots, on an in-memory page (fakeBrowser.ts) behind a
// faked node. Everything happens through the page's own wiring: the router, the player, tracks and
// playlists events, the bar's answers, clicks. The design's refresh paths, one test each: a narrowing
// answer, a catalogue event (the bar left alone while typed in), a playlists event, filters and sort, the
// tabs' counts while narrowed, "Showing 120 of N" and the hint, the new playlist's name kept across
// redraws, and a player event that draws nothing. Only actions.playNow is stubbed for the cards' play.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";
import type { ApiPlaylist, ApiTrack } from "../types/api.d.ts";

const doc = new Browser();
install(doc);
const viewRoot = doc.el("section", { id: "view" });
doc.body.append(
  viewRoot,
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }),
);
let hash = "#/library/albums";
(globalThis as Record<string, unknown>).location = {
  get hash() {
    return hash;
  },
  set hash(to: string) {
    hash = to;
  },
};

const node = fakeNode({});
const core = await import("../static/js/core.js");
const layer = await import("../static/js/overlays.ts");
const router = await import("../static/js/router.js");
const lists = await import("../static/js/lists.js");
const views = await import("../static/js/views.js");
const { placeholderTrack } = await import("../static/js/logic.js");
const { GRID_LIMIT, libraryShown } = await import("../static/js/library.ts");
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
  playlists: ApiPlaylist[];
  player: { state: string; now: string | null };
};

/** What actions.playNow was given: the hashes its set queues, and the subject. */
const played: { hashes: string[]; subject: string }[] = [];
const realPlayNow = core.actions.playNow;
core.actions.playNow = (
  set: (action: string) => [string, { hashes: string[] }],
  subject: string,
) => {
  played.push({ hashes: set("now")[1].hashes, subject });
  return Promise.resolve(true);
};

/** The track `h` on `album` by `artist`. */
const track = (h: string, album: string, artist: string): ApiTrack => ({
  ...placeholderTrack(h),
  title: "Song " + h.slice(-1),
  album,
  artist,
  added: "2026-01-01T00:00:00Z",
  marks: [],
});
const A = "sha256:a", B = "sha256:b", C = "sha256:c", D = "sha256:d";
/** Three albums by two artists: Blue (Ann: a, b), Green (Bo: c), Red (Ann: d). */
const TRACKS = [
  track(A, "Blue", "Ann"),
  track(B, "Blue", "Ann"),
  track(C, "Green", "Bo"),
  track(D, "Red", "Ann"),
];
const PLAYLISTS: ApiPlaylist[] = [
  { name: "Mix", hashes: [A, C], unavailable: 0 } as ApiPlaylist,
  { name: "Calm", hashes: [D], unavailable: 0 } as ApiPlaylist,
];

/** What the page has to do settled, and its frames drawn. */
async function drawn(): Promise<void> {
  await settle();
  doc.animate();
  doc.tick();
  doc.animate();
}

async function go(to: string): Promise<void> {
  hash = to;
  router.renderRoute();
  await drawn();
}

/** The catalogue is `tracks`, said by an event, and drawn. */
async function catalogued(tracks: ApiTrack[]): Promise<void> {
  store.tracks = new Map(tracks.map((t) => [t.hash, t]));
  store.order = tracks.map((t) => t.hash);
  core.emit("tracks");
  await drawn();
}

/** The bar's search: `text` typed into it, the server answering `answer`. narrow.js keeps an answer per query, so each test searches for a text of its own. */
async function searched(text: string, answer: Answer): Promise<void> {
  const path = "/api/library/match?" + new URLSearchParams({ q: text });
  node.answers["GET " + path] = answer;
  store.nb.lib = text;
  core.emit("filters", "lib");
  await drawn();
  if (!node.sent.some((s) => s.path === path)) {
    throw new Error("the tab did not ask the node for " + path);
  }
}

const cards = () => viewRoot.querySelectorAll("#view .grid a.card");
const names = () => cards().map((c) => c.querySelector(".t")!.textContent);
const metas = () => cards().map((c) => c.querySelector(".m")!.textContent);
const tabCounts = () =>
  viewRoot.querySelectorAll(".seg a").map((b) => {
    const n = b.querySelector(".n")?.textContent ?? null;
    return [
      b.textContent.slice(0, b.textContent.length - (n ?? "").length),
      n,
      b.getAttribute("href"),
      b.getAttribute("aria-current"),
    ];
  });
const input = () => viewRoot.querySelector('#view input[type="search"]')!;

/** How many times anything under `#view` changes while `fn` runs. */
function changesDuring(fn: () => void): number {
  let n = 0;
  const watch = { target: viewRoot, changed: () => void n++ };
  doc.recorders.add(watch);
  try {
    fn();
  } finally {
    doc.recorders.delete(watch);
  }
  return n;
}

/** Each test starts on a fresh `#/library/albums`: the four tracks and two playlists, nothing narrowed, the player idle. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    layer.closeMenu();
    doc.recorders.clear();
    store.nb.lib = "";
    store.f.lib = {};
    store.sort = { by: "added", dir: "desc" };
    Object.assign(store.player, { state: "idle", now: null });
    store.tracks = new Map(TRACKS.map((t) => [t.hash, t]));
    store.order = TRACKS.map((t) => t.hash);
    store.playlists = PLAYLISTS;
    played.length = 0;
    await go("#/settings");
    await go("#/library/albums");
    node.sent.splice(0);
    doc.activeElement = null;
    await fn();
  });
}

test("the Albums tab draws a card per album, sorted, the artist under the name, the tabs with no counts", () => {
  assertEquals([names(), metas()], [["Blue", "Green", "Red"], [
    "Ann",
    "Bo",
    "Ann",
  ]]);
  assertEquals(tabCounts(), [
    ["Tracks", null, "#/library/tracks", null],
    ["Albums", null, "#/library/albums", "page"],
    ["Artists", null, "#/library/artists", null],
    ["Playlists", null, "#/library/playlists", null],
  ]);
  assertEquals(cards().map((c) => c.parent!.getAttribute("class")), [
    "grid",
    "grid",
    "grid",
  ]);
});

test("a narrowing answer narrows the grid and keeps the cards it still shows; the tabs count every tab while narrowed", async () => {
  const red = cards()[2]!;
  await searched("narrowann", {
    status: 200,
    body: { tracks: [A, D], playlists: ["Calm"] },
  });
  assertEquals([names(), cards()[1] === red], [["Blue", "Red"], true]);
  assertEquals(tabCounts().map((t) => t[1]), ["2", "2", "1", "2"]);
  store.nb.lib = "";
  core.emit("filters", "lib");
  await drawn();
  assertEquals([names(), tabCounts().map((t) => t[1])], [[
    "Blue",
    "Green",
    "Red",
  ], [null, null, null, null]]);
});

test("a catalogue event draws the grid anew from the new catalogue, and leaves the bar alone while it is typed in", async () => {
  const field = input();
  field.focus();
  field.value = "typing";
  await catalogued([...TRACKS, track("sha256:e", "Amber", "Cy")]);
  assertEquals([
    names(),
    input() === field,
    field.value,
    doc.activeElement === field,
  ], [["Amber", "Blue", "Green", "Red"], true, "typing", true]);
  // Not typed in: the bar is drawn anew from the store (its placeholder counts the albums, its text is the
  // kept one), in the same field: the bar is a root (#262 S5.3a), which keeps its nodes.
  doc.activeElement = null;
  await catalogued(TRACKS);
  assertEquals([
    names(),
    input() === field,
    field.value,
    input().getAttribute("placeholder"),
  ], [["Blue", "Green", "Red"], true, "", "Filter 3 albums"]);
});

test("a playlists event takes a renamed playlist's card along, and a deleted one's away", async () => {
  await go("#/library/playlists");
  const mix = cards().find((c) => c.querySelector(".t")!.textContent === "Mix")!;
  assertEquals(names(), ["Calm", "Mix"]);
  store.playlists = [{ ...PLAYLISTS[0]!, hashes: [A, B, C] } as ApiPlaylist];
  core.emit("playlists");
  await drawn();
  assertEquals([names(), metas(), cards()[0] === mix], [
    ["Mix"],
    ["3 songs"],
    true,
  ]);
  store.playlists = [{ ...PLAYLISTS[0]!, name: "Mixed" } as ApiPlaylist];
  core.emit("playlists");
  await drawn();
  assertEquals([names(), cards()[0]!.getAttribute("href")], [
    ["Mixed"],
    "#/playlist/Mixed",
  ]);
});

test("filters ask again and say which albums show; a sort, which a grid doesn't follow, asks nothing and draws nothing", async () => {
  const path = "/api/library/match?unanalysed=true";
  node.answers["GET " + path] = {
    status: 200,
    body: { tracks: [C], playlists: [] },
  };
  store.f.lib = { unanalysed: true };
  core.emit("filters", "lib");
  await drawn();
  const hint = viewRoot.querySelectorAll("#view .hint").map((e) => e.textContent);
  assertEquals([names(), node.sent.map((s) => s.path), hint], [["Green"], [
    path,
  ], ["Showing albums with at least one matching track"]]);
  node.sent.splice(0);
  const changes = changesDuring(() => {
    store.sort = { by: "title", dir: "asc" };
    core.emit("sort");
  });
  await drawn();
  assertEquals([changes, node.sent.length, names()], [0, 0, ["Green"]]);
});

test("the bar's Filters button opens the sheet; Show results keeps the library's filters and narrows the grid, the focus back on the button (#262 S5.3b)", async () => {
  const path = "/api/library/match?mark=liked";
  node.answers["GET " + path] = { status: 200, body: { tracks: [D], playlists: [] } };
  const badge = viewRoot.querySelector(".filters-btn")!;
  badge.focus();
  badge.click();
  await drawn();
  const opened = doc.querySelector("#overlays #fsheet") !== null;
  doc.querySelectorAll("#overlays #f-mark button").find((b) => b.textContent === "Liked")!.click();
  doc.querySelector("#overlays #f-apply")!.click();
  await drawn();
  assertEquals(
    [opened, doc.querySelector("#overlays #fsheet"), (store.f.lib as { mark: string }).mark, names(), node.sent.map((s) => s.path), badge.querySelector(".badge")?.textContent, doc.activeElement === badge],
    [true, null, "liked", ["Red"], [path], "1", true],
  );
});

test("Home's search link (#/library/tracks?focus) puts the focus in the bar's field once its frames are drawn, with no timer", async () => {
  await go("#/library/tracks?focus");
  assertEquals([input().getAttribute("placeholder"), doc.activeElement === input()], ["Filter 4 tracks", true]);
});

test("a narrowing that matches nothing says so in the grid's place, and a failure says why", async () => {
  await searched("gridnothing", {
    status: 200,
    body: { tracks: [], playlists: [] },
  });
  const none = [
    cards().length,
    viewRoot.querySelector(".lib-region .empty")!.textContent,
  ];
  await searched("gridbroke", { status: 502, body: {} });
  assertEquals([
    none,
    cards().length,
    viewRoot.querySelector(".lib-region .empty")!.textContent,
  ], [
    [
      0,
      "No matchesCheck the spelling, or try another tab: the counts show where your words were found.",
    ],
    0,
    "Search unavailableThe node hit a problem.",
  ]);
});

test("a grid shows at most 120 cards and says how many there are, and none of that when narrowed to fewer", async () => {
  const many = Array.from(
    { length: 130 },
    (_, i) =>
      track(
        "sha256:" + i.toString(16).padStart(3, "0"),
        "Album " + String(i).padStart(3, "0"),
        "Ann",
      ),
  );
  await catalogued(many);
  const shown = [
    cards().length,
    names()[0],
    names().at(-1),
    viewRoot.querySelector(".lib-region .loadmore")!.textContent,
  ];
  await searched("onealbum", {
    status: 200,
    body: { tracks: [many[5]!.hash], playlists: [] },
  });
  assertEquals([shown, names(), viewRoot.querySelector(".loadmore")], [
    [
      GRID_LIMIT,
      "Album 000",
      "Album 119",
      "Showing 120 of 130 · narrow to find more",
    ],
    ["Album 005"],
    null,
  ]);
});

test("a player event draws nothing in the page and asks for no frame: the cards and the focus stay", async () => {
  const blue = cards()[0]!;
  blue.focus();
  const changes = changesDuring(() => {
    core.applyPlayer({ state: "playing", now: A, queue: [B] });
    core.emit("player");
  });
  assertEquals([changes, doc.animations.length], [0, 0]);
  await drawn();
  assertEquals([cards()[0] === blue, doc.activeElement === blue], [true, true]);
});

test("a tab is a link to its tab, left to the browser to follow, and keeps the focus across an answer", async () => {
  const artists = viewRoot.querySelectorAll(".seg a")[2]!;
  artists.focus();
  await searched("tabfocus", {
    status: 200,
    body: { tracks: [A], playlists: [] },
  });
  assertEquals([
    viewRoot.querySelectorAll(".seg a")[2] === artists,
    doc.activeElement === artists,
  ], [true, true]);
  const click = artists.click();
  await drawn();
  // The browser follows the link: the page neither stops the click nor moves the address itself.
  assertEquals([artists.getAttribute("href"), click.defaultPrevented, hash], ["#/library/artists", false, "#/library/albums"]);
});

test("the Artists tab draws an artist's card with how many albums, round; its play plays the artist's tracks as they are when pressed", async () => {
  await go("#/library/artists");
  assertEquals([
    names(),
    metas(),
    cards()[0]!.querySelector(".art")!.getAttribute("class"),
    tabCounts().map((t) => t[3]),
  ], [["Ann", "Bo"], ["2 albums", "1 album"], "art round", [null, null, "page", null]]);
  // A track the store gained after the draw, with no event: the press reads the store as it is.
  store.tracks.set("sha256:e", track("sha256:e", "Gold", "Ann"));
  store.order = [...store.order, "sha256:e"];
  const click = cards()[0]!.querySelector(".play-fab")!.click();
  await drawn();
  assertEquals([played, click.defaultPrevented], [[{
    hashes: [A, B, D, "sha256:e"],
    subject: "Ann",
  }], true]);
});

test("on the Playlists tab the name of a new playlist being typed survives a playlists event and a narrowing answer", async () => {
  await go("#/library/playlists");
  viewRoot.querySelectorAll(".newpl-bar button").find((b) => b.textContent === "New playlist")!.click();
  doc.animate();
  doc.body.querySelectorAll('#overlays [role="menuitem"]').find((b) => b.textContent.includes("Empty playlist"))!.click();
  await drawn();
  const field = viewRoot.querySelector(".newpl-bar input.newpl")!;
  field.value = "Road trip";
  store.playlists = [
    ...PLAYLISTS,
    { name: "Late", hashes: [B], unavailable: 0 } as ApiPlaylist,
  ];
  core.emit("playlists");
  await drawn();
  await searched("newplkeep", {
    status: 200,
    body: { tracks: [B], playlists: ["Late"] },
  });
  assertEquals([
    viewRoot.querySelector(".newpl-bar input.newpl") === field,
    field.value,
    names(),
  ], [true, "Road trip", ["Late"]]);
});

test("the new-playlist bar is a root: New playlist says whether the name's field is open, the field sits in the bar's row, and Esc gives the focus back", async () => {
  await go("#/library/playlists");
  const bar = viewRoot.querySelector(".newpl-bar")!;
  const opener = () => bar.querySelectorAll("button").find((b) => b.textContent === "New playlist")!;
  const before = [opener().getAttribute("aria-expanded"), bar.querySelector('a[href="#/bin"]')!.getAttribute("class")];
  opener().click();
  doc.animate();
  doc.body.querySelectorAll('#overlays [role="menuitem"]').find((b) => b.textContent.includes("Empty playlist"))!.click();
  await drawn();
  const field = bar.querySelector("input.newpl")!;
  const open = [opener().getAttribute("aria-expanded"), doc.activeElement === field, field.getAttribute("pattern")];
  doc.press("Escape");
  await drawn();
  assertEquals([before, open, bar.querySelector("input.newpl"), opener().getAttribute("aria-expanded"), doc.activeElement === opener()], [
    ["false", "btn ghost"],
    ["true", true, "[A-Za-z0-9_\\-]+"],
    null,
    "false",
    true,
  ]);
});

test("leaving the Playlists tab with the name's field open closes it", async () => {
  await go("#/library/playlists");
  viewRoot.querySelectorAll(".newpl-bar button").find((b) => b.textContent === "New playlist")!.click();
  doc.animate();
  doc.body.querySelectorAll('#overlays [role="menuitem"]').find((b) => b.textContent.includes("Empty playlist"))!.click();
  await drawn();
  const field = viewRoot.querySelector("input.newpl")!;
  field.type("Half");
  await go("#/library/albums");
  assertEquals([field.parent, viewRoot.querySelector("input.newpl")], [null, null]);
});

Deno.test("libraryShown works an answer out once: the counts while narrowed, a grid tab's cards, its note; the Tracks tab unnarrowed asks no work", () => {
  const library = {
    tracks: TRACKS,
    byHash: new Map(TRACKS.map((t) => [t.hash, t])),
    playlists: PLAYLISTS,
  };
  const ctx = (narrowed: boolean) => ({
    text: narrowed ? "x" : "",
    f: {},
    nFilters: 0,
    narrowed,
  });
  const matched = {
    kind: "matched" as const,
    data: { tracks: new Set([C]), playlists: new Set<string>() },
  };
  const all = { kind: "all" as const };
  const albums = libraryShown(matched, ctx(true), library, "albums");
  assertEquals([
    albums.counts,
    albums.grid!.items.map((a) => a.name),
    albums.grid!.total,
    albums.grid!.note,
  ], [{ tracks: 1, albums: 1, artists: 1, playlists: 1 }, ["Green"], 1, null]);
  assertEquals(libraryShown(all, ctx(false), library, "tracks"), {
    counts: null,
    grid: null,
  });
  const playlists = libraryShown(all, ctx(false), library, "playlists");
  assertEquals([playlists.counts, playlists.grid!.items.map((p) => p.name)], [
    null,
    ["Calm", "Mix"],
  ]);
  const failed = libraryShown(
    { kind: "failed", error: new TypeError("offline") },
    ctx(true),
    library,
    "artists",
  );
  assertEquals([failed.counts, failed.grid!.items, failed.grid!.note![0]], [
    { tracks: 0, albums: 0, artists: 0, playlists: 0 },
    [],
    "Search unavailable",
  ]);
});

Deno.test("leaving the library lets go of its events and draws nothing after", async () => {
  core.actions.playNow = realPlayNow;
  await go("#/settings");
  const idle = core.registrations().listeners;
  await go("#/library/albums");
  const up = core.registrations().listeners;
  await go("#/settings");
  const changes = changesDuring(() => {
    core.emit("tracks");
    core.emit("playlists");
    doc.animate();
  });
  assertEquals([up > idle, core.registrations().listeners, changes], [
    true,
    idle,
    0,
  ]);
});

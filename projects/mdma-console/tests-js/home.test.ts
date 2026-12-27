/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Home on utsikt (#262 S5.1): home.ts's page drawn by router.js, with core.js's store and events,
// on an in-memory page (fakeBrowser.ts). Only actions.playNow is stubbed: it records what it was given.
// The parity tests compare the utsikt cards, tiles and page with lists.js's cards and views.js viewHome's
// page as they were drawn at develop aa930eef, frozen once (fixtures/dom_cards.json). The approved
// differences: utsikt's buttons say type="button" (a button outside a form already is), the head's h1 is
// out of the focus order (utsikt's h1 takes no tabindex; nothing focused Home's), and the inline styles
// the DOM carried are app.css rules (.card, .quick a, .hello).
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { differences, type Shape, shape } from "./shape.ts";
import { renderer } from "../static/js/ui/reconcile.ts";
import { handFrames } from "./handFrames.ts";
import type { HostElement } from "../static/js/ui/reconcile.ts";
import frozen from "./fixtures/dom_cards.json" with { type: "json" };
import type { ApiPlaylist, ApiTrack } from "../types/api.d.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
const view = doc.el("section", { id: "view" });
doc.body.append(view, doc.el("div", { id: "app", "data-node": "mdma-stage2" }), doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })));
let hash = "#/home";
g.location = { get hash() { return hash; }, set hash(h: string) { hash = h; } };

const core = await import("../static/js/core.js");
const router = await import("../static/js/router.js");
const lists = await import("../static/js/lists.js");
const views = await import("../static/js/views.js");
const { groupAlbums, groupArtists } = await import("../static/js/logic.js");
const { albumCard, artistCard, cardActs, libraryNow, playlistCard, playlistTile } = await import("../static/js/listViews.ts");
const { homePage } = await import("../static/js/home.ts");
core.init();
lists.init();
views.init();
router.route("elsewhere", () => {});

const TRACKS = frozen.tracks as ApiTrack[];
const PLAYLISTS = frozen.playlists as ApiPlaylist[];
const store = core.store as unknown as { tracks: Map<string, ApiTrack>; order: string[]; playlists: ApiPlaylist[] };

function setLibrary(tracks: ApiTrack[], playlists: ApiPlaylist[]): void {
  store.tracks = new Map(tracks.map((t) => [t.hash, t]));
  store.order = tracks.map((t) => t.hash);
  store.playlists = playlists;
}

/** What actions.playNow was given: the hashes its set queues, and the subject. */
const played: { hashes: string[]; subject: string }[] = [];
core.actions.playNow = (set: (action: string) => [string, { hashes: string[] }], subject: string) => {
  played.push({ hashes: set("now")[1].hashes, subject });
  return Promise.resolve(true);
};

/** Shows `to` as the router does, at 09:00 (the frozen page's hour), and draws. */
function show(to = "#/home"): void {
  const hours = Date.prototype.getHours;
  Date.prototype.getHours = () => 9;
  try {
    hash = to;
    router.renderRoute();
  } finally {
    Date.prototype.getHours = hours;
  }
  doc.animate();
}

const isEl = (n: unknown): n is El => n instanceof Object && "tag" in (n as object) && typeof (n as El).tag === "string";
/** The page's three hosts: the head, the plugins' group, the home root. */
const hosts = () => view.children.filter(isEl);
/** The head's and the home root's elements, as the DOM page had them side by side. */
const pageEls = () => {
  const [head, , home] = hosts();
  return [...head!.children, ...home!.children].filter(isEl);
};
const cards = (title: string) => {
  const section = view.querySelectorAll(".section").find((s) => s.querySelector("h2")!.textContent.startsWith(title));
  return section ? section.querySelectorAll("a.card") : [];
};
const names = (els: El[]) => els.map((e) => e.querySelector(".t")!.textContent);
const tiles = () => view.querySelectorAll(".quick > a").map((a) => a.querySelector("span")!.textContent);
/** How many times anything under `#view` changes while `fn` runs. */
function changesDuring(fn: () => void): number {
  let n = 0;
  const watch = { target: view, changed: () => void n++ };
  doc.recorders.add(watch);
  try {
    fn();
  } finally {
    doc.recorders.delete(watch);
  }
  return n;
}

/** The DOM's shape with the approved differences: a button says its type, the head's h1 has no tabindex. */
function approved(s: Shape): Shape {
  const { tabindex: _t, ...rest } = s.attrs;
  const attrs = s.tag === "button" ? { ...s.attrs, type: "button" } : s.tag === "h1" ? rest : s.attrs;
  return { ...s, attrs: Object.fromEntries(Object.entries(attrs).sort(([a], [b]) => a.localeCompare(b))), kids: s.kids.map(approved) };
}

/** Every element with an inline style under `els`. */
const styled = (els: El[]) => els.flatMap((e) => [e, ...e.querySelectorAll("div,a,span,img,button,svg,h1,h2,p")]).filter((e) => e.getAttribute("style") !== null);

type Frozen = { shape: Shape; styles: string[] };
type FrozenPage = { shape: Shape[]; styles: string[] };
const frozenCards = frozen.cards as unknown as Record<string, Frozen>;
const frozenTiles = frozen.tiles as unknown as Record<string, Frozen>;
const frozenPages = frozen.pages as unknown as Record<string, FrozenPage>;

/* ------------------------------------------------------------ parity with the frozen DOM */

Deno.test("home parity: the cards and tiles are lists.js's, but the approved differences", () => {
  const library = { tracks: TRACKS, byHash: new Map(TRACKS.map((t) => [t.hash, t])), playlists: PLAYLISTS };
  const acts = cardActs([]);
  const album = (name: string) => groupAlbums(TRACKS).find((a: { name: string }) => a.name === name)!;
  const pl = (name: string) => PLAYLISTS.find((p) => p.name === name)!;
  const ann = groupArtists(TRACKS).find((a: { name: string }) => a.name === "Ann")!;
  const drawn: Record<string, unknown> = {
    "an album with a cover": albumCard(album("Blue"), acts),
    "an album without a cover or an artist": albumCard(album("Green"), acts),
    "a playlist of four albums' covers (a mosaic), one line unavailable": playlistCard(pl("Mix"), library, acts),
    "a playlist with no cover": playlistCard(pl("Solo"), library, acts),
    "a playlist with one cover": playlistCard(pl("One"), library, acts),
    "an artist": artistCard(ann, acts),
    "a playlist tile on Home (a mosaic)": playlistTile(pl("Mix"), library, acts),
    "a playlist tile on Home, one cover": playlistTile(pl("One"), library, acts),
    "a playlist tile in the rail (one cover, never a mosaic)": playlistTile(pl("Mix"), library, acts, { mosaic: false }),
  };
  const all = { ...frozenCards, ...frozenTiles };
  assertEquals(Object.keys(drawn).sort(), Object.keys(all).sort());
  for (const [name, card] of Object.entries(drawn)) {
    const box = doc.el("div");
    renderer(box, doc, () => {})([card as Any]);
    const el = box.children.filter(isEl);
    assertEquals([name, differences(el.map(shape), [approved(all[name]!.shape)])], [name, []]);
    assertEquals([name, styled(el).map((e) => e.tag)], [name, []]);
  }
  // What the CSS now does: the DOM cards and Home's tiles carried it inline.
  assertEquals(
    [...new Set(Object.values(all).flatMap((c) => c.styles))].sort(),
    ["a text-decoration:none;color:inherit", "a.card text-decoration:none;color:inherit"],
  );
});

for (const [name, tracks, playlists] of [
  ["an empty library", [], []],
  ["albums and playlists", TRACKS, PLAYLISTS],
  ["albums and no playlists", TRACKS, []],
] as const) {
  Deno.test("home parity: the page is viewHome's, but the approved differences: " + name, () => {
    setLibrary([...tracks], [...playlists]);
    show();
    assertEquals(differences(pageEls().map(shape), frozenPages[name]!.shape.map(approved)), []);
    assertEquals(styled(pageEls()).map((e) => e.tag), []);
    show("#/elsewhere");
  });
}

Deno.test("home parity: the DOM page's inline styles are the ones app.css took over", () => {
  assertEquals([...new Set(frozenPages["albums and playlists"]!.styles)].sort(), [
    "a text-decoration:none;color:inherit",
    "a.card text-decoration:none;color:inherit",
    "div.quick.hello margin-top:var(--s-4)",
  ]);
});

/* ------------------------------------------------------------ what follows what */

Deno.test("home: the catalogue arriving after the page is up fills it: the empty hero, then the albums and playlists", () => {
  setLibrary([], []);
  show();
  assertEquals([view.querySelectorAll(".hero-empty").length, cards("Recently added").length], [1, 0]);
  setLibrary(TRACKS, []);
  core.emit("tracks");
  doc.animate();
  assertEquals([view.querySelectorAll(".hero-empty").length, names(cards("Recently added"))], [0, ["Pink", "Gold", "Green", "Red", "Blue"]]);
  store.playlists = PLAYLISTS;
  core.emit("playlists");
  doc.animate();
  assertEquals(differences(pageEls().map(shape), frozenPages["albums and playlists"]!.shape.map(approved)), []);
  show("#/elsewhere");
});

Deno.test("home: a playlists event takes a renamed playlist's tile and card along, and a deleted one's away", () => {
  setLibrary(TRACKS, PLAYLISTS);
  show();
  assertEquals([tiles().slice(0, 3), names(cards("Your playlists"))], [["Mix", "Solo", "One"], ["Mix", "Solo", "One"]]);
  store.playlists = [{ ...PLAYLISTS[0]!, name: "Mixed" }, PLAYLISTS[2]!];
  core.emit("playlists");
  doc.animate();
  assertEquals([tiles().slice(0, 2), names(cards("Your playlists"))], [["Mixed", "One"], ["Mixed", "One"]]);
  assertEquals(view.querySelector('a.card[href="#/playlist/Mixed"]') !== null, true);
  store.playlists = [];
  core.emit("playlists");
  doc.animate();
  assertEquals([cards("Your playlists").length, tiles()], [0, ["Pink", "Gold", "Green", "Red"]]);
  show("#/elsewhere");
});

Deno.test("home: a player event changes no node, and Recently added keeps its sideways scroll", () => {
  setLibrary(TRACKS, PLAYLISTS);
  show();
  const row = cards("Recently added")[0]!.parentElement!;
  row.scrollLeft = 120;
  const before = cards("Recently added");
  const changes = changesDuring(() => {
    core.applyPlayer({ state: "playing", now: "sha256:a", queue: ["sha256:b"] });
    core.emit("player");
  });
  assertEquals([changes, doc.animations.length], [0, 0]);
  doc.animate();
  const after = cards("Recently added");
  assertEquals([after.every((c, i) => c === before[i]), row.isConnected, row.scrollLeft], [true, true, 120]);
  show("#/elsewhere");
});

Deno.test("home: the focus on a card stays on it when a tracks event brings a newer album before it", () => {
  setLibrary(TRACKS, PLAYLISTS);
  show();
  const red = view.querySelector('.row-scroll a.card[href="#/album/Red"]')!;
  red.focus();
  const row = red.parentElement!;
  row.scrollLeft = 80;
  setLibrary([...TRACKS, { ...TRACKS[0]!, hash: "sha256:new", album: "Teal", cover_url: null, added: "2026-12-20T00:00:00Z" }], PLAYLISTS);
  core.emit("tracks");
  doc.animate();
  assertEquals(names(cards("Recently added")), ["Teal", "Pink", "Gold", "Green", "Red", "Blue"]);
  assertEquals([doc.activeElement === red, red.isConnected, row.scrollLeft], [true, true, 80]);
  show("#/elsewhere");
});

Deno.test("home: a card's play plays the tracks as they are when it is pressed, and does not follow the link", () => {
  setLibrary(TRACKS, PLAYLISTS);
  show();
  played.length = 0;
  // The store changes after the draw, with no event yet: the press reads it as it is now.
  store.playlists = [{ ...PLAYLISTS[0]!, hashes: ["sha256:f", "sha256:e"] }, ...PLAYLISTS.slice(1)];
  const extra = { ...TRACKS[0]!, hash: "sha256:a2", title: "Song z" };
  setLibrary([...TRACKS, extra], store.playlists);
  const mix = view.querySelector('a.card[href="#/playlist/Mix"] .play-fab')!;
  const blue = view.querySelector('.row-scroll a.card[href="#/album/Blue"] .play-fab')!;
  const clicks = [mix.click(), blue.click()];
  doc.animate();
  assertEquals(played, [
    { hashes: ["sha256:f", "sha256:e"], subject: "Mix" },
    { hashes: ["sha256:a", "sha256:b", "sha256:a2"], subject: "Blue" },
  ]);
  assertEquals(clicks.map((e) => e.defaultPrevented), [true, true]);
  show("#/elsewhere");
});

Deno.test("home: a cover that fails to load leaves its placeholder; a mosaic's other cells keep their places", () => {
  setLibrary(TRACKS, PLAYLISTS);
  show();
  const sleeve = () => view.querySelector('a.card[href="#/playlist/Mix"] .art')!;
  const red = sleeve().querySelectorAll("img").find((i) => i.getAttribute("src") === "/covers/r")!;
  red.fire("error");
  doc.animate();
  assertEquals([sleeve().getAttribute("class"), sleeve().querySelectorAll("img").map((i) => i.getAttribute("class") + " " + i.getAttribute("src"))], [
    "art mosaic",
    ["q1 /covers/b1", "q3 /covers/g", "q4 /covers/p"],
  ]);
  // Every sleeve of that cover shows its placeholder: Red's card and tile too.
  assertEquals(view.querySelectorAll('img[src="/covers/r"]').length, 0);
  show("#/elsewhere");
});

Deno.test("home: the plugins' group is a part between the head and the home root; a redraw leaves it, leaving Home stops it", () => {
  setLibrary(TRACKS, PLAYLISTS);
  // Through the router, before navUi.ts's init (no plugins): the group's host is there, and empty.
  show();
  assertEquals([hosts().length, hosts()[1]!.children.length], [3, 0]);
  show("#/elsewhere");
  const host = doc.el("div");
  doc.body.append(host);
  const draws: (() => void)[] = [];
  const draw = () => {
    while (draws.length) draws.splice(0).forEach((d) => d());
    doc.animate();
  };
  const group = doc.el("section", { class: "nav-group phone-only" });
  let stopped = 0;
  const stop = homePage(host as unknown as HostElement, {
    doc,
    frames: handFrames(doc, (d) => draws.push(d)),
    report: (e) => {
      throw e;
    },
    now: () => new Date(2026, 11, 27, 9, 0, 0, 0),
    later: () => () => {},
    node: "mdma-stage2",
    library: libraryNow,
    listen: core.on,
    nav: (h) => {
      h.insertBefore(group as unknown as HostElement, null);
      return () => void stopped++;
    },
  });
  draw();
  const [head, nav, home] = host.children.filter(isEl);
  assertEquals([nav!.children.filter(isEl)[0] === group, head!.querySelector(".topbar h1")!.textContent, home!.children.filter(isEl)[0]!.getAttribute("class")], [true, "Good morning", "home-search"]);
  core.emit("tracks");
  core.emit("playlists");
  draw();
  assertEquals([nav!.children.filter(isEl)[0] === group, stopped], [true, 0]);
  stop();
  assertEquals(stopped, 1);
  host.remove();
});

Deno.test("home: leaving lets go of what it heard, and draws nothing after", () => {
  setLibrary(TRACKS, PLAYLISTS);
  show("#/elsewhere");
  const idle = core.registrations().listeners;
  show();
  assertEquals(core.registrations().listeners, idle + 2);
  show("#/elsewhere");
  assertEquals(core.registrations().listeners, idle);
  const changes = changesDuring(() => {
    core.emit("tracks");
    doc.animate();
  });
  assertEquals([changes, view.children.length], [0, 0]);
});

Deno.test("home: the greeting follows the clock: read again at each hour's turn, drawn again only when its words change", () => {
  const host = doc.el("div");
  doc.body.append(host);
  const draws: (() => void)[] = [];
  const draw = () => draws.splice(0).forEach((d) => d());
  let now = new Date(2026, 11, 27, 11, 30, 0, 0);
  const timers: { ms: number; then: () => void; cancelled: boolean }[] = [];
  const stop = homePage(host as unknown as HostElement, {
    doc,
    frames: handFrames(doc, (d) => draws.push(d)),
    report: (e) => {
      throw e;
    },
    now: () => now,
    later: (ms, then) => {
      const timer = { ms, then, cancelled: false };
      timers.push(timer);
      return () => void (timer.cancelled = true);
    },
    node: "mdma-stage2",
    library: () => ({ tracks: [], byHash: new Map(), playlists: [] }),
    listen: () => () => {},
    nav: () => {},
  });
  draw();
  const h1 = () => host.querySelector(".topbar h1")!;
  const head = h1();
  const morning = [head.textContent, timers.map((t) => t.ms)];
  now = new Date(2026, 11, 27, 12, 0, 0, 0);
  timers.at(-1)!.then();
  draw();
  const noon = [h1().textContent, h1() === head, timers.map((t) => t.ms)];
  now = new Date(2026, 11, 27, 13, 0, 0, 0);
  let changes = 0;
  const watch = { target: host, changed: () => void changes++ };
  doc.recorders.add(watch);
  timers.at(-1)!.then();
  draw();
  doc.recorders.delete(watch);
  stop();
  assertEquals([morning, noon, changes, timers.map((t) => t.cancelled)], [
    ["Good morning", [30 * 60 * 1000]],
    ["Good afternoon", true, [30 * 60 * 1000, 3600 * 1000]],
    0,
    [false, false, true],
  ]);
});

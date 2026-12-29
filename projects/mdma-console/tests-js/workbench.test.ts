/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The playlist workbench (workbench.js) on an in-memory page (fakeBrowser.ts) behind a faked node, through
// the page's own wiring: the router, player and position events, the bars' answers, clicks and keys. #274 S4.1:
// the preview deck, one per workbench, holds the timeline (timeline.ts) of whatever the node previews; no row
// holds one. #274 S4.2: the library pane, a root of the track list model (workbenchRows.ts): preview rows,
// Add at the insertion cursor, and the relative filters (ADR-062 §3). #274 S4.3: the playlist pane, a root
// of it too: its order, reorder, Remove (Delete on every line), the insertion cursor's cases (ADR-062 §2),
// the focus after each edit, Undo and Redo, and a 409.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { setPhraseTokens } from "./themeTokens.ts";
import { assertEquals, fakeNode, markup, settle } from "./fakeNode.ts";
import type { ApiTimeline, ApiTrack } from "../types/api.d.ts";

const g = globalThis as Record<string, unknown>;
// The browser's storage, in memory: the step size and the waveform profile are kept there, and nothing
// is left behind between runs.
const kept = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", {
  configurable: true,
  value: { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, String(v)), removeItem: (k: string) => void kept.delete(k) },
});

const doc = new Browser();
install(doc);
await setPhraseTokens(doc.body); // the theme's phrase tints, as app.css gives every page
g.setInterval = () => 0; // player.js's progress tick: a position event draws it here
g.innerWidth = 1280;
// The window's listeners (the editor takes its keys there, in the capture phase, before any other).
const onWindow: { type: string; listener: (e: unknown) => void }[] = [];
Object.assign(g.window as object, {
  addEventListener: (type: string, listener: (e: unknown) => void) => void onWindow.push({ type, listener }),
  removeEventListener: (type: string, listener: (e: unknown) => void) => {
    const at = onWindow.findIndex((l) => l.type === type && l.listener === listener);
    if (at >= 0) onWindow.splice(at, 1);
  },
});
/** A key as the window hears it first. */
function windowKey(key: string): void {
  const e = { key, shiftKey: key !== key.toLowerCase(), ctrlKey: false, metaKey: false, altKey: false, repeat: false, target: doc.activeElement, defaultPrevented: false, preventDefault() {
    this.defaultPrevented = true;
  }, stopPropagation() {} };
  for (const l of [...onWindow]) if (l.type === "keydown") l.listener(e);
}

const viewRoot = doc.el("section", { id: "view" });
doc.body.append(
  viewRoot,
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }),
);
// What player.js draws into: the bar and the full player.
for (const id of ["app", "bar-art", "bar-artist", "bar-kick", "bar-sub", "bar-title", "bar-warn", "mini-prog", "npbar", "p-art", "p-artist", "p-from", "p-kick", "p-marks", "p-meta", "p-tint", "p-title", "player", "scrim"]) {
  doc.body.append(doc.el(id === "p-artist" || id === "bar-warn" ? "a" : "div", { id }));
}
let hash = "#/settings";
g.location = {
  get hash() {
    return hash;
  },
  set hash(to: string) {
    hash = to;
  },
};

const A = "sha256:a", B = "sha256:b", C = "sha256:c";
/** A track outside the catalogue whose timeline the node answers only when released. */
const D = "sha256:d";
const PLAYLIST = "Set";
const timelinePath = (h: string) => "GET /api/tracks/" + encodeURIComponent(h) + "/timeline";
/** Every 2 s a bar, every 16 s a phrase, over 240 s. */
const GRID = {
  bars_ms: Array.from({ length: 120 }, (_, i) => i * 2_000),
  phrases_ms: Array.from({ length: 15 }, (_, i) => i * 16_000),
  beats_ms: Array.from({ length: 480 }, (_, i) => i * 500),
} as unknown as ApiTimeline["grid"];
/** Hot cues on pads 1 to 7 (index 0 to 6), every 10 s from 30 s; pad 8 has none. */
const HOT = Array.from({ length: 7 }, (_, i) => ({ at_ms: 30_000 + i * 10_000, kind: "hot" as const, label: null, index: i }));
const TIMELINE: ApiTimeline = { duration_ms: 240_000, cues: HOT, grid: GRID, sections: [] };
const SPECTRUM_A = "/api/tracks/" + encodeURIComponent(A) + "/spectrum";
const SPECTRUM_B = "/api/tracks/" + encodeURIComponent(B) + "/spectrum";
const META = { version: 1, per_second: 50, sample_rate: 44_100, frames: 240 * 44_100, entries: 12_000, tile_entries: 4_096, entry_bytes: 9, bands: 8, levels: [] };
const profile = (id: string, name: string) => ({ id, name, builtin: true, normalise: "partition", silence_floor: 0, zoom_headroom: 1, bands: [], weights: [] });
const PROFILES = { active: "rgb", bands: [], profiles: [profile("rgb", "RGB"), profile("blue", "Blue")] };
const PLAYLIST_GET = "GET /api/playlists/" + PLAYLIST;
/** The playlist as each test opens it: A, then B. */
const OPENED = { status: 200, body: { version: "v1", entries: [{ status: "Track", hash: A }, { status: "Track", hash: B }] } };
const HELD_GET = "GET /api/playlists/Held";
const SLOW_GET = "GET /api/playlists/Slow";
const SLOW_EDIT = "POST /api/playlists/Slow/edit";
const node = fakeNode({
  [PLAYLIST_GET]: OPENED,
  [timelinePath(A)]: { status: 200, body: TIMELINE },
  [timelinePath(B)]: { status: 200, body: { ...TIMELINE, cues: [] } },
  [timelinePath(C)]: { status: 200, body: TIMELINE },
  ["GET " + SPECTRUM_A + "/meta"]: { status: 200, body: META },
  ["GET " + SPECTRUM_B + "/meta"]: { status: 200, body: META },
  ["GET /api/waveform/profiles"]: { status: 200, body: PROFILES },
  // The frame's tests (#262 S5.9): a playlist that loads only when released, and one whose edits wait.
  [HELD_GET]: OPENED,
  [SLOW_GET]: OPENED,
  [timelinePath(D)]: { status: 200, body: { ...TIMELINE, cues: [] } }, // no pins: a late answer shown would take A's
}, [HELD_GET, SLOW_EDIT, timelinePath(D)]);

const core = await import("../static/js/core.js");
const layer = await import("../static/js/overlays.ts");
const router = await import("../static/js/router.js");
const lists = await import("../static/js/lists.js");
const narrow = await import("../static/js/narrow.js");
const player = await import("../static/js/player.js");
const timeline = await import("../static/js/timeline.js");
const workbench = await import("../static/js/workbench.js");
const { placeholderTrack, trackTitle } = await import("../static/js/logic.js");
const { NO_POSITION } = timeline;
const { emptyHint } = await import("../static/js/relativeLogic.js");
core.init();
narrow.init();
lists.init();
player.init();
timeline.init();
workbench.init();
router.route("settings", (root: El) => root.append(doc.el("h1")));
const store = core.store as unknown as {
  nb: Record<string, string>;
  f: Record<string, unknown>;
  sort: { by: string; dir: string };
  order: string[];
  tracks: Map<string, ApiTrack>;
  player: Record<string, unknown>;
};

const track = (h: string, title: string, artist: string, spectrum_url: string | null = null): ApiTrack => ({ ...placeholderTrack(h), title, artist, spectrum_url });
const TRACKS = [track(A, "Alpha", "Ann", SPECTRUM_A), track(B, "Bravo", "Bob"), track(C, "Charlie", "Cid")];

function catalogue(tracks: ApiTrack[]): void {
  store.tracks = new Map(tracks.map((t) => [t.hash, t]));
  store.order = tracks.map((t) => t.hash);
}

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
const openWorkbench = () => go("#/playlist/" + PLAYLIST + "/edit");

/** The node says it plays `now`, as a preview when `preview`; the player answers a seek the same way. */
async function playing(now: string | null, preview = true): Promise<void> {
  const answer = { state: now ? "playing" : "idle", now, queue: [], output: "running", preview: now && preview ? { held: null } : null };
  node.answers["POST /api/seek"] = { status: 200, body: answer };
  Object.assign(store.player, answer);
  core.emit("player");
  await drawn();
}

/** The node says where the playing track is, as its event stream does. */
function at(h: string, ms: number): void {
  core.handleServerEvent({ type: "PositionUpdate", hash: h, position_ms: ms, duration_ms: 240_000 });
}

const html = doc.documentElement;
const deck = () => viewRoot.querySelector(".wb-deck")!;
const deckHead = () => deck().querySelector(".wb-deck-head")!.textContent;
const timelines = () => viewRoot.querySelectorAll(".tl");
const tl = () => timelines()[0]!;
const pins = () => tl().querySelectorAll(".tl-pin").length;
/** The tracks of the rows of both panes that hold a timeline. */
const rowsWithTimeline = () => viewRoot.querySelectorAll("ul.trows li[data-at]").filter((li) => li.querySelector(".tl")).map((li) => li.querySelector(".trow")!.dataset.mid);
const seeks = () => node.posts().filter((s) => s.path === "/api/seek").map((s) => s.body);
const key = (k: string, held: Record<string, boolean> = {}) => doc.press(k, held);
const toastText = () => doc.body.querySelector("#toast-msg")!.textContent;
const computeButton = () => tl().querySelectorAll(".tl-wf-row button").find((b) => b.textContent === "Compute waveform") ?? null;
const picker = () => tl().querySelector("select.tl-profile");

/** Each test opens the workbench of PLAYLIST with nothing narrowed and nothing playing, the catalogue sorted by title. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    layer.closeMenu();
    doc.recorders.clear();
    for (const k of ["workbench-lib", "workbench-pl"]) {
      store.nb[k] = "";
      store.f[k] = {};
    }
    store.sort = { by: "title", dir: "asc" };
    catalogue(TRACKS);
    node.answers[PLAYLIST_GET] = OPENED;
    await playing(null);
    await go("#/settings");
    await openWorkbench();
    node.sent.splice(0);
    doc.activeElement = null;
    await fn();
  });
}

/* ------------------------------------------------------------ the deck */

test("nothing previewing: the deck is hidden and holds no timeline", () => {
  assertEquals([deck().hidden, timelines().length, html.classList.contains("wb-decked")], [true, 0, false]);
});

test("a preview shows one timeline, in the deck, named after the track, and none in a row", async () => {
  await playing(A);
  assertEquals(
    [deck().hidden, timelines().length, deck().contains(tl()), deckHead(), rowsWithTimeline()],
    [false, 1, true, "Previewing “Alpha” · Ann", []],
  );
  assertEquals([pins(), tl().hasAttribute("aria-busy")], [7, false]);
});

test("a preview already on when the workbench opens is in the deck", async () => {
  await go("#/settings");
  await playing(A);
  await openWorkbench();
  assertEquals([deck().hidden, timelines().length, tl().isConnected, pins()], [false, 1, true, 7]);
});

test("a player or tracks event for the same preview leaves the timeline as it was drawn", async () => {
  await playing(A);
  const was = tl();
  await playing(A);
  core.emit("tracks");
  await drawn();
  assertEquals([tl() === was, node.sent.filter((s) => s.path.endsWith("/timeline")).length], [true, 1]);
});

test("the deck follows the preview to another track", async () => {
  await playing(A);
  await playing(B);
  assertEquals([timelines().length, deckHead(), pins()], [1, "Previewing “Bravo” · Bob", 0]);
});

test("the deck hides when the preview ends, and plain playback shows none", async () => {
  await playing(A);
  await playing(null);
  assertEquals([deck().hidden, timelines().length], [true, 0]);
  await playing(C, false);
  assertEquals([deck().hidden, timelines().length], [true, 0]);
});

test("the deck shows the preview when narrowing hides the track's rows", async () => {
  for (const k of ["workbench-lib", "workbench-pl"]) {
    node.answers["GET /api/tracks/match?" + new URLSearchParams({ q: "bravo" })] = { status: 200, body: [B] };
    store.nb[k] = "bravo";
    core.emit("filters", k);
    await drawn();
  }
  await playing(A);
  assertEquals([viewRoot.querySelectorAll('.trow[data-mid="' + A + '"]').length, deck().hidden, timelines().length], [0, false, 1]);
});

/** The box over the whole deck (workbenchFrame.ts deckHeadViews), as utsikt's watch tells its size. */
const deckSize = () => deck().querySelector(".wb-deck-size")!;

test("while the deck shows the page keeps rows clear of it: the class, and the deck's height", async () => {
  await playing(A);
  doc.resize(deckSize(), { width: 600, height: 180 });
  await drawn();
  const showing = [html.classList.contains("wb-decked"), html.style.getPropertyValue("--wb-deck-h")];
  await playing(null);
  assertEquals([showing, html.classList.contains("wb-decked")], [[true, "180px"], false]);
});

test("leaving the workbench during a preview takes the deck's class and height off the page", async () => {
  await playing(A);
  const gone = deckSize();
  doc.resize(gone, { width: 600, height: 180 });
  await drawn();
  await go("#/settings");
  const left = [html.classList.contains("wb-decked"), html.style.getPropertyValue("--wb-deck-h")];
  doc.resize(gone, { width: 600, height: 240 }); // the stopped root watches it no more
  await drawn();
  assertEquals([left, html.style.getPropertyValue("--wb-deck-h"), doc.watching], [[false, ""], "", 0]); // no root of the page left watches a size
});

/* ------------------------------------------------------------ drawn again when out of date */

test("a preview before the catalogue loads is drawn again with the track once it has", async () => {
  catalogue([]);
  await go("#/settings");
  await playing(A);
  await openWorkbench();
  const before = [deckHead(), computeButton() !== null, picker()];
  catalogue(TRACKS);
  core.emit("tracks");
  await drawn();
  assertEquals(before, ["Previewing “" + trackTitle(placeholderTrack(A)) + "”", true, null]);
  assertEquals([deckHead(), computeButton(), picker() !== null, timelines().length], ["Previewing “Alpha” · Ann", null, true, 1]);
});

test("a spectrum computed elsewhere shows once the catalogue says so", async () => {
  await playing(B);
  const before = computeButton() !== null;
  catalogue([TRACKS[0]!, track(B, "Bravo", "Bob", SPECTRUM_B), TRACKS[2]!]);
  core.emit("tracks");
  await drawn();
  assertEquals([before, computeButton(), picker() !== null], [true, null, true]);
});

test("a timeline that failed to load is asked for again at the next player event, and then takes the keys", async () => {
  const kept = node.answers[timelinePath(C)]!;
  node.answers[timelinePath(C)] = "offline";
  await playing(C);
  const failed = [tl().textContent, key("ArrowRight").defaultPrevented];
  node.answers[timelinePath(C)] = kept;
  await playing(C);
  assertEquals([failed, pins(), key("ArrowRight").defaultPrevented], [["Timeline unavailable", false], 7, true]);
  await drawn();
  assertEquals(seeks(), [{ by_beats: 8, hash: C }]);
});

/* ------------------------------------------------------------ the timeline's keys and controls */

test("the timeline keys seek the previewed track: beats, bars and phrases both ways, each from 21 s", async () => {
  await playing(A);
  // From 21 s, told before each key: a seek makes the clock forget where it was. Back goes to the bar or phrase
  // before the one 21 s is in, never to its start. One key at a time: a seek sent while another is out replaces
  // the one waiting (core.js lane).
  for (const [k, held] of [["ArrowRight", {}], ["ArrowLeft", {}], ["ArrowRight", { shiftKey: true }], ["ArrowLeft", { shiftKey: true }], ["PageDown", {}], ["PageUp", {}]] as const) {
    at(A, 21_000);
    assertEquals(key(k, held).defaultPrevented, true);
    await drawn();
  }
  assertEquals(seeks(), [
    { by_beats: 8, hash: A },
    { by_beats: -8, hash: A },
    { to_ms: 22_000, placement: "free", hash: A },
    { to_ms: 18_000, placement: "free", hash: A },
    { to_ms: 32_000, placement: "free", hash: A },
    { to_ms: 0, placement: "free", hash: A },
  ]);
});

test("while the node has not said where the preview is, bar and phrase steps seek nothing and say so; beat steps, counted by the node, go (#250)", async () => {
  // As on stage2 without speakers: the preview plays (output absent) and no position ever comes.
  await playing(A);
  Object.assign(store.player, { output: "absent" });
  core.emit("player");
  await drawn();
  const said: string[] = [];
  for (const [k, held] of [["ArrowRight", { shiftKey: true }], ["PageDown", {}], ["ArrowLeft", { shiftKey: true }], ["ArrowRight", {}]] as const) {
    key(k, held);
    await drawn();
    said.push(toastText());
  }
  assertEquals([seeks(), said.slice(0, 3)], [[{ by_beats: 8, hash: A }], [NO_POSITION, NO_POSITION, NO_POSITION]]);
  at(A, 21_000); // once it says, steps go from there
  key("ArrowRight", { shiftKey: true });
  await drawn();
  assertEquals(seeks().at(-1), { to_ms: 22_000, placement: "free", hash: A });
});

test("bar and phrase steps that land a sample short go on from where they landed, both ways", async () => {
  await playing(A);
  at(A, 21_000);
  // The node says the playhead is where each seek went, a sample short of the mark (the engine floors to samples).
  for (const [k, held] of [["ArrowRight", { shiftKey: true }], ["ArrowRight", { shiftKey: true }], ["ArrowLeft", { shiftKey: true }], ["PageDown", {}], ["PageDown", {}], ["PageUp", {}], ["PageUp", {}]] as const) {
    key(k, held);
    await drawn();
    at(A, (seeks().at(-1) as { to_ms: number }).to_ms - 1);
  }
  assertEquals(seeks().map((b) => (b as { to_ms: number }).to_ms), [22_000, 24_000, 22_000, 32_000, 48_000, 32_000, 16_000]);
});

test("1 to 7 jump to their hot cues A to G; 8, H with none, says so and seeks nothing", async () => {
  await playing(A);
  for (const k of ["1", "2", "3", "4", "5", "6", "7", "8"]) {
    assertEquals(key(k).defaultPrevented, true);
    await drawn();
  }
  assertEquals([seeks().map((s) => (s as { to_ms: number }).to_ms), toastText()], [[30_000, 40_000, 50_000, 60_000, 70_000, 80_000, 90_000], "No hot cue H"]);
});

const backs = () => node.posts().filter((s) => s.path === "/api/preview/back").length;
const lastRow = () => (doc.activeElement as El | null)?.closest("li")?.dataset.at ?? null;

test("the letter after ' is the deck's alone: 'b says the slots are capitals and never goes back, 'G seeks G and never moves to the last row", async () => {
  await reopen([line(A), line(B), line(C)]);
  await playing(A);
  doc.activeElement = null;
  key("'");
  key("b");
  await drawn();
  const said = [toastText(), backs()];
  key("'");
  key("G", { shiftKey: true });
  await drawn();
  assertEquals([said, seeks().map((s) => (s as { to_ms: number }).to_ms), doc.activeElement, backs()], [["Hot cues are A-H", 0], [90_000], null, 0]);
});

test("a ' lets go when the focus moves: ', into a field and back, then G seeks nothing and goes to the last row", async () => {
  await reopen([line(A), line(B), line(C)]);
  await playing(A);
  doc.activeElement = null;
  key("'");
  (viewRoot.querySelector('[data-pane="lib"] input') as El).focus();
  doc.activeElement = null;
  key("G", { shiftKey: true });
  await drawn();
  assertEquals([seeks(), lastRow()], [[], "2"]);
});

test("a ' lets go on a click, and on a key it does not act on: then B does nothing", async () => {
  await playing(A);
  doc.activeElement = null;
  key("'");
  doc.dispatch(doc.body, "pointerdown", {});
  const clicked = key("B", { shiftKey: true }).defaultPrevented;
  key("'");
  key("x", { ctrlKey: true }); // a shortcut: not the deck's, and the ' is over
  const chord = key("B", { shiftKey: true }).defaultPrevented;
  await drawn();
  assertEquals([clicked, chord, seeks()], [false, false, []]);
});

test("'A to 'G jump to their hot cues on the deck, as in the editor; the ' takes no quick find", async () => {
  await playing(A);
  const quotes: boolean[] = [];
  for (const l of "AG") {
    quotes.push(key("'").defaultPrevented);
    assertEquals(key(l, { shiftKey: true }).defaultPrevented, true);
    await drawn();
  }
  assertEquals([quotes, seeks().map((s) => (s as { to_ms: number }).to_ms)], [[true, true], [30_000, 90_000]]);
});

test("the step keys change the step size the timeline shows", async () => {
  await playing(A);
  const pressed = () => tl().querySelectorAll("[data-n]").filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.dataset.n);
  key(".");
  await drawn();
  const up = pressed();
  key(",");
  await drawn();
  assertEquals([up, pressed()], [["16"], ["8"]]);
});

test("without a preview the timeline keys do nothing", async () => {
  await playing(C, false);
  const e = key("PageDown");
  assertEquals([e.defaultPrevented, seeks()], [false, []]);
});

test("a click on the overview seeks there on the beat, and with Alt exactly there", async () => {
  await playing(B);
  const bar = tl().querySelector(".tl-bar")!;
  bar.rect = { x: 0, y: 0, width: 200, height: 56 };
  doc.dispatch(bar, "click", { clientX: 50, altKey: false });
  await drawn();
  doc.dispatch(bar, "click", { clientX: 150, altKey: true });
  await drawn();
  assertEquals(seeks(), [{ to_ms: 60_000, placement: "snap", hash: B }, { to_ms: 180_000, placement: "free", hash: B }]);
});

test("after the preview moves in the same deck, a click on the overview seeks the new track", async () => {
  await playing(A);
  const was = tl();
  await playing(B);
  const bar = tl().querySelector(".tl-bar")!;
  bar.rect = { x: 0, y: 0, width: 200, height: 56 };
  doc.dispatch(bar, "click", { clientX: 50, altKey: true });
  await drawn();
  assertEquals([tl() === was, seeks()], [true, [{ to_ms: 60_000, placement: "free", hash: B }]]);
});

/* The overview strip on utsikt's canvas paint (#262 S5.9, overviewStrip.ts; its painting is overviewStrip.test.ts's). */

const strip = () => tl().querySelector(".tl-bar")!;

test("the deck's strip follows the playhead: each position moves its head and its played part", async () => {
  // The clock stands still, so the position is where the node said (player.js runs it on performance.now).
  const now = performance.now;
  performance.now = () => 1_000;
  try {
    await playing(B);
    at(B, 60_000);
    await drawn();
    const placed = () => [strip().querySelector(".tl-head")!.style.getPropertyValue("--at"), strip().querySelector(".tl-fill")!.style.getPropertyValue("--w")];
    const quarter = placed();
    at(B, 120_000);
    await drawn();
    assertEquals([quarter, placed()], [["25%", "25%"], ["50%", "50%"]]);
  } finally {
    performance.now = now;
  }
});

test("a track with a spectrum has a canvas in the deck's strip, and phrase lines and cues placed along it", async () => {
  await playing(A);
  const at = (sel: string) => strip().querySelectorAll(sel).map((i) => i.style.getPropertyValue("--at"));
  assertEquals([strip().getAttribute("class"), strip().querySelectorAll("canvas.tl-canvas").length, at(".tl-phrase").slice(0, 3), at(".tl-cue").length], ["tl-bar wf", 1, ["0%", "6.666666666666667%", "13.333333333333334%"], 0]);
});

test("the deck's strip stops when the preview ends and when the page is left: its root draws nothing, and a position after draws nothing", async () => {
  await playing(B);
  const ended = strip().parent as El;
  await playing(null);
  await playing(B);
  const left = strip().parent as El;
  await go("#/settings");
  const atOnce = left.children.length;
  at(B, 60_000);
  await drawn();
  assertEquals([ended.children.length, atOnce, left.children.length], [0, 0, 0]);
});

test("Compute waveform asks the node, and the deck says it is queued", async () => {
  node.answers["POST /api/tracks/" + encodeURIComponent(B) + "/waveform"] = { status: 200, body: { status: "queued" } };
  await playing(B);
  computeButton()!.click();
  await drawn();
  assertEquals(
    [node.posts().map((s) => s.path), tl().querySelector(".tl-wf-row")!.textContent, computeButton()],
    [["/api/tracks/" + encodeURIComponent(B) + "/waveform"], "Queued", null],
  );
});

test("a profile picked is kept, and the timeline drawn again shows it", async () => {
  await playing(A);
  const select = picker()!;
  const chosen = () => picker()!.querySelectorAll("option").filter((o) => o.hasAttribute("selected")).map((o) => o.getAttribute("value"));
  const before = chosen();
  select.value = "blue";
  doc.dispatch(select, "change");
  timeline.releaseTimeline(A); // drawn again, as when the editor closes
  await drawn();
  assertEquals([before, kept.get("mdma-waveform-profile"), chosen()], [["rgb"], "blue", ["blue"]]);
  kept.delete("mdma-waveform-profile");
});

test("the focused timeline control keeps its node, and the focus, when the deck shows the timeline again (#262 S2b)", async () => {
  await playing(A);
  const step = tl().querySelector('[data-beats="1"]')!;
  step.focus();
  timeline.releaseTimeline(A); // the timeline kept for it is shown again, as when the editor closes
  await drawn();
  key(".");
  await drawn();
  assertEquals([doc.activeElement === step, step.isConnected, step.textContent], [true, true, "+16"]);
});

/** The preview moved from outside the page (the CLI, another browser): the control focused on A keeps its node and the focus, and the deck shows B. */
async function keepsFocusOnMove(control: string): Promise<void> {
  await playing(A);
  const was = tl();
  const focused = tl().querySelector(control)!;
  focused.focus();
  await playing(B);
  assertEquals(
    [tl() === was, focused.isConnected, doc.activeElement === focused, tl().querySelector(control) === focused, deckHead(), pins(), tl().hasAttribute("aria-busy")],
    [true, true, true, true, "Previewing “Bravo” · Bob", 0, false],
  );
}

test("a focused step button keeps its node and the focus when the preview moves to another track", () => keepsFocusOnMove('[data-beats="1"]'));

test("a focused n button keeps its node and the focus when the preview moves to another track", () => keepsFocusOnMove('[data-n="16"]'));

test("the controls stay while the next track's timeline loads; its answer after the preview moved on changes nothing", async () => {
  await playing(D);
  const loading = [tl().querySelectorAll("[data-beats]").map((b) => b.getAttribute("aria-disabled")), pins(), tl().getAttribute("aria-busy")];
  await playing(A);
  const shown = [pins(), strip()];
  node.release(timelinePath(D));
  await drawn();
  assertEquals(loading, [["true", "true"], 0, "true"]);
  assertEquals([pins(), strip() === shown[1], strip().isConnected, timelines().length], [7, true, true, 1]);
});

/* ------------------------------------------------------------ the editor */

test("E on a row opens the beat grid editor; a hot cue set there is in the deck once it closes", async () => {
  await playing(A);
  const cue = { at_ms: 0, kind: "hot", label: null, index: 7 };
  node.answers["POST /api/tracks/" + encodeURIComponent(A) + "/cue"] = { status: 200, body: { grid: GRID, cues: [...HOT, cue], sections: [] } };
  viewRoot.querySelector('[data-pane="pl"] .trow[data-mid="' + A + '"]')!.focus();
  key("e");
  await drawn();
  const editor = doc.body.querySelector(".editor");
  assertEquals([editor?.getAttribute("aria-label"), pins()], ["Beat grid editor: Alpha", 7]);
  const zoomed = editor!.querySelector(".ed-canvas");
  windowKey("m");
  windowKey("H"); // hot cue H (pad 8) on the cursor's beat
  await drawn();
  assertEquals(node.posts().map((s) => [s.path, (s.body as { slot: number }).slot]), [["/api/tracks/" + encodeURIComponent(A) + "/cue", 7]]);
  assertEquals([!!zoomed, editor!.querySelector(".ed-canvas") === zoomed], [true, true]); // the edit kept the zoomed view: no blank frame
  editor!.querySelector(".ed-head .btn")!.click();
  await drawn();
  assertEquals([doc.body.querySelector(".editor"), timelines().length, pins()], [null, 1, 8]);
  key("8");
  await drawn();
  assertEquals(seeks(), [{ to_ms: 0, placement: "free", hash: A }]);
});

test("a phrase placed in the editor is tinted on the deck's strip once it closes (#305)", async () => {
  await playing(A);
  const sections = [{ beat: 0, at_ms: 0, kind: "drop" }];
  node.answers["POST /api/tracks/" + encodeURIComponent(A) + "/sections"] = { status: 200, body: { grid: GRID, cues: HOT, sections } };
  viewRoot.querySelector('[data-pane="pl"] .trow[data-mid="' + A + '"]')!.focus();
  key("e");
  await drawn();
  windowKey("p");
  windowKey("d");
  await drawn();
  doc.body.querySelector(".editor")!.querySelector(".ed-head .btn")!.click();
  await drawn();
  const tints = tl().querySelectorAll(".tl-sec").map((t) => [t.getAttribute("data-text"), t.style.getPropertyValue("--sec"), t.style.getPropertyValue("--at"), t.style.getPropertyValue("--w")]);
  assertEquals([doc.body.querySelector(".editor"), tints], [null, [["Drop", "var(--phrase-drop)", "0%", "100%"]]]);
  delete node.answers["POST /api/tracks/" + encodeURIComponent(A) + "/sections"];
});

/* ------------------------------------------------------------ the library pane (#274 S4.2) */

const LIB_ROWS = '[data-pane="lib"] ul.trows li[data-at] .trow[data-mid]';
/** The library pane's rows, as the harness finds them: [index, track] of each. */
const libRows = () => viewRoot.querySelectorAll(LIB_ROWS).map((r) => [r.closest("li")!.dataset.at, r.dataset.mid]);
const libRow = (h: string) => viewRoot.querySelector('[data-pane="lib"] .trow[data-mid="' + h + '"]')!;
const plRow = (h: string) => viewRoot.querySelector('[data-pane="pl"] .trow[data-mid="' + h + '"]')!;
const libPane = () => viewRoot.querySelector('section[data-pane="lib"]')!; // the bar's pane tab carries data-pane too
const libNote = () => libPane().querySelector(".empty")?.textContent ?? null;
const previews = () => node.posts().filter((s) => s.path === "/api/preview").map((s) => (s.body as { hash: string }).hash);
const posted = () => node.posts().map((s) => s.path);
const EDIT = "POST /api/playlists/" + PLAYLIST + "/edit";
const edits = () => node.posts().filter((s) => s.path === "/api/playlists/" + PLAYLIST + "/edit").map((s) => s.body);
const line = (h: string) => ({ status: "Track", hash: h });
/** The node applies an edit: the playlist is `entries` now, and the edit wrote. */
function applies(entries: string[]): void {
  const before = { version: "v1", entries: [line(A), line(B)] };
  node.answers[EDIT] = { status: 200, body: { snapshot: { version: "v2", entries: entries.map(line) }, previous: before, skipped: [] } };
}

/** The bar of the pane `key` searching for `text`, the server answering `answer`: each test searches for words of its own, as narrow.js keeps each answer. */
async function searched(k: string, text: string, answer: unknown): Promise<void> {
  node.answers["GET /api/tracks/match?" + new URLSearchParams({ q: text })] = answer === "offline" ? "offline" : { status: 200, body: answer };
  store.nb[k] = text;
  core.emit("filters", k);
  await drawn();
}

/** The changes under the library pane from now. */
function recorded(): El[] {
  const changed: El[] = [];
  doc.recorders.add({ target: libPane(), changed: (n) => void changed.push(n as El) });
  return changed;
}

test("the library pane draws the catalogue in the store's sort, under a header whose labels sort and whose columns resize", async () => {
  const head = libPane().querySelector(".thead")!;
  const titled = head.querySelectorAll("button[data-sort]").find((b) => b.textContent!.startsWith("Title"))!;
  const before = [libRows(), head.querySelectorAll(".rz").length > 0, titled.getAttribute("data-sort")];
  titled.click();
  await drawn();
  assertEquals(before, [[["0", A], ["1", B], ["2", C]], true, "ascending"]);
  assertEquals([store.sort, libRows()], [{ by: "title", dir: "desc" }, [["0", C], ["1", B], ["2", A]]]);
});

test("a click on a library row previews its track, a click on the previewing row pauses it, and P previews the focused row's", async () => {
  libRow(B).click();
  await drawn();
  await playing(B);
  libRow(B).click();
  await drawn();
  libRow(C).focus();
  key("p");
  await drawn();
  assertEquals([previews(), posted().filter((p) => p === "/api/pause")], [[B, C], ["/api/pause"]]);
});

test("every row of the previewed track shows as previewing, in both panes, with its pause button", async () => {
  await playing(A);
  const marked = viewRoot.querySelectorAll(".trow.previewing").map((r) => [r.closest("[data-pane]")!.getAttribute("data-pane"), r.dataset.mid]);
  assertEquals([marked, libRow(A).querySelector(".pv-btn")!.getAttribute("aria-label"), libRow(B).querySelector(".pv-btn")], [[["lib", A], ["pl", A]], "Pause preview", null]);
});

test("a player event changes no node in the library pane but the rows of the tracks whose preview it changes", async () => {
  await playing(A);
  const changed = recorded();
  await playing(A);
  const same = changed.splice(0);
  await playing(B);
  const [liA, liB] = [libRow(A).closest("li")!, libRow(B).closest("li")!];
  assertEquals([same, changed.length > 0, changed.every((n) => liA.contains(n) || liB.contains(n))], [[], true, true]);
  assertEquals([libRow(A).classList.contains("previewing"), libRow(B).classList.contains("previewing")], [false, true]);
});

test("Shift+Down on a library row previews the next track and takes the focus there, and Shift+Up the one before", async () => {
  libRow(A).focus();
  key("ArrowDown", { shiftKey: true });
  await drawn();
  const down = doc.activeElement === libRow(B);
  key("ArrowUp", { shiftKey: true });
  await drawn();
  assertEquals([previews(), down, doc.activeElement === libRow(A)], [[B, A], true, true]);
});

test("Space on a focused library row pauses or resumes what plays, as from the page", async () => {
  await playing(A);
  libRow(B).focus();
  const e = key(" ");
  await drawn();
  assertEquals([e.defaultPrevented, posted(), previews()], [true, ["/api/pause"], []]);
});

test("PageUp and PageDown on a library row page no rows: the browser scrolls, or, while previewing, the timeline seeks", async () => {
  libRow(A).focus();
  const idle = [key("PageDown").defaultPrevented, key("PageUp").defaultPrevented, doc.activeElement === libRow(A)];
  await playing(B);
  libRow(A).focus();
  at(B, 21_000);
  const seeking = key("PageDown").defaultPrevented;
  await drawn();
  assertEquals([idle, seeking, doc.activeElement === libRow(A), seeks()], [[false, false, true], true, true, [{ to_ms: 32_000, placement: "free", hash: B }]]);
});

test("Add on a library row adds its track at the end while no playlist line is selected", async () => {
  applies([A, B, C]);
  const add = libRow(C).querySelector('[data-col="actions"] button')!;
  add.click();
  await drawn();
  assertEquals([add.getAttribute("aria-label"), edits(), toastText()], ["Add “Charlie”", [{ version: "v1", ops: [{ op: "Insert", at: 2, hashes: [C], duplicates: "Skip" }] }], "Added “Charlie”"]);
});

test("Add inserts at the cursor's gap: after the playlist line that has the focus", async () => {
  applies([A, C, B]);
  plRow(A).focus();
  libRow(C).querySelector('[data-col="actions"] button')!.click();
  await drawn();
  assertEquals((edits()[0] as { ops: { at: number }[] }).ops[0]!.at, 1);
});

test("an add the playlist pane's filter hides says so", async () => {
  await searched("workbench-pl", "bravo alone", [B]);
  applies([A, B, C]);
  libRow(C).querySelector('[data-col="actions"] button')!.click();
  await drawn();
  assertEquals(toastText(), "Added “Charlie” (hidden by the filter)");
});

test("a library row's menu offers Add to playlist, its primary item after the track's own, and it adds at the cursor", async () => {
  applies([A, B, C]);
  libRow(C).querySelector('button[aria-haspopup="menu"]')!.click();
  await drawn();
  const items = doc.body.querySelectorAll('#overlays [role="menuitem"]');
  const add = items.find((b) => b.textContent === "Add to playlist")!;
  const primaries = items.filter((b) => b.classList.contains("primary")).map((b) => b.textContent);
  add.click();
  await drawn();
  assertEquals([primaries, edits()], [["Play now", "Add to playlist"], [{ version: "v1", ops: [{ op: "Insert", at: 2, hashes: [C], duplicates: "Skip" }] }]]);
});

test("a library with no music says so, with no bar to narrow nothing", async () => {
  catalogue([]);
  await go("#/settings");
  await openWorkbench();
  assertEquals([libNote(), libPane().querySelector("input")!.closest("[hidden]") !== null], ["No music yetYour library is empty or still loading. Back to Library", true]);
});

test("words that match no library track say so, and a search that fails says why, showing no rows", async () => {
  await searched("workbench-lib", "nothing like it", []);
  const none = [libNote(), libRows()];
  await searched("workbench-lib", "fails here", "offline");
  assertEquals([none, libNote(), libRows()], [["Nothing here matchesClear the text or the filters to see everything again.", []], "Search unavailableThe node did not answer. Try again in a moment.", []]);
});

/* ------------------------------------------------------------ relative filters (ADR-062 §3) */

/** A key filter that takes its centre from the cursor, one step around it. */
const KEY_FROM_CURSOR = { kmode: "cursor", steps: 1 };
/** The library's lookup for the key filter with the cursor's neighbours `near`. */
const relativePath = (near: string[]) => "/api/library/match?" + narrow.matchQuery(narrow.filtersOf("workbench-lib"), "", near);

test("a relative filter asks with the cursor's neighbours, and asks again, debounced, when the cursor moves to others", async () => {
  // The debounce's timer runs when the test says.
  const timers: (() => void)[] = [];
  const kept = g.setTimeout;
  g.setTimeout = (fn: () => void) => timers.push(fn);
  try {
    store.f["workbench-lib"] = KEY_FROM_CURSOR;
    const end = relativePath([B]); // the cursor at the end: the line before it is B's
    const around = relativePath([A, B]); // after A's line: A before, B after
    node.answers["GET " + end] = { status: 200, body: { tracks: [C], resolved: { bpm: null, key: "8A+-1", dropped: [] } } };
    node.answers["GET " + around] = { status: 200, body: { tracks: [A, C], resolved: { bpm: null, key: "8A+-1&9A+-1", dropped: [] } } };
    core.emit("filters", "workbench-lib");
    await drawn();
    const first = libRows();
    plRow(A).focus(); // the cursor follows the focus: after line 0
    const asked = node.sent.filter((s) => s.path === around).length;
    timers.splice(0).forEach((fn) => fn());
    await drawn();
    assertEquals([first, asked, node.sent.filter((s) => s.path === around).length, libRows()], [[["2", C]], 0, 1, [["0", A], ["2", C]]]);
  } finally {
    g.setTimeout = kept;
  }
});

test("the library pane's Filters button opens the sheet with the key from the cursor: Show results asks with the cursor's neighbours, and the sheet opened again marks the keys they resolved to (#262 S5.3b)", async () => {
  // The keys failed at init (no answer then): opening the sheet asks for them again.
  const keys = [{ musical: "A minor", camelot: "8A", open_key: "1m", note: "A", mode: "min" }, { musical: "E minor", camelot: "9A", open_key: "2m", note: "E", mode: "min" }];
  node.answers["GET /api/keys?v=wheel"] = { status: 200, body: keys };
  node.answers["GET /api/keys?v=wheel&reach=" + encodeURIComponent("8A+-1")] = { status: 200, body: keys.map((k) => ({ ...k, included: true })) };
  const path = "/api/library/match?" + narrow.matchQuery({ ...narrow.filtersOf("workbench-lib"), kmode: "cursor", steps: 1 }, "", [B]); // the cursor at the end: B's line before it
  node.answers["GET " + path] = { status: 200, body: { tracks: [C], resolved: { bpm: null, key: "8A+-1", dropped: [] } } };
  core.emit("tracks"); // narrow.js forgets the answers it kept: an earlier test asked the same
  await drawn();
  const sheet = () => doc.querySelector("#overlays #fsheet");
  const inSheet = (selector: string) => sheet()!.querySelectorAll(selector);
  const open = async () => {
    const badge = libPane().querySelector(".filters-btn")!;
    badge.focus();
    badge.click();
    await drawn();
    return badge;
  };
  await open();
  inSheet("#f-kmode button").find((b) => b.textContent === "From cursor")!.click();
  await drawn();
  const wheel = inSheet("#f-keys button");
  const fromCursor = [wheel.map((b) => b.textContent), wheel.every((b) => b.hasAttribute("disabled"))];
  sheet()!.querySelector("#f-apply")!.click();
  await drawn();
  assertEquals([fromCursor, store.f["workbench-lib"], node.sent.some((s) => s.path === path), libRows()], [
    [["A minor", "E minor"], true],
    { ...narrow.filtersOf("workbench-lib"), kmode: "cursor", steps: 1, stepsBumped: true },
    true,
    [["2", C]],
  ]);
  const badge = await open();
  const marked = (attr: string) => inSheet("#f-keys button").filter((b) => b.getAttribute(attr) === "true").map((b) => b.textContent);
  assertEquals([marked("data-centre"), marked("data-included")], [["A minor"], ["A minor", "E minor"]]);
  key("Escape");
  await drawn();
  assertEquals([sheet(), doc.activeElement === badge], [null, true]);
});

test("the playlist pane's Filters button opens the sheet for its own filters, with no Fixed or From cursor (#262 S5.3b)", async () => {
  const badge = plPane().querySelector(".filters-btn")!;
  badge.focus();
  badge.click();
  await drawn();
  const sheet = doc.querySelector("#overlays #fsheet")!;
  const modes = sheet.querySelectorAll("#f-kmode, #f-bmode").length;
  sheet.querySelectorAll("#f-mark button").find((b) => b.textContent === "Liked")!.click();
  sheet.querySelector("#f-apply")!.click();
  await drawn();
  assertEquals([modes, (store.f["workbench-pl"] as { mark: string }).mark, (store.f["workbench-lib"] as { mark?: string }).mark, doc.activeElement === badge], [0, "liked", undefined, true]);
});

test("a relative key filter that leaves nothing says so in its own words", async () => {
  store.f["workbench-lib"] = { ...KEY_FROM_CURSOR, steps: 2 };
  const resolved = { bpm: null, key: "11B+-2", dropped: [] };
  node.answers["GET " + relativePath([B])] = { status: 200, body: { tracks: [], resolved } };
  core.emit("filters", "workbench-lib");
  await drawn();
  assertEquals([libNote(), libRows()], ["Nothing matches these filters" + emptyHint(narrow.filtersOf("workbench-lib"), resolved, ""), []]);
});

test("a playlist changed elsewhere (a 409) that brings the cursor new neighbours makes the library ask its relative bar again", async () => {
  const timers: (() => void)[] = [];
  const kept = g.setTimeout;
  g.setTimeout = (fn: () => void) => timers.push(fn);
  try {
    store.f["workbench-lib"] = { ...KEY_FROM_CURSOR, steps: 3 };
    const before = relativePath([B]);
    const after = relativePath([C]); // the playlist is A, C now: the cursor at the end, C's line before it
    node.answers["GET " + before] = { status: 200, body: { tracks: [B], resolved: { bpm: null, key: "8A+-3", dropped: [] } } };
    node.answers["GET " + after] = { status: 200, body: { tracks: [A, B], resolved: { bpm: null, key: "9A+-3", dropped: [] } } };
    core.emit("filters", "workbench-lib");
    await drawn();
    const first = libRows();
    node.answers[EDIT] = { status: 409, body: { error: "changed", current: { version: "v3", entries: [line(A), line(C)] } } };
    libRow(B).querySelector('[data-col="actions"] button')!.click();
    await drawn();
    const asked = node.sent.filter((s) => s.path === after).length;
    timers.splice(0).forEach((fn) => fn());
    await drawn();
    assertEquals([first, toastText(), asked, node.sent.filter((s) => s.path === after).length, libRows()], [[["1", B]], "This playlist changed elsewhere", 0, 1, [["0", A], ["1", B]]]);
  } finally {
    g.setTimeout = kept;
  }
});

test("a marks event repaints the marked library row in place, and no other node of the pane", async () => {
  node.answers["POST /api/marks"] = { status: 200, body: { changed: [B], tracks: [{ ...TRACKS[1]!, marks: ["liked"] }] } };
  const heart = libRow(B).querySelector(".heart-btn")!;
  const changed = recorded();
  heart.click();
  await drawn();
  const li = libRow(B).closest("li")!;
  const now = libRow(B).querySelector(".heart-btn")!;
  assertEquals(
    [now === heart, now.getAttribute("aria-pressed"), changed.length > 0, changed.every((n) => li.contains(n)), libRow(A).querySelector(".heart-btn")!.getAttribute("aria-pressed")],
    [true, "true", true, true, "false"],
  );
});

/* ------------------------------------------------------------ the playlist pane (#274 S4.3) */

/** The playlist pane's track rows, as the harness finds them: [index, track] of each. */
const PL_ROWS = '[data-pane="pl"] ul.trows li[data-at] .trow[data-mid]';
const plRows = () => viewRoot.querySelectorAll(PL_ROWS).map((r) => [r.closest("li")!.dataset.at, r.dataset.mid]);
const plPane = () => viewRoot.querySelector('section[data-pane="pl"]')!;
const plLine = () => plPane().querySelector(".trow.unavailable")!;
/** The tool button of a row: Remove, in the playlist pane. */
const toolOf = (row: El) => row.querySelector('[data-col="actions"] button')!;
/** What the status line says, and whether it is read out. */
const status = () => viewRoot.querySelector(".wb-cursor")!;
const said = () => [status().textContent, status().getAttribute("aria-live")];
/** The insertion marker, as [index, side] of the li that draws it. */
const marker = () =>
  plPane().querySelectorAll("li[data-at]").flatMap((li) => {
    const side = (li.getAttribute("class") ?? "").split(" ").find((c) => c.startsWith("ins-"));
    return side ? [[li.dataset.at, side]] : [];
  });
const historyButtons = () => viewRoot.querySelectorAll(".wb-bar .btn").map((b) => [b.textContent, b.disabled]);
const historyButtonEl = (name: string) => viewRoot.querySelectorAll(".wb-bar .btn").find((b) => b.textContent!.startsWith(name))!;
const menuItem = (label: string) => doc.body.querySelectorAll('#overlays [role="menuitem"]').find((b) => b.textContent === label) ?? null;
const openMenu = async (row: El) => {
  row.querySelector('button[aria-haspopup="menu"]')!.click();
  await drawn();
};
const GONE = { status: "Unresolved", token: "gone.flac", reason: "Not in the library" };
/** Open the workbench again on a playlist of `entries`. */
async function reopen(entries: unknown[]): Promise<void> {
  node.answers[PLAYLIST_GET] = { status: 200, body: { version: "v1", entries } };
  await go("#/settings");
  await openWorkbench();
  node.sent.splice(0);
}
/** The node applies an edit to the playlist `from`: it is `entries` now. */
function appliesTo(from: unknown[], entries: unknown[]): void {
  node.answers[EDIT] = { status: 200, body: { snapshot: { version: "v2", entries }, previous: { version: "v1", entries: from }, skipped: [] } };
}
/** The changes under `el` from now. */
function recordedUnder(el: El): El[] {
  const changed: El[] = [];
  doc.recorders.add({ target: el, changed: (n) => void changed.push(n as El) });
  return changed;
}

test("the playlist pane draws its lines in order, numbered, an unavailable one in place with its Remove button, under its count", async () => {
  await reopen([line(A), GONE, line(B)]);
  const numbers = plPane().querySelectorAll("li[data-at] .no").map((n) => n.textContent);
  assertEquals([plRows(), numbers, plLine().closest("li")!.dataset.at], [[["0", A], ["2", B]], ["1", "2", "3"], "1"]);
  assertEquals([plLine().getAttribute("tabindex"), toolOf(plLine()).getAttribute("aria-label"), toolOf(plRow(A)).getAttribute("aria-label")], ["-1", "Remove “Unknown track” (Del)", "Remove “Alpha” (Del)"]);
  // The count the harness reads, and the pane tab's.
  assertEquals([viewRoot.querySelector('[data-pane="pl"] h2 .kicker')!.textContent, viewRoot.querySelector('.wb-bar button[data-pane="pl"] .n')!.textContent], ["3", "3"]);
});

test("an empty playlist says so", async () => {
  await reopen([]);
  assertEquals([plPane().querySelector(".empty")!.textContent, plRows()], ["Empty playlistAdd songs from the library.", []]);
});

test("a click on a playlist line previews its track", async () => {
  plRow(B).click();
  await drawn();
  assertEquals(previews(), [B]);
});

test("a player event changes no node in either pane but the rows of the tracks whose preview it changes", async () => {
  await playing(A);
  const changed = recordedUnder(viewRoot.querySelector(".wb")!);
  await playing(A);
  const same = changed.splice(0);
  await playing(B);
  const rowsOf = (h: string) => viewRoot.querySelectorAll('.trow[data-mid="' + h + '"]').map((r) => r.closest("li")!);
  const affected = [...rowsOf(A), ...rowsOf(B)];
  assertEquals([same, changed.length > 0, changed.every((n) => affected.some((li) => li.contains(n)))], [[], true, true]);
  assertEquals([plRow(A).classList.contains("previewing"), plRow(B).classList.contains("previewing")], [false, true]);
});

/* Reordering. */

test("Alt+Down moves the focused line, and the focus and the cursor go with it to its new place", async () => {
  appliesTo([line(A), line(B)], [line(B), line(A)]);
  plRow(A).focus();
  key("ArrowDown", { altKey: true });
  await drawn();
  assertEquals([edits(), toastText(), doc.activeElement === plRow(A), plRow(A).closest("li")!.dataset.at], [[{ version: "v1", ops: [{ op: "Move", from: 0, to: 1 }] }], "Moved to position 2", true, "1"]);
  assertEquals([said()[0], marker()], ["Adding after “Alpha” (2 of 2)", [["1", "ins-after"]]]);
});

test("the menu's Move up moves its line", async () => {
  appliesTo([line(A), line(B)], [line(B), line(A)]);
  await openMenu(plRow(B));
  menuItem("Move up (Alt+↑)")!.click();
  await drawn();
  assertEquals(edits(), [{ version: "v1", ops: [{ op: "Move", from: 1, to: 0 }] }]);
});

test("while the playlist pane is narrowed nothing reorders: the hint shows, Alt+Down sends nothing, the menu has no moves, the handles are off", async () => {
  const hint = { get hidden() { return plPane().querySelector(".idle-note") === null; } };
  const before = hint.hidden;
  await searched("workbench-pl", "both of them", [A, B]);
  plRow(A).focus();
  const e = key("ArrowDown", { altKey: true });
  await openMenu(plRow(A));
  const moves = [menuItem("Move down (Alt+↓)"), menuItem("Remove from playlist (Del)") !== null];
  layer.closeMenu();
  assertEquals([before, hint.hidden, e.defaultPrevented, edits(), moves], [true, false, false, [], [null, true]]);
  assertEquals(plPane().querySelectorAll(".handle").map((h) => [h.classList.contains("off"), h.getAttribute("title")]), [[true, "Reordering is off while filtered"], [true, "Reordering is off while filtered"]]);
  await searched("workbench-pl", "", null);
  assertEquals(hint.hidden, true);
});

/* Remove, and the focus after it. */

test("a line's Remove button removes it, and the focus goes to the line after it", async () => {
  appliesTo([line(A), line(B)], [line(B)]);
  plRow(A).focus();
  toolOf(plRow(A)).click();
  await drawn();
  assertEquals([edits(), toastText(), plRows(), doc.activeElement === plRow(B)], [[{ version: "v1", ops: [{ op: "Remove", at: 0 }] }], "Removed “Alpha”", [["0", B]], true]);
});

test("Delete removes the focused line; Backspace does too; with Shift nothing", async () => {
  plRow(A).focus();
  const shifted = key("Backspace", { shiftKey: true });
  plRow(B).focus();
  const shift = key("Delete", { shiftKey: true }).defaultPrevented;
  appliesTo([line(A), line(B)], [line(A)]);
  key("Delete");
  await drawn();
  // The last line went: the focus goes to the line before it.
  const first = [edits(), doc.activeElement === plRow(A)];
  node.sent.splice(0);
  appliesTo([line(A)], []);
  key("Backspace");
  await drawn();
  assertEquals([shifted.defaultPrevented, shift, first, edits()], [false, false, [[{ version: "v1", ops: [{ op: "Remove", at: 1 }] }], true], [{ version: "v2", ops: [{ op: "Remove", at: 0 }] }]]);
});

test("Delete on an unavailable line removes it", async () => {
  await reopen([GONE, line(A), line(B)]);
  appliesTo([GONE, line(A), line(B)], [line(A), line(B)]);
  plLine().focus();
  key("Delete");
  await drawn();
  assertEquals([edits(), toastText(), doc.activeElement === plRow(A)], [[{ version: "v1", ops: [{ op: "Remove", at: 0 }] }], "Removed “Unknown track”", true]);
});

test("the menu's Remove from playlist removes the line it was opened on", async () => {
  appliesTo([line(A), line(B)], [line(A)]);
  await openMenu(plRow(B));
  const items = doc.body.querySelectorAll('#overlays [role="menuitem"]').map((b) => b.textContent);
  menuItem("Remove from playlist (Del)")!.click();
  await drawn();
  assertEquals([items.indexOf("Remove from playlist (Del)") < items.indexOf("Move up (Alt+↑)"), edits()], [true, [{ version: "v1", ops: [{ op: "Remove", at: 1 }] }]]);
});

/* The insertion cursor (ADR-062 §2). */

test("nothing selected, the cursor is at the end: adds append, and the marker is under the last line", () => {
  assertEquals([said()[0], marker()], ["Adding at the end", [["1", "ins-after"]]]);
});

test("the cursor follows the focus: the status says where adds go without reading it out, and the marker is drawn after the line", async () => {
  plRow(A).focus();
  await drawn();
  assertEquals([said(), marker()], [["Adding after “Alpha” (1 of 2)", "off"], [["1", "ins-before"]]]);
});

test("Up from the first line puts the cursor before it, read out, the focus staying; Down from there selects it again", async () => {
  plRow(A).focus();
  const up = key("ArrowUp");
  await drawn();
  const before = [up.defaultPrevented, said(), marker(), doc.activeElement === plRow(A)];
  key("ArrowDown");
  await drawn();
  assertEquals(before, [true, ["Adding before the first track", "polite"], [["0", "ins-before"]], true]);
  assertEquals([said(), marker(), doc.activeElement === plRow(A)], [["Adding after “Alpha” (1 of 2)", "off"], [["1", "ins-before"]], true]);
});

test("a catalogue loaded since names the line the cursor is after, without reading it out", async () => {
  catalogue([TRACKS[0]!, placeholderTrack(B), TRACKS[2]!]);
  core.emit("tracks");
  await drawn();
  plRow(B).focus();
  await drawn();
  const before = said()[0];
  catalogue(TRACKS);
  core.emit("tracks");
  await drawn();
  assertEquals([before, said()], ["Adding after “" + trackTitle(placeholderTrack(B)) + "” (2 of 2)", ["Adding after “Bravo” (2 of 2)", "off"]]);
});

test("while narrowed, Up from the first line shown puts the cursor before it in the full playlist", async () => {
  await searched("workbench-pl", "bravo only", [B]);
  plRow(B).focus();
  key("ArrowUp");
  await drawn();
  assertEquals([said()[0], marker()], ["Adding after “Alpha” (1 of 2)", [["1", "ins-before"]]]);
});

test("Esc lets go of the line: the focus leaves it, the cursor goes back to the end, read out, and nothing else closes", async () => {
  await playing(A);
  await searched("workbench-lib", "alpha", [A]);
  plRow(B).focus();
  await drawn();
  const e = key("Escape");
  await drawn();
  assertEquals([e.defaultPrevented, doc.activeElement, said(), marker()], [true, null, ["Adding at the end", "polite"], [["1", "ins-after"]]]);
  // The preview and its deck, and the library's words, are as they were.
  assertEquals([deck().hidden, store.nb["workbench-lib"], libRows(), posted()], [false, "alpha", [["0", A]], []]);
});

test("Esc on an unavailable line lets go of it too", async () => {
  await reopen([line(A), GONE]);
  plLine().focus();
  await drawn();
  const selected = said()[0];
  key("Escape");
  await drawn();
  assertEquals([selected, doc.activeElement, said()], ["Adding after “an unavailable line” (2 of 2)", null, ["Adding at the end", "polite"]]);
});

test("a new snapshot keeps the selection by index, clamped to the playlist's length", async () => {
  plRow(B).focus(); // after line 1
  await drawn();
  doc.activeElement = null; // the focus is elsewhere, the cursor stays
  node.answers[EDIT] = { status: 409, body: { error: "changed", current: { version: "v3", entries: [line(C)] } } };
  libRow(A).querySelector('[data-col="actions"] button')!.click();
  await drawn();
  assertEquals([said(), marker()], [["Adding after “Charlie” (1 of 1)", "polite"], [["0", "ins-after"]]]);
});

/* After an add, and Undo and Redo. */

test("from the bare page, j, g and G enter the pane the focus was last in, at its Tab stop, first and last rows; on a page just opened, the first pane", async () => {
  await reopen([line(A), line(B), line(C)]);
  const pane = () => (doc.activeElement as El | null)?.closest("section[data-pane]")?.getAttribute("data-pane") ?? null;
  const libFirst = () => viewRoot.querySelector('[data-pane="lib"] li[data-at="0"] .trow');
  doc.activeElement = null;
  key("j");
  await drawn();
  const opened = [pane(), doc.activeElement === libFirst()];
  plRow(B).focus();
  await drawn();
  doc.activeElement = null;
  key("j");
  await drawn();
  const stop = doc.activeElement === plRow(B);
  doc.activeElement = null;
  key("G", { shiftKey: true });
  await drawn();
  const last = doc.activeElement === plRow(C);
  libRow(C).focus();
  await drawn();
  doc.activeElement = null;
  key("g");
  await drawn();
  assertEquals([opened, stop, last, pane(), doc.activeElement === libFirst()], [["lib", true], true, true, "lib", true]);
  doc.activeElement = null;
});

test("after an add the inserted line is the playlist pane's Tab stop, and the focus stays in the library", async () => {
  appliesTo([line(A), line(B)], [line(A), line(C), line(B)]);
  plRow(A).focus();
  await drawn();
  libRow(C).focus();
  libRow(C).querySelector('[data-col="actions"] button')!.click();
  await drawn();
  const stops = plPane().querySelectorAll('.trow[tabindex="0"]').map((r) => r.dataset.mid);
  assertEquals([edits(), stops, doc.activeElement === libRow(C), said(), marker()], [
    [{ version: "v1", ops: [{ op: "Insert", at: 1, hashes: [C], duplicates: "Skip" }] }],
    [C],
    true,
    ["Adding after “Charlie” (2 of 3)", "polite"],
    [["2", "ins-before"]],
  ]);
});

test("Undo and Redo put back the cursor saved with the edit, read out", async () => {
  const two = [line(A), line(B)];
  const three = [line(A), line(C), line(B)];
  appliesTo(two, three);
  plRow(A).focus(); // after line 0
  await drawn();
  libRow(C).querySelector('[data-col="actions"] button')!.click(); // inserted at 1: after line 1
  await drawn();
  const added = said()[0];
  const REVERT = "POST /api/playlists/" + PLAYLIST + "/revert";
  node.answers[REVERT] = { status: 200, body: { snapshot: { version: "v3", entries: two }, previous: { version: "v2", entries: three } } };
  doc.activeElement = null;
  historyButtonEl("Undo").click();
  await drawn();
  const undone = [said(), marker(), historyButtons()];
  node.answers[REVERT] = { status: 200, body: { snapshot: { version: "v4", entries: three }, previous: { version: "v3", entries: two } } };
  historyButtonEl("Redo").click();
  await drawn();
  assertEquals([added, undone], ["Adding after “Charlie” (2 of 3)", [["Adding after “Alpha” (1 of 2)", "polite"], [["1", "ins-before"]], [["Undo", true], ["Redo · 1", false]]]]);
  assertEquals([said(), marker()], [["Adding after “Charlie” (2 of 3)", "polite"], [["2", "ins-before"]]]);
});

test("Undo with the focus on a playlist line keeps the focus at that place, and the cursor saved with the edit", async () => {
  const abc = [line(A), line(B), line(C)];
  const acb = [line(A), line(C), line(B)];
  await reopen(abc);
  appliesTo(abc, acb);
  plRow(C).focus(); // after line 2
  key("ArrowUp", { altKey: true }); // C to 1, the focus with it: after line 1
  await drawn();
  const moved = said()[0];
  node.answers["POST /api/playlists/" + PLAYLIST + "/revert"] = { status: 200, body: { snapshot: { version: "v3", entries: abc }, previous: { version: "v2", entries: acb } } };
  historyButtonEl("Undo").click(); // the focus stays at 1, on B now; the cursor is the one from before the move
  await drawn();
  assertEquals([moved, doc.activeElement === plRow(B), said(), marker()], ["Adding after “Charlie” (2 of 3)", true, ["Adding after “Charlie” (3 of 3)", "polite"], [["2", "ins-after"]]]);
});

test("Undo with the focus on the row of the line it lands on holds no focus event: Tab away and back onto that line moves the cursor", async () => {
  const abc = [line(A), line(B), line(C)];
  const acb = [line(A), line(C), line(B)];
  await reopen(abc);
  appliesTo(abc, acb);
  plRow(C).focus();
  key("ArrowUp", { altKey: true }); // C to 1: the cursor saved with the edit is after line 2
  await drawn();
  plRow(A).focus(); // A's row, at 0 before and after the Undo: its node stays, and its focus() gives no focus event
  await drawn();
  const a = plRow(A);
  node.answers["POST /api/playlists/" + PLAYLIST + "/revert"] = { status: 200, body: { snapshot: { version: "v3", entries: abc }, previous: { version: "v2", entries: acb } } };
  historyButtonEl("Undo").click();
  await drawn();
  const undone = [doc.activeElement === a, plRow(A) === a, said(), marker()];
  libRow(A).focus();
  plRow(A).focus();
  await drawn();
  assertEquals([undone, said(), marker()], [
    [true, true, ["Adding after “Charlie” (3 of 3)", "polite"], [["2", "ins-after"]]],
    ["Adding after “Alpha” (1 of 3)", "off"],
    [["1", "ins-before"]],
  ]);
});

/* A conflict. */

test("a playlist changed elsewhere (a 409) is drawn as it is now, empties Undo and Redo, says where adds go aloud, and offers Try again at the new version", async () => {
  appliesTo([line(A), line(B)], [line(A), line(B), line(C)]);
  libRow(C).querySelector('[data-col="actions"] button')!.click();
  await drawn();
  const undoable = historyButtons();
  node.answers[EDIT] = { status: 409, body: { error: "changed", current: { version: "v3", entries: [line(B), line(A)] } } };
  libRow(C).querySelector('[data-col="actions"] button')!.click();
  await drawn();
  const act = doc.body.querySelector("#toast-act")!;
  assertEquals([undoable, toastText(), act.textContent, plRows(), historyButtons(), said()], [
    [["Undo · 1", false], ["Redo", true]],
    "This playlist changed elsewhere",
    "Try again",
    [["0", B], ["1", A]],
    [["Undo", true], ["Redo", true]],
    ["Adding after “Alpha” (2 of 2)", "polite"],
  ]);
  node.sent.splice(0);
  appliesTo([line(B), line(A)], [line(B), line(A), line(C)]);
  act.click();
  await drawn();
  assertEquals(edits(), [{ version: "v3", ops: [{ op: "Insert", at: 2, hashes: [C], duplicates: "Skip" }] }]);
});

/* ------------------------------------------------------------ the frame (#262 S5.9) */

const { frameInitial, frameUpdate } = await import("../static/js/workbenchFrame.ts");
const note = () => viewRoot.querySelector(".empty")?.textContent ?? null;
const panesBox = () => viewRoot.querySelector(".wb")!;
const tab = (id: string) => viewRoot.querySelector('.wb-bar button[data-pane="' + id + '"]')!;
/** The page's parts in order: the head, the note's host, the frame's (the bar, the panes, the deck). */
const parts = () => viewRoot.children.map((c) => markup(c as El));

test("the head: the way back to the playlist, the title and the tip; under it the bar, the panes each under its head, and the deck", () => {
  const back = viewRoot.querySelector("a.back")!;
  assertEquals([back.getAttribute("href"), back.textContent, back.querySelector("use")!.getAttribute("href")], ["#/playlist/" + PLAYLIST, "Playlist", "#i-left"]);
  assertEquals([viewRoot.querySelector(".wb-head")!.textContent, note()], ["Editing playlist" + PLAYLIST, null]);
  const [head, noteHost, frame] = parts();
  assertEquals([head, noteHost], ["div(a.back(svg.i.sm(use)) div.wb-head(span.kicker h1) div.kicker.wb-tip)", "div"]);
  assertEquals(frame!.startsWith("div(div(div.wb-bar(div.seg[group](button button(span.n)) button.btn(svg.i.sm(use)) button.btn(svg.i.sm(use)))) div.wb(section.wb-pane(div(h2) div("), true);
  assertEquals(frame!.includes("section.wb-pane(div(h2(span.kicker) div.kicker.wb-cursor[status]) div("), true);
  assertEquals([panesBox().getAttribute("data-show"), panesBox().getAttribute("aria-busy")], ["lib", "false"]);
});

test("while the playlist loads the page says so under the head; once loaded the note goes and the panes show", async () => {
  await go("#/playlist/Held/edit");
  const loading = [note(), viewRoot.querySelector(".wb-head h1")!.textContent, viewRoot.querySelector(".wb"), viewRoot.querySelector("a.back")!.getAttribute("href")];
  node.release(HELD_GET);
  await drawn();
  assertEquals(loading, ["Loading playlistOne moment.", "Held", null, "#/playlist/Held"]);
  assertEquals([note(), viewRoot.querySelectorAll("section.wb-pane").map((s) => s.getAttribute("data-pane")), plRows()], [null, ["lib", "pl"], [["0", A], ["1", B]]]);
});

test("a playlist that can't be loaded says why, with the way to the library, and no frame; one the node doesn't have says so", async () => {
  node.answers[PLAYLIST_GET] = "offline";
  await go("#/settings");
  await openWorkbench();
  const failed = [note()!.startsWith("Couldn't load this playlist"), viewRoot.querySelector(".empty a.link")!.getAttribute("href"), viewRoot.querySelector(".wb"), viewRoot.querySelector(".wb-bar")];
  node.answers[PLAYLIST_GET] = { status: 404, body: { error: "not found" } };
  await go("#/settings");
  await openWorkbench();
  assertEquals([failed, note()!.startsWith("Playlist not found"), viewRoot.querySelector(".wb")], [[true, "#/library", null, null], true, null]);
});

test("a playlist answered after the page was left draws nothing", async () => {
  await go("#/playlist/Held/edit");
  await go("#/settings");
  node.release(HELD_GET);
  await drawn();
  assertEquals([viewRoot.querySelector(".wb"), viewRoot.querySelector(".empty"), viewRoot.querySelector("a.back")], [null, null, null]);
});

test("while a request is out the panes are marked busy and Undo and Redo are held; the answer lets go of both", async () => {
  await go("#/playlist/Slow/edit");
  node.answers[SLOW_EDIT] = { status: 200, body: { snapshot: { version: "v2", entries: [line(A), line(B), line(C)] }, previous: { version: "v1", entries: [line(A), line(B)] }, skipped: [] } };
  const addOne = async (h: string) => {
    libRow(h).querySelector('[data-col="actions"] button')!.click();
    await drawn();
  };
  await addOne(C);
  const first = [panesBox().getAttribute("aria-busy"), historyButtons()];
  node.release(SLOW_EDIT);
  await drawn();
  const answered = [panesBox().getAttribute("aria-busy"), historyButtons()];
  await addOne(C);
  const second = [panesBox().getAttribute("aria-busy"), historyButtons()];
  historyButtonEl("Undo").click(); // held: nothing is sent
  await addOne(A); // dropped while one is out
  node.release(SLOW_EDIT);
  await drawn();
  assertEquals([first, answered, second], [["true", [["Undo", true], ["Redo", true]]], ["false", [["Undo · 1", false], ["Redo", true]]], ["true", [["Undo · 1", true], ["Redo", true]]]]);
  assertEquals([panesBox().getAttribute("aria-busy"), historyButtons()[0], node.posts().map((s) => s.path)], ["false", ["Undo · 2", false], ["/api/playlists/Slow/edit", "/api/playlists/Slow/edit"]]);
});

test("the playlist pane's head follows the pane's answer: the count after an edit, here and on its tab, and the hint while narrowed", async () => {
  appliesTo([line(A), line(B)], [line(A), line(B), line(C)]);
  libRow(C).querySelector('[data-col="actions"] button')!.click();
  await drawn();
  const counted = [plPane().querySelector("h2 .kicker")!.textContent, tab("pl").querySelector(".n")!.textContent];
  await searched("workbench-pl", "charlie only", [C]);
  const hint = plPane().querySelector(".idle-note")!;
  assertEquals([counted, plPane().querySelector("h2 .kicker")!.textContent, hint.hidden, plRows()], [["3", "3"], "3", false, [["2", C]]]);
});

test("the pane tabs show one pane at a time: the box says which, and the tab pressed is the one shown", async () => {
  tab("pl").click();
  await drawn();
  const pl = [panesBox().getAttribute("data-show"), tab("lib").getAttribute("aria-pressed"), tab("pl").getAttribute("aria-pressed")];
  tab("lib").click();
  await drawn();
  assertEquals([pl, panesBox().getAttribute("data-show"), tab("lib").getAttribute("aria-pressed")], [["pl", "false", "true"], "lib", "true"]);
});

Deno.test("the frame's update: a tab shows its pane once, Undo and Redo only with a stack and no request out, the told parts kept by reference when the same", () => {
  const s = frameInitial({ undo: 1 });
  assertEquals([frameUpdate(s, { type: "show", pane: "pl" }).effects, frameUpdate(s, { type: "show", pane: "lib" }).state === s], [[{ type: "show", pane: "pl" }], true]);
  assertEquals([frameUpdate(s, { type: "undo" }).effects, frameUpdate(s, { type: "redo" }).effects, frameUpdate({ ...s, busy: true }, { type: "undo" }).effects], [[{ type: "undo" }], [], []]);
  assertEquals([frameUpdate(s, { type: "busy", on: true }).effects, frameUpdate(s, { type: "busy", on: false }).state === s], [[{ type: "busy", on: true }], true]);
  const kept = [
    frameUpdate(s, { type: "history", undo: 1, redo: 0 }),
    frameUpdate(s, { type: "shown", count: 0, narrowed: false }),
    frameUpdate(s, { type: "status", text: "", announce: false }),
  ];
  assertEquals(kept.map((step) => step.state === s), [true, true, true]);
  assertEquals(frameUpdate(s, { type: "status", text: "Adding at the end", announce: true }).state, { ...s, status: "Adding at the end", announce: true });
});

/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The playlist workbench (workbench.js) on an in-memory page (fakeBrowser.ts) behind a faked node, through
// the page's own wiring: the router, player events, the bars' answers and keys. #274 S4.1: the preview deck,
// one per workbench, holds the timeline (timeline.js) of whatever the node previews; no row holds one.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode, settle } from "./fakeNode.ts";
import type { ApiTimeline, ApiTrack } from "../types/api.d.ts";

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

const A = "sha256:a", B = "sha256:b", C = "sha256:c";
const PLAYLIST = "Set";
const timelinePath = (h: string) => "GET /api/tracks/" + encodeURIComponent(h) + "/timeline";
/** A timeline with a grid (bars every 2 s, phrases every 16 s) and hot cue 1 at 30 s. */
const TIMELINE: ApiTimeline = {
  duration_ms: 240_000,
  cues: [{ at_ms: 30_000, kind: "hot", label: null, index: 0 }],
  grid: { bars_ms: [0, 2_000, 4_000], phrases_ms: [0, 16_000, 32_000], beats_ms: [0, 500, 1_000] } as ApiTimeline["grid"],
};
const node = fakeNode({
  ["GET /api/playlists/" + PLAYLIST]: { status: 200, body: { version: "v1", entries: [{ status: "Track", hash: A }, { status: "Track", hash: B }] } },
  [timelinePath(A)]: { status: 200, body: TIMELINE },
  [timelinePath(B)]: { status: 200, body: { ...TIMELINE, cues: [] } },
  [timelinePath(C)]: { status: 200, body: TIMELINE },
});

const core = await import("../static/js/core.js");
const lists = await import("../static/js/lists.js");
const narrow = await import("../static/js/narrow.js");
const timeline = await import("../static/js/timeline.js");
const workbench = await import("../static/js/workbench.js");
const { placeholderTrack } = await import("../static/js/logic.js");
core.init();
// As app.js: narrow.js's filter sheet is given the fields it wires.
for (const id of ["f-emin", "f-emax", "f-bc", "f-bt", "f-jump", "f-scrim", "f-reset", "f-apply"]) doc.body.append(doc.el("input", { id }));
doc.body.append(doc.el("button", { "data-close-filters": "" }));
narrow.init();
lists.init();
timeline.init();
workbench.init();
core.route("settings", (root: El) => root.append(doc.el("h1")));
const store = core.store as unknown as {
  nb: Record<string, string>;
  f: Record<string, unknown>;
  order: string[];
  tracks: Map<string, ApiTrack>;
  player: Record<string, unknown>;
};

const track = (h: string, title: string, artist: string): ApiTrack => ({ ...placeholderTrack(h), title, artist });
const TRACKS = [track(A, "Alpha", "Ann"), track(B, "Bravo", "Bob"), track(C, "Charlie", "Cid")];

/** What the page has to do settled, and its frames drawn. */
async function drawn(): Promise<void> {
  await settle();
  doc.animate();
  doc.tick();
  doc.animate();
}

async function go(to: string): Promise<void> {
  hash = to;
  core.renderRoute();
  await drawn();
}

/** The node says it plays `now`, as a preview when `preview`; the player answers a seek the same way. */
async function playing(now: string | null, preview = true): Promise<void> {
  const player = { state: now ? "playing" : "idle", now, queue: [], output: "running", preview: now && preview ? { held: null } : null };
  node.answers["POST /api/seek"] = { status: 200, body: player };
  Object.assign(store.player, player);
  core.emit("player");
  await drawn();
}

const deck = () => viewRoot.querySelector(".wb-deck")!;
const timelines = () => viewRoot.querySelectorAll(".tl");
/** The tracks of the rows of both panes that hold a timeline. */
const rowsWithTimeline = () => viewRoot.querySelectorAll("ul.trows li[data-at]").filter((li) => li.querySelector(".tl")).map((li) => li.querySelector(".trow")!.dataset.mid);
const seeks = () => node.posts().filter((s) => s.path === "/api/seek").map((s) => s.body);
const key = (k: string, held: Record<string, boolean> = {}) => doc.press(k, held);

/** Each test opens the workbench of PLAYLIST with nothing narrowed and nothing playing. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    core.closeMenu();
    for (const k of ["workbench-lib", "workbench-pl"]) {
      store.nb[k] = "";
      store.f[k] = {};
    }
    store.tracks = new Map(TRACKS.map((t) => [t.hash, t]));
    store.order = TRACKS.map((t) => t.hash);
    await playing(null);
    await go("#/settings");
    await go("#/playlist/" + PLAYLIST + "/edit");
    node.sent.splice(0);
    doc.activeElement = null;
    await fn();
  });
}

test("nothing previewing: the deck is hidden and holds no timeline", () => {
  assertEquals([deck().hidden, timelines().length], [true, 0]);
});

test("a preview shows one timeline, in the deck, named after the track, and none in a row", async () => {
  await playing(A);
  assertEquals(
    [deck().hidden, timelines().length, deck().contains(timelines()[0]!), deck().querySelector(".wb-deck-head")!.textContent, rowsWithTimeline()],
    [false, 1, true, "Previewing “Alpha” · Ann", []],
  );
  assertEquals([timelines()[0]!.querySelectorAll(".tl-pin").length, timelines()[0]!.hasAttribute("aria-busy")], [1, false]);
});

test("a preview already on when the workbench opens is in the deck", async () => {
  await go("#/settings");
  await playing(A);
  await go("#/playlist/" + PLAYLIST + "/edit");
  assertEquals([deck().hidden, timelines().length, timelines()[0]!.isConnected, timelines()[0]!.querySelectorAll(".tl-pin").length], [false, 1, true, 1]);
});

test("a player event for the same preview leaves the timeline as it was drawn", async () => {
  await playing(A);
  const tl = timelines()[0];
  await playing(A);
  assertEquals(timelines()[0] === tl, true);
});

test("the deck follows the preview to another track", async () => {
  await playing(A);
  await playing(B);
  assertEquals(
    [timelines().length, deck().querySelector(".wb-deck-head")!.textContent, timelines()[0]!.querySelectorAll(".tl-pin").length],
    [1, "Previewing “Bravo” · Bob", 0],
  );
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
  assertEquals(
    [viewRoot.querySelectorAll('.trow[data-mid="' + A + '"]').length, deck().hidden, timelines().length],
    [0, false, 1],
  );
});

test("the timeline keys seek the previewed track: beats, bars, phrases and hot cues", async () => {
  await playing(A);
  // One at a time: a seek sent while another is out replaces the one waiting (core.js lane).
  for (const [k, held] of [["ArrowRight", {}], ["ArrowLeft", {}], ["ArrowRight", { shiftKey: true }], ["PageDown", {}], ["1", {}]] as const) {
    assertEquals(key(k, held).defaultPrevented, true);
    await drawn();
  }
  assertEquals(seeks(), [
    { by_beats: 8, hash: A },
    { by_beats: -8, hash: A },
    { to_ms: 2_000, placement: "free", hash: A },
    { to_ms: 16_000, placement: "free", hash: A },
    { to_ms: 30_000, placement: "free", hash: A },
  ]);
});

test("the step keys change the step size the timeline shows", async () => {
  await playing(A);
  const pressed = () => timelines()[0]!.querySelectorAll("[data-n]").filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.dataset.n);
  key(".");
  const up = pressed();
  key(",");
  assertEquals([up, pressed()], [["16"], ["8"]]);
});

test("without a preview the timeline keys do nothing", async () => {
  await playing(C, false);
  const e = key("PageDown");
  assertEquals([e.defaultPrevented, seeks()], [false, []]);
});

test("the focused timeline control keeps the focus when the deck draws the timeline again", async () => {
  await playing(A);
  timelines()[0]!.querySelector('[data-beats="1"]')!.focus();
  doc.activeElement = null; // the redraw takes the old control, and the focus with it
  timeline.releaseTimeline(A); // what the editor does when it closes on the previewed track
  await drawn();
  const now = doc.activeElement as El | null;
  assertEquals([now?.dataset.beats, deck().contains(now)], ["1", true]);
});

test("E on a row opens the beat grid editor, and closing it draws the deck's timeline again", async () => {
  await playing(A);
  const before = timelines()[0]!.querySelector(".tl-bar");
  const row = viewRoot.querySelector('[data-pane="pl"] .trow[data-mid="' + A + '"]')!;
  row.focus();
  key("e");
  await drawn();
  const editor = doc.body.querySelector(".editor");
  assertEquals([editor !== null, editor?.getAttribute("aria-label")], [true, "Beat grid editor: Alpha"]);
  editor!.querySelector(".ed-head .btn")!.click();
  await drawn();
  assertEquals([doc.body.querySelector(".editor"), timelines().length, timelines()[0]!.querySelector(".tl-bar") === before], [null, 1, false]);
});

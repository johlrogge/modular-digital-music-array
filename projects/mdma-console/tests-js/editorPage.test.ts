/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The beat grid editor (ADR-067) on an in-memory page (fakeBrowser.ts) behind a faked node, through the page's own
// wiring: opened from a row (lists.js editFrom), the window's keys, the player's answers, clicks and the wheel. #262
// S2c pins what the editor does as a page before it becomes an utsikt App: opening and leaving it (the label, the
// focus, the page behind made inert, Esc's order and a held Esc, Close, a change of page, the focus back on the row),
// its grid and cue edits (one after the other, a 409 showing the node's grid), the selection's status, the preview
// (Space, and closing stops only the editor's own), the metronome, zooming, the overview, the profile, a timeline
// that fails, and the keymap and help.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { setPhraseTokens } from "./themeTokens.ts";
import { assertEquals, fakeNode, settle } from "./fakeNode.ts";
import type { ApiGrid, ApiTimeline, ApiTrack } from "../types/api.d.ts";

const g = globalThis as Record<string, unknown>;
// The browser's storage, in memory: the zoom and the waveform profile are kept there.
const kept = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", {
  configurable: true,
  value: { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, String(v)), removeItem: (k: string) => void kept.delete(k) },
});

const doc = new Browser();
install(doc);
await setPhraseTokens(doc.body); // the theme's phrase tints, as app.css gives every page
// player.js's progress tick, run only when a test says (progressTick).
const intervals: (() => void)[] = [];
g.setInterval = (f: () => void) => (intervals.push(f), 0);
/** The progress tick player.js runs every 500 ms: the bar and the editor's playhead hear it. */
const progressTick = () => intervals.forEach((f) => f());
g.innerWidth = 1280;
// player.js's clock, still unless a test moves it: a preview's playhead settles, so the page's frames end.
Object.defineProperty(globalThis.performance, "now", { configurable: true, value: () => 0 });
// The window's listeners: the editor takes its keys there, in the capture phase, before the page's.
const onWindow: { type: string; listener: (e: unknown) => void }[] = [];
Object.assign(g.window as object, {
  addEventListener: (type: string, listener: (e: unknown) => void) => void onWindow.push({ type, listener }),
  removeEventListener: (type: string, listener: (e: unknown) => void) => {
    const at = onWindow.findIndex((l) => l.type === type && l.listener === listener);
    if (at >= 0) onWindow.splice(at, 1);
  },
});
/** How many of the window's listeners of `type` there are beyond the page's own (player.js, the router: before any editor). */
const pageOwn = new Map<string, number>();
const windowHears = (type: string) => onWindow.filter((l) => l.type === type).length - (pageOwn.get(type) ?? 0);

/** The keys the page's own handlers heard (a document listener, as the page's are). */
const pageHeard: string[] = [];
doc.addEventListener("keydown", (e) => void pageHeard.push((e as KeyboardEvent).key));

type Press = { shift?: boolean; repeat?: boolean; ctrl?: boolean };
/** A key as a browser sends it: to the window first (capture), then, unless stopped there, to the focused element and up to the document. */
function press(key: string, { shift = false, repeat = false, ctrl = false }: Press = {}) {
  const props = { key, shiftKey: shift, ctrlKey: ctrl, metaKey: false, altKey: false, repeat };
  const e = { type: "keydown", ...props, target: doc.activeElement, defaultPrevented: false, stopped: false, preventDefault() {
    this.defaultPrevented = true;
  }, stopPropagation() {
    this.stopped = true;
  } };
  for (const l of [...onWindow]) if (l.type === "keydown") l.listener(e);
  if (!e.stopped) doc.dispatch(doc.activeElement, "keydown", props);
  frame();
  return e;
}
/** The frame a browser draws before the next key: the page's frames, then the views' draws. */
function frame(): void {
  doc.animate();
  doc.tick();
}
/** Each key of `keys` in turn (a capital with Shift). */
const typed = (keys: string) => [...keys].forEach((k) => press(k, { shift: k !== k.toLowerCase() }));
function keyUp(key: string): void {
  const e = { type: "keyup", key, preventDefault() {}, stopPropagation() {} };
  for (const l of [...onWindow]) if (l.type === "keyup") l.listener(e);
}
function hashChange(): void {
  for (const l of [...onWindow]) if (l.type === "hashchange") l.listener({ type: "hashchange" });
}

const app = doc.el("div", { id: "app" });
const playerBox = doc.el("div", { id: "player" });
doc.body.append(app, playerBox, doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
for (const id of ["bar-art", "bar-artist", "bar-kick", "bar-sub", "bar-title", "bar-warn", "mini-prog", "npbar", "p-art", "p-artist", "p-from", "p-kick", "p-marks", "p-meta", "p-tint", "p-title", "scrim"]) {
  playerBox.append(doc.el(id === "p-artist" || id === "bar-warn" ? "a" : "div", { id }));
}
g.location = { hash: "#/library" };

const A = "sha256:a", N = "sha256:n", W = "sha256:w", F = "sha256:f";
const path = (h: string, to: string) => "/api/tracks/" + encodeURIComponent(h) + "/" + to;
/** A beat every 500 ms (120 BPM), a bar every 2 s, a phrase every 16 s, over 240 s; rekordbox's. */
const grid = (over: Partial<ApiGrid> = {}): ApiGrid => ({
  bpm: 120,
  bpm_hundredths: 12_000,
  beats_per_bar: 4,
  first_beat_ms: 0,
  nano_bpm: 120_000_000_000,
  first_beat_ns: 0,
  beat_one: 0,
  beat_one_ms: 0,
  first_beat_number: 0,
  by: "rekordbox",
  source: "rekordbox_stick",
  beats_ms: Array.from({ length: 480 }, (_, i) => i * 500),
  bars_ms: Array.from({ length: 120 }, (_, i) => i * 2_000),
  phrases_ms: Array.from({ length: 15 }, (_, i) => i * 16_000),
  ...over,
});
const GRID = grid();
const TIMELINE: ApiTimeline = { duration_ms: 240_000, cues: [], grid: GRID, sections: [] };
const SPECTRUM = path(W, "spectrum");
const META = { version: 1, per_second: 50, sample_rate: 44_100, frames: 240 * 44_100, entries: 12_000, tile_entries: 4_096, entry_bytes: 9, bands: 8, levels: [] };
const band = (name: string, colour: string) => ({ name, range: "0-100 Hz", colour });
const profile = (id: string, name: string, bands: ReturnType<typeof band>[]) => ({ id, name, builtin: true, normalise: "partition", silence_floor: 0, zoom_headroom: 1, bands, weights: [] });
const PROFILES = { active: "rgb", bands: [], profiles: [profile("rgb", "RGB", [band("Low", "#f00")]), profile("blue", "Blue", [band("Deep", "#00f"), band("High", "#0ff")])] };
const GRID_POST = "POST " + path(A, "grid");
const CUE_POST = "POST " + path(A, "cue");
const node = fakeNode({
  ["GET " + path(A, "timeline")]: { status: 200, body: TIMELINE },
  ["GET " + path(N, "timeline")]: { status: 200, body: { ...TIMELINE, grid: null } },
  ["GET " + path(W, "timeline")]: { status: 200, body: TIMELINE },
  ["GET " + path(F, "timeline")]: { status: 500, body: { error: "down" } },
  ["GET " + SPECTRUM + "/meta"]: { status: 200, body: META },
  ["GET /api/waveform/profiles"]: { status: 200, body: PROFILES },
  [GRID_POST]: { status: 200, body: { grid: grid({ first_beat_ms: 1, by: "user" }), cues: [], sections: [] } },
  [CUE_POST]: { status: 200, body: { grid: GRID, cues: [], sections: [] } },
}, [GRID_POST]);

const core = await import("../static/js/core.js");
const player = await import("../static/js/player.js");
const timeline = await import("../static/js/timeline.js");
const lists = await import("../static/js/lists.js");
const { placeholderTrack } = await import("../static/js/logic.js");
const { cueOwnerText } = await import("../static/js/editorLogic.js");
core.init();
player.init();
timeline.init();
lists.init();
for (const type of ["keydown", "keyup", "hashchange"]) pageOwn.set(type, windowHears(type));
const store = core.store as unknown as { tracks: Map<string, ApiTrack>; order: string[]; player: Record<string, unknown> };

const track = (h: string, title: string, spectrum_url: string | null = null): ApiTrack => ({ ...placeholderTrack(h), title, artist: "Ann", spectrum_url });
const ALPHA = track(A, "Alpha");

/** What the page has to do settled, and its frames drawn. */
async function drawn(): Promise<void> {
  await settle();
  doc.animate();
  doc.tick();
  doc.animate();
  await settle();
  doc.animate();
  doc.tick();
}

/** The player as the node answers it: `state` of `now`, a preview when `now` is set, at `at` ms when given. */
const playerBody = (state: string, now: string | null, at?: number) => ({ state, now, queue: [], output: "running", preview: now ? { back_to: null, back_at_ms: null, back_transport: null } : null, ...(at === undefined ? {} : { position_ms: at, duration_ms: 240_000 }) });
async function nodeSays(state: string, now: string | null): Promise<void> {
  core.applyPlayer(playerBody(state, now));
  await drawn();
}

const editor = () => doc.body.querySelector(".editor");
const head = () => editor()!.querySelector(".ed-head")!;
/** The head's notes, by their title's first word: the zoom (Visible), the readout (Bar.beat), the click (c:), the status (A count) and the time (none). */
const note = (first: string) => head().querySelectorAll("span").find((s) => s.title.startsWith(first)) ?? head().querySelectorAll("span").find((s) => !s.title)!;
const zoomNote = () => note("Visible").textContent;
const readout = () => note("Bar.beat").textContent;
const clickNote = () => note("c:").textContent;
const status = () => note("A count").textContent;
const time = () => head().querySelectorAll("span").filter((s) => !s.title).map((s) => s.textContent)[0];
const toastText = () => doc.body.querySelector("#toast-msg")?.textContent ?? "";
const posts = (to: string) => node.posts().filter((s) => s.path === to).map((s) => s.body);
const helpShows = () => !!editor()!.querySelector(".ed-help")?.checkVisibility();
const keymap = () => editor()!.querySelector(".ed-keymap")!;

/** A track row of the page, focused, as the editor is opened from. */
let row: El;
/** Open the editor on `t` from the focused row, and let its timeline load. */
async function open(t: ApiTrack = ALPHA): Promise<El> {
  row.focus();
  lists.editFrom(row, t);
  await drawn();
  return editor()!;
}

function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    if (editor()) {
      hashChange(); // a test that left it open
      keyUp("Escape");
    }
    store.tracks = new Map([ALPHA, track(N, "No grid"), track(W, "Waved", SPECTRUM), track(F, "Failing")].map((t) => [t.hash, t]));
    store.order = [...store.tracks.keys()];
    core.applyPlayer(playerBody("idle", null)); // the timelines fetched before are forgotten (timeline.ts init)
    kept.clear();
    app.replaceChildren();
    row = doc.el("div", { class: "trow", tabindex: "0", "data-mid": A });
    app.append(doc.el("ul", { class: "trows" }, doc.el("li", { "data-at": "0" }, row)));
    app.inert = false;
    playerBox.inert = false;
    node.answers[GRID_POST] = { status: 200, body: { grid: grid({ first_beat_ms: 1, by: "user" }), cues: [], sections: [] } };
    node.answers[CUE_POST] = { status: 200, body: { grid: GRID, cues: [], sections: [] } };
    await drawn();
    node.sent.splice(0);
    pageHeard.splice(0);
    await fn();
  });
}

/* ------------------------------------------------------------ opening and leaving */

test("it opens as a modal dialog named after the track, with the focus, and the page behind inert", async () => {
  const ed = await open();
  assertEquals(
    [ed.getAttribute("role"), ed.getAttribute("aria-modal"), ed.getAttribute("aria-label"), ed.getAttribute("tabindex"), doc.activeElement === ed, app.inert, playerBox.inert],
    ["dialog", "true", "Beat grid editor: Alpha", "-1", true, true, true],
  );
  assertEquals([head().querySelector("h2")!.textContent, zoomNote(), readout(), clickNote(), time()], ["Alpha", "16 s", "1.1 · 120.00 BPM · rekordbox stick", "click off", "0:00 / 4:00"]);
});

test("while it is open no key reaches the page; a second open does nothing", async () => {
  await open();
  typed("jkx");
  lists.editFrom(row, track(N, "No grid"));
  await drawn();
  assertEquals([pageHeard, doc.body.querySelectorAll(".editor").length, editor()!.getAttribute("aria-label")], [[], 1, "Beat grid editor: Alpha"]);
});

test("a menu or confirm over the editor keeps its keys", async () => {
  await open();
  const menu = doc.el("div", { id: "menu" }, doc.el("button", { type: "button" }));
  doc.body.append(menu);
  menu.querySelector("button")!.focus();
  press("j");
  press("Escape");
  menu.remove();
  assertEquals([pageHeard, !!editor()], [["j", "Escape"], true]);
});

test("Esc clears a count, then leaves the selection, then grid mode, then closes the help, and then the editor", async () => {
  await open();
  typed("4");
  const counted = status();
  press("Escape");
  typed("v");
  const selecting = status() !== "";
  press("Escape");
  const unselected = status();
  typed("T");
  const grid = status();
  press("Escape");
  typed("?");
  const help = helpShows();
  press("Escape");
  const steps = [counted, selecting, unselected, grid, help, helpShows(), !!editor()];
  press("Escape");
  assertEquals([...steps, editor(), app.inert, playerBox.inert, pageHeard], ["4", true, "", "GRID", true, false, true, null, false, false, []]);
});

test("a held Esc closes the editor once: its repeats never reach the page, and the next press does", async () => {
  await open();
  press("Escape");
  press("Escape", { repeat: true });
  press("Escape", { repeat: true });
  const held = [...pageHeard];
  keyUp("Escape");
  press("Escape");
  assertEquals([editor(), held, pageHeard, windowHears("keydown"), windowHears("keyup")], [null, [], ["Escape"], 0, 0]);
});

test("Close leaves, and the focus goes back to the row it was opened from", async () => {
  const ed = await open();
  ed.querySelector(".ed-head button")!.click();
  await drawn();
  assertEquals([editor(), doc.activeElement === row, app.inert, windowHears("keydown"), windowHears("hashchange")], [null, true, false, 0, 0]);
});

test("Esc gives the focus back to the row too", async () => {
  await open();
  press("Escape");
  assertEquals([editor(), doc.activeElement === row], [null, true]);
});

test("a change of page closes it, and the row still on the page gets the focus back", async () => {
  await open();
  hashChange();
  assertEquals([editor(), doc.activeElement === row, app.inert], [null, true, false]);
  row.remove();
  await open();
  hashChange();
  assertEquals([editor(), doc.activeElement === row], [null, false]);
});

test("what was inert before it opened stays inert after", async () => {
  playerBox.inert = true;
  await open();
  press("Escape");
  assertEquals([app.inert, playerBox.inert], [false, true]);
});

test("a timeline that can't be fetched says so", async () => {
  const ed = await open(track(F, "Failing"));
  assertEquals([ed.textContent.includes("Timeline unavailable"), ed.querySelector(".ed-canvas")], [true, null]);
  typed("k");
  assertEquals(node.posts(), []);
});

test("a timeline without sections can't be read: the editor says the timeline is unavailable, as for one it can't fetch (#305)", async () => {
  const { sections: _, ...unread } = TIMELINE;
  node.answers["GET " + path(A, "timeline")] = { status: 200, body: unread };
  try {
    const ed = await open();
    assertEquals([ed.textContent.includes("Timeline unavailable"), ed.querySelector(".ed-canvas")], [true, null]);
  } finally {
    node.answers["GET " + path(A, "timeline")] = { status: 200, body: TIMELINE };
  }
});

/* ------------------------------------------------------------ edits */

test("grid edits go to the node one after the other, each against the grid the one before left", async () => {
  await open();
  typed("Tl");
  typed("l");
  await drawn();
  const first = posts(path(A, "grid"));
  node.release(GRID_POST);
  await drawn();
  const second = posts(path(A, "grid"));
  node.release(GRID_POST);
  await drawn();
  assertEquals(first.map((b) => (b as { op: string; ms: number }).op + " " + (b as { ms: number }).ms), ["nudge 1"]);
  assertEquals(second.map((b) => (b as { expect: { first_beat_ms: number } }).expect.first_beat_ms), [0, 1]);
  assertEquals(readout(), "1.1 · 120.00 BPM · edited in MDMA");
});

test("a 409 shows the grid the node has now, and says why", async () => {
  node.answers[GRID_POST] = { status: 409, body: { error: "changed", reason: "grid_changed", grid: grid({ bpm: 128, bpm_hundredths: 12_800 }), cues: [], sections: [] } };
  await open();
  typed("Tb");
  await drawn();
  node.release(GRID_POST);
  await drawn();
  assertEquals([readout(), toastText()], ["1.1 · 128.00 BPM · rekordbox stick", "The grid changed elsewhere; shown now"]);
});

test("mm, mA, dd and dA go to the cue route with what they say", async () => {
  await open();
  typed("K"); // a bar on: 2 s
  for (const keys of ["mm", "mA", "dd", "dA"]) {
    typed(keys);
    await drawn();
  }
  const bodies = posts(path(A, "cue")) as { op: string; slot?: number; target?: unknown; at_ms: number }[];
  assertEquals(bodies.map((b) => [b.op, b.slot ?? b.target ?? null, b.at_ms]), [["memory", null, 2_000], ["hot", 0, 2_000], ["delete", "beat", 2_000], ["delete", { hot: 0 }, 2_000]]);
});

test("a lower-case slot after m, ' or d does nothing and says the slots are A-H; 'A jumps", async () => {
  node.answers[CUE_POST] = { status: 200, body: { grid: GRID, cues: [{ at_ms: 2_000, kind: "hot", label: null, index: 0 }], sections: [] } };
  await open();
  typed("KmA"); // hot cue A at 2 s
  await drawn();
  typed("K");
  for (const keys of ["ma", "da", "'a"]) {
    typed(keys);
    await drawn();
    assertEquals([keys, posts(path(A, "cue")).length, toastText(), readout()], [keys, 1, "Hot cues are A-H", "3.1 · 120.00 BPM · rekordbox stick"]);
  }
  typed("'A");
  await drawn();
  assertEquals(readout(), "2.1 · 120.00 BPM · rekordbox stick");
});

/* ------------------------------------------------------------ rekordbox's cues become yours (#250 C4 S3) */

const HOT_B = [{ at_ms: 4_000, kind: "hot" as const, label: null, index: 1 }];
const IMPORTED = { cues: HOT_B, cue_owner: { by: "imported" as const }, sections: [] };
const ADOPTED = { grid: GRID, cues: HOT_B, cue_owner: { by: "user" as const, from: "rekordbox" as const, at_ms: Date.UTC(2026, 11, 28, 12) }, sections: [] };
/** The adopted readout on this machine's day (the words and the zone are editorLogic.test.js's, pinned to UTC there). */
const YOURS = cueOwnerText(ADOPTED);
const cuesNote = () => note("Whose").textContent;
const headButton = (start: string) => head().querySelectorAll("button").find((b) => b.textContent.startsWith(start)) ?? null;
const confirmBox = () => doc.body.querySelector("#overlays #confirm");
/** Open Alpha with `body` as its timeline (the fixture's put back after). */
async function openWith(body: ApiTimeline): Promise<void> {
  node.answers["GET " + path(A, "timeline")] = { status: 200, body };
  try {
    await open();
  } finally {
    node.answers["GET " + path(A, "timeline")] = { status: 200, body: TIMELINE };
  }
}

test("opening a track with rekordbox's cues writes nothing, says whose they are, and offers to make them yours", async () => {
  await openWith({ ...TIMELINE, ...IMPORTED });
  assertEquals([node.posts(), cuesNote(), headButton("Make these cues yours")?.textContent, headButton("Back to")], [[], "cues: rekordbox's", "Make these cues yours (y)", null]);
});

test("the button and y make them yours, as one write with the cues seen; then the readout and the revert show", async () => {
  node.answers[CUE_POST] = { status: 200, body: ADOPTED };
  await openWith({ ...TIMELINE, ...IMPORTED });
  headButton("Make these cues yours")!.click();
  await drawn();
  assertEquals(posts(path(A, "cue")), [{ op: "adopt", seen: HOT_B }]);
  assertEquals([cuesNote(), headButton("Make these"), headButton("Back to")?.textContent, YOURS.startsWith("cues: yours, from rekordbox · ")], [YOURS, null, "Back to rekordbox's cues (Y)", true]);
  press("Escape");
  await openWith({ ...TIMELINE, ...IMPORTED });
  typed("y");
  await drawn();
  assertEquals(posts(path(A, "cue")).length, 2);
});

test("Y asks before going back to rekordbox's cues: Cancel sends nothing, the yes sends the revert", async () => {
  node.answers[CUE_POST] = { status: 200, body: { grid: GRID, ...IMPORTED } };
  await openWith({ ...TIMELINE, ...ADOPTED });
  typed("Y");
  await drawn();
  const asked = confirmBox()?.querySelector("h3")?.textContent;
  confirmBox()!.querySelectorAll("button").find((b) => b.textContent === "Cancel")!.click();
  await drawn();
  assertEquals([asked, confirmBox(), node.posts()], ["Back to rekordbox's cues?", null, []]);
  headButton("Back to")!.click();
  await drawn();
  confirmBox()!.querySelectorAll("button").find((b) => b.textContent === "Back to rekordbox's")!.click();
  await drawn();
  assertEquals([posts(path(A, "cue")), cuesNote(), !!headButton("Make these cues yours")], [[{ op: "revert", seen: HOT_B }], "cues: rekordbox's", true]);
});

test("a refused adopt or revert is said in plain words and changes nothing shown", async () => {
  for (const [reason, want] of [["nothing_to_adopt", "No rekordbox cues to make yours"], ["no_grid", "No beat grid for cues"], ["not_rekordbox", "These cues aren't all rekordbox's, so they can't be adopted"]]) {
    node.answers[CUE_POST] = { status: 422, body: { error: "refused", reason } };
    await openWith({ ...TIMELINE, ...IMPORTED });
    typed("y");
    await drawn();
    assertEquals([reason, toastText(), cuesNote()], [reason, want, "cues: rekordbox's"]);
    press("Escape");
  }
  node.answers[CUE_POST] = { status: 422, body: { error: "refused", reason: "not_adopted" } };
  await openWith({ ...TIMELINE, ...ADOPTED });
  typed("Y");
  await drawn();
  confirmBox()!.querySelectorAll("button").find((b) => b.textContent === "Back to rekordbox's")!.click();
  await drawn();
  assertEquals([toastText(), cuesNote()], ["These cues aren't from rekordbox: nothing to go back to", YOURS]);
});

test("a 409 on an adopt says the cues changed and shows the node's", async () => {
  node.answers[CUE_POST] = { status: 409, body: { error: "changed", reason: "cue_changed", ...ADOPTED } };
  await openWith({ ...TIMELINE, ...IMPORTED });
  typed("y");
  await drawn();
  assertEquals([toastText(), cuesNote()], ["The cue changed elsewhere; shown now", YOURS]);
});

test("dB on rekordbox's hot cue is refused, and says which key makes the cues yours", async () => {
  node.answers[CUE_POST] = { status: 422, body: { error: "refused", reason: "no_cue_here" } };
  await openWith({ ...TIMELINE, ...IMPORTED });
  typed("dB");
  await drawn();
  assertEquals(toastText(), "No hot cue B of yours: these cues are rekordbox's; y makes them yours");
});

test("dB on a track whose rekordbox cues have no B is refused without the hint: there is nothing to make yours there", async () => {
  node.answers[CUE_POST] = { status: 422, body: { error: "refused", reason: "no_cue_here" } };
  await openWith({ ...TIMELINE, ...IMPORTED, cues: [{ at_ms: 4_000, kind: "hot", label: null, index: 0 }] });
  typed("dB");
  await drawn();
  assertEquals(toastText(), "No hot cue B of yours");
});

test("ml likes the track the editor is on, as m does on the page, and again unlikes it; the page hears neither", async () => {
  const marked = (marks: string[]) => ({ status: 200, body: { changed: [A], tracks: [{ ...ALPHA, marks }] } });
  node.answers["POST /api/marks"] = marked(["liked"]);
  await open();
  typed("ml");
  await drawn();
  assertEquals([posts("/api/marks"), toastText(), core.marksOf(A), !!editor()], [[{ action: "mark", hashes: [A], mark: "liked" }], "Liked “Alpha”", ["liked"], true]);
  node.answers["POST /api/marks"] = marked([]);
  typed("ml");
  await drawn();
  assertEquals([posts("/api/marks").at(-1), toastText(), core.marksOf(A), pageHeard], [{ action: "unmark", hashes: [A], mark: "liked" }, "Unliked “Alpha”", [], []]);
  delete node.answers["POST /api/marks"];
});

test("v selects from the cursor's beat, and the status says what is selected", async () => {
  await open();
  typed("vKK");
  const selected = status();
  press("Escape");
  assertEquals([selected, status()], ["SEL 8 beats (2 bars)", ""]);
});

/* ------------------------------------------------------------ the preview */

test("Space starts the preview at the cursor, pauses it where it is (the cursor goes there) and resumes it", async () => {
  node.answers["POST /api/preview"] = { status: 200, body: playerBody("playing", A, 2_000) };
  node.answers["POST /api/pause"] = { status: 200, body: playerBody("paused", A, 5_500) };
  node.answers["POST /api/resume"] = { status: 200, body: playerBody("playing", A, 5_500) };
  await open();
  typed("K");
  press(" ");
  await drawn();
  press(" ");
  await drawn();
  const paused = time();
  press(" ");
  await drawn();
  assertEquals(node.posts().map((s) => s.path), ["/api/preview", "/api/pause", "/api/resume"]);
  assertEquals([posts("/api/preview"), paused], [[{ hash: A, from_ms: 2_000 }], "0:05 / 4:00"]);
  typed("''");
  assertEquals(time(), "0:02 / 4:00");
});

test("while its preview runs a cursor move seeks it; closing stops it", async () => {
  node.answers["POST /api/preview"] = { status: 200, body: playerBody("playing", A, 0) };
  node.answers["POST /api/seek"] = { status: 200, body: playerBody("playing", A, 2_000) };
  node.answers["POST /api/preview/back"] = { status: 200, body: playerBody("idle", null) };
  await open();
  press(" ");
  await drawn();
  typed("K");
  await drawn();
  press("Escape");
  await drawn();
  assertEquals(node.posts().map((s) => s.path), ["/api/preview", "/api/seek", "/api/preview/back"]);
  assertEquals(posts("/api/seek"), [{ to_ms: 2_000, placement: "free", hash: A }]);
});

test("closing leaves a preview started elsewhere playing, and a move does not seek it", async () => {
  await nodeSays("playing", A);
  await open();
  typed("K");
  press("Escape");
  await drawn();
  assertEquals(node.posts(), []);
});

test("a preview the node gives no position for has no playhead: the view stays on the cursor as it moves (#250)", async () => {
  // As on stage2 without speakers: the preview plays (output absent) and the node never says where it is.
  const noPosition = { ...playerBody("playing", A), output: "absent" };
  core.applyPlayer(noPosition);
  await drawn();
  const ed = await open();
  const strip = ed.querySelector(".ed-overview .tl-bar")!;
  const at = (cls: string) => strip.querySelector("." + cls)?.style.getPropertyValue("--at") ?? null;
  const seen: (string | null)[][] = [];
  for (const k of ["K", "K", "l", "PageDown"]) {
    press(k, { shift: k === "K" });
    progressTick(); // wakes the editor's frame, as every 500 ms while it plays
    await drawn();
    seen.push([time(), at("tl-head"), at("tl-win")]);
  }
  const pct = (ms: number) => (ms / 240_000) * 100 + "%";
  // A 16 s window centred on the cursor; never back at the start.
  assertEquals(seen, [
    ["0:02 / 4:00", pct(2_000), "0%"],
    ["0:04 / 4:00", pct(4_000), "0%"],
    ["0:16 / 4:00", pct(16_000), pct(8_000)],
    ["0:32 / 4:00", pct(32_000), pct(24_000)],
  ]);
});

test("the player's position is none until the node says where it is, then that; the bar still draws from 0", async () => {
  core.applyPlayer(playerBody("playing", A));
  const unsaid = player.position();
  core.applyPlayer(playerBody("playing", A, 5_000));
  const said = player.position();
  core.applyPlayer(playerBody("idle", null));
  assertEquals([unsaid.at, unsaid.pos, said.at, said.pos, player.position().at], [null, 0, 5_000, 5_000, null]);
});

test("a refused edit says the node's words: a loop of no beats (422 empty_loop)", async () => {
  node.answers[CUE_POST] = { status: 422, body: { error: "empty", reason: "empty_loop" } };
  await open();
  typed("mm");
  await drawn();
  assertEquals([posts(path(A, "cue")).length, toastText()], [1, "A loop needs at least one beat"]);
});

test("a hot cue set in the editor is the timeline the deck shows after Esc, without asking the node again", async () => {
  const cue = { at_ms: 0, kind: "hot", label: null, index: 0 };
  node.answers[CUE_POST] = { status: 200, body: { grid: GRID, cues: [cue], sections: [] } };
  await nodeSays("playing", A); // a preview from a list: the deck keeps its timeline
  await open();
  typed("mA");
  await drawn();
  press("Escape");
  const kept = await timeline.loadTimeline(ALPHA);
  assertEquals([kept.data.cues, node.sent.filter((s) => s.path === path(A, "timeline")).length], [[cue], 1]);
});

/* ------------------------------------------------------------ your own phrases (#305 S1, Ludwig 1854, 1855, 1858) */

const SECTIONS_POST = "POST " + path(A, "sections");
/** GRID after 4>: the Drop at beat 48 (24 s), the guides 16 bars from it. */
const PUSHED = grid({ by: "user", phrases_ms: [0, ...Array.from({ length: 14 }, (_, i) => 24_000 + i * 16_000)] });
const PUSHED_SECTIONS = [{ beat: 48, at_ms: 24_000, kind: "drop" as const }];
/** The overview's phrase tints: type, name and where. */
const tints = () => editor()!.querySelectorAll(".ed-overview .tl-sec").map((t) => [t.getAttribute("class"), t.getAttribute("data-text"), t.style.getPropertyValue("--sec"), t.style.getPropertyValue("--at"), t.style.getPropertyValue("--w")]);

test("4> moves the next start: the node is asked, l lands on the new guide, the overview tints the phrase, and the deck keeps it after Esc", async () => {
  node.answers[SECTIONS_POST] = { status: 200, body: { grid: PUSHED, cues: [], cue_owner: { by: "imported" }, sections: PUSHED_SECTIONS } };
  await nodeSays("playing", A); // a preview from a list: the deck keeps its timeline
  await open();
  assertEquals(tints(), []); // no starts, no tint
  typed("4>");
  await drawn();
  const expect = { first_beat_ms: 0, bpm_hundredths: 12_000, nano_bpm: 120_000_000_000, first_beat_ns: 0, beats_per_bar: 4, beat_one: 0 };
  assertEquals(posts(path(A, "sections")), [{ op: "tail", at_ms: 0, bars: 4, expect, sections: [] }]);
  // The Drop runs from 24 s to the end (240 s); the bars before it get no tint.
  assertEquals(tints(), [["tl-sec", "Drop", "var(--phrase-drop)", "10%", "90%"]]);
  typed("l");
  await drawn();
  assertEquals(time(), "0:24 / 4:00");
  press("Escape");
  const kept = await timeline.loadTimeline(ALPHA);
  assertEquals([kept.data.sections, kept.data.grid?.phrases_ms.slice(0, 3)], [PUSHED_SECTIONS, [0, 24_000, 40_000]]);
  delete node.answers[SECTIONS_POST];
});

test("pd asks the node for a Drop on the cursor's bar, and dp to remove the cursor's phrase start", async () => {
  node.answers[SECTIONS_POST] = { status: 200, body: { grid: GRID, cues: [], sections: [{ beat: 0, at_ms: 0, kind: "drop" }] } };
  await open();
  typed("pd");
  await drawn();
  typed("dp");
  await drawn();
  const expect = { first_beat_ms: 0, bpm_hundredths: 12_000, nano_bpm: 120_000_000_000, first_beat_ns: 0, beats_per_bar: 4, beat_one: 0 };
  assertEquals(posts(path(A, "sections")), [{ op: "place", at_ms: 0, kind: "drop", expect, sections: [] }, { op: "remove", at_ms: 0, expect, sections: [{ beat: 0, kind: "drop" }] }]);
  delete node.answers[SECTIONS_POST];
});

test("a refused phrase edit says why", async () => {
  for (const [reason, keys, want] of [
    ["would_cross", ">", "That would move the next phrase's start onto or past the start after it, or past the track's end"],
    ["would_cross", "<", "That would move the next phrase's start onto or before the start before it, or before the track's start"],
    ["no_next_start", ">", "No phrase starts after the cursor"],
    ["no_phrase", "dp", "The cursor isn't in a phrase of yours"],
    ["no_length", ">", "The track's length isn't known yet, so its phrases can't be moved"],
    ["no_grid", "pi", "No beat grid for phrases"],
  ]) {
    node.answers[SECTIONS_POST] = { status: 422, body: { error: "refused", reason } };
    await open();
    typed(keys);
    await drawn();
    assertEquals([reason, keys, toastText()], [reason, keys, want]);
    press("Escape");
    await drawn();
  }
  node.answers[SECTIONS_POST] = { status: 409, body: { error: "changed", reason: "sections_changed", grid: PUSHED, cues: [], sections: PUSHED_SECTIONS } };
  await open();
  typed(">");
  await drawn();
  typed("l");
  await drawn();
  assertEquals([toastText(), time()], ["The phrases changed elsewhere; shown now", "0:24 / 4:00"]);
  delete node.answers[SECTIONS_POST];
});

test("an answer without sections can't be read: it says so and shows nothing new, never no starts", async () => {
  node.answers[SECTIONS_POST] = { status: 200, body: { grid: PUSHED, cues: [], cue_owner: { by: "imported" } } };
  await open();
  typed(">");
  await drawn();
  typed("l");
  await drawn();
  assertEquals([toastText(), time()], ["Couldn't move the next phrase's start: The node's answer could not be read.", "0:16 / 4:00"]);
  delete node.answers[SECTIONS_POST];
});

test("the help lists p, dp, > and <, and grid mode's B for bar 1", async () => {
  await open();
  typed("?");
  await drawn();
  const terms = editor()!.querySelectorAll(".ed-help dt").map((dt) => dt.textContent);
  assertEquals(["p", "dp", ">", "<", "B (grid mode)"].map((t) => terms.includes(t)), [true, true, true, true, true]);
  assertEquals(terms.includes("p (grid mode)"), false);
});

test("an edit heard while the editor's preview plays with the click on starts it again from the cursor", async () => {
  node.answers["POST /api/preview"] = { status: 200, body: playerBody("playing", A, 0) };
  await open();
  typed("c");
  press(" ");
  await drawn();
  typed("Tl");
  await drawn();
  node.release(GRID_POST);
  await drawn();
  assertEquals(posts("/api/preview"), [{ hash: A, from_ms: 0, click: true }, { hash: A, from_ms: 0, click: true }]);
});

test("a refused start is not the editor's: the next Space asks again, and closing stops nothing", async () => {
  node.answers["POST /api/preview"] = { status: 409, body: { error: "busy" } };
  await open();
  press(" ");
  await drawn();
  press(" ");
  await drawn();
  press("Escape");
  await drawn();
  assertEquals(node.posts().map((s) => s.path), ["/api/preview", "/api/preview"]);
});

test("c is refused without a beat grid; with one it turns the click on, in the next preview", async () => {
  node.answers["POST /api/preview"] = { status: 200, body: playerBody("playing", N, 0) };
  await open(track(N, "No grid"));
  typed("c");
  await drawn();
  assertEquals([clickNote(), toastText(), readout()], ["click off", "No beat grid to click along with", "No beat grid for this track"]);
  press("Escape");
  node.answers["POST /api/preview"] = { status: 200, body: playerBody("playing", A, 0) };
  await open();
  typed("c");
  press(" ");
  await drawn();
  assertEquals([clickNote(), posts("/api/preview")], ["click on", [{ hash: A, from_ms: 0, click: true }]]);
});

/* ------------------------------------------------------------ the views */

test("+ and -, and a pinch (Ctrl+wheel) anywhere in it, zoom, and the zoom is kept", async () => {
  const ed = await open();
  typed("+");
  const zoomedIn = zoomNote();
  typed("-");
  typed("-");
  const zoomedOut = zoomNote();
  const pinch = ed.querySelector(".ed-head")!.wheel({ ctrlKey: true, deltaY: -140 }); // spread: in, two steps' worth
  await drawn();
  const plain = ed.querySelector(".ed-head")!.wheel({ deltaY: -140 });
  assertEquals([zoomedIn, zoomedOut, zoomNote(), kept.get("mdma-editor-zoom"), pinch.defaultPrevented, plain.defaultPrevented], ["8 s", "32 s", "8 s", "8", true, false]);
});

test("a click on the overview moves the cursor there, and '' goes back", async () => {
  const ed = await open();
  const bar = ed.querySelector(".tl-bar")!;
  bar.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 160, right: 400, bottom: 160, x: 0, y: 0 }) as never;
  doc.dispatch(bar, "click", { clientX: 100, altKey: false });
  await drawn();
  const clicked = time();
  typed("''");
  assertEquals([clicked, time()], ["1:00 / 4:00", "0:00 / 4:00"]);
});

test("an edit keeps both views on the page, and the overview shows the cue it set: nothing is drawn anew (#262 S2c)", async () => {
  node.answers[CUE_POST] = { status: 200, body: { grid: GRID, cues: [{ at_ms: 0, kind: "hot", label: null, index: 0 }], sections: [] } };
  const ed = await open();
  const [canvas, bar] = [ed.querySelector(".ed-canvas"), ed.querySelector(".tl-bar")];
  const cues = () => bar!.querySelectorAll(".tl-cue").map((c) => c.getAttribute("data-text"));
  const before = cues();
  typed("mA");
  await drawn();
  assertEquals([!!canvas, ed.querySelector(".ed-canvas") === canvas, !!bar, ed.querySelector(".tl-bar") === bar, before, cues()], [true, true, true, true, [], ["A"]]);
});

test("a waveform tile that fails shows the views again without the waveform, the cursor, window and selection still drawn", async () => {
  const ed = await open(track(W, "Waved", SPECTRUM));
  typed("vK"); // the cursor at 2 s, a bar selected
  const canvas = ed.querySelector(".ed-overview .tl-bar canvas")!;
  doc.resize(canvas, { width: 400, height: 160 }); // the strip renders at its size: its tiles are offline
  await drawn();
  const bar = ed.querySelector(".ed-overview .tl-bar")!;
  const at = (cls: string) => bar.querySelector("." + cls)?.style.getPropertyValue("--at") ?? null;
  assertEquals(
    [bar.getAttribute("class"), ed.querySelector(".tl-wf-row")!.textContent.startsWith("Waveform unavailable"), at("tl-head"), at("tl-win") !== null, at("tl-sel"), ed.querySelectorAll(".ed-overview .tl-bar").length],
    ["tl-bar", true, (2_000 / 240_000) * 100 + "%", true, "0%", 1],
  );
});

test("a focused profile picker keeps its arrows and page keys: the cursor stays and the key's default is taken", async () => {
  const ed = await open(track(W, "Waved", SPECTRUM));
  (ed.querySelector("select.tl-profile") as El).focus();
  const keys = ["ArrowRight", "PageDown"].map((k) => press(k).defaultPrevented);
  assertEquals([keys, time()], [[false, false], "0:00 / 4:00"]);
});

test("a track with a waveform shows the profile picker and the legend; a pick is kept and both follow it", async () => {
  const ed = await open(track(W, "Waved", SPECTRUM));
  const select = () => ed.querySelector("select.tl-profile")!;
  const chosen = () => select().value;
  const legend = () => ed.querySelector(".ed-colours")!.textContent;
  const before = [chosen(), legend()];
  select().value = "blue";
  doc.dispatch(select(), "change");
  await drawn();
  assertEquals([...before, chosen(), legend(), kept.get("mdma-waveform-profile")], ["rgb", "Low 0-100 Hz", "blue", "Deep 0-100 HzHigh 0-100 Hz", "blue"]);
});

/* ------------------------------------------------------------ the keymap and the help */

test("the keymap shows the keys of the mode: normal, grid mode, and what finishes a pending key", async () => {
  await open();
  const modes = [keymap().dataset.mode];
  const normal = keymap().textContent;
  typed("T");
  modes.push(keymap().dataset.mode);
  const grid = keymap().textContent;
  press("Escape");
  typed("m");
  modes.push(keymap().dataset.mode);
  press("Escape");
  modes.push(keymap().dataset.mode);
  assertEquals([modes, normal.includes("beat fwd"), normal.includes("1 ms earlier"), grid.includes("1 ms earlier"), keymap().getAttribute("role")], [["normal", "grid", "m", "normal"], true, false, true, "group"]);
});

test("? shows the help, the whole keymap, and ? again hides it", async () => {
  const ed = await open();
  typed("?");
  const shown = [helpShows(), ed.querySelectorAll(".ed-help dt").length > 30, ed.querySelector(".ed-help dt")!.textContent];
  typed("?");
  assertEquals([...shown, helpShows()], [true, true, "j", false]);
});

test("the deck's keys move the cursor as on the deck: → n beats (the deck's n), . changes n for both, Shift+→ a bar, PageDown a phrase", async () => {
  const ed = await open();
  press("ArrowRight");
  const beats = time(); // n is 8 beats of 500 ms
  press(".");
  const said = toastText();
  press("ArrowRight");
  const more = time();
  press("ArrowRight", { shift: true });
  const bar = time();
  press("PageDown");
  typed("?");
  const rows = ed.querySelectorAll(".ed-help dt").filter((dt) => dt.textContent === "←/→").length;
  assertEquals([beats, said, kept.get("mdma-beat-step"), more, bar, time(), rows, pageHeard], ["0:04 / 4:00", "16 beats a step", "16", "0:12 / 4:00", "0:14 / 4:00", "0:16 / 4:00", 1, []]);
});

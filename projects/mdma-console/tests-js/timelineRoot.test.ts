/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The preview deck's timeline as an utsikt root (timeline.ts, #262 S2b), on an in-memory page behind a faked node:
// the step buttons and the n buttons with the step size kept in this browser, a pin's seek, Compute waveform and
// its rechecks on the test's clock, the profile picked and remembered, a focused step button that keeps its node
// across the state's changes, and `tlUpdate` as data. The deck around it is workbench.test.ts's.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, clock, fakeNode, settle } from "./fakeNode.ts";
import { frames } from "../static/js/ui/frame.ts";
import type { ApiTimeline, ApiTrack } from "../types/api.d.ts";

const kept = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", {
  configurable: true,
  value: { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, String(v)), removeItem: (k: string) => void kept.delete(k) },
});

const doc = new Browser();
install(doc);
const g = globalThis as Record<string, unknown>;
g.setInterval = () => 0; // player.js's progress tick
g.innerWidth = 1280;
doc.body.append(doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
// What player.js draws into: the bar and the full player.
for (const id of ["app", "bar-art", "bar-artist", "bar-kick", "bar-sub", "bar-title", "bar-warn", "mini-prog", "npbar", "p-art", "p-artist", "p-from", "p-kick", "p-marks", "p-meta", "p-tint", "p-title", "player", "scrim"]) {
  doc.body.append(doc.el(id === "p-artist" || id === "bar-warn" ? "a" : "div", { id }));
}

const A = "sha256:a", B = "sha256:b", C = "sha256:c";
const enc = encodeURIComponent;
const SPECTRUM_A = "/api/tracks/" + enc(A) + "/spectrum";
const SPECTRUM_B = "/api/tracks/" + enc(B) + "/spectrum";
const GRID = {
  bars_ms: Array.from({ length: 120 }, (_, i) => i * 2_000),
  phrases_ms: Array.from({ length: 15 }, (_, i) => i * 16_000),
  beats_ms: Array.from({ length: 480 }, (_, i) => i * 500),
} as unknown as ApiTimeline["grid"];
const HOT = [{ at_ms: 30_000, kind: "hot" as const, label: null, index: 0 }, { at_ms: 60_000, kind: "hot" as const, label: "Drop", index: 1 }];
const TIMELINE: ApiTimeline = { duration_ms: 240_000, cues: HOT, grid: GRID, sections: [] };
const META = { version: 1, per_second: 50, sample_rate: 44_100, frames: 240 * 44_100, entries: 12_000, tile_entries: 4_096, entry_bytes: 9, bands: 8, levels: [] };
const profile = (id: string, name: string) => ({ id, name, builtin: true, normalise: "partition", silence_floor: 0, zoom_headroom: 1, bands: [], weights: [] });
const PROFILES = { active: "rgb", bands: [], profiles: [profile("rgb", "RGB"), profile("blue", "Blue")] };
const WAVEFORM_B = "POST /api/tracks/" + enc(B) + "/waveform";
const WAVEFORM_C = "POST /api/tracks/" + enc(C) + "/waveform";
/** The requests the node holds until released; a test may hold more for a while. */
const HELD = [WAVEFORM_B, WAVEFORM_C];
const SEEK = "POST /api/seek";
const node = fakeNode({
  ["GET /api/tracks/" + enc(A) + "/timeline"]: { status: 200, body: TIMELINE },
  ["GET /api/tracks/" + enc(B) + "/timeline"]: { status: 200, body: { ...TIMELINE, grid: null } },
  ["GET " + SPECTRUM_A + "/meta"]: { status: 200, body: META },
  ["GET /api/waveform/profiles"]: { status: 200, body: PROFILES },
  [WAVEFORM_B]: { status: 200, body: { status: "queued" } },
  // C has a grid and no spectrum; computing it, the node says it is done, and none is found after: nothing to say.
  ["GET /api/tracks/" + enc(C) + "/timeline"]: { status: 200, body: TIMELINE },
  [WAVEFORM_C]: { status: 200, body: { status: "complete" } },
}, HELD);

const core = await import("../static/js/core.js");
const player = await import("../static/js/player.js");
const timeline = await import("../static/js/timeline.ts");
const { placeholderTrack, NO_GRID } = await import("../static/js/logic.js");
const { RECHECK_MS } = await import("../static/js/waveformDraw.js");
core.init();
player.init();
timeline.init();
const store = core.store as unknown as { tracks: Map<string, ApiTrack>; order: string[]; player: Record<string, unknown> };

const track = (h: string, spectrum_url: string | null): ApiTrack => ({ ...placeholderTrack(h), title: h, spectrum_url });
const TRACK_A = track(A, SPECTRUM_A), TRACK_B = track(B, null), TRACK_C = track(C, null);

async function drawn(): Promise<void> {
  await settle();
  doc.tick();
  doc.animate();
  doc.tick();
}

/** The node previews `now`, as the player's event says. */
function previewing(now: string): void {
  Object.assign(store.player, { state: "playing", now, queue: [], output: "running", preview: { held: null } });
  node.answers["POST /api/seek"] = { status: 200, body: store.player };
  core.emit("player");
}

/** A deck's timeline in a slot of its own, showing `t` previewed, on the test's clock. */
async function deck(t: ApiTrack) {
  store.tracks = new Map([[A, TRACK_A], [B, TRACK_B], [C, TRACK_C]]);
  store.order = [A, B, C];
  previewing(t.hash);
  const slot = doc.el("div");
  doc.body.append(slot);
  const time = clock();
  const world = { doc, frames: frames((f) => doc.frame(f)), report: (e: unknown) => { throw e; }, env: time.env };
  const tl = timeline.deckTimeline(slot as never, world);
  tl.show(t);
  await drawn();
  node.sent.splice(0);
  const q = (sel: string) => slot.querySelector(sel);
  const qa = (sel: string) => slot.querySelectorAll(sel);
  return { slot, tl, time, q, qa, stop: () => (tl.stop(), slot.remove()) };
}

const seeks = () => node.posts().filter((s) => s.path === "/api/seek").map((s) => s.body);
const toastText = () => doc.body.querySelector("#toast-msg")!.textContent;
const pressedN = (qa: (s: string) => El[]) => qa("[data-n]").filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.dataset.n);
const stepLabels = (qa: (s: string) => El[]) => qa("[data-beats]").map((b) => [b.textContent, b.getAttribute("aria-disabled") === "true", b.getAttribute("title")]);

Deno.test("the timeline: pins over the strip, then the waveform's row, then the steps, the n buttons and the time", async () => {
  const d = await deck(TRACK_A);
  try {
    const kids = (d.q(".tl-root")!.children as El[]).map((k) => k.getAttribute("class"));
    const pins = d.qa(".tl-pin").map((p) => [p.textContent, p.style.getPropertyValue("--at"), p.getAttribute("title")]);
    assertEquals([d.q(".tl")!.hasAttribute("aria-busy"), d.q(".tl-strip .tl-bar") !== null, kids], [false, true, ["tl-pins", "tl-wf-row", "tl-ctl"]]);
    // The slots' letters, A to H as everywhere (#250 F4), with a cue's own name when it has one.
    assertEquals(pins, [["A", "12.5%", "Jump to A · 0:30"], ["B Drop", "25%", "Jump to B Drop · 1:00"]]);
    assertEquals(d.q(".tl-time")!.textContent, "0:00 / 4:00");
  } finally {
    d.stop();
  }
});

Deno.test("the pins, the strip's lines and the time share one duration: the player's when it says one, not the timeline's", async () => {
  core.handleServerEvent({ type: "PositionUpdate", hash: C, position_ms: 0, duration_ms: 480_000 });
  const d = await deck(TRACK_C);
  try {
    const pins = d.qa(".tl-pin").map((p) => p.style.getPropertyValue("--at"));
    const phrases = d.qa(".tl-phrase").slice(1, 2).map((i) => i.style.getPropertyValue("--at"));
    assertEquals([pins, phrases, d.q(".tl-time")!.textContent], [["6.25%", "12.5%"], ["3.3333333333333335%"], "0:00 / 8:00"]);
  } finally {
    d.stop();
  }
});

Deno.test("the step buttons step n beats of the previewed track; without a grid they are off (aria-disabled, so they keep the focus) and say why", async () => {
  const a = await deck(TRACK_A);
  try {
    const labels = stepLabels(a.qa);
    a.q('[data-beats="1"]')!.click();
    await drawn();
    a.q('[data-beats="-1"]')!.click();
    await drawn();
    assertEquals(labels, [["−8", false, "Back 8 beats (← · Shift+← for a bar · PageUp for a phrase)"], ["+8", false, "Forward 8 beats (→ · Shift+→ for a bar · PageDown for a phrase)"]]);
    assertEquals(seeks(), [{ by_beats: 8, hash: A }, { by_beats: -8, hash: A }]);
  } finally {
    a.stop();
  }
  const b = await deck(TRACK_B);
  try {
    const step = b.q('[data-beats="1"]')!;
    step.focus();
    step.click();
    await drawn();
    assertEquals(stepLabels(b.qa), [["−8", true, NO_GRID], ["+8", true, NO_GRID]]);
    assertEquals([seeks(), b.q('[data-beats="1"]')!.hasAttribute("disabled"), doc.activeElement === step], [[], false, true]);
  } finally {
    b.stop();
  }
});

Deno.test("an n button sets the step size, kept in this browser: the next timeline starts with it", async () => {
  const a = await deck(TRACK_A);
  try {
    a.qa("[data-n]").find((b) => b.dataset.n === "32")!.click();
    await drawn();
    assertEquals([pressedN(a.qa), stepLabels(a.qa).map((l) => l[0]), kept.get("mdma-beat-step")], [["32"], ["−32", "+32"], "32"]);
    a.q('[data-beats="1"]')!.click();
    await drawn();
    assertEquals(seeks(), [{ by_beats: 32, hash: A }]);
  } finally {
    a.stop();
  }
  const again = await deck(TRACK_A);
  try {
    assertEquals(pressedN(again.qa), ["32"]);
  } finally {
    again.stop();
    kept.delete("mdma-beat-step");
  }
});

Deno.test("a pin seeks exactly to its hot cue, naming the track", async () => {
  const d = await deck(TRACK_A);
  try {
    d.qa(".tl-pin")[1]!.click();
    await drawn();
    assertEquals(seeks(), [{ to_ms: 60_000, placement: "free", hash: A }]);
  } finally {
    d.stop();
  }
});

Deno.test("a step whose seek the node refused leaves no cursor: the next step goes from the playhead", async () => {
  const d = await deck(TRACK_A);
  core.handleServerEvent({ type: "PositionUpdate", hash: A, position_ms: 0, duration_ms: 240_000 }); // the playhead the steps go from once no cursor holds
  const kept = node.answers[SEEK]!;
  try {
    node.answers[SEEK] = { status: 409, body: { error: "Not now" } };
    doc.press("PageDown");
    await drawn();
    node.answers[SEEK] = kept;
    doc.press("PageDown");
    await drawn();
    assertEquals(seeks().map((b) => (b as { to_ms: number }).to_ms), [16_000, 16_000]);
  } finally {
    node.answers[SEEK] = kept;
    d.stop();
  }
});

Deno.test("a step's seek that another seek stood in for leaves no cursor; one still out keeps it", async () => {
  const d = await deck(TRACK_A);
  core.handleServerEvent({ type: "PositionUpdate", hash: A, position_ms: 0, duration_ms: 240_000 }); // the playhead the steps go from once no cursor holds
  HELD.push(SEEK);
  try {
    doc.press("PageDown"); // sent, and held: the cursor is on 16 s
    await drawn();
    doc.press("PageDown"); // from the cursor: 32 s, waiting its turn
    await drawn();
    void player.seekTo(100_000, { hash: A }); // the player's range: it stands in for the step's seek
    await drawn();
    node.release(SEEK);
    await drawn();
    node.release(SEEK);
    await drawn();
    core.handleServerEvent({ type: "PositionUpdate", hash: A, position_ms: 1_000, duration_ms: 240_000 });
    doc.press("PageDown"); // from the playhead, not from the cursor's 32 s
    await drawn();
    node.release(SEEK);
    await drawn();
    assertEquals(seeks().map((b) => (b as { to_ms: number }).to_ms), [16_000, 100_000, 16_000]);
  } finally {
    HELD.splice(HELD.indexOf(SEEK), 1);
    node.release(SEEK);
    await drawn();
    d.stop();
  }
});

Deno.test("a key a focused element already took (a list row paging its rows) is not the timeline's too; one it leaves is", async () => {
  const d = await deck(TRACK_A);
  const row = doc.el("div", { tabindex: "0" });
  doc.body.append(row);
  row.addEventListener("keydown", (e: Event) => (e as KeyboardEvent).key === "PageDown" && e.preventDefault());
  try {
    row.focus();
    doc.press("PageDown");
    await drawn();
    const taken = seeks();
    doc.press("PageUp");
    await drawn();
    assertEquals([taken, seeks()], [[], [{ to_ms: 0, placement: "free", hash: A }]]);
  } finally {
    row.remove();
    d.stop();
  }
});

Deno.test("the preview keys: , and . cycle n round, 1 and 2 jump to their hot cues, 3 says C is none; held, each acts once", async () => {
  const d = await deck(TRACK_A);
  try {
    for (const k of [",", ",", ",", "."]) doc.press(k);
    await drawn();
    const n = pressedN(d.qa);
    doc.press("1");
    doc.press("2", { repeat: true } as never);
    doc.press("3");
    await drawn();
    assertEquals([n, seeks(), toastText()], [["1"], [{ to_ms: 30_000, placement: "free", hash: A }], "No hot cue C"]);
  } finally {
    d.stop();
    kept.delete("mdma-beat-step");
  }
});

Deno.test("' then B seeks hot cue B; ' then C says there is none; ' then b says the slots are capitals, and a held ' keeps waiting", async () => {
  const d = await deck(TRACK_A);
  try {
    const quote = doc.press("'");
    doc.press("'", { repeat: true } as never);
    doc.press("Shift", { shiftKey: true });
    doc.press("B", { shiftKey: true });
    await drawn();
    const jumped = seeks();
    doc.press("'");
    doc.press("C", { shiftKey: true });
    await drawn();
    const none = toastText();
    doc.press("'");
    doc.press("b");
    await drawn();
    assertEquals([quote.defaultPrevented, jumped, none, toastText(), seeks().length], [true, [{ to_ms: 60_000, placement: "free", hash: A }], "No hot cue C", "Hot cues are A-H", 1]);
  } finally {
    d.stop();
  }
});

Deno.test("the editor's , and . set the deck's n too (setStep): it shows, and is kept", async () => {
  const d = await deck(TRACK_A);
  try {
    timeline.setStep(16);
    await drawn();
    assertEquals([pressedN(d.qa), timeline.stepNow()], [["16"], 16]);
  } finally {
    d.stop();
    kept.delete("mdma-beat-step");
  }
});

Deno.test("Compute waveform asks the node, held while it answers; queued, it asks for the spectrum again at each recheck, then says it is not available yet", async () => {
  // The catalogue read again names B's spectrum; the node has none yet (404) at each recheck.
  node.answers["GET /api/tracks"] = { status: 200, body: [TRACK_A, track(B, SPECTRUM_B)] };
  node.answers["GET " + SPECTRUM_B + "/meta"] = { status: 404, body: { error: "none" } };
  const d = await deck(TRACK_B);
  try {
    const row = () => d.q(".tl-wf-row")!.textContent;
    const button = () => d.qa(".tl-wf-row button").find((b) => b.textContent === "Compute waveform") ?? null;
    const before = row();
    button()!.click();
    await drawn();
    const held = [button()!.getAttribute("disabled"), node.posts().map((s) => s.path)];
    button()!.click(); // held: nothing more is sent
    node.release(WAVEFORM_B);
    await drawn();
    const queued = [row(), button(), node.posts().length];
    const metas = () => node.sent.filter((s) => s.path === SPECTRUM_B + "/meta").length;
    const asked: number[] = [];
    for (const ms of RECHECK_MS) {
      await d.time.pass(ms);
      await drawn();
      asked.push(metas());
    }
    assertEquals([before, held, queued], ["No waveform yetCompute waveform", ["disabled", ["/api/tracks/" + enc(B) + "/waveform"]], ["Queued", null, 1]]);
    assertEquals([asked, row(), d.time.waiting()], [[1, 2, 3, 4], "Not available yet", 0]);
  } finally {
    d.stop();
    delete node.answers["GET /api/tracks"];
  }
});

Deno.test("a recheck that finds the spectrum shows the strip's waveform and the picker; a stopped deck waits for none", async () => {
  node.answers["GET /api/tracks"] = { status: 200, body: [TRACK_A, track(B, SPECTRUM_B)] };
  node.answers["GET " + SPECTRUM_B + "/meta"] = { status: 404, body: { error: "none" } };
  const d = await deck(TRACK_B);
  try {
    d.qa(".tl-wf-row button")[0]!.click();
    node.release(WAVEFORM_B);
    await drawn();
    node.answers["GET " + SPECTRUM_B + "/meta"] = { status: 200, body: META };
    await d.time.pass(RECHECK_MS[0]!);
    await drawn();
    assertEquals([d.q(".tl-bar")!.getAttribute("class"), d.q("select.tl-profile") !== null, d.time.waiting()], ["tl-bar wf", true, 0]);
  } finally {
    d.stop();
  }
  node.answers["GET " + SPECTRUM_B + "/meta"] = { status: 404, body: { error: "none" } };
  const e = await deck(TRACK_B);
  e.qa(".tl-wf-row button")[0]!.click();
  node.release(WAVEFORM_B);
  await drawn();
  const waiting = e.time.waiting();
  e.stop();
  assertEquals([waiting, e.time.waiting()], [1, 0]);
  delete node.answers["GET /api/tracks"];
});

Deno.test("back on a track, its first visit's Compute answered late starts no recheck chain: one chain, one ask per recheck", async () => {
  node.answers["GET /api/tracks"] = { status: 200, body: [TRACK_A, track(B, SPECTRUM_B)] };
  node.answers["GET " + SPECTRUM_B + "/meta"] = { status: 404, body: { error: "none" } };
  const d = await deck(TRACK_B);
  const compute = () => d.qa(".tl-wf-row button").find((b) => b.textContent === "Compute waveform")!;
  const to = async (t: ApiTrack) => {
    previewing(t.hash);
    d.tl.show(t);
    await drawn();
  };
  try {
    compute().click(); // the first visit's: held at the node
    await drawn();
    await to(TRACK_C);
    await to(TRACK_B);
    compute().click(); // the second visit's
    await drawn();
    node.release(WAVEFORM_B); // both answer "queued"
    await drawn();
    const metas = () => node.sent.filter((s) => s.path === SPECTRUM_B + "/meta").length;
    const chains = d.time.waiting();
    const asked: number[] = [];
    for (const ms of RECHECK_MS) {
      await d.time.pass(ms);
      await drawn();
      asked.push(metas());
    }
    assertEquals([node.posts().filter((s) => s.path.endsWith("/waveform")).length, chains, asked, d.time.waiting()], [2, 1, [1, 2, 3, 4], 0]);
  } finally {
    d.stop();
    delete node.answers["GET /api/tracks"];
  }
});

Deno.test("a profile picked is remembered in this browser, the select shows it, and the next timeline starts with it", async () => {
  const d = await deck(TRACK_A);
  try {
    const chosen = () => d.q("select.tl-profile")!.value;
    const before = chosen();
    d.q("select.tl-profile")!.choose("blue");
    await drawn();
    assertEquals([before, chosen(), kept.get("mdma-waveform-profile")], ["rgb", "blue", "blue"]);
  } finally {
    d.stop();
  }
  const again = await deck(TRACK_A);
  try {
    assertEquals(again.q("select.tl-profile")!.value, "blue");
  } finally {
    again.stop();
    kept.delete("mdma-waveform-profile");
  }
});

Deno.test("a focused step button keeps its node and the focus while the state changes: n, the clock, the waveform's row going", async () => {
  const d = await deck(TRACK_C);
  try {
    const step = d.q('[data-beats="1"]')!;
    step.focus();
    doc.press(".");
    core.handleServerEvent({ type: "PositionUpdate", hash: C, position_ms: 12_000, duration_ms: 240_000 });
    await drawn();
    const first = [doc.activeElement === step, step.isConnected, step.textContent];
    d.qa(".tl-wf-row button")[0]!.click();
    node.release(WAVEFORM_C);
    await drawn();
    assertEquals([first, d.q(".tl-wf-row"), d.q('[data-beats="1"]') === step, doc.activeElement === step], [[true, true, "+16"], null, true, true]);
  } finally {
    d.stop();
    kept.delete("mdma-beat-step");
  }
});

Deno.test("a timeline that can't be fetched says so; shown again, it is asked for again", async () => {
  const path = "GET /api/tracks/" + enc(A) + "/timeline";
  node.answers[path] = "offline";
  const d = await deck(TRACK_A);
  try {
    const failed = [d.q(".tl")!.textContent, d.qa(".tl-strip .tl-bar").length];
    node.answers[path] = { status: 200, body: TIMELINE };
    d.tl.show(TRACK_A);
    await drawn();
    assertEquals([failed, d.qa(".tl-pin").length, d.q(".tl")!.hasAttribute("aria-busy")], [["Timeline unavailable", 0], 2, false]);
  } finally {
    d.stop();
  }
});

Deno.test("the deck's strip tints your phrases by type from their start to the next start or the end, their names at their start (#305)", async () => {
  const path = "GET /api/tracks/" + enc(A) + "/timeline";
  // Two starts before the track (a large nudge): the Intro lies wholly before it and is no tint; the Buildup is cut to the track.
  node.answers[path] = { status: 200, body: { ...TIMELINE, sections: [{ beat: 0, at_ms: -3_000, kind: "intro" }, { beat: 2, at_ms: -120, kind: "buildup" }, { beat: 96, at_ms: 120_000, kind: "drop" }] } };
  previewing(C); // another preview first: A's kept timeline is forgotten, and asked for anew
  const d = await deck(TRACK_A);
  try {
    const tints = d.qa(".tl-strip .tl-sec").map((t) => [t.getAttribute("data-text"), t.style.getPropertyValue("--sec"), t.style.getPropertyValue("--at"), t.style.getPropertyValue("--w")]);
    assertEquals(tints, [["Buildup", "var(--phrase-buildup)", "0%", "50%"], ["Drop", "var(--phrase-drop)", "50%", "50%"]]);
  } finally {
    d.stop();
    node.answers[path] = { status: 200, body: TIMELINE };
    previewing(C); // and the next test asks for A's own again
  }
});

Deno.test("a timeline without sections can't be read: the deck says it is unavailable, as for any timeline it can't read, and draws no strip", async () => {
  const path = "GET /api/tracks/" + enc(A) + "/timeline";
  const { sections: _, ...unread } = TIMELINE;
  node.answers[path] = { status: 200, body: unread };
  previewing(C);
  const d = await deck(TRACK_A);
  try {
    assertEquals([d.q(".tl")!.textContent, d.qa(".tl-strip .tl-bar").length], ["Timeline unavailable", 0]);
  } finally {
    d.stop();
    node.answers[path] = { status: 200, body: TIMELINE };
    previewing(C); // and the next test asks for A's own again
  }
});

Deno.test("an edit stored is what the deck shows once released, and the kept timeline is a new object", async () => {
  const d = await deck(TRACK_A);
  try {
    const before = await timeline.loadTimeline(TRACK_A);
    timeline.storeTimeline(A, { grid: GRID, cues: [...HOT, { at_ms: 90_000, kind: "hot", label: null, index: 2 }], sections: [] });
    const unreleased = d.qa(".tl-pin").length;
    timeline.releaseTimeline(A);
    await drawn();
    const after = await timeline.loadTimeline(TRACK_A);
    assertEquals([unreleased, d.qa(".tl-pin").length, before.data.cues.length, after.data.cues.length, before.data === after.data], [2, 3, 2, 3, false]);
  } finally {
    d.stop();
  }
});

/* ------------------------------------------------------------ tlUpdate as data */

const { tlInitial, tlUpdate, keyAction } = timeline;
const LOADED = { data: TIMELINE, spec: { meta: null } };
const readyState = (o: object = {}) => ({ ...tlInitial(A, null, 8).state, load: LOADED, ...o });

Deno.test("tlUpdate: a load answered late is dropped; the same spectrum address asks nothing; another asks again, keeping what is shown", () => {
  const first = tlInitial(A, null, 8);
  const late = tlUpdate({ ...first.state, asked: 2 }, { type: "loaded", asked: 1, data: TIMELINE, spec: { meta: null }, profile: null });
  const same = tlUpdate(readyState(), { type: "track", hash: A, url: null });
  const other = tlUpdate(readyState(), { type: "track", hash: A, url: SPECTRUM_A });
  assertEquals(first.effects, [{ type: "load", asked: 1, hash: A, url: null }]);
  assertEquals([late.state.load, late.effects, same.effects], ["loading", [], []]);
  assertEquals([other.state.load === LOADED, other.state.url, other.effects], [true, SPECTRUM_A, [{ type: "load", asked: 2, hash: A, url: SPECTRUM_A }]]);
});

Deno.test("tlUpdate: another track loads anew, keeping the step size; what is still to answer for the old one is dropped", () => {
  const s = readyState({ step: 16, compute: "queued", profile: PROFILES.profiles[0] });
  const moved = tlUpdate(s, { type: "track", hash: B, url: SPECTRUM_B });
  const late = tlUpdate(moved.state, { type: "loaded", asked: s.asked, data: TIMELINE, spec: { meta: null }, profile: null });
  const computed = tlUpdate(moved.state, { type: "computed", visit: s.visit, state: "complete" });
  const released = tlUpdate(moved.state, { type: "reload", hash: A });
  const { hash, visit, url, load, step, profile, compute } = moved.state;
  assertEquals([hash, visit, url, load, step, profile, compute, moved.state.asked > s.asked], [B, 2, SPECTRUM_B, "loading", 16, null, undefined, true]);
  assertEquals(moved.effects, [{ type: "busy", on: true }, { type: "load", asked: moved.state.asked, hash: B, url: SPECTRUM_B }, { type: "strip", hash: B, visit: 2, loaded: null, profile: null }]);
  assertEquals([late.state === moved.state, late.effects, computed.state === moved.state, released.effects], [true, [], true, []]);
});

Deno.test("tlUpdate: back on a track, what its earlier visit still had to answer is dropped, and its recheck chain ends", () => {
  const first = readyState();
  const back = tlUpdate(tlUpdate(first, { type: "track", hash: B, url: null }).state, { type: "track", hash: A, url: null }).state;
  const queued = tlUpdate({ ...back, compute: "queued", load: LOADED }, { type: "due", visit: back.visit, attempt: 0 });
  const stale = [
    tlUpdate(back, { type: "computed", visit: first.visit, state: "queued" }),
    tlUpdate({ ...back, compute: "queued" }, { type: "due", visit: first.visit, attempt: 0 }),
    tlUpdate({ ...back, compute: "queued" }, { type: "unsettled", visit: first.visit, attempt: 0 }),
    tlUpdate({ ...back, load: LOADED }, { type: "spec", visit: first.visit, spec: { meta: null }, profile: null }),
  ].map((step) => step.effects);
  assertEquals([back.hash, back.visit, stale, queued.effects], [A, 3, [[], [], [], []], [{ type: "refresh", hash: A, visit: 3, attempt: 0 }]]);
});

Deno.test("tlUpdate: the keys as effects, a step at the size shown, marks from where the preview is, and . wrapping round", () => {
  const s = readyState();
  const key = (k: string, shift = false, repeat = false) => tlUpdate(s, keyAction({ key: k, shiftKey: shift, repeat }, 21_000)!).effects;
  assertEquals([key("ArrowRight"), key("ArrowLeft", true), key("PageDown"), key("4")], [
    [{ type: "beats", hash: A, by: 8 }],
    [{ type: "seek", hash: A, visit: 1, ms: 18_000 }],
    [{ type: "seek", hash: A, visit: 1, ms: 32_000 }],
    [{ type: "toast", text: "No hot cue D" }],
  ]);
  const top = tlUpdate(readyState({ step: 32 }), { type: "cycle", dir: 1 });
  assertEquals([top.state.step, top.effects, keyAction({ key: "1", shiftKey: true, repeat: false }, 0), keyAction({ key: "x", shiftKey: false, repeat: false }, 0)], [1, [{ type: "step", n: 1 }], null, null]);
  const noGrid = readyState({ load: { data: { ...TIMELINE, grid: null }, spec: { meta: null } } });
  assertEquals([tlUpdate(noGrid, keyAction({ key: "ArrowRight", shiftKey: false, repeat: false }, 0)!).effects, tlUpdate(noGrid, keyAction({ key: "ArrowRight", shiftKey: false, repeat: true }, 0)!).effects], [[{ type: "toast", text: NO_GRID }], []]);
});

/** The seeks of a run of actions from `s`, and the state it ends in. */
function run(s: ReturnType<typeof readyState>, actions: Parameters<typeof tlUpdate>[1][]) {
  const seeks: number[] = [];
  for (const a of actions) {
    const step = tlUpdate(s, a);
    step.effects.forEach((e) => e.type === "seek" && seeks.push(e.ms));
    s = step.state as typeof s;
  }
  return { seeks, s };
}
const press = (k: string, pos: number, shift = false) => keyAction({ key: k, shiftKey: shift, repeat: false }, pos)!;
const tick = (pos: number) => ({ type: "at", pos, dur: 240_000 }) as const;
/** The seek to `ms` is over: the node did it, refused it, or a newer seek stood in for it. */
const sought = (ms: number, visit = 1) => ({ type: "sought", visit, ms }) as const;

Deno.test("tlUpdate: paused 1 ms short of a phrase start (a seek lands a sample short), PageDown twice goes on to the next phrase start and the one after", () => {
  // Paused: the playhead stays where each seek lands, a sample short of the mark.
  const { seeks, s } = run(readyState(), [press("PageDown", 31_999), sought(48_000), tick(47_999), press("PageDown", 47_999), sought(64_000)]);
  assertEquals([seeks, s.aim], [[48_000, 64_000], null]);
});

Deno.test("tlUpdate: playing, PageUp, a tick 600 ms on and PageUp again walk back two phrases, never restarting the one it is in", () => {
  const { seeks } = run(readyState(), [press("PageUp", 33_000), sought(16_000), tick(16_600), press("PageUp", 16_600)]);
  assertEquals(seeks, [16_000, 0]);
});

Deno.test("tlUpdate: a step while the last one's seek is out goes on from where that one went; its answer leaves the newer one's cursor", () => {
  // Until the node answers, the playhead still shows where it was.
  const { seeks, s } = run(readyState(), [press("PageDown", 31_999), tick(32_016), press("PageDown", 32_016), sought(48_000), press("PageDown", 32_032)]);
  assertEquals([seeks, s.aim], [[48_000, 64_000, 80_000], 80_000]);
});

Deno.test("tlUpdate: Shift+ArrowRight 1 ms short of a bar start goes to the next bar, and on from there", () => {
  const { seeks } = run(readyState(), [press("ArrowRight", 31_999, true), sought(34_000), press("ArrowRight", 33_999, true)]);
  assertEquals(seeks, [34_000, 36_000]);
});

Deno.test("tlUpdate: once the step's seek is over, done or not, the next step goes from the playhead", () => {
  // Refused, or a newer seek (the player's range, Previous) stood in for it: the playhead never went there.
  const { seeks, s } = run(readyState(), [press("PageDown", 0), sought(16_000), press("PageDown", 40_000)]);
  const late = tlUpdate(s, sought(48_000, 0));
  assertEquals([seeks, s.aim, late.state === s], [[16_000, 48_000], 48_000, true]);
});

Deno.test("tlUpdate: a beat step, a hot cue, a pin, a click on the strip and another track let go of the step cursor", () => {
  const aimed = run(readyState(), [press("PageDown", 0)]).s;
  const after = (a: Parameters<typeof tlUpdate>[1]) => tlUpdate(aimed, a).state.aim;
  assertEquals(aimed.aim, 16_000);
  assertEquals([after(press("ArrowRight", 0)), after({ type: "beats", dir: -1 }), after(press("1", 0)), after({ type: "pin", at_ms: 60_000 }), after({ type: "picked" }), after({ type: "track", hash: B, url: null })], [null, null, null, null, null, null]);
  // After a pin a step goes from the playhead, not from the cursor.
  assertEquals(run(aimed, [{ type: "pin", at_ms: 60_000 }, press("PageDown", 0)]).seeks, [60_000, 16_000]);
});

Deno.test("tlUpdate: Compute queued waits for the first recheck; one unsettled waits for the next; after the last, not available; complete asks once", () => {
  const asking = tlUpdate(readyState(), { type: "compute" });
  const queued = tlUpdate(asking.state, { type: "computed", visit: 1, state: "queued" });
  const due = tlUpdate(queued.state, { type: "due", visit: 1, attempt: 0 });
  const next = tlUpdate(queued.state, { type: "unsettled", visit: 1, attempt: 0 });
  const last = tlUpdate(queued.state, { type: "unsettled", visit: 1, attempt: RECHECK_MS.length - 1 });
  const failed = tlUpdate(asking.state, { type: "computed", visit: 1, state: null });
  const complete = tlUpdate(asking.state, { type: "computed", visit: 1, state: "complete" });
  assertEquals([asking.state.asking, asking.effects, tlUpdate(asking.state, { type: "compute" }).effects], [true, [{ type: "compute", hash: A, visit: 1 }], []]);
  assertEquals([queued.state.compute, queued.state.asking, queued.effects, due.effects], ["queued", false, [{ type: "wait", hash: A, visit: 1, ms: RECHECK_MS[0], attempt: 0 }], [{ type: "refresh", hash: A, visit: 1, attempt: 0 }]]);
  assertEquals([next.effects, last.state.compute, last.effects], [[{ type: "wait", hash: A, visit: 1, ms: RECHECK_MS[1], attempt: 1 }], "unavailable", []]);
  assertEquals([failed.state.asking, failed.state.compute, complete.effects, tlUpdate(complete.state, { type: "unsettled", visit: 1, attempt: null }).effects], [false, undefined, [{ type: "refresh", hash: A, visit: 1, attempt: null }], []]);
});

Deno.test("tlUpdate: a profile picked is an effect, an unknown or the same one is nothing; a spectrum settled shows the strip anew", () => {
  const spec = { meta: META, url: SPECTRUM_A, profiles: PROFILES } as never;
  const s = readyState({ load: { data: TIMELINE, spec }, profile: PROFILES.profiles[0] });
  const blue = tlUpdate(s, { type: "profile", id: "blue" });
  const settled = tlUpdate(readyState(), { type: "spec", visit: 1, spec, profile: PROFILES.profiles[0] as never });
  assertEquals([blue.state.profile?.id, blue.effects.map((e) => e.type), tlUpdate(s, { type: "profile", id: "rgb" }).effects, tlUpdate(s, { type: "profile", id: "x" }).effects], ["blue", ["profile"], [], []]);
  assertEquals([settled.effects.map((e) => e.type), typeof settled.state.load === "object" && settled.state.load.spec === spec], [["strip"], true]);
});

/* ------------------------------------------------------------ waveformParts.ts, the parts the editor will draw too (S2c) */

const { renderer } = await import("../static/js/ui/reconcile.ts");
const { colourLegendView, waveformNote } = await import("../static/js/waveformParts.ts");

Deno.test("the colour legend: a swatch, the name and the range of each band; the note says why a waveform is unavailable, or nothing", () => {
  const bands = [{ name: "Low", colour: "#ff0000", range: "< 265 Hz" }, { name: "High", colour: "#0000ff", range: "> 2.1 kHz" }];
  const box = doc.el("div");
  renderer(box as never, doc, () => {})([colourLegendView({ ...PROFILES.profiles[0]!, bands } as never), ...waveformNote({ error: { status: 0 } }, undefined, null)]);
  const legend = box.querySelector(".ed-colours")!;
  const cols = legend.querySelectorAll(".ed-col").map((c) => [c.textContent, c.querySelector(".ed-col-swatch")!.style.getPropertyValue("--swatch")]);
  assertEquals([legend.getAttribute("aria-label"), cols], ["Waveform colours", [["Low < 265 Hz", "#ff0000"], ["High > 2.1 kHz", "#0000ff"]]]);
  const alert = box.querySelector('[role="alert"]')!.textContent;
  assertEquals([alert.startsWith("Waveform unavailable ("), waveformNote({ meta: META }, undefined, { type: "x" }), waveformNote({ meta: null }, "hidden", { type: "x" }).length], [true, [], 1]);
});

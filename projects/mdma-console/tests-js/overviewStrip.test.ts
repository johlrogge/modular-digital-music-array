/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The overview strip on utsikt's canvas paint (overviewStrip.ts, #262 S5.9, ADR-068 §2), on an in-memory page:
// the canvas paints the surface rendered for its size (a recording 2d context, utsikt's dom.ts), again for a
// new size once it has settled, for another profile and for a played part that moved, and not for a head that
// moved; a click picks the fraction along the strip; a stopped strip draws nothing and asks for nothing.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, clock, settle } from "./fakeNode.ts";
import { frames } from "../static/js/ui/frame.ts";
import type { ApiCue, WaveformProfiles } from "../types/api.d.ts";

const doc = new Browser();
install(doc);
const { overview, stripInitial, stripUpdate } = await import("../static/js/overviewStrip.ts");
const { RESIZE_MS } = await import("../static/js/overview.js");
const { LOOP_FILL } = await import("../static/js/waveformDraw.js");

const PROFILES = { active: "rgb", profiles: [{ id: "rgb" }, { id: "blue" }] } as unknown as WaveformProfiles;
const RGB = PROFILES.profiles[0]!;
const SPEC = { meta: { version: 1 }, url: "/spectra/a", profiles: PROFILES };
const CUES: ApiCue[] = [{ at_ms: 30_000, kind: "hot", label: null, index: 0 }, { at_ms: 60_000, kind: "memory", label: null, index: null }] as unknown as ApiCue[];

/** A strip on the page, its renders answered when the test says. */
function strip(spec: object = SPEC, ratio = 2, scrolls = false, cues: ApiCue[] = CUES) {
  doc.viewport.devicePixelRatio = ratio;
  const time = clock();
  const asked: { url: string; profile: string; w: number; h: number; answer: (surface: string | Error) => void }[] = [];
  const picked: [number, boolean][] = [];
  const failed: unknown[] = [];
  const scrolled: number[] = [];
  const ov = overview(
    { phrases_ms: [0, 120_000], cues, sections: [], span: () => 240_000, spec, profile: RGB, title: "Click to seek", onPick: (frac, e) => void picked.push([frac, e.altKey]), onFail: (e) => void failed.push(e), ...(scrolls && { onScroll: (ms: number) => void scrolled.push(ms) }) },
    {
      doc,
      frames: frames((f) => doc.frame(f)),
      report: (e) => {
        throw e;
      },
      env: time.env,
      prepare: (url, profile, w, h) =>
        new Promise((resolve, reject) =>
          asked.push({ url, profile: profile.id, w, h, answer: (s) => (s instanceof Error ? reject(s) : resolve({ surface: s as unknown as CanvasImageSource })) })
        ),
    },
  );
  doc.body.append(ov.el as unknown as El);
  ov.start();
  doc.tick();
  const bar = () => (ov.el as unknown as El).querySelector(".tl-bar")!;
  const canvas = () => bar().querySelector("canvas")!;
  return { ov, time, asked, picked, failed, scrolled, bar, canvas };
}

/** The canvas's record since the last call: each backing size set, call and property set. */
const drawnSince = (c: El) => (c as unknown as { drawn: unknown[][] }).drawn.splice(0);
const sized = async (c: El, width: number, height: number) => {
  doc.resize(c, { width, height });
  doc.tick();
  await settle();
};

Deno.test("the strip: the bar with its canvas, phrase lines and cue markers placed along it, and the head", () => {
  const { bar } = strip();
  const marks = bar().querySelectorAll("i").map((i) => [i.getAttribute("class"), i.style.getPropertyValue("--at"), i.getAttribute("data-text")]);
  assertEquals([bar().getAttribute("class"), bar().getAttribute("title"), bar().querySelectorAll("canvas").length], ["tl-bar wf", "Click to seek", 1]);
  assertEquals(marks, [
    ["tl-phrase", "0%", null],
    ["tl-phrase", "50%", null],
    ["tl-cue tl-cue-top", "12.5%", "A"],
    ["tl-cue tl-cue-bottom", "25%", ""],
    ["tl-head", "0%", null],
  ]);
});

Deno.test("other marks (an edit in the editor) move the phrase lines and cues over the same canvas, rendering nothing again (#262 S2c)", async () => {
  const { ov, asked, bar, canvas } = strip();
  await sized(canvas(), 200, 56);
  const was = canvas();
  ov.setMarks([60_000], [{ at_ms: 120_000, kind: "hot", label: null, index: 1 }] as unknown as ApiCue[], []);
  doc.tick();
  const marks = bar().querySelectorAll("i").map((i) => [i.getAttribute("class"), i.style.getPropertyValue("--at"), i.getAttribute("data-text")]);
  assertEquals([canvas() === was, asked.length], [true, 1]);
  assertEquals(marks, [["tl-phrase", "25%", null], ["tl-cue tl-cue-top", "50%", "B"], ["tl-head", "0%", null]]);
});

Deno.test("the canvas paints the surface rendered at its size in device pixels, with the played part dimmed", async () => {
  const { ov, asked, canvas } = strip();
  const before = asked.length;
  ov.paint({ head: 0.25, played: 0.25 });
  doc.tick();
  await sized(canvas(), 200, 56);
  assertEquals([before, asked.map(({ url, profile, w, h }) => [url, profile, w, h])], [0, [["/spectra/a", "rgb", 400, 112]]]);
  drawnSince(canvas());
  asked[0]!.answer("SURFACE");
  await settle();
  doc.tick();
  assertEquals(drawnSince(canvas()), [
    ["width", 400],
    ["height", 112],
    ["scale", 2, 2],
    ["setTransform", 1, 0, 0, 1, 0, 0],
    ["clearRect", 0, 0, 400, 112],
    ["drawImage", "SURFACE", 0, 0],
    ["fillStyle", "rgba(0,0,0,0.6)"],
    ["fillRect", 0, 0, 100, 112],
  ]);
});

Deno.test("a tick that moves only the head moves the head line and paints nothing; one that moves the played part paints again", async () => {
  const { ov, asked, canvas, bar } = strip();
  await sized(canvas(), 100, 50);
  asked[0]!.answer("SURFACE");
  await settle();
  doc.tick();
  drawnSince(canvas());
  ov.paint({ head: 0.5, played: 0 });
  doc.tick();
  const headOnly = [bar().querySelector(".tl-head")!.style.getPropertyValue("--at"), drawnSince(canvas()).length];
  ov.paint({ head: 0.5, played: 0.5 });
  doc.tick();
  assertEquals([headOnly, drawnSince(canvas()).filter((c) => c[0] === "fillRect")], [["50%", 0], [["fillRect", 0, 0, 100, 100]]]);
});

Deno.test("a new size is rendered once it has settled, and a render a newer one overtook is dropped", async () => {
  const { asked, canvas, time } = strip(SPEC, 1);
  await sized(canvas(), 100, 50);
  await sized(canvas(), 150, 50);
  await sized(canvas(), 300, 50);
  const settling = asked.length;
  await time.pass(RESIZE_MS);
  assertEquals([settling, asked.map((a) => a.w)], [1, [100, 300]]);
  asked[1]!.answer("NEW");
  asked[0]!.answer("OLD"); // late: overtaken
  await settle();
  doc.tick();
  assertEquals(drawnSince(canvas()).filter((c) => c[0] === "drawImage"), [["drawImage", "NEW", 0, 0]]);
});

Deno.test("while a new size settles the old surface is stretched over the canvas, and painted one to one once rendered at it", async () => {
  const { asked, canvas, time } = strip(SPEC, 2);
  await sized(canvas(), 100, 50);
  asked[0]!.answer("OLD");
  await settle();
  doc.tick();
  drawnSince(canvas());
  await sized(canvas(), 150, 25);
  const stretched = drawnSince(canvas()).filter((c) => c[0] === "setTransform" || c[0] === "drawImage");
  await time.pass(RESIZE_MS);
  asked[1]!.answer("NEW");
  await settle();
  doc.tick();
  assertEquals([asked.map((a) => [a.w, a.h]), stretched], [[[200, 100], [300, 50]], [["setTransform", 1.5, 0, 0, 0.5, 0, 0], ["drawImage", "OLD", 0, 0]]]);
  assertEquals(drawnSince(canvas()).filter((c) => c[0] === "setTransform" || c[0] === "drawImage"), [["setTransform", 1, 0, 0, 1, 0, 0], ["drawImage", "NEW", 0, 0]]);
});

Deno.test("another profile is rendered at once; the profile is the one chosen", async () => {
  const { ov, asked, canvas } = strip(SPEC, 1);
  await sized(canvas(), 100, 50);
  ov.setProfile(PROFILES.profiles[1]!);
  await settle();
  assertEquals([asked.map((a) => a.profile), ov.profile()!.id], [["rgb", "blue"], "blue"]);
});

Deno.test("a click on the bar picks the fraction along it, with Alt as held", async () => {
  const { bar, picked } = strip();
  bar().rect = { x: 10, y: 0, width: 200, height: 56 };
  doc.dispatch(bar(), "click", { clientX: 60, altKey: false });
  doc.dispatch(bar(), "click", { clientX: 160, altKey: true });
  await settle();
  assertEquals(picked, [[0.25, false], [0.75, true]]);
});

Deno.test("a track without a spectrum is a plain bar whose fill is the played part; nothing is rendered", async () => {
  const { ov, bar, asked } = strip({ meta: null });
  ov.paint({ head: 0.4, played: 0.4 });
  doc.tick();
  assertEquals([bar().getAttribute("class"), bar().querySelector("canvas"), bar().querySelector(".tl-fill")!.style.getPropertyValue("--w"), bar().querySelector(".tl-head")!.style.getPropertyValue("--at"), asked.length], ["tl-bar", null, "40%", "40%", 0]);
});

Deno.test("a visible window is drawn while one is given", () => {
  const { ov, bar } = strip();
  ov.paint({ head: 0, played: 0 }, { from_ms: 60_000, to_ms: 120_000 });
  doc.tick();
  const win = bar().querySelector(".tl-win")!;
  const shown = [win.style.getPropertyValue("--at"), win.style.getPropertyValue("--w")];
  ov.paint({ head: 0, played: 0 });
  doc.tick();
  assertEquals([shown, bar().querySelector(".tl-win")], [["25%", "25%"], null]);
});

Deno.test("a loop is a band from its start to its end_ms in the loop colour, with its marker at its start (a hot loop's at the top, lettered)", () => {
  const loops = [{ at_ms: 60_000, kind: "loop", label: null, index: 1, end_ms: 120_000 }, { at_ms: 180_000, kind: "loop", label: null, index: null, end_ms: 300_000 }] as unknown as ApiCue[];
  const { bar } = strip(SPEC, 2, false, loops);
  const marks = bar().querySelectorAll(".tl-loop, .tl-cue").map((i) => [i.getAttribute("class"), i.style.getPropertyValue("--at"), i.style.getPropertyValue("--w"), i.style.getPropertyValue("--cue"), i.getAttribute("data-text")]);
  assertEquals(marks, [
    ["tl-loop", "25%", "25%", LOOP_FILL, null],
    ["tl-cue tl-cue-top", "25%", "", "#3ddc97", "B"],
    ["tl-loop", "75%", "25%", LOOP_FILL, null],
    ["tl-cue tl-cue-bottom", "75%", "", "#3ddc97", "L"],
  ]);
});

Deno.test("the editor's selection is a span along the strip while one is given, under the window and the head", () => {
  const { ov, bar } = strip();
  ov.paint({ head: 0.5, played: 0 }, { from_ms: 60_000, to_ms: 120_000 }, { fromMs: 60_000, toMs: 120_000 }); // as editorLogic selectionSpan orders it
  doc.tick();
  const shown = bar().querySelectorAll("i").slice(-3).map((i) => [i.getAttribute("class"), i.style.getPropertyValue("--at"), i.style.getPropertyValue("--w")]);
  ov.paint({ head: 0.5, played: 0 }, null, null);
  doc.tick();
  assertEquals([shown, bar().querySelector(".tl-sel")], [[["tl-sel", "25%", "25%"], ["tl-win", "25%", "25%"], ["tl-head", "50%", ""]], null]);
});

Deno.test("a tile that fails is told; stopped, the strip draws nothing, a late render paints nothing, and a settling resize asks nothing", async () => {
  const { ov, asked, canvas, failed, time } = strip(SPEC, 1);
  await sized(canvas(), 100, 50);
  asked[0]!.answer(new Error("tile"));
  await settle();
  const told = failed.length;
  await sized(canvas(), 120, 50);
  const c = canvas();
  ov.stop();
  await time.pass(RESIZE_MS);
  ov.paint({ head: 1, played: 1 });
  doc.tick();
  assertEquals([told, (ov.el as unknown as El).children.length, asked.length, drawnSince(c).filter((d) => d[0] === "drawImage")], [1, 0, 1, []]);
});

Deno.test("the strip's update: the same tick keeps the state, the played part makes a new picture, a render asked once per size", () => {
  const s0 = stripInitial(RGB);
  const s1 = stripUpdate(s0, { type: "sized", size: { width: 100, height: 50 } });
  assertEquals([s1.effects, stripUpdate(s1.state, { type: "sized", size: { width: 100, height: 50 } }).state === s1.state], [[{ type: "render", asked: 1, size: { width: 100, height: 50 }, profile: RGB, settle: false }], true]);
  const s2 = stripUpdate(s1.state, { type: "rendered", asked: 1, surface: "S" as unknown as CanvasImageSource, w: 100, h: 50 }).state;
  const head = stripUpdate(s2, { type: "at", head: 0.5, played: 0, window: null }).state;
  assertEquals([head.picture === s2.picture, stripUpdate(head, { type: "at", head: 0.5, played: 0, window: null }).state === head, stripUpdate(head, { type: "at", head: 0.5, played: 0.5, window: null }).state.picture!.played], [true, true, 0.5]);
  assertEquals(stripUpdate(stripInitial(null), { type: "sized", size: { width: 100, height: 50 } }).effects, []);
});

const wheel = (deltaY: number, more: object = {}) => ({ deltaX: 0, deltaY, deltaMode: 0, ctrlKey: false, ...more });

Deno.test("the wheel over the strip scrolls along it at the strip's scale, adding up from where it got to, within the track", async () => {
  const { ov, bar, scrolled } = strip(SPEC, 2, true);
  bar().rect = { x: 10, y: 0, width: 200, height: 56 };
  const taken = [doc.dispatch(bar(), "wheel", wheel(50)).defaultPrevented, doc.dispatch(bar(), "wheel", wheel(0, { deltaX: 50 })).defaultPrevented];
  await settle();
  ov.paint({ head: 0.1, played: 0 }); // the editor moved the cursor (a key): the next scroll starts there
  doc.tick();
  doc.dispatch(bar(), "wheel", wheel(-1, { deltaMode: 1 })); // a line is 16 px
  doc.dispatch(bar(), "wheel", wheel(-500));
  await settle();
  assertEquals([taken, scrolled.map(Math.round)], [[true, true], [60_000, 120_000, 4_800, 0]]);
});

Deno.test("Ctrl+wheel over the strip is left to the editor's pinch, and a strip nobody scrolls (the preview deck) leaves the wheel to the page", async () => {
  const mine = strip(SPEC, 2, true);
  mine.bar().rect = { x: 0, y: 0, width: 200, height: 56 };
  const pinch = doc.dispatch(mine.bar(), "wheel", wheel(50, { ctrlKey: true })).defaultPrevented;
  const deck = strip();
  deck.bar().rect = { x: 0, y: 0, width: 200, height: 56 };
  const page = doc.dispatch(deck.bar(), "wheel", wheel(50)).defaultPrevented;
  await settle();
  assertEquals([pinch, page, mine.scrolled, deck.scrolled], [false, false, [], []]);
});

Deno.test("the strip's update: a wheel moves the head by its px over the width and asks to scroll there; no width, no scroll", () => {
  const out = stripUpdate({ ...stripInitial(RGB), head: 0.5 }, { type: "wheel", px: -50, width: 200 });
  assertEquals([out.state.head, out.effects], [0.25, [{ type: "scroll", frac: 0.25 }]]);
  assertEquals(stripUpdate(stripInitial(RGB), { type: "wheel", px: 50, width: 0 }).effects, []);
});

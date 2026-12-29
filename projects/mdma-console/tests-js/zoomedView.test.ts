/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The editor's zoomed view on utsikt's canvas paint (zoomedView.ts, #262 S2a, ADR-067 §2), on an in-memory page:
// the canvas paints in device pixels the pages of the window, asked for first, then their neighbours; a page that
// answers after it left the window is dropped; a new size is rendered once it has settled; another profile asks
// for its own pages; a drag scrubs, a click picks, the wheel adds up until it goes idle; a stopped view draws and
// asks nothing. The update is plain data.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { setPhraseTokens } from "./themeTokens.ts";
import { assertEquals, clock, settle } from "./fakeNode.ts";
import { frames } from "../static/js/ui/frame.ts";
import type { WaveformProfiles } from "../types/api.d.ts";

const doc = new Browser();
install(doc);
await setPhraseTokens(doc.body); // the theme's phrase tints, as app.css gives every page
const { zoomedView, zoomInitial, zoomUpdate } = await import("../static/js/zoomedView.ts");
const { RESIZE_MS } = await import("../static/js/overview.js");
const { WHEEL_IDLE_MS } = await import("../static/js/editorLogic.js");
const { BG } = await import("../static/js/waveformDraw.js");

const PROFILES = { active: "rgb", profiles: [{ id: "rgb" }, { id: "blue" }] } as unknown as WaveformProfiles;
const [RGB, BLUE] = [PROFILES.profiles[0]!, PROFILES.profiles[1]!];
const SPEC = { meta: { version: 1 }, url: "/spectra/a", profiles: PROFILES };
const GRID = { beats_ms: [], bars_ms: [], phrases_ms: [8_000] };
const DATA = { grid: GRID, cues: [], sections: [] };
/** The cursor at 8 s, 16 s in view: the window is 0 to 16 s, one page wide. */
const VIEW = { cursorMs: 8_000, zoomSec: 16, viewMs: 8_000 };
const CURSOR = "#00e5ff";

type Asked = { url: string; profile: string; w: number; h: number; from: number; to: number; answer: (surface: string | Error | null) => void };

/** A zoomed view on the page, its pages answered when the test says. */
function zoomed(spec: { meta: unknown } = SPEC, ratio = 2) {
  doc.viewport.devicePixelRatio = ratio;
  const time = clock();
  const asked: Asked[] = [];
  const [picked, scrubbed, failed]: [number[], number[], unknown[]] = [[], [], []];
  const zv = zoomedView(
    { data: DATA, spec, span: () => 240_000, profile: spec.meta ? RGB : null, view: VIEW, onPick: (ms) => void picked.push(ms), onScrub: (ms) => void scrubbed.push(ms), onFail: (e) => void failed.push(e) },
    {
      doc,
      frames: frames((f) => doc.frame(f)),
      report: (e) => {
        throw e;
      },
      env: time.env,
      prepare: (_url, profile, w, h, from, to) =>
        new Promise((resolve, reject) =>
          asked.push({ url: _url, profile: profile.id, w, h, from, to, answer: (s) => (s instanceof Error ? reject(s) : resolve(s === null ? null : { surface: s as unknown as CanvasImageSource })) })
        ),
    },
  );
  doc.body.append(zv.el as unknown as El);
  zv.start();
  doc.tick();
  const el = zv.el as unknown as El;
  const canvas = () => el.querySelector("canvas")!;
  return { zv, el, time, asked, picked, scrubbed, failed, canvas };
}

/** The canvas's record since the last call: each backing size set, call and property set. */
const drawnSince = (c: El) => (c as unknown as { drawn: unknown[][] }).drawn.splice(0);
const only = (c: El, ...names: string[]) => drawnSince(c).filter((d) => names.includes(d[0] as string));
/** The phrase lines drawn (3 css px wide at a ratio of 1). */
const phrases = (c: El) => only(c, "fillRect").filter((r) => r[3] === 3);
const sized = async (c: El, width: number, height: number) => {
  doc.resize(c, { width, height });
  doc.tick();
  await settle();
};
const answered = async (a: Asked, surface: string | Error | null) => {
  a.answer(surface);
  await settle();
  doc.tick();
};
const pagesOf = (asked: Asked[]) => asked.map((a) => [a.profile, a.w, a.h, a.from, a.to]);

Deno.test("the first paint is in device pixels: the backdrop, the page of the window, its lines and the cursor in the middle", async () => {
  const { el, asked, canvas } = zoomed();
  await sized(canvas(), 200, 60);
  const unpainted = drawnSince(canvas()).filter((d) => d[0] === "drawImage").length;
  await answered(asked[0]!, "P0");
  assertEquals([el.getAttribute("class"), canvas().getAttribute("class"), unpainted, asked.map((a) => a.url)], ["ed-scroll", "ed-canvas", 0, ["/spectra/a", "/spectra/a"]]);
  assertEquals(drawnSince(canvas()), [
    ["width", 400],
    ["height", 120],
    ["scale", 2, 2],
    ["setTransform", 1, 0, 0, 1, 0, 0],
    ["fillStyle", BG],
    ["fillRect", 0, 0, 400, 120],
    ["drawImage", "P0", 0, 0],
    ["fillStyle", "rgba(255,255,255,0.95)"],
    ["fillRect", 197, 0, 6, 120],
    ["font", "22px sans-serif"],
    ["textAlign", "center"],
    ["textBaseline", "middle"],
    ["fillStyle", CURSOR],
    ["fillRect", 198, 0, 4, 120],
  ]);
});

Deno.test("the window's pages are asked for first, their neighbours once those are in; a page that left the window is let go", async () => {
  const { zv, asked, canvas } = zoomed();
  await sized(canvas(), 200, 60);
  const first = pagesOf(asked);
  await answered(asked[0]!, "P0");
  const next = pagesOf(asked);
  drawnSince(canvas());
  zv.paint({ ...VIEW, cursorMs: 40_000, viewMs: 40_000 }); // 32 s to 48 s: the page after the neighbour
  doc.tick();
  await settle();
  assertEquals([first, next.slice(1), pagesOf(asked).slice(2), only(canvas(), "drawImage")], [[["rgb", 400, 120, 0, 16]], [["rgb", 400, 120, 16, 32]], [["rgb", 400, 120, 32, 48]], []]);
});

Deno.test("a page that answers after the view scrolled away from it is dropped, and so is one rendered for an old size", async () => {
  const { zv, time, asked, canvas } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  zv.paint({ ...VIEW, cursorMs: 120_000, viewMs: 120_000 });
  doc.tick();
  await answered(asked[0]!, "LATE");
  await sized(canvas(), 300, 60);
  await time.pass(RESIZE_MS);
  doc.tick();
  const stranger = asked.find((a) => a.w === 200 && a.from === 112)!;
  await answered(stranger, "OLD SIZE");
  assertEquals([only(canvas(), "drawImage"), pagesOf(asked).at(-1)], [[], ["rgb", 300, 60, 112, 128]]);
});

Deno.test("a new size is rendered once it has settled; meanwhile the old picture is stretched over the canvas", async () => {
  const { asked, canvas, time } = zoomed(SPEC, 2);
  await sized(canvas(), 200, 60);
  await answered(asked[0]!, "P0");
  drawnSince(canvas());
  await sized(canvas(), 300, 30);
  const stretched = only(canvas(), "setTransform", "drawImage");
  const settling = asked.length;
  await time.pass(RESIZE_MS);
  doc.tick();
  drawnSince(canvas());
  const now = asked.slice(settling);
  await answered(now[0]!, "WIDE");
  assertEquals([stretched, settling, pagesOf(now)], [[["setTransform", 1.5, 0, 0, 0.5, 0, 0], ["drawImage", "P0", 0, 0]], 2, [["rgb", 600, 60, 0, 16]]]);
  assertEquals(only(canvas(), "setTransform", "drawImage"), [["setTransform", 1, 0, 0, 1, 0, 0], ["drawImage", "WIDE", 0, 0]]);
});

Deno.test("another profile asks for its own pages at once, and the old profile's are not drawn again", async () => {
  const { zv, asked, canvas } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  await answered(asked[0]!, "P0");
  drawnSince(canvas());
  zv.setProfile(BLUE);
  doc.tick();
  await settle();
  const drawn = only(canvas(), "drawImage");
  const blue = pagesOf(asked).slice(2);
  await answered(asked.at(-1)!, "BLUE");
  assertEquals([drawn, blue, only(canvas(), "drawImage")], [[], [["blue", 200, 60, 0, 16]], [["drawImage", "BLUE", 0, 0]]]);
});

Deno.test("a drag captures the pointer and scrubs from the view's centre as the waveform slides with it; its click picks nothing", async () => {
  const { canvas, scrubbed, picked } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  canvas().pointer("pointerdown", { clientX: 100 });
  const held = canvas().captured;
  canvas().pointer("pointermove", { clientX: 102 }); // under DRAG_PX: still a click
  canvas().pointer("pointermove", { clientX: 150 }); // 50 px right at 16 s per 200 px: 4 s earlier
  canvas().pointer("pointermove", { clientX: 50 });
  canvas().pointer("pointerup", { clientX: 50 });
  doc.dispatch(canvas(), "click", { clientX: 50 });
  await settle();
  assertEquals([held, scrubbed, picked], [1, [4_000, 12_000], []]);
});

Deno.test("a right or middle button grabs nothing: the pointer is not captured and nothing scrubs", async () => {
  const { canvas, scrubbed } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  canvas().pointer("pointerdown", { clientX: 100, button: 2, buttons: 2 });
  canvas().pointer("pointermove", { clientX: 150, buttons: 2 });
  const held = canvas().captured;
  canvas().pointer("pointerup", { clientX: 150, button: 2, buttons: 0 });
  canvas().pointer("pointerdown", { clientX: 100, button: 1, buttons: 4 });
  canvas().pointer("pointermove", { clientX: 150, buttons: 4 });
  await settle();
  assertEquals([held, canvas().captured, scrubbed], [null, null, []]);
});

Deno.test("a click picks the time under it, and the cursor is drawn there once the editor paints it", async () => {
  const { zv, canvas, picked } = zoomed(SPEC, 2);
  await sized(canvas(), 200, 60);
  canvas().rect = { x: 10, y: 0, width: 200, height: 60 };
  canvas().pointer("pointerdown", { clientX: 60 });
  canvas().pointer("pointerup", { clientX: 60 });
  doc.dispatch(canvas(), "click", { clientX: 60 });
  await settle();
  zv.paint({ ...VIEW, cursorMs: picked[0]!, viewMs: picked[0]! });
  doc.tick();
  assertEquals([picked, only(canvas(), "fillRect").at(-1)], [[4_000], ["fillRect", 198, 0, 4, 120]]);
});

const wheel = (deltaY: number, more: object = {}) => ({ deltaX: 0, deltaY, deltaMode: 0, ctrlKey: false, ...more });

Deno.test("the wheel scrolls from the view's centre, adding up from where it got to until it is quiet; Ctrl+wheel is left to the pinch", async () => {
  const { el, canvas, scrubbed, time } = zoomed(SPEC, 2);
  await sized(canvas(), 200, 60);
  const taken = doc.dispatch(canvas(), "wheel", wheel(50)).defaultPrevented;
  doc.dispatch(canvas(), "wheel", wheel(0, { deltaX: 50 })); // the editor has not painted the scrub yet: it adds up
  await time.pass(WHEEL_IDLE_MS);
  doc.dispatch(canvas(), "wheel", wheel(-1, { deltaMode: 1 })); // quiet since: from the view's centre again; a line is 16 px
  const pinch = doc.dispatch(canvas(), "wheel", wheel(50, { ctrlKey: true })).defaultPrevented;
  await settle();
  assertEquals([taken, pinch, scrubbed], [true, false, [12_000, 16_000, 6_720]]);
});

Deno.test("a wheel before the view has a size is left to the page", () => {
  const { canvas, scrubbed } = zoomed(SPEC, 1);
  assertEquals([canvas().wheel({ deltaY: 50 }).defaultPrevented, scrubbed], [false, []]);
});

Deno.test("a pointerdown ends a wheel gesture: the next wheel scrolls from the view's centre again, and no idle is left waiting", async () => {
  const { canvas, scrubbed, time } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  canvas().wheel({ deltaY: 50 });
  const waiting = time.waiting();
  canvas().pointer("pointerdown", { clientX: 100 });
  canvas().pointer("pointerup", { clientX: 100 });
  const after = time.waiting();
  canvas().wheel({ deltaY: 50 });
  await settle();
  assertEquals([waiting, after, scrubbed], [1, 0, [12_000, 12_000]]);
});

Deno.test("the view is drawn where a wheel gesture has the cursor until it goes idle, then where the editor painted it", async () => {
  const { canvas, time } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  drawnSince(canvas());
  doc.dispatch(canvas(), "wheel", wheel(50)); // to 12 s: the phrase line at 8 s is 4 s left of the middle
  doc.tick();
  const during = phrases(canvas());
  await time.pass(WHEEL_IDLE_MS);
  doc.tick();
  assertEquals([during, phrases(canvas())], [[["fillRect", 49, 0, 3, 60]], [["fillRect", 99, 0, 3, 60]]]);
});

Deno.test("the preview's playhead and the selection band are drawn in their colours", async () => {
  const { zv, canvas } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  drawnSince(canvas());
  zv.paint({ ...VIEW, playheadMs: 12_000, selection: { fromMs: 4_000, toMs: 8_000 } });
  doc.tick();
  const record = drawnSince(canvas());
  const after = (style: string) => record[record.findIndex((d) => d[0] === "fillStyle" && d[1] === style) + 1];
  assertEquals([after("rgba(0,229,255,0.22)"), after("#ff9100")], [["fillRect", 50, 0, 50, 60], ["fillRect", 149, 0, 2, 60]]);
});

Deno.test("a phrase of yours is tinted in its type's theme colour from its start to the end, its name at its start in the name's; none before it (#305)", async () => {
  const token = (name: string) => getComputedStyle(doc.body as never).getPropertyValue(name);
  const [drop, name] = [token("--phrase-drop"), token("--phrase-name")];
  const { zv, canvas } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  drawnSince(canvas());
  zv.setTimeline({ grid: GRID, cues: [], sections: [{ beat: 8, at_ms: 4_000, kind: "drop" }] });
  doc.tick();
  const record = drawnSince(canvas());
  const after = (style: string) => record[record.findIndex((d) => d[0] === "fillStyle" && d[1] === style) + 1];
  // 0 to 16 s over 200 px: the Drop from 4 s (50 px) runs past the window's end; nothing is tinted before it.
  assertEquals([drop !== "", after(drop)], [true, ["fillRect", 50, 0, 150, 60]]);
  assertEquals([name !== "", after(name)?.slice(0, 2)], [true, ["fillText", "Drop"]]);
});

Deno.test("a phrase token the theme lacks is an error when the view starts, never a tint of no colour", () => {
  const was = getComputedStyle(doc.body as never).getPropertyValue("--phrase-outro");
  doc.body.style.removeProperty("--phrase-outro");
  try {
    let thrown: unknown = null;
    try {
      zoomed(SPEC, 1);
    } catch (e) {
      thrown = e;
    }
    assertEquals(thrown instanceof Error ? thrown.message : thrown, "the theme has no --phrase-outro (app.css)");
  } finally {
    doc.body.style.setProperty("--phrase-outro", was);
  }
});

Deno.test("a new timeline draws its lines without a new view; a track without a spectrum draws its lines and asks for nothing", async () => {
  const { zv, canvas } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  drawnSince(canvas());
  zv.setTimeline({ grid: { ...GRID, phrases_ms: [4_000] }, cues: [], sections: [] });
  doc.tick();
  const moved = phrases(canvas());
  const plain = zoomed({ meta: null }, 1);
  await sized(plain.canvas(), 200, 60);
  assertEquals([moved, plain.asked.length, phrases(plain.canvas())], [[["fillRect", 49, 0, 3, 60]], 0, [["fillRect", 99, 0, 3, 60]]]);
});

Deno.test("a page that fails is told; stopped, the view draws nothing, a late page paints nothing, and a settling resize asks nothing", async () => {
  const { zv, el, asked, canvas, failed, time, scrubbed } = zoomed(SPEC, 1);
  await sized(canvas(), 200, 60);
  await answered(asked[0]!, new Error("tile"));
  const told = failed.length;
  zv.paint({ ...VIEW });
  doc.tick();
  await settle();
  const again = asked.length;
  await sized(canvas(), 300, 60);
  const c = canvas();
  zv.stop();
  await time.pass(RESIZE_MS);
  await answered(asked.at(-1)!, "LATE");
  zv.paint({ ...VIEW, cursorMs: 0 });
  doc.tick();
  const wheeled = el.wheel({ deltaY: 50 }).defaultPrevented; // over where the view was: its canvas is gone
  assertEquals([told, again, el.children.length, asked.length, only(c, "drawImage"), wheeled, scrubbed], [1, 2, 0, 2, [], false, []]);
});

Deno.test("the update: a first size settles at once and a later one waits; a page not asked for is dropped; the wheel goes idle", () => {
  const s0 = zoomInitial({ data: DATA, url: "/spectra/a", profile: RGB, view: VIEW, durationMs: 240_000 });
  const first = zoomUpdate(s0, { type: "sized", size: { width: 200, height: 60 } });
  const same = zoomUpdate(first.state, { type: "sized", size: { width: 200, height: 60 } });
  const settled = zoomUpdate(first.state, { type: "settled", size: { width: 200, height: 60 }, dpr: 1 });
  const later = zoomUpdate(settled.state, { type: "sized", size: { width: 300, height: 60 } });
  assertEquals([first.effects, same.state === first.state, same.effects], [[{ type: "settle", size: { width: 200, height: 60 }, wait: false }], true, []]);
  assertEquals([settled.effects.map((e) => e.type), settled.state.asked.size, later.effects], [["prepare"], 1, [{ type: "settle", size: { width: 300, height: 60 }, wait: true }]]);
  const stranger = zoomUpdate(settled.state, { type: "page", key: "nobody's", surface: "S" as unknown as CanvasImageSource });
  assertEquals([stranger.state === settled.state, stranger.effects], [true, []]);
  const wheeled = zoomUpdate(settled.state, { type: "wheel", deltaX: 0, deltaY: 50, deltaMode: 0 });
  const idle = zoomUpdate(wheeled.state, { type: "idle" });
  assertEquals([wheeled.effects.filter((e) => e.type !== "prepare"), wheeled.state.dragMs, idle.state.dragMs, idle.state.wheel], [[{ type: "scrub", ms: 12_000 }, { type: "idle" }], 12_000, null, { ms: null }]);
  assertEquals(zoomUpdate(s0, { type: "wheel", deltaX: 0, deltaY: 50, deltaMode: 0 }).state === s0, true); // no size yet: nothing to scroll
});

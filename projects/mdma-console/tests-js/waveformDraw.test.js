// The overview waveform's drawing and loading (beat grid editor 1d-3, ADR-054 section 5, ADR-067 section 10).
// A fake 2D context records what is drawn; fetch is stubbed and counted; storage is a fake. Nothing touches a page.
import {
  BG,
  CUE_COLOUR,
  DIM,
  LINE_STYLE,
  LOOP_FILL,
  lineLeft,
  paintScroll,
  PROFILE_KEY,
  RECHECK_MS,
  renderColumns,
  paintFrame,
  spanMs,
  fracOf,
  nextRecheck,
  chosenProfile,
  rememberProfile,
  computeNote,
  outcomeOf,
  devicePx,
  isMemoryCue,
  isHotCue,
} from "../static/js/waveformDraw.js";
import { sceneOf, scrollOf } from "../static/js/editorLogic.js";
import { KEEP_PAGES, loadSpectrum, pageCount, preparePage, prepareSurface, forgetSpectra, releaseSpectrum, requestWaveform, retainSpectrum, surfaceCount } from "../static/js/waveform.js";
import { safeStorage } from "../static/js/storage.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** A 2D context that records fillStyle changes and the calls made. */
function fakeCtx() {
  const ops = [];
  let style = "";
  return {
    ops,
    set fillStyle(v) {
      style = v;
    },
    get fillStyle() {
      return style;
    },
    fillRect: (...a) => ops.push(["fillRect", style, ...a]),
    clearRect: (...a) => ops.push(["clearRect", ...a]),
    drawImage: (...a) => ops.push(["drawImage", ...a.slice(1)]),
  };
}

// Every band draws sqrt(E) (gain 1, exponent 0.5), silence below 1e-5, the overview at half of that.
const profileOf = (id, colours, weights) => ({ id, name: id, builtin: true, normalise: "partition", silence_floor: 1e-5, zoom_headroom: 1, bands: colours.map((colour, i) => ({ name: "b" + i, colour, gain: 1, exponent: 0.5, overview_gain: 0.5 })), weights });
const TWO = [[1, 0], [0, 1]]; // display band 0 = narrow band 0, display band 1 = narrow band 1
const cols = (peak, bands) => ({ columns: peak.length, bandCount: 2, peak: Float64Array.from(peak), bands: Float64Array.from(bands) });

Deno.test("zoom: one mirrored layer per band, low to high (back to front), heights from each band's curve", () => {
  const ctx = fakeCtx();
  // E = [1, 0.25]: heights min(1, 1 * 1) = 1 and 0.5; the peak does not cap them
  renderColumns(ctx, cols([0.1], [1, 0.25]), profileOf("p", ["#ff0000", "#0000ff"], TWO), { width: 1, height: 20 }, "zoom");
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 1, 20],
    ["fillRect", "#ff0000", 0, 0, 1, 20],
    ["fillRect", "#0000ff", 0, 5, 1, 10],
  ]);
});

Deno.test("zoom: a band below the silence floor draws nothing", () => {
  const ctx = fakeCtx();
  renderColumns(ctx, cols([1], [1, 1e-7]), profileOf("p", ["#ff0000", "#0000ff"], TWO), { width: 1, height: 20 }, "zoom");
  eq(ctx.ops.length, 2); // the background and the red layer
});

Deno.test("overview: stacked from the bottom, low first, the track scaled so its median column stack is 0.45 of the strip", () => {
  const ctx = fakeCtx();
  // E = [0.25, 0.0625]: heights 0.5 and 0.25; x 0.5 = 0.25 and 0.125, total 0.375, scaled to 0.45 (x 1.2): 0.3 and 0.15 of 40 px = 12 and 6 px
  renderColumns(ctx, cols([1], [0.25, 0.0625]), profileOf("p", ["#ff0000", "#0000ff"], TWO), { width: 1, height: 40 }, "overview");
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 1, 40],
    ["fillRect", "#ff0000", 0, 28, 1, 12],
    ["fillRect", "#0000ff", 0, 22, 1, 6],
  ]);
});

Deno.test("overview: its columns are stretched over the width as bars, whatever the width", () => {
  const ctx = fakeCtx();
  renderColumns(ctx, cols([1, 1], [0.25, 0.0625, 0.25, 0.0625]), profileOf("p", ["#ff0000", "#0000ff"], TWO), { width: 4, height: 40 }, "overview");
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 4, 40],
    ["fillRect", "#ff0000", 0, 28, 2, 12],
    ["fillRect", "#ff0000", 2, 28, 2, 12],
    ["fillRect", "#0000ff", 0, 22, 2, 6],
    ["fillRect", "#0000ff", 2, 22, 2, 6],
  ]);
  const narrow = fakeCtx(); // more columns than pixels: every bar is at least a pixel and stays inside the strip
  renderColumns(narrow, cols([1, 1, 1], [0.25, 0.0625, 0.25, 0.0625, 0.25, 0.0625]), profileOf("p", ["#ff0000", "#0000ff"], TWO), { width: 2, height: 40 }, "overview");
  const bars = narrow.ops.slice(1);
  eq(bars.length, 6);
  eq(bars.every((o) => o[4] >= 1 && o[2] >= 0 && o[2] + o[4] <= 2), true);
});

Deno.test("zoom: the taller of the low and the cored mid is the outer; its core in front; the headroom caps every height", () => {
  const profile = profileOf("p", ["#ff0000", "#0000ff"], TWO);
  profile.zoom_headroom = 0.5;
  profile.bands[1].core = { fraction: 0.5, colour: "#00ff00" };
  // E = [1, 0.25]: heights 1 and 0.5, x 0.5 headroom = 0.5 and 0.25 of 40 px = 20 and 10 px: the low is the outer, no rim
  const low = fakeCtx();
  renderColumns(low, cols([1], [1, 0.25]), profile, { width: 1, height: 40 }, "zoom");
  eq(low.ops, [
    ["fillRect", BG, 0, 0, 1, 40],
    ["fillRect", "#ff0000", 0, 10, 1, 20],
    ["fillRect", "#00ff00", 0, 17, 1, 5],
  ]);
  // E = [0.25, 1]: the mid is the outer (20 px) and the low is not drawn at all
  const mid = fakeCtx();
  renderColumns(mid, cols([1], [0.25, 1]), profile, { width: 1, height: 40 }, "zoom");
  eq(mid.ops, [
    ["fillRect", BG, 0, 0, 1, 40],
    ["fillRect", "#0000ff", 0, 10, 1, 20],
    ["fillRect", "#00ff00", 0, 15, 1, 10],
  ]);
});

Deno.test("zoom: not normalised per track", () => {
  const ctx = fakeCtx();
  renderColumns(ctx, cols([1], [0.25, 0.0625]), profileOf("p", ["#ff0000", "#0000ff"], TWO), { width: 1, height: 40 }, "zoom");
  eq(ctx.ops[1], ["fillRect", "#ff0000", 0, 10, 1, 20]); // 0.5 of 40, as before
});

Deno.test("overview: a column that would overflow is shrunk to fit, keeping its proportions", () => {
  const ctx = fakeCtx();
  const profile = profileOf("p", ["#ff0000", "#0000ff"], TWO);
  profile.bands[0].overview_gain = 1;
  renderColumns(ctx, cols([1, 1, 1], [1, 1, 0.0625, 0.0625, 0.0625, 0.0625]), profile, { width: 3, height: 20 }, "overview");
  // totals 1.5, 0.375, 0.375: the median 0.375 is scaled to 0.45 (x 1.2). Column 0: 1.8 shrunk to 2/3 and 1/3 (13 and 7 px); the others 0.3 and 0.15 (6 and 3 px)
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 3, 20],
    ["fillRect", "#ff0000", 0, 7, 1, 13],
    ["fillRect", "#ff0000", 1, 14, 1, 6],
    ["fillRect", "#ff0000", 2, 14, 1, 6],
    ["fillRect", "#0000ff", 0, 0, 1, 7],
    ["fillRect", "#0000ff", 1, 11, 1, 3],
    ["fillRect", "#0000ff", 2, 11, 1, 3],
  ]);
});

Deno.test("paintFrame: draws the surface once, dims exactly the played part", () => {
  const ctx = fakeCtx();
  paintFrame(ctx, "SURFACE", 100, 40, 0.25);
  eq(ctx.ops, [["clearRect", 0, 0, 100, 40], ["drawImage", 0, 0], ["fillRect", DIM, 0, 0, 25, 40]]);
  const start = fakeCtx();
  paintFrame(start, "SURFACE", 100, 40, 0);
  eq(start.ops.some((o) => o[0] === "fillRect"), false); // played = 0 dims nothing: an editor cursor is not a playhead
  const over = fakeCtx();
  paintFrame(over, "SURFACE", 100, 40, 7);
  eq(over.ops.at(-1), ["fillRect", DIM, 0, 0, 100, 40]);
});

Deno.test("paintScroll: background, pages, lines weakest to strongest as given, cue markers, the cursor last, at cursorX", () => {
  const ctx = fakeCtx();
  ctx.fillText = (...a) => ctx.ops.push(["fillText", ctx.fillStyle, ...a]);
  paintScroll(ctx, {
    width: 200,
    height: 100,
    dpr: 1,
    cursor: "#123456",
    cursorX: 100,
    pages: [{ surface: "P0", x: -50 }, { surface: "P1", x: 150 }],
    lines: [{ x: 10, kind: "beat" }, { x: 50, kind: "bar" }, { x: 90, kind: "phrase" }],
    cues: [{ x: 120, kind: "hot", text: "B", top: true }, { x: 160, kind: "memory", text: "", top: false }],
  });
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 200, 100],
    ["drawImage", -50, 0],
    ["drawImage", 150, 0],
    ["fillRect", LINE_STYLE.beat.colour, 10, 0, 1, 100],
    ["fillRect", LINE_STYLE.bar.colour, 49, 0, 2, 100],
    ["fillRect", LINE_STYLE.phrase.colour, 89, 0, 3, 100],
    ["fillRect", CUE_COLOUR.hot, 120, 0, 1, 100],
    ["fillRect", CUE_COLOUR.hot, 120, 0, 16, 16],
    ["fillText", BG, "B", 128, 8],
    ["fillRect", CUE_COLOUR.memory, 160, 0, 1, 100],
    ["fillRect", CUE_COLOUR.memory, 160, 84, 16, 16],
    ["fillRect", "#123456", 99, 0, 2, 100],
  ]);
});

Deno.test("paintScroll: a loop is a band in LOOP_FILL from its start to its end under the lines, and its marker at its start (a hot loop's at the top)", () => {
  const ctx = fakeCtx();
  ctx.fillText = (...a) => ctx.ops.push(["fillText", ctx.fillStyle, ...a]);
  paintScroll(ctx, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: null, pages: [], lines: [{ x: 50, kind: "beat" }], cues: [{ x: 20, kind: "loop", text: "A", top: true, span: { x: 20, endX: 80.4 } }, { x: 120, kind: "loop", text: "L", top: false, span: { x: 120, endX: 200 } }] });
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 200, 100],
    ["fillRect", LOOP_FILL, 20, 0, 60, 100],
    ["fillRect", LOOP_FILL, 120, 0, 80, 100],
    ["fillRect", LINE_STYLE.beat.colour, 50, 0, 1, 100],
    ["fillRect", CUE_COLOUR.loop, 20, 0, 1, 100],
    ["fillRect", CUE_COLOUR.loop, 20, 0, 16, 16],
    ["fillText", BG, "A", 28, 8],
    ["fillRect", CUE_COLOUR.loop, 120, 0, 1, 100],
    ["fillRect", CUE_COLOUR.loop, 120, 84, 16, 16],
    ["fillText", BG, "L", 128, 92],
  ]);
});

Deno.test("paintScroll: a phrase is a tint in its type's colour over the waveform, under everything else, with its name at its start under the hot cues' markers (#305)", () => {
  const ctx = fakeCtx();
  ctx.fillText = (...a) => ctx.ops.push(["fillText", ctx.fillStyle, ctx.textAlign, ctx.textBaseline, ...a]);
  const phrases = [{ x: 20.4, endX: 120, colour: "#ff000033", name: "Drop", labelX: 20.4 }, { x: 120, endX: 200, colour: "#0000ff33", name: "Outro", labelX: null }];
  paintScroll(ctx, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: null, pages: [{ surface: "P0", x: 0 }], phrases, phraseName: "#eeeeee", lines: [{ x: 50, kind: "beat" }], cues: [] });
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 200, 100],
    ["drawImage", 0, 0],
    ["fillRect", "#ff000033", 20, 0, 100, 100],
    ["fillRect", "#0000ff33", 120, 0, 80, 100],
    ["fillRect", LINE_STYLE.beat.colour, 50, 0, 1, 100],
    ["fillText", "#eeeeee", "left", "top", "Drop", 24, 18], // the start of the Outro is out of the window: no name
  ]);
});

Deno.test("paintScroll: a selection is a band in its colour over the waveform, under the lines, snapped to whole px; none without one", () => {
  const ctx = fakeCtx();
  paintScroll(ctx, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: 100, selection: { x: 20.4, endX: 80.6, colour: "#00ffff33" }, pages: [{ surface: "P0", x: 0 }], lines: [{ x: 50, kind: "beat" }], cues: [] });
  eq(ctx.ops, [
    ["fillRect", BG, 0, 0, 200, 100],
    ["drawImage", 0, 0],
    ["fillRect", "#00ffff33", 20, 0, 61, 100],
    ["fillRect", LINE_STYLE.beat.colour, 50, 0, 1, 100],
    ["fillRect", "#123456", 99, 0, 2, 100],
  ]);
  const plain = fakeCtx();
  paintScroll(plain, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: 100, selection: null, pages: [], lines: [], cues: [] });
  eq(plain.ops.length, 2);
});

Deno.test("lineLeft: a line is snapped by its centre, within half a pixel of its place, and a whole x keeps its old edge", () => {
  const centre = (x, w) => lineLeft(x, w) + w / 2;
  for (let x = 100; x < 101; x += 0.07) for (const w of [1, 2, 3, 4]) eq(Math.abs(centre(x, w) - x) <= 0.5, true);
  eq([lineLeft(100, 1), lineLeft(100, 2), lineLeft(100, 3), lineLeft(100, 4)], [100, 99, 99, 98]);
});

Deno.test("scroll: sweeping the scroll through fractional offsets never changes where a line sits against a page or against its neighbours", () => {
  const widthPx = 1999; // not a whole number of px per ms
  const beats = Array.from({ length: 80 }, (_, i) => i * 469);
  const grid = { beats_ms: beats, bars_ms: beats.filter((_, i) => i % 4 === 0), phrases_ms: beats.filter((_, i) => i % 16 === 0) };
  const width = (kind) => LINE_STYLE[kind].width; // dpr 1: css px are device px
  const toPage = new Map(); // line ms -> left edge - its page's x, from the first scroll it was seen at
  const gaps = new Map(); // "a-b" -> distance between the left edges of two neighbouring lines
  let seen = 0;
  for (let centre = 20000; centre < 20120; centre += 0.37) {
    const scene = sceneOf({ win: { fromMs: centre - 8000, toMs: centre + 8000 }, widthPx, dpr: 1, durationMs: 40000, grid, cues: [] });
    const first = beats.findIndex((b) => b >= centre - 8000);
    const ms = scene.lines.map((_, i) => beats[first + i]); // every beat of the window is a line, in time order
    const lefts = scene.lines.map((l) => lineLeft(l.x, width(l.kind)));
    scene.lines.forEach((l, i) => {
      const page = scene.pages.find((p) => p.startSec * 1000 <= ms[i] && ms[i] < p.endSec * 1000);
      const against = lefts[i] - page.x;
      const key = ms[i];
      if (toPage.has(key)) eq([key, against], [key, toPage.get(key)]);
      else toPage.set(key, against);
      seen += 1;
      if (i + 1 < lefts.length) {
        const pair = ms[i] + "-" + ms[i + 1];
        if (gaps.has(pair)) eq([pair, lefts[i + 1] - lefts[i]], [pair, gaps.get(pair)]);
        else gaps.set(pair, lefts[i + 1] - lefts[i]);
      }
    });
  }
  eq(seen > 1000 && toPage.size > 20 && gaps.size > 20, true); // it looked at lines of every kind, over many scroll offsets
});

Deno.test("scroll: cues, the cursor and beat 1 are placed exact, relative to the same snapped scroll as the pages", () => {
  const win = { fromMs: 1100.4 - 2000, toMs: 1100.4 + 2000 }; // fractional centre
  const scene = sceneOf({ win, widthPx: 2001, dpr: 1, durationMs: 5000, grid: { beats_ms: [], bars_ms: [], phrases_ms: [], beat_one_ms: 600 }, cues: [{ at_ms: 1601, kind: "memory", index: null }], cursorMs: 1100.4 });
  const scroll = scrollOf(win, 2001);
  eq(scene.cues[0].x, scroll.at(1601));
  eq(scene.cursor.x, scroll.at(1100.4));
  eq(scene.beatOne.x, scroll.at(600));
  eq(scene.pages[0].x, scroll.snapped(0));
  eq(Number.isInteger(scene.pages[0].x), true);
});

Deno.test("paintScroll: a line at a fractional x is placed by its centre, whatever its kind", () => {
  const ctx = fakeCtx();
  paintScroll(ctx, { width: 400, height: 50, dpr: 1, cursor: "#fff", cursorX: null, pages: [], lines: [{ x: 100.4, kind: "beat" }, { x: 100.4, kind: "bar" }], cues: [] });
  const rects = ctx.ops.filter((c) => c[0] === "fillRect").slice(1); // after the background
  eq(rects.map((c) => [c[2], c[4]]), [[100, 1], [99, 2]]);
});

Deno.test("paintScroll: a preview playhead is a line in its own colour under the cursor; none without one", () => {
  const ctx = fakeCtx();
  ctx.fillText = () => {};
  paintScroll(ctx, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: 100, head: { x: 150, colour: "#abcdef" }, pages: [], lines: [], cues: [] });
  eq(ctx.ops.slice(-2), [["fillRect", "#abcdef", 149, 0, 2, 100], ["fillRect", "#123456", 99, 0, 2, 100]]);
  const plain = fakeCtx();
  plain.fillText = () => {};
  paintScroll(plain, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: 100, pages: [], lines: [], cues: [] });
  eq(plain.ops.length, 2);
});

Deno.test("paintScroll: the cursor is drawn at cursorX when the view follows a playhead; null (out of the window) draws none", () => {
  const off = fakeCtx();
  off.fillText = () => {};
  paintScroll(off, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: 40, head: { x: 100, colour: "#abcdef" }, pages: [], lines: [], cues: [] });
  eq(off.ops.slice(-2), [["fillRect", "#abcdef", 99, 0, 2, 100], ["fillRect", "#123456", 39, 0, 2, 100]]);
  const none = fakeCtx();
  none.fillText = () => {};
  paintScroll(none, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: null, head: { x: 100, colour: "#abcdef" }, pages: [], lines: [], cues: [] });
  eq(none.ops.some((o) => o[1] === "#123456"), false);
  eq(none.ops.at(-1), ["fillRect", "#abcdef", 99, 0, 2, 100]);
});

Deno.test("paintScroll: beat 1 is a line of its own colour over the grid lines, under the cues and the cursor; none without one", () => {
  const ctx = fakeCtx();
  ctx.fillText = () => {};
  paintScroll(ctx, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: 100, beatOne: { x: 50, colour: "#fedcba" }, pages: [], lines: [{ x: 50, kind: "phrase" }], cues: [{ x: 120, kind: "memory", text: "" }] });
  eq(ctx.ops[1], ["fillRect", LINE_STYLE.phrase.colour, 49, 0, 3, 100]);
  eq(ctx.ops[2], ["fillRect", "#fedcba", 48, 0, 4, 100]); // wider than the phrase line: distinct from every grid line
  eq(ctx.ops[3], ["fillRect", CUE_COLOUR.memory, 120, 0, 1, 100]);
  const plain = fakeCtx();
  plain.fillText = () => {};
  paintScroll(plain, { width: 200, height: 100, dpr: 1, cursor: "#123456", cursorX: 100, pages: [], lines: [], cues: [] });
  eq(plain.ops.length, 2);
});

Deno.test("paintScroll: a strip with no pages is the plain background with its lines; widths scale with the pixel ratio", () => {
  const ctx = fakeCtx();
  ctx.fillText = () => {};
  paintScroll(ctx, { width: 400, height: 200, dpr: 2, cursor: "#fff", cursorX: 200, pages: [], lines: [{ x: 100, kind: "bar" }], cues: [] });
  eq(ctx.ops.some((o) => o[0] === "drawImage"), false);
  eq(ctx.ops[1], ["fillRect", LINE_STYLE.bar.colour, 98, 0, 4, 200]);
});

Deno.test("span: the spectrum's duration when there is one, the player's total otherwise", () => {
  eq(spanMs({ frames: 441000, sample_rate: 44100 }, 99999), 10000);
  eq(spanMs(null, 99999), 99999);
});

Deno.test("one duration: phrase lines, playhead and click all place ms on the spectrum's span, not the player's", () => {
  const meta = { frames: 441000, sample_rate: 44100 }; // 10 s
  const total = 20000; // what the player says: it disagrees
  const span = spanMs(meta, total);
  eq(fracOf(5000, span), 0.5); // a phrase line at 5 s
  eq(fracOf(2500, span), 0.25); // the playhead at 2.5 s
  eq(fracOf(50, 200), 0.25); // a click 50 px into a 200 px strip
  eq(fracOf(5000, spanMs(null, total)), 0.25); // without a spectrum the player's total is the span
});

Deno.test("fracOf: 0 for an unknown span, clamped to 0..1", () => {
  eq([fracOf(5, 0), fracOf(-5, 10), fracOf(50, 10)], [0, 0, 1]);
});

Deno.test("devicePx: a css length times the pixel ratio, at least 1", () => {
  eq([devicePx(300, 2), devicePx(300.4, 1.5), devicePx(0, 2), devicePx(56, 0)], [600, 451, 1, 56]);
});

// ---------------------------------------------------------------- profile choice

const profiles = { active: "cdj-3", bands: [], profiles: ["cdj-3", "xone", "other"].map((id) => profileOf(id, ["#ffffff"], [[1]])) };
const memory = (init = {}) => {
  const data = { ...init };
  return { getItem: (k) => data[k] ?? null, setItem: (k, v) => void (data[k] = String(v)), data };
};
const throwing = { getItem: () => { throw new Error("denied"); }, setItem: () => { throw new Error("denied"); } };
const stored = (get) => safeStorage(get);

Deno.test("profile choice: the remembered one, else the active one", () => {
  eq(chosenProfile(profiles, stored(() => memory({ [PROFILE_KEY]: "xone" }))).id, "xone");
  eq(chosenProfile(profiles, stored(() => memory())).id, "cdj-3");
  eq(chosenProfile(profiles, stored(() => memory({ [PROFILE_KEY]: "gone" }))).id, "cdj-3");
});

Deno.test("profile choice: works when storage throws (reading, getting it, writing)", () => {
  eq(chosenProfile(profiles, stored(() => throwing)).id, "cdj-3");
  eq(chosenProfile(profiles, stored(() => { throw new Error("no storage"); })).id, "cdj-3");
  rememberProfile("xone", stored(() => throwing)); // must not throw
  const m = memory();
  rememberProfile("xone", stored(() => m));
  eq(m.data[PROFILE_KEY], "xone");
});

// ---------------------------------------------------------------- loading and caching

const TILE = 4096;
const BANDS = 28;
const metaBody = { version: 1, per_second: 150, sample_rate: 44100, frames: 88200, entries: 300, tile_entries: TILE, entry_bytes: 1 + BANDS, bands: BANDS, levels: Array.from({ length: 9 }, (_, i) => ({ level: i, per_second: 150 / 2 ** i, entries: Math.ceil(300 / 2 ** i), tiles: 1 })) };

/** Stub fetch for the spectrum at /spectra/v1/abc; `missing` answers the meta 404. Returns the urls asked. */
async function withFetch(answer, fn) {
  const calls = [];
  const saved = globalThis.fetch;
  globalThis.fetch = (url) => {
    calls.push(String(url));
    return Promise.resolve(answer(String(url)));
  };
  forgetSpectra();
  try {
    await fn(calls);
  } finally {
    globalThis.fetch = saved;
    forgetSpectra();
  }
}
const serve = (url) => {
  if (url.endsWith("/meta")) return new Response(JSON.stringify(metaBody));
  return new Response(new Uint8Array(40 * (1 + BANDS)).fill(100));
};

Deno.test("redraws do not fetch or decode: one fetch round and one render for a width and profile", async () => {
  await withFetch(serve, async (calls) => {
    let surfaces = 0;
    const make = (w, h) => (surfaces++, { w, h, getContext: () => fakeCtx() });
    const profile = profileOf("p", ["#ff0000"], [new Array(BANDS).fill(1)]);
    const first = await prepareSurface("/spectra/v1/abc", profile, 10, 20, make);
    const asked = calls.length;
    const ctx = fakeCtx();
    for (let i = 0; i < 5; i++) {
      const again = await prepareSurface("/spectra/v1/abc", profile, 10, 20, make);
      paintFrame(ctx, again.surface, 10, 20, i / 5);
      eq(again.surface === first.surface, true);
    }
    eq([calls.length, surfaces], [asked, 1]);
    eq(calls.filter((u) => u.endsWith("/meta")).length, 1);
    // another profile at the same width is another render, but it fetches nothing (same tiles)
    const other = profileOf("q", ["#00ff00"], [new Array(BANDS).fill(1)]);
    const before = calls.length;
    await prepareSurface("/spectra/v1/abc", other, 10, 20, make);
    eq([calls.length, surfaces], [before, 2]);
  });
});

Deno.test("only the newest surface of a spectrum is kept: resizing does not pile canvases up", async () => {
  await withFetch(serve, async () => {
    const make = (w, h) => ({ w, h, getContext: () => fakeCtx() });
    const profile = profileOf("p", ["#ff0000"], [new Array(BANDS).fill(1)]);
    for (const width of [10, 11, 12, 13, 14]) await prepareSurface("/spectra/v1/abc", profile, width, 20, make);
    eq(surfaceCount(), 1);
    await prepareSurface("/spectra/v1/xyz", profile, 10, 20, make); // another spectrum keeps its own
    eq(surfaceCount(), 2);
    forgetSpectra();
    eq(surfaceCount(), 0);
  });
});

Deno.test("only the last few spectra are kept, whoever asks: the oldest is fetched again", async () => {
  await withFetch(serve, async (calls) => {
    const metaCalls = () => calls.filter((u) => u.endsWith("/meta")).length;
    for (const id of ["a", "b", "c"]) await loadSpectrum("/spectra/v1/" + id);
    await loadSpectrum("/spectra/v1/a"); // still kept
    eq(metaCalls(), 3);
    await loadSpectrum("/spectra/v1/d"); // the fourth: b, asked for longest ago, goes
    await loadSpectrum("/spectra/v1/a");
    eq(metaCalls(), 4);
    await loadSpectrum("/spectra/v1/b");
    eq(metaCalls(), 5);
  });
});

Deno.test("a spectrum on screen is not evicted by others, and goes once it is released", async () => {
  await withFetch(serve, async (calls) => {
    const metaCalls = () => calls.filter((u) => u.endsWith("/meta")).length;
    await loadSpectrum("/spectra/v1/a");
    retainSpectrum("/spectra/v1/a");
    for (const id of ["b", "c", "d", "e"]) await loadSpectrum("/spectra/v1/" + id);
    eq(metaCalls(), 5);
    await loadSpectrum("/spectra/v1/a"); // retained: still cached
    eq(metaCalls(), 5);
    releaseSpectrum("/spectra/v1/a");
    for (const id of ["f", "g", "h"]) await loadSpectrum("/spectra/v1/" + id); // three newer ones push a out
    await loadSpectrum("/spectra/v1/a");
    eq(metaCalls(), 9); // f, g, h, and a again
  });
});

Deno.test("a spectrum evicted while its tiles load leaves nothing behind", async () => {
  await withFetch(serve, async () => {
    const make = (w, h) => ({ w, h, getContext: () => fakeCtx() });
    const profile = profileOf("p", ["#ff0000"], [new Array(BANDS).fill(1)]);
    const pending = prepareSurface("/spectra/v1/a", profile, 10, 20, make);
    for (const id of ["b", "c", "d"]) await loadSpectrum("/spectra/v1/" + id); // pushes a out while it loads
    await pending;
    eq(surfaceCount(), 0);
  });
});

Deno.test("a failed tile is an error, is not cached, and the next ask fetches it again", async () => {
  let tileCalls = 0;
  await withFetch(
    (url) => {
      if (url.endsWith("/meta")) return new Response(JSON.stringify(metaBody));
      return ++tileCalls === 1 ? new Response("boom", { status: 500 }) : new Response(new Uint8Array(40 * (1 + BANDS)).fill(100));
    },
    async () => {
      const make = (w, h) => ({ w, h, getContext: () => fakeCtx() });
      const profile = profileOf("p", ["#ff0000"], [new Array(BANDS).fill(1)]);
      const e = await prepareSurface("/spectra/v1/abc", profile, 10, 20, make).then(() => null, (err) => err);
      eq(e.status, 500);
      eq(surfaceCount(), 0);
      const done = await prepareSurface("/spectra/v1/abc", profile, 10, 20, make);
      eq(done.surface.w, 10);
      eq(tileCalls, 2);
    },
  );
});

Deno.test("a missing spectrum (meta 404) is null, remembered for the preview, and not an error", async () => {
  await withFetch(() => new Response("{}", { status: 404 }), async (calls) => {
    eq(await loadSpectrum("/spectra/v1/abc"), null);
    eq(await loadSpectrum("/spectra/v1/abc"), null);
    eq(calls.length, 1);
    forgetSpectra(); // the preview ended
    await loadSpectrum("/spectra/v1/abc");
    eq(calls.length, 2);
  });
});

Deno.test("a server error loading the spectrum is thrown with its status and asked again next time", async () => {
  await withFetch(() => new Response("boom", { status: 500 }), async (calls) => {
    for (let i = 0; i < 2; i++) {
      const e = await loadSpectrum("/spectra/v1/abc").then(() => null, (err) => err);
      eq(e.status, 500);
    }
    eq(calls.length, 2);
  });
});

// ---------------------------------------------------------------- the scrolling view's pages

// 20000 entries at 150/s: 133 s, five tiles at level 0 (27.3 s each); a 16 s page at 1000 px reads level 0
const longMeta = { ...metaBody, frames: Math.round((20000 / 150) * 44100), entries: 20000, levels: Array.from({ length: 9 }, (_, i) => ({ level: i, per_second: 150 / 2 ** i, entries: Math.ceil(20000 / 2 ** i), tiles: Math.ceil(Math.ceil(20000 / 2 ** i) / TILE) })) };
const serveLong = (url) => (url.endsWith("/meta") ? new Response(JSON.stringify(longMeta)) : new Response(new Uint8Array(TILE * (1 + BANDS)).fill(100)));
const tileCalls = (calls) => calls.filter((u) => !u.endsWith("/meta"));
const onePlain = profileOf("p", ["#ff0000"], [new Array(BANDS).fill(1)]);
const makeSurface = (w, h) => ({ w, h, getContext: () => fakeCtx() });

Deno.test("scrolling pages: each tile is fetched once, however many pages and redraws read it", async () => {
  await withFetch(serveLong, async (calls) => {
    // pages of 16 s: [0,16) reads tile 0, [16,32) tiles 0 and 1, [32,48) tile 1, [48,64) tiles 1 and 2
    for (let round = 0; round < 3; round++) {
      for (const page of [0, 1, 2, 3]) await preparePage("/spectra/v1/abc", onePlain, 1000, 100, makeSurface, page * 16, (page + 1) * 16);
    }
    const asked = tileCalls(calls);
    eq(asked.length, new Set(asked).size); // none twice
    eq(asked.map((u) => u.split("/").slice(-2).join("/")).sort(), ["0/0", "0/1", "0/2"]);
  });
});

Deno.test("scrolling pages: only the tiles of the window are asked for, the other tiles of the track are not", async () => {
  await withFetch(serveLong, async (calls) => {
    await preparePage("/spectra/v1/abc", onePlain, 1000, 100, makeSurface, 100, 116); // entries 15000..17400: tile 3 and 4
    eq(tileCalls(calls).map((u) => u.split("/").slice(-2).join("/")).sort(), ["0/3", "0/4"]);
  });
});

Deno.test("scrolling pages: the same page is the same surface, and the size and profile make another", async () => {
  await withFetch(serveLong, async () => {
    const a = await preparePage("/spectra/v1/abc", onePlain, 1000, 100, makeSurface, 0, 16);
    eq((await preparePage("/spectra/v1/abc", onePlain, 1000, 100, makeSurface, 0, 16)).surface === a.surface, true);
    eq((await preparePage("/spectra/v1/abc", onePlain, 800, 100, makeSurface, 0, 16)).surface === a.surface, false);
    eq((await preparePage("/spectra/v1/abc", { ...onePlain, id: "q" }, 1000, 100, makeSurface, 0, 16)).surface === a.surface, false);
  });
});

Deno.test("scrolling pages: a small LRU, the least recently used page goes, tiles stay with the spectrum", async () => {
  await withFetch(serveLong, async (calls) => {
    const page = (i) => preparePage("/spectra/v1/abc", onePlain, 1000, 100, makeSurface, i * 16, (i + 1) * 16);
    const first = await page(0);
    for (let i = 1; i < KEEP_PAGES; i++) await page(i);
    eq(pageCount(), KEEP_PAGES);
    await page(0); // used again: now the newest
    await page(KEEP_PAGES); // one too many: page 1 goes, not page 0
    eq(pageCount(), KEEP_PAGES);
    eq((await page(0)).surface === first.surface, true);
    const before = calls.length;
    await page(1); // rendered again, but from the tiles it already has
    eq(calls.length, before);
  });
});

Deno.test("scrolling pages: a track without a spectrum has none, and the overview's surface is a separate cache", async () => {
  await withFetch(() => new Response("{}", { status: 404 }), async () => {
    eq(await preparePage("/spectra/v1/abc", onePlain, 1000, 100, makeSurface, 0, 16), null);
  });
  await withFetch(serveLong, async () => {
    await prepareSurface("/spectra/v1/abc", onePlain, 1000, 100, makeSurface);
    await preparePage("/spectra/v1/abc", onePlain, 1000, 100, makeSurface, 0, 16);
    eq([surfaceCount(), pageCount()], [1, 1]);
    forgetSpectra();
    eq([surfaceCount(), pageCount()], [0, 0]);
  });
});

// ---------------------------------------------------------------- no spectrum: the hint and the action

Deno.test("no spectrum: the hint and Compute action, then Queued, Not available yet, nothing", () => {
  eq(computeNote(undefined), { note: "No waveform yet", action: true });
  eq(computeNote("queued"), { note: "Queued", action: false });
  eq(computeNote("unavailable"), { note: "Not available yet", action: false });
  eq(computeNote("complete"), { note: "", action: false }); // nothing more will be computed
  eq(computeNote("hidden"), { note: "No waveform yet", action: false }); // an old node: no action, quietly
});

Deno.test("the compute answer: queued and complete are states, 502 hides the action, others are errors", () => {
  eq(outcomeOf({ status: "queued" }), "queued");
  eq(outcomeOf({ status: "complete" }), "complete");
  eq(outcomeOf(null, { status: 502 }), "hidden");
  eq(outcomeOf(null, { status: 404 }), null);
  eq(outcomeOf(null, { status: 500 }), null);
  eq(outcomeOf(null, { status: 0 }), null);
  eq(outcomeOf({ status: "something else" }), null); // a 200 the node did not promise
  eq(outcomeOf(null), null);
});

Deno.test("nextRecheck: the delays in order, then unavailable, never a loop", () => {
  eq(RECHECK_MS.map((_, i) => nextRecheck(i)), RECHECK_MS);
  eq([nextRecheck(RECHECK_MS.length), nextRecheck(99)], ["unavailable", "unavailable"]);
});

Deno.test("the re-check is capped: a few polls with growing delays over at most two minutes", () => {
  eq(RECHECK_MS.length <= 5, true);
  eq(RECHECK_MS.reduce((a, b) => a + b, 0) <= 120000, true);
  eq(RECHECK_MS.every((d, i) => i === 0 || d >= RECHECK_MS[i - 1]), true);
});

Deno.test("requestWaveform POSTs /api/tracks/<hash>/waveform", async () => {
  const calls = [];
  const saved = globalThis.fetch;
  globalThis.fetch = (url, init) => (calls.push([String(url), init.method]), Promise.resolve(new Response('{"status":"queued"}', { status: 202 })));
  try {
    eq(await requestWaveform("a/b"), { status: "queued" });
    eq(calls, [["/api/tracks/a%2Fb/waveform", "POST"]]);
  } finally {
    globalThis.fetch = saved;
  }
});

Deno.test("a memory cue is a memory cue or a loop without a pad (a memory loop); a hot cue and a hot loop are not", () => {
  const cue = (kind, index) => ({ at_ms: 0, kind, label: null, index });
  eq([cue("memory", null), cue("loop", null), cue("hot", 0), cue("loop", 2)].map(isMemoryCue), [true, true, false, false]);
  // A hot cue is the other kind: a hot cue (even one without a pad) or a loop with a pad.
  eq([cue("memory", null), cue("loop", null), cue("hot", 0), cue("hot", null), cue("loop", 2)].map(isHotCue), [false, false, true, true, true]);
});

// The overview waveform from spectrum tiles (ADR-054 sections 1.3, 4.6, 5): code table, level choice, tile list,
// columns on one time axis, display energies, the blended colour and the layered heights. Pure; synthetic bytes only.
import { codeTable, pickLevel, tilesFor, columnsOf, durationOf, displayEnergy, parseColours, blend, layeredHeights, NEUTRAL } from "../static/js/waveformLogic.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}
function near(actual, expected, eps = 1e-9) {
  if (Math.abs(actual - expected) > eps) throw new Error("expected " + expected + ", got " + actual);
}

const TILE = 4096;
const BANDS = 28;
const SR = 44100;

/** A meta for `entries` level-0 entries at `perSecond`, with levels 0..8 halving (ceil). */
function metaOf(perSecond, entries) {
  const levels = [];
  for (let i = 0; i <= 8; i++) {
    const n = Math.ceil(entries / 2 ** i);
    levels.push({ level: i, per_second: perSecond / 2 ** i, entries: n, tiles: Math.ceil(n / TILE) });
  }
  return { version: 1, per_second: perSecond, sample_rate: SR, frames: Math.round((entries / perSecond) * SR), entries, tile_entries: TILE, entry_bytes: 1 + BANDS, bands: BANDS, levels };
}

/** One tile of entries: each entry is [peakCode, {band: code}] (bands default 0). */
function tileOf(entries) {
  const out = new Uint8Array(entries.length * (1 + BANDS));
  entries.forEach(([peak, bands = {}], i) => {
    out[i * (1 + BANDS)] = peak;
    for (const [b, code] of Object.entries(bands)) out[i * (1 + BANDS) + 1 + Number(b)] = code;
  });
  return out;
}

const profileOf = (...colours) => ({ bands: colours.map((colour, i) => ({ name: "b" + i, colour })) });

Deno.test("code table: 0 is silence, 255 is full scale, monotone", () => {
  const t = codeTable();
  eq(t.length, 256);
  eq(t[0], 0);
  eq(t[255], 1);
  near(t[255 - 20], 0.1); // -10 dB
  for (let c = 1; c < 256; c++) if (!(t[c] > t[c - 1])) throw new Error("not monotone at " + c);
});

Deno.test("duration is the spectrum's own: frames over sample rate", () => {
  near(durationOf(metaOf(150, 54000)), 360, 1e-3);
});

Deno.test("pickLevel: the coarsest level index with at least two entries per column", () => {
  const six = metaOf(150, 54000); // 54000, 27000, 13500, 6750, 3375, 1688, 844 ...
  eq(pickLevel(six, 1200), 4);
  eq(pickLevel(six, 700), 5);
  eq(pickLevel(metaOf(150, 1080000), 1200), 8); // a 2 h recording: level 8 has 4219
  eq(pickLevel(metaOf(150, 1500), 1200), 0); // 10 s: too few entries anywhere
});

Deno.test("tilesFor lists every tile of the level index", () => {
  const rec = metaOf(150, 1080000);
  eq(tilesFor(rec, 0).length, 264);
  eq(tilesFor(rec, 4).length, 17);
  eq(tilesFor(rec, 8), [0, 1]); // 4219 entries: a second tile of 123
  eq(tilesFor(metaOf(150, 1500), 0), [0]);
});

Deno.test("columns: peak is the max, band energy the mean of linear energies", () => {
  const meta = metaOf(100, 4);
  const tile = tileOf([[51, { 0: 255 }], [255, { 0: 0 }], [0, { 0: 255 }], [0, { 0: 255 }]]);
  const c = columnsOf([tile], meta, 0, 2, durationOf(meta));
  near(c.peak[0], 1);
  near(c.peak[1], 0);
  near(c.bands[0], 0.5);
  near(c.bands[BANDS], 1);
  eq(c.columns, 2);
});

Deno.test("columns read across tiles in order: swapped tiles would show", () => {
  const n = TILE + 2;
  const meta = metaOf(100, n);
  const a = tileOf(Array.from({ length: TILE }, () => [51]));
  const b = tileOf([[255], [102]]);
  const c = columnsOf([a, b], meta, 0, n, durationOf(meta));
  near(c.peak[TILE - 1], 0.2);
  near(c.peak[TILE], 1);
  near(c.peak[TILE + 1], 0.4);
});

Deno.test("a missing or short tile draws zeros and does not throw", () => {
  const meta = metaOf(100, TILE + 2);
  const c = columnsOf([tileOf([[255]])], meta, 0, 4, durationOf(meta)); // a one-entry first tile, no second
  eq(c.peak.length, 4);
  near(c.peak[3], 0);
  const none = columnsOf([], metaOf(100, 4), 0, 2, 0.04);
  eq(Array.from(none.peak), [0, 0]);
});

Deno.test("fewer entries than columns: one entry spans several columns", () => {
  const meta = metaOf(100, 2);
  const tile = tileOf([[255, { 3: 255 }], [0]]);
  const c = columnsOf([tile], meta, 0, 4, durationOf(meta));
  eq(Array.from(c.peak), [1, 1, 0, 0]);
  eq([0, 1, 2, 3].map((i) => c.bands[i * BANDS + 3]), [1, 1, 0, 0]);
});

Deno.test("the axis is time: the given duration, not the level's entry count, sets the span", () => {
  const meta = metaOf(100, 4);
  const tile = tileOf([[51], [102], [153], [255]]);
  // 0.02 s is two entries: entries 2 and 3 lie past the end and are not shown
  const c = columnsOf([tile], meta, 0, 2, 0.02);
  eq(Array.from(c.peak), [0.2, 0.4]);
});

Deno.test("a coarse level that rounds up keeps its entries at their real time", () => {
  // 1000 entries at 150/s is 6.67 s; level 8 has 4 entries at 0.586/s, covering 6.83 s
  const meta = metaOf(150, 1000);
  eq(meta.levels[8].entries, 4);
  const tile = tileOf([[51], [102], [153], [255]]);
  const c = columnsOf([tile], meta, 8, 8, durationOf(meta));
  const shown = Array.from(c.peak).map((p) => Math.round(p * 255));
  eq(shown[0], 51);
  eq(shown[2], 102); // column 2 starts at 1.67 s, inside entry 1 (1.0 s to 2.0 s)
  eq(shown[7], 255); // the last column is the last entry, not past it
  for (let i = 1; i < 8; i++) if (shown[i] < shown[i - 1]) throw new Error("time went backwards at " + i);
});

Deno.test("display energy is the weighted sum of band energies", () => {
  const w = [[1, 0.5, ...Array(BANDS - 2).fill(0)], [0, 0, 2, ...Array(BANDS - 3).fill(0)]];
  const col = new Float64Array(BANDS);
  col[0] = 0.2; col[1] = 0.4; col[2] = 0.1;
  const e = displayEnergy(w, col);
  near(e[0], 0.4);
  near(e[1], 0.2);
});

Deno.test("partition weights keep the total energy", () => {
  const w = [Array(BANDS).fill(0), Array(BANDS).fill(0)];
  for (let b = 0; b < BANDS; b++) w[b < 10 ? 0 : 1][b] = 1;
  const col = Float64Array.from({ length: BANDS }, (_, b) => (b + 1) / 100);
  const e = displayEnergy(w, col);
  near(e[0] + e[1], col.reduce((s, x) => s + x, 0));
});

Deno.test("blend: pure low is the low colour, pure high the high colour, silence is neutral", () => {
  const colours = parseColours(profileOf("#ff0000", "#0000ff"));
  eq(blend(colours, [1, 0]), "#ff0000");
  eq(blend(colours, [0, 0.25]), "#0000ff");
  eq(blend(colours, [0, 0]), NEUTRAL);
  eq(blend(colours, [0, 0], "#444444"), "#444444");
});

Deno.test("blend mixes in proportion to the square roots of the energies", () => {
  // sqrt(0.25) : sqrt(1) = 1 : 2
  eq(blend(parseColours(profileOf("#ff0000", "#0000ff")), [0.25, 1]), "#5500aa");
});

Deno.test("a malformed colour in use gives the neutral colour", () => {
  const colours = parseColours(profileOf("#ff0000", "blue"));
  eq(colours[1], null);
  eq(blend(colours, [1, 1]), NEUTRAL);
  eq(blend(colours, [1, 0]), "#ff0000"); // not in use
});

Deno.test("layered heights: min of the peak and sqrt(2 E) per display band", () => {
  const h = layeredHeights(0.5, [0.0, 0.0625, 1]);
  near(h[0], 0);
  near(h[1], Math.SQRT2 * 0.25); // 0.354, below the peak
  near(h[2], 0.5); // capped by the peak
});

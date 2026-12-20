// The overview waveform from spectrum tiles (ADR-054 sections 1.3, 4.6, 5): code table, level choice, tile list,
// columns on one time axis, display energies, the layered heights. Pure; synthetic bytes only.
import { codeTable, pickLevel, tilesCovering, columnsOf, durationOf, displayEnergy, bandHeight, layeredHeights, stackedHeights, medianScale, OVERVIEW_MEDIAN, OVERVIEW_COLUMNS, overviewColumnCount, zoomLayers } from "../static/js/waveformLogic.js";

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
  const whole = (m) => durationOf(m);
  eq(pickLevel(six, 1200, whole(six)), 4);
  eq(pickLevel(six, 700, whole(six)), 5);
  const rec = metaOf(150, 1080000);
  eq(pickLevel(rec, 1200, whole(rec)), 8); // a 2 h recording: level 8 has 4219
  const short = metaOf(150, 1500);
  eq(pickLevel(short, 1200, whole(short)), 0); // 10 s: too few entries anywhere
});

Deno.test("pickLevel follows the window: a few seconds of a long track need a fine level", () => {
  const rec = metaOf(150, 1080000); // 2 h
  eq(pickLevel(rec, 1000, 16), 0); // 16 s * 150/s = 2400 entries: only level 0 has 2 per column
  eq(pickLevel(rec, 1000, 64), 2); // 64 s: level 2 has 37.5/s = 2400
  eq(pickLevel(rec, 1000, 7200), 8);
});

Deno.test("tilesCovering: the whole track is every tile of the level index", () => {
  const rec = metaOf(150, 1080000);
  const all = (level) => tilesCovering(rec, level, 0, durationOf(rec));
  eq(all(0).length, 264);
  eq(all(4).length, 17);
  eq(all(8), [0, 1]); // 4219 entries: a second tile of 123
  const short = metaOf(150, 1500);
  eq(tilesCovering(short, 0, 0, durationOf(short)), [0]);
});

Deno.test("tilesCovering: only the tiles a window reads, none outside the track", () => {
  const rec = metaOf(150, 1080000); // tile = 4096 entries = 27.3 s at level 0
  eq(tilesCovering(rec, 0, 10, 20), [0]);
  eq(tilesCovering(rec, 0, 20, 40), [0, 1]); // across a tile boundary
  eq(tilesCovering(rec, 0, 28, 29), [1]); // entry 4200 on, inside the second tile
  eq(tilesCovering(rec, 0, -30, -1), []); // before the track
  eq(tilesCovering(rec, 0, 8000, 9000), []); // past its end
  eq(tilesCovering(rec, 0, -10, 5), [0]); // reaches in from before
});

Deno.test("tilesCovering covers every entry columnsOf reads for the window", () => {
  const meta = metaOf(150, 40000);
  for (const [s, e] of [[0, 16], [30, 46], [250, 266], [-8, 8], [255, 275]]) {
    const need = tilesCovering(meta, 0, s, e);
    const sparse = [];
    for (const t of need) sparse[t] = new Uint8Array(TILE * (1 + BANDS)).fill(255); // loud only where tiles were fetched
    const full = Array.from({ length: meta.levels[0].tiles }, () => new Uint8Array(TILE * (1 + BANDS)).fill(255));
    eq(Array.from(columnsOf(sparse, meta, 0, 200, s, e).peak), Array.from(columnsOf(full, meta, 0, 200, s, e).peak));
  }
});

Deno.test("columns: peak is the max, band energy the mean of linear energies", () => {
  const meta = metaOf(100, 4);
  const tile = tileOf([[51, { 0: 255 }], [255, { 0: 0 }], [0, { 0: 255 }], [0, { 0: 255 }]]);
  const c = columnsOf([tile], meta, 0, 2, 0, durationOf(meta));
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
  const c = columnsOf([a, b], meta, 0, n, 0, durationOf(meta));
  near(c.peak[TILE - 1], 0.2);
  near(c.peak[TILE], 1);
  near(c.peak[TILE + 1], 0.4);
});

Deno.test("a missing or short tile draws zeros and does not throw", () => {
  const meta = metaOf(100, TILE + 2);
  const c = columnsOf([tileOf([[255]])], meta, 0, 4, 0, durationOf(meta)); // a one-entry first tile, no second
  eq(c.peak.length, 4);
  near(c.peak[3], 0);
  const none = columnsOf([], metaOf(100, 4), 0, 2, 0, 0.04);
  eq(Array.from(none.peak), [0, 0]);
});

Deno.test("fewer entries than columns: one entry spans several columns", () => {
  const meta = metaOf(100, 2);
  const tile = tileOf([[255, { 3: 255 }], [0]]);
  const c = columnsOf([tile], meta, 0, 4, 0, durationOf(meta));
  eq(Array.from(c.peak), [1, 1, 0, 0]);
  eq([0, 1, 2, 3].map((i) => c.bands[i * BANDS + 3]), [1, 1, 0, 0]);
});

Deno.test("the axis is time: the given duration, not the level's entry count, sets the span", () => {
  const meta = metaOf(100, 4);
  const tile = tileOf([[51], [102], [153], [255]]);
  // 0.02 s is two entries: entries 2 and 3 lie past the end and are not shown
  const c = columnsOf([tile], meta, 0, 2, 0, 0.02);
  eq(Array.from(c.peak), [0.2, 0.4]);
});

/** columnsOf as it was before windows: the whole track, `durationSec` long. The reference of the regression test. */
function wholeTrackColumns(tiles, meta, level, columns, durationSec) {
  const bandCount = meta.bands;
  const stride = meta.entry_bytes;
  const perTile = meta.tile_entries;
  const { entries, per_second: ps } = meta.levels[level];
  const peak = new Float64Array(columns);
  const bands = new Float64Array(columns * bandCount);
  const perColumn = (durationSec * ps) / columns;
  const codes = codeTable();
  for (let c = 0; c < columns; c++) {
    let lo = Math.ceil(c * perColumn);
    let hi = Math.min(entries, Math.ceil((c + 1) * perColumn));
    if (hi <= lo) {
      lo = Math.max(0, Math.min(entries - 1, Math.floor(c * perColumn)));
      hi = lo + 1;
    }
    let count = 0;
    for (let i = lo; i < hi; i++) {
      const t = Math.floor(i / perTile);
      const tile = tiles[t];
      const at = (i - t * perTile) * stride;
      if (!tile || at + stride > tile.length) continue;
      peak[c] = Math.max(peak[c], tile[at] / 255);
      for (let b = 0; b < bandCount; b++) bands[c * bandCount + b] += codes[tile[at + 1 + b]];
      count++;
    }
    if (count > 1) for (let b = 0; b < bandCount; b++) bands[c * bandCount + b] /= count;
  }
  return { columns, bandCount, peak, bands };
}

Deno.test("regression: the full window [0, duration] gives exactly the output of the whole-track columns", () => {
  // pseudo-random but fixed tiles, so a changed column shows
  let seed = 12345;
  const rnd = () => ((seed = (seed * 1103515245 + 12345) % 2147483648) >>> 0) % 256;
  for (const [perSecond, entries, level, columns] of [[150, 4, 0, 2], [150, 1000, 8, 8], [150, 9000, 0, 700], [150, 9000, 2, 301], [100, TILE + 2, 0, 5000], [150, 54000, 4, 1200]]) {
    const meta = metaOf(perSecond, entries);
    const n = meta.levels[level].tiles;
    const tiles = Array.from({ length: n }, () => Uint8Array.from({ length: TILE * (1 + BANDS) }, rnd));
    const now = columnsOf(tiles, meta, level, columns, 0, durationOf(meta));
    const then = wholeTrackColumns(tiles, meta, level, columns, durationOf(meta));
    eq(now.columns, then.columns);
    eq(Array.from(now.peak), Array.from(then.peak));
    eq(Array.from(now.bands), Array.from(then.bands));
  }
});

Deno.test("a window shows the same entries as the same time in the whole track", () => {
  const meta = metaOf(100, 1000); // 10 s, level 0: an entry is 10 ms
  const tile = tileOf(Array.from({ length: 1000 }, (_, i) => [Math.floor(i / 4)])); // peak code rises every 4 entries
  const c = columnsOf([tile], meta, 0, 4, 2, 4); // 2 s .. 4 s: entries 200..400, 50 per column
  eq(Array.from(c.peak).map((p) => Math.round(p * 255)), [62, 74, 87, 99]); // the max code of each column's 50 entries: 249/4, 299/4, 349/4, 399/4
});

Deno.test("a window past either end of the track is empty there, not the nearest entry", () => {
  const meta = metaOf(100, 400); // 4 s
  const tile = tileOf(Array.from({ length: 400 }, () => [255]));
  const c = columnsOf([tile], meta, 0, 8, -2, 6); // 1 s a column: -2..-1, -1..0 are before, 4..5, 5..6 past the end
  eq(Array.from(c.peak), [0, 0, 1, 1, 1, 1, 0, 0]);
});

Deno.test("a window on tiles that are not all there reads only the ones it names", () => {
  const meta = metaOf(100, TILE * 2);
  const second = tileOf(Array.from({ length: TILE }, () => [255]));
  const sparse = [];
  sparse[1] = second; // tile 0 is a hole
  const at = TILE / 100; // second 40.96: the start of tile 1
  const c = columnsOf(sparse, meta, 0, 2, at + 1, at + 3);
  eq(Array.from(c.peak), [1, 1]);
});

Deno.test("a coarse level that rounds up keeps its entries at their real time", () => {
  // 1000 entries at 150/s is 6.67 s; level 8 has 4 entries at 0.586/s, covering 6.83 s
  const meta = metaOf(150, 1000);
  eq(meta.levels[8].entries, 4);
  const tile = tileOf([[51], [102], [153], [255]]);
  const c = columnsOf([tile], meta, 8, 8, 0, durationOf(meta));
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

const FLOOR = 1e-5; // -50 dB, as the node serves it
const SQRT = { gain: 2, exponent: 0.5 };

Deno.test("band height: min(1, gain * E^exponent), per band, not capped by the peak", () => {
  near(bandHeight(SQRT, 0.0625, FLOOR), 0.5); // 2 * 0.25
  near(bandHeight({ gain: 1, exponent: 1 / 3 }, 0.125, FLOOR), 0.5); // the cube root
  near(bandHeight(SQRT, 1, FLOOR), 1); // 2 clamped to full height
});

Deno.test("band height: below the silence floor draws nothing, at the floor it draws", () => {
  eq(bandHeight({ gain: 1, exponent: 1 / 3 }, FLOOR / 10, FLOOR), 0); // the cube root would draw 0.02
  near(bandHeight(SQRT, FLOOR, FLOOR), 2 * Math.sqrt(FLOOR));
  eq(bandHeight(SQRT, 0, FLOOR), 0);
  eq(bandHeight(SQRT, -1, FLOOR), 0);
});

Deno.test("layered heights: each band by its own curve", () => {
  const bands = [{ gain: 1, exponent: 1 }, { gain: 2, exponent: 0.5 }, { gain: 100, exponent: 1 }];
  const h = layeredHeights([0.25, 0.0625, 0.5], bands, FLOOR);
  near(h[0], 0.25);
  near(h[1], 0.5);
  near(h[2], 1);
});

Deno.test("stacked heights: each band's height times its own overview gain, nothing else", () => {
  const og = (...gains) => gains.map((overview_gain) => ({ overview_gain }));
  const h = stackedHeights([0.4, 0.5, 0.1], og(0.5, 0.64, 1.88));
  near(h[0], 0.2);
  near(h[1], 0.32);
  near(h[2], 0.188);
});

Deno.test("stacked heights: a column whose stack would pass the strip is shrunk to fit, keeping the proportions", () => {
  const ones = [{ overview_gain: 1 }, { overview_gain: 1 }, { overview_gain: 1 }];
  const h = stackedHeights([1, 1, 0.5], ones); // 2.5
  near(h[0] + h[1] + h[2], 1);
  near(h[0], 0.4);
  near(h[2], 0.2);
  eq(stackedHeights([0, 0, 0], ones), [0, 0, 0]);
});

Deno.test("stacked heights: a track scale multiplies the stack before the shrink-to-fit", () => {
  const ones = [{ overview_gain: 1 }, { overview_gain: 1 }];
  const h = stackedHeights([0.2, 0.1], ones, 2);
  near(h[0], 0.4);
  near(h[1], 0.2);
  const over = stackedHeights([0.4, 0.2], ones, 4); // 2.4 shrunk to 1, proportions kept
  near(over[0], 2 / 3);
  near(over[1], 1 / 3);
});

Deno.test("median scale: the median column stack maps to 0.45 of the strip, the shape is kept", () => {
  const totals = [0.01, 0.02, 0.04, 0.3, 0.9]; // the median is 0.04
  const s = medianScale(totals);
  near(s * 0.04, OVERVIEW_MEDIAN);
  eq(OVERVIEW_MEDIAN, 0.45);
  near((s * 0.02) / (s * 0.04), 0.5);
  near(medianScale([0.1, 0.3]), 0.45 / 0.2); // an even count: the mean of the two middle ones
  near(medianScale([5, 0.2, 0.2, 0.2, 0.2]), 0.45 / 0.2); // one loud outlier does not set the scale
});

Deno.test("median scale: a silent or empty track gives a finite scale", () => {
  eq(medianScale([0, 0, 0]), 1);
  eq(medianScale([]), 1);
  eq(Number.isFinite(medianScale([NaN, 0])), true);
  eq(Number.isFinite(medianScale([NaN, NaN, NaN])), true);
});

Deno.test("overview columns: 1200 at most, one per entry for a short track", () => {
  eq(OVERVIEW_COLUMNS, 1200);
  eq(overviewColumnCount(100000), 1200);
  eq(overviewColumnCount(1200), 1200);
  eq(overviewColumnCount(37), 37);
  eq(overviewColumnCount(0), 1);
});

/** A one-level spectrum of `entries` entries, 1 band, 1 entry per second; entry i has the code 100 + i. */
const ramp = (entries) => {
  const meta = { frames: entries * 1000, sample_rate: 1000, bands: 1, entry_bytes: 2, tile_entries: 1000, levels: [{ level: 0, per_second: 1, entries }] };
  const tile = new Uint8Array(entries * 2);
  for (let i = 0; i < entries; i++) [tile[i * 2], tile[i * 2 + 1]] = [255, 100 + i];
  return { meta, tiles: [tile] };
};

Deno.test("overview binning: a column is the mean linear energy over its entries, ranges as equal as possible and deterministic", () => {
  const { meta, tiles } = ramp(10);
  const c = columnsOf(tiles, meta, 0, 4, 0, durationOf(meta));
  const e = (i) => codeTable()[100 + i];
  // 10 entries in 4 columns: sizes 3, 2, 3, 2 (the remainder goes to the same columns every time)
  near(c.bands[0], (e(0) + e(1) + e(2)) / 3);
  near(c.bands[1], (e(3) + e(4)) / 2);
  near(c.bands[2], (e(5) + e(6) + e(7)) / 3);
  near(c.bands[3], (e(8) + e(9)) / 2);
  const again = columnsOf(tiles, meta, 0, 4, 0, durationOf(meta));
  eq(Array.from(again.bands), Array.from(c.bands));
});

Deno.test("overview binning: a short track has one column per entry", () => {
  const { meta, tiles } = ramp(7);
  const n = overviewColumnCount(7);
  const c = columnsOf(tiles, meta, 0, n, 0, durationOf(meta));
  eq(n, 7);
  for (let i = 0; i < 7; i++) near(c.bands[i], codeTable()[100 + i]);
});

const bandsWith = (...cores) => cores.map((core) => ({ core }));
const CORE = { fraction: 0.77, colour: "#a96a26" };

Deno.test("zoom layers: low taller than the mid is the blue outer, then the core at 0.77 of the mid, then the high", () => {
  // cdj-3: low, mid (with a core), high. The layer structure is fixed per profile (the draw is per layer);
  // the one that is not the outer has height 0.
  const layers = zoomLayers([0.8, 0.5, 0.2], bandsWith(null, CORE, null), 0.62);
  eq(layers.map((l) => [l.band, l.core]), [[0, false], [1, false], [1, true], [2, false]]);
  near(layers[0].h, 0.8 * 0.62);
  eq(layers[1].h, 0);
  near(layers[2].h, 0.5 * 0.62 * 0.77);
  near(layers[3].h, 0.2 * 0.62);
});

Deno.test("zoom layers: mid at least as tall as the low is the amber outer with no blue at all", () => {
  for (const [low, mid] of [[0.5, 0.8], [0.6, 0.6]]) {
    const layers = zoomLayers([low, mid, 0.2], bandsWith(null, CORE, null), 0.62);
    eq(layers[0].h, 0);
    near(layers[1].h, mid * 0.62);
    near(layers[2].h, mid * 0.62 * 0.77);
    near(layers[3].h, 0.2 * 0.62);
  }
});

Deno.test("zoom layers: headroom is applied after clipping at full scale", () => {
  const layers = zoomLayers([1, 1, 1], bandsWith(null, CORE, null), 0.62);
  eq(layers[0].h, 0);
  near(layers[1].h, 0.62);
  near(layers[2].h, 0.62 * 0.77);
  near(layers[3].h, 0.62);
});

Deno.test("zoom layers: without a core every band is one layer in band order", () => {
  const layers = zoomLayers([0.5, 0.8], bandsWith(undefined, null), 1);
  eq(layers.map((l) => [l.band, l.core, l.h]), [[0, false, 0.5], [1, false, 0.8]]);
});

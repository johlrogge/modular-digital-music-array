// @ts-check
// The overview waveform from spectrum tiles (ADR-054 sections 1.3, 4.6, 5), as pure rules (ADR-040 section 4).
// No page, no network, no timers; the canvas code fetches tiles and draws.
//
// ONE time axis. The canvas passes a single duration (seconds) to the waveform, the phrase lines and seek:
// `durationOf(meta)` when a spectrum exists, the player's total() otherwise. x = t / duration * columns.
// `columnsOf` maps a time window by time (the overview's is the whole track, [0, duration]; a zoomed view's is
// a few seconds): with ps = the level's per_second and s, e the window, column c shows the entries
// [ceil(s * ps + c * (e - s) * ps / columns), ceil(s * ps + (c + 1) * (e - s) * ps / columns)) clipped to the level. The
// level's own entries are never used as the span, so ceil rounding at coarse levels cannot stretch the axis.
// When that range is empty (fewer entries than columns), column c shows entry floor(s * ps + c * (e - s) * ps / columns),
// so one entry spans several columns. A column before the track's start or at or past its end shows nothing.
//
// Levels are addressed by array index into `meta.levels` everywhere (pickLevel returns it, tilesCovering and
// columnsOf take it); `levels[i].level === i`.

/**
 * @typedef {import("../../types/api.d.ts").SpectrumMeta} SpectrumMeta
 * @typedef {import("../../types/api.d.ts").ProfileBand} ProfileBand
 * @typedef {import("../../types/api.d.ts").DisplayBand} DisplayBand
 * @typedef {import("../../types/api.d.ts").WaveformProfile} WaveformProfile
 * @typedef {import("../../types/api.d.ts").WaveformProfiles} WaveformProfiles
 * Per column: `peak` in [0, 1] and `bands` (column-major, `bands.length === columns * bandCount`) as linear energy.
 * @typedef {{ columns: number, bandCount: number, peak: Float64Array, bands: Float64Array }} Columns
 */

/** Code to linear energy: dB = (code - 255) / 2, energy = 10^(dB / 10); code 0 is silence. */
const CODES = (() => {
  const t = new Float64Array(256);
  for (let c = 1; c < 256; c++) t[c] = Math.pow(10, (c - 255) / 20);
  return t;
})();

/** The shared code table. @returns {Float64Array} */
export const codeTable = () => CODES;

/** The track's duration in seconds, as the spectrum knows it (same decoder and gapless trim as playback). @param {SpectrumMeta} meta */
export const durationOf = (meta) => meta.frames / meta.sample_rate;

/**
 * The index of the coarsest level with at least `2 * columns` entries in the window of `spanSec` seconds
 * (two entries per column avoids the periodic taller-spike pattern); level 0 if none has. `columns` are
 * device pixels; the whole track is the window of `durationOf(meta)`.
 * @param {SpectrumMeta} meta
 * @param {number} columns
 * @param {number} spanSec
 */
export function pickLevel(meta, columns, spanSec) {
  for (let i = meta.levels.length - 1; i >= 0; i--) {
    if (meta.levels[i].per_second * spanSec >= 2 * columns) return i;
  }
  return 0;
}

/**
 * The tile indexes of level `level` (an index) that the window [startSec, endSec) reads, in order: none
 * for a window outside the track. Covers every entry `columnsOf` reads for that window.
 * @param {SpectrumMeta} meta
 * @param {number} level
 * @param {number} startSec
 * @param {number} endSec
 * @returns {number[]}
 */
export function tilesCovering(meta, level, startSec, endSec) {
  const { entries, per_second: ps } = meta.levels[level];
  const lo = Math.max(0, Math.floor(startSec * ps));
  const hi = Math.min(entries, Math.ceil(endSec * ps));
  if (hi <= lo) return [];
  const first = Math.floor(lo / meta.tile_entries);
  const last = Math.floor((hi - 1) / meta.tile_entries);
  return Array.from({ length: last - first + 1 }, (_, i) => first + i);
}

/**
 * Fold the tiles of level `level` (an index; `tiles[i]` is tile number i, so a window needs only the tiles
 * it reads and may leave the others holes) into `columns` columns spanning the window [startSec, endSec):
 * the peak is the max peak, a band's energy the mean of its linear energies over the entries of the column.
 * A missing or short tile draws zeros, and so does a column outside the track (a window may reach past
 * either end). The whole track is the window [0, durationOf(meta)].
 * @param {Uint8Array[]} tiles
 * @param {SpectrumMeta} meta
 * @param {number} level
 * @param {number} columns
 * @param {number} startSec
 * @param {number} endSec
 * @returns {Columns}
 */
export function columnsOf(tiles, meta, level, columns, startSec, endSec) {
  const bandCount = meta.bands;
  const stride = meta.entry_bytes;
  const perTile = meta.tile_entries;
  const { entries, per_second: ps } = meta.levels[level];
  const peak = new Float64Array(columns);
  const bands = new Float64Array(columns * bandCount);
  const perColumn = ((endSec - startSec) * ps) / columns; // entries a column spans
  const first = startSec * ps; // the entry the window starts at (negative before the track)
  const trackSec = durationOf(meta);
  for (let c = 0; c < columns; c++) {
    const at = first + c * perColumn;
    if (at + perColumn <= 0 || at / ps >= trackSec) continue; // before the start or past the end: nothing there
    let lo = Math.ceil(at);
    let hi = Math.min(entries, Math.ceil(first + (c + 1) * perColumn));
    if (hi <= lo) {
      lo = Math.max(0, Math.min(entries - 1, Math.floor(at)));
      hi = lo + 1;
    }
    lo = Math.max(0, lo);
    let count = 0;
    for (let i = lo; i < hi; i++) {
      const t = Math.floor(i / perTile);
      const tile = tiles[t];
      const at = (i - t * perTile) * stride;
      if (!tile || at + stride > tile.length) continue;
      peak[c] = Math.max(peak[c], tile[at] / 255);
      for (let b = 0; b < bandCount; b++) bands[c * bandCount + b] += CODES[tile[at + 1 + b]];
      count++;
    }
    if (count > 1) for (let b = 0; b < bandCount; b++) bands[c * bandCount + b] /= count;
  }
  return { columns, bandCount, peak, bands };
}

/**
 * Display energies E_d = sum_b w[d][b] * E_b of one column's band energies.
 * @param {number[][]} weights one row per display band
 * @param {ArrayLike<number>} column band energies of one column
 * @returns {number[]}
 */
export function displayEnergy(weights, column) {
  return weights.map((row) => row.reduce((s, w, b) => s + w * (column[b] ?? 0), 0));
}

/**
 * One band's height as a fraction of H (ADR-054 section 5): min(1, gain * E^exponent), and 0 below the silence
 * floor (so a negative or NaN energy, which fail `>=`, draws nothing). The constants are the node's (the
 * profile's band curve); a fixed power law of the band's energy; the zoom is never normalised per track (the overview is, see medianScale).
 * @param {{ gain: number, exponent: number }} curve
 * @param {number} energy E_d
 * @param {number} floor the silence floor (linear energy, above zero)
 */
export const bandHeight = ({ gain, exponent }, energy, floor) => (energy >= floor ? Math.min(1, gain * Math.pow(energy, exponent)) : 0);

/**
 * Per display band its height as a fraction of H, by the band's own curve.
 * @param {number[]} energies E_d per display band
 * @param {{ gain: number, exponent: number }[]} curves the profile's bands
 * @param {number} floor the silence floor (linear energy)
 * @returns {number[]}
 */
export const layeredHeights = (energies, curves, floor) => energies.map((e, d) => bandHeight(curves[d], e, floor));

/**
 * The overview's stacked column (ADR-054 section 5): the bands' heights stacked low to high from the baseline,
 * each as a fraction of the strip: its height from the column's MEAN energy times its own overview gain (the
 * node's, rekordbox's per-band preview gain), nothing else. A column whose stack would pass the strip is shrunk
 * to fit, keeping the proportions. `scale` is the track's (medianScale), applied before the shrink.
 * @param {number[]} heights per display band, from layeredHeights
 * @param {{ overview_gain: number }[]} bands the profile's bands
 * @param {number} [scale] the track's overview scale, 1 for none
 * @returns {number[]}
 */
export function stackedHeights(heights, bands, scale = 1) {
  const parts = heights.map((h, d) => h * bands[d].overview_gain * scale);
  const total = parts.reduce((s, x) => s + x, 0);
  return total > 1 ? parts.map((x) => x / total) : parts;
}

/** The sum of a column's unscaled stack: what medianScale looks at. @param {number[]} heights @param {{ overview_gain: number }[]} bands */
export const stackTotal = (heights, bands) => heights.reduce((s, h, d) => s + h * bands[d].overview_gain, 0);

/** Where the median column's stack lands, as a fraction of the overview strip (rekordbox's, measured 2026-12-20). */
export const OVERVIEW_MEDIAN = 0.45;

/**
 * The one factor that scales a whole track's overview (presentation scaling, not a domain rule): the median
 * of the columns' stack totals maps to OVERVIEW_MEDIAN of the strip, so a quiet track is drawn as tall as a
 * loud one. The shape is kept; the columns that then pass the strip are shrunk to fit by stackedHeights. A
 * silent or empty track (median 0 or not a number) has nothing to scale: 1. The zoom is never scaled.
 * @param {ArrayLike<number>} totals each column's stack total (stackTotal)
 * @returns {number}
 */
export function medianScale(totals) {
  const sorted = Array.from(totals, (t) => (t > 0 ? t : 0)).sort((a, b) => a - b);
  const mid = sorted.length >> 1;
  const median = sorted.length === 0 ? 0 : sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
  return median > 0 && Number.isFinite(median) ? OVERVIEW_MEDIAN / median : 1;
}

/** The overview has this many columns at most, whatever the width (rekordbox's preview resolution); the canvas stretches them. */
export const OVERVIEW_COLUMNS = 1200;

/** How many columns the overview of a level with `entries` entries has: OVERVIEW_COLUMNS, or one per entry when there are fewer (at least 1). @param {number} entries */
export const overviewColumnCount = (entries) => Math.max(1, Math.min(OVERVIEW_COLUMNS, entries));

/**
 * The layers of one zoom column, back to front, from the bands' heights as fractions of the half strip. Every
 * height is capped by `headroom` (rekordbox's full scale is a fraction of the strip, so it clips and leaves room).
 * Without any core every band is one layer, in band order. With cores (calibration round 3) the first band (the
 * low) and the cored bands compete for the outer layer: the taller is drawn in full, the other gets height 0 (the
 * layers are the same for every column), so the low shows only as the outer envelope, never as a sliver. Then each
 * core (that fraction of its band's height, in the core's colour), then the remaining bands in order.
 * @param {number[]} heights per display band, from layeredHeights
 * @param {{ core?: { fraction: number, colour: string } | null }[]} bands the profile's bands
 * @param {number} headroom the profile's zoom_headroom
 * @returns {{ band: number, core: boolean, h: number }[]}
 */
export function zoomLayers(heights, bands, headroom) {
  const h = (/** @type {number} */ d) => heights[d] * headroom;
  const cored = bands.some((b) => b.core);
  if (!cored || bands[0].core) {
    const rims = bands.flatMap((b, d) => (b.core ? [{ band: d, core: false, h: h(d) }] : []));
    const rest = bands.map((b, d) => ({ band: d, core: !!b.core, h: h(d) * (b.core ? b.core.fraction : 1) }));
    return [...rims, ...rest];
  }
  // The outer colour is the taller of the first band (the low) and the bands with a core: the layer structure
  // stays the same for every column (the draw goes layer by layer), the loser has height 0.
  const tallest = Math.max(...bands.flatMap((b, d) => (b.core ? [h(d)] : [])));
  const lowOuter = h(0) > tallest;
  const outer = [
    { band: 0, core: false, h: lowOuter ? h(0) : 0 },
    ...bands.flatMap((b, d) => (b.core ? [{ band: d, core: false, h: lowOuter ? 0 : h(d) }] : [])),
  ];
  const rest = bands.flatMap((b, d) => (d === 0 ? [] : [{ band: d, core: !!b.core, h: h(d) * (b.core ? b.core.fraction : 1) }]));
  return [...outer, ...rest];
}

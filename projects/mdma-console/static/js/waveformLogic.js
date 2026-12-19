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
 * @typedef {{ centre_hz: number, low_hz: number, high_hz: number }} ProfileBand
 * @typedef {{ name: string, colour: string, range: string }} DisplayBand
 * One display profile of GET /api/waveform/profiles. `weights` has a row of `bands` entries per display band.
 * @typedef {{ id: string, name: string, builtin: boolean, style: "blended" | "layered",
 *   normalise: "partition" | "independent", bands: DisplayBand[], weights: number[][] }} WaveformProfile
 * @typedef {{ active: string, bands: ProfileBand[], profiles: WaveformProfile[] }} WaveformProfiles
 * Per column: `peak` in [0, 1] and `bands` (column-major, `bands.length === columns * bandCount`) as linear energy.
 * @typedef {{ columns: number, bandCount: number, peak: Float64Array, bands: Float64Array }} Columns
 * @typedef {[number, number, number] | null} Rgb a parsed colour; null when malformed
 */

/** The colour of a column with no energy (callers may pass one that shows on their background). */
export const NEUTRAL = "#202020";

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

/** @param {string} hex @returns {Rgb} */
const parseHex = (hex) =>
  /^#[0-9a-fA-F]{6}$/.test(hex)
    ? [parseInt(hex.slice(1, 3), 16), parseInt(hex.slice(3, 5), 16), parseInt(hex.slice(5, 7), 16)]
    : null;

/** Parse a profile's display colours once (null entries are malformed). @param {{ bands: DisplayBand[] }} profile @returns {Rgb[]} */
export const parseColours = (profile) => profile.bands.map((b) => parseHex(b.colour));

/**
 * The blended colour: the display bands' colours mixed in proportion to sqrt(E_d). All zero, or a malformed
 * colour among the bands in use, gives `neutral`.
 * @param {Rgb[]} colours from parseColours
 * @param {number[]} energies E_d per display band
 * @param {string} [neutral]
 * @returns {string}
 */
export function blend(colours, energies, neutral = NEUTRAL) {
  const w = energies.map((e) => Math.sqrt(Math.max(0, e)));
  const total = w.reduce((s, x) => s + x, 0);
  if (!(total > 0)) return neutral;
  const mix = [0, 0, 0];
  for (let d = 0; d < w.length; d++) {
    if (!(w[d] > 0)) continue;
    const rgb = colours[d];
    if (!rgb) return neutral;
    for (let ch = 0; ch < 3; ch++) mix[ch] += w[d] * rgb[ch];
  }
  return "#" + mix.map((v) => Math.round(v / total).toString(16).padStart(2, "0")).join("");
}

/**
 * The layered style (ADR-054 section 5): per display band the bar height as a fraction of H,
 * min(peak, sqrt(2) * sqrt(E_d)).
 * @param {number} peak the column's peak in [0, 1]
 * @param {number[]} energies E_d per display band
 * @returns {number[]}
 */
export const layeredHeights = (peak, energies) =>
  energies.map((e) => Math.min(peak, Math.SQRT2 * Math.sqrt(Math.max(0, e))));

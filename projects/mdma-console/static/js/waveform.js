// Fetching, decoding and caching the overview waveform (ADR-054 section 4.6). No page at import time.
// Per spectrum_url the meta and the tiles of a level are fetched once and the columns rendered once per
// (spectrum_url, width, height, profile) into an offscreen surface; a redraw only copies that surface.
// Only the newest surface of a spectrum is kept (resizing does not pile canvases up), and only the newest few spectra.
// forgetSpectra() empties it all (the previewed track changed: a spectrum may have been computed since, so ask again).
import { api, cachedPromise, enc } from "./core.js";
import { columnsOf, durationOf, pickLevel, tilesFor } from "./waveformLogic.js";
import { renderColumns } from "./waveformDraw.js";

const metas = new Map(); // url -> Promise<SpectrumMeta | null>
const levels = new Map(); // url|level -> Promise<Uint8Array[]>
const surfaces = new Map(); // url|width|height|profile id -> Promise<{ surface, meta }>
const pageCache = new Map(); // "profiles" -> Promise<WaveformProfiles>, once per page

const statusError = (what, status) => Object.assign(new Error(what + " answered " + status), { status });

// The cache is bounded by construction: only the spectra asked for last are kept, whoever asks (the
// previewed track, the editor's, ...), plus the ones a strip on screen retains (retainSpectrum).
const KEEP_SPECTRA = 3;
const recent = []; // spectrum urls, the one asked for longest ago first
const retained = new Map(); // url -> how many strips on screen draw it

/** Whether a spectrum is still wanted: among the newest, or on screen. */
const wanted = (url) => recent.includes(url) || retained.has(url);

/** Drop `url` from every cache. */
function drop(url) {
  metas.delete(url);
  for (const cache of [levels, surfaces]) for (const key of cache.keys()) if (key.startsWith(url + "|")) cache.delete(key);
}

/** Drop the spectra beyond the newest KEEP_SPECTRA, oldest first, except the ones on screen. */
function trim() {
  for (const url of recent.filter((u) => !retained.has(u)).slice(0, Math.max(0, recent.length - KEEP_SPECTRA))) {
    recent.splice(recent.indexOf(url), 1);
    drop(url);
  }
}

/** `cachedPromise` that lets go of the entry once it is done if nobody wants the spectrum any more (it was evicted while in flight). */
function kept(cache, url, key, make) {
  const p = cachedPromise(cache, key, make);
  p.then(() => wanted(url) || cache.delete(key), () => {}); // a failure is cachedPromise's to forget, and the caller's to see
  return p;
}

/** A strip on screen draws spectrum `url`: it is not dropped, however many others are asked for, until released. */
export function retainSpectrum(url) {
  retained.set(url, (retained.get(url) || 0) + 1);
}

/** The strip is gone: the spectrum is dropped now if it is beyond the newest ones. */
export function releaseSpectrum(url) {
  const n = (retained.get(url) || 0) - 1;
  if (n > 0) retained.set(url, n);
  else retained.delete(url);
  trim();
}

/** The spectrum's meta, or null when the node has none (404; remembered until forgetSpectra). Other failures throw with `.status`. */
export const loadSpectrum = (url) => {
  const at = recent.indexOf(url);
  if (at >= 0) recent.splice(at, 1);
  recent.push(url);
  trim();
  return kept(metas, url, url, async () => {
    const res = await fetch(url + "/meta");
    if (res.status === 404) return null;
    if (!res.ok) throw statusError("the spectrum", res.status);
    return res.json();
  });
};

/** Every tile of level index `level`, in order. A failed tile fails the level and is not kept. */
const loadTiles = (url, meta, level) =>
  kept(levels, url, url + "|" + level, () =>
    Promise.all(
      tilesFor(meta, level).map(async (tile) => {
        const res = await fetch(url + "/" + level + "/" + tile);
        if (!res.ok) throw statusError("a spectrum tile", res.status);
        return new Uint8Array(await res.arrayBuffer());
      }),
    ),
  );

/**
 * The offscreen surface of the track's waveform for this size and profile: fetched, decoded and rendered the
 * first time, the same surface after. Resolves to null when the track has no spectrum; rejects (with `.status`)
 * when the node fails, and the next call asks again.
 * @param {string} url the track's spectrum_url
 * @param {import("./waveformLogic.js").WaveformProfile} profile
 * @param {number} width device pixels
 * @param {number} height device pixels
 * @param {(w: number, h: number) => any} makeSurface a canvas of that size
 * @returns {Promise<{ surface: any, meta: import("../../types/api.d.ts").SpectrumMeta } | null>}
 */
export async function prepareSurface(url, profile, width, height, makeSurface) {
  const meta = await loadSpectrum(url);
  if (!meta) return null;
  const key = [url, width, height, profile.id].join("|");
  return kept(surfaces, url, key, async () => {
    for (const other of surfaces.keys()) if (other !== key && other.startsWith(url + "|")) surfaces.delete(other);
    const level = pickLevel(meta, width);
    const tiles = await loadTiles(url, meta, level);
    const surface = makeSurface(width, height);
    renderColumns(surface.getContext("2d"), columnsOf(tiles, meta, level, width, durationOf(meta)), profile, { width, height });
    return { surface, meta };
  });
}

/** How many surfaces are kept (for the tests). */
export const surfaceCount = () => surfaces.size;

/** Ask the node again about one spectrum (after Compute waveform). */
export function forgetSpectrum(url) {
  metas.delete(url);
}

/** Forget every spectrum (the profiles stay: they are fetched once per page). */
export function forgetSpectra() {
  metas.clear();
  levels.clear();
  surfaces.clear();
  recent.length = 0;
}

/** The node's display profiles, fetched once per page. @returns {Promise<import("./waveformLogic.js").WaveformProfiles>} */
export const profilesOnce = () => cachedPromise(pageCache, "profiles", () => api("/api/waveform/profiles"));

/** POST /api/tracks/:hash/waveform: queue the computation. Resolves to ApiWaveformRequest. */
export const requestWaveform = (hash) => api("/api/tracks/" + enc(hash) + "/waveform", { method: "POST" });

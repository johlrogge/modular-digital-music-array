// Fetching, decoding and caching the waveform (ADR-054 section 4.6, ADR-067 section 2). No page at import time.
// Per spectrum_url the meta is fetched once, each tile of a level once (a view reads only the tiles of its
// window), and the columns are rendered once per (spectrum_url, width, height, profile) into an offscreen
// surface; a redraw only copies that surface. The overview is one surface of the whole track and only the
// newest one of a spectrum is kept (resizing does not pile canvases up). The scrolling view is fixed time pages
// (one page of a zoom is as wide as the view), a small LRU of them, blitted every frame.
// Only the newest few spectra are kept, with all their tiles and surfaces.
// forgetSpectra() empties it all (the previewed track changed: a spectrum may have been computed since, so ask again).
import { api, cachedPromise, enc } from "./core.js";
import { columnsOf, durationOf, pickLevel, tilesCovering } from "./waveformLogic.js";
import { renderColumns } from "./waveformDraw.js";

const metas = new Map(); // url -> Promise<SpectrumMeta | null>
const tiles = new Map(); // url|level|tile -> Promise<Uint8Array>
const surfaces = new Map(); // url|width|height|profile id -> Promise<{ surface, meta }>
const pages = new Map(); // url|width|height|profile id|start|end -> Promise<{ surface, meta }>, the least recently used first
const pageCache = new Map(); // "profiles" -> Promise<WaveformProfiles>, once per page

const statusError = (what, status) => Object.assign(new Error(what + " answered " + status), { status });

// The cache is bounded by construction: only the spectra asked for last are kept, whoever asks (the
// previewed track, the editor's, ...), plus the ones a strip on screen retains (retainSpectrum).
const KEEP_SPECTRA = 3;
/** Pages of the scrolling view kept: the view shows two at a time, the rest are the ones just scrolled past. */
export const KEEP_PAGES = 6;
const recent = []; // spectrum urls, the one asked for longest ago first
const retained = new Map(); // url -> how many strips on screen draw it

/** Whether a spectrum is still wanted: among the newest, or on screen. */
const wanted = (url) => recent.includes(url) || retained.has(url);

/** Drop `url` from every cache. */
function drop(url) {
  metas.delete(url);
  for (const cache of [tiles, surfaces, pages]) for (const key of cache.keys()) if (key.startsWith(url + "|")) cache.delete(key);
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

/** The tiles `wanted` (indexes) of level index `level`, as an array with each at its own index (the others are holes). A failed tile fails the call and is not kept. */
const loadTiles = async (url, level, wanted) => {
  const got = await Promise.all(
    wanted.map((tile) =>
      kept(tiles, url, [url, level, tile].join("|"), async () => {
        const res = await fetch(url + "/" + level + "/" + tile);
        if (!res.ok) throw statusError("a spectrum tile", res.status);
        return new Uint8Array(await res.arrayBuffer());
      }),
    ),
  );
  const byIndex = [];
  wanted.forEach((tile, i) => (byIndex[tile] = got[i]));
  return byIndex;
};

/** Render the window [startSec, endSec) of the spectrum into a new surface of width x height device pixels. */
async function renderWindow(url, meta, profile, [width, height], makeSurface, startSec, endSec) {
  const level = pickLevel(meta, width, endSec - startSec);
  const byIndex = await loadTiles(url, level, tilesCovering(meta, level, startSec, endSec));
  const surface = makeSurface(width, height);
  renderColumns(surface.getContext("2d"), columnsOf(byIndex, meta, level, width, startSec, endSec), profile, { width, height });
  return { surface, meta };
}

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
    return renderWindow(url, meta, profile, [width, height], makeSurface, 0, durationOf(meta));
  });
}

/**
 * One page of the scrolling view: the window [startSec, endSec) of the track rendered at width x height device
 * pixels, so a page of `zoom` seconds is as wide as the view. The same surface while it is among the last
 * KEEP_PAGES asked for; tiles are fetched once whatever the pages. Same results and failures as prepareSurface.
 * @param {string} url the track's spectrum_url
 * @param {import("./waveformLogic.js").WaveformProfile} profile
 * @param {number} width device pixels
 * @param {number} height device pixels
 * @param {(w: number, h: number) => any} makeSurface a canvas of that size
 * @param {number} startSec
 * @param {number} endSec
 * @returns {Promise<{ surface: any, meta: import("../../types/api.d.ts").SpectrumMeta } | null>}
 */
export async function preparePage(url, profile, width, height, makeSurface, startSec, endSec) {
  const meta = await loadSpectrum(url);
  if (!meta) return null;
  const key = [url, width, height, profile.id, startSec, endSec].join("|");
  const page = kept(pages, url, key, () => renderWindow(url, meta, profile, [width, height], makeSurface, startSec, endSec));
  pages.delete(key); // asked for now: the newest
  pages.set(key, page);
  while (pages.size > KEEP_PAGES) pages.delete(/** @type {string} */ (pages.keys().next().value));
  return page;
}

/** How many surfaces are kept (for the tests). */
export const surfaceCount = () => surfaces.size;

/** How many pages are kept (for the tests). */
export const pageCount = () => pages.size;

/** Ask the node again about one spectrum (after Compute waveform). */
export function forgetSpectrum(url) {
  metas.delete(url);
}

/** Forget every spectrum (the profiles stay: they are fetched once per page). */
export function forgetSpectra() {
  metas.clear();
  tiles.clear();
  surfaces.clear();
  pages.clear();
  recent.length = 0;
}

/** The node's display profiles, fetched once per page. @returns {Promise<import("./waveformLogic.js").WaveformProfiles>} */
export const profilesOnce = () => cachedPromise(pageCache, "profiles", () => api("/api/waveform/profiles"));

/** POST /api/tracks/:hash/waveform: queue the computation. Resolves to ApiWaveformRequest. */
export const requestWaveform = (hash) => api("/api/tracks/" + enc(hash) + "/waveform", { method: "POST" });

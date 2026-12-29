// What every waveform on screen shares: the off-screen surface it is rendered on, the settling of a resize, the hold of
// its spectrum, and the phrase starts of a timeline. The strip (overviewStrip.ts, #262 S5.9) and the editor's zoomed
// view (zoomedView.ts, S2a) are utsikt roots; the profile select, the colour legend and the waveform's note around
// them are waveformParts.ts's views (S2b, S2c).
import { releaseSpectrum, retainSpectrum } from "./waveform.js";

export const makeSurface = (w, h) => Object.assign(document.createElement("canvas"), { width: w, height: h });

/** A resize settles for this long before the waveform is rendered at the new size (a drag fires many). */
export const RESIZE_MS = 120;

/**
 * What every waveform on screen holds, the overview strip (overviewStrip.ts) and the editor's zoomed view (zoomedView.ts) alike: its
 * spectrum `url` (when it has one) is retained, so other tracks' spectra do not evict it. Returns release(), which can
 * be called more than once.
 * @param {string | null} url
 */
export function holdSpectrum(url) {
  let held = !!url;
  if (url) retainSpectrum(url);
  return () => {
    if (held) releaseSpectrum(/** @type {string} */ (url));
    held = false;
  };
}

/** The phrase starts (ms) of a timeline body: none without a grid. */
export const phrasesOf = (data) => (data.grid ? data.grid.phrases_ms : []);

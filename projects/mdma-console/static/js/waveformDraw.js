// @ts-check
// Drawing the overview waveform (ADR-054 section 5, ADR-067 section 10) and the small rules around it.
// Nothing here touches the page: the functions take a 2D context (a fake one in the tests), a storage
// getter or plain values. The strip is always dark, like a CDJ screen, in both themes.
import { blend, displayEnergy, layeredHeights, parseColours, durationOf } from "./waveformLogic.js";

/**
 * @typedef {import("./waveformLogic.js").WaveformProfile} WaveformProfile
 * @typedef {import("./waveformLogic.js").WaveformProfiles} WaveformProfiles
 * @typedef {import("./waveformLogic.js").Columns} Columns
 * @typedef {import("../../types/api.d.ts").SpectrumMeta} SpectrumMeta
 */

/** The strip's background. The same colour as `.tl-bar.wf` in app.css: change both together. */
export const BG = "#15171b";
/** A column with a peak but no energy in any band in use: grey, visible on BG. */
export const NEUTRAL_ON_DARK = "#8a8f98";
/** Laid over the played part of the strip. */
export const DIM = "rgba(0,0,0,0.6)";

/** Device pixels for a css length (a width or a height), at least 1: the canvas is sized in these. @param {number} css @param {number} dpr */
export const devicePx = (css, dpr) => Math.max(1, Math.round(css * (dpr || 1)));

/** Where `ms` is on a strip of `span` ms, 0..1; 0 when the span is unknown (0). The one rule for phrase lines, pins, playhead and click. @param {number} ms @param {number} span */
export const fracOf = (ms, span) => (span > 0 ? Math.min(1, Math.max(0, ms / span)) : 0);

/** Bar of `h` of `height`, centred vertically; null when there is nothing to draw. @param {number} h @param {number} height @returns {[number, number] | null} */
const centred = (h, height) => {
  const n = Math.min(height, Math.round(h));
  return n > 0 ? [Math.floor((height - n) / 2), n] : null;
};

/**
 * Draw the columns of one track into `ctx` (width x height device pixels): the background, then per
 * column a centred bar. `blended`: one colour per column, height = peak. `layered`: one layer per display
 * band, low to high (back to front), each in its band colour with the heights of layeredHeights.
 * @param {any} ctx a 2D context
 * @param {Columns} cols
 * @param {WaveformProfile} profile
 * @param {{ width: number, height: number }} size
 */
export function renderColumns(ctx, cols, profile, { width, height }) {
  ctx.fillStyle = BG;
  ctx.fillRect(0, 0, width, height);
  const colours = parseColours(profile);
  const n = Math.min(cols.columns, width);
  /** @type {number[][]} */
  const energies = [];
  for (let c = 0; c < n; c++) energies.push(displayEnergy(profile.weights, cols.bands.subarray(c * cols.bandCount, (c + 1) * cols.bandCount)));
  if (profile.style === "layered") {
    const heights = energies.map((e, c) => layeredHeights(cols.peak[c], e));
    for (let d = 0; d < profile.bands.length; d++) {
      ctx.fillStyle = colours[d] ? profile.bands[d].colour : NEUTRAL_ON_DARK;
      for (let c = 0; c < n; c++) {
        const bar = centred((heights[c][d] ?? 0) * height, height);
        if (bar) ctx.fillRect(c, bar[0], 1, bar[1]);
      }
    }
    return;
  }
  for (let c = 0; c < n; c++) {
    const bar = centred(cols.peak[c] * height, height);
    if (!bar) continue;
    ctx.fillStyle = blend(colours, energies[c], NEUTRAL_ON_DARK);
    ctx.fillRect(c, bar[0], 1, bar[1]);
  }
}

/**
 * One frame: the rendered `surface` (an offscreen canvas) with the played part dimmed. This is all a redraw does.
 * @param {any} ctx a 2D context of the visible canvas
 * @param {any} surface drawImage's source
 * @param {number} width
 * @param {number} height
 * @param {number} frac played, 0..1
 */
export function paintFrame(ctx, surface, width, height, frac) {
  ctx.clearRect(0, 0, width, height);
  ctx.drawImage(surface, 0, 0);
  const played = Math.round(fracOf(frac, 1) * width);
  if (played > 0) {
    ctx.fillStyle = DIM;
    ctx.fillRect(0, 0, played, height);
  }
}

/** The one duration (ms) of waveform, phrase lines and seek: the spectrum's when there is one, else the player's. @param {SpectrumMeta | null} meta @param {number} totalMs */
export const spanMs = (meta, totalMs) => (meta ? durationOf(meta) * 1000 : totalMs);

/* ------------------------------------------------------------ the profile picker's choice */

export const PROFILE_KEY = "mdma-waveform-profile";

/**
 * The profile to draw with: the one remembered in this browser if the node still has it, else the node's active
 * one (else the first). `storage` is a getter so a browser that throws on access still works.
 * @param {WaveformProfiles} profiles
 * @param {() => Pick<Storage, "getItem">} [storage]
 * @returns {WaveformProfile}
 */
export function chosenProfile(profiles, storage = () => localStorage) {
  /** @type {string | null} */
  let id = null;
  try {
    id = storage().getItem(PROFILE_KEY);
  } catch (e) {
    /* no storage: the node's active profile */
  }
  const by = (/** @type {string | null} */ want) => profiles.profiles.find((p) => p.id === want);
  return by(id) || by(profiles.active) || profiles.profiles[0];
}

/** Remember the choice in this browser (until profiles are per node, ADR-054 W5); lost silently without storage. @param {string} id @param {() => Pick<Storage, "setItem">} [storage] */
export function rememberProfile(id, storage = () => localStorage) {
  try {
    storage().setItem(PROFILE_KEY, id);
  } catch (e) {
    /* the choice lasts until the page reloads */
  }
}

/* ------------------------------------------------------------ no spectrum yet: the Compute action */

/** Delays (ms) of the re-checks after "queued": a few, growing, about a minute and a quarter in all; then it stops. */
export const RECHECK_MS = [5000, 10000, 20000, 40000];

/** The delay (ms) before re-check number `attempt` (from 0), or "unavailable" when they are used up. @param {number} attempt @returns {number | "unavailable"} */
export const nextRecheck = (attempt) => (attempt < RECHECK_MS.length ? RECHECK_MS[attempt] : "unavailable");

/**
 * What the row under a plain bar says and offers, from the state of the compute request: undefined (none yet),
 * "queued", "unavailable" (re-checks used up), "complete" (nothing more will be computed), "hidden" (the node
 * is too old for the route).
 * @param {string | undefined} state
 * @returns {{ note: string, action: boolean }}
 */
export function computeNote(state) {
  switch (state) {
    case "queued":
      return { note: "Queued", action: false };
    case "unavailable":
      return { note: "Not available yet", action: false };
    case "complete":
      return { note: "", action: false };
    case "hidden":
      return { note: "No waveform yet", action: false };
    default:
      return { note: "No waveform yet", action: true };
  }
}

/**
 * The state the answer to POST /api/tracks/:hash/waveform leads to; null for a real failure (shown as an error).
 * @param {{ status: string } | null} body the 2xx body
 * @param {{ status: number } | null} [err] what the request threw
 * @returns {"queued" | "complete" | "hidden" | null}
 */
export function outcomeOf(body, err) {
  if (err) return err.status === 502 ? "hidden" : null;
  return body && (body.status === "queued" || body.status === "complete") ? body.status : null;
}

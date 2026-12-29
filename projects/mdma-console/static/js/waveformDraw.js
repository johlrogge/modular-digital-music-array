// @ts-check
// Drawing the overview waveform (ADR-054 section 5, ADR-067 section 10) and the small rules around it.
// Nothing here touches the page: the functions take a 2D context (a fake one in the tests), a storage
// getter or plain values. The strip is always dark, like a CDJ screen, in both themes.
import { browserStorage, pref } from "./storage.js";
import { displayEnergy, layeredHeights, stackedHeights, stackTotal, medianScale, zoomLayers, durationOf } from "./waveformLogic.js";

/**
 * @typedef {import("./storage.js").Store} Store
 * @typedef {import("./waveformLogic.js").WaveformProfile} WaveformProfile
 * @typedef {import("./waveformLogic.js").WaveformProfiles} WaveformProfiles
 * @typedef {import("./waveformLogic.js").Columns} Columns
 * @typedef {import("../../types/api.d.ts").SpectrumMeta} SpectrumMeta
 */

/** The strip's background. The same colour as `--wf-bg` in app.css (the strips' background): change both together. */
export const BG = "#15171b";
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
 * The layers of one column, back to front, each `{ colour, rect: [y, h] | null }` (device px; null: draws nothing).
 * `zoom` (the scrolling view): bars centred on the middle, mirrored, capped by the profile's headroom; a band with
 * a core is a rim at the back and its core in front (zoomLayers). `overview`: one-sided and stacked from the
 * bottom, low at the bottom, each band on top of the one below (stackedHeights).
 * @param {number[]} heights per band, from layeredHeights
 * @param {WaveformProfile} profile
 * @param {"zoom" | "overview"} mode
 * @param {number} height
 * @param {number} scale the track's overview scale (overview only)
 * @returns {{ colour: string, rect: [number, number] | null }[]}
 */
function columnLayers(heights, profile, mode, height, scale) {
  const { bands } = profile;
  if (mode === "zoom") {
    return zoomLayers(heights, bands, profile.zoom_headroom).map(({ band, core, h }) => ({
      colour: core ? /** @type {{ colour: string }} */ (bands[band].core).colour : bands[band].colour,
      rect: centred(h * height, height),
    }));
  }
  let below = 0;
  return stackedHeights(heights, bands, scale).map((part, d) => {
    const [bottom, top] = [Math.round(below * height), Math.round((below + part) * height)];
    below += part;
    return { colour: bands[d].colour, rect: top > bottom ? [height - top, top - bottom] : null };
  });
}

/**
 * Draw the columns of one track into `ctx` (width x height device pixels): the background, then the layers
 * back to front. Each band's height comes from its curve (layeredHeights); `mode` says how the heights become
 * layers (columnLayers). The zoom draws a column per device pixel; the overview's columns (at most
 * OVERVIEW_COLUMNS) are stretched over the width as bars, each at least a pixel wide.
 * @param {any} ctx a 2D context
 * @param {Columns} cols
 * @param {WaveformProfile} profile
 * @param {{ width: number, height: number }} size
 * @param {"zoom" | "overview"} mode
 */
export function renderColumns(ctx, cols, profile, { width, height }, mode) {
  ctx.fillStyle = BG;
  ctx.fillRect(0, 0, width, height);
  const n = mode === "zoom" ? Math.min(cols.columns, width) : cols.columns;
  const heights = [];
  for (let c = 0; c < n; c++) {
    const energy = displayEnergy(profile.weights, cols.bands.subarray(c * cols.bandCount, (c + 1) * cols.bandCount));
    heights.push(layeredHeights(energy, profile.bands, profile.silence_floor));
  }
  // Only the overview is normalised per track: its columns are the whole track. The zoom keeps its fixed scale.
  const scale = mode === "overview" ? medianScale(heights.map((h) => stackTotal(h, profile.bands))) : 1;
  const layers = heights.map((h) => columnLayers(h, profile, mode, height, scale));
  const left = (/** @type {number} */ c) => (mode === "zoom" ? c : Math.floor((c * width) / n));
  for (let l = 0; l < (layers[0] ?? []).length; l++) {
    ctx.fillStyle = layers[0][l].colour;
    for (let c = 0; c < n; c++) {
      const rect = layers[c][l].rect;
      if (!rect) continue;
      const x = left(c);
      ctx.fillRect(x, rect[0], mode === "zoom" ? 1 : Math.max(1, left(c + 1) - x), rect[1]);
    }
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

/** Per kind of line: its colour and its width in css px. Phrase lines are the strongest, then bars, then beats. */
export const LINE_STYLE = {
  phrase: { colour: "rgba(255,255,255,0.95)", width: 3 },
  bar: { colour: "rgba(255,255,255,0.6)", width: 2 },
  beat: { colour: "rgba(255,255,255,0.25)", width: 1 },
};
/** Per kind of cue: the marker's colour; a hot cue's marker sits at the top with its letter, the others at the bottom. */
export const CUE_COLOUR = { hot: "#ffb020", memory: "#ff4d4d", loop: "#3ddc97" };
/** The band of a loop, from its start to its end: CUE_COLOUR.loop at a quarter opacity (#rrggbbaa). The overview's band (.tl-loop) is painted with it too. */
export const LOOP_FILL = CUE_COLOUR.loop + "40";

/** The letter of a hot cue pad (index 0 is A, up to H); null for anything else. @param {number | null | undefined} index */
export const hotCueLetter = (index) => (typeof index === "number" && Number.isInteger(index) && index >= 0 && index < 8 ? String.fromCharCode(65 + index) : null);

/** Whether a cue is a hot loop: a loop with a pad (one without is a memory loop). It holds its pad like a hot cue. @param {{ kind: string, index: number | null | undefined }} cue */
export const isHotLoop = (cue) => cue.kind === "loop" && hotCueLetter(cue.index) !== null;

/** Whether a cue is a memory cue or a memory loop (a loop without a pad): what H and L visit and dm deletes. @param {{ kind: string, index: number | null | undefined }} cue */
export const isMemoryCue = (cue) => cue.kind === "memory" || (cue.kind === "loop" && !isHotLoop(cue));

/** Whether a cue holds a pad's place: a hot cue (one without a pad too) or a hot loop. @param {{ kind: string, index: number | null | undefined }} cue */
export const isHotCue = (cue) => cue.kind === "hot" || isHotLoop(cue);

/**
 * Whether a cue is a loop with its end (`end_ms`; null and absent alike are none): what draws as a span from `at_ms` to `end_ms`.
 * @param {{ end_ms?: number | null }} cue
 * @returns {cue is { end_ms: number }}
 */
export const isLoop = (cue) => typeof cue.end_ms === "number";

/** What a cue's marker says: a hot cue its letter (a dot when it has no pad), a hot loop its letter, a memory loop "L", a memory cue nothing. Beside CUE_COLOUR: the overview and the scrolling view mark a cue the same way. @param {Pick<import("../../types/api.d.ts").ApiCue, "kind" | "index">} cue */
export const cueText = (cue) => (isHotCue(cue) ? hotCueLetter(cue.index) ?? "•" : cue.kind === "loop" ? "L" : "");

/** Whether a cue's marker sits at the top, where the pads are: a hot cue and a hot loop (a loop with a pad). The rest sit at the bottom. @param {Pick<import("../../types/api.d.ts").ApiCue, "kind" | "index">} cue */
export const cueOnTop = isHotCue;
/**
 * The left edge (device px) of a line `w` px wide whose true centre is at `x` (not rounded). Every line, whatever its
 * width, is snapped by its centre, so the centre never strays more than half a pixel from where it belongs and lines
 * of different widths on one scroll position agree. Snapping the x first and then hanging the width off it (x - w/2
 * with an odd/even w) puts a 1 px beat's centre half a pixel right of a 2 px bar's, and they jump at different scroll offsets.
 * @param {number} x @param {number} w
 */
export const lineLeft = (x, w) => Math.round(x - w / 2);
const MARKER_PX = 16; // css px: the side of a cue marker
/** The colour of a phrase's name on its tint (#305): light, as every mark on the always-dark strip. */
export const PHRASE_NAME = "rgba(255,255,255,0.9)";
const BEAT_ONE_PX = 4; // css px: the width of the beat 1 marker, wider than any grid line

/**
 * One frame of the scrolling view (ADR-067 section 2) from what editorLogic.js's sceneOf placed: the strip's
 * background, the waveform pages (`surface` at `x`), the beat, bar and phrase lines, the cue markers (hot cues
 * with their letter), beat 1 `beatOne` (its own wide line in its own colour, over the grid lines) when it is in
 * the window, the preview playhead `head` when there is one and the cursor, in the colour `cursor`, at `cursorX` (null: out of the window, not drawn).
 * The selection (`selection`, from `x` to `endX`) is a band in its own (translucent) colour over the waveform and under the lines, and so
 * is a loop (a cue with a `span`), in LOOP_FILL. A cue's marker is at the top when `top` (a hot cue or loop), else at the bottom.
 * Your phrases (`phrases`, #305) are tints in their type's colour from `x` to `endX`, under everything but the waveform, each
 * with its name at `labelX` (its start; null: out of the window, no name), under the hot cues' markers, in PHRASE_NAME.
 * `width` and `height` are device pixels, `dpr` the ratio the css sizes (line widths, markers) scale by; every `x` is in device pixels.
 * @param {any} ctx a 2D context
 * @param {{ width: number, height: number, dpr: number, cursor: string, cursorX: number | null, head?: { x: number, colour: string } | null, beatOne?: { x: number, colour: string } | null, selection?: { x: number, endX: number, colour: string } | null, phrases?: { x: number, endX: number, colour: string, name: string, labelX: number | null }[], pages: { surface: any, x: number }[], lines: { x: number, kind: keyof typeof LINE_STYLE }[], cues: { x: number, kind: keyof typeof CUE_COLOUR, text: string, top?: boolean, span?: { x: number, endX: number } }[] }} frame
 */
export function paintScroll(ctx, { width, height, dpr, cursor, cursorX, head = null, beatOne = null, selection = null, phrases = [], pages, lines, cues }) {
  const px = (/** @type {number} */ css) => Math.max(1, Math.round(css * dpr));
  /** A full-height line `cssWidth` wide centred on `x`. @param {number} x @param {string} colour @param {number} cssWidth */
  const stripe = (x, colour, cssWidth) => {
    const w = px(cssWidth);
    ctx.fillStyle = colour;
    ctx.fillRect(lineLeft(x, w), 0, w, height);
  };
  ctx.fillStyle = BG;
  ctx.fillRect(0, 0, width, height);
  for (const { surface, x } of pages) ctx.drawImage(surface, x, 0);
  /** A full-height band from `x` to `endX`, its edges on whole px. @param {number} x @param {number} endX @param {string} colour */
  const band = (x, endX, colour) => {
    ctx.fillStyle = colour;
    ctx.fillRect(Math.round(x), 0, Math.round(endX) - Math.round(x), height);
  };
  for (const { x, endX, colour } of phrases) band(x, endX, colour);
  for (const { span } of cues) if (span) band(span.x, span.endX, LOOP_FILL);
  if (selection) band(selection.x, selection.endX, selection.colour);
  for (const { x, kind } of lines) stripe(x, LINE_STYLE[kind].colour, LINE_STYLE[kind].width);
  if (beatOne) stripe(beatOne.x, beatOne.colour, BEAT_ONE_PX);
  const box = px(MARKER_PX);
  ctx.font = px(11) + "px sans-serif";
  for (const { name, labelX } of phrases) {
    if (labelX === null) continue;
    ctx.textAlign = "left";
    ctx.textBaseline = "top";
    ctx.fillStyle = PHRASE_NAME;
    ctx.fillText(name, Math.round(labelX) + px(4), box + px(2));
  }
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  for (const { x, kind, text, top: onTop } of cues) {
    const top = onTop ? 0 : height - box;
    ctx.fillStyle = CUE_COLOUR[kind];
    const left = lineLeft(x, px(1)); // the cue's own line is snapped like every line; its marker hangs from the line's left edge
    ctx.fillRect(left, 0, px(1), height);
    ctx.fillRect(left, top, box, box);
    if (text) {
      ctx.fillStyle = BG;
      ctx.fillText(text, left + box / 2, top + box / 2);
    }
  }
  if (head) stripe(head.x, head.colour, 2);
  if (cursorX !== null) stripe(cursorX, cursor, 2);
}

/** The one duration (ms) of waveform, phrase lines and seek: the spectrum's when there is one, else the player's. @param {SpectrumMeta | null} meta @param {number} totalMs */
export const spanMs = (meta, totalMs) => (meta ? durationOf(meta) * 1000 : totalMs);

/* ------------------------------------------------------------ the profile picker's choice */

export const PROFILE_KEY = "mdma-waveform-profile";

/**
 * The profile to draw with: the one remembered in this browser if the node still has it, else the node's active
 * one (else the first). Without storage it is the node's active one.
 * @param {WaveformProfiles} profiles
 * @param {Pick<Store, "get" | "set">} [store]
 * @returns {WaveformProfile}
 */
export function chosenProfile(profiles, store = browserStorage) {
  const id = pref(store, PROFILE_KEY, profiles.profiles.map((p) => p.id), profiles.active).read();
  return profiles.profiles.find((p) => p.id === id) || profiles.profiles[0];
}

/** Remember the choice in this browser (until profiles are per node, ADR-054 W5); lost silently without storage. @param {string} id @param {Pick<Store, "get" | "set">} [store] */
export const rememberProfile = (id, store = browserStorage) => pref(store, PROFILE_KEY, [id], id).write(id);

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

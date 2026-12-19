// The overview strip of a track (ADR-054 section 5, ADR-067 section 2): the waveform when the track has a
// spectrum, else a plain bar, with phrase lines, cue markers (coloured and lettered like the scrolling view's) and a head (the playhead of a preview, the
// cursor of the editor), and the visible window when one is given. Never beats or bars: those belong to
// a zoomed-in view. The node says where everything is; this only draws it. The preview timeline
// (timeline.js) and the editor (editor.js) both use it.
//
// The waveform is rendered off screen when the width or profile is new and copied to the canvas on every
// paint (waveform.js caches the tiles and surfaces), so a redraw per player event only copies a surface.
import { h } from "./core.js";
import { reason } from "./errors.js";
import { debounce, latest } from "./flow.js";
import { prepareSurface, releaseSpectrum, retainSpectrum } from "./waveform.js";
import { CUE_COLOUR, chosenProfile, computeNote, cueText, devicePx, fracOf, paintFrame, rememberProfile } from "./waveformDraw.js";

export const makeSurface = (w, h) => Object.assign(document.createElement("canvas"), { width: w, height: h });

/** A resize settles for this long before the waveform is rendered at the new size (a drag fires many). */
export const RESIZE_MS = 120;

/**
 * What every strip with a waveform holds while it is on screen: its spectrum `url` (when it has one) is retained, so
 * other tracks' spectra do not evict it, and its size is observed, `onResize` running once the size has settled for
 * RESIZE_MS. Returns release(), which lets go of both and can be called more than once.
 * @param {{ el: Element, url: string | null, onResize: () => void }} strip
 */
export function holdStrip({ el, url, onResize }) {
  let held = !!url;
  if (url) retainSpectrum(url);
  const settle = debounce(onResize, RESIZE_MS);
  const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(settle);
  if (ro) ro.observe(el);
  return () => {
    if (held) releaseSpectrum(/** @type {string} */ (url));
    held = false;
    settle.cancel();
    if (ro) ro.disconnect();
  };
}

/** The style that puts a marker at `ms` along a strip of `span` ms: the one rule for phrase lines, cues and pins. */
export const leftAt = (ms, span) => "left:" + fracOf(ms, span) * 100 + "%";

/** The phrase starts (ms) of a timeline body: none without a grid. */
export const phrasesOf = (data) => (data.grid ? data.grid.phrases_ms : []);

/**
 * The profile picker of a track with a waveform (null without one): a select of the node's profiles with `current`
 * chosen. A choice is remembered in this browser (ADR-054 W6) and handed to `onPick(profile)`. The preview timeline
 * and the editor both use it.
 * @param {{ meta?: any, profiles?: any }} spec @param {any} current @param {(profile: any) => void} onPick
 */
export function profilePicker(spec, current, onPick) {
  if (!spec.meta) return null;
  return h(
    "select",
    {
      class: "tl-profile",
      "data-profile": "1",
      "aria-label": "Waveform profile",
      onchange: (e) => {
        const profile = spec.profiles.profiles.find((p) => p.id === e.target.value); // the select lists exactly these
        rememberProfile(profile.id);
        onPick(profile);
      },
    },
    spec.profiles.profiles.map((p) => h("option", { value: p.id, selected: p.id === current.id, text: p.name })),
  );
}

/**
 * The colour legend of the profile shown: a swatch, the band's name and its range for each band. `show(profile)`
 * draws another profile's. Generated from the profile; no colours are listed here.
 * @param {any} profile
 */
export function colourLegend(profile) {
  const el = h("span", { class: "ed-colours", role: "group", "aria-label": "Waveform colours" });
  const show = (/** @type {any} */ p) => el.replaceChildren(...p.bands.map((b) => h("span", { class: "ed-col" }, [h("i", { class: "ed-col-swatch", style: "background:" + b.colour }), b.name + " " + b.range])));
  show(profile);
  return { el, show };
}

/**
 * The row under a strip that says what is the matter with the waveform: an error, or for a track without a
 * spectrum what the compute `state` allows (computeNote) with a "Compute waveform" button when `onCompute` is
 * given. For a track with a waveform it holds `picker` (the profile picker) and `colours` (the colour legend), if any. [] when it has nothing to say.
 */
export function waveformRow(spec, { state, picker, colours = null, onCompute }) {
  let kids;
  if (spec.error) kids = [h("span", { class: "kicker", role: "alert", text: "Waveform unavailable (" + reason(spec.error) + ")" })];
  else if (spec.meta) kids = [picker, colours];
  else {
    const { note, action } = computeNote(state);
    kids = [note ? h("span", { class: "kicker", role: "status", text: note }) : null, action && onCompute ? h("button", { class: "btn ghost", onclick: (e) => ((e.currentTarget.disabled = true), onCompute()) }, ["Compute waveform"]) : null];
  }
  return kids.some(Boolean) ? [h("div", { class: "tl-wf-row" }, kids)] : []; // replaceChildren would print a null
}

/**
 * Build the strip. `phrases_ms` and `cues` (ApiCue) are drawn as given; `span()` is the one duration (ms)
 * of waveform, lines and click; `spec` is { meta, url, profiles } or { meta: null } or { error }.
 * `onPick(frac, e)` is called for a click on the strip (0..1 along it); `onFail(e)` when a tile fails to load.
 * Returns { el, start, paint, setProfile, profile, stop }: put `el` on the page, then call start() (it
 * needs the size) and paint({ head, played }, visible) on every tick: `head` is where the head line goes and
 * `played` how much of the strip is dimmed (a playhead passes both; a cursor only the head), both 0..1;
 * `visible` is { from_ms, to_ms } or omitted.
 */
export function overview({ phrases_ms, cues, span, spec, title, onPick, onFail }) {
  const meta = spec.meta || null;
  const at = (ms) => leftAt(ms, span());
  const fill = meta ? null : h("div", { class: "tl-fill" });
  const head = h("i", { class: "tl-head", "aria-hidden": "true" });
  const canvas = meta ? h("canvas", { class: "tl-canvas" }) : null;
  const win = h("i", { class: "tl-win", "aria-hidden": "true", hidden: true });
  const el = h("div", { class: meta ? "tl-bar wf" : "tl-bar", title }, [
    canvas,
    fill,
    ...phrases_ms.map((ms) => h("i", { class: "tl-phrase", "aria-hidden": "true", style: at(ms) })),
    // The scrolling view's cues, in its colours and with its letters (CUE_COLOUR, cueText): a hot cue's marker sits at the top, the others' at the bottom.
    ...cues.map((c) => h("i", { class: "tl-cue tl-cue-" + (c.kind === "hot" ? "top" : "bottom"), style: at(c.at_ms) + ";--cue:" + CUE_COLOUR[c.kind], "aria-hidden": "true", "data-text": cueText(c) })),
    win,
    head,
  ]);
  el.addEventListener("click", (e) => {
    const r = el.getBoundingClientRect();
    if (!span() || !r.width) return;
    onPick(fracOf(e.clientX - r.left, r.width), e);
  });

  let profile = meta ? chosenProfile(spec.profiles) : null;
  let shown = null; // { surface, w, h, id } on the canvas now
  let played = 0;
  const nextRender = latest(); // the newest render wins: an older one finishing late must not overwrite it
  let stopped = false;
  let release = () => {}; // lets go of what start() holds
  const frame = () => shown && paintFrame(canvas.getContext("2d"), shown.surface, shown.w, shown.h, played);
  const render = async () => {
    const cssW = el.clientWidth;
    if (!meta || !cssW) return;
    const dpr = window.devicePixelRatio || 1;
    const [w, hh] = [devicePx(cssW, dpr), devicePx(el.clientHeight, dpr)];
    if (shown && shown.w === w && shown.h === hh && shown.id === profile.id) return;
    const fresh = nextRender();
    const id = profile.id;
    let done;
    try {
      done = await prepareSurface(spec.url, profile, w, hh, makeSurface);
    } catch (e) {
      // A tile failed (not kept, so the next draw asks again): say so instead of an empty strip.
      if (!stopped && el.isConnected) onFail(e);
      return;
    }
    if (!done || !fresh() || stopped || !el.isConnected) return;
    canvas.width = w; // sizing clears the canvas
    canvas.height = hh;
    shown = { surface: done.surface, w, h: hh, id };
    frame();
  };

  return {
    el,
    start() {
      release = holdStrip({ el, url: meta ? spec.url : null, onResize: render });
      render();
    },
    paint({ head: headFrac, played: playedFrac }, visible = null) {
      const dim = playedFrac !== played; // the blit is only for a changed dimming: the head and the window are DOM
      played = playedFrac;
      head.style.left = headFrac * 100 + "%";
      if (fill) fill.style.width = played * 100 + "%";
      win.hidden = !visible;
      if (visible) {
        const from = fracOf(visible.from_ms, span());
        win.style.left = from * 100 + "%";
        win.style.width = (fracOf(visible.to_ms, span()) - from) * 100 + "%";
      }
      if (meta && dim) frame();
    },
    setProfile(p) {
      profile = p;
      render();
    },
    profile: () => profile,
    stop() {
      stopped = true;
      release();
    },
  };
}

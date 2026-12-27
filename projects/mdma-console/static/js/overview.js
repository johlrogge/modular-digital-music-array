// What goes around a track's waveform, in DOM, for the preview timeline (timeline.js) and the editor (editor.js):
// the profile picker, the colour legend, the row that says what is the matter with the waveform, and the rule
// that places a marker. The strip itself is an utsikt root (overviewStrip.ts, #262 S5.9); the editor's zoomed
// view still holds its canvas here by hand (holdStrip, until the editor is an App, S2).
import { h } from "./core.js";
import { reason } from "./errors.js";
import { debounce } from "./flow.js";
import { releaseSpectrum, retainSpectrum } from "./waveform.js";
import { computeNote, fracOf, rememberProfile } from "./waveformDraw.js";

export const makeSurface = (w, h) => Object.assign(document.createElement("canvas"), { width: w, height: h });

/** A resize settles for this long before the waveform is rendered at the new size (a drag fires many). */
export const RESIZE_MS = 120;

/**
 * What every waveform on screen holds, the overview strip (overviewStrip.ts) and the editor's zoomed view alike: its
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

/**
 * The editor's zoomed view's hold (editorView.js): its spectrum (holdSpectrum), and its size observed by hand,
 * `onResize` running once the size has settled for RESIZE_MS. The observing half stays until the editor is an App
 * (S2); the overview strip has utsikt's `watch.resized` instead. Returns release(), which lets go of both.
 * @param {{ el: Element, url: string | null, onResize: () => void }} strip
 */
export function holdStrip({ el, url, onResize }) {
  const release = holdSpectrum(url);
  const settle = debounce(onResize, RESIZE_MS);
  const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(settle);
  if (ro) ro.observe(el);
  return () => {
    release();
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


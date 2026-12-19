// The editor's scrolling zoomed view (ADR-067 section 2): one canvas with the waveform, the beat, bar and phrase
// lines and the cue markers, the track scrolling under the middle of the view: the cursor there, or the preview playhead while one plays (the cursor is then drawn where it is, when in the window). Read-only. editorLogic.js
// decides what is where (sceneOf) and waveformDraw.js draws it (paintScroll); this holds the canvas, asks
// waveform.js for the pages of the window (fixed time pages, a small LRU there) and blits what is ready.
// A track without a spectrum draws the plain strip with its lines and cues.
// The cursor has the colour of the overview's head (the css property --ed-cursor of .editor). The cue colours
// are not shared: the overview draws them as DOM ticks, this canvas in waveformDraw.js CUE_COLOUR.
import { h } from "./core.js";
import { gridLines, msAt, neighbourPages, sceneOf, windowOf } from "./editorLogic.js";
import { holdStrip, makeSurface } from "./overview.js";
import { preparePage } from "./waveform.js";
import { devicePx, paintScroll } from "./waveformDraw.js";

/**
 * Build the view of a timeline body `data` and its `spec` ({ meta, url, profiles } or { meta: null } or { error }).
 * `span()` is the one duration (ms); `view` is { cursorMs, zoomSec } to begin with; `onPick(ms)` is called for a
 * click (a track time within the track); `onFail(e)` when a page fails to load. Returns { el, start, paint, setProfile, stop }:
 * put `el` on the page, call start() (it needs the size), then paint({ cursorMs, zoomSec, playheadMs }) whenever one
 * changes (playheadMs: the preview's position, null or absent when none runs; its colour is --ed-playhead).
 */
export function scrollView({ data, spec, span, profile: chosen, view: first, onPick, onFail }) {
  const meta = spec.meta || null;
  let profile = chosen; // the display profile (null without a spectrum); the editor chooses it, setProfile changes it
  const grid = gridLines(data);
  const canvas = h("canvas", { class: "ed-canvas" });
  const el = h("div", { class: "ed-scroll", title: "Click to move the cursor" }, [canvas]);
  let view = first;
  let size = null; // { width, height, dpr } in device pixels, once there is room
  let cursor = ""; // the css colour of the editor's cursor, read once the view is on the page
  let playhead = ""; // and of the preview's playhead
  let beatOne = ""; // and of the beat 1 marker
  let ready = new Map(); // page key -> surface: the pages of the window and their neighbours, and no others
  let asked = new Set(); // page keys out for a surface
  let stopped = false;
  let release = () => {}; // lets go of what start() holds

  const keyOf = (page) => [profile?.id, size.width, size.height, page.startSec, page.endSec].join("|");
  const winOf = () => windowOf(view); // the playhead centres the view while a preview plays

  const ask = (page, key) => {
    asked.add(key);
    const here = size; // a size change while it loads makes the answer a stranger: keyed by its own size, never drawn
    preparePage(spec.url, profile, here.width, here.height, makeSurface, page.startSec, page.endSec).then(
      (done) => {
        asked.delete(key);
        if (done && !stopped) {
          ready.set(key, done.surface);
          draw();
        }
      },
      (e) => {
        asked.delete(key);
        if (!stopped && el.isConnected) onFail(e);
      },
    );
  };

  const draw = () => {
    if (!size) return;
    const now = sceneOf({ win: winOf(), widthPx: size.width, dpr: size.dpr, durationMs: span() || 0, grid, cues: data.cues, playheadMs: view.playheadMs, cursorMs: view.cursorMs });
    const visible = new Map(now.pages.map((p) => [keyOf(p), p]));
    const near = new Map([...visible, ...neighbourPages(now.pages, span() || 0).map((p) => [keyOf(p), p])]);
    ready = new Map([...ready].filter(([key]) => near.has(key))); // the pages scrolled past are the cache's, not ours
    asked = new Set([...asked].filter((key) => near.has(key)));
    const pages = [...visible].filter(([key]) => ready.has(key)).map(([key, p]) => ({ surface: ready.get(key), x: p.x }));
    paintScroll(canvas.getContext("2d"), { width: size.width, height: size.height, dpr: size.dpr, cursor, cursorX: now.cursor ? now.cursor.x : null, head: now.head && { x: now.head.x, colour: playhead }, beatOne: now.beatOne && { x: now.beatOne.x, colour: beatOne }, pages, lines: now.lines, cues: now.cues });
    if (!meta) return;
    const wanted = pages.length === visible.size ? near : visible; // the neighbours once what is in view is there
    for (const [key, p] of wanted) if (!ready.has(key) && !asked.has(key)) ask(p, key);
  };

  const resize = () => {
    const dpr = window.devicePixelRatio || 1;
    const [width, height] = [devicePx(el.clientWidth, dpr), devicePx(el.clientHeight, dpr)];
    if (!el.clientWidth || !el.clientHeight || (size && size.width === width && size.height === height && size.dpr === dpr)) return;
    size = { width, height, dpr };
    canvas.width = width; // sizing clears the canvas
    canvas.height = height;
    ready = new Map();
    draw();
  };

  el.addEventListener("click", (e) => {
    const r = canvas.getBoundingClientRect();
    if (!size || !r.width || !span()) return;
    onPick(msAt(((e.clientX - r.left) / r.width) * size.width, winOf(), size.width, span()));
  });

  return {
    el,
    start() {
      release = holdStrip({ el, url: meta ? spec.url : null, onResize: resize });
      const css = getComputedStyle(el);
      const colour = (name, fallback) => css.getPropertyValue(name).trim() || fallback;
      cursor = colour("--ed-cursor", "#00e5ff");
      playhead = colour("--ed-playhead", "#ff9100");
      beatOne = colour("--ed-beat-one", "#c06bff");
      resize();
    },
    paint(next) {
      view = next;
      draw();
    },
    /** Draw with another profile: the page keys carry the profile id, so draw() lets go of the old one's pages itself. */
    setProfile(next) {
      profile = next;
      draw();
    },
    stop() {
      stopped = true;
      release();
    },
  };
}

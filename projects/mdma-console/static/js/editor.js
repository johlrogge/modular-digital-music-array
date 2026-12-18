// The beat grid editor (ADR-067): a mode on one track, an overlay over the page (the list stays mounted
// underneath, so Esc lands on the row it came from). This slice shows the track title, a tall overview
// (phrases and cues, never beats or bars; it marks the window of the zoomed view) and under it the scrolling
// zoomed view (waveform, beat, bar and phrase lines, cues; the cursor stays in the middle and the track
// scrolls under it). A click in either moves the cursor; + and - zoom (4 to 64 s, remembered per device).
// It is read-only: it edits nothing and sends nothing to playback. The cursor is not a playhead: nothing is
// dimmed behind it.
//
// While it is open no key reaches the page: a capture listener on window, there only while the editor is
// (editorKeys.js decides). The page behind is inert, so Tab and clicks stay in the editor. Esc, the Close
// button and a change of page leave. Opened by the E key on a focused row and the track menu (lists.js).
import { $$, h } from "./core.js";
import { DEFAULT_ZOOM, ZOOMS, overviewRect, viewWindow, zoomBy } from "./editorLogic.js";
import { keyRoute } from "./editorKeys.js";
import { scrollView } from "./editorView.js";
import { latest } from "./flow.js";
import { clockText } from "./format.js";
import { trackTitle } from "./logic.js";
import { overview, phrasesOf, waveformRow } from "./overview.js";
import { browserStorage, pref } from "./storage.js";
import { releaseTimeline, withTimeline } from "./timeline.js";
import { fracOf, spanMs } from "./waveformDraw.js";

const BEHIND = "#app, #player, #fsheet"; // what the editor covers: inert while it is open (menus, confirm and toast stay live)

const zoomPref = pref(browserStorage, "mdma-editor-zoom", ZOOMS.map(String), String(DEFAULT_ZOOM)); // seconds visible, per device

let opened = false;

/** Swallow the auto-repeat of a held Esc until it is released: the editor is gone, and the page must not take it as its own Esc. */
function holdEscape() {
  const off = () => {
    window.removeEventListener("keydown", swallow, true);
    window.removeEventListener("keyup", release, true);
  };
  const swallow = (e) => {
    if (e.key !== "Escape") return;
    if (e.repeat) {
      e.preventDefault();
      e.stopPropagation();
    } else off(); // a new press: the old one was let go without our seeing it
  };
  const release = (e) => e.key === "Escape" && off();
  window.addEventListener("keydown", swallow, true);
  window.addEventListener("keyup", release, true);
}

/** Whether a menu or confirm is on top of the editor: the keys are theirs. Not a text field of the editor's own (it keeps its keys from the page). */
const overlayOnTop = () => !!document.activeElement?.closest("#menu,#confirm");

/**
 * Open the editor on `track`. `returnFocus(follow)` is called when it closes and puts the focus back where the
 * editor was opened from; `follow` says the row may have been replaced by a redraw (Esc, Close) and not
 * (the page changed under it). Does nothing when an editor is open.
 */
export function openEditor(track, returnFocus) {
  if (opened) return;
  opened = true;
  let ov = null; // the overview shown, once the timeline has loaded
  let sv = null; // the scrolling view under it
  let cursorMs = 0; // kept here: a redraw of the views (a failed tile) must not move it
  let zoomSec = Number(zoomPref.read());
  let repaint = () => {}; // draws both views and the clock, once there are views
  const round = latest();
  const open = round(); // true until the editor closes (a round() starts a new one)
  const time = h("span", { class: "ed-time num" });
  const zoomNote = h("span", { class: "ed-time num", title: "Visible: + zooms in, - zooms out", text: zoomSec + " s" });
  const body = h("div", { class: "ed-overview" }, [h("span", { class: "kicker", text: "Loading" })]);
  const title = trackTitle(track);
  const el = h("div", { class: "editor", role: "dialog", "aria-modal": "true", "aria-label": "Beat grid editor: " + title, tabindex: "-1" }, [
    h("header", { class: "ed-head" }, [h("h2", { text: title }), zoomNote, time, h("button", { class: "btn ghost", onclick: () => close(true) }, ["Close (Esc)"])]),
    body,
  ]);
  const onKey = (e) => {
    const route = keyRoute(e, overlayOnTop());
    if (route === "pass") return;
    e.stopPropagation();
    if (route === "zoom-in" || route === "zoom-out") {
      e.preventDefault();
      zoomSec = zoomBy(zoomSec, route === "zoom-in" ? 1 : -1);
      zoomPref.write(String(zoomSec));
      zoomNote.textContent = zoomSec + " s";
      repaint();
    }
    if (route !== "leave") return;
    e.preventDefault();
    close(true);
    holdEscape();
  };
  const onPage = () => close(false);
  const prior = $$(BEHIND).map((n) => [n, n.inert]); // put back exactly: something may have been inert already
  const close = (follow) => {
    round();
    opened = false;
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("hashchange", onPage);
    for (const view of [ov, sv]) if (view) view.stop();
    for (const [n, inert] of prior) n.inert = inert;
    el.remove();
    releaseTimeline(track.hash);
    returnFocus(follow);
  };
  // On window, in the capture phase: before every document handler, core's Esc included.
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("hashchange", onPage);
  for (const [n] of prior) n.inert = true;
  document.body.appendChild(el);
  el.focus();

  // Show the timeline of the track; a tile that fails to load shows again without the waveform.
  const show = (data, spec) => {
    for (const view of [ov, sv]) if (view) view.stop();
    const span = () => spanMs(spec.meta || null, data.duration_ms);
    const moveTo = (ms) => {
      cursorMs = ms;
      repaint();
    };
    const onFail = (e) => show(data, { error: e });
    repaint = () => {
      ov.paint({ head: fracOf(cursorMs, span()), played: 0 }, overviewRect(viewWindow(cursorMs, zoomSec), span()));
      sv.paint({ cursorMs, zoomSec });
      time.textContent = clockText(cursorMs, span());
    };
    ov = overview({
      phrases_ms: phrasesOf(data),
      cues: data.cues,
      span,
      spec,
      title: "Click to move the cursor",
      onPick: (frac) => moveTo(frac * span()),
      onFail,
    });
    sv = scrollView({ data, spec, span, view: { cursorMs, zoomSec }, onPick: moveTo, onFail });
    body.replaceChildren(ov.el, sv.el, ...waveformRow(spec, {}));
    ov.start();
    sv.start();
    repaint();
  };
  withTimeline(track, body, (data, spec) => open() && show(data, spec));
}

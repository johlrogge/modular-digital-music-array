// The beat grid editor (ADR-067): a mode on one track, an overlay over the page (the list stays mounted
// underneath, so Esc lands on the row it came from). This slice shows the track title, a tall overview
// (phrases and cues, never beats or bars; it marks the window of the zoomed view) and under it the scrolling
// zoomed view (waveform, beat, bar and phrase lines, cues; the cursor stays in the middle and the track
// scrolls under it, or under the playhead while a preview plays: the view is then centred on the playhead, which is
// the predicted, smoothed position of player.js's clock (editorLogic smoothPlayhead), and the cursor is drawn where it is). A click in either moves the cursor, and so does dragging the zoomed view (grab the waveform) or the wheel or trackpad (both in zoomedView.ts, which owns the input to the zoomed view); + and -, and a trackpad pinch (Ctrl+wheel) anywhere in the editor, zoom (4 to 64 s, remembered per device).
// The keys that move, jump and zoom are the one table KEYMAP (editorKeys.js); ? lists it. v starts a selection at the
// cursor's beat that every move extends (the key state holds it until Esc; editorLogic selectedSpan says what shows): a band
// in both views, and its beats in the status line.
// It edits the beat grid (grid mode, T or t: h and l shift it 1 ms, b and p set the bar and phrase start at the cursor, R reverts it; editGrid)
// and sets hot cues (ma to mh, on the cursor's beat; the same editGrid path, to the node's cue route), memory cues (mm) and deletes yours (dd on the beat, dm its memory cue, dA to dH a hot cue anywhere; the cues route). Opening it and moving the cursor never touch playback; only Space does (and c, the metronome, which
// restarts a preview that plays, with or without a click along the grid): it starts the
// console's own preview (core.js actions.preview, the node speaker) of the track, seeks it to the cursor, and
// pauses it in place (the cursor moves to where it paused, '' goes back) and resumes it. While it runs every cursor move seeks it (player.js seekTo), the scrolling view draws its
// playhead (--ed-playhead) apart from the cursor, and leaving the editor ends it, but only a preview Space started (never one started from a list). The cursor is not a playhead:
// nothing is dimmed behind it.
//
// While it is open no key reaches the page: a capture listener on window, there only while the editor is
// (editorKeys.js decides). The page behind is inert, so Tab and clicks stay in the editor. Esc, the Close
// button and a change of page leave. Opened by the E key on a focused row and the track menu (lists.js).
import { actions, api, call, enc, h, on, store } from "./core.js";
import { $$ } from "./dom.js";
import { toast } from "./toast.js";
import { DEFAULT_ZOOM, NO_GRID_FOR_CLICK, NO_PINCH, WHEEL_IDLE_MS, beatAt, pinchStep, selectedSpan, selectionAnchor, selectionText, afterPause, afterStart, changesGrid, editRequest, editShown, gridEditWhat, gridReadout, gridRefusal, restartAfterEdit, ZOOMS, isJumpKind, jumpTarget, jumpTo, motionLines, motionMiss, overviewRect, playheadMs, followPlayhead, previewDecision, smoothPlayhead, toggleClick, windowOf, zoomBy } from "./editorLogic.js";
import { KEYMAP, editorKey, initialKeys, keyOf, keyRoute, keymapMode, keymapOf, pendingText } from "./editorKeys.js";
import { zoomedView } from "./zoomedView.js";
import { debounce, latest } from "./flow.js";
import { clockText } from "./format.js";
import { isPreviewOf, motionTarget, trackTitle } from "./logic.js";
import { colourLegend, phrasesOf, profilePicker, waveformRow } from "./overview.js";
import { overview } from "./overviewStrip.js";
import { onProgress, position, seekTo } from "./player.js";
import { browserStorage, pref } from "./storage.js";
import { loadTimeline, releaseTimeline, storeTimeline } from "./timeline.js";
import { chosenProfile, fracOf, spanMs } from "./waveformDraw.js";

const SETTLED_MS = 0.5; // a drawn playhead this near a frozen prediction has settled: no more frames
const BEHIND ="#app, #player"; // what the editor covers: inert while it is open (the overlay layer, with the filters sheet, and the toast stay live)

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
  let back = null; // where the cursor was before the last jump: what '' returns to
  let loaded = null; // the timeline, once it has loaded
  let loadedSpec = null; // and the spectrum it was shown with
  let editing = Promise.resolve(); // the grid edits in flight, one after the other
  let queued = 0; // how many of them are not done
  let heard = false; // an edit went through since the preview last started again
  let keys = initialKeys();
  let zoomSec = Number(zoomPref.read());
  let repaint = () => {}; // draws both views and the clock, once there are views
  let paintScroll = () => {}; // draws the scrolling view (cursor and playhead), once there is one
  let smooth = null; // the smoothing state of the playhead (editorLogic smoothPlayhead)
  let viewMs = 0; // the centre of the scrolling view, of the overview's box and the base of the next scroll: the one place all of them read. Written by scrolls, cursor moves and jumps, and by the playhead while it plays (followPlayhead)
  let head = null; // the preview playhead as last drawn (smooth.shown)
  let raf = 0; // the animation frame that draws it while a preview plays
  let lastFrame = null; // when that frame ran (ms)
  let mine = false; // the editor sent a preview and no stop since (true before the node has answered): editorLogic previewDecision
  let confirmed = false; // the node has answered that start
  let click = false; // the metronome: the previews the editor starts tick along the grid (c; editorLogic toggleClick)
  const previewing = () => isPreviewOf(track.hash, store.player);
  // The playhead is player.js's clock (the last position the node reported, run on from when it arrived), drawn every
  // animation frame while a preview plays: the drawn one eases to the clock's (smoothPlayhead), and the view scrolls
  // to keep it in the middle. It runs only while the playhead moves: a frame that finds none, or the prediction
  // frozen (paused, stalled) with the head settled on it, draws once more and ends; the next progress tick or
  // player change wakes it.
  const frame = (t) => {
    raf = 0;
    if (!open()) return;
    const target = playheadMs(store.player, track.hash, position().pos);
    const moved = smooth === null || target !== smooth.target;
    smooth = smoothPlayhead(smooth, target, lastFrame === null ? 0 : t - lastFrame);
    head = smooth && smooth.shown;
    viewMs = followPlayhead(viewMs, head, head !== null && !paused()); // only a playing preview leads the view
    paintScroll();
    if (smooth !== null && (moved || Math.abs(smooth.shown - target) > SETTLED_MS)) {
      lastFrame = t;
      raf = requestAnimationFrame(frame);
    } else lastFrame = null;
  };
  const wake = () => {
    if (!raf) raf = requestAnimationFrame(frame);
  };
  const stopProgress = onProgress(() => {
    if (head !== null || playheadMs(store.player, track.hash, position().pos) !== null) wake(); // nothing to draw when this track is not previewing
  });
  // The player changed (the progress clock does not run when nothing plays): a preview the node has answered that
  // is no longer there (it ended by itself) is no longer the editor's, and the playhead goes.
  const stopPlayer = on("player", () => {
    if (mine && confirmed && !previewing()) mine = confirmed = false;
    wake();
  });
  const round = latest();
  const open = round(); // true until the editor closes (a round() starts a new one)
  const time = h("span", { class: "ed-time num" });
  const zoomNote = h("span", { class: "ed-time num", title: "Visible: + zooms in, - zooms out", text: zoomSec + " s" });
  const status = h("span", { class: "ed-time num", title: "A count or ' waiting for its key, and the selection (v)" });
  const clickNote = h("span", { class: "ed-time num", title: "c: the metronome, a click on every beat and a higher one on each bar's first, while listening", text: "click off" });
  const readout = h("span", { class: "ed-time num", title: "Bar.beat at the cursor, the grid's tempo and where it came from" });
  const help = h("dl", { class: "ed-help", hidden: true }, KEYMAP.flatMap((r) => [h("dt", { text: r.label ?? r.keys.join(" ") }), h("dd", { text: r.text })]));
  const body = h("div", { class: "ed-overview" }, [h("span", { class: "kicker", text: "Loading" })]);
  // The keymap under the waveform: the keys of the current mode, from the same KEYMAP as the help.
  const keymap = h("div", { class: "ed-keymap", role: "group", "aria-labelledby": "ed-km-title" });
  const drawKeymap = () => {
    if (keymap.dataset.mode === keymapMode(keys)) return; // only a change of mode changes what it shows
    const { mode, groups } = keymapOf(keys);
    keymap.dataset.mode = mode;
    keymap.replaceChildren(h("span", { class: "ed-km-title", id: "ed-km-title", text: "Keymap" }), ...groups.map((g) => h("div", { class: "ed-km" }, [h("span", { class: "ed-km-name", text: g.name }), ...g.items.map((i) => h("span", { class: "ed-km-key" }, [h("kbd", { text: i.keys }), " " + i.label]))])));
  };
  const title = trackTitle(track);
  const el = h("div", { class: "editor", role: "dialog", "aria-modal": "true", "aria-label": "Beat grid editor: " + title, tabindex: "-1" }, [
    h("header", { class: "ed-head" }, [h("h2", { text: title }), zoomNote, readout, clickNote, status, time, h("button", { class: "btn ghost", onclick: () => close(true) }, ["Close (Esc)"])]),
    help,
    body,
    keymap,
  ]);
  drawKeymap();
  /** The editor's preview follows the cursor: seek it there (exactly; the node refuses a seek for another track). */
  const followCursor = () => mine && seekTo(cursorMs, { placement: "free", hash: track.hash });
  const moveTo = (ms) => {
    cursorMs = viewMs = ms; // a scroll, drag or key move: the view is where the cursor goes
    repaint();
    followCursor();
  };
  const jump = (ms) => {
    ({ cursorMs, back } = jumpTo(cursorMs, ms));
    viewMs = cursorMs;
    repaint();
    followCursor();
  };
  /** Pause where the preview is: once the node's answer says it is paused the cursor moves there (a place back for '' like any jump; editorLogic afterPause). It already is there, so no seek. */
  const pausePreview = () =>
    actions.pause().then(() => {
      if (!open()) return;
      ({ cursorMs, back } = afterPause({ cursorMs, back }, store.player, track.hash));
      viewMs = cursorMs; // paused where the view was
      repaint();
    });
  /** Stop the preview (the editor's intent ends at once, not when the node answers). */
  const stopPreview = () => {
    mine = confirmed = false;
    return actions.back();
  };
  /** Start (or restart) the preview at the cursor: the node seeks before any audio, and ticks along the grid when the click is on. */
  const startPreview = () => {
    mine = true;
    return actions.preview(track.hash, title, cursorMs, click).then((ok) => {
      // Ours only while the node says it plays: refused, replaced or already over, a later stop is not ours to send.
      ({ mine, confirmed } = afterStart({ mine, ok, previewing: previewing() }));
    });
  };
  const paused = () => store.player.state === "paused";
  let spacing = false; // a Space request (start, pause or resume) is out
  /** Space: start, pause or resume the preview (editorLogic previewDecision). Nothing else starts one but `c` restarting one that plays. */
  const togglePreview = () => {
    const todo = previewDecision({ mine, previewing: previewing(), paused: paused(), pending: spacing }, "toggle");
    const request = { start: startPreview, pause: pausePreview, resume: actions.resume }[todo];
    if (!request) return;
    spacing = true; // until the node has answered: another Space does nothing meanwhile
    return Promise.resolve(request()).finally(() => (spacing = false));
  };
  /** c: the click on or off; a preview that plays starts again from the cursor with or without it (editorLogic toggleClick). */
  const toggleMetronome = () => {
    const next = toggleClick({ click, mine, previewing: previewing(), hasGrid: !!loaded.grid });
    if (next.refused) return toast(NO_GRID_FOR_CLICK);
    ({ click } = next);
    clickNote.textContent = click ? "click on" : "click off";
    return next.restart ? startPreview() : undefined;
  };
  /**
   * A grid-mode edit (h, l, b, p, R): ask the node, then draw the grid it answers (also the one that shows after a 409) without
   * fetching the timeline again; a preview that plays with the click on starts again from the cursor once a burst is done. Edits run one
   * after the other, so each names the grid the one before it left.
   */
  const editGrid = (effect) => {
    queued += 1;
    const at = cursorMs; // a bar, phrase or cue is where the cursor was when the key was pressed
    const task = async () => {
      const { path, body } = editRequest(effect, loaded, at); // against what the edit before it left on screen
      const sent = await call(gridEditWhat(effect), () => api("/api/tracks/" + enc(track.hash) + "/" + path, { body }), {
        reasons: (e) => gridRefusal(e, effect),
      });
      const { grid: shown, cues } = editShown(sent);
      if (!open() || shown === undefined) return;
      // The cues moved with their beats (or a hot cue was set): the node resolves them, with the grid. Kept by
      // timeline.ts, the edit shows in the deck once the editor closes, and when it opens again.
      loaded = { ...loaded, grid: shown, cues };
      storeTimeline(track.hash, { grid: shown, cues });
      show(loaded, loadedSpec, true);
      heard ||= sent.ok && changesGrid(effect); // a hot cue changes nothing a click along the grid can hear
    };
    // A failure inside one edit must not stop the chain; only the last of a burst restarts the preview.
    editing = editing
      .then(task)
      .catch(() => {})
      .then(() => {
        queued -= 1;
        if (queued || !heard) return;
        heard = false;
        if (restartAfterEdit({ click, mine, previewing: previewing() })) return startPreview();
      })
      .catch(() => {});
  };
  /** The status line: grid mode and a half-typed command (pendingText), then the selection. */
  const showStatus = () => {
    const selection = loaded && loaded.grid && selectedSpan(keys.selection, loaded.grid, cursorMs);
    status.textContent = [pendingText(keys), selection && selectionText(selection, loaded.grid)].filter(Boolean).join(" · ");
  };
  /** Zoom `steps` in (out when negative): + and -, and a pinch. */
  const zoom = (steps) => {
    zoomSec = zoomBy(zoomSec, steps);
    zoomPref.write(String(zoomSec));
    zoomNote.textContent = zoomSec + " s";
    repaint();
  };
  // A trackpad pinch (Ctrl+wheel) anywhere in the editor zooms its view, not the page (editorLogic pinchStep); outside it the browser zooms.
  let pinch = NO_PINCH;
  const pinchIdle = debounce(() => (pinch = pinchStep(pinch, { type: "idle" }).state), WHEEL_IDLE_MS);
  const onPinch = (e) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    const out = pinchStep(pinch, { type: "wheel", deltaY: e.deltaY, deltaMode: e.deltaMode, widthPx: el.clientWidth });
    pinch = out.state;
    pinchIdle();
    if (out.steps) zoom(out.steps);
  };
  /** Do what the keys decided. Motions and jumps need the timeline; a key before it has loaded does nothing. A held key repeats a move but toasts a miss once. */
  const run = (effect, repeat) => {
    if (effect === "leave") {
      close(true);
      holdEscape();
    } else if (effect === "zoom-in" || effect === "zoom-out") zoom(effect === "zoom-in" ? 1 : -1);
    else if (!loaded) return;
    else if (effect === "select") repaint();
    else if (effect.refuse) toast(effect.refuse);
    else if (effect === "preview") togglePreview();
    else if (effect === "click") toggleMetronome();
    else if (effect.grid || effect.cue || effect.cueEdit) editGrid(effect);
    else if (effect.move) {
      const lines = motionLines(loaded, effect.move);
      const to = motionTarget(lines, cursorMs, effect.dir, effect.n);
      if (to !== null) (isJumpKind(effect.move) ? jump : moveTo)(to);
      else if (!repeat) toast(motionMiss(loaded, effect.move, lines));
    } else if (effect.jump) {
      const to = jumpTarget(loaded.cues, back, effect.jump);
      if (to !== null) jump(to);
      else toast(effect.jump === "back" ? "Nowhere to jump back to" : "No hot cue " + effect.jump);
    }
  };
  const onKey = (e) => {
    const route = keyRoute(e, overlayOnTop());
    if (route === "pass") return;
    e.stopPropagation();
    if (route === "browser") return;
    const out = editorKey(keys, { ...keyOf(e), beat: loaded && beatAt(loaded.grid, cursorMs) });
    keys = out.state;
    showStatus();
    help.hidden = !keys.help;
    drawKeymap();
    if (out.effect === "none") return; // not ours: its default stays
    e.preventDefault();
    run(out.effect, e.repeat);
  };
  const onPage = () => close(false);
  const prior = $$(BEHIND).map((n) => [n, n.inert]); // put back exactly: something may have been inert already
  const close = (follow) => {
    round();
    opened = false;
    if (raf) cancelAnimationFrame(raf);
    stopProgress();
    stopPlayer();
    if (previewDecision({ mine, previewing: previewing(), paused: paused(), pending: spacing }, "close") === "stop") stopPreview(); // leaving ends only a preview the editor started
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("hashchange", onPage);
    pinchIdle.cancel();
    for (const view of [ov, sv]) if (view) view.stop();
    for (const [n, inert] of prior) n.inert = inert;
    el.remove();
    releaseTimeline(track.hash);
    returnFocus(follow);
  };
  // On window, in the capture phase: before every document handler, core's Esc included.
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("hashchange", onPage);
  el.addEventListener("wheel", onPinch, { passive: false });
  for (const [n] of prior) n.inert = true;
  document.body.appendChild(el);
  el.focus();

  // Show the timeline of the track; a tile that fails to load shows again without the waveform. A grid edit (`edited`)
  // keeps the zoomed view on the page and gives it the new lines (setTimeline): remade, it would flash blank.
  const show = (data, spec, edited = false) => {
    const kept = edited ? sv : null;
    for (const view of [ov, kept ? null : sv]) if (view) view.stop();
    loaded = data;
    keys = { ...keys, selection: selectionAnchor(keys.selection, data.grid) }; // a grid edit moved the beats under the anchor
    loadedSpec = spec;
    const span = () => spanMs(spec.meta || null, data.duration_ms);
    const onFail = (e) => show(data, { error: e });
    paintScroll = () => {
      const selection = selectedSpan(keys.selection, data.grid, cursorMs);
      ov.paint({ head: fracOf(cursorMs, span()), played: 0 }, overviewRect(windowOf({ viewMs, zoomSec }), span()), selection);
      sv.paint({ cursorMs, zoomSec, playheadMs: head, viewMs, selection });
    };
    repaint = () => {
      paintScroll();
      showStatus();
      time.textContent = clockText(cursorMs, span());
      readout.textContent = gridReadout(data, cursorMs);
    };
    ov = overview({
      phrases_ms: phrasesOf(data),
      cues: data.cues,
      span,
      spec,
      profile: spec.meta ? chosenProfile(spec.profiles) : null,
      title: "Click or scroll to move the cursor",
      onPick: (frac) => jump(frac * span()),
      onScroll: moveTo,
      onFail,
    });
    if (kept) kept.setTimeline(data);
    else sv = zoomedView({ data, spec, span, profile: ov.profile(), view: { cursorMs, zoomSec, viewMs }, onPick: jump, onScrub: moveTo, onFail });
    // The profile picker and the colour legend under the waveform: a choice redraws the overview, the scrolling view and the legend.
    const colours = spec.meta ? colourLegend(ov.profile()) : null;
    const picker = profilePicker(spec, ov.profile(), (profile) => {
      ov.setProfile(profile);
      sv.setProfile(profile);
      colours.show(profile);
    });
    const row = waveformRow(spec, { picker, colours: colours && colours.el });
    if (kept) {
      for (const n of [...body.children]) if (n !== kept.el) n.remove(); // the zoomed view stays where it is
      body.insertBefore(ov.el, kept.el);
      body.append(...row);
    } else body.replaceChildren(ov.el, sv.el, ...row);
    ov.start();
    if (!kept) sv.start();
    repaint();
  };
  loadTimeline(track).then(
    ({ data, spec }) => open() && show(data, spec),
    () => body.replaceChildren(h("span", { class: "kicker", text: "Timeline unavailable" })), // until S2c draws the editor on utsikt
  );
}

// Now-playing bar, full player overlay and transport (pause/resume/skip, start when idle, Back from a preview, seek).
//
// Everything shown comes from store.player (state, now, queue, output, offline, position, preview) joined with
// store.tracks by hash. Nothing here starts or stops audio except an explicit click on a transport
// button: play/pause toggles pause/resume, and Play while idle goes through actions.start() (the
// server's idle guard). While previewing, Back (button or B) takes Next's place.
import { isIdle, outputDown, trackTitle, metaLine, coverUrlOf, artKey, LIKED, likeView, markKeyAction, clockRuns, nodeClock, clockMs, clockTick, clockSync, clockAt, clockForget, muteButton, outputWarning, previousAction } from "./logic.js";
import { toast } from "./toast.js";
import { artBg, setArt, setCover } from "./art.js";
import { fmtMs, remainingText } from "./format.js";
import { actions, artistHref, goToItems, keyText, marksOf, on, refreshPlayer, store } from "./core.js";
import { $, $$, paintToggle, setText, typing } from "./dom.js";
import { openMenu } from "./overlays.js";
import { pageWorld } from "./pageFrames.js";
import { startMarks } from "./playerMarks.js";
import { noModifiers } from "./keys.js";
import { audibleRecording } from "./recordingsLogic.js";

const DESKTOP = 1024; // px, matches the CSS breakpoint

/* ------------------------------------------------------------ local clock */

// The node's clock between server ticks: the pure clock of logic.js (shared with listen along, which
// keeps its own instance), with its extrapolation cap and equal-position stall detection.
let clock = nodeClock();

const nowMs = () => performance.now();


function currentTrack() {
  const p = store.player;
  return p.now ? store.tracks.get(p.now) || null : null;
}

function durationMs() {
  const p = store.player;
  const pos = p.position;
  if (pos && pos.hash === p.now && pos.duration_ms) return pos.duration_ms;
  const t = currentTrack();
  return t && t.duration_secs ? t.duration_secs * 1000 : 0;
}

/* ------------------------------------------------------------ art */

/** Paint a sleeve element for a track (placeholder plus the lazy real cover). Repaints only on change. */
function paintArt(el, track) {
  const key = artKey(track);
  if (el._key === key) return;
  el._key = key;
  setArt(el, track ? track.album || track.title || "?" : "?");
  setCover(el, track ? coverUrlOf(track) : null);
}

/* ------------------------------------------------------------ render */

const bar = () => $("#npbar");
const playerEl = () => $("#player");

function setPlayIcon(btn, shown) {
  const use = btn.querySelector("use");
  if (use) use.setAttribute("href", shown === "pause" ? "#i-pause" : "#i-play");
}

/**
 * What Back goes back to while previewing: `sub` is "Back to <held title> · m:ss" (the bar and
 * the player), `back` the Back button's label; both say that Back stops playback when the
 * preview started over nothing.
 */
function previewLabel(pv) {
  if (!pv.back_to) return { sub: "Back stops playback", back: "Back, stops playback" };
  const held = trackTitle(store.tracks.get(pv.back_to));
  return { sub: "Back to " + held + " · " + fmtMs(pv.back_at_ms), back: "Back to " + held };
}

/**
 * What the bar and the player show while a recording plays on the node (a held listen, ADR-065):
 * recordingsLogic's audibleRecording, its sleeve, and "Playing recording · Back to <held> · m:ss"
 * under the title. Null unless a recording is audible.
 */
function recordingView(p, pv) {
  const rec = audibleRecording(p);
  if (!rec) return null;
  return {
    title: rec.title,
    artist: rec.artist,
    says: rec.says,
    sub: [rec.says, pv && pv.sub].filter(Boolean).join(" · "),
    sleeve: { hash: p.now, title: rec.title, cover_url: rec.cover_url },
  };
}

function render() {
  const p = store.player;
  const idle = isIdle(p);
  const pv = p.preview && previewLabel(p.preview);
  const rec = recordingView(p, pv);
  $("#app").classList.toggle("paused", p.state !== "playing");
  const b = bar();
  if (idle && !p.queue.length) {
    b.hidden = true;
    b.inert = true;
    renderMarks(null);
    closePlayer();
    return;
  }
  b.hidden = false;
  b.inert = false;

  const track = currentTrack();
  let title;
  let sub;
  let barTrack = track;
  if (idle) {
    barTrack = store.tracks.get(p.queue[0]) || null;
    title = "Ready to play";
    sub = barTrack ? [trackTitle(barTrack), barTrack.artist].filter(Boolean).join(" · ") : "";
  } else {
    title = rec ? rec.title : track ? trackTitle(track) : "Now playing";
    sub = p.offline ? "Reconnecting…" : outputDown(p) ? "No audio output" : rec ? rec.sub : pv ? pv.sub : track ? track.artist || "" : "";
    if (rec) barTrack = rec.sleeve;
  }
  // "Previewing" over a track; a recording says what it is in the line under its title.
  $("#bar-kick").hidden = !pv || !!rec;
  $("#bar-title").textContent = title || "";
  // The output warning is the template's link, shown in place of the line under the title.
  const warning = idle ? null : outputWarning(p);
  const warn = $("#bar-warn");
  warn.hidden = !warning;
  if (warning) {
    setText(warn, warning.text);
    warn.setAttribute("href", warning.href);
  }
  $("#bar-sub").textContent = warning ? "" : sub || "";
  paintArt($("#bar-art"), barTrack);

  if (!idle && rec) {
    $("#p-title").textContent = rec.title;
    const a = $("#p-artist");
    a.textContent = rec.artist;
    a.setAttribute("href", "#/recordings");
    const dur = durationMs();
    $("#p-meta").textContent = dur ? fmtMs(dur, "round") : "";
    $("#p-kick").textContent = rec.says;
    $("#p-from").textContent = pv ? pv.sub : "";
    paintArt($("#p-art"), rec.sleeve);
    $("#p-tint").style.backgroundImage = artBg(rec.title);
  } else if (!idle) {
    $("#p-title").textContent = track ? trackTitle(track) : "Now playing";
    const a = $("#p-artist");
    a.textContent = track ? track.artist || "" : "";
    a.setAttribute("href", track && track.artist ? artistHref(track.artist) : "#/library");
    const dur = durationMs(); // the same length the remaining-time display counts down from
    $("#p-meta").textContent = metaLine(track, track ? keyText(track.key) : "", dur ? fmtMs(dur, "round") : "");
    $("#p-kick").textContent = pv ? "Previewing" : "Playing from";
    $("#p-from").textContent = pv ? pv.sub : "Up next";
    paintArt($("#p-art"), track);
    $("#p-tint").style.backgroundImage = track ? artBg(track.album || track.title || "?") : "";
  }

  renderMarks(idle ? null : track);

  const playing = p.state === "playing";
  $$("[data-pp]").forEach((btn) => {
    btn.disabled = p.offline;
    btn.setAttribute("aria-label", playing ? "Pause" : "Play");
    setPlayIcon(btn, playing ? "pause" : "play");
  });
  // Skip is refused while previewing: Back takes Next's place.
  $$("[data-next]").forEach((btn) => {
    btn.hidden = !!pv;
    btn.disabled = p.offline || idle;
  });
  $$("[data-back]").forEach((btn) => {
    btn.hidden = !pv;
    btn.disabled = p.offline;
    if (!pv) return;
    btn.title = pv.back + " (B)";
    btn.setAttribute("aria-label", pv.back);
  });
  const mute = muteButton(p);
  $$("[data-mute]").forEach((btn) => {
    btn.disabled = mute.disabled;
    paintToggle(btn, mute);
  });
  const seekOn = !p.offline && !idle;
  $$("[data-seek],[data-prev]").forEach((r) => {
    r.disabled = !seekOn;
  });
  renderProgress();
}

// The track the hearts and the macro chips act on, and the marks painted for it: what the bar and
// the player SHOW, taken at the last render. A click marks this hash, never "whatever is playing
// now" (a track change in between cannot redirect it), and marks or unmarks from the painted marks
// (not from the store at click time).
let shown = null; // { track, marks } or null

/** Tells the macro chips (playerMarks.ts, on #p-marks) what is shown; init() starts them. */
let tellMarks = (/** @type {import("./playerMarks.ts").Shown} */ _shown) => {
  throw new Error("player.js: the marks drawn before init()");
};

function renderMarks(track) {
  const marks = track ? marksOf(track.hash) : [];
  shown = track ? { track, marks } : null;
  const view = likeView(marks.includes(LIKED), track ? trackTitle(track) : "");
  $$("[data-like-now]").forEach((b) => {
    b.hidden = !track;
    b.classList.toggle("on", view.pressed);
    paintToggle(b, view);
  });
  tellMarks({ track: !!track, macros: store.macros, marks });
}

/** Mark the shown track with `mark`, or unmark it when the painted marks have it. */
function flipShown(mark = LIKED) {
  if (shown) actions.flip(shown.track.hash, trackTitle(shown.track), shown.marks, mark);
}

/**
 * Where the audible track is by the local clock, and how long it is, in ms. `at` is null when idle or while the node
 * has not said where it is (a track just loaded, or no output to play it): nothing to follow or step from then. `pos`
 * is `at`, or 0, only for drawing (a bar drawn from the start); `dur` is 0 when unknown.
 * @returns {{ idle: boolean, dur: number, at: number | null, pos: number }}
 */
export function position() {
  const p = store.player;
  const dur = durationMs();
  const idle = isIdle(p) || !p.now;
  const ms = idle ? null : clockMs(clock, nowMs());
  const at = ms === null ? null : Math.min(Math.max(0, ms), dur || Infinity);
  return { idle, dur, at, pos: at ?? 0 };
}

// Drawn alongside the bar's progress, so the workbench's timeline runs on the same clock.
const progressHooks = new Set();

/** Call `fn()` each time the progress is drawn. Returns the function that stops it. */
export function onProgress(fn) {
  progressHooks.add(fn);
  return () => progressHooks.delete(fn);
}

function renderProgress() {
  const { idle, dur, pos } = position();
  const frac = dur > 0 ? pos / dur : 0;
  $("#mini-prog").style.width = frac * 100 + "%";
  $$("[data-seek]").forEach((r) => {
    if (document.activeElement !== r) r.value = String(Math.round(frac * 1000));
    r.style.setProperty("--p", Number(r.value) / 10 + "%");
  });
  $$("[data-el]").forEach((e) => {
    e.textContent = fmtMs(pos);
  });
  $$("[data-rem]").forEach((e) => {
    e.textContent = remainingText(pos, idle ? 0 : dur);
  });
  progressHooks.forEach((fn) => fn());
}

/* ------------------------------------------------------------ transport */

// Every request goes through core.js's one lane (actions): none is sent while the player is offline, and
// the player is fetched again after one that failed (a dropped double click is not one).

const online = async (send) => {
  if (store.player.offline) return;
  if ((await send()) === false) refreshPlayer();
};

/**
 * Previous (#300): more than 3 s into what is audible, or before the node has said where it is, back to exactly 0:00 (not the nearest beat).
 * Within them the track before it, which playback cannot go to yet (no command for it), so the toast
 * says so and nothing else happens.
 */
function previous() {
  if (previousAction(position().at) === "restart") return online(() => seekTo(0));
  toast("No previous track yet: playback can't go back a track");
}

/**
 * Seek the track `hash` (default: what the bar shows playing, a track or a recording, as the node
 * named it: store.player.ref) to `ms`, `placement` "snap" (the node moves it to the nearest beat) or
 * "free" (exactly there). It moves nothing if another item is audible by the time it arrives. The
 * one seek of the console: the local clock forgets its position (the next one legitimately jumps).
 * @param {number} ms @param {{ placement?: "free" | "snap", hash?: import("../../types/api.d.ts").PlayRef | null }} [opts]
 */
export function seekTo(ms, { placement = "free", hash = store.player.ref } = {}) {
  clock = clockForget(clock);
  return actions.seek({ to_ms: Math.round(ms), placement, hash });
}

/** Seek `beats` beats (negative: back) from where the track `hash` is; the node counts them. */
export function seekBeats(beats, hash) {
  clock = clockForget(clock);
  return actions.seek({ by_beats: beats, hash });
}

/**
 * Seek to the fraction `frac` (0..1) of the audible track, snapped to the beat unless `free`.
 * @param {number} frac @param {boolean} free @param {import("../../types/api.d.ts").PlayRef | null} [hash] @param {number} [dur]
 */
export function seekAt(frac, free, hash = store.player.ref, dur = durationMs()) {
  return dur ? seekTo(frac * dur, { placement: free ? "free" : "snap", hash }) : Promise.resolve();
}

function togglePlay() {
  const p = store.player;
  if (isIdle(p)) return p.queue.length ? online(actions.start) : Promise.resolve();
  return online(p.state === "playing" ? actions.pause : actions.resume); // paused: resume
}

function skip() {
  return isIdle(store.player) ? Promise.resolve() : online(actions.skip);
}

/* ------------------------------------------------------------ full player open/close */

let opener = null;

function openPlayer() {
  if (isIdle(store.player)) return;
  const el = playerEl();
  if (el.classList.contains("open")) return;
  opener = document.activeElement;
  el.classList.add("open");
  $("#scrim").classList.add("on");
  el.focus({ preventScroll: true });
}

function closePlayer() {
  const el = playerEl();
  if (!el.classList.contains("open")) return;
  el.classList.remove("open");
  $("#scrim").classList.remove("on");
  if (opener && document.contains(opener) && typeof opener.focus === "function") opener.focus({ preventScroll: true });
  opener = null;
}

/* ------------------------------------------------------------ wiring */

/** Subscribe to the store, start the progress clock, wire the bar, overlay, keys and seek bars, and draw once. app.js calls it. */
export function init() {
  tellMarks = startMarks($("#p-marks"), pageWorld());
  on("tracks", render);
  on("queue", render);
  on("marks", render);
  on("notation", render);
  on("position", (pos) => {
    if (pos.hash !== store.player.now) return; // a late tick of the previous track
    clock = clockTick(clock, pos, nowMs(), clockRuns(store.player));
    renderProgress();
  });

  // Keep the local clock honest across state changes: freeze when the clock may not run, restart on
  // resume, reset on a new track.
  on("player", () => {
    const p = store.player;
    clock = clockSync(clock, p.now, nowMs(), clockRuns(p));
    render();
  });

  setInterval(() => {
    if (clockRuns(store.player)) renderProgress();
  }, 500);

  document.addEventListener("click", (e) => {
    const t = e.target.closest("button,a,[data-open-player]");
    if (!t) return;
    if (t.hasAttribute("data-pp")) {
      e.stopPropagation();
      togglePlay();
    } else if (t.hasAttribute("data-next")) {
      e.stopPropagation();
      skip();
    } else if (t.hasAttribute("data-mute")) {
      e.stopPropagation();
      if (!muteButton(store.player).disabled) online(() => actions.mute(!store.player.muted));
    } else if (t.hasAttribute("data-prev")) {
      e.stopPropagation();
      if (!isIdle(store.player)) previous();
    } else if (t.hasAttribute("data-back")) {
      e.stopPropagation();
      online(actions.back);
    } else if (t.hasAttribute("data-open-queue")) {
      e.stopPropagation();
      closePlayer();
      location.hash = "#/queue";
    } else if (t.hasAttribute("data-close-player")) {
      closePlayer();
    } else if (t.hasAttribute("data-menu-current")) {
      e.stopPropagation();
      const tr = currentTrack();
      if (!tr) return;
      const items = goToItems(tr);
      if (items.length) openMenu(t, items, [trackTitle(tr), tr.artist || ""]);
    } else if (t.hasAttribute("data-like-now")) {
      e.stopPropagation();
      flipShown();
    } else if (t.hasAttribute("data-macro")) {
      e.stopPropagation();
      flipShown(t.getAttribute("data-macro"));
    } else if (t.hasAttribute("data-open-player")) {
      openPlayer();
    }
  });

  // On phones the whole bar opens the player; on desktop only the "now" area does (handled above).
  bar().addEventListener("click", (e) => {
    if (innerWidth < DESKTOP && !e.target.closest("button,a")) openPlayer();
  });
  $("#scrim").addEventListener("click", closePlayer);

  // Navigating anywhere (e.g. Go to album from the Up next panel) puts the overlay away.
  window.addEventListener("hashchange", closePlayer);

  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      closePlayer(); // core's capture handler already took care of any menu or confirm
      return;
    }
    const a = document.activeElement;
    if (e.key === " " && noModifiers(e)) {
      // Space toggles playback only from the page itself or the player overlay, never from inside
      // a menu, sheet, dialog, narrowing bar or any control. A preview row (`data-previews`: the workbench's)
      // may have the focus too, as it is what was clicked: Space on it plays or pauses like anywhere else.
      if (a && a !== document.body && a !== playerEl() && !a.hasAttribute("data-previews")) return;
      e.preventDefault();
      togglePlay();
      return;
    }
    if (!noModifiers(e)) return;
    // B goes back while previewing, from anywhere but a text field, menu, sheet or dialog.
    if ((e.key === "b" || e.key === "B") && !e.shiftKey && store.player.preview && !typing(a)) {
      e.preventDefault();
      if (!e.repeat) online(actions.back);
      return;
    }
    // M likes and Shift+1..9 sets a macro mark on the track the bar shows, but only when no row has
    // the focus (a row handles its own) and not from inside a text field, menu, sheet or dialog.
    if (!shown || typing(a) || (a && a.closest(".trow"))) return;
    const mark = markKeyAction(e, store.macros);
    if (mark) {
      e.preventDefault();
      if (!e.repeat) flipShown(mark);
    }
  });

  // Seek: dragging previews locally. On
  // release the node places the seek: on the nearest beat, or exactly where asked while Alt is held
  // (the browser only says which; the rule is the node's).
  $$("[data-seek]").forEach((r) => {
    let free = false;
    for (const ev of ["pointerdown", "pointerup", "keydown"]) r.addEventListener(ev, (e) => (free = e.altKey));
    r.addEventListener("input", () => {
      const dur = durationMs();
      if (!dur || !store.player.now) return;
      clock = clockAt(clock, store.player.now, (Number(r.value) / 1000) * dur, nowMs(), clockRuns(store.player));
      renderProgress();
    });
    r.addEventListener("change", () => seekAt(Number(r.value) / 1000, free));
  });

  // Swipe down on the overlay closes it (not while dragging the seek bar).
  {
    let y0 = null;
    const p = playerEl();
    p.addEventListener(
      "touchstart",
      (e) => {
        y0 = e.target.closest("input,.side") ? null : e.touches[0].clientY;
      },
      { passive: true },
    );
    p.addEventListener("touchend", (e) => {
      if (y0 !== null && e.changedTouches[0].clientY - y0 > 120) closePlayer();
      y0 = null;
    });
  }

  render();
}

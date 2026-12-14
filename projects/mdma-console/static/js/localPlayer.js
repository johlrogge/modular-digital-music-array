// Play locally (headphone listening): one track in THIS browser on THIS device, from the file download
// GET /export/<hash> (the stored file, Range seekable). It never touches the node: no playback or preview
// route, no deck, no queue, no Up next, no play facts. What it decides and says is in localPlayerLogic.js;
// this file owns the one <audio> element and draws the "On this device" strip.
//
// Importing it does nothing; init() builds the strip and the element.
import { $, h, icon, fill, toast } from "./core.js";
import { fmt } from "./format.js";
import { step, view, closed, isOpen, formatOf, mimeOf, refused, scrub, ON_THIS_DEVICE, MEDIA_ERR_NETWORK } from "./localPlayerLogic.js";

/* ------------------------------------------------------------ one local sound at a time */

let owner = null; // stops whatever plays on this device now: this player, or a recording (recordings.js)

/** `stop` now plays on this device: whatever played before it is stopped. */
export function claimLocal(stop) {
  const before = owner;
  owner = stop;
  if (before && before !== stop) before();
}

/** `stop` no longer plays on this device. */
export function releaseLocal(stop) {
  if (owner === stop) owner = null;
}

/* ------------------------------------------------------------ the player */

let state = closed();
/** @type {HTMLAudioElement | null} */
let audio = null;
let ui = null; // the strip's parts, once init() built them
let seeking = false; // the listener holds the scrubber: timeupdate leaves it alone

const stopMe = () => dispatch({ type: "close" });

/** Play `track` ({ hash, title, artist }) on this device; another track takes its place, the same one carries on. */
export function playLocally(track) {
  if (!audio) init();
  dispatch({ type: "start", track: { hash: track.hash, title: track.title, artist: track.artist } });
}

/** Stop playing on this device and close the strip. */
export const closeLocal = () => isOpen(state) && dispatch({ type: "close" });

function dispatch(e) {
  const before = state;
  state = step(state, e);
  if (state !== before) apply(before, state);
}

/** Make the element and the strip match `next`. */
function apply(before, next) {
  if (next.src !== before.src) {
    // A new source replaces the old one by itself (the element drops its decoder and buffer, and sends
    // no `pause`); pausing first would queue a `pause` that lands on the new track.
    if (!next.src) drop();
    else {
      audio.src = next.src;
      play();
      probe(next.token, next.src);
    }
  } else if (next.status === "playing" && audio.paused) play();
  else if (next.status === "paused" && !audio.paused) audio.pause();
  if (isOpen(next) && !isOpen(before)) claimLocal(stopMe);
  if (!isOpen(next)) releaseLocal(stopMe);
  if (next.notice && next.notice !== before.notice) toast(next.notice);
  draw();
}

function play() {
  audio.play().catch((err) => {
    // A browser that wants a gesture first: shown paused, the button starts it. Other failures come as `error`.
    if (err && err.name === "NotAllowedError") dispatch({ type: "pause" });
  });
}

/** Let go of the file: no more requests for it, no buffer kept. */
function drop() {
  audio.pause();
  audio.removeAttribute("src");
  audio.load();
}

/**
 * Ask the node what the file is (a HEAD of the same address: no body) and whether this browser can play
 * that at all. A clear "no" from canPlayType closes the player with the format in the toast before the
 * element gives up on its own; anything else is left to the element.
 */
async function probe(token, src) {
  let res;
  try {
    res = await fetch(src, { method: "HEAD" });
  } catch {
    return; // the element reports what it can't load
  }
  if (token !== state.token) return;
  if (!res.ok) return dispatch({ type: "error", token, status: res.status });
  const format = formatOf(res.headers.get("content-type"), res.headers.get("content-disposition"));
  if (!format) return;
  dispatch({ type: "format", token, format });
  const mime = mimeOf(format);
  if (refused(mime, mime ? audio.canPlayType(mime) : "")) dispatch({ type: "error", token, format });
}

/** The element failed: say why, after asking the node when the format is not known yet. */
async function failed() {
  if (!audio.getAttribute("src") || !isOpen(state)) return; // dropping the source is not a failure
  const token = state.token;
  const code = audio.error ? audio.error.code : null;
  if (state.format || code === MEDIA_ERR_NETWORK) return dispatch({ type: "error", token, code });
  let status = null;
  let format = null;
  try {
    const res = await fetch(state.src, { method: "HEAD" });
    status = res.ok ? null : res.status;
    format = formatOf(res.headers.get("content-type"), res.headers.get("content-disposition"));
  } catch {
    // unknown: the toast says the device can't play it
  }
  dispatch({ type: "error", token, code, status, format });
}

/* ------------------------------------------------------------ the strip */

function draw() {
  const v = view(state);
  ui.root.hidden = !v;
  if (!v) return;
  ui.title.textContent = v.title;
  ui.artist.textContent = v.artist;
  ui.root.classList.toggle("loading", v.loading);
  fill(ui.pp, icon(v.button, "fill sm"));
  ui.pp.setAttribute("aria-label", v.label);
  drawTime();
}

function drawTime() {
  const s = scrub(audio.currentTime, audio.duration);
  ui.seek.max = String(s.max);
  ui.seek.disabled = !s.max;
  if (!seeking) ui.seek.value = String(s.at);
  ui.seek.style.setProperty("--p", s.percent + "%");
  ui.el.textContent = fmt(s.at);
  ui.rem.textContent = "-" + fmt(s.max - s.at);
}

/** Build the strip and the element. Called by app.js; playLocally() calls it too if it comes first. */
export function init() {
  if (audio) return;
  audio = new Audio();
  audio.preload = "metadata";
  audio.addEventListener("playing", () => dispatch({ type: "playing" }));
  audio.addEventListener("play", () => dispatch({ type: "resume" }));
  audio.addEventListener("pause", () => audio.ended || dispatch({ type: "pause" }));
  audio.addEventListener("ended", () => dispatch({ type: "ended" }));
  audio.addEventListener("error", failed);
  for (const ev of ["timeupdate", "durationchange", "loadedmetadata", "seeked"]) audio.addEventListener(ev, () => isOpen(state) && drawTime());

  const title = h("div", { class: "t" });
  const artist = h("div", { class: "m" });
  const pp = h("button", { class: "icon-btn ls-pp", onclick: () => dispatch({ type: state.status === "playing" || state.status === "loading" ? "pause" : "resume" }) });
  const seek = h("input", { class: "slider", type: "range", min: 0, max: 0, step: "any", value: 0, "aria-label": "Seek on this device", disabled: "" });
  const el = h("span", { text: "0:00" });
  const rem = h("span", { text: "-0:00" });
  seek.addEventListener("input", () => {
    seeking = true;
    seek.style.setProperty("--p", scrub(Number(seek.value), Number(seek.max)).percent + "%");
  });
  seek.addEventListener("change", () => {
    seeking = false;
    audio.currentTime = Number(seek.value); // free seek: the node answers Range requests
  });
  const close = h("button", { class: "icon-btn ls-close", "aria-label": "Stop playing on this device", title: "Stop playing on this device", onclick: stopMe }, [icon("close", "sm")]);
  const root = h("div", { class: "local-strip", id: "local-strip", role: "region", "aria-label": "Playing on this device", hidden: "" }, [
    localHead([title, artist]),
    pp,
    h("div", { class: "seek num ls-seek" }, [el, seek, rem]),
    close,
  ]);
  ui = { root, title, artist, pp, seek, el, rem };
  const bar = $("#npbar");
  bar.after(root); // a sibling after the node's bar, so the CSS can stack it above that bar
}

/**
 * The head of an "On this device" strip: the headphones and the kicker, over `kids` (title and artist).
 * Recordings use it for their own strip, so both read the same.
 */
export function localHead(kids) {
  return h("div", { class: "ls-head" }, [icon("headphones", "ls-icon"), h("div", { class: "info" }, [h("div", { class: "k", text: ON_THIS_DEVICE }), ...kids])]);
}

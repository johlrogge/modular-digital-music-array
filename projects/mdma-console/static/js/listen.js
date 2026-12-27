// Listen along on this device (ADR-064): the node always plays; this browser can ALSO play what the node
// plays, following its transport. Everything it decides is in listenLogic.js (reconcile, with its own
// instance of the node clock of logic.js); this file owns the one <audio> element, the "Listen on this
// device" toggles (player bar and full player), the local volume, and remembers on/off per device
// (localStorage). It never sends a playback command.
//
// One follower per browser, one switch shown the same in every tab: the tabs tell each other over a
// BroadcastChannel. A press claims the stream (the other tabs show "Playing in another tab"); a press
// that turns it off, in any tab, turns every tab off. The tab that sounds says left on pagehide (the
// others wait, "Tap to start"), and a tab that loads asks who sounds. A page that loads with a saved
// "on" never plays by itself: it waits for a press. The transitions and their table are pure, in
// listenLogic.js; enter() here only applies their side effects.
//
// A recording played locally (recordings.js) pauses listening along: one sound on this device at a
// time (localSound.js). When the recording stops, listening along carries on.
//
// Importing it does nothing; init() wires the page.
import { on, store } from "./core.js";
import { $$ } from "./dom.js";
import { claimLocal, releaseLocal, onLocalFree } from "./localSound.js";
import { browserStorage, pref } from "./storage.js";
import {
  watch, decide, started, blocked, refuse, initial, view, failure, formatOf, sounds,
  onPress, onHear, onLeave, onRestore, onHold, onFree, MEDIA_ERR_NETWORK,
} from "./listenLogic.js";

const MODE_KEY = "mdma.listen"; // "on" | "off": what the next page load restores
const CHANNEL = "mdma.listen"; // the tabs of this browser tell each other who sounds
/** A browser without BroadcastChannel has one tab's worth of listening: nobody to tell, nobody to hear. */
const alone = { postMessage() {}, addEventListener() {} };
let channel = alone;
const TAB = Math.random().toString(36).slice(2); // this page's id (no crypto.randomUUID on plain http)
const VOLUME_KEY = "mdma.listen.volume"; // 0..1, the element's volume (never the node's)
const HAVE_FUTURE_DATA = 3; // HTMLMediaElement.readyState: enough data to play on

/** @type {import("./listenLogic.js").Mode} */
let mode = "off";
let follower = initial();
/** @type {HTMLAudioElement | null} */
let audio = null;
let item = null; // the item the element holds
let pendingMs = null; // where to start once the item's metadata is in

const now = () => performance.now();

/** On or off, kept for the next page load (and read by every tab); a private window keeps it for this page only. */
const savedMode = pref(browserStorage, MODE_KEY, ["on", "off"], "off");

/* ------------------------------------------------------------ following */

/** What the element does now. It waits for data while it should play but has too little to. */
const observe = () => ({
  item,
  ms: audio.currentTime * 1000,
  paused: audio.paused,
  ended: audio.ended,
  waiting: !audio.paused && audio.readyState < HAVE_FUTURE_DATA,
});

/**
 * One step per event; `tick` when a position update came. Every tab watches the node (its clock stays
 * true, so a press can start at the right place inside the gesture); only the tab that listens decides
 * what the element does. The node is observed once: watch, then decide on its result.
 */
function step(tick = false) {
  if (audio) {
    const t = now();
    const watched = watch(follower, { player: store.player, now: t, tick });
    follower = watched.follower;
    if (mode === "on") {
      const r = decide(watched, observe(), store.player, t);
      follower = r.follower;
      apply(r.action);
    }
  }
  draw();
}

/** Put the element at `ms`: now when it has metadata, else as soon as it has. */
function placeAt(ms) {
  if (audio.readyState === 0) pendingMs = ms;
  else audio.currentTime = ms / 1000;
}

function apply(a) {
  switch (a.type) {
    case "load":
      // A new source replaces the old one by itself (the element drops its decoder and buffer).
      item = a.item;
      pendingMs = a.atMs;
      audio.src = a.src;
      if (a.play) play();
      return;
    case "seek":
      return placeAt(a.atMs);
    case "play":
      if (a.atMs !== null) placeAt(a.atMs);
      return play();
    case "pause":
      return audio.pause();
  }
}

function play() {
  audio.play().catch((err) => {
    // A browser that wants a gesture first: the toggle says so, and a press starts it.
    if (err && err.name === "NotAllowedError") {
      follower = blocked(follower);
      draw();
    }
  });
}

/** Let go of the file: no more requests for it, no buffer kept. */
function drop() {
  item = null;
  pendingMs = null;
  if (!audio) return;
  audio.pause();
  audio.removeAttribute("src");
  audio.load();
}

/**
 * The element failed. Ask the node about the file (a HEAD of the same address: no body) unless the
 * connection was lost, then let listenLogic decide: refused (gone, or a format this browser can't
 * decode) or tried again at the next update.
 */
async function failed() {
  const src = audio.getAttribute("src");
  if (!src || !item) return; // dropping the source is not a failure
  const forItem = item;
  const code = audio.error ? audio.error.code : null;
  let reached = false;
  let status = null;
  let format = null;
  if (code !== MEDIA_ERR_NETWORK) {
    try {
      const res = await fetch(src, { method: "HEAD" });
      reached = true;
      status = res.ok ? null : res.status;
      format = formatOf(res.headers.get("content-type"), res.headers.get("content-disposition"));
    } catch {
      // no answer: tried again
    }
  }
  if (forItem !== item) return;
  const said = failure({ code, reached, status, format });
  if ("refuse" in said) follower = refuse(follower, forItem, said.refuse);
  else item = null; // loaded again at the node's position by the next step
  step();
}

/* ------------------------------------------------------------ on, off, held */

/** A recording took the device: stop sounding, wait for it to be free (onLocalFree below). */
const hold = () => enter(onHold(mode, follower));

/** This page's id and the time, for the messages (listenLogic orders them by both). */
const env = () => ({ tab: TAB, at: Date.now() });

/** Tell the other tabs of this browser (one sounds at a time). */
const tell = (message) => channel.postMessage(message);

/**
 * Take a transition of listenLogic: the side effects are all that is decided here. A tab that stops
 * playing lets go of the file; one that stops listening lets go of the device; one that starts playing
 * claims the device (a recording playing here stops). The words go out before the step, which draws,
 * and, inside a press, lets the browser play.
 * @param {import("./listenLogic.js").Next} next
 */
function enter(next) {
  if (mode === "on" && next.mode !== "on") drop();
  if (sounds(mode) && !sounds(next.mode)) releaseLocal(hold);
  if (mode !== "on" && next.mode === "on") claimLocal(hold);
  mode = next.mode;
  follower = next.follower;
  next.say.forEach(tell);
  step();
}

function toggle() {
  const next = onPress(mode, follower, env());
  savedMode.write(next.mode === "on" ? "on" : "off");
  enter(next);
}

/* ------------------------------------------------------------ drawing */

function draw() {
  const v = view(mode, follower, store.player);
  $$("[data-listen]").forEach((b) => {
    // The name stays "Listen on this device" (in the page); pressed says it is on, the note describes it.
    b.setAttribute("aria-pressed", String(v.pressed));
    b.title = v.tooltip;
    b.classList.toggle("warn", !!v.note);
  });
  $$("[data-listen-note]").forEach((n) => {
    n.textContent = v.note;
    n.hidden = !v.note;
  });
  $$("[data-listen-vol]").forEach((r) => {
    r.hidden = !sounds(mode) || !volumeWorks;
  });
}

// Some browsers (iOS) keep the element's volume at 1 whatever is set: the hardware keys are the volume there.
let volumeWorks = true;

function probeVolume() {
  try {
    const a = new Audio();
    a.volume = 0.5;
    return a.volume === 0.5;
  } catch {
    return false;
  }
}

/** Build the element, wire the toggles and the volume, subscribe to the node's player. app.js calls it. */
export function init() {
  if (audio) return;
  audio = new Audio();
  audio.preload = "auto";
  volumeWorks = probeVolume();
  const saved = browserStorage.get(VOLUME_KEY);
  const vol = Number(saved);
  if (volumeWorks && saved !== null && vol >= 0 && vol <= 1) audio.volume = vol;

  audio.addEventListener("loadedmetadata", () => {
    if (pendingMs !== null) audio.currentTime = pendingMs / 1000;
    pendingMs = null;
  });
  audio.addEventListener("playing", () => {
    follower = started(follower, now());
    draw();
  });
  audio.addEventListener("seeked", () => {
    // A seek within what is buffered plays on with no `playing`: it sounds once it has the data.
    if (!audio.paused && audio.readyState >= HAVE_FUTURE_DATA) follower = started(follower, now());
  });
  audio.addEventListener("error", failed);

  $$("[data-listen]").forEach((b) =>
    b.addEventListener("click", (e) => {
      e.stopPropagation(); // the bar must not open the player under it
      toggle();
    }),
  );
  $$("[data-listen-vol]").forEach((r) => {
    r.value = String(Math.round(audio.volume * 100));
    r.style.setProperty("--p", r.value + "%");
    r.addEventListener("input", () => {
      audio.volume = Number(r.value) / 100;
      r.style.setProperty("--p", r.value + "%");
      browserStorage.set(VOLUME_KEY, String(audio.volume));
    });
  });

  on("position", () => step(true));
  on("player", () => step()); // a resume rebases the follower's node clock here (clockSync)
  on("queue", () => step());
  onLocalFree(() => enter(onFree(mode, follower)));

  channel = typeof BroadcastChannel === "function" ? new BroadcastChannel(CHANNEL) : alone;
  channel.addEventListener("message", (e) => enter(onHear(mode, follower, e.data, env())));
  // Leaving (it may be kept and shown again): the tab goes where a reload would put it, and tells the others.
  addEventListener("pagehide", () => enter(onLeave(mode, follower, env())));
  addEventListener("pageshow", (e) => {
    if (e.persisted) enter(onRestore(savedMode.read(), follower, env()));
  });

  // A saved "on" comes back waiting for a press: no sound on load, and nothing claimed from a tab that sounds.
  // It asks who sounds: a tab that does answers with a claim, and this one shows "Playing in another tab".
  enter(onRestore(savedMode.read(), follower, env()));
}

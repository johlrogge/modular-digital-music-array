// Listen along on this device (ADR-064): the node always plays; this browser can ALSO play what the node
// plays, following its transport. Everything it decides is in listenLogic.js (reconcile, with its own
// instance of the node clock of logic.js); this file owns the gapless chain the item plays through
// (gaplessChain.js: a track is one part, a recording the parts of its listen answer, asked for here;
// near a track's end the chain is offered the track queued next, listenLogic's nextOf),
// the "Listen on this device" toggles (player bar and full player), the local volume, and remembers
// on/off per device (localStorage). It never sends a playback command.
//
// One follower per browser, one switch shown the same in every tab: the tabs tell each other over a
// BroadcastChannel. A press claims the stream (the other tabs show "Playing in another tab"); a press
// that turns it off, in any tab, turns every tab off. The tab that sounds says left on pagehide (the
// others wait, "Tap to start"), and a tab that loads asks who sounds. A page that loads with a saved
// "on" never plays by itself: it waits for a press. The transitions and their table are pure, in
// listenLogic.js; enter() here only applies their side effects.
//
// Importing it does nothing; init() wires the page.
import { api, on, store } from "./core.js";
import { $$ } from "./dom.js";
import { gaplessChain } from "./gaplessChain.js";
import { isRecordingRef } from "./logic.js";
import { browserStorage, pref } from "./storage.js";
import {
  watch, decide, nextOf, started, blocked, refuse, resolved, unresolved, initial, view, failure, formatOf, sounds, listenOf, LISTEN_TIMEOUT_MS,
  onPress, onHear, onLeave, onRestore, MEDIA_ERR_NETWORK,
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
/** @type {import("./gaplessChain.js").Chain | null} */
let chain = null;
let item = null; // the item the chain holds

const now = () => performance.now();

/** On or off, kept for the next page load (and read by every tab); a private window keeps it for this page only. */
const savedMode = pref(browserStorage, MODE_KEY, ["on", "off"], "off");

/* ------------------------------------------------------------ following */

/** What the chain does now. It waits for data while it should play but has too little to. */
const observe = () => ({
  item,
  ms: chain.ms,
  paused: chain.paused,
  ended: chain.ended,
  waiting: !chain.paused && chain.readyState < HAVE_FUTURE_DATA,
  next: chain.following,
  nextPlays: chain.followingPlays,
});

/**
 * One step per event; `tick` when a position update came. Every tab watches the node (its clock stays
 * true, so a press can start at the right place inside the gesture); only the tab that listens decides
 * what the element does. The node is observed once: watch, then decide on its result.
 */
function step(tick = false) {
  if (chain) {
    const t = now();
    const watched = watch(follower, { player: store.player, now: t, tick });
    follower = watched.follower;
    if (mode === "on") {
      const r = decide(watched, observe(), store.player, t);
      follower = r.follower;
      apply(r.action);
      // The track queued next, offered while the chain holds what the node plays (#295). Otherwise the
      // offer stands: the node may have switched to it (joined once its position comes), and any other
      // item is loaded, which drops it.
      if (item === store.player.now) chain.follow(nextOf(store.player));
    }
  }
  draw();
}

function apply(a) {
  switch (a.type) {
    case "resolve":
      // The old item must not play on while the recording's parts are asked for.
      drop();
      return resolve(a);
    case "load":
      // A new source replaces the old one by itself (the element drops its decoder and buffer).
      item = a.item;
      chain.load(a.parts, a.atMs);
      if (a.play) play();
      return;
    case "join":
      // The node switched to the track the chain follows into: it plays on, no reload.
      item = a.item;
      chain.join(a.parts, a.atMs);
      if (a.play) play();
      return;
    case "seek":
      return chain.seek(a.atMs);
    case "play":
      if (a.atMs !== null) chain.seek(a.atMs);
      return play();
    case "pause":
      return chain.pause();
  }
}

/**
 * Ask for recording `a.recording`'s parts. Once they came the next step loads them; a recording the
 * route refuses (404) shows the route's words; anything passing says why beside the toggle and is asked
 * again at the next update. An answer that takes longer than LISTEN_TIMEOUT_MS is given up, so a hung
 * request never keeps the recording from being asked again.
 */
async function resolve(a) {
  const give = new AbortController();
  const timer = setTimeout(() => give.abort(), LISTEN_TIMEOUT_MS);
  let answer;
  try {
    answer = await api(listenOf(a.recording), { signal: give.signal });
  } catch (e) {
    follower = unresolved(follower, a.item, e); // given up: a network failure, as no answer
    return draw();
  } finally {
    clearTimeout(timer);
  }
  follower = resolved(follower, a.item, answer);
  step();
}

function play() {
  chain.play().catch((err) => {
    // A browser that wants a gesture first: the toggle says so, and a press starts it.
    if (err && err.name === "NotAllowedError") {
      follower = blocked(follower);
      draw();
    }
  });
}

/** Let go of the files: no more requests for them, no buffer kept. */
function drop() {
  item = null;
  if (chain) chain.empty();
}

/**
 * The part playing failed. Ask the node about its file (a HEAD of the same address: no body) unless the
 * connection was lost, then let listenLogic decide: refused (gone, or a format this browser can't
 * decode) or tried again at the next update.
 */
async function failed() {
  const src = chain.src;
  if (!src || !item) return; // dropping the source is not a failure
  const forItem = item;
  const recording = isRecordingRef(store.player.ref) && store.player.now === forItem;
  const code = chain.error ? chain.error.code : null;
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
  const said = failure({ code, reached, status, format, recording });
  if ("refuse" in said) follower = refuse(follower, forItem, said.refuse);
  else item = null; // loaded again at the node's position by the next step
  step();
}

/* ------------------------------------------------------------ on and off */

/** This page's id and the time, for the messages (listenLogic orders them by both). */
const env = () => ({ tab: TAB, at: Date.now() });

/** Tell the other tabs of this browser (one sounds at a time). */
const tell = (message) => channel.postMessage(message);

/**
 * Take a transition of listenLogic: the side effects are all that is decided here. A tab that stops
 * playing lets go of the files. The words go out before the step, which draws, and, inside a press,
 * lets the browser play.
 * @param {import("./listenLogic.js").Next} next
 */
function enter(next) {
  if (mode === "on" && next.mode !== "on") drop();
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

/** Build the chain, wire the toggles and the volume, subscribe to the node's player. app.js calls it. */
export function init() {
  if (chain) return;
  const c = gaplessChain();
  chain = c;
  volumeWorks = probeVolume();
  const saved = browserStorage.get(VOLUME_KEY);
  const vol = Number(saved);
  if (volumeWorks && saved !== null && vol >= 0 && vol <= 1) c.volume = vol;

  c.on("playing", () => {
    follower = started(follower, now());
    draw();
  });
  c.on("seeked", () => {
    // A seek within what is buffered plays on with no `playing`: it sounds once it has the data.
    if (!c.paused && c.readyState >= HAVE_FUTURE_DATA) follower = started(follower, now());
  });
  c.on("error", failed);

  $$("[data-listen]").forEach((b) =>
    b.addEventListener("click", (e) => {
      e.stopPropagation(); // the bar must not open the player under it
      toggle();
    }),
  );
  $$("[data-listen-vol]").forEach((r) => {
    r.value = String(Math.round(c.volume * 100));
    r.style.setProperty("--p", r.value + "%");
    r.addEventListener("input", () => {
      c.volume = Number(r.value) / 100;
      r.style.setProperty("--p", r.value + "%");
      browserStorage.set(VOLUME_KEY, String(c.volume));
    });
  });

  on("position", () => step(true));
  on("player", () => step()); // a resume rebases the follower's node clock here (clockSync)
  on("queue", () => step());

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
